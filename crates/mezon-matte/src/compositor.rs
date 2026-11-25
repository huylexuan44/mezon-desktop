use rayon::prelude::*;

/// Input/output 4-byte pixel layout (GPUI on macOS/Windows often uses BGRA natively).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Bgra,
}

/// Active un-padded content rectangle inside the neural model tensor (handles non-16:9 webcams).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionRect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// Minimum pixel count before waking the Rayon thread pool (avoids synchronization overhead
/// on tiny blur pyramid levels such as 160x90 or 80x45).
const PAR_PIXEL_THRESHOLD: usize = 32_768;

/// Coarse row chunk size for Rayon parallel passes (reduces work-stealing scheduling overhead).
const PAR_MIN_ROWS: usize = 32;

/// Effect modes for Mezon Virtual Background.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectMode {
    /// Original camera feed pass-through.
    None,
    /// High-efficiency Dual-Kawase cinematic bokeh blur.
    Blur {
        /// Blur radius multiplier (0.0 to 1.0, typical: 0.75)
        strength: f32,
    },
    /// Virtual background image replacement.
    VirtualBackground,
    /// Grayscale alpha matte visualization.
    AlphaOnly,
}

/// Zoom/Google-Meet grade matting & compositing parameters.
#[derive(Debug, Clone)]
pub struct EffectOptions {
    pub mode: EffectMode,
    /// Natural edge lighting bleed around hair/silhouette (0.0 to 0.5, typical: 0.20)
    pub light_wrap: f32,
    /// Threshold above which alpha is locked to 1.0 (typical: 0.96 to preserve soft hair)
    pub solid_threshold: f32,
    /// Threshold below which alpha is locked to 0.0 (typical: 0.02)
    pub background_cut: f32,
    /// Blend neural decontaminated foreground (`fgr`) in semi-transparent boundary regions
    pub enable_decontam: bool,
    /// Motion-adaptive temporal EMA stability on static pixels (0.0 = off, 0.75 = smooth)
    pub temporal_stability: f32,
    /// Sensitivity of temporal filter to pixel luminance motion (higher = faster release on motion)
    pub motion_sensitivity: f32,
    /// Enable fast luminance Guided Filter refinement (useful for ultra-low-res `lite` 256x144 models)
    pub enable_guided_filter: bool,
}

impl Default for EffectOptions {
    fn default() -> Self {
        Self {
            mode: EffectMode::Blur { strength: 0.75 },
            light_wrap: 0.20,
            solid_threshold: 0.96,
            background_cut: 0.02,
            enable_decontam: true,
            temporal_stability: 0.65,
            motion_sensitivity: 24.0,
            enable_guided_filter: false,
        }
    }
}

/// Motion-adaptive temporal EMA filter running at model output resolution (<0.25 ms via rayon).
/// Uses planar SoA RGB history and a 7x7 separable max-dilated RGB pixel motion map
/// (NOT neural alpha jumps), so:
///   - Static background objects (e.g., ergonomic chair headrests/bolsters) stay rock-solid
///     even if raw neural alpha flickers.
///   - Fast-moving limbs never leave 1-pixel zero-crossing ghost ribbons where foreground and
///     background RGB momentarily match.
///   - Static pixels below the sensor noise floor skip transcendent `exp()` completely.
pub struct TemporalAlphaFilter {
    width: usize,
    height: usize,
    prev_r: Vec<f32>,
    prev_g: Vec<f32>,
    prev_b: Vec<f32>,
    prev_alpha: Vec<f32>,
    motion_raw: Vec<f32>,
    motion_tmp: Vec<f32>,
    initialized: bool,
}

