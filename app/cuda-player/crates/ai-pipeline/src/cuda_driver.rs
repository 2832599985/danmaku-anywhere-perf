use crate::error::{AiError, Result};
use cuda_types::{CuContextHandle, CuDevicePtr, CuStreamHandle};
use libloading::Library;
use parking_lot::Mutex;
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::Arc;

type CuResult = i32;
type CuDevice = i32;
type CuContext = *mut c_void;
type CuStream = *mut c_void;
type CuEvent = *mut c_void;

const CUDA_SUCCESS: CuResult = 0;

type FnCuInit = unsafe extern "system" fn(flags: u32) -> CuResult;
type FnCuDeviceGet = unsafe extern "system" fn(device: *mut CuDevice, ordinal: i32) -> CuResult;
type FnCuDevicePrimaryCtxRetain =
    unsafe extern "system" fn(pctx: *mut CuContext, dev: CuDevice) -> CuResult;
type FnCuDevicePrimaryCtxRelease = unsafe extern "system" fn(dev: CuDevice) -> CuResult;
type FnCuCtxSetCurrent = unsafe extern "system" fn(ctx: CuContext) -> CuResult;
type FnCuCtxGetCurrent = unsafe extern "system" fn(pctx: *mut CuContext) -> CuResult;
type FnCuMemAlloc = unsafe extern "system" fn(dptr: *mut u64, bytesize: usize) -> CuResult;
type FnCuMemFree = unsafe extern "system" fn(dptr: u64) -> CuResult;
type FnCuMemsetD8Async =
    unsafe extern "system" fn(dst: u64, uc: u8, n: usize, stream: CuStream) -> CuResult;
type FnCuMemsetD16Async =
    unsafe extern "system" fn(dst: u64, us: u16, n: usize, stream: CuStream) -> CuResult;
type FnCuMemsetD32Async =
    unsafe extern "system" fn(dst: u64, ui: u32, n: usize, stream: CuStream) -> CuResult;
type FnCuMemcpyHtoDAsync = unsafe extern "system" fn(
    dst_device: u64,
    src_host: *const c_void,
    byte_count: usize,
    stream: CuStream,
) -> CuResult;
type FnCuMemcpyDtoHAsync = unsafe extern "system" fn(
    dst_host: *mut c_void,
    src_device: u64,
    byte_count: usize,
    stream: CuStream,
) -> CuResult;
type FnCuMemcpyDtoDAsync = unsafe extern "system" fn(
    dst_device: u64,
    src_device: u64,
    byte_count: usize,
    stream: CuStream,
) -> CuResult;
type FnCuStreamCreate = unsafe extern "system" fn(ph_stream: *mut CuStream, flags: u32) -> CuResult;
type FnCuStreamSynchronize = unsafe extern "system" fn(h_stream: CuStream) -> CuResult;
type FnCuStreamDestroy = unsafe extern "system" fn(h_stream: CuStream) -> CuResult;
type FnCuEventCreate = unsafe extern "system" fn(ph_event: *mut CuEvent, flags: u32) -> CuResult;
type FnCuEventRecord = unsafe extern "system" fn(h_event: CuEvent, h_stream: CuStream) -> CuResult;
type FnCuEventSynchronize = unsafe extern "system" fn(h_event: CuEvent) -> CuResult;
type FnCuEventElapsedTime = unsafe extern "system" fn(
    p_milliseconds: *mut f32,
    h_start: CuEvent,
    h_end: CuEvent,
) -> CuResult;
type FnCuEventDestroy = unsafe extern "system" fn(h_event: CuEvent) -> CuResult;
type FnCuGetErrorName =
    unsafe extern "system" fn(error: CuResult, p_str: *mut *const c_char) -> CuResult;
type FnCuGetErrorString =
    unsafe extern "system" fn(error: CuResult, p_str: *mut *const c_char) -> CuResult;

