use crate::error::{CudaError, Result};
use cuda_types::{CuContextHandle, CuDevicePtr, CuStreamHandle};
use libloading::{Library, Symbol};
use parking_lot::Mutex;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::Arc;

pub mod ffi {
    use std::ffi::{c_char, c_void};

    pub type CUresult = i32;
    pub type CUdevice = i32;
    pub type CUdeviceptr = u64;
    pub type CUcontext = *mut c_void;
    pub type CUstream = *mut c_void;
    pub type CUevent = *mut c_void;
    pub type CUmodule = *mut c_void;
    pub type CUfunction = *mut c_void;
    pub type CUarray = *mut c_void;
    pub type CUgraphicsResource = *mut c_void;

    pub const CUDA_SUCCESS: CUresult = 0;
    pub const CUDA_ERROR_INVALID_VALUE: CUresult = 1;
    pub const CUDA_ERROR_NOT_READY: CUresult = 600;
    pub const CUDA_ERROR_PRIMARY_CONTEXT_ACTIVE: CUresult = 708;

    pub const CU_CTX_SCHED_AUTO: u32 = 0x00;
    pub const CU_CTX_SCHED_SPIN: u32 = 0x01;
    pub const CU_CTX_SCHED_YIELD: u32 = 0x02;
    pub const CU_CTX_SCHED_BLOCKING_SYNC: u32 = 0x04;
    pub const CU_CTX_SCHED_MASK: u32 = 0x07;
    pub const CU_CTX_MAP_HOST: u32 = 0x08;

    pub const CU_MEMORYTYPE_HOST: u32 = 1;
    pub const CU_MEMORYTYPE_DEVICE: u32 = 2;
    pub const CU_MEMORYTYPE_ARRAY: u32 = 3;
    pub const CU_MEMORYTYPE_UNIFIED: u32 = 4;

    pub const CU_DEVICE_ATTRIBUTE_MAX_THREADS_PER_BLOCK: i32 = 1;
    pub const CU_DEVICE_ATTRIBUTE_MAX_SHARED_MEMORY_PER_BLOCK: i32 = 8;
    pub const CU_DEVICE_ATTRIBUTE_MULTIPROCESSOR_COUNT: i32 = 16;
    pub const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR: i32 = 75;
    pub const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR: i32 = 76;

    pub const CU_STREAM_DEFAULT: u32 = 0;
    pub const CU_STREAM_NON_BLOCKING: u32 = 1;

    pub const CU_EVENT_DEFAULT: u32 = 0;
    pub const CU_EVENT_BLOCKING_SYNC: u32 = 1;
    pub const CU_EVENT_DISABLE_TIMING: u32 = 2;

    pub const CU_GRAPHICS_REGISTER_FLAGS_NONE: u32 = 0;
    pub const CU_GRAPHICS_REGISTER_FLAGS_READ_ONLY: u32 = 1;
    pub const CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD: u32 = 2;

    /// Matches NVIDIA CUDA Driver API `CUDA_MEMCPY2D_v2` on Windows x64 (`LLP64`).
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    pub struct CUDA_MEMCPY2D {
        pub src_x_in_bytes: usize,
        pub src_y: usize,
        pub src_memory_type: u32,
        pub src_host: *const c_void,
        pub src_device: CUdeviceptr,
        pub src_array: CUarray,
        pub src_pitch: usize,
        pub dst_x_in_bytes: usize,
        pub dst_y: usize,
        pub dst_memory_type: u32,
        pub dst_host: *mut c_void,
        pub dst_device: CUdeviceptr,
        pub dst_array: CUarray,
        pub dst_pitch: usize,
        pub width_in_bytes: usize,
        pub height: usize,
    }

    impl Default for CUDA_MEMCPY2D {
        fn default() -> Self {
            Self {
                src_x_in_bytes: 0,
                src_y: 0,
                src_memory_type: 0,
                src_host: std::ptr::null(),
                src_device: 0,
                src_array: std::ptr::null_mut(),
                src_pitch: 0,
                dst_x_in_bytes: 0,
                dst_y: 0,
                dst_memory_type: 0,
                dst_host: std::ptr::null_mut(),
                dst_device: 0,
                dst_array: std::ptr::null_mut(),
                dst_pitch: 0,
                width_in_bytes: 0,
                height: 0,
            }
        }
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(std::mem::size_of::<CUDA_MEMCPY2D>() == 128);

    pub type CuInitFn = unsafe extern "system" fn(flags: u32) -> CUresult;
    pub type CuGetErrorNameFn =
        unsafe extern "system" fn(error: CUresult, p_str: *mut *const c_char) -> CUresult;
    pub type CuGetErrorStringFn =
        unsafe extern "system" fn(error: CUresult, p_str: *mut *const c_char) -> CUresult;

    pub type CuDeviceGetCountFn = unsafe extern "system" fn(count: *mut i32) -> CUresult;
    pub type CuDeviceGetFn =
        unsafe extern "system" fn(device: *mut CUdevice, ordinal: i32) -> CUresult;
    pub type CuDeviceGetNameFn =
        unsafe extern "system" fn(name: *mut c_char, len: i32, dev: CUdevice) -> CUresult;
    pub type CuDeviceGetAttributeFn = unsafe extern "system" fn(
        pi: *mut i32,
        attrib: i32,
        dev: CUdevice,
    ) -> CUresult;
    pub type CuDeviceTotalMemV2Fn =
        unsafe extern "system" fn(bytes: *mut usize, dev: CUdevice) -> CUresult;
    pub type CuMemGetInfoV2Fn =
        unsafe extern "system" fn(free: *mut usize, total: *mut usize) -> CUresult;

    pub type CuDevicePrimaryCtxRetainFn =
        unsafe extern "system" fn(pctx: *mut CUcontext, dev: CUdevice) -> CUresult;
    pub type CuDevicePrimaryCtxReleaseFn = unsafe extern "system" fn(dev: CUdevice) -> CUresult;
    pub type CuDevicePrimaryCtxSetFlagsFn =
        unsafe extern "system" fn(dev: CUdevice, flags: u32) -> CUresult;
    pub type CuDevicePrimaryCtxGetStateFn =
        unsafe extern "system" fn(dev: CUdevice, flags: *mut u32, active: *mut i32) -> CUresult;
    pub type CuCtxSetCurrentFn = unsafe extern "system" fn(ctx: CUcontext) -> CUresult;
    pub type CuCtxGetCurrentFn = unsafe extern "system" fn(pctx: *mut CUcontext) -> CUresult;
    pub type CuCtxGetFlagsFn = unsafe extern "system" fn(flags: *mut u32) -> CUresult;
    pub type CuCtxSynchronizeFn = unsafe extern "system" fn() -> CUresult;

    pub type CuMemAllocV2Fn =
        unsafe extern "system" fn(dptr: *mut CUdeviceptr, bytesize: usize) -> CUresult;
    pub type CuMemFreeV2Fn = unsafe extern "system" fn(dptr: CUdeviceptr) -> CUresult;
    pub type CuMemsetD8AsyncFn = unsafe extern "system" fn(
        dst_device: CUdeviceptr,
        uc: u8,
        n: usize,
        h_stream: CUstream,
    ) -> CUresult;
    pub type CuMemsetD32AsyncFn = unsafe extern "system" fn(
        dst_device: CUdeviceptr,
        ui: u32,
        n: usize,
        h_stream: CUstream,
    ) -> CUresult;

    pub type CuMemcpyHtoDAsyncV2Fn = unsafe extern "system" fn(
        dst_device: CUdeviceptr,
        src_host: *const c_void,
        byte_count: usize,
        h_stream: CUstream,
    ) -> CUresult;
    pub type CuMemcpyDtoHAsyncV2Fn = unsafe extern "system" fn(
        dst_host: *mut c_void,
        src_device: CUdeviceptr,
        byte_count: usize,
        h_stream: CUstream,
    ) -> CUresult;
    pub type CuMemcpyDtoDAsyncV2Fn = unsafe extern "system" fn(
        dst_device: CUdeviceptr,
        src_device: CUdeviceptr,
        byte_count: usize,
        h_stream: CUstream,
    ) -> CUresult;
    pub type CuMemcpy2DAsyncV2Fn = unsafe extern "system" fn(
        p_copy: *const CUDA_MEMCPY2D,
        h_stream: CUstream,
    ) -> CUresult;

