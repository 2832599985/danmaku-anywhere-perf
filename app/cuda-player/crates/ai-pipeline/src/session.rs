use crate::error::{AiError, Result};
use crate::ort_ffi::{
    CudaEpOptions, GraphOptimizationLevel, OnnxTensorElementDataType, OrtIoBindingGuard,
    OrtLoggingLevel, OrtRuntime, OrtSessionGuard, OrtTensorMetadata, OrtValueGuard, TrtEpOptions,
    DEFAULT_TRT_MAX_WORKSPACE_BYTES,
};
use cuda_types::{trt_cache_dir, CuDevicePtr, CuStreamHandle, TensorDtype};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_CACHED_IO_BINDINGS: usize = 16;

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
    pub trt_max_workspace_bytes: u64,
    pub trt_builder_optimization_level: Option<u32>,
    pub trt_timing_cache_enable: bool,
    pub trt_profile_min_shapes: Option<String>,
    pub trt_profile_opt_shapes: Option<String>,
    pub trt_profile_max_shapes: Option<String>,
    pub trt_auxiliary_streams: Option<i32>,
    pub trt_cuda_graph_enable: bool,
    pub trt_append_cuda_fallback: bool,
    pub trt_cache_dir: Option<PathBuf>,
    pub trt_extra_options: Vec<(String, String)>,
    pub cuda_cudnn_conv_algo_search: Option<String>,
    pub cuda_cudnn_conv_use_max_workspace: bool,
    pub cuda_arena_extend_strategy: Option<String>,
    pub cuda_extra_options: Vec<(String, String)>,
}

impl SessionConfig {
    pub fn with_stream(stream: CuStreamHandle) -> Self {
        Self {
            ep_policy: EpPolicy::TensorRtFirst,
            device_id: 0,
            stream,
            trt_fp16: true,
            trt_max_workspace_bytes: DEFAULT_TRT_MAX_WORKSPACE_BYTES,
            trt_builder_optimization_level: Some(3),
            trt_timing_cache_enable: true,
            trt_profile_min_shapes: None,
            trt_profile_opt_shapes: None,
            trt_profile_max_shapes: None,
            trt_auxiliary_streams: None,
            trt_cuda_graph_enable: false,
            trt_append_cuda_fallback: false,
            trt_cache_dir: Some(trt_cache_dir()),
            trt_extra_options: Vec::new(),
            cuda_cudnn_conv_algo_search: Some("HEURISTIC".to_string()),
            cuda_cudnn_conv_use_max_workspace: true,
            cuda_arena_extend_strategy: Some("kSameAsRequested".to_string()),
            cuda_extra_options: Vec::new(),
        }
    }

    pub fn with_trt_profile_shapes(
        mut self,
        min_shapes: impl Into<String>,
        opt_shapes: impl Into<String>,
        max_shapes: impl Into<String>,
    ) -> Self {
        self.trt_profile_min_shapes = Some(min_shapes.into());
        self.trt_profile_opt_shapes = Some(opt_shapes.into());
        self.trt_profile_max_shapes = Some(max_shapes.into());
        self
    }

    pub fn with_trt_workspace_mb(mut self, workspace_mb: u64) -> Self {
        self.trt_max_workspace_bytes = workspace_mb.saturating_mul(1024 * 1024);
        self
    }

