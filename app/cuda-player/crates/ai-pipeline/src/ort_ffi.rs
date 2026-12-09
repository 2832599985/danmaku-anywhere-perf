use crate::error::{AiError, Result};
use cuda_types::{runtime_dir, runtime_dir_candidates, CuDevicePtr, CuStreamHandle, TensorDtype};
use libloading::os::windows::Library as WinLibrary;
use libloading::Library;
use parking_lot::Mutex;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;

// Opaque C handles defined by onnxruntime_c_api.h
#[repr(C)]
pub struct OrtEnv {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtStatus {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtMemoryInfo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtIoBinding {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtSession {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtValue {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtRunOptions {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtTypeInfo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtTensorTypeAndShapeInfo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtSessionOptions {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtAllocator {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtCUDAProviderOptionsV2 {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OrtTensorRTProviderOptionsV2 {
    _private: [u8; 0],
}

pub type OrtStatusPtr = *mut OrtStatus;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(non_camel_case_types)]
pub enum OnnxTensorElementDataType {
    Undefined = 0,
    Float = 1,
    Uint8 = 2,
    Int8 = 3,
    Uint16 = 4,
    Int16 = 5,
    Int32 = 6,
    Int64 = 7,
    String = 8,
    Bool = 9,
    Float16 = 10,
    Double = 11,
    Uint32 = 12,
    Uint64 = 13,
    BFloat16 = 16,
}

impl OnnxTensorElementDataType {
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::Float,
            2 => Self::Uint8,
            3 => Self::Int8,
            4 => Self::Uint16,
            5 => Self::Int16,
            6 => Self::Int32,
            7 => Self::Int64,
            8 => Self::String,
            9 => Self::Bool,
            10 => Self::Float16,
            11 => Self::Double,
            12 => Self::Uint32,
            13 => Self::Uint64,
            16 => Self::BFloat16,
            _ => Self::Undefined,
        }
    }

    pub fn to_tensor_dtype(self) -> Option<TensorDtype> {
        match self {
            Self::Float => Some(TensorDtype::Fp32),
            Self::Float16 => Some(TensorDtype::Fp16),
            _ => None,
        }
    }

    pub fn from_tensor_dtype(dtype: TensorDtype) -> Self {
        match dtype {
            TensorDtype::Fp16 => Self::Float16,
            TensorDtype::Fp32 => Self::Float,
        }
    }