impl TemporalAlphaFilter {
    pub fn new(width: usize, height: usize) -> Self {
        let n = width * height;
        Self {
            width,
            height,
            prev_r: vec![0.0; n],
            prev_g: vec![0.0; n],
            prev_b: vec![0.0; n],
            prev_alpha: vec![0.0; n],
            motion_raw: vec![0.0; n],
            motion_tmp: vec![0.0; n],
            initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.prev_r.fill(0.0);
        self.prev_g.fill(0.0);
        self.prev_b.fill(0.0);
        self.prev_alpha.fill(0.0);
        self.motion_raw.fill(0.0);
        self.motion_tmp.fill(0.0);
        self.initialized = false;
    }

    /// Filters `raw_alpha` using 7x7 max-dilated planar CHW RGB `[3 * W * H]` pixel motion.
    pub fn apply(
        &mut self,
        src_chw: &[f32],
        raw_alpha: &[f32],
        stability: f32,
        motion_sensitivity: f32,
        out_alpha: &mut [f32],
    ) {
        let w = self.width;
        let h = self.height;
        let n = w * h;
        debug_assert_eq!(raw_alpha.len(), n);
        debug_assert_eq!(out_alpha.len(), n);
        debug_assert!(src_chw.len() >= n * 3);

        let r_plane = &src_chw[0..n];
        let g_plane = &src_chw[n..2 * n];
        let b_plane = &src_chw[2 * n..3 * n];

        if !self.initialized || stability <= 0.001 {
            out_alpha.copy_from_slice(raw_alpha);
            self.prev_alpha.copy_from_slice(raw_alpha);
            self.prev_r.copy_from_slice(r_plane);
            self.prev_g.copy_from_slice(g_plane);
            self.prev_b.copy_from_slice(b_plane);
            self.initialized = true;
            return;
        }

        let stab = stability.clamp(0.0, 0.92);
        let neg_sens = -motion_sensitivity.max(1.0);
        // Sensor/H.264 noise floor (~6/255) so static background pixels get full temporal stability
        // while 7x7 dilated motion releases fast motion-blurred hands/arms cleanly with zero ribbons.
        const NOISE_FLOOR: f32 = 0.025;
        const DILATE_R: usize = 3;

        // Pass 1: planar SoA per-pixel max-channel RGB motion + 2-frame RGB EMA update
        // (SIMD-vectorizable contiguous slices!)
        let chunk = (PAR_MIN_ROWS * w).max(4096);
        self.motion_raw
            .par_chunks_mut(chunk)
            .zip(self.prev_r.par_chunks_mut(chunk))
            .zip(self.prev_g.par_chunks_mut(chunk))
            .zip(self.prev_b.par_chunks_mut(chunk))
            .zip(r_plane.par_chunks(chunk))
            .zip(g_plane.par_chunks(chunk))
            .zip(b_plane.par_chunks(chunk))
            .for_each(|((((((m_out, pr), pg), pb), sr), sg), sb)| {
                for i in 0..m_out.len() {
                    let r = sr[i];
                    let g = sg[i];
                    let b = sb[i];
                    let or = pr[i];
                    let og = pg[i];
                    let ob = pb[i];
                    m_out[i] = (r - or).abs().max((g - og).abs()).max((b - ob).abs());
                    pr[i] = 0.5 * (or + r);
                    pg[i] = 0.5 * (og + g);
                    pb[i] = 0.5 * (ob + b);
                }
            });

        // Pass 2: horizontal 1D max dilation (radius 3) with branchless interior fast path
        let motion_raw = &self.motion_raw;
        self.motion_tmp
            .par_chunks_exact_mut(w)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let src_row = &motion_raw[y * w..(y + 1) * w];
                if w <= 2 * DILATE_R {
                    for (x, dst_cell) in dst_row.iter_mut().enumerate() {
                        let x0 = x.saturating_sub(DILATE_R);
                        let x1 = (x + DILATE_R).min(w - 1);
                        let mut m = src_row[x0];
                        for &v in &src_row[(x0 + 1)..=x1] {
                            if v > m {
                                m = v;
                            }
                        }
                        *dst_cell = m;
                    }
                    return;
                }

                // Left border (0..3)
                for (x, dst_cell) in dst_row.iter_mut().enumerate().take(DILATE_R) {
                    let x1 = x + DILATE_R;
                    let mut m = src_row[0];
                    for &v in &src_row[1..=x1] {
                        if v > m {
                            m = v;
                        }
                    }
                    *dst_cell = m;
                }

                // Interior (3..w-3): fixed 7-tap unrolled max (LLVM auto-vectorizes to vmaxps!)
                let inner_end = w - DILATE_R;
                let s0 = &src_row[0..inner_end - DILATE_R];
                let s1 = &src_row[1..inner_end - DILATE_R + 1];
                let s2 = &src_row[2..inner_end - DILATE_R + 2];
                let s3 = &src_row[3..inner_end - DILATE_R + 3];
                let s4 = &src_row[4..inner_end - DILATE_R + 4];
                let s5 = &src_row[5..inner_end - DILATE_R + 5];
                let s6 = &src_row[6..inner_end - DILATE_R + 6];
                let dst_inner = &mut dst_row[DILATE_R..inner_end];
                for i in 0..dst_inner.len() {
                    let m01 = s0[i].max(s1[i]);
                    let m23 = s2[i].max(s3[i]);
                    let m45 = s4[i].max(s5[i]);
                    dst_inner[i] = m01.max(m23).max(m45).max(s6[i]);
                }

                // Right border (w-3..w)
                for (x, dst_cell) in dst_row.iter_mut().enumerate().skip(inner_end) {
                    let x0 = x - DILATE_R;
                    let mut m = src_row[x0];
                    for &v in &src_row[(x0 + 1)..w] {
                        if v > m {
                            m = v;
                        }
                    }
                    *dst_cell = m;
                }
            });

        // Pass 3: vertical 1D max dilation (radius 3) fused with motion-gated alpha EMA.
        // Pre-slices all 7 row pointers outside the x loop and skips `exp()` on static pixels!
        let motion_tmp = &self.motion_tmp;
        let max_y = h - 1;
        out_alpha
            .par_chunks_exact_mut(w)
            .zip(self.prev_alpha.par_chunks_exact_mut(w))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, (dst_row, prev_row))| {
                let r0 = &motion_tmp[y.saturating_sub(3) * w..][..w];
                let r1 = &motion_tmp[y.saturating_sub(2) * w..][..w];
                let r2 = &motion_tmp[y.saturating_sub(1) * w..][..w];
                let r3 = &motion_tmp[y * w..][..w];
                let r4 = &motion_tmp[(y + 1).min(max_y) * w..][..w];
                let r5 = &motion_tmp[(y + 2).min(max_y) * w..][..w];
                let r6 = &motion_tmp[(y + 3).min(max_y) * w..][..w];
                let raw_row = &raw_alpha[y * w..][..w];

                for x in 0..w {
                    let m = r0[x]
                        .max(r1[x])
                        .max(r2[x])
                        .max(r3[x])
                        .max(r4[x])
                        .max(r5[x])
                        .max(r6[x]);
                    let eff_motion = m - NOISE_FLOOR;
                    let keep_w = if eff_motion <= 0.0 {
                        stab
                    } else {
                        stab * (neg_sens * eff_motion).exp()
                    };
                    let prev_val = prev_row[x];
                    let smoothed = raw_row[x] + (prev_val - raw_row[x]) * keep_w;
                    dst_row[x] = smoothed;
                    prev_row[x] = smoothed;
                }
            });
    }
}