/// Minimal dynamic wrapper around `nvcuda.dll` for shared CUDA primary context,
/// persistent VRAM tensor allocation (`cuMemAlloc_v2` / `cuMemFree_v2`), streams,
/// and timing events.
pub struct CudaDriver {
    _lib: Library,
    device: CuDevice,
    primary_ctx: CuContext,
    owns_primary_ctx: bool,
    cu_device_primary_ctx_release: FnCuDevicePrimaryCtxRelease,
    cu_ctx_set_current: FnCuCtxSetCurrent,
    cu_ctx_get_current: FnCuCtxGetCurrent,
    cu_mem_alloc: FnCuMemAlloc,
    cu_mem_free: FnCuMemFree,
    cu_memset_d8_async: FnCuMemsetD8Async,
    cu_memset_d16_async: FnCuMemsetD16Async,
    cu_memset_d32_async: FnCuMemsetD32Async,
    cu_memcpy_htod_async: FnCuMemcpyHtoDAsync,
    cu_memcpy_dtoh_async: FnCuMemcpyDtoHAsync,
    cu_memcpy_dtod_async: FnCuMemcpyDtoDAsync,
    cu_stream_create: FnCuStreamCreate,
    cu_stream_synchronize: FnCuStreamSynchronize,
    cu_stream_destroy: FnCuStreamDestroy,
    cu_event_create: FnCuEventCreate,
    cu_event_record: FnCuEventRecord,
    cu_event_synchronize: FnCuEventSynchronize,
    cu_event_elapsed_time: FnCuEventElapsedTime,
    cu_event_destroy: FnCuEventDestroy,
    cu_get_error_name: FnCuGetErrorName,
    cu_get_error_string: FnCuGetErrorString,
}

unsafe impl Send for CudaDriver {}
unsafe impl Sync for CudaDriver {}

static GLOBAL_DRIVER: Mutex<Option<Arc<CudaDriver>>> = Mutex::new(None);

unsafe fn load_sym<T: Copy>(lib: &Library, name: &[u8], sym_name: &str) -> Result<T> {
    lib.get::<T>(name)
        .map(|s| *s)
        .map_err(|e| AiError::MissingSymbol {
            library: "nvcuda.dll".to_string(),
            symbol: sym_name.to_string(),
            message: e.to_string(),
        })
}

impl CudaDriver {
    /// Returns the process-wide shared CUDA driver instance bound to device 0's primary context.
    pub fn global() -> Result<Arc<Self>> {
        let mut guard = GLOBAL_DRIVER.lock();
        if let Some(drv) = guard.as_ref() {
            return Ok(Arc::clone(drv));
        }
        let drv = Self::init_device(0)?;
        *guard = Some(Arc::clone(&drv));
        Ok(drv)
    }

    /// Initializes `nvcuda.dll` and retains the primary context on `device_ordinal`.
    pub fn init_device(device_ordinal: i32) -> Result<Arc<Self>> {
        Self::init_with_options(device_ordinal, None)
    }

    /// Creates a `CudaDriver` binding to an existing caller-supplied `CUcontext`
    /// without retaining a duplicate primary context or calling
    /// `cuDevicePrimaryCtxRelease_v2` on drop.
    pub fn from_existing_context(ctx: CuContextHandle) -> Result<Arc<Self>> {
        Self::init_with_options(0, Some(ctx))
    }