    pub fn byte_size(self) -> Option<usize> {
        match self {
            Self::Float | Self::Int32 | Self::Uint32 => Some(4),
            Self::Float16 | Self::BFloat16 | Self::Int16 | Self::Uint16 => Some(2),
            Self::Uint8 | Self::Int8 | Self::Bool => Some(1),
            Self::Int64 | Self::Uint64 | Self::Double => Some(8),
            Self::String | Self::Undefined => None,
        }
    }
}

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnnxType {
    Unknown = 0,
    Tensor = 1,
    Sequence = 2,
    Map = 3,
    Opaque = 4,
    SparseTensor = 5,
    Optional = 6,
}

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrtLoggingLevel {
    Verbose = 0,
    Info = 1,
    Warning = 2,
    Error = 3,
    Fatal = 4,
}

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphOptimizationLevel {
    DisableAll = 0,
    EnableBasic = 1,
    EnableExtended = 2,
    EnableLayout = 3,
    EnableAll = 99,
}

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrtAllocatorType {
    InvalidAllocator = -1,
    DeviceAllocator = 0,
    ArenaAllocator = 1,
    ReadOnlyAllocator = 2,
}

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrtMemType {
    CpuInput = -2,
    CpuOutput = -1,
    Default = 0,
}

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "system" fn(version: u32) -> *const *const c_void,
    get_version_string: unsafe extern "system" fn() -> *const c_char,
}

type FnOrtGetApiBase = unsafe extern "system" fn() -> *const OrtApiBase;

// Verified slot indices against onnxruntime_c_api.h across ORT 1.18.1 .. 1.23.2+.
mod slots {
    pub const GET_ERROR_CODE: usize = 1;
    pub const GET_ERROR_MESSAGE: usize = 2;
    pub const CREATE_ENV: usize = 3;
    pub const CREATE_SESSION: usize = 7;
    pub const CREATE_SESSION_OPTIONS: usize = 10;
    pub const ENABLE_MEM_PATTERN: usize = 16;
    pub const DISABLE_MEM_PATTERN: usize = 17;
    pub const SET_SESSION_LOG_SEVERITY_LEVEL: usize = 22;
    pub const SET_SESSION_GRAPH_OPTIMIZATION_LEVEL: usize = 23;
    pub const SET_INTRA_OP_NUM_THREADS: usize = 24;
    pub const SET_INTER_OP_NUM_THREADS: usize = 25;
    pub const SESSION_GET_INPUT_COUNT: usize = 30;
    pub const SESSION_GET_OUTPUT_COUNT: usize = 31;
    pub const SESSION_GET_INPUT_TYPE_INFO: usize = 33;
    pub const SESSION_GET_OUTPUT_TYPE_INFO: usize = 34;
    pub const SESSION_GET_INPUT_NAME: usize = 36;
    pub const SESSION_GET_OUTPUT_NAME: usize = 37;
    pub const CREATE_TENSOR_WITH_DATA_AS_ORT_VALUE: usize = 49;
    pub const IS_TENSOR: usize = 50;
    pub const CAST_TYPE_INFO_TO_TENSOR_INFO: usize = 55;
    pub const GET_ONNX_TYPE_FROM_TYPE_INFO: usize = 56;
    pub const GET_TENSOR_ELEMENT_TYPE: usize = 60;
    pub const GET_DIMENSIONS_COUNT: usize = 61;
    pub const GET_DIMENSIONS: usize = 62;
    pub const GET_SYMBOLIC_DIMENSIONS: usize = 63;
    pub const GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
    pub const CREATE_MEMORY_INFO: usize = 68;
    pub const CREATE_CPU_MEMORY_INFO: usize = 69;
    pub const ALLOCATOR_FREE: usize = 76;
    pub const GET_ALLOCATOR_WITH_DEFAULT_OPTIONS: usize = 78;
    pub const RELEASE_ENV: usize = 92;
    pub const RELEASE_STATUS: usize = 93;
    pub const RELEASE_MEMORY_INFO: usize = 94;
    pub const RELEASE_SESSION: usize = 95;
    pub const RELEASE_VALUE: usize = 96;
    pub const RELEASE_TYPE_INFO: usize = 98;
    pub const RELEASE_TENSOR_TYPE_AND_SHAPE_INFO: usize = 99;
    pub const RELEASE_SESSION_OPTIONS: usize = 100;
    pub const GET_AVAILABLE_PROVIDERS: usize = 125;
    pub const RELEASE_AVAILABLE_PROVIDERS: usize = 126;
    pub const ADD_SESSION_CONFIG_ENTRY: usize = 130;
    pub const RUN_WITH_BINDING: usize = 133;
    pub const CREATE_IO_BINDING: usize = 134;
    pub const RELEASE_IO_BINDING: usize = 135;
    pub const BIND_INPUT: usize = 136;
    pub const BIND_OUTPUT: usize = 137;
    pub const BIND_OUTPUT_TO_DEVICE: usize = 138;
    pub const CLEAR_BOUND_INPUTS: usize = 141;
    pub const CLEAR_BOUND_OUTPUTS: usize = 142;
    pub const SESSION_OPTIONS_APPEND_EP_TENSORRT_V2: usize = 170;
    pub const CREATE_TENSORRT_PROVIDER_OPTIONS: usize = 171;
    pub const UPDATE_TENSORRT_PROVIDER_OPTIONS: usize = 172;
    pub const RELEASE_TENSORRT_PROVIDER_OPTIONS: usize = 174;
    pub const SYNCHRONIZE_BOUND_INPUTS: usize = 202;
    pub const SYNCHRONIZE_BOUND_OUTPUTS: usize = 203;
    pub const SESSION_OPTIONS_APPEND_EP_CUDA_V2: usize = 204;
    pub const CREATE_CUDA_PROVIDER_OPTIONS: usize = 205;
    pub const UPDATE_CUDA_PROVIDER_OPTIONS: usize = 206;
    pub const RELEASE_CUDA_PROVIDER_OPTIONS: usize = 208;
    pub const GET_BUILD_INFO_STRING: usize = 254;
    pub const UPDATE_TENSORRT_PROVIDER_OPTIONS_WITH_VALUE: usize = 261;
    pub const UPDATE_CUDA_PROVIDER_OPTIONS_WITH_VALUE: usize = 263;
}

// Function pointer typedefs matching onnxruntime_c_api.h
type FnGetErrorCode = unsafe extern "system" fn(status: *const OrtStatus) -> c_int;
type FnGetErrorMessage = unsafe extern "system" fn(status: *const OrtStatus) -> *const c_char;
type FnCreateEnv = unsafe extern "system" fn(
    log_severity_level: c_int,
    logid: *const c_char,
    out: *mut *mut OrtEnv,
) -> OrtStatusPtr;
type FnCreateSession = unsafe extern "system" fn(
    env: *const OrtEnv,
    model_path: *const u16,
    options: *const OrtSessionOptions,
    out: *mut *mut OrtSession,
) -> OrtStatusPtr;
type FnCreateSessionOptions =
    unsafe extern "system" fn(options: *mut *mut OrtSessionOptions) -> OrtStatusPtr;
type FnEnableMemPattern =
    unsafe extern "system" fn(options: *mut OrtSessionOptions) -> OrtStatusPtr;
type FnDisableMemPattern =
    unsafe extern "system" fn(options: *mut OrtSessionOptions) -> OrtStatusPtr;
type FnSetSessionLogSeverityLevel =
    unsafe extern "system" fn(options: *mut OrtSessionOptions, level: c_int) -> OrtStatusPtr;
type FnSetSessionGraphOptimizationLevel =
    unsafe extern "system" fn(options: *mut OrtSessionOptions, level: c_int) -> OrtStatusPtr;
type FnSetIntraOpNumThreads =
    unsafe extern "system" fn(options: *mut OrtSessionOptions, threads: c_int) -> OrtStatusPtr;
type FnSetInterOpNumThreads =
    unsafe extern "system" fn(options: *mut OrtSessionOptions, threads: c_int) -> OrtStatusPtr;
type FnAddSessionConfigEntry = unsafe extern "system" fn(
    options: *mut OrtSessionOptions,
    config_key: *const c_char,
    config_value: *const c_char,
) -> OrtStatusPtr;
type FnSessionGetCount =
    unsafe extern "system" fn(session: *const OrtSession, out: *mut usize) -> OrtStatusPtr;
type FnSessionGetTypeInfo = unsafe extern "system" fn(
    session: *const OrtSession,
    index: usize,
    type_info: *mut *mut OrtTypeInfo,
) -> OrtStatusPtr;
type FnSessionGetName = unsafe extern "system" fn(
    session: *const OrtSession,
    index: usize,
    allocator: *mut OrtAllocator,
    value: *mut *mut c_char,
) -> OrtStatusPtr;
type FnCreateTensorWithDataAsOrtValue = unsafe extern "system" fn(
    info: *const OrtMemoryInfo,
    p_data: *mut c_void,
    p_data_len: usize,
    shape: *const i64,
    shape_len: usize,
    elem_type: c_int,
    out: *mut *mut OrtValue,
) -> OrtStatusPtr;
type FnIsTensor =
    unsafe extern "system" fn(value: *const OrtValue, out: *mut c_int) -> OrtStatusPtr;
type FnCastTypeInfoToTensorInfo = unsafe extern "system" fn(
    type_info: *const OrtTypeInfo,
    out: *mut *const OrtTensorTypeAndShapeInfo,
) -> OrtStatusPtr;
type FnGetOnnxTypeFromTypeInfo =
    unsafe extern "system" fn(type_info: *const OrtTypeInfo, out: *mut c_int) -> OrtStatusPtr;
type FnGetTensorElementType = unsafe extern "system" fn(
    info: *const OrtTensorTypeAndShapeInfo,
    out: *mut c_int,
) -> OrtStatusPtr;
type FnGetDimensionsCount = unsafe extern "system" fn(
    info: *const OrtTensorTypeAndShapeInfo,
    out: *mut usize,
) -> OrtStatusPtr;
type FnGetDimensions = unsafe extern "system" fn(
    info: *const OrtTensorTypeAndShapeInfo,
    dim_values: *mut i64,
    dim_values_length: usize,
) -> OrtStatusPtr;
type FnGetSymbolicDimensions = unsafe extern "system" fn(
    info: *const OrtTensorTypeAndShapeInfo,
    dim_params: *mut *const c_char,
    dim_params_length: usize,
) -> OrtStatusPtr;
type FnGetTensorTypeAndShape = unsafe extern "system" fn(
    value: *const OrtValue,
    out: *mut *mut OrtTensorTypeAndShapeInfo,
) -> OrtStatusPtr;
type FnCreateMemoryInfo = unsafe extern "system" fn(
    name: *const c_char,
    alloc_type: c_int,
    id: c_int,
    mem_type: c_int,
    out: *mut *mut OrtMemoryInfo,
) -> OrtStatusPtr;
type FnCreateCpuMemoryInfo = unsafe extern "system" fn(
    alloc_type: c_int,
    mem_type: c_int,
    out: *mut *mut OrtMemoryInfo,
) -> OrtStatusPtr;
type FnAllocatorFree =
    unsafe extern "system" fn(allocator: *mut OrtAllocator, p: *mut c_void) -> OrtStatusPtr;
type FnGetAllocatorWithDefaultOptions =
    unsafe extern "system" fn(out: *mut *mut OrtAllocator) -> OrtStatusPtr;
type FnReleasePtr = unsafe extern "system" fn(ptr: *mut c_void);
type FnGetAvailableProviders =
    unsafe extern "system" fn(out_ptr: *mut *mut *mut c_char, len: *mut c_int) -> OrtStatusPtr;
type FnReleaseAvailableProviders =
    unsafe extern "system" fn(ptr: *mut *mut c_char, len: c_int) -> OrtStatusPtr;
type FnRunWithBinding = unsafe extern "system" fn(
    session: *mut OrtSession,
    run_options: *const OrtRunOptions,
    binding_ptr: *const OrtIoBinding,
) -> OrtStatusPtr;
type FnCreateIoBinding = unsafe extern "system" fn(
    session: *mut OrtSession,
    out: *mut *mut OrtIoBinding,
) -> OrtStatusPtr;
type FnBindValue = unsafe extern "system" fn(
    binding_ptr: *mut OrtIoBinding,
    name: *const c_char,
    val_ptr: *const OrtValue,
) -> OrtStatusPtr;
type FnBindOutputToDevice = unsafe extern "system" fn(
    binding_ptr: *mut OrtIoBinding,
    name: *const c_char,
    mem_info_ptr: *const OrtMemoryInfo,
) -> OrtStatusPtr;
type FnClearBound = unsafe extern "system" fn(binding_ptr: *mut OrtIoBinding);
type FnSyncBound = unsafe extern "system" fn(binding_ptr: *mut OrtIoBinding) -> OrtStatusPtr;
type FnAppendEpTrtV2 = unsafe extern "system" fn(
    options: *mut OrtSessionOptions,
    trt_options: *const OrtTensorRTProviderOptionsV2,
) -> OrtStatusPtr;
type FnCreateTrtOptions =
    unsafe extern "system" fn(out: *mut *mut OrtTensorRTProviderOptionsV2) -> OrtStatusPtr;
type FnUpdateTrtOptions = unsafe extern "system" fn(
    trt_options: *mut OrtTensorRTProviderOptionsV2,
    keys: *const *const c_char,
    values: *const *const c_char,
    num_keys: usize,
) -> OrtStatusPtr;
type FnUpdateTrtOptionsWithValue = unsafe extern "system" fn(
    trt_options: *mut OrtTensorRTProviderOptionsV2,
    key: *const c_char,
    value: *mut c_void,
) -> OrtStatusPtr;
type FnAppendEpCudaV2 = unsafe extern "system" fn(
    options: *mut OrtSessionOptions,
    cuda_options: *const OrtCUDAProviderOptionsV2,
) -> OrtStatusPtr;
type FnCreateCudaOptions =
    unsafe extern "system" fn(out: *mut *mut OrtCUDAProviderOptionsV2) -> OrtStatusPtr;
type FnUpdateCudaOptions = unsafe extern "system" fn(
    cuda_options: *mut OrtCUDAProviderOptionsV2,
    keys: *const *const c_char,
    values: *const *const c_char,
    num_keys: usize,
) -> OrtStatusPtr;
type FnUpdateCudaOptionsWithValue = unsafe extern "system" fn(
    cuda_options: *mut OrtCUDAProviderOptionsV2,
    key: *const c_char,
    value: *mut c_void,
) -> OrtStatusPtr;
type FnGetBuildInfoString = unsafe extern "system" fn() -> *const c_char;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn AddDllDirectory(new_directory: *const u16) -> *mut c_void;
}

const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

fn to_wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Ensures `dir` is discoverable by Windows DLL loader (`AddDllDirectory`
/// and prepended to `PATH`) so `onnxruntime_providers_shared.dll`, `onnxruntime_providers_cuda.dll`,
/// `onnxruntime_providers_tensorrt.dll`, CUDA, cuDNN, and TensorRT DLLs all resolve cleanly without
/// clobbering global `SetDllDirectoryW` search state.
pub fn register_runtime_dll_directory(dir: &Path) {
    if !dir.exists() {
        return;
    }

    // Prepend to process PATH if not already present (idempotent).
    if let Some(dir_str) = dir.to_str() {
        let current_path = std::env::var_os("PATH").unwrap_or_default();
        let current_lossy = current_path.to_string_lossy();
        let already_in_path = current_lossy
            .split(';')
            .any(|p| p.eq_ignore_ascii_case(dir_str));
        if !already_in_path {
            let mut new_path = std::ffi::OsString::from(dir_str);
            if !current_path.is_empty() {
                new_path.push(";");
                new_path.push(&current_path);
            }
            std::env::set_var("PATH", new_path);
        }
    }

    #[cfg(windows)]
    {
        let wide = to_wide_null(dir);
        unsafe {
            let _ = AddDllDirectory(wide.as_ptr());
        }
    }
}

/// Direct C API wrapper over `onnxruntime.dll`.
pub struct OrtRuntime {
    _lib: Library,
    api_table: *const *const c_void,
    api_version: u32,
    ort_version: String,
    build_info: String,
    env: *mut OrtEnv,
    cuda_mem_info: *mut OrtMemoryInfo,
    cpu_mem_info: *mut OrtMemoryInfo,
    default_allocator: *mut OrtAllocator,
}

unsafe impl Send for OrtRuntime {}
unsafe impl Sync for OrtRuntime {}

static GLOBAL_ORT: Mutex<Option<Arc<OrtRuntime>>> = Mutex::new(None);

impl OrtRuntime {
    /// Returns the process-wide shared ONNX Runtime instance loaded from `runtime_dir()` or
    /// fallback candidate runtime directories. Failed load attempts are never permanently cached.
    pub fn global() -> Result<Arc<Self>> {
        let mut guard = GLOBAL_ORT.lock();
        if let Some(rt) = guard.as_ref() {
            return Ok(Arc::clone(rt));
        }
        let rt = Self::load_default()?;
        *guard = Some(Arc::clone(&rt));
        Ok(rt)
    }

    pub fn load_default() -> Result<Arc<Self>> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        let mut push_unique = |p: PathBuf| {
            if !p.as_os_str().is_empty() && !candidates.iter().any(|c| c == &p) {
                candidates.push(p);
            }
        };

        if let Ok(custom) = std::env::var("ORT_DYLIB_PATH") {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                push_unique(PathBuf::from(trimmed));
            }
        }
        push_unique(runtime_dir().join("onnxruntime.dll"));
        for dir in runtime_dir_candidates() {
            push_unique(dir.join("onnxruntime.dll"));
        }

        let mut last_err: Option<AiError> = None;
        for cand in &candidates {
            if !cand.is_file() {
                continue;
            }
            if let Some(parent) = cand.parent() {
                register_runtime_dll_directory(parent);
            }
            match Self::load_from(cand) {
                Ok(rt) => return Ok(rt),
                Err(err) => {
                    tracing::warn!(path = %cand.display(), error = %err, "Failed loading ONNX Runtime candidate");
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| AiError::DllLoad {
            path: candidates
                .first()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| runtime_dir().join("onnxruntime.dll").display().to_string()),
            message: format!(
                "onnxruntime.dll not found in candidate runtime directories ({})",
                candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        }))
    }

    pub fn load_from(dll_path: &Path) -> Result<Arc<Self>> {
        if let Some(parent) = dll_path.parent() {
            register_runtime_dll_directory(parent);
        }
        if !dll_path.exists() {
            return Err(AiError::DllLoad {
                path: dll_path.display().to_string(),
                message: "onnxruntime.dll not found on disk".to_string(),
            });
        }

        let lib: Library = unsafe {
            match WinLibrary::load_with_flags(dll_path, LOAD_WITH_ALTERED_SEARCH_PATH) {
                Ok(wlib) => wlib.into(),
                Err(_) => Library::new(dll_path).map_err(|e| AiError::DllLoad {
                    path: dll_path.display().to_string(),
                    message: e.to_string(),
                })?,
            }
        };

        let get_api_base: FnOrtGetApiBase = unsafe {
            *lib.get::<FnOrtGetApiBase>(b"OrtGetApiBase\0")
                .map_err(|e| AiError::MissingSymbol {
                    library: dll_path.display().to_string(),
                    symbol: "OrtGetApiBase".to_string(),
                    message: e.to_string(),
                })?
        };

        let api_base = unsafe { get_api_base() };
        if api_base.is_null() {
            return Err(AiError::Ort {
                op: "OrtGetApiBase",
                code: -1,
                message: "OrtGetApiBase returned null".to_string(),
            });
        }

        let ort_version = unsafe {
            let vptr = ((*api_base).get_version_string)();
            if vptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(vptr).to_string_lossy().into_owned()
            }
        };

        let (api_table, api_version) = Self::resolve_api_table(api_base, &ort_version)?;

        let mut rt = Self {
            _lib: lib,
            api_table,
            api_version,
            ort_version,
            build_info: String::new(),
            env: ptr::null_mut(),
            cuda_mem_info: ptr::null_mut(),
            cpu_mem_info: ptr::null_mut(),
            default_allocator: ptr::null_mut(),
        };

        rt.build_info = rt.read_build_info();

        // Create shared OrtEnv
        let log_id = CString::new("danmaku_ai_pipeline").unwrap();
        let create_env: FnCreateEnv = unsafe { rt.slot(slots::CREATE_ENV) };
        let mut env: *mut OrtEnv = ptr::null_mut();
        unsafe {
            rt.check_status(
                "CreateEnv",
                create_env(OrtLoggingLevel::Warning as c_int, log_id.as_ptr(), &mut env),
            )?;
        }
        rt.env = env;

        // Default allocator
        let get_alloc: FnGetAllocatorWithDefaultOptions =
            unsafe { rt.slot(slots::GET_ALLOCATOR_WITH_DEFAULT_OPTIONS) };
        let mut alloc: *mut OrtAllocator = ptr::null_mut();
        unsafe {
            rt.check_status("GetAllocatorWithDefaultOptions", get_alloc(&mut alloc))?;
        }
        rt.default_allocator = alloc;

        // CUDA MemoryInfo: ("Cuda", OrtDeviceAllocator=0, device_id=0, OrtMemTypeDefault=0)
        let cuda_name = CString::new("Cuda").unwrap();
        let create_mem_info: FnCreateMemoryInfo = unsafe { rt.slot(slots::CREATE_MEMORY_INFO) };
        let mut cuda_mem_info: *mut OrtMemoryInfo = ptr::null_mut();
        unsafe {
            rt.check_status(
                "CreateMemoryInfo(Cuda)",
                create_mem_info(
                    cuda_name.as_ptr(),
                    OrtAllocatorType::DeviceAllocator as c_int,
                    0,
                    OrtMemType::Default as c_int,
                    &mut cuda_mem_info,
                ),
            )?;
        }
        rt.cuda_mem_info = cuda_mem_info;

        // CPU MemoryInfo for small optional scalar/shape tensors if needed
        let create_cpu_mem_info: FnCreateCpuMemoryInfo =
            unsafe { rt.slot(slots::CREATE_CPU_MEMORY_INFO) };
        let mut cpu_mem_info: *mut OrtMemoryInfo = ptr::null_mut();
        unsafe {
            rt.check_status(
                "CreateCpuMemoryInfo",
                create_cpu_mem_info(
                    OrtAllocatorType::ArenaAllocator as c_int,
                    OrtMemType::Default as c_int,
                    &mut cpu_mem_info,
                ),
            )?;
        }
        rt.cpu_mem_info = cpu_mem_info;

        tracing::info!(
            ort_version = %rt.ort_version,
            api_version = rt.api_version,
            build_info = %rt.build_info,
            "Loaded ONNX Runtime C API"
        );

        Ok(Arc::new(rt))
    }

