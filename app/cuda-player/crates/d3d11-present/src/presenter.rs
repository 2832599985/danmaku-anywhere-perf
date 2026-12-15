//! Zero-copy CUDA-D3D11 interop presenter (`cuGraphicsD3D11RegisterResource` ->
//! `cuMemcpy2DAsync_v2` into mapped CUDA array -> HLSL fullscreen aspect-preserving quad render).

use crate::cuda_interop::{
    CuGraphicsD3D11Resource, NvCudaApi, CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD,
};
use crate::error::{D3d11Error, Result};
use crate::host::{create_offscreen_target, AdapterInfo, D3D11Host};
use crate::screenshot::{capture_cuda_rgba8, capture_texture_rgba, CapturedFrame};
use bytemuck::{Pod, Zeroable};
use cuda_types::{CuContextHandle, CuDevicePtr, CuStreamHandle};
use std::ffi::CStr;
use std::sync::Arc;
use windows::core::{s, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE,
    D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD, D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

const VIDEO_QUAD_HLSL: &str = r#"
cbuffer VideoTransform : register(b0) {
    float2 ndc_scale;
    float2 _pad;
};

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint vid : SV_VertexID) {
    float2 pos;
    float2 uv;
    if (vid == 0) {
        pos = float2(-1.0, 1.0);
        uv  = float2(0.0, 0.0);
    } else if (vid == 1) {
        pos = float2(1.0, 1.0);
        uv  = float2(1.0, 0.0);
    } else if (vid == 2) {
        pos = float2(-1.0, -1.0);
        uv  = float2(0.0, 1.0);
    } else {
        pos = float2(1.0, -1.0);
        uv  = float2(1.0, 1.0);
    }
    VSOut o;
    o.pos = float4(pos * ndc_scale, 0.0, 1.0);
    o.uv  = uv;
    return o;
}

Texture2D<float4> videoTex : register(t0);
SamplerState videoSampler : register(s0);