    pub type CuStreamCreateFn =
        unsafe extern "system" fn(ph_stream: *mut CUstream, flags: u32) -> CUresult;
    pub type CuStreamSynchronizeFn = unsafe extern "system" fn(h_stream: CUstream) -> CUresult;
    pub type CuStreamQueryFn = unsafe extern "system" fn(h_stream: CUstream) -> CUresult;
    pub type CuStreamWaitEventFn =
        unsafe extern "system" fn(h_stream: CUstream, h_event: CUevent, flags: u32) -> CUresult;
    pub type CuStreamDestroyV2Fn = unsafe extern "system" fn(h_stream: CUstream) -> CUresult;

    pub type CuEventCreateFn =
        unsafe extern "system" fn(ph_event: *mut CUevent, flags: u32) -> CUresult;
    pub type CuEventRecordFn =
        unsafe extern "system" fn(h_event: CUevent, h_stream: CUstream) -> CUresult;
    pub type CuEventQueryFn = unsafe extern "system" fn(h_event: CUevent) -> CUresult;
    pub type CuEventSynchronizeFn = unsafe extern "system" fn(h_event: CUevent) -> CUresult;
    pub type CuEventElapsedTimeFn = unsafe extern "system" fn(
        p_milliseconds: *mut f32,
        h_start: CUevent,
        h_end: CUevent,
    ) -> CUresult;
    pub type CuEventDestroyV2Fn = unsafe extern "system" fn(h_event: CUevent) -> CUresult;

    pub type CuModuleLoadDataExFn = unsafe extern "system" fn(
        module: *mut CUmodule,
        image: *const c_void,
        num_options: u32,
        options: *mut u32,
        option_values: *mut *mut c_void,
    ) -> CUresult;
    pub type CuModuleGetFunctionFn = unsafe extern "system" fn(
        hfunc: *mut CUfunction,
        hmod: CUmodule,
        name: *const c_char,
    ) -> CUresult;
    pub type CuModuleUnloadFn = unsafe extern "system" fn(hmod: CUmodule) -> CUresult;
    pub type CuLaunchKernelFn = unsafe extern "system" fn(
        f: CUfunction,
        grid_dim_x: u32,
        grid_dim_y: u32,
        grid_dim_z: u32,
        block_dim_x: u32,
        block_dim_y: u32,
        block_dim_z: u32,
        shared_mem_bytes: u32,
        h_stream: CUstream,
        kernel_params: *mut *mut c_void,
        extra: *mut *mut c_void,
    ) -> CUresult;

    pub type CuGraphicsD3D11RegisterResourceFn = unsafe extern "system" fn(
        p_cuda_resource: *mut CUgraphicsResource,
        p_d3d_resource: *mut c_void,
        flags: u32,
    ) -> CUresult;
    pub type CuGraphicsUnregisterResourceFn =
        unsafe extern "system" fn(resource: CUgraphicsResource) -> CUresult;
    pub type CuGraphicsMapResourcesFn = unsafe extern "system" fn(
        count: u32,
        resources: *mut CUgraphicsResource,
        h_stream: CUstream,
    ) -> CUresult;
    pub type CuGraphicsUnmapResourcesFn = unsafe extern "system" fn(
        count: u32,
        resources: *mut CUgraphicsResource,
        h_stream: CUstream,
    ) -> CUresult;
    pub type CuGraphicsSubResourceGetMappedArrayFn = unsafe extern "system" fn(
        p_array: *mut CUarray,
        resource: CUgraphicsResource,
        array_index: u32,
        mip_level: u32,
    ) -> CUresult;
    pub type CuGraphicsResourceGetMappedPointerV2Fn = unsafe extern "system" fn(
        p_dev_ptr: *mut CUdeviceptr,
        p_size: *mut usize,
        resource: CUgraphicsResource,
    ) -> CUresult;
    pub type CuGraphicsResourceSetMapFlagsV2Fn = unsafe extern "system" fn(
        resource: CUgraphicsResource,
        flags: u32,
    ) -> CUresult;
    pub type CuD3D11GetDeviceFn =
        unsafe extern "system" fn(p_cuda_device: *mut CUdevice, p_adapter: *mut c_void) -> CUresult;
}

use ffi::*;

/// Raw function pointer table dynamically loaded from `nvcuda.dll`.
pub struct CudaDriverApi {
    pub cu_init: CuInitFn,
    pub cu_get_error_name: CuGetErrorNameFn,
    pub cu_get_error_string: CuGetErrorStringFn,

    pub cu_device_get_count: CuDeviceGetCountFn,
    pub cu_device_get: CuDeviceGetFn,
    pub cu_device_get_name: CuDeviceGetNameFn,
    pub cu_device_get_attribute: CuDeviceGetAttributeFn,
    pub cu_device_total_mem: CuDeviceTotalMemV2Fn,
    pub cu_mem_get_info: CuMemGetInfoV2Fn,

    pub cu_device_primary_ctx_retain: CuDevicePrimaryCtxRetainFn,
    pub cu_device_primary_ctx_release: CuDevicePrimaryCtxReleaseFn,
    pub cu_device_primary_ctx_set_flags: Option<CuDevicePrimaryCtxSetFlagsFn>,
    pub cu_device_primary_ctx_get_state: Option<CuDevicePrimaryCtxGetStateFn>,
    pub cu_ctx_set_current: CuCtxSetCurrentFn,
    pub cu_ctx_get_current: CuCtxGetCurrentFn,
    pub cu_ctx_get_flags: Option<CuCtxGetFlagsFn>,
    pub cu_ctx_synchronize: CuCtxSynchronizeFn,

    pub cu_mem_alloc: CuMemAllocV2Fn,
    pub cu_mem_free: CuMemFreeV2Fn,
    pub cu_memset_d8_async: CuMemsetD8AsyncFn,
    pub cu_memset_d32_async: CuMemsetD32AsyncFn,

    pub cu_memcpy_htod_async: CuMemcpyHtoDAsyncV2Fn,
    pub cu_memcpy_dtoh_async: CuMemcpyDtoHAsyncV2Fn,
    pub cu_memcpy_dtod_async: CuMemcpyDtoDAsyncV2Fn,
    pub cu_memcpy_2d_async: CuMemcpy2DAsyncV2Fn,

    pub cu_stream_create: CuStreamCreateFn,
    pub cu_stream_synchronize: CuStreamSynchronizeFn,
    pub cu_stream_query: CuStreamQueryFn,
    pub cu_stream_wait_event: CuStreamWaitEventFn,
    pub cu_stream_destroy: CuStreamDestroyV2Fn,

    pub cu_event_create: CuEventCreateFn,
    pub cu_event_record: CuEventRecordFn,
    pub cu_event_query: Option<CuEventQueryFn>,
    pub cu_event_synchronize: CuEventSynchronizeFn,
    pub cu_event_elapsed_time: CuEventElapsedTimeFn,
    pub cu_event_destroy: CuEventDestroyV2Fn,

    pub cu_module_load_data_ex: CuModuleLoadDataExFn,
    pub cu_module_get_function: CuModuleGetFunctionFn,
    pub cu_module_unload: CuModuleUnloadFn,
    pub cu_launch_kernel: CuLaunchKernelFn,