    fn resolve_api_table(
        api_base: *const OrtApiBase,
        ort_version: &str,
    ) -> Result<(*const *const c_void, u32)> {
        let mut candidates: Vec<u32> = Vec::with_capacity(8);
        if let Some(minor) = parse_ort_minor(ort_version) {
            // ORT 1.18+ maps minor version directly to ORT_API_VERSION up to 23 (and >= 23 for 1.24+).
            let clamped = minor.clamp(18, 23);
            candidates.push(clamped);
        }
        for v in [23u32, 22, 21, 20, 19, 18] {
            if !candidates.contains(&v) {
                candidates.push(v);
            }
        }

        for ver in candidates {
            let tbl = unsafe { ((*api_base).get_api)(ver) };
            if !tbl.is_null() {
                return Ok((tbl, ver));
            }
        }

        Err(AiError::Ort {
            op: "OrtApiBase::GetApi",
            code: -1,
            message: format!(
                "no compatible ORT API version (18..=23) supported by onnxruntime.dll version `{ort_version}`"
            ),
        })
    }

    #[inline]
    unsafe fn slot<T: Copy>(&self, idx: usize) -> T {
        let ptr = *self.api_table.add(idx);
        debug_assert!(!ptr.is_null(), "OrtApi slot {idx} is null");
        std::mem::transmute_copy(&ptr)
    }

