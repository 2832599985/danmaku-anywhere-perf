// Pure zero-header CUDA C++ video & AI tensor kernels for RTX 4060 (compute_89).
// Compiled at runtime by NVRTC with ZERO external CUDA header #includes.

__device__ __forceinline__ float dev_clamp(float v, float lo, float hi) {
    return v < lo ? lo : (v > hi ? hi : v);
}

__device__ __forceinline__ float dev_clamp01(float v) {
    return v < 0.0f ? 0.0f : (v > 1.0f ? 1.0f : v);
}

__device__ __forceinline__ float dev_fabs(float v) {
    return v < 0.0f ? -v : v;
}

__device__ __forceinline__ float dev_minf(float a, float b) {
    return a < b ? a : b;
}

__device__ __forceinline__ float dev_maxf(float a, float b) {
    return a > b ? a : b;
}

__device__ __forceinline__ int dev_clamp_i(int v, int lo, int hi) {
    return v < lo ? lo : (v > hi ? hi : v);
}

__device__ __forceinline__ int dev_floor_i(float v) {
    int i = (int)v;
    return (v < (float)i) ? (i - 1) : i;
}

__device__ __forceinline__ unsigned short f32_to_f16(float v) {
    unsigned short out;
    asm("cvt.rn.f16.f32 %0, %1;" : "=h"(out) : "f"(v));
    return out;
}

__device__ __forceinline__ float f16_to_f32(unsigned short h) {
    float out;
    asm("cvt.f32.f16 %0, %1;" : "=f"(out) : "h"(h));
    return out;
}

__device__ __forceinline__ unsigned char float_to_u8(float v) {
    float scaled = dev_clamp01(v) * 255.0f + 0.5f;
    int iv = (int)scaled;
    if (iv < 0) iv = 0;
    if (iv > 255) iv = 255;
    return (unsigned char)iv;
}

__device__ __forceinline__ void atomic_max_u32(unsigned int* addr, unsigned int val) {
    unsigned long long g_addr;
    unsigned int old_val;
    asm("cvta.to.global.u64 %0, %1;" : "=l"(g_addr) : "l"(addr));
    asm volatile("atom.global.max.u32 %0, [%1], %2;"
                 : "=r"(old_val)
                 : "l"(g_addr), "r"(val)
                 : "memory");
}

__device__ __forceinline__ void atomic_add_u64(unsigned long long* addr, unsigned long long val) {
    unsigned long long g_addr;
    unsigned long long old_val;
    asm("cvta.to.global.u64 %0, %1;" : "=l"(g_addr) : "l"(addr));
    asm volatile("atom.global.add.u64 %0, [%1], %2;"
                 : "=l"(old_val)
                 : "l"(g_addr), "l"(val)
                 : "memory");
}

// ColorMatrix enum mapping (matches cuda_types::ColorMatrix):
//   0 = Bt709Limited
//   1 = Bt709Full
//   2 = Bt601Limited
//   3 = Bt601Full

__device__ __forceinline__ float normalize_luma(float raw, int color_matrix, int is_p016) {
    int is_limited = (color_matrix == 0 || color_matrix == 2);
    if (is_p016) {
        return is_limited ? ((raw - 4096.0f) * (1.0f / 56064.0f))
                          : (raw * (1.0f / 65535.0f));
    } else {
        return is_limited ? ((raw - 16.0f) * (1.0f / 219.0f))
                          : (raw * (1.0f / 255.0f));
    }
}

__device__ __forceinline__ void normalize_chroma(
    float u_raw,
    float v_raw,
    int color_matrix,
    int is_p016,
    float& cb,
    float& cr
) {
    int is_limited = (color_matrix == 0 || color_matrix == 2);
    if (is_p016) {
        float scale = is_limited ? (1.0f / 57344.0f) : (1.0f / 65535.0f);
        cb = (u_raw - 32768.0f) * scale;
        cr = (v_raw - 32768.0f) * scale;
    } else {
        float scale = is_limited ? (1.0f / 224.0f) : (1.0f / 255.0f);
        cb = (u_raw - 128.0f) * scale;
        cr = (v_raw - 128.0f) * scale;
    }
}

__device__ __forceinline__ void yuv_to_rgb(
    float y,
    float cb,
    float cr,
    int color_matrix,
    float& r,
    float& g,
    float& b
) {
    int is_bt601 = (color_matrix == 2 || color_matrix == 3);
    if (is_bt601) {
        r = dev_clamp01(y + 1.402f * cr);
        g = dev_clamp01(y - 0.34413629f * cb - 0.71413629f * cr);
        b = dev_clamp01(y + 1.772f * cb);
    } else {
        r = dev_clamp01(y + 1.5748f * cr);
        g = dev_clamp01(y - 0.18732427f * cb - 0.46812427f * cr);
        b = dev_clamp01(y + 1.8556f * cb);
    }
}

