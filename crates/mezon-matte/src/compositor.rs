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
    /// Enable fast 3-channel RGB Guided Filter refinement (useful for ultra-low-res `lite` 256x144 models)
    pub enable_guided_filter: bool,
    /// Enable conservative online static-room background prior to suppress low/mid-confidence
    /// chair-headrest and wall leaks on stationary desktop webcams (zero-cost reset on camera switch)
    pub enable_static_bg_suppress: bool,
    /// Enable fast connected-component distractor filter (V2.3): removes stationary detached
    /// background objects (draped jackets on side chairs, hanging wall lanyards) while preserving
    /// moving hands/limbs and secondary people.
    pub enable_distractor_filter: bool,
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
            enable_static_bg_suppress: true,
            enable_distractor_filter: true,
        }
    }
}

/// Motion-adaptive temporal EMA filter running at model output resolution (<0.30 ms via rayon).
/// Uses planar SoA RGB history, background-only global Auto-Exposure (AE) drift compensation,
/// 7x7 separable max-dilated RGB pixel motion gating, and asymmetric fast release when the
/// neural network suppresses false-positive chair/background ghosts.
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

    /// Filters `raw_alpha` using background-AE-compensated 7x7 max-dilated planar CHW RGB `[3 * W * H]` motion.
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

        // Pass 0: Estimate global webcam Auto-Exposure (AE) drift strictly over known
        // background pixels (prev_alpha < 0.15), strided by 4 for <0.03 ms overhead.
        // Prevents near-camera AE surges from wiping out temporal stability on static chairs/walls
        // without being biased by large foreground person motion.
        let mut sum_dr = 0.0f32;
        let mut sum_dg = 0.0f32;
        let mut sum_db = 0.0f32;
        let mut bg_cnt = 0usize;
        let mut idx = 0usize;
        while idx < n {
            if self.prev_alpha[idx] < 0.15 {
                sum_dr += r_plane[idx] - self.prev_r[idx];
                sum_dg += g_plane[idx] - self.prev_g[idx];
                sum_db += b_plane[idx] - self.prev_b[idx];
                bg_cnt += 1;
            }
            idx += 4;
        }
        let (ae_dr, ae_dg, ae_db) = if bg_cnt >= (n / 64).max(16) {
            let inv_cnt = 1.0 / bg_cnt as f32;
            (
                (sum_dr * inv_cnt).clamp(-0.35, 0.35),
                (sum_dg * inv_cnt).clamp(-0.35, 0.35),
                (sum_db * inv_cnt).clamp(-0.35, 0.35),
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        // Pass 1: planar SoA per-pixel AE-compensated max-channel RGB motion + 2-frame RGB EMA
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
                    let dr = ((r - or) - ae_dr).abs();
                    let dg = ((g - og) - ae_dg).abs();
                    let db = ((b - ob) - ae_db).abs();
                    m_out[i] = dr.max(dg).max(db);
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
                    let mut keep_w = if eff_motion <= 0.0 {
                        stab
                    } else {
                        stab * (neg_sens * eff_motion).exp()
                    };
                    let raw_val = raw_row[x];
                    let prev_val = prev_row[x];
                    // Asymmetric ghost/chair release: when the neural model actively pushes
                    // a pixel back to background (raw < prev and raw < 0.30), release ~2.2x
                    // faster so chair/background ghosts clear immediately, while upward static
                    // flicker (raw > prev) remains strongly damped.
                    if raw_val < prev_val && raw_val < 0.30 {
                        keep_w *= 0.45;
                    }
                    let smoothed = raw_val + (prev_val - raw_val) * keep_w;
                    dst_row[x] = smoothed;
                    prev_row[x] = smoothed;
                }
            });
    }
}

