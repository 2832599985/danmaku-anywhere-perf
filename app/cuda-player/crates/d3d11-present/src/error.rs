use thiserror::Error;

pub type Result<T> = std::result::Result<T, D3d11Error>;

#[derive(Debug, Error)]
pub enum D3d11Error {
    #[error("no NVIDIA DXGI adapter (vendor 0x10DE) found")]
    NvidiaAdapterNotFound,

    #[error("invalid parent window handle: {0:#x}")]
    InvalidParentWindow(isize),

    #[error("invalid dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    #[error("invalid pitch {pitch_bytes} bytes for width {width} (expected >= {min_pitch})")]
    InvalidPitch {
        pitch_bytes: usize,
        width: u32,
        min_pitch: usize,
    },

    #[error("null CUDA device pointer passed to presenter")]
    NullDevicePointer,

    #[error("no video or render frame available to capture")]
    NoFrameAvailable,

    #[error("Win32 API `{op}` failed: {source}")]
    Win32 {
        op: &'static str,
        #[source]
        source: windows::core::Error,
    },

    #[error("DXGI Present failed ({hresult:#010x}): {detail}")]
    PresentFailed { hresult: u32, detail: String },

    #[error("D3D11 device lost ({hresult:#010x}, reason={reason:#010x}): {detail}")]
    DeviceLost {
        hresult: u32,
        reason: u32,
        detail: String,
    },

    #[error("HLSL shader compile `{stage}` failed: {message}")]
    ShaderCompile { stage: &'static str, message: String },

    #[error("failed to load nvcuda.dll: {0}")]
    CudaLoad(String),

    #[error("CUDA Driver API `{op}` failed with {name} ({code}): {desc}")]
    Cuda {
        op: &'static str,
        code: u32,
        name: String,
        desc: String,
    },

    #[error("PNG encoding failed: {0}")]
    PngEncode(String),

    #[error("screenshot I/O failed: {0}")]
    Io(#[from] std::io::Error),

    #[error("clipboard error: {0}")]
    Clipboard(String),

    #[error("unsupported texture format for capture: {0}")]
    UnsupportedFormat(i32),
}

impl D3d11Error {
    pub(crate) fn win32(op: &'static str, source: windows::core::Error) -> Self {
        Self::Win32 { op, source }
    }

    pub fn is_device_lost_hresult(hresult: u32) -> bool {
        matches!(
            hresult,
            0x887A_0005 // DXGI_ERROR_DEVICE_REMOVED
                | 0x887A_0006 // DXGI_ERROR_DEVICE_HUNG
                | 0x887A_0007 // DXGI_ERROR_DEVICE_RESET
                | 0x887A_0020 // DXGI_ERROR_DRIVER_INTERNAL_ERROR
        )
    }

    pub fn is_device_lost(&self) -> bool {
        match self {
            Self::DeviceLost { .. } => true,
            Self::PresentFailed { hresult, .. } => Self::is_device_lost_hresult(*hresult),
            Self::Win32 { source, .. } => Self::is_device_lost_hresult(source.code().0 as u32),
            _ => false,
        }
    }

    pub(crate) fn from_dxgi(
        op: &'static str,
        source: windows::core::Error,
        device_removed_reason: Option<u32>,
    ) -> Self {
        let hresult = source.code().0 as u32;
        if Self::is_device_lost_hresult(hresult) {
            let reason = device_removed_reason.unwrap_or(hresult);
            let detail = format!("{op}: {}", source.message());
            return Self::DeviceLost {
                hresult,
                reason,
                detail,
            };
        }
        Self::Win32 { op, source }
    }
}