float4 PSMain(VSOut input) : SV_TARGET {
    // The interop texture has no mip chain. Average the actual pixel footprint
    // when supersampling (e.g. 8K -> 1080p), rather than dropping thin lines.
    uint w, h;
    videoTex.GetDimensions(w, h);
    float2 footprint = abs(float2(ddx(input.uv.x), ddy(input.uv.y)));
    float ratio = max(footprint.x * w, footprint.y * h);
    if (ratio <= 1.25)
        return float4(videoTex.SampleLevel(videoSampler, input.uv, 0).rgb, 1.0);
    int side = min(4, max(2, (int)ceil(ratio * 0.5 - 0.005)));
    float3 sum = 0.0;
    [loop] for (int y = 0; y < side; ++y) {
        [loop] for (int x = 0; x < side; ++x) {
            float2 offset = ((float2(x, y) + 0.5) / side - 0.5) * footprint;
            sum += videoTex.SampleLevel(videoSampler, input.uv + offset, 0).rgb;
        }
    }
    return float4(sum / (side * side), 1.0);
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct VideoConstants {
    ndc_scale: [f32; 2],
    _pad: [f32; 2],
}

/// Computes aspect-ratio-preserving NDC scale `(scale_x, scale_y)` for letterboxing/pillarboxing
/// inside `(target_w, target_h)`.
#[inline]
pub fn compute_aspect_ndc_scale(
    video_w: u32,
    video_h: u32,
    target_w: u32,
    target_h: u32,
) -> [f32; 2] {
    if video_w == 0 || video_h == 0 || target_w == 0 || target_h == 0 {
        return [1.0, 1.0];
    }
    let video_aspect = (video_w as f32) / (video_h as f32);
    let target_aspect = (target_w as f32) / (target_h as f32);
    if (video_aspect - target_aspect).abs() < 1e-5 {
        [1.0, 1.0]
    } else if video_aspect > target_aspect {
        [1.0, target_aspect / video_aspect]
    } else {
        [video_aspect / target_aspect, 1.0]
    }
}

struct RegisteredInteropTexture {
    width: u32,
    height: u32,
    // Drop `cuda_resource` (cuGraphicsUnregisterResource) before D3D11 views/texture.
    cuda_resource: CuGraphicsD3D11Resource,
    srv: ID3D11ShaderResourceView,
    texture: ID3D11Texture2D,
}

struct RenderPipeline {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
}

/// Zero-copy CUDA -> D3D11 video presenter supporting both embedded DirectComposition behind
/// WebView2 and headless offscreen rendering.
pub struct CudaD3D11Presenter {
    cuda: Arc<NvCudaApi>,
    cuda_ctx: CuContextHandle,
    cuda_device: i32,
    owns_primary_ctx: bool,
    // Drop `interop` before `host` so cuGraphicsUnregisterResource runs while D3D11Device is alive.
    interop: Option<RegisteredInteropTexture>,
    pipeline: RenderPipeline,
    host: D3D11Host,
}

// SAFETY: `host`, `interop`, and `cuda` are all thread-safe when synchronized under `&mut self`
// and `cuCtxSetCurrent` is invoked before every CUDA call.
unsafe impl Send for CudaD3D11Presenter {}

impl CudaD3D11Presenter {
    /// Creates an embedded DirectComposition presenter attached to a borderless click-through child
    /// `HWND` positioned behind Tauri WebView2 (`HWND_BOTTOM`).
    pub fn new_composition(
        parent_hwnd: isize,
        width: u32,
        height: u32,
        cuda_ctx: Option<CuContextHandle>,
    ) -> Result<Self> {
        let host = D3D11Host::new_composition(parent_hwnd, width, height)?;
        Self::from_host(host, cuda_ctx)
    }

    /// Creates a headless offscreen D3D11 presenter for automated tests and benchmarking.
    pub fn new_offscreen(
        width: u32,
        height: u32,
        cuda_ctx: Option<CuContextHandle>,
    ) -> Result<Self> {
        let host = D3D11Host::new_offscreen(width, height)?;
        Self::from_host(host, cuda_ctx)
    }

    /// Wraps an existing `D3D11Host` and binds CUDA-D3D11 interop to the matching NVIDIA device.
    pub fn from_host(host: D3D11Host, cuda_ctx: Option<CuContextHandle>) -> Result<Self> {
        let cuda = NvCudaApi::global()?;
        let cuda_device = cuda.d3d11_get_device(&host.d3d().adapter)?;
        let (cuda_ctx, owns_primary_ctx) = match cuda_ctx {
            Some(ctx) if !ctx.as_ptr().is_null() => (ctx, false),
            _ => (cuda.primary_ctx_retain(cuda_device)?, true),
        };
        cuda.ctx_set_current(cuda_ctx)?;

        let pipeline = create_render_pipeline(&host.d3d().device)?;

        tracing::info!(
            adapter = %host.d3d().adapter_info.description,
            cuda_device,
            composition = host.is_composition(),
            size = ?host.size(),
            "initialized CudaD3D11Presenter"
        );

        Ok(Self {
            cuda,
            cuda_ctx,
            cuda_device,
            owns_primary_ctx,
            interop: None,
            pipeline,
            host,
        })
    }

    pub fn host(&self) -> &D3D11Host {
        &self.host
    }

    pub fn adapter_info(&self) -> &AdapterInfo {
        &self.host.d3d().adapter_info
    }

    pub fn cuda_api(&self) -> &Arc<NvCudaApi> {
        &self.cuda
    }

    pub fn cuda_context(&self) -> CuContextHandle {
        self.cuda_ctx
    }

    pub fn cuda_device(&self) -> i32 {
        self.cuda_device
    }

    pub fn viewport_size(&self) -> (u32, u32) {
        self.host.size()
    }

    pub fn video_size(&self) -> Option<(u32, u32)> {
        self.interop.as_ref().map(|i| (i.width, i.height))
    }

    /// Updates the caller CUDA primary context handle used during `present_cuda_rgba8`.
    pub fn set_cuda_context(&mut self, ctx: CuContextHandle) -> Result<()> {
        if ctx.as_ptr().is_null() {
            return Err(D3d11Error::NullDevicePointer);
        }
        if ctx == self.cuda_ctx {
            return Ok(());
        }
        // Re-register interop texture if already created under a different context handle.
        let prev_dims = self.interop.as_ref().map(|i| (i.width, i.height));
        if self.interop.is_some() {
            self.unbind_shader_resources();
            self.interop = None;
        }
        if self.owns_primary_ctx {
            let _ = self.cuda.primary_ctx_release(self.cuda_device);
            self.owns_primary_ctx = false;
        }
        self.cuda_ctx = ctx;
        self.cuda.ctx_set_current(self.cuda_ctx)?;
        if let Some((w, h)) = prev_dims {
            self.ensure_interop_texture(w, h)?;
        }
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.host.resize(width, height)
    }

    /// Rebuilds the D3D11 device, DirectComposition/offscreen host, and render pipeline after a
    /// DXGI device-lost error (`DXGI_ERROR_DEVICE_REMOVED`/`RESET`/`HUNG`/`DRIVER_INTERNAL_ERROR`).
    /// Note that any previously registered video frame must be re-presented via `present_cuda_rgba8`.
    pub fn recover_after_device_lost(&mut self) -> Result<()> {
        self.unbind_shader_resources();
        // Drop CUDA graphics interop before tearing down old D3D11 device.
        self.interop = None;

        self.host.recreate_after_device_lost()?;

        let new_cuda_device = self.cuda.d3d11_get_device(&self.host.d3d().adapter)?;
        if self.owns_primary_ctx {
            if new_cuda_device != self.cuda_device {
                // Retain the new device context BEFORE releasing the old one so a shared
                // primary context refcount never drops to 0 if both map to the same device.
                let new_ctx = self.cuda.primary_ctx_retain(new_cuda_device)?;
                let old_dev = self.cuda_device;
                self.cuda_device = new_cuda_device;
                self.cuda_ctx = new_ctx;
                let _ = self.cuda.primary_ctx_release(old_dev);
            }
        } else {
            self.cuda_device = new_cuda_device;
        }
        self.cuda.ctx_set_current(self.cuda_ctx)?;

        self.pipeline = create_render_pipeline(&self.host.d3d().device)?;

        tracing::warn!(
            adapter = %self.host.d3d().adapter_info.description,
            cuda_device = self.cuda_device,
            composition = self.host.is_composition(),
            size = ?self.host.size(),
            "recovered CudaD3D11Presenter after device lost"
        );
        Ok(())
    }

    /// Unregisters any retained CUDA-D3D11 interop frame, clears the target to opaque black
    /// `(0, 0, 0, 1)`, and presents.
    pub fn clear_black(&mut self, sync_interval: u32) -> Result<()> {
        if self.interop.is_some() {
            self.unbind_shader_resources();
            // SAFETY: Flush ensures D3D11 drops references before unregistering/releasing texture.
            unsafe {
                self.host.d3d().context.Flush();
            }
            self.interop = None;
        }
        let d3d = self.host.d3d();
        let rtv = self.host.rtv()?.clone();
        // SAFETY: Clears swapchain/offscreen RTV to opaque black.
        unsafe {
            d3d.context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            d3d.context.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]);
        }
        self.host.present(sync_interval)
    }

    #[inline]
    pub fn has_interop_frame(&self) -> bool {
        self.interop.is_some()
    }

    /// Ensures an `ID3D11Texture2D` (`R8G8B8A8_UNORM`, `SHADER_RESOURCE | RENDER_TARGET`) is
    /// registered with CUDA (`CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD`) for `(width, height)`.
    /// Re-registers cleanly whenever video output dimensions change (e.g. toggling 2x SR).
    pub fn ensure_interop_texture(&mut self, width: u32, height: u32) -> Result<()> {
        if width == 0 || height == 0 {
            return Err(D3d11Error::InvalidDimensions { width, height });
        }
        if let Some(existing) = &self.interop {
            if existing.width == width && existing.height == height {
                return Ok(());
            }
        }

        // Unbind SRV and unregister previous CUDA resource before creating the new texture.
        if self.interop.is_some() {
            self.unbind_shader_resources();
            // SAFETY: Flush ensures D3D11 drops references before unregistering/releasing texture.
            unsafe {
                self.host.d3d().context.Flush();
            }
            self.interop = None;
        }

        let d3d = self.host.d3d();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: Creates GPU-only R8G8B8A8_UNORM texture for CUDA interop & D3D11 sampling.
        unsafe { d3d.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(|e| D3d11Error::win32("ID3D11Device::CreateTexture2D(interop)", e))?;
        let texture = texture.ok_or_else(|| {
            D3d11Error::win32(
                "CreateTexture2D(interop) returned null",
                windows::core::Error::empty(),
            )
        })?;

        let mut srv: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: Creates default SRV over the interop texture.
        unsafe { d3d.device.CreateShaderResourceView(&texture, None, Some(&mut srv)) }
            .map_err(|e| D3d11Error::win32("ID3D11Device::CreateShaderResourceView", e))?;
        let srv = srv.ok_or_else(|| {
            D3d11Error::win32(
                "CreateShaderResourceView returned null",
                windows::core::Error::empty(),
            )
        })?;

        let cuda_resource = CuGraphicsD3D11Resource::register_texture(
            Arc::clone(&self.cuda),
            self.cuda_ctx,
            &texture,
            CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD,
        )?;

        tracing::debug!(width, height, "registered CUDA-D3D11 interop texture");
        self.interop = Some(RegisteredInteropTexture {
            width,
            height,
            cuda_resource,
            srv,
            texture,
        });
        Ok(())
    }

    /// Zero-copy presents a CUDA RGBA8 VRAM frame (`device_ptr`) onto the DXGI backbuffer or
    /// offscreen render target with aspect-ratio-preserving letterboxing and opaque black bars.
    pub fn present_cuda_rgba8(
        &mut self,
        device_ptr: CuDevicePtr,
        width: u32,
        height: u32,
        pitch_bytes: usize,
        stream: CuStreamHandle,
        sync_interval: u32,
    ) -> Result<()> {
        let effective_pitch = if pitch_bytes == 0 {
            (width as usize) * 4
        } else {
            pitch_bytes
        };

        self.ensure_interop_texture(width, height)?;

        {
            let interop = self.interop.as_mut().expect("interop ensured above");
            self.cuda.copy_device_rgba8_to_registered_texture(
                self.cuda_ctx,
                &mut interop.cuda_resource,
                device_ptr,
                width,
                height,
                effective_pitch,
                stream,
            )?;
        }

        self.render_interop_quad_and_present(sync_interval)
    }

    /// Re-renders the latest registered video texture (useful when the window resizes while paused).
    pub fn re_present_last(&mut self, sync_interval: u32) -> Result<bool> {
        if self.interop.is_none() {
            return Ok(false);
        }
        self.render_interop_quad_and_present(sync_interval)?;
        Ok(true)
    }

    fn render_interop_quad_and_present(&mut self, sync_interval: u32) -> Result<()> {
        let (target_w, target_h) = self.host.size();
        let (video_w, video_h, srv) = {
            let interop = self
                .interop
                .as_ref()
                .ok_or(D3d11Error::NoFrameAvailable)?;
            (interop.width, interop.height, interop.srv.clone())
        };

        let rtv = self.host.rtv()?.clone();
        self.render_quad_to_rtv(&srv, video_w, video_h, &rtv, target_w, target_h)?;
        self.host.present(sync_interval)
    }

    fn render_quad_to_rtv(
        &self,
        srv: &ID3D11ShaderResourceView,
        video_w: u32,
        video_h: u32,
        rtv: &ID3D11RenderTargetView,
        target_w: u32,
        target_h: u32,
    ) -> Result<()> {
        let d3d = self.host.d3d();
        let scale = compute_aspect_ndc_scale(video_w, video_h, target_w, target_h);

        update_constant_buffer(
            &d3d.context,
            &self.pipeline.cb,
            &VideoConstants {
                ndc_scale: scale,
                _pad: [0.0, 0.0],
            },
        )?;

        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: target_w as f32,
            Height: target_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        // SAFETY: Standard D3D11 fullscreen quad draw pass over the registered video SRV.
        unsafe {
            d3d.context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            d3d.context.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0]);
            d3d.context.RSSetViewports(Some(&[viewport]));
            d3d.context.RSSetState(&self.pipeline.rasterizer);

            d3d.context.IASetInputLayout(None);
            d3d.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);

            d3d.context.VSSetShader(&self.pipeline.vs, None);
            d3d.context
                .VSSetConstantBuffers(0, Some(&[Some(self.pipeline.cb.clone())]));
            d3d.context.PSSetShader(&self.pipeline.ps, None);
            d3d.context
                .PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            d3d.context
                .PSSetSamplers(0, Some(&[Some(self.pipeline.sampler.clone())]));

            d3d.context.Draw(4, 0);

            // Unbind SRV after drawing so subsequent CUDA map does not contend with D3D11 binding.
            d3d.context.PSSetShaderResources(0, Some(&[None]));
        }
        Ok(())
    }

    /// Captures the latest video texture directly at native video resolution (`R8G8B8A8_UNORM`)
    /// without letterbox bars or WebView2 involvement.
    pub fn capture_video_screenshot(&self) -> Result<CapturedFrame> {
        let interop = self
            .interop
            .as_ref()
            .ok_or(D3d11Error::NoFrameAvailable)?;
        let d3d = self.host.d3d();
        capture_texture_rgba(&d3d.device, &d3d.context, &interop.texture)
    }

    /// Captures the latest rendered target (`B8G8R8A8_UNORM`, including letterboxing).
    ///
    /// In DirectComposition (`DXGI_SWAP_EFFECT_FLIP_DISCARD`) mode, DXGI rotates/discards
    /// swapchain buffer 0 upon `Present()`, so when an interop frame is registered this renders
    /// the current video quad cleanly to an offscreen `B8G8R8A8_UNORM` surface at `host.size()`.
    pub fn capture_output_screenshot(&self) -> Result<CapturedFrame> {
        if self.host.is_composition() {
            if let Some(interop) = &self.interop {
                let (target_w, target_h) = self.host.size();
                if target_w == 0 || target_h == 0 {
                    return Err(D3d11Error::InvalidDimensions {
                        width: target_w,
                        height: target_h,
                    });
                }
                let d3d = self.host.d3d();
                let (off_tex, off_rtv) = create_offscreen_target(&d3d.device, target_w, target_h)?;
                self.render_quad_to_rtv(
                    &interop.srv,
                    interop.width,
                    interop.height,
                    &off_rtv,
                    target_w,
                    target_h,
                )?;
                // SAFETY: Unbinds temporary RTV before staging readback.
                unsafe {
                    d3d.context.OMSetRenderTargets(None, None);
                }
                return capture_texture_rgba(&d3d.device, &d3d.context, &off_tex);
            }
        }
        let texture = self
            .host
            .target_texture()
            .ok_or(D3d11Error::NoFrameAvailable)?;
        let d3d = self.host.d3d();
        capture_texture_rgba(&d3d.device, &d3d.context, texture)
    }

    /// Captures an RGBA8 frame directly from a caller CUDA VRAM pointer using this presenter's
    /// CUDA driver handle and bound primary context.
    pub fn capture_cuda_rgba8(
        &self,
        device_ptr: CuDevicePtr,
        width: u32,
        height: u32,
        pitch_bytes: usize,
        stream: CuStreamHandle,
    ) -> Result<CapturedFrame> {
        capture_cuda_rgba8(
            &self.cuda,
            self.cuda_ctx,
            device_ptr,
            width,
            height,
            pitch_bytes,
            stream,
        )
    }

    fn unbind_shader_resources(&self) {
        // SAFETY: Clears bound SRV slot 0 on the immediate context.
        unsafe {
            self.host.d3d().context.PSSetShaderResources(0, Some(&[None]));
        }
    }
}