    fn init_with_options(
        device_ordinal: i32,
        existing_ctx: Option<CuContextHandle>,
    ) -> Result<Arc<Self>> {
        let dll_path = r"C:\Windows\System32\nvcuda.dll";
        let lib = unsafe { Library::new(dll_path) }.map_err(|e| AiError::DllLoad {
            path: dll_path.to_string(),
            message: e.to_string(),
        })?;

        unsafe {
            let cu_init: FnCuInit = load_sym(&lib, b"cuInit\0", "cuInit")?;
            let cu_device_get: FnCuDeviceGet = load_sym(&lib, b"cuDeviceGet\0", "cuDeviceGet")?;
            let cu_device_primary_ctx_retain: FnCuDevicePrimaryCtxRetain = load_sym(
                &lib,
                b"cuDevicePrimaryCtxRetain\0",
                "cuDevicePrimaryCtxRetain",
            )?;
            let cu_device_primary_ctx_release: FnCuDevicePrimaryCtxRelease = load_sym(
                &lib,
                b"cuDevicePrimaryCtxRelease_v2\0",
                "cuDevicePrimaryCtxRelease_v2",
            )?;
            let cu_ctx_set_current: FnCuCtxSetCurrent =
                load_sym(&lib, b"cuCtxSetCurrent\0", "cuCtxSetCurrent")?;
            let cu_ctx_get_current: FnCuCtxGetCurrent =
                load_sym(&lib, b"cuCtxGetCurrent\0", "cuCtxGetCurrent")?;
            let cu_mem_alloc: FnCuMemAlloc = load_sym(&lib, b"cuMemAlloc_v2\0", "cuMemAlloc_v2")?;
            let cu_mem_free: FnCuMemFree = load_sym(&lib, b"cuMemFree_v2\0", "cuMemFree_v2")?;
            let cu_memset_d8_async: FnCuMemsetD8Async =
                load_sym(&lib, b"cuMemsetD8Async\0", "cuMemsetD8Async")?;
            let cu_memset_d16_async: FnCuMemsetD16Async =
                load_sym(&lib, b"cuMemsetD16Async\0", "cuMemsetD16Async")?;
            let cu_memset_d32_async: FnCuMemsetD32Async =
                load_sym(&lib, b"cuMemsetD32Async\0", "cuMemsetD32Async")?;
            let cu_memcpy_htod_async: FnCuMemcpyHtoDAsync =
                load_sym(&lib, b"cuMemcpyHtoDAsync_v2\0", "cuMemcpyHtoDAsync_v2")?;
            let cu_memcpy_dtoh_async: FnCuMemcpyDtoHAsync =
                load_sym(&lib, b"cuMemcpyDtoHAsync_v2\0", "cuMemcpyDtoHAsync_v2")?;
            let cu_memcpy_dtod_async: FnCuMemcpyDtoDAsync =
                load_sym(&lib, b"cuMemcpyDtoDAsync_v2\0", "cuMemcpyDtoDAsync_v2")?;
            let cu_stream_create: FnCuStreamCreate =
                load_sym(&lib, b"cuStreamCreate\0", "cuStreamCreate")?;
            let cu_stream_synchronize: FnCuStreamSynchronize =
                load_sym(&lib, b"cuStreamSynchronize\0", "cuStreamSynchronize")?;
            let cu_stream_destroy: FnCuStreamDestroy =
                load_sym(&lib, b"cuStreamDestroy_v2\0", "cuStreamDestroy_v2")?;
            let cu_event_create: FnCuEventCreate =
                load_sym(&lib, b"cuEventCreate\0", "cuEventCreate")?;
            let cu_event_record: FnCuEventRecord =
                load_sym(&lib, b"cuEventRecord\0", "cuEventRecord")?;
            let cu_event_synchronize: FnCuEventSynchronize =
                load_sym(&lib, b"cuEventSynchronize\0", "cuEventSynchronize")?;
            let cu_event_elapsed_time: FnCuEventElapsedTime =
                load_sym(&lib, b"cuEventElapsedTime\0", "cuEventElapsedTime")?;
            let cu_event_destroy: FnCuEventDestroy =
                load_sym(&lib, b"cuEventDestroy_v2\0", "cuEventDestroy_v2")?;
            let cu_get_error_name: FnCuGetErrorName =
                load_sym(&lib, b"cuGetErrorName\0", "cuGetErrorName")?;
            let cu_get_error_string: FnCuGetErrorString =
                load_sym(&lib, b"cuGetErrorString\0", "cuGetErrorString")?;

            let mut drv = Self {
                _lib: lib,
                device: 0,
                primary_ctx: ptr::null_mut(),
                owns_primary_ctx: false,
                cu_device_primary_ctx_release,
                cu_ctx_set_current,
                cu_ctx_get_current,
                cu_mem_alloc,
                cu_mem_free,
                cu_memset_d8_async,
                cu_memset_d16_async,
                cu_memset_d32_async,
                cu_memcpy_htod_async,
                cu_memcpy_dtoh_async,
                cu_memcpy_dtod_async,
                cu_stream_create,
                cu_stream_synchronize,
                cu_stream_destroy,
                cu_event_create,
                cu_event_record,
                cu_event_synchronize,
                cu_event_elapsed_time,
                cu_event_destroy,
                cu_get_error_name,
                cu_get_error_string,
            };

            drv.check("cuInit", cu_init(0))?;
            let mut dev: CuDevice = 0;
            drv.check("cuDeviceGet", cu_device_get(&mut dev, device_ordinal))?;
            drv.device = dev;

            if let Some(ctx_handle) = existing_ctx {
                if ctx_handle.0 != 0 {
                    let raw = ctx_handle.as_ptr();
                    drv.primary_ctx = raw;
                    drv.owns_primary_ctx = false;
                    drv.check("cuCtxSetCurrent", (drv.cu_ctx_set_current)(raw))?;
                    return Ok(Arc::new(drv));
                }
                let mut current: CuContext = ptr::null_mut();
                if (drv.cu_ctx_get_current)(&mut current) == CUDA_SUCCESS && !current.is_null() {
                    drv.primary_ctx = current;
                    drv.owns_primary_ctx = false;
                    return Ok(Arc::new(drv));
                }
            }

            let mut ctx: CuContext = ptr::null_mut();
            drv.check(
                "cuDevicePrimaryCtxRetain",
                cu_device_primary_ctx_retain(&mut ctx, dev),
            )?;
            drv.primary_ctx = ctx;
            drv.owns_primary_ctx = true;
            drv.check("cuCtxSetCurrent", (drv.cu_ctx_set_current)(ctx))?;
            Ok(Arc::new(drv))
        }
    }