    pub cu_graphics_d3d11_register_resource: Option<CuGraphicsD3D11RegisterResourceFn>,
    pub cu_graphics_unregister_resource: Option<CuGraphicsUnregisterResourceFn>,
    pub cu_graphics_map_resources: Option<CuGraphicsMapResourcesFn>,
    pub cu_graphics_unmap_resources: Option<CuGraphicsUnmapResourcesFn>,
    pub cu_graphics_subresource_get_mapped_array: Option<CuGraphicsSubResourceGetMappedArrayFn>,
    pub cu_graphics_resource_get_mapped_pointer: Option<CuGraphicsResourceGetMappedPointerV2Fn>,
    pub cu_graphics_resource_set_map_flags: Option<CuGraphicsResourceSetMapFlagsV2Fn>,
    pub cu_d3d11_get_device: Option<CuD3D11GetDeviceFn>,
}

unsafe fn load_sym<T: Copy>(lib: &Library, name: &'static str) -> Result<T> {
    let c_name = CString::new(name)?;
    let sym: Symbol<T> = lib
        .get(c_name.as_bytes_with_nul())
        .map_err(|source| CudaError::SymbolNotFound {
            library: "nvcuda.dll",
            symbol: name,
            source,
        })?;
    Ok(*sym)
}

unsafe fn load_opt_sym<T: Copy>(lib: &Library, name: &'static str) -> Option<T> {
    let c_name = CString::new(name).ok()?;
    lib.get::<T>(c_name.as_bytes_with_nul()).ok().map(|s| *s)
}

static GLOBAL_DRIVER: Mutex<Option<Arc<CudaDriver>>> = Mutex::new(None);

/// Dynamically loaded `nvcuda.dll` CUDA Driver API handle.
pub struct CudaDriver {
    _lib: Library,
    pub api: CudaDriverApi,
}

// SAFETY: CUDA Driver API entry points and library handle are thread-safe.
unsafe impl Send for CudaDriver {}
unsafe impl Sync for CudaDriver {}

impl CudaDriver {
    /// Returns the process-wide initialized `CudaDriver` singleton (`cuInit(0)` called once).
    pub fn global() -> Result<Arc<Self>> {
        let mut guard = GLOBAL_DRIVER.lock();
        if let Some(driver) = guard.as_ref() {
            return Ok(Arc::clone(driver));
        }
        let loaded = Arc::new(Self::load()?);
        *guard = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Loads `C:\Windows\System32\nvcuda.dll` (falling back to `nvcuda.dll`) and runs `cuInit(0)`.
    pub fn load() -> Result<Self> {
        let system_path = r"C:\Windows\System32\nvcuda.dll";
        let lib = if Path::new(system_path).exists() {
            unsafe { Library::new(system_path) }.map_err(|source| CudaError::DriverLoadFailed {
                path: system_path.to_owned(),
                source,
            })?
        } else {
            unsafe { Library::new("nvcuda.dll") }.map_err(|source| CudaError::DriverLoadFailed {
                path: "nvcuda.dll".to_owned(),
                source,
            })?
        };

        let api = unsafe {
            let cu_device_primary_ctx_release =
                load_opt_sym::<CuDevicePrimaryCtxReleaseFn>(&lib, "cuDevicePrimaryCtxRelease_v2")
                    .or_else(|| load_opt_sym(&lib, "cuDevicePrimaryCtxRelease"))
                    .ok_or_else(|| {
                        let err = lib
                            .get::<CuDevicePrimaryCtxReleaseFn>(b"cuDevicePrimaryCtxRelease_v2\0")
                            .unwrap_err();
                        CudaError::SymbolNotFound {
                            library: "nvcuda.dll",
                            symbol: "cuDevicePrimaryCtxRelease_v2",
                            source: err,
                        }
                    })?;

            CudaDriverApi {
                cu_init: load_sym(&lib, "cuInit")?,
                cu_get_error_name: load_sym(&lib, "cuGetErrorName")?,
                cu_get_error_string: load_sym(&lib, "cuGetErrorString")?,
                cu_device_get_count: load_sym(&lib, "cuDeviceGetCount")?,
                cu_device_get: load_sym(&lib, "cuDeviceGet")?,
                cu_device_get_name: load_sym(&lib, "cuDeviceGetName")?,
                cu_device_get_attribute: load_sym(&lib, "cuDeviceGetAttribute")?,
                cu_device_total_mem: load_sym(&lib, "cuDeviceTotalMem_v2")?,
                cu_mem_get_info: load_sym(&lib, "cuMemGetInfo_v2")?,
                cu_device_primary_ctx_retain: load_sym(&lib, "cuDevicePrimaryCtxRetain")?,
                cu_device_primary_ctx_release,
                cu_device_primary_ctx_set_flags: load_opt_sym(
                    &lib,
                    "cuDevicePrimaryCtxSetFlags_v2",
                )
                .or_else(|| load_opt_sym(&lib, "cuDevicePrimaryCtxSetFlags")),
                cu_device_primary_ctx_get_state: load_opt_sym(&lib, "cuDevicePrimaryCtxGetState"),
                cu_ctx_set_current: load_sym(&lib, "cuCtxSetCurrent")?,
                cu_ctx_get_current: load_sym(&lib, "cuCtxGetCurrent")?,
                cu_ctx_get_flags: load_opt_sym(&lib, "cuCtxGetFlags"),
                cu_ctx_synchronize: load_sym(&lib, "cuCtxSynchronize")?,
                cu_mem_alloc: load_sym(&lib, "cuMemAlloc_v2")?,
                cu_mem_free: load_sym(&lib, "cuMemFree_v2")?,
                cu_memset_d8_async: load_sym(&lib, "cuMemsetD8Async")?,
                cu_memset_d32_async: load_sym(&lib, "cuMemsetD32Async")?,
                cu_memcpy_htod_async: load_sym(&lib, "cuMemcpyHtoDAsync_v2")?,
                cu_memcpy_dtoh_async: load_sym(&lib, "cuMemcpyDtoHAsync_v2")?,
                cu_memcpy_dtod_async: load_sym(&lib, "cuMemcpyDtoDAsync_v2")?,
                cu_memcpy_2d_async: load_sym(&lib, "cuMemcpy2DAsync_v2")?,
                cu_stream_create: load_sym(&lib, "cuStreamCreate")?,
                cu_stream_synchronize: load_sym(&lib, "cuStreamSynchronize")?,
                cu_stream_query: load_sym(&lib, "cuStreamQuery")?,
                cu_stream_wait_event: load_sym(&lib, "cuStreamWaitEvent")?,
                cu_stream_destroy: load_sym(&lib, "cuStreamDestroy_v2")?,
                cu_event_create: load_sym(&lib, "cuEventCreate")?,
                cu_event_record: load_sym(&lib, "cuEventRecord")?,
                cu_event_query: load_opt_sym(&lib, "cuEventQuery"),
                cu_event_synchronize: load_sym(&lib, "cuEventSynchronize")?,
                cu_event_elapsed_time: load_sym(&lib, "cuEventElapsedTime")?,
                cu_event_destroy: load_sym(&lib, "cuEventDestroy_v2")?,
                cu_module_load_data_ex: load_sym(&lib, "cuModuleLoadDataEx")?,
                cu_module_get_function: load_sym(&lib, "cuModuleGetFunction")?,
                cu_module_unload: load_sym(&lib, "cuModuleUnload")?,
                cu_launch_kernel: load_sym(&lib, "cuLaunchKernel")?,
                cu_graphics_d3d11_register_resource: load_opt_sym(
                    &lib,
                    "cuGraphicsD3D11RegisterResource",
                ),
                cu_graphics_unregister_resource: load_opt_sym(
                    &lib,
                    "cuGraphicsUnregisterResource",
                ),
                cu_graphics_map_resources: load_opt_sym(&lib, "cuGraphicsMapResources"),
                cu_graphics_unmap_resources: load_opt_sym(&lib, "cuGraphicsUnmapResources"),
                cu_graphics_subresource_get_mapped_array: load_opt_sym(
                    &lib,
                    "cuGraphicsSubResourceGetMappedArray",
                ),
                cu_graphics_resource_get_mapped_pointer: load_opt_sym(
                    &lib,
                    "cuGraphicsResourceGetMappedPointer_v2",
                ),
                cu_graphics_resource_set_map_flags: load_opt_sym(
                    &lib,
                    "cuGraphicsResourceSetMapFlags_v2",
                ),
                cu_d3d11_get_device: load_opt_sym(&lib, "cuD3D11GetDevice"),
            }
        };

        let driver = Self { _lib: lib, api };
        let rc = unsafe { (driver.api.cu_init)(0) };
        driver.check(rc, "cuInit")?;
        Ok(driver)
    }

    #[inline]
    pub fn check(&self, code: CUresult, op: &'static str) -> Result<()> {
        if code == CUDA_SUCCESS {
            return Ok(());
        }
        Err(self.make_error(code, op))
    }

    pub fn make_error(&self, code: CUresult, op: &'static str) -> CudaError {
        let mut name_ptr: *const c_char = std::ptr::null();
        let mut desc_ptr: *const c_char = std::ptr::null();
        unsafe {
            let _ = (self.api.cu_get_error_name)(code, &mut name_ptr);
            let _ = (self.api.cu_get_error_string)(code, &mut desc_ptr);
        }
        let name = if !name_ptr.is_null() {
            unsafe { CStr::from_ptr(name_ptr) }
                .to_string_lossy()
                .into_owned()
        } else {
            "UNKNOWN_ERROR".to_owned()
        };
        let description = if !desc_ptr.is_null() {
            unsafe { CStr::from_ptr(desc_ptr) }
                .to_string_lossy()
                .into_owned()
        } else {
            "no description".to_owned()
        };
        CudaError::Driver {
            op,
            code,
            name,
            description,
        }
    }

    pub fn device_count(&self) -> Result<i32> {
        let mut count = 0i32;
        let rc = unsafe { (self.api.cu_device_get_count)(&mut count) };
        self.check(rc, "cuDeviceGetCount")?;
        Ok(count)
    }
}

/// Physical CUDA device metadata and handle.
#[derive(Clone)]
pub struct CudaDevice {
    driver: Arc<CudaDriver>,
    ordinal: i32,
    raw: CUdevice,
    name: String,
    major: i32,
    minor: i32,
    total_mem_bytes: usize,
    multiprocessor_count: i32,
}

impl std::fmt::Debug for CudaDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CudaDevice")
            .field("ordinal", &self.ordinal)
            .field("name", &self.name)
            .field("compute_capability", &(self.major, self.minor))
            .field("total_mem_bytes", &self.total_mem_bytes)
            .field("multiprocessor_count", &self.multiprocessor_count)
            .finish()
    }
}

