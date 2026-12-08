use thiserror::Error;

pub type Result<T> = std::result::Result<T, AiError>;

#[derive(Debug, Error)]
pub enum AiError {
    #[error("failed to load library `{path}`: {message}")]
    DllLoad { path: String, message: String },

    #[error("missing symbol `{symbol}` in `{library}`: {message}")]
    MissingSymbol {
        library: String,
        symbol: String,
        message: String,
    },

    #[error("CUDA driver call `{op}` failed ({code} {name}): {description}")]
    CudaDriver {
        op: &'static str,
        code: i32,
        name: String,
        description: String,
    },

    #[error("ONNX Runtime `{op}` failed (code {code}): {message}")]
    Ort {
        op: &'static str,
        code: i32,
        message: String,
    },

    #[error("model inspection failed for `{model}`: {message}")]
    ModelInspection { model: String, message: String },

    #[error("unsupported model schema for `{model}`: {message}")]
    UnsupportedSchema { model: String, message: String },

    #[error("invalid dimensions {width}x{height}: {reason}")]
    InvalidDimensions {
        width: u32,
        height: u32,
        reason: String,
    },

    #[error("buffer size mismatch: expected {expected} bytes, got {actual} bytes")]
    BufferTooSmall { expected: usize, actual: usize },

    #[error("no model file found at `{path}`")]
    ModelNotFound { path: String },

    #[error("invalid manifest `{path}`: {message}")]
    Manifest { path: String, message: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