__device__ __forceinline__ float read_nv12_y(
    const unsigned char* y_plane,
    unsigned int y_pitch,
    int x,
    int y,
    int w,
    int h
) {
    int cx = dev_clamp_i(x, 0, w - 1);
    int cy = dev_clamp_i(y, 0, h - 1);
    return (float)y_plane[(size_t)cy * y_pitch + cx];
}

__device__ __forceinline__ void read_nv12_uv(
    const unsigned char* uv_plane,
    unsigned int uv_pitch,
    int cx,
    int cy,
    int uv_w,
    int uv_h,
    float& u,
    float& v
) {
    int x = dev_clamp_i(cx, 0, uv_w - 1);
    int y = dev_clamp_i(cy, 0, uv_h - 1);
    const unsigned char* row = uv_plane + (size_t)y * uv_pitch;
    u = (float)row[x * 2];
    v = (float)row[x * 2 + 1];
}

__device__ __forceinline__ float read_p016_y(
    const unsigned char* y_plane,
    unsigned int y_pitch,
    int x,
    int y,
    int w,
    int h
) {
    int cx = dev_clamp_i(x, 0, w - 1);
    int cy = dev_clamp_i(y, 0, h - 1);
    const unsigned short* row = (const unsigned short*)(y_plane + (size_t)cy * y_pitch);
    return (float)row[cx];
}

__device__ __forceinline__ void read_p016_uv(
    const unsigned char* uv_plane,
    unsigned int uv_pitch,
    int cx,
    int cy,
    int uv_w,
    int uv_h,
    float& u,
    float& v
) {
    int x = dev_clamp_i(cx, 0, uv_w - 1);
    int y = dev_clamp_i(cy, 0, uv_h - 1);
    const unsigned short* row = (const unsigned short*)(uv_plane + (size_t)y * uv_pitch);
    u = (float)row[x * 2];
    v = (float)row[x * 2 + 1];
}

__device__ __forceinline__ void sample_nv12_rgb(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned int cx,
    unsigned int cy,
    unsigned int content_w,
    unsigned int content_h,
    int color_matrix,
    float& r,
    float& g,
    float& b
) {
    float y_raw;
    if (content_w == src_w && content_h == src_h) {
        y_raw = read_nv12_y(y_plane, y_pitch, (int)cx, (int)cy, (int)src_w, (int)src_h);
    } else {
        float sx = ((float)cx + 0.5f) * ((float)src_w / (float)content_w) - 0.5f;
        float sy = ((float)cy + 0.5f) * ((float)src_h / (float)content_h) - 0.5f;
        int x0 = dev_floor_i(sx);
        int y0 = dev_floor_i(sy);
        float fx = sx - (float)x0;
        float fy = sy - (float)y0;
        float y00 = read_nv12_y(y_plane, y_pitch, x0, y0, (int)src_w, (int)src_h);
        float y10 = read_nv12_y(y_plane, y_pitch, x0 + 1, y0, (int)src_w, (int)src_h);
        float y01 = read_nv12_y(y_plane, y_pitch, x0, y0 + 1, (int)src_w, (int)src_h);
        float y11 = read_nv12_y(y_plane, y_pitch, x0 + 1, y0 + 1, (int)src_w, (int)src_h);
        float top = y00 + (y10 - y00) * fx;
        float bot = y01 + (y11 - y01) * fx;
        y_raw = top + (bot - top) * fy;
    }

    int uv_w = (int)((src_w + 1u) >> 1);
    int uv_h = (int)((src_h + 1u) >> 1);
    float ux = ((float)cx + 0.5f) * ((float)uv_w / (float)content_w) - 0.5f;
    float uy = ((float)cy + 0.5f) * ((float)uv_h / (float)content_h) - 0.5f;
    int ux0 = dev_floor_i(ux);
    int uy0 = dev_floor_i(uy);
    float ufx = ux - (float)ux0;
    float ufy = uy - (float)uy0;

    float u00, v00, u10, v10, u01, v01, u11, v11;
    read_nv12_uv(uv_plane, uv_pitch, ux0, uy0, uv_w, uv_h, u00, v00);
    read_nv12_uv(uv_plane, uv_pitch, ux0 + 1, uy0, uv_w, uv_h, u10, v10);
    read_nv12_uv(uv_plane, uv_pitch, ux0, uy0 + 1, uv_w, uv_h, u01, v01);
    read_nv12_uv(uv_plane, uv_pitch, ux0 + 1, uy0 + 1, uv_w, uv_h, u11, v11);

    float u_top = u00 + (u10 - u00) * ufx;
    float u_bot = u01 + (u11 - u01) * ufx;
    float u_raw = u_top + (u_bot - u_top) * ufy;

    float v_top = v00 + (v10 - v00) * ufx;
    float v_bot = v01 + (v11 - v01) * ufx;
    float v_raw = v_top + (v_bot - v_top) * ufy;

    float yn = normalize_luma(y_raw, color_matrix, 0);
    float cb, cr;
    normalize_chroma(u_raw, v_raw, color_matrix, 0, cb, cr);
    yuv_to_rgb(yn, cb, cr, color_matrix, r, g, b);
}