/// Fast O(N) Separable Box-Filter Guided Filter in Rust for ultra-light `lite` (256x144) models.
/// Uses a cache-friendly row-major sliding-column-sum vertical pass (L1 contiguous & vectorizable).
#[derive(Default)]
pub struct FastGuidedFilter {
    guide: Vec<f32>,
    ip: Vec<f32>,
    ii: Vec<f32>,
    scratch: Vec<f32>,
    col_sum: Vec<f32>,
    mean_i: Vec<f32>,
    mean_p: Vec<f32>,
    mean_ip: Vec<f32>,
    mean_ii: Vec<f32>,
    a_buf: Vec<f32>,
    b_buf: Vec<f32>,
    mean_a: Vec<f32>,
    mean_b: Vec<f32>,
}

impl FastGuidedFilter {
    pub fn new() -> Self {
        Self::default()
    }

    fn box_filter_separable(
        src: &[f32],
        w: usize,
        h: usize,
        r: usize,
        tmp: &mut [f32],
        col_sum: &mut [f32],
        dst: &mut [f32],
    ) {
        if w == 0 || h == 0 {
            return;
        }
        let win = (2 * r + 1) as f32;
        let inv_win = 1.0 / win;

        // Horizontal pass (parallel over coarse row strips when large enough)
        let horiz_row = |(y, out_row): (usize, &mut [f32])| {
            let in_row = &src[y * w..(y + 1) * w];
            let mut sum = in_row[0] * (r as f32 + 1.0);
            for x in 1..=r {
                sum += in_row[x.min(w - 1)];
            }
            for (x, dst_cell) in out_row.iter_mut().enumerate() {
                *dst_cell = sum * inv_win;
                let add_x = (x + r + 1).min(w - 1);
                let sub_x = x.saturating_sub(r);
                sum += in_row[add_x] - in_row[sub_x];
            }
        };

        if w * h >= PAR_PIXEL_THRESHOLD {
            tmp.par_chunks_exact_mut(w)
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(horiz_row);
        } else {
            tmp.chunks_exact_mut(w).enumerate().for_each(horiz_row);
        }

        // Row-major vertical pass: 100% sequential cache-line access + auto-vectorizable!
        let r_plus_1 = r as f32 + 1.0;
        let first_row = &tmp[0..w];
        for x in 0..w {
            col_sum[x] = first_row[x] * r_plus_1;
        }
        for y in 1..=r {
            let row = &tmp[y.min(h - 1) * w..][..w];
            for x in 0..w {
                col_sum[x] += row[x];
            }
        }
        let max_y = h - 1;
        for y in 0..h {
            let out_row = &mut dst[y * w..][..w];
            let add_row = &tmp[(y + r + 1).min(max_y) * w..][..w];
            let sub_row = &tmp[y.saturating_sub(r) * w..][..w];
            for x in 0..w {
                let s = col_sum[x];
                out_row[x] = s * inv_win;
                col_sum[x] = s + add_row[x] - sub_row[x];
            }
        }
    }

    /// Refines `alpha` (`w * h`) guided by planar CHW RGB luminance (`3 * w * h`).
    pub fn apply(
        &mut self,
        src_chw: &[f32],
        alpha: &mut [f32],
        w: usize,
        h: usize,
        radius: usize,
        eps: f32,
    ) {
        let n = w * h;
        for buf in [
            &mut self.guide,
            &mut self.ip,
            &mut self.ii,
            &mut self.scratch,
            &mut self.mean_i,
            &mut self.mean_p,
            &mut self.mean_ip,
            &mut self.mean_ii,
            &mut self.a_buf,
            &mut self.b_buf,
            &mut self.mean_a,
            &mut self.mean_b,
        ] {
            if buf.len() != n {
                buf.resize(n, 0.0);
            }
        }
        if self.col_sum.len() != w {
            self.col_sum.resize(w, 0.0);
        }

        let r_plane = &src_chw[0..n];
        let g_plane = &src_chw[n..2 * n];
        let b_plane = &src_chw[2 * n..3 * n];

        for i in 0..n {
            let lum = 0.299 * r_plane[i] + 0.587 * g_plane[i] + 0.114 * b_plane[i];
            self.guide[i] = lum;
            self.ip[i] = lum * alpha[i];
            self.ii[i] = lum * lum;
        }

        Self::box_filter_separable(
            &self.guide,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_i,
        );
        Self::box_filter_separable(
            alpha,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_p,
        );
        Self::box_filter_separable(
            &self.ip,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_ip,
        );
        Self::box_filter_separable(
            &self.ii,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_ii,
        );

        for i in 0..n {
            let var_i = (self.mean_ii[i] - self.mean_i[i] * self.mean_i[i]).max(0.0);
            let cov_ip = self.mean_ip[i] - self.mean_i[i] * self.mean_p[i];
            let a = cov_ip / (var_i + eps);
            self.a_buf[i] = a;
            self.b_buf[i] = self.mean_p[i] - a * self.mean_i[i];
        }

        Self::box_filter_separable(
            &self.a_buf,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_a,
        );
        Self::box_filter_separable(
            &self.b_buf,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_b,
        );

        for (i, dst_alpha) in alpha.iter_mut().enumerate().take(n) {
            *dst_alpha = (self.mean_a[i] * self.guide[i] + self.mean_b[i]).clamp(0.0, 1.0);
        }
    }
}

/// Fast CPU Dual-Kawase Bokeh Blur in Rust.
/// Channel-order agnostic: operates identically on RGBA8888 and BGRA8888.
/// Optimized with pre-sliced rows, fused 3-channel accumulation, bounds-free interior loops,
/// exact fixed-point `/ 12` reciprocal multiplication, and thresholded Rayon dispatch.
#[derive(Default)]
pub struct DualKawaseBlur {
    buf1: Vec<u8>,
    buf2: Vec<u8>,
    buf3: Vec<u8>,
    buf_up2: Vec<u8>,
    buf_up1: Vec<u8>,
}

