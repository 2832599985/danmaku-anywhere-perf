use std::ffi::NulError;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, CudaError>;

#[derive(Debug, Error)]
pub enum CudaError {
    #[error("failed to load CUDA driver DLL ({path}): {source}")]
    DriverLoadFailed {
        path: String,
        #[source]
        source: libloading::Error,
    },

    #[error("failed to load NVRTC DLL ({path}): {source}")]
    NvrtcLoadFailed {
        path: String,
        #[source]
        source: libloading::Error,
    },

    #[error("missing dynamic symbol `{symbol}` in `{library}`: {source}")]
    SymbolNotFound {
        library: &'static str,
        symbol: &'static str,
        #[source]
        source: libloading::Error,
    },

    #[error("CUDA Driver API `{op}` failed with code {code} ({name}): {description}")]
    Driver {
        op: &'static str,
        code: i32,
        name: String,
        description: String,
    },

    #[error("NVRTC `{op}` failed with code {code} ({message}){log}")]
    Nvrtc {
        op: &'static str,
        code: i32,
        message: String,
        log: String,
    },

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("interior NUL byte in FFI string: {0}")]
    Nul(#[from] NulError),
}
