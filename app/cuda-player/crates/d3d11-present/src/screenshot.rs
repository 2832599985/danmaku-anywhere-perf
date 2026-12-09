//! Zero-WebView VRAM screenshot capture: D3D11 staging readback and CUDA device readback
//! to RGBA8 bytes, lossless PNG bytes/files, and native Windows clipboard (`CF_DIB`).

use crate::cuda_interop::NvCudaApi;
use crate::error::{D3d11Error, Result};
use cuda_types::{CuContextHandle, CuDevicePtr, CuStreamHandle};
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

const CF_DIB: u32 = 8;

/// Top-down RGBA8 image frame captured directly from GPU VRAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl CapturedFrame {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(D3d11Error::InvalidDimensions { width, height })?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return Err(D3d11Error::InvalidDimensions { width, height });
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Returns tightly-packed top-down RGBA8 bytes (`width * height * 4`).
    pub fn as_rgba_bytes(&self) -> &[u8] {
        &self.rgba
    }

    /// Encodes the captured frame as lossless 8-bit RGBA PNG bytes.
    pub fn to_png_bytes(&self) -> Result<Vec<u8>> {
        encode_rgba_to_png(self.width, self.height, &self.rgba)
    }

    /// Atomically writes a PNG file to `path` (via `.tmp` + rename).
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<PathBuf> {
        let png_bytes = self.to_png_bytes()?;
        write_png_atomic(path.as_ref(), &png_bytes)?;
        Ok(path.as_ref().to_path_buf())
    }

    /// Sanitizes `file_name`, picks a non-colliding `.png` path in `dir`, and writes atomically.
    pub fn save_png_in_dir(&self, dir: impl AsRef<Path>, file_name: &str) -> Result<PathBuf> {
        let png_bytes = self.to_png_bytes()?;
        save_png_to_dir(dir.as_ref(), file_name, &png_bytes)
    }

    /// Converts top-down RGBA8 pixels into a Windows `CF_DIB` payload
    /// (40-byte `BITMAPINFOHEADER` + bottom-up 32-bit BGRA pixels).
    pub fn to_dib_bytes(&self) -> Result<Vec<u8>> {
        rgba_to_dib(self.width, self.height, &self.rgba)
    }

    /// Writes the captured frame directly to the Windows clipboard as `CF_DIB`.
    pub fn copy_to_clipboard(&self) -> Result<()> {
        let dib = self.to_dib_bytes()?;
        write_dib_to_clipboard(&dib)
    }
}

/// Captures an `ID3D11Texture2D` (`R8G8B8A8_UNORM` or `B8G8R8A8_UNORM`) into CPU RGBA8 via a
/// `D3D11_USAGE_STAGING` readback texture.
pub fn capture_texture_rgba(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> Result<CapturedFrame> {
    let mut src_desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: src_desc is a valid writable D3D11_TEXTURE2D_DESC out-struct.
    unsafe {
        texture.GetDesc(&mut src_desc);
    }
    if src_desc.Width == 0 || src_desc.Height == 0 {
        return Err(D3d11Error::InvalidDimensions {
            width: src_desc.Width,
            height: src_desc.Height,
        });
    }

    let is_bgra = match src_desc.Format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => false,
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => true,
        other => return Err(D3d11Error::UnsupportedFormat(other.0)),
    };

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: src_desc.Width,
        Height: src_desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: src_desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };

    let mut staging: Option<ID3D11Texture2D> = None;
    // SAFETY: Creates CPU-readable D3D11 staging texture matching source dimensions/format.
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateTexture2D(staging)", e))?;
    let staging = staging.ok_or_else(|| {
        D3d11Error::win32(
            "CreateTexture2D(staging) returned null",
            windows::core::Error::empty(),
        )
    })?;

    // SAFETY: Both textures share identical dimensions and DXGI format.
    unsafe {
        context.CopyResource(&staging, texture);
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: Maps staging subresource 0 for synchronous CPU read (waits for GPU CopyResource).
    unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        .map_err(|e| D3d11Error::win32("ID3D11DeviceContext::Map(staging)", e))?;

    let width = src_desc.Width as usize;
    let height = src_desc.Height as usize;
    let row_bytes = width * 4;
    let mut rgba = vec![0u8; row_bytes * height];

    // Ensure Unmap runs even if row pitch validation or slice copy panics/errors.
    let copy_result = (|| -> Result<()> {
        if mapped.pData.is_null() || (mapped.RowPitch as usize) < row_bytes {
            return Err(D3d11Error::InvalidPitch {
                pitch_bytes: mapped.RowPitch as usize,
                width: src_desc.Width,
                min_pitch: row_bytes,
            });
        }
        let src_pitch = mapped.RowPitch as usize;
        let src_base = mapped.pData as *const u8;
        for y in 0..height {
            // SAFETY: src_pitch >= row_bytes and y < height within mapped D3D11 staging memory.
            let src_row = unsafe { std::slice::from_raw_parts(src_base.add(y * src_pitch), row_bytes) };
            let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
            if is_bgra {
                for (src_px, dst_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = src_px[3];
                }
            } else {
                dst_row.copy_from_slice(src_row);
            }
        }
        Ok(())
    })();

    // SAFETY: Balances Map on staging subresource 0.
    unsafe {
        context.Unmap(&staging, 0);
    }
    copy_result?;

    Ok(CapturedFrame {
        width: src_desc.Width,
        height: src_desc.Height,
        rgba,
    })
}