impl DualKawaseBlur {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process_rgba(
        &mut self,
        src: &[u8],
        width: usize,
        height: usize,
        strength: f32,
        dst: &mut [u8],
    ) {
        if width == 0 || height == 0 {
            return;
        }
        if strength <= 0.01 {
            dst.copy_from_slice(src);
            return;
        }

        let w1 = (width / 2).max(1);
        let h1 = (height / 2).max(1);
        let w2 = (w1 / 2).max(1);
        let h2 = (h1 / 2).max(1);
        let w3 = (w2 / 2).max(1);
        let h3 = (h2 / 2).max(1);

        Self::ensure_buf(&mut self.buf1, w1 * h1 * 4);
        Self::ensure_buf(&mut self.buf2, w2 * h2 * 4);
        Self::ensure_buf(&mut self.buf3, w3 * h3 * 4);
        Self::ensure_buf(&mut self.buf_up2, w2 * h2 * 4);
        Self::ensure_buf(&mut self.buf_up1, w1 * h1 * 4);

        let offset = 1.0 + strength * 3.0;

        Self::downsample(
            src,
            width,
            height,
            &mut self.buf1[..w1 * h1 * 4],
            w1,
            h1,
            offset,
        );
        Self::downsample(
            &self.buf1[..w1 * h1 * 4],
            w1,
            h1,
            &mut self.buf2[..w2 * h2 * 4],
            w2,
            h2,
            offset,
        );
        Self::downsample(
            &self.buf2[..w2 * h2 * 4],
            w2,
            h2,
            &mut self.buf3[..w3 * h3 * 4],
            w3,
            h3,
            offset,
        );

        Self::upsample(
            &self.buf3[..w3 * h3 * 4],
            w3,
            h3,
            &mut self.buf_up2[..w2 * h2 * 4],
            w2,
            h2,
            offset,
        );
        Self::upsample(
            &self.buf_up2[..w2 * h2 * 4],
            w2,
            h2,
            &mut self.buf_up1[..w1 * h1 * 4],
            w1,
            h1,
            offset,
        );
        Self::upsample(
            &self.buf_up1[..w1 * h1 * 4],
            w1,
            h1,
            dst,
            width,
            height,
            offset,
        );
    }

    fn ensure_buf(buf: &mut Vec<u8>, size: usize) {
        if buf.len() < size {
            buf.resize(size, 0);
        }
    }

    #[inline(always)]
    fn downsample_row(
        src: &[u8],
        sw: usize,
        sh: usize,
        row: &mut [u8],
        dy: usize,
        dw: usize,
        dh: usize,
        d_off: usize,
    ) {
        let row_bytes = sw * 4;
        let max_y = sh - 1;
        let max_x = sw - 1;
        let sy = (dy * sh) / dh;
        let row_c = &src[sy * row_bytes..][..row_bytes];
        let row_m = &src[sy.saturating_sub(d_off) * row_bytes..][..row_bytes];
        let row_p = &src[(sy + d_off).min(max_y) * row_bytes..][..row_bytes];

        // Exact 2x downsample fast path (always true for even widths: sw == dw * 2)
        if sw == dw * 2 && sw > d_off * 2 {
            let safe_start = d_off.div_ceil(2);
            let safe_end = (sw - d_off) / 2;
            let off_b = d_off * 4;

            // Left border
            for dx in 0..safe_start.min(dw) {
                let sx = dx * 2;
                let ic = sx * 4;
                let im = sx.saturating_sub(d_off) * 4;
                let ip = (sx + d_off).min(max_x) * 4;
                let o = dx * 4;
                row[o] = ((row_c[ic] as u32 * 4
                    + row_m[im] as u32
                    + row_m[ip] as u32
                    + row_p[im] as u32
                    + row_p[ip] as u32)
                    >> 3) as u8;
                row[o + 1] = ((row_c[ic + 1] as u32 * 4
                    + row_m[im + 1] as u32
                    + row_m[ip + 1] as u32
                    + row_p[im + 1] as u32
                    + row_p[ip + 1] as u32)
                    >> 3) as u8;
                row[o + 2] = ((row_c[ic + 2] as u32 * 4
                    + row_m[im + 2] as u32
                    + row_m[ip + 2] as u32
                    + row_p[im + 2] as u32
                    + row_p[ip + 2] as u32)
                    >> 3) as u8;
                row[o + 3] = 255;
            }

            // Bounds-free interior (~97% of pixels)
            for dx in safe_start..safe_end.min(dw) {
                let ic = dx * 8;
                let im = ic - off_b;
                let ip = ic + off_b;
                let o = dx * 4;
                row[o] = ((row_c[ic] as u32 * 4
                    + row_m[im] as u32
                    + row_m[ip] as u32
                    + row_p[im] as u32
                    + row_p[ip] as u32)
                    >> 3) as u8;
                row[o + 1] = ((row_c[ic + 1] as u32 * 4
                    + row_m[im + 1] as u32
                    + row_m[ip + 1] as u32
                    + row_p[im + 1] as u32
                    + row_p[ip + 1] as u32)
                    >> 3) as u8;
                row[o + 2] = ((row_c[ic + 2] as u32 * 4
                    + row_m[im + 2] as u32
                    + row_m[ip + 2] as u32
                    + row_p[im + 2] as u32
                    + row_p[ip + 2] as u32)
                    >> 3) as u8;
                row[o + 3] = 255;
            }

            // Right border
            for dx in safe_end.min(dw)..dw {
                let sx = dx * 2;
                let ic = sx * 4;
                let im = sx.saturating_sub(d_off) * 4;
                let ip = (sx + d_off).min(max_x) * 4;
                let o = dx * 4;
                row[o] = ((row_c[ic] as u32 * 4
                    + row_m[im] as u32
                    + row_m[ip] as u32
                    + row_p[im] as u32
                    + row_p[ip] as u32)
                    >> 3) as u8;
                row[o + 1] = ((row_c[ic + 1] as u32 * 4
                    + row_m[im + 1] as u32
                    + row_m[ip + 1] as u32
                    + row_p[im + 1] as u32
                    + row_p[ip + 1] as u32)
                    >> 3) as u8;
                row[o + 2] = ((row_c[ic + 2] as u32 * 4
                    + row_m[im + 2] as u32
                    + row_m[ip + 2] as u32
                    + row_p[im + 2] as u32
                    + row_p[ip + 2] as u32)
                    >> 3) as u8;
                row[o + 3] = 255;
            }
            return;
        }

        for dx in 0..dw {
            let sx = (dx * sw) / dw;
            let ic = sx * 4;
            let im = sx.saturating_sub(d_off) * 4;
            let ip = (sx + d_off).min(max_x) * 4;
            let o = dx * 4;
            row[o] = ((row_c[ic] as u32 * 4
                + row_m[im] as u32
                + row_m[ip] as u32
                + row_p[im] as u32
                + row_p[ip] as u32)
                >> 3) as u8;
            row[o + 1] = ((row_c[ic + 1] as u32 * 4
                + row_m[im + 1] as u32
                + row_m[ip + 1] as u32
                + row_p[im + 1] as u32
                + row_p[ip + 1] as u32)
                >> 3) as u8;
            row[o + 2] = ((row_c[ic + 2] as u32 * 4
                + row_m[im + 2] as u32
                + row_m[ip + 2] as u32
                + row_p[im + 2] as u32
                + row_p[ip + 2] as u32)
                >> 3) as u8;
            row[o + 3] = 255;
        }
    }

