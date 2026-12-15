// Pure zero-header CUDA C++ video, Anime4K perceptual/CNN, & AI tensor kernels for RTX 4060 (compute_89).
// Compiled at runtime by NVRTC with ZERO external CUDA header #includes.

__device__ __forceinline__ float dev_clamp(float v, float lo, float hi) {
    if (!(v > lo)) return lo;
    return v > hi ? hi : v;
}

__device__ __forceinline__ float dev_clamp01(float v) {
    if (!(v > 0.0f)) return 0.0f;
    return v > 1.0f ? 1.0f : v;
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

__device__ __forceinline__ unsigned int pack_f16x2(float a, float b) {
    unsigned short h0 = f32_to_f16(a);
    unsigned short h1 = f32_to_f16(b);
    return ((unsigned int)h1 << 16) | (unsigned int)h0;
}

__device__ __forceinline__ ushort4 float4_to_f16x4(float a, float b, float c, float d) {
    ushort4 out;
    out.x = f32_to_f16(a);
    out.y = f32_to_f16(b);
    out.z = f32_to_f16(c);
    out.w = f32_to_f16(d);
    return out;
}

__device__ __forceinline__ float4 f16x4_to_float4(ushort4 h) {
    float4 out;
    out.x = f16_to_f32(h.x);
    out.y = f16_to_f32(h.y);
    out.z = f16_to_f32(h.z);
    out.w = f16_to_f32(h.w);
    return out;
}

__device__ __forceinline__ float dev_log2f(float x) {
    float out;
    asm("lg2.approx.f32 %0, %1;" : "=f"(out) : "f"(x));
    return out;
}

__device__ __forceinline__ float dev_exp2f(float x) {
    float out;
    asm("ex2.approx.f32 %0, %1;" : "=f"(out) : "f"(x));
    return out;
}

__device__ __forceinline__ float dev_powf(float x, float p) {
    if (x <= 0.0f) return 0.0f;
    return dev_exp2f(p * dev_log2f(x));
}

__device__ __forceinline__ float dev_expf(float x) {
    return dev_exp2f(x * 1.4426950408889634f);
}

__device__ __forceinline__ float dev_sinf(float x) {
    float out;
    asm("sin.approx.f32 %0, %1;" : "=f"(out) : "f"(x));
    return out;
}

__device__ __forceinline__ float dev_cosf(float x) {
    float out;
    asm("cos.approx.f32 %0, %1;" : "=f"(out) : "f"(x));
    return out;
}

__device__ __forceinline__ float dev_rsqrtf(float x) {
    float out;
    asm("rsqrt.approx.f32 %0, %1;" : "=f"(out) : "f"(x));
    return out;
}

__device__ __forceinline__ float dev_fractf(float x) {
    return x - (float)dev_floor_i(x);
}

__device__ __forceinline__ float ign_noise(unsigned int x, unsigned int y) {
    return dev_fractf(52.9829189f * dev_fractf(0.06711056f * (float)x + 0.00583715f * (float)y));
}

// Sub-LSB TPDF noise strictly within (-0.495, +0.495) of 1/255:
// breaks 10-bit/FP16 gradient banding into smooth dither without perturbing exact integers k/255.0.
__device__ __forceinline__ float tpdf_sub_lsb(unsigned int x, unsigned int y) {
    float n0 = ign_noise(x, y);
    float n1 = ign_noise(x + 19u, y + 37u);
    return (n0 - n1) * 0.495f;
}

__device__ __forceinline__ float mitchell_1d(float x) {
    float ax = dev_fabs(x);
    if (ax < 1.0f) {
        return ((7.0f / 6.0f) * ax - 2.0f) * ax * ax + (8.0f / 9.0f);
    } else if (ax < 2.0f) {
        return (((-7.0f / 18.0f) * ax + 2.0f) * ax - (10.0f / 3.0f)) * ax + (16.0f / 9.0f);
    }
    return 0.0f;
}

__device__ __forceinline__ unsigned char float_to_u8(float v) {
    float scaled = dev_clamp01(v) * 255.0f + 0.5f;
    int iv = (int)scaled;
    if (iv < 0) iv = 0;
    if (iv > 255) iv = 255;
    return (unsigned char)iv;
}

__device__ __forceinline__ unsigned char float_to_u8_dither(float v, float d) {
    float scaled = dev_clamp01(v) * 255.0f + 0.5f + d;
    int iv = (int)scaled;
    if (iv < 0) iv = 0;
    if (iv > 255) iv = 255;
    return (unsigned char)iv;
}

__device__ __forceinline__ unsigned int pack_rgba8_u32(float r, float g, float b) {
    unsigned int ur = (unsigned int)float_to_u8(r);
    unsigned int ug = (unsigned int)float_to_u8(g);
    unsigned int ub = (unsigned int)float_to_u8(b);
    return ur | (ug << 8) | (ub << 16) | 0xff000000u;
}

__device__ __forceinline__ unsigned int pack_rgba8_u32_dither(float r, float g, float b, float d) {
    unsigned int ur = (unsigned int)float_to_u8_dither(r, d);
    unsigned int ug = (unsigned int)float_to_u8_dither(g, d);
    unsigned int ub = (unsigned int)float_to_u8_dither(b, d);
    return ur | (ug << 8) | (ub << 16) | 0xff000000u;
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
//   0 = Bt709Limited, 1 = Bt709Full, 2 = Bt601Limited, 3 = Bt601Full,
//   4 = Bt2020Limited, 5 = Bt2020Full, 6 = Bt2020PqLimited, 7 = Bt2020PqFull,
//   8 = Bt2020HlgLimited, 9 = Bt2020HlgFull
__device__ __forceinline__ float normalize_luma(float raw, int color_matrix, int is_p016) {
    int is_limited = ((color_matrix & 1) == 0);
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
    int is_limited = ((color_matrix & 1) == 0);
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

__device__ __forceinline__ float pq_eotf_nits(float v) {
    float c = dev_clamp01(v);
    if (c <= 0.0f) return 0.0f;
    const float inv_m2 = 32.0f / 2523.0f;
    const float inv_m1 = 16384.0f / 2610.0f;
    const float c1 = 3424.0f / 4096.0f;
    const float c2 = 2413.0f / 128.0f;
    const float c3 = 2392.0f / 128.0f;
    float vp = dev_powf(c, inv_m2);
    float num = dev_maxf(vp - c1, 0.0f);
    float den = dev_maxf(c2 - c3 * vp, 1e-6f);
    return dev_powf(num / den, inv_m1) * 10000.0f;
}

__device__ __forceinline__ float hlg_inv_oetf(float v) {
    float c = dev_clamp01(v);
    const float a = 0.17883277f;
    const float b = 0.28466892f;
    const float k = 0.55991073f;
    if (c <= 0.5f) {
        return (c * c) * (1.0f / 3.0f);
    }
    return (dev_expf((c - k) / a) + b) * (1.0f / 12.0f);
}

__device__ __forceinline__ float srgb_oetf(float linear) {
    float c = dev_clamp01(linear);
    if (c <= 0.0031308f) {
        return 12.92f * c;
    }
    return 1.055f * dev_powf(c, 1.0f / 2.4f) - 0.055f;
}

__device__ __forceinline__ float tonemap_hdr_luma(float x) {
    const float ks = 0.55f;
    if (x <= ks) {
        return dev_maxf(x, 0.0f);
    }
    return ks + (1.0f - ks) * ((x - ks) / (x - 0.10f));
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
    if (color_matrix == 2 || color_matrix == 3) {
        r = dev_clamp01(y + 1.402f * cr);
        g = dev_clamp01(y - 0.34413629f * cb - 0.71413629f * cr);
        b = dev_clamp01(y + 1.772f * cb);
        return;
    }
    if (color_matrix <= 1) {
        r = dev_clamp01(y + 1.5748f * cr);
        g = dev_clamp01(y - 0.18732427f * cb - 0.46812427f * cr);
        b = dev_clamp01(y + 1.8556f * cb);
        return;
    }

    float rp = dev_clamp01(y + 1.4746f * cr);
    float gp = dev_clamp01(y - 0.16455313f * cb - 0.57135313f * cr);
    float bp = dev_clamp01(y + 1.8814f * cb);

    float r20, g20, b20;
    if (color_matrix == 6 || color_matrix == 7) {
        r20 = pq_eotf_nits(rp) * (1.0f / 203.0f);
        g20 = pq_eotf_nits(gp) * (1.0f / 203.0f);
        b20 = pq_eotf_nits(bp) * (1.0f / 203.0f);
        float lum = 0.2627f * r20 + 0.6780f * g20 + 0.0593f * b20;
        if (lum > 1e-6f) {
            float scale = tonemap_hdr_luma(lum) / lum;
            r20 *= scale;
            g20 *= scale;
            b20 *= scale;
        }
    } else if (color_matrix == 8 || color_matrix == 9) {
        r20 = hlg_inv_oetf(rp);
        g20 = hlg_inv_oetf(gp);
        b20 = hlg_inv_oetf(bp);
        float ys = dev_maxf(0.2627f * r20 + 0.6780f * g20 + 0.0593f * b20, 1e-6f);
        float ootf = dev_powf(ys, 0.2f) * (1000.0f / 203.0f);
        r20 *= ootf;
        g20 *= ootf;
        b20 *= ootf;
        float lum = 0.2627f * r20 + 0.6780f * g20 + 0.0593f * b20;
        if (lum > 1e-6f) {
            float scale = tonemap_hdr_luma(lum) / lum;
            r20 *= scale;
            g20 *= scale;
            b20 *= scale;
        }
    } else {
        r20 = dev_powf(rp, 2.4f);
        g20 = dev_powf(gp, 2.4f);
        b20 = dev_powf(bp, 2.4f);
    }

    float r709 = 1.66049100f * r20 - 0.58764114f * g20 - 0.07284986f * b20;
    float g709 = -0.12455047f * r20 + 1.13289990f * g20 - 0.00834942f * b20;
    float b709 = -0.01815076f * r20 - 0.10057890f * g20 + 1.11872966f * b20;

    r = srgb_oetf(r709);
    g = srgb_oetf(g709);
    b = srgb_oetf(b709);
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
    if (((size_t)row & 1u) == 0u) {
        uchar2 p = ((const uchar2*)row)[x];
        u = (float)p.x;
        v = (float)p.y;
    } else {
        u = (float)row[x * 2];
        v = (float)row[x * 2 + 1];
    }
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
    const unsigned char* row_b = uv_plane + (size_t)y * uv_pitch;
    if (((size_t)row_b & 3u) == 0u) {
        ushort2 p = ((const ushort2*)row_b)[x];
        u = (float)p.x;
        v = (float)p.y;
    } else {
        const unsigned short* row = (const unsigned short*)row_b;
        u = (float)row[x * 2];
        v = (float)row[x * 2 + 1];
    }
}

__device__ __forceinline__ void sample_yuv_bilinear_raw(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    float lx,
    float ly,
    int is_p016,
    float& y_raw,
    float& u_raw,
    float& v_raw
) {
    int x0 = dev_floor_i(lx);
    int y0 = dev_floor_i(ly);
    float fx = lx - (float)x0;
    float fy = ly - (float)y0;
    float y00, y10, y01, y11;
    if (is_p016) {
        y00 = read_p016_y(y_plane, y_pitch, x0, y0, (int)src_w, (int)src_h);
        y10 = read_p016_y(y_plane, y_pitch, x0 + 1, y0, (int)src_w, (int)src_h);
        y01 = read_p016_y(y_plane, y_pitch, x0, y0 + 1, (int)src_w, (int)src_h);
        y11 = read_p016_y(y_plane, y_pitch, x0 + 1, y0 + 1, (int)src_w, (int)src_h);
    } else {
        y00 = read_nv12_y(y_plane, y_pitch, x0, y0, (int)src_w, (int)src_h);
        y10 = read_nv12_y(y_plane, y_pitch, x0 + 1, y0, (int)src_w, (int)src_h);
        y01 = read_nv12_y(y_plane, y_pitch, x0, y0 + 1, (int)src_w, (int)src_h);
        y11 = read_nv12_y(y_plane, y_pitch, x0 + 1, y0 + 1, (int)src_w, (int)src_h);
    }
    float y_top = y00 + (y10 - y00) * fx;
    float y_bot = y01 + (y11 - y01) * fx;
    y_raw = y_top + (y_bot - y_top) * fy;

    int uv_w = (int)((src_w + 1u) >> 1);
    int uv_h = (int)((src_h + 1u) >> 1);
    float ux = lx * 0.5f - 0.25f;
    float uy = ly * 0.5f - 0.25f;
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
    u_raw = u_top + (u_bot - u_top) * ufy;

    float v_top = v00 + (v10 - v00) * ufx;
    float v_bot = v01 + (v11 - v01) * ufx;
    v_raw = v_top + (v_bot - v_top) * ufy;
}

__device__ __forceinline__ void sample_yuv_rgb(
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
    int is_p016,
    float& r,
    float& g,
    float& b
) {
    float scale_x = (float)src_w / (float)content_w;
    float scale_y = (float)src_h / (float)content_h;

    if (scale_x > 1.05f || scale_y > 1.05f) {
        int taps_x = (int)(scale_x + 0.99f);
        int taps_y = (int)(scale_y + 0.99f);
        if (taps_x < 1) taps_x = 1;
        if (taps_y < 1) taps_y = 1;
        if (taps_x > 8) taps_x = 8;
        if (taps_y > 8) taps_y = 8;

        float x_start = (float)cx * scale_x;
        float y_start = (float)cy * scale_y;
        float step_x = scale_x / (float)taps_x;
        float step_y = scale_y / (float)taps_y;

        float sum_y = 0.0f;
        float sum_u = 0.0f;
        float sum_v = 0.0f;
        float inv_n = 1.0f / (float)(taps_x * taps_y);
        for (int ty = 0; ty < taps_y; ++ty) {
            float ly = y_start + ((float)ty + 0.5f) * step_y - 0.5f;
            for (int tx = 0; tx < taps_x; ++tx) {
                float lx = x_start + ((float)tx + 0.5f) * step_x - 0.5f;
                float yr, ur, vr;
                sample_yuv_bilinear_raw(
                    y_plane, uv_plane, y_pitch, uv_pitch,
                    src_w, src_h, lx, ly, is_p016, yr, ur, vr
                );
                sum_y += yr;
                sum_u += ur;
                sum_v += vr;
            }
        }
        float yn = normalize_luma(sum_y * inv_n, color_matrix, is_p016);
        float cb, cr;
        normalize_chroma(sum_u * inv_n, sum_v * inv_n, color_matrix, is_p016, cb, cr);
        yuv_to_rgb(yn, cb, cr, color_matrix, r, g, b);
        return;
    }

    float y_raw;
    if (content_w == src_w && content_h == src_h) {
        y_raw = is_p016
            ? read_p016_y(y_plane, y_pitch, (int)cx, (int)cy, (int)src_w, (int)src_h)
            : read_nv12_y(y_plane, y_pitch, (int)cx, (int)cy, (int)src_w, (int)src_h);
    } else {
        float sx = ((float)cx + 0.5f) * scale_x - 0.5f;
        float sy = ((float)cy + 0.5f) * scale_y - 0.5f;
        int x0 = dev_floor_i(sx);
        int y0 = dev_floor_i(sy);
        float fx = sx - (float)x0;
        float fy = sy - (float)y0;
        float y00, y10, y01, y11;
        if (is_p016) {
            y00 = read_p016_y(y_plane, y_pitch, x0, y0, (int)src_w, (int)src_h);
            y10 = read_p016_y(y_plane, y_pitch, x0 + 1, y0, (int)src_w, (int)src_h);
            y01 = read_p016_y(y_plane, y_pitch, x0, y0 + 1, (int)src_w, (int)src_h);
            y11 = read_p016_y(y_plane, y_pitch, x0 + 1, y0 + 1, (int)src_w, (int)src_h);
        } else {
            y00 = read_nv12_y(y_plane, y_pitch, x0, y0, (int)src_w, (int)src_h);
            y10 = read_nv12_y(y_plane, y_pitch, x0 + 1, y0, (int)src_w, (int)src_h);
            y01 = read_nv12_y(y_plane, y_pitch, x0, y0 + 1, (int)src_w, (int)src_h);
            y11 = read_nv12_y(y_plane, y_pitch, x0 + 1, y0 + 1, (int)src_w, (int)src_h);
        }
        float top = y00 + (y10 - y00) * fx;
        float bot = y01 + (y11 - y01) * fx;
        y_raw = top + (bot - top) * fy;
    }

    int uv_w = (int)((src_w + 1u) >> 1);
    int uv_h = (int)((src_h + 1u) >> 1);
    float ux = ((float)cx + 0.5f) * (0.5f * scale_x) - 0.5f;
    float uy = ((float)cy + 0.5f) * (0.5f * scale_y) - 0.5f;
    int ux0 = dev_floor_i(ux);
    int uy0 = dev_floor_i(uy);
    float ufx = ux - (float)ux0;
    float ufy = uy - (float)uy0;

    // Luma-guided 4:2:0 UV upsampling: when sharp luma edges separate adjacent chroma cosites,
    // snap bilinear UV fraction toward the matching luma side to curb color bleeding on outlines.
    if (content_w == src_w && content_h == src_h) {
        int yc_x = (int)cx;
        int yc_y = (int)cy;
        int x_opp = (yc_x & 1) == 0 ? (yc_x - 1) : (yc_x + 1);
        int y_opp = (yc_y & 1) == 0 ? (yc_y - 1) : (yc_y + 1);
        float y_ox = is_p016
            ? read_p016_y(y_plane, y_pitch, x_opp, yc_y, (int)src_w, (int)src_h)
            : read_nv12_y(y_plane, y_pitch, x_opp, yc_y, (int)src_w, (int)src_h);
        float y_oy = is_p016
            ? read_p016_y(y_plane, y_pitch, yc_x, y_opp, (int)src_w, (int)src_h)
            : read_nv12_y(y_plane, y_pitch, yc_x, y_opp, (int)src_w, (int)src_h);
        float inv_r = ((color_matrix & 1) == 0)
            ? (is_p016 ? (1.0f / 56064.0f) : (1.0f / 219.0f))
            : (is_p016 ? (1.0f / 65535.0f) : (1.0f / 255.0f));
        float dx_l = (y_raw - y_ox) * inv_r;
        float dy_l = (y_raw - y_oy) * inv_r;
        float ex = dev_expf(-dx_l * dx_l * 24.0f);
        float ey = dev_expf(-dy_l * dy_l * 24.0f);
        if ((yc_x & 1) == 0) {
            ufx = 1.0f - (1.0f - ufx) * ex;
        } else {
            ufx *= ex;
        }
        if ((yc_y & 1) == 0) {
            ufy = 1.0f - (1.0f - ufy) * ey;
        } else {
            ufy *= ey;
        }
    }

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

    float yn = normalize_luma(y_raw, color_matrix, is_p016);
    float cb, cr;
    normalize_chroma(u_raw, v_raw, color_matrix, is_p016, cb, cr);
    yuv_to_rgb(yn, cb, cr, color_matrix, r, g, b);
}

// Fast horizontal pair (2k, 2k+1) 1:1 YUV->RGB converter sharing UV loads across adjacent pixels
// with luma-guided 4:2:0 directional edge gating to avoid chroma bleeding on sharp outlines.
__device__ __forceinline__ void sample_yuv_1to1_pair_rgb(
    const unsigned char* y_plane,
    const unsigned char* uv_plane,
    unsigned int y_pitch,
    unsigned int uv_pitch,
    unsigned int src_w,
    unsigned int src_h,
    unsigned int dx0,
    unsigned int dy,
    int color_matrix,
    int is_p016,
    float& r0, float& g0, float& b0,
    float& r1, float& g1, float& b1
) {
    float y0_raw, y1_raw, y_l_raw, y_r_raw, y0_v_raw, y1_v_raw;
    unsigned int dy_adj = (dy & 1u) ? ((dy + 1u < src_h) ? (dy + 1u) : dy)
                                    : (dy > 0u ? (dy - 1u) : 0u);
    int r_idx = (dx0 + 2u < src_w) ? (int)(dx0 + 2u) : (int)(src_w - 1u);
    if (is_p016) {
        const unsigned char* y_row_b = y_plane + (size_t)dy * y_pitch;
        const unsigned short* y_row = (const unsigned short*)y_row_b;
        if (((size_t)y_row_b & 3u) == 0u) {
            ushort2 y2 = ((const ushort2*)y_row_b)[dx0 >> 1];
            y0_raw = (float)y2.x;
            y1_raw = (float)y2.y;
        } else {
            y0_raw = (float)y_row[dx0];
            y1_raw = (float)y_row[dx0 + 1u];
        }
        y_l_raw = (float)y_row[dx0 > 0u ? (dx0 - 1u) : 0u];
        y_r_raw = (float)y_row[r_idx];
        const unsigned char* y_adj_b = y_plane + (size_t)dy_adj * y_pitch;
        if (((size_t)y_adj_b & 3u) == 0u) {
            ushort2 ya = ((const ushort2*)y_adj_b)[dx0 >> 1];
            y0_v_raw = (float)ya.x;
            y1_v_raw = (float)ya.y;
        } else {
            const unsigned short* y_adj = (const unsigned short*)y_adj_b;
            y0_v_raw = (float)y_adj[dx0];
            y1_v_raw = (float)y_adj[dx0 + 1u];
        }
    } else {
        const unsigned char* y_row = y_plane + (size_t)dy * y_pitch;
        if (((size_t)y_row & 1u) == 0u) {
            uchar2 y2 = ((const uchar2*)y_row)[dx0 >> 1];
            y0_raw = (float)y2.x;
            y1_raw = (float)y2.y;
        } else {
            y0_raw = (float)y_row[dx0];
            y1_raw = (float)y_row[dx0 + 1u];
        }
        y_l_raw = (float)y_row[dx0 > 0u ? (dx0 - 1u) : 0u];
        y_r_raw = (float)y_row[r_idx];
        const unsigned char* y_adj = y_plane + (size_t)dy_adj * y_pitch;
        if (((size_t)y_adj & 1u) == 0u) {
            uchar2 ya = ((const uchar2*)y_adj)[dx0 >> 1];
            y0_v_raw = (float)ya.x;
            y1_v_raw = (float)ya.y;
        } else {
            y0_v_raw = (float)y_adj[dx0];
            y1_v_raw = (float)y_adj[dx0 + 1u];
        }
    }

    int k = (int)(dx0 >> 1);
    int uv_w = (int)((src_w + 1u) >> 1);
    int uv_h = (int)((src_h + 1u) >> 1);
    float uy = (float)dy * 0.5f - 0.25f;
    int uy0 = dev_floor_i(uy);
    float ufy = uy - (float)uy0;

    float ut_l, vt_l, ut_c, vt_c, ut_r, vt_r;
    float ub_l, vb_l, ub_c, vb_c, ub_r, vb_r;
    if (is_p016) {
        read_p016_uv(uv_plane, uv_pitch, k - 1, uy0, uv_w, uv_h, ut_l, vt_l);
        read_p016_uv(uv_plane, uv_pitch, k, uy0, uv_w, uv_h, ut_c, vt_c);
        read_p016_uv(uv_plane, uv_pitch, k + 1, uy0, uv_w, uv_h, ut_r, vt_r);
        read_p016_uv(uv_plane, uv_pitch, k - 1, uy0 + 1, uv_w, uv_h, ub_l, vb_l);
        read_p016_uv(uv_plane, uv_pitch, k, uy0 + 1, uv_w, uv_h, ub_c, vb_c);
        read_p016_uv(uv_plane, uv_pitch, k + 1, uy0 + 1, uv_w, uv_h, ub_r, vb_r);
    } else {
        read_nv12_uv(uv_plane, uv_pitch, k - 1, uy0, uv_w, uv_h, ut_l, vt_l);
        read_nv12_uv(uv_plane, uv_pitch, k, uy0, uv_w, uv_h, ut_c, vt_c);
        read_nv12_uv(uv_plane, uv_pitch, k + 1, uy0, uv_w, uv_h, ut_r, vt_r);
        read_nv12_uv(uv_plane, uv_pitch, k - 1, uy0 + 1, uv_w, uv_h, ub_l, vb_l);
        read_nv12_uv(uv_plane, uv_pitch, k, uy0 + 1, uv_w, uv_h, ub_c, vb_c);
        read_nv12_uv(uv_plane, uv_pitch, k + 1, uy0 + 1, uv_w, uv_h, ub_r, vb_r);
    }

    float inv_r = ((color_matrix & 1) == 0)
        ? (is_p016 ? (1.0f / 56064.0f) : (1.0f / 219.0f))
        : (is_p016 ? (1.0f / 65535.0f) : (1.0f / 255.0f));
    // Opposite gradients in adjacent pixels cancel if averaged before gating.
    // Keep their vertical chroma weights independent on diagonal outlines.
    float dy0 = (y0_raw - y0_v_raw) * inv_r;
    float dy1 = (y1_raw - y1_v_raw) * inv_r;
    float ey0 = dev_expf(-dy0 * dy0 * 24.0f);
    float ey1 = dev_expf(-dy1 * dy1 * 24.0f);
    float fy0 = (dy & 1u) ? ufy * ey0 : 1.0f - (1.0f - ufy) * ey0;
    float fy1 = (dy & 1u) ? ufy * ey1 : 1.0f - (1.0f - ufy) * ey1;

    float uc_l = ut_l + (ub_l - ut_l) * fy0;
    float uc_c0 = ut_c + (ub_c - ut_c) * fy0;
    float uc_c1 = ut_c + (ub_c - ut_c) * fy1;
    float uc_r = ut_r + (ub_r - ut_r) * fy1;
    float vc_l = vt_l + (vb_l - vt_l) * fy0;
    float vc_c0 = vt_c + (vb_c - vt_c) * fy0;
    float vc_c1 = vt_c + (vb_c - vt_c) * fy1;
    float vc_r = vt_r + (vb_r - vt_r) * fy1;

    float dl0 = (y0_raw - y_l_raw) * inv_r;
    float dl1 = (y_r_raw - y1_raw) * inv_r;
    float w_l = 0.25f * dev_expf(-dl0 * dl0 * 24.0f);
    float w_r = 0.25f * dev_expf(-dl1 * dl1 * 24.0f);

    float u0_raw = uc_l * w_l + uc_c0 * (1.0f - w_l);
    float v0_raw = vc_l * w_l + vc_c0 * (1.0f - w_l);
    float u1_raw = uc_c1 * (1.0f - w_r) + uc_r * w_r;
    float v1_raw = vc_c1 * (1.0f - w_r) + vc_r * w_r;

    float cb0, cr0, cb1, cr1;
    normalize_chroma(u0_raw, v0_raw, color_matrix, is_p016, cb0, cr0);
    normalize_chroma(u1_raw, v1_raw, color_matrix, is_p016, cb1, cr1);
    yuv_to_rgb(normalize_luma(y0_raw, color_matrix, is_p016), cb0, cr0, color_matrix, r0, g0, b0);
    yuv_to_rgb(normalize_luma(y1_raw, color_matrix, is_p016), cb1, cr1, color_matrix, r1, g1, b1);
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

__device__ __forceinline__ void write_rgba8_pixel_dithered(
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int dx,
    unsigned int dy,
    float r,
    float g,
    float b
) {
    float d = tpdf_sub_lsb(dx, dy);
    uchar4 px;
    px.x = float_to_u8_dither(r, d);
    px.y = float_to_u8_dither(g, d);
    px.z = float_to_u8_dither(b, d);
    px.w = 255;
    ((uchar4*)(dst_rgba + (size_t)dy * dst_pitch))[dx] = px;
}

__device__ __forceinline__ void write_rgba8_pair(
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int dx0,
    unsigned int dy,
    float r0, float g0, float b0,
    float r1, float g1, float b1
) {
    unsigned char* row = dst_rgba + (size_t)dy * dst_pitch;
    if (((size_t)(row + (size_t)dx0 * 4u) & 7u) == 0u) {
        uint2 p;
        p.x = pack_rgba8_u32(r0, g0, b0);
        p.y = pack_rgba8_u32(r1, g1, b1);
        ((uint2*)row)[dx0 >> 1] = p;
    } else {
        write_rgba8_pixel(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0);
        write_rgba8_pixel(dst_rgba, dst_pitch, dx0 + 1u, dy, r1, g1, b1);
    }
}

__device__ __forceinline__ void write_rgba8_pair_dithered(
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int dx0,
    unsigned int dy,
    float r0, float g0, float b0,
    float r1, float g1, float b1
) {
    float d0 = tpdf_sub_lsb(dx0, dy);
    float d1 = tpdf_sub_lsb(dx0 + 1u, dy);
    unsigned char* row = dst_rgba + (size_t)dy * dst_pitch;
    if (((size_t)(row + (size_t)dx0 * 4u) & 7u) == 0u) {
        uint2 p;
        p.x = pack_rgba8_u32_dither(r0, g0, b0, d0);
        p.y = pack_rgba8_u32_dither(r1, g1, b1, d1);
        ((uint2*)row)[dx0 >> 1] = p;
    } else {
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0);
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx0 + 1u, dy, r1, g1, b1);
    }
}

__device__ __forceinline__ void yuv_to_nchw_f32_pair(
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
    int bgr_order,
    int is_p016
) {
    unsigned int dx0 = (blockIdx.x * blockDim.x + threadIdx.x) * 2u;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx0 >= dst_w || dy >= dst_h) return;

    unsigned int dx1 = dx0 + 1u;
    bool has_pair = dx1 < dst_w;
    size_t plane_stride = (size_t)dst_w * dst_h;
    size_t idx0 = (size_t)dy * dst_w + dx0;

    float r0, g0, b0, r1 = 0.0f, g1 = 0.0f, b1 = 0.0f;
    if (has_pair && src_w == content_w && src_h == content_h && dx1 < content_w && dy < content_h) {
        sample_yuv_1to1_pair_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
            dx0, dy, color_matrix, is_p016,
            r0, g0, b0, r1, g1, b1
        );
    } else {
        unsigned int cx0 = dx0 < content_w ? dx0 : (content_w - 1u);
        unsigned int cy = dy < content_h ? dy : (content_h - 1u);
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
            cx0, cy, content_w, content_h, color_matrix, is_p016,
            r0, g0, b0
        );
        if (has_pair) {
            unsigned int cx1 = dx1 < content_w ? dx1 : (content_w - 1u);
            sample_yuv_rgb(
                y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
                cx1, cy, content_w, content_h, color_matrix, is_p016,
                r1, g1, b1
            );
        }
    }

    float o0_0 = bgr_order ? b0 : r0;
    float o2_0 = bgr_order ? r0 : b0;
    if (has_pair) {
        float o0_1 = bgr_order ? b1 : r1;
        float o2_1 = bgr_order ? r1 : b1;
        if (((size_t)(dst_nchw + idx0) & 7u) == 0u && (plane_stride & 1u) == 0u) {
            ((float2*)(dst_nchw + idx0))[0] = make_float2(o0_0, o0_1);
            ((float2*)(dst_nchw + plane_stride + idx0))[0] = make_float2(g0, g1);
            ((float2*)(dst_nchw + 2 * plane_stride + idx0))[0] = make_float2(o2_0, o2_1);
        } else {
            dst_nchw[idx0] = o0_0;
            dst_nchw[idx0 + 1] = o0_1;
            dst_nchw[plane_stride + idx0] = g0;
            dst_nchw[plane_stride + idx0 + 1] = g1;
            dst_nchw[2 * plane_stride + idx0] = o2_0;
            dst_nchw[2 * plane_stride + idx0 + 1] = o2_1;
        }
    } else {
        dst_nchw[idx0] = o0_0;
        dst_nchw[plane_stride + idx0] = g0;
        dst_nchw[2 * plane_stride + idx0] = o2_0;
    }
}

__device__ __forceinline__ void yuv_to_nchw_f16_pair(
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
    int bgr_order,
    int is_p016
) {
    unsigned int dx0 = (blockIdx.x * blockDim.x + threadIdx.x) * 2u;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx0 >= dst_w || dy >= dst_h) return;

    unsigned int dx1 = dx0 + 1u;
    bool has_pair = dx1 < dst_w;
    size_t plane_stride = (size_t)dst_w * dst_h;
    size_t idx0 = (size_t)dy * dst_w + dx0;

    float r0, g0, b0, r1 = 0.0f, g1 = 0.0f, b1 = 0.0f;
    if (has_pair && src_w == content_w && src_h == content_h && dx1 < content_w && dy < content_h) {
        sample_yuv_1to1_pair_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
            dx0, dy, color_matrix, is_p016,
            r0, g0, b0, r1, g1, b1
        );
    } else {
        unsigned int cx0 = dx0 < content_w ? dx0 : (content_w - 1u);
        unsigned int cy = dy < content_h ? dy : (content_h - 1u);
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
            cx0, cy, content_w, content_h, color_matrix, is_p016,
            r0, g0, b0
        );
        if (has_pair) {
            unsigned int cx1 = dx1 < content_w ? dx1 : (content_w - 1u);
            sample_yuv_rgb(
                y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
                cx1, cy, content_w, content_h, color_matrix, is_p016,
                r1, g1, b1
            );
        }
    }

    float o0_0 = bgr_order ? b0 : r0;
    float o2_0 = bgr_order ? r0 : b0;
    if (has_pair) {
        float o0_1 = bgr_order ? b1 : r1;
        float o2_1 = bgr_order ? r1 : b1;
        if (((size_t)(dst_nchw + idx0) & 3u) == 0u && (plane_stride & 1u) == 0u) {
            ((unsigned int*)(dst_nchw + idx0))[0] = pack_f16x2(o0_0, o0_1);
            ((unsigned int*)(dst_nchw + plane_stride + idx0))[0] = pack_f16x2(g0, g1);
            ((unsigned int*)(dst_nchw + 2 * plane_stride + idx0))[0] = pack_f16x2(o2_0, o2_1);
        } else {
            dst_nchw[idx0] = f32_to_f16(o0_0);
            dst_nchw[idx0 + 1] = f32_to_f16(o0_1);
            dst_nchw[plane_stride + idx0] = f32_to_f16(g0);
            dst_nchw[plane_stride + idx0 + 1] = f32_to_f16(g1);
            dst_nchw[2 * plane_stride + idx0] = f32_to_f16(o2_0);
            dst_nchw[2 * plane_stride + idx0 + 1] = f32_to_f16(o2_1);
        }
    } else {
        dst_nchw[idx0] = f32_to_f16(o0_0);
        dst_nchw[plane_stride + idx0] = f32_to_f16(g0);
        dst_nchw[2 * plane_stride + idx0] = f32_to_f16(o2_0);
    }
}

extern "C" __global__ void nv12_to_nchw_f32(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    float* dst_nchw, unsigned int dst_w, unsigned int dst_h,
    unsigned int content_w, unsigned int content_h,
    int color_matrix, int bgr_order
) {
    yuv_to_nchw_f32_pair(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dst_nchw, dst_w, dst_h, content_w, content_h, color_matrix, bgr_order, 0
    );
}

extern "C" __global__ void nv12_to_nchw_f16(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    unsigned short* dst_nchw, unsigned int dst_w, unsigned int dst_h,
    unsigned int content_w, unsigned int content_h,
    int color_matrix, int bgr_order
) {
    yuv_to_nchw_f16_pair(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dst_nchw, dst_w, dst_h, content_w, content_h, color_matrix, bgr_order, 0
    );
}

extern "C" __global__ void p016_to_nchw_f32(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    float* dst_nchw, unsigned int dst_w, unsigned int dst_h,
    unsigned int content_w, unsigned int content_h,
    int color_matrix, int bgr_order
) {
    yuv_to_nchw_f32_pair(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dst_nchw, dst_w, dst_h, content_w, content_h, color_matrix, bgr_order, 1
    );
}

extern "C" __global__ void p016_to_nchw_f16(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    unsigned short* dst_nchw, unsigned int dst_w, unsigned int dst_h,
    unsigned int content_w, unsigned int content_h,
    int color_matrix, int bgr_order
) {
    yuv_to_nchw_f16_pair(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dst_nchw, dst_w, dst_h, content_w, content_h, color_matrix, bgr_order, 1
    );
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
    unsigned int dx0 = (blockIdx.x * blockDim.x + threadIdx.x) * 4u;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx0 >= out_w || dy >= out_h) return;

    size_t plane_stride = (size_t)src_w * src_h;
    size_t idx = (size_t)dy * src_w + dx0;
    unsigned char* dst_row = dst_rgba + (size_t)dy * dst_pitch;

    if (dx0 + 3u < out_w
        && (((size_t)(src_nchw + idx)) & 15u) == 0u
        && (plane_stride & 3u) == 0u
        && (((size_t)(dst_row + (size_t)dx0 * 4u)) & 15u) == 0u) {
        float4 v0 = ((const float4*)(src_nchw + idx))[0];
        float4 v1 = ((const float4*)(src_nchw + plane_stride + idx))[0];
        float4 v2 = ((const float4*)(src_nchw + 2 * plane_stride + idx))[0];
        float4 r4 = bgr_order ? v2 : v0;
        float4 b4 = bgr_order ? v0 : v2;
        uint4 out4;
        out4.x = pack_rgba8_u32_dither(r4.x, v1.x, b4.x, tpdf_sub_lsb(dx0, dy));
        out4.y = pack_rgba8_u32_dither(r4.y, v1.y, b4.y, tpdf_sub_lsb(dx0 + 1u, dy));
        out4.z = pack_rgba8_u32_dither(r4.z, v1.z, b4.z, tpdf_sub_lsb(dx0 + 2u, dy));
        out4.w = pack_rgba8_u32_dither(r4.w, v1.w, b4.w, tpdf_sub_lsb(dx0 + 3u, dy));
        ((uint4*)dst_row)[dx0 >> 2] = out4;
        return;
    }

    for (unsigned int k = 0; k < 4u && (dx0 + k) < out_w; ++k) {
        float c0 = src_nchw[idx + k];
        float c1 = src_nchw[plane_stride + idx + k];
        float c2 = src_nchw[2 * plane_stride + idx + k];
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx0 + k, dy, bgr_order ? c2 : c0, c1, bgr_order ? c0 : c2);
    }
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
    unsigned int dx0 = (blockIdx.x * blockDim.x + threadIdx.x) * 4u;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx0 >= out_w || dy >= out_h) return;

    size_t plane_stride = (size_t)src_w * src_h;
    size_t idx = (size_t)dy * src_w + dx0;
    unsigned char* dst_row = dst_rgba + (size_t)dy * dst_pitch;

    if (dx0 + 3u < out_w
        && (((size_t)(src_nchw + idx)) & 7u) == 0u
        && (plane_stride & 3u) == 0u
        && (((size_t)(dst_row + (size_t)dx0 * 4u)) & 15u) == 0u) {
        ushort4 h0 = ((const ushort4*)(src_nchw + idx))[0];
        ushort4 h1 = ((const ushort4*)(src_nchw + plane_stride + idx))[0];
        ushort4 h2 = ((const ushort4*)(src_nchw + 2 * plane_stride + idx))[0];
        float4 v0 = f16x4_to_float4(h0);
        float4 v1 = f16x4_to_float4(h1);
        float4 v2 = f16x4_to_float4(h2);
        float4 r4 = bgr_order ? v2 : v0;
        float4 b4 = bgr_order ? v0 : v2;
        uint4 out4;
        out4.x = pack_rgba8_u32_dither(r4.x, v1.x, b4.x, tpdf_sub_lsb(dx0, dy));
        out4.y = pack_rgba8_u32_dither(r4.y, v1.y, b4.y, tpdf_sub_lsb(dx0 + 1u, dy));
        out4.z = pack_rgba8_u32_dither(r4.z, v1.z, b4.z, tpdf_sub_lsb(dx0 + 2u, dy));
        out4.w = pack_rgba8_u32_dither(r4.w, v1.w, b4.w, tpdf_sub_lsb(dx0 + 3u, dy));
        ((uint4*)dst_row)[dx0 >> 2] = out4;
        return;
    }

    for (unsigned int k = 0; k < 4u && (dx0 + k) < out_w; ++k) {
        float c0 = f16_to_f32(src_nchw[idx + k]);
        float c1 = f16_to_f32(src_nchw[plane_stride + idx + k]);
        float c2 = f16_to_f32(src_nchw[2 * plane_stride + idx + k]);
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx0 + k, dy, bgr_order ? c2 : c0, c1, bgr_order ? c0 : c2);
    }
}

__device__ __forceinline__ void yuv_to_rgba8_pair(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h,
    int color_matrix, int is_p016
) {
    unsigned int dx0 = (blockIdx.x * blockDim.x + threadIdx.x) * 2u;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx0 >= out_w || dy >= out_h) return;

    unsigned int dx1 = dx0 + 1u;
    bool has_pair = dx1 < out_w;
    if (has_pair && src_w == out_w && src_h == out_h) {
        float r0, g0, b0, r1, g1, b1;
        sample_yuv_1to1_pair_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
            dx0, dy, color_matrix, is_p016,
            r0, g0, b0, r1, g1, b1
        );
        if (is_p016) {
            write_rgba8_pair_dithered(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0, r1, g1, b1);
        } else {
            write_rgba8_pair(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0, r1, g1, b1);
        }
        return;
    }

    float r0, g0, b0;
    sample_yuv_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dx0, dy, out_w, out_h, color_matrix, is_p016, r0, g0, b0
    );
    if (has_pair) {
        float r1, g1, b1;
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
            dx1, dy, out_w, out_h, color_matrix, is_p016, r1, g1, b1
        );
        if (is_p016) {
            write_rgba8_pair_dithered(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0, r1, g1, b1);
        } else {
            write_rgba8_pair(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0, r1, g1, b1);
        }
    } else {
        if (is_p016) {
            write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0);
        } else {
            write_rgba8_pixel(dst_rgba, dst_pitch, dx0, dy, r0, g0, b0);
        }
    }
}

extern "C" __global__ void nv12_to_rgba8(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h, int color_matrix
) {
    yuv_to_rgba8_pair(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dst_rgba, dst_pitch, out_w, out_h, color_matrix, 0
    );
}

extern "C" __global__ void p016_to_rgba8(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h, int color_matrix
) {
    yuv_to_rgba8_pair(
        y_plane, uv_plane, y_pitch, uv_pitch, src_w, src_h,
        dst_rgba, dst_pitch, out_w, out_h, color_matrix, 1
    );
}

extern "C" __global__ void compare_split_nchw_f32_rgba8(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    int is_p016, int color_matrix,
    const float* enhanced_nchw, unsigned int tensor_w, unsigned int tensor_h, int bgr_order,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h, unsigned int split_x
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float r, g, b;
    if (dx >= split_x) {
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch,
            src_w, src_h, dx, dy, out_w, out_h, color_matrix, is_p016,
            r, g, b
        );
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
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    int is_p016, int color_matrix,
    const unsigned short* enhanced_nchw, unsigned int tensor_w, unsigned int tensor_h, int bgr_order,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h, unsigned int split_x
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float r, g, b;
    if (dx >= split_x) {
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch,
            src_w, src_h, dx, dy, out_w, out_h, color_matrix, is_p016,
            r, g, b
        );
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

extern "C" __global__ void compare_split_rgba8(
    const unsigned char* orig_rgba,
    unsigned char* dst_rgba,
    unsigned int pitch_bytes,
    unsigned int out_w,
    unsigned int out_h,
    unsigned int split_x
) {
    unsigned int dx0 = (blockIdx.x * blockDim.x + threadIdx.x) * 4u;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx0 >= out_w || dy >= out_h) return;

    unsigned int* dst_row = (unsigned int*)(dst_rgba + (size_t)dy * pitch_bytes);
    const unsigned int* orig_row = (const unsigned int*)(orig_rgba + (size_t)dy * pitch_bytes);

    if (dx0 + 3u < out_w && dx0 >= split_x && orig_rgba != dst_rgba
        && (((size_t)(dst_row + dx0)) & 15u) == 0u
        && (((size_t)(orig_row + dx0)) & 15u) == 0u) {
        ((uint4*)(dst_row + dx0))[0] = ((const uint4*)(orig_row + dx0))[0];
        return;
    }

    for (unsigned int k = 0; k < 4u && (dx0 + k) < out_w; ++k) {
        unsigned int dx = dx0 + k;
        if (dx >= split_x && orig_rgba != dst_rgba) {
            dst_row[dx] = orig_row[dx];
        }
    }
}

extern "C" __global__ void compare_overlay_decoded_to_rgba8(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    int is_p016, int color_matrix,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h, unsigned int split_x
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    if (dx < split_x) return;

    float r, g, b;
    sample_yuv_rgb(
        y_plane, uv_plane, y_pitch, uv_pitch,
        src_w, src_h, dx, dy, out_w, out_h, color_matrix, is_p016,
        r, g, b
    );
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

extern "C" __global__ void cuda_anime_sharpen_2x_rgba8(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    int is_p016, int color_matrix,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h,
    float sharpen_strength, float line_darken
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float scale_x = (float)src_w / (float)out_w;
    float scale_y = (float)src_h / (float)out_h;
    if (scale_x > 1.05f || scale_y > 1.05f) {
        float r, g, b;
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch,
            src_w, src_h, dx, dy, out_w, out_h, color_matrix, is_p016,
            r, g, b
        );
        write_rgba8_pixel(dst_rgba, dst_pitch, dx, dy, r, g, b);
        return;
    }

    float sx = ((float)dx + 0.5f) * scale_x - 0.5f;
    float sy = ((float)dy + 0.5f) * scale_y - 0.5f;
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

    float lmin = dev_minf(dev_minf(p[1][1], p[1][2]), dev_minf(p[2][1], p[2][2]));
    float lmax = dev_maxf(dev_maxf(p[1][1], p[1][2]), dev_maxf(p[2][1], p[2][2]));
    y_bicubic = dev_clamp(y_bicubic, lmin - 0.02f, lmax + 0.02f);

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
    float ux = ((float)dx + 0.5f) * (0.5f * scale_x) - 0.5f;
    float uy = ((float)dy + 0.5f) * (0.5f * scale_y) - 0.5f;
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

__device__ __forceinline__ unsigned int quantize_diff_u8(float va, float vb) {
    float diff = dev_fabs(va - vb) * 255.0f + 0.5f;
    return !(diff >= 0.0f) ? 255u : (unsigned int)(diff > 255.0f ? 255.0f : diff);
}

// Compare at decoder resolution, before RIFE loses thin strokes. Store the
// new sample and its temporal confidence together; never retain NVDEC pointers.
extern "C" __global__ void fi_native_history(
    const unsigned char* y_plane, const unsigned char* uv_plane, unsigned pitch,
    unsigned width, unsigned height, int p016, uchar4* history, int valid
) {
    unsigned x = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned y = blockIdx.y * blockDim.y + threadIdx.y;
    if (x >= width || y >= height) return;
    unsigned i = y * width + x;
    const unsigned char* row = y_plane + (size_t)y * pitch;
    const unsigned char* uv = uv_plane + (size_t)(y >> 1) * pitch;
    int shift = p016 ? 1 : 0;
    // NV12 and MSB-aligned P016/P010 use the same eight most significant bits.
    unsigned uv_x = ((x & ~1u) << shift) + shift;
    uchar4 c = make_uchar4(row[(x << shift) + shift], uv[uv_x], uv[uv_x + (1 << shift)], 0);
    if (valid) {
        uchar4 p = history[i];
        float luma = dev_fabs((float)c.x - p.x);
        float chroma = dev_maxf(dev_fabs((float)c.y - p.y), dev_fabs((float)c.z - p.z));
        // Allow small codec quantization jitter on static overlays while rejecting slowly drifting edges.
        c.w = float_to_u8(dev_clamp01((9.0f - luma) / 6.0f) *
                          dev_clamp01((24.0f - chroma) / 16.0f));
    }
    history[i] = c;
}

// Both sides of a static crisp edge must be stationary and locally cohesive.
// Continuous radii 1..4 prevent skipping across thin moving boundaries, and 3x3 cohesion
// rejects isolated coincidental luma matches inside moving limbs/hair.
extern "C" __global__ void fi_detail_mask(
    const uchar4* history, unsigned char* mask, unsigned width, unsigned height, int occ_fix
) {
    int x = blockIdx.x * blockDim.x + threadIdx.x;
    int y = blockIdx.y * blockDim.y + threadIdx.y;
    if (x >= width || y >= height) return;
    int i = y * width + x;
    uchar4 c = history[i];
    if (c.w < 32) { mask[i] = 0; return; }

    int xm1 = dev_clamp_i(x - 1, 0, width - 1);
    int xp1 = dev_clamp_i(x + 1, 0, width - 1);
    int ym1 = dev_clamp_i(y - 1, 0, height - 1);
    int yp1 = dev_clamp_i(y + 1, 0, height - 1);
    unsigned char w_nw = history[ym1 * width + xm1].w;
    unsigned char w_n  = history[ym1 * width + x].w;
    unsigned char w_ne = history[ym1 * width + xp1].w;
    unsigned char w_w  = history[y * width + xm1].w;
    unsigned char w_e  = history[y * width + xp1].w;
    unsigned char w_sw = history[yp1 * width + xm1].w;
    unsigned char w_s  = history[yp1 * width + x].w;
    unsigned char w_se = history[yp1 * width + xp1].w;
    int stable_n =
        (w_nw >= 128) + (w_n >= 128) + (w_ne >= 128) +
        (w_w >= 128) + (w_e >= 128) +
        (w_sw >= 128) + (w_s >= 128) + (w_se >= 128);
    // Reject isolated 1px coincidences inside moving objects while preserving 2px subtitle stroke tips.
    if (stable_n < 2) { mask[i] = 0; return; }

    if (occ_fix) {
        // Reject tiny 2-6px coincidental line-crossing islands on moving gloves/hair while keeping
        // static subtitle glyphs and static background architecture (which have >= 8 stable pixels in 5x5).
        int stable_5 = stable_n;
        int xm2 = dev_clamp_i(x - 2, 0, width - 1);
        int xp2 = dev_clamp_i(x + 2, 0, width - 1);
        int ym2 = dev_clamp_i(y - 2, 0, height - 1);
        int yp2 = dev_clamp_i(y + 2, 0, height - 1);
        stable_5 += (history[ym2 * width + xm2].w >= 128)
                  + (history[ym2 * width + xm1].w >= 128)
                  + (history[ym2 * width + x].w   >= 128)
                  + (history[ym2 * width + xp1].w >= 128)
                  + (history[ym2 * width + xp2].w >= 128)
                  + (history[yp2 * width + xm2].w >= 128)
                  + (history[yp2 * width + xm1].w >= 128)
                  + (history[yp2 * width + x].w   >= 128)
                  + (history[yp2 * width + xp1].w >= 128)
                  + (history[yp2 * width + xp2].w >= 128)
                  + (history[ym1 * width + xm2].w >= 128)
                  + (history[y   * width + xm2].w >= 128)
                  + (history[yp1 * width + xm2].w >= 128)
                  + (history[ym1 * width + xp2].w >= 128)
                  + (history[y   * width + xp2].w >= 128)
                  + (history[yp1 * width + xp2].w >= 128);
        if (stable_5 < 5) { mask[i] = 0; return; }
    }

    float edge = 0.0f;
    float support[4] = {255.f, 255.f, 255.f, 255.f};
    #pragma unroll
    for (int r = 1; r <= 4; ++r) {
        uchar4 taps[] = {
            history[y * width + dev_clamp_i(x - r, 0, width - 1)],
            history[y * width + dev_clamp_i(x + r, 0, width - 1)],
            history[dev_clamp_i(y - r, 0, height - 1) * width + x],
            history[dev_clamp_i(y + r, 0, height - 1) * width + x]
        };
        #pragma unroll
        for (int k = 0; k < 4; ++k) {
            float contrast = dev_fabs((float)c.x - taps[k].x);
            float strength = dev_clamp01((contrast - 22.0f) / 40.0f);
            support[k] = dev_minf(support[k], (float)taps[k].w);
            edge = dev_maxf(edge, strength * support[k]);
        }
    }
    mask[i] = (unsigned char)(dev_minf(edge, (float)c.w) + 0.5f);
}

extern "C" __global__ void fi_restore_details(
    const unsigned char* mask, unsigned width, unsigned height,
    const uchar4* reference, uchar4* frame, unsigned out_w, unsigned out_h, unsigned enhanced_w,
    int occ_fix
) {
    unsigned x = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned y = blockIdx.y * blockDim.y + threadIdx.y;
    if (x >= enhanced_w || y >= out_h) return;
    float sx = dev_clamp((x + 0.5f) * width / out_w - 0.5f, 0.0f, (float)(width - 1));
    float sy = dev_clamp((y + 0.5f) * height / out_h - 0.5f, 0.0f, (float)(height - 1));
    unsigned ix = (unsigned)sx, iy = (unsigned)sy;
    unsigned confidence = mask[iy * width + ix];
    if (out_w > width || out_h > height) {
        // Interpolate confidence at pixel centers. Nearest-neighbour expansion
        // made a hard rectangular staircase along partially moving outlines.
        unsigned x1 = ix + (ix + 1 < width), y1 = iy + (iy + 1 < height);
        float a0 = confidence, a1 = mask[y1 * width + ix];
        float top = a0 + (mask[iy * width + x1] - a0) * (sx - ix);
        float bot = a1 + (mask[y1 * width + x1] - a1) * (sx - ix);
        // Keep the interior of a verified glyph opaque even where its outer
        // antialias pixels touch moving scenery. Feather only the boundary.
        float mix = dev_clamp01((top + (bot - top) * (sy - iy) - 55.0f) / 100.0f);
        confidence = float_to_u8(mix * mix * (3.0f - 2.0f * mix));
    }
    if (!confidence) return;
    unsigned i = y * out_w + x;
    uchar4 a = reference[i];
    uchar4 b = frame[i];

    // Occlusion gate: if the interpolated subframe pixel lies far outside the anchor's
    // local +-3 native-pixel RGB (and opponent-chroma) envelope, a moving object is crossing
    // this pixel at t=0.5 (despite t0==t1 coincidence) and must NEVER be stamped over by anchor.
    int step = (int)((out_w + (width >> 1)) / width);
    if (step < 1) step = 1;
    if (step > 4) step = 4;
    int ix_o = (int)x, iy_o = (int)y;
    int ow_m1 = (int)out_w - 1, oh_m1 = (int)out_h - 1;
    float rmin = (float)a.x, rmax = (float)a.x;
    float gmin = (float)a.y, gmax = (float)a.y;
    float bmin = (float)a.z, bmax = (float)a.z;
    float rg_min = (float)a.x - (float)a.y, rg_max = rg_min;
    float rb_min = (float)a.x - (float)a.z, rb_max = rb_min;
    float gb_min = (float)a.y - (float)a.z, gb_max = gb_min;
    float al0 = 0.25f * a.x + 0.625f * a.y + 0.125f * a.z;
    float al_min = al0, al_max = al0;
    #pragma unroll
    for (int oy = -1; oy <= 1; ++oy) {
        int py = dev_clamp_i(iy_o + oy * step, 0, oh_m1);
        #pragma unroll
        for (int ox = -1; ox <= 1; ++ox) {
            if (ox == 0 && oy == 0) continue;
            int px = dev_clamp_i(ix_o + ox * step, 0, ow_m1);
            uchar4 v = reference[(size_t)py * out_w + px];
            rmin = dev_minf(rmin, (float)v.x); rmax = dev_maxf(rmax, (float)v.x);
            gmin = dev_minf(gmin, (float)v.y); gmax = dev_maxf(gmax, (float)v.y);
            bmin = dev_minf(bmin, (float)v.z); bmax = dev_maxf(bmax, (float)v.z);
            if (occ_fix) {
                float vrg = (float)v.x - (float)v.y;
                float vrb = (float)v.x - (float)v.z;
                float vgb = (float)v.y - (float)v.z;
                float vl  = 0.25f * v.x + 0.625f * v.y + 0.125f * v.z;
                rg_min = dev_minf(rg_min, vrg); rg_max = dev_maxf(rg_max, vrg);
                rb_min = dev_minf(rb_min, vrb); rb_max = dev_maxf(rb_max, vrb);
                gb_min = dev_minf(gb_min, vgb); gb_max = dev_maxf(gb_max, vgb);
                al_min = dev_minf(al_min, vl);  al_max = dev_maxf(al_max, vl);
            }
        }
    }
    int step3 = step * 3;
    uchar4 ext[4] = {
        reference[(size_t)iy_o * out_w + dev_clamp_i(ix_o - step3, 0, ow_m1)],
        reference[(size_t)iy_o * out_w + dev_clamp_i(ix_o + step3, 0, ow_m1)],
        reference[(size_t)dev_clamp_i(iy_o - step3, 0, oh_m1) * out_w + ix_o],
        reference[(size_t)dev_clamp_i(iy_o + step3, 0, oh_m1) * out_w + ix_o]
    };
    #pragma unroll
    for (int k = 0; k < 4; ++k) {
        rmin = dev_minf(rmin, (float)ext[k].x); rmax = dev_maxf(rmax, (float)ext[k].x);
        gmin = dev_minf(gmin, (float)ext[k].y); gmax = dev_maxf(gmax, (float)ext[k].y);
        bmin = dev_minf(bmin, (float)ext[k].z); bmax = dev_maxf(bmax, (float)ext[k].z);
        if (occ_fix) {
            float vrg = (float)ext[k].x - (float)ext[k].y;
            float vrb = (float)ext[k].x - (float)ext[k].z;
            float vgb = (float)ext[k].y - (float)ext[k].z;
            float vl  = 0.25f * ext[k].x + 0.625f * ext[k].y + 0.125f * ext[k].z;
            rg_min = dev_minf(rg_min, vrg); rg_max = dev_maxf(rg_max, vrg);
            rb_min = dev_minf(rb_min, vrb); rb_max = dev_maxf(rb_max, vrb);
            gb_min = dev_minf(gb_min, vgb); gb_max = dev_maxf(gb_max, vgb);
            al_min = dev_minf(al_min, vl);  al_max = dev_maxf(al_max, vl);
        }
    }
    float out_r = dev_maxf(0.0f, rmin - (float)b.x) + dev_maxf(0.0f, (float)b.x - rmax);
    float out_g = dev_maxf(0.0f, gmin - (float)b.y) + dev_maxf(0.0f, (float)b.y - gmax);
    float out_b = dev_maxf(0.0f, bmin - (float)b.z) + dev_maxf(0.0f, (float)b.z - bmax);
    float outside = dev_maxf(out_r, dev_maxf(out_g, out_b));
    if (occ_fix) {
        // Opponent-chroma hull: any convex blend of anchor pixels stays inside [min, max] of
        // (R-G, R-B, G-B), while differently-colored moving occluders (e.g. maroon bar crossing
        // black-on-beige lines) fall far outside and are blocked from anchor punch-through.
        float brg = (float)b.x - (float)b.y;
        float brb = (float)b.x - (float)b.z;
        float bgb = (float)b.y - (float)b.z;
        float out_rg = dev_maxf(0.0f, rg_min - brg) + dev_maxf(0.0f, brg - rg_max);
        float out_rb = dev_maxf(0.0f, rb_min - brb) + dev_maxf(0.0f, brb - rb_max);
        float out_gb = dev_maxf(0.0f, gb_min - bgb) + dev_maxf(0.0f, bgb - gb_max);
        float out_c = dev_maxf(out_rg, dev_maxf(out_rb, out_gb));
        outside = dev_maxf(outside, out_c * 1.45f);
    }
    float occ_keep = dev_clamp01((64.0f - outside) / 26.0f);
    float t = ((float)confidence / 255.0f) * occ_keep;
    if (t <= 1e-4f) return;
    if (t >= 0.996f) { frame[i] = a; return; }
    frame[i] = make_uchar4(
        (unsigned char)(b.x + ((float)a.x - b.x) * t + 0.5f),
        (unsigned char)(b.y + ((float)a.y - b.y) * t + 0.5f),
        (unsigned char)(b.z + ((float)a.z - b.z) * t + 0.5f), 255);
}

__device__ __forceinline__ float fi_luma(uchar4 v) {
    return 0.25f * v.x + 0.625f * v.y + 0.125f * v.z;
}

__device__ __forceinline__ float fi_rgb_diff(uchar4 a, uchar4 b) {
    return dev_maxf(
        dev_fabs((float)a.x - (float)b.x),
        dev_maxf(dev_fabs((float)a.y - (float)b.y), dev_fabs((float)a.z - (float)b.z))
    );
}

// Corner-safe, bilateral along-contour AA for interpolated frames.
// Smooths 1px staircase steps along continuous contours while protecting sharp corners,
// hair/eyelash tips, cross-color boundaries, and solid thick black outline cores.
extern "C" __global__ void fi_contour_aa(
    const uchar4* src, uchar4* dst, int width, int height, int enhanced
) {
    __shared__ uchar4 tile[10][34];
    int bx = blockIdx.x * 32, by = blockIdx.y * 8;
    int tx = threadIdx.x + 1, ty = threadIdx.y + 1;
    for (int k = threadIdx.y * 32 + threadIdx.x; k < 340; k += 256) {
        int x = dev_clamp_i(bx + k % 34 - 1, 0, width - 1);
        int y = dev_clamp_i(by + k / 34 - 1, 0, height - 1);
        tile[k / 34][k % 34] = src[y * width + x];
    }
    __syncthreads();
    int x = bx + tx - 1, y = by + ty - 1;
    if (x >= width || y >= height) return;
    int i = y * width + x;
    uchar4 c = tile[ty][tx];
    if (x + 1 >= enhanced) { dst[i] = c; return; }
    float tl = fi_luma(tile[ty-1][tx-1]), tr = fi_luma(tile[ty-1][tx+1]);
    float bl = fi_luma(tile[ty+1][tx-1]), br = fi_luma(tile[ty+1][tx+1]);
    float gx = tr + br - tl - bl + 2.0f * (fi_luma(tile[ty][tx+1]) - fi_luma(tile[ty][tx-1]));
    float gy = bl + br - tl - tr + 2.0f * (fi_luma(tile[ty+1][tx]) - fi_luma(tile[ty-1][tx]));
    float major = dev_maxf(dev_fabs(gx), dev_fabs(gy));
    if (major < 24.0f) { dst[i] = c; return; }
    bool horizontal = dev_fabs(gy) >= dev_fabs(gx);
    int sign = gx * gy < 0.0f ? 1 : -1;
    int u = horizontal ? 1 : 0, v = 1 - u;
    uchar4 p = tile[ty+v][tx+u], q = tile[ty-v][tx-u];
    uchar4 a = tile[ty+v+sign*u][tx+u+sign*v], b = tile[ty-v-sign*u][tx-u-sign*v];

    float lc = fi_luma(c);
    float slope = dev_minf(dev_fabs(gx), dev_fabs(gy)) / major;
    float s0 = 1.0f - slope;
    // Sample 1px forward & backward along the true interpolated edge tangent.
    // On any straight or smoothly curved contour (at any angle), t_pos and t_neg both lie
    // on the contour so |t_pos - t_neg| is small; at corners, hair tips, eyelashes, or
    // T-junctions, one side exits into the background so |t_pos - t_neg| spikes and protects it.
    float pos_r = s0 * p.x + slope * a.x, pos_g = s0 * p.y + slope * a.y, pos_b = s0 * p.z + slope * a.z;
    float neg_r = s0 * q.x + slope * b.x, neg_g = s0 * q.y + slope * b.y, neg_b = s0 * q.z + slope * b.z;
    float tang_diff = dev_maxf(
        dev_fabs(pos_r - neg_r),
        dev_maxf(dev_fabs(pos_g - neg_g), dev_fabs(pos_b - neg_b))
    );
    float agree = dev_clamp01(1.0f - (tang_diff - 12.0f) / 64.0f);
    // Protect solid thick black stroke tips/cores from being lightened by brighter background pixels.
    if (lc < 42.0f) {
        float l_pos = 0.25f * pos_r + 0.625f * pos_g + 0.125f * pos_b;
        float l_neg = 0.25f * neg_r + 0.625f * neg_g + 0.125f * neg_b;
        float avg_t = 0.5f * (l_pos + l_neg);
        agree *= dev_clamp01(1.0f - dev_maxf(0.0f, avg_t - lc - 18.0f) / 42.0f);
    }

    float weight = 0.31f * dev_clamp01((major - 24.0f) / 80.0f) * agree;
    float wc = 1.0f - 2.0f * weight;
    dst[i] = make_uchar4(
        (unsigned char)(wc * c.x + weight * (pos_r + neg_r) + 0.5f),
        (unsigned char)(wc * c.y + weight * (pos_g + neg_g) + 0.5f),
        (unsigned char)(wc * c.z + weight * (pos_b + neg_b) + 0.5f), 255);
}

__device__ __forceinline__ float fi_sample_y(
    const uchar4* src, int width, int wm1, int hm1, int sx, int sy
) {
    int cx = dev_clamp_i(sx, 0, wm1);
    int cy = dev_clamp_i(sy, 0, hm1);
    return fi_luma(src[(size_t)cy * width + cx]);
}

// Halo-free subframe ink-core depth compensation for downscaled FI (proc_h < native_h).
// Strictly darkens (gain <= 1.0) only inside 1D dark valleys flanked on BOTH opposite sides
// by brighter fills, eliminating 480p/720p black-core graying without widening strokes,
// touching flat dark fills/step edges, or introducing bright halos.
extern "C" __global__ void fi_ink_match(
    const uchar4* src, uchar4* dst, int width, int height, int enhanced,
    float strength, int r_near, int r_far
) {
    int x = blockIdx.x * 32 + threadIdx.x;
    int y = blockIdx.y * 8 + threadIdx.y;
    if (x >= width || y >= height) return;
    size_t i = (size_t)y * width + x;
    uchar4 c = src[i];
    if (x >= enhanced || strength <= 1e-4f) { dst[i] = c; return; }
    float lc = fi_luma(c);
    // Fast exit for ~88%+ of pixels (outside softened dark stroke cores & inner shoulders).
    if (lc >= 118.0f || lc <= 2.0f) { dst[i] = c; return; }

    float cmax = dev_maxf((float)c.x, dev_maxf((float)c.y, (float)c.z));
    float cmin = dev_minf((float)c.x, dev_minf((float)c.y, (float)c.z));
    float chroma = cmax - cmin;
    if (chroma >= 95.0f) { dst[i] = c; return; }

    int wm1 = width - 1, hm1 = height - 1;
    int rn = r_near < 1 ? 1 : r_near;
    int rf = r_far < rn + 1 ? rn + 1 : r_far;
    int dn = (rn * 7 + 5) / 10; if (dn < 1) dn = 1;
    int df = (rf * 7 + 5) / 10; if (df < dn + 1) df = dn + 1;

    // 4-axis symmetric valley detector: BOTH opposite sides must be brighter than center.
    // Flat dark fills and cel step edges yield valley <= 0 and remain 100% untouched.
    float vh = dev_minf(dev_maxf(fi_sample_y(src, width, wm1, hm1, x - rn, y), fi_sample_y(src, width, wm1, hm1, x - rf, y)),
                        dev_maxf(fi_sample_y(src, width, wm1, hm1, x + rn, y), fi_sample_y(src, width, wm1, hm1, x + rf, y))) - lc;
    float vv = dev_minf(dev_maxf(fi_sample_y(src, width, wm1, hm1, x, y - rn), fi_sample_y(src, width, wm1, hm1, x, y - rf)),
                        dev_maxf(fi_sample_y(src, width, wm1, hm1, x, y + rn), fi_sample_y(src, width, wm1, hm1, x, y + rf))) - lc;
    float vd1 = dev_minf(dev_maxf(fi_sample_y(src, width, wm1, hm1, x - dn, y - dn), fi_sample_y(src, width, wm1, hm1, x - df, y - df)),
                         dev_maxf(fi_sample_y(src, width, wm1, hm1, x + dn, y + dn), fi_sample_y(src, width, wm1, hm1, x + df, y + df))) - lc;
    float vd2 = dev_minf(dev_maxf(fi_sample_y(src, width, wm1, hm1, x - dn, y + dn), fi_sample_y(src, width, wm1, hm1, x - df, y + df)),
                         dev_maxf(fi_sample_y(src, width, wm1, hm1, x + dn, y - dn), fi_sample_y(src, width, wm1, hm1, x + df, y - df))) - lc;
    float valley = dev_maxf(dev_maxf(vh, vv), dev_maxf(vd1, vd2));
    if (valley <= 30.0f) { dst[i] = c; return; }

    // Smooth C1 gates: plateau inside washed-out dark core (lc <= 50), smooth fade to 0 at lc >= 118
    // so both black-core depth and FWHM match native 1080p keyframes without bright halos.
    float tc = dev_clamp01((118.0f - lc) / 68.0f);
    float core_w = tc * tc * (3.0f - 2.0f * tc);
    float tv = dev_clamp01((valley - 30.0f) / 68.0f);
    float valley_w = tv * tv * (3.0f - 2.0f * tv);
    float ink_w = dev_clamp01((95.0f - chroma) / 45.0f);

    float darken = dev_clamp01(strength * core_w * valley_w * ink_w);
    float gain = 1.0f - darken;
    dst[i] = make_uchar4(
        (unsigned char)(c.x * gain + 0.5f),
        (unsigned char)(c.y * gain + 0.5f),
        (unsigned char)(c.z * gain + 0.5f), 255);
}

// 16x16 dirty tiles for planar FP16 SR input. When tol_levels == 0, uses exact
// bitwise comparison (zero-diff parity). Non-zero tol_levels ignores per-channel
// differences whose quantized 8-bit delta is <= tol_levels (env-gated experiment).
// Reversed left/top coordinates allow the same zero-initialized scratch as FI.
extern "C" __global__ void sr_changed_bounds(
    const unsigned short* a, const unsigned short* b,
    unsigned width, unsigned height, unsigned tol_levels, unsigned* bounds
) {
    unsigned x = 16 * blockIdx.x + threadIdx.x;
    unsigned y = 16 * blockIdx.y + threadIdx.y;
    unsigned i = y * width + x, plane = width * height;
    bool dirty = false;
    if (x < width && y < height) {
        unsigned short a0 = a[i], b0 = b[i];
        unsigned short a1 = a[i + plane], b1 = b[i + plane];
        unsigned short a2 = a[i + 2 * plane], b2 = b[i + 2 * plane];
        if (tol_levels == 0u) {
            dirty = (a0 != b0 || a1 != b1 || a2 != b2);
        } else {
            dirty = (a0 != b0 && quantize_diff_u8(f16_to_f32(a0), f16_to_f32(b0)) > tol_levels)
                 || (a1 != b1 && quantize_diff_u8(f16_to_f32(a1), f16_to_f32(b1)) > tol_levels)
                 || (a2 != b2 && quantize_diff_u8(f16_to_f32(a2), f16_to_f32(b2)) > tol_levels);
        }
    }
    if (__syncthreads_or(dirty) && !threadIdx.x && !threadIdx.y) {
        atomic_max_u32(bounds, width - x);
        atomic_max_u32(bounds + 1, height - y);
        atomic_max_u32(bounds + 2, x + 16);
        atomic_max_u32(bounds + 3, y + 16);
    }
}

// Unlike the perceptual FI threshold, a cached SR result requires an exact
// match. Inputs are contiguous NCHW including the padding seen by the model.
extern "C" __global__ void gpu_tensor_mismatch(
    const uint4* a, const uint4* b, unsigned int vectors, unsigned int* mismatch
) {
    unsigned int i = blockIdx.x * blockDim.x + threadIdx.x;
    int different = 0;
    for (; i < vectors; i += gridDim.x * blockDim.x) {
        uint4 x = a[i], y = b[i];
        if ((x.x ^ y.x) | (x.y ^ y.y) | (x.z ^ y.z) | (x.w ^ y.w)) {
            different = 1;
            break;
        }
    }
    if (__syncthreads_or(different) && threadIdx.x == 0) atomic_max_u32(mismatch, 1u);
}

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
        if ((((size_t)a16 & 15u) == 0u) && (((size_t)b16 & 15u) == 0u)) {
            unsigned int vec_count = num_elements >> 3;
            const uint4* va4 = (const uint4*)a16;
            const uint4* vb4 = (const uint4*)b16;
            for (unsigned int vi = idx; vi < vec_count; vi += stride) {
                uint4 a_p = va4[vi];
                uint4 b_p = vb4[vi];
                unsigned int words_a[4] = { a_p.x, a_p.y, a_p.z, a_p.w };
                unsigned int words_b[4] = { b_p.x, b_p.y, b_p.z, b_p.w };
                for (int k = 0; k < 4; ++k) {
                    unsigned int q0 = quantize_diff_u8(
                        f16_to_f32((unsigned short)(words_a[k] & 0xffffu)),
                        f16_to_f32((unsigned short)(words_b[k] & 0xffffu))
                    );
                    unsigned int q1 = quantize_diff_u8(
                        f16_to_f32((unsigned short)(words_a[k] >> 16)),
                        f16_to_f32((unsigned short)(words_b[k] >> 16))
                    );
                    if (q0 > local_max) local_max = q0;
                    if (q1 > local_max) local_max = q1;
                    local_sum += (unsigned long long)(q0 + q1);
                }
            }
            for (unsigned int tail = (vec_count << 3) + idx; tail < num_elements; tail += stride) {
                unsigned int q = quantize_diff_u8(f16_to_f32(a16[tail]), f16_to_f32(b16[tail]));
                if (q > local_max) local_max = q;
                local_sum += (unsigned long long)q;
            }
        } else {
            for (; idx < num_elements; idx += stride) {
                unsigned int q = quantize_diff_u8(f16_to_f32(a16[idx]), f16_to_f32(b16[idx]));
                if (q > local_max) local_max = q;
                local_sum += (unsigned long long)q;
            }
        }
    } else {
        const float* a32 = (const float*)tensor_a;
        const float* b32 = (const float*)tensor_b;
        if ((((size_t)a32 & 15u) == 0u) && (((size_t)b32 & 15u) == 0u)) {
            unsigned int vec_count = num_elements >> 2;
            const float4* va4 = (const float4*)a32;
            const float4* vb4 = (const float4*)b32;
            for (unsigned int vi = idx; vi < vec_count; vi += stride) {
                float4 a_p = va4[vi];
                float4 b_p = vb4[vi];
                unsigned int q0 = quantize_diff_u8(a_p.x, b_p.x);
                unsigned int q1 = quantize_diff_u8(a_p.y, b_p.y);
                unsigned int q2 = quantize_diff_u8(a_p.z, b_p.z);
                unsigned int q3 = quantize_diff_u8(a_p.w, b_p.w);
                unsigned int m01 = q0 > q1 ? q0 : q1;
                unsigned int m23 = q2 > q3 ? q2 : q3;
                unsigned int m = m01 > m23 ? m01 : m23;
                if (m > local_max) local_max = m;
                local_sum += (unsigned long long)(q0 + q1 + q2 + q3);
            }
            for (unsigned int tail = (vec_count << 2) + idx; tail < num_elements; tail += stride) {
                unsigned int q = quantize_diff_u8(a32[tail], b32[tail]);
                if (q > local_max) local_max = q;
                local_sum += (unsigned long long)q;
            }
        } else {
            for (; idx < num_elements; idx += stride) {
                unsigned int q = quantize_diff_u8(a32[idx], b32[idx]);
                if (q > local_max) local_max = q;
                local_sum += (unsigned long long)q;
            }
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
    size_t off = (size_t)c_idx * plane_stride + (size_t)cy * tensor_w + (unsigned int)cx;
    if (is_f16) {
        return f16_to_f32(((const unsigned short*)src_nchw)[off]);
    } else {
        return ((const float*)src_nchw)[off];
    }
}

__device__ __forceinline__ float read_nchw_bilinear(
    const void* src_nchw,
    int is_f16,
    unsigned int plane_stride,
    unsigned int tensor_w,
    int ch_idx,
    int x0,
    int y0,
    float fx,
    float fy,
    int content_w,
    int content_h
) {
    float v00 = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, ch_idx, x0, y0, content_w, content_h);
    float v10 = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, ch_idx, x0 + 1, y0, content_w, content_h);
    float v01 = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, ch_idx, x0, y0 + 1, content_w, content_h);
    float v11 = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, ch_idx, x0 + 1, y0 + 1, content_w, content_h);
    float top = v00 + (v10 - v00) * fx;
    float bot = v01 + (v11 - v01) * fx;
    return top + (bot - top) * fy;
}

__device__ __forceinline__ void sharpen_patch(
    float& r, float& g, float& b, float sharpen_strength, float line_darken,
    float tl, float top, float tr, float left, float yc, float right,
    float bl, float bottom, float br
) {
    float lmin3 = dev_minf(
        dev_minf(dev_minf(tl, top), dev_minf(tr, left)),
        dev_minf(dev_minf(yc, right), dev_minf(bl, dev_minf(bottom, br)))
    );
    float lmax3 = dev_maxf(
        dev_maxf(dev_maxf(tl, top), dev_maxf(tr, left)),
        dev_maxf(dev_maxf(yc, right), dev_maxf(bl, dev_maxf(bottom, br)))
    );
    float y_blur = (tl + 2.0f * top + tr + 2.0f * left + 4.0f * yc +
                    2.0f * right + bl + 2.0f * bottom + br) * (1.0f / 16.0f);
    float gx = (tr + 2.0f * right + br) - (tl + 2.0f * left + bl);
    float gy = (bl + 2.0f * bottom + br) - (tl + 2.0f * top + tr);
    float grad = (dev_fabs(gx) + dev_fabs(gy)) * 0.25f;
    float edge_weight = dev_clamp01((grad - 0.015f) * 8.0f);
    float hp = yc - y_blur;
    float delta = sharpen_strength * edge_weight * hp;
    float y_cur = 0.2126f * r + 0.7152f * g + 0.0722f * b;
    float dark_extra = 0.0f;
    if (hp < -0.006f && y_cur < 0.50f) {
        delta -= line_darken * (-hp) * dev_clamp01((0.50f - y_cur) * 2.0f);
        dark_extra = line_darken * 0.06f * dev_clamp01((0.45f - y_cur) * 2.2f);
    }
    // Strict anti-ringing envelope: never overshoot above lmax3 (zero white halos around thick black lines),
    // and keep darkening bounded inside the dark stroke core rather than bloating outer edges.
    float y_lo = dev_maxf(0.0f, lmin3 - dark_extra);
    float y_target = dev_clamp(y_cur + delta, y_lo, lmax3);
    float clamped_delta = y_target - y_cur;
    r = dev_clamp01(r + clamped_delta);
    g = dev_clamp01(g + clamped_delta);
    b = dev_clamp01(b + clamped_delta);
}

// At native AI output size the cubic weights are exactly (0,1,0,0).
// Keep RGB in registers, sharing only luma and a one-pixel halo.
extern "C" __global__ void nchw_native_sharpen_rgba8(
    const void* src, int is_f16, unsigned int tensor_w, unsigned int tensor_h,
    unsigned int content_w, unsigned int content_h, int is_bgr,
    unsigned char* dst, unsigned int pitch, unsigned int out_w, unsigned int out_h,
    float sharpen, float darken
) {
    __shared__ float luma[10][34];
    int x = threadIdx.x + 1, y = threadIdx.y + 1;
    int bx = blockIdx.x * 32, by = blockIdx.y * 8;
    int tid = threadIdx.y * 32 + threadIdx.x;
    unsigned int stride = tensor_w * tensor_h;
    float r, g, b;
    #pragma unroll
    for (int k = 0; k < 2; ++k) {
        // The first 68 lanes cover the top/bottom rows, 16 cover both sides.
        if (k && tid >= 84) break;
        int lx = !k ? x : (tid < 68 ? tid % 34 : (tid & 1) * 33);
        int ly = !k ? y : (tid < 68 ? (tid / 34) * 9 : 1 + (tid - 68) / 2);
        int sx = bx + lx - 1, sy = by + ly - 1;
        float p = read_nchw_channel(src, is_f16, stride, tensor_w, is_bgr ? 2 : 0, sx, sy, content_w, content_h);
        float q = read_nchw_channel(src, is_f16, stride, tensor_w, 1, sx, sy, content_w, content_h);
        float s = read_nchw_channel(src, is_f16, stride, tensor_w, is_bgr ? 0 : 2, sx, sy, content_w, content_h);
        luma[ly][lx] = 0.2126f * p + 0.7152f * q + 0.0722f * s;
        if (!k) {
            r = dev_clamp01(p); g = dev_clamp01(q); b = dev_clamp01(s);
        }
    }
    __syncthreads();
    unsigned int dx = bx + threadIdx.x, dy = by + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;
    sharpen_patch(r, g, b, sharpen, darken,
        luma[y-1][x-1], luma[y-1][x], luma[y-1][x+1],
        luma[y][x-1], luma[y][x], luma[y][x+1],
        luma[y+1][x-1], luma[y+1][x], luma[y+1][x+1]);
    write_rgba8_pixel_dithered(dst, pitch, dx, dy, r, g, b);
}

// At 3:2 (4K -> 1440p), 32x8 outputs share a 48x12 tile plus a
// two-pixel Mitchell halo. Keep the same sample order as the general path.
extern "C" __global__ void nchw_downsample_rgba8(
    const void* src, int is_f16, unsigned int tensor_w, unsigned int tensor_h,
    unsigned int content_w, unsigned int content_h, int is_bgr,
    unsigned char* dst, unsigned int pitch, unsigned int out_w, unsigned int out_h,
    float, float
) {
    __shared__ float tile[3][16][52];
    const int bx = blockIdx.x * 32, by = blockIdx.y * 8;
    const int dx = bx + threadIdx.x, dy = by + threadIdx.y;
    const int tid = threadIdx.y * 32 + threadIdx.x;
    const int tw = 52, th = 16;
    const int ox = bx * 3 / 2 - 2;
    const int oy = by * 3 / 2 - 2;
    const unsigned int stride = tensor_w * tensor_h;
    for (int i = tid; i < tw * th; i += 256) {
        int y = i / tw, x = i - y * tw;
        #pragma unroll
        for (int c = 0; c < 3; ++c) {
            tile[c][y][x] = read_nchw_channel(src, is_f16, stride, tensor_w,
                is_bgr ? 2 - c : c, ox+x, oy+y, content_w, content_h);
        }
    }
    __syncthreads();
    if (dx >= out_w || dy >= out_h) return;
    const float scale = 1.5f;
    const float cx = (dx + 0.5f) * scale - 0.5f;
    const float cy = (dy + 0.5f) * scale - 0.5f;
    const float offs[4] = { -0.85f, -0.28f, 0.28f, 0.85f };
    float sum[3] = {}, lo[3] = {1e9f,1e9f,1e9f}, hi[3] = {-1e9f,-1e9f,-1e9f};
    float total = 0.0f;
    #pragma unroll
    for (int j = 0; j < 4; ++j) {
        float sy = cy + offs[j] * scale;
        int iy = dev_floor_i(sy);
        float fy = sy - iy;
        int y = iy - oy;
        #pragma unroll
        for (int i = 0; i < 4; ++i) {
            float sx = cx + offs[i] * scale;
            int ix = dev_floor_i(sx);
            float fx = sx - ix;
            int x = ix - ox;
            float weight = mitchell_1d(offs[j]) * mitchell_1d(offs[i]);
            total += weight;
            #pragma unroll
            for (int c = 0; c < 3; ++c) {
                float a = tile[c][y][x], b = tile[c][y+1][x];
                float top = a + (tile[c][y][x+1] - a) * fx;
                float bot = b + (tile[c][y+1][x+1] - b) * fx;
                float v = top + (bot - top) * fy;
                sum[c] += weight * v;
                if (i >= 1 && i <= 2 && j >= 1 && j <= 2) {
                    lo[c] = dev_minf(lo[c], v);
                    hi[c] = dev_maxf(hi[c], v);
                }
            }
        }
    }
    float inv = 1.0f / total;
    #pragma unroll
    for (int c = 0; c < 3; ++c)
        sum[c] = dev_clamp(sum[c] * inv, lo[c] - 0.004f, hi[c] + 0.004f);
    write_rgba8_pixel_dithered(dst, pitch, dx, dy, sum[0], sum[1], sum[2]);
}

extern "C" __global__ void nchw_resize_sharpen_rgba8(
    const void* src_nchw, int is_f16,
    unsigned int tensor_w, unsigned int tensor_h,
    unsigned int content_w, unsigned int content_h, int is_bgr,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h,
    float sharpen_strength, float line_darken
) {
    // Coalesced [32, 8, 1] shared tile eliminates 48 redundant global NCHW reads per pixel.
    __shared__ float s_r[14][52];
    __shared__ float s_g[14][52];
    __shared__ float s_b[14][52];

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    unsigned int plane_stride = tensor_w * tensor_h;
    int r_ch = is_bgr ? 2 : 0;
    int g_ch = 1;
    int b_ch = is_bgr ? 0 : 2;
    int cw = (int)content_w;
    int ch = (int)content_h;

    if (content_w == out_w && content_h == out_h && sharpen_strength <= 1e-5f && line_darken <= 1e-5f) {
        if (dx >= out_w || dy >= out_h) return;
        float r = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, (int)dx, (int)dy, cw, ch);
        float g = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, g_ch, (int)dx, (int)dy, cw, ch);
        float b = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, (int)dx, (int)dy, cw, ch);
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx, dy, r, g, b);
        return;
    }

    float scale_x = (float)content_w / (float)out_w;
    float scale_y = (float)content_h / (float)out_h;
    if (scale_x > 1.05f || scale_y > 1.05f) {
        if (dx >= out_w || dy >= out_h) return;
        int channels[3] = { r_ch, g_ch, b_ch };
        if (scale_x <= 2.20f && scale_y <= 2.20f) {
            float cx = ((float)dx + 0.5f) * scale_x - 0.5f;
            float cy = ((float)dy + 0.5f) * scale_y - 0.5f;
            const float offs[4] = { -0.85f, -0.28f, 0.28f, 0.85f };
            float sum_rgb[3] = { 0.0f, 0.0f, 0.0f };
            float sum_w = 0.0f;
            float cmin[3] = { 1e9f, 1e9f, 1e9f };
            float cmax[3] = { -1e9f, -1e9f, -1e9f };
            #pragma unroll
            for (int ry = 0; ry < 4; ++ry) {
                float sy_f = cy + offs[ry] * scale_y;
                int y0 = dev_floor_i(sy_f);
                float fy = sy_f - (float)y0;
                float wy = mitchell_1d(offs[ry]);
                #pragma unroll
                for (int rx = 0; rx < 4; ++rx) {
                    float sx_f = cx + offs[rx] * scale_x;
                    int x0 = dev_floor_i(sx_f);
                    float fx = sx_f - (float)x0;
                    float w = wy * mitchell_1d(offs[rx]);
                    sum_w += w;
                    #pragma unroll
                    for (int c_i = 0; c_i < 3; ++c_i) {
                        float v = read_nchw_bilinear(
                            src_nchw, is_f16, plane_stride, tensor_w, channels[c_i],
                            x0, y0, fx, fy, cw, ch
                        );
                        sum_rgb[c_i] += w * v;
                        if ((ry == 1 || ry == 2) && (rx == 1 || rx == 2)) {
                            cmin[c_i] = dev_minf(cmin[c_i], v);
                            cmax[c_i] = dev_maxf(cmax[c_i], v);
                        }
                    }
                }
            }
            float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
            write_rgba8_pixel_dithered(
                dst_rgba, dst_pitch, dx, dy,
                dev_clamp(sum_rgb[0] * inv_w, cmin[0] - 0.004f, cmax[0] + 0.004f),
                dev_clamp(sum_rgb[1] * inv_w, cmin[1] - 0.004f, cmax[1] + 0.004f),
                dev_clamp(sum_rgb[2] * inv_w, cmin[2] - 0.004f, cmax[2] + 0.004f)
            );
            return;
        }
        int taps_x = (int)(scale_x + 0.99f);
        int taps_y = (int)(scale_y + 0.99f);
        if (taps_x < 1) taps_x = 1;
        if (taps_y < 1) taps_y = 1;
        if (taps_x > 8) taps_x = 8;
        if (taps_y > 8) taps_y = 8;
        float x_start = (float)dx * scale_x;
        float y_start = (float)dy * scale_y;
        float step_x = scale_x / (float)taps_x;
        float step_y = scale_y / (float)taps_y;
        float sum_rgb[3] = { 0.0f, 0.0f, 0.0f };
        float sum_w = 0.0f;
        for (int ty_i = 0; ty_i < taps_y; ++ty_i) {
            float sy_f = y_start + ((float)ty_i + 0.5f) * step_y - 0.5f;
            int y0 = dev_floor_i(sy_f);
            float fy = sy_f - (float)y0;
            float uy = ((float)ty_i + 0.5f) / (float)taps_y - 0.5f;
            float wy = 0.55f + 0.45f * dev_cosf(6.2831853f * uy);
            for (int tx_i = 0; tx_i < taps_x; ++tx_i) {
                float sx_f = x_start + ((float)tx_i + 0.5f) * step_x - 0.5f;
                int x0 = dev_floor_i(sx_f);
                float fx = sx_f - (float)x0;
                float ux = ((float)tx_i + 0.5f) / (float)taps_x - 0.5f;
                float w = wy * (0.55f + 0.45f * dev_cosf(6.2831853f * ux));
                sum_w += w;
                for (int c_i = 0; c_i < 3; ++c_i) {
                    sum_rgb[c_i] += w * read_nchw_bilinear(
                        src_nchw, is_f16, plane_stride, tensor_w, channels[c_i],
                        x0, y0, fx, fy, cw, ch
                    );
                }
            }
        }
        float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
        write_rgba8_pixel_dithered(
            dst_rgba, dst_pitch, dx, dy,
            sum_rgb[0] * inv_w, sum_rgb[1] * inv_w, sum_rgb[2] * inv_w
        );
        return;
    }

    int ix_min = dev_floor_i(((float)(blockIdx.x * 32u) + 0.5f) * scale_x - 0.5f) - 1;
    int iy_min = dev_floor_i(((float)(blockIdx.y * 8u) + 0.5f) * scale_y - 0.5f) - 1;
    int ix_max = dev_floor_i(((float)((blockIdx.x + 1u) * 32u - 1u) + 0.5f) * scale_x - 0.5f) + 2;
    int iy_max = dev_floor_i(((float)((blockIdx.y + 1u) * 8u - 1u) + 0.5f) * scale_y - 0.5f) + 2;
    int span_w = ix_max - ix_min + 1;
    int span_h = iy_max - iy_min + 1;
    bool use_shared = (span_w >= 4 && span_w <= 52 && span_h >= 4 && span_h <= 14);
    if (use_shared) {
        int total = span_w * span_h;
        for (int i = tid; i < total; i += 256) {
            int ly = i / span_w;
            int lx = i % span_w;
            int sx_i = dev_clamp_i(ix_min + lx, 0, cw - 1);
            int sy_i = dev_clamp_i(iy_min + ly, 0, ch - 1);
            size_t off_base = (size_t)sy_i * tensor_w + (unsigned int)sx_i;
            if (is_f16) {
                const unsigned short* src16 = (const unsigned short*)src_nchw;
                s_r[ly][lx] = f16_to_f32(src16[(size_t)r_ch * plane_stride + off_base]);
                s_g[ly][lx] = f16_to_f32(src16[(size_t)plane_stride + off_base]);
                s_b[ly][lx] = f16_to_f32(src16[(size_t)b_ch * plane_stride + off_base]);
            } else {
                const float* src32 = (const float*)src_nchw;
                s_r[ly][lx] = src32[(size_t)r_ch * plane_stride + off_base];
                s_g[ly][lx] = src32[(size_t)plane_stride + off_base];
                s_b[ly][lx] = src32[(size_t)b_ch * plane_stride + off_base];
            }
        }
        __syncthreads();
    }

    if (dx >= out_w || dy >= out_h) return;

    float sx = ((float)dx + 0.5f) * scale_x - 0.5f;
    float sy = ((float)dy + 0.5f) * scale_y - 0.5f;
    int ix = dev_floor_i(sx);
    int iy = dev_floor_i(sy);
    float tx = sx - (float)ix;
    float ty = sy - (float)iy;

    float t2x = tx * tx, t3x = t2x * tx;
    float wx[4] = {
        -0.5f * tx + t2x - 0.5f * t3x,
        1.0f - 2.5f * t2x + 1.5f * t3x,
        0.5f * tx + 2.0f * t2x - 1.5f * t3x,
        -0.5f * t2x + 0.5f * t3x
    };
    float t2y = ty * ty, t3y = t2y * ty;
    float wy[4] = {
        -0.5f * ty + t2y - 0.5f * t3y,
        1.0f - 2.5f * t2y + 1.5f * t3y,
        0.5f * ty + 2.0f * t2y - 1.5f * t3y,
        -0.5f * t2y + 0.5f * t3y
    };

    float vr = 0.0f, vg = 0.0f, vb = 0.0f;
    float min_r = 1e9f, max_r = -1e9f;
    float min_g = 1e9f, max_g = -1e9f;
    float min_b = 1e9f, max_b = -1e9f;
    float y_patch[4][4];
    int lx0 = use_shared ? dev_clamp_i(ix - 1 - ix_min, 0, span_w - 4) : (ix - 1 - ix_min);
    int ly0 = use_shared ? dev_clamp_i(iy - 1 - iy_min, 0, span_h - 4) : (iy - 1 - iy_min);
    bool need_y = (sharpen_strength > 1e-5f || line_darken > 1e-5f);

    #pragma unroll
    for (int r = 0; r < 4; ++r) {
        float rr = 0.0f, gg = 0.0f, bb = 0.0f;
        int py = iy - 1 + r;
        #pragma unroll
        for (int c = 0; c < 4; ++c) {
            float pr, pg, pb;
            if (use_shared) {
                pr = s_r[ly0 + r][lx0 + c];
                pg = s_g[ly0 + r][lx0 + c];
                pb = s_b[ly0 + r][lx0 + c];
            } else {
                int px = ix - 1 + c;
                pr = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, px, py, cw, ch);
                pg = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, g_ch, px, py, cw, ch);
                pb = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, px, py, cw, ch);
            }
            if (need_y) {
                y_patch[r][c] = 0.2126f * pr + 0.7152f * pg + 0.0722f * pb;
            }
            float w = wx[c];
            rr += w * pr;
            gg += w * pg;
            bb += w * pb;
            if ((r == 1 || r == 2) && (c == 1 || c == 2)) {
                min_r = dev_minf(min_r, pr); max_r = dev_maxf(max_r, pr);
                min_g = dev_minf(min_g, pg); max_g = dev_maxf(max_g, pg);
                min_b = dev_minf(min_b, pb); max_b = dev_maxf(max_b, pb);
            }
        }
        float wrow = wy[r];
        vr += wrow * rr;
        vg += wrow * gg;
        vb += wrow * bb;
    }

    float rgb[3] = {
        dev_clamp01(dev_clamp(vr, min_r, max_r)),
        dev_clamp01(dev_clamp(vg, min_g, max_g)),
        dev_clamp01(dev_clamp(vb, min_b, max_b))
    };

    if (need_y) {
        int cx = (tx >= 0.5f) ? 2 : 1;
        int cy = (ty >= 0.5f) ? 2 : 1;
        sharpen_patch(rgb[0], rgb[1], rgb[2], sharpen_strength, line_darken,
            y_patch[cy-1][cx-1], y_patch[cy-1][cx], y_patch[cy-1][cx+1],
            y_patch[cy][cx-1], y_patch[cy][cx], y_patch[cy][cx+1],
            y_patch[cy+1][cx-1], y_patch[cy+1][cx], y_patch[cy+1][cx+1]);
    }

    write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx, dy, rgb[0], rgb[1], rgb[2]);
}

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
        if ((((size_t)a16 & 7u) == 0u) && (((size_t)b16 & 7u) == 0u) && (((size_t)o16 & 7u) == 0u)) {
            unsigned int vec_count = num_elements >> 2;
            const ushort4* va = (const ushort4*)a16;
            const ushort4* vb = (const ushort4*)b16;
            ushort4* vo = (ushort4*)o16;
            for (unsigned int vi = idx; vi < vec_count; vi += stride) {
                float4 fa = f16x4_to_float4(va[vi]);
                float4 fb = f16x4_to_float4(vb[vi]);
                vo[vi] = float4_to_f16x4(
                    dev_clamp01(fa.x * inv + fb.x * alpha),
                    dev_clamp01(fa.y * inv + fb.y * alpha),
                    dev_clamp01(fa.z * inv + fb.z * alpha),
                    dev_clamp01(fa.w * inv + fb.w * alpha)
                );
            }
            for (unsigned int tail = (vec_count << 2) + idx; tail < num_elements; tail += stride) {
                float v = f16_to_f32(a16[tail]) * inv + f16_to_f32(b16[tail]) * alpha;
                o16[tail] = f32_to_f16(dev_clamp01(v));
            }
        } else {
            for (; idx < num_elements; idx += stride) {
                float v = f16_to_f32(a16[idx]) * inv + f16_to_f32(b16[idx]) * alpha;
                o16[idx] = f32_to_f16(dev_clamp01(v));
            }
        }
    } else {
        const float* a32 = (const float*)tensor_a;
        const float* b32 = (const float*)tensor_b;
        float* o32 = (float*)tensor_out;
        if ((((size_t)a32 & 15u) == 0u) && (((size_t)b32 & 15u) == 0u) && (((size_t)o32 & 15u) == 0u)) {
            unsigned int vec_count = num_elements >> 2;
            const float4* va = (const float4*)a32;
            const float4* vb = (const float4*)b32;
            float4* vo = (float4*)o32;
            for (unsigned int vi = idx; vi < vec_count; vi += stride) {
                float4 fa = va[vi];
                float4 fb = vb[vi];
                vo[vi] = make_float4(
                    dev_clamp01(fa.x * inv + fb.x * alpha),
                    dev_clamp01(fa.y * inv + fb.y * alpha),
                    dev_clamp01(fa.z * inv + fb.z * alpha),
                    dev_clamp01(fa.w * inv + fb.w * alpha)
                );
            }
            for (unsigned int tail = (vec_count << 2) + idx; tail < num_elements; tail += stride) {
                o32[tail] = dev_clamp01(a32[tail] * inv + b32[tail] * alpha);
            }
        } else {
            for (; idx < num_elements; idx += stride) {
                o32[idx] = dev_clamp01(a32[idx] * inv + b32[idx] * alpha);
            }
        }
    }
}

__device__ __forceinline__ void read_nchw_rgb_clamped(
    const void* src_nchw, int is_f16, unsigned int plane_stride, unsigned int tensor_w,
    int r_ch, int g_ch, int b_ch, int x, int y, int cw, int ch,
    float& r, float& g, float& b
) {
    int cx = dev_clamp_i(x, 0, cw - 1);
    int cy = dev_clamp_i(y, 0, ch - 1);
    size_t off = (size_t)cy * tensor_w + (unsigned int)cx;
    if (is_f16) {
        const unsigned short* p = (const unsigned short*)src_nchw;
        r = f16_to_f32(p[(size_t)r_ch * plane_stride + off]);
        g = f16_to_f32(p[(size_t)g_ch * plane_stride + off]);
        b = f16_to_f32(p[(size_t)b_ch * plane_stride + off]);
    } else {
        const float* p = (const float*)src_nchw;
        r = p[(size_t)r_ch * plane_stride + off];
        g = p[(size_t)g_ch * plane_stride + off];
        b = p[(size_t)b_ch * plane_stride + off];
    }
}

__device__ __forceinline__ float read_nchw_luma_clamped(
    const void* src_nchw, int is_f16, unsigned int plane_stride, unsigned int tensor_w,
    int r_ch, int g_ch, int b_ch, int x, int y, int cw, int ch
) {
    float r, g, b;
    read_nchw_rgb_clamped(src_nchw, is_f16, plane_stride, tensor_w, r_ch, g_ch, b_ch, x, y, cw, ch, r, g, b);
    return 0.2126f * r + 0.7152f * g + 0.0722f * b;
}

__device__ __forceinline__ void write_nchw_rgb(
    void* dst_nchw, int is_f16, unsigned int plane_stride, unsigned int tensor_w,
    int r_ch, int g_ch, int b_ch, unsigned int x, unsigned int y,
    float r, float g, float b
) {
    size_t off = (size_t)y * tensor_w + x;
    if (is_f16) {
        unsigned short* p = (unsigned short*)dst_nchw;
        p[(size_t)r_ch * plane_stride + off] = f32_to_f16(dev_clamp01(r));
        p[(size_t)g_ch * plane_stride + off] = f32_to_f16(dev_clamp01(g));
        p[(size_t)b_ch * plane_stride + off] = f32_to_f16(dev_clamp01(b));
    } else {
        float* p = (float*)dst_nchw;
        p[(size_t)r_ch * plane_stride + off] = dev_clamp01(r);
        p[(size_t)g_ch * plane_stride + off] = dev_clamp01(g);
        p[(size_t)b_ch * plane_stride + off] = dev_clamp01(b);
    }
}

// Disocclusion bleed, overshoot, and static-outline wake cleaner on RIFE NCHW subframes.
// Operates ONLY where I0 and I1 disagree strongly AND It mismatches both endpoints,
// leaving static regions, smooth pans, and crisp 1px moving edges untouched.
extern "C" __global__ void fi_occlusion_clean(
    const void* prev_nchw,
    const void* curr_nchw,
    const void* mid_in_nchw,
    void* mid_out_nchw,
    int is_f16,
    int is_bgr,
    unsigned int pad_w,
    unsigned int pad_h,
    unsigned int content_w,
    unsigned int content_h
) {
    unsigned int x = blockIdx.x * 32u + threadIdx.x;
    unsigned int y = blockIdx.y * 8u + threadIdx.y;
    if (x >= pad_w || y >= pad_h) return;

    unsigned int plane_stride = pad_w * pad_h;
    int r_ch = is_bgr ? 2 : 0;
    int g_ch = 1;
    int b_ch = is_bgr ? 0 : 2;
    size_t off = (size_t)y * pad_w + x;

    float rt, gt, bt;
    if (is_f16) {
        const unsigned short* p = (const unsigned short*)mid_in_nchw;
        rt = f16_to_f32(p[(size_t)r_ch * plane_stride + off]);
        gt = f16_to_f32(p[(size_t)g_ch * plane_stride + off]);
        bt = f16_to_f32(p[(size_t)b_ch * plane_stride + off]);
    } else {
        const float* p = (const float*)mid_in_nchw;
        rt = p[(size_t)r_ch * plane_stride + off];
        gt = p[(size_t)g_ch * plane_stride + off];
        bt = p[(size_t)b_ch * plane_stride + off];
    }

    if (x >= content_w || y >= content_h) {
        write_nchw_rgb(mid_out_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, x, y, rt, gt, bt);
        return;
    }

    int ix = (int)x, iy = (int)y;
    int cw = (int)content_w, ch = (int)content_h;
    float r0, g0, b0, r1, g1, b1;
    read_nchw_rgb_clamped(prev_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix, iy, cw, ch, r0, g0, b0);
    read_nchw_rgb_clamped(curr_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix, iy, cw, ch, r1, g1, b1);

    float d01 = dev_maxf(dev_fabs(r1 - r0), dev_maxf(dev_fabs(g1 - g0), dev_fabs(b1 - b0)));
    float dt0 = dev_maxf(dev_fabs(rt - r0), dev_maxf(dev_fabs(gt - g0), dev_fabs(bt - b0)));
    float dt1 = dev_maxf(dev_fabs(rt - r1), dev_maxf(dev_fabs(gt - g1), dev_fabs(bt - b1)));

    // Fast exit: static pixels, non-overlapping fast object midpoints (I0==I1), or already clean endpoint match.
    if (d01 < 0.12f || dev_minf(dt0, dt1) < 0.045f) {
        write_nchw_rgb(mid_out_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, x, y, rt, gt, bt);
        return;
    }

    // Local 4-neighbor gradient & segment-projection of It for crisp 1px edge protection.
    float vr = r1 - r0, vg = g1 - g0, vb = b1 - b0;
    float inv_v2 = 1.0f / dev_maxf(vr * vr + vg * vg + vb * vb, 1e-6f);
    float alpha = dev_clamp01(((rt - r0) * vr + (gt - g0) * vg + (bt - b0) * vb) * inv_v2);
    float pr = r0 + alpha * vr, pg = g0 + alpha * vg, pb = b0 + alpha * vb;
    float perp = dev_maxf(dev_fabs(rt - pr), dev_maxf(dev_fabs(gt - pg), dev_fabs(bt - pb)));

    const int dx4[4] = { -1, 1, 0, 0 };
    const int dy4[4] = { 0, 0, -1, 1 };
    float g_t = 0.0f;
    float min_nb_a = alpha, max_nb_a = alpha;
    #pragma unroll
    for (int k = 0; k < 4; ++k) {
        float nr, ng, nb;
        read_nchw_rgb_clamped(mid_in_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + dx4[k], iy + dy4[k], cw, ch, nr, ng, nb);
        float dg = dev_maxf(dev_fabs(nr - rt), dev_maxf(dev_fabs(ng - gt), dev_fabs(nb - bt)));
        g_t = dev_maxf(g_t, dg);
        float na = dev_clamp01(((nr - r0) * vr + (ng - g0) * vg + (nb - b0) * vb) * inv_v2);
        min_nb_a = dev_minf(min_nb_a, na);
        max_nb_a = dev_maxf(max_nb_a, na);
    }
    bool is_crisp_1px_edge = (g_t > 0.34f * d01) && (min_nb_a < 0.22f && max_nb_a > 0.78f);

    // Op 1: Pure luma-preserving chroma-overshoot desaturation (strictly continuous, zero stamping).
    // Never replaces pixels with neighbor colors or clamps luma (which could stamp chips onto moving skin
    // during fast pans); ONLY attenuates impossible excess chroma saturation (exceeding tight 3x3 (I0, I1)
    // chroma bounds with no 3D color match within +-4px) smoothly toward It's own luma.
    if (!is_crisp_1px_edge && g_t < 0.34f * d01) {
        const int ox9[9] = { 0, -1, 1, 0, 0, -1, 1, -1, 1 };
        const int oy9[9] = { 0, 0, 0, -1, 1, -1, -1, 1, 1 };
        float min_d3 = 1e9f;
        float max_c_local = 0.0f;
        #pragma unroll
        for (int k = 0; k < 9; ++k) {
            float sr, sg, sb;
            read_nchw_rgb_clamped(prev_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + ox9[k], iy + oy9[k], cw, ch, sr, sg, sb);
            float d3 = dev_maxf(dev_fabs(rt - sr), dev_maxf(dev_fabs(gt - sg), dev_fabs(bt - sb)));
            min_d3 = dev_minf(min_d3, d3);
            float sc = dev_maxf(sr, dev_maxf(sg, sb)) - dev_minf(sr, dev_minf(sg, sb));
            max_c_local = dev_maxf(max_c_local, sc);

            read_nchw_rgb_clamped(curr_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + ox9[k], iy + oy9[k], cw, ch, sr, sg, sb);
            d3 = dev_maxf(dev_fabs(rt - sr), dev_maxf(dev_fabs(gt - sg), dev_fabs(bt - sb)));
            min_d3 = dev_minf(min_d3, d3);
            sc = dev_maxf(sr, dev_maxf(sg, sb)) - dev_minf(sr, dev_minf(sg, sb));
            max_c_local = dev_maxf(max_c_local, sc);
        }
        const int oxw[8] = { -2, 2, 0, 0, -4, 4, 0, 0 };
        const int oyw[8] = { 0, 0, -2, 2, 0, 0, -4, 4 };
        #pragma unroll
        for (int k = 0; k < 8; ++k) {
            float sr, sg, sb;
            read_nchw_rgb_clamped(prev_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + oxw[k], iy + oyw[k], cw, ch, sr, sg, sb);
            min_d3 = dev_minf(min_d3, dev_maxf(dev_fabs(rt - sr), dev_maxf(dev_fabs(gt - sg), dev_fabs(bt - sb))));
            read_nchw_rgb_clamped(curr_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + oxw[k], iy + oyw[k], cw, ch, sr, sg, sb);
            min_d3 = dev_minf(min_d3, dev_maxf(dev_fabs(rt - sr), dev_maxf(dev_fabs(gt - sg), dev_fabs(bt - sb))));
        }
        float tc = dev_maxf(rt, dev_maxf(gt, bt)) - dev_minf(rt, dev_minf(gt, bt));
        float target_c = dev_maxf(0.0f, max_c_local + 0.015f);
        if (min_d3 > 0.08f && tc > target_c && tc > 1e-4f) {
            float w_desat = dev_clamp01((min_d3 - 0.08f) / 0.08f);
            float scale_c = 1.0f - w_desat * (1.0f - target_c / tc);
            float yt_c = 0.2126f * rt + 0.7152f * gt + 0.0722f * bt;
            rt = dev_clamp01(yt_c + (rt - yt_c) * scale_c);
            gt = dev_clamp01(yt_c + (gt - yt_c) * scale_c);
            bt = dev_clamp01(yt_c + (bt - yt_c) * scale_c);
            alpha = dev_clamp01(((rt - r0) * vr + (gt - g0) * vg + (bt - b0) * vb) * inv_v2);
            pr = r0 + alpha * vr; pg = g0 + alpha * vg; pb = b0 + alpha * vb;
            perp = dev_maxf(dev_fabs(rt - pr), dev_maxf(dev_fabs(gt - pg), dev_fabs(bt - pb)));
        }
    }

    // Op 2: Posterization-free weak chroma-fringe cleaner.
    // Never snaps across alpha=0.5 (which would posterize moving cel shadows); ONLY gently attenuates
    // weak one-sided colored bleed fringes (alpha < 0.22 or > 0.78) when I0 and I1 have huge chroma
    // contrast (c_diff > 0.24, e.g. saturated maroon vs warm beige) in flat/blurry wakes.
    float c_diff = dev_maxf(
        dev_fabs((r1 - g1) - (r0 - g0)),
        dev_maxf(dev_fabs((r1 - b1) - (r0 - b0)), dev_fabs((g1 - b1) - (g0 - b0)))
    );
    bool straddles_edge = (min_nb_a < 0.16f && max_nb_a > 0.84f);
    if (!is_crisp_1px_edge && !straddles_edge && c_diff > 0.24f && perp < 0.16f * d01 && g_t < 0.18f * d01) {
        float c_w = dev_clamp01((c_diff - 0.24f) / 0.16f)
                  * dev_clamp01((0.18f * d01 - g_t) / (0.10f * d01));
        if (alpha > 0.03f && alpha < 0.22f) {
            float fringe = dev_clamp01((0.22f - alpha) / 0.14f) * c_w * 0.85f;
            float da = -alpha * fringe;
            rt = dev_clamp01(rt + da * vr);
            gt = dev_clamp01(gt + da * vg);
            bt = dev_clamp01(bt + da * vb);
        } else if (alpha > 0.78f && alpha < 0.97f) {
            float fringe = dev_clamp01((alpha - 0.78f) / 0.14f) * c_w * 0.85f;
            float da = (1.0f - alpha) * fringe;
            rt = dev_clamp01(rt + da * vr);
            gt = dev_clamp01(gt + da * vg);
            bt = dev_clamp01(bt + da * vb);
        }
    }

    // Op 3: Curve-following static disoccluded 1D dark-outline recovery.
    // Restores static black anime contours washed out by RIFE's leaked foreground flow in the
    // disoccluded wake, strictly requiring:
    //   (a) (ix, iy) in src_dark is a true 1D dark stroke valley (brighter on BOTH opposite sides,
    //       rejecting solid dark hair masses / step silhouettes);
    //   (b) tracing along the dark contour reaches confirmed static (I0 == I1) ink with static
    //       perpendicular r=1..3 flanks AND bright contrast (rejecting moving lines & flat hair);
    //   (c) It is a washed-out non-saturated smear (never a dark or colored foreground interior).
    float y0 = 0.2126f * r0 + 0.7152f * g0 + 0.0722f * b0;
    float y1 = 0.2126f * r1 + 0.7152f * g1 + 0.0722f * b1;
    float yt = 0.2126f * rt + 0.7152f * gt + 0.0722f * bt;
    float ch0 = dev_maxf(r0, dev_maxf(g0, b0)) - dev_minf(r0, dev_minf(g0, b0));
    float ch1 = dev_maxf(r1, dev_maxf(g1, b1)) - dev_minf(r1, dev_minf(g1, b1));
    float cht = dev_maxf(rt, dev_maxf(gt, bt)) - dev_minf(rt, dev_minf(gt, bt));
    dt0 = dev_maxf(dev_fabs(rt - r0), dev_maxf(dev_fabs(gt - g0), dev_fabs(bt - b0)));
    dt1 = dev_maxf(dev_fabs(rt - r1), dev_maxf(dev_fabs(gt - g1), dev_fabs(bt - b1)));

    int dark_src = -1;
    if (y0 < 0.22f && ch0 < 0.14f && d01 > 0.22f && yt > dev_maxf(0.24f, y0 + 0.16f) && cht < 0.28f && dt1 > 0.24f) {
        dark_src = 0;
    } else if (y1 < 0.22f && ch1 < 0.14f && d01 > 0.22f && yt > dev_maxf(0.24f, y1 + 0.16f) && cht < 0.28f && dt0 > 0.24f) {
        dark_src = 1;
    }
    if (dark_src >= 0) {
        const void* src_dark = (dark_src == 0) ? prev_nchw : curr_nchw;
        float y_dark = (dark_src == 0) ? y0 : y1;
        float occ_r = (dark_src == 0) ? r1 : r0;
        float occ_g = (dark_src == 0) ? g1 : g0;
        float occ_b = (dark_src == 0) ? b1 : b0;
        float occ_rg = occ_r - occ_g, occ_rb = occ_r - occ_b;
        float t_rg = rt - gt, t_rb = rt - bt;
        float occ_chroma = dev_maxf(dev_fabs(occ_rg), dev_fabs(occ_rb));
        bool chroma_matches_occ = (occ_chroma > 0.18f) && (dev_fabs(t_rg - occ_rg) < 0.12f && dev_fabs(t_rb - occ_rb) < 0.12f);

        if (!chroma_matches_occ) {
            const int ax_dx[4] = { 1, 0, 1, 1 };
            const int ax_dy[4] = { 0, 1, 1, -1 };
            int best_ax = 0;
            float best_ay = 1e9f;
            #pragma unroll
            for (int a = 0; a < 4; ++a) {
                float ly = read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + ax_dx[a], iy + ax_dy[a], cw, ch)
                         + read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix - ax_dx[a], iy - ax_dy[a], cw, ch)
                         + read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + 2 * ax_dx[a], iy + 2 * ax_dy[a], cw, ch)
                         + read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix - 2 * ax_dx[a], iy - 2 * ax_dy[a], cw, ch);
                if (ly < best_ay) { best_ay = ly; best_ax = a; }
            }

            // Verify (ix, iy) is a true 1D dark valley in src_dark (brighter on BOTH perpendicular sides),
            // never the boundary of a solid dark hair mass or dark shadow silhouette.
            int p_dx = -ax_dy[best_ax], p_dy = ax_dx[best_ax];
            float side_pos = dev_maxf(
                read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + 2 * p_dx, iy + 2 * p_dy, cw, ch),
                read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix + 3 * p_dx, iy + 3 * p_dy, cw, ch)
            );
            float side_neg = dev_maxf(
                read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix - 2 * p_dx, iy - 2 * p_dy, cw, ch),
                read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, ix - 3 * p_dx, iy - 3 * p_dy, cw, ch)
            );
            bool is_1d_valley = (dev_minf(side_pos, side_neg) > y_dark + 0.22f);

            bool static_anchor = false;
            float step_scale = (cw <= 960) ? 3.0f : ((cw <= 1400) ? 4.0f : 5.0f);
            for (int dir = -1; dir <= 1 && is_1d_valley && !static_anchor; dir += 2) {
                float fx = (float)ix;
                float fy = (float)iy;
                float dx = (float)(dir * ax_dx[best_ax]);
                float dy = (float)(dir * ax_dy[best_ax]);
                float inv_l = dev_rsqrtf(dev_maxf(dx * dx + dy * dy, 1e-6f));
                dx *= inv_l; dy *= inv_l;
                int consec_static = 0;
                for (int st = 0; st < 7; ++st) {
                    float nx = fx + dx * step_scale;
                    float ny = fy + dy * step_scale;
                    float px = -dy, py = dx;
                    float cand_y = 1e9f;
                    float best_cx = nx, best_cy = ny;
                    for (int off_p = -2; off_p <= 2; off_p += 2) {
                        float cx_p = nx + px * (float)off_p;
                        float cy_p = ny + py * (float)off_p;
                        float y_c = read_nchw_luma_clamped(src_dark, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, (int)(cx_p + 0.5f), (int)(cy_p + 0.5f), cw, ch);
                        if (y_c < cand_y) { cand_y = y_c; best_cx = cx_p; best_cy = cy_p; }
                    }
                    if (cand_y > 0.34f) break;
                    float step_dx = best_cx - fx, step_dy = best_cy - fy;
                    float sl2 = step_dx * step_dx + step_dy * step_dy;
                    if (sl2 > 0.25f) {
                        float inv_sl = dev_rsqrtf(sl2);
                        dx = step_dx * inv_sl; dy = step_dy * inv_sl;
                    }
                    fx = best_cx; fy = best_cy;
                    int qx = (int)(fx + 0.5f), qy = (int)(fy + 0.5f);
                    float ar0, ag0, ab0, ar1, ag1, ab1;
                    read_nchw_rgb_clamped(prev_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, qx, qy, cw, ch, ar0, ag0, ab0);
                    read_nchw_rgb_clamped(curr_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, qx, qy, cw, ch, ar1, ag1, ab1);
                    float adiff = dev_maxf(dev_fabs(ar1 - ar0), dev_maxf(dev_fabs(ag1 - ag0), dev_fabs(ab1 - ab0)));
                    float ay0 = 0.2126f * ar0 + 0.7152f * ag0 + 0.0722f * ab0;
                    float ay1 = 0.2126f * ar1 + 0.7152f * ag1 + 0.0722f * ab1;
                    if (adiff < 0.06f && ay0 < 0.28f && ay1 < 0.28f) {
                        bool flanks_static = true;
                        float max_f1 = 0.0f, max_f2 = 0.0f;
                        for (int fr = 1; fr <= 3 && flanks_static; ++fr) {
                            float ffr = (float)fr;
                            int fpx1 = (int)(fx - dy * ffr + 0.5f), fpy1 = (int)(fy + dx * ffr + 0.5f);
                            int fpx2 = (int)(fx + dy * ffr + 0.5f), fpy2 = (int)(fy - dx * ffr + 0.5f);
                            float fr0, fg0, fb0, fr1, fg1, fb1;
                            read_nchw_rgb_clamped(prev_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, fpx1, fpy1, cw, ch, fr0, fg0, fb0);
                            read_nchw_rgb_clamped(curr_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, fpx1, fpy1, cw, ch, fr1, fg1, fb1);
                            float fdiff1 = dev_maxf(dev_fabs(fr1 - fr0), dev_maxf(dev_fabs(fg1 - fg0), dev_fabs(fb1 - fb0)));
                            max_f1 = dev_maxf(max_f1, 0.2126f * fr0 + 0.7152f * fg0 + 0.0722f * fb0);
                            read_nchw_rgb_clamped(prev_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, fpx2, fpy2, cw, ch, fr0, fg0, fb0);
                            read_nchw_rgb_clamped(curr_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, fpx2, fpy2, cw, ch, fr1, fg1, fb1);
                            float fdiff2 = dev_maxf(dev_fabs(fr1 - fr0), dev_maxf(dev_fabs(fg1 - fg0), dev_fabs(fb1 - fb0)));
                            max_f2 = dev_maxf(max_f2, 0.2126f * fr0 + 0.7152f * fg0 + 0.0722f * fb0);
                            if (fdiff1 >= 0.065f || fdiff2 >= 0.065f) {
                                flanks_static = false;
                            }
                        }
                        // Require static continuation to be a real 1D outline (bright on both sides, not flat dark hair).
                        if (flanks_static && dev_minf(max_f1, max_f2) > ay0 + 0.22f) {
                            consec_static += 1;
                            if (consec_static >= 2) {
                                static_anchor = true;
                                break;
                            }
                        } else {
                            consec_static = 0;
                        }
                    } else {
                        consec_static = 0;
                    }
                }
            }

            if (static_anchor) {
                float dr = (dark_src == 0) ? r0 : r1;
                float dg = (dark_src == 0) ? g0 : g1;
                float db = (dark_src == 0) ? b0 : b1;
                float w_rec = dev_clamp01((yt - y_dark - 0.12f) / 0.20f) * 0.90f;
                rt += (dr - rt) * w_rec;
                gt += (dg - gt) * w_rec;
                bt += (db - bt) * w_rec;
            }
        }
    }

    write_nchw_rgb(mid_out_nchw, is_f16, plane_stride, pad_w, r_ch, g_ch, b_ch, x, y, rt, gt, bt);
}

// ============================================================================
// Genuine Anime4K Perceptual & Neural CNN Kernels (FP16 half4 + Shared Mem)
// ============================================================================

// Auto-verified Anime4K v4.0/v3.2 CNN weights (MIT, anime4k-webgpu)
// Packed layout per network (2092 floats = 8368 bytes):
//   [0..108)     Layer 0: 9 taps x 12 floats (col0..col2, col3 is zero)
//   [108..112)   Layer 0 bias: 4 floats
//   [112..1864)  Layers 1..6: 6 x (18 mat4x4 x 16 + 4 bias = 292 floats)
//   [1864..2088) Layer 7: 14 mat4x4 x 16 floats
//   [2088..2092) Layer 7 bias: 4 floats
__constant__ __align__(16) float A4K_CNN_WEIGHTS[3][2092] = {
  { // 0: CNNM
    -0.09991986f, 0.13782342f, -0.031251684f, -0.06356843f, -0.3437488f, 0.05450952f, 0.34347802f, 0.46335372f, 0.08607224f, 0.044988394f, 0.137179f, 0.17976908f,
    -0.024212424f, -0.09278509f, -0.00040907756f, 0.34552294f, -0.13254678f, 0.113105185f, 0.005667946f, -0.00036919137f, -0.06375679f, 0.009184115f, 0.115518734f, -0.115506776f,
    -0.14101827f, 0.023523493f, 0.044094566f, -0.019271746f, -0.44348842f, -0.08818877f, -0.4026149f, -0.21995795f, -0.15880394f, -0.013732858f, -0.020751135f, 0.012719151f,
    0.013001821f, -0.34503505f, 0.39219138f, 0.18792126f, 0.24760444f, -0.016173402f, 0.10154511f, 0.15453082f, -0.058132876f, 0.016784398f, -0.05808539f, -0.11039915f,
    0.37024534f, 0.041440863f, -0.3374568f, -0.44994286f, 0.19555596f, 0.20855539f, -0.27974075f, -0.5372628f, 0.21228147f, -0.0295346f, -0.56700057f, 0.030042822f,
    -0.12940632f, 0.057526f, 0.090682045f, -0.06985033f, -0.13704006f, -0.047685407f, 0.44615674f, -0.48056605f, -0.06166251f, -0.01883519f, 0.2032237f, -0.113287605f,
    0.010856669f, -0.35820737f, 0.16757219f, 0.082619876f, -0.03967303f, 0.038705572f, 0.32652855f, -0.012030017f, 0.015120559f, -0.15314877f, 0.23442009f, 0.09767922f,
    -0.046272673f, -0.17752305f, 0.082018286f, -0.2512824f, 0.58619463f, -0.060903464f, -0.022793597f, 0.077803515f, -0.17025311f, 0.05136993f, 0.029383298f, -0.15475409f,
    -0.11212024f, 0.13378005f, -0.2027488f, 0.08056421f, -0.11176219f, -0.048429377f, -0.08396386f, 0.10507829f, 0.13326839f, 0.0430627f, 0.051362377f, 0.06482755f,
    -0.061233472f, 0.39222646f, 0.029704979f, 0.02586828f, -0.16410656f, -0.40521824f, 0.13121907f, -0.02314597f, 0.105412476f, -0.060401272f, -0.043063477f, -0.13933973f,
    0.12558138f, -0.020861467f, 0.030370515f, 0.13178016f, -0.14220351f, 0.20736893f, 0.003321564f, -0.29241714f, 0.18517321f, 0.29162985f, -0.26783395f, 0.039760686f,
    0.025527012f, -0.067319244f, 0.055004176f, 0.048916563f, 0.12750523f, -0.091435954f, 0.13818842f, 0.36704224f, 0.0839921f, 0.10186618f, -0.17237376f, 0.13282418f,
    -0.1657887f, 0.0131325135f, -0.17222486f, 0.091398895f, -0.12756164f, -0.08437298f, -0.29052997f, 0.3269337f, 0.15870757f, -0.013529402f, -0.0581753f, 0.11802371f,
    0.07099966f, -0.024063632f, 0.31834844f, -0.11183859f, 0.46036887f, -0.07654623f, 0.22923063f, 0.17463821f, 0.10555414f, -0.117430426f, 0.12406777f, -0.011399492f,
    0.028316498f, 0.13684341f, 0.009664087f, 0.2022659f, 0.04953974f, -0.31342217f, -0.6103131f, -0.13605757f, 0.03406955f, -0.39819366f, 0.61176f, -0.46809456f,
    -0.029321073f, 0.46619493f, 0.36700186f, 0.02288561f, 0.11464085f, -0.10931452f, -0.09154022f, 0.07334147f, -0.5609916f, 0.31826234f, -0.011012659f, -0.46719545f,
    -0.056855045f, 0.27037027f, -0.09269696f, -0.563572f, -0.06816116f, -0.22986612f, 0.08693167f, -0.16246101f, 0.09954046f, -0.05374176f, 0.0071916827f, -0.1788692f,
    0.3825241f, -0.1609887f, 0.055204768f, 0.10213068f, 0.0646626f, 0.102358796f, -0.45055822f, 0.20557903f, -0.23337309f, 0.12633002f, -0.19299199f, -0.15085731f,
    -0.13473304f, 0.053790465f, -0.10061193f, -0.13393497f, -0.04264752f, -0.029740738f, -0.07865285f, 0.20883279f, 0.010471527f, -0.033218473f, -0.46157447f, 0.004866583f,
    0.23226471f, -0.059343327f, -0.1439596f, 0.13619648f, 0.013839963f, 0.15930325f, 0.043742355f, 0.17467323f, 0.33772305f, 0.40261495f, -0.08351293f, 0.18129359f,
    -0.12493434f, -0.1875134f, -0.074943796f, -0.0031701606f, -0.037142616f, 0.1667002f, 0.16665547f, -0.011248127f, 0.0071619414f, 0.0034872112f, 0.120318964f, -0.09625579f,
    0.14917047f, -0.16310586f, 0.07231737f, 0.30447328f, 0.093798615f, 0.17074613f, -0.08780678f, -0.012520207f, 0.118534856f, 0.027508778f, -0.2778478f, -0.19509242f,
    -0.34137097f, 0.32000312f, -0.22027159f, 0.337515f, 0.16220862f, 0.108993016f, 0.14070526f, 0.12784284f, -0.14325632f, -0.1467453f, -0.27502358f, 0.09370837f,
    0.11821083f, -0.012266484f, -0.2100548f, 0.4707502f, -0.06766648f, 0.58165014f, -0.2512279f, -0.33783755f, 0.1318925f, -0.04346277f, 0.15454485f, 0.044500057f,
    -0.05683207f, 0.0051946463f, -0.108000524f, 0.10133204f, -0.50763863f, 0.007308442f, 0.8542404f, 0.28387356f, 0.022709515f, 0.294523f, -0.3822472f, 0.66166407f,
    0.01404485f, 0.031282708f, -0.26756814f, -0.123147786f, -0.36455178f, 0.3470555f, -0.045303088f, -0.03170764f, -0.15802494f, -0.0019141496f, -0.25939587f, -0.23875342f,
    0.130428f, 0.03954273f, -0.17985536f, 0.105145946f, 0.15804817f, 0.12551713f, 0.28371975f, -0.085748516f, 0.0060625463f, 0.2443924f, -0.017692259f, -0.20214005f,
    -0.09584515f, -0.012805372f, -0.13942227f, 0.16143198f, 0.12942013f, 0.41785547f, 0.046071563f, 0.7030026f, 0.10499644f, -0.20566013f, -0.031321276f, 0.27830327f,
    -0.081274964f, -0.14562319f, 0.27200526f, -0.20491314f, 0.012910989f, 0.024201397f, 0.04816258f, 0.21297328f, -0.22015952f, -0.44160756f, -0.056035373f, 0.33824417f,
    -0.31645304f, 0.15469243f, 0.053187452f, -0.20989445f, -0.046550367f, 0.033185404f, 0.33337244f, 0.12853645f, 0.23520172f, -0.05909214f, 0.0861368f, 0.10706329f,
    -0.07058717f, -0.11759937f, -0.18594047f, 0.080006264f, -0.055425353f, -0.12506317f, 0.15729053f, -0.0915004f, 0.042516407f, 0.14844789f, 0.16533111f, 0.13502933f,
    -0.0655417f, -0.057256397f, 0.076713726f, -0.23448966f, 0.12855926f, 0.014219275f, 0.051761385f, 0.053433083f, -0.2446715f, -0.4008074f, 0.19603717f, -0.1796951f,
    0.14777803f, 0.15524907f, 0.043158617f, -0.06996876f, 0.19210646f, -0.2144364f, -0.47020787f, -0.4207906f, -0.18074386f, -0.2163903f, 0.0030754965f, 0.36799973f,
    -0.3837698f, -0.0022661497f, -0.37276733f, -0.28934997f, -0.018297346f, -0.080951825f, -0.062163066f, -0.08050014f, 0.31543177f, 0.23095237f, -0.06692611f, -0.5867763f,
    0.003622504f, 0.17948842f, -0.14627707f, 0.1745016f, -0.052964583f, -0.15551159f, 0.05644786f, -0.012665164f, 0.13107763f, 0.11369179f, -0.09452995f, -0.11973403f,
    -0.2694661f, -0.115382135f, 0.3073268f, -0.067228466f, -0.25511482f, -0.13922207f, 0.36758214f, -0.18821828f, -0.022617863f, 0.20333402f, -0.11125889f, 0.3552245f,
    -0.013346653f, -0.099095374f, -0.25100616f, 0.35521755f, 0.011012409f, -0.13675085f, 0.25642f, -0.34851208f, -0.23184675f, 0.18012202f, 0.57654136f, 0.103173524f,
    -0.16461405f, 0.038177088f, 0.1234096f, 0.013202029f, -0.19033363f, 0.07469178f, -0.017948546f, 0.15287702f, -0.05340533f, 0.23797482f, 0.20351392f, -0.05333351f,
    -0.12181174f, -0.23363493f, -0.20696607f, 0.109941036f, -0.11519453f, 0.13842066f, -0.10687832f, 0.29040006f, 0.022218632f, 0.031238724f, 0.2685182f, 0.15300068f,
    0.22985318f, -0.3103802f, -0.22916415f, 0.25238806f, -0.11690287f, -0.1947488f, 0.118020535f, 0.07814263f, -0.06335474f, -0.007870727f, 0.076106325f, 0.094677486f,
    -0.16776285f, -0.006570437f, -0.29589584f, 0.41413507f, 0.43607962f, -0.36456433f, -0.123776875f, -0.16634953f, -0.091190875f, 0.13035081f, 0.28627968f, 0.27249968f,
    0.12356344f, -0.008616177f, 0.09599816f, -0.006144557f, -0.23490307f, 0.3013123f, 0.14153156f, 0.21837278f, 0.060364585f, 0.37860224f, 0.039182413f, -0.22805426f,
    -0.089910224f, -0.06817697f, -0.2684275f, -0.12528503f, 0.036934495f, -0.07826616f, 0.06559976f, -0.08253646f, 0.13489649f, 0.06237663f, 0.126376f, 0.21194184f,
    -0.12534817f, 0.21225189f, -0.27818045f, -0.3070443f, -0.006957577f, -0.025105853f, 0.12100924f, -0.06916452f, 0.23081483f, 0.1802756f, -0.18995638f, 0.16603014f,
    -0.2904096f, -0.25292823f, -0.21834068f, 0.13719653f, 0.017209655f, 0.10757137f, 0.21414296f, -0.30885983f, 0.10467716f, -0.2184891f, 0.100061476f, -0.1527528f,
    0.2100472f, -0.25768545f, -0.22329919f, -0.29153427f, -0.06983842f, -0.103854865f, -0.051384352f, 0.14629121f, 0.0059623295f, -0.26060802f, 0.32115817f, 0.021025505f,
    0.09783085f, -0.15865178f, 0.1473021f, -0.24977303f, -0.033508282f, 0.17480391f, -0.091310136f, 0.09870876f, 0.10504043f, -0.06105686f, 0.013493489f, -0.11278855f,
    0.14875248f, -0.14859414f, 0.19377062f, -0.17456068f, 0.101288855f, -0.1113682f, -0.48944646f, 0.1018565f, -0.037392337f, 0.08539691f, 0.1751306f, -0.15428723f,
    -0.059375558f, 0.027663672f, 0.051804014f, -0.049813222f, 0.118846565f, -0.19869871f, -0.037388258f, 0.08456728f, -0.11662527f, -0.43818352f, -0.093285345f, 0.038507205f,
    -0.051991668f, 0.21008292f, 0.10792365f, 0.2020924f, 0.057021596f, 0.09460527f, 0.0016551288f, -0.0015957063f, 0.11062174f, -0.2639232f, -0.060295466f, -0.3217331f,
    -0.050545212f, 0.30989558f, 0.30906132f, 0.030323273f, 0.028986752f, 0.037429404f, 0.20855664f, -0.19848943f, 0.034687653f, -0.09599135f, -0.06250494f, -0.13215867f,
    -0.010391146f, 0.07657845f, 0.44491258f, 0.0435906f, 0.0075931503f, 0.42632654f, 0.47022533f, 0.34737435f, -0.15452717f, -0.14613411f, -0.45231065f, 0.12094409f,
    0.0067911847f, 0.057501152f, 0.09876979f, 0.044946447f, -0.15607435f, 0.2293058f, -0.09520331f, 0.012836732f, -0.15282455f, 0.26437718f, -0.1685477f, -0.13211122f,
    -0.055801593f, -0.016778728f, -0.34478986f, -0.23228309f, 0.12300962f, -0.13235827f, -0.13987203f, -0.16550972f, 0.13161735f, -0.09039346f, -0.033475474f, -0.23686698f,
    0.1514885f, 0.20977421f, 0.031431954f, -0.0049226107f, 0.090661936f, 0.15288061f, -0.03316583f, 0.09646573f, -0.32651708f, 0.18825398f, -0.15777239f, 0.17572704f,
    0.112157226f, -0.08712878f, 0.23453182f, 0.1043877f, -0.14686783f, 0.28682423f, -0.086443506f, 0.059457052f, -0.31530112f, -0.2700583f, -0.06028952f, -0.070416875f,
    0.18053482f, 0.16653341f, 0.25215197f, 0.061915852f, -0.20122242f, 0.076313145f, -0.0988483f, 0.094337784f, -0.35436687f, 0.3762327f, -0.07809558f, 0.3055848f,
    0.10425242f, -0.17087407f, 0.030301496f, -0.13911743f, 0.01630275f, 0.24247427f, -0.006474477f, 0.03842641f, -0.008952847f, -0.0058945753f, -0.08097229f, 0.020968592f,
    -0.2237721f, -0.0064096362f, -0.31808427f, 0.73477733f, 0.015353088f, 0.23983319f, 0.14967978f, -0.34920225f, -0.07456269f, 0.093151815f, -0.14331086f, -0.24586205f,
    -0.14183366f, 0.06401045f, -0.22044073f, 0.29932275f, -0.07968509f, -0.3349146f, 0.16529128f, 0.08443499f, 0.4095855f, -0.17120704f, 0.17425705f, 0.15298946f,
    0.2981273f, 0.2212369f, 0.10392389f, -0.28775454f, -0.065247655f, -0.15255849f, 0.13094437f, 0.18685219f, 0.015706737f, -0.17755036f, 0.2622526f, 0.112057306f,
    -0.15876788f, -0.38466996f, -0.33700845f, -0.031711742f, -0.023320962f, -0.3145249f, -0.21223734f, -0.1314596f, -0.1888095f, -0.046370104f, 0.09000896f, -0.0046378844f,
    -0.31127506f, 0.31304324f, -0.03965752f, 0.03649018f, -0.029851055f, 0.05801377f, 0.00040150844f, -0.04422069f, 0.18019931f, 0.14415511f, -0.09845236f, 0.21895434f,
    -0.013932474f, -0.046454947f, -0.3403935f, -0.006705289f, -0.34878647f, -0.5129283f, 0.060250953f, -0.16354133f, 0.20644619f, 0.08732273f, -0.24118888f, 0.24455065f,
    0.24449423f, 0.44103387f, 0.22455928f, 0.25738943f, -0.26914698f, -0.21309987f, 0.08386486f, 0.021484816f, -0.057454903f, -0.4121922f, 0.022661546f, 0.37178272f,
    0.03331408f, 0.05044008f, 0.04324371f, 0.20727943f, 0.2432641f, 0.076906696f, -0.20858039f, 0.012439015f, -0.19335061f, 0.09217451f, 0.1968369f, -0.19435833f,
    -0.16960496f, 0.24616167f, 0.37977478f, 0.14324574f, -0.011531225f, -0.11312143f, -0.18141079f, -0.23843932f, 0.0086012175f, -0.3564491f, -0.12639481f, 0.009799298f,
    -0.29120612f, 0.23756824f, 0.18035695f, -0.087133996f, -0.10081239f, 0.29191494f, 0.10434693f, 0.08970636f, 0.008997759f, 0.104756236f, 0.039641086f, 0.02323888f,
    -0.11627765f, 0.023693223f, -0.30801758f, -0.120208986f, 0.05086147f, 0.18498175f, 0.15595439f, -0.09877306f, 0.101321675f, -0.2929976f, 0.38810417f, 0.5605376f,
    -0.04073937f, 0.030110704f, -0.18147062f, -0.09833952f, 0.01927733f, 0.15335669f, -0.15384074f, -0.110595055f, -0.054297395f, -0.077522054f, 0.07918369f, -0.068480626f,
    0.23263514f, -0.11719232f, 0.2903209f, -0.007503795f, -0.020222448f, -0.17790157f, -0.15600762f, -0.08741775f, 0.12529704f, 0.25548857f, -0.04585447f, -0.10255033f,
    0.18350503f, -0.29593533f, 0.0868933f, 0.027004737f, -0.14958654f, -0.006238835f, -0.2928948f, 0.1988557f, -0.17057803f, 0.12524141f, 0.13978264f, -0.019280292f,
    0.05967142f, -0.07790818f, -0.5893818f, -0.022845713f, -0.08596779f, 0.07875358f, -0.03316667f, -0.4369282f, 0.19195688f, -0.060883682f, -0.25897828f, 0.07063324f,
    0.090833396f, 0.003422883f, 0.109534174f, 0.031180874f, -0.05017118f, 0.022862168f, -0.270113f, -0.057831235f, 0.53920543f, -0.10252776f, -0.091807485f, 0.004294343f,
    -0.18494242f, -0.119284816f, 0.3821897f, 0.07777979f, 0.15568028f, -0.2854859f, -0.22441281f, -0.049155876f, -0.15292497f, 0.21895619f, -0.095677756f, 0.15210424f,
    0.001643022f, -0.026176987f, 0.048463076f, -0.4824009f, 0.007215129f, 0.17074333f, 0.053930074f, -0.027014816f, -0.17180431f, -0.15163863f, -0.0012122132f, -0.18934256f,
    -0.08294297f, -0.24580221f, -0.46552867f, -0.27923223f, 0.4092668f, 0.06288688f, -0.1602188f, -0.0030876845f, 0.111870885f, 0.03317145f, 0.14155298f, 0.20328505f,
    -0.05104131f, 0.13979794f, 0.018966835f, -0.07238511f, 0.05493792f, -0.14975783f, -0.10293237f, -0.21985306f, 0.49054706f, 0.18288186f, -0.26925826f, 0.35845932f,
    0.3747799f, -0.096748486f, -0.17139742f, 0.25289854f, -0.17421168f, -0.018461818f, 0.09747162f, 0.01660535f, -0.20580359f, 0.56189656f, 0.17151354f, -0.26347768f,
    0.28350568f, -0.21486014f, -0.44330928f, -0.008981037f, 0.10169985f, -0.18244018f, 0.04760736f, 0.41017643f, -0.09468786f, -0.024218475f, 0.103733875f, -0.22540338f,
    0.10630112f, 0.3677178f, -0.104170956f, 0.057317447f, 0.21764882f, 0.0789158f, -0.22041337f, 0.15065216f, 0.11633995f, -0.008195114f, -0.14501533f, 0.07168025f,
    0.058413275f, 0.055995367f, 0.09362145f, -0.13827963f, 0.13760869f, 0.040319785f, 0.038895044f, 0.2675253f, -0.087339684f, 0.1412073f, -0.17166458f, -0.2312994f,
    -0.059377354f, -0.02055341f, 0.07234869f, -0.015452986f, -0.29012984f, -0.13150147f, 0.31015614f, 0.05992291f, -0.050289866f, 0.14845313f, -0.09608898f, 0.27913308f,
    0.060307387f, -0.04160452f, 0.035932682f, -0.08137563f, -0.07999419f, 0.11818284f, -0.27512288f, 0.21948813f, 0.12916058f, -0.21759962f, -0.33868533f, 0.021636661f,
    0.053470243f, 0.1412425f, 0.043395396f, -0.26751056f, -0.01689101f, -0.2623835f, 0.010809152f, 0.062962815f, -0.20692012f, -0.1677863f, -0.23313859f, -0.17402615f,
    -0.08204112f, -0.23672083f, -0.0064437394f, -0.13200696f, -0.056692924f, -0.02708657f, 0.12536962f, 0.004428919f, 0.14137582f, 0.15404348f, -0.105753876f, 0.047957454f,
    0.15734316f, 0.16562423f, -0.010160829f, -0.06602983f, 0.025653997f, -0.10877775f, -0.31258908f, 0.18841636f, -0.36005193f, 0.1816357f, -0.34537643f, -0.0741087f,
    0.4663994f, 0.0065186517f, 0.08109033f, 0.2976773f, -0.35774228f, -0.041366056f, -0.37852773f, 0.050565656f, 0.04392313f, 0.11316681f, -0.14421389f, 0.17985669f,
    -0.1651274f, -0.5656209f, -0.124100484f, 0.42774054f, -0.1153939f, 0.16829851f, 0.2025612f, 0.054007456f, -0.06868256f, -0.56935954f, -0.12227961f, 0.17688861f,
    0.34041f, 0.499f, 0.15234196f, 0.21353458f, -0.2732667f, -0.049950935f, 0.03550811f, -0.21051687f, 0.2609023f, 0.016438454f, -0.29874632f, 0.37994128f,
    0.049288407f, -0.31126305f, 0.029235512f, -0.012256015f, -0.0046853204f, 0.15391374f, -0.040689662f, 0.20186873f, -0.08137621f, 0.35905558f, 0.23733845f, 0.21794793f,
    -0.066420384f, 0.029600656f, -0.31421044f, -0.050773863f, -0.06260773f, 0.04634221f, -0.10948491f, -0.045498934f, -0.082953f, -0.025837064f, -0.09928303f, -0.14300232f,
    0.275064f, 0.07793617f, 0.22240888f, 0.06637834f, -0.4382666f, -0.2932182f, -0.27243167f, -0.14221182f, 0.5695728f, 0.20719238f, 0.5575927f, 0.40816882f,
    -0.18510929f, -0.15052167f, 0.25277212f, 0.06804461f, 0.016387f, 0.20310035f, 0.2903229f, -0.0615877f, -0.28987274f, -0.11942605f, 0.013498961f, 0.3184152f,
    0.29543474f, -0.042830903f, -0.018111207f, -0.13263674f, 0.25749087f, 0.0053866603f, -0.09391162f, -0.06129529f, -0.094091184f, -0.07419633f, 0.0013858611f, 0.012000353f,
    -0.062903f, -0.0204224f, -0.12113313f, 0.017942557f, -0.073379934f, 0.052201986f, 0.35864577f, 0.023564404f, 0.100115694f, 0.19451359f, 0.23252094f, 0.19506809f,
    -0.12470779f, 0.0027281935f, -0.17488572f, -0.018721964f, -0.15159339f, 0.18457152f, 0.057712987f, -0.08191495f, 0.19735703f, 0.07326743f, -0.28563106f, 0.01642815f,
    0.068062514f, 0.28356665f, 0.07377898f, 0.42776972f, 0.28725025f, -0.13045293f, -0.17525704f, -0.05885591f, -0.16676305f, -0.2555945f, -0.10078422f, -0.053032875f,
    0.084470876f, 0.06460686f, 0.13824362f, -0.05231353f, 0.22637829f, -0.028969254f, 0.1968254f, -0.13331996f, 0.038017053f, -0.008854481f, -0.2031639f, 0.09237089f,
    -0.3821112f, 0.1108527f, -0.11029933f, -0.24542028f, 0.22416145f, -0.031492114f, -0.19144306f, -0.0996271f, 0.10776744f, 0.16363445f, 0.14656505f, -0.3737814f,
    -0.06642015f, 0.5616549f, -0.008412252f, -0.37266847f, 0.12506576f, -0.15329036f, 0.037538245f, -0.10810259f, 0.01706349f, 0.1813702f, 0.035651788f, -0.012786579f,
    -0.4023338f, -0.2098614f, -0.18285121f, -0.02727653f, 0.26107362f, 0.041306913f, -0.036515504f, -0.045217298f, -0.39958602f, -0.21229339f, -0.021053292f, -0.13427502f,
    0.36178818f, 0.20934913f, 0.1500852f, 0.2634554f, 0.07794611f, -0.25937587f, -0.06822529f, -0.056336135f, 0.094220124f, 0.21588847f, -0.0455218f, -0.10968329f,
    -0.08068449f, -0.31366697f, 0.07799637f, 0.24252681f, 0.23963861f, 0.13715535f, 0.010329345f, 0.09094301f, -0.20975718f, -0.12550138f, 0.14453574f, -0.0020878632f,
    -0.07153068f, 0.3249998f, -0.056577377f, 0.18166828f, 0.37204072f, 0.17018336f, 0.3752895f, 0.32178587f, 0.2571982f, -0.27258632f, -0.25971004f, -0.40536007f,
    -0.3243907f, -0.06300621f, -0.09398436f, -0.19549188f, 0.14906861f, 0.061537784f, -0.055284478f, 0.11281728f, 0.12964857f, 0.09979093f, -0.1810159f, -0.4104283f,
    0.05807971f, -0.056371246f, 0.08072554f, 0.18479007f, -0.048888464f, -0.0561434f, 0.030690912f, -0.030496685f, 0.15332128f, 0.027258258f, 0.14900503f, -0.15982795f,
    0.17021236f, -0.51046044f, -0.15287271f, -0.058167327f, 0.51826185f, -0.34817994f, 0.004513167f, 0.05395769f, 0.1990321f, -0.049979225f, 0.11391989f, -0.16062729f,
    0.033682905f, 0.019728886f, 0.19931756f, 0.17381927f, 0.2585768f, -0.2124572f, -0.014632459f, 0.39779893f, -0.1146207f, -0.2396625f, 0.08960277f, 0.38345298f,
    0.25497693f, 0.11692859f, -0.14207517f, 0.12667973f, -0.14911255f, 0.08910706f, 0.16136818f, 0.03914566f, 0.24204038f, -0.03607149f, -0.4571109f, 0.10802461f,
    -0.0021356856f, 0.00885878f, 0.22297303f, 0.2367231f, 0.045177583f, 0.11120606f, -0.009971904f, -0.059262395f, 0.24565999f, -0.2261384f, 0.47373205f, 0.024613412f,
    -0.10923052f, 0.039027315f, -0.42707404f, -0.3783373f, 0.3544573f, -0.5468578f, -0.27599156f, -0.09455918f, 0.18760219f, -0.19082001f, 0.030565469f, 0.20589156f,
    0.1973198f, -0.03433863f, 0.059960485f, 0.045642868f, 0.1819595f, -0.14460869f, 0.1286175f, 0.2067575f, -0.042632047f, -0.11842967f, -0.11224446f, -0.18764776f,
    -0.19563004f, 0.027425969f, 0.24056377f, 0.5949649f, 0.055027682f, 0.16331595f, -0.2608588f, 0.12545955f, 0.4588985f, 0.03642909f, 0.22187738f, 0.45190734f,
    -0.001210133f, -0.057651415f, -0.061199043f, 0.11935476f, -0.049561135f, 0.27509886f, 0.13778673f, -0.124914035f, -0.02257459f, 0.27705106f, 0.044165276f, -0.26521233f,
    0.05982374f, -0.2824302f, 0.3171142f, 0.08430561f, -0.10155528f, 0.16182268f, -0.09183147f, -0.19447176f, 0.3295707f, -0.50616395f, -0.036964044f, 0.23166709f,
    -0.0232342f, 0.07299799f, -0.18038079f, -0.13672702f, -0.108305976f, 0.15024792f, -0.19531927f, 0.0870979f, -0.26488534f, 0.19481428f, 0.10737945f, -0.14573483f,
    -0.33094683f, 0.24155116f, -0.09850332f, 0.2797003f, -0.24089853f, 0.19506595f, 0.4799156f, -0.058313113f, 0.36212957f, -0.44844806f, 0.23864488f, 0.15477742f,
    -0.07795971f, -0.0033861927f, -0.11216164f, 0.033454563f, -0.25893036f, 0.23793478f, -0.15769425f, -0.00033481256f, 0.05772507f, -0.1640253f, -0.13499664f, -0.20460358f,
    -0.024399966f, 0.14966168f, -0.090857334f, -0.039677754f, 0.00036956606f, -0.24236615f, -0.053542696f, -0.0049544116f, 0.026651502f, 0.39019194f, -0.2742246f, -0.061242323f,
    -0.016323274f, -0.036179908f, 0.029965919f, 0.11151491f, -0.00016685206f, -0.29573023f, 0.17996423f, -0.20145437f, 0.1324275f, -0.18442132f, -0.24618152f, 0.061780427f,
    -0.02770517f, 0.28452995f, 0.39804098f, -0.1174389f, -0.025068847f, -0.053328387f, -0.27053785f, 0.26866457f, -0.09866204f, 0.057677213f, 0.01850112f, -0.18014707f,
    -0.13319959f, -0.14411181f, -0.26355243f, -0.022209354f, -0.05062645f, -0.036771543f, 0.13294417f, -0.18458557f, -0.046194963f, 0.038230438f, -0.08993043f, -0.07236354f,
    0.11031123f, -0.16504908f, -0.09517036f, -0.16459833f, -0.5279925f, 0.12686682f, -0.05726125f, 0.055361677f, 0.31593755f, 0.027328093f, 0.001839602f, 0.30581662f,
    0.08608678f, 0.03168437f, 0.007713377f, -0.26140293f, -0.1268983f, 0.13395861f, -0.069848835f, -0.24080403f, 0.018839337f, -0.049821075f, -0.21461345f, -0.14168301f,
    -0.0872339f, 0.47096667f, 0.022512507f, 0.14860632f, 0.06293673f, 0.22462969f, 0.045494985f, 0.021673543f, 0.18227446f, -0.2956555f, 0.08010543f, -0.01919729f,
    -0.012190269f, 0.241983f, -0.046537094f, -0.40094566f, -0.3853647f, 0.1081711f, -0.16926058f, 0.16138376f, -0.14854589f, -0.17625804f, -0.10849075f, 0.221543f,
    0.099971965f, 0.13901573f, 0.29464146f, 0.020068526f, 0.054358527f, -0.10351705f, -0.0062914286f, 0.24127026f, -0.16914125f, 0.12729423f, -0.18377453f, -0.6452375f,
    0.12603393f, -0.10986093f, 0.2314103f, 0.16915044f, -0.13619255f, -0.09349073f, 0.20594226f, -0.34507084f, 0.19077192f, 0.052500796f, 0.07185645f, 0.029082738f,
    -0.015576321f, 0.08254907f, -0.5501743f, -0.38495848f, 0.09300796f, -0.079218306f, 0.46825135f, -0.08735625f, 0.06321122f, 0.16234867f, 0.042932414f, -0.013057422f,
    0.09697148f, 0.23457524f, 0.19417483f, -0.16804664f, 0.18379296f, 0.17770062f, -0.050235f, -0.059676602f, 0.011169491f, 0.032399546f, 0.138099f, 0.023857072f,
    -0.22753362f, -0.08612073f, 0.33140692f, 0.08699529f, -0.18788953f, -0.056579117f, -0.12905197f, -0.06694621f, 0.054559365f, 0.15031597f, -0.13430363f, 0.021646025f,
    0.14884405f, -0.0694291f, 0.26149413f, 0.11270503f, 0.17876762f, -0.09637848f, 0.11285323f, 0.2004893f, 0.1317187f, -0.036162686f, 0.17958368f, -0.069625f,
    0.28760737f, -0.12505141f, 0.12760694f, 0.047717955f, -0.16811855f, -0.16340709f, 0.13278298f, -0.08403954f, -0.21917523f, 0.079711854f, -0.28642535f, 0.2822416f,
    0.03001489f, -0.014772918f, -0.3487396f, 0.10597145f, -0.013841082f, 0.17034237f, 0.10810282f, -0.08089695f, -0.22184245f, -0.59067357f, 0.44113398f, 0.13045649f,
    -0.29906932f, 0.013923749f, 0.2031124f, -0.11846688f, -0.13953634f, 0.08003455f, -0.10164494f, -0.21218559f, 0.10563715f, 0.31033117f, -0.075903505f, 0.047310907f,
    -0.37824214f, -0.14506383f, 0.11866701f, -0.21384487f, -0.1353849f, 0.19258606f, 0.063908584f, -0.2043788f, 0.27244982f, 0.1665306f, -0.29357895f, -0.22441709f,
    0.18514316f, -0.17840464f, 0.20986097f, 0.14351055f, -0.057732623f, 0.42166704f, -0.23182064f, -0.4957248f, -0.34830126f, 0.109066755f, -0.28285867f, -0.048280068f,
    -0.12290918f, 0.04291651f, -0.047484186f, -0.03702595f, 0.23047262f, 0.09398974f, 0.022467108f, 0.08271034f, 0.3066665f, -0.54077f, 0.057771873f, 0.23194093f,
    -0.17731948f, -0.3175927f, 0.1452728f, 0.09396786f, -0.16433562f, -0.01833653f, -0.22345604f, -0.04161193f, -0.14827462f, 0.18544114f, -0.15544125f, -0.06179007f,
    0.16989979f, -0.20985202f, 0.16391534f, -0.09447268f, -0.053878862f, -0.21034616f, 0.023831524f, 0.19772215f, 0.31647214f, 0.0126534775f, -0.19130844f, -0.049282108f,
    -0.21446131f, 0.067189045f, 0.09117449f, -0.25548774f, 0.12109098f, 0.22009392f, -0.3924665f, -0.13340388f, -0.16096684f, -0.18495405f, 0.10410178f, 0.0015673033f,
    -0.00183498f, -0.044303037f, -0.062745355f, -0.090802394f, 0.043269135f, 0.06924481f, -0.21367405f, -0.14619029f, 0.11555763f, -0.20292862f, 0.5799557f, 0.14739846f,
    -0.21030277f, -0.09578802f, 0.013482288f, -0.21484336f, 0.12995781f, 0.40431052f, -0.3347856f, -0.18183486f, 0.15550353f, -0.04402301f, 0.4603779f, 0.14874357f,
    -0.07694621f, -0.053523075f, -0.19607326f, -0.10850742f, -0.2347211f, 0.2697403f, -0.0634794f, -0.17925987f, 0.17231455f, 0.24999185f, -0.5208536f, -0.10491828f,
    -0.233575f, 0.52950364f, 0.0038063182f, -0.1380038f, 0.022935199f, 0.19369157f, 0.14586553f, 0.1938704f, -0.10245223f, 0.34150192f, 0.25862157f, -0.20165509f,
    0.5597771f, 0.114510864f, -0.122526556f, -0.04010975f, 0.1704679f, -0.23335956f, -0.16771887f, -0.03783455f, -0.056995615f, 0.24153493f, -0.08082429f, -0.24210933f,
    -0.103466526f, 0.15278348f, -0.30526164f, -0.080755696f, 0.103505425f, 0.15862796f, 0.14696524f, -0.008358076f, -0.09180311f, -0.12505089f, 0.28052542f, -0.13551563f,
    0.07528779f, -0.09636086f, -0.10369617f, 0.23656134f, -0.25752836f, 0.099439755f, -0.30716348f, 0.035077725f, 0.023509016f, 0.23106368f, 0.05277125f, 0.34910464f,
    0.088015385f, 0.26995596f, 0.1390645f, -0.40671825f, 0.18096298f, -0.100688554f, 0.5492049f, 0.2482101f, 0.41411775f, -0.107200556f, -0.13813478f, 0.13768874f,
    0.27137747f, 0.06313619f, -0.08522967f, 0.03218302f, -0.03166121f, -0.3415683f, -0.52242f, -0.1741813f, -0.36956537f, 0.179129f, -0.09742935f, -0.11696616f,
    -0.07975504f, 0.17964838f, 0.37122533f, 0.16064765f, 0.14309953f, 0.29473078f, 0.0926391f, -0.22333665f, 0.34612748f, -0.3387473f, 0.0077308523f, -0.07239449f,
    0.18522519f, -0.21297298f, 0.11493978f, 0.16117814f, -0.17402779f, 0.10023144f, 0.11712206f, 0.031971734f, 0.18713303f, 0.08736295f, 0.013007052f, -0.06943139f,
    -0.20102951f, -0.010721135f, -0.2562522f, 0.34877458f, -0.13732676f, -0.40258047f, 0.25824392f, 0.15720639f, 0.044494305f, 0.3296108f, 0.0017603852f, 0.09362289f,
    0.38839245f, 0.40015858f, -0.13395199f, -0.044521853f, -0.56266373f, 0.251378f, 0.5005789f, -0.13106057f, -0.18491416f, -0.046887f, 0.067797676f, -0.14694957f,
    0.013687534f, -0.08185164f, -0.04755438f, 0.290178f, -0.08837163f, -0.065234736f, -0.034704313f, 0.0f, 0.021405501f, 0.013663729f, 0.019249594f, 0.0f,
    0.05328863f, 0.03580334f, 0.046457592f, 0.0f, -0.12216048f, 0.022547891f, 0.016400825f, 0.0f, 0.061996464f, 0.05631466f, 0.06808407f, 0.0f,
    -0.005013109f, -0.0044589997f, -0.032367796f, 0.0f, 0.016481603f, 0.13721058f, 0.14924648f, 0.0f, 0.020035887f, -0.07250003f, -0.08034037f, 0.0f,
    0.24078514f, 0.081361525f, 0.053420708f, 0.0f, -0.009353794f, -0.051077116f, -0.058007747f, 0.0f, -0.14071098f, 0.01035966f, 0.005308949f, 0.0f,
    -0.1489842f, -0.06711817f, -0.05552926f, 0.0f, -0.13002375f, 0.012733757f, 0.017821986f, 0.0f, 0.17767483f, 0.20204604f, 0.1751779f, 0.0f,
    0.12804912f, 0.07381453f, 0.05655911f, 0.0f, 0.17044514f, 0.07301451f, 0.06523978f, 0.0f, -0.1170986f, -0.05130371f, -0.027939914f, 0.0f,
    -0.16645707f, -0.121526904f, -0.09471366f, 0.0f, -0.04143118f, 0.026693767f, 0.034615446f, 0.0f, -0.084318705f, -0.064990036f, -0.054324172f, 0.0f,
    0.12094524f, 0.09518409f, 0.07387219f, 0.0f, 0.062216382f, 0.053228356f, 0.031372335f, 0.0f, 0.072797105f, 0.026258165f, 0.009804673f, 0.0f,
    0.120719045f, 0.073281154f, 0.056623302f, 0.0f, -0.11141495f, -0.11566289f, -0.10398725f, 0.0f, -0.0651895f, -0.06820691f, -0.054204144f, 0.0f,
    -0.032746475f, -0.008849683f, -0.007610222f, 0.0f, -0.024655705f, -0.048778858f, -0.041144755f, 0.0f, 0.058090195f, 0.07538767f, 0.059722915f, 0.0f,
    0.044788487f, 0.04212742f, 0.027502589f, 0.0f, 0.04892866f, 0.015416752f, 0.008312418f, 0.0f, -0.011864114f, -0.0074752793f, -0.0060824654f, 0.0f,
    0.043446552f, 0.061971307f, 0.05758086f, 0.0f, -0.06379154f, -0.053758245f, -0.047204215f, 0.0f, 0.016307736f, 0.03423424f, 0.030179083f, 0.0f,
    0.041445345f, 0.03843772f, 0.033059113f, 0.0f, -0.003803544f, 0.0008906116f, -0.00059585314f, 0.0f, 0.102071285f, 0.11485224f, 0.10007254f, 0.0f,
    -0.074306004f, -0.08803551f, -0.07972321f, 0.0f, -0.030704215f, -0.021514274f, -0.009049376f, 0.0f, 0.0066058086f, 0.0011408008f, 0.0016199006f, 0.0f,
    -0.03916473f, -0.042929266f, -0.04018418f, 0.0f, -0.03153446f, -0.039413508f, -0.034767237f, 0.0f, 0.113516055f, 0.12577052f, 0.113335624f, 0.0f,
    0.02655948f, 0.041905303f, 0.03861737f, 0.0f, 0.048471425f, 0.049788587f, 0.050447535f, 0.0f, 0.12092813f, 0.13564217f, 0.12613249f, 0.0f,
    -0.0023508538f, 0.0012828974f, 0.0028730957f, 0.0f, 0.0084758485f, 0.008800083f, 0.008206044f, 0.0f, -0.056123603f, -0.06610845f, -0.060320783f, 0.0f,
    -0.081793964f, -0.101638645f, -0.096699014f, 0.0f, -0.04402356f, -0.04177539f, -0.03829645f, 0.0f, 0.10676299f, 0.118409514f, 0.10618478f, 0.0f,
    -0.05880252f, -0.06488367f, -0.06432695f, 0.0f, 0.019221924f, 0.017602798f, 0.017413978f, 0.0f, -0.07512528f, -0.080483615f, -0.066218294f, 0.0f,
    -0.010478934f, -0.008364784f, -0.010246552f, 0.0f
  },
  { // 1: CNNSoftM
    -0.073079124f, 0.11507942f, 0.028201895f, -0.021776304f, -0.25251916f, -0.08662003f, 0.38814726f, 0.4146095f, 0.06326891f, 0.01635252f, 0.06423356f, 0.13488062f,
    -0.059791833f, -0.03105604f, 0.041643705f, 0.35197195f, -0.17314838f, 0.067622855f, -0.032012507f, 0.09691628f, -0.11094062f, 0.007625051f, 0.094762206f, -0.05824145f,
    -0.120281175f, 0.027440755f, -0.026316144f, -0.025291128f, -0.41698205f, -0.05966847f, -0.28400028f, -0.06946398f, -0.10906026f, -0.015854035f, -0.028724853f, -0.06626416f,
    0.068752654f, -0.12652585f, 0.38200122f, 0.17978846f, 0.2749825f, 0.015504972f, 0.21765926f, 0.2246602f, -0.062151223f, 0.07457783f, 0.13588274f, -0.037328478f,
    0.3718559f, 0.025637252f, -0.4048626f, -0.41484925f, 0.24768798f, 0.09984098f, -0.5663632f, -0.6659978f, 0.212067f, -0.08328392f, -0.5277322f, -0.016879432f,
    -0.11072714f, -0.010321538f, 0.11265787f, 0.0055236337f, -0.13345073f, 0.004847663f, 0.3744461f, -0.4038564f, -0.09893075f, 0.031325124f, 0.2883957f, -0.04268903f,
    0.10444391f, -0.60588187f, 0.02543334f, 0.10911738f, -0.10860678f, 0.15701362f, 0.29235297f, 0.045803998f, 0.076250754f, -0.10799697f, 0.08841044f, 0.08145623f,
    -0.04246739f, -0.1225759f, 0.11280305f, -0.12079673f, 0.5289142f, -0.011892906f, -0.0800465f, 0.05915611f, -0.126204f, 0.08239301f, -0.0092391195f, -0.07672885f,
    -0.11922264f, 0.14036109f, -0.09491126f, 0.05112697f, -0.12543046f, -0.08662423f, -0.041537095f, 0.048038274f, 0.11672854f, -0.006516173f, -0.023524825f, 0.030505095f,
    -0.07697861f, 0.41154122f, 0.042374082f, -0.087270625f, -0.09419103f, -0.1178418f, 0.09523275f, 0.24648252f, 0.03595256f, -0.05417468f, -0.029167585f, -0.012279932f,
    0.08852021f, -0.12534834f, 0.0604663f, 0.050634373f, -0.19536541f, 0.21548285f, 0.040379744f, -0.28046605f, -0.13783203f, 0.17191975f, 0.06956328f, 0.005270252f,
    -0.029844455f, -0.17657366f, 0.03439078f, 0.048861686f, 0.12017991f, -0.087307535f, 0.11815637f, 0.31309614f, 0.08440897f, 0.09969244f, -0.06220224f, 0.2633136f,
    0.098606475f, -0.05856224f, -0.01163882f, -0.020945825f, -0.08988821f, 0.18520717f, 0.011407763f, 0.20973705f, 0.21017794f, 0.038311377f, -0.018910313f, 0.053878684f,
    -0.08751144f, -0.0081623215f, 0.29060364f, 0.14363094f, 0.13354321f, -0.38046083f, 0.14157647f, 0.10190452f, -0.045502663f, 0.0053245644f, -0.10817685f, -0.048371315f,
    0.16157807f, 0.2086147f, 0.07632662f, 0.24636099f, -0.0053555835f, -0.19587666f, -0.46687222f, 0.002362032f, 0.28275147f, -0.1468291f, 0.24075283f, -0.35119128f,
    0.18727398f, 0.3833064f, 0.08667899f, 0.15021381f, -0.092296466f, -0.25686404f, -0.116076745f, 0.2231862f, -0.27637103f, 0.12317917f, -0.0341737f, -0.40077657f,
    -0.007041629f, 0.18089123f, -0.21195571f, -0.12346183f, -0.06088577f, -0.30784377f, 0.0048495876f, 0.06013008f, 0.07200418f, -0.0076884073f, 0.02632822f, -0.0011575016f,
    0.21025613f, -0.2573419f, -0.06994815f, 0.32497165f, 0.0016823286f, -0.014366541f, -0.5049525f, 0.048534572f, -0.0057915323f, -0.0030526456f, -0.028976317f, -0.16376147f,
    -0.15560333f, -0.053708192f, -0.055678204f, -0.13087665f, 0.0048869387f, 0.027514834f, 0.017380254f, -0.06743363f, 0.044514824f, -0.1754644f, -0.26664957f, 0.1486667f,
    0.114894986f, 0.061640915f, -0.13305616f, 0.06450565f, 0.03552732f, 0.2835473f, 0.13800526f, 0.005875215f, 0.15751484f, 0.41759813f, -0.19406971f, 0.071032055f,
    -0.18419577f, -0.05527526f, 0.017057603f, -0.1146602f, 0.15775396f, -0.01188916f, 0.09368113f, 0.05765405f, 0.064170234f, -0.017833546f, 0.12100514f, -0.06250493f,
    0.2421206f, 0.15719843f, 0.23718071f, 0.023142194f, 0.079226464f, 0.07877355f, -0.022315226f, -0.13507473f, 0.14683898f, 0.028739132f, -0.24479519f, -0.280197f,
    -0.13223173f, 0.21732429f, -0.1546993f, 0.045442928f, 0.163642f, -0.07062695f, 0.03805918f, 0.060860883f, 0.095216066f, -0.16650215f, -0.34863555f, -0.025274571f,
    0.3064775f, -0.034196265f, -0.25773287f, 0.19570488f, -0.005434017f, 0.26308087f, 0.009404902f, -0.24736062f, 0.05558232f, -0.014217521f, 0.03667355f, -0.15134114f,
    -0.074846864f, 0.010901994f, 0.035149742f, 0.12106729f, -0.36042807f, -0.011231913f, 1.4317516f, 0.6400351f, 0.105860665f, -0.11587906f, -0.11065066f, 0.19126756f,
    0.14132085f, 0.021570992f, -0.3618735f, -0.081163004f, -0.06937371f, 0.3815214f, 0.026842717f, -0.04051589f, -0.09472515f, -0.027198657f, -0.16502109f, 0.114273794f,
    -0.15207845f, -0.15054241f, -0.25099036f, -0.10871029f, 0.14311226f, 0.07640166f, 0.47051275f, 0.0447809f, -0.25960425f, 0.11150338f, -0.042022616f, -0.006633396f,
    -0.29595324f, -0.0149574205f, 0.09806478f, 0.03635802f, 0.26789796f, 0.41416678f, 0.05145585f, 0.61168057f, 0.019582301f, -0.118703716f, 0.13974573f, 0.04498941f,
    -0.04119621f, -0.15503803f, 0.33170196f, -0.1158483f, -0.06258357f, 0.2574262f, -0.07890287f, -0.6929032f, 0.004379942f, 0.097908296f, 0.009286624f, 0.27194506f,
    -0.2476702f, 0.13828708f, 0.05071857f, -0.43693772f, -0.010842703f, 0.13108006f, 0.30126816f, 0.20221521f, 0.018797455f, 0.0614624f, 0.11102966f, 0.019204421f,
    0.09975456f, 0.04676902f, -0.044540443f, 0.118877f, -0.04871634f, -0.089208096f, 0.027455999f, 0.029557817f, -0.10421777f, 0.3135469f, 0.14557797f, 0.0497297f,
    0.0034963787f, -0.20342828f, 0.08332032f, -0.09004643f, 0.06574797f, -0.14168271f, -0.08754358f, 0.30385306f, -0.3374016f, -0.4360316f, 0.15854433f, -0.24081887f,
    0.1407836f, 0.09678823f, -0.02240152f, -0.013985894f, 0.012281648f, -0.24124922f, -0.46433777f, -0.25915003f, 0.042200714f, -0.21701157f, -0.016618999f, 0.13135725f,
    -0.34656256f, -0.034729004f, -0.29246503f, -0.13514486f, -0.08458621f, -0.023144595f, -0.057707336f, -0.081382714f, 0.27743992f, 0.04277345f, 0.019331178f, -0.7335445f,
    0.006292013f, 0.19800001f, -0.0025032016f, 0.16098699f, -0.03186617f, -0.060173523f, 0.08878855f, -0.10669283f, 0.130609f, -0.068515256f, -0.03571823f, -0.13751523f,
    -0.2430821f, -0.08233978f, 0.082374334f, 0.04843392f, -0.18989052f, -0.041925047f, 0.40021122f, -0.317836f, -0.13517766f, 0.032255337f, -0.0746507f, 0.22114721f,
    -0.045706213f, -0.12841983f, -0.27830583f, 0.05763077f, -0.08436965f, -0.04967552f, -0.16798134f, -0.1539139f, -0.17429228f, -0.10166739f, 0.35864773f, 0.12873615f,
    -0.07667423f, 0.04985163f, 0.13391761f, -0.054322604f, 0.085659124f, -0.078792974f, 0.06481059f, 0.058667548f, -0.17568155f, 0.56705236f, 0.056562193f, -0.020951264f,
    0.005879628f, -0.2502103f, -0.19619654f, 0.019490348f, -0.14527243f, 0.16983634f, 0.049245857f, 0.18316677f, 0.055053137f, 0.10699275f, 0.0016993808f, 0.20105995f,
    0.36284775f, -0.05856962f, -0.42545465f, 0.31931567f, -0.15698905f, -0.28837132f, -0.028697362f, -0.024917847f, 0.04317283f, 0.024557106f, -0.052158598f, 0.38654143f,
    -0.1782944f, 0.43094924f, -0.11738149f, 0.21554618f, 0.22645079f, -0.20319854f, 0.20733371f, -0.18697177f, -0.05167819f, -0.12845007f, 0.5543688f, 0.2453291f,
    0.08027872f, -0.0628224f, -0.06593836f, -0.05795855f, -0.24527508f, 0.23632833f, -0.043366548f, 0.14135826f, 0.08384414f, 0.20807321f, 0.030559694f, -0.13640808f,
    -0.07641805f, -0.10919174f, -0.19799095f, -0.12955745f, 0.093737304f, -0.17856954f, 0.035103753f, -0.044699315f, -0.07255943f, -0.02331535f, 0.2059249f, 0.3058302f,
    0.022345139f, 0.16286038f, -0.27228013f, -0.41105714f, -0.0014384583f, 0.089546144f, -0.08296848f, -0.0050463285f, 0.07038578f, -0.030679917f, 0.031246305f, 0.36761853f,
    -0.34799108f, -0.0405689f, -0.19182852f, 0.015853593f, 0.1021783f, -0.11396049f, -0.08733628f, -0.017449526f, 0.042015605f, -0.14808236f, 0.10072531f, -0.07403295f,
    0.15276712f, -0.07807765f, -0.10013386f, -0.26110634f, -0.04858846f, 0.066066965f, 0.13598624f, 0.21687816f, 0.07041569f, -0.17775945f, 0.15697548f, -0.15425202f,
    -0.06569677f, -0.033233996f, 0.22596005f, -0.026170855f, -0.20729817f, 0.1316505f, -0.058410037f, 0.22166035f, 0.09107114f, -0.13078825f, -0.05639485f, -0.02716142f,
    0.057966787f, -0.15311252f, 0.095924966f, -0.055951685f, 0.082777694f, -0.08471956f, -0.39918202f, 0.10599212f, 0.102710955f, 0.21808124f, 0.12083635f, -0.38835892f,
    0.031709857f, 0.13955092f, 0.12647778f, 0.011549966f, 0.09810508f, -0.119743295f, 0.06166254f, 0.13595435f, 0.036198203f, -0.028710455f, -0.40789905f, -0.034894038f,
    -0.12622337f, 0.14379597f, 0.039958883f, 0.19636424f, 0.047094557f, -0.07987105f, -0.04905092f, -0.07875785f, 0.34118712f, -0.2833933f, -0.045028314f, -0.40670308f,
    -0.01961924f, 0.37131935f, 0.29099533f, -0.19843055f, 0.18604252f, -0.0037280058f, 0.1091072f, -0.40579233f, 0.11422739f, -0.16490164f, -0.0022396361f, -0.21486944f,
    0.0010853866f, 0.2223109f, 0.2416471f, -0.33326814f, 0.2549397f, 0.6442047f, 0.18411863f, -0.19081281f, -0.43552014f, -0.1793875f, -0.58699155f, -0.01900168f,
    -0.26955804f, -0.071371995f, 0.07599079f, 0.27434483f, -0.19644544f, 0.14383379f, -0.2599538f, 0.001666124f, -0.16369823f, 0.009537702f, -0.3690974f, -0.048157427f,
    -0.2040159f, 0.01522431f, -0.11007749f, -0.07012568f, 0.17536888f, -0.012183123f, -0.17366478f, -0.15090804f, 0.0855136f, 0.06863859f, -0.17249937f, -0.12850079f,
    0.15325847f, 0.22742507f, 0.22535504f, 0.24032994f, -0.109522276f, 0.24135293f, -0.17784368f, 0.08172238f, -0.16143093f, 0.1358853f, -0.09399085f, 0.012180792f,
    -0.04346881f, 0.13367178f, 0.10387612f, 0.04705543f, -0.10315795f, 0.5816371f, -0.090529f, -0.017955385f, -0.09032907f, -0.52505773f, 0.10958755f, -0.26151448f,
    0.17246644f, 0.011886279f, 0.3566306f, 0.32170597f, -0.27853554f, 0.1558035f, 0.070289604f, 0.17052644f, -0.31982365f, 0.29085326f, -0.09494764f, 0.2270542f,
    0.10514691f, -0.24606484f, -0.02049181f, 0.126686f, 0.16719124f, 0.013080999f, -0.08577963f, -0.07057233f, 0.0061747693f, -0.029145364f, -0.026801255f, 0.027419873f,
    0.07447851f, -0.07888509f, -0.28236163f, 0.2479792f, -0.065199964f, 0.24733023f, 0.099619575f, -0.26430824f, -0.03523585f, -0.03547245f, -0.10619345f, -0.25326422f,
    -0.116270036f, -0.065133184f, -0.30401528f, 0.01563764f, -0.19106275f, -0.26104823f, -0.14457102f, -0.17298317f, 0.24148639f, -0.10950928f, 0.062851585f, 0.042540826f,
    0.13287601f, 0.06975747f, 0.15848075f, -0.3854902f, -0.13132331f, -0.16468687f, -0.029844414f, 0.27754608f, 0.015378025f, -0.14203559f, 0.08058816f, 0.32896644f,
    -0.074871175f, -0.26611313f, -0.18830848f, 0.091641426f, -0.16522385f, -0.23424402f, -0.12279703f, -0.13343342f, -0.2509982f, -0.0554576f, 0.07286022f, -0.028823337f,
    -0.13543738f, 0.049395677f, -0.015148539f, 0.13301241f, -0.12827122f, -0.012590744f, 0.012936948f, 0.008271658f, 0.12442749f, 0.3497426f, -0.16126058f, -0.2670464f,
    -0.010479037f, 0.07037434f, -0.15527055f, 0.13205245f, -0.09535385f, -0.3931354f, 0.24716614f, -0.21284536f, 0.14652656f, 0.38149378f, -0.09607391f, 0.06350967f,
    0.48615915f, 0.32634613f, 0.146291f, 0.2566475f, -0.40927815f, -0.05268087f, -0.04110691f, -0.0068722935f, 0.089152284f, -0.01860622f, 0.016856732f, 0.31244752f,
    0.022529159f, -0.0071319416f, -0.09786801f, -0.13005258f, 0.1524636f, 0.21627748f, -0.07395979f, -0.087633945f, -0.38435504f, -0.08842507f, -0.0058702417f, -0.32936293f,
    0.0816838f, 0.0012210817f, 0.28217188f, 0.36141106f, 0.0014665248f, -0.0636269f, 0.042035818f, -0.056671552f, -0.032501306f, -0.22908778f, -0.2067977f, -0.004497514f,
    -0.23052917f, 0.26728114f, 0.15353456f, -0.17732324f, -0.17229734f, 0.0818218f, -0.10076918f, 0.030027041f, -0.14819005f, -0.085340135f, 0.050100215f, 0.05683199f,
    -0.12653661f, -0.036583595f, -0.32319903f, -0.15273796f, -0.15346588f, 0.20005536f, 0.23097478f, -0.19834782f, 0.055430107f, -0.2886931f, 0.361814f, 0.33160287f,
    -0.084407054f, 0.06254009f, -0.02332793f, -0.018134018f, -0.014879812f, 0.112346604f, -0.20686437f, -0.23408228f, -0.01091196f, -0.062669374f, 0.085567676f, 0.23738655f,
    0.080383554f, -0.1172084f, 0.19703126f, 0.27777427f, -0.07559937f, -0.25445858f, 0.3450109f, -0.071967736f, 0.2034805f, 0.33716002f, 0.15314537f, -0.22953224f,
    0.113631405f, -0.0058444734f, 0.2890972f, 0.06557255f, -0.17646056f, -0.025448758f, -0.14952567f, 0.017148364f, -0.15238142f, 0.1435677f, 0.20273875f, 0.22255951f,
    -0.011660059f, -0.003515217f, -0.17305166f, -0.13478355f, -0.06558679f, -0.032662887f, -0.20914736f, -0.5397283f, 0.1679393f, -0.109410115f, -0.117427185f, 0.14982319f,
    -0.06457877f, -0.06607065f, 0.0018200208f, -0.0118605625f, 0.046539318f, -0.020642165f, -0.14413542f, -0.09530688f, 0.22196163f, -0.2187166f, -0.10759705f, 0.013234591f,
    -0.13220267f, -0.12540027f, 0.26163217f, 0.12791659f, 0.16204996f, -0.4023048f, -0.13485721f, -0.10187536f, 0.059764992f, 0.048170995f, -0.25281772f, 0.2090587f,
    -0.06542371f, -0.10791867f, -0.21286209f, -0.309109f, 0.16233061f, 0.120428756f, -0.11460241f, 0.24531102f, -0.2670459f, -0.24195078f, -0.20964348f, -0.12930301f,
    -0.2343609f, -0.22543164f, -0.28909695f, -0.33560297f, 0.6009884f, 0.39171818f, -0.1276308f, -0.020736236f, 0.40162864f, 0.045881115f, 0.032667033f, 0.31454235f,
    -0.17351128f, -0.009387306f, 0.17341217f, 0.30810982f, -0.025815086f, -0.10390133f, 0.012544771f, 0.036918722f, 0.34386298f, 0.23177734f, -0.046727546f, 0.20098232f,
    0.11541034f, -0.11647824f, -0.12874861f, 0.004921287f, -0.13921295f, -0.25733355f, -0.1112383f, -0.033295818f, 0.0035326157f, 0.3782048f, 0.055785846f, -0.1547331f,
    0.17358719f, -0.2789715f, -0.13400431f, 0.1583795f, 0.4130191f, -0.33944547f, -0.064674884f, 0.39617148f, -0.11483455f, -0.022601767f, 0.1129301f, -0.09713594f,
    0.14681247f, 0.34442267f, 0.08721343f, -0.08309499f, 0.088704996f, -0.20943391f, -0.2891408f, 0.1709401f, 0.19503653f, 0.17490312f, -0.23491044f, -0.028934423f,
    0.04479765f, -0.0334551f, 0.0602648f, 0.0019939998f, 0.23314747f, 0.21557438f, 0.07273092f, 0.15467109f, -0.11194509f, 0.0736583f, -0.17628083f, -0.3851578f,
    0.022887055f, 0.01521631f, 0.17967467f, -0.0131908795f, -0.10233342f, -0.30233157f, 0.24238978f, -0.007108631f, 0.14248851f, 0.08486557f, 0.0028373515f, 0.122387215f,
    0.10996857f, -0.17286511f, 0.19819227f, 0.07023527f, 0.07579955f, -0.16861476f, -0.210025f, 0.12760942f, 0.091181986f, -0.41497424f, -0.27567792f, -0.09938067f,
    -0.12210428f, 0.20617811f, -0.017644284f, -0.22552875f, 0.049019493f, -0.18990634f, 0.11057753f, -0.043193225f, -0.15278774f, -0.18331046f, -0.1837594f, 0.029758787f,
    -0.1757096f, -0.199691f, -0.034743477f, -0.15369363f, -0.1701244f, -0.0459655f, 0.10508695f, -0.09795581f, 0.13464944f, 0.37202564f, 0.14706515f, 0.23416734f,
    0.08302458f, 0.20696343f, -0.13935481f, 0.03092827f, -0.49887478f, 0.24046332f, -0.029459715f, 0.17374687f, -0.15019977f, 0.31086043f, -0.28297687f, -0.22239804f,
    0.12314376f, 0.11594825f, 0.17682782f, 0.09753434f, -0.26263535f, -0.12739435f, -0.57744014f, 0.087381124f, 0.08101439f, -0.16185337f, 0.112901986f, 0.24439482f,
    -0.44051018f, -0.70680356f, -0.23015513f, 0.63106006f, -0.08817581f, -0.057614524f, 0.15352182f, -0.049620207f, 0.17742544f, -0.49583626f, -0.3844133f, 0.18385352f,
    0.17149475f, 0.31255633f, 0.19286609f, 0.21052869f, -0.11856372f, -0.032373343f, 0.06503625f, -0.31664965f, 0.040755365f, -0.027614031f, -0.33330554f, 0.40148625f,
    0.056921627f, -0.27068445f, 0.047014963f, 0.103712596f, -0.09326643f, 0.13677256f, 0.06390537f, 0.08080093f, -0.10685094f, 0.124757454f, 0.14696303f, 0.10871933f,
    -0.10971212f, 0.01655797f, -0.11052674f, -0.17361104f, 0.015513338f, -0.1917502f, -0.26384255f, -0.022672707f, 0.032367155f, -0.087523445f, -0.06951093f, -0.08128242f,
    0.2627859f, 0.14933161f, 0.3114999f, -0.007791172f, -0.4146471f, -0.2530298f, -0.43175155f, -0.06878434f, 0.5724947f, 0.25498095f, 0.4838959f, 0.15076154f,
    -0.13427481f, -0.10134261f, 0.087439895f, 0.015921364f, 0.15421022f, 0.20205952f, 0.22928835f, -0.07339068f, -0.33318612f, -0.17467582f, -0.04758165f, 0.11858059f,
    0.17408857f, -0.099393494f, -0.06389948f, -0.06494366f, 0.15349221f, 0.08508258f, -0.09294437f, -0.03204993f, -0.22561033f, -0.15088828f, -0.020105945f, 0.10041996f,
    -0.024723593f, 0.06610271f, -0.24423431f, -0.050512858f, -0.100530736f, 0.16394953f, 0.16365045f, -0.012055956f, 0.16342951f, 0.23113559f, 0.21289586f, 0.28391558f,
    0.052211206f, -0.17983536f, -0.008415342f, 0.08977486f, -0.054481823f, 0.17506577f, -0.14162593f, -0.070448756f, 0.093877845f, 0.05161232f, -0.25006327f, 0.007014646f,
    0.104965575f, 0.20048036f, 0.024134496f, 0.5442797f, 0.19958296f, -0.05165447f, 0.076928124f, 0.030868227f, -0.0563495f, -0.19757621f, 0.10801544f, -0.24202053f,
    0.0067657093f, -0.17784451f, -0.03134409f, -0.06741009f, 0.33347723f, -0.12338564f, 0.23495969f, -0.23091966f, 0.059872203f, 0.028045453f, -0.06781438f, 0.111325614f,
    -0.21861015f, -0.030451605f, -0.04267672f, -0.0039260075f, 0.0911101f, 0.054191053f, -0.08498816f, 0.04810343f, -0.05028896f, 0.21515386f, 0.16005337f, -0.32279232f,
    0.19178568f, 0.779363f, -0.12682606f, -0.4378189f, 0.37980273f, 0.063021325f, 0.19370794f, -0.05618088f, -0.00088428083f, 0.29736623f, 0.24649377f, -0.0021625878f,
    -0.45007992f, -0.16040307f, -0.1714593f, -0.16251564f, 0.070867635f, 0.21317895f, -0.070962f, 0.17147541f, -0.27786884f, -0.33259448f, -0.022767346f, -0.17967366f,
    0.21208113f, 0.19740848f, 0.16877973f, 0.09630738f, 0.09235827f, -0.35231477f, -0.093315996f, -0.035850406f, -0.08311695f, 0.054329164f, 0.17788444f, -0.020736141f,
    -0.03739786f, -0.1678283f, 0.12676615f, 0.17182353f, 0.17408027f, 0.07699043f, 0.095501214f, 0.0069830767f, -0.16631392f, -0.16925642f, -0.17081848f, 0.017719474f,
    -0.20530944f, 0.19215193f, -0.039511178f, -0.08296625f, 0.2240653f, 0.100644305f, 0.2901835f, 0.32166973f, -0.10026419f, -0.14864013f, -0.19926691f, -0.11607018f,
    -0.13750182f, 0.07445518f, -0.033964884f, -0.085812084f, -0.03903257f, -0.054933593f, 0.06765632f, 0.064338475f, 0.27182797f, 0.07721309f, -0.0334218f, -0.19344835f,
    -0.14405386f, 0.046106674f, 0.16596143f, 0.0879945f, 0.049844168f, 0.02670437f, 0.050967637f, -0.10779561f, 0.034357008f, 0.00082413113f, -0.13382089f, -0.05066409f,
    0.26684088f, -0.31363875f, 0.073608615f, 0.20824149f, 0.21509308f, -0.07118628f, 0.11287014f, -0.09817389f, 0.16107765f, 0.17146803f, -0.13836654f, -0.05962866f,
    0.029981667f, 0.08738892f, 0.17735903f, 0.15817277f, 0.041752994f, -0.20031185f, 0.064203605f, 0.48786053f, -0.0033609737f, -0.42522693f, 0.058846988f, 0.22180536f,
    0.17181319f, 0.13097888f, -0.059532285f, 0.062227458f, 0.13188283f, 0.07971828f, 0.28278515f, 0.038570832f, -0.12815465f, 0.29860008f, -0.2785862f, -0.07612298f,
    -0.14369671f, 0.12457525f, 0.11982623f, -0.018675303f, 0.14936846f, 0.1284789f, -0.0042489986f, 0.042810377f, 0.2892425f, -0.20834558f, 0.07358541f, -0.11190968f,
    -0.16300741f, 0.15674856f, -0.04297203f, -0.29218298f, -0.036296643f, -0.052267153f, -0.22889943f, -0.21203549f, -0.03553075f, -0.20343691f, -0.07413655f, -0.092966415f,
    0.2484468f, -0.23412868f, -0.070199326f, 0.2061922f, 0.5047224f, -0.48216155f, -0.5792768f, 0.610787f, 0.023935676f, -0.040435325f, -0.1238493f, -0.09576053f,
    -0.26183444f, 0.14510648f, 0.5365255f, 0.5499143f, -0.058255754f, 0.08133753f, -0.18663554f, 0.26190025f, 0.26006857f, -0.007619795f, 0.14585225f, 0.073580734f,
    -0.0396066f, 0.2821596f, 0.31778112f, -0.029853562f, -0.19703479f, 0.17809318f, 0.21089044f, -0.106730856f, 0.20549655f, -0.05962688f, 0.1432124f, 0.013446325f,
    -0.19064854f, 0.061387196f, 0.1792527f, 0.0010619498f, -0.1456842f, 0.18950678f, -0.13990986f, -0.37644413f, -0.083257f, -0.2937246f, 0.032096215f, 0.14719158f,
    -0.26601696f, 0.4242341f, -0.073702715f, -0.3221337f, 0.026037043f, -0.0117916465f, -0.024286825f, 0.23183465f, -0.030869482f, -0.045915652f, -0.040611852f, 0.11372697f,
    -0.25404635f, 0.21859063f, 0.13869432f, 0.19651218f, -0.028276298f, -0.11217159f, 0.27144867f, -0.010531775f, 0.11032058f, -0.09957206f, 0.12570262f, 0.14724332f,
    0.08758557f, -0.11042305f, 0.025948172f, -0.010910802f, -0.029466914f, -0.041135952f, -0.017091949f, 0.05501236f, -0.12688768f, -0.19051413f, 0.052141912f, -0.13618521f,
    -0.16320245f, -0.1601866f, 0.16207355f, -0.023218745f, 0.2103894f, -0.06212745f, -0.07042835f, 0.0996637f, -0.1763831f, 0.13890013f, -0.12125462f, -0.105104685f,
    0.10485512f, -0.49283037f, -0.504295f, 0.009089699f, -0.17389494f, -0.12835866f, 0.14188384f, -0.22946316f, 0.006298799f, -0.0348454f, -0.0852419f, 0.17956656f,
    -0.08088888f, 0.35675287f, 0.16014415f, -0.055372503f, -0.17157564f, 0.1557075f, -0.17681694f, 0.14834762f, -0.13708206f, 0.101721555f, 0.17070566f, -0.22522852f,
    0.08100986f, -0.23204406f, -0.38926315f, -0.13165781f, 0.1040296f, -0.045591615f, 0.15745829f, -0.10410621f, -0.20517144f, 0.35896194f, -0.0010962893f, -0.18043008f,
    -0.016253468f, 0.035292216f, 0.06781499f, 0.015984116f, -0.20261237f, -0.28905126f, 0.007414641f, 0.008870292f, 0.52166605f, -0.0996688f, -0.23151648f, 0.2811893f,
    0.013482173f, -0.04891998f, -0.06094191f, -0.14416319f, -0.00087873987f, 0.11979091f, 0.06457245f, -0.2305623f, -0.1476981f, 0.2634587f, -0.058895197f, -0.07394766f,
    -0.27173743f, 0.7530214f, 0.037599873f, 0.22086331f, -0.10357755f, 0.23899554f, 0.034912035f, -0.14336212f, -0.019786308f, -0.085470654f, -0.03096524f, 0.108783185f,
    0.28971127f, 0.24527478f, -0.19110362f, -0.49510127f, -0.15574701f, 0.10968643f, -0.13727877f, 0.04502924f, -0.10808282f, -0.079148844f, -0.3244773f, -0.2210664f,
    -0.0062175165f, 0.1303082f, 0.012592612f, -0.38039228f, 0.26899642f, -0.16624425f, -0.04438198f, 0.42067865f, -0.13381268f, 0.03408099f, -0.2999706f, -0.3817641f,
    0.030872926f, -0.26852018f, -0.14650428f, 0.16869825f, -0.19185568f, -0.06341456f, 0.12261606f, -0.26597574f, 0.44865233f, 0.21416639f, 0.40359476f, 0.12814924f,
    0.2542566f, -0.23348318f, -0.43142912f, -0.35113996f, -0.03364283f, 0.11002299f, 0.3311268f, -0.14580412f, -0.10348537f, 0.13331696f, -0.0793144f, -0.04116661f,
    0.040704627f, -0.14875266f, -0.09259674f, -0.062087066f, 0.063962296f, 0.18420577f, -0.085616685f, -0.16555141f, -0.037546165f, -0.015675364f, 0.13989694f, 0.027605768f,
    -0.35835463f, 0.038305778f, -0.10198824f, -0.021951782f, 0.02142098f, -0.072417736f, -0.2577152f, 0.054713376f, 0.075116105f, -0.21191697f, -0.1213158f, -0.105036296f,
    0.12030758f, -0.17591658f, 0.1726511f, 0.17754573f, 0.32325825f, 0.19869742f, 0.333873f, 0.39670366f, 0.20716824f, 0.09557955f, 0.120742686f, -0.2271023f,
    0.37509173f, -0.031341635f, 0.10247365f, 0.031520665f, -0.092765376f, -0.13535516f, 0.8333728f, 0.05886494f, -0.17573749f, 0.16768494f, 0.021141645f, 0.19668253f,
    0.21080776f, 0.31503728f, -0.26834f, 0.19103156f, 0.21946241f, 0.14559007f, -0.09761235f, -0.23565038f, -0.49393657f, -0.5332298f, 0.09806347f, 0.054431103f,
    -0.042109374f, -0.05564321f, 0.27586877f, 0.010382545f, 0.007322007f, 0.13193823f, -0.18262729f, 0.06399193f, 0.14174329f, 0.3898842f, -0.10398105f, 0.01846146f,
    -0.24542394f, -0.13020967f, -0.16491668f, -0.03544872f, -0.15291597f, 0.1566557f, 0.14745249f, -0.23258151f, 0.17843612f, 0.15885495f, -0.691466f, -0.41177312f,
    0.40330106f, -0.07991953f, 0.2832403f, 0.10656986f, -0.19571523f, 0.3670614f, -0.62296015f, -0.5666968f, -0.17513512f, 0.011393021f, -0.44352317f, -0.059153114f,
    -0.2227142f, -0.033094753f, 0.09624524f, 0.051315393f, 0.2632246f, 0.09945105f, 0.042561427f, -0.1234722f, 0.23755905f, -0.506999f, 0.114180565f, 0.27887583f,
    -0.459564f, -0.120326266f, 0.17507194f, 0.06701153f, -0.14124362f, -0.36653697f, -0.2856802f, -0.22955593f, -0.08515889f, 0.18788262f, 0.23427077f, 0.021544341f,
    0.31996533f, -0.2668834f, 0.08469808f, -0.01347926f, -0.14092083f, -0.31244513f, -0.044023518f, 0.013948701f, 0.33119613f, -0.011959397f, -0.1494438f, -0.111066826f,
    -0.11994278f, 0.116068155f, -0.13032633f, -0.037004936f, 0.13851176f, -0.006655432f, -0.39841232f, -0.079951204f, -0.08959123f, 0.18297827f, -0.0763483f, 0.11364159f,
    -0.04361797f, -0.029816678f, -0.19314721f, -0.03484794f, 0.044681285f, 0.04669291f, -0.30017474f, -0.07453036f, 0.090825416f, -0.27414632f, 0.36355078f, 0.15742934f,
    0.18470702f, 0.113800436f, -0.18546791f, 0.044184085f, 0.12490399f, 0.1826781f, -0.01313173f, -0.19048993f, -0.026458051f, -0.1693334f, 0.21958382f, 0.030458853f,
    -0.059242606f, 0.039351143f, -0.061676584f, -0.06904634f, -0.114877924f, -0.03781683f, -0.19207929f, 0.007679428f, 0.2409049f, 0.2965285f, -0.38395065f, 0.11604976f,
    -0.22588749f, 0.48505852f, 0.09866521f, -0.2585994f, -0.011380872f, -0.018334057f, -0.047188547f, 0.3038583f, -0.2783936f, -0.17609318f, 0.4904369f, -0.31848624f,
    0.39725313f, 0.082951784f, -0.15595853f, -0.007526218f, 0.2355193f, -0.30003366f, -0.27686292f, 0.120900005f, -0.1223885f, 0.40760317f, 0.0013726618f, -0.24877374f,
    0.1580051f, -0.044973504f, 0.00053594523f, -0.057797022f, 0.18895927f, 0.23527777f, -0.18095906f, -0.076961614f, 0.2544444f, -0.05932328f, 0.13717431f, -0.024487074f,
    0.33157274f, -0.09072586f, -0.004386734f, -0.05180953f, -0.21685815f, 0.061656334f, -0.066127226f, 0.24831405f, 0.26001146f, 0.046466008f, -0.047196623f, 0.13538954f,
    -0.06449239f, 0.45951647f, -0.13132116f, -0.7079741f, -0.06683439f, -0.47628635f, 0.42461708f, 0.6475073f, 0.2590011f, -0.26020283f, 0.0005333198f, 0.01555692f,
    0.37920526f, 0.29205114f, -0.20281325f, -0.1455974f, 0.056119893f, 0.022032745f, -0.30095813f, 0.48154855f, -0.35761952f, 0.07582935f, 0.12462687f, 0.068093665f,
    0.20434918f, 0.26690874f, 0.028224666f, 0.042565826f, 0.037406113f, 0.5059272f, -0.0047208676f, 0.0019095197f, 0.16626422f, -0.23407575f, -0.072687164f, 0.00063299487f,
    -0.10172441f, -0.11645544f, 0.008715937f, -0.012423992f, 0.08269191f, 0.116322584f, -0.08155921f, -0.04790326f, 0.09546776f, 0.3632936f, -0.08139031f, -0.10399187f,
    0.06618616f, -0.26862565f, 0.25058737f, 0.0410593f, -0.07191658f, -0.20559746f, 0.21857823f, 0.12776822f, 0.54989135f, 0.38051483f, 0.015739547f, -0.0068143173f,
    0.26107135f, 0.2585036f, -0.12345306f, -0.13934542f, -0.19018838f, 0.2730626f, 0.42644337f, 0.16693048f, -0.15189888f, 0.023638237f, 0.11272267f, 0.039560657f,
    -0.20554838f, -0.10647836f, -0.02824578f, 0.08658529f, -0.030150581f, -0.002168429f, 0.014918388f, 0.0f, 0.020940892f, 0.04591048f, 0.049137186f, 0.0f,
    0.111167125f, 0.05311203f, 0.0625381f, 0.0f, 0.020043287f, 0.04785493f, 0.040921766f, 0.0f, 0.04158565f, -0.008488135f, 0.0020472286f, 0.0f,
    0.049123142f, -0.055042226f, -0.06489915f, 0.0f, 0.09238876f, 0.10387972f, 0.09576964f, 0.0f, -0.054776173f, -0.098954335f, -0.09018853f, 0.0f,
    0.2081418f, 0.08273068f, 0.040325668f, 0.0f, -0.09937802f, -0.13162258f, -0.13989717f, 0.0f, -0.13983749f, 0.01309777f, 0.0023888077f, 0.0f,
    -0.18937743f, -0.07021057f, -0.047152344f, 0.0f, -0.09646629f, 0.080605574f, 0.10463501f, 0.0f, 0.22579835f, 0.24077554f, 0.22600271f, 0.0f,
    0.049726978f, 0.015292378f, -0.0047161994f, 0.0f, 0.16281025f, 0.048491795f, 0.038338162f, 0.0f, -0.09772107f, -0.043998875f, -0.054745924f, 0.0f,
    -0.1257736f, -0.13175423f, -0.10889618f, 0.0f, -0.015900036f, 0.07074481f, 0.08210496f, 0.0f, -0.11321135f, -0.12526917f, -0.105605066f, 0.0f,
    0.14187162f, 0.14032297f, 0.13016908f, 0.0f, 0.018954534f, 0.016011704f, 0.010169183f, 0.0f, 0.04762765f, -0.044460997f, -0.06499567f, 0.0f,
    0.11133751f, 0.09464176f, 0.08865274f, 0.0f, -0.16567162f, -0.1744712f, -0.1637222f, 0.0f, -0.02412003f, 0.0074480795f, 0.007903436f, 0.0f,
    -0.06161098f, -0.046788957f, -0.03971239f, 0.0f, 0.030736001f, 0.036460854f, 0.03660504f, 0.0f, 0.084027f, 0.10024112f, 0.08152756f, 0.0f,
    0.005087354f, -0.026047802f, -0.027264625f, 0.0f, 0.10519243f, 0.08977278f, 0.077558964f, 0.0f, -0.052826345f, -0.06602686f, -0.055083472f, 0.0f,
    0.007862721f, 0.009936555f, 0.012004831f, 0.0f, -0.042322706f, -0.061728776f, -0.05359773f, 0.0f, 0.030532641f, 0.045623366f, 0.04214089f, 0.0f,
    0.030569768f, 0.011892851f, 0.0074041556f, 0.0f, 0.03948997f, 0.043119986f, 0.039943404f, 0.0f, 0.0526772f, 0.06820589f, 0.058139592f, 0.0f,
    -0.062081397f, -0.06755701f, -0.054816127f, 0.0f, -0.004076369f, 0.0061744447f, 0.016273081f, 0.0f, 0.0071622543f, 0.004829105f, -0.002032197f, 0.0f,
    -0.048541367f, -0.059043564f, -0.05662218f, 0.0f, 0.0015553127f, 0.009178359f, 0.009577062f, 0.0f, 0.114169896f, 0.1349016f, 0.11432262f, 0.0f,
    0.019324556f, 0.028323999f, 0.027396113f, 0.0f, 0.016746879f, 0.01608199f, 0.026891617f, 0.0f, 0.12068619f, 0.13617857f, 0.113496214f, 0.0f,
    -0.013930715f, -0.014250072f, -0.00824306f, 0.0f, -0.0024534757f, -0.0064973077f, -0.007905654f, 0.0f, -0.019158727f, -0.024820521f, -0.020509848f, 0.0f,
    -0.09608131f, -0.11177871f, -0.10503465f, 0.0f, -0.011210447f, -0.010875943f, -0.015295865f, 0.0f, 0.09681486f, 0.113604136f, 0.10416855f, 0.0f,
    -0.08199983f, -0.09013433f, -0.08562243f, 0.0f, 0.041304465f, 0.048315883f, 0.042945288f, 0.0f, -0.09863276f, -0.117853515f, -0.09870226f, 0.0f,
    -0.0039074384f, -0.0085585555f, -0.0132283475f, 0.0f
  },
  { // 2: CNNx2M
    -0.010995803f, 0.077095956f, -0.043992598f, 0.06048717f, 0.1164834f, -0.11689607f, 0.072985925f, -0.078805886f, 0.01182932f, 0.054985743f, -0.09018186f, 0.044907484f,
    0.1813623f, -0.14752422f, 0.025720436f, -0.17639883f, 0.15697388f, 0.10445984f, -0.1843076f, 0.5264643f, 0.047516696f, -0.097305484f, 0.09740847f, -0.29619336f,
    -0.014534763f, 0.09486465f, 0.046173926f, 0.039391946f, 0.09609376f, -0.060574662f, 0.042200956f, -0.3269777f, 0.051006425f, 0.059818447f, 0.04366627f, 0.17699827f,
    0.04268535f, -0.08152529f, 0.10577459f, -0.036936995f, -0.051562306f, 0.054872766f, 0.09194519f, 0.0025066638f, -0.01073954f, 0.00064474024f, 0.10038221f, 0.02131141f,
    -0.51751363f, -0.40028602f, 0.3469574f, 0.5933738f, -0.91357684f, -0.67692596f, 0.57815677f, 0.39809322f, -0.16341521f, -0.27169713f, 0.12232366f, 0.4318641f,
    0.12601124f, -0.06263236f, -0.45907676f, -0.41514075f, 0.3330334f, -0.1929565f, -0.6333532f, -0.6552794f, -0.045809917f, 0.046351526f, -0.26173338f, -0.30252662f,
    0.0030332592f, 0.012103107f, 0.010537323f, -0.02038607f, 0.095558085f, 0.097704545f, 0.083433494f, 0.026790185f, 0.01943357f, -0.061712462f, -0.00015703632f, -0.032268334f,
    0.016870102f, 0.5215812f, -0.11525501f, 0.027527615f, -0.09045733f, 0.61310345f, -0.1575268f, 0.1905386f, 0.020172214f, 0.3503187f, -0.08209157f, -0.051328037f,
    0.005494087f, -0.010656317f, 0.07682753f, -0.08116042f, -0.03934524f, 0.16589017f, 0.101483546f, -0.066603065f, 0.03494657f, -0.07885597f, 0.074227594f, 0.0016264897f,
    0.014463938f, -0.0031906287f, 0.007015422f, -0.003888468f, -0.08532478f, -0.14302494f, -0.017921071f, -0.0032664281f, -0.09841952f, 0.024187077f, 0.10701477f, 0.14110753f,
    -0.05714981f, -0.10897174f, 0.073803626f, 0.103992954f, 0.07914382f, 0.032193683f, -0.18346278f, -0.09723936f, -0.034482613f, -0.10742312f, -0.047286414f, -0.08641124f,
    -0.33896688f, -0.036533825f, -0.48337597f, 0.034040943f, -0.13598205f, -0.080917805f, 0.08540263f, -0.012667689f, -0.009171425f, -0.120026454f, -0.20536867f, -0.032149274f,
    0.18687321f, 0.066278316f, 0.024327392f, 0.08816582f, -0.08017908f, 0.09488853f, 0.26018232f, -0.101504356f, 0.17487666f, 0.31057635f, 0.14785016f, -0.09622089f,
    -0.07537452f, -0.13844088f, -0.05810814f, 0.09907489f, -0.04183032f, 0.15207712f, 0.005002397f, 0.32277516f, -0.16169126f, -0.119836345f, -0.04068436f, -0.096728764f,
    0.11943901f, 0.1789597f, -0.20412198f, 0.19009817f, 0.36630696f, 0.06946421f, -0.5254373f, -0.11896399f, -0.31916487f, -0.98911583f, 1.0728644f, -0.39280394f,
    0.33458877f, -0.17325239f, -0.645045f, -0.28524077f, -0.14512783f, 0.24996442f, -0.09837877f, 0.05468934f, 0.31559715f, -0.020504637f, -0.026724018f, 0.24507573f,
    -0.23759829f, -0.08530173f, -0.16665787f, -0.22463752f, 0.109896734f, 0.13446991f, -0.049552456f, -0.02385489f, -0.01245375f, 0.3833208f, 0.05758832f, 0.1528937f,
    0.0501858f, -0.19651426f, 0.0076587177f, -0.03297025f, 0.14554465f, -0.01826686f, 0.10284085f, -0.19152659f, -0.017585073f, -0.05511482f, 0.06362406f, 0.023924058f,
    -0.0018977845f, -0.103172876f, 0.03287086f, -0.20085956f, 0.36062446f, 0.10749464f, -0.20984372f, 0.018256644f, -0.005534592f, 0.3709197f, -0.18287498f, 0.1720451f,
    0.030155553f, -0.023265475f, 0.0058617783f, -0.031765483f, 0.037328955f, -0.2730994f, 0.35090837f, -0.3269043f, -0.028477207f, 0.32756507f, -0.15989502f, 0.12158258f,
    0.10873739f, 0.19583772f, 0.060394943f, 0.09410379f, -0.04739245f, 0.026561242f, 0.022990001f, 0.1093272f, -0.01071349f, -0.022938967f, -0.046423864f, 0.2385325f,
    -0.0319821f, 0.046962265f, 0.09081178f, -0.11001857f, 0.13012704f, 0.112289295f, 0.030790284f, -0.050499484f, 0.11784853f, 0.08107028f, -0.07556717f, -0.15643f,
    0.015249331f, 0.015299608f, 0.07748125f, 0.054485757f, 0.044857923f, 0.12161275f, -0.048292994f, -0.033995003f, 0.12931514f, 0.15114146f, 0.070513315f, 0.11246343f,
    0.4142387f, 0.213479f, -0.5439916f, 0.07776645f, 0.13109331f, 0.2021147f, 0.25932786f, -0.22157331f, 0.02377734f, -0.014970623f, -0.1943276f, 0.18440372f,
    -0.22365458f, -0.19829084f, -0.06881161f, -0.06468993f, 0.17202774f, 0.0048758537f, -0.09235021f, 0.18941896f, 0.064125344f, -0.09067088f, 0.09748182f, 0.13561936f,
    -0.05876288f, -0.0122420965f, -0.054380875f, -0.17743628f, 0.18582906f, -0.09263032f, -0.08210888f, -0.20515606f, 0.11484005f, 0.08557595f, 0.0009253741f, -0.051202174f,
    -0.18535301f, -0.1529345f, -0.13092944f, 0.03770747f, -0.020947013f, 0.19187425f, -0.15494856f, -0.048979875f, -0.38131633f, 0.4278787f, 0.19763695f, 0.27655518f,
    -0.08711912f, 0.07374453f, -0.064803004f, 0.5983854f, 0.2361923f, -0.057221692f, -0.37138999f, -0.24259573f, 0.13890724f, 0.25706333f, -0.54021406f, 0.08095518f,
    0.0991328f, -0.022651536f, -0.029148921f, -0.009812537f, -0.09523686f, -0.15704902f, 0.052389514f, 0.21561539f, 0.1950314f, -0.08572602f, 0.0016523858f, 0.14125621f,
    -0.030999828f, 0.12009709f, 0.0373512f, -0.105043754f, -0.11251988f, 0.12106985f, 0.011923068f, 0.3662747f, 0.004800994f, 0.017972551f, 0.004761366f, -0.07934206f,
    -0.13755941f, -0.022852683f, 0.1502225f, 0.009758547f, -0.16964264f, 0.00984782f, 0.07855833f, 0.035730787f, 0.01964957f, -0.27226487f, 0.033933397f, -0.117632054f,
    -0.009058229f, 0.047830686f, -0.01125145f, 0.136628f, 0.0056388285f, 0.3028781f, -0.12286517f, 0.23498532f, -0.009319075f, -0.444048f, 0.16174883f, -0.06367683f,
    0.02343933f, -0.010915871f, -0.058680378f, -0.21886891f, -0.010750894f, -0.06671997f, 0.0602906f, -0.07903071f, 0.066891186f, 0.06650588f, 0.14362891f, -0.101870626f,
    0.02264628f, -0.06940821f, -0.077616625f, 0.110911585f, 0.032014452f, -0.020821465f, 0.0826416f, -0.002838458f, -0.06963679f, -0.07560548f, -0.069522075f, 0.0038078027f,
    -0.08002613f, 0.13671301f, 0.084461786f, -0.039376218f, 0.19136548f, -0.123174496f, 0.26566333f, -0.16583005f, -0.18664864f, -0.023539122f, -0.21928434f, -0.026818147f,
    0.16660932f, -0.18558703f, 0.37230486f, 0.118128106f, -0.14098641f, 0.14659132f, -0.22217897f, 0.12952235f, -0.4139033f, -0.04308319f, 0.12885277f, -0.17986743f,
    -0.23556231f, -0.08351981f, -0.43240538f, 0.019033253f, -0.18008037f, -0.04448665f, 0.011906908f, -0.023056917f, 0.18136618f, -0.04723555f, -0.0050158803f, -0.14823224f,
    -0.2105281f, 0.023047728f, -0.14040631f, -0.03178526f, -0.13477588f, -0.01820428f, 0.058358394f, 0.23792502f, 0.07363309f, -0.061728477f, 0.03573137f, -0.0050971056f,
    -0.012813505f, -0.17236637f, 0.1697835f, 0.055788577f, -0.22263195f, 0.10324512f, 0.58971673f, -0.4872246f, -0.1555681f, 0.032747746f, -0.096495196f, 0.070196226f,
    0.14174286f, 0.099460006f, -0.088765986f, 0.58350676f, -0.025177564f, -0.46004987f, 0.37007022f, -0.11437029f, -0.5164534f, -0.60465246f, 0.38859612f, -0.32846406f,
    0.050266482f, -0.20334712f, 0.18316261f, -0.19327633f, -0.09377763f, -0.0012762006f, -0.028991895f, -0.26523829f, 0.20173682f, 0.037923716f, -0.03174243f, 0.07103378f,
    -0.10764164f, -0.30752546f, 0.20556998f, -0.1892279f, 0.08115748f, -0.023550175f, -0.07627362f, 0.11746628f, -0.06998859f, -0.017997518f, 0.069938794f, -0.14943017f,
    -0.14179112f, 0.16643842f, -0.110231474f, 0.08895815f, -0.24074875f, 0.3277253f, -0.07435203f, -0.23452802f, 0.039962552f, -0.07145652f, -0.022511544f, -0.04571222f,
    -0.059785757f, -0.23771374f, -0.030571314f, 0.25222278f, 0.106601834f, 0.34398326f, 0.14511436f, -0.03867526f, -0.38982397f, -0.11944689f, 0.12997924f, -0.13079585f,
    0.005729482f, 0.012653905f, -0.063693404f, 0.09632285f, -0.04933823f, 0.0547175f, 0.050636575f, -0.10060694f, 0.1344485f, 0.19752938f, -0.100068115f, -0.028829506f,
    -0.14096203f, -0.079092234f, 0.092109434f, 0.011606209f, -0.04052607f, -0.008347507f, 0.06956573f, -0.028109524f, 0.21918017f, -0.11115073f, 0.2262453f, -0.06889667f,
    -0.11256312f, -0.07438075f, -0.088454485f, 0.13672407f, -0.06905764f, 0.08128395f, 0.016103368f, 0.050190717f, 0.09691516f, 0.05845721f, 0.4886816f, 0.041121427f,
    -0.3449472f, 0.09711974f, -0.13881907f, -0.018265123f, 0.27855873f, -0.07030004f, 0.29545054f, 0.37216932f, 0.08657718f, 0.099066615f, -0.10574013f, -0.17667885f,
    -0.14855732f, -0.11351448f, 0.66945946f, 0.11312157f, 0.2526151f, -0.04594331f, -0.06606611f, 0.09104881f, 0.06857995f, -0.075284235f, -0.17664689f, 0.21578754f,
    0.0696524f, 0.09142951f, 0.080997564f, -0.0682772f, -0.0011445724f, -0.11736295f, 0.2519232f, -0.101926275f, -0.12913518f, 0.058357026f, 0.195421f, -0.15651494f,
    0.2877076f, 0.0033844314f, -0.07831594f, 0.052855384f, -0.031295884f, 0.03301088f, -0.18408822f, 0.06732994f, 0.23742151f, -0.12568143f, 0.22810535f, -0.11545694f,
    -0.49203303f, -0.22656603f, 0.1723193f, -0.51250046f, -0.09742038f, 0.758559f, -0.3387505f, -0.6193586f, 0.14136684f, 0.27679884f, -0.050113205f, 0.31041816f,
    -0.36475047f, -0.48746544f, 0.3233227f, 0.4579754f, 0.46636763f, 0.1507748f, -0.2581362f, 0.15413165f, -0.17160143f, 0.14256273f, -0.074575804f, -0.099299066f,
    -0.0017214464f, 0.13778336f, -0.07378213f, -0.15489665f, -0.10533715f, -0.0011083825f, 0.39584312f, 0.0023906573f, 0.026959421f, -0.06391859f, 0.0034752619f, 0.14521928f,
    -0.0010877338f, -0.032619733f, 0.005375293f, -0.018952755f, 0.03381545f, -0.007652831f, 0.034141563f, 0.046016496f, 0.11219674f, 0.030913852f, 0.077403754f, 0.17192438f,
    0.040326044f, 0.17290725f, -0.1220239f, -0.09594783f, -0.025229257f, 0.17913155f, -0.26623353f, -0.033396784f, -0.03075146f, 0.009143897f, -0.0136083895f, -0.13886899f,
    0.075683735f, -0.11584183f, 0.22182357f, 0.19350322f, 0.15726025f, -0.10215694f, -0.060057458f, 0.26487043f, -0.04075552f, -0.016496127f, 0.0015382086f, 0.108562306f,
    0.026795091f, 0.0441233f, -0.08754318f, -0.0460157f, 0.048422016f, 0.14107347f, 0.07986661f, 0.1047697f, 0.0766796f, 0.08115133f, -0.05703058f, 0.14025708f,
    -0.18038331f, 0.21830973f, -0.10019419f, -0.022745568f, -0.14944611f, -0.15669158f, 0.46361133f, -0.07289843f, 0.02976627f, -0.09000817f, 0.113060996f, 0.05635241f,
    0.012762965f, -0.022688959f, 0.01629751f, 0.061114635f, 0.024338024f, -0.10004009f, -0.13709056f, -0.0851965f, 0.23927099f, -0.024349794f, -0.16574804f, 0.084686354f,
    -0.047885604f, 0.09688507f, -0.12733915f, 0.06980246f, 0.11480734f, 0.014669346f, -0.07505829f, 0.04676309f, 0.054203495f, 0.011881634f, -0.036115017f, -0.0686298f,
    -0.13682245f, -0.15678032f, 0.057050128f, -0.03368558f, 0.13011025f, 0.033391044f, -0.09841339f, -0.027057761f, -0.18701133f, 0.20852546f, -0.13660902f, 0.0005817616f,
    -0.08077834f, 0.35952288f, -0.07647382f, -0.0033230998f, 0.13929126f, -0.09155619f, 0.14128102f, 0.16005981f, 0.18161216f, -0.09485738f, 0.0029118075f, 0.052682754f,
    0.03242074f, 0.08299826f, 0.073796146f, -0.06446532f, -0.36655015f, 0.4606936f, 0.19073649f, 0.31655258f, -0.006838053f, -0.579939f, 0.089126326f, -0.14021218f,
    -0.3437716f, 0.16714323f, 0.17705944f, -0.22418492f, -0.3883696f, -0.2302651f, 0.2581861f, 0.21983066f, 0.0992383f, -0.014257871f, -0.023896435f, 0.19868234f,
    0.0408007f, 0.07995299f, 0.16102871f, -0.11668251f, 0.22458278f, -0.05587917f, 0.19373615f, -0.016202094f, -0.25106144f, 0.15634494f, 0.11624891f, -0.2930768f,
    0.024616942f, 0.36248252f, -0.14779098f, -0.019894283f, -0.007111256f, 0.010641561f, -0.09541178f, 0.21236233f, 0.009501827f, 0.08132797f, -0.13983901f, 0.027207611f,
    0.038444366f, -0.013995817f, -0.16242191f, 0.03294123f, 0.0131698875f, -0.18124102f, -0.13503514f, -0.06099072f, 0.07422735f, -0.20906176f, -0.049005672f, 0.08739405f,
    -0.031758767f, -0.1978915f, 0.23094437f, 0.54512614f, 0.21338555f, -0.011205669f, -0.23727885f, -0.29533875f, -0.0010255767f, -0.07168225f, -0.033568826f, 0.22161655f,
    -0.087293416f, 0.11350447f, 0.13653576f, 0.061226424f, -0.13074352f, 0.058425818f, 0.038460605f, 0.2749964f, -0.012814839f, 0.085885845f, -0.038151987f, -0.17960808f,
    0.19728905f, -0.040724937f, -0.18270236f, 0.046735186f, 0.03507326f, 0.119867206f, -0.12691991f, 0.18119748f, -0.052895024f, 0.11348764f, -0.043787055f, 0.004703516f,
    0.006752757f, -0.06939761f, -0.009801806f, -0.075640485f, 0.051735226f, 0.1732299f, -0.10672899f, 0.0320877f, -0.4913656f, 0.2102274f, 0.43920282f, 0.059108034f,
    0.08349019f, -0.16517872f, 0.15436842f, -0.1075667f, 0.022741623f, -0.26693836f, 0.3645307f, 0.017874828f, 0.034464058f, 0.014929155f, 0.054227423f, 0.14167373f,
    -0.0023630706f, -0.08904212f, 0.11918041f, -0.034539603f, 0.06048089f, -0.06807333f, 0.14447778f, 0.035260547f, 0.09979546f, -0.1924939f, 0.14596114f, -0.12069667f,
    -0.04427228f, -0.23673469f, 0.010357103f, -0.2907043f, -0.06845721f, -0.078984015f, 0.06867713f, -0.058163825f, -0.12154615f, 0.08430951f, 0.1922373f, 0.030108064f,
    -0.43081748f, -0.38715646f, -0.022240646f, -0.15403675f, 0.46885306f, -0.33421394f, -0.6695223f, -0.41841158f, 0.30317923f, 0.24244753f, -0.1047785f, -0.18656285f,
    0.06261881f, -0.4405616f, 0.24233986f, 0.40070608f, 0.81440526f, 0.11305212f, -0.8826317f, -0.023478031f, -0.07879348f, -0.024378026f, -0.041883785f, -0.17030984f,
    0.23229122f, -0.011237109f, 0.12058088f, 0.20766267f, -0.36519575f, 0.09599417f, -0.1271098f, 0.06990154f, 0.21161246f, 0.041002538f, -0.36046275f, 0.007304667f,
    0.10873893f, 0.003872542f, -0.13476561f, -0.036068805f, -0.054637462f, 0.02304618f, 0.04707738f, -0.2856381f, 0.07124422f, 0.010866545f, 0.20484549f, -0.008342406f,
    -0.43660247f, -0.041055538f, 0.33536008f, -0.060022205f, 0.1966458f, 0.0016302796f, -0.25712642f, -0.09639119f, -0.006955351f, 0.10882133f, 0.1107341f, 0.062697805f,
    -0.1074494f, 0.17361663f, 0.6429869f, -0.39846307f, -0.26302996f, 0.048710946f, 0.40387508f, 0.4299715f, 0.18948616f, 0.24086732f, -0.064474985f, -0.11069709f,
    0.1279659f, -0.13438123f, -0.028438117f, 0.125883f, 0.018153818f, -0.21942288f, 0.020390838f, -0.22797634f, -0.10821287f, -0.17175092f, 0.122016855f, 0.20699544f,
    -0.05101961f, -0.060740646f, -0.024465766f, 0.058471628f, -0.14533128f, 0.07266841f, 0.13238011f, -0.23328504f, 0.031516243f, 0.058471266f, -0.06394412f, 0.090752736f,
    -0.0042359144f, 0.12357294f, -0.04377495f, 0.0011743477f, 0.05412243f, -0.08146249f, 0.04002749f, -0.032876283f, -0.036972385f, -0.15238069f, -0.3453321f, -0.36025128f,
    0.07597202f, -0.02368151f, -0.3889606f, 0.34607083f, 0.3133179f, -0.21712309f, -0.4210954f, 0.21450534f, 0.15226828f, 0.25326282f, 0.45327064f, -0.3350824f,
    0.019018406f, -0.33060563f, -0.092601225f, 0.14970545f, 0.1441509f, -0.19228427f, -0.032771986f, 0.26331595f, 0.052981265f, -0.06627376f, -0.08634131f, 0.038706224f,
    0.13403937f, -4.4842476e-05f, 0.049002815f, -0.12719193f, 0.17527401f, -0.0035254909f, -0.047959115f, -0.4526988f, -0.07510284f, 0.0013256798f, -0.07539148f, 0.24220634f,
    -0.08708839f, -0.14494033f, -0.17085724f, -0.099797316f, 0.0068515535f, -0.08918779f, 0.27164719f, -0.1702649f, 0.31848368f, 0.48983255f, -0.44140294f, -0.65174145f,
    -0.004199057f, 0.19494705f, 0.5196497f, -0.027118586f, 0.032509074f, -0.23900363f, -0.14489244f, 0.36314297f, -0.23168536f, -0.20960593f, 0.61471456f, 0.12401275f,
    -0.24317405f, 0.21560913f, 0.15564032f, 0.11606844f, -0.15039803f, -0.59578896f, 0.14100945f, -0.026194477f, 0.37237462f, -0.49472088f, -0.15215331f, -0.38820064f,
    -0.25089455f, -0.29643852f, -0.09513793f, 0.019779462f, 0.12498539f, 0.0710632f, -0.25012368f, -0.2272255f, -0.08647026f, 0.12277892f, 0.011025097f, -0.12168395f,
    -0.13489573f, 0.016708186f, -0.15583871f, -0.057124946f, 0.1216943f, 0.019803725f, 0.06952334f, -0.032985855f, 0.28794885f, 0.33783793f, -0.14469545f, -0.081780486f,
    -0.50320613f, -0.067601606f, -0.06847453f, -0.021648854f, -0.34295765f, 0.15071863f, -0.06619896f, -0.084465064f, 0.31909832f, 0.015414661f, 0.14930317f, -0.11295768f,
    0.24530606f, 0.25526014f, 0.09971985f, -0.07749641f, -0.2361951f, -0.07997673f, 0.03617294f, 0.02959561f, -0.4498983f, -0.014073485f, -0.20587012f, 0.06396779f,
    0.1262825f, 0.027433183f, 0.14469334f, 0.011538011f, -0.038572453f, -0.023108613f, -0.039481267f, -0.012160024f, -0.004521989f, -0.028665857f, 0.04295255f, 0.10580258f,
    0.05439479f, -0.072261885f, 0.11030243f, 0.08934696f, 0.09133867f, 0.017547369f, 0.097613186f, 0.05491059f, -0.09972817f, 0.057730395f, 0.12665828f, 0.32861367f,
    -0.16186063f, 0.0745509f, 0.2394045f, -0.08687853f, -0.034404907f, -0.05843572f, 0.0684561f, -0.1355754f, 0.19248672f, -0.60372186f, 0.12583947f, 0.4388962f,
    0.10341107f, 0.061113223f, 0.08773817f, -0.082504354f, -0.16612078f, 0.2681751f, 0.019737698f, -0.17122322f, -0.135949f, 0.3048101f, 0.087803006f, 0.11373851f,
    0.013192192f, -0.27022064f, 0.35529897f, -0.15321451f, -0.032835662f, 0.11123062f, -0.11322452f, -0.17300649f, 0.04680824f, 0.12849288f, 0.17269878f, -0.048671383f,
    0.05189037f, -0.009078046f, 0.22105052f, 0.013008137f, -0.009738674f, 0.15391739f, 0.20969556f, 0.14189166f, -0.47377753f, 0.3038031f, 0.18604809f, 0.1931698f,
    -0.2964668f, -0.12287907f, -0.7107761f, 0.26619422f, -0.33923018f, 0.19200724f, 0.013786281f, -0.17496964f, 0.079325035f, -0.3694445f, 0.0054486147f, -0.33018264f,
    0.14903802f, -0.028043179f, 1.5238678e-05f, 0.021232028f, 0.16025065f, 0.14746875f, -0.22831628f, -0.12177345f, 0.038778774f, 0.32188168f, -0.042017702f, 0.27155936f,
    0.17920609f, 0.04099755f, 0.28527525f, 0.074623376f, 0.057019282f, -0.112741895f, 0.030361209f, 0.14567861f, 0.056265317f, -0.01573537f, -0.06707608f, 0.016657263f,
    0.09829025f, -0.026795063f, 0.023042196f, 0.09438241f, -0.025483066f, -0.052787006f, 0.19730279f, 0.021218104f, 0.19868211f, -0.01531125f, 0.108596824f, -0.035456363f,
    0.0033609823f, 0.057961613f, -0.013726211f, 0.101742364f, 0.33357215f, 0.14468077f, 0.29711527f, -0.24662566f, -0.119014986f, -0.1899639f, 0.11246697f, -0.0035374009f,
    -0.05602109f, -0.15539522f, 0.010730943f, 0.057116497f, -0.02037749f, 0.084210664f, -0.028235348f, 0.10574697f, 0.056925274f, 0.07922333f, -0.090088f, 0.1615985f,
    -0.0044301567f, -0.089945644f, 0.024176618f, -0.041844133f, 0.0015292584f, -0.043625206f, -0.09429898f, -0.06280405f, 0.06051604f, -0.028152643f, -0.21418124f, 0.13032125f,
    0.42565975f, -0.09571944f, -0.34494513f, 0.30004f, -0.073245734f, -0.028659137f, 0.0032105136f, -0.05009555f, -0.048971225f, 0.04814533f, 0.002843805f, -0.046224426f,
    -0.07495975f, 0.018714864f, 0.21229684f, -0.13614887f, 0.79988647f, -0.0697328f, 0.38232988f, 0.24165109f, 0.25947478f, -0.0009418982f, -0.17369923f, 0.10007766f,
    0.024117598f, 0.028611807f, 0.15090801f, -0.06344829f, -0.07982219f, 0.0900347f, 0.007609254f, -0.0034791247f, 0.013611781f, -0.13560618f, 0.09685799f, 0.06276075f,
    0.134693f, -0.14370437f, -0.25175703f, -0.0016138123f, -0.0075672898f, -0.13325731f, -0.061100446f, 0.0059743375f, -0.039018434f, -0.19668463f, -0.43018532f, 0.31886247f,
    0.4965479f, 0.114569925f, 0.19110382f, 0.27343535f, 0.0707728f, -0.11877004f, -0.25827697f, 0.37012872f, 0.1474777f, 0.07056952f, -0.14965728f, 0.061595406f,
    0.506543f, -0.16268773f, 0.455319f, -0.0702646f, 0.70102173f, -0.14041683f, 0.70184857f, 0.4817842f, -0.3389246f, -0.14463086f, 0.13763213f, -1.1259074f,
    0.47722015f, 0.38352612f, -0.04293366f, -0.5604627f, 0.17606944f, 0.15897374f, 0.13499324f, 0.29241478f, -0.032824475f, 0.11128662f, -0.22204424f, -0.051803727f,
    0.013195331f, -0.42040786f, -0.3950585f, 0.70745844f, 0.38646924f, -0.19080774f, -0.15171832f, -0.10742828f, -0.039278325f, 0.18421806f, -0.044948544f, 0.07902063f,
    -0.2149251f, 0.09913459f, -0.09743655f, -0.26899317f, -0.002695496f, -0.07554527f, -0.22373366f, 0.17830558f, -0.047994815f, -0.06789183f, -0.06755918f, -0.104452066f,
    -0.0493473f, -0.30411786f, -0.056439694f, -0.06582185f, -0.21309847f, 0.100670904f, -0.22966193f, -0.045954112f, 0.12728062f, -0.25081897f, -0.094699375f, -0.4036555f,
    0.060854495f, -0.64373237f, -0.21522263f, -0.6683476f, 0.063481025f, 0.11744312f, -0.043330096f, 0.33817932f, -0.06679828f, -0.23207302f, -0.10188898f, -0.10590511f,
    0.058780864f, 0.047292337f, -0.11834696f, 0.10076128f, -0.036641665f, 0.30200714f, -0.0002892557f, -0.10303763f, -0.10842604f, 0.042055763f, 0.29702973f, -0.07409644f,
    -0.030164458f, -0.012098744f, -0.06396587f, -0.08787527f, 0.051854923f, 0.12997511f, 0.11468497f, 0.15022379f, 0.007814715f, 0.014517445f, 0.025484756f, 0.01078619f,
    -0.29229385f, 0.040265664f, -0.15376821f, 0.075579196f, -0.05593569f, -0.045405343f, 0.12099204f, 0.1571252f, 0.17841713f, 0.04673325f, 0.14550509f, 0.08603346f,
    -0.049786013f, 0.06121843f, -0.16273825f, -0.13857752f, 0.06903744f, 0.2628764f, -0.13582836f, -0.35678583f, -0.13821034f, -0.019381443f, -0.19570538f, -0.09298511f,
    0.08965436f, 0.09745909f, 0.20055099f, 0.024967568f, 0.08144204f, 0.004633625f, 0.12809834f, -0.009431525f, 0.09784006f, 0.010729353f, 0.046643205f, -0.110926524f,
    -0.21556224f, 0.00016300633f, 0.122175336f, 0.15004392f, 0.013864355f, 0.24767809f, 0.13865592f, 0.0155424485f, -0.1450483f, -0.15688781f, -0.06195043f, -0.13745981f,
    0.018991318f, 0.55401963f, 0.11709872f, -0.028442185f, -0.46035343f, -0.10215539f, -0.60193926f, 0.47882316f, -0.23346989f, 0.037200127f, 0.22814943f, -0.08231696f,
    -0.36430013f, -0.011152757f, 0.48752213f, 0.29796222f, -0.07258066f, -0.023222538f, 0.23230423f, -0.30317304f, 0.03942911f, -0.06899803f, 0.23778579f, 0.07418621f,
    -0.17443737f, 0.33387753f, 0.007354842f, -0.123447575f, -0.1745315f, 0.11071779f, -0.11949625f, -0.22832453f, -0.024909232f, -0.0308135f, 0.12170621f, -0.13298757f,
    0.045828197f, -0.1532345f, -0.06633672f, 0.23591088f, 0.04964077f, 0.14091493f, 0.038343724f, -0.029780807f, 0.05762822f, -0.048930667f, -0.02434709f, 0.07109019f,
    -0.16039175f, 0.3004474f, -0.17278233f, 0.13677922f, 0.18838613f, 0.15054552f, 0.32901475f, -0.1288333f, 0.26378244f, -0.05119892f, 0.34533516f, 0.25180495f,
    0.19452183f, 0.0843233f, -0.08029368f, 0.39877903f, -0.07097129f, -0.26492423f, -0.055032317f, -0.093516104f, -0.11795062f, 0.04086253f, -0.07989471f, 0.059686553f,
    0.09378249f, 0.45851848f, 0.2510942f, 0.19599153f, 0.019765077f, -0.02920918f, -0.04125142f, -0.13859107f, 0.04400571f, -0.04015565f, 0.0140529545f, 0.05474095f,
    -0.014236042f, -0.0031431736f, -0.1551387f, 0.12515116f, -0.28528872f, 0.36161992f, 0.15750743f, -0.17111474f, 0.13792591f, -0.0657419f, -0.17471549f, 0.14650472f,
    0.034169197f, -0.019157575f, 0.23520657f, -0.20358163f, 0.02015035f, 0.12993371f, 0.11199667f, -0.09854378f, 0.5001741f, 0.03462961f, 0.24919736f, 0.08505297f,
    -0.20902094f, -0.24141377f, -0.15360375f, 0.049974803f, -0.037157424f, -0.048510186f, 0.20106035f, -0.118480384f, 0.086798504f, -0.009607818f, 0.034812123f, -0.005187592f,
    0.0351509f, 0.021755f, -0.04996161f, -0.041231696f, 0.0020545553f, 0.015730752f, -0.07507172f, 0.018597523f, -0.02393343f, 0.07624775f, 0.03892451f, -0.0025574185f,
    0.035725456f, 0.06809103f, 0.51926994f, -0.39983147f, -0.16402833f, -0.1243394f, -0.25922915f, 0.28285915f, 0.15959994f, -0.2351732f, 0.2650535f, -0.30193794f,
    -0.11468332f, 0.050777763f, -0.51894253f, 0.4408367f, -0.27042082f, 0.22243942f, 0.14902467f, 0.38428563f, 0.46612173f, 0.5169912f, -0.22330502f, -0.11300288f,
    -0.36141354f, 0.0668681f, 0.2984152f, 0.1275798f, -0.24121419f, 0.2952039f, -0.45109174f, -0.3822957f, 0.26543504f, -0.05742226f, -0.052103903f, -0.013124308f,
    -0.14358385f, -0.04024543f, 0.07665455f, -0.012301872f, -0.18752757f, -0.03913891f, 0.038205814f, -0.006583095f, -0.25550908f, -0.25725332f, -0.12454206f, -0.0058936924f,
    -0.0018946569f, 0.019746022f, -0.13080788f, 0.11450627f, -0.013743845f, -0.027179785f, -0.14425103f, 0.07109661f, 0.023703793f, 0.086905524f, 0.03151253f, 0.0132474145f,
    0.041018624f, 0.04548913f, 0.2718715f, -0.20008296f, -0.076830454f, 0.11652955f, 0.5068201f, -0.3082819f, 0.058615055f, -0.006765798f, -0.057522714f, 0.049981344f,
    -0.006897243f, -0.21763432f, 0.16896053f, -0.21176189f, -0.061227098f, 0.03566485f, 0.08901554f, -0.050980624f, 0.02327798f, 0.07662976f, 0.034811985f, -0.03238033f,
    -0.0021881019f, -0.030997375f, -0.069672935f, 0.04040273f, -0.1217442f, 0.104173124f, 0.09862539f, 0.020557549f, -0.022286594f, 0.10287763f, -0.021694934f, 0.07542515f,
    0.124069154f, -0.08579466f, -0.07816314f, 0.11332851f, -0.034682628f, -0.11038275f, 0.04750615f, -0.096100725f, 0.039588403f, -0.15149672f, -0.05529172f, 0.034304325f,
    -0.022520235f, -0.05023852f, -0.2674731f, 0.21886522f, -0.1948599f, -0.14946899f, -0.39548838f, 0.18042913f, -0.007919619f, 0.19826505f, 0.23789087f, 0.009140256f,
    0.11857748f, 0.18215668f, 0.13606293f, -0.09209675f, -0.080678545f, -0.020431137f, -0.07728839f, -0.051353537f, -0.07616472f, -0.0032800382f, -0.045657665f, -0.039144326f,
    -0.37786487f, -0.08877774f, 0.053579114f, -0.070886396f, 0.011311804f, 0.107276045f, 0.013236154f, 0.009832061f, 0.08292063f, 0.12258811f, 0.0005569043f, -0.009806432f,
    -0.28062925f, 0.15946878f, -0.1021801f, -0.06471589f, -0.26999477f, 0.21230288f, -0.14243907f, 0.2555922f, -0.09608517f, 0.26339412f, 0.20891234f, -0.23538485f,
    0.33958244f, -0.12569186f, 0.43289876f, -0.33462036f, 0.16265294f, 0.2625464f, -0.34452894f, 0.2233622f, 0.13850005f, -0.42999864f, -0.5385177f, -0.11035979f,
    0.51662f, -0.78238726f, -0.09422375f, 0.83759475f, 0.44468537f, 0.14301361f, 0.108906105f, 1.1596143f, -0.73757625f, -0.12369605f, 0.23523071f, 0.006587637f,
    -0.15445381f, 0.22757277f, 0.052819528f, 0.10183905f, -0.07912228f, -0.16998893f, -0.13360223f, 0.014348178f, -0.17778571f, -0.41047302f, 0.10241381f, -0.08526306f,
    0.14712952f, 0.048995696f, 0.05299946f, -0.06817572f, 0.1498064f, -0.079825334f, 0.40354064f, -0.31789717f, -0.1998377f, 0.00955295f, -0.32318407f, 0.30898204f,
    -0.039571725f, -0.026203401f, -0.16292085f, 0.08574385f, -0.6353329f, -0.56000775f, -0.17279743f, 0.18198174f, -0.19555812f, 0.056538377f, 0.34365895f, -0.07799055f,
    0.19011354f, -0.13952748f, 0.029196098f, -0.19596763f, -0.069196045f, -0.17402656f, 0.07948411f, -0.016226962f, 0.25592864f, 0.083498634f, -0.28515807f, 0.10789751f,
    0.0043962947f, 0.07085363f, 0.048724182f, -0.025131436f, -0.0049440865f, -0.033094388f, -0.032935806f, 0.04266025f, 0.20026933f, 0.0927841f, -0.006839351f, -0.013012285f,
    0.02021373f, 0.0014037411f, 0.0012718709f, 0.017278494f, -0.0067711817f, 0.08160003f, 0.0247279f, 0.03084815f, -0.026977416f, -0.02120602f, -0.025078611f, -0.029852165f,
    -0.011627478f, -0.012742972f, 0.022736797f, -0.0028815821f, -0.007515677f, 0.0172887f, -0.023259213f, 0.009608947f, -0.028660107f, -0.014015208f, -0.027838672f, -0.013171922f,
    0.0029435428f, 0.027047642f, -0.017478354f, 0.022834882f, -0.037572853f, -0.0034044068f, -0.0149029335f, -0.013362301f, 0.009827443f, -0.015742151f, -0.0074795415f, -0.0022266617f,
    -0.07579662f, -0.039754186f, -0.066026606f, -0.046816852f, 0.1099032f, 0.043956704f, 0.073109835f, 0.04680284f, -0.06896613f, -0.008838632f, -0.044584926f, -0.01319039f,
    -0.0021152915f, -0.04503326f, 0.027061926f, -0.028334105f, 0.15458213f, 0.059769996f, 0.09327123f, -0.028782733f, 0.023459995f, -0.15390377f, -0.13432898f, -0.1127775f,
    0.072764635f, -0.0020463336f, 0.034736466f, -0.0012086042f, -0.05847183f, -0.029952323f, 0.052969377f, 0.09590908f, -0.07476772f, -0.016574614f, 0.04131183f, 0.017335678f,
    0.009654406f, 0.072183535f, -0.002266456f, 0.086873695f, 9.310129e-05f, 0.0056416965f, -0.004188391f, 0.023132093f, -0.05183336f, -0.025825873f, -0.03684392f, -0.0075729224f,
    0.00878842f, 0.03869637f, -0.035759524f, 0.003345386f, -0.064184256f, -0.034568302f, -0.06672922f, -0.0686381f, -0.06794392f, -0.10685906f, 0.04679947f, -0.012535639f,
    0.006932529f, -0.007783515f, 0.109123886f, 0.13804391f, -0.03160699f, 0.050473f, -0.09030729f, 0.0649397f, 0.11466501f, 0.17912874f, -0.0081851315f, 0.052244574f,
    0.051632743f, 0.061941486f, 0.06546816f, 0.12174249f, -0.05104755f, -0.018193979f, -0.032196652f, -0.035292786f, 0.013612735f, -0.0024100312f, -0.068611205f, -0.07369285f,
    -0.019647537f, -0.066944756f, -0.010012875f, -0.06785739f, -0.062246565f, -0.087313406f, -0.044278186f, -0.09368995f, 0.052555013f, 0.13604961f, 0.05645059f, 0.08763303f,
    0.04218486f, -0.05028401f, 0.059086576f, -0.03545452f, 0.027737848f, 0.0043074046f, 0.0011001764f, -0.073026665f, -0.04094988f, 0.044061556f, -0.009812515f, 0.06841999f,
    -0.06612581f, 0.037223976f, -0.07759491f, -0.04356598f, -0.027558247f, 0.014248466f, -0.019813016f, -0.058107473f, -0.016717663f, -0.020424338f, 0.0053625097f, -0.009917319f,
    0.013678771f, 0.0113340765f, 0.0061787106f, -0.036083996f, -0.020179711f, -0.011310535f, 0.054827053f, -0.0008278952f, 0.028690035f, -0.012079616f, 0.11931408f, -0.048533775f,
    0.069336995f, 0.0049852817f, 0.013774468f, 0.035233382f, -0.07384821f, 0.0003354423f, -0.0059171803f, -0.04503906f, 0.08727279f, 0.005138857f, -0.17724465f, 0.055782065f,
    -0.20744391f, 0.24348328f, -0.3145766f, 0.17026486f, -0.022870807f, -0.01648648f, -0.05912279f, -0.012555373f, -0.066004686f, 0.03182394f, 0.16285324f, -0.1221846f,
    -0.31816196f, 0.007928748f, 0.43180224f, -0.015949022f, 0.16363169f, 0.14781676f, -0.2377973f, -0.1571377f, -0.09038187f, 0.0046504294f, 0.033955004f, -0.051421452f,
    0.046735536f, 0.006827522f, -0.121338f, 0.12671822f, 0.15833299f, -0.1858712f, -0.1942371f, 0.17336044f, -0.018145572f, -0.015550516f, 0.044410378f, 0.046016492f,
    0.084021375f, 0.05327457f, -0.008270992f, -0.045435544f, 0.07185879f, -0.131923f, 0.26721445f, -0.26745328f, -0.07093472f, 0.042701527f, 0.13793674f, -0.095621444f,
    0.016836504f, 0.010161949f, 0.021351453f, 0.01278978f
  }
};

// Stage 0A: NV12/P016 -> RGB + Luma with shared-memory 5x5 ClampHighlights -> half4 (ushort4)
extern "C" __global__ void a4k_yuv_clamp_highlights_f16(
    const unsigned char* y_plane, const unsigned char* uv_plane,
    unsigned int y_pitch, unsigned int uv_pitch,
    unsigned int src_w, unsigned int src_h,
    int is_p016, int color_matrix,
    ushort4* dst_f16, float clamp_strength
) {
    __shared__ float4 s_px[12][36];
    int bx = (int)blockIdx.x * 32 - 2;
    int by = (int)blockIdx.y * 8 - 2;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    for (int i = tid; i < 432; i += 256) {
        int ly = i / 36;
        int lx = i % 36;
        int sx = dev_clamp_i(bx + lx, 0, (int)src_w - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)src_h - 1);
        float r, g, b;
        sample_yuv_rgb(
            y_plane, uv_plane, y_pitch, uv_pitch,
            src_w, src_h, (unsigned int)sx, (unsigned int)sy,
            src_w, src_h, color_matrix, is_p016,
            r, g, b
        );
        float lum = 0.299f * r + 0.587f * g + 0.114f * b;
        s_px[ly][lx] = make_float4(r, g, b, lum);
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= src_w || dy >= src_h) return;

    int tx = (int)threadIdx.x + 2;
    int ty = (int)threadIdx.y + 2;
    float4 c = s_px[ty][tx];

    if (clamp_strength > 1e-5f) {
        float lmax = 0.0f;
        #pragma unroll
        for (int oy = -2; oy <= 2; ++oy) {
            #pragma unroll
            for (int ox = -2; ox <= 2; ++ox) {
                if (ox == 0 && oy == 0) continue;
                float nl = s_px[ty + oy][tx + ox].w;
                if (nl > lmax) lmax = nl;
            }
        }
        float new_lum = c.w < lmax ? c.w : lmax;
        float diff = (c.w - new_lum) * clamp_strength;
        c.x = dev_clamp01(c.x - diff);
        c.y = dev_clamp01(c.y - diff);
        c.z = dev_clamp01(c.z - diff);
        c.w = 0.299f * c.x + 0.587f * c.y + 0.114f * c.z;
    }

    dst_f16[(size_t)dy * src_w + dx] = float4_to_f16x4(c.x, c.y, c.z, c.w);
}

// Stage 0B: NCHW (Fp16/Fp32) -> RGB + Luma with shared-memory 5x5 ClampHighlights -> half4 (ushort4)
extern "C" __global__ void a4k_nchw_clamp_highlights_f16(
    const void* src_nchw, int is_f16,
    unsigned int tensor_w, unsigned int tensor_h,
    unsigned int content_w, unsigned int content_h, int is_bgr,
    ushort4* dst_f16, float clamp_strength
) {
    __shared__ float4 s_px[12][36];
    int bx = (int)blockIdx.x * 32 - 2;
    int by = (int)blockIdx.y * 8 - 2;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;
    unsigned int plane_stride = tensor_w * tensor_h;
    int r_ch = is_bgr ? 2 : 0;
    int b_ch = is_bgr ? 0 : 2;
    int cw = (int)content_w;
    int ch = (int)content_h;

    for (int i = tid; i < 432; i += 256) {
        int ly = i / 36;
        int lx = i % 36;
        int sx = dev_clamp_i(bx + lx, 0, cw - 1);
        int sy = dev_clamp_i(by + ly, 0, ch - 1);
        float r = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, sx, sy, cw, ch);
        float g = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, 1, sx, sy, cw, ch);
        float b = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, sx, sy, cw, ch);
        float lum = 0.299f * r + 0.587f * g + 0.114f * b;
        s_px[ly][lx] = make_float4(r, g, b, lum);
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= content_w || dy >= content_h) return;

    int tx = (int)threadIdx.x + 2;
    int ty = (int)threadIdx.y + 2;
    float4 c = s_px[ty][tx];

    if (clamp_strength > 1e-5f) {
        float lmax = 0.0f;
        #pragma unroll
        for (int oy = -2; oy <= 2; ++oy) {
            #pragma unroll
            for (int ox = -2; ox <= 2; ++ox) {
                if (ox == 0 && oy == 0) continue;
                float nl = s_px[ty + oy][tx + ox].w;
                if (nl > lmax) lmax = nl;
            }
        }
        float new_lum = c.w < lmax ? c.w : lmax;
        float diff = (c.w - new_lum) * clamp_strength;
        c.x = dev_clamp01(c.x - diff);
        c.y = dev_clamp01(c.y - diff);
        c.z = dev_clamp01(c.z - diff);
        c.w = 0.299f * c.x + 0.587f * c.y + 0.114f * c.z;
    }

    dst_f16[(size_t)dy * content_w + dx] = float4_to_f16x4(c.x, c.y, c.z, c.w);
}

// Fast Perceptual Anime4K Restore (shared-memory 36x12 tile + separable 5-tap DoG):
// Combines fast rational bilateral anti-ring/denoise, DoG Deblur (clamped to 3x3 bounds),
// ThinLines, and DarkLines in a single shared-memory pass.
extern "C" __global__ void a4k_fast_perceptual_restore_f16(
    const ushort4* src_f16,
    ushort4* dst_f16,
    unsigned int width,
    unsigned int height,
    float sharpen_strength,
    float line_darken,
    float denoise_strength,
    float thin_strength
) {
    __shared__ float4 s_px[12][36];
    __shared__ float s_hg[12][32];
    int bx = (int)blockIdx.x * 32 - 2;
    int by = (int)blockIdx.y * 8 - 2;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    for (int i = tid; i < 432; i += 256) {
        int ly = i / 36;
        int lx = i % 36;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        s_px[ly][lx] = f16x4_to_float4(src_f16[(size_t)sy * width + sx]);
    }
    __syncthreads();

    // Cooperative horizontal 5-tap Gaussian blur across all 12 rows (384 entries -> <= 2 steps)
    for (int i = tid; i < 384; i += 256) {
        int ly = i >> 5;
        int tx = (i & 31) + 2;
        s_hg[ly][i & 31] =
            0.06136f * (s_px[ly][tx - 2].w + s_px[ly][tx + 2].w) +
            0.24477f * (s_px[ly][tx - 1].w + s_px[ly][tx + 1].w) +
            0.38774f *  s_px[ly][tx].w;
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    int tx = (int)threadIdx.x + 2;
    int ty = (int)threadIdx.y + 2;
    float4 c = s_px[ty][tx];

    float base_r = c.x;
    float base_g = c.y;
    float base_b = c.z;
    float base_l = c.w;

    if (denoise_strength > 1e-4f) {
        float sigma_r = 0.035f + 0.085f * dev_clamp01(denoise_strength);
        float inv_sr2 = 0.5f / (sigma_r * sigma_r);
        float sum_r = 0.0f, sum_g = 0.0f, sum_b = 0.0f, sum_w = 0.0f;
        #pragma unroll
        for (int oy = -1; oy <= 1; ++oy) {
            #pragma unroll
            for (int ox = -1; ox <= 1; ++ox) {
                float4 v = s_px[ty + oy][tx + ox];
                float dr = v.x - c.x;
                float dg = v.y - c.y;
                float db = v.z - c.z;
                float d2 = dr * dr + dg * dg + db * db;
                float s2 = (float)(ox * ox + oy * oy) * 0.25f;
                float w = 1.0f / (1.0f + d2 * inv_sr2 + s2);
                sum_r += w * v.x;
                sum_g += w * v.y;
                sum_b += w * v.z;
                sum_w += w;
            }
        }
        float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
        float mix = dev_clamp01(denoise_strength);
        base_r = c.x + (sum_r * inv_w - c.x) * mix;
        base_g = c.y + (sum_g * inv_w - c.y) * mix;
        base_b = c.z + (sum_b * inv_w - c.z) * mix;
        base_l = 0.299f * base_r + 0.587f * base_g + 0.114f * base_b;
    }

    float delta = 0.0f;
    if (sharpen_strength > 1e-4f || line_darken > 1e-4f || thin_strength > 1e-4f) {
        float l_nw = s_px[ty - 1][tx - 1].w;
        float l_n  = s_px[ty - 1][tx].w;
        float l_ne = s_px[ty - 1][tx + 1].w;
        float l_w  = s_px[ty][tx - 1].w;
        float l_c  = c.w;
        float l_e  = s_px[ty][tx + 1].w;
        float l_sw = s_px[ty + 1][tx - 1].w;
        float l_s  = s_px[ty + 1][tx].w;
        float l_se = s_px[ty + 1][tx + 1].w;

        float lmin3 = dev_minf(dev_minf(dev_minf(l_nw, l_n), dev_minf(l_ne, l_w)),
                               dev_minf(dev_minf(l_c, l_e), dev_minf(l_sw, dev_minf(l_s, l_se))));
        float lmax3 = dev_maxf(dev_maxf(dev_maxf(l_nw, l_n), dev_maxf(l_ne, l_w)),
                               dev_maxf(dev_maxf(l_c, l_e), dev_maxf(l_sw, dev_maxf(l_s, l_se))));

        float g3 = (l_nw + 2.0f * l_n + l_ne + 2.0f * l_w + 4.0f * l_c + 2.0f * l_e + l_sw + 2.0f * l_s + l_se) * 0.0625f;
        int hx = (int)threadIdx.x;
        float g5 =
            0.06136f * (s_hg[ty - 2][hx] + s_hg[ty + 2][hx]) +
            0.24477f * (s_hg[ty - 1][hx] + s_hg[ty + 1][hx]) +
            0.38774f *  s_hg[ty][hx];

        float raw_dog = (l_c - g5) * sharpen_strength;
        float abs_dog = dev_fabs(raw_dog);
        const float NOISE_T = 0.002f;
        const float BLUR_T = 0.10f;
        float dog_t = raw_dog;
        if (abs_dog > NOISE_T) {
            float norm = dev_clamp01((abs_dog - NOISE_T) / (BLUR_T - NOISE_T));
            float curved = dev_powf(norm, 0.72f) * (BLUR_T - NOISE_T) + NOISE_T;
            dog_t = (raw_dog >= 0.0f) ? curved : -curved;
        }
        float dog_clamped = dev_clamp(l_c + dog_t, lmin3, lmax3) - l_c;

        float gx = (l_ne + 2.0f * l_e + l_se) - (l_nw + 2.0f * l_w + l_sw);
        float gy = (l_sw + 2.0f * l_s + l_se) - (l_nw + 2.0f * l_n + l_ne);
        float grad = (dev_fabs(gx) + dev_fabs(gy)) * 0.25f;
        float edge_w = dev_clamp01((grad - 0.012f) * 8.0f);
        float hp = l_c - g3;

        delta = dog_clamped + 0.24f * sharpen_strength * edge_w * hp;
        float dark_extra = 0.0f;
        if (hp < -0.006f && base_l < 0.48f) {
            delta -= line_darken * (-hp) * dev_clamp01((0.48f - base_l) * 2.1f);
            dark_extra = line_darken * 0.05f * dev_clamp01((0.42f - base_l) * 2.4f);
        }
        // Subtle true anti-bloating edge clarity only when thin_strength > 0 (never dilating dark rims
        // outward into bright skin, and strictly clamped inside [lmin3 - dark_extra, lmax3]).
        if (thin_strength > 1e-4f && grad > 0.025f && base_l > lmin3 + 0.03f && base_l < lmax3 - 0.03f) {
            float mid_l = 0.5f * (lmin3 + lmax3);
            if (base_l > mid_l) {
                delta += thin_strength * edge_w * (lmax3 - base_l) * 0.12f;
            }
        }
        float y_lo = dev_maxf(0.0f, lmin3 - dark_extra);
        float y_hi = lmax3;
        delta = dev_clamp(base_l + delta, y_lo, y_hi) - base_l;
    }

    float out_r = dev_clamp01(base_r + delta);
    float out_g = dev_clamp01(base_g + delta);
    float out_b = dev_clamp01(base_b + delta);
    float out_l = 0.299f * out_r + 0.587f * out_g + 0.114f * out_b;
    dst_f16[(size_t)dy * width + dx] = float4_to_f16x4(out_r, out_g, out_b, out_l);
}

// Standalone Anime4K 5x5 BilateralMean (shared-memory 36x12 tile) for Mode C / C+A
extern "C" __global__ void a4k_bilateral_mean_5x5_f16(
    const ushort4* src_f16,
    ushort4* dst_f16,
    unsigned int width,
    unsigned int height,
    float intensity_sigma,
    float spatial_sigma
) {
    __shared__ float4 s_px[12][36];
    int bx = (int)blockIdx.x * 32 - 2;
    int by = (int)blockIdx.y * 8 - 2;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    for (int i = tid; i < 432; i += 256) {
        int ly = i / 36;
        int lx = i % 36;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        s_px[ly][lx] = f16x4_to_float4(src_f16[(size_t)sy * width + sx]);
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    int tx = (int)threadIdx.x + 2;
    int ty = (int)threadIdx.y + 2;
    float4 c = s_px[ty][tx];

    float inv_2ss2 = 0.5f / (spatial_sigma * spatial_sigma);
    float luma_c = 0.299f * c.x + 0.587f * c.y + 0.114f * c.z;
    float sig_c = (luma_c + 0.05f) * intensity_sigma;
    float inv_2c = 0.5f / (3.0f * sig_c * sig_c);

    float sum_r = 0.0f, sum_g = 0.0f, sum_b = 0.0f;
    float sum_w = 0.0f;

    #pragma unroll
    for (int oy = -2; oy <= 2; ++oy) {
        #pragma unroll
        for (int ox = -2; ox <= 2; ++ox) {
            float4 v = s_px[ty + oy][tx + ox];
            float dr = v.x - c.x;
            float dg = v.y - c.y;
            float db = v.z - c.z;
            float d2 = dr * dr + dg * dg + db * db;
            float s2 = (float)(ox * ox + oy * oy);
            float w = dev_expf(-(s2 * inv_2ss2 + d2 * inv_2c));
            sum_r += w * v.x;
            sum_g += w * v.y;
            sum_b += w * v.z;
            sum_w += w;
        }
    }

    float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
    float r = dev_clamp01(sum_r * inv_w);
    float g = dev_clamp01(sum_g * inv_w);
    float b = dev_clamp01(sum_b * inv_w);
    float l = 0.299f * r + 0.587f * g + 0.114f * b;
    dst_f16[(size_t)dy * width + dx] = float4_to_f16x4(r, g, b, l);
}

__device__ __forceinline__ void mat4_col3_accum(
    const float* m, float vx, float vy, float vz,
    float& ax, float& ay, float& az, float& aw
) {
    ax += m[0] * vx + m[4] * vy + m[8]  * vz;
    ay += m[1] * vx + m[5] * vy + m[9]  * vz;
    az += m[2] * vx + m[6] * vy + m[10] * vz;
    aw += m[3] * vx + m[7] * vy + m[11] * vz;
}

__device__ __forceinline__ void mat4_col4_accum(
    const float* m, float4 v,
    float& ax, float& ay, float& az, float& aw
) {
    const float4* cols = reinterpret_cast<const float4*>(m);
    const float4 a = cols[0], b = cols[1], c = cols[2], d = cols[3];
    ax += a.x * v.x + b.x * v.y + c.x * v.z + d.x * v.w;
    ay += a.y * v.x + b.y * v.y + c.y * v.z + d.y * v.w;
    az += a.z * v.x + b.z * v.y + c.z * v.z + d.z * v.w;
    aw += a.w * v.x + b.w * v.y + c.w * v.z + d.w * v.w;
}

__device__ __forceinline__ float4 u2_read_f16(uint2 u) {
    return make_float4(
        f16_to_f32((unsigned short)(u.x & 0xffffu)),
        f16_to_f32((unsigned short)(u.x >> 16)),
        f16_to_f32((unsigned short)(u.y & 0xffffu)),
        f16_to_f32((unsigned short)(u.y >> 16))
    );
}

__device__ __forceinline__ float u2_luma(uint2 u) {
    return f16_to_f32((unsigned short)(u.y >> 16));
}

__device__ __forceinline__ uint2 float4_to_u2f16(float a, float b, float c, float d) {
    uint2 u;
    u.x = pack_f16x2(a, b);
    u.y = pack_f16x2(c, d);
    return u;
}

// Anime4K CNN Layer 0 (3x3x3 -> 4 channels): [32, 8, 1] full-warp coalescing + shared 34x10 tile
extern "C" __global__ void a4k_cnn_layer0_f16(
    const ushort4* main_f16,
    ushort4* feat0_f16,
    unsigned int width,
    unsigned int height,
    int net_id
) {
    __shared__ uint2 s_tile[10][34];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const uint2* src_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        s_tile[ly][lx] = src_u2[(size_t)sy * width + sx];
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    int tx = (int)threadIdx.x + 1;
    int ty = (int)threadIdx.y + 1;
    const float* w = A4K_CNN_WEIGHTS[net_id];

    float ax = w[108], ay = w[109], az = w[110], aw = w[111];
    int tap = 0;
    #pragma unroll
    for (int ox = -1; ox <= 1; ++ox) {
        #pragma unroll
        for (int oy = -1; oy <= 1; ++oy) {
            float4 v = u2_read_f16(s_tile[ty + oy][tx + ox]);
            mat4_col3_accum(w + tap * 12, v.x, v.y, v.z, ax, ay, az, aw);
            ++tap;
        }
    }

    ((uint2*)feat0_f16)[(size_t)dy * width + dx] = float4_to_u2f16(ax, ay, az, aw);
}

// Anime4K CNN Hidden Layer (1..6): [32, 8, 1] full-warp coalescing + shared 34x10 tile
extern "C" __global__ void a4k_cnn_hidden_f16(
    const ushort4* feat_in,
    ushort4* feat_out,
    unsigned int width,
    unsigned int height,
    int net_id,
    int hidden_idx
) {
    __shared__ uint2 s_tile[10][34];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const uint2* src_u2 = (const uint2*)feat_in;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        s_tile[ly][lx] = src_u2[(size_t)sy * width + sx];
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    int tx = (int)threadIdx.x + 1;
    int ty = (int)threadIdx.y + 1;
    const float* w = A4K_CNN_WEIGHTS[net_id] + 112 + hidden_idx * 292;

    float ax = w[288], ay = w[289], az = w[290], aw = w[291];
    int tap = 0;
    #pragma unroll
    for (int ox = -1; ox <= 1; ++ox) {
        #pragma unroll
        for (int oy = -1; oy <= 1; ++oy) {
            float4 v = u2_read_f16(s_tile[ty + oy][tx + ox]);
            float4 p = make_float4(dev_maxf(v.x, 0.0f), dev_maxf(v.y, 0.0f), dev_maxf(v.z, 0.0f), dev_maxf(v.w, 0.0f));
            float4 n = make_float4(dev_maxf(-v.x, 0.0f), dev_maxf(-v.y, 0.0f), dev_maxf(-v.z, 0.0f), dev_maxf(-v.w, 0.0f));
            mat4_col4_accum(w + tap * 16, p, ax, ay, az, aw);
            mat4_col4_accum(w + (9 + tap) * 16, n, ax, ay, az, aw);
            ++tap;
        }
    }

    ((uint2*)feat_out)[(size_t)dy * width + dx] = float4_to_u2f16(ax, ay, az, aw);
}

__device__ __forceinline__ float4 eval_cnn_last_1x1(
    const ushort4* f0, const ushort4* f1, const ushort4* f2,
    const ushort4* f3, const ushort4* f4, const ushort4* f5,
    const ushort4* f6, size_t idx, int net_id
) {
    const float* w = A4K_CNN_WEIGHTS[net_id] + 1864;
    float ax = w[224], ay = w[225], az = w[226], aw = w[227];
    const uint2* feats[7] = {
        (const uint2*)f0, (const uint2*)f1, (const uint2*)f2,
        (const uint2*)f3, (const uint2*)f4, (const uint2*)f5, (const uint2*)f6
    };
    #pragma unroll
    for (int k = 0; k < 7; ++k) {
        float4 v = u2_read_f16(feats[k][idx]);
        float4 p = make_float4(dev_maxf(v.x, 0.0f), dev_maxf(v.y, 0.0f), dev_maxf(v.z, 0.0f), dev_maxf(v.w, 0.0f));
        float4 n = make_float4(dev_maxf(-v.x, 0.0f), dev_maxf(-v.y, 0.0f), dev_maxf(-v.z, 0.0f), dev_maxf(-v.w, 0.0f));
        mat4_col4_accum(w + (2 * k) * 16, p, ax, ay, az, aw);
        mat4_col4_accum(w + (2 * k + 1) * 16, n, ax, ay, az, aw);
    }
    return make_float4(ax, ay, az, aw);
}

// Anime4K Restore CNN output layer (1x1x56 CReLU -> RGB residual + Overlay onto MAIN, [32, 8, 1])
extern "C" __global__ void a4k_cnn_restore_out_f16(
    const ushort4* main_f16,
    const ushort4* f0, const ushort4* f1, const ushort4* f2,
    const ushort4* f3, const ushort4* f4, const ushort4* f5, const ushort4* f6,
    ushort4* dst_f16,
    unsigned int width, unsigned int height,
    int net_id, float residual_scale
) {
    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    size_t idx = (size_t)dy * width + dx;
    float4 res = eval_cnn_last_1x1(f0, f1, f2, f3, f4, f5, f6, idx, net_id);
    float4 orig = u2_read_f16(((const uint2*)main_f16)[idx]);

    float r = dev_clamp01(orig.x + res.x * residual_scale);
    float g = dev_clamp01(orig.y + res.y * residual_scale);
    float b = dev_clamp01(orig.z + res.z * residual_scale);
    float l = 0.299f * r + 0.587f * g + 0.114f * b;
    ((uint2*)dst_f16)[idx] = float4_to_u2f16(r, g, b, l);
}

// Low-register streaming 2x2 DepthToSpace + Bilinear Overlay -> RGBA8 or half4 rows
__device__ __forceinline__ void eval_cnn_upscale_2x2_rows(
    const uint2 s_main[10][34],
    int tx, int ty,
    float4 res,
    float polish_darklines,
    float4& row0_l, float4& row0_r,
    float4& row1_l, float4& row1_r
) {
    float4 c = u2_read_f16(s_main[ty][tx]);
    float extra_dark = 0.0f;
    if (polish_darklines > 1e-5f && c.w < 0.72f) {
        float l_blur = (
            u2_luma(s_main[ty - 1][tx - 1]) + 2.0f * u2_luma(s_main[ty - 1][tx]) + u2_luma(s_main[ty - 1][tx + 1]) +
            2.0f * u2_luma(s_main[ty][tx - 1]) + 4.0f * c.w + 2.0f * u2_luma(s_main[ty][tx + 1]) +
            u2_luma(s_main[ty + 1][tx - 1]) + 2.0f * u2_luma(s_main[ty + 1][tx]) + u2_luma(s_main[ty + 1][tx + 1])
        ) * 0.0625f;
        float hp = c.w - l_blur;
        if (hp < -0.004f) {
            extra_dark = -polish_darklines * (-hp) * dev_clamp01(1.0f - c.w);
        }
    }

    const float w_c = 9.0f / 16.0f;
    const float w_e = 3.0f / 16.0f;
    const float w_d = 1.0f / 16.0f;

    float4 l = u2_read_f16(s_main[ty][tx - 1]);
    float4 r = u2_read_f16(s_main[ty][tx + 1]);
    float4 t  = u2_read_f16(s_main[ty - 1][tx]);
    float4 tl = u2_read_f16(s_main[ty - 1][tx - 1]);
    float4 tr = u2_read_f16(s_main[ty - 1][tx + 1]);
    float4 b  = u2_read_f16(s_main[ty + 1][tx]);
    float4 bl = u2_read_f16(s_main[ty + 1][tx - 1]);
    float4 br = u2_read_f16(s_main[ty + 1][tx + 1]);

    // Local 3x3 anti-ringing envelope eliminates CNN bright haloing (255 clipping) around thick black lines
    // while keeping 100% of neural subpixel edge reconstruction inside [min, max].
    float r_lo = dev_minf(dev_minf(dev_minf(tl.x, t.x), dev_minf(tr.x, l.x)), dev_minf(dev_minf(c.x, r.x), dev_minf(bl.x, dev_minf(b.x, br.x))));
    float r_hi = dev_maxf(dev_maxf(dev_maxf(tl.x, t.x), dev_maxf(tr.x, l.x)), dev_maxf(dev_maxf(c.x, r.x), dev_maxf(bl.x, dev_maxf(b.x, br.x))));
    float g_lo = dev_minf(dev_minf(dev_minf(tl.y, t.y), dev_minf(tr.y, l.y)), dev_minf(dev_minf(c.y, r.y), dev_minf(bl.y, dev_minf(b.y, br.y))));
    float g_hi = dev_maxf(dev_maxf(dev_maxf(tl.y, t.y), dev_maxf(tr.y, l.y)), dev_maxf(dev_maxf(c.y, r.y), dev_maxf(bl.y, dev_maxf(b.y, br.y))));
    float b_lo = dev_minf(dev_minf(dev_minf(tl.z, t.z), dev_minf(tr.z, l.z)), dev_minf(dev_minf(c.z, r.z), dev_minf(bl.z, dev_minf(b.z, br.z))));
    float b_hi = dev_maxf(dev_maxf(dev_maxf(tl.z, t.z), dev_maxf(tr.z, l.z)), dev_maxf(dev_maxf(c.z, r.z), dev_maxf(bl.z, dev_maxf(b.z, br.z))));
    r_lo = dev_maxf(0.0f, r_lo - 0.014f); r_hi = dev_minf(1.0f, r_hi + 0.008f);
    g_lo = dev_maxf(0.0f, g_lo - 0.014f); g_hi = dev_minf(1.0f, g_hi + 0.008f);
    b_lo = dev_maxf(0.0f, b_lo - 0.014f); b_hi = dev_minf(1.0f, b_hi + 0.008f);

    float clx = w_c * c.x + w_e * l.x, cly = w_c * c.y + w_e * l.y, clz = w_c * c.z + w_e * l.z;
    float crx = w_c * c.x + w_e * r.x, cry = w_c * c.y + w_e * r.y, crz = w_c * c.z + w_e * r.z;

    // Apply darkline polish proportionally per 2x2 subpixel (dark core only), avoiding 2x2 blocky rims.
    #define SUBPX_DARK_GATE(rr, gg, bb) (extra_dark * dev_clamp01((0.46f - (0.299f*(rr) + 0.587f*(gg) + 0.114f*(bb))) / 0.24f))
    {
        float p0r = clx + w_e * t.x + w_d * tl.x + res.x;
        float p0g = cly + w_e * t.y + w_d * tl.y + res.x;
        float p0b = clz + w_e * t.z + w_d * tl.z + res.x;
        float d0 = SUBPX_DARK_GATE(p0r, p0g, p0b);
        row0_l = make_float4(dev_clamp(p0r + d0, r_lo, r_hi), dev_clamp(p0g + d0, g_lo, g_hi), dev_clamp(p0b + d0, b_lo, b_hi), 0.0f);

        float p1r = crx + w_e * t.x + w_d * tr.x + res.y;
        float p1g = cry + w_e * t.y + w_d * tr.y + res.y;
        float p1b = crz + w_e * t.z + w_d * tr.z + res.y;
        float d1 = SUBPX_DARK_GATE(p1r, p1g, p1b);
        row0_r = make_float4(dev_clamp(p1r + d1, r_lo, r_hi), dev_clamp(p1g + d1, g_lo, g_hi), dev_clamp(p1b + d1, b_lo, b_hi), 0.0f);
    }
    {
        float p2r = clx + w_e * b.x + w_d * bl.x + res.z;
        float p2g = cly + w_e * b.y + w_d * bl.y + res.z;
        float p2b = clz + w_e * b.z + w_d * bl.z + res.z;
        float d2 = SUBPX_DARK_GATE(p2r, p2g, p2b);
        row1_l = make_float4(dev_clamp(p2r + d2, r_lo, r_hi), dev_clamp(p2g + d2, g_lo, g_hi), dev_clamp(p2b + d2, b_lo, b_hi), 0.0f);

        float p3r = crx + w_e * b.x + w_d * br.x + res.w;
        float p3g = cry + w_e * b.y + w_d * br.y + res.w;
        float p3b = crz + w_e * b.z + w_d * br.z + res.w;
        float d3 = SUBPX_DARK_GATE(p3r, p3g, p3b);
        row1_r = make_float4(dev_clamp(p3r + d3, r_lo, r_hi), dev_clamp(p3g + d3, g_lo, g_hi), dev_clamp(p3b + d3, b_lo, b_hi), 0.0f);
    }
    #undef SUBPX_DARK_GATE
}

// Fused Upscale-CNN-x2-(M) output + DepthToSpace + Bilinear Overlay -> direct 2x RGBA8! [32, 8, 1]
extern "C" __global__ void a4k_cnn_upscale_x2_to_rgba8(
    const ushort4* main_f16,
    const ushort4* f0, const ushort4* f1, const ushort4* f2,
    const ushort4* f3, const ushort4* f4, const ushort4* f5, const ushort4* f6,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int src_w, unsigned int src_h,
    int net_id, float polish_darklines
) {
    __shared__ uint2 s_main[10][34];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const uint2* main_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)src_w - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)src_h - 1);
        s_main[ly][lx] = main_u2[(size_t)sy * src_w + sx];
    }
    __syncthreads();

    unsigned int sx = blockIdx.x * 32u + threadIdx.x;
    unsigned int sy = blockIdx.y * 8u + threadIdx.y;
    if (sx >= src_w || sy >= src_h) return;

    size_t idx = (size_t)sy * src_w + sx;
    float4 res = eval_cnn_last_1x1(f0, f1, f2, f3, f4, f5, f6, idx, net_id);

    float4 p0, p1, p2, p3;
    eval_cnn_upscale_2x2_rows(s_main, (int)threadIdx.x + 1, (int)threadIdx.y + 1, res, polish_darklines, p0, p1, p2, p3);

    unsigned int ox = sx * 2u;
    unsigned int oy = sy * 2u;
    write_rgba8_pair_dithered(dst_rgba, dst_pitch, ox, oy,      p0.x, p0.y, p0.z, p1.x, p1.y, p1.z);
    write_rgba8_pair_dithered(dst_rgba, dst_pitch, ox, oy + 1u, p2.x, p2.y, p2.z, p3.x, p3.y, p3.z);
}

// Fused Upscale-CNN-x2-(M) output + DepthToSpace + Bilinear Overlay -> 2x half4 (ushort4), [32, 8, 1]
extern "C" __global__ void a4k_cnn_upscale_x2_to_f16(
    const ushort4* main_f16,
    const ushort4* f0, const ushort4* f1, const ushort4* f2,
    const ushort4* f3, const ushort4* f4, const ushort4* f5, const ushort4* f6,
    ushort4* dst_2x_f16,
    unsigned int src_w, unsigned int src_h,
    int net_id, float polish_darklines
) {
    __shared__ uint2 s_main[10][34];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const uint2* main_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)src_w - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)src_h - 1);
        s_main[ly][lx] = main_u2[(size_t)sy * src_w + sx];
    }
    __syncthreads();

    unsigned int sx = blockIdx.x * 32u + threadIdx.x;
    unsigned int sy = blockIdx.y * 8u + threadIdx.y;
    if (sx >= src_w || sy >= src_h) return;

    size_t idx = (size_t)sy * src_w + sx;
    float4 res = eval_cnn_last_1x1(f0, f1, f2, f3, f4, f5, f6, idx, net_id);

    float4 p0, p1, p2, p3;
    eval_cnn_upscale_2x2_rows(s_main, (int)threadIdx.x + 1, (int)threadIdx.y + 1, res, polish_darklines, p0, p1, p2, p3);

    unsigned int dst_w = src_w * 2u;
    size_t row0 = (size_t)(sy * 2u) * dst_w + sx * 2u;
    size_t row1 = row0 + dst_w;
    uint2* dst_u2 = (uint2*)dst_2x_f16;
    dst_u2[row0]      = float4_to_u2f16(p0.x, p0.y, p0.z, 0.299f * p0.x + 0.587f * p0.y + 0.114f * p0.z);
    dst_u2[row0 + 1u] = float4_to_u2f16(p1.x, p1.y, p1.z, 0.299f * p1.x + 0.587f * p1.y + 0.114f * p1.z);
    dst_u2[row1]      = float4_to_u2f16(p2.x, p2.y, p2.z, 0.299f * p2.x + 0.587f * p2.y + 0.114f * p2.z);
    dst_u2[row1 + 1u] = float4_to_u2f16(p3.x, p3.y, p3.z, 0.299f * p3.x + 0.587f * p3.y + 0.114f * p3.z);
}

__device__ __forceinline__ float4 read_f16x4_clamped(
    const ushort4* src, int x, int y, int w, int h
) {
    int cx = dev_clamp_i(x, 0, w - 1);
    int cy = dev_clamp_i(y, 0, h - 1);
    return f16x4_to_float4(src[(size_t)cy * w + cx]);
}

__device__ __forceinline__ void catmull_weights(float t, float w[4]) {
    float t2 = t * t;
    float t3 = t2 * t;
    w[0] = -0.5f * t + t2 - 0.5f * t3;
    w[1] = 1.0f - 2.5f * t2 + 1.5f * t3;
    w[2] = 0.5f * t + 2.0f * t2 - 1.5f * t3;
    w[3] = -0.5f * t2 + 0.5f * t3;
}

// Low-register, coalesced [32, 8, 1] shared-tile Catmull-Rom 4x4 & SSAA/Mitchell downscale -> RGBA8
extern "C" __global__ void a4k_half4_upscale_rgba8(
    const ushort4* src_f16,
    unsigned int src_w, unsigned int src_h,
    unsigned char* dst_rgba, unsigned int dst_pitch,
    unsigned int out_w, unsigned int out_h,
    float polish_darklines
) {
    __shared__ uint2 s_tile[18][56]; // 8064 bytes: fits 32x8 upscale & <=1.75x downscale (4K->2K!) with full 32-wide warp coalescing!

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    if (src_w == out_w && src_h == out_h && polish_darklines <= 1e-5f) {
        if (dx >= out_w || dy >= out_h) return;
        uint2 u = ((const uint2*)src_f16)[(size_t)dy * src_w + dx];
        float4 c = u2_read_f16(u);
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx, dy, c.x, c.y, c.z);
        return;
    }

    float scale_x = (float)src_w / (float)out_w;
    float scale_y = (float)src_h / (float)out_h;
    int sw = (int)src_w;
    int sh = (int)src_h;
    const uint2* src_u2 = (const uint2*)src_f16;

    if (scale_x > 1.05f || scale_y > 1.05f) {
        if (scale_x <= 2.20f && scale_y <= 2.20f) {
            float x_blk_start = ((float)(blockIdx.x * 32u) + 0.5f) * scale_x - 0.85f * scale_x - 0.5f;
            float y_blk_start = ((float)(blockIdx.y * 8u) + 0.5f) * scale_y - 0.85f * scale_y - 0.5f;
            float x_blk_end = ((float)((blockIdx.x + 1u) * 32u - 1u) + 0.5f) * scale_x + 0.85f * scale_x - 0.5f;
            float y_blk_end = ((float)((blockIdx.y + 1u) * 8u - 1u) + 0.5f) * scale_y + 0.85f * scale_y - 0.5f;
            int bx = dev_floor_i(x_blk_start);
            int by = dev_floor_i(y_blk_start);
            int ex = dev_floor_i(x_blk_end) + 1;
            int ey = dev_floor_i(y_blk_end) + 1;
            int span_w = ex - bx + 1;
            int span_h = ey - by + 1;
            bool use_shared = (span_w >= 2 && span_w <= 56 && span_h >= 2 && span_h <= 18);
            if (use_shared) {
                int total = span_w * span_h;
                for (int i = tid; i < total; i += 256) {
                    int ly = i / span_w;
                    int lx = i % span_w;
                    int cx = dev_clamp_i(bx + lx, 0, sw - 1);
                    int cy = dev_clamp_i(by + ly, 0, sh - 1);
                    s_tile[ly][lx] = src_u2[(size_t)cy * sw + cx];
                }
                __syncthreads();
            }

            if (dx >= out_w || dy >= out_h) return;
            float cx_f = ((float)dx + 0.5f) * scale_x - 0.5f;
            float cy_f = ((float)dy + 0.5f) * scale_y - 0.5f;
            const float offs[4] = { -0.85f, -0.28f, 0.28f, 0.85f };
            float sr = 0.0f, sg = 0.0f, sb = 0.0f, sum_w = 0.0f;
            float mr0 = 1e9f, mr1 = -1e9f, mg0 = 1e9f, mg1 = -1e9f, mb0 = 1e9f, mb1 = -1e9f;
            #pragma unroll
            for (int ry = 0; ry < 4; ++ry) {
                float sy_f = cy_f + offs[ry] * scale_y;
                int y0 = dev_floor_i(sy_f);
                float fy = sy_f - (float)y0;
                float wy = mitchell_1d(offs[ry]);
                #pragma unroll
                for (int rx = 0; rx < 4; ++rx) {
                    float sx_f = cx_f + offs[rx] * scale_x;
                    int x0 = dev_floor_i(sx_f);
                    float fx = sx_f - (float)x0;
                    float w = wy * mitchell_1d(offs[rx]);
                    sum_w += w;
                    float4 p00, p10, p01, p11;
                    if (use_shared) {
                        int lx = dev_clamp_i(x0 - bx, 0, span_w - 2);
                        int ly = dev_clamp_i(y0 - by, 0, span_h - 2);
                        p00 = u2_read_f16(s_tile[ly][lx]);
                        p10 = u2_read_f16(s_tile[ly][lx + 1]);
                        p01 = u2_read_f16(s_tile[ly + 1][lx]);
                        p11 = u2_read_f16(s_tile[ly + 1][lx + 1]);
                    } else {
                        p00 = read_f16x4_clamped(src_f16, x0,     y0,     sw, sh);
                        p10 = read_f16x4_clamped(src_f16, x0 + 1, y0,     sw, sh);
                        p01 = read_f16x4_clamped(src_f16, x0,     y0 + 1, sw, sh);
                        p11 = read_f16x4_clamped(src_f16, x0 + 1, y0 + 1, sw, sh);
                    }
                    float tr = p00.x + (p10.x - p00.x) * fx;
                    float br = p01.x + (p11.x - p01.x) * fx;
                    float tg = p00.y + (p10.y - p00.y) * fx;
                    float bg = p01.y + (p11.y - p01.y) * fx;
                    float tb = p00.z + (p10.z - p00.z) * fx;
                    float bb = p01.z + (p11.z - p01.z) * fx;
                    float vr = tr + (br - tr) * fy;
                    float vg = tg + (bg - tg) * fy;
                    float vb = tb + (bb - tb) * fy;
                    sr += w * vr;
                    sg += w * vg;
                    sb += w * vb;
                    if ((ry == 1 || ry == 2) && (rx == 1 || rx == 2)) {
                        mr0 = dev_minf(mr0, vr); mr1 = dev_maxf(mr1, vr);
                        mg0 = dev_minf(mg0, vg); mg1 = dev_maxf(mg1, vg);
                        mb0 = dev_minf(mb0, vb); mb1 = dev_maxf(mb1, vb);
                    }
                }
            }
            float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
            write_rgba8_pixel_dithered(
                dst_rgba, dst_pitch, dx, dy,
                dev_clamp(sr * inv_w, mr0 - 0.004f, mr1 + 0.004f),
                dev_clamp(sg * inv_w, mg0 - 0.004f, mg1 + 0.004f),
                dev_clamp(sb * inv_w, mb0 - 0.004f, mb1 + 0.004f)
            );
            return;
        }

        int taps_x = (int)(scale_x + 0.99f);
        int taps_y = (int)(scale_y + 0.99f);
        if (taps_x < 1) taps_x = 1;
        if (taps_y < 1) taps_y = 1;
        if (taps_x > 8) taps_x = 8;
        if (taps_y > 8) taps_y = 8;

        float x_blk_start = (float)(blockIdx.x * 32u) * scale_x;
        float y_blk_start = (float)(blockIdx.y * 8u) * scale_y;
        float x_blk_end = (float)((blockIdx.x + 1u) * 32u - 1u) * scale_x;
        float y_blk_end = (float)((blockIdx.y + 1u) * 8u - 1u) * scale_y;
        float step_x = scale_x / (float)taps_x;
        float step_y = scale_y / (float)taps_y;

        int bx = dev_floor_i(x_blk_start + 0.5f * step_x - 0.5f);
        int by = dev_floor_i(y_blk_start + 0.5f * step_y - 0.5f);
        int ex = dev_floor_i(x_blk_end + ((float)(taps_x - 1) + 0.5f) * step_x - 0.5f) + 1;
        int ey = dev_floor_i(y_blk_end + ((float)(taps_y - 1) + 0.5f) * step_y - 0.5f) + 1;
        int span_w = ex - bx + 1;
        int span_h = ey - by + 1;
        bool use_shared = (span_w >= 2 && span_w <= 56 && span_h >= 2 && span_h <= 18);
        if (use_shared) {
            int total = span_w * span_h;
            for (int i = tid; i < total; i += 256) {
                int ly = i / span_w;
                int lx = i % span_w;
                int cx = dev_clamp_i(bx + lx, 0, sw - 1);
                int cy = dev_clamp_i(by + ly, 0, sh - 1);
                s_tile[ly][lx] = src_u2[(size_t)cy * sw + cx];
            }
            __syncthreads();
        }

        if (dx >= out_w || dy >= out_h) return;
        float x_start = (float)dx * scale_x;
        float y_start = (float)dy * scale_y;
        float sr = 0.0f, sg = 0.0f, sb = 0.0f, sum_w = 0.0f;
        for (int ty_i = 0; ty_i < taps_y; ++ty_i) {
            float sy_f = y_start + ((float)ty_i + 0.5f) * step_y - 0.5f;
            int y0 = dev_floor_i(sy_f);
            float fy = sy_f - (float)y0;
            float uy = ((float)ty_i + 0.5f) / (float)taps_y - 0.5f;
            float wy = 0.55f + 0.45f * dev_cosf(6.2831853f * uy);
            for (int tx_i = 0; tx_i < taps_x; ++tx_i) {
                float sx_f = x_start + ((float)tx_i + 0.5f) * step_x - 0.5f;
                int x0 = dev_floor_i(sx_f);
                float fx = sx_f - (float)x0;
                float ux = ((float)tx_i + 0.5f) / (float)taps_x - 0.5f;
                float w = wy * (0.55f + 0.45f * dev_cosf(6.2831853f * ux));
                sum_w += w;
                float4 p00, p10, p01, p11;
                if (use_shared) {
                    int lx = dev_clamp_i(x0 - bx, 0, span_w - 2);
                    int ly = dev_clamp_i(y0 - by, 0, span_h - 2);
                    p00 = u2_read_f16(s_tile[ly][lx]);
                    p10 = u2_read_f16(s_tile[ly][lx + 1]);
                    p01 = u2_read_f16(s_tile[ly + 1][lx]);
                    p11 = u2_read_f16(s_tile[ly + 1][lx + 1]);
                } else {
                    p00 = read_f16x4_clamped(src_f16, x0,     y0,     sw, sh);
                    p10 = read_f16x4_clamped(src_f16, x0 + 1, y0,     sw, sh);
                    p01 = read_f16x4_clamped(src_f16, x0,     y0 + 1, sw, sh);
                    p11 = read_f16x4_clamped(src_f16, x0 + 1, y0 + 1, sw, sh);
                }
                float tr = p00.x + (p10.x - p00.x) * fx;
                float br = p01.x + (p11.x - p01.x) * fx;
                float tg = p00.y + (p10.y - p00.y) * fx;
                float bg = p01.y + (p11.y - p01.y) * fx;
                float tb = p00.z + (p10.z - p00.z) * fx;
                float bb = p01.z + (p11.z - p01.z) * fx;
                sr += w * (tr + (br - tr) * fy);
                sg += w * (tg + (bg - tg) * fy);
                sb += w * (tb + (bb - tb) * fy);
            }
        }
        float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
        write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx, dy, sr * inv_w, sg * inv_w, sb * inv_w);
        return;
    }

    int ix_min = dev_floor_i(((float)(blockIdx.x * 32u) + 0.5f) * scale_x - 0.5f) - 1;
    int iy_min = dev_floor_i(((float)(blockIdx.y * 8u) + 0.5f) * scale_y - 0.5f) - 1;
    int ix_max = dev_floor_i(((float)((blockIdx.x + 1u) * 32u - 1u) + 0.5f) * scale_x - 0.5f) + 2;
    int iy_max = dev_floor_i(((float)((blockIdx.y + 1u) * 8u - 1u) + 0.5f) * scale_y - 0.5f) + 2;
    int span_w = ix_max - ix_min + 1;
    int span_h = iy_max - iy_min + 1;
    bool use_shared = (span_w >= 4 && span_w <= 56 && span_h >= 4 && span_h <= 18);
    if (use_shared) {
        int total = span_w * span_h;
        for (int i = tid; i < total; i += 256) {
            int ly = i / span_w;
            int lx = i % span_w;
            int cx = dev_clamp_i(ix_min + lx, 0, sw - 1);
            int cy = dev_clamp_i(iy_min + ly, 0, sh - 1);
            s_tile[ly][lx] = src_u2[(size_t)cy * sw + cx];
        }
        __syncthreads();
    }

    if (dx >= out_w || dy >= out_h) return;

    float sx = ((float)dx + 0.5f) * scale_x - 0.5f;
    float sy = ((float)dy + 0.5f) * scale_y - 0.5f;
    int ix = dev_floor_i(sx);
    int iy = dev_floor_i(sy);
    float tx = sx - (float)ix;
    float ty = sy - (float)iy;

    float wx[4], wy[4];
    catmull_weights(tx, wx);
    catmull_weights(ty, wy);

    float vr = 0.0f, vg = 0.0f, vb = 0.0f;
    float min_r = 1e9f, max_r = -1e9f;
    float min_g = 1e9f, max_g = -1e9f;
    float min_b = 1e9f, max_b = -1e9f;
    int lx0 = use_shared ? dev_clamp_i(ix - 1 - ix_min, 0, span_w - 4) : (ix - 1 - ix_min);
    int ly0 = use_shared ? dev_clamp_i(iy - 1 - iy_min, 0, span_h - 4) : (iy - 1 - iy_min);

    #pragma unroll
    for (int r = 0; r < 4; ++r) {
        float rr = 0.0f, gg = 0.0f, bb = 0.0f;
        int py = iy - 1 + r;
        #pragma unroll
        for (int c = 0; c < 4; ++c) {
            float4 px = use_shared
                ? u2_read_f16(s_tile[ly0 + r][lx0 + c])
                : read_f16x4_clamped(src_f16, ix - 1 + c, py, sw, sh);
            float wc = wx[c];
            rr += wc * px.x;
            gg += wc * px.y;
            bb += wc * px.z;
            if ((r == 1 || r == 2) && (c == 1 || c == 2)) {
                min_r = dev_minf(min_r, px.x); max_r = dev_maxf(max_r, px.x);
                min_g = dev_minf(min_g, px.y); max_g = dev_maxf(max_g, px.y);
                min_b = dev_minf(min_b, px.z); max_b = dev_maxf(max_b, px.z);
            }
        }
        float wrow = wy[r];
        vr += wrow * rr;
        vg += wrow * gg;
        vb += wrow * bb;
    }

    vr = dev_clamp01(dev_clamp(vr, min_r, max_r));
    vg = dev_clamp01(dev_clamp(vg, min_g, max_g));
    vb = dev_clamp01(dev_clamp(vb, min_b, max_b));

    if (polish_darklines > 1e-5f && use_shared) {
        float y_out = 0.299f * vr + 0.587f * vg + 0.114f * vb;
        if (y_out < 0.46f) {
            int cx = lx0 + ((tx >= 0.5f) ? 2 : 1);
            int cy = ly0 + ((ty >= 0.5f) ? 2 : 1);
            float yc = u2_luma(s_tile[cy][cx]);
            float y_blur = (
                u2_luma(s_tile[cy - 1][cx - 1]) + 2.0f * u2_luma(s_tile[cy - 1][cx]) + u2_luma(s_tile[cy - 1][cx + 1]) +
                2.0f * u2_luma(s_tile[cy][cx - 1]) + 4.0f * yc + 2.0f * u2_luma(s_tile[cy][cx + 1]) +
                u2_luma(s_tile[cy + 1][cx - 1]) + 2.0f * u2_luma(s_tile[cy + 1][cx]) + u2_luma(s_tile[cy + 1][cx + 1])
            ) * 0.0625f;
            float hp = yc - y_blur;
            if (hp < -0.005f) {
                float d = -polish_darklines * (-hp) * dev_clamp01((0.46f - y_out) / 0.24f);
                vr = dev_clamp01(vr + d);
                vg = dev_clamp01(vg + d);
                vb = dev_clamp01(vb + d);
            }
        }
    }

    write_rgba8_pixel_dithered(dst_rgba, dst_pitch, dx, dy, vr, vg, vb);
}

// Half4 (f16x4) intermediate Mitchell/Hann-cosine downscaler -> half4 (used for 2.4x..4x multi-stage VL cascade)
extern "C" __global__ void a4k_half4_resample_f16(
    const ushort4* src_f16,
    unsigned int src_w, unsigned int src_h,
    ushort4* dst_f16,
    unsigned int out_w, unsigned int out_h
) {
    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    float scale_x = (float)src_w / (float)out_w;
    float scale_y = (float)src_h / (float)out_h;
    int sw = (int)src_w;
    int sh = (int)src_h;
    float cx_f = ((float)dx + 0.5f) * scale_x - 0.5f;
    float cy_f = ((float)dy + 0.5f) * scale_y - 0.5f;

    const float offs[4] = { -0.85f, -0.28f, 0.28f, 0.85f };
    float sr = 0.0f, sg = 0.0f, sb = 0.0f, sum_w = 0.0f;
    float mr0 = 1e9f, mr1 = -1e9f, mg0 = 1e9f, mg1 = -1e9f, mb0 = 1e9f, mb1 = -1e9f;
    #pragma unroll
    for (int ry = 0; ry < 4; ++ry) {
        float sy_f = cy_f + offs[ry] * scale_y;
        int y0 = dev_floor_i(sy_f);
        float fy = sy_f - (float)y0;
        float wy = mitchell_1d(offs[ry]);
        #pragma unroll
        for (int rx = 0; rx < 4; ++rx) {
            float sx_f = cx_f + offs[rx] * scale_x;
            int x0 = dev_floor_i(sx_f);
            float fx = sx_f - (float)x0;
            float w = wy * mitchell_1d(offs[rx]);
            sum_w += w;
            float4 p00 = read_f16x4_clamped(src_f16, x0,     y0,     sw, sh);
            float4 p10 = read_f16x4_clamped(src_f16, x0 + 1, y0,     sw, sh);
            float4 p01 = read_f16x4_clamped(src_f16, x0,     y0 + 1, sw, sh);
            float4 p11 = read_f16x4_clamped(src_f16, x0 + 1, y0 + 1, sw, sh);
            float tr = p00.x + (p10.x - p00.x) * fx;
            float br = p01.x + (p11.x - p01.x) * fx;
            float tg = p00.y + (p10.y - p00.y) * fx;
            float bg = p01.y + (p11.y - p01.y) * fx;
            float tb = p00.z + (p10.z - p00.z) * fx;
            float bb = p01.z + (p11.z - p01.z) * fx;
            float vr = tr + (br - tr) * fy;
            float vg = tg + (bg - tg) * fy;
            float vb = tb + (bb - tb) * fy;
            sr += w * vr;
            sg += w * vg;
            sb += w * vb;
            if ((ry == 1 || ry == 2) && (rx == 1 || rx == 2)) {
                mr0 = dev_minf(mr0, vr); mr1 = dev_maxf(mr1, vr);
                mg0 = dev_minf(mg0, vg); mg1 = dev_maxf(mg1, vg);
                mb0 = dev_minf(mb0, vb); mb1 = dev_maxf(mb1, vb);
            }
        }
    }
    float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
    float r = dev_clamp01(dev_clamp(sr * inv_w, mr0 - 0.004f, mr1 + 0.004f));
    float g = dev_clamp01(dev_clamp(sg * inv_w, mg0 - 0.004f, mg1 + 0.004f));
    float b = dev_clamp01(dev_clamp(sb * inv_w, mb0 - 0.004f, mb1 + 0.004f));
    float lum = 0.299f * r + 0.587f * g + 0.114f * b;
    ((uint2*)dst_f16)[(size_t)dy * out_w + dx] = float4_to_u2f16(r, g, b, lum);
}

// Adaptive GPU Debanding (half4 -> half4): removes 8-bit contour banding while keeping sharp edges intact.
__device__ __forceinline__ float rgb_delta_max(float4 a, float4 b) {
    return dev_maxf(dev_fabs(a.x - b.x), dev_maxf(dev_fabs(a.y - b.y), dev_fabs(a.z - b.z)));
}

extern "C" __global__ void a4k_deband_f16(
    const ushort4* src_f16,
    ushort4* dst_f16,
    unsigned int width,
    unsigned int height,
    float strength,
    float threshold,
    float range_px
) {
    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    size_t idx = (size_t)dy * width + dx;
    float4 c = u2_read_f16(((const uint2*)src_f16)[idx]);
    if (strength <= 1e-4f || threshold <= 1e-5f) {
        ((uint2*)dst_f16)[idx] = float4_to_u2f16(c.x, c.y, c.z, c.w);
        return;
    }

    float theta = 6.2831853f * ign_noise(dx, dy);
    float r_dist = dev_maxf(2.0f, range_px) * (0.45f + 0.55f * ign_noise(dx + 13u, dy + 29u));
    float cs = dev_cosf(theta) * r_dist;
    float sn = dev_sinf(theta) * r_dist;

    int w = (int)width;
    int h = (int)height;
    float4 p0 = read_f16x4_clamped(src_f16, (int)((float)dx + cs + 0.5f), (int)((float)dy + sn + 0.5f), w, h);
    float4 p1 = read_f16x4_clamped(src_f16, (int)((float)dx - cs + 0.5f), (int)((float)dy - sn + 0.5f), w, h);
    float4 p2 = read_f16x4_clamped(src_f16, (int)((float)dx - sn + 0.5f), (int)((float)dy + cs + 0.5f), w, h);
    float4 p3 = read_f16x4_clamped(src_f16, (int)((float)dx + sn + 0.5f), (int)((float)dy - cs + 0.5f), w, h);

    // Protect thin details even when the two sides have identical luminance.
    float4 n_l = read_f16x4_clamped(src_f16, (int)dx - 1, (int)dy, w, h);
    float4 n_r = read_f16x4_clamped(src_f16, (int)dx + 1, (int)dy, w, h);
    float4 n_u = read_f16x4_clamped(src_f16, (int)dx, (int)dy - 1, w, h);
    float4 n_d = read_f16x4_clamped(src_f16, (int)dx, (int)dy + 1, w, h);
    float local_edge = dev_maxf(
        dev_maxf(rgb_delta_max(n_r, c), rgb_delta_max(n_l, c)),
        dev_maxf(rgb_delta_max(n_d, c), rgb_delta_max(n_u, c))
    );

    float max_diff = dev_maxf(
        dev_maxf(rgb_delta_max(p0, c), rgb_delta_max(p1, c)),
        dev_maxf(rgb_delta_max(p2, c), rgb_delta_max(p3, c))
    );
    max_diff = dev_maxf(max_diff, local_edge);

    if (max_diff < threshold) {
        float w_blend = dev_clamp01(strength) * (1.0f - max_diff / threshold);
        float ar = 0.25f * (p0.x + p1.x + p2.x + p3.x);
        float ag = 0.25f * (p0.y + p1.y + p2.y + p3.y);
        float ab = 0.25f * (p0.z + p1.z + p2.z + p3.z);
        float grain = tpdf_sub_lsb(dx + 7u, dy + 11u) * (0.65f / 255.0f) * w_blend;
        c.x = dev_clamp01(c.x + (ar - c.x) * w_blend + grain);
        c.y = dev_clamp01(c.y + (ag - c.y) * w_blend + grain);
        c.z = dev_clamp01(c.z + (ab - c.z) * w_blend + grain);
        c.w = 0.299f * c.x + 0.587f * c.y + 0.114f * c.z;
    }

    ((uint2*)dst_f16)[idx] = float4_to_u2f16(c.x, c.y, c.z, c.w);
}

// Mode-conditioned NCHW preprocessing (out-of-place, supports Fp16/Fp32 + RGB/BGR):
// Applies adaptive IGN deband, edge-preserving 3x3 bilateral denoise, highlight clamp, & mild DoG micro-clarity before AI SR.
extern "C" __global__ void nchw_condition(
    const void* src_nchw,
    void* dst_nchw,
    int is_f16,
    unsigned int tensor_w,
    unsigned int tensor_h,
    unsigned int content_w,
    unsigned int content_h,
    int is_bgr,
    float deband_strength,
    float bilateral_strength,
    float clamp_strength,
    float sharpen_pre
) {
    __shared__ float4 s_px[12][36];
    int bx = (int)blockIdx.x * 32 - 2;
    int by = (int)blockIdx.y * 8 - 2;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;
    size_t plane_stride = (size_t)tensor_w * tensor_h;
    int r_ch = is_bgr ? 2 : 0;
    int b_ch = is_bgr ? 0 : 2;
    int cw = (int)content_w;
    int ch = (int)content_h;

    for (int i = tid; i < 432; i += 256) {
        int ly = i / 36;
        int lx = i % 36;
        int sx = dev_clamp_i(bx + lx, 0, cw - 1);
        int sy = dev_clamp_i(by + ly, 0, ch - 1);
        float r = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, sx, sy, cw, ch);
        float g = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, 1, sx, sy, cw, ch);
        float b = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, sx, sy, cw, ch);
        float lum = 0.299f * r + 0.587f * g + 0.114f * b;
        s_px[ly][lx] = make_float4(r, g, b, lum);
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= tensor_w || dy >= tensor_h) return;

    float r, g, b;
    if (dx >= content_w || dy >= content_h) {
        int sx = dev_clamp_i((int)dx, 0, cw - 1);
        int sy = dev_clamp_i((int)dy, 0, ch - 1);
        r = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, sx, sy, cw, ch);
        g = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, 1, sx, sy, cw, ch);
        b = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, sx, sy, cw, ch);
    } else {
        int tx = (int)threadIdx.x + 2;
        int ty = (int)threadIdx.y + 2;
        float4 c = s_px[ty][tx];
        r = c.x; g = c.y; b = c.z;
        float lum = c.w;

        // 1) Adaptive IGN Deband on flat/gradient zones
        const float thresh = 0.024f;
        float edge1 = dev_maxf(
            dev_maxf(rgb_delta_max(s_px[ty][tx + 1], c), rgb_delta_max(s_px[ty][tx - 1], c)),
            dev_maxf(rgb_delta_max(s_px[ty + 1][tx], c), rgb_delta_max(s_px[ty - 1][tx], c))
        );
        if (deband_strength > 1e-4f && edge1 < thresh) {
            float theta = 6.2831853f * ign_noise(dx, dy);
            float rad = 7.5f * (0.45f + 0.55f * ign_noise(dx + 13u, dy + 29u));
            int xo = dev_floor_i(dev_cosf(theta) * rad + 0.5f);
            int yo = dev_floor_i(dev_sinf(theta) * rad + 0.5f);
            int xs[4] = { (int)dx + xo, (int)dx - xo, (int)dx - yo, (int)dx + yo };
            int ys[4] = { (int)dy + yo, (int)dy - yo, (int)dy + xo, (int)dy - xo };
            float sr_d = 0.0f, sg_d = 0.0f, sb_d = 0.0f, max_d = 0.0f;
            #pragma unroll
            for (int k = 0; k < 4; ++k) {
                float pr = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, r_ch, xs[k], ys[k], cw, ch);
                float pg = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, 1, xs[k], ys[k], cw, ch);
                float pb = read_nchw_channel(src_nchw, is_f16, plane_stride, tensor_w, b_ch, xs[k], ys[k], cw, ch);
                sr_d += pr; sg_d += pg; sb_d += pb;
                max_d = dev_maxf(max_d, dev_maxf(dev_fabs(pr - r), dev_maxf(dev_fabs(pg - g), dev_fabs(pb - b))));
            }
            max_d = dev_maxf(max_d, edge1);
            if (max_d < thresh) {
                float wb = dev_clamp01(deband_strength) * (1.0f - max_d / thresh);
                float grain = tpdf_sub_lsb(dx + 7u, dy + 11u) * (0.60f / 255.0f) * wb;
                r = dev_clamp01(r + (0.25f * sr_d - r) * wb + grain);
                g = dev_clamp01(g + (0.25f * sg_d - g) * wb + grain);
                b = dev_clamp01(b + (0.25f * sb_d - b) * wb + grain);
                lum = 0.299f * r + 0.587f * g + 0.114f * b;
            }
        }

        // 2) Edge-preserving 3x3 Bilateral denoising (removes mosquito/HEVC block noise before AI SR)
        if (bilateral_strength > 1e-4f) {
            float sum_r = 0.0f, sum_g = 0.0f, sum_b = 0.0f, sum_w = 0.0f;
            float inv_s2 = 1.0f / (2.0f * 0.055f * 0.055f);
            #pragma unroll
            for (int oy = -1; oy <= 1; ++oy) {
                #pragma unroll
                for (int ox = -1; ox <= 1; ++ox) {
                    float4 v = s_px[ty + oy][tx + ox];
                    float dr = v.x - c.x, dg = v.y - c.y, db = v.z - c.z;
                    float dist2 = dr * dr + dg * dg + db * db;
                    float sp = (ox == 0 && oy == 0) ? 1.0f : ((ox == 0 || oy == 0) ? 0.85f : 0.70f);
                    float w = sp * dev_expf(-dist2 * inv_s2);
                    sum_r += w * v.x;
                    sum_g += w * v.y;
                    sum_b += w * v.z;
                    sum_w += w;
                }
            }
            float inv_w = 1.0f / dev_maxf(sum_w, 1e-6f);
            float mix = dev_clamp01(bilateral_strength);
            r = dev_clamp01(r + (sum_r * inv_w - r) * mix);
            g = dev_clamp01(g + (sum_g * inv_w - g) * mix);
            b = dev_clamp01(b + (sum_b * inv_w - b) * mix);
            lum = 0.299f * r + 0.587f * g + 0.114f * b;
        }

        // 3) 5x5 ClampHighlights + 3x3 edge-clamped micro-clarity
        // A non-maximum in the cross cannot be the isolated peak of a 5x5 window.
        if (clamp_strength > 1e-4f &&
            c.w > dev_maxf(dev_maxf(s_px[ty][tx - 1].w, s_px[ty][tx + 1].w),
                           dev_maxf(s_px[ty - 1][tx].w, s_px[ty + 1][tx].w))) {
            float lmax = 0.0f;
            #pragma unroll
            for (int oy = -2; oy <= 2; ++oy) {
                #pragma unroll
                for (int ox = -2; ox <= 2; ++ox) {
                    if (ox == 0 && oy == 0) continue;
                    lmax = dev_maxf(lmax, s_px[ty + oy][tx + ox].w);
                }
            }
            if (c.w > lmax) {
                float diff = (c.w - lmax) * dev_clamp01(clamp_strength);
                r = dev_clamp01(r - diff);
                g = dev_clamp01(g - diff);
                b = dev_clamp01(b - diff);
                lum = 0.299f * r + 0.587f * g + 0.114f * b;
            }
        }
        if (sharpen_pre > 1e-4f) {
            float l3_min = c.w, l3_max = c.w;
            #pragma unroll
            for (int oy = -1; oy <= 1; ++oy) {
                #pragma unroll
                for (int ox = -1; ox <= 1; ++ox) {
                    float lv = s_px[ty + oy][tx + ox].w;
                    l3_min = dev_minf(l3_min, lv);
                    l3_max = dev_maxf(l3_max, lv);
                }
            }
            float lblur = (
                s_px[ty - 1][tx - 1].w + 2.0f * s_px[ty - 1][tx].w + s_px[ty - 1][tx + 1].w +
                2.0f * s_px[ty][tx - 1].w + 4.0f * c.w + 2.0f * s_px[ty][tx + 1].w +
                s_px[ty + 1][tx - 1].w + 2.0f * s_px[ty + 1][tx].w + s_px[ty + 1][tx + 1].w
            ) * 0.0625f;
            float hp = c.w - lblur;
            float clamped_l = dev_clamp(c.w + hp * sharpen_pre, l3_min, l3_max);
            float d = clamped_l - c.w;
            r = dev_clamp01(r + d);
            g = dev_clamp01(g + d);
            b = dev_clamp01(b + d);
        }
    }

    float c0 = is_bgr ? b : r;
    float c2 = is_bgr ? r : b;
    size_t out_idx = (size_t)dy * tensor_w + dx;
    if (is_f16) {
        unsigned short* d16 = (unsigned short*)dst_nchw;
        d16[out_idx] = f32_to_f16(c0);
        d16[plane_stride + out_idx] = f32_to_f16(g);
        d16[2u * plane_stride + out_idx] = f32_to_f16(c2);
    } else {
        float* d32 = (float*)dst_nchw;
        d32[out_idx] = c0;
        d32[plane_stride + out_idx] = g;
        d32[2u * plane_stride + out_idx] = c2;
    }
}

// Genuine Anime4K VL (8-channel RGB) Layer 0: [32, 8, 1] SMEM 34x10 tile + SMEM weight broadcast -> out_tf + out_tf1
extern "C" __global__ void a4k_cnn_vl_layer0_f16(
    const ushort4* main_f16,
    ushort4* out_tf,
    ushort4* out_tf1,
    unsigned int width,
    unsigned int height,
    const float* __restrict__ vl_weights,
    int net_offset
) {
    __shared__ uint2 s_tile[10][34];
    __shared__ __align__(16) float s_w[224];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const float4* w4 = (const float4*)(vl_weights + net_offset);
    float4* sw4 = (float4*)s_w;
    if (tid < 56) {
        sw4[tid] = w4[tid];
    }

    const uint2* src_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        s_tile[ly][lx] = src_u2[(size_t)sy * width + sx];
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    int tx = (int)threadIdx.x + 1;
    int ty = (int)threadIdx.y + 1;
    size_t idx = (size_t)dy * width + dx;

    const float* w0 = s_w;
    float a0x = w0[108], a0y = w0[109], a0z = w0[110], a0w = w0[111];
    const float* w1 = s_w + 112;
    float a1x = w1[108], a1y = w1[109], a1z = w1[110], a1w = w1[111];
    int tap = 0;
    #pragma unroll 1
    for (int ox = -1; ox <= 1; ++ox) {
        #pragma unroll
        for (int oy = -1; oy <= 1; ++oy) {
            float4 v = u2_read_f16(s_tile[ty + oy][tx + ox]);
            mat4_col3_accum(w0 + tap * 12, v.x, v.y, v.z, a0x, a0y, a0z, a0w);
            mat4_col3_accum(w1 + tap * 12, v.x, v.y, v.z, a1x, a1y, a1z, a1w);
            ++tap;
        }
    }

    ((uint2*)out_tf)[idx] = float4_to_u2f16(a0x, a0y, a0z, a0w);
    ((uint2*)out_tf1)[idx] = float4_to_u2f16(a1x, a1y, a1z, a1w);
}

// Anime4K VL hidden layers share a [32,4,1] launch and 32x16 output tile.
#if __CUDA_ARCH__ >= 800
__device__ __forceinline__ unsigned int vl_half_relu(unsigned int pair) {
    unsigned int result;
    asm("max.f16x2 %0,%1,%2;" : "=r"(result) : "r"(pair), "r"(0u));
    return result;
}

// One warp computes eight columns of a 32x16 output tile. Each MMA row is
// a pixel, columns are the eight output channels and K is [ReLU(x),ReLU(-x)].
// Match the scalar kernel's two half4 planes so the surrounding layers stay unchanged.
extern "C" __global__ void a4k_cnn_vl_hidden_mma(
    const uint2* a, const uint2* b, unsigned* c, unsigned* d,
    int width, int height, const float* weights, int layer_offset
) {
    __shared__ uint4 tile[18 * 34];
    const int t = threadIdx.y * 32 + threadIdx.x;
    const int bx = blockIdx.x * 32, by = blockIdx.y * 16;
    for (int i = t; i < 18 * 34; i += 128) {
        int sx = dev_clamp_i(bx + i % 34 - 1, 0, width - 1);
        int sy = dev_clamp_i(by + i / 34 - 1, 0, height - 1);
        uint2 lo = a[sy * width + sx], hi = b[sy * width + sx];
        tile[i] = make_uint4(lo.x, lo.y, hi.x, hi.y);
    }
    __syncthreads();
    const int lane = threadIdx.x, k = lane % 4;
    const int x = threadIdx.y * 8 + lane / 4;
    const float* w = weights + layer_offset;
    const float* bias = w + 576 + (k / 2) * 580 + (k % 2) * 2;
    float4 acc[8];
    #pragma unroll
    for (int j = 0; j < 8; ++j) {
        acc[j] = make_float4(bias[0], bias[1], bias[0], bias[1]);
    }
    #pragma unroll
    for (int dx = 0; dx < 3; ++dx) {
        unsigned pos[18], neg[18];
        #pragma unroll
        for (int y = 0; y < 18; ++y) {
            unsigned u = ((const unsigned*)tile)[(y * 34 + x + dx) * 4 + k];
            pos[y] = vl_half_relu(u);
            neg[y] = vl_half_relu(u ^ 0x80008000u);
        }
        #pragma unroll
        for (int dy = 0; dy < 3; ++dy) {
            int out = lane / 4;
            const float* wp = w + (out / 4) * 580 + out % 4 +
                (dx * 3 + dy + 9 * (k / 2)) * 16 + (k % 2) * 8;
            unsigned wp0 = pack_f16x2(wp[0], wp[4]);
            unsigned wp1 = pack_f16x2(wp[288], wp[292]);
            #pragma unroll
            for (int j = 0; j < 8; ++j) {
                int i = 2 * j + dy;
                float4& v = acc[j];
                asm("mma.sync.aligned.m16n8k16.row.col.f32.f16.f16.f32 "
                    "{%0,%1,%2,%3},{%4,%5,%6,%7},{%8,%9},{%0,%1,%2,%3};"
                    : "+f"(v.x), "+f"(v.y), "+f"(v.z), "+f"(v.w)
                    : "r"(pos[i]), "r"(pos[i+1]), "r"(neg[i]), "r"(neg[i+1]),
                      "r"(wp0), "r"(wp1));
            }
        }
    }
    if (bx + x >= width) return;
    unsigned* dst = (k < 2 ? c : d) + k % 2;
    #pragma unroll
    for (int j = 0; j < 8; ++j) {
        int y = by + 2 * j, idx = (y * width + bx + x) * 2;
        if (y < height) dst[idx] = pack_f16x2(acc[j].x, acc[j].y);
        if (y + 1 < height) dst[idx + 2 * width] = pack_f16x2(acc[j].z, acc[j].w);
    }
}
#endif

extern "C" __global__ void a4k_cnn_vl_hidden_f16(
    const ushort4* in_tf,
    const ushort4* in_tf1,
    ushort4* out_tf,
    ushort4* out_tf1,
    unsigned int width,
    unsigned int height,
    const float* __restrict__ vl_weights,
    int layer_offset
) {
    __shared__ uint2 s_t0[18][34];
    __shared__ uint2 s_t1[18][34];
    __shared__ __align__(16) float s_w[1160];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 16 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const float4* w4 = (const float4*)(vl_weights + layer_offset);
    float4* sw4 = (float4*)s_w;
    for (int i = tid; i < 290; i += 128) {
        sw4[i] = w4[i];
    }

    const uint2* src0_u2 = (const uint2*)in_tf;
    const uint2* src1_u2 = (const uint2*)in_tf1;
    for (int i = tid; i < 612; i += 128) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        size_t sidx = (size_t)sy * width + sx;
        s_t0[ly][lx] = src0_u2[sidx];
        s_t1[ly][lx] = src1_u2[sidx];
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 16u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    int tx = (int)threadIdx.x + 1;
    int ty = (int)threadIdx.y + 1;
    size_t idx = (size_t)dy * width + dx;

    // Each 32x4 block covers a 16-row tile. Reuse the same weight columns
    // for four rows per thread and both output heads per signed activation.
    {
        const float* w = s_w;
        const float* b = s_w + 580;
        float4 a[4], c[4];
        a[0] = a[1] = a[2] = a[3] = make_float4(w[576], w[577], w[578], w[579]);
        c[0] = c[1] = c[2] = c[3] = make_float4(b[576], b[577], b[578], b[579]);
        int tap = 0;
        #pragma unroll 1
        for (int ox = -1; ox <= 1; ++ox) {
            #pragma unroll 1
            for (int oy = -1; oy <= 1; ++oy) {
                #pragma unroll
                for (int r = 0; r < 4; ++r) {
                    float4 v0 = u2_read_f16(s_t0[ty + oy + 4 * r][tx + ox]);
                    float4 v1 = u2_read_f16(s_t1[ty + oy + 4 * r][tx + ox]);
                    float4 g0 = make_float4(dev_maxf(v0.x, 0.0f), dev_maxf(v0.y, 0.0f), dev_maxf(v0.z, 0.0f), dev_maxf(v0.w, 0.0f));
                    float4 g1 = make_float4(dev_maxf(v1.x, 0.0f), dev_maxf(v1.y, 0.0f), dev_maxf(v1.z, 0.0f), dev_maxf(v1.w, 0.0f));
                    float4 g2 = make_float4(dev_maxf(-v0.x, 0.0f), dev_maxf(-v0.y, 0.0f), dev_maxf(-v0.z, 0.0f), dev_maxf(-v0.w, 0.0f));
                    float4 g3 = make_float4(dev_maxf(-v1.x, 0.0f), dev_maxf(-v1.y, 0.0f), dev_maxf(-v1.z, 0.0f), dev_maxf(-v1.w, 0.0f));
                    float4& u = a[r];
                    float4& v = c[r];
                    mat4_col4_accum(w + tap * 16,        g0, u.x, u.y, u.z, u.w);
                    mat4_col4_accum(w + (9 + tap) * 16,  g1, u.x, u.y, u.z, u.w);
                    mat4_col4_accum(w + (18 + tap) * 16, g2, u.x, u.y, u.z, u.w);
                    mat4_col4_accum(w + (27 + tap) * 16, g3, u.x, u.y, u.z, u.w);
                    mat4_col4_accum(b + tap * 16,        g0, v.x, v.y, v.z, v.w);
                    mat4_col4_accum(b + (9 + tap) * 16,  g1, v.x, v.y, v.z, v.w);
                    mat4_col4_accum(b + (18 + tap) * 16, g2, v.x, v.y, v.z, v.w);
                    mat4_col4_accum(b + (27 + tap) * 16, g3, v.x, v.y, v.z, v.w);
                }
                ++tap;
            }
        }
        #pragma unroll
        for (int r = 0; r < 4; ++r) {
            if (dy + 4*r >= height) break;
            size_t dst = idx + 4*r*width;
            ((uint2*)out_tf)[dst] = float4_to_u2f16(a[r].x, a[r].y, a[r].z, a[r].w);
            ((uint2*)out_tf1)[dst] = float4_to_u2f16(c[r].x, c[r].y, c[r].z, c[r].w);
        }
    }
}

// Genuine Anime4K Restore VL (CNNVL / CNNSoftVL) 1x1 Output + Residual Overlay -> half4
extern "C" __global__ void a4k_cnn_vl_restore_out_f16(
    const ushort4* main_f16,
    const ushort4* feat_pool,
    unsigned int feat_stride,
    ushort4* dst_f16,
    unsigned int width,
    unsigned int height,
    const float* __restrict__ vl_weights,
    int out_offset,
    float residual_scale
) {
    __shared__ __align__(16) float s_w[452];
    __shared__ uint2 s_src[10][34];
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;
    const float4* w4 = (const float4*)(vl_weights + out_offset);
    float4* sw4 = (float4*)s_w;
    if (tid < 113) {
        sw4[tid] = w4[tid];
    }
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    const uint2* src_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)width - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)height - 1);
        s_src[ly][lx] = src_u2[(size_t)sy * width + sx];
    }
    __syncthreads();

    unsigned int dx = blockIdx.x * 32u + threadIdx.x;
    unsigned int dy = blockIdx.y * 8u + threadIdx.y;
    if (dx >= width || dy >= height) return;

    size_t idx = (size_t)dy * width + dx;
    const uint2* pool_u2 = (const uint2*)feat_pool;
    float ax = s_w[448], ay = s_w[449], az = s_w[450], aw = s_w[451];

    #pragma unroll 1
    for (int k = 0; k < 7; ++k) {
        float4 v0 = u2_read_f16(pool_u2[(size_t)(k * 2) * feat_stride + idx]);
        float4 v1 = u2_read_f16(pool_u2[(size_t)(k * 2 + 1) * feat_stride + idx]);
        float4 g0 = make_float4(dev_maxf(v0.x, 0.0f), dev_maxf(v0.y, 0.0f), dev_maxf(v0.z, 0.0f), dev_maxf(v0.w, 0.0f));
        float4 g1 = make_float4(dev_maxf(v1.x, 0.0f), dev_maxf(v1.y, 0.0f), dev_maxf(v1.z, 0.0f), dev_maxf(v1.w, 0.0f));
        float4 g2 = make_float4(dev_maxf(-v0.x, 0.0f), dev_maxf(-v0.y, 0.0f), dev_maxf(-v0.z, 0.0f), dev_maxf(-v0.w, 0.0f));
        float4 g3 = make_float4(dev_maxf(-v1.x, 0.0f), dev_maxf(-v1.y, 0.0f), dev_maxf(-v1.z, 0.0f), dev_maxf(-v1.w, 0.0f));
        int gi = k * 4;
        mat4_col4_accum(s_w + gi * 16,       g0, ax, ay, az, aw);
        mat4_col4_accum(s_w + (gi + 1) * 16, g1, ax, ay, az, aw);
        mat4_col4_accum(s_w + (gi + 2) * 16, g2, ax, ay, az, aw);
        mat4_col4_accum(s_w + (gi + 3) * 16, g3, ax, ay, az, aw);
    }

    int tx = (int)threadIdx.x + 1;
    int ty = (int)threadIdx.y + 1;
    float4 src = u2_read_f16(s_src[ty][tx]);
    float r_lo = src.x, r_hi = src.x, g_lo = src.y, g_hi = src.y, b_lo = src.z, b_hi = src.z;
    #pragma unroll
    for (int oy = -1; oy <= 1; ++oy) {
        #pragma unroll
        for (int ox = -1; ox <= 1; ++ox) {
            if (ox == 0 && oy == 0) continue;
            float4 n = u2_read_f16(s_src[ty + oy][tx + ox]);
            r_lo = dev_minf(r_lo, n.x); r_hi = dev_maxf(r_hi, n.x);
            g_lo = dev_minf(g_lo, n.y); g_hi = dev_maxf(g_hi, n.y);
            b_lo = dev_minf(b_lo, n.z); b_hi = dev_maxf(b_hi, n.z);
        }
    }
    float r = dev_clamp(src.x + ax * residual_scale, dev_maxf(0.0f, r_lo - 0.014f), dev_minf(1.0f, r_hi + 0.008f));
    float g = dev_clamp(src.y + ay * residual_scale, dev_maxf(0.0f, g_lo - 0.014f), dev_minf(1.0f, g_hi + 0.008f));
    float b = dev_clamp(src.z + az * residual_scale, dev_maxf(0.0f, b_lo - 0.014f), dev_minf(1.0f, b_hi + 0.008f));
    float lum = 0.299f * r + 0.587f * g + 0.114f * b;
    ((uint2*)dst_f16)[idx] = float4_to_u2f16(r, g, b, lum);
}

// Per-channel RGB DepthToSpace + Bilinear Overlay helper for Upscale CNN-x2-VL (3 separate RGB heads)
__device__ __forceinline__ void eval_cnn_vl_upscale_2x2_rows(
    const uint2 s_main[10][34],
    int tx, int ty,
    float4 res_r, float4 res_g, float4 res_b,
    float polish_darklines,
    float4& row0_l, float4& row0_r,
    float4& row1_l, float4& row1_r
) {
    float4 c = u2_read_f16(s_main[ty][tx]);
    float extra_dark = 0.0f;
    if (polish_darklines > 1e-5f && c.w < 0.72f) {
        float l_blur = (
            u2_luma(s_main[ty - 1][tx - 1]) + 2.0f * u2_luma(s_main[ty - 1][tx]) + u2_luma(s_main[ty - 1][tx + 1]) +
            2.0f * u2_luma(s_main[ty][tx - 1]) + 4.0f * c.w + 2.0f * u2_luma(s_main[ty][tx + 1]) +
            u2_luma(s_main[ty + 1][tx - 1]) + 2.0f * u2_luma(s_main[ty + 1][tx]) + u2_luma(s_main[ty + 1][tx + 1])
        ) * 0.0625f;
        float hp = c.w - l_blur;
        if (hp < -0.004f) {
            extra_dark = -polish_darklines * (-hp) * dev_clamp01(1.0f - c.w);
        }
    }

    const float w_c = 9.0f / 16.0f;
    const float w_e = 3.0f / 16.0f;
    const float w_d = 1.0f / 16.0f;
    float4 l = u2_read_f16(s_main[ty][tx - 1]);
    float4 r = u2_read_f16(s_main[ty][tx + 1]);
    float4 t  = u2_read_f16(s_main[ty - 1][tx]);
    float4 tl = u2_read_f16(s_main[ty - 1][tx - 1]);
    float4 tr = u2_read_f16(s_main[ty - 1][tx + 1]);
    float4 b  = u2_read_f16(s_main[ty + 1][tx]);
    float4 bl = u2_read_f16(s_main[ty + 1][tx - 1]);
    float4 br = u2_read_f16(s_main[ty + 1][tx + 1]);

    // Local 3x3 anti-ringing envelope eliminates CNNx2VL bright halos around bold black contours.
    float r_lo = dev_minf(dev_minf(dev_minf(tl.x, t.x), dev_minf(tr.x, l.x)), dev_minf(dev_minf(c.x, r.x), dev_minf(bl.x, dev_minf(b.x, br.x))));
    float r_hi = dev_maxf(dev_maxf(dev_maxf(tl.x, t.x), dev_maxf(tr.x, l.x)), dev_maxf(dev_maxf(c.x, r.x), dev_maxf(bl.x, dev_maxf(b.x, br.x))));
    float g_lo = dev_minf(dev_minf(dev_minf(tl.y, t.y), dev_minf(tr.y, l.y)), dev_minf(dev_minf(c.y, r.y), dev_minf(bl.y, dev_minf(b.y, br.y))));
    float g_hi = dev_maxf(dev_maxf(dev_maxf(tl.y, t.y), dev_maxf(tr.y, l.y)), dev_maxf(dev_maxf(c.y, r.y), dev_maxf(bl.y, dev_maxf(b.y, br.y))));
    float b_lo = dev_minf(dev_minf(dev_minf(tl.z, t.z), dev_minf(tr.z, l.z)), dev_minf(dev_minf(c.z, r.z), dev_minf(bl.z, dev_minf(b.z, br.z))));
    float b_hi = dev_maxf(dev_maxf(dev_maxf(tl.z, t.z), dev_maxf(tr.z, l.z)), dev_maxf(dev_maxf(c.z, r.z), dev_maxf(bl.z, dev_maxf(b.z, br.z))));
    r_lo = dev_maxf(0.0f, r_lo - 0.014f); r_hi = dev_minf(1.0f, r_hi + 0.008f);
    g_lo = dev_maxf(0.0f, g_lo - 0.014f); g_hi = dev_minf(1.0f, g_hi + 0.008f);
    b_lo = dev_maxf(0.0f, b_lo - 0.014f); b_hi = dev_minf(1.0f, b_hi + 0.008f);

    float clx = w_c * c.x + w_e * l.x, cly = w_c * c.y + w_e * l.y, clz = w_c * c.z + w_e * l.z;
    float crx = w_c * c.x + w_e * r.x, cry = w_c * c.y + w_e * r.y, crz = w_c * c.z + w_e * r.z;

    #define VL_SUBPX_DARK_GATE(rr, gg, bb) (extra_dark * dev_clamp01((0.46f - (0.299f*(rr) + 0.587f*(gg) + 0.114f*(bb))) / 0.24f))
    {
        float p0r = clx + w_e * t.x + w_d * tl.x + res_r.x;
        float p0g = cly + w_e * t.y + w_d * tl.y + res_g.x;
        float p0b = clz + w_e * t.z + w_d * tl.z + res_b.x;
        float d0 = VL_SUBPX_DARK_GATE(p0r, p0g, p0b);
        row0_l = make_float4(dev_clamp(p0r + d0, r_lo, r_hi), dev_clamp(p0g + d0, g_lo, g_hi), dev_clamp(p0b + d0, b_lo, b_hi), 0.0f);

        float p1r = crx + w_e * t.x + w_d * tr.x + res_r.y;
        float p1g = cry + w_e * t.y + w_d * tr.y + res_g.y;
        float p1b = crz + w_e * t.z + w_d * tr.z + res_b.y;
        float d1 = VL_SUBPX_DARK_GATE(p1r, p1g, p1b);
        row0_r = make_float4(dev_clamp(p1r + d1, r_lo, r_hi), dev_clamp(p1g + d1, g_lo, g_hi), dev_clamp(p1b + d1, b_lo, b_hi), 0.0f);
    }
    {
        float p2r = clx + w_e * b.x + w_d * bl.x + res_r.z;
        float p2g = cly + w_e * b.y + w_d * bl.y + res_g.z;
        float p2b = clz + w_e * b.z + w_d * bl.z + res_b.z;
        float d2 = VL_SUBPX_DARK_GATE(p2r, p2g, p2b);
        row1_l = make_float4(dev_clamp(p2r + d2, r_lo, r_hi), dev_clamp(p2g + d2, g_lo, g_hi), dev_clamp(p2b + d2, b_lo, b_hi), 0.0f);

        float p3r = crx + w_e * b.x + w_d * br.x + res_r.w;
        float p3g = cry + w_e * b.y + w_d * br.y + res_g.w;
        float p3b = crz + w_e * b.z + w_d * br.z + res_b.w;
        float d3 = VL_SUBPX_DARK_GATE(p3r, p3g, p3b);
        row1_r = make_float4(dev_clamp(p3r + d3, r_lo, r_hi), dev_clamp(p3g + d3, g_lo, g_hi), dev_clamp(p3b + d3, b_lo, b_hi), 0.0f);
    }
    #undef VL_SUBPX_DARK_GATE
}

__device__ __forceinline__ void eval_cnn_vl_upscale_3heads(
    const uint2* pool_u2,
    unsigned int feat_stride,
    size_t idx,
    const float* s_w,
    float4& out_r,
    float4& out_g,
    float4& out_b
) {
    const float* wr = s_w;
    const float* wg = s_w + 452;
    const float* wb = s_w + 904;

    float rx = wr[448], ry = wr[449], rz = wr[450], rw = wr[451];
    float gx = wg[448], gy = wg[449], gz = wg[450], gw = wg[451];
    float bx = wb[448], by = wb[449], bz = wb[450], bw = wb[451];

    #pragma unroll 1
    for (int k = 0; k < 7; ++k) {
        float4 v0 = u2_read_f16(pool_u2[(size_t)(k * 2) * feat_stride + idx]);
        float4 v1 = u2_read_f16(pool_u2[(size_t)(k * 2 + 1) * feat_stride + idx]);
        float4 g0 = make_float4(dev_maxf(v0.x, 0.0f), dev_maxf(v0.y, 0.0f), dev_maxf(v0.z, 0.0f), dev_maxf(v0.w, 0.0f));
        float4 g1 = make_float4(dev_maxf(v1.x, 0.0f), dev_maxf(v1.y, 0.0f), dev_maxf(v1.z, 0.0f), dev_maxf(v1.w, 0.0f));
        float4 g2 = make_float4(dev_maxf(-v0.x, 0.0f), dev_maxf(-v0.y, 0.0f), dev_maxf(-v0.z, 0.0f), dev_maxf(-v0.w, 0.0f));
        float4 g3 = make_float4(dev_maxf(-v1.x, 0.0f), dev_maxf(-v1.y, 0.0f), dev_maxf(-v1.z, 0.0f), dev_maxf(-v1.w, 0.0f));
        int off = k * 64;
        mat4_col4_accum(wr + off,      g0, rx, ry, rz, rw);
        mat4_col4_accum(wr + off + 16, g1, rx, ry, rz, rw);
        mat4_col4_accum(wr + off + 32, g2, rx, ry, rz, rw);
        mat4_col4_accum(wr + off + 48, g3, rx, ry, rz, rw);
        mat4_col4_accum(wg + off,      g0, gx, gy, gz, gw);
        mat4_col4_accum(wg + off + 16, g1, gx, gy, gz, gw);
        mat4_col4_accum(wg + off + 32, g2, gx, gy, gz, gw);
        mat4_col4_accum(wg + off + 48, g3, gx, gy, gz, gw);
        mat4_col4_accum(wb + off,      g0, bx, by, bz, bw);
        mat4_col4_accum(wb + off + 16, g1, bx, by, bz, bw);
        mat4_col4_accum(wb + off + 32, g2, bx, by, bz, bw);
        mat4_col4_accum(wb + off + 48, g3, bx, by, bz, bw);
    }

    out_r = make_float4(rx, ry, rz, rw);
    out_g = make_float4(gx, gy, gz, gw);
    out_b = make_float4(bx, by, bz, bw);
}

// Fused Upscale-CNN-x2-(VL) 3-head RGB DepthToSpace + Bilinear Overlay -> direct 2x RGBA8! [32, 8, 1]
extern "C" __global__ void a4k_cnn_vl_upscale_x2_to_rgba8(
    const ushort4* main_f16,
    const ushort4* feat_pool,
    unsigned int feat_stride,
    unsigned char* dst_rgba,
    unsigned int dst_pitch,
    unsigned int src_w,
    unsigned int src_h,
    const float* __restrict__ vl_weights,
    int heads_offset,
    float polish_darklines
) {
    __shared__ uint2 s_main[10][34];
    __shared__ __align__(16) float s_w[1356];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const float4* w4 = (const float4*)(vl_weights + heads_offset);
    float4* sw4 = (float4*)s_w;
    for (int i = tid; i < 339; i += 256) {
        sw4[i] = w4[i];
    }

    const uint2* main_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)src_w - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)src_h - 1);
        s_main[ly][lx] = main_u2[(size_t)sy * src_w + sx];
    }
    __syncthreads();

    unsigned int sx = blockIdx.x * 32u + threadIdx.x;
    unsigned int sy = blockIdx.y * 8u + threadIdx.y;
    if (sx >= src_w || sy >= src_h) return;

    size_t idx = (size_t)sy * src_w + sx;
    float4 res_r, res_g, res_b;
    eval_cnn_vl_upscale_3heads((const uint2*)feat_pool, feat_stride, idx, s_w, res_r, res_g, res_b);

    float4 p0, p1, p2, p3;
    eval_cnn_vl_upscale_2x2_rows(
        s_main, (int)threadIdx.x + 1, (int)threadIdx.y + 1,
        res_r, res_g, res_b, polish_darklines,
        p0, p1, p2, p3
    );

    unsigned int ox = sx * 2u;
    unsigned int oy = sy * 2u;
    write_rgba8_pair_dithered(dst_rgba, dst_pitch, ox, oy,      p0.x, p0.y, p0.z, p1.x, p1.y, p1.z);
    write_rgba8_pair_dithered(dst_rgba, dst_pitch, ox, oy + 1u, p2.x, p2.y, p2.z, p3.x, p3.y, p3.z);
}

// Fused Upscale-CNN-x2-(VL) 3-head RGB DepthToSpace + Bilinear Overlay -> 2x half4! [32, 8, 1]
extern "C" __global__ void a4k_cnn_vl_upscale_x2_to_f16(
    const ushort4* main_f16,
    const ushort4* feat_pool,
    unsigned int feat_stride,
    ushort4* dst_2x_f16,
    unsigned int src_w,
    unsigned int src_h,
    const float* __restrict__ vl_weights,
    int heads_offset,
    float polish_darklines
) {
    __shared__ uint2 s_main[10][34];
    __shared__ __align__(16) float s_w[1356];
    int bx = (int)blockIdx.x * 32 - 1;
    int by = (int)blockIdx.y * 8 - 1;
    int tid = (int)threadIdx.y * 32 + (int)threadIdx.x;

    const float4* w4 = (const float4*)(vl_weights + heads_offset);
    float4* sw4 = (float4*)s_w;
    for (int i = tid; i < 339; i += 256) {
        sw4[i] = w4[i];
    }

    const uint2* main_u2 = (const uint2*)main_f16;
    for (int i = tid; i < 340; i += 256) {
        int ly = i / 34;
        int lx = i % 34;
        int sx = dev_clamp_i(bx + lx, 0, (int)src_w - 1);
        int sy = dev_clamp_i(by + ly, 0, (int)src_h - 1);
        s_main[ly][lx] = main_u2[(size_t)sy * src_w + sx];
    }
    __syncthreads();

    unsigned int sx = blockIdx.x * 32u + threadIdx.x;
    unsigned int sy = blockIdx.y * 8u + threadIdx.y;
    if (sx >= src_w || sy >= src_h) return;

    size_t idx = (size_t)sy * src_w + sx;
    float4 res_r, res_g, res_b;
    eval_cnn_vl_upscale_3heads((const uint2*)feat_pool, feat_stride, idx, s_w, res_r, res_g, res_b);

    float4 p0, p1, p2, p3;
    eval_cnn_vl_upscale_2x2_rows(
        s_main, (int)threadIdx.x + 1, (int)threadIdx.y + 1,
        res_r, res_g, res_b, polish_darklines,
        p0, p1, p2, p3
    );

    unsigned int dst_w = src_w * 2u;
    size_t row0 = (size_t)(sy * 2u) * dst_w + sx * 2u;
    size_t row1 = row0 + dst_w;
    uint2* dst_u2 = (uint2*)dst_2x_f16;
    dst_u2[row0]      = float4_to_u2f16(p0.x, p0.y, p0.z, 0.299f * p0.x + 0.587f * p0.y + 0.114f * p0.z);
    dst_u2[row0 + 1u] = float4_to_u2f16(p1.x, p1.y, p1.z, 0.299f * p1.x + 0.587f * p1.y + 0.114f * p1.z);
    dst_u2[row1]      = float4_to_u2f16(p2.x, p2.y, p2.z, 0.299f * p2.x + 0.587f * p2.y + 0.114f * p2.z);
    dst_u2[row1 + 1u] = float4_to_u2f16(p3.x, p3.y, p3.z, 0.299f * p3.x + 0.587f * p3.y + 0.114f * p3.z);
}
