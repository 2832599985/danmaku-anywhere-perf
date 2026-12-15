use super::*;
use cuda_types::{ColorMatrix, PixelFormat};

#[derive(PartialEq, Eq)]
struct Key {
    source: (u32, u32),
    output: (u32, u32),
    format: PixelFormat,
    color: ColorMatrix,
    config: EnhanceConfig,
}

pub(super) struct History {
    key: Key,
    native: CudaBuffer,
    mask: CudaBuffer,
    anchor: CudaBuffer,
    contour: Option<CudaBuffer>,
    anchor_width: u32,
    apply_width: u32,
}

impl History {
    pub(super) fn bytes(&self) -> usize {
        self.native.size_bytes()
            + self.mask.size_bytes()
            + self.anchor.size_bytes()
            + self.contour.as_ref().map_or(0, CudaBuffer::size_bytes)
    }

    pub(super) fn invalidate(&mut self) {
        self.anchor_width = 0;
        self.apply_width = 0;
    }

    pub(super) fn commit(&mut self, rendered: &mut CudaBuffer, compare: CompareConfig) {
        // Swap rather than copy the final full-resolution keyframe. The presenter
        // already queued its copy on the same stream. Never anchor a generated frame.
        std::mem::swap(&mut self.anchor, rendered);
        self.anchor_width = enhanced_width(compare, self.key.output.0);
        self.apply_width = 0;
    }

    pub(super) fn restore(
        &mut self,
        kernels: &VideoCudaKernels,
        rendered: &mut CudaBuffer,
        ink_strength: f32,
        occ_fix: bool,
        stream: CuStreamHandle,
    ) -> Result<(), String> {
        if self.apply_width > 0 {
            // Optional halo-free dark-core compensation for downscaled FI (proc_h < native_h),
            // running before contour AA so along-contour smoothing keeps edges silky.
            if ink_strength > 1e-4 {
                if let Some(scratch) = &mut self.contour {
                    let scale = ((self.key.output.1 as f32 / self.key.source.1.max(1) as f32)
                        .round() as i32)
                        .clamp(1, 4);
                    let r_near = 2 * scale;
                    let r_far = 3 * scale + 1;
                    kernels
                        .fi_ink_match(
                            rendered,
                            scratch,
                            self.key.output,
                            self.apply_width,
                            ink_strength,
                            r_near,
                            r_far,
                            stream,
                        )
                        .map_err(|e| e.to_string())?;
                    std::mem::swap(rendered, scratch);
                }
            }
            // Smooth the moving interpolation before restoring stable glyphs.
            // A distinct output avoids cross-block read/write races.
            if let Some(scratch) = &mut self.contour {
                kernels
                    .fi_contour_aa(rendered, scratch, self.key.output, self.apply_width, stream)
                    .map_err(|e| e.to_string())?;
                std::mem::swap(rendered, scratch);
            }
            kernels
                .fi_restore_details_ex(
                    &self.mask,
                    self.key.source,
                    &self.anchor,
                    rendered,
                    self.key.output,
                    self.apply_width,
                    occ_fix,
                    stream,
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn enhanced_width(compare: CompareConfig, width: u32) -> u32 {
    if compare.enabled {
        (compare.split_ratio.clamp(0.0, 1.0) * width as f32).round() as u32
    } else {
        width
    }
}

impl GpuVideoPipeline {
    pub(super) fn begin_fi_details(
        &mut self,
        frame: &DecodedGpuFrame,
        config: EnhanceConfig,
        compare: CompareConfig,
        output: (u32, u32),
        interpolate: bool,
    ) -> Result<(), String> {
        let key = Key {
            source: (frame.width, frame.height),
            output,
            format: frame.format,
            color: frame.color,
            config,
        };
        // Hot-switching the FI cap or SR mode invalidates the reference, not
        // the allocation. Only native or output dimensions change buffer sizes.
        if self
            .fi_details
            .as_ref()
            .is_none_or(|h| h.key.source != key.source || h.key.output != key.output)
        {
            if self.fi_details.is_some() {
                self.stream.synchronize().map_err(|e| e.to_string())?;
                self.fi_details = None;
            }
            let pixels = frame.width as usize * frame.height as usize;
            let alloc = |bytes| self.ctx.alloc(bytes).map_err(|e| e.to_string());
            self.fi_details = Some(History {
                key,
                native: alloc(pixels * 4)?,
                mask: alloc(pixels)?,
                anchor: alloc(output.0 as usize * output.1 as usize * 4)?,
                contour: if output.0 > frame.width || output.1 > frame.height {
                    Some(alloc(output.0 as usize * output.1 as usize * 4)?)
                } else {
                    None
                },
                anchor_width: 0,
                apply_width: 0,
            });
        } else if let Some(h) = &mut self.fi_details {
            if h.key != key {
                h.invalidate();
                h.key = key;
            }
        }
        let h = self.fi_details.as_mut().unwrap();
        // During compare dragging only the common enhanced region is a valid reference.
        h.apply_width = if interpolate && self.has_prev_rife {
            h.anchor_width.min(enhanced_width(compare, output.0))
        } else {
            0
        };
        // An interrupted step may have overwritten native history; it must not
        // become the reference on a retry or after a seek.
        h.anchor_width = 0;
        self.kernels
            .fi_detail_history_ex(
                frame,
                &h.native,
                &h.mask,
                h.apply_width > 0,
                fi_occlusion_fix_enabled(),
                self.stream.handle(),
            )
            .map_err(|e| e.to_string())
    }
}
