use crate::cuda_driver::{f32_to_f16, CudaDriver, CudaEvent, CudaVramBuffer};
use crate::error::{AiError, Result};
use crate::manifest::{ChannelOrder, ModelManifestEntry, ModelsManifest, RifeInputLayout};
use crate::ort_ffi::{OnnxTensorElementDataType, OrtTensorMetadata};
use crate::session::{
    align_up, resolve_tensor_dtype, AdaptiveOrtSession, BoundTensorSpec, EpPolicy, SessionConfig,
};
use cuda_types::{CuDevicePtr, CuStreamHandle, TensorDtype};
use std::path::Path;
use std::sync::Arc;

#[inline]
fn dtype_bytes(dtype: TensorDtype) -> usize {
    match dtype {
        TensorDtype::Fp16 => 2,
        TensorDtype::Fp32 => 4,
    }
}

pub(crate) fn resolve_padded_dims(
    width: u32,
    height: u32,
    align_multiple: u32,
    static_hw: Option<(u32, u32)>,
    role: &str,
) -> Result<(u32, u32)> {
    if width == 0 || height == 0 {
        return Err(AiError::InvalidDimensions {
            width,
            height,
            reason: "dimensions must be non-zero".to_string(),
        });
    }
    if let Some((sw, sh)) = static_hw {
        if width > sw || height > sh {
            return Err(AiError::InvalidDimensions {
                width,
                height,
                reason: format!("input {width}x{height} exceeds static {role} model shape {sw}x{sh}"),
            });
        }
        return Ok((sw, sh));
    }
    Ok((
        align_up(width, align_multiple),
        align_up(height, align_multiple),
    ))
}