    fn downsample(
        src: &[u8],
        sw: usize,
        sh: usize,
        dst: &mut [u8],
        dw: usize,
        dh: usize,
        offset: f32,
    ) {
        let d_off = (offset.round() as usize).max(1);
        if dw * dh >= PAR_PIXEL_THRESHOLD {
            dst.par_chunks_exact_mut(dw * 4)
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(|(dy, row)| {
                    Self::downsample_row(src, sw, sh, row, dy, dw, dh, d_off);
                });
        } else {
            dst.chunks_exact_mut(dw * 4)
                .enumerate()
                .for_each(|(dy, row)| {
                    Self::downsample_row(src, sw, sh, row, dy, dw, dh, d_off);
                });
        }
    }

    /// Bit-exact fixed-point division by 12 for all `sum` in `0..=3060` (`12 * 255`).
    #[inline(always)]
    fn div12_u8(sum: u32) -> u8 {
        ((sum * 5462) >> 16) as u8
    }

    #[inline(always)]
    fn upsample_row(
        src: &[u8],
        sw: usize,
        sh: usize,
        row: &mut [u8],
        dy: usize,
        dw: usize,
        dh: usize,
        d_off: usize,
    ) {
        let row_bytes = sw * 4;
        let max_y = sh - 1;
        let max_x = sw - 1;
        let d2 = d_off * 2;
        let sy = (dy * sh) / dh;
        let row_m2 = &src[sy.saturating_sub(d2) * row_bytes..][..row_bytes];
        let row_m1 = &src[sy.saturating_sub(d_off) * row_bytes..][..row_bytes];
        let row_0 = &src[sy * row_bytes..][..row_bytes];
        let row_p1 = &src[(sy + d_off).min(max_y) * row_bytes..][..row_bytes];
        let row_p2 = &src[(sy + d2).min(max_y) * row_bytes..][..row_bytes];

        // Exact 2x upsample fast path (dw == sw * 2): every pair (2*sx, 2*sx+1) shares
        // identical source taps — cutting upsample pixel math in HALF!
        if dw == sw * 2 && sw > d2 * 2 {
            let off1 = d_off * 4;
            let off2 = d2 * 4;

            for sx in 0..d2 {
                let i0 = sx * 4;
                let im1 = sx.saturating_sub(d_off) * 4;
                let ip1 = (sx + d_off).min(max_x) * 4;
                let im2 = sx.saturating_sub(d2) * 4;
                let ip2 = (sx + d2).min(max_x) * 4;
                let px = [
                    Self::div12_u8(
                        row_0[im2] as u32
                            + row_0[ip2] as u32
                            + row_p2[i0] as u32
                            + row_m2[i0] as u32
                            + (row_p1[im1] as u32
                                + row_p1[ip1] as u32
                                + row_m1[im1] as u32
                                + row_m1[ip1] as u32)
                                * 2,
                    ),
                    Self::div12_u8(
                        row_0[im2 + 1] as u32
                            + row_0[ip2 + 1] as u32
                            + row_p2[i0 + 1] as u32
                            + row_m2[i0 + 1] as u32
                            + (row_p1[im1 + 1] as u32
                                + row_p1[ip1 + 1] as u32
                                + row_m1[im1 + 1] as u32
                                + row_m1[ip1 + 1] as u32)
                                * 2,
                    ),
                    Self::div12_u8(
                        row_0[im2 + 2] as u32
                            + row_0[ip2 + 2] as u32
                            + row_p2[i0 + 2] as u32
                            + row_m2[i0 + 2] as u32
                            + (row_p1[im1 + 2] as u32
                                + row_p1[ip1 + 2] as u32
                                + row_m1[im1 + 2] as u32
                                + row_m1[ip1 + 2] as u32)
                                * 2,
                    ),
                    255,
                ];
                let o = sx * 8;
                row[o..o + 4].copy_from_slice(&px);
                row[o + 4..o + 8].copy_from_slice(&px);
            }

            // Bounds-free interior: computes once per source pixel, writes 2 output pixels!
            for sx in d2..(sw - d2) {
                let i0 = sx * 4;
                let im1 = i0 - off1;
                let ip1 = i0 + off1;
                let im2 = i0 - off2;
                let ip2 = i0 + off2;
                let px = [
                    Self::div12_u8(
                        row_0[im2] as u32
                            + row_0[ip2] as u32
                            + row_p2[i0] as u32
                            + row_m2[i0] as u32
                            + (row_p1[im1] as u32
                                + row_p1[ip1] as u32
                                + row_m1[im1] as u32
                                + row_m1[ip1] as u32)
                                * 2,
                    ),
                    Self::div12_u8(
                        row_0[im2 + 1] as u32
                            + row_0[ip2 + 1] as u32
                            + row_p2[i0 + 1] as u32
                            + row_m2[i0 + 1] as u32
                            + (row_p1[im1 + 1] as u32
                                + row_p1[ip1 + 1] as u32
                                + row_m1[im1 + 1] as u32
                                + row_m1[ip1 + 1] as u32)
                                * 2,
                    ),
                    Self::div12_u8(
                        row_0[im2 + 2] as u32
                            + row_0[ip2 + 2] as u32
                            + row_p2[i0 + 2] as u32
                            + row_m2[i0 + 2] as u32
                            + (row_p1[im1 + 2] as u32
                                + row_p1[ip1 + 2] as u32
                                + row_m1[im1 + 2] as u32
                                + row_m1[ip1 + 2] as u32)
                                * 2,
                    ),
                    255,
                ];
                let o = sx * 8;
                row[o..o + 4].copy_from_slice(&px);
                row[o + 4..o + 8].copy_from_slice(&px);
            }

            for sx in (sw - d2)..sw {
                let i0 = sx * 4;
                let im1 = sx.saturating_sub(d_off) * 4;
                let ip1 = (sx + d_off).min(max_x) * 4;
                let im2 = sx.saturating_sub(d2) * 4;
                let ip2 = (sx + d2).min(max_x) * 4;
                let px = [
                    Self::div12_u8(
                        row_0[im2] as u32
                            + row_0[ip2] as u32
                            + row_p2[i0] as u32
                            + row_m2[i0] as u32
                            + (row_p1[im1] as u32
                                + row_p1[ip1] as u32
                                + row_m1[im1] as u32
                                + row_m1[ip1] as u32)
                                * 2,
                    ),
                    Self::div12_u8(
                        row_0[im2 + 1] as u32
                            + row_0[ip2 + 1] as u32
                            + row_p2[i0 + 1] as u32
                            + row_m2[i0 + 1] as u32
                            + (row_p1[im1 + 1] as u32
                                + row_p1[ip1 + 1] as u32
                                + row_m1[im1 + 1] as u32
                                + row_m1[ip1 + 1] as u32)
                                * 2,
                    ),
                    Self::div12_u8(
                        row_0[im2 + 2] as u32
                            + row_0[ip2 + 2] as u32
                            + row_p2[i0 + 2] as u32
                            + row_m2[i0 + 2] as u32
                            + (row_p1[im1 + 2] as u32
                                + row_p1[ip1 + 2] as u32
                                + row_m1[im1 + 2] as u32
                                + row_m1[ip1 + 2] as u32)
                                * 2,
                    ),
                    255,
                ];
                let o = sx * 8;
                row[o..o + 4].copy_from_slice(&px);
                row[o + 4..o + 8].copy_from_slice(&px);
            }
            return;
        }

        for dx in 0..dw {
            let sx = (dx * sw) / dw;
            let i0 = sx * 4;
            let im1 = sx.saturating_sub(d_off) * 4;
            let ip1 = (sx + d_off).min(max_x) * 4;
            let im2 = sx.saturating_sub(d2) * 4;
            let ip2 = (sx + d2).min(max_x) * 4;
            let o = dx * 4;
            row[o] = Self::div12_u8(
                row_0[im2] as u32
                    + row_0[ip2] as u32
                    + row_p2[i0] as u32
                    + row_m2[i0] as u32
                    + (row_p1[im1] as u32
                        + row_p1[ip1] as u32
                        + row_m1[im1] as u32
                        + row_m1[ip1] as u32)
                        * 2,
            );
            row[o + 1] = Self::div12_u8(
                row_0[im2 + 1] as u32
                    + row_0[ip2 + 1] as u32
                    + row_p2[i0 + 1] as u32
                    + row_m2[i0 + 1] as u32
                    + (row_p1[im1 + 1] as u32
                        + row_p1[ip1 + 1] as u32
                        + row_m1[im1 + 1] as u32
                        + row_m1[ip1 + 1] as u32)
                        * 2,
            );
            row[o + 2] = Self::div12_u8(
                row_0[im2 + 2] as u32
                    + row_0[ip2 + 2] as u32
                    + row_p2[i0 + 2] as u32
                    + row_m2[i0 + 2] as u32
                    + (row_p1[im1 + 2] as u32
                        + row_p1[ip1 + 2] as u32
                        + row_m1[im1 + 2] as u32
                        + row_m1[ip1 + 2] as u32)
                        * 2,
            );
            row[o + 3] = 255;
        }
    }

