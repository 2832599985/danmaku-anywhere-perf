use super::*;

impl VideoCudaKernels {
    pub fn fi_contour_aa(
        &self,
        src: &CudaBuffer,
        dst: &CudaBuffer,
        (mut w, mut h): (u32, u32),
        mut enhanced: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_nonzero_dims("contour", w, h)?;
        let pixels = u64::from(w) * u64::from(h);
        if pixels > i32::MAX as u64
            || src.raw_ptr() == dst.raw_ptr()
            || src.size_bytes().min(dst.size_bytes()) < pixels as usize * 4
        {
            return Err(CudaError::InvalidArgument(
                "invalid FI contour surfaces".into(),
            ));
        }
        let mut input = src.raw_ptr();
        let mut output = dst.raw_ptr();
        let mut params = [
            std::ptr::from_mut(&mut input).cast(),
            std::ptr::from_mut(&mut output).cast(),
            std::ptr::from_mut(&mut w).cast(),
            std::ptr::from_mut(&mut h).cast(),
            std::ptr::from_mut(&mut enhanced).cast(),
        ];
        unsafe {
            self.fn_fi_contour
                .launch(grid_vec_px(w, h, 1), [32, 8, 1], 0, stream, &mut params)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fi_ink_match(
        &self,
        src: &CudaBuffer,
        dst: &CudaBuffer,
        (mut w, mut h): (u32, u32),
        mut enhanced: u32,
        mut strength: f32,
        mut r_near: i32,
        mut r_far: i32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_nonzero_dims("ink_match", w, h)?;
        let pixels = u64::from(w) * u64::from(h);
        if pixels > i32::MAX as u64
            || src.raw_ptr() == dst.raw_ptr()
            || src.size_bytes().min(dst.size_bytes()) < pixels as usize * 4
        {
            return Err(CudaError::InvalidArgument(
                "invalid FI ink-match surfaces".into(),
            ));
        }
        let mut input = src.raw_ptr();
        let mut output = dst.raw_ptr();
        let mut params = [
            std::ptr::from_mut(&mut input).cast(),
            std::ptr::from_mut(&mut output).cast(),
            std::ptr::from_mut(&mut w).cast(),
            std::ptr::from_mut(&mut h).cast(),
            std::ptr::from_mut(&mut enhanced).cast(),
            std::ptr::from_mut(&mut strength).cast(),
            std::ptr::from_mut(&mut r_near).cast(),
            std::ptr::from_mut(&mut r_far).cast(),
        ];
        unsafe {
            self.fn_fi_ink_match
                .launch(grid_vec_px(w, h, 1), [32, 8, 1], 0, stream, &mut params)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fi_occlusion_clean(
        &self,
        prev_nchw: CuDevicePtr,
        curr_nchw: CuDevicePtr,
        mid_in_nchw: CuDevicePtr,
        mid_out_nchw: CuDevicePtr,
        dtype: TensorDtype,
        order: ChannelOrder,
        mut pad_w: u32,
        mut pad_h: u32,
        mut content_w: u32,
        mut content_h: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("prev_nchw", prev_nchw)?;
        check_ptr("curr_nchw", curr_nchw)?;
        check_ptr("mid_in_nchw", mid_in_nchw)?;
        check_ptr("mid_out_nchw", mid_out_nchw)?;
        if mid_in_nchw.0 == mid_out_nchw.0 {
            return Err(CudaError::InvalidArgument(
                "fi_occlusion_clean requires distinct input and output buffers".into(),
            ));
        }
        check_nonzero_dims("fi_occlusion_clean_pad", pad_w, pad_h)?;
        check_nonzero_dims("fi_occlusion_clean_content", content_w, content_h)?;
        content_w = content_w.min(pad_w);
        content_h = content_h.min(pad_h);
        let mut p0 = prev_nchw.0;
        let mut p1 = curr_nchw.0;
        let mut pm_in = mid_in_nchw.0;
        let mut pm_out = mid_out_nchw.0;
        let mut is_f16 = i32::from(dtype == TensorDtype::Fp16);
        let mut is_bgr = order.as_bgr_flag();
        let mut params = [
            std::ptr::from_mut(&mut p0).cast(),
            std::ptr::from_mut(&mut p1).cast(),
            std::ptr::from_mut(&mut pm_in).cast(),
            std::ptr::from_mut(&mut pm_out).cast(),
            std::ptr::from_mut(&mut is_f16).cast(),
            std::ptr::from_mut(&mut is_bgr).cast(),
            std::ptr::from_mut(&mut pad_w).cast(),
            std::ptr::from_mut(&mut pad_h).cast(),
            std::ptr::from_mut(&mut content_w).cast(),
            std::ptr::from_mut(&mut content_h).cast(),
        ];
        unsafe {
            self.fn_fi_occlusion_clean
                .launch(grid_vec_px(pad_w, pad_h, 1), [32, 8, 1], 0, stream, &mut params)
        }
    }

    /// Record the native decoded frame and build a stationary-detail mask
    /// once per source pair, shared by every generated timestep.
    pub fn fi_detail_history(
        &self,
        frame: &DecodedGpuFrame,
        history: &CudaBuffer,
        mask: &CudaBuffer,
        valid: bool,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.fi_detail_history_ex(frame, history, mask, valid, true, stream)
    }

    pub fn fi_detail_history_ex(
        &self,
        frame: &DecodedGpuFrame,
        history: &CudaBuffer,
        mask: &CudaBuffer,
        valid: bool,
        occ_fix: bool,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut p016 = check_frame_pointers(frame)?;
        let mut width = frame.width;
        let mut height = frame.height;
        let pixels = width as u64 * height as u64;
        if pixels > i32::MAX as u64
            || history.size_bytes() < pixels as usize * 4
            || mask.size_bytes() < pixels as usize
            || frame.pitch > u32::MAX as usize
            || frame.pitch < (width as usize).next_multiple_of(2) << p016
        {
            return Err(CudaError::InvalidArgument(
                "invalid FI history dimensions".into(),
            ));
        }
        let mut pitch = frame.pitch as u32;
        let mut y = frame.luma_ptr;
        let mut uv = frame.chroma_ptr;
        let mut hist = history.raw_ptr();
        let mut dst = mask.raw_ptr();
        let mut compare = i32::from(valid);
        let mut occ = i32::from(occ_fix);
        let mut args = [
            std::ptr::from_mut(&mut y).cast(),
            std::ptr::from_mut(&mut uv).cast(),
            std::ptr::from_mut(&mut pitch).cast(),
            std::ptr::from_mut(&mut width).cast(),
            std::ptr::from_mut(&mut height).cast(),
            std::ptr::from_mut(&mut p016).cast(),
            std::ptr::from_mut(&mut hist).cast(),
            std::ptr::from_mut(&mut compare).cast(),
        ];
        let grid = grid_vec_px(width, height, 1);
        let block = [VEC_BLOCK_X, VEC_BLOCK_Y, 1];
        // SAFETY: device buffers are checked above; parameter order matches video_ops.cu.
        unsafe {
            self.fn_fi_history
                .launch(grid, block, 0, stream, &mut args)?
        };
        if valid {
            let mut mask_args = [
                std::ptr::from_mut(&mut hist).cast(),
                std::ptr::from_mut(&mut dst).cast(),
                std::ptr::from_mut(&mut width).cast(),
                std::ptr::from_mut(&mut height).cast(),
                std::ptr::from_mut(&mut occ).cast(),
            ];
            unsafe {
                self.fn_fi_mask
                    .launch(grid, block, 0, stream, &mut mask_args)?
            };
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fi_restore_details(
        &self,
        mask: &CudaBuffer,
        native: (u32, u32),
        anchor: &CudaBuffer,
        output: &CudaBuffer,
        out_dims: (u32, u32),
        enhanced_width: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.fi_restore_details_ex(mask, native, anchor, output, out_dims, enhanced_width, true, stream)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fi_restore_details_ex(
        &self,
        mask: &CudaBuffer,
        (mut w, mut h): (u32, u32),
        anchor: &CudaBuffer,
        output: &CudaBuffer,
        (mut ow, mut oh): (u32, u32),
        mut enhanced_width: u32,
        occ_fix: bool,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_nonzero_dims("native", w, h)?;
        check_nonzero_dims("output", ow, oh)?;
        enhanced_width = enhanced_width.min(ow);
        if enhanced_width == 0 {
            return Ok(());
        }
        let pixels = ow as u64 * oh as u64;
        if pixels > i32::MAX as u64
            || w as u64 * h as u64 > i32::MAX as u64
            || mask.size_bytes() < w as usize * h as usize
            || anchor.size_bytes().min(output.size_bytes()) < pixels as usize * 4
        {
            return Err(CudaError::InvalidArgument(
                "invalid FI detail buffers".into(),
            ));
        }
        let mut alpha = mask.raw_ptr();
        let mut src = anchor.raw_ptr();
        let mut dst = output.raw_ptr();
        let mut occ = i32::from(occ_fix);
        let mut args = [
            std::ptr::from_mut(&mut alpha).cast(),
            std::ptr::from_mut(&mut w).cast(),
            std::ptr::from_mut(&mut h).cast(),
            std::ptr::from_mut(&mut src).cast(),
            std::ptr::from_mut(&mut dst).cast(),
            std::ptr::from_mut(&mut ow).cast(),
            std::ptr::from_mut(&mut oh).cast(),
            std::ptr::from_mut(&mut enhanced_width).cast(),
            std::ptr::from_mut(&mut occ).cast(),
        ];
        unsafe {
            self.fn_fi_restore.launch(
                grid_vec_px(enhanced_width, oh, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut args,
            )
        }
    }
}