__device__ __forceinline__ void sample_p016_rgb(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned int cx,
    unsigned int cy,
    unsigned int content_w,
    unsigned int content_h,
    int color_matrix,
    float& r,
    float& g,
    float& b
) {
    float y_raw;
    if (content_w == src_w && content_h == src_h) {
        y_raw = read_p016_y(y_plane, y_pitch, (int)cx, (int)cy, (int)src_w, (int)src_h);
    } else {
        float sx = ((float)cx + 0.5f) * ((float)src_w / (float)content_w) - 0.5f;
        float sy = ((float)cy + 0.5f) * ((float)src_h / (float)content_h) - 0.5f;
        int x0 = dev_floor_i(sx);
        int y0 = dev_floor_i(sy);
        float fx = sx - (float)x0;
        float fy = sy - (float)y0;
        float y00 = read_p016_y(y_plane, y_pitch, x0, y0, (int)src_w, (int)src_h);
        float y10 = read_p016_y(y_plane, y_pitch, x0 + 1, y0, (int)src_w, (int)src_h);
        float y01 = read_p016_y(y_plane, y_pitch, x0, y0 + 1, (int)src_w, (int)src_h);
        float y11 = read_p016_y(y_plane, y_pitch, x0 + 1, y0 + 1, (int)src_w, (int)src_h);
        float top = y00 + (y10 - y00) * fx;
        float bot = y01 + (y11 - y01) * fx;
        y_raw = top + (bot - top) * fy;
    }

    int uv_w = (int)((src_w + 1u) >> 1);
    int uv_h = (int)((src_h + 1u) >> 1);
    float ux = ((float)cx + 0.5f) * ((float)uv_w / (float)content_w) - 0.5f;
    float uy = ((float)cy + 0.5f) * ((float)uv_h / (float)content_h) - 0.5f;
    int ux0 = dev_floor_i(ux);
    int uy0 = dev_floor_i(uy);
    float ufx = ux - (float)ux0;
    float ufy = uy - (float)uy0;

    float u00, v00, u10, v10, u01, v01, u11, v11;
    read_p016_uv(uv_plane, uv_pitch, ux0, uy0, uv_w, uv_h, u00, v00);
    read_p016_uv(uv_plane, uv_pitch, ux0 + 1, uy0, uv_w, uv_h, u10, v10);
    read_p016_uv(uv_plane, uv_pitch, ux0, uy0 + 1, uv_w, uv_h, u01, v01);
    read_p016_uv(uv_plane, uv_pitch, ux0 + 1, uy0 + 1, uv_w, uv_h, u11, v11);

    float u_top = u00 + (u10 - u00) * ufx;
    float u_bot = u01 + (u11 - u01) * ufx;
    float u_raw = u_top + (u_bot - u_top) * ufy;

    float v_top = v00 + (v10 - v00) * ufx;
    float v_bot = v01 + (v11 - v01) * ufx;
    float v_raw = v_top + (v_bot - v_top) * ufy;

    float yn = normalize_luma(y_raw, color_matrix, 1);
    float cb, cr;
    normalize_chroma(u_raw, v_raw, color_matrix, 1, cb, cr);
    yuv_to_rgb(yn, cb, cr, color_matrix, r, g, b);
}

__device__ __forceinline__ void write_rgba8_pixel(
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int dx,
    unsigned int dy,
    float r,
    float g,
    float b
) {
    uchar4 px;
    px.x = float_to_u8(r);
    px.y = float_to_u8(g);
    px.z = float_to_u8(b);
    px.w = 255;
    ((uchar4*)(dst_rgba + (size_t)dy * dst_pitch))[dx] = px;
}

extern "C" __global__ void nv12_to_nchw_f32(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    float* dst_nchw,
    unsigned int dst_w,
    unsigned int dst_h,
    unsigned int content_w,
    unsigned int content_h,
    int color_matrix,
    int bgr_order
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= dst_w || dy >= dst_h) return;

    unsigned int cx = dx < content_w ? dx : (content_w - 1u);
    unsigned int cy = dy < content_h ? dy : (content_h - 1u);

    float r, g, b;
    sample_nv12_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, cx, cy, content_w, content_h, color_matrix,
        r, g, b
    );

    size_t plane_stride = (size_t)dst_w * dst_h;
    size_t idx = (size_t)dy * dst_w + dx;
    if (bgr_order) {
        dst_nchw[idx] = b;
        dst_nchw[plane_stride + idx] = g;
        dst_nchw[2 * plane_stride + idx] = r;
    } else {
        dst_nchw[idx] = r;
        dst_nchw[plane_stride + idx] = g;
        dst_nchw[2 * plane_stride + idx] = b;
    }
}