    fn upsample(
        src: &[u8],
        sw: usize,
        sh: usize,
        dst: &mut [u8],
        dw: usize,
        dh: usize,
        offset: f32,
    ) {
        let d_off = (offset.round() as usize).max(1);
        if dw * dh >= PAR_PIXEL_THRESHOLD {
            dst.par_chunks_exact_mut(dw * 4)
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(|(dy, row)| {
                    Self::upsample_row(src, sw, sh, row, dy, dw, dh, d_off);
                });
        } else {
            dst.chunks_exact_mut(dw * 4)
                .enumerate()
                .for_each(|(dy, row)| {
                    Self::upsample_row(src, sw, sh, row, dy, dw, dh, d_off);
                });
        }
    }
}

/// Precomputed horizontal bilinear coordinate entry `(x0, x1, wx)`.
#[derive(Debug, Clone, Copy)]
pub struct BilinearTap {
    pub i0: usize,
    pub i1: usize,
    pub w: f32,
}

/// Production-Grade Alpha Compositor with 1:1 direct fast path, precomputed X-LUT
/// un-letterbox UV mapping, neural `fgr` color spill decontamination, and ambient light-wrapping.
pub struct Compositor;

impl Compositor {
    /// Builds a reusable horizontal bilinear coordinate LUT for mapping `0..width` into
    /// `[active_rect.x .. active_rect.x + active_rect.w)` inside a model matte of width `mw`.
    pub fn build_x_lut(
        width: usize,
        mw: usize,
        active_rect: RegionRect,
        out: &mut Vec<BilinearTap>,
    ) {
        out.clear();
        out.reserve(width);
        let rx0 = active_rect.x as f32;
        let rw = active_rect.w as f32;
        let inv_w = 1.0 / width.max(1) as f32;
        let max_x = mw.saturating_sub(1);
        for x in 0..width {
            let mx = rx0 + ((x as f32 + 0.5) * inv_w) * rw - 0.5;
            let mx0 = (mx.floor() as isize).clamp(0, max_x as isize) as usize;
            let mx1 = (mx0 + 1).min(max_x);
            let wx = (mx - mx0 as f32).clamp(0.0, 1.0);
            out.push(BilinearTap {
                i0: mx0,
                i1: mx1,
                w: wx,
            });
        }
    }