impl Drop for CudaD3D11Presenter {
    fn drop(&mut self) {
        self.unbind_shader_resources();
        // Drop CUDA graphics resource BEFORE releasing primary CUDA context or D3D11 device.
        self.interop = None;
        if self.owns_primary_ctx {
            let _ = self.cuda.primary_ctx_release(self.cuda_device);
            self.owns_primary_ctx = false;
        }
    }
}

fn compile_hlsl(entry: PCSTR, target: PCSTR, stage: &'static str) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut err_blob: Option<ID3DBlob> = None;
    let src = VIDEO_QUAD_HLSL.as_bytes();
    // SAFETY: Compiles embedded HLSL source via d3dcompiler_47.dll (`D3DCompile`).
    let hr = unsafe {
        D3DCompile(
            src.as_ptr() as *const core::ffi::c_void,
            src.len(),
            s!("video_quad.hlsl"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut err_blob),
        )
    };
    if let Err(e) = hr {
        let msg = err_blob
            .as_ref()
            .map(|b| unsafe {
                let ptr = b.GetBufferPointer() as *const core::ffi::c_char;
                if ptr.is_null() {
                    e.to_string()
                } else {
                    CStr::from_ptr(ptr).to_string_lossy().into_owned()
                }
            })
            .unwrap_or_else(|| e.to_string());
        return Err(D3d11Error::ShaderCompile {
            stage,
            message: msg,
        });
    }
    let blob = code.ok_or_else(|| D3d11Error::ShaderCompile {
        stage,
        message: "D3DCompile returned null bytecode blob".to_string(),
    })?;
    // SAFETY: GetBufferPointer/GetBufferSize return the compiled DXBC bytecode slice.
    let bytes = unsafe {
        let ptr = blob.GetBufferPointer() as *const u8;
        let len = blob.GetBufferSize();
        std::slice::from_raw_parts(ptr, len).to_vec()
    };
    Ok(bytes)
}