extern "C" __global__ void nv12_to_nchw_f16(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned short* dst_nchw,
    unsigned int dst_w,
    unsigned int dst_h,
    unsigned int content_w,
    unsigned int content_h,
    int color_matrix,
    int bgr_order
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= dst_w || dy >= dst_h) return;

    unsigned int cx = dx < content_w ? dx : (content_w - 1u);
    unsigned int cy = dy < content_h ? dy : (content_h - 1u);

    float r, g, b;
    sample_nv12_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, cx, cy, content_w, content_h, color_matrix,
        r, g, b
    );

    size_t plane_stride = (size_t)dst_w * dst_h;
    size_t idx = (size_t)dy * dst_w + dx;
    if (bgr_order) {
        dst_nchw[idx] = f32_to_f16(b);
        dst_nchw[plane_stride + idx] = f32_to_f16(g);
        dst_nchw[2 * plane_stride + idx] = f32_to_f16(r);
    } else {
        dst_nchw[idx] = f32_to_f16(r);
        dst_nchw[plane_stride + idx] = f32_to_f16(g);
        dst_nchw[2 * plane_stride + idx] = f32_to_f16(b);
    }
}

extern "C" __global__ void p016_to_nchw_f32(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    float* dst_nchw,
    unsigned int dst_w,
    unsigned int dst_h,
    unsigned int content_w,
    unsigned int content_h,
    int color_matrix,
    int bgr_order
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= dst_w || dy >= dst_h) return;

    unsigned int cx = dx < content_w ? dx : (content_w - 1u);
    unsigned int cy = dy < content_h ? dy : (content_h - 1u);

    float r, g, b;
    sample_p016_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, cx, cy, content_w, content_h, color_matrix,
        r, g, b
    );

    size_t plane_stride = (size_t)dst_w * dst_h;
    size_t idx = (size_t)dy * dst_w + dx;
    if (bgr_order) {
        dst_nchw[idx] = b;
        dst_nchw[plane_stride + idx] = g;
        dst_nchw[2 * plane_stride + idx] = r;
    } else {
        dst_nchw[idx] = r;
        dst_nchw[plane_stride + idx] = g;
        dst_nchw[2 * plane_stride + idx] = b;
    }
}

extern "C" __global__ void p016_to_nchw_f16(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned short* dst_nchw,
    unsigned int dst_w,
    unsigned int dst_h,
    unsigned int content_w,
    unsigned int content_h,
    int color_matrix,
    int bgr_order
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= dst_w || dy >= dst_h) return;

    unsigned int cx = dx < content_w ? dx : (content_w - 1u);
    unsigned int cy = dy < content_h ? dy : (content_h - 1u);

    float r, g, b;
    sample_p016_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, cx, cy, content_w, content_h, color_matrix,
        r, g, b
    );

    size_t plane_stride = (size_t)dst_w * dst_h;
    size_t idx = (size_t)dy * dst_w + dx;
    if (bgr_order) {
        dst_nchw[idx] = f32_to_f16(b);
        dst_nchw[plane_stride + idx] = f32_to_f16(g);
        dst_nchw[2 * plane_stride + idx] = f32_to_f16(r);
    } else {
        dst_nchw[idx] = f32_to_f16(r);
        dst_nchw[plane_stride + idx] = f32_to_f16(g);
        dst_nchw[2 * plane_stride + idx] = f32_to_f16(b);
    }
}