    #[inline(always)]
    fn blend_boundary_pixel(
        in_fg: &[u8],
        in_bg: &[u8],
        in_px_idx: usize,
        row_out: &mut [u8],
        px_idx: usize,
        r_idx: usize,
        b_idx: usize,
        raw_alpha: f32,
        opts: &EffectOptions,
        inv_range: f32,
        wrap_coeff: f32,
        neural_rgb: Option<(f32, f32, f32)>,
    ) {
        let alpha = ((raw_alpha - opts.background_cut) * inv_range).clamp(0.0, 1.0);
        let inv_alpha = 1.0 - alpha;

        let mut fg_r = in_fg[in_px_idx + r_idx] as f32;
        let mut fg_g = in_fg[in_px_idx + 1] as f32;
        let mut fg_b = in_fg[in_px_idx + b_idx] as f32;

        if let Some((nr, ng, nb)) = neural_rgb {
            let edge_w = (4.0 * alpha * inv_alpha).clamp(0.0, 1.0) * 0.85;
            fg_r += (nr - fg_r) * edge_w;
            fg_g += (ng - fg_g) * edge_w;
            fg_b += (nb - fg_b) * edge_w;
        }

        let bg_r = in_bg[in_px_idx + r_idx] as f32;
        let bg_g = in_bg[in_px_idx + 1] as f32;
        let bg_b = in_bg[in_px_idx + b_idx] as f32;

        if wrap_coeff > 0.001 {
            let wrap_bleed = (4.0 * alpha * inv_alpha) * wrap_coeff * 0.4;
            fg_r += (bg_r - fg_r) * wrap_bleed;
            fg_g += (bg_g - fg_g) * wrap_bleed;
            fg_b += (bg_b - fg_b) * wrap_bleed;
        }

        row_out[px_idx + r_idx] = (fg_r * alpha + bg_r * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + 1] = (fg_g * alpha + bg_g * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + b_idx] = (fg_b * alpha + bg_b * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + 3] = 255;
    }

    /// Composites camera foreground (`in_fg`) and background (`in_bg`) using the V2 alpha
    /// matte (`alpha_matte`) and optional neural decontaminated foreground (`fgr_chw`, planar RGB).
    pub fn composite(
        in_fg: &[u8],
        in_bg: &[u8],
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        mw: usize,
        mh: usize,
        active_rect: RegionRect,
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &EffectOptions,
        out_pixels: &mut [u8],
    ) {
        let is_exact_1to1 = width == mw
            && height == mh
            && active_rect.x == 0
            && active_rect.y == 0
            && active_rect.w == mw
            && active_rect.h == mh;

        if is_exact_1to1 {
            Self::composite_1to1(
                in_fg,
                in_bg,
                alpha_matte,
                fgr_chw,
                width,
                height,
                format,
                opts,
                out_pixels,
            );
            return;
        }

        let mut x_lut = Vec::with_capacity(width);
        Self::build_x_lut(width, mw, active_rect, &mut x_lut);
        Self::composite_with_lut(
            in_fg,
            in_bg,
            alpha_matte,
            fgr_chw,
            mw,
            mh,
            active_rect,
            &x_lut,
            width,
            height,
            format,
            opts,
            out_pixels,
        );
    }

    /// Zero-interpolation 1:1 direct compositing fast path (default 640x360 Mezon Desktop webcam!).
    pub fn composite_1to1(
        in_fg: &[u8],
        in_bg: &[u8],
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &EffectOptions,
        out_pixels: &mut [u8],
    ) {
        let inv_range = 1.0 / (opts.solid_threshold - opts.background_cut).max(0.01);
        let wrap_coeff = opts.light_wrap.clamp(0.0, 0.5);
        let plane_len = width * height;
        let use_fgr = if opts.enable_decontam { fgr_chw } else { None };

        let (r_idx, b_idx) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };

        out_pixels
            .par_chunks_exact_mut(width * 4)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, row_out)| {
                let row_px = y * width;
                let alpha_row = &alpha_matte[row_px..row_px + width];
                let in_row_start = row_px * 4;

                for (x, &raw_alpha) in alpha_row.iter().enumerate() {
                    let px_idx = x * 4;
                    let in_px_idx = in_row_start + px_idx;

                    if raw_alpha >= opts.solid_threshold {
                        row_out[px_idx..px_idx + 4]
                            .copy_from_slice(&in_fg[in_px_idx..in_px_idx + 4]);
                        continue;
                    }
                    if raw_alpha <= opts.background_cut {
                        row_out[px_idx..px_idx + 4]
                            .copy_from_slice(&in_bg[in_px_idx..in_px_idx + 4]);
                        continue;
                    }

                    let neural_rgb = use_fgr.map(|fgr| {
                        let idx = row_px + x;
                        (
                            fgr[idx] * 255.0,
                            fgr[plane_len + idx] * 255.0,
                            fgr[2 * plane_len + idx] * 255.0,
                        )
                    });

                    Self::blend_boundary_pixel(
                        in_fg, in_bg, in_px_idx, row_out, px_idx, r_idx, b_idx, raw_alpha, opts,
                        inv_range, wrap_coeff, neural_rgb,
                    );
                }
            });
    }

    /// Scaled/letterboxed compositing using a precomputed X-axis LUT and shared bilinear weights
    /// across `alpha` and `fgr` R/G/B (zero per-frame LUT allocation when cached in `MatteEngine`).
    pub fn composite_with_lut(
        in_fg: &[u8],
        in_bg: &[u8],
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        mw: usize,
        mh: usize,
        active_rect: RegionRect,
        x_lut: &[BilinearTap],
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &EffectOptions,
        out_pixels: &mut [u8],
    ) {
        let inv_range = 1.0 / (opts.solid_threshold - opts.background_cut).max(0.01);
        let wrap_coeff = opts.light_wrap.clamp(0.0, 0.5);
        let plane_len = mw * mh;
        let use_fgr = if opts.enable_decontam { fgr_chw } else { None };

        let (r_idx, b_idx) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };

        let ry0 = active_rect.y as f32;
        let rh = active_rect.h as f32;
        let inv_h = 1.0 / height.max(1) as f32;
        let max_y = mh.saturating_sub(1);

        out_pixels
            .par_chunks_exact_mut(width * 4)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, row_out)| {
                let my = ry0 + ((y as f32 + 0.5) * inv_h) * rh - 0.5;
                let my0 = (my.floor() as isize).clamp(0, max_y as isize) as usize;
                let my1 = (my0 + 1).min(max_y);
                let wy = (my - my0 as f32).clamp(0.0, 1.0);
                let inv_wy = 1.0 - wy;

                let row0_base = my0 * mw;
                let row1_base = my1 * mw;
                let a_row0 = &alpha_matte[row0_base..row0_base + mw];
                let a_row1 = &alpha_matte[row1_base..row1_base + mw];
                let in_row_start = y * width * 4;

                for (x, tap) in x_lut.iter().enumerate().take(width) {
                    let wx = tap.w;
                    let inv_wx = 1.0 - wx;
                    let w00 = inv_wy * inv_wx;
                    let w01 = inv_wy * wx;
                    let w10 = wy * inv_wx;
                    let w11 = wy * wx;

                    let raw_alpha = w00 * a_row0[tap.i0]
                        + w01 * a_row0[tap.i1]
                        + w10 * a_row1[tap.i0]
                        + w11 * a_row1[tap.i1];

                    let px_idx = x * 4;
                    let in_px_idx = in_row_start + px_idx;

                    if raw_alpha >= opts.solid_threshold {
                        row_out[px_idx..px_idx + 4]
                            .copy_from_slice(&in_fg[in_px_idx..in_px_idx + 4]);
                        continue;
                    }
                    if raw_alpha <= opts.background_cut {
                        row_out[px_idx..px_idx + 4]
                            .copy_from_slice(&in_bg[in_px_idx..in_px_idx + 4]);
                        continue;
                    }

                    // Reuse identical bilinear indices & weights for R, G, B (4x less coordinate math!)
                    let neural_rgb = use_fgr.map(|fgr| {
                        let i00 = row0_base + tap.i0;
                        let i01 = row0_base + tap.i1;
                        let i10 = row1_base + tap.i0;
                        let i11 = row1_base + tap.i1;
                        let g_off = plane_len;
                        let b_off = 2 * plane_len;
                        let nr =
                            (w00 * fgr[i00] + w01 * fgr[i01] + w10 * fgr[i10] + w11 * fgr[i11])
                                * 255.0;
                        let ng = (w00 * fgr[g_off + i00]
                            + w01 * fgr[g_off + i01]
                            + w10 * fgr[g_off + i10]
                            + w11 * fgr[g_off + i11])
                            * 255.0;
                        let nb = (w00 * fgr[b_off + i00]
                            + w01 * fgr[b_off + i01]
                            + w10 * fgr[b_off + i10]
                            + w11 * fgr[b_off + i11])
                            * 255.0;
                        (nr, ng, nb)
                    });

                    Self::blend_boundary_pixel(
                        in_fg, in_bg, in_px_idx, row_out, px_idx, r_idx, b_idx, raw_alpha, opts,
                        inv_range, wrap_coeff, neural_rgb,
                    );
                }
            });
    }
}