    #[inline]
    unsafe fn optional_slot<T: Copy>(&self, idx: usize) -> Option<T> {
        let ptr = *self.api_table.add(idx);
        if ptr.is_null() {
            None
        } else {
            Some(std::mem::transmute_copy(&ptr))
        }
    }

    fn check_status(&self, op: &'static str, status: OrtStatusPtr) -> Result<()> {
        if status.is_null() {
            return Ok(());
        }
        let get_code: FnGetErrorCode = unsafe { self.slot(slots::GET_ERROR_CODE) };
        let get_msg: FnGetErrorMessage = unsafe { self.slot(slots::GET_ERROR_MESSAGE) };
        let release_status: FnReleasePtr = unsafe { self.slot(slots::RELEASE_STATUS) };

        let code = unsafe { get_code(status) };
        let message = unsafe {
            let msg_ptr = get_msg(status);
            if msg_ptr.is_null() {
                "unknown ORT error".to_string()
            } else {
                CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
            }
        };
        unsafe { release_status(status.cast()) };
        Err(AiError::Ort { op, code, message })
    }

    fn read_build_info(&self) -> String {
        unsafe {
            if let Some(f) =
                self.optional_slot::<FnGetBuildInfoString>(slots::GET_BUILD_INFO_STRING)
            {
                let p = f();
                if !p.is_null() {
                    return CStr::from_ptr(p).to_string_lossy().into_owned();
                }
            }
        }
        String::new()
    }

    pub fn ort_version(&self) -> &str {
        &self.ort_version
    }

    pub fn api_version(&self) -> u32 {
        self.api_version
    }

    pub fn build_info(&self) -> &str {
        &self.build_info
    }

    pub fn available_providers(&self) -> Result<Vec<String>> {
        let get_eps: FnGetAvailableProviders = unsafe { self.slot(slots::GET_AVAILABLE_PROVIDERS) };
        let release_eps: FnReleaseAvailableProviders =
            unsafe { self.slot(slots::RELEASE_AVAILABLE_PROVIDERS) };
        let mut providers_ptr: *mut *mut c_char = ptr::null_mut();
        let mut count: c_int = 0;
        unsafe {
            self.check_status(
                "GetAvailableProviders",
                get_eps(&mut providers_ptr, &mut count),
            )?;
        }
        let mut names = Vec::with_capacity(count.max(0) as usize);
        for i in 0..(count.max(0) as usize) {
            let p = unsafe { *providers_ptr.add(i) };
            if !p.is_null() {
                names.push(unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() });
            }
        }
        unsafe {
            let _ = release_eps(providers_ptr, count);
        }
        Ok(names)
    }

    pub fn create_session_options(self: &Arc<Self>) -> Result<OrtSessionOptionsGuard> {
        let create: FnCreateSessionOptions = unsafe { self.slot(slots::CREATE_SESSION_OPTIONS) };
        let mut opts: *mut OrtSessionOptions = ptr::null_mut();
        unsafe {
            self.check_status("CreateSessionOptions", create(&mut opts))?;
        }
        Ok(OrtSessionOptionsGuard {
            rt: Arc::clone(self),
            ptr: opts,
        })
    }

    pub fn create_session(
        self: &Arc<Self>,
        model_path: &Path,
        options: &OrtSessionOptionsGuard,
    ) -> Result<OrtSessionGuard> {
        let create: FnCreateSession = unsafe { self.slot(slots::CREATE_SESSION) };
        let wide_path = to_wide_null(model_path);
        let mut session: *mut OrtSession = ptr::null_mut();
        unsafe {
            self.check_status(
                "CreateSession",
                create(self.env, wide_path.as_ptr(), options.ptr, &mut session),
            )?;
        }
        Ok(OrtSessionGuard {
            rt: Arc::clone(self),
            ptr: session,
        })
    }

    /// Creates a zero-copy GPU `OrtValue` tensor wrapping an existing CUDA device pointer
    /// (`CUdeviceptr`) using `OrtMemoryInfo("Cuda", OrtDeviceAllocator, 0, OrtMemTypeDefault)`.
    pub fn create_cuda_tensor_with_data(
        self: &Arc<Self>,
        device_ptr: CuDevicePtr,
        byte_len: usize,
        shape: &[i64],
        dtype: TensorDtype,
    ) -> Result<OrtValueGuard> {
        self.create_tensor_with_data_raw(
            self.cuda_mem_info,
            device_ptr.0 as *mut c_void,
            byte_len,
            shape,
            OnnxTensorElementDataType::from_tensor_dtype(dtype),
        )
    }

    /// Creates a zero-copy GPU `OrtValue` tensor wrapping an existing CUDA device pointer
    /// with an arbitrary `OnnxTensorElementDataType`.
    pub fn create_cuda_tensor_with_onnx_type(
        self: &Arc<Self>,
        device_ptr: CuDevicePtr,
        byte_len: usize,
        shape: &[i64],
        elem_type: OnnxTensorElementDataType,
    ) -> Result<OrtValueGuard> {
        self.create_tensor_with_data_raw(
            self.cuda_mem_info,
            device_ptr.0 as *mut c_void,
            byte_len,
            shape,
            elem_type,
        )
    }