/// Captures an RGBA8 frame directly from a CUDA device memory buffer (`CuDevicePtr`).
pub fn capture_cuda_rgba8(
    cuda: &NvCudaApi,
    cuda_ctx: CuContextHandle,
    device_ptr: CuDevicePtr,
    width: u32,
    height: u32,
    pitch_bytes: usize,
    stream: CuStreamHandle,
) -> Result<CapturedFrame> {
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

    cuda.ctx_set_current(cuda_ctx)?;
    cuda.stream_synchronize(stream)?;
    let mut rgba = vec![0u8; width_bytes * (height as usize)];
    cuda.memcpy_2d_dtoh(
        &mut rgba,
        width_bytes,
        device_ptr,
        pitch_bytes,
        width_bytes,
        height as usize,
    )?;

    Ok(CapturedFrame {
        width,
        height,
        rgba,
    })
}

pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(D3d11Error::InvalidDimensions { width, height })?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(D3d11Error::InvalidDimensions { width, height });
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| D3d11Error::PngEncode(e.to_string()))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| D3d11Error::PngEncode(e.to_string()))?;
    }
    Ok(out)
}

/// Converts top-down RGBA8 pixels into a Windows `CF_DIB` payload
/// (40-byte `BITMAPINFOHEADER` + bottom-up 32-bit BGRA pixels).
pub fn rgba_to_dib(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(D3d11Error::InvalidDimensions { width, height })?;
    if expected == 0 || rgba.len() != expected {
        return Err(D3d11Error::InvalidDimensions { width, height });
    }
    let header_size: u32 = 40;
    let image_size: u32 = expected
        .try_into()
        .map_err(|_| D3d11Error::Clipboard("frame too large for CF_DIB".to_string()))?;

    let mut out = Vec::with_capacity(header_size as usize + expected);
    // BITMAPINFOHEADER (40 bytes, little-endian)
    out.extend_from_slice(&header_size.to_le_bytes()); // biSize
    out.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&image_size.to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let row_bytes = (width as usize) * 4;
    for y in (0..height as usize).rev() {
        let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        for px in row.chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    Ok(out)
}

pub fn write_dib_to_clipboard(dib: &[u8]) -> Result<()> {
    if dib.len() < 40 {
        return Err(D3d11Error::Clipboard("invalid DIB payload (< 40 bytes)".to_string()));
    }

    // SAFETY: Standard Win32 clipboard sequence with HGLOBAL ownership transfer on success.
    unsafe {
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(Some(HWND::default())).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if !opened {
            return Err(D3d11Error::Clipboard(
                "failed to open Windows clipboard (in use by another process)".to_string(),
            ));
        }

        let result = (|| -> Result<()> {
            EmptyClipboard()
                .map_err(|e| D3d11Error::Clipboard(format!("EmptyClipboard failed: {e}")))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, dib.len())
                .map_err(|e| D3d11Error::Clipboard(format!("GlobalAlloc failed: {e}")))?;
            let dst = GlobalLock(hmem) as *mut u8;
            if dst.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(D3d11Error::Clipboard("GlobalLock returned null".to_string()));
            }
            std::ptr::copy_nonoverlapping(dib.as_ptr(), dst, dib.len());
            let _ = GlobalUnlock(hmem);

            if SetClipboardData(CF_DIB, Some(HANDLE(hmem.0))).is_err() {
                let _ = GlobalFree(Some(hmem));
                return Err(D3d11Error::Clipboard("SetClipboardData(CF_DIB) failed".to_string()));
            }
            Ok(())
        })();

        let _ = CloseClipboard();
        result
    }
}

fn write_png_atomic(target: &Path, data: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let nonce = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_extension(format!("png.{}.{nonce}.tmp", std::process::id()));
    fs::write(&tmp, data)?;
    if target.exists() {
        let _ = fs::remove_file(target);
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "screenshot".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn unique_png_path(dir: &Path, file_name: &str) -> PathBuf {
    let stem = file_name
        .strip_suffix(".png")
        .or_else(|| file_name.strip_suffix(".PNG"))
        .unwrap_or(file_name);
    let safe = sanitize_stem(stem);
    let first = dir.join(format!("{safe}.png"));
    if !first.exists() {
        return first;
    }
    for n in 1..10_000u32 {
        let candidate = dir.join(format!("{safe}_{n}.png"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!(
        "{safe}_{}.png",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ))
}

fn save_png_to_dir(dir: &Path, file_name: &str, data: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let target = unique_png_path(dir, file_name);
    write_png_atomic(&target, data)?;
    Ok(target)
}
