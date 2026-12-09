use crate::driver::{CudaContext, CudaModule};
use crate::error::{CudaError, Result};
use libloading::{Library, Symbol};
use sha2::{Digest, Sha256};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};

#[allow(non_camel_case_types)]
type nvrtcResult = i32;
#[allow(non_camel_case_types)]
type nvrtcProgram = *mut c_void;

const NVRTC_SUCCESS: nvrtcResult = 0;

type NvrtcVersionFn = unsafe extern "system" fn(major: *mut i32, minor: *mut i32) -> nvrtcResult;
type NvrtcGetErrorStringFn = unsafe extern "system" fn(result: nvrtcResult) -> *const c_char;
type NvrtcCreateProgramFn = unsafe extern "system" fn(
    prog: *mut nvrtcProgram,
    src: *const c_char,
    name: *const c_char,
    num_headers: i32,
    headers: *const *const c_char,
    include_names: *const *const c_char,
) -> nvrtcResult;
type NvrtcDestroyProgramFn = unsafe extern "system" fn(prog: *mut nvrtcProgram) -> nvrtcResult;
type NvrtcCompileProgramFn = unsafe extern "system" fn(
    prog: nvrtcProgram,
    num_options: i32,
    options: *const *const c_char,
) -> nvrtcResult;
type NvrtcGetPTXSizeFn =
    unsafe extern "system" fn(prog: nvrtcProgram, ptx_size_ret: *mut usize) -> nvrtcResult;
type NvrtcGetPTXFn =
    unsafe extern "system" fn(prog: nvrtcProgram, ptx: *mut c_char) -> nvrtcResult;
type NvrtcGetProgramLogSizeFn =
    unsafe extern "system" fn(prog: nvrtcProgram, log_size_ret: *mut usize) -> nvrtcResult;
type NvrtcGetProgramLogFn =
    unsafe extern "system" fn(prog: nvrtcProgram, log: *mut c_char) -> nvrtcResult;

#[derive(Debug, Clone)]
pub struct CompiledPtx {
    pub ptx: String,
    pub arch: String,
    pub sha256_hex: String,
    pub cache_path: PathBuf,
    pub cache_hit: bool,
    pub nvrtc_version: Option<(i32, i32)>,
}