impl CudaDevice {
    pub fn get(ordinal: i32) -> Result<Self> {
        let driver = CudaDriver::global()?;
        Self::from_driver(driver, ordinal)
    }

    pub fn from_driver(driver: Arc<CudaDriver>, ordinal: i32) -> Result<Self> {
        let mut raw: CUdevice = 0;
        let rc = unsafe { (driver.api.cu_device_get)(&mut raw, ordinal) };
        driver.check(rc, "cuDeviceGet")?;

        let mut name_buf = [0u8; 256];
        let rc = unsafe {
            (driver.api.cu_device_get_name)(
                name_buf.as_mut_ptr() as *mut c_char,
                name_buf.len() as i32,
                raw,
            )
        };
        driver.check(rc, "cuDeviceGetName")?;
        let nul_pos = name_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_buf.len());
        let name = String::from_utf8_lossy(&name_buf[..nul_pos]).into_owned();

        let major = Self::query_attr(&driver, raw, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR)?;
        let minor = Self::query_attr(&driver, raw, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR)?;
        let multiprocessor_count =
            Self::query_attr(&driver, raw, CU_DEVICE_ATTRIBUTE_MULTIPROCESSOR_COUNT)?;

        let mut total_mem_bytes: usize = 0;
        let rc = unsafe { (driver.api.cu_device_total_mem)(&mut total_mem_bytes, raw) };
        driver.check(rc, "cuDeviceTotalMem_v2")?;

        Ok(Self {
            driver,
            ordinal,
            raw,
            name,
            major,
            minor,
            total_mem_bytes,
            multiprocessor_count,
        })
    }

    fn query_attr(driver: &CudaDriver, raw: CUdevice, attrib: i32) -> Result<i32> {
        let mut val = 0i32;
        let rc = unsafe { (driver.api.cu_device_get_attribute)(&mut val, attrib, raw) };
        driver.check(rc, "cuDeviceGetAttribute")?;
        Ok(val)
    }

    pub fn attribute(&self, attrib: i32) -> Result<i32> {
        Self::query_attr(&self.driver, self.raw, attrib)
    }

    #[inline]
    pub fn driver(&self) -> &Arc<CudaDriver> {
        &self.driver
    }

    #[inline]
    pub fn ordinal(&self) -> i32 {
        self.ordinal
    }

    #[inline]
    pub fn raw(&self) -> CUdevice {
        self.raw
    }

    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[inline]
    pub fn compute_capability(&self) -> (i32, i32) {
        (self.major, self.minor)
    }

    pub fn compute_arch(&self) -> String {
        format!("compute_{}{}", self.major, self.minor)
    }

    pub fn sm_arch(&self) -> String {
        format!("sm_{}{}", self.major, self.minor)
    }

    #[inline]
    pub fn total_mem_bytes(&self) -> usize {
        self.total_mem_bytes
    }

    #[inline]
    pub fn multiprocessor_count(&self) -> i32 {
        self.multiprocessor_count
    }
}

pub(crate) struct CudaContextInner {
    pub(crate) driver: Arc<CudaDriver>,
    pub(crate) device: CudaDevice,
    pub(crate) raw: CUcontext,
}

unsafe impl Send for CudaContextInner {}
unsafe impl Sync for CudaContextInner {}

impl CudaContextInner {
    pub(crate) fn ensure_current(&self) -> Result<()> {
        let mut cur: CUcontext = std::ptr::null_mut();
        let rc = unsafe { (self.driver.api.cu_ctx_get_current)(&mut cur) };
        if rc != CUDA_SUCCESS || cur != self.raw {
            let rc_set = unsafe { (self.driver.api.cu_ctx_set_current)(self.raw) };
            self.driver.check(rc_set, "cuCtxSetCurrent")?;
        }
        Ok(())
    }
}

impl Drop for CudaContextInner {
    fn drop(&mut self) {
        let rc = unsafe { (self.driver.api.cu_device_primary_ctx_release)(self.device.raw()) };
        if rc != CUDA_SUCCESS {
            tracing::warn!("cuDevicePrimaryCtxRelease_v2 failed during drop: code={rc}");
        }
    }
}

/// Shared RAII handle retaining the CUDA primary context on a device.
///
/// Cloning `CudaContext` shares the exact same retained `CUcontext` (`CuContextHandle`)
/// so `cuda-core`, `nvdec`, `ai-pipeline`, and `d3d11-present` interoperate zero-copy.
#[derive(Clone)]
pub struct CudaContext {
    inner: Arc<CudaContextInner>,
}

impl std::fmt::Debug for CudaContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CudaContext")
            .field("handle", &self.handle())
            .field("device", &self.inner.device)
            .finish()
    }
}

impl CudaContext {
    pub fn retain_primary(device_ordinal: i32) -> Result<Self> {
        let device = CudaDevice::get(device_ordinal)?;
        Self::retain_primary_on(device)
    }

    pub fn retain_primary_on(device: CudaDevice) -> Result<Self> {
        // Request blocking CPU synchronization instead of 100% busy-wait spin polling on
        // stream/context/D2H waits. Falls back cleanly if another component already activated
        // the primary context under older drivers that disallow changing flags once active.
        if let Some(set_flags) = device.driver().api.cu_device_primary_ctx_set_flags {
            let mut desired_flags = CU_CTX_SCHED_BLOCKING_SYNC;
            let mut already_blocking = false;
            if let Some(get_state) = device.driver().api.cu_device_primary_ctx_get_state {
                let mut existing_flags = 0u32;
                let mut active = 0i32;
                let rc_state =
                    unsafe { get_state(device.raw(), &mut existing_flags, &mut active) };
                if rc_state == CUDA_SUCCESS {
                    already_blocking =
                        active != 0 && (existing_flags & CU_CTX_SCHED_MASK) == CU_CTX_SCHED_BLOCKING_SYNC;
                    desired_flags =
                        (existing_flags & !CU_CTX_SCHED_MASK) | CU_CTX_SCHED_BLOCKING_SYNC;
                }
            }
            if !already_blocking {
                let rc_flags = unsafe { set_flags(device.raw(), desired_flags) };
                if rc_flags != CUDA_SUCCESS {
                    if rc_flags == CUDA_ERROR_PRIMARY_CONTEXT_ACTIVE {
                        tracing::debug!(
                            "primary CUDA context on device {} already active; retaining existing scheduling flags",
                            device.ordinal()
                        );
                    } else {
                        let err = device
                            .driver()
                            .make_error(rc_flags, "cuDevicePrimaryCtxSetFlags");
                        tracing::warn!(
                            error = %err,
                            "cuDevicePrimaryCtxSetFlags({:#x}) fell back before retain",
                            desired_flags
                        );
                    }
                }
            }
        }

        let mut raw: CUcontext = std::ptr::null_mut();
        let rc = unsafe {
            (device.driver().api.cu_device_primary_ctx_retain)(&mut raw, device.raw())
        };
        device.driver().check(rc, "cuDevicePrimaryCtxRetain")?;
        let rc_set = unsafe { (device.driver().api.cu_ctx_set_current)(raw) };
        if rc_set != CUDA_SUCCESS {
            unsafe {
                let _ = (device.driver().api.cu_device_primary_ctx_release)(device.raw());
            }
            return Err(device.driver().make_error(rc_set, "cuCtxSetCurrent"));
        }
        let driver = Arc::clone(device.driver());
        Ok(Self {
            inner: Arc::new(CudaContextInner {
                driver,
                device,
                raw,
            }),
        })
    }