    fn check(&self, op: &'static str, code: CuResult) -> Result<()> {
        if code == CUDA_SUCCESS {
            return Ok(());
        }
        let name = self.error_name(code);
        let description = self.error_string(code);
        Err(AiError::CudaDriver {
            op,
            code,
            name,
            description,
        })
    }

    fn error_name(&self, code: CuResult) -> String {
        let mut ptr_str: *const c_char = ptr::null();
        unsafe {
            if (self.cu_get_error_name)(code, &mut ptr_str) == CUDA_SUCCESS && !ptr_str.is_null() {
                return CStr::from_ptr(ptr_str).to_string_lossy().into_owned();
            }
        }
        format!("CUDA_ERROR_{code}")
    }

    fn error_string(&self, code: CuResult) -> String {
        let mut ptr_str: *const c_char = ptr::null();
        unsafe {
            if (self.cu_get_error_string)(code, &mut ptr_str) == CUDA_SUCCESS && !ptr_str.is_null()
            {
                return CStr::from_ptr(ptr_str).to_string_lossy().into_owned();
            }
        }
        "unknown CUDA driver error".to_string()
    }

    #[inline]
    pub fn context_handle(&self) -> CuContextHandle {
        CuContextHandle(self.primary_ctx as usize)
    }

    /// Ensures the shared primary CUDA context is bound to the calling OS thread.
    #[inline]
    pub fn ensure_current(&self) -> Result<()> {
        let mut current: CuContext = ptr::null_mut();
        unsafe {
            let rc = (self.cu_ctx_get_current)(&mut current);
            if rc != CUDA_SUCCESS || current != self.primary_ctx {
                self.check(
                    "cuCtxSetCurrent",
                    (self.cu_ctx_set_current)(self.primary_ctx),
                )?;
            }
        }
        Ok(())
    }

    pub fn alloc(&self, bytes: usize) -> Result<CuDevicePtr> {
        self.ensure_current()?;
        let alloc_bytes = bytes.max(16);
        let mut dptr: u64 = 0;
        unsafe {
            self.check("cuMemAlloc_v2", (self.cu_mem_alloc)(&mut dptr, alloc_bytes))?;
        }
        Ok(CuDevicePtr(dptr))
    }

    pub fn free(&self, ptr: CuDevicePtr) -> Result<()> {
        if ptr.is_null() {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check("cuMemFree_v2", (self.cu_mem_free)(ptr.0))?;
        }
        Ok(())
    }