    /// Creates a host-pinned/CPU `OrtValue` tensor wrapping caller-owned bytes.
    pub fn create_cpu_tensor_with_data(
        self: &Arc<Self>,
        host_ptr: *mut c_void,
        byte_len: usize,
        shape: &[i64],
        elem_type: OnnxTensorElementDataType,
    ) -> Result<OrtValueGuard> {
        self.create_tensor_with_data_raw(self.cpu_mem_info, host_ptr, byte_len, shape, elem_type)
    }

    fn create_tensor_with_data_raw(
        self: &Arc<Self>,
        mem_info: *const OrtMemoryInfo,
        p_data: *mut c_void,
        byte_len: usize,
        shape: &[i64],
        elem_type: OnnxTensorElementDataType,
    ) -> Result<OrtValueGuard> {
        let create: FnCreateTensorWithDataAsOrtValue =
            unsafe { self.slot(slots::CREATE_TENSOR_WITH_DATA_AS_ORT_VALUE) };
        let mut val: *mut OrtValue = ptr::null_mut();
        unsafe {
            self.check_status(
                "CreateTensorWithDataAsOrtValue",
                create(
                    mem_info,
                    p_data,
                    byte_len,
                    shape.as_ptr(),
                    shape.len(),
                    elem_type as c_int,
                    &mut val,
                ),
            )?;
        }
        Ok(OrtValueGuard {
            rt: Arc::clone(self),
            ptr: val,
        })
    }

    pub fn cuda_memory_info(&self) -> *const OrtMemoryInfo {
        self.cuda_mem_info
    }

