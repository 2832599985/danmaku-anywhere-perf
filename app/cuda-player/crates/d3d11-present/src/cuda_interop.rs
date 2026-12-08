//! Dynamic `nvcuda.dll` CUDA Driver API bindings for zero-copy CUDA-D3D11 interoperability.

use crate::error::{D3d11Error, Result};
use cuda_types::{CuContextHandle, CuDevicePtr, CuStreamHandle};
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::ptr;
use std::sync::{Arc, OnceLock};
use windows::core::{s, w, Interface, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Direct3D11::{ID3D11Resource, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter1;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub type CUresult = c_uint;
pub type CUdevice = c_int;
pub type CUcontext = *mut c_void;
pub type CUstream = *mut c_void;
pub type CUarray = *mut c_void;
pub type CUgraphicsResource = *mut c_void;

pub const CUDA_SUCCESS: CUresult = 0;

/// Register flags for `cuGraphicsD3D11RegisterResource`.
pub const CU_GRAPHICS_REGISTER_FLAGS_NONE: c_uint = 0x00;
pub const CU_GRAPHICS_REGISTER_FLAGS_READ_ONLY: c_uint = 0x01;
pub const CU_GRAPHICS_REGISTER_FLAGS_SURFACE_LDST: c_uint = 0x04;
pub const CU_GRAPHICS_REGISTER_FLAGS_TEXTURE_GATHER: c_uint = 0x08;

/// Map flags for `cuGraphicsResourceSetMapFlags_v2`.
pub const CU_GRAPHICS_MAP_RESOURCE_FLAGS_NONE: c_uint = 0x00;
pub const CU_GRAPHICS_MAP_RESOURCE_FLAGS_READ_ONLY: c_uint = 0x01;
pub const CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD: c_uint = 0x02;

/// Kept as an alias for callers that pass write-discard intent to registration helpers, which
/// automatically translate this into `CU_GRAPHICS_REGISTER_FLAGS_NONE` followed by
/// `cuGraphicsResourceSetMapFlags_v2(..., CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD)`.
pub const CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD: c_uint =
    CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CuMemoryType {
    Host = 0x01,
    Device = 0x02,
    Array = 0x03,
    Unified = 0x04,
}

/// 64-bit Windows ABI layout for `CUDA_MEMCPY2D` (`cuMemcpy2DAsync_v2` / `cuMemcpy2D_v2`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUDA_MEMCPY2D {
    pub src_x_in_bytes: usize,
    pub src_y: usize,
    pub src_memory_type: u32,
    pub src_host: *const c_void,
    pub src_device: u64,
    pub src_array: CUarray,
    pub src_pitch: usize,

    pub dst_x_in_bytes: usize,
    pub dst_y: usize,
    pub dst_memory_type: u32,
    pub dst_host: *mut c_void,
    pub dst_device: u64,
    pub dst_array: CUarray,
    pub dst_pitch: usize,

    pub width_in_bytes: usize,
    pub height: usize,
}

impl Default for CUDA_MEMCPY2D {
    fn default() -> Self {
        // SAFETY: zero-initialized POD struct matches CUDA_MEMCPY2D default fields.
        unsafe { std::mem::zeroed() }
    }
}

type FnCuInit = unsafe extern "C" fn(flags: c_uint) -> CUresult;
type FnCuGetErrorName = unsafe extern "C" fn(error: CUresult, p_str: *mut *const c_char) -> CUresult;
type FnCuGetErrorString =
    unsafe extern "C" fn(error: CUresult, p_str: *mut *const c_char) -> CUresult;
type FnCuDeviceGet = unsafe extern "C" fn(device: *mut CUdevice, ordinal: c_int) -> CUresult;
type FnCuDeviceGetName =
    unsafe extern "C" fn(name: *mut c_char, len: c_int, dev: CUdevice) -> CUresult;
type FnCuDevicePrimaryCtxRetain =
    unsafe extern "C" fn(pctx: *mut CUcontext, dev: CUdevice) -> CUresult;
type FnCuDevicePrimaryCtxRelease = unsafe extern "C" fn(dev: CUdevice) -> CUresult;
type FnCuCtxSetCurrent = unsafe extern "C" fn(ctx: CUcontext) -> CUresult;
type FnCuCtxGetCurrent = unsafe extern "C" fn(pctx: *mut CUcontext) -> CUresult;
type FnCuD3D11GetDevice =
    unsafe extern "C" fn(p_cuda_device: *mut CUdevice, p_adapter: *mut c_void) -> CUresult;
type FnCuGraphicsD3D11RegisterResource = unsafe extern "C" fn(
    p_cuda_resource: *mut CUgraphicsResource,
    p_d3d_resource: *mut c_void,
    flags: c_uint,
) -> CUresult;
type FnCuGraphicsUnregisterResource =
    unsafe extern "C" fn(resource: CUgraphicsResource) -> CUresult;
type FnCuGraphicsResourceSetMapFlags =
    unsafe extern "C" fn(resource: CUgraphicsResource, flags: c_uint) -> CUresult;
type FnCuGraphicsMapResources = unsafe extern "C" fn(
    count: c_uint,
    resources: *mut CUgraphicsResource,
    h_stream: CUstream,
) -> CUresult;
type FnCuGraphicsUnmapResources = unsafe extern "C" fn(
    count: c_uint,
    resources: *mut CUgraphicsResource,
    h_stream: CUstream,
) -> CUresult;
type FnCuGraphicsSubResourceGetMappedArray = unsafe extern "C" fn(
    p_array: *mut CUarray,
    resource: CUgraphicsResource,
    array_index: c_uint,
    mip_level: c_uint,
) -> CUresult;
type FnCuMemcpy2DAsync =
    unsafe extern "C" fn(p_copy: *const CUDA_MEMCPY2D, h_stream: CUstream) -> CUresult;
type FnCuMemcpy2D = unsafe extern "C" fn(p_copy: *const CUDA_MEMCPY2D) -> CUresult;
type FnCuMemAlloc = unsafe extern "C" fn(dptr: *mut u64, bytesize: usize) -> CUresult;
type FnCuMemFree = unsafe extern "C" fn(dptr: u64) -> CUresult;
type FnCuMemcpyHtoD =
    unsafe extern "C" fn(dst_device: u64, src_host: *const c_void, byte_count: usize) -> CUresult;
type FnCuMemcpyDtoH =
    unsafe extern "C" fn(dst_host: *mut c_void, src_device: u64, byte_count: usize) -> CUresult;
type FnCuStreamCreate = unsafe extern "C" fn(ph_stream: *mut CUstream, flags: c_uint) -> CUresult;
type FnCuStreamSynchronize = unsafe extern "C" fn(h_stream: CUstream) -> CUresult;
type FnCuStreamDestroy = unsafe extern "C" fn(h_stream: CUstream) -> CUresult;

pub struct NvCudaApi {
    module: HMODULE,
    cu_init: FnCuInit,
    cu_get_error_name: Option<FnCuGetErrorName>,
    cu_get_error_string: Option<FnCuGetErrorString>,
    cu_device_get: FnCuDeviceGet,
    cu_device_get_name: FnCuDeviceGetName,
    cu_device_primary_ctx_retain: FnCuDevicePrimaryCtxRetain,
    cu_device_primary_ctx_release: FnCuDevicePrimaryCtxRelease,
    cu_ctx_set_current: FnCuCtxSetCurrent,
    cu_ctx_get_current: FnCuCtxGetCurrent,
    cu_d3d11_get_device: FnCuD3D11GetDevice,
    cu_graphics_d3d11_register_resource: FnCuGraphicsD3D11RegisterResource,
    cu_graphics_unregister_resource: FnCuGraphicsUnregisterResource,
    cu_graphics_resource_set_map_flags: FnCuGraphicsResourceSetMapFlags,
    cu_graphics_map_resources: FnCuGraphicsMapResources,
    cu_graphics_unmap_resources: FnCuGraphicsUnmapResources,
    cu_graphics_sub_resource_get_mapped_array: FnCuGraphicsSubResourceGetMappedArray,
    cu_memcpy_2d_async: FnCuMemcpy2DAsync,
    cu_memcpy_2d: FnCuMemcpy2D,
    cu_mem_alloc: FnCuMemAlloc,
    cu_mem_free: FnCuMemFree,
    cu_memcpy_htod: FnCuMemcpyHtoD,
    cu_memcpy_dtoh: FnCuMemcpyDtoH,
    cu_stream_create: FnCuStreamCreate,
    cu_stream_synchronize: FnCuStreamSynchronize,
    cu_stream_destroy: FnCuStreamDestroy,
}

// SAFETY: CUDA Driver API entrypoints are process-global thread-safe function pointers.
unsafe impl Send for NvCudaApi {}
// SAFETY: CUDA Driver API entrypoints are safe to invoke concurrently across threads.
unsafe impl Sync for NvCudaApi {}

impl Drop for NvCudaApi {
    fn drop(&mut self) {
        if !self.module.is_invalid() {
            // SAFETY: module was loaded via LoadLibraryW during NvCudaApi::load.
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

unsafe fn resolve_proc<T: Copy>(module: HMODULE, name: PCSTR) -> Result<T> {
    let proc_addr = unsafe { GetProcAddress(module, name) }.ok_or_else(|| {
        let sym = unsafe { CStr::from_ptr(name.0 as *const c_char) }
            .to_string_lossy()
            .into_owned();
        D3d11Error::CudaLoad(format!("missing symbol `{sym}` in nvcuda.dll"))
    })?;
    // SAFETY: caller guarantees T matches the exported CUDA Driver API function signature.
    Ok(unsafe { std::mem::transmute_copy(&proc_addr) })
}

unsafe fn resolve_optional_proc<T: Copy>(module: HMODULE, name: PCSTR) -> Option<T> {
    let proc_addr = unsafe { GetProcAddress(module, name) }?;
    // SAFETY: caller guarantees T matches the exported CUDA Driver API function signature.
    Some(unsafe { std::mem::transmute_copy(&proc_addr) })
}

static SHARED_NVCUDA: OnceLock<Arc<NvCudaApi>> = OnceLock::new();

impl NvCudaApi {
    /// Returns the process-wide cached `nvcuda.dll` function table (initialized via `cuInit(0)`).
    pub fn global() -> Result<Arc<Self>> {
        if let Some(existing) = SHARED_NVCUDA.get() {
            return Ok(Arc::clone(existing));
        }
        let loaded = Arc::new(Self::load()?);
        let _ = SHARED_NVCUDA.set(Arc::clone(&loaded));
        Ok(Arc::clone(SHARED_NVCUDA.get().unwrap_or(&loaded)))
    }

    pub fn load() -> Result<Self> {
        // SAFETY: loads the standard system NVIDIA CUDA driver DLL.
        let module = unsafe { LoadLibraryW(w!("nvcuda.dll")) }.map_err(|e| {
            D3d11Error::CudaLoad(format!("LoadLibraryW(nvcuda.dll) failed: {e}"))
        })?;

        let api = unsafe {
            Self {
                module,
                cu_init: resolve_proc(module, s!("cuInit"))?,
                cu_get_error_name: resolve_optional_proc(module, s!("cuGetErrorName")),
                cu_get_error_string: resolve_optional_proc(module, s!("cuGetErrorString")),
                cu_device_get: resolve_proc(module, s!("cuDeviceGet"))?,
                cu_device_get_name: resolve_proc(module, s!("cuDeviceGetName"))?,
                cu_device_primary_ctx_retain: resolve_proc(module, s!("cuDevicePrimaryCtxRetain"))?,
                cu_device_primary_ctx_release: resolve_proc(
                    module,
                    s!("cuDevicePrimaryCtxRelease_v2"),
                )?,
                cu_ctx_set_current: resolve_proc(module, s!("cuCtxSetCurrent"))?,
                cu_ctx_get_current: resolve_proc(module, s!("cuCtxGetCurrent"))?,
                cu_d3d11_get_device: resolve_proc(module, s!("cuD3D11GetDevice"))?,
                cu_graphics_d3d11_register_resource: resolve_proc(
                    module,
                    s!("cuGraphicsD3D11RegisterResource"),
                )?,
                cu_graphics_unregister_resource: resolve_proc(
                    module,
                    s!("cuGraphicsUnregisterResource"),
                )?,
                cu_graphics_resource_set_map_flags: resolve_proc(
                    module,
                    s!("cuGraphicsResourceSetMapFlags_v2"),
                )?,
                cu_graphics_map_resources: resolve_proc(module, s!("cuGraphicsMapResources"))?,
                cu_graphics_unmap_resources: resolve_proc(module, s!("cuGraphicsUnmapResources"))?,
                cu_graphics_sub_resource_get_mapped_array: resolve_proc(
                    module,
                    s!("cuGraphicsSubResourceGetMappedArray"),
                )?,
                cu_memcpy_2d_async: resolve_proc(module, s!("cuMemcpy2DAsync_v2"))?,
                cu_memcpy_2d: resolve_proc(module, s!("cuMemcpy2D_v2"))?,
                cu_mem_alloc: resolve_proc(module, s!("cuMemAlloc_v2"))?,
                cu_mem_free: resolve_proc(module, s!("cuMemFree_v2"))?,
                cu_memcpy_htod: resolve_proc(module, s!("cuMemcpyHtoD_v2"))?,
                cu_memcpy_dtoh: resolve_proc(module, s!("cuMemcpyDtoH_v2"))?,
                cu_stream_create: resolve_proc(module, s!("cuStreamCreate"))?,
                cu_stream_synchronize: resolve_proc(module, s!("cuStreamSynchronize"))?,
                cu_stream_destroy: resolve_proc(module, s!("cuStreamDestroy_v2"))?,
            }
        };

        // SAFETY: cuInit(0) is safe and idempotent across CUDA driver callers.
        let rc = unsafe { (api.cu_init)(0) };
        api.check("cuInit", rc)?;
        Ok(api)
    }

    pub fn check(&self, op: &'static str, code: CUresult) -> Result<()> {
        if code == CUDA_SUCCESS {
            return Ok(());
        }
        let name = self
            .cu_get_error_name
            .and_then(|f| {
                let mut p: *const c_char = ptr::null();
                // SAFETY: p points to static CUDA driver string on success.
                let r = unsafe { f(code, &mut p) };
                if r == CUDA_SUCCESS && !p.is_null() {
                    Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| format!("CUDA_ERROR_{code}"));
        let desc = self
            .cu_get_error_string
            .and_then(|f| {
                let mut p: *const c_char = ptr::null();
                // SAFETY: p points to static CUDA driver string on success.
                let r = unsafe { f(code, &mut p) };
                if r == CUDA_SUCCESS && !p.is_null() {
                    Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
                } else {
                    None
                }
            })
            .unwrap_or_default();
        Err(D3d11Error::Cuda {
            op,
            code,
            name,
            desc,
        })
    }

    /// Resolves the CUDA device ordinal backing the given DXGI adapter (`cuD3D11GetDevice`).
    pub fn d3d11_get_device(&self, adapter: &IDXGIAdapter1) -> Result<CUdevice> {
        let mut dev: CUdevice = 0;
        // SAFETY: adapter COM pointer implements IDXGIAdapter (base of IDXGIAdapter1).
        let rc = unsafe { (self.cu_d3d11_get_device)(&mut dev, adapter.as_raw()) };
        self.check("cuD3D11GetDevice", rc)?;
        Ok(dev)
    }

    pub fn device_name(&self, dev: CUdevice) -> Result<String> {
        let mut buf = [0u8; 256];
        // SAFETY: buf is valid writable memory of 256 bytes.
        let rc = unsafe { (self.cu_device_get_name)(buf.as_mut_ptr() as *mut c_char, 256, dev) };
        self.check("cuDeviceGetName", rc)?;
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Ok(String::from_utf8_lossy(&buf[..len]).into_owned())
    }

    pub fn device_get(&self, ordinal: i32) -> Result<CUdevice> {
        let mut dev: CUdevice = 0;
        // SAFETY: dev is a valid out-pointer.
        let rc = unsafe { (self.cu_device_get)(&mut dev, ordinal) };
        self.check("cuDeviceGet", rc)?;
        Ok(dev)
    }

    pub fn primary_ctx_retain(&self, dev: CUdevice) -> Result<CuContextHandle> {
        let mut ctx: CUcontext = ptr::null_mut();
        // SAFETY: ctx is a valid out-pointer.
        let rc = unsafe { (self.cu_device_primary_ctx_retain)(&mut ctx, dev) };
        self.check("cuDevicePrimaryCtxRetain", rc)?;
        Ok(CuContextHandle(ctx as usize))
    }

    pub fn primary_ctx_release(&self, dev: CUdevice) -> Result<()> {
        // SAFETY: balances a prior primary_ctx_retain call for `dev`.
        let rc = unsafe { (self.cu_device_primary_ctx_release)(dev) };
        self.check("cuDevicePrimaryCtxRelease_v2", rc)
    }

    pub fn ctx_set_current(&self, ctx: CuContextHandle) -> Result<()> {
        // SAFETY: ctx must be a valid CUDA context handle (or null to pop).
        let rc = unsafe { (self.cu_ctx_set_current)(ctx.as_ptr()) };
        self.check("cuCtxSetCurrent", rc)
    }

    pub fn ctx_get_current(&self) -> Result<CuContextHandle> {
        let mut ctx: CUcontext = ptr::null_mut();
        // SAFETY: ctx is a valid out-pointer.
        let rc = unsafe { (self.cu_ctx_get_current)(&mut ctx) };
        self.check("cuCtxGetCurrent", rc)?;
        Ok(CuContextHandle(ctx as usize))
    }

    /// Copies a 2D device RGBA8 buffer into the mapped CUDA array of a registered D3D11 texture
    /// (`cuGraphicsMapResources` -> `cuGraphicsSubResourceGetMappedArray` -> `cuMemcpy2DAsync_v2` ->
    /// `cuGraphicsUnmapResources`) with zero CPU copies.
    pub fn copy_device_rgba8_to_registered_texture(
        &self,
        ctx: CuContextHandle,
        resource: &mut CuGraphicsD3D11Resource,
        device_ptr: CuDevicePtr,
        width: u32,
        height: u32,
        pitch_bytes: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if device_ptr.is_null() {
            return Err(D3d11Error::NullDevicePointer);
        }
        let width_bytes = (width as usize)
            .checked_mul(4)
            .ok_or(D3d11Error::InvalidDimensions { width, height })?;
        if width == 0 || height == 0 {
            return Err(D3d11Error::InvalidDimensions { width, height });
        }
        if pitch_bytes < width_bytes {
            return Err(D3d11Error::InvalidPitch {
                pitch_bytes,
                width,
                min_pitch: width_bytes,
            });
        }

        self.ctx_set_current(ctx)?;

        let mut res = resource.raw();
        let cu_stream = stream.as_ptr();
        // SAFETY: res is a valid registered CUgraphicsResource and caller ensured current context.
        let rc = unsafe { (self.cu_graphics_map_resources)(1, &mut res, cu_stream) };
        self.check("cuGraphicsMapResources", rc)?;

        // Always unmap even if subresource query or memcpy returns an error.
        let copy_res = (|| -> Result<()> {
            let mut cu_array: CUarray = ptr::null_mut();
            // SAFETY: resource is currently mapped on `cu_stream`.
            let rc = unsafe {
                (self.cu_graphics_sub_resource_get_mapped_array)(&mut cu_array, res, 0, 0)
            };
            self.check("cuGraphicsSubResourceGetMappedArray", rc)?;

            let copy_desc = CUDA_MEMCPY2D {
                src_memory_type: CuMemoryType::Device as u32,
                src_device: device_ptr.0,
                src_pitch: pitch_bytes,
                dst_memory_type: CuMemoryType::Array as u32,
                dst_array: cu_array,
                width_in_bytes: width_bytes,
                height: height as usize,
                ..Default::default()
            };
            // SAFETY: copy_desc specifies valid device pointer -> mapped CUDA array transfer on cu_stream.
            let rc = unsafe { (self.cu_memcpy_2d_async)(&copy_desc, cu_stream) };
            self.check("cuMemcpy2DAsync_v2", rc)?;
            Ok(())
        })();

        // SAFETY: balances cuGraphicsMapResources regardless of copy_res outcome.
        let unmap_rc = unsafe { (self.cu_graphics_unmap_resources)(1, &mut res, cu_stream) };
        copy_res?;
        self.check("cuGraphicsUnmapResources", unmap_rc)
    }

    pub fn mem_alloc(&self, bytes: usize) -> Result<CuDevicePtr> {
        let mut ptr_u64 = 0u64;
        // SAFETY: ptr_u64 is a valid out-pointer.
        let rc = unsafe { (self.cu_mem_alloc)(&mut ptr_u64, bytes) };
        self.check("cuMemAlloc_v2", rc)?;
        Ok(CuDevicePtr(ptr_u64))
    }

    pub fn mem_free(&self, dptr: CuDevicePtr) -> Result<()> {
        if dptr.is_null() {
            return Ok(());
        }
        // SAFETY: dptr was allocated via cuMemAlloc_v2 in the same CUDA context.
        let rc = unsafe { (self.cu_mem_free)(dptr.0) };
        self.check("cuMemFree_v2", rc)
    }

    pub fn memcpy_htod(&self, dst: CuDevicePtr, src: &[u8]) -> Result<()> {
        if src.is_empty() {
            return Ok(());
        }
        // SAFETY: dst points to >= src.len() bytes in device memory.
        let rc = unsafe { (self.cu_memcpy_htod)(dst.0, src.as_ptr() as *const c_void, src.len()) };
        self.check("cuMemcpyHtoD_v2", rc)
    }

    pub fn memcpy_dtoh(&self, dst: &mut [u8], src: CuDevicePtr) -> Result<()> {
        if dst.is_empty() {
            return Ok(());
        }
        // SAFETY: src points to >= dst.len() bytes in device memory.
        let rc =
            unsafe { (self.cu_memcpy_dtoh)(dst.as_mut_ptr() as *mut c_void, src.0, dst.len()) };
        self.check("cuMemcpyDtoH_v2", rc)
    }

    pub fn memcpy_2d_dtoh(
        &self,
        dst_host: &mut [u8],
        dst_pitch: usize,
        src_device: CuDevicePtr,
        src_pitch: usize,
        width_in_bytes: usize,
        height: usize,
    ) -> Result<()> {
        let copy_desc = CUDA_MEMCPY2D {
            src_memory_type: CuMemoryType::Device as u32,
            src_device: src_device.0,
            src_pitch,
            dst_memory_type: CuMemoryType::Host as u32,
            dst_host: dst_host.as_mut_ptr() as *mut c_void,
            dst_pitch,
            width_in_bytes,
            height,
            ..Default::default()
        };
        // SAFETY: caller ensures dst_host has at least dst_pitch * height bytes.
        let rc = unsafe { (self.cu_memcpy_2d)(&copy_desc) };
        self.check("cuMemcpy2D_v2", rc)
    }

    pub fn stream_create(&self) -> Result<CuStreamHandle> {
        let mut s: CUstream = ptr::null_mut();
        // SAFETY: s is a valid out-pointer; flags = 0 (CU_STREAM_DEFAULT).
        let rc = unsafe { (self.cu_stream_create)(&mut s, 0) };
        self.check("cuStreamCreate", rc)?;
        Ok(CuStreamHandle(s as usize))
    }

    pub fn stream_synchronize(&self, stream: CuStreamHandle) -> Result<()> {
        // SAFETY: stream is either 0 (default stream) or a live CUstream handle.
        let rc = unsafe { (self.cu_stream_synchronize)(stream.as_ptr()) };
        self.check("cuStreamSynchronize", rc)
    }

    pub fn stream_destroy(&self, stream: CuStreamHandle) -> Result<()> {
        if stream.0 == 0 {
            return Ok(());
        }
        // SAFETY: stream was created by cuStreamCreate.
        let rc = unsafe { (self.cu_stream_destroy)(stream.as_ptr()) };
        self.check("cuStreamDestroy_v2", rc)
    }
}

/// RAII wrapper around `CUgraphicsResource` registered from an `ID3D11Texture2D`.
pub struct CuGraphicsD3D11Resource {
    cuda: Arc<NvCudaApi>,
    ctx: CuContextHandle,
    resource: CUgraphicsResource,
}

// SAFETY: CUDA graphics resources are thread-agnostic when paired with `cuCtxSetCurrent(ctx)`.
unsafe impl Send for CuGraphicsD3D11Resource {}

impl CuGraphicsD3D11Resource {
    /// Registers an `ID3D11Texture2D` with CUDA. If `flags` includes
    /// `CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD` (`0x02`), registers with
    /// `CU_GRAPHICS_REGISTER_FLAGS_NONE` and applies `cuGraphicsResourceSetMapFlags_v2`
    /// (`WRITE_DISCARD`), matching CUDA Driver API requirements.
    pub fn register_texture(
        cuda: Arc<NvCudaApi>,
        ctx: CuContextHandle,
        texture: &ID3D11Texture2D,
        flags: c_uint,
    ) -> Result<Self> {
        cuda.ctx_set_current(ctx)?;
        let d3d_res: ID3D11Resource = texture
            .cast()
            .map_err(|e| D3d11Error::win32("ID3D11Texture2D::cast::<ID3D11Resource>", e))?;

        let write_discard = (flags & CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD) != 0;
        let reg_flags = flags & !CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD;

        let mut resource: CUgraphicsResource = ptr::null_mut();
        // SAFETY: current thread has `ctx` bound and `d3d_res` is a valid ID3D11Resource on the matching GPU.
        let rc = unsafe {
            (cuda.cu_graphics_d3d11_register_resource)(&mut resource, d3d_res.as_raw(), reg_flags)
        };
        cuda.check("cuGraphicsD3D11RegisterResource", rc)?;

        let guard = Self {
            cuda: Arc::clone(&cuda),
            ctx,
            resource,
        };

        if write_discard {
            // SAFETY: resource was just registered and ctx is current on this thread.
            let map_rc = unsafe {
                (cuda.cu_graphics_resource_set_map_flags)(
                    guard.resource,
                    CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD,
                )
            };
            cuda.check("cuGraphicsResourceSetMapFlags_v2", map_rc)?;
        }

        Ok(guard)
    }

    #[inline]
    pub fn raw(&self) -> CUgraphicsResource {
        self.resource
    }
}

impl Drop for CuGraphicsD3D11Resource {
    fn drop(&mut self) {
        if !self.resource.is_null() {
            let _ = self.cuda.ctx_set_current(self.ctx);
            // SAFETY: resource was registered via cuGraphicsD3D11RegisterResource and not yet unregistered.
            let _ = unsafe { (self.cuda.cu_graphics_unregister_resource)(self.resource) };
            self.resource = ptr::null_mut();
        }
    }
}