fn create_render_pipeline(device: &ID3D11Device) -> Result<RenderPipeline> {
    let vs_bytes = compile_hlsl(s!("VSMain"), s!("vs_5_0"), "VSMain")?;
    let ps_bytes = compile_hlsl(s!("PSMain"), s!("ps_5_0"), "PSMain")?;

    let mut vs: Option<ID3D11VertexShader> = None;
    // SAFETY: vs_bytes contains compiled vs_5_0 DXBC bytecode.
    unsafe { device.CreateVertexShader(&vs_bytes, None, Some(&mut vs)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateVertexShader", e))?;
    let vs = vs.ok_or_else(|| {
        D3d11Error::win32(
            "CreateVertexShader returned null",
            windows::core::Error::empty(),
        )
    })?;

    let mut ps: Option<ID3D11PixelShader> = None;
    // SAFETY: ps_bytes contains compiled ps_5_0 DXBC bytecode.
    unsafe { device.CreatePixelShader(&ps_bytes, None, Some(&mut ps)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreatePixelShader", e))?;
    let ps = ps.ok_or_else(|| {
        D3d11Error::win32(
            "CreatePixelShader returned null",
            windows::core::Error::empty(),
        )
    })?;

    let init_constants = VideoConstants {
        ndc_scale: [1.0, 1.0],
        _pad: [0.0, 0.0],
    };
    let cb_desc = D3D11_BUFFER_DESC {
        ByteWidth: std::mem::size_of::<VideoConstants>() as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let init_data = D3D11_SUBRESOURCE_DATA {
        pSysMem: &init_constants as *const VideoConstants as *const core::ffi::c_void,
        SysMemPitch: 0,
        SysMemSlicePitch: 0,
    };
    let mut cb: Option<ID3D11Buffer> = None;
    // SAFETY: Creates 16-byte dynamic constant buffer for VideoConstants.
    unsafe { device.CreateBuffer(&cb_desc, Some(&init_data), Some(&mut cb)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateBuffer(cb)", e))?;
    let cb = cb.ok_or_else(|| {
        D3d11Error::win32("CreateBuffer returned null", windows::core::Error::empty())
    })?;

    let sampler_desc = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: Default::default(),
        BorderColor: [0.0, 0.0, 0.0, 1.0],
        MinLOD: 0.0,
        MaxLOD: D3D11_FLOAT32_MAX,
    };
    let mut sampler: Option<ID3D11SamplerState> = None;
    // SAFETY: Creates linear clamp sampler state.
    unsafe { device.CreateSamplerState(&sampler_desc, Some(&mut sampler)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateSamplerState", e))?;
    let sampler = sampler.ok_or_else(|| {
        D3d11Error::win32(
            "CreateSamplerState returned null",
            windows::core::Error::empty(),
        )
    })?;

    let rast_desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_SOLID,
        CullMode: D3D11_CULL_NONE,
        FrontCounterClockwise: false.into(),
        DepthBias: 0,
        DepthBiasClamp: 0.0,
        SlopeScaledDepthBias: 0.0,
        DepthClipEnable: true.into(),
        ScissorEnable: false.into(),
        MultisampleEnable: false.into(),
        AntialiasedLineEnable: false.into(),
    };
    let mut rasterizer: Option<ID3D11RasterizerState> = None;
    // SAFETY: Creates solid cull-none rasterizer state for fullscreen quad.
    unsafe { device.CreateRasterizerState(&rast_desc, Some(&mut rasterizer)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateRasterizerState", e))?;
    let rasterizer = rasterizer.ok_or_else(|| {
        D3d11Error::win32(
            "CreateRasterizerState returned null",
            windows::core::Error::empty(),
        )
    })?;

    Ok(RenderPipeline {
        vs,
        ps,
        cb,
        sampler,
        rasterizer,
    })
}

fn update_constant_buffer(
    context: &ID3D11DeviceContext,
    cb: &ID3D11Buffer,
    data: &VideoConstants,
) -> Result<()> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: cb is D3D11_USAGE_DYNAMIC with D3D11_CPU_ACCESS_WRITE.
    unsafe { context.Map(cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)) }
        .map_err(|e| D3d11Error::win32("ID3D11DeviceContext::Map(cb)", e))?;
    // SAFETY: mapped.pData is writable for size_of::<VideoConstants>() bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(
            data as *const VideoConstants as *const u8,
            mapped.pData as *mut u8,
            std::mem::size_of::<VideoConstants>(),
        );
        context.Unmap(cb, 0);
    }
    Ok(())
}