    pub fn memset_d8_async(
        &self,
        dst: CuDevicePtr,
        value: u8,
        bytes: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuMemsetD8Async",
                (self.cu_memset_d8_async)(dst.0, value, bytes, stream.as_ptr()),
            )
        }
    }

    pub fn memset_d16_async(
        &self,
        dst: CuDevicePtr,
        value: u16,
        count: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuMemsetD16Async",
                (self.cu_memset_d16_async)(dst.0, value, count, stream.as_ptr()),
            )
        }
    }

    pub fn memset_d32_async(
        &self,
        dst: CuDevicePtr,
        value: u32,
        count: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuMemsetD32Async",
                (self.cu_memset_d32_async)(dst.0, value, count, stream.as_ptr()),
            )
        }
    }

    pub fn memcpy_htod_async<T: bytemuck::Pod>(
        &self,
        dst: CuDevicePtr,
        src: &[T],
        stream: CuStreamHandle,
    ) -> Result<()> {
        let byte_count = std::mem::size_of_val(src);
        if byte_count == 0 {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuMemcpyHtoDAsync_v2",
                (self.cu_memcpy_htod_async)(
                    dst.0,
                    src.as_ptr().cast::<c_void>(),
                    byte_count,
                    stream.as_ptr(),
                ),
            )
        }
    }

    pub fn memcpy_dtoh_async<T: bytemuck::Pod>(
        &self,
        dst: &mut [T],
        src: CuDevicePtr,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let byte_count = std::mem::size_of_val(dst);
        if byte_count == 0 {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuMemcpyDtoHAsync_v2",
                (self.cu_memcpy_dtoh_async)(
                    dst.as_mut_ptr().cast::<c_void>(),
                    src.0,
                    byte_count,
                    stream.as_ptr(),
                ),
            )
        }
    }

    pub fn memcpy_dtod_async(
        &self,
        dst: CuDevicePtr,
        src: CuDevicePtr,
        byte_count: usize,
        stream: CuStreamHandle,
    ) -> Result<()> {
        if byte_count == 0 || dst == src {
            return Ok(());
        }
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuMemcpyDtoDAsync_v2",
                (self.cu_memcpy_dtod_async)(dst.0, src.0, byte_count, stream.as_ptr()),
            )
        }
    }

    pub fn create_stream(self: &Arc<Self>) -> Result<CudaStream> {
        self.ensure_current()?;
        let mut handle: CuStream = ptr::null_mut();
        // CU_STREAM_NON_BLOCKING = 0x1 avoids implicit synchronization with legacy stream 0.
        unsafe {
            self.check("cuStreamCreate", (self.cu_stream_create)(&mut handle, 0x1))?;
        }
        Ok(CudaStream {
            driver: Arc::clone(self),
            handle: CuStreamHandle(handle as usize),
        })
    }

    pub fn synchronize_stream(&self, stream: CuStreamHandle) -> Result<()> {
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuStreamSynchronize",
                (self.cu_stream_synchronize)(stream.as_ptr()),
            )
        }
    }

    pub fn create_event(self: &Arc<Self>) -> Result<CudaEvent> {
        self.ensure_current()?;
        let mut handle: CuEvent = ptr::null_mut();
        unsafe {
            self.check("cuEventCreate", (self.cu_event_create)(&mut handle, 0))?;
        }
        Ok(CudaEvent {
            driver: Arc::clone(self),
            handle,
        })
    }

    pub fn record_event(&self, event: &CudaEvent, stream: CuStreamHandle) -> Result<()> {
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuEventRecord",
                (self.cu_event_record)(event.handle, stream.as_ptr()),
            )
        }
    }

    pub fn synchronize_event(&self, event: &CudaEvent) -> Result<()> {
        self.ensure_current()?;
        unsafe {
            self.check(
                "cuEventSynchronize",
                (self.cu_event_synchronize)(event.handle),
            )
        }
    }

    pub fn elapsed_ms(&self, start: &CudaEvent, end: &CudaEvent) -> Result<f32> {
        self.ensure_current()?;
        let mut ms = 0.0f32;
        unsafe {
            self.check(
                "cuEventElapsedTime",
                (self.cu_event_elapsed_time)(&mut ms, start.handle, end.handle),
            )?;
        }
        Ok(ms)
    }
}

impl Drop for CudaDriver {
    fn drop(&mut self) {
        if self.owns_primary_ctx {
            unsafe {
                let _ = (self.cu_device_primary_ctx_release)(self.device);
            }
        }
    }
}

/// RAII non-blocking CUDA stream.
pub struct CudaStream {
    driver: Arc<CudaDriver>,
    handle: CuStreamHandle,
}

unsafe impl Send for CudaStream {}
unsafe impl Sync for CudaStream {}

