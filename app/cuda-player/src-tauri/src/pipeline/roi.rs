//! Partial updates of an already rendered SPANF3 frame. This is only valid for
//! a local convolutional model; a user-supplied SR graph may have global state.
use ai_pipeline::{ModelsManifest, SrModelTier, SrRunner};
use cuda_core::{CudaContext, CudaStream};
use cuda_types::{CuDevicePtr, TensorDtype};
use sha2::{Digest, Sha256};

pub(super) fn supported(tier: SrModelTier, sr: &SrRunner) -> bool {
    if sr.active_ep() != "TensorRT FP16"
        || sr.input_dtype() != TensorDtype::Fp16
        || sr.output_dtype() != TensorDtype::Fp16
        || sr.scale() != 2
        || !matches!(sr.align_multiple(), 1 | 2 | 4 | 8 | 16)
    {
        return false;
    }
    let Ok(manifest) = ModelsManifest::load_default() else {
        return false;
    };
    let path = manifest.resolve_sr_path_for_tier(tier);
    if !std::fs::metadata(&path).is_ok_and(|m| m.len() == 728_690) {
        return false;
    }
    std::fs::read(path).is_ok_and(|bytes| {
        format!("{:x}", Sha256::digest(bytes))
            == "6ca3fc0459c784a09bcdaaa7c390561a61b9361cec8c4234c39743fdfd142eba"
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Patch {
    frame: [u32; 2],
    crop: [u32; 4],
}

impl Patch {
    pub(super) fn plan([w, h]: [u32; 2], [x, y, r, b]: [u32; 4]) -> Option<Self> {
        // Compare raw inputs before the full-frame conditioning pass. Reserve
        // an extra tile for debanding (radius <= 8), plus 96 pixels of context.
        const HALO: u32 = 112;
        let crop = [
            x.saturating_sub(HALO),
            y.saturating_sub(HALO),
            (r + HALO).min(w),
            (b + HALO).min(h),
        ];
        let area = (crop[2] - crop[0]) * (crop[3] - crop[1]);
        (area * 10 <= w * h * 7 && w % 16 == 0 && h % 16 == 0 && w >= 256 && h >= 256).then_some(
            Self {
                frame: [w, h],
                crop,
            },
        )
    }

    pub(super) fn area_fraction(self) -> f64 {
        let [w, h] = self.frame;
        let [x, y, r, b] = self.crop;
        (f64::from(r - x) * f64::from(b - y)) / (f64::from(w) * f64::from(h)).max(1.0)
    }

    /// Copies the interior input rectangle corresponding to the pixels updated in `render()`
    /// from `src` into `dst` (planar FP16 NCHW). Keeps subframe reference tensors drift-free
    /// even when non-zero ROI tolerance is enabled, while copying strictly less than full-frame.
    pub(super) fn copy_interior_input(
        self,
        ctx: &CudaContext,
        stream: &CudaStream,
        dst: CuDevicePtr,
        src: CuDevicePtr,
    ) -> Result<(), String> {
        let [w, h] = self.frame;
        let [x, y, r, b] = self.crop;
        let (cw, ch) = (r - x, b - y);
        let guard = |interior| if interior { 48 } else { 0 };
        let left = guard(x != 0);
        let top = guard(y != 0);
        let width = cw - left - guard(r != w);
        let height = ch - top - guard(b != h);
        let at = |base: CuDevicePtr, plane: u32, px: u32, py: u32| {
            CuDevicePtr(base.0 + 2 * u64::from((plane * h + py) * w + px))
        };
        for c in 0..3 {
            ctx.copy_2d_dtod_async(
                at(dst, c, x + left, y + top),
                w as usize * 2,
                at(src, c, x + left, y + top),
                w as usize * 2,
                width as usize * 2,
                height as usize,
                stream.handle(),
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub(super) fn render(
        self,
        sr: &mut SrRunner,
        ctx: &CudaContext,
        stream: &CudaStream,
        input: CuDevicePtr,
        output: CuDevicePtr,
    ) -> Result<&'static str, String> {
        let [w, h] = self.frame;
        let [x, y, r, b] = self.crop;
        let (cw, ch) = (r - x, b - y);
        let layout = sr.prepare(cw, ch).map_err(|e| e.to_string())?;
        if (layout.padded_width, layout.padded_height) != (cw, ch) {
            return Err("Unexpected SR patch alignment".into());
        }
        let at = |base: CuDevicePtr, plane: u32, width: u32, height: u32, px: u32, py: u32| {
            CuDevicePtr(base.0 + 2 * u64::from((plane * height + py) * width + px))
        };
        for c in 0..3 {
            ctx.copy_2d_dtod_async(
                at(layout.input_ptr, c, cw, ch, 0, 0),
                cw as usize * 2,
                at(input, c, w, h, x, y),
                w as usize * 2,
                cw as usize * 2,
                ch as usize,
                stream.handle(),
            )
            .map_err(|e| e.to_string())?;
        }
        let stats = sr.run(stream.handle(), false).map_err(|e| e.to_string())?;
        if stats.active_ep != "TensorRT FP16" {
            return Err("SR provider changed during partial inference".into());
        }
        // Discard predictions influenced by the artificial crop boundary.
        // A real image edge, however, must retain the model's own padding.
        let guard = |interior| if interior { 48 } else { 0 };
        let left = guard(x != 0);
        let top = guard(y != 0);
        let width = cw - left - guard(r != w);
        let height = ch - top - guard(b != h);
        for c in 0..3 {
            ctx.copy_2d_dtod_async(
                at(output, c, w * 2, h * 2, (x + left) * 2, (y + top) * 2),
                w as usize * 4,
                at(layout.output_ptr, c, cw * 2, ch * 2, left * 2, top * 2),
                cw as usize * 4,
                width as usize * 4,
                height as usize * 2,
                stream.handle(),
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(stats.active_ep)
    }
}