    /// Queries the active primary context state `(flags, active)` on `device`.
    pub fn primary_ctx_state(device: &CudaDevice) -> Result<(u32, bool)> {
        let get_state = device
            .driver()
            .api
            .cu_device_primary_ctx_get_state
            .ok_or_else(|| {
                CudaError::InvalidArgument(
                    "cuDevicePrimaryCtxGetState missing from nvcuda.dll".to_owned(),
                )
            })?;
        let mut flags = 0u32;
        let mut active = 0i32;
        let rc = unsafe { get_state(device.raw(), &mut flags, &mut active) };
        device
            .driver()
            .check(rc, "cuDevicePrimaryCtxGetState")?;
        Ok((flags, active != 0))
    }

    /// Returns the flags of the current CUDA context (`cuCtxGetFlags`).
    pub fn flags(&self) -> Result<u32> {
        let get_flags = self.inner.driver.api.cu_ctx_get_flags.ok_or_else(|| {
            CudaError::InvalidArgument("cuCtxGetFlags missing from nvcuda.dll".to_owned())
        })?;
        self.inner.ensure_current()?;
        let mut flags = 0u32;
        let rc = unsafe { get_flags(&mut flags) };
        self.inner.driver.check(rc, "cuCtxGetFlags")?;
        Ok(flags)
    }

    /// Returns `true` when this context uses `CU_CTX_SCHED_BLOCKING_SYNC` (`0x04`).
    pub fn is_blocking_sync(&self) -> Result<bool> {
        Ok((self.flags()? & CU_CTX_SCHED_MASK) == CU_CTX_SCHED_BLOCKING_SYNC)
    }

    #[inline]
    pub(crate) fn inner(&self) -> &Arc<CudaContextInner> {
        &self.inner
    }

    #[inline]
    pub fn driver(&self) -> &Arc<CudaDriver> {
        &self.inner.driver
    }

    #[inline]
    pub fn device(&self) -> &CudaDevice {
        &self.inner.device
    }

    #[inline]
    pub fn handle(&self) -> CuContextHandle {
        CuContextHandle(self.inner.raw as usize)
    }

    #[inline]
    pub fn raw(&self) -> CUcontext {
        self.inner.raw
    }

    pub fn make_current(&self) -> Result<()> {
        self.inner.ensure_current()
    }

    pub fn synchronize(&self) -> Result<()> {
        self.inner.ensure_current()?;
        let rc = unsafe { (self.inner.driver.api.cu_ctx_synchronize)() };
        self.inner.driver.check(rc, "cuCtxSynchronize")
    }

    /// Returns `(free_bytes, total_bytes)` on this device context.
    pub fn mem_info(&self) -> Result<(usize, usize)> {
        self.inner.ensure_current()?;
        let mut free = 0usize;
        let mut total = 0usize;
        let rc = unsafe { (self.inner.driver.api.cu_mem_get_info)(&mut free, &mut total) };
        self.inner.driver.check(rc, "cuMemGetInfo_v2")?;
        Ok((free, total))
    }

    pub fn alloc(&self, size_bytes: usize) -> Result<CudaBuffer> {
        CudaBuffer::alloc(self, size_bytes)
    }

    pub fn alloc_zeroed(&self, size_bytes: usize, stream: CuStreamHandle) -> Result<CudaBuffer> {
        CudaBuffer::alloc_zeroed(self, size_bytes, stream)
    }

    pub fn create_stream(&self) -> Result<CudaStream> {
        CudaStream::new(self)
    }

    pub fn create_non_blocking_stream(&self) -> Result<CudaStream> {
        CudaStream::new_non_blocking(self)
    }

    pub fn create_event(&self) -> Result<CudaEvent> {
        CudaEvent::new(self)
    }

    pub fn create_timer(&self) -> Result<CudaTimer> {
        CudaTimer::new(self)
    }

    pub fn load_ptx(&self, ptx: &str) -> Result<CudaModule> {
        CudaModule::from_ptx(self, ptx)
    }

    pub fn copy_htod_raw(
        &self,
        dst: CuDevicePtr,
        src: &[u8],
        stream: CuStreamHandle,
    ) -> Result<()> {
        if src.is_empty() {
            return Ok(());
        }
        if dst.is_null() {
            return Err(CudaError::InvalidArgument(
                "copy_htod_raw destination pointer is null".to_owned(),
            ));
        }
        self.inner.ensure_current()?;
        let rc = unsafe {
            (self.inner.driver.api.cu_memcpy_htod_async)(
                dst.0,
                src.as_ptr() as *const c_void,
                src.len(),
                stream.as_ptr(),
            )
        };
        self.inner.driver.check(rc, "cuMemcpyHtoDAsync_v2")
    }

    pub fn copy_dtoh_raw(
        &self,
        dst: &mut [u8],
        src: CuDevicePtr,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if dst.is_empty() {
            return Ok(());
        }
        if src.is_null() {
            return Err(CudaError::InvalidArgument(
                "copy_dtoh_raw source pointer is null".to_owned(),
            ));
        }
        self.inner.ensure_current()?;
        let rc = unsafe {
            (self.inner.driver.api.cu_memcpy_dtoh_async)(
                dst.as_mut_ptr() as *mut c_void,
                src.0,
                dst.len(),
                stream.as_ptr(),
            )
        };
        self.inner.driver.check(rc, "cuMemcpyDtoHAsync_v2")
    }

    pub fn copy_dtod_raw(
        &self,
        dst: CuDevicePtr,
        src: CuDevicePtr,
        bytes: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        if dst.is_null() || src.is_null() {
            return Err(CudaError::InvalidArgument(
                "copy_dtod_raw pointer is null".to_owned(),
            ));
        }
        self.inner.ensure_current()?;
        let rc = unsafe {
            (self.inner.driver.api.cu_memcpy_dtod_async)(dst.0, src.0, bytes, stream.as_ptr())
        };
        self.inner.driver.check(rc, "cuMemcpyDtoDAsync_v2")
    }

    /// Executes an async 2D CUDA memcpy (`cuMemcpy2DAsync_v2`).
    ///
    /// # Safety
    /// Any device, host, or CUDA array pointers in `desc` must be valid for the
    /// specified offsets, pitches, and dimensions for the duration of the async copy.
    pub unsafe fn copy_2d_async(
        &self,
        desc: &CUDA_MEMCPY2D,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.inner.ensure_current()?;
        let rc = (self.inner.driver.api.cu_memcpy_2d_async)(desc, stream.as_ptr());
        self.inner.driver.check(rc, "cuMemcpy2DAsync_v2")
    }

    /// Convenience 2D device-to-device copy using `cuMemcpy2DAsync_v2`.
    #[allow(clippy::too_many_arguments)]
    pub fn copy_2d_dtod_async(
        &self,
        dst: CuDevicePtr,
        dst_pitch: usize,
        src: CuDevicePtr,
        src_pitch: usize,
        width_in_bytes: usize,
        height: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if width_in_bytes == 0 || height == 0 {
            return Ok(());
        }
        if dst.is_null() || src.is_null() {
            return Err(CudaError::InvalidArgument(
                "copy_2d_dtod_async pointer is null".to_owned(),
            ));
        }
        let desc = CUDA_MEMCPY2D {
            src_memory_type: CU_MEMORYTYPE_DEVICE,
            src_device: src.0,
            src_pitch,
            dst_memory_type: CU_MEMORYTYPE_DEVICE,
            dst_device: dst.0,
            dst_pitch,
            width_in_bytes,
            height,
            ..Default::default()
        };
        unsafe { self.copy_2d_async(&desc, stream) }
    }