    pub fn with_trt_builder_optimization_level(mut self, level: u32) -> Self {
        self.trt_builder_optimization_level = Some(level.min(5));
        self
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct BoundCudaKey {
    name: String,
    ptr: u64,
    byte_len: usize,
    shape: Vec<i64>,
    elem_type: OnnxTensorElementDataType,
}

impl BoundCudaKey {
    #[inline]
    fn matches(&self, spec: &BoundTensorSpec<'_>) -> bool {
        match spec {
            BoundTensorSpec::Cuda {
                name,
                ptr,
                byte_len,
                shape,
                elem_type,
            } => {
                self.ptr == ptr.0
                    && self.byte_len == *byte_len
                    && self.elem_type == *elem_type
                    && self.shape.as_slice() == *shape
                    && self.name == *name
            }
            BoundTensorSpec::Cpu { .. } => false,
        }
    }

    fn from_spec(spec: &BoundTensorSpec<'_>) -> Option<Self> {
        match spec {
            BoundTensorSpec::Cuda {
                name,
                ptr,
                byte_len,
                shape,
                elem_type,
            } => Some(Self {
                name: (*name).to_string(),
                ptr: ptr.0,
                byte_len: *byte_len,
                shape: shape.to_vec(),
                elem_type: *elem_type,
            }),
            BoundTensorSpec::Cpu { .. } => None,
        }
    }
}

struct CachedIoBinding {
    inputs: Vec<BoundCudaKey>,
    outputs: Vec<BoundCudaKey>,
    // Keep OrtValueGuards alive before releasing OrtIoBindingGuard.
    keep_alive: Vec<OrtValueGuard>,
    io_binding: OrtIoBindingGuard,
}

impl CachedIoBinding {
    #[inline]
    fn matches(&self, inputs: &[BoundTensorSpec<'_>], outputs: &[BoundTensorSpec<'_>]) -> bool {
        if self.inputs.len() != inputs.len() || self.outputs.len() != outputs.len() {
            return false;
        }
        self.inputs
            .iter()
            .zip(inputs.iter())
            .all(|(k, s)| k.matches(s))
            && self
                .outputs
                .iter()
                .zip(outputs.iter())
                .all(|(k, s)| k.matches(s))
    }

    fn clear_and_into_binding(mut self) -> OrtIoBindingGuard {
        self.io_binding.clear_bound_inputs();
        self.io_binding.clear_bound_outputs();
        self.keep_alive.clear();
        self.io_binding
    }
}

/// ONNX Runtime inference session with adaptive TensorRT FP16 -> CUDA EP fallback
/// and zero-copy cached `IoBinding` execution on the caller's `CUstream`.
pub struct AdaptiveOrtSession {
    rt: Arc<OrtRuntime>,
    model_path: PathBuf,
    config: SessionConfig,
    // Declared BEFORE `session` so all OrtValue/OrtIoBinding guards drop before OrtSession.
    cached_bindings: Vec<CachedIoBinding>,
    scratch_io_binding: OrtIoBindingGuard,
    session: OrtSessionGuard,
    active_ep: ActiveEp,
    inspection: ModelIoInspection,
    has_run_successfully: bool,
    io_binding_hits: u64,
    io_binding_misses: u64,
}

impl Drop for AdaptiveOrtSession {
    fn drop(&mut self) {
        self.clear_bindings();
    }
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
        let scratch_io_binding = session.create_io_binding()?;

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
            cached_bindings: Vec::with_capacity(MAX_CACHED_IO_BINDINGS),
            scratch_io_binding,
            session,
            active_ep,
            inspection,
            has_run_successfully: false,
            io_binding_hits: 0,
            io_binding_misses: 0,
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
        let _ = opts.add_config_entry("session.set_denormal_as_zero", "1");
        Ok(opts)
    }

    fn cuda_ep_options<'a>(
        config: &'a SessionConfig,
        extra_refs: &'a [(&'a str, &'a str)],
    ) -> CudaEpOptions<'a> {
        CudaEpOptions {
            device_id: config.device_id,
            stream: config.stream,
            cudnn_conv_algo_search: config.cuda_cudnn_conv_algo_search.as_deref(),
            cudnn_conv_use_max_workspace: config.cuda_cudnn_conv_use_max_workspace,
            arena_extend_strategy: config.cuda_arena_extend_strategy.as_deref(),
            extra_options: extra_refs,
        }
    }

    fn create_trt_session(
        rt: &Arc<OrtRuntime>,
        model_path: &Path,
        config: &SessionConfig,
    ) -> Result<OrtSessionGuard> {
        let mut opts = Self::base_session_options(rt)?;
        let trt_extra_refs: Vec<(&str, &str)> = config
            .trt_extra_options
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let trt_opts = TrtEpOptions {
            device_id: config.device_id,
            fp16_enable: config.trt_fp16,
            max_workspace_bytes: config.trt_max_workspace_bytes,
            builder_optimization_level: config.trt_builder_optimization_level,
            engine_cache_dir: config.trt_cache_dir.as_deref(),
            timing_cache_enable: config.trt_timing_cache_enable,
            profile_min_shapes: config.trt_profile_min_shapes.as_deref(),
            profile_opt_shapes: config.trt_profile_opt_shapes.as_deref(),
            profile_max_shapes: config.trt_profile_max_shapes.as_deref(),
            auxiliary_streams: config.trt_auxiliary_streams,
            cuda_graph_enable: config.trt_cuda_graph_enable,
            stream: config.stream,
            extra_options: &trt_extra_refs,
        };
        opts.append_tensorrt_ep_with_options(&trt_opts)?;

        // Avoid initializing CUDA EP + cuDNN arenas inside TRT sessions unless explicitly requested;
        // `EpPolicy::TensorRtFirst` already falls back cleanly via `rebuild_with_cuda()`.
        if config.trt_append_cuda_fallback {
            let cuda_extra_refs: Vec<(&str, &str)> = config
                .cuda_extra_options
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            opts.append_cuda_ep_with_options(&Self::cuda_ep_options(config, &cuda_extra_refs))?;
        }
        rt.create_session(model_path, &opts)
    }

    fn create_cuda_session(
        rt: &Arc<OrtRuntime>,
        model_path: &Path,
        config: &SessionConfig,
    ) -> Result<OrtSessionGuard> {
        let mut opts = Self::base_session_options(rt)?;
        let cuda_extra_refs: Vec<(&str, &str)> = config
            .cuda_extra_options
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        opts.append_cuda_ep_with_options(&Self::cuda_ep_options(config, &cuda_extra_refs))?;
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

    pub fn io_binding_hits(&self) -> u64 {
        self.io_binding_hits
    }

    pub fn io_binding_misses(&self) -> u64 {
        self.io_binding_misses
    }

    pub fn cached_binding_count(&self) -> usize {
        self.cached_bindings.len()
    }

    pub fn uses_trt_graph(&self) -> bool {
        self.config.trt_cuda_graph_enable && self.active_ep != ActiveEp::Cuda
    }

    pub fn stream(&self) -> CuStreamHandle {
        self.config.stream
    }

    /// Clears any cached and scratch input/output `OrtValue` references held by `OrtIoBinding`.
    /// Must be called before reallocating or freeing underlying CUDA VRAM buffers.
    pub fn clear_bindings(&mut self) {
        for mut entry in self.cached_bindings.drain(..) {
            entry.io_binding.clear_bound_inputs();
            entry.io_binding.clear_bound_outputs();
            entry.keep_alive.clear();
        }
        self.scratch_io_binding.clear_bound_inputs();
        self.scratch_io_binding.clear_bound_outputs();
    }

    /// Binds pre-allocated CUDA (and optional small CPU scalar) tensors and runs
    /// `RunWithBinding` zero-copy on the configured `CUstream`.
    ///
    /// Reuses cached `OrtIoBinding` entries whenever `(ptr, byte_len, shape, dtype)` match
    /// so steady-state frames avoid per-frame ORT bind/clear churn.
    ///
    /// If TensorRT EP fails during first execution (for example due to an unsupported
    /// dynamic shape or operator during deferred TRT engine build) and `EpPolicy::TensorRtFirst`
    /// is active, this method transparently rebuilds the session with CUDA EP and retries.
    pub fn run_bound(
        &mut self,
        inputs: &[BoundTensorSpec<'_>],
        outputs: &[BoundTensorSpec<'_>],
    ) -> Result<()> {
        // TensorRT replay is tied to the original bindings, even after ORT
        // clears its IO cache. Never replay into a new pointer or shape.
        if self.uses_trt_graph() && self.has_run_successfully
            && !self.cached_bindings.first().is_some_and(|b| b.matches(inputs, outputs))
        {
            crate::CudaDriver::global()?.synchronize_stream(self.config.stream)?;
            let mut dynamic = self.config.clone();
            dynamic.trt_cuda_graph_enable = false;
            *self = Self::load(&self.model_path, dynamic)?;
        }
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
        self.clear_bindings();
        let new_session = Self::create_cuda_session(&self.rt, &self.model_path, &self.config)?;
        let new_binding = new_session.create_io_binding()?;
        let new_inspection = ModelIoInspection::from_session(&new_session)?;
        self.scratch_io_binding = new_binding;
        self.session = new_session;
        self.inspection = new_inspection;
        self.active_ep = ActiveEp::Cuda;
        Ok(())
    }

    fn run_bound_once(
        &mut self,
        inputs: &[BoundTensorSpec<'_>],
        outputs: &[BoundTensorSpec<'_>],
    ) -> Result<()> {
        let all_cuda = inputs
            .iter()
            .chain(outputs.iter())
            .all(|s| matches!(s, BoundTensorSpec::Cuda { .. }));

        if !all_cuda {
            self.io_binding_misses += 1;
            let res = self.run_bound_ephemeral(inputs, outputs);
            self.scratch_io_binding.clear_bound_inputs();
            self.scratch_io_binding.clear_bound_outputs();
            return res;
        }

        if let Some(idx) = self
            .cached_bindings
            .iter()
            .rposition(|entry| entry.matches(inputs, outputs))
        {
            self.io_binding_hits += 1;
            let last = self.cached_bindings.len() - 1;
            if idx != last {
                let entry = self.cached_bindings.remove(idx);
                self.cached_bindings.push(entry);
            }
            let entry = self.cached_bindings.last().unwrap();
            if let Err(err) = self.session.run_with_binding(&entry.io_binding) {
                if let Some(mut failed) = self.cached_bindings.pop() {
                    failed.io_binding.clear_bound_inputs();
                    failed.io_binding.clear_bound_outputs();
                    failed.keep_alive.clear();
                }
                return Err(err);
            }
            return Ok(());
        }

        self.io_binding_misses += 1;
        let mut io_binding = if self.cached_bindings.len() >= MAX_CACHED_IO_BINDINGS {
            self.cached_bindings.remove(0).clear_and_into_binding()
        } else {
            self.session.create_io_binding()?
        };

        let mut keep_alive: Vec<OrtValueGuard> = Vec::with_capacity(inputs.len() + outputs.len());
        let mut in_keys: Vec<BoundCudaKey> = Vec::with_capacity(inputs.len());
        let mut out_keys: Vec<BoundCudaKey> = Vec::with_capacity(outputs.len());

        let bind_res: Result<()> = (|| {
            for spec in inputs {
                let key = BoundCudaKey::from_spec(spec).unwrap();
                let val = self.create_value(spec)?;
                io_binding.bind_input(&key.name, &val)?;
                keep_alive.push(val);
                in_keys.push(key);
            }
            for spec in outputs {
                let key = BoundCudaKey::from_spec(spec).unwrap();
                let val = self.create_value(spec)?;
                io_binding.bind_output(&key.name, &val)?;
                keep_alive.push(val);
                out_keys.push(key);
            }
            self.session.run_with_binding(&io_binding)
        })();

        if let Err(err) = bind_res {
            io_binding.clear_bound_inputs();
            io_binding.clear_bound_outputs();
            drop(keep_alive);
            return Err(err);
        }

        self.cached_bindings.push(CachedIoBinding {
            inputs: in_keys,
            outputs: out_keys,
            keep_alive,
            io_binding,
        });
        Ok(())
    }

    fn run_bound_ephemeral(
        &mut self,
        inputs: &[BoundTensorSpec<'_>],
        outputs: &[BoundTensorSpec<'_>],
    ) -> Result<()> {
        self.scratch_io_binding.clear_bound_inputs();
        self.scratch_io_binding.clear_bound_outputs();

        let mut keep_alive: Vec<OrtValueGuard> = Vec::with_capacity(inputs.len() + outputs.len());

        for spec in inputs {
            let val = self.create_value(spec)?;
            let name = match spec {
                BoundTensorSpec::Cuda { name, .. } | BoundTensorSpec::Cpu { name, .. } => *name,
            };
            self.scratch_io_binding.bind_input(name, &val)?;
            keep_alive.push(val);
        }

        for spec in outputs {
            let val = self.create_value(spec)?;
            let name = match spec {
                BoundTensorSpec::Cuda { name, .. } | BoundTensorSpec::Cpu { name, .. } => *name,
            };
            self.scratch_io_binding.bind_output(name, &val)?;
            keep_alive.push(val);
        }

        self.session.run_with_binding(&self.scratch_io_binding)?;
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