/// Computes SHA-256 hex digest over `(arch + "\n" + source)` for PTX cache keys.
pub fn ptx_cache_key(source: &str, arch: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nvrtc_v2_fastmath\n");
    hasher.update(arch.as_bytes());
    hasher.update(b"\n");
    hasher.update(source.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn ptx_cache_file_path(unit_name: &str, source: &str, arch: &str) -> PathBuf {
    let stem: String = unit_name
        .trim_end_matches(".cu")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let key = ptx_cache_key(source, arch);
    cuda_types::ptx_cache_dir().join(format!("{stem}_{arch}_{key}.ptx"))
}

#[cfg(windows)]
mod win_dll {
    use libloading::os::windows::Library as WinLibrary;
    use libloading::Library;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    const LOAD_LIBRARY_SEARCH_USER_DIRS: u32 = 0x0000_0400;

    fn to_wide_null(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn configure_runtime_search_dir(dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        let wide = to_wide_null(dir);
        if let Ok(kernel32) = unsafe { Library::new("kernel32.dll") } {
            unsafe {
                if let Ok(add_dll_directory) = kernel32
                    .get::<unsafe extern "system" fn(*const u16) -> *mut c_void>(
                        b"AddDllDirectory\0",
                    )
                {
                    let _ = add_dll_directory(wide.as_ptr());
                }
            }
        }

        let current_path = std::env::var("PATH").unwrap_or_default();
        let dir_str = dir.to_string_lossy();
        let already_present = current_path
            .split(';')
            .any(|entry| entry.eq_ignore_ascii_case(dir_str.as_ref()));
        if !already_present {
            let updated = if current_path.is_empty() {
                dir_str.into_owned()
            } else {
                format!("{};{current_path}", dir_str)
            };
            std::env::set_var("PATH", updated);
        }
    }

    pub fn load_dll_with_dir(path: &Path) -> std::result::Result<Library, libloading::Error> {
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
            | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            | LOAD_LIBRARY_SEARCH_USER_DIRS;
        unsafe { WinLibrary::load_with_flags(path, flags) }.map(Library::from)
    }

    pub fn preload_nvrtc_builtins(dir: &Path) -> Vec<Library> {
        let mut loaded = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return loaded;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("nvrtc-builtins64_") && lower.ends_with(".dll") {
                match load_dll_with_dir(&path) {
                    Ok(lib) => {
                        tracing::debug!("preloaded {}", path.display());
                        loaded.push(lib);
                    }
                    Err(err) => {
                        tracing::warn!("failed to preload {}: {err}", path.display());
                    }
                }
            }
        }
        loaded
    }
}

/// Dynamic NVRTC compiler loaded from `runtime_dir()` (`nvrtc64_120_0.dll`) or system PATH.
pub struct NvrtcCompiler {
    _lib: Library,
    _builtins: Vec<Library>,
    dll_path: PathBuf,
    nvrtc_version: NvrtcVersionFn,
    nvrtc_get_error_string: NvrtcGetErrorStringFn,
    nvrtc_create_program: NvrtcCreateProgramFn,
    nvrtc_destroy_program: NvrtcDestroyProgramFn,
    nvrtc_compile_program: NvrtcCompileProgramFn,
    nvrtc_get_ptx_size: NvrtcGetPTXSizeFn,
    nvrtc_get_ptx: NvrtcGetPTXFn,
    nvrtc_get_program_log_size: NvrtcGetProgramLogSizeFn,
    nvrtc_get_program_log: NvrtcGetProgramLogFn,
}

unsafe impl Send for NvrtcCompiler {}
unsafe impl Sync for NvrtcCompiler {}

unsafe fn load_nvrtc_sym<T: Copy>(lib: &Library, name: &'static str) -> Result<T> {
    let c_name = CString::new(name)?;
    let sym: Symbol<T> = lib
        .get(c_name.as_bytes_with_nul())
        .map_err(|source| CudaError::SymbolNotFound {
            library: "nvrtc64_120_0.dll",
            symbol: name,
            source,
        })?;
    Ok(*sym)
}

impl NvrtcCompiler {
    pub fn load() -> Result<Self> {
        let mut search_dirs = cuda_types::runtime_dir_candidates();
        let primary = cuda_types::runtime_dir();
        if !search_dirs.iter().any(|d| d == &primary) {
            search_dirs.insert(0, primary);
        }
        #[cfg(windows)]
        for dir in &search_dirs {
            win_dll::configure_runtime_search_dir(dir);
        }

        let (dll_path, lib) = Self::open_nvrtc_library(&search_dirs)?;
        #[cfg(windows)]
        let builtins = dll_path
            .parent()
            .map(win_dll::preload_nvrtc_builtins)
            .unwrap_or_default();
        #[cfg(not(windows))]
        let builtins: Vec<Library> = Vec::new();

        let compiler = unsafe {
            Self {
                dll_path,
                nvrtc_version: load_nvrtc_sym(&lib, "nvrtcVersion")?,
                nvrtc_get_error_string: load_nvrtc_sym(&lib, "nvrtcGetErrorString")?,
                nvrtc_create_program: load_nvrtc_sym(&lib, "nvrtcCreateProgram")?,
                nvrtc_destroy_program: load_nvrtc_sym(&lib, "nvrtcDestroyProgram")?,
                nvrtc_compile_program: load_nvrtc_sym(&lib, "nvrtcCompileProgram")?,
                nvrtc_get_ptx_size: load_nvrtc_sym(&lib, "nvrtcGetPTXSize")?,
                nvrtc_get_ptx: load_nvrtc_sym(&lib, "nvrtcGetPTX")?,
                nvrtc_get_program_log_size: load_nvrtc_sym(&lib, "nvrtcGetProgramLogSize")?,
                nvrtc_get_program_log: load_nvrtc_sym(&lib, "nvrtcGetProgramLog")?,
                _lib: lib,
                _builtins: builtins,
            }
        };

        Ok(compiler)
    }

    fn open_nvrtc_library(search_dirs: &[PathBuf]) -> Result<(PathBuf, Library)> {
        let mut first_err: Option<(PathBuf, libloading::Error)> = None;
        for runtime_dir in search_dirs {
            if !runtime_dir.is_dir() {
                continue;
            }
            let preferred = runtime_dir.join("nvrtc64_120_0.dll");
            if preferred.is_file() {
                #[cfg(windows)]
                let res = win_dll::load_dll_with_dir(&preferred);
                #[cfg(not(windows))]
                let res = unsafe { Library::new(&preferred) };
                match res {
                    Ok(lib) => return Ok((preferred, lib)),
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some((preferred, err));
                        }
                    }
                }
            }

            if let Ok(entries) = std::fs::read_dir(runtime_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let lower = name.to_ascii_lowercase();
                    if lower.starts_with("nvrtc64_12") && lower.ends_with(".dll") {
                        #[cfg(windows)]
                        let res = win_dll::load_dll_with_dir(&path);
                        #[cfg(not(windows))]
                        let res = unsafe { Library::new(&path) };
                        if let Ok(lib) = res {
                            return Ok((path, lib));
                        }
                    }
                }
            }
        }

        let fallback = PathBuf::from("nvrtc64_120_0.dll");
        if let Ok(lib) = unsafe { Library::new(&fallback) } {
            return Ok((fallback, lib));
        }
        if let Some((path, source)) = first_err {
            return Err(CudaError::NvrtcLoadFailed {
                path: path.display().to_string(),
                source,
            });
        }
        let default_path = cuda_types::runtime_dir().join("nvrtc64_120_0.dll");
        let source = unsafe { Library::new(&fallback) }.unwrap_err();
        Err(CudaError::NvrtcLoadFailed {
            path: format!(
                "{} (and fallback nvrtc64_120_0.dll)",
                default_path.display()
            ),
            source,
        })
    }

    pub fn dll_path(&self) -> &Path {
        &self.dll_path
    }

    pub fn version(&self) -> Result<(i32, i32)> {
        let mut major = 0i32;
        let mut minor = 0i32;
        let rc = unsafe { (self.nvrtc_version)(&mut major, &mut minor) };
        self.check(rc, "nvrtcVersion", String::new())?;
        Ok((major, minor))
    }

    fn error_string(&self, code: nvrtcResult) -> String {
        let ptr = unsafe { (self.nvrtc_get_error_string)(code) };
        if ptr.is_null() {
            "unknown NVRTC error".to_owned()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    fn check(&self, code: nvrtcResult, op: &'static str, log: String) -> Result<()> {
        if code == NVRTC_SUCCESS {
            return Ok(());
        }
        let message = self.error_string(code);
        let formatted_log = if log.trim().is_empty() {
            String::new()
        } else {
            format!("\n--- NVRTC log ---\n{log}")
        };
        Err(CudaError::Nvrtc {
            op,
            code,
            message,
            log: formatted_log,
        })
    }

    fn read_program_log(&self, prog: nvrtcProgram) -> String {
        let mut log_size = 0usize;
        let rc = unsafe { (self.nvrtc_get_program_log_size)(prog, &mut log_size) };
        if rc != NVRTC_SUCCESS || log_size <= 1 {
            return String::new();
        }
        let mut buf = vec![0u8; log_size];
        let rc = unsafe { (self.nvrtc_get_program_log)(prog, buf.as_mut_ptr() as *mut c_char) };
        if rc != NVRTC_SUCCESS {
            return String::new();
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }

    /// Compiles CUDA C++ source into PTX targeting `arch` (for example `"compute_89"`).
    pub fn compile_ptx(&self, unit_name: &str, source: &str, arch: &str) -> Result<String> {
        struct ProgramGuard<'a> {
            compiler: &'a NvrtcCompiler,
            prog: nvrtcProgram,
        }
        impl Drop for ProgramGuard<'_> {
            fn drop(&mut self) {
                if !self.prog.is_null() {
                    unsafe {
                        let _ = (self.compiler.nvrtc_destroy_program)(&mut self.prog);
                    }
                }
            }
        }

        let c_src = CString::new(source)?;
        let c_name = CString::new(unit_name)?;
        let mut raw_prog: nvrtcProgram = std::ptr::null_mut();
        let rc = unsafe {
            (self.nvrtc_create_program)(
                &mut raw_prog,
                c_src.as_ptr(),
                c_name.as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        self.check(rc, "nvrtcCreateProgram", String::new())?;
        let guard = ProgramGuard {
            compiler: self,
            prog: raw_prog,
        };

        let arch_opt = CString::new(format!("-arch={arch}"))?;
        let fast_math_opt = CString::new("--use_fast_math")?;
        let opt_ptrs = [arch_opt.as_ptr(), fast_math_opt.as_ptr()];
        let rc_compile = unsafe {
            (self.nvrtc_compile_program)(guard.prog, opt_ptrs.len() as i32, opt_ptrs.as_ptr())
        };
        let log = self.read_program_log(guard.prog);
        if !log.trim().is_empty() && rc_compile == NVRTC_SUCCESS {
            tracing::debug!("NVRTC log for {unit_name} ({arch}):\n{log}");
        }
        self.check(rc_compile, "nvrtcCompileProgram", log.clone())?;

        let mut ptx_size = 0usize;
        let rc_size = unsafe { (self.nvrtc_get_ptx_size)(guard.prog, &mut ptx_size) };
        self.check(rc_size, "nvrtcGetPTXSize", log.clone())?;

        let mut ptx_buf = vec![0u8; ptx_size];
        let rc_ptx =
            unsafe { (self.nvrtc_get_ptx)(guard.prog, ptx_buf.as_mut_ptr() as *mut c_char) };
        self.check(rc_ptx, "nvrtcGetPTX", log)?;

        let end = ptx_buf.iter().position(|&b| b == 0).unwrap_or(ptx_buf.len());
        let ptx = String::from_utf8_lossy(&ptx_buf[..end]).into_owned();
        Ok(ptx)
    }
}

/// Loads cached PTX from `ptx_cache_dir()` keyed by SHA-256 of `(source, arch)`, or compiles via NVRTC and caches it.
pub fn compile_or_load_ptx(
    unit_name: &str,
    source: &str,
    arch: &str,
) -> Result<CompiledPtx> {
    let sha256_hex = ptx_cache_key(source, arch);
    let cache_path = ptx_cache_file_path(unit_name, source, arch);

    if cache_path.is_file() {
        if let Ok(cached) = std::fs::read_to_string(&cache_path) {
            if !cached.trim().is_empty() {
                return Ok(CompiledPtx {
                    ptx: cached,
                    arch: arch.to_owned(),
                    sha256_hex,
                    cache_path,
                    cache_hit: true,
                    nvrtc_version: None,
                });
            }
        }
    }

    let compiler = NvrtcCompiler::load()?;
    let nvrtc_version = compiler.version().ok();
    let ptx = compiler.compile_ptx(unit_name, source, arch)?;
    write_ptx_cache_atomic(&cache_path, &ptx)?;

    Ok(CompiledPtx {
        ptx,
        arch: arch.to_owned(),
        sha256_hex,
        cache_path,
        cache_hit: false,
        nvrtc_version,
    })
}

/// Compiles or loads cached PTX for `ctx.device().compute_arch()`, then loads the `CudaModule` via `cuModuleLoadDataEx`.
/// If a stale/corrupt cached PTX fails to load, recompiles from NVRTC and refreshes the disk cache.
pub fn compile_and_load_module(
    ctx: &CudaContext,
    unit_name: &str,
    source: &str,
) -> Result<(CudaModule, CompiledPtx)> {
    let arch = ctx.device().compute_arch();
    let compiled = compile_or_load_ptx(unit_name, source, &arch)?;
    match CudaModule::from_ptx(ctx, &compiled.ptx) {
        Ok(module) => Ok((module, compiled)),
        Err(load_err) if compiled.cache_hit => {
            tracing::warn!(
                "cached PTX {} failed to load ({load_err}); recompiling with NVRTC",
                compiled.cache_path.display()
            );
            let compiler = NvrtcCompiler::load()?;
            let nvrtc_version = compiler.version().ok();
            let ptx = compiler.compile_ptx(unit_name, source, &arch)?;
            write_ptx_cache_atomic(&compiled.cache_path, &ptx)?;
            let module = CudaModule::from_ptx(ctx, &ptx)?;
            Ok((
                module,
                CompiledPtx {
                    ptx,
                    arch,
                    sha256_hex: compiled.sha256_hex,
                    cache_path: compiled.cache_path,
                    cache_hit: false,
                    nvrtc_version,
                },
            ))
        }
        Err(err) => Err(err),
    }
}

fn write_ptx_cache_atomic(cache_path: &Path, ptx: &str) -> Result<()> {
    if let Some(parent) = cache_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = cache_path.with_extension(format!("ptx.tmp.{pid}.{nanos}"));
    std::fs::write(&tmp_path, ptx.as_bytes())?;
    if let Err(err) = std::fs::rename(&tmp_path, cache_path) {
        if cache_path.exists() {
            let _ = std::fs::remove_file(cache_path);
            std::fs::rename(&tmp_path, cache_path)?;
        } else {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptx_cache_key_varies_by_arch_and_source() {
        let k1 = ptx_cache_key("kernel a", "compute_89");
        let k2 = ptx_cache_key("kernel a", "compute_86");
        let k3 = ptx_cache_key("kernel b", "compute_89");
        assert_eq!(k1.len(), 64);
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
        assert_eq!(k1, ptx_cache_key("kernel a", "compute_89"));
    }
}