    fn free_ort_string(&self, ptr: *mut c_char) {
        if !ptr.is_null() && !self.default_allocator.is_null() {
            let free_fn: FnAllocatorFree = unsafe { self.slot(slots::ALLOCATOR_FREE) };
            unsafe {
                let _ =
                    self.check_status("AllocatorFree", free_fn(self.default_allocator, ptr.cast()));
            }
        }
    }
}

impl Drop for OrtRuntime {
    fn drop(&mut self) {
        unsafe {
            if !self.cuda_mem_info.is_null() {
                let rel: FnReleasePtr = self.slot(slots::RELEASE_MEMORY_INFO);
                rel(self.cuda_mem_info.cast());
            }
            if !self.cpu_mem_info.is_null() {
                let rel: FnReleasePtr = self.slot(slots::RELEASE_MEMORY_INFO);
                rel(self.cpu_mem_info.cast());
            }
            if !self.env.is_null() {
                let rel: FnReleasePtr = self.slot(slots::RELEASE_ENV);
                rel(self.env.cast());
            }
        }
    }
}

fn parse_ort_minor(version: &str) -> Option<u32> {
    let mut parts = version.trim().split('.');
    let _major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    Some(minor)
}

#[derive(Debug, Clone)]
pub struct OrtTensorMetadata {
    pub name: String,
    pub onnx_type: OnnxType,
    pub element_type: OnnxTensorElementDataType,
    pub shape: Vec<i64>,
    pub symbolic_dims: Vec<String>,
}

pub struct OrtSessionOptionsGuard {
    rt: Arc<OrtRuntime>,
    ptr: *mut OrtSessionOptions,
}

/// Default TensorRT workspace cap (512 MiB) — balances tactic selection against RTX 4060 RAM/VRAM overhead.
pub const DEFAULT_TRT_MAX_WORKSPACE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct CudaEpOptions<'a> {
    pub device_id: u32,
    pub stream: CuStreamHandle,
    pub cudnn_conv_algo_search: Option<&'a str>,
    pub cudnn_conv_use_max_workspace: bool,
    pub arena_extend_strategy: Option<&'a str>,
    pub extra_options: &'a [(&'a str, &'a str)],
}

impl<'a> CudaEpOptions<'a> {
    pub fn with_stream(device_id: u32, stream: CuStreamHandle) -> Self {
        Self {
            device_id,
            stream,
            cudnn_conv_algo_search: Some("HEURISTIC"),
            cudnn_conv_use_max_workspace: true,
            arena_extend_strategy: Some("kSameAsRequested"),
            extra_options: &[],
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrtEpOptions<'a> {
    pub device_id: u32,
    pub fp16_enable: bool,
    pub max_workspace_bytes: u64,
    pub builder_optimization_level: Option<u32>,
    pub engine_cache_dir: Option<&'a Path>,
    pub timing_cache_enable: bool,
    pub profile_min_shapes: Option<&'a str>,
    pub profile_opt_shapes: Option<&'a str>,
    pub profile_max_shapes: Option<&'a str>,
    pub auxiliary_streams: Option<i32>,
    pub cuda_graph_enable: bool,
    pub stream: CuStreamHandle,
    pub extra_options: &'a [(&'a str, &'a str)],
}

impl<'a> TrtEpOptions<'a> {
    pub fn with_stream(device_id: u32, fp16_enable: bool, stream: CuStreamHandle) -> Self {
        Self {
            device_id,
            fp16_enable,
            max_workspace_bytes: DEFAULT_TRT_MAX_WORKSPACE_BYTES,
            builder_optimization_level: Some(3),
            engine_cache_dir: None,
            timing_cache_enable: true,
            profile_min_shapes: None,
            profile_opt_shapes: None,
            profile_max_shapes: None,
            auxiliary_streams: None,
            cuda_graph_enable: false,
            stream,
            extra_options: &[],
        }
    }
}

fn upsert_cstr_pair(
    pairs: &mut Vec<(CString, CString)>,
    op: &'static str,
    key: &str,
    val: &str,
) -> Result<()> {
    let ck = CString::new(key).map_err(|_| AiError::Ort {
        op,
        code: -1,
        message: format!("interior NUL in provider option key `{key}`"),
    })?;
    let cv = CString::new(val).map_err(|_| AiError::Ort {
        op,
        code: -1,
        message: format!("interior NUL in provider option value `{val}`"),
    })?;
    if let Some((_, existing_val)) = pairs.iter_mut().find(|(k, _)| *k == ck) {
        *existing_val = cv;
    } else {
        pairs.push((ck, cv));
    }
    Ok(())
}

impl OrtSessionOptionsGuard {
    pub fn set_graph_optimization_level(&mut self, level: GraphOptimizationLevel) -> Result<()> {
        let f: FnSetSessionGraphOptimizationLevel =
            unsafe { self.rt.slot(slots::SET_SESSION_GRAPH_OPTIMIZATION_LEVEL) };
        unsafe {
            self.rt.check_status(
                "SetSessionGraphOptimizationLevel",
                f(self.ptr, level as c_int),
            )
        }
    }

    pub fn set_intra_op_num_threads(&mut self, threads: i32) -> Result<()> {
        let f: FnSetIntraOpNumThreads = unsafe { self.rt.slot(slots::SET_INTRA_OP_NUM_THREADS) };
        unsafe {
            self.rt
                .check_status("SetIntraOpNumThreads", f(self.ptr, threads))
        }
    }

    pub fn set_inter_op_num_threads(&mut self, threads: i32) -> Result<()> {
        let f: FnSetInterOpNumThreads = unsafe { self.rt.slot(slots::SET_INTER_OP_NUM_THREADS) };
        unsafe {
            self.rt
                .check_status("SetInterOpNumThreads", f(self.ptr, threads))
        }
    }

    pub fn set_log_severity_level(&mut self, level: OrtLoggingLevel) -> Result<()> {
        let f: FnSetSessionLogSeverityLevel =
            unsafe { self.rt.slot(slots::SET_SESSION_LOG_SEVERITY_LEVEL) };
        unsafe {
            self.rt
                .check_status("SetSessionLogSeverityLevel", f(self.ptr, level as c_int))
        }
    }

    pub fn set_mem_pattern(&mut self, enable: bool) -> Result<()> {
        unsafe {
            if enable {
                let f: FnEnableMemPattern = self.rt.slot(slots::ENABLE_MEM_PATTERN);
                self.rt.check_status("EnableMemPattern", f(self.ptr))
            } else {
                let f: FnDisableMemPattern = self.rt.slot(slots::DISABLE_MEM_PATTERN);
                self.rt.check_status("DisableMemPattern", f(self.ptr))
            }
        }
    }

    pub fn add_config_entry(&mut self, key: &str, value: &str) -> Result<()> {
        let k = CString::new(key).map_err(|_| AiError::Ort {
            op: "AddSessionConfigEntry",
            code: -1,
            message: format!("interior NUL in key `{key}`"),
        })?;
        let v = CString::new(value).map_err(|_| AiError::Ort {
            op: "AddSessionConfigEntry",
            code: -1,
            message: format!("interior NUL in value `{value}`"),
        })?;
        let f: FnAddSessionConfigEntry = unsafe { self.rt.slot(slots::ADD_SESSION_CONFIG_ENTRY) };
        unsafe {
            self.rt
                .check_status("AddSessionConfigEntry", f(self.ptr, k.as_ptr(), v.as_ptr()))
        }
    }

    /// Appends CUDA Execution Provider V2 with default efficiency options on `device_id` and `stream`.
    pub fn append_cuda_ep(&mut self, device_id: u32, stream: CuStreamHandle) -> Result<()> {
        self.append_cuda_ep_with_options(&CudaEpOptions::with_stream(device_id, stream))
    }

    /// Appends CUDA Execution Provider V2 with explicit workspace, cuDNN search, and stream options.
    pub fn append_cuda_ep_with_options(&mut self, cfg: &CudaEpOptions<'_>) -> Result<()> {
        let create: FnCreateCudaOptions =
            unsafe { self.rt.slot(slots::CREATE_CUDA_PROVIDER_OPTIONS) };
        let update: FnUpdateCudaOptions =
            unsafe { self.rt.slot(slots::UPDATE_CUDA_PROVIDER_OPTIONS) };
        let append: FnAppendEpCudaV2 =
            unsafe { self.rt.slot(slots::SESSION_OPTIONS_APPEND_EP_CUDA_V2) };
        let release: FnReleasePtr = unsafe { self.rt.slot(slots::RELEASE_CUDA_PROVIDER_OPTIONS) };

        let mut opts: *mut OrtCUDAProviderOptionsV2 = ptr::null_mut();
        unsafe {
            self.rt
                .check_status("CreateCUDAProviderOptions", create(&mut opts))?;
        }
        let _guard = DeferRelease {
            ptr: opts.cast(),
            release,
        };

        let mut pairs: Vec<(CString, CString)> = Vec::with_capacity(8 + cfg.extra_options.len());
        let dev_s = cfg.device_id.to_string();
        upsert_cstr_pair(&mut pairs, "UpdateCUDAProviderOptions", "device_id", &dev_s)?;
        upsert_cstr_pair(
            &mut pairs,
            "UpdateCUDAProviderOptions",
            "do_copy_in_default_stream",
            "0",
        )?;
        upsert_cstr_pair(
            &mut pairs,
            "UpdateCUDAProviderOptions",
            "cudnn_conv_use_max_workspace",
            if cfg.cudnn_conv_use_max_workspace { "1" } else { "0" },
        )?;
        if let Some(search) = cfg.cudnn_conv_algo_search.filter(|s| !s.is_empty()) {
            upsert_cstr_pair(
                &mut pairs,
                "UpdateCUDAProviderOptions",
                "cudnn_conv_algo_search",
                search,
            )?;
        }
        if let Some(arena) = cfg.arena_extend_strategy.filter(|s| !s.is_empty()) {
            upsert_cstr_pair(
                &mut pairs,
                "UpdateCUDAProviderOptions",
                "arena_extend_strategy",
                arena,
            )?;
        }
        if cfg.stream.0 != 0 {
            let stream_s = cfg.stream.0.to_string();
            upsert_cstr_pair(
                &mut pairs,
                "UpdateCUDAProviderOptions",
                "has_user_compute_stream",
                "1",
            )?;
            upsert_cstr_pair(
                &mut pairs,
                "UpdateCUDAProviderOptions",
                "user_compute_stream",
                &stream_s,
            )?;
        }
        for (k, v) in cfg.extra_options {
            upsert_cstr_pair(&mut pairs, "UpdateCUDAProviderOptions", k, v)?;
        }

        let keys: Vec<*const c_char> = pairs.iter().map(|(k, _)| k.as_ptr()).collect();
        let vals: Vec<*const c_char> = pairs.iter().map(|(_, v)| v.as_ptr()).collect();
        unsafe {
            self.rt.check_status(
                "UpdateCUDAProviderOptions",
                update(opts, keys.as_ptr(), vals.as_ptr(), pairs.len()),
            )?;
        }

        if cfg.stream.0 != 0 {
            unsafe {
                if let Some(update_val) = self.rt.optional_slot::<FnUpdateCudaOptionsWithValue>(
                    slots::UPDATE_CUDA_PROVIDER_OPTIONS_WITH_VALUE,
                ) {
                    let k = CString::new("user_compute_stream").unwrap();
                    self.rt.check_status(
                        "UpdateCUDAProviderOptionsWithValue",
                        update_val(opts, k.as_ptr(), cfg.stream.as_ptr()),
                    )?;
                }
            }
        }

        unsafe {
            self.rt.check_status(
                "SessionOptionsAppendExecutionProvider_CUDA_V2",
                append(self.ptr, opts),
            )
        }
    }

    /// Appends TensorRT Execution Provider V2 with FP16, disk engine cache, and `user_compute_stream`.
    pub fn append_tensorrt_ep(
        &mut self,
        device_id: u32,
        fp16_enable: bool,
        engine_cache_dir: Option<&Path>,
        stream: CuStreamHandle,
        extra_options: &[(&str, &str)],
    ) -> Result<()> {
        let mut opts = TrtEpOptions::with_stream(device_id, fp16_enable, stream);
        opts.engine_cache_dir = engine_cache_dir;
        opts.extra_options = extra_options;
        self.append_tensorrt_ep_with_options(&opts)
    }

    /// Appends TensorRT Execution Provider V2 with full profile, optimization level, timing cache,
    /// workspace, and stream options.
    pub fn append_tensorrt_ep_with_options(&mut self, cfg: &TrtEpOptions<'_>) -> Result<()> {
        let create: FnCreateTrtOptions =
            unsafe { self.rt.slot(slots::CREATE_TENSORRT_PROVIDER_OPTIONS) };
        let update: FnUpdateTrtOptions =
            unsafe { self.rt.slot(slots::UPDATE_TENSORRT_PROVIDER_OPTIONS) };
        let append: FnAppendEpTrtV2 =
            unsafe { self.rt.slot(slots::SESSION_OPTIONS_APPEND_EP_TENSORRT_V2) };
        let release: FnReleasePtr =
            unsafe { self.rt.slot(slots::RELEASE_TENSORRT_PROVIDER_OPTIONS) };

        let mut opts: *mut OrtTensorRTProviderOptionsV2 = ptr::null_mut();
        unsafe {
            self.rt
                .check_status("CreateTensorRTProviderOptions", create(&mut opts))?;
        }
        let _guard = DeferRelease {
            ptr: opts.cast(),
            release,
        };

        let mut pairs: Vec<(CString, CString)> = Vec::with_capacity(14 + cfg.extra_options.len());
        let dev_s = cfg.device_id.to_string();
        let ws_s = cfg.max_workspace_bytes.max(64 * 1024 * 1024).to_string();
        upsert_cstr_pair(&mut pairs, "UpdateTensorRTProviderOptions", "device_id", &dev_s)?;
        upsert_cstr_pair(
            &mut pairs,
            "UpdateTensorRTProviderOptions",
            "trt_fp16_enable",
            if cfg.fp16_enable { "1" } else { "0" },
        )?;
        upsert_cstr_pair(
            &mut pairs,
            "UpdateTensorRTProviderOptions",
            "trt_max_workspace_size",
            &ws_s,
        )?;
        if let Some(opt_lvl) = cfg.builder_optimization_level {
            let lvl_s = opt_lvl.min(5).to_string();
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_builder_optimization_level",
                &lvl_s,
            )?;
        }
        if let Some(aux) = cfg.auxiliary_streams {
            let aux_s = aux.to_string();
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_auxiliary_streams",
                &aux_s,
            )?;
        }
        if cfg.cuda_graph_enable {
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_cuda_graph_enable",
                "1",
            )?;
        }

