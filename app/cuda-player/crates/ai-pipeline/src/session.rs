use crate::error::{AiError, Result};
use crate::ort_ffi::{
    GraphOptimizationLevel, OnnxTensorElementDataType, OrtIoBindingGuard, OrtLoggingLevel,
    OrtRuntime, OrtSessionGuard, OrtTensorMetadata, OrtValueGuard,
};
use cuda_types::{trt_cache_dir, CuDevicePtr, CuStreamHandle, TensorDtype};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EpPolicy {
    /// Try TensorRT EP (FP16 + disk engine cache) first, automatically falling back
    /// to CUDA EP if session creation or execution fails under TensorRT.
    #[default]
    TensorRtFirst,
    /// Use CUDA Execution Provider directly.
    CudaOnly,
    /// Require TensorRT Execution Provider (no fallback).
    TensorRtOnly,
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub ep_policy: EpPolicy,
    pub device_id: u32,
    pub stream: CuStreamHandle,
    pub trt_fp16: bool,
    pub trt_cache_dir: Option<PathBuf>,
    pub trt_extra_options: Vec<(String, String)>,
}

impl SessionConfig {
    pub fn with_stream(stream: CuStreamHandle) -> Self {
        Self {
            ep_policy: EpPolicy::TensorRtFirst,
            device_id: 0,
            stream,
            trt_fp16: true,
            trt_cache_dir: Some(trt_cache_dir()),
            trt_extra_options: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelIoInspection {
    pub inputs: Vec<OrtTensorMetadata>,
    pub outputs: Vec<OrtTensorMetadata>,
}

impl ModelIoInspection {
    pub fn from_session(session: &OrtSessionGuard) -> Result<Self> {
        let in_count = session.input_count()?;
        let out_count = session.output_count()?;
        let mut inputs = Vec::with_capacity(in_count);
        let mut outputs = Vec::with_capacity(out_count);
        for i in 0..in_count {
            inputs.push(session.input_metadata(i)?);
        }
        for i in 0..out_count {
            outputs.push(session.output_metadata(i)?);
        }
        Ok(Self { inputs, outputs })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveEp {
    TensorRtFp16,
    TensorRtFp32,
    Cuda,
}

impl ActiveEp {
    pub fn label(self) -> &'static str {
        match self {
            Self::TensorRtFp16 => "TensorRT FP16",
            Self::TensorRtFp32 => "TensorRT FP32",
            Self::Cuda => "CUDA EP",
        }
    }
}

pub enum BoundTensorSpec<'a> {
    Cuda {
        name: &'a str,
        ptr: CuDevicePtr,
        byte_len: usize,
        shape: &'a [i64],
        elem_type: OnnxTensorElementDataType,
    },
    Cpu {
        name: &'a str,
        host_ptr: *mut c_void,
        byte_len: usize,
        shape: &'a [i64],
        elem_type: OnnxTensorElementDataType,
    },
}

/// ONNX Runtime inference session with adaptive TensorRT FP16 -> CUDA EP fallback
/// and zero-copy `IoBinding` execution on the caller's `CUstream`.
pub struct AdaptiveOrtSession {
    rt: Arc<OrtRuntime>,
    model_path: PathBuf,
    config: SessionConfig,
    session: OrtSessionGuard,
    io_binding: OrtIoBindingGuard,
    active_ep: ActiveEp,
    inspection: ModelIoInspection,
    has_run_successfully: bool,
}

impl AdaptiveOrtSession {
    pub fn load(model_path: &Path, config: SessionConfig) -> Result<Self> {
        if !model_path.exists() {
            return Err(AiError::ModelNotFound {
                path: model_path.display().to_string(),
            });
        }
        let rt = OrtRuntime::global()?;
        let (session, active_ep) = Self::build_session_with_policy(&rt, model_path, &config)?;
        let inspection = ModelIoInspection::from_session(&session)?;
        let io_binding = session.create_io_binding()?;

        tracing::info!(
            model = %model_path.display(),
            ep = active_ep.label(),
            ort_version = rt.ort_version(),
            inputs = ?inspection.inputs.iter().map(|i| (&i.name, i.element_type, &i.shape)).collect::<Vec<_>>(),
            outputs = ?inspection.outputs.iter().map(|o| (&o.name, o.element_type, &o.shape)).collect::<Vec<_>>(),
            "Initialized ONNX Runtime session"
        );

        Ok(Self {
            rt,
            model_path: model_path.to_path_buf(),
            config,
            session,
            io_binding,
            active_ep,
            inspection,
            has_run_successfully: false,
        })
    }

    fn build_session_with_policy(
        rt: &Arc<OrtRuntime>,
        model_path: &Path,
        config: &SessionConfig,
    ) -> Result<(OrtSessionGuard, ActiveEp)> {
        match config.ep_policy {
            EpPolicy::CudaOnly => {
                let s = Self::create_cuda_session(rt, model_path, config)?;
                Ok((s, ActiveEp::Cuda))
            }
            EpPolicy::TensorRtOnly => {
                let s = Self::create_trt_session(rt, model_path, config)?;
                let ep = if config.trt_fp16 {
                    ActiveEp::TensorRtFp16
                } else {
                    ActiveEp::TensorRtFp32
                };
                Ok((s, ep))
            }
            EpPolicy::TensorRtFirst => match Self::create_trt_session(rt, model_path, config) {
                Ok(s) => {
                    let ep = if config.trt_fp16 {
                        ActiveEp::TensorRtFp16
                    } else {
                        ActiveEp::TensorRtFp32
                    };
                    Ok((s, ep))
                }
                Err(trt_err) => {
                    tracing::warn!(
                        model = %model_path.display(),
                        error = %trt_err,
                        "TensorRT EP session creation failed; falling back to CUDA EP"
                    );
                    let s = Self::create_cuda_session(rt, model_path, config)?;
                    Ok((s, ActiveEp::Cuda))
                }
            },
        }
    }

    fn base_session_options(
        rt: &Arc<OrtRuntime>,
    ) -> Result<crate::ort_ffi::OrtSessionOptionsGuard> {
        let mut opts = rt.create_session_options()?;
        opts.set_graph_optimization_level(GraphOptimizationLevel::EnableAll)?;
        opts.set_intra_op_num_threads(1)?;
        opts.set_inter_op_num_threads(1)?;
        opts.set_log_severity_level(OrtLoggingLevel::Warning)?;
        opts.set_mem_pattern(true)?;
        Ok(opts)
    }

    fn create_trt_session(
        rt: &Arc<OrtRuntime>,
        model_path: &Path,
        config: &SessionConfig,
    ) -> Result<OrtSessionGuard> {
        let mut opts = Self::base_session_options(rt)?;
        let extra_refs: Vec<(&str, &str)> = config
            .trt_extra_options
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        opts.append_tensorrt_ep(
            config.device_id,
            config.trt_fp16,
            config.trt_cache_dir.as_deref(),
            config.stream,
            &extra_refs,
        )?;
        // Also append CUDA EP as fallback provider inside ORT for any ops TRT does not cover.
        opts.append_cuda_ep(config.device_id, config.stream)?;
        rt.create_session(model_path, &opts)
    }

    fn create_cuda_session(
        rt: &Arc<OrtRuntime>,
        model_path: &Path,
        config: &SessionConfig,
    ) -> Result<OrtSessionGuard> {
        let mut opts = Self::base_session_options(rt)?;
        opts.append_cuda_ep(config.device_id, config.stream)?;
        rt.create_session(model_path, &opts)
    }

    pub fn active_ep(&self) -> &'static str {
        self.active_ep.label()
    }

    pub fn active_ep_kind(&self) -> ActiveEp {
        self.active_ep
    }

    pub fn inspection(&self) -> &ModelIoInspection {
        &self.inspection
    }

    pub fn ort_version(&self) -> &str {
        self.rt.ort_version()
    }

    pub fn runtime(&self) -> &Arc<OrtRuntime> {
        &self.rt
    }

    /// Clears any bound input/output `OrtValue` references held by `OrtIoBinding`.
    /// Must be called before reallocating or freeing underlying CUDA VRAM buffers.
    pub fn clear_bindings(&mut self) {
        self.io_binding.clear_bound_inputs();
        self.io_binding.clear_bound_outputs();
    }

    /// Binds pre-allocated CUDA (and optional small CPU scalar) tensors and runs
    /// `RunWithBinding` zero-copy on the configured `CUstream`.
    ///
    /// If TensorRT EP fails during first execution (for example due to an unsupported
    /// dynamic shape or operator during deferred TRT engine build) and `EpPolicy::TensorRtFirst`
    /// is active, this method transparently rebuilds the session with CUDA EP and retries.
    pub fn run_bound(
        &mut self,
        inputs: &[BoundTensorSpec<'_>],
        outputs: &[BoundTensorSpec<'_>],
    ) -> Result<()> {
        match self.run_bound_once(inputs, outputs) {
            Ok(()) => {
                self.has_run_successfully = true;
                Ok(())
            }
            Err(err)
                if self.config.ep_policy == EpPolicy::TensorRtFirst
                    && self.active_ep != ActiveEp::Cuda =>
            {
                tracing::warn!(
                    model = %self.model_path.display(),
                    ep = self.active_ep.label(),
                    error = %err,
                    "TensorRT EP execution failed; rebuilding session with CUDA EP fallback"
                );
                self.rebuild_with_cuda()?;
                self.run_bound_once(inputs, outputs)?;
                self.has_run_successfully = true;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn rebuild_with_cuda(&mut self) -> Result<()> {
        self.io_binding.clear_bound_inputs();
        self.io_binding.clear_bound_outputs();
        let new_session = Self::create_cuda_session(&self.rt, &self.model_path, &self.config)?;
        let new_binding = new_session.create_io_binding()?;
        let new_inspection = ModelIoInspection::from_session(&new_session)?;
        self.session = new_session;
        self.io_binding = new_binding;
        self.inspection = new_inspection;
        self.active_ep = ActiveEp::Cuda;
        Ok(())
    }

    fn run_bound_once(
        &mut self,
        inputs: &[BoundTensorSpec<'_>],
        outputs: &[BoundTensorSpec<'_>],
    ) -> Result<()> {
        let res = self.run_bound_inner(inputs, outputs);
        self.io_binding.clear_bound_inputs();
        self.io_binding.clear_bound_outputs();
        res
    }

    fn run_bound_inner(
        &mut self,
        inputs: &[BoundTensorSpec<'_>],
        outputs: &[BoundTensorSpec<'_>],
    ) -> Result<()> {
        self.io_binding.clear_bound_inputs();
        self.io_binding.clear_bound_outputs();

        let mut keep_alive: Vec<OrtValueGuard> = Vec::with_capacity(inputs.len() + outputs.len());

        for spec in inputs {
            let val = self.create_value(spec)?;
            let name = match spec {
                BoundTensorSpec::Cuda { name, .. } | BoundTensorSpec::Cpu { name, .. } => *name,
            };
            self.io_binding.bind_input(name, &val)?;
            keep_alive.push(val);
        }

        for spec in outputs {
            let val = self.create_value(spec)?;
            let name = match spec {
                BoundTensorSpec::Cuda { name, .. } | BoundTensorSpec::Cpu { name, .. } => *name,
            };
            self.io_binding.bind_output(name, &val)?;
            keep_alive.push(val);
        }

        self.session.run_with_binding(&self.io_binding)?;
        Ok(())
    }

    fn create_value(&self, spec: &BoundTensorSpec<'_>) -> Result<OrtValueGuard> {
        match spec {
            BoundTensorSpec::Cuda {
                ptr,
                byte_len,
                shape,
                elem_type,
                ..
            } => self
                .rt
                .create_cuda_tensor_with_onnx_type(*ptr, *byte_len, shape, *elem_type),
            BoundTensorSpec::Cpu {
                host_ptr,
                byte_len,
                shape,
                elem_type,
                ..
            } => self
                .rt
                .create_cpu_tensor_with_data(*host_ptr, *byte_len, shape, *elem_type),
        }
    }
}

/// Helper to align `dim` up to `multiple` (must be >= 1).
#[inline]
pub fn align_up(dim: u32, multiple: u32) -> u32 {
    if multiple <= 1 {
        return dim;
    }
    let rem = dim % multiple;
    if rem == 0 {
        dim
    } else {
        dim + (multiple - rem)
    }
}

/// Resolves `TensorDtype` from manifest override or live ONNX metadata.
pub fn resolve_tensor_dtype(
    meta: &OrtTensorMetadata,
    manifest_override: Option<TensorDtype>,
    model_name: &str,
) -> Result<TensorDtype> {
    if let Some(d) = meta.element_type.to_tensor_dtype() {
        return Ok(d);
    }
    if let Some(d) = manifest_override {
        return Ok(d);
    }
    Err(AiError::UnsupportedSchema {
        model: model_name.to_string(),
        message: format!(
            "tensor `{}` has unsupported ONNX element type {:?}",
            meta.name, meta.element_type
        ),
    })
}