/// Fast O(N) 3-Channel RGB Color-Line Separable Box-Filter Guided Filter (He et al.).
/// Preserves chromatic edge contrast (e.g. dark hair vs dark wood, colored clothing vs gray chair)
/// that 1-channel luminance guided filtering collapses, with analytic 3x3 SPD inversion.
/// Uses a cache-friendly row-major sliding-column-sum vertical pass (L1 contiguous & vectorizable).
#[derive(Default)]
pub struct FastGuidedFilter {
    scratch: Vec<f32>,
    col_sum: Vec<f32>,
    mean_r: Vec<f32>,
    mean_g: Vec<f32>,
    mean_b: Vec<f32>,
    mean_p: Vec<f32>,
    tmp_prod: Vec<f32>,
    cov_rp: Vec<f32>,
    cov_gp: Vec<f32>,
    cov_bp: Vec<f32>,
    var_rr: Vec<f32>,
    var_rg: Vec<f32>,
    var_rb: Vec<f32>,
    var_gg: Vec<f32>,
    var_gb: Vec<f32>,
    var_bb: Vec<f32>,
    a_r: Vec<f32>,
    a_g: Vec<f32>,
    a_b: Vec<f32>,
    b_buf: Vec<f32>,
    mean_ar: Vec<f32>,
    mean_ag: Vec<f32>,
    mean_ab: Vec<f32>,
    mean_bias: Vec<f32>,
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