    /// Async 2D copy from linear device memory into a mapped CUDA array (`CUarray`).
    ///
    /// # Safety
    /// `dst_array` must be a valid `CUarray` (e.g. from `CudaGraphicsResource::mapped_array`)
    /// with dimensions compatible with `width_in_bytes` and `height`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn copy_2d_device_to_array_async(
        &self,
        dst_array: CUarray,
        dst_x_in_bytes: usize,
        dst_y: usize,
        src: CuDevicePtr,
        src_pitch: usize,
        width_in_bytes: usize,
        height: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if width_in_bytes == 0 || height == 0 {
            return Ok(());
        }
        if dst_array.is_null() || src.is_null() {
            return Err(CudaError::InvalidArgument(
                "copy_2d_device_to_array_async null pointer".to_owned(),
            ));
        }
        let desc = CUDA_MEMCPY2D {
            src_memory_type: CU_MEMORYTYPE_DEVICE,
            src_device: src.0,
            src_pitch,
            dst_x_in_bytes,
            dst_y,
            dst_memory_type: CU_MEMORYTYPE_ARRAY,
            dst_array,
            width_in_bytes,
            height,
            ..Default::default()
        };
        self.copy_2d_async(&desc, stream)
    }
}

/// RAII registered D3D11/graphics interop resource (`cuGraphicsD3D11RegisterResource` / `cuGraphicsUnregisterResource`).
pub struct CudaGraphicsResource {
    ctx: Arc<CudaContextInner>,
    raw: CUgraphicsResource,
}

unsafe impl Send for CudaGraphicsResource {}
unsafe impl Sync for CudaGraphicsResource {}

impl CudaGraphicsResource {
    /// Registers an `ID3D11Resource*` (`ID3D11Texture2D*` / `ID3D11Buffer*`) for CUDA interop.
    ///
    /// # Safety
    /// `d3d_resource` must be a valid non-null `ID3D11Resource*` pointer created on the same GPU
    /// adapter as `ctx`, and must remain alive until this `CudaGraphicsResource` is dropped.
    pub unsafe fn register_d3d11(
        ctx: &CudaContext,
        d3d_resource: *mut c_void,
        flags: u32,
    ) -> Result<Self> {
        if d3d_resource.is_null() {
            return Err(CudaError::InvalidArgument(
                "register_d3d11 received null resource pointer".to_owned(),
            ));
        }
        let register_fn = ctx
            .driver()
            .api
            .cu_graphics_d3d11_register_resource
            .ok_or_else(|| {
                CudaError::InvalidArgument(
                    "cuGraphicsD3D11RegisterResource missing from nvcuda.dll".to_owned(),
                )
            })?;
        ctx.inner().ensure_current()?;
        let mut raw: CUgraphicsResource = std::ptr::null_mut();
        let rc = register_fn(&mut raw, d3d_resource, flags);
        ctx.driver().check(rc, "cuGraphicsD3D11RegisterResource")?;
        Ok(Self {
            ctx: Arc::clone(ctx.inner()),
            raw,
        })
    }

    #[inline]
    pub fn raw(&self) -> CUgraphicsResource {
        self.raw
    }

    pub fn set_map_flags(&mut self, flags: u32) -> Result<()> {
        let set_fn = self
            .ctx
            .driver
            .api
            .cu_graphics_resource_set_map_flags
            .ok_or_else(|| {
                CudaError::InvalidArgument(
                    "cuGraphicsResourceSetMapFlags_v2 missing from nvcuda.dll".to_owned(),
                )
            })?;
        self.ctx.ensure_current()?;
        let rc = unsafe { set_fn(self.raw, flags) };
        self.ctx.driver.check(rc, "cuGraphicsResourceSetMapFlags_v2")
    }

    pub fn map(&mut self, stream: CuStreamHandle) -> Result<MappedGraphicsResource<'_>> {
        let map_fn = self
            .ctx
            .driver
            .api
            .cu_graphics_map_resources
            .ok_or_else(|| {
                CudaError::InvalidArgument(
                    "cuGraphicsMapResources missing from nvcuda.dll".to_owned(),
                )
            })?;
        self.ctx.ensure_current()?;
        let mut res = self.raw;
        let rc = unsafe { map_fn(1, &mut res, stream.as_ptr()) };
        self.ctx.driver.check(rc, "cuGraphicsMapResources")?;
        Ok(MappedGraphicsResource {
            resource: self,
            stream,
        })
    }
}

impl Drop for CudaGraphicsResource {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            if let Some(unreg) = self.ctx.driver.api.cu_graphics_unregister_resource {
                let _ = self.ctx.ensure_current();
                let rc = unsafe { unreg(self.raw) };
                if rc != CUDA_SUCCESS {
                    tracing::warn!("cuGraphicsUnregisterResource failed during drop: code={rc}");
                }
            }
        }
    }
}

/// Scoped guard keeping a `CudaGraphicsResource` mapped until dropped (or explicitly `unmap`ped).
pub struct MappedGraphicsResource<'a> {
    resource: &'a mut CudaGraphicsResource,
    stream: CuStreamHandle,
}

impl MappedGraphicsResource<'_> {
    pub fn mapped_array(&self, array_index: u32, mip_level: u32) -> Result<CUarray> {
        let get_arr = self
            .resource
            .ctx
            .driver
            .api
            .cu_graphics_subresource_get_mapped_array
            .ok_or_else(|| {
                CudaError::InvalidArgument(
                    "cuGraphicsSubResourceGetMappedArray missing from nvcuda.dll".to_owned(),
                )
            })?;
        self.resource.ctx.ensure_current()?;
        let mut arr: CUarray = std::ptr::null_mut();
        let rc = unsafe { get_arr(&mut arr, self.resource.raw, array_index, mip_level) };
        self.resource
            .ctx
            .driver
            .check(rc, "cuGraphicsSubResourceGetMappedArray")?;
        Ok(arr)
    }

    pub fn unmap(self) -> Result<()> {
        let unmap_fn = self
            .resource
            .ctx
            .driver
            .api
            .cu_graphics_unmap_resources
            .ok_or_else(|| {
                CudaError::InvalidArgument(
                    "cuGraphicsUnmapResources missing from nvcuda.dll".to_owned(),
                )
            })?;
        self.resource.ctx.ensure_current()?;
        let mut res = self.resource.raw;
        let rc = unsafe { unmap_fn(1, &mut res, self.stream.as_ptr()) };
        let res_check = self.resource.ctx.driver.check(rc, "cuGraphicsUnmapResources");
        std::mem::forget(self);
        res_check
    }
}

impl Drop for MappedGraphicsResource<'_> {
    fn drop(&mut self) {
        if let Some(unmap_fn) = self.resource.ctx.driver.api.cu_graphics_unmap_resources {
            let _ = self.resource.ctx.ensure_current();
            let mut res = self.resource.raw;
            let rc = unsafe { unmap_fn(1, &mut res, self.stream.as_ptr()) };
            if rc != CUDA_SUCCESS {
                tracing::warn!("cuGraphicsUnmapResources failed during drop: code={rc}");
            }
        }
    }
}

/// RAII CUDA stream (`cuStreamCreate` / `cuStreamDestroy_v2`).
pub struct CudaStream {
    ctx: Arc<CudaContextInner>,
    raw: CUstream,
}

unsafe impl Send for CudaStream {}
unsafe impl Sync for CudaStream {}

impl CudaStream {
    pub fn new(ctx: &CudaContext) -> Result<Self> {
        Self::create_with_flags(ctx, CU_STREAM_DEFAULT)
    }

    pub fn new_non_blocking(ctx: &CudaContext) -> Result<Self> {
        Self::create_with_flags(ctx, CU_STREAM_NON_BLOCKING)
    }

    pub fn create_with_flags(ctx: &CudaContext, flags: u32) -> Result<Self> {
        ctx.inner().ensure_current()?;
        let mut raw: CUstream = std::ptr::null_mut();
        let rc = unsafe { (ctx.driver().api.cu_stream_create)(&mut raw, flags) };
        ctx.driver().check(rc, "cuStreamCreate")?;
        Ok(Self {
            ctx: Arc::clone(ctx.inner()),
            raw,
        })
    }

    #[inline]
    pub fn handle(&self) -> CuStreamHandle {
        CuStreamHandle(self.raw as usize)
    }

    #[inline]
    pub fn raw(&self) -> CUstream {
        self.raw
    }