        if let Some(cache_dir) = cfg.engine_cache_dir {
            std::fs::create_dir_all(cache_dir)?;
            let cache_str = cache_dir.to_string_lossy();
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_engine_cache_enable",
                "1",
            )?;
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_engine_cache_path",
                cache_str.as_ref(),
            )?;
            if cfg.timing_cache_enable {
                upsert_cstr_pair(
                    &mut pairs,
                    "UpdateTensorRTProviderOptions",
                    "trt_timing_cache_enable",
                    "1",
                )?;
                upsert_cstr_pair(
                    &mut pairs,
                    "UpdateTensorRTProviderOptions",
                    "trt_timing_cache_path",
                    cache_str.as_ref(),
                )?;
            }
        }

        if let Some(min_s) = cfg.profile_min_shapes.filter(|s| !s.is_empty()) {
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_profile_min_shapes",
                min_s,
            )?;
        }
        if let Some(opt_s) = cfg.profile_opt_shapes.filter(|s| !s.is_empty()) {
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_profile_opt_shapes",
                opt_s,
            )?;
        }
        if let Some(max_s) = cfg.profile_max_shapes.filter(|s| !s.is_empty()) {
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "trt_profile_max_shapes",
                max_s,
            )?;
        }

        if cfg.stream.0 != 0 {
            let stream_s = cfg.stream.0.to_string();
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "has_user_compute_stream",
                "1",
            )?;
            upsert_cstr_pair(
                &mut pairs,
                "UpdateTensorRTProviderOptions",
                "user_compute_stream",
                &stream_s,
            )?;
        }

        for (k, v) in cfg.extra_options {
            upsert_cstr_pair(&mut pairs, "UpdateTensorRTProviderOptions", k, v)?;
        }

        let keys: Vec<*const c_char> = pairs.iter().map(|(k, _)| k.as_ptr()).collect();
        let vals: Vec<*const c_char> = pairs.iter().map(|(_, v)| v.as_ptr()).collect();
        unsafe {
            self.rt.check_status(
                "UpdateTensorRTProviderOptions",
                update(opts, keys.as_ptr(), vals.as_ptr(), pairs.len()),
            )?;
        }

        if cfg.stream.0 != 0 {
            unsafe {
                if let Some(update_val) = self.rt.optional_slot::<FnUpdateTrtOptionsWithValue>(
                    slots::UPDATE_TENSORRT_PROVIDER_OPTIONS_WITH_VALUE,
                ) {
                    let k = CString::new("user_compute_stream").unwrap();
                    self.rt.check_status(
                        "UpdateTensorRTProviderOptionsWithValue",
                        update_val(opts, k.as_ptr(), cfg.stream.as_ptr()),
                    )?;
                }
            }
        }

        unsafe {
            self.rt.check_status(
                "SessionOptionsAppendExecutionProvider_TensorRT_V2",
                append(self.ptr, opts),
            )
        }
    }
}

impl Drop for OrtSessionOptionsGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let rel: FnReleasePtr = self.rt.slot(slots::RELEASE_SESSION_OPTIONS);
                rel(self.ptr.cast());
            }
        }
    }
}

struct DeferRelease {
    ptr: *mut c_void,
    release: FnReleasePtr,
}

impl Drop for DeferRelease {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.release)(self.ptr) };
        }
    }
}

pub struct OrtSessionGuard {
    rt: Arc<OrtRuntime>,
    ptr: *mut OrtSession,
}

unsafe impl Send for OrtSessionGuard {}
unsafe impl Sync for OrtSessionGuard {}

impl OrtSessionGuard {
    pub fn runtime(&self) -> &Arc<OrtRuntime> {
        &self.rt
    }

    pub fn input_count(&self) -> Result<usize> {
        let f: FnSessionGetCount = unsafe { self.rt.slot(slots::SESSION_GET_INPUT_COUNT) };
        let mut count = 0usize;
        unsafe {
            self.rt
                .check_status("SessionGetInputCount", f(self.ptr, &mut count))?;
        }
        Ok(count)
    }

    pub fn output_count(&self) -> Result<usize> {
        let f: FnSessionGetCount = unsafe { self.rt.slot(slots::SESSION_GET_OUTPUT_COUNT) };
        let mut count = 0usize;
        unsafe {
            self.rt
                .check_status("SessionGetOutputCount", f(self.ptr, &mut count))?;
        }
        Ok(count)
    }

    pub fn input_metadata(&self, index: usize) -> Result<OrtTensorMetadata> {
        let get_name: FnSessionGetName = unsafe { self.rt.slot(slots::SESSION_GET_INPUT_NAME) };
        let get_type: FnSessionGetTypeInfo =
            unsafe { self.rt.slot(slots::SESSION_GET_INPUT_TYPE_INFO) };
        self.inspect_io(index, get_name, get_type)
    }

    pub fn output_metadata(&self, index: usize) -> Result<OrtTensorMetadata> {
        let get_name: FnSessionGetName = unsafe { self.rt.slot(slots::SESSION_GET_OUTPUT_NAME) };
        let get_type: FnSessionGetTypeInfo =
            unsafe { self.rt.slot(slots::SESSION_GET_OUTPUT_TYPE_INFO) };
        self.inspect_io(index, get_name, get_type)
    }

    fn inspect_io(
        &self,
        index: usize,
        get_name: FnSessionGetName,
        get_type: FnSessionGetTypeInfo,
    ) -> Result<OrtTensorMetadata> {
        let mut name_ptr: *mut c_char = ptr::null_mut();
        unsafe {
            self.rt.check_status(
                "SessionGetIOName",
                get_name(self.ptr, index, self.rt.default_allocator, &mut name_ptr),
            )?;
        }
        let name = if name_ptr.is_null() {
            format!("io_{index}")
        } else {
            let s = unsafe { CStr::from_ptr(name_ptr).to_string_lossy().into_owned() };
            self.rt.free_ort_string(name_ptr);
            s
        };

        let mut type_info: *mut OrtTypeInfo = ptr::null_mut();
        unsafe {
            self.rt.check_status(
                "SessionGetIOTypeInfo",
                get_type(self.ptr, index, &mut type_info),
            )?;
        }
        let rel_type_info: FnReleasePtr = unsafe { self.rt.slot(slots::RELEASE_TYPE_INFO) };
        let _type_guard = DeferRelease {
            ptr: type_info.cast(),
            release: rel_type_info,
        };

        let get_onnx_type: FnGetOnnxTypeFromTypeInfo =
            unsafe { self.rt.slot(slots::GET_ONNX_TYPE_FROM_TYPE_INFO) };
        let mut onnx_type_raw: c_int = 0;
        unsafe {
            self.rt.check_status(
                "GetOnnxTypeFromTypeInfo",
                get_onnx_type(type_info, &mut onnx_type_raw),
            )?;
        }
        let onnx_type = match onnx_type_raw {
            1 => OnnxType::Tensor,
            2 => OnnxType::Sequence,
            3 => OnnxType::Map,
            4 => OnnxType::Opaque,
            5 => OnnxType::SparseTensor,
            6 => OnnxType::Optional,
            _ => OnnxType::Unknown,
        };

        let cast_tensor: FnCastTypeInfoToTensorInfo =
            unsafe { self.rt.slot(slots::CAST_TYPE_INFO_TO_TENSOR_INFO) };
        let mut tensor_info: *const OrtTensorTypeAndShapeInfo = ptr::null();
        unsafe {
            self.rt.check_status(
                "CastTypeInfoToTensorInfo",
                cast_tensor(type_info, &mut tensor_info),
            )?;
        }

        if tensor_info.is_null() {
            return Ok(OrtTensorMetadata {
                name,
                onnx_type,
                element_type: OnnxTensorElementDataType::Undefined,
                shape: Vec::new(),
                symbolic_dims: Vec::new(),
            });
        }

        let get_elem: FnGetTensorElementType =
            unsafe { self.rt.slot(slots::GET_TENSOR_ELEMENT_TYPE) };
        let get_dims_count: FnGetDimensionsCount =
            unsafe { self.rt.slot(slots::GET_DIMENSIONS_COUNT) };
        let get_dims: FnGetDimensions = unsafe { self.rt.slot(slots::GET_DIMENSIONS) };
        let get_sym_dims: FnGetSymbolicDimensions =
            unsafe { self.rt.slot(slots::GET_SYMBOLIC_DIMENSIONS) };

        let mut elem_raw: c_int = 0;
        let mut rank: usize = 0;
        unsafe {
            self.rt
                .check_status("GetTensorElementType", get_elem(tensor_info, &mut elem_raw))?;
            self.rt
                .check_status("GetDimensionsCount", get_dims_count(tensor_info, &mut rank))?;
        }

        let mut shape = vec![0i64; rank];
        let mut sym_ptrs = vec![ptr::null::<c_char>(); rank];
        if rank > 0 {
            unsafe {
                self.rt.check_status(
                    "GetDimensions",
                    get_dims(tensor_info, shape.as_mut_ptr(), rank),
                )?;
                self.rt.check_status(
                    "GetSymbolicDimensions",
                    get_sym_dims(tensor_info, sym_ptrs.as_mut_ptr(), rank),
                )?;
            }
        }
        let symbolic_dims = sym_ptrs
            .into_iter()
            .map(|p| {
                if p.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() }
                }
            })
            .collect();

        Ok(OrtTensorMetadata {
            name,
            onnx_type,
            element_type: OnnxTensorElementDataType::from_raw(elem_raw),
            shape,
            symbolic_dims,
        })
    }

    pub fn create_io_binding(&self) -> Result<OrtIoBindingGuard> {
        let create: FnCreateIoBinding = unsafe { self.rt.slot(slots::CREATE_IO_BINDING) };
        let mut binding: *mut OrtIoBinding = ptr::null_mut();
        unsafe {
            self.rt
                .check_status("CreateIoBinding", create(self.ptr, &mut binding))?;
        }
        Ok(OrtIoBindingGuard {
            rt: Arc::clone(&self.rt),
            ptr: binding,
        })
    }

    pub fn run_with_binding(&self, binding: &OrtIoBindingGuard) -> Result<()> {
        let run: FnRunWithBinding = unsafe { self.rt.slot(slots::RUN_WITH_BINDING) };
        unsafe {
            self.rt
                .check_status("RunWithBinding", run(self.ptr, ptr::null(), binding.ptr))
        }
    }
}