extern "C" __global__ void nchw_f32_to_rgba8(
    const float* src_nchw,
    unsigned int src_w,
    unsigned int src_h,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    int bgr_order
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    size_t plane_stride = (size_t)src_w * src_h;
    size_t idx = (size_t)dy * src_w + dx;
    float c0 = src_nchw[idx];
    float c1 = src_nchw[plane_stride + idx];
    float c2 = src_nchw[2 * plane_stride + idx];
    float r = bgr_order ? c2 : c0;
    float g = c1;
    float b = bgr_order ? c0 : c2;
    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

extern "C" __global__ void nchw_f16_to_rgba8(
    const unsigned short* src_nchw,
    unsigned int src_w,
    unsigned int src_h,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    int bgr_order
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    size_t plane_stride = (size_t)src_w * src_h;
    size_t idx = (size_t)dy * src_w + dx;
    float c0 = f16_to_f32(src_nchw[idx]);
    float c1 = f16_to_f32(src_nchw[plane_stride + idx]);
    float c2 = f16_to_f32(src_nchw[2 * plane_stride + idx]);
    float r = bgr_order ? c2 : c0;
    float g = c1;
    float b = bgr_order ? c0 : c2;
    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

extern "C" __global__ void nv12_to_rgba8(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    int color_matrix
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float r, g, b;
    sample_nv12_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, dx, dy, out_w, out_h, color_matrix,
        r, g, b
    );
    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

extern "C" __global__ void p016_to_rgba8(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    int color_matrix
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float r, g, b;
    sample_p016_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, dx, dy, out_w, out_h, color_matrix,
        r, g, b
    );
    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

// Split-screen comparison convention:
//   - Left side (`dx < split_x`): original decoded NV12/P016 bilinear-sampled to `(out_w, out_h)`
//   - Right side (`dx >= split_x`): enhanced NCHW tensor cropped to `(out_w, out_h)`
//   - Crisp 2px pure white divider line at `dx == split_x - 1 || dx == split_x` when `0 < split_x < out_w`.
extern "C" __global__ void compare_split_nchw_f32_rgba8(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    int is_p016,
    int color_matrix,
    const float* enhanced_nchw,
    unsigned int tensor_w,
    unsigned int tensor_h,
    int bgr_order,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    unsigned int split_x
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    if (split_x > 0 && split_x < out_w && (dx + 1u == split_x || dx == split_x)) {
        write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, 1.0f, 1.0f, 1.0f);
        return;
    }

    float r, g, b;
    if (dx >= split_x) {
        if (is_p016) {
            sample_p016_rgb(
                y_plane, uv_plane, y_pitch, uv_pitch,
                src_w, src_h, dx, dy, out_w, out_h, color_matrix,
                r, g, b
            );
        } else {
            sample_nv12_rgb(
                y_plane, uv_plane, y_pitch, uv_pitch,
                src_w, src_h, dx, dy, out_w, out_h, color_matrix,
                r, g, b
            );
        }
    } else {
        size_t plane_stride = (size_t)tensor_w * tensor_h;
        size_t idx = (size_t)dy * tensor_w + dx;
        float c0 = enhanced_nchw[idx];
        float c1 = enhanced_nchw[plane_stride + idx];
        float c2 = enhanced_nchw[2 * plane_stride + idx];
        r = bgr_order ? c2 : c0;
        g = c1;
        b = bgr_order ? c0 : c2;
    }

    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

extern "C" __global__ void compare_split_nchw_f16_rgba8(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    int is_p016,
    int color_matrix,
    const unsigned short* enhanced_nchw,
    unsigned int tensor_w,
    unsigned int tensor_h,
    int bgr_order,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    unsigned int split_x
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    if (split_x > 0 && split_x < out_w && (dx + 1u == split_x || dx == split_x)) {
        write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, 1.0f, 1.0f, 1.0f);
        return;
    }

    float r, g, b;
    if (dx >= split_x) {
        if (is_p016) {
            sample_p016_rgb(
                y_plane, uv_plane, y_pitch, uv_pitch,
                src_w, src_h, dx, dy, out_w, out_h, color_matrix,
                r, g, b
            );
        } else {
            sample_nv12_rgb(
                y_plane, uv_plane, y_pitch, uv_pitch,
                src_w, src_h, dx, dy, out_w, out_h, color_matrix,
                r, g, b
            );
        }
    } else {
        size_t plane_stride = (size_t)tensor_w * tensor_h;
        size_t idx = (size_t)dy * tensor_w + dx;
        float c0 = f16_to_f32(enhanced_nchw[idx]);
        float c1 = f16_to_f32(enhanced_nchw[plane_stride + idx]);
        float c2 = f16_to_f32(enhanced_nchw[2 * plane_stride + idx]);
        r = bgr_order ? c2 : c0;
        g = c1;
        b = bgr_order ? c0 : c2;
    }

    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

__device__ __forceinline__ float catmull_rom_4(float p0, float p1, float p2, float p3, float t) {
    float t2 = t * t;
    float t3 = t2 * t;
    float w0 = -0.5f * t + t2 - 0.5f * t3;
    float w1 = 1.0f - 2.5f * t2 + 1.5f * t3;
    float w2 = 0.5f * t + 2.0f * t2 - 1.5f * t3;
    float w3 = -0.5f * t2 + 0.5f * t3;
    return w0 * p0 + w1 * p1 + w2 * p2 + w3 * p3;
}

// Fast built-in 2x anime restoration directly from NV12/P016 -> RGBA8:
// Catmull-Rom 4x4 bicubic luma upsampling with anti-ring clamp + adaptive luminance
// edge sharpening + subtle anime line darkening, zero ONNX dependencies.
extern "C" __global__ void cuda_anime_sharpen_2x_rgba8(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    int is_p016,
    int color_matrix,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    float sharpen_strength,
    float line_darken
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float sx = ((float)dx + 0.5f) * ((float)src_w / (float)out_w) - 0.5f;
    float sy = ((float)dy + 0.5f) * ((float)src_h / (float)out_h) - 0.5f;
    int ix = dev_floor_i(sx);
    int iy = dev_floor_i(sy);
    float tx = sx - (float)ix;
    float ty = sy - (float)iy;

    float p[4][4];
    for (int r = 0; r < 4; ++r) {
        int py = iy - 1 + r;
        for (int c = 0; c < 4; ++c) {
            int px = ix - 1 + c;
            float raw = is_p016
                ? read_p016_y(y_plane, y_pitch, px, py, (int)src_w, (int)src_h)
                : read_nv12_y(y_plane, y_pitch, px, py, (int)src_w, (int)src_h);
            p[r][c] = normalize_luma(raw, color_matrix, is_p016);
        }
    }

    float row0 = catmull_rom_4(p[0][0], p[0][1], p[0][2], p[0][3], tx);
    float row1 = catmull_rom_4(p[1][0], p[1][1], p[1][2], p[1][3], tx);
    float row2 = catmull_rom_4(p[2][0], p[2][1], p[2][2], p[2][3], tx);
    float row3 = catmull_rom_4(p[3][0], p[3][1], p[3][2], p[3][3], tx);
    float y_bicubic = catmull_rom_4(row0, row1, row2, row3, ty);

    // Soft anti-ringing clamp against local 2x2 support to avoid white halos on black lines.
    float lmin = dev_minf(dev_minf(p[1][1], p[1][2]), dev_minf(p[2][1], p[2][2]));
    float lmax = dev_maxf(dev_maxf(p[1][1], p[1][2]), dev_maxf(p[2][1], p[2][2]));
    y_bicubic = dev_clamp(y_bicubic, lmin - 0.025f, lmax + 0.025f);

    // Adaptive edge sharpening & line darkening computed from nearest 3x3 inside the 4x4 patch.
    int cx = (tx >= 0.5f) ? 2 : 1;
    int cy = (ty >= 0.5f) ? 2 : 1;
    float yc = p[cy][cx];
    float y_blur = (
        p[cy - 1][cx - 1] + 2.0f * p[cy - 1][cx] + p[cy - 1][cx + 1] +
        2.0f * p[cy][cx - 1] + 4.0f * yc + 2.0f * p[cy][cx + 1] +
        p[cy + 1][cx - 1] + 2.0f * p[cy + 1][cx] + p[cy + 1][cx + 1]
    ) * (1.0f / 16.0f);

    float gx = (p[cy - 1][cx + 1] + 2.0f * p[cy][cx + 1] + p[cy + 1][cx + 1]) -
               (p[cy - 1][cx - 1] + 2.0f * p[cy][cx - 1] + p[cy + 1][cx - 1]);
    float gy = (p[cy + 1][cx - 1] + 2.0f * p[cy + 1][cx] + p[cy + 1][cx + 1]) -
               (p[cy - 1][cx - 1] + 2.0f * p[cy - 1][cx] + p[cy - 1][cx + 1]);
    float grad = (dev_fabs(gx) + dev_fabs(gy)) * 0.25f;
    float edge_weight = dev_clamp01((grad - 0.015f) * 8.0f);
    float hp = yc - y_blur;

    float y_final = y_bicubic + sharpen_strength * edge_weight * hp;
    if (hp < -0.005f && y_final < 0.7f) {
        y_final -= line_darken * (-hp) * dev_clamp01(1.0f - y_final);
    }
    y_final = dev_clamp01(y_final);

    int uv_w = (int)((src_w + 1u) >> 1);
    int uv_h = (int)((src_h + 1u) >> 1);
    float ux = ((float)dx + 0.5f) * ((float)uv_w / (float)out_w) - 0.5f;
    float uy = ((float)dy + 0.5f) * ((float)uv_h / (float)out_h) - 0.5f;
    int ux0 = dev_floor_i(ux);
    int uy0 = dev_floor_i(uy);
    float ufx = ux - (float)ux0;
    float ufy = uy - (float)uy0;

    float u00, v00, u10, v10, u01, v01, u11, v11;
    if (is_p016) {
        read_p016_uv(uv_plane, uv_pitch, ux0, uy0, uv_w, uv_h, u00, v00);
        read_p016_uv(uv_plane, uv_pitch, ux0 + 1, uy0, uv_w, uv_h, u10, v10);
        read_p016_uv(uv_plane, uv_pitch, ux0, uy0 + 1, uv_w, uv_h, u01, v01);
        read_p016_uv(uv_plane, uv_pitch, ux0 + 1, uy0 + 1, uv_w, uv_h, u11, v11);
    } else {
        read_nv12_uv(uv_plane, uv_pitch, ux0, uy0, uv_w, uv_h, u00, v00);
        read_nv12_uv(uv_plane, uv_pitch, ux0 + 1, uy0, uv_w, uv_h, u10, v10);
        read_nv12_uv(uv_plane, uv_pitch, ux0, uy0 + 1, uv_w, uv_h, u01, v01);
        read_nv12_uv(uv_plane, uv_pitch, ux0 + 1, uy0 + 1, uv_w, uv_h, u11, v11);
    }

    float u_top = u00 + (u10 - u00) * ufx;
    float u_bot = u01 + (u11 - u01) * ufx;
    float u_raw = u_top + (u_bot - u_top) * ufy;

    float v_top = v00 + (v10 - v00) * ufx;
    float v_bot = v01 + (v11 - v01) * ufx;
    float v_raw = v_top + (v_bot - v_top) * ufy;

    float cb, cr;
    normalize_chroma(u_raw, v_raw, color_matrix, is_p016, cb, cr);

    float r, g, b;
    yuv_to_rgb(y_final, cb, cr, color_matrix, r, g, b);
    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
}

// Fast parallel block reduction comparing two NCHW tensors (`f16` or `f32`).
// Writes 16 bytes into `out_stats` (zeroed before launch):
//   - bytes 0..4  (`u32`): max_abs_u32 quantized on 0..255 scale
//   - bytes 4..8  (`u32`): padding
//   - bytes 8..16 (`u64`): sum_abs_u64 over all `num_elements`
extern "C" __global__ void gpu_frame_diff_reduce(
    const void* tensor_a,
    const void* tensor_b,
    unsigned int num_elements,
    int is_f16,
    unsigned int* out_stats
) {
    __shared__ unsigned int s_max[256];
    __shared__ unsigned long long s_sum[256];

    unsigned int tid = threadIdx.x;
    unsigned int stride = gridDim.x * blockDim.x;
    unsigned int idx = blockIdx.x * blockDim.x + tid;

    unsigned int local_max = 0u;
    unsigned long long local_sum = 0ull;

    if (is_f16) {
        const unsigned short* a16 = (const unsigned short*)tensor_a;
        const unsigned short* b16 = (const unsigned short*)tensor_b;
        for (; idx < num_elements; idx += stride) {
            float va = f16_to_f32(a16[idx]);
            float vb = f16_to_f32(b16[idx]);
            float diff = dev_fabs(va - vb) * 255.0f + 0.5f;
            unsigned int q = (unsigned int)(diff > 255.0f ? 255.0f : diff);
            if (q > local_max) local_max = q;
            local_sum += (unsigned long long)q;
        }
    } else {
        const float* a32 = (const float*)tensor_a;
        const float* b32 = (const float*)tensor_b;
        for (; idx < num_elements; idx += stride) {
            float va = a32[idx];
            float vb = b32[idx];
            float diff = dev_fabs(va - vb) * 255.0f + 0.5f;
            unsigned int q = (unsigned int)(diff > 255.0f ? 255.0f : diff);
            if (q > local_max) local_max = q;
            local_sum += (unsigned long long)q;
        }
    }

    s_max[tid] = local_max;
    s_sum[tid] = local_sum;
    __syncthreads();

    for (unsigned int s = blockDim.x >> 1; s > 0u; s >>= 1) {
        if (tid < s) {
            if (s_max[tid + s] > s_max[tid]) {
                s_max[tid] = s_max[tid + s];
            }
            s_sum[tid] += s_sum[tid + s];
        }
        __syncthreads();
    }

    if (tid == 0u) {
        atomic_max_u32(&out_stats[0], s_max[0]);
        unsigned long long* out_sum = (unsigned long long*)(out_stats + 2);
        atomic_add_u64(out_sum, s_sum[0]);
    }
}

__device__ __forceinline__ float read_nchw_channel(
    const void* src_nchw,
    int is_f16,
    unsigned int plane_stride,
    unsigned int tensor_w,
    int c_idx,
    int x,
    int y,
    int content_w,
    int content_h
) {
    int cx = dev_clamp_i(x, 0, content_w - 1);
    int cy = dev_clamp_i(y, 0, content_h - 1);
    unsigned int off = (unsigned int)c_idx * plane_stride + (unsigned int)cy * tensor_w + (unsigned int)cx;
    if (is_f16) {
        const unsigned short* p16 = (const unsigned short*)src_nchw;
        return f16_to_f32(p16[off]);
    } else {
        const float* p32 = (const float*)src_nchw;
        return p32[off];
    }
}

// High-quality arbitrary-scale NCHW (Fp16/Fp32) -> RGBA8 with Catmull-Rom 4x4 bicubic
// resampling, anti-ring clamp, and optional adaptive anime luminance sharpening.
extern "C" __global__ void nchw_resize_sharpen_rgba8(
    const void* src_nchw,
    int is_f16,
    unsigned int tensor_w,
    unsigned int tensor_h,
    unsigned int content_w,
    unsigned int content_h,
    int is_bgr,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int out_w,
    unsigned int out_h,
    float sharpen_strength,
    float line_darken
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    unsigned int plane_stride = tensor_w * tensor_h;
    int r_ch = is_bgr ? 2 : 0;
    int g_ch = 1;
    int b_ch = is_bgr ? 0 : 2;
    int cw = (int)content_w;
    int ch = (int)content_h;

    // Fast path when 1:1 crop with no post-sharpening requested.
    if (content_w == out_w && content_h == out_h && sharpen_strength <= 1e-5f && line_darken <= 1e-5f) {
        float r = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, (int)dx, (int)dy, cw, ch);
        float g = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, g_ch, (int)dx, (int)dy, cw, ch);
        float b = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, (int)dx, (int)dy, cw, ch);
        write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
        return;
    }

    float sx = ((float)dx + 0.5f) * ((float)content_w / (float)out_w) - 0.5f;
    float sy = ((float)dy + 0.5f) * ((float)content_h / (float)out_h) - 0.5f;
    int ix = dev_floor_i(sx);
    int iy = dev_floor_i(sy);
    float tx = sx - (float)ix;
    float ty = sy - (float)iy;

    float rgb[3];
    float y_patch[4][4];
    int channels[3] = { r_ch, g_ch, b_ch };

    for (int ch_i = 0; ch_i < 3; ++ch_i) {
        float p[4][4];
        for (int r = 0; r < 4; ++r) {
            int py = iy - 1 + r;
            for (int c = 0; c < 4; ++c) {
                int px = ix - 1 + c;
                float val = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, channels[ch_i], px, py, cw, ch);
                p[r][c] = val;
                if (ch_i == 0) y_patch[r][c] = 0.2126f * val;
                else if (ch_i == 1) y_patch[r][c] += 0.7152f * val;
                else y_patch[r][c] += 0.0722f * val;
            }
        }
        float row0 = catmull_rom_4(p[0][0], p[0][1], p[0][2], p[0][3], tx);
        float row1 = catmull_rom_4(p[1][0], p[1][1], p[1][2], p[1][3], tx);
        float row2 = catmull_rom_4(p[2][0], p[2][1], p[2][2], p[2][3], tx);
        float row3 = catmull_rom_4(p[3][0], p[3][1], p[3][2], p[3][3], tx);
        float v = catmull_rom_4(row0, row1, row2, row3, ty);
        float lmin = dev_minf(dev_minf(p[1][1], p[1][2]), dev_minf(p[2][1], p[2][2]));
        float lmax = dev_maxf(dev_maxf(p[1][1], p[1][2]), dev_maxf(p[2][1], p[2][2]));
        rgb[ch_i] = dev_clamp01(dev_clamp(v, lmin - 0.02f, lmax + 0.02f));
    }

    if (sharpen_strength > 1e-5f || line_darken > 1e-5f) {
        int cx = (tx >= 0.5f) ? 2 : 1;
        int cy = (ty >= 0.5f) ? 2 : 1;
        float yc = y_patch[cy][cx];
        float y_blur = (
            y_patch[cy - 1][cx - 1] + 2.0f * y_patch[cy - 1][cx] + y_patch[cy - 1][cx + 1] +
            2.0f * y_patch[cy][cx - 1] + 4.0f * yc + 2.0f * y_patch[cy][cx + 1] +
            y_patch[cy + 1][cx - 1] + 2.0f * y_patch[cy + 1][cx] + y_patch[cy + 1][cx + 1]
        ) * (1.0f / 16.0f);
        float gx = (y_patch[cy - 1][cx + 1] + 2.0f * y_patch[cy][cx + 1] + y_patch[cy + 1][cx + 1]) -
                   (y_patch[cy - 1][cx - 1] + 2.0f * y_patch[cy][cx - 1] + y_patch[cy + 1][cx - 1]);
        float gy = (y_patch[cy + 1][cx - 1] + 2.0f * y_patch[cy + 1][cx] + y_patch[cy + 1][cx + 1]) -
                   (y_patch[cy - 1][cx - 1] + 2.0f * y_patch[cy - 1][cx] + y_patch[cy - 1][cx + 1]);
        float grad = (dev_fabs(gx) + dev_fabs(gy)) * 0.25f;
        float edge_weight = dev_clamp01((grad - 0.015f) * 8.0f);
        float hp = yc - y_blur;
        float delta = sharpen_strength * edge_weight * hp;
        float y_cur = 0.2126f * rgb[0] + 0.7152f * rgb[1] + 0.0722f * rgb[2];
        if (hp < -0.005f && y_cur < 0.72f) {
            delta -= line_darken * (-hp) * dev_clamp01(1.0f - y_cur);
        }
        rgb[0] = dev_clamp01(rgb[0] + delta);
        rgb[1] = dev_clamp01(rgb[1] + delta);
        rgb[2] = dev_clamp01(rgb[2] + delta);
    }

    write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, rgb[0], rgb[1], rgb[2]);
}

