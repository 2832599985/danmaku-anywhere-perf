//! Windows Direct3D 11 + DXGI Flip-Model SwapChain + DirectComposition presentation with
//! zero-copy CUDA-D3D11 interoperability and VRAM screenshot capture.

pub mod cuda_interop;
pub mod error;
pub mod host;
pub mod presenter;
pub mod screenshot;

pub use cuda_interop::{
    CuGraphicsD3D11Resource, NvCudaApi, CU_GRAPHICS_MAP_RESOURCE_FLAGS_NONE,
    CU_GRAPHICS_MAP_RESOURCE_FLAGS_READ_ONLY, CU_GRAPHICS_MAP_RESOURCE_FLAGS_WRITE_DISCARD,
    CU_GRAPHICS_REGISTER_FLAGS_NONE, CU_GRAPHICS_REGISTER_FLAGS_READ_ONLY,
    CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD,
};
pub use error::{D3d11Error, Result};
pub use host::{
    AdapterInfo, CompositionAlphaMode, CompositionHost, D3D11DeviceHost, D3D11Host, OffscreenHost,
    NVIDIA_VENDOR_ID,
};
pub use presenter::{compute_aspect_ndc_scale, CudaD3D11Presenter};
pub use screenshot::{
    capture_cuda_rgba8, capture_texture_rgba, encode_rgba_to_png, rgba_to_dib,
    write_dib_to_clipboard, CapturedFrame,
};