impl Drop for OrtSessionGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let rel: FnReleasePtr = self.rt.slot(slots::RELEASE_SESSION);
                rel(self.ptr.cast());
            }
        }
    }
}

pub struct OrtIoBindingGuard {
    rt: Arc<OrtRuntime>,
    ptr: *mut OrtIoBinding,
}

unsafe impl Send for OrtIoBindingGuard {}
unsafe impl Sync for OrtIoBindingGuard {}

impl OrtIoBindingGuard {
    pub fn bind_input(&mut self, name: &str, value: &OrtValueGuard) -> Result<()> {
        let cname = CString::new(name).map_err(|_| AiError::Ort {
            op: "BindInput",
            code: -1,
            message: format!("interior NUL in input name `{name}`"),
        })?;
        let f: FnBindValue = unsafe { self.rt.slot(slots::BIND_INPUT) };
        unsafe {
            self.rt
                .check_status("BindInput", f(self.ptr, cname.as_ptr(), value.ptr))
        }
    }

    pub fn bind_output(&mut self, name: &str, value: &OrtValueGuard) -> Result<()> {
        let cname = CString::new(name).map_err(|_| AiError::Ort {
            op: "BindOutput",
            code: -1,
            message: format!("interior NUL in output name `{name}`"),
        })?;
        let f: FnBindValue = unsafe { self.rt.slot(slots::BIND_OUTPUT) };
        unsafe {
            self.rt
                .check_status("BindOutput", f(self.ptr, cname.as_ptr(), value.ptr))
        }
    }

    pub fn bind_output_to_cuda(&mut self, name: &str) -> Result<()> {
        let cname = CString::new(name).map_err(|_| AiError::Ort {
            op: "BindOutputToDevice",
            code: -1,
            message: format!("interior NUL in output name `{name}`"),
        })?;
        let f: FnBindOutputToDevice = unsafe { self.rt.slot(slots::BIND_OUTPUT_TO_DEVICE) };
        unsafe {
            self.rt.check_status(
                "BindOutputToDevice",
                f(self.ptr, cname.as_ptr(), self.rt.cuda_memory_info()),
            )
        }
    }

    pub fn clear_bound_inputs(&mut self) {
        let f: FnClearBound = unsafe { self.rt.slot(slots::CLEAR_BOUND_INPUTS) };
        unsafe { f(self.ptr) };
    }

    pub fn clear_bound_outputs(&mut self) {
        let f: FnClearBound = unsafe { self.rt.slot(slots::CLEAR_BOUND_OUTPUTS) };
        unsafe { f(self.ptr) };
    }

    pub fn synchronize_inputs(&mut self) -> Result<()> {
        let f: FnSyncBound = unsafe { self.rt.slot(slots::SYNCHRONIZE_BOUND_INPUTS) };
        unsafe { self.rt.check_status("SynchronizeBoundInputs", f(self.ptr)) }
    }

    pub fn synchronize_outputs(&mut self) -> Result<()> {
        let f: FnSyncBound = unsafe { self.rt.slot(slots::SYNCHRONIZE_BOUND_OUTPUTS) };
        unsafe { self.rt.check_status("SynchronizeBoundOutputs", f(self.ptr)) }
    }
}

impl Drop for OrtIoBindingGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let rel: FnReleasePtr = self.rt.slot(slots::RELEASE_IO_BINDING);
                rel(self.ptr.cast());
            }
        }
    }
}

pub struct OrtValueGuard {
    rt: Arc<OrtRuntime>,
    ptr: *mut OrtValue,
}

unsafe impl Send for OrtValueGuard {}
unsafe impl Sync for OrtValueGuard {}

impl OrtValueGuard {
    pub fn is_tensor(&self) -> Result<bool> {
        let f: FnIsTensor = unsafe { self.rt.slot(slots::IS_TENSOR) };
        let mut flag: c_int = 0;
        unsafe {
            self.rt.check_status("IsTensor", f(self.ptr, &mut flag))?;
        }
        Ok(flag != 0)
    }

    pub fn shape(&self) -> Result<Vec<i64>> {
        let f: FnGetTensorTypeAndShape = unsafe { self.rt.slot(slots::GET_TENSOR_TYPE_AND_SHAPE) };
        let get_count: FnGetDimensionsCount = unsafe { self.rt.slot(slots::GET_DIMENSIONS_COUNT) };
        let get_dims: FnGetDimensions = unsafe { self.rt.slot(slots::GET_DIMENSIONS) };
        let rel: FnReleasePtr = unsafe { self.rt.slot(slots::RELEASE_TENSOR_TYPE_AND_SHAPE_INFO) };

        let mut info: *mut OrtTensorTypeAndShapeInfo = ptr::null_mut();
        unsafe {
            self.rt
                .check_status("GetTensorTypeAndShape", f(self.ptr, &mut info))?;
        }
        let _guard = DeferRelease {
            ptr: info.cast(),
            release: rel,
        };

        let mut rank = 0usize;
        unsafe {
            self.rt
                .check_status("GetDimensionsCount", get_count(info, &mut rank))?;
        }
        let mut dims = vec![0i64; rank];
        if rank > 0 {
            unsafe {
                self.rt
                    .check_status("GetDimensions", get_dims(info, dims.as_mut_ptr(), rank))?;
            }
        }
        Ok(dims)
    }
}

impl Drop for OrtValueGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let rel: FnReleasePtr = self.rt.slot(slots::RELEASE_VALUE);
                rel(self.ptr.cast());
            }
        }
    }
}