// Elementwise GPU linear blend of two NCHW tensors (`Fp16` or `Fp32`):
//   out[i] = (1 - alpha) * a[i] + alpha * b[i]
// Used for zero-copy 3x RIFE temporal refinement (t = 1/3, 2/3) from quarter-frame RIFE outputs.
extern "C" __global__ void nchw_blend_lerp(
    const void* tensor_a,
    const void* tensor_b,
    void* tensor_out,
    unsigned int num_elements,
    int is_f16,
    float alpha
) {
    unsigned int idx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int stride = gridDim.x * blockDim.x;
    float inv = 1.0f - alpha;
    if (is_f16) {
        const unsigned short* a16 = (const unsigned short*)tensor_a;
        const unsigned short* b16 = (const unsigned short*)tensor_b;
        unsigned short* o16 = (unsigned short*)tensor_out;
        for (; idx < num_elements; idx += stride) {
            float v = f16_to_f32(a16[idx]) * inv + f16_to_f32(b16[idx]) * alpha;
            o16[idx] = f32_to_f16(dev_clamp01(v));
        }
    } else {
        const float* a32 = (const float*)tensor_a;
        const float* b32 = (const float*)tensor_b;
        float* o32 = (float*)tensor_out;
        for (; idx < num_elements; idx += stride) {
            o32[idx] = dev_clamp01(a32[idx] * inv + b32[idx] * alpha);
        }
    }
}