    pub fn synchronize(&self) -> Result<()> {
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_stream_synchronize)(self.raw) };
        self.ctx.driver.check(rc, "cuStreamSynchronize")
    }

    pub fn is_ready(&self) -> Result<bool> {
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_stream_query)(self.raw) };
        if rc == CUDA_SUCCESS {
            Ok(true)
        } else if rc == CUDA_ERROR_NOT_READY {
            Ok(false)
        } else {
            Err(self.ctx.driver.make_error(rc, "cuStreamQuery"))
        }
    }

    pub fn wait_event(&self, event: &CudaEvent) -> Result<()> {
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_stream_wait_event)(self.raw, event.raw(), 0) };
        self.ctx.driver.check(rc, "cuStreamWaitEvent")
    }
}

impl Drop for CudaStream {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            let _ = self.ctx.ensure_current();
            let rc = unsafe { (self.ctx.driver.api.cu_stream_destroy)(self.raw) };
            if rc != CUDA_SUCCESS {
                tracing::warn!("cuStreamDestroy_v2 failed during drop: code={rc}");
            }
        }
    }
}

/// RAII CUDA device memory buffer (`cuMemAlloc_v2` / `cuMemFree_v2`).
pub struct CudaBuffer {
    ctx: Arc<CudaContextInner>,
    ptr: CUdeviceptr,
    size_bytes: usize,
}

unsafe impl Send for CudaBuffer {}
unsafe impl Sync for CudaBuffer {}

impl CudaBuffer {
    pub fn alloc(ctx: &CudaContext, size_bytes: usize) -> Result<Self> {
        if size_bytes == 0 {
            return Ok(Self {
                ctx: Arc::clone(ctx.inner()),
                ptr: 0,
                size_bytes: 0,
            });
        }
        ctx.inner().ensure_current()?;
        let mut ptr: CUdeviceptr = 0;
        let rc = unsafe { (ctx.driver().api.cu_mem_alloc)(&mut ptr, size_bytes) };
        ctx.driver().check(rc, "cuMemAlloc_v2")?;
        Ok(Self {
            ctx: Arc::clone(ctx.inner()),
            ptr,
            size_bytes,
        })
    }

    pub fn alloc_zeroed(
        ctx: &CudaContext,
        size_bytes: usize,
        stream: CuStreamHandle,
    ) -> Result<Self> {
        let buf = Self::alloc(ctx, size_bytes)?;
        if size_bytes > 0 {
            buf.memset_u8_async(0, stream)?;
        }
        Ok(buf)
    }

    /// Grows the buffer if `size_bytes < required_bytes`, preserving nothing.
    pub fn ensure_size(&mut self, required_bytes: usize) -> Result<()> {
        if self.size_bytes >= required_bytes {
            return Ok(());
        }
        self.ctx.ensure_current()?;
        let mut new_ptr: CUdeviceptr = 0;
        let rc = unsafe { (self.ctx.driver.api.cu_mem_alloc)(&mut new_ptr, required_bytes) };
        self.ctx.driver.check(rc, "cuMemAlloc_v2")?;
        if self.ptr != 0 {
            let _ = unsafe { (self.ctx.driver.api.cu_mem_free)(self.ptr) };
        }
        self.ptr = new_ptr;
        self.size_bytes = required_bytes;
        Ok(())
    }

    /// Releases the underlying CUDA device memory immediately without waiting for `Drop`.
    pub fn release(&mut self) {
        if self.ptr != 0 {
            let _ = self.ctx.ensure_current();
            let rc = unsafe { (self.ctx.driver.api.cu_mem_free)(self.ptr) };
            if rc != CUDA_SUCCESS {
                tracing::warn!("cuMemFree_v2 failed during release: code={rc}");
            }
            self.ptr = 0;
            self.size_bytes = 0;
        }
    }

    #[inline]
    pub fn ptr(&self) -> CuDevicePtr {
        CuDevicePtr(self.ptr)
    }

    #[inline]
    pub fn raw_ptr(&self) -> CUdeviceptr {
        self.ptr
    }

    #[inline]
    pub fn size_bytes(&self) -> usize {
        self.size_bytes
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.size_bytes == 0
    }

    pub fn memset_u8_async(&self, value: u8, stream: CuStreamHandle) -> Result<()> {
        if self.size_bytes == 0 {
            return Ok(());
        }
        self.ctx.ensure_current()?;
        let rc = unsafe {
            (self.ctx.driver.api.cu_memset_d8_async)(
                self.ptr,
                value,
                self.size_bytes,
                stream.as_ptr(),
            )
        };
        self.ctx.driver.check(rc, "cuMemsetD8Async")
    }

    pub fn upload_async(&self, src: &[u8], stream: CuStreamHandle) -> Result<()> {
        if src.len() > self.size_bytes {
            return Err(CudaError::InvalidArgument(format!(
                "upload_async overflow: src={} bytes, buffer={} bytes",
                src.len(),
                self.size_bytes
            )));
        }
        if src.is_empty() {
            return Ok(());
        }
        self.ctx.ensure_current()?;
        let rc = unsafe {
            (self.ctx.driver.api.cu_memcpy_htod_async)(
                self.ptr,
                src.as_ptr() as *const c_void,
                src.len(),
                stream.as_ptr(),
            )
        };
        self.ctx.driver.check(rc, "cuMemcpyHtoDAsync_v2")
    }

    pub fn upload_sync(&self, src: &[u8]) -> Result<()> {
        self.upload_async(src, CuStreamHandle::default())?;
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_stream_synchronize)(std::ptr::null_mut()) };
        self.ctx.driver.check(rc, "cuStreamSynchronize")
    }

    pub fn download_async(&self, dst: &mut [u8], stream: CuStreamHandle) -> Result<()> {
        if dst.len() > self.size_bytes {
            return Err(CudaError::InvalidArgument(format!(
                "download_async overflow: dst={} bytes, buffer={} bytes",
                dst.len(),
                self.size_bytes
            )));
        }
        if dst.is_empty() {
            return Ok(());
        }
        self.ctx.ensure_current()?;
        let rc = unsafe {
            (self.ctx.driver.api.cu_memcpy_dtoh_async)(
                dst.as_mut_ptr() as *mut c_void,
                self.ptr,
                dst.len(),
                stream.as_ptr(),
            )
        };
        self.ctx.driver.check(rc, "cuMemcpyDtoHAsync_v2")
    }

    pub fn download_sync(&self, dst: &mut [u8]) -> Result<()> {
        self.download_async(dst, CuStreamHandle::default())?;
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_stream_synchronize)(std::ptr::null_mut()) };
        self.ctx.driver.check(rc, "cuStreamSynchronize")
    }

    pub fn download_to_vec(&self) -> Result<Vec<u8>> {
        let mut out = vec![0u8; self.size_bytes];
        self.download_sync(&mut out)?;
        Ok(out)
    }

    pub fn copy_from_device_async(
        &self,
        src: CuDevicePtr,
        bytes: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if bytes > self.size_bytes {
            return Err(CudaError::InvalidArgument(format!(
                "copy_from_device_async overflow: bytes={}, buffer={}",
                bytes, self.size_bytes
            )));
        }
        if bytes == 0 {
            return Ok(());
        }
        if src.is_null() {
            return Err(CudaError::InvalidArgument(
                "copy_from_device_async source is null".to_owned(),
            ));
        }
        self.ctx.ensure_current()?;
        let rc = unsafe {
            (self.ctx.driver.api.cu_memcpy_dtod_async)(self.ptr, src.0, bytes, stream.as_ptr())
        };
        self.ctx.driver.check(rc, "cuMemcpyDtoDAsync_v2")
    }

    pub fn upload_pod_async<T: bytemuck::Pod>(
        &self,
        data: &[T],
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.upload_async(bytemuck::cast_slice(data), stream)
    }

    pub fn download_pod_sync<T: bytemuck::Pod + bytemuck::Zeroable>(
        &self,
        count: usize,
    ) -> Result<Vec<T>> {
        let mut out = vec![T::zeroed(); count];
        self.download_sync(bytemuck::cast_slice_mut(&mut out))?;
        Ok(out)
    }
}

impl Drop for CudaBuffer {
    fn drop(&mut self) {
        if self.ptr != 0 {
            let _ = self.ctx.ensure_current();
            let rc = unsafe { (self.ctx.driver.api.cu_mem_free)(self.ptr) };
            if rc != CUDA_SUCCESS {
                tracing::warn!("cuMemFree_v2 failed during drop: code={rc}");
            }
        }
    }
}