pub(crate) fn validate_run_inputs(
    padded_width: u32,
    padded_height: u32,
    static_hw: Option<(u32, u32)>,
    ptrs: &[CuDevicePtr],
    role: &str,
) -> Result<()> {
    if padded_width == 0 || padded_height == 0 {
        return Err(AiError::InvalidDimensions {
            width: padded_width,
            height: padded_height,
            reason: format!("{role} tensor dimensions must be non-zero"),
        });
    }
    if let Some((sw, sh)) = static_hw {
        if padded_width != sw || padded_height != sh {
            return Err(AiError::InvalidDimensions {
                width: padded_width,
                height: padded_height,
                reason: format!("{role} model expects static shape {sw}x{sh}"),
            });
        }
    }
    if ptrs.iter().any(|p| p.is_null()) {
        return Err(AiError::BufferTooSmall {
            expected: 1,
            actual: 0,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrFrameLayout {
    pub input_ptr: CuDevicePtr,
    pub output_ptr: CuDevicePtr,
    pub logical_width: u32,
    pub logical_height: u32,
    pub padded_width: u32,
    pub padded_height: u32,
    pub output_logical_width: u32,
    pub output_logical_height: u32,
    pub output_padded_width: u32,
    pub output_padded_height: u32,
    pub input_dtype: TensorDtype,
    pub output_dtype: TensorDtype,
    pub channel_order: ChannelOrder,
    pub scale: u32,
    pub align_multiple: u32,
}

#[derive(Debug, Clone)]
pub struct InferenceStats {
    pub active_ep: &'static str,
    pub gpu_ms: f32,
    pub host_ms: f32,
}

/// Zero-copy 2x Super-Resolution runner (SPAN / AnimeJaNai / RealESRGAN-Anime ONNX).
///
/// Allocates persistent GPU VRAM input/output tensors via `nvcuda.dll` (`cuMemAlloc_v2`)
/// and runs `IoBinding` directly on `CUdeviceptr`s sharing the caller's `CUstream`.
pub struct SrRunner {
    // Declared BEFORE VRAM buffers so IoBinding is released before cuMemFree_v2.
    session: AdaptiveOrtSession,
    driver: Arc<CudaDriver>,
    input_buf: CudaVramBuffer,
    output_buf: CudaVramBuffer,
    ev_start: CudaEvent,
    ev_end: CudaEvent,

    input_name: String,
    output_name: String,
    input_dtype: TensorDtype,
    output_dtype: TensorDtype,
    channel_order: ChannelOrder,
    scale: u32,
    align_multiple: u32,
    static_hw: Option<(u32, u32)>,
    current_layout: Option<SrFrameLayout>,
    last_gpu_ms: f32,
}

impl SrRunner {
    /// Opens the default SR model (`%LOCALAPPDATA%\danmaku-cuda-player\models\sr_2x.onnx`
    /// or `manifest.json` override) with `EpPolicy::TensorRtFirst`.
    pub fn load_default(stream: CuStreamHandle) -> Result<Self> {
        let manifest = ModelsManifest::load_default()?;
        let path = manifest.resolve_sr_path();
        Self::from_path(
            &path,
            manifest.sr.as_ref(),
            SessionConfig::with_stream(stream),
        )
    }

    pub fn from_path(
        model_path: &Path,
        manifest_entry: Option<&ModelManifestEntry>,
        config: SessionConfig,
    ) -> Result<Self> {
        let driver = CudaDriver::global()?;
        let session = AdaptiveOrtSession::load(model_path, config)?;
        let model_label = model_path.display().to_string();
        let insp = session.inspection();

        let in_meta = insp
            .inputs
            .first()
            .ok_or_else(|| AiError::ModelInspection {
                model: model_label.clone(),
                message: "model has zero inputs".to_string(),
            })?;
        let out_meta = insp
            .outputs
            .first()
            .ok_or_else(|| AiError::ModelInspection {
                model: model_label.clone(),
                message: "model has zero outputs".to_string(),
            })?;

        if in_meta.shape.len() != 4 || out_meta.shape.len() != 4 {
            return Err(AiError::UnsupportedSchema {
                model: model_label,
                message: format!(
                    "expected 4D NCHW tensors, got input {:?} and output {:?}",
                    in_meta.shape, out_meta.shape
                ),
            });
        }

        let input_dtype =
            resolve_tensor_dtype(in_meta, manifest_entry.and_then(|e| e.dtype), &model_label)?;
        let output_dtype =
            resolve_tensor_dtype(out_meta, manifest_entry.and_then(|e| e.dtype), &model_label)?;

        let channel_order = manifest_entry
            .and_then(|e| e.channel_order)
            .unwrap_or(ChannelOrder::Rgb);

        let scale = if in_meta.shape[2] > 0 && out_meta.shape[2] > 0 {
            let ratio = (out_meta.shape[2] / in_meta.shape[2]).max(1) as u32;
            manifest_entry.and_then(|e| e.scale).unwrap_or(ratio).max(1)
        } else {
            manifest_entry.and_then(|e| e.scale).unwrap_or(2).max(1)
        };

        let static_hw = if in_meta.shape[2] > 0 && in_meta.shape[3] > 0 {
            Some((in_meta.shape[3] as u32, in_meta.shape[2] as u32))
        } else {
            None
        };

        let align_multiple = manifest_entry
            .and_then(|e| e.align_multiple)
            .unwrap_or(16)
            .max(1);

        let input_name = in_meta.name.clone();
        let output_name = out_meta.name.clone();

        let input_buf = CudaVramBuffer::new(Arc::clone(&driver), 64)?;
        let output_buf = CudaVramBuffer::new(Arc::clone(&driver), 64)?;
        let ev_start = driver.create_event()?;
        let ev_end = driver.create_event()?;

        Ok(Self {
            session,
            driver,
            input_buf,
            output_buf,
            ev_start,
            ev_end,
            input_name,
            output_name,
            input_dtype,
            output_dtype,
            channel_order,
            scale,
            align_multiple,
            static_hw,
            current_layout: None,
            last_gpu_ms: 0.0,
        })
    }

    pub fn active_ep(&self) -> &'static str {
        self.session.active_ep()
    }

    pub fn input_dtype(&self) -> TensorDtype {
        self.input_dtype
    }

    pub fn output_dtype(&self) -> TensorDtype {
        self.output_dtype
    }

    pub fn channel_order(&self) -> ChannelOrder {
        self.channel_order
    }

    pub fn scale(&self) -> u32 {
        self.scale
    }

    pub fn align_multiple(&self) -> u32 {
        self.align_multiple
    }

    pub fn last_gpu_ms(&self) -> f32 {
        self.last_gpu_ms
    }

    pub fn current_layout(&self) -> Option<SrFrameLayout> {
        self.current_layout
    }

    pub fn padded_dims(&self, width: u32, height: u32) -> Result<(u32, u32)> {
        resolve_padded_dims(width, height, self.align_multiple, self.static_hw, "SR")
    }

    /// Ensures persistent VRAM input/output buffers are allocated for `width x height`
    /// (aligned up to `align_multiple`) and returns the exact pointers and tensor specs
    /// for `cuda-core` preprocessing/postprocessing kernels.
    pub fn prepare(&mut self, width: u32, height: u32) -> Result<SrFrameLayout> {
        let (padded_width, padded_height) = self.padded_dims(width, height)?;
        let out_w = width * self.scale;
        let out_h = height * self.scale;
        let out_pad_w = padded_width * self.scale;
        let out_pad_h = padded_height * self.scale;

        let in_bytes =
            3usize * padded_width as usize * padded_height as usize * dtype_bytes(self.input_dtype);
        let out_bytes =
            3usize * out_pad_w as usize * out_pad_h as usize * dtype_bytes(self.output_dtype);

        self.session.clear_bindings();
        let grew_in = self.input_buf.ensure_capacity(in_bytes)?;
        let grew_out = self.output_buf.ensure_capacity(out_bytes)?;
        if grew_in || grew_out {
            tracing::debug!(
                width,
                height,
                padded_width,
                padded_height,
                in_bytes,
                out_bytes,
                "Resized persistent SR VRAM buffers"
            );
        }

        let layout = SrFrameLayout {
            input_ptr: self.input_buf.ptr(),
            output_ptr: self.output_buf.ptr(),
            logical_width: width,
            logical_height: height,
            padded_width,
            padded_height,
            output_logical_width: out_w,
            output_logical_height: out_h,
            output_padded_width: out_pad_w,
            output_padded_height: out_pad_h,
            input_dtype: self.input_dtype,
            output_dtype: self.output_dtype,
            channel_order: self.channel_order,
            scale: self.scale,
            align_multiple: self.align_multiple,
        };
        self.current_layout = Some(layout);
        Ok(layout)
    }

    /// Executes 2x SR inference zero-copy on the persistent VRAM buffers prepared by `prepare()`.
    pub fn run(&mut self, stream: CuStreamHandle, sync_for_timing: bool) -> Result<InferenceStats> {
        let layout = self
            .current_layout
            .ok_or_else(|| AiError::InvalidDimensions {
                width: 0,
                height: 0,
                reason: "SrRunner::prepare() must be called before run()".to_string(),
            })?;
        self.run_with_ptrs(
            layout.input_ptr,
            layout.output_ptr,
            layout.padded_width,
            layout.padded_height,
            stream,
            sync_for_timing,
        )
    }

    /// Executes 2x SR inference zero-copy directly on caller-provided `CuDevicePtr` VRAM tensors
    /// shaped `[1, 3, padded_height, padded_width]` -> `[1, 3, padded_height * scale, padded_width * scale]`.
    pub fn run_with_ptrs(
        &mut self,
        input_ptr: CuDevicePtr,
        output_ptr: CuDevicePtr,
        padded_width: u32,
        padded_height: u32,
        stream: CuStreamHandle,
        sync_for_timing: bool,
    ) -> Result<InferenceStats> {
        validate_run_inputs(
            padded_width,
            padded_height,
            self.static_hw,
            &[input_ptr, output_ptr],
            "SR",
        )?;
        let in_shape = [1i64, 3, padded_height as i64, padded_width as i64];
        let out_h = (padded_height * self.scale) as i64;
        let out_w = (padded_width * self.scale) as i64;
        let out_shape = [1i64, 3, out_h, out_w];

        let in_bytes =
            3usize * padded_width as usize * padded_height as usize * dtype_bytes(self.input_dtype);
        let out_bytes = 3usize * out_w as usize * out_h as usize * dtype_bytes(self.output_dtype);

        let inputs = [BoundTensorSpec::Cuda {
            name: &self.input_name,
            ptr: input_ptr,
            byte_len: in_bytes,
            shape: &in_shape,
            elem_type: OnnxTensorElementDataType::from_tensor_dtype(self.input_dtype),
        }];
        let outputs = [BoundTensorSpec::Cuda {
            name: &self.output_name,
            ptr: output_ptr,
            byte_len: out_bytes,
            shape: &out_shape,
            elem_type: OnnxTensorElementDataType::from_tensor_dtype(self.output_dtype),
        }];

        let t0 = std::time::Instant::now();
        self.driver.ensure_current()?;
        if sync_for_timing {
            self.driver.record_event(&self.ev_start, stream)?;
        }

        self.session.run_bound(&inputs, &outputs)?;

        let mut gpu_ms = self.last_gpu_ms;
        if sync_for_timing {
            self.driver.record_event(&self.ev_end, stream)?;
            self.driver.synchronize_event(&self.ev_end)?;
            gpu_ms = self.driver.elapsed_ms(&self.ev_start, &self.ev_end)?;
            self.last_gpu_ms = gpu_ms;
        }
        let host_ms = t0.elapsed().as_secs_f32() * 1000.0;

        Ok(InferenceStats {
            active_ep: self.session.active_ep(),
            gpu_ms,
            host_ms,
        })
    }

    pub fn driver(&self) -> &Arc<CudaDriver> {
        &self.driver
    }

    pub fn session(&self) -> &AdaptiveOrtSession {
        &self.session
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RifeSchemaKind {
    /// Single `[1, 6, H, W]` input tensor containing `[frame0(3ch), frame1(3ch)]`.
    Concat6Ch,
    /// Two `[1, 3, H, W]` input tensors (`img0`, `img1`).
    Two3Ch,
}

#[derive(Debug, Clone)]
struct TimestepBindingSpec {
    name: String,
    elem_type: OnnxTensorElementDataType,
    shape: Vec<i64>,
    is_spatial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RifeFrameLayout {
    pub frame0_ptr: CuDevicePtr,
    pub frame1_ptr: CuDevicePtr,
    pub output_ptr: CuDevicePtr,
    pub logical_width: u32,
    pub logical_height: u32,
    pub padded_width: u32,
    pub padded_height: u32,
    pub input_dtype: TensorDtype,
    pub output_dtype: TensorDtype,
    pub channel_order: ChannelOrder,
    pub schema: RifeSchemaKind,
    pub align_multiple: u32,
    pub single_frame_bytes: usize,
}

/// Zero-copy RIFE frame interpolation runner (RIFE v4.25 / v4.26 ONNX).
///
/// Supports both single-input `[1, 6, H, W]` (+ optional `timestep`) and dual-input
/// `[1, 3, H, W]` + `[1, 3, H, W]` (+ optional `timestep`) ONNX graphs in FP16 or FP32,
/// enforcing dynamic alignment padding (default 64px) and running 100% zero-copy via `IoBinding`.
pub struct RifeRunner {
    // Declared BEFORE VRAM buffers so IoBinding is released before cuMemFree_v2.
    session: AdaptiveOrtSession,
    driver: Arc<CudaDriver>,
    input_buf_a: CudaVramBuffer,
    input_buf_b: CudaVramBuffer,
    output_buf: CudaVramBuffer,
    timestep_buf: CudaVramBuffer,
    ev_start: CudaEvent,
    ev_end: CudaEvent,

    schema: RifeSchemaKind,
    input_names: Vec<String>,
    output_name: String,
    timestep_spec: Option<TimestepBindingSpec>,
    input_dtype: TensorDtype,
    output_dtype: TensorDtype,
    channel_order: ChannelOrder,
    align_multiple: u32,
    static_hw: Option<(u32, u32)>,
    current_layout: Option<RifeFrameLayout>,
    cached_timestep_key: Option<(u32, u32, u32)>,
    last_gpu_ms: f32,
}

impl RifeRunner {
    pub fn load_default(stream: CuStreamHandle) -> Result<Self> {
        let manifest = ModelsManifest::load_default()?;
        let path = manifest.resolve_rife_path();
        Self::from_path(
            &path,
            manifest.rife.as_ref(),
            SessionConfig::with_stream(stream),
        )
    }

    pub fn from_path(
        model_path: &Path,
        manifest_entry: Option<&ModelManifestEntry>,
        config: SessionConfig,
    ) -> Result<Self> {
        let driver = CudaDriver::global()?;
        let session = AdaptiveOrtSession::load(model_path, config)?;
        let model_label = model_path.display().to_string();
        let insp = session.inspection();

        if insp.outputs.is_empty() {
            return Err(AiError::ModelInspection {
                model: model_label,
                message: "RIFE model has zero outputs".to_string(),
            });
        }

        // Partition inputs into 4D image inputs (channels == 3 or 6) vs scalar/spatial timestep input.
        let mut image_inputs: Vec<&OrtTensorMetadata> = Vec::new();
        let mut timestep_meta: Option<&OrtTensorMetadata> = None;

        for inp in &insp.inputs {
            let lower = inp.name.to_ascii_lowercase();
            let is_timestep_name =
                lower.contains("time") || lower == "t" || lower.contains("step") || lower == "ts";
            if inp.shape.len() == 4 && !is_timestep_name && inp.shape[1] != 1 {
                image_inputs.push(inp);
            } else {
                timestep_meta = Some(inp);
            }
        }

        let (schema, input_names) = if image_inputs.len() >= 2 {
            (
                RifeSchemaKind::Two3Ch,
                vec![image_inputs[0].name.clone(), image_inputs[1].name.clone()],
            )
        } else if image_inputs.len() == 1 {
            let ch = image_inputs[0].shape[1];
            if ch == 6 || manifest_entry.map(|e| e.rife_layout) == Some(RifeInputLayout::Concat6Ch)
            {
                (
                    RifeSchemaKind::Concat6Ch,
                    vec![image_inputs[0].name.clone()],
                )
            } else if ch == -1 {
                // Dynamic channel axis: honor manifest if provided, otherwise Concat6Ch.
                let layout = manifest_entry
                    .map(|e| e.rife_layout)
                    .unwrap_or(RifeInputLayout::Concat6Ch);
                match layout {
                    RifeInputLayout::Two3Ch => {
                        return Err(AiError::UnsupportedSchema {
                            model: model_label,
                            message:
                                "manifest specifies Two3Ch but ONNX graph only has 1 image input"
                                    .to_string(),
                        })
                    }
                    _ => (
                        RifeSchemaKind::Concat6Ch,
                        vec![image_inputs[0].name.clone()],
                    ),
                }
            } else {
                return Err(AiError::UnsupportedSchema {
                    model: model_label,
                    message: format!(
                        "unexpected channel count {ch} on single image input `{}`",
                        image_inputs[0].name
                    ),
                });
            }
        } else {
            return Err(AiError::UnsupportedSchema {
                model: model_label,
                message: format!(
                    "could not detect RIFE image inputs from metadata: {:?}",
                    insp.inputs
                ),
            });
        };

        let primary_in = image_inputs[0];
        let out_meta = &insp.outputs[0];

        let input_dtype = resolve_tensor_dtype(
            primary_in,
            manifest_entry.and_then(|e| e.dtype),
            &model_label,
        )?;
        let output_dtype =
            resolve_tensor_dtype(out_meta, manifest_entry.and_then(|e| e.dtype), &model_label)?;

        let channel_order = manifest_entry
            .and_then(|e| e.channel_order)
            .unwrap_or(ChannelOrder::Rgb);

        let static_hw = if primary_in.shape[2] > 0 && primary_in.shape[3] > 0 {
            Some((primary_in.shape[3] as u32, primary_in.shape[2] as u32))
        } else {
            None
        };

        // RIFE v4.x multi-scale IFNet pyramid requires padding to a multiple of 32/64.
        // Default to 64 so both standard and scale=0.5 / UHD RIFE models execute safely.
        let align_multiple = manifest_entry
            .and_then(|e| e.align_multiple)
            .unwrap_or(64)
            .max(1);

        let timestep_spec = timestep_meta.map(|tm| {
            let norm_shape: Vec<i64> = tm
                .shape
                .iter()
                .map(|&d| if d <= 0 { 1 } else { d })
                .collect();
            let is_spatial = tm.shape.len() == 4
                && (tm.shape[2] <= 0 || tm.shape[2] > 1 || tm.shape[3] <= 0 || tm.shape[3] > 1);
            TimestepBindingSpec {
                name: tm.name.clone(),
                elem_type: tm.element_type,
                shape: norm_shape,
                is_spatial,
            }
        });

        let output_name = out_meta.name.clone();
        let input_buf_a = CudaVramBuffer::new(Arc::clone(&driver), 64)?;
        let input_buf_b = CudaVramBuffer::new(Arc::clone(&driver), 64)?;
        let output_buf = CudaVramBuffer::new(Arc::clone(&driver), 64)?;
        let timestep_buf = CudaVramBuffer::new(Arc::clone(&driver), 256)?;
        let ev_start = driver.create_event()?;
        let ev_end = driver.create_event()?;

        Ok(Self {
            session,
            driver,
            input_buf_a,
            input_buf_b,
            output_buf,
            timestep_buf,
            ev_start,
            ev_end,
            schema,
            input_names,
            output_name,
            timestep_spec,
            input_dtype,
            output_dtype,
            channel_order,
            align_multiple,
            static_hw,
            current_layout: None,
            cached_timestep_key: None,
            last_gpu_ms: 0.0,
        })
    }

    pub fn active_ep(&self) -> &'static str {
        self.session.active_ep()
    }

    pub fn schema(&self) -> RifeSchemaKind {
        self.schema
    }

    pub fn input_dtype(&self) -> TensorDtype {
        self.input_dtype
    }

    pub fn output_dtype(&self) -> TensorDtype {
        self.output_dtype
    }

    pub fn channel_order(&self) -> ChannelOrder {
        self.channel_order
    }

    pub fn align_multiple(&self) -> u32 {
        self.align_multiple
    }

    pub fn last_gpu_ms(&self) -> f32 {
        self.last_gpu_ms
    }

    pub fn current_layout(&self) -> Option<RifeFrameLayout> {
        self.current_layout
    }

    pub fn padded_dims(&self, width: u32, height: u32) -> Result<(u32, u32)> {
        resolve_padded_dims(width, height, self.align_multiple, self.static_hw, "RIFE")
    }

    /// Allocates/grows persistent VRAM buffers for `(width, height)` padded to `align_multiple`.
    ///
    /// For `Concat6Ch` models (`[1, 6, H, W]`), `frame0_ptr` points to offset `0` and
    /// `frame1_ptr` points directly to offset `3 * H * W * elem_bytes` inside the single
    /// contiguous 6-channel VRAM buffer, so `cuda-core` writes both frames directly with zero extra copy.
    pub fn prepare(&mut self, width: u32, height: u32) -> Result<RifeFrameLayout> {
        let (padded_width, padded_height) = self.padded_dims(width, height)?;
        let single_frame_bytes =
            3usize * padded_width as usize * padded_height as usize * dtype_bytes(self.input_dtype);
        let out_bytes = 3usize
            * padded_width as usize
            * padded_height as usize
            * dtype_bytes(self.output_dtype);

        self.session.clear_bindings();
        let (frame0_ptr, frame1_ptr) = match self.schema {
            RifeSchemaKind::Concat6Ch => {
                self.input_buf_a.ensure_capacity(single_frame_bytes * 2)?;
                let base = self.input_buf_a.ptr();
                (base, CuDevicePtr(base.0 + single_frame_bytes as u64))
            }
            RifeSchemaKind::Two3Ch => {
                self.input_buf_a.ensure_capacity(single_frame_bytes)?;
                self.input_buf_b.ensure_capacity(single_frame_bytes)?;
                (self.input_buf_a.ptr(), self.input_buf_b.ptr())
            }
        };

        self.output_buf.ensure_capacity(out_bytes)?;

        if let Some(ts) = &self.timestep_spec {
            if ts.is_spatial {
                let elem_sz = ts.elem_type.byte_size().unwrap_or(4);
                let ts_bytes = padded_width as usize * padded_height as usize * elem_sz;
                self.timestep_buf.ensure_capacity(ts_bytes)?;
            }
        }

        let layout = RifeFrameLayout {
            frame0_ptr,
            frame1_ptr,
            output_ptr: self.output_buf.ptr(),
            logical_width: width,
            logical_height: height,
            padded_width,
            padded_height,
            input_dtype: self.input_dtype,
            output_dtype: self.output_dtype,
            channel_order: self.channel_order,
            schema: self.schema,
            align_multiple: self.align_multiple,
            single_frame_bytes,
        };
        self.current_layout = Some(layout);
        Ok(layout)
    }

    /// Runs zero-copy RIFE interpolation using the persistent VRAM buffers prepared by `prepare()`.
    pub fn run(
        &mut self,
        timestep: f32,
        stream: CuStreamHandle,
        sync_for_timing: bool,
    ) -> Result<InferenceStats> {
        let layout = self
            .current_layout
            .ok_or_else(|| AiError::InvalidDimensions {
                width: 0,
                height: 0,
                reason: "RifeRunner::prepare() must be called before run()".to_string(),
            })?;
        self.run_with_ptrs(
            layout.frame0_ptr,
            layout.frame1_ptr,
            layout.output_ptr,
            layout.padded_width,
            layout.padded_height,
            timestep,
            stream,
            sync_for_timing,
        )
    }

    /// Runs zero-copy RIFE interpolation from caller-provided `[1, 3, padded_h, padded_w]`
    /// VRAM pointers `frame0_ptr` and `frame1_ptr` into `output_ptr`.
    pub fn run_with_ptrs(
        &mut self,
        frame0_ptr: CuDevicePtr,
        frame1_ptr: CuDevicePtr,
        output_ptr: CuDevicePtr,
        padded_width: u32,
        padded_height: u32,
        timestep: f32,
        stream: CuStreamHandle,
        sync_for_timing: bool,
    ) -> Result<InferenceStats> {
        validate_run_inputs(
            padded_width,
            padded_height,
            self.static_hw,
            &[frame0_ptr, frame1_ptr, output_ptr],
            "RIFE",
        )?;
        self.driver.ensure_current()?;

        let single_bytes =
            3usize * padded_width as usize * padded_height as usize * dtype_bytes(self.input_dtype);
        let out_bytes = 3usize
            * padded_width as usize
            * padded_height as usize
            * dtype_bytes(self.output_dtype);

        let t0 = std::time::Instant::now();
        if sync_for_timing {
            self.driver.record_event(&self.ev_start, stream)?;
        }

        // Upload scalar/spatial timestep tensor to CUDA VRAM only when changed.
        let mut ts_shape_override: Option<(Vec<i64>, usize)> = None;
        if let Some(ts) = &self.timestep_spec {
            let key = (timestep.to_bits(), padded_width, padded_height);
            let elem_count: usize = if ts.is_spatial {
                padded_width as usize * padded_height as usize
            } else {
                ts.shape
                    .iter()
                    .map(|&d| d.max(1) as usize)
                    .product::<usize>()
                    .max(1)
            };
            let shape = if ts.is_spatial {
                vec![1i64, 1, padded_height as i64, padded_width as i64]
            } else {
                ts.shape.clone()
            };
            let byte_len = elem_count * ts.elem_type.byte_size().unwrap_or(4);
            if self.cached_timestep_key != Some(key) {
                self.timestep_buf.ensure_capacity(byte_len)?;
                match ts.elem_type {
                    OnnxTensorElementDataType::Float16 => {
                        let data = vec![f32_to_f16(timestep); elem_count];
                        self.driver
                            .memcpy_htod_async(self.timestep_buf.ptr(), &data, stream)?;
                    }
                    OnnxTensorElementDataType::Int64 => {
                        let data = vec![timestep.round() as i64; elem_count];
                        self.driver
                            .memcpy_htod_async(self.timestep_buf.ptr(), &data, stream)?;
                    }
                    _ => {
                        let data = vec![timestep; elem_count];
                        self.driver
                            .memcpy_htod_async(self.timestep_buf.ptr(), &data, stream)?;
                    }
                }
                self.cached_timestep_key = Some(key);
            }
            ts_shape_override = Some((shape, byte_len));
        }

        let in_elem = OnnxTensorElementDataType::from_tensor_dtype(self.input_dtype);
        let out_elem = OnnxTensorElementDataType::from_tensor_dtype(self.output_dtype);
        let out_shape = [1i64, 3, padded_height as i64, padded_width as i64];

        let mut inputs: Vec<BoundTensorSpec<'_>> = Vec::with_capacity(3);
        let shape_6ch = [1i64, 6, padded_height as i64, padded_width as i64];
        let shape_3ch = [1i64, 3, padded_height as i64, padded_width as i64];

        match self.schema {
            RifeSchemaKind::Concat6Ch => {
                // If caller passed non-contiguous frame0/frame1, coalesce on GPU stream.
                let expected_contig_f1 = CuDevicePtr(frame0_ptr.0 + single_bytes as u64);
                let bound_ptr = if frame1_ptr == expected_contig_f1 {
                    frame0_ptr
                } else {
                    self.input_buf_a.ensure_capacity(single_bytes * 2)?;
                    let dst0 = self.input_buf_a.ptr();
                    let dst1 = CuDevicePtr(dst0.0 + single_bytes as u64);
                    self.driver
                        .memcpy_dtod_async(dst0, frame0_ptr, single_bytes, stream)?;
                    self.driver
                        .memcpy_dtod_async(dst1, frame1_ptr, single_bytes, stream)?;
                    dst0
                };
                inputs.push(BoundTensorSpec::Cuda {
                    name: &self.input_names[0],
                    ptr: bound_ptr,
                    byte_len: single_bytes * 2,
                    shape: &shape_6ch,
                    elem_type: in_elem,
                });
            }
            RifeSchemaKind::Two3Ch => {
                inputs.push(BoundTensorSpec::Cuda {
                    name: &self.input_names[0],
                    ptr: frame0_ptr,
                    byte_len: single_bytes,
                    shape: &shape_3ch,
                    elem_type: in_elem,
                });
                inputs.push(BoundTensorSpec::Cuda {
                    name: &self.input_names[1],
                    ptr: frame1_ptr,
                    byte_len: single_bytes,
                    shape: &shape_3ch,
                    elem_type: in_elem,
                });
            }
        }

        if let (Some(ts), Some((ts_shape, ts_bytes))) = (&self.timestep_spec, &ts_shape_override) {
            inputs.push(BoundTensorSpec::Cuda {
                name: &ts.name,
                ptr: self.timestep_buf.ptr(),
                byte_len: *ts_bytes,
                shape: ts_shape,
                elem_type: ts.elem_type,
            });
        }

        let outputs = [BoundTensorSpec::Cuda {
            name: &self.output_name,
            ptr: output_ptr,
            byte_len: out_bytes,
            shape: &out_shape,
            elem_type: out_elem,
        }];

        self.session.run_bound(&inputs, &outputs)?;

        let mut gpu_ms = self.last_gpu_ms;
        if sync_for_timing {
            self.driver.record_event(&self.ev_end, stream)?;
            self.driver.synchronize_event(&self.ev_end)?;
            gpu_ms = self.driver.elapsed_ms(&self.ev_start, &self.ev_end)?;
            self.last_gpu_ms = gpu_ms;
        }
        let host_ms = t0.elapsed().as_secs_f32() * 1000.0;

        Ok(InferenceStats {
            active_ep: self.session.active_ep(),
            gpu_ms,
            host_ms,
        })
    }

    pub fn driver(&self) -> &Arc<CudaDriver> {
        &self.driver
    }

    pub fn session(&self) -> &AdaptiveOrtSession {
        &self.session
    }
}

/// Convenience helper returning `(sr_ep_policy, rife_ep_policy)` with TensorRT-first defaults.
pub fn default_ep_policy() -> EpPolicy {
    EpPolicy::TensorRtFirst
}
