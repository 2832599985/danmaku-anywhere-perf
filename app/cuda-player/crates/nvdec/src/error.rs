use thiserror::Error;

pub type Result<T> = std::result::Result<T, NvdecError>;

#[derive(Debug, Error)]
pub enum NvdecError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("unsupported container or codec: {0}")]
    Unsupported(String),

    #[error("invalid media container data: {0}")]
    InvalidContainer(String),

    #[error("failed to load dynamic library {library}: {source}")]
    LibraryLoad {
        library: String,
        #[source]
        source: libloading::Error,
    },

    #[error("CUDA error in {op}: code {code} ({name})")]
    Cuda {
        op: &'static str,
        code: i32,
        name: String,
    },

    #[error("NVDEC error in {op}: code {code} ({name})")]
    Cuvid {
        op: &'static str,
        code: i32,
        name: String,
    },

    #[error("VRAM frame pool exhausted ({capacity} buffers in use)")]
    PoolExhausted { capacity: usize },

    #[error("audio error: {0}")]
    Audio(String),

    #[error("invalid state: {0}")]
    InvalidState(String),
}