/// RAII CUDA event (`cuEventCreate` / `cuEventDestroy_v2`).
pub struct CudaEvent {
    ctx: Arc<CudaContextInner>,
    raw: CUevent,
}

unsafe impl Send for CudaEvent {}
unsafe impl Sync for CudaEvent {}

impl CudaEvent {
    /// Creates a CUDA timing event using `CU_EVENT_BLOCKING_SYNC` (`0x01`) so `synchronize()`
    /// yields the OS thread instead of spin-polling a CPU core while preserving hardware timing.
    pub fn new(ctx: &CudaContext) -> Result<Self> {
        Self::new_with_flags(ctx, CU_EVENT_BLOCKING_SYNC)
    }

    pub fn new_with_flags(ctx: &CudaContext, flags: u32) -> Result<Self> {
        ctx.inner().ensure_current()?;
        let mut raw: CUevent = std::ptr::null_mut();
        let rc = unsafe { (ctx.driver().api.cu_event_create)(&mut raw, flags) };
        ctx.driver().check(rc, "cuEventCreate")?;
        Ok(Self {
            ctx: Arc::clone(ctx.inner()),
            raw,
        })
    }

    #[inline]
    pub fn raw(&self) -> CUevent {
        self.raw
    }

    pub fn record(&self, stream: CuStreamHandle) -> Result<()> {
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_event_record)(self.raw, stream.as_ptr()) };
        self.ctx.driver.check(rc, "cuEventRecord")
    }

    /// Non-blocking readiness check (`cuEventQuery`).
    pub fn is_ready(&self) -> Result<bool> {
        let query_fn = self.ctx.driver.api.cu_event_query.ok_or_else(|| {
            CudaError::InvalidArgument("cuEventQuery missing from nvcuda.dll".to_owned())
        })?;
        self.ctx.ensure_current()?;
        let rc = unsafe { query_fn(self.raw) };
        if rc == CUDA_SUCCESS {
            Ok(true)
        } else if rc == CUDA_ERROR_NOT_READY {
            Ok(false)
        } else {
            Err(self.ctx.driver.make_error(rc, "cuEventQuery"))
        }
    }

    pub fn synchronize(&self) -> Result<()> {
        self.ctx.ensure_current()?;
        let rc = unsafe { (self.ctx.driver.api.cu_event_synchronize)(self.raw) };
        self.ctx.driver.check(rc, "cuEventSynchronize")
    }

    pub fn elapsed_ms(start: &CudaEvent, end: &CudaEvent) -> Result<f32> {
        start.ctx.ensure_current()?;
        let mut ms = 0.0f32;
        let rc =
            unsafe { (start.ctx.driver.api.cu_event_elapsed_time)(&mut ms, start.raw, end.raw) };
        start.ctx.driver.check(rc, "cuEventElapsedTime")?;
        Ok(ms)
    }
}

impl Drop for CudaEvent {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            let _ = self.ctx.ensure_current();
            let rc = unsafe { (self.ctx.driver.api.cu_event_destroy)(self.raw) };
            if rc != CUDA_SUCCESS {
                tracing::warn!("cuEventDestroy_v2 failed during drop: code={rc}");
            }
        }
    }
}

/// GPU event pair helper for accurate per-stage kernel latency measurement.
pub struct CudaTimer {
    start: CudaEvent,
    end: CudaEvent,
}

impl CudaTimer {
    pub fn new(ctx: &CudaContext) -> Result<Self> {
        Ok(Self {
            start: CudaEvent::new(ctx)?,
            end: CudaEvent::new(ctx)?,
        })
    }

    pub fn record_start(&self, stream: CuStreamHandle) -> Result<()> {
        self.start.record(stream)
    }

    pub fn record_stop(&self, stream: CuStreamHandle) -> Result<()> {
        self.end.record(stream)
    }

    /// Synchronizes the stop event and returns GPU elapsed time in milliseconds.
    pub fn elapsed_ms(&self) -> Result<f32> {
        self.end.synchronize()?;
        CudaEvent::elapsed_ms(&self.start, &self.end)
    }

    /// Non-blocking timer readout: returns `Ok(Some(ms))` if `stop` has completed, or `Ok(None)` if pending.
    pub fn try_elapsed_ms(&self) -> Result<Option<f32>> {
        if !self.end.is_ready()? {
            return Ok(None);
        }
        Ok(Some(CudaEvent::elapsed_ms(&self.start, &self.end)?))
    }

    /// Records start, invokes `op`, records stop, synchronizes, and returns `(result, elapsed_ms)`.
    pub fn measure<F, R>(&self, stream: CuStreamHandle, op: F) -> Result<(R, f32)>
    where
        F: FnOnce() -> Result<R>,
    {
        self.record_start(stream)?;
        let res = op()?;
        self.record_stop(stream)?;
        let ms = self.elapsed_ms()?;
        Ok((res, ms))
    }
}

struct CudaModuleInner {
    ctx: Arc<CudaContextInner>,
    raw: CUmodule,
}

unsafe impl Send for CudaModuleInner {}
unsafe impl Sync for CudaModuleInner {}

impl Drop for CudaModuleInner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            let _ = self.ctx.ensure_current();
            let rc = unsafe { (self.ctx.driver.api.cu_module_unload)(self.raw) };
            if rc != CUDA_SUCCESS {
                tracing::warn!("cuModuleUnload failed during drop: code={rc}");
            }
        }
    }
}

/// RAII CUDA compiled module loaded via `cuModuleLoadDataEx`.
#[derive(Clone)]
pub struct CudaModule {
    inner: Arc<CudaModuleInner>,
}

impl CudaModule {
    pub fn from_ptx(ctx: &CudaContext, ptx: &str) -> Result<Self> {
        let trimmed = ptx.trim_end_matches('\0');
        let c_ptx = CString::new(trimmed)?;
        ctx.inner().ensure_current()?;
        let mut raw: CUmodule = std::ptr::null_mut();
        let rc = unsafe {
            (ctx.driver().api.cu_module_load_data_ex)(
                &mut raw,
                c_ptx.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        ctx.driver().check(rc, "cuModuleLoadDataEx")?;
        Ok(Self {
            inner: Arc::new(CudaModuleInner {
                ctx: Arc::clone(ctx.inner()),
                raw,
            }),
        })
    }

    pub fn get_function(&self, name: &str) -> Result<CudaFunction> {
        let c_name = CString::new(name)?;
        self.inner.ctx.ensure_current()?;
        let mut raw: CUfunction = std::ptr::null_mut();
        let rc = unsafe {
            (self.inner.ctx.driver.api.cu_module_get_function)(
                &mut raw,
                self.inner.raw,
                c_name.as_ptr(),
            )
        };
        self.inner.ctx.driver.check(rc, "cuModuleGetFunction")?;
        Ok(CudaFunction {
            module: Arc::clone(&self.inner),
            raw,
        })
    }
}

/// Kernel function handle retaining its parent `CudaModule`.
#[derive(Clone)]
pub struct CudaFunction {
    module: Arc<CudaModuleInner>,
    raw: CUfunction,
}

unsafe impl Send for CudaFunction {}
unsafe impl Sync for CudaFunction {}

impl CudaFunction {
    #[inline]
    pub fn raw(&self) -> CUfunction {
        self.raw
    }

    /// Launches the CUDA kernel on `stream`.
    ///
    /// # Safety
    /// Every element of `kernel_params` must point to a valid argument matching the
    /// exact C ABI parameter types and order of the compiled kernel function.
    pub unsafe fn launch(
        &self,
        grid: [u32; 3],
        block: [u32; 3],
        shared_mem_bytes: u32,
        stream: CuStreamHandle,
        kernel_params: &mut [*mut c_void],
    ) -> Result<()> {
        self.module.ctx.ensure_current()?;
        let rc = (self.module.ctx.driver.api.cu_launch_kernel)(
            self.raw,
            grid[0],
            grid[1],
            grid[2],
            block[0],
            block[1],
            block[2],
            shared_mem_bytes,
            stream.as_ptr(),
            kernel_params.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        self.module.ctx.driver.check(rc, "cuLaunchKernel")
    }
}