impl CudaStream {
    #[inline]
    pub fn handle(&self) -> CuStreamHandle {
        self.handle
    }

    pub fn synchronize(&self) -> Result<()> {
        self.driver.synchronize_stream(self.handle)
    }
}

impl Drop for CudaStream {
    fn drop(&mut self) {
        if self.handle.0 != 0 {
            let _ = self.driver.ensure_current();
            unsafe {
                let _ = (self.driver.cu_stream_destroy)(self.handle.as_ptr());
            }
        }
    }
}

/// RAII CUDA event for low-overhead GPU kernel/EP timing.
pub struct CudaEvent {
    driver: Arc<CudaDriver>,
    handle: CuEvent,
}

unsafe impl Send for CudaEvent {}
unsafe impl Sync for CudaEvent {}

impl Drop for CudaEvent {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let _ = self.driver.ensure_current();
            unsafe {
                let _ = (self.driver.cu_event_destroy)(self.handle);
            }
        }
    }
}

/// Persistent GPU VRAM allocation managed via `cuMemAlloc_v2` / `cuMemFree_v2`.
pub struct CudaVramBuffer {
    driver: Arc<CudaDriver>,
    ptr: CuDevicePtr,
    capacity_bytes: usize,
}

unsafe impl Send for CudaVramBuffer {}
unsafe impl Sync for CudaVramBuffer {}

impl CudaVramBuffer {
    pub fn new(driver: Arc<CudaDriver>, bytes: usize) -> Result<Self> {
        let capacity_bytes = bytes.max(16);
        let ptr = driver.alloc(capacity_bytes)?;
        Ok(Self {
            driver,
            ptr,
            capacity_bytes,
        })
    }

    /// Grows the allocation only when `required_bytes > capacity_bytes`, preserving
    /// persistent pointers across frames of equal or smaller resolution.
    pub fn ensure_capacity(&mut self, required_bytes: usize) -> Result<bool> {
        if required_bytes <= self.capacity_bytes {
            return Ok(false);
        }
        let new_ptr = self.driver.alloc(required_bytes)?;
        let old_ptr = std::mem::replace(&mut self.ptr, new_ptr);
        self.capacity_bytes = required_bytes;
        if !old_ptr.is_null() {
            let _ = self.driver.free(old_ptr);
        }
        Ok(true)
    }

    #[inline]
    pub fn ptr(&self) -> CuDevicePtr {
        self.ptr
    }

    #[inline]
    pub fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    pub fn driver(&self) -> &Arc<CudaDriver> {
        &self.driver
    }
}

impl Drop for CudaVramBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            let _ = self.driver.free(self.ptr);
            self.ptr = CuDevicePtr(0);
        }
    }
}

/// Converts IEEE 754 `f32` to binary16 (`u16` bit pattern) using round-to-nearest-even.
#[inline]
pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 0xff {
        // Inf or NaN
        return if mant == 0 {
            sign | 0x7c00
        } else {
            sign | 0x7e00 | ((mant >> 13) as u16)
        };
    }

    let unbiased = exp - 127;
    if unbiased > 15 {
        return sign | 0x7c00; // Overflow to Inf
    }
    if unbiased < -24 {
        return sign; // Underflow to 0
    }
    if unbiased < -14 {
        // Subnormal half
        let shift = (-14 - unbiased) as u32;
        let sub_mant = (0x0080_0000 | mant) >> (shift + 13);
        return sign | (sub_mant as u16);
    }

    let h_exp = ((unbiased + 15) as u16) << 10;
    let round_bit = (mant >> 12) & 1;
    let sticky = (mant & 0x0fff) != 0;
    let mut h_mant = (mant >> 13) as u16;
    if round_bit != 0 && (sticky || (h_mant & 1) != 0) {
        h_mant += 1;
    }
    sign | (h_exp + h_mant)
}

/// Converts IEEE 754 binary16 (`u16` bit pattern) to `f32`.
#[inline]
pub fn f16_to_f32(half: u16) -> f32 {
    let sign = ((half & 0x8000) as u32) << 16;
    let exp = ((half >> 10) & 0x1f) as u32;
    let mant = (half & 0x03ff) as u32;

    let f_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Normalize subnormal
            let mut m = mant;
            let mut e = 127u32 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f_bits)
}