    /// Refines `alpha` (`w * h`) guided by full 3-channel planar CHW RGB (`3 * w * h`).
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
        if n == 0 {
            return;
        }
        for buf in [
            &mut self.scratch,
            &mut self.mean_r,
            &mut self.mean_g,
            &mut self.mean_b,
            &mut self.mean_p,
            &mut self.tmp_prod,
            &mut self.cov_rp,
            &mut self.cov_gp,
            &mut self.cov_bp,
            &mut self.var_rr,
            &mut self.var_rg,
            &mut self.var_rb,
            &mut self.var_gg,
            &mut self.var_gb,
            &mut self.var_bb,
            &mut self.a_r,
            &mut self.a_g,
            &mut self.a_b,
            &mut self.b_buf,
            &mut self.mean_ar,
            &mut self.mean_ag,
            &mut self.mean_ab,
            &mut self.mean_bias,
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

        // 1. Local RGB and alpha means
        Self::box_filter_separable(
            r_plane,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_r,
        );
        Self::box_filter_separable(
            g_plane,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_g,
        );
        Self::box_filter_separable(
            b_plane,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_b,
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

        // 2. Exact local RGB-alpha covariances: Cov(I_c, p) = mean(I_c * p) - mean(I_c) * mean(p)
        for i in 0..n {
            self.tmp_prod[i] = r_plane[i] * alpha[i];
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.cov_rp,
        );
        for i in 0..n {
            self.cov_rp[i] -= self.mean_r[i] * self.mean_p[i];
            self.tmp_prod[i] = g_plane[i] * alpha[i];
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.cov_gp,
        );
        for i in 0..n {
            self.cov_gp[i] -= self.mean_g[i] * self.mean_p[i];
            self.tmp_prod[i] = b_plane[i] * alpha[i];
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.cov_bp,
        );
        for i in 0..n {
            self.cov_bp[i] -= self.mean_b[i] * self.mean_p[i];
        }

        // 3. Exact 3x3 symmetric RGB covariance matrix: Cov(I_a, I_b) = mean(I_a * I_b) - mean(I_a) * mean(I_b)
        for (dst, &r) in self.tmp_prod.iter_mut().zip(r_plane.iter()) {
            *dst = r * r;
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.var_rr,
        );
        for i in 0..n {
            self.var_rr[i] = (self.var_rr[i] - self.mean_r[i] * self.mean_r[i]).max(0.0);
            self.tmp_prod[i] = r_plane[i] * g_plane[i];
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.var_rg,
        );
        for i in 0..n {
            self.var_rg[i] -= self.mean_r[i] * self.mean_g[i];
            self.tmp_prod[i] = r_plane[i] * b_plane[i];
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.var_rb,
        );
        for (i, &g) in g_plane.iter().enumerate() {
            self.var_rb[i] -= self.mean_r[i] * self.mean_b[i];
            self.tmp_prod[i] = g * g;
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.var_gg,
        );
        for i in 0..n {
            self.var_gg[i] = (self.var_gg[i] - self.mean_g[i] * self.mean_g[i]).max(0.0);
            self.tmp_prod[i] = g_plane[i] * b_plane[i];
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.var_gb,
        );
        for (i, &b) in b_plane.iter().enumerate() {
            self.var_gb[i] -= self.mean_g[i] * self.mean_b[i];
            self.tmp_prod[i] = b * b;
        }
        Self::box_filter_separable(
            &self.tmp_prod,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.var_bb,
        );
        for i in 0..n {
            self.var_bb[i] = (self.var_bb[i] - self.mean_b[i] * self.mean_b[i]).max(0.0);
        }

        // 4. Analytic 3x3 SPD inverse via symmetric cofactors
        let eps_safe = eps.max(1e-5);
        for i in 0..n {
            let vrr = self.var_rr[i] + eps_safe;
            let vrg = self.var_rg[i];
            let vrb = self.var_rb[i];
            let vgg = self.var_gg[i] + eps_safe;
            let vgb = self.var_gb[i];
            let vbb = self.var_bb[i] + eps_safe;

            let c_rr = vgg * vbb - vgb * vgb;
            let c_rg = vrb * vgb - vrg * vbb;
            let c_rb = vrg * vgb - vrb * vgg;
            let c_gg = vrr * vbb - vrb * vrb;
            let c_gb = vrg * vrb - vrr * vgb;
            let c_bb = vrr * vgg - vrg * vrg;

            let det = (vrr * c_rr + vrg * c_rg + vrb * c_rb).max(1e-8);
            let inv_det = 1.0 / det;

            let crp = self.cov_rp[i];
            let cgp = self.cov_gp[i];
            let cbp = self.cov_bp[i];

            let ar = (c_rr * crp + c_rg * cgp + c_rb * cbp) * inv_det;
            let ag = (c_rg * crp + c_gg * cgp + c_gb * cbp) * inv_det;
            let ab = (c_rb * crp + c_gb * cgp + c_bb * cbp) * inv_det;

            self.a_r[i] = ar;
            self.a_g[i] = ag;
            self.a_b[i] = ab;
            self.b_buf[i] =
                self.mean_p[i] - (ar * self.mean_r[i] + ag * self.mean_g[i] + ab * self.mean_b[i]);
        }

        // 5. Average linear coefficients and reconstruct RGB-guided alpha
        Self::box_filter_separable(
            &self.a_r,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_ar,
        );
        Self::box_filter_separable(
            &self.a_g,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_ag,
        );
        Self::box_filter_separable(
            &self.a_b,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_ab,
        );
        Self::box_filter_separable(
            &self.b_buf,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.col_sum,
            &mut self.mean_bias,
        );

        for (i, dst_alpha) in alpha.iter_mut().enumerate().take(n) {
            let q = self.mean_ar[i] * r_plane[i]
                + self.mean_ag[i] * g_plane[i]
                + self.mean_ab[i] * b_plane[i]
                + self.mean_bias[i];
            *dst_alpha = q.clamp(0.0, 1.0);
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
    w1_buf: Vec<u8>,
    w2_buf: Vec<u8>,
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

    /// Foreground-masked Dual-Kawase blur: weights downsample taps strictly by background
    /// confidence `(1 - alpha)` across all 3 pyramid levels so bright skin/shirt colors from a
    /// near-camera subject never bleed outward as a glowing halo around the silhouette.
    pub fn process_rgba_masked(
        &mut self,
        src: &[u8],
        alpha_matte: &[f32],
        mw: usize,
        mh: usize,
        active_rect: RegionRect,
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
        Self::ensure_buf(&mut self.w1_buf, w1 * h1);
        Self::ensure_buf(&mut self.w2_buf, w2 * h2);
        Self::ensure_buf(&mut self.buf_up2, w2 * h2 * 4);
        Self::ensure_buf(&mut self.buf_up1, w1 * h1 * 4);

        let offset = 1.0 + strength * 3.0;
        let d_off = (offset.round() as usize).max(1);

        let row_bytes = width * 4;
        let max_y = height - 1;
        let max_x = width - 1;
        let rx0 = active_rect.x as f32;
        let ry0 = active_rect.y as f32;
        let rw = active_rect.w as f32;
        let rh = active_rect.h as f32;
        let inv_w = 1.0 / width.max(1) as f32;
        let inv_h = 1.0 / height.max(1) as f32;
        let max_my = mh.saturating_sub(1);
        let max_mx = mw.saturating_sub(1);

        let mx_lut: Vec<usize> = (0..width)
            .map(|sx| ((rx0 + ((sx as f32 + 0.5) * inv_w) * rw) as usize).min(max_mx))
            .collect();

        self.buf1[..w1 * h1 * 4]
            .par_chunks_exact_mut(w1 * 4)
            .zip(self.w1_buf[..w1 * h1].par_chunks_exact_mut(w1))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(dy, (row, w_row))| {
                let sy = (dy * height) / h1;
                let sym = sy.saturating_sub(d_off);
                let syp = (sy + d_off).min(max_y);
                let row_c = &src[sy * row_bytes..][..row_bytes];
                let row_m = &src[sym * row_bytes..][..row_bytes];
                let row_p = &src[syp * row_bytes..][..row_bytes];

                let my_c = ((ry0 + ((sy as f32 + 0.5) * inv_h) * rh) as usize).min(max_my);
                let my_m = ((ry0 + ((sym as f32 + 0.5) * inv_h) * rh) as usize).min(max_my);
                let my_p = ((ry0 + ((syp as f32 + 0.5) * inv_h) * rh) as usize).min(max_my);
                let a_row_c = &alpha_matte[my_c * mw..][..mw];
                let a_row_m = &alpha_matte[my_m * mw..][..mw];
                let a_row_p = &alpha_matte[my_p * mw..][..mw];

                #[inline(always)]
                fn a_to_bg_w(a: f32) -> u32 {
                    if a <= 0.02 {
                        255
                    } else if a >= 0.75 {
                        0
                    } else {
                        ((0.75 - a) * (255.0 / 0.75) + 0.5) as u32
                    }
                }

                for (dx, dst_w) in w_row.iter_mut().enumerate().take(w1) {
                    let sx = (dx * width) / w1;
                    let sxm = sx.saturating_sub(d_off);
                    let sxp = (sx + d_off).min(max_x);
                    let mxc = mx_lut[sx];
                    let mxm = mx_lut[sxm];
                    let mxp = mx_lut[sxp];

                    let wc_base = a_to_bg_w(a_row_c[mxc]);
                    let wmm = a_to_bg_w(a_row_m[mxm]);
                    let wmp = a_to_bg_w(a_row_m[mxp]);
                    let wpm = a_to_bg_w(a_row_p[mxm]);
                    let wpp = a_to_bg_w(a_row_p[mxp]);
                    let wc = wc_base * 4;
                    let wsum = wc + wmm + wmp + wpm + wpp;

                    let ic = sx * 4;
                    let im = sxm * 4;
                    let ip = sxp * 4;
                    let o = dx * 4;

                    if wsum == 2040 {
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
                        *dst_w = 255;
                    } else if wsum > 0 {
                        let inv_wsum = 1.0f32 / wsum as f32;
                        let sr = (row_c[ic] as u32 * wc
                            + row_m[im] as u32 * wmm
                            + row_m[ip] as u32 * wmp
                            + row_p[im] as u32 * wpm
                            + row_p[ip] as u32 * wpp) as f32;
                        let sg = (row_c[ic + 1] as u32 * wc
                            + row_m[im + 1] as u32 * wmm
                            + row_m[ip + 1] as u32 * wmp
                            + row_p[im + 1] as u32 * wpm
                            + row_p[ip + 1] as u32 * wpp) as f32;
                        let sb = (row_c[ic + 2] as u32 * wc
                            + row_m[im + 2] as u32 * wmm
                            + row_m[ip + 2] as u32 * wmp
                            + row_p[im + 2] as u32 * wpm
                            + row_p[ip + 2] as u32 * wpp) as f32;
                        row[o] = (sr * inv_wsum + 0.5) as u8;
                        row[o + 1] = (sg * inv_wsum + 0.5) as u8;
                        row[o + 2] = (sb * inv_wsum + 0.5) as u8;
                        row[o + 3] = 255;
                        *dst_w = ((wsum + 4) >> 3).min(255) as u8;
                    } else {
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
                        *dst_w = 0;
                    }
                }
            });

        Self::downsample_weighted(
            &self.buf1[..w1 * h1 * 4],
            &self.w1_buf[..w1 * h1],
            w1,
            h1,
            &mut self.buf2[..w2 * h2 * 4],
            Some(&mut self.w2_buf[..w2 * h2]),
            w2,
            h2,
            d_off,
        );
        Self::downsample_weighted(
            &self.buf2[..w2 * h2 * 4],
            &self.w2_buf[..w2 * h2],
            w2,
            h2,
            &mut self.buf3[..w3 * h3 * 4],
            None,
            w3,
            h3,
            d_off,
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

    fn downsample_weighted(
        src: &[u8],
        src_w_map: &[u8],
        sw: usize,
        sh: usize,
        dst: &mut [u8],
        mut dst_w_map: Option<&mut [u8]>,
        dw: usize,
        dh: usize,
        d_off: usize,
    ) {
        let row_bytes = sw * 4;
        let max_y = sh - 1;
        let max_x = sw - 1;
        for dy in 0..dh {
            let sy = (dy * sh) / dh;
            let sym = sy.saturating_sub(d_off);
            let syp = (sy + d_off).min(max_y);
            let row_c = &src[sy * row_bytes..][..row_bytes];
            let row_m = &src[sym * row_bytes..][..row_bytes];
            let row_p = &src[syp * row_bytes..][..row_bytes];
            let wc_row = &src_w_map[sy * sw..][..sw];
            let wm_row = &src_w_map[sym * sw..][..sw];
            let wp_row = &src_w_map[syp * sw..][..sw];
            let out_row = &mut dst[dy * dw * 4..][..dw * 4];
            let out_w_row = dst_w_map.as_mut().map(|m| &mut m[dy * dw..][..dw]);

            for dx in 0..dw {
                let sx = (dx * sw) / dw;
                let sxm = sx.saturating_sub(d_off);
                let sxp = (sx + d_off).min(max_x);
                let wc = wc_row[sx] as u32 * 4;
                let wmm = wm_row[sxm] as u32;
                let wmp = wm_row[sxp] as u32;
                let wpm = wp_row[sxm] as u32;
                let wpp = wp_row[sxp] as u32;
                let wsum = wc + wmm + wmp + wpm + wpp;
                let ic = sx * 4;
                let im = sxm * 4;
                let ip = sxp * 4;
                let o = dx * 4;

                if wsum == 2040 {
                    out_row[o] = ((row_c[ic] as u32 * 4
                        + row_m[im] as u32
                        + row_m[ip] as u32
                        + row_p[im] as u32
                        + row_p[ip] as u32)
                        >> 3) as u8;
                    out_row[o + 1] = ((row_c[ic + 1] as u32 * 4
                        + row_m[im + 1] as u32
                        + row_m[ip + 1] as u32
                        + row_p[im + 1] as u32
                        + row_p[ip + 1] as u32)
                        >> 3) as u8;
                    out_row[o + 2] = ((row_c[ic + 2] as u32 * 4
                        + row_m[im + 2] as u32
                        + row_m[ip + 2] as u32
                        + row_p[im + 2] as u32
                        + row_p[ip + 2] as u32)
                        >> 3) as u8;
                    out_row[o + 3] = 255;
                } else if wsum > 0 {
                    let inv_wsum = 1.0f32 / wsum as f32;
                    let sr = (row_c[ic] as u32 * wc
                        + row_m[im] as u32 * wmm
                        + row_m[ip] as u32 * wmp
                        + row_p[im] as u32 * wpm
                        + row_p[ip] as u32 * wpp) as f32;
                    let sg = (row_c[ic + 1] as u32 * wc
                        + row_m[im + 1] as u32 * wmm
                        + row_m[ip + 1] as u32 * wmp
                        + row_p[im + 1] as u32 * wpm
                        + row_p[ip + 1] as u32 * wpp) as f32;
                    let sb = (row_c[ic + 2] as u32 * wc
                        + row_m[im + 2] as u32 * wmm
                        + row_m[ip + 2] as u32 * wmp
                        + row_p[im + 2] as u32 * wpm
                        + row_p[ip + 2] as u32 * wpp) as f32;
                    out_row[o] = (sr * inv_wsum + 0.5) as u8;
                    out_row[o + 1] = (sg * inv_wsum + 0.5) as u8;
                    out_row[o + 2] = (sb * inv_wsum + 0.5) as u8;
                    out_row[o + 3] = 255;
                } else {
                    out_row[o] = ((row_c[ic] as u32 * 4
                        + row_m[im] as u32
                        + row_m[ip] as u32
                        + row_p[im] as u32
                        + row_p[ip] as u32)
                        >> 3) as u8;
                    out_row[o + 1] = ((row_c[ic + 1] as u32 * 4
                        + row_m[im + 1] as u32
                        + row_m[ip + 1] as u32
                        + row_p[im + 1] as u32
                        + row_p[ip + 1] as u32)
                        >> 3) as u8;
                    out_row[o + 2] = ((row_c[ic + 2] as u32 * 4
                        + row_m[im + 2] as u32
                        + row_m[ip + 2] as u32
                        + row_p[im + 2] as u32
                        + row_p[ip + 2] as u32)
                        >> 3) as u8;
                    out_row[o + 3] = 255;
                }
            }
            if let Some(w_r) = out_w_row {
                for (dx, dst_w) in w_r.iter_mut().enumerate().take(dw) {
                    let sx = (dx * sw) / dw;
                    let sxm = sx.saturating_sub(d_off);
                    let sxp = (sx + d_off).min(max_x);
                    let wsum = wc_row[sx] as u32 * 4
                        + wm_row[sxm] as u32
                        + wm_row[sxp] as u32
                        + wp_row[sxm] as u32
                        + wp_row[sxp] as u32;
                    *dst_w = ((wsum + 4) >> 3).min(255) as u8;
                }
            }
        }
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
        wrap_bg: &[u8],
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
            // Sample soft ambient color from blurred virtual background (prevents sharp BG lines
            // such as window mullions or shelves from imprinting onto hair edges).
            let wr = wrap_bg[in_px_idx + r_idx] as f32;
            let wg = wrap_bg[in_px_idx + 1] as f32;
            let wb = wrap_bg[in_px_idx + b_idx] as f32;
            let wrap_bleed = (4.0 * alpha * inv_alpha) * wrap_coeff * 0.4;
            fg_r += (wr - fg_r) * wrap_bleed;
            fg_g += (wg - fg_g) * wrap_bleed;
            fg_b += (wb - fg_b) * wrap_bleed;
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
            Self::composite_1to1_with_wrap(
                in_fg,
                in_bg,
                None,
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
        Self::composite_with_lut_and_wrap(
            in_fg,
            in_bg,
            None,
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
        Self::composite_1to1_with_wrap(
            in_fg,
            in_bg,
            None,
            alpha_matte,
            fgr_chw,
            width,
            height,
            format,
            opts,
            out_pixels,
        );
    }

    /// Zero-interpolation 1:1 direct compositing fast path with optional pre-blurred light-wrap source.
    pub fn composite_1to1_with_wrap(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &EffectOptions,
        out_pixels: &mut [u8],
    ) {
        let wrap_src = wrap_bg.filter(|w| w.len() == in_bg.len()).unwrap_or(in_bg);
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
                        in_fg, in_bg, wrap_src, in_px_idx, row_out, px_idx, r_idx, b_idx,
                        raw_alpha, opts, inv_range, wrap_coeff, neural_rgb,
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
        Self::composite_with_lut_and_wrap(
            in_fg,
            in_bg,
            None,
            alpha_matte,
            fgr_chw,
            mw,
            mh,
            active_rect,
            x_lut,
            width,
            height,
            format,
            opts,
            out_pixels,
        );
    }

    /// Scaled/letterboxed compositing using a precomputed X-axis LUT and optional pre-blurred
    /// light-wrap source for sharp virtual background images.
    pub fn composite_with_lut_and_wrap(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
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
        let wrap_src = wrap_bg.filter(|w| w.len() == in_bg.len()).unwrap_or(in_bg);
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
                        in_fg, in_bg, wrap_src, in_px_idx, row_out, px_idx, r_idx, b_idx,
                        raw_alpha, opts, inv_range, wrap_coeff, neural_rgb,
                    );
                }
            });
    }
}
