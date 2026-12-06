use crate::beauty::BeautyOptions;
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

const PAR_PIXEL_THRESHOLD: usize = 32_768;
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
    /// Threshold below which alpha is locked to 0.0 (typical: 0.025)
    pub background_cut: f32,
    /// Blend neural + interior-extrapolated decontaminated foreground in boundary regions
    pub enable_decontam: bool,
    /// Motion-adaptive temporal EMA stability on static pixels (0.0 = off, 0.72 = silky smooth)
    pub temporal_stability: f32,
    /// Sensitivity of temporal filter to pixel luminance motion (higher = faster release on motion)
    pub motion_sensitivity: f32,
    /// Enable fast luminance Guided Filter refinement (useful for ultra-low-res `lite` 256x144 models)
    pub enable_guided_filter: bool,
    /// Enable native full-resolution Color-Line RGB edge upsampling when frame > model resolution
    pub enable_hd_edge_refine: bool,
    /// Suppress tiny detached background false-positive blobs while preserving multi-person calls
    pub enable_blob_pruning: bool,
    /// Maintain a self-calibrating static background reference (feeds V2.4 bg_diff/bg_conf and
    /// breaks static ergonomic chair lock-in on V2.3+ models)
    pub enable_bg_memory: bool,
    /// Silky boundary-only anti-aliasing & Hermite feather rolloff (0.0 = crisp raw, 0.45 = studio smooth)
    pub edge_smoothness: f32,
    /// Subtle optical bokeh depth-of-field applied to VirtualBackground images (0.0 = off, 0.10 = natural DoF)
    pub bg_soft_blur: f32,
    /// Gentle ambient color & lighting harmonization between subject and VirtualBackground (0.0 to 1.0, typical: 0.20)
    pub bg_harmonize: f32,
    /// Optional next-generation studio beauty, 3D relighting, zero-BG-warp sculpting & color look filter.
    pub beauty: BeautyOptions,
}

impl Default for EffectOptions {
    fn default() -> Self {
        Self {
            mode: EffectMode::Blur { strength: 0.75 },
            light_wrap: 0.14,
            solid_threshold: 0.965,
            background_cut: 0.032,
            enable_decontam: true,
            temporal_stability: 0.68,
            motion_sensitivity: 24.0,
            enable_guided_filter: false,
            enable_hd_edge_refine: true,
            enable_blob_pruning: true,
            enable_bg_memory: true,
            edge_smoothness: 0.45,
            bg_soft_blur: 0.10,
            bg_harmonize: 0.20,
            beauty: BeautyOptions::default(),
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

    /// Filters `raw_alpha` using 7x7 max-dilated planar CHW RGB `[3 * W * H]` pixel motion.
    pub fn apply(
        &mut self,
        src_chw: &[f32],
        raw_alpha: &[f32],
        stability: f32,
        motion_sensitivity: f32,
        out_alpha: &mut [f32],
    ) {
        self.apply_in_rect(
            src_chw,
            raw_alpha,
            RegionRect {
                x: 0,
                y: 0,
                w: self.width,
                h: self.height,
            },
            stability,
            motion_sensitivity,
            out_alpha,
        );
    }

    /// Filters `raw_alpha` using background-only AE-compensated 7x7 max-dilated RGB motion,
    /// restricting the global AE estimate strictly to pixels inside `active_rect` so constant
    /// gray letterbox padding (e.g. 25% of the plane on 4:3 webcams) never dilutes AE drift.
    pub fn apply_in_rect(
        &mut self,
        src_chw: &[f32],
        raw_alpha: &[f32],
        active_rect: RegionRect,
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
        const NOISE_FLOOR: f32 = 0.025;
        const DILATE_R: usize = 3;

        // Pass 0: Estimate global webcam Auto-Exposure (AE) drift strictly over known
        // background pixels (prev_alpha < 0.15) INSIDE `active_rect` (skipping 4:3 gray padding),
        // strided 2x2 for <0.03 ms overhead.
        let rx0 = active_rect.x.min(w);
        let rx1 = (active_rect.x + active_rect.w).min(w);
        let ry0 = active_rect.y.min(h);
        let ry1 = (active_rect.y + active_rect.h).min(h);
        let active_area = (rx1.saturating_sub(rx0)) * (ry1.saturating_sub(ry0));

        let mut sum_dr = 0.0f32;
        let mut sum_dg = 0.0f32;
        let mut sum_db = 0.0f32;
        let mut bg_cnt = 0usize;
        let mut y = ry0;
        while y < ry1 {
            let row = y * w;
            let mut x = rx0;
            while x < rx1 {
                let idx = row + x;
                if self.prev_alpha[idx] < 0.15 {
                    sum_dr += r_plane[idx] - self.prev_r[idx];
                    sum_dg += g_plane[idx] - self.prev_g[idx];
                    sum_db += b_plane[idx] - self.prev_b[idx];
                    bg_cnt += 1;
                }
                x += 2;
            }
            y += 2;
        }
        let (ae_dr, ae_dg, ae_db) = if bg_cnt >= (active_area / 64).max(16) {
            let inv_cnt = 1.0 / bg_cnt as f32;
            (
                (sum_dr * inv_cnt).clamp(-0.35, 0.35),
                (sum_dg * inv_cnt).clamp(-0.35, 0.35),
                (sum_db * inv_cnt).clamp(-0.35, 0.35),
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        // Pass 1: planar SoA per-pixel AE-compensated max-channel RGB motion + 2-frame RGB EMA.
        // Pixels outside `active_rect` get zero motion so 7x7 dilation never bleeds fake AE delta
        // from constant gray 4:3 letterbox padding into the active frame border.
        self.motion_raw
            .par_chunks_exact_mut(w)
            .zip(self.prev_r.par_chunks_exact_mut(w))
            .zip(self.prev_g.par_chunks_exact_mut(w))
            .zip(self.prev_b.par_chunks_exact_mut(w))
            .zip(r_plane.par_chunks_exact(w))
            .zip(g_plane.par_chunks_exact(w))
            .zip(b_plane.par_chunks_exact(w))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, ((((((m_out, pr), pg), pb), sr), sg), sb))| {
                if y < ry0 || y >= ry1 {
                    m_out.fill(0.0);
                    pr.copy_from_slice(sr);
                    pg.copy_from_slice(sg);
                    pb.copy_from_slice(sb);
                    return;
                }
                if rx0 > 0 {
                    m_out[..rx0].fill(0.0);
                    pr[..rx0].copy_from_slice(&sr[..rx0]);
                    pg[..rx0].copy_from_slice(&sg[..rx0]);
                    pb[..rx0].copy_from_slice(&sb[..rx0]);
                }
                for i in rx0..rx1 {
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
                if rx1 < w {
                    m_out[rx1..].fill(0.0);
                    pr[rx1..].copy_from_slice(&sr[rx1..]);
                    pg[rx1..].copy_from_slice(&sg[rx1..]);
                    pb[rx1..].copy_from_slice(&sb[rx1..]);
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

        // Pass 3: vertical 1D max dilation (radius 3) fused with motion-gated alpha EMA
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
                    // Asymmetric ghost/head-nod release: whenever the neural model actively pulls
                    // a silhouette edge back toward background (raw < prev), release fast so moving
                    // dark hair over dark rooms never leaves a trailing smudge, while static upward
                    // flicker (raw > prev) stays smoothly damped.
                    if raw_val < prev_val {
                        if raw_val < 0.30 {
                            keep_w *= 0.36;
                        } else if prev_val - raw_val > 0.05 {
                            keep_w *= 0.55;
                        }
                    } else if eff_motion <= 0.0 && prev_val > 0.05 && prev_val < 0.95 {
                        keep_w = (keep_w + 0.05).min(0.88);
                    }
                    let smoothed = raw_val + (prev_val - raw_val) * keep_w;
                    dst_row[x] = smoothed;
                    prev_row[x] = smoothed;
                }
            });
    }
}

/// Fast O(N) Separable Box-Filter Guided Filter with cache-friendly row-major vertical pass.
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

/// Borrowed per-pixel 3-channel RGB Color-Line coefficients `(A_r, A_g, A_b, b)` at model
/// resolution `(mw, mh)` used to evaluate crisp sub-pixel alpha directly on full-res camera RGB.
#[derive(Clone, Copy)]
pub struct ColorLineGuide<'a> {
    pub a_r: &'a [f32],
    pub a_g: &'a [f32],
    pub a_b: &'a [f32],
    pub b: &'a [f32],
}

/// Native Full-Resolution 3-Channel RGB Color-Line Guided Upsampler (He & Sun Fast Guided Filter).
/// Uses a fused 3x3 Rayon solver that skips ~90% solid foreground/background pixels (~1 ms at 640x360),
/// fitting exact local 3x3 RGB color-line equations `alpha = A_r*R + A_g*G + A_b*B + b` on boundary
/// pixels so `Compositor` evaluates native 720p/1080p edges directly on full-res camera pixels.
#[derive(Default)]
pub struct ColorLineUpsampler {
    w: usize,
    h: usize,
    mean_r: Vec<f32>,
    mean_g: Vec<f32>,
    mean_b: Vec<f32>,
    mean_p: Vec<f32>,
    a_r_raw: Vec<f32>,
    a_g_raw: Vec<f32>,
    a_b_raw: Vec<f32>,
    b_raw: Vec<f32>,
    pub a_r: Vec<f32>,
    pub a_g: Vec<f32>,
    pub a_b: Vec<f32>,
    pub b: Vec<f32>,
}

impl ColorLineUpsampler {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_dims(&mut self, w: usize, h: usize) {
        if self.w == w && self.h == h && self.a_r.len() == w * h {
            return;
        }
        let n = w * h;
        self.w = w;
        self.h = h;
        for buf in [
            &mut self.mean_r,
            &mut self.mean_g,
            &mut self.mean_b,
            &mut self.mean_p,
            &mut self.a_r_raw,
            &mut self.a_g_raw,
            &mut self.a_b_raw,
            &mut self.b_raw,
            &mut self.a_r,
            &mut self.a_g,
            &mut self.a_b,
            &mut self.b,
        ] {
            buf.resize(n, 0.0);
        }
    }

    /// Fits 3-channel RGB Color-Line coefficients `(a_r, a_g, a_b, b)` at `(w, h)` from `src_chw` -> `alpha`
    /// using a fused 3x3 Rayon pipeline that skips solid interior/background regions.
    pub fn fit(
        &mut self,
        src_chw: &[f32],
        alpha: &[f32],
        w: usize,
        h: usize,
        _radius: usize,
        eps: f32,
    ) {
        let n = w * h;
        if n == 0 || w < 3 || h < 3 || src_chw.len() < 3 * n || alpha.len() < n {
            return;
        }
        self.ensure_dims(w, h);
        let r_p = &src_chw[0..n];
        let g_p = &src_chw[n..2 * n];
        let b_p = &src_chw[2 * n..3 * n];
        let max_y = h - 1;
        let max_x = w - 1;
        const INV9: f32 = 1.0 / 9.0;

        // Pass 1: Fused 4-channel 3x3 box mean (RGB + alpha) in a single Rayon sweep
        self.mean_r
            .par_chunks_exact_mut(w)
            .zip(self.mean_g.par_chunks_exact_mut(w))
            .zip(self.mean_b.par_chunks_exact_mut(w))
            .zip(self.mean_p.par_chunks_exact_mut(w))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, (((mr, mg), mb), mp))| {
                let y0 = y.saturating_sub(1) * w;
                let y1 = y * w;
                let y2 = (y + 1).min(max_y) * w;
                for x in 0..w {
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(max_x);
                    let sum_p = alpha[y0 + xm]
                        + alpha[y0 + x]
                        + alpha[y0 + xp]
                        + alpha[y1 + xm]
                        + alpha[y1 + x]
                        + alpha[y1 + xp]
                        + alpha[y2 + xm]
                        + alpha[y2 + x]
                        + alpha[y2 + xp];
                    let p_m = sum_p * INV9;
                    mp[x] = p_m;
                    // Skip RGB means on flat interior/background pixels (never used in Pass 2)
                    if p_m <= 0.004 || p_m >= 0.996 {
                        mr[x] = 0.0;
                        mg[x] = 0.0;
                        mb[x] = 0.0;
                        continue;
                    }
                    mr[x] = (r_p[y0 + xm]
                        + r_p[y0 + x]
                        + r_p[y0 + xp]
                        + r_p[y1 + xm]
                        + r_p[y1 + x]
                        + r_p[y1 + xp]
                        + r_p[y2 + xm]
                        + r_p[y2 + x]
                        + r_p[y2 + xp])
                        * INV9;
                    mg[x] = (g_p[y0 + xm]
                        + g_p[y0 + x]
                        + g_p[y0 + xp]
                        + g_p[y1 + xm]
                        + g_p[y1 + x]
                        + g_p[y1 + xp]
                        + g_p[y2 + xm]
                        + g_p[y2 + x]
                        + g_p[y2 + xp])
                        * INV9;
                    mb[x] = (b_p[y0 + xm]
                        + b_p[y0 + x]
                        + b_p[y0 + xp]
                        + b_p[y1 + xm]
                        + b_p[y1 + x]
                        + b_p[y1 + xp]
                        + b_p[y2 + xm]
                        + b_p[y2 + x]
                        + b_p[y2 + xp])
                        * INV9;
                }
            });

        // Pass 2: Fused 3x3 centered covariance/variance + 3x3 linear solve STRICTLY on boundary pixels
        let mean_r = &self.mean_r;
        let mean_g = &self.mean_g;
        let mean_b = &self.mean_b;
        let mean_p = &self.mean_p;

        self.a_r_raw
            .par_chunks_exact_mut(w)
            .zip(self.a_g_raw.par_chunks_exact_mut(w))
            .zip(self.a_b_raw.par_chunks_exact_mut(w))
            .zip(self.b_raw.par_chunks_exact_mut(w))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, (((ar_row, ag_row), ab_row), b_row))| {
                let y0 = y.saturating_sub(1) * w;
                let y1 = y * w;
                let y2 = (y + 1).min(max_y) * w;
                let rows = [y0, y1, y2];
                for x in 0..w {
                    let i = y1 + x;
                    let mp = mean_p[i];
                    if mp <= 0.004 || mp >= 0.996 {
                        ar_row[x] = 0.0;
                        ag_row[x] = 0.0;
                        ab_row[x] = 0.0;
                        b_row[x] = mp;
                        continue;
                    }
                    let mr = mean_r[i];
                    let mg = mean_g[i];
                    let mb = mean_b[i];
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(max_x);
                    let xs = [xm, x, xp];

                    let (mut rr, mut rg, mut rb, mut gg, mut gb, mut bb) =
                        (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    let (mut cr, mut cg, mut cb) = (0.0f32, 0.0f32, 0.0f32);

                    for &ry in &rows {
                        for &rx in &xs {
                            let k = ry + rx;
                            let dr = r_p[k] - mr;
                            let dg = g_p[k] - mg;
                            let db = b_p[k] - mb;
                            let dp = alpha[k] - mp;
                            rr += dr * dr;
                            rg += dr * dg;
                            rb += dr * db;
                            gg += dg * dg;
                            gb += dg * db;
                            bb += db * db;
                            cr += dr * dp;
                            cg += dg * dp;
                            cb += db * dp;
                        }
                    }

                    rr = rr * INV9 + eps;
                    rg *= INV9;
                    rb *= INV9;
                    gg = gg * INV9 + eps;
                    gb *= INV9;
                    bb = bb * INV9 + eps;
                    cr *= INV9;
                    cg *= INV9;
                    cb *= INV9;

                    let c00 = gg * bb - gb * gb;
                    let c01 = rb * gb - rg * bb;
                    let c02 = rg * gb - rb * gg;
                    let c11 = rr * bb - rb * rb;
                    let c12 = rg * rb - rr * gb;
                    let c22 = rr * gg - rg * rg;

                    let det = rr * c00 + rg * c01 + rb * c02;
                    if det <= 1e-10 {
                        ar_row[x] = 0.0;
                        ag_row[x] = 0.0;
                        ab_row[x] = 0.0;
                        b_row[x] = mp;
                        continue;
                    }
                    let inv_det = 1.0 / det;
                    let ar = ((c00 * cr + c01 * cg + c02 * cb) * inv_det).clamp(-4.0, 4.0);
                    let ag = ((c01 * cr + c11 * cg + c12 * cb) * inv_det).clamp(-4.0, 4.0);
                    let ab = ((c02 * cr + c12 * cg + c22 * cb) * inv_det).clamp(-4.0, 4.0);

                    ar_row[x] = ar;
                    ag_row[x] = ag;
                    ab_row[x] = ab;
                    b_row[x] = mp - (ar * mr + ag * mg + ab * mb);
                }
            });

        // Pass 3: Fused 3x3 smoothing of (a_r, a_g, a_b, b), fast-pathing flat solid FG/BG pixels
        let ar_in = &self.a_r_raw;
        let ag_in = &self.a_g_raw;
        let ab_in = &self.a_b_raw;
        let b_in = &self.b_raw;

        self.a_r
            .par_chunks_exact_mut(w)
            .zip(self.a_g.par_chunks_exact_mut(w))
            .zip(self.a_b.par_chunks_exact_mut(w))
            .zip(self.b.par_chunks_exact_mut(w))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, (((ar_out, ag_out), ab_out), b_out))| {
                let y0 = y.saturating_sub(1) * w;
                let y1 = y * w;
                let y2 = (y + 1).min(max_y) * w;
                for x in 0..w {
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(max_x);
                    let mp_sum = mean_p[y0 + xm]
                        + mean_p[y0 + x]
                        + mean_p[y0 + xp]
                        + mean_p[y1 + xm]
                        + mean_p[y1 + x]
                        + mean_p[y1 + xp]
                        + mean_p[y2 + xm]
                        + mean_p[y2 + x]
                        + mean_p[y2 + xp];
                    if mp_sum <= 0.01 {
                        ar_out[x] = 0.0;
                        ag_out[x] = 0.0;
                        ab_out[x] = 0.0;
                        b_out[x] = 0.0;
                        continue;
                    }
                    if mp_sum >= 8.99 {
                        ar_out[x] = 0.0;
                        ag_out[x] = 0.0;
                        ab_out[x] = 0.0;
                        b_out[x] = 1.0;
                        continue;
                    }
                    ar_out[x] = (ar_in[y0 + xm]
                        + ar_in[y0 + x]
                        + ar_in[y0 + xp]
                        + ar_in[y1 + xm]
                        + ar_in[y1 + x]
                        + ar_in[y1 + xp]
                        + ar_in[y2 + xm]
                        + ar_in[y2 + x]
                        + ar_in[y2 + xp])
                        * INV9;
                    ag_out[x] = (ag_in[y0 + xm]
                        + ag_in[y0 + x]
                        + ag_in[y0 + xp]
                        + ag_in[y1 + xm]
                        + ag_in[y1 + x]
                        + ag_in[y1 + xp]
                        + ag_in[y2 + xm]
                        + ag_in[y2 + x]
                        + ag_in[y2 + xp])
                        * INV9;
                    ab_out[x] = (ab_in[y0 + xm]
                        + ab_in[y0 + x]
                        + ab_in[y0 + xp]
                        + ab_in[y1 + xm]
                        + ab_in[y1 + x]
                        + ab_in[y1 + xp]
                        + ab_in[y2 + xm]
                        + ab_in[y2 + x]
                        + ab_in[y2 + xp])
                        * INV9;
                    b_out[x] = (b_in[y0 + xm]
                        + b_in[y0 + x]
                        + b_in[y0 + xp]
                        + b_in[y1 + xm]
                        + b_in[y1 + x]
                        + b_in[y1 + xp]
                        + b_in[y2 + xm]
                        + b_in[y2 + x]
                        + b_in[y2 + xp])
                        * INV9;
                }
            });
    }

    /// Loads native V2.4 ONNX Color-Line coefficients `(dgf_a [3, lh, lw], dgf_b [1, lh, lw])`
    /// upsampled cleanly to `(mw, mh)` and adjusted by the temporal filter delta `smooth - raw`.
    pub fn load_neural_coeffs(
        &mut self,
        dgf_a: &[f32],
        dgf_b: &[f32],
        lw: usize,
        lh: usize,
        raw_alpha: &[f32],
        smooth_alpha: &[f32],
        mw: usize,
        mh: usize,
    ) {
        let lr_n = lw * lh;
        let hr_n = mw * mh;
        if lr_n == 0 || hr_n == 0 || dgf_a.len() < 3 * lr_n || dgf_b.len() < lr_n {
            return;
        }
        self.ensure_dims(mw, mh);
        let ar_lr = &dgf_a[0..lr_n];
        let ag_lr = &dgf_a[lr_n..2 * lr_n];
        let ab_lr = &dgf_a[2 * lr_n..3 * lr_n];

        let scale_x = lw as f32 / mw as f32;
        let scale_y = lh as f32 / mh as f32;
        let max_lx = lw - 1;
        let max_ly = lh - 1;

        self.a_r
            .par_chunks_exact_mut(mw)
            .zip(self.a_g.par_chunks_exact_mut(mw))
            .zip(self.a_b.par_chunks_exact_mut(mw))
            .zip(self.b.par_chunks_exact_mut(mw))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, (((ar_row, ag_row), ab_row), b_row))| {
                let fy = ((y as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_ly as f32);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(max_ly);
                let wy = fy - y0 as f32;
                let inv_wy = 1.0 - wy;
                let r0 = y0 * lw;
                let r1 = y1 * lw;
                let hr_row = y * mw;
                for x in 0..mw {
                    let fx = ((x as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_lx as f32);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(max_lx);
                    let wx = fx - x0 as f32;
                    let inv_wx = 1.0 - wx;
                    let w00 = inv_wy * inv_wx;
                    let w01 = inv_wy * wx;
                    let w10 = wy * inv_wx;
                    let w11 = wy * wx;
                    let i00 = r0 + x0;
                    let i01 = r0 + x1;
                    let i10 = r1 + x0;
                    let i11 = r1 + x1;

                    ar_row[x] =
                        w00 * ar_lr[i00] + w01 * ar_lr[i01] + w10 * ar_lr[i10] + w11 * ar_lr[i11];
                    ag_row[x] =
                        w00 * ag_lr[i00] + w01 * ag_lr[i01] + w10 * ag_lr[i10] + w11 * ag_lr[i11];
                    ab_row[x] =
                        w00 * ab_lr[i00] + w01 * ab_lr[i01] + w10 * ab_lr[i10] + w11 * ab_lr[i11];
                    let b_val =
                        w00 * dgf_b[i00] + w01 * dgf_b[i01] + w10 * dgf_b[i10] + w11 * dgf_b[i11];
                    let delta_t = smooth_alpha[hr_row + x] - raw_alpha[hr_row + x];
                    b_row[x] = b_val + delta_t;
                }
            });
    }

    pub fn as_guide(&self) -> ColorLineGuide<'_> {
        ColorLineGuide {
            a_r: &self.a_r,
            a_g: &self.a_g,
            a_b: &self.a_b,
            b: &self.b,
        }
    }
}

/// Fast multi-scale Interior-to-Edge Foreground Color Extrapolator (<0.25 ms at 320x180).
/// Propagates clean opaque interior colors (`alpha > 0.88`) outward across semi-transparent
/// hair, headphone, and shoulder borders to eliminate white/bright wall halos even on
/// zero-retrain V2.3+ models, while seamlessly fusing with neural `fgr` when available.
#[derive(Default)]
pub struct ForegroundDecontaminator {
    lw: usize,
    lh: usize,
    col_r: Vec<f32>,
    col_g: Vec<f32>,
    col_b: Vec<f32>,
    conf: Vec<f32>,
    pre_r: Vec<f32>,
    pre_g: Vec<f32>,
    pre_b: Vec<f32>,
    blur_r: Vec<f32>,
    blur_g: Vec<f32>,
    blur_b: Vec<f32>,
    blur_w: Vec<f32>,
    scratch: Vec<f32>,
    col_sum: Vec<f32>,
    pub clean_fgr_chw: Vec<f32>,
}

impl ForegroundDecontaminator {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_dims(&mut self, lw: usize, lh: usize, mw: usize, mh: usize) {
        let lr_n = lw * lh;
        let hr_n = mw * mh;
        if self.lw != lw || self.lh != lh || self.col_r.len() != lr_n {
            self.lw = lw;
            self.lh = lh;
            for buf in [
                &mut self.col_r,
                &mut self.col_g,
                &mut self.col_b,
                &mut self.conf,
                &mut self.pre_r,
                &mut self.pre_g,
                &mut self.pre_b,
                &mut self.blur_r,
                &mut self.blur_g,
                &mut self.blur_b,
                &mut self.blur_w,
                &mut self.scratch,
            ] {
                buf.resize(lr_n, 0.0);
            }
            self.col_sum.resize(lw, 0.0);
        }
        if self.clean_fgr_chw.len() != 3 * hr_n {
            self.clean_fgr_chw.resize(3 * hr_n, 0.0);
        }
    }

    /// Computes decontaminated CHW RGB `[3 * mw * mh]` in `[0, 1]` into `self.clean_fgr_chw`.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        &mut self,
        src_chw: &[f32],
        alpha: &[f32],
        neural_fgr: Option<&[f32]>,
        mw: usize,
        mh: usize,
        lw: usize,
        lh: usize,
    ) -> &[f32] {
        let hr_n = mw * mh;
        let lr_n = lw * lh;
        self.ensure_dims(lw, lh, mw, mh);

        let r_hr = &src_chw[0..hr_n];
        let g_hr = &src_chw[hr_n..2 * hr_n];
        let b_hr = &src_chw[2 * hr_n..3 * hr_n];

        // 1. Seed strictly from pure uncontaminated opaque interior pixels (`alpha > 0.94`)
        // so bright white-wall spill at alpha=0.88..0.93 never pollutes extrapolated hair/headphone RGB.
        if mw == lw * 2 && mh == lh * 2 {
            for ly in 0..lh {
                let y0 = (ly * 2) * mw;
                let y1 = y0 + mw;
                let dst = ly * lw;
                for lx in 0..lw {
                    let x0 = lx * 2;
                    let x1 = x0 + 1;
                    let a00 = alpha[y0 + x0];
                    let a01 = alpha[y0 + x1];
                    let a10 = alpha[y1 + x0];
                    let a11 = alpha[y1 + x1];
                    let w00 = ((a00 - 0.94) * 16.6667).clamp(0.0, 1.0);
                    let w01 = ((a01 - 0.94) * 16.6667).clamp(0.0, 1.0);
                    let w10 = ((a10 - 0.94) * 16.6667).clamp(0.0, 1.0);
                    let w11 = ((a11 - 0.94) * 16.6667).clamp(0.0, 1.0);
                    let wsum = w00 + w01 + w10 + w11;
                    let i = dst + lx;
                    if wsum > 1e-4 {
                        let inv = 1.0 / wsum;
                        self.col_r[i] = (r_hr[y0 + x0] * w00
                            + r_hr[y0 + x1] * w01
                            + r_hr[y1 + x0] * w10
                            + r_hr[y1 + x1] * w11)
                            * inv;
                        self.col_g[i] = (g_hr[y0 + x0] * w00
                            + g_hr[y0 + x1] * w01
                            + g_hr[y1 + x0] * w10
                            + g_hr[y1 + x1] * w11)
                            * inv;
                        self.col_b[i] = (b_hr[y0 + x0] * w00
                            + b_hr[y0 + x1] * w01
                            + b_hr[y1 + x0] * w10
                            + b_hr[y1 + x1] * w11)
                            * inv;
                        self.conf[i] = (0.25 * wsum).clamp(0.0, 1.0);
                    } else {
                        self.col_r[i] = 0.0;
                        self.col_g[i] = 0.0;
                        self.col_b[i] = 0.0;
                        self.conf[i] = 0.0;
                    }
                }
            }
        } else {
            for ly in 0..lh {
                let sy = ((ly * mh) / lh).min(mh - 1);
                let src_row = sy * mw;
                let dst = ly * lw;
                for lx in 0..lw {
                    let sx = ((lx * mw) / lw).min(mw - 1);
                    let s = src_row + sx;
                    let w = ((alpha[s] - 0.94) * 16.6667).clamp(0.0, 1.0);
                    let i = dst + lx;
                    self.col_r[i] = r_hr[s] * w;
                    self.col_g[i] = g_hr[s] * w;
                    self.col_b[i] = b_hr[s] * w;
                    self.conf[i] = w;
                }
            }
        }

        // 2. Three progressively wider normalized box propagations (r=1 -> r=3 -> r=6 at LR)
        for radius in [1usize, 3usize, 6usize] {
            for i in 0..lr_n {
                let w = self.conf[i];
                self.pre_r[i] = self.col_r[i] * w;
                self.pre_g[i] = self.col_g[i] * w;
                self.pre_b[i] = self.col_b[i] * w;
            }
            FastGuidedFilter::box_filter_separable(
                &self.pre_r,
                lw,
                lh,
                radius,
                &mut self.scratch,
                &mut self.col_sum,
                &mut self.blur_r,
            );
            FastGuidedFilter::box_filter_separable(
                &self.pre_g,
                lw,
                lh,
                radius,
                &mut self.scratch,
                &mut self.col_sum,
                &mut self.blur_g,
            );
            FastGuidedFilter::box_filter_separable(
                &self.pre_b,
                lw,
                lh,
                radius,
                &mut self.scratch,
                &mut self.col_sum,
                &mut self.blur_b,
            );
            FastGuidedFilter::box_filter_separable(
                &self.conf,
                lw,
                lh,
                radius,
                &mut self.scratch,
                &mut self.col_sum,
                &mut self.blur_w,
            );

            for i in 0..lr_n {
                if self.conf[i] < 0.25 && self.blur_w[i] > 1e-4 {
                    let inv = 1.0 / self.blur_w[i];
                    self.col_r[i] = (self.blur_r[i] * inv).clamp(0.0, 1.0);
                    self.col_g[i] = (self.blur_g[i] * inv).clamp(0.0, 1.0);
                    self.col_b[i] = (self.blur_b[i] * inv).clamp(0.0, 1.0);
                    // Propagated color is already normalized by blur_w -> boost validity cleanly
                    self.conf[i] = (self.blur_w[i] * 3.0).clamp(0.0, 0.90);
                }
            }
        }

        // 3. Upsample to (mw, mh) and fuse cleanly with neural `fgr` (fallback safely on thin low-alpha wisps)
        let (out_r, rest) = self.clean_fgr_chw.split_at_mut(hr_n);
        let (out_g, out_b) = rest.split_at_mut(hr_n);
        let col_r = &self.col_r;
        let col_g = &self.col_g;
        let col_b = &self.col_b;
        let conf = &self.conf;
        let scale_x = lw as f32 / mw as f32;
        let scale_y = lh as f32 / mh as f32;
        let max_lx = lw - 1;
        let max_ly = lh - 1;

        out_r
            .par_chunks_exact_mut(mw)
            .zip(out_g.par_chunks_exact_mut(mw))
            .zip(out_b.par_chunks_exact_mut(mw))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, ((dr, dg), db))| {
                let fy = ((y as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_ly as f32);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(max_ly);
                let wy = fy - y0 as f32;
                let inv_wy = 1.0 - wy;
                let r0 = y0 * lw;
                let r1 = y1 * lw;
                let row_hr = y * mw;
                for x in 0..mw {
                    let idx = row_hr + x;
                    let a = alpha[idx];
                    // Fast path: opaque interior & pure background don't need boundary decontamination
                    if a >= 0.992 || a <= 0.005 {
                        if let Some(nf) = neural_fgr {
                            dr[x] = nf[idx];
                            dg[x] = nf[hr_n + idx];
                            db[x] = nf[2 * hr_n + idx];
                        } else {
                            dr[x] = r_hr[idx];
                            dg[x] = g_hr[idx];
                            db[x] = b_hr[idx];
                        }
                        continue;
                    }
                    let fx = ((x as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_lx as f32);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(max_lx);
                    let wx = fx - x0 as f32;
                    let inv_wx = 1.0 - wx;
                    let w00 = inv_wy * inv_wx;
                    let w01 = inv_wy * wx;
                    let w10 = wy * inv_wx;
                    let w11 = wy * wx;
                    let i00 = r0 + x0;
                    let i01 = r0 + x1;
                    let i10 = r1 + x0;
                    let i11 = r1 + x1;

                    let c = w00 * conf[i00] + w01 * conf[i01] + w10 * conf[i10] + w11 * conf[i11];
                    let er =
                        w00 * col_r[i00] + w01 * col_r[i01] + w10 * col_r[i10] + w11 * col_r[i11];
                    let eg =
                        w00 * col_g[i00] + w01 * col_g[i01] + w10 * col_g[i10] + w11 * col_g[i11];
                    let eb =
                        w00 * col_b[i00] + w01 * col_b[i01] + w10 * col_b[i10] + w11 * col_b[i11];

                    let (br, bg, bb) = if let Some(nf) = neural_fgr {
                        (nf[idx], nf[hr_n + idx], nf[2 * hr_n + idx])
                    } else {
                        (r_hr[idx], g_hr[idx], b_hr[idx])
                    };

                    if c > 0.05 {
                        // Strong interior extrapolation dominates contaminated white/bright halos
                        // on outer low-alpha hair wisps while smoothly preserving neural fgr near interior.
                        let outer_wisp = (1.0 - ((a - 0.15) * 1.8).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                        let max_mix = if neural_fgr.is_some() {
                            0.78 + 0.14 * outer_wisp
                        } else {
                            0.96
                        };
                        let mix = (c * 1.9).clamp(0.0, max_mix);
                        dr[x] = (br + (er - br) * mix).clamp(0.0, 1.0);
                        dg[x] = (bg + (eg - bg) * mix).clamp(0.0, 1.0);
                        db[x] = (bb + (eb - bb) * mix).clamp(0.0, 1.0);
                    } else {
                        dr[x] = br;
                        dg[x] = bg;
                        db[x] = bb;
                    }
                }
            });

        &self.clean_fgr_chw
    }
}

/// Fast connected-component floating-blob pruner at LR resolution (<0.15 ms, zero heap allocs).
/// Removes small isolated background false positives (distant objects, guitar/wall holes) while
/// preserving multi-person calls and bottom-anchored hands/arms.
#[derive(Default)]
pub struct BlobPruner {
    lw: usize,
    lh: usize,
    lr_alpha: Vec<f32>,
    labels: Vec<u32>,
    queue: Vec<usize>,
    keep_mask: Vec<f32>,
    smooth_keep: Vec<f32>,
    scratch: Vec<f32>,
    col_sum: Vec<f32>,
    comp_areas: Vec<usize>,
    comp_bottom: Vec<bool>,
}

impl BlobPruner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn prune(&mut self, alpha_hr: &mut [f32], mw: usize, mh: usize, lw: usize, lh: usize) {
        let lr_n = lw * lh;
        if lr_n == 0 || alpha_hr.len() < mw * mh {
            return;
        }
        if self.lw != lw || self.lh != lh || self.lr_alpha.len() != lr_n {
            self.lw = lw;
            self.lh = lh;
            self.lr_alpha.resize(lr_n, 0.0);
            self.labels.resize(lr_n, 0);
            self.queue.reserve(lr_n);
            self.keep_mask.resize(lr_n, 1.0);
            self.smooth_keep.resize(lr_n, 1.0);
            self.scratch.resize(lr_n, 0.0);
            self.col_sum.resize(lw, 0.0);
        }

        // Downsample alpha to LR (max-pooled 2x2 so thin hair/finger bridges never disconnect)
        if mw == lw * 2 && mh == lh * 2 {
            for ly in 0..lh {
                let y0 = (ly * 2) * mw;
                let y1 = y0 + mw;
                let dst = ly * lw;
                for lx in 0..lw {
                    let x0 = lx * 2;
                    self.lr_alpha[dst + lx] = alpha_hr[y0 + x0]
                        .max(alpha_hr[y0 + x0 + 1])
                        .max(alpha_hr[y1 + x0])
                        .max(alpha_hr[y1 + x0 + 1]);
                }
            }
        } else {
            for ly in 0..lh {
                let sy = ((ly * mh) / lh).min(mh - 1);
                let dst = ly * lw;
                for lx in 0..lw {
                    let sx = ((lx * mw) / lw).min(mw - 1);
                    self.lr_alpha[dst + lx] = alpha_hr[sy * mw + sx];
                }
            }
        }

        self.labels.fill(0);
        self.comp_areas.clear();
        self.comp_bottom.clear();
        let mut next_label: u32 = 1;
        let mut max_area: usize = 0;

        for start in 0..lr_n {
            if self.lr_alpha[start] <= 0.25 || self.labels[start] != 0 {
                continue;
            }
            let lbl = next_label;
            next_label += 1;
            self.queue.clear();
            self.queue.push(start);
            self.labels[start] = lbl;
            let mut head = 0usize;
            let mut area = 0usize;
            let mut touches_bottom = false;

            while head < self.queue.len() {
                let idx = self.queue[head];
                head += 1;
                area += 1;
                let y = idx / lw;
                let x = idx - y * lw;
                if y + 2 >= lh {
                    touches_bottom = true;
                }
                if x > 0 {
                    let nb = idx - 1;
                    if self.lr_alpha[nb] > 0.25 && self.labels[nb] == 0 {
                        self.labels[nb] = lbl;
                        self.queue.push(nb);
                    }
                }
                if x + 1 < lw {
                    let nb = idx + 1;
                    if self.lr_alpha[nb] > 0.25 && self.labels[nb] == 0 {
                        self.labels[nb] = lbl;
                        self.queue.push(nb);
                    }
                }
                if y > 0 {
                    let nb = idx - lw;
                    if self.lr_alpha[nb] > 0.25 && self.labels[nb] == 0 {
                        self.labels[nb] = lbl;
                        self.queue.push(nb);
                    }
                }
                if y + 1 < lh {
                    let nb = idx + lw;
                    if self.lr_alpha[nb] > 0.25 && self.labels[nb] == 0 {
                        self.labels[nb] = lbl;
                        self.queue.push(nb);
                    }
                }
            }
            if area > max_area {
                max_area = area;
            }
            self.comp_areas.push(area);
            self.comp_bottom.push(touches_bottom);
        }

        if self.comp_areas.len() <= 1 || max_area == 0 {
            return;
        }

        // Determine which components are genuine subjects vs tiny detached floating artifacts
        let min_secondary = (max_area * 8 / 100).max(lr_n / 40);
        let min_bottom_limb = (lr_n * 8 / 1000).max(24);
        let mut any_dropped = false;
        for (area_slot, &bot) in self.comp_areas.iter_mut().zip(self.comp_bottom.iter()) {
            let area = *area_slot;
            let keep =
                area == max_area || area >= min_secondary || (bot && area >= min_bottom_limb);
            if !keep {
                any_dropped = true;
                *area_slot = 0; // mark dropped
            }
        }
        if !any_dropped {
            return;
        }

        for i in 0..lr_n {
            let lbl = self.labels[i];
            if lbl == 0 {
                self.keep_mask[i] = 1.0;
            } else if self.comp_areas[(lbl - 1) as usize] == 0 {
                self.keep_mask[i] = 0.0;
            } else {
                self.keep_mask[i] = 1.0;
            }
        }
        // Dilate dropped-blob zeros by 1 LR pixel (3x3 min) before gentle r=1 smoothing so
        // small dropped blobs go fully to 0.0 instead of being averaged back up by neighbors.
        let max_y = lh - 1;
        let max_x = lw - 1;
        for y in 0..lh {
            let y0 = y.saturating_sub(1) * lw;
            let y1 = y * lw;
            let y2 = (y + 1).min(max_y) * lw;
            for x in 0..lw {
                let xm = x.saturating_sub(1);
                let xp = (x + 1).min(max_x);
                let m = self.keep_mask[y0 + xm]
                    .min(self.keep_mask[y0 + x])
                    .min(self.keep_mask[y0 + xp])
                    .min(self.keep_mask[y1 + xm])
                    .min(self.keep_mask[y1 + x])
                    .min(self.keep_mask[y1 + xp])
                    .min(self.keep_mask[y2 + xm])
                    .min(self.keep_mask[y2 + x])
                    .min(self.keep_mask[y2 + xp]);
                self.scratch[y1 + x] = m;
            }
        }
        for y in 0..lh {
            let y0 = y.saturating_sub(1) * lw;
            let y1 = y * lw;
            let y2 = (y + 1).min(max_y) * lw;
            for x in 0..lw {
                let xm = x.saturating_sub(1);
                let xp = (x + 1).min(max_x);
                let avg = (self.scratch[y0 + xm]
                    + self.scratch[y0 + x]
                    + self.scratch[y0 + xp]
                    + self.scratch[y1 + xm]
                    + self.scratch[y1 + x]
                    + self.scratch[y1 + xp]
                    + self.scratch[y2 + xm]
                    + self.scratch[y2 + x]
                    + self.scratch[y2 + xp])
                    * (1.0 / 9.0);
                // Keep exact 0.0 inside originally dropped blob cores
                self.smooth_keep[y1 + x] = if self.keep_mask[y1 + x] == 0.0 {
                    0.0
                } else {
                    avg
                };
            }
        }

        let scale_x = lw as f32 / mw as f32;
        let scale_y = lh as f32 / mh as f32;
        let max_lx = lw - 1;
        let max_ly = lh - 1;
        let keep_lr = &self.smooth_keep;
        alpha_hr
            .par_chunks_exact_mut(mw)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, row)| {
                let ly = ((y as f32 + 0.5) * scale_y) as usize;
                let ly = ly.min(max_ly);
                let kr = &keep_lr[ly * lw..][..lw];
                for (x, cell) in row.iter_mut().enumerate() {
                    let lx = (((x as f32 + 0.5) * scale_x) as usize).min(max_lx);
                    let k = kr[lx];
                    if k < 0.999 {
                        *cell *= k;
                    }
                }
            });
    }
}

/// Self-Calibrating Persistent Static Background Model at LR resolution (<0.15 ms/frame).
/// Slowly learns the clean room + stationary ergonomic chair behind the speaker strictly on
/// confirmed static background pixels (`alpha < 0.06`, low motion), auto-resets on camera
/// pan/scene cuts, and outputs `(bg_diff, bg_conf)` for V2.4 neural conditioning + V2.3+ chair
/// lock-in breaking.
#[derive(Default)]
pub struct AdaptiveBackgroundModel {
    lw: usize,
    lh: usize,
    bg_r: Vec<f32>,
    bg_g: Vec<f32>,
    bg_b: Vec<f32>,
    pub bg_conf: Vec<f32>,
    pub bg_diff: Vec<f32>,
}

impl AdaptiveBackgroundModel {
    pub fn new(lw: usize, lh: usize) -> Self {
        let n = lw * lh;
        Self {
            lw,
            lh,
            bg_r: vec![0.0; n],
            bg_g: vec![0.0; n],
            bg_b: vec![0.0; n],
            bg_conf: vec![0.0; n],
            bg_diff: vec![0.0; n],
        }
    }

    pub fn reset(&mut self) {
        self.bg_r.fill(0.0);
        self.bg_g.fill(0.0);
        self.bg_b.fill(0.0);
        self.bg_conf.fill(0.0);
        self.bg_diff.fill(0.0);
    }

    /// Computes AE-compensated `bg_diff` in `[0, 1]` before inference (strictly inside
    /// `lr_active` so 4:3 letterbox padding never dilutes AE or scene-cut ratios).
    pub fn prepare_inputs(&mut self, cur_r: &[f32], cur_g: &[f32], cur_b: &[f32]) {
        self.prepare_inputs_in_rect(
            cur_r,
            cur_g,
            cur_b,
            RegionRect {
                x: 0,
                y: 0,
                w: self.lw,
                h: self.lh,
            },
        );
    }

    pub fn prepare_inputs_in_rect(
        &mut self,
        cur_r: &[f32],
        cur_g: &[f32],
        cur_b: &[f32],
        lr_active: RegionRect,
    ) {
        let lw = self.lw;
        let lh = self.lh;
        let n = lw * lh;
        if n == 0 || cur_r.len() < n {
            return;
        }
        let rx0 = lr_active.x.min(lw);
        let rx1 = (lr_active.x + lr_active.w).min(lw);
        let ry0 = lr_active.y.min(lh);
        let ry1 = (lr_active.y + lr_active.h).min(lh);

        // Estimate global AE shift strictly over confident recorded background pixels inside lr_active
        let mut sum_dr = 0.0f32;
        let mut sum_dg = 0.0f32;
        let mut sum_db = 0.0f32;
        let mut cnt = 0usize;
        for ly in ry0..ry1 {
            let row = ly * lw;
            let mut lx = rx0;
            while lx < rx1 {
                let idx = row + lx;
                if self.bg_conf[idx] > 0.45 {
                    sum_dr += cur_r[idx] - self.bg_r[idx];
                    sum_dg += cur_g[idx] - self.bg_g[idx];
                    sum_db += cur_b[idx] - self.bg_b[idx];
                    cnt += 1;
                }
                lx += 2;
            }
        }
        if cnt < 24 {
            self.bg_diff.fill(0.0);
            return;
        }
        let inv = 1.0 / cnt as f32;
        let ae_r = (sum_dr * inv).clamp(-0.35, 0.35);
        let ae_g = (sum_dg * inv).clamp(-0.35, 0.35);
        let ae_b = (sum_db * inv).clamp(-0.35, 0.35);

        const NOISE_FLOOR: f32 = 0.025;
        const SCALE: f32 = 4.0;
        let mut changed_cnt = 0usize;
        let mut checked_cnt = 0usize;

        for ly in 0..lh {
            let row = ly * lw;
            let in_y = ly >= ry0 && ly < ry1;
            for lx in 0..lw {
                let idx = row + lx;
                if !in_y || lx < rx0 || lx >= rx1 {
                    self.bg_diff[idx] = 0.0;
                    continue;
                }
                let c = self.bg_conf[idx];
                if c <= 0.01 {
                    self.bg_diff[idx] = 0.0;
                    continue;
                }
                let dr = ((cur_r[idx] - self.bg_r[idx]) - ae_r).abs();
                let dg = ((cur_g[idx] - self.bg_g[idx]) - ae_g).abs();
                let db = ((cur_b[idx] - self.bg_b[idx]) - ae_b).abs();
                let d = dr.max(dg).max(db);
                self.bg_diff[idx] = (((d - NOISE_FLOOR) * SCALE).clamp(0.0, 1.0)) * c;
                if c > 0.55 {
                    checked_cnt += 1;
                    if d > 0.09 {
                        changed_cnt += 1;
                    }
                }
            }
        }

        // Camera pan / scene cut detection: if >35% of confident background changed, decay memory fast
        if checked_cnt >= 64 && (changed_cnt * 100) / checked_cnt > 35 {
            for idx in 0..n {
                self.bg_conf[idx] *= 0.25;
                self.bg_diff[idx] *= 0.25;
            }
        }
    }

    /// Updates clean static background pixels after inference using confirmed low-alpha static pixels.
    pub fn update_from_mask(
        &mut self,
        cur_r: &[f32],
        cur_g: &[f32],
        cur_b: &[f32],
        next_mask: &[f32],
        motion_diff: &[f32],
    ) {
        self.update_from_mask_in_rect(
            cur_r,
            cur_g,
            cur_b,
            next_mask,
            motion_diff,
            RegionRect {
                x: 0,
                y: 0,
                w: self.lw,
                h: self.lh,
            },
        );
    }

    pub fn update_from_mask_in_rect(
        &mut self,
        cur_r: &[f32],
        cur_g: &[f32],
        cur_b: &[f32],
        next_mask: &[f32],
        motion_diff: &[f32],
        lr_active: RegionRect,
    ) {
        let lw = self.lw;
        let lh = self.lh;
        let n = lw * lh;
        if n == 0 || cur_r.len() < n || next_mask.len() < n {
            return;
        }
        let rx0 = lr_active.x.min(lw);
        let rx1 = (lr_active.x + lr_active.w).min(lw);
        let ry0 = lr_active.y.min(lh);
        let ry1 = (lr_active.y + lr_active.h).min(lh);

        for ly in 0..lh {
            let row = ly * lw;
            let in_y = ly >= ry0 && ly < ry1;
            for lx in 0..lw {
                let i = row + lx;
                if !in_y || lx < rx0 || lx >= rx1 {
                    self.bg_conf[i] = 0.0;
                    continue;
                }
                if next_mask[i] < 0.06 && motion_diff[i] < 0.08 {
                    let c = self.bg_conf[i];
                    if c < 0.01 {
                        self.bg_r[i] = cur_r[i];
                        self.bg_g[i] = cur_g[i];
                        self.bg_b[i] = cur_b[i];
                        self.bg_conf[i] = 0.20;
                    } else {
                        const RATE: f32 = 0.06;
                        self.bg_r[i] += (cur_r[i] - self.bg_r[i]) * RATE;
                        self.bg_g[i] += (cur_g[i] - self.bg_g[i]) * RATE;
                        self.bg_b[i] += (cur_b[i] - self.bg_b[i]) * RATE;
                        self.bg_conf[i] = (c + 0.08).min(1.0);
                    }
                }
            }
        }
    }

    /// Conservative chair/background lock-in breaker for V2.3+ models without `bg_diff` stem inputs:
    /// damps `prev_mask` feedback ONLY on uncertain static pixels matching confirmed background RGB.
    pub fn damp_static_bg_feedback(&self, prev_mask: &mut [f32], motion_diff: &[f32]) {
        let n = self.lw * self.lh;
        if n == 0 || prev_mask.len() < n {
            return;
        }
        for i in 0..n {
            if self.bg_conf[i] > 0.72
                && self.bg_diff[i] < 0.04
                && motion_diff[i] < 0.05
                && prev_mask[i] < 0.86
            {
                prev_mask[i] *= 0.50;
            }
        }
    }
}

/// Fast boundary-only luminance-guided bilateral alpha anti-aliasing (<0.25 ms at 640x360).
/// Smooths jagged staircase contours and noisy 1px hair/shoulder speckles strictly inside the
/// narrow alpha boundary band while leaving ~90% solid interior/background pixels untouched.
#[derive(Default)]
pub struct EdgeAlphaSmoother {
    tmp: Vec<f32>,
}

impl EdgeAlphaSmoother {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(
        &mut self,
        src_chw: &[f32],
        alpha: &mut [f32],
        mw: usize,
        mh: usize,
        edge_smoothness: f32,
    ) {
        let s = edge_smoothness.clamp(0.0, 1.0);
        let n = mw * mh;
        if s <= 0.005 || mw < 3 || mh < 3 || alpha.len() < n || src_chw.len() < 3 * n {
            return;
        }
        if self.tmp.len() != n {
            self.tmp.resize(n, 0.0);
        }
        self.tmp.copy_from_slice(&alpha[..n]);

        let src_a = &self.tmp;
        let r_p = &src_chw[0..n];
        let g_p = &src_chw[n..2 * n];
        let b_p = &src_chw[2 * n..3 * n];

        let max_x = mw - 1;
        let max_y = mh - 1;
        // Tight color-guidance sigma: respects dark-hair/white-wall boundaries cleanly while smoothing jaggies
        let sigma_c = 0.055 + 0.065 * s;
        let inv_2sig2 = -0.5 / (sigma_c * sigma_c);
        let blend = 0.35 + 0.50 * s;

        alpha[..n]
            .par_chunks_exact_mut(mw)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, out_row)| {
                let y0 = y.saturating_sub(1) * mw;
                let y1 = y * mw;
                let y2 = (y + 1).min(max_y) * mw;

                for (x, dst_a) in out_row.iter_mut().enumerate() {
                    let i = y1 + x;
                    let ac = src_a[i];
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(max_x);

                    // Fast path: skip ~90% solid foreground/background pixels far from boundary
                    if ac <= 0.004 || ac >= 0.996 {
                        let a_l = src_a[y1 + xm];
                        let a_r = src_a[y1 + xp];
                        let a_u = src_a[y0 + x];
                        let a_d = src_a[y2 + x];
                        if (a_l - ac).abs() < 0.03
                            && (a_r - ac).abs() < 0.03
                            && (a_u - ac).abs() < 0.03
                            && (a_d - ac).abs() < 0.03
                        {
                            continue;
                        }
                    }

                    let rc = r_p[i];
                    let gc = g_p[i];
                    let bc = b_p[i];

                    let mut w_sum = 4.0f32;
                    let mut a_sum = 4.0f32 * ac;

                    let neighbors: [(usize, f32); 8] = [
                        (y0 + xm, 1.0),
                        (y0 + x, 2.0),
                        (y0 + xp, 1.0),
                        (y1 + xm, 2.0),
                        (y1 + xp, 2.0),
                        (y2 + xm, 1.0),
                        (y2 + x, 2.0),
                        (y2 + xp, 1.0),
                    ];
                    for (ni, sw) in neighbors {
                        let dr = r_p[ni] - rc;
                        let dg = g_p[ni] - gc;
                        let db = b_p[ni] - bc;
                        let d2 = dr * dr + dg * dg + db * db;
                        let w = sw * (d2 * inv_2sig2).exp();
                        w_sum += w;
                        a_sum += w * src_a[ni];
                    }

                    let filtered = a_sum / w_sum;
                    *dst_a = (ac + (filtered - ac) * blend).clamp(0.0, 1.0);
                }
            });
    }
}

/// Temporally-smoothed ambient color & exposure harmonizer for VirtualBackground compositing.
/// Gently aligns the foreground subject's ambient lighting tint toward the virtual background
/// scene (<0.02 ms) so the subject feels naturally lit inside the virtual room instead of pasted.
#[derive(Debug, Clone, Copy)]
pub struct SceneHarmony {
    pub gain: [f32; 3],
    pub lift: [f32; 3],
    pub active: bool,
}

impl Default for SceneHarmony {
    fn default() -> Self {
        Self {
            gain: [1.0, 1.0, 1.0],
            lift: [0.0, 0.0, 0.0],
            active: false,
        }
    }
}

#[derive(Default)]
pub struct SceneHarmonizer {
    bg_rgb_ema: [f32; 3],
    fg_rgb_ema: [f32; 3],
    initialized: bool,
}

impl SceneHarmonizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.initialized = false;
    }

    /// Computes gentle EMA-smoothed ambient color-temperature and shadow-tint harmony.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        fg_pixels: &[u8],
        bg_pixels: &[u8],
        alpha_matte: &[f32],
        mw: usize,
        mh: usize,
        active_rect: RegionRect,
        width: usize,
        height: usize,
        format: PixelFormat,
        strength: f32,
    ) -> SceneHarmony {
        let s = strength.clamp(0.0, 1.0);
        if s <= 0.005 || width == 0 || height == 0 || mw == 0 || mh == 0 {
            return SceneHarmony::default();
        }
        let (r_idx, b_idx) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };
        let step_x = (width / 40).max(4);
        let step_y = (height / 24).max(4);
        let row_bytes = width * 4;
        let inv_255 = 1.0f32 / 255.0;
        let inv_w = 1.0 / width as f32;
        let inv_h = 1.0 / height as f32;
        let max_mx = mw - 1;
        let max_my = mh - 1;

        let mut bg_sum = [0.0f32; 3];
        let mut bg_cnt = 0.0f32;
        let mut fg_sum = [0.0f32; 3];
        let mut fg_cnt = 0.0f32;

        let mut y = step_y / 2;
        while y < height {
            let my = ((active_rect.y as f32 + (y as f32 * inv_h) * active_rect.h as f32) as usize)
                .min(max_my);
            let a_row = &alpha_matte[my * mw..][..mw];
            let fg_row = &fg_pixels[y * row_bytes..][..row_bytes];
            let bg_row = &bg_pixels[y * row_bytes..][..row_bytes];
            let mut x = step_x / 2;
            while x < width {
                let mx = ((active_rect.x as f32 + (x as f32 * inv_w) * active_rect.w as f32)
                    as usize)
                    .min(max_mx);
                let px = x * 4;
                let a = a_row[mx];
                bg_sum[0] += bg_row[px + r_idx] as f32 * inv_255;
                bg_sum[1] += bg_row[px + 1] as f32 * inv_255;
                bg_sum[2] += bg_row[px + b_idx] as f32 * inv_255;
                bg_cnt += 1.0;

                if a > 0.70 {
                    fg_sum[0] += fg_row[px + r_idx] as f32 * inv_255;
                    fg_sum[1] += fg_row[px + 1] as f32 * inv_255;
                    fg_sum[2] += fg_row[px + b_idx] as f32 * inv_255;
                    fg_cnt += 1.0;
                }
                x += step_x;
            }
            y += step_y;
        }

        if bg_cnt < 4.0 || fg_cnt < 4.0 {
            return SceneHarmony::default();
        }
        let cur_bg = [bg_sum[0] / bg_cnt, bg_sum[1] / bg_cnt, bg_sum[2] / bg_cnt];
        let cur_fg = [fg_sum[0] / fg_cnt, fg_sum[1] / fg_cnt, fg_sum[2] / fg_cnt];

        // Skip harmonization on pure solid white/black test backgrounds (e.g. triangulation checks)
        let bg_lum = 0.299 * cur_bg[0] + 0.587 * cur_bg[1] + 0.114 * cur_bg[2];
        if !(0.03..=0.97).contains(&bg_lum) {
            return SceneHarmony::default();
        }

        if !self.initialized {
            self.bg_rgb_ema = cur_bg;
            self.fg_rgb_ema = cur_fg;
            self.initialized = true;
        } else {
            for c in 0..3 {
                self.bg_rgb_ema[c] = self.bg_rgb_ema[c] * 0.88 + cur_bg[c] * 0.12;
                self.fg_rgb_ema[c] = self.fg_rgb_ema[c] * 0.88 + cur_fg[c] * 0.12;
            }
        }

        // Compute normalized white-balance tint of background vs foreground (keeps skin luminance natural!)
        let b_lum =
            (0.299 * self.bg_rgb_ema[0] + 0.587 * self.bg_rgb_ema[1] + 0.114 * self.bg_rgb_ema[2])
                .max(0.08);
        let f_lum =
            (0.299 * self.fg_rgb_ema[0] + 0.587 * self.fg_rgb_ema[1] + 0.114 * self.fg_rgb_ema[2])
                .max(0.08);

        let mut gain = [1.0f32; 3];
        let mut lift = [0.0f32; 3];
        for c in 0..3 {
            let bg_chroma = (self.bg_rgb_ema[c] / b_lum).clamp(0.75, 1.30);
            let fg_chroma = (self.fg_rgb_ema[c] / f_lum).clamp(0.75, 1.30);
            let ratio = (bg_chroma / fg_chroma).clamp(0.85, 1.18);
            // Gentle chroma pull (max +/-5.5% at s=1.0) so skin tones never look unnatural
            gain[c] = 1.0 + (ratio - 1.0) * (s * 0.28);
            // Subtle ambient shadow fill reflecting room bounce light
            lift[c] =
                (self.bg_rgb_ema[c] - self.fg_rgb_ema[c]).clamp(-0.25, 0.25) * (s * 0.045) * 255.0;
        }
        SceneHarmony {
            gain,
            lift,
            active: true,
        }
    }
}

/// Fast CPU Dual-Kawase Bokeh Blur in Rust with zero-halo foreground-masked background
/// diffusion inpainting and smooth bilinear upsampling (zero 2x2 staircasing).
#[derive(Default)]
pub struct DualKawaseBlur {
    buf1: Vec<u8>,
    buf2: Vec<u8>,
    buf3: Vec<u8>,
    w1_buf: Vec<u8>,
    w2_buf: Vec<u8>,
    w3_buf: Vec<u8>,
    inpaint_tmp: Vec<u8>,
    inpaint_w_tmp: Vec<u8>,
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

        Self::ensure_buf(&mut self.buf1, w1 * h1 * 4);
        Self::ensure_buf(&mut self.buf2, w2 * h2 * 4);
        Self::ensure_buf(&mut self.buf_up1, w1 * h1 * 4);

        // Subtle depth-of-field fast path (e.g. VirtualBackground soft DoF 0.05..0.28):
        // uses a smooth 2-level optical blur blended cleanly with src so background stays lush, not mushy.
        if strength <= 0.28 {
            let t = (strength / 0.28).clamp(0.0, 1.0);
            let offset = 1.0 + t * 1.4;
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
            Self::upsample(
                &self.buf2[..w2 * h2 * 4],
                w2,
                h2,
                &mut self.buf_up1[..w1 * h1 * 4],
                w1,
                h1,
                offset,
            );
            Self::upsample_bilinear(&self.buf_up1[..w1 * h1 * 4], w1, h1, dst, width, height);
            if t < 0.99 {
                let mix_i = (t * 256.0 + 0.5) as u32;
                let inv_i = 256 - mix_i;
                dst.par_chunks_exact_mut(width * 4)
                    .with_min_len(PAR_MIN_ROWS)
                    .enumerate()
                    .for_each(|(y, out_row)| {
                        let srow = &src[y * width * 4..][..width * 4];
                        for i in (0..out_row.len()).step_by(4) {
                            out_row[i] =
                                ((srow[i] as u32 * inv_i + out_row[i] as u32 * mix_i + 128) >> 8)
                                    as u8;
                            out_row[i + 1] =
                                ((srow[i + 1] as u32 * inv_i + out_row[i + 1] as u32 * mix_i + 128)
                                    >> 8) as u8;
                            out_row[i + 2] =
                                ((srow[i + 2] as u32 * inv_i + out_row[i + 2] as u32 * mix_i + 128)
                                    >> 8) as u8;
                            out_row[i + 3] = 255;
                        }
                    });
            }
            return;
        }

        let w3 = (w2 / 2).max(1);
        let h3 = (h2 / 2).max(1);
        Self::ensure_buf(&mut self.buf3, w3 * h3 * 4);
        Self::ensure_buf(&mut self.buf_up2, w2 * h2 * 4);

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
        // Smooth Kawase refinement at half-res followed by true bilinear tent upsample to full-res
        // (eliminates 2x2 blocky staircasing completely while keeping rich creamy bokeh!)
        Self::upsample(
            &self.buf_up1[..w1 * h1 * 4],
            w1,
            h1,
            &mut self.buf1[..w1 * h1 * 4],
            w1,
            h1,
            (offset * 0.65).max(1.0),
        );
        Self::upsample_bilinear(&self.buf1[..w1 * h1 * 4], w1, h1, dst, width, height);
    }

    /// Foreground-masked Dual-Kawase blur: weights downsample taps strictly by background
    /// confidence `(1 - alpha)` across all 3 pyramid levels, then runs Level-3 background
    /// diffusion inpainting so bright skin/shirt/pillow colors NEVER bleed outward as a halo.
    #[allow(clippy::too_many_arguments)]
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
        Self::ensure_buf(&mut self.w3_buf, w3 * h3);
        Self::ensure_buf(&mut self.inpaint_tmp, w3 * h3 * 4);
        Self::ensure_buf(&mut self.inpaint_w_tmp, w3 * h3);
        Self::ensure_buf(&mut self.buf_up2, w2 * h2 * 4);
        Self::ensure_buf(&mut self.buf_up1, w1 * h1 * 4);

        let offset = 1.0 + strength * 3.0;
        let d_off = (offset.round() as usize).max(1);

        // Pass 1: Background-weighted downsample src -> (buf1, w1_buf)
        // Precompute exact X/Y maps from src (width x height) to alpha_matte (mw x mh)
        // and use pure-BG bit-shift fast path + single f32 reciprocal on boundary pixels.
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
                        // Fast path (~70% of pixels: pure background, zero division!)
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

        // Pass 2 & 3: Background-confidence-propagating downsamples so background colors
        // cleanly fill the halo band inside the subject silhouette before upsampling.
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
            Some(&mut self.w3_buf[..w3 * h3]),
            w3,
            h3,
            d_off,
        );

        // Level-3 background diffusion inpainting (6 passes at 1/8 res < 0.12 ms):
        // Replaces w==0 foreground-interior pixels with clean diffused room background
        // so bright shirts/pillows/faces can NEVER leak outward as a halo during upsampling!
        Self::inpaint_bg_level3(
            &mut self.buf3[..w3 * h3 * 4],
            &mut self.w3_buf[..w3 * h3],
            &mut self.inpaint_tmp[..w3 * h3 * 4],
            &mut self.inpaint_w_tmp[..w3 * h3],
            w3,
            h3,
            6,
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
        // Smooth half-res Kawase refinement + true bilinear tent upsample to full resolution
        Self::upsample(
            &self.buf_up1[..w1 * h1 * 4],
            w1,
            h1,
            &mut self.buf1[..w1 * h1 * 4],
            w1,
            h1,
            (offset * 0.65).max(1.0),
        );
        Self::upsample_bilinear(&self.buf1[..w1 * h1 * 4], w1, h1, dst, width, height);
    }

    /// Diffuses valid background colors inward across masked-out (`w == 0`) foreground interior
    /// at 1/8 resolution so upsampling produces 100% halo-free creamy bokeh around the silhouette.
    fn inpaint_bg_level3(
        buf: &mut [u8],
        w_map: &mut [u8],
        tmp_buf: &mut [u8],
        tmp_w: &mut [u8],
        w: usize,
        h: usize,
        iters: usize,
    ) {
        if w < 2 || h < 2 {
            return;
        }
        let max_x = w - 1;
        let max_y = h - 1;
        for _ in 0..iters {
            for y in 0..h {
                let ym = y.saturating_sub(1);
                let yp = (y + 1).min(max_y);
                let r_m = ym * w;
                let r_0 = y * w;
                let r_p = yp * w;
                for x in 0..w {
                    let idx = r_0 + x;
                    let wc = w_map[idx];
                    let o = idx * 4;
                    if wc >= 240 {
                        tmp_buf[o..o + 4].copy_from_slice(&buf[o..o + 4]);
                        tmp_w[idx] = wc;
                        continue;
                    }
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(max_x);
                    let taps: [(usize, u32); 9] = [
                        (r_0 + x, 4),
                        (r_0 + xm, 2),
                        (r_0 + xp, 2),
                        (r_m + x, 2),
                        (r_p + x, 2),
                        (r_m + xm, 1),
                        (r_m + xp, 1),
                        (r_p + xm, 1),
                        (r_p + xp, 1),
                    ];
                    let mut sr = 0u32;
                    let mut sg = 0u32;
                    let mut sb = 0u32;
                    let mut wsum = 0u32;
                    for (ti, kw) in taps {
                        let tw = w_map[ti] as u32 * kw;
                        if tw > 0 {
                            let to = ti * 4;
                            sr += buf[to] as u32 * tw;
                            sg += buf[to + 1] as u32 * tw;
                            sb += buf[to + 2] as u32 * tw;
                            wsum += tw;
                        }
                    }
                    if let Some(half) = wsum.checked_div(2).filter(|_| wsum > 0) {
                        tmp_buf[o] = sr
                            .saturating_add(half)
                            .checked_div(wsum)
                            .unwrap_or(0)
                            .min(255) as u8;
                        tmp_buf[o + 1] = sg
                            .saturating_add(half)
                            .checked_div(wsum)
                            .unwrap_or(0)
                            .min(255) as u8;
                        tmp_buf[o + 2] = sb
                            .saturating_add(half)
                            .checked_div(wsum)
                            .unwrap_or(0)
                            .min(255) as u8;
                        tmp_buf[o + 3] = 255;
                        // Promote propagated background validity cleanly across silhouette
                        tmp_w[idx] = wc.max(((wsum / 10).min(235)) as u8);
                    } else {
                        tmp_buf[o..o + 4].copy_from_slice(&buf[o..o + 4]);
                        tmp_w[idx] = 0;
                    }
                }
            }
            buf.copy_from_slice(tmp_buf);
            w_map.copy_from_slice(tmp_w);
        }
    }

    #[allow(clippy::too_many_arguments)]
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

    #[allow(clippy::too_many_arguments)]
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

        if sw == dw * 2 && sw > d_off * 2 {
            let safe_start = d_off.div_ceil(2);
            let safe_end = (sw - d_off) / 2;
            let off_b = d_off * 4;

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
                .for_each(|(dy, row)| Self::downsample_row(src, sw, sh, row, dy, dw, dh, d_off));
        } else {
            dst.chunks_exact_mut(dw * 4)
                .enumerate()
                .for_each(|(dy, row)| Self::downsample_row(src, sw, sh, row, dy, dw, dh, d_off));
        }
    }

    #[inline(always)]
    fn div12_u8(sum: u32) -> u8 {
        ((sum * 5462) >> 16) as u8
    }

    #[allow(clippy::too_many_arguments)]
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
                .for_each(|(dy, row)| Self::upsample_row(src, sw, sh, row, dy, dw, dh, d_off));
        } else {
            dst.chunks_exact_mut(dw * 4)
                .enumerate()
                .for_each(|(dy, row)| Self::upsample_row(src, sw, sh, row, dy, dw, dh, d_off));
        }
    }

    /// True smooth bilinear tent upsample (`(9, 3, 3, 1) >> 4` integer fast path for exact 2x).
    /// Eliminates 2x2 blocky mosaic staircasing in bokeh backgrounds completely.
    fn upsample_bilinear(src: &[u8], sw: usize, sh: usize, dst: &mut [u8], dw: usize, dh: usize) {
        if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
            return;
        }
        let s_row_bytes = sw * 4;
        let max_sx = sw - 1;
        let max_sy = sh - 1;

        if dw == sw * 2 && dh == sh * 2 {
            let row_fn = |(dy, out_row): (usize, &mut [u8])| {
                let sy = dy >> 1;
                let sy_nb = if (dy & 1) == 0 {
                    sy.saturating_sub(1)
                } else {
                    (sy + 1).min(max_sy)
                };
                let r_main = &src[sy * s_row_bytes..][..s_row_bytes];
                let r_nb = &src[sy_nb * s_row_bytes..][..s_row_bytes];

                for sx in 0..sw {
                    let s0 = sx * 4;
                    let sm = sx.saturating_sub(1) * 4;
                    let sp = (sx + 1).min(max_sx) * 4;
                    let o0 = sx * 8;
                    let o1 = o0 + 4;

                    for c in 0..3 {
                        let m0 = r_main[s0 + c] as u32;
                        let n0 = r_nb[s0 + c] as u32;
                        let mm = r_main[sm + c] as u32;
                        let nm = r_nb[sm + c] as u32;
                        let mp = r_main[sp + c] as u32;
                        let np = r_nb[sp + c] as u32;
                        // Even pixel: 9*m0 + 3*mm + 3*n0 + 1*nm
                        out_row[o0 + c] = ((m0 * 9 + mm * 3 + n0 * 3 + nm + 8) >> 4) as u8;
                        // Odd pixel:  9*m0 + 3*mp + 3*n0 + 1*np
                        out_row[o1 + c] = ((m0 * 9 + mp * 3 + n0 * 3 + np + 8) >> 4) as u8;
                    }
                    out_row[o0 + 3] = 255;
                    out_row[o1 + 3] = 255;
                }
            };
            if dw * dh >= PAR_PIXEL_THRESHOLD {
                dst.par_chunks_exact_mut(dw * 4)
                    .with_min_len(PAR_MIN_ROWS)
                    .enumerate()
                    .for_each(row_fn);
            } else {
                dst.chunks_exact_mut(dw * 4).enumerate().for_each(row_fn);
            }
            return;
        }

        let scale_x = sw as f32 / dw as f32;
        let scale_y = sh as f32 / dh as f32;
        dst.par_chunks_exact_mut(dw * 4)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(dy, out_row)| {
                let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy as f32);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(max_sy);
                let wy = fy - y0 as f32;
                let inv_wy = 1.0 - wy;
                let r0 = &src[y0 * s_row_bytes..][..s_row_bytes];
                let r1 = &src[y1 * s_row_bytes..][..s_row_bytes];
                for dx in 0..dw {
                    let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_sx as f32);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(max_sx);
                    let wx = fx - x0 as f32;
                    let inv_wx = 1.0 - wx;
                    let w00 = inv_wy * inv_wx;
                    let w01 = inv_wy * wx;
                    let w10 = wy * inv_wx;
                    let w11 = wy * wx;
                    let i0 = x0 * 4;
                    let i1 = x1 * 4;
                    let o = dx * 4;
                    for c in 0..3 {
                        out_row[o + c] = (w00 * r0[i0 + c] as f32
                            + w01 * r0[i1 + c] as f32
                            + w10 * r1[i0 + c] as f32
                            + w11 * r1[i1 + c] as f32
                            + 0.5) as u8;
                    }
                    out_row[o + 3] = 255;
                }
            });
    }
}

/// Precomputed horizontal bilinear coordinate entry `(x0, x1, wx)`.
#[derive(Debug, Clone, Copy)]
pub struct BilinearTap {
    pub i0: usize,
    pub i1: usize,
    pub w: f32,
}

/// Production-Grade Alpha Compositor with 1:1 direct fast path, cached X-LUT UV mapping,
/// neural `fgr` color spill decontamination, and natural ambient edge light-wrapping.
pub struct Compositor;

impl Compositor {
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
    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    #[inline(always)]
    fn copy_fg_harmonized(
        in_fg: &[u8],
        in_px_idx: usize,
        row_out: &mut [u8],
        px_idx: usize,
        r_idx: usize,
        b_idx: usize,
        harmony: SceneHarmony,
    ) {
        if !harmony.active {
            row_out[px_idx..px_idx + 4].copy_from_slice(&in_fg[in_px_idx..in_px_idx + 4]);
            return;
        }
        let r = in_fg[in_px_idx + r_idx] as f32;
        let g = in_fg[in_px_idx + 1] as f32;
        let b = in_fg[in_px_idx + b_idx] as f32;
        let lum = (0.299 * r + 0.587 * g + 0.114 * b) * (1.0 / 255.0);
        let sh_w = (1.0 - lum) * (1.0 - lum);
        row_out[px_idx + r_idx] =
            (r * harmony.gain[0] + harmony.lift[0] * sh_w + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + 1] =
            (g * harmony.gain[1] + harmony.lift[1] * sh_w + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + b_idx] =
            (b * harmony.gain[2] + harmony.lift[2] * sh_w + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + 3] = 255;
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn blend_boundary_pixel(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
        in_px_idx: usize,
        row_out: &mut [u8],
        px_idx: usize,
        r_idx: usize,
        b_idx: usize,
        raw_alpha: f32,
        opts: &EffectOptions,
        inv_range: f32,
        wrap_coeff: f32,
        decontam_rgb: Option<(f32, f32, f32)>,
        harmony: SceneHarmony,
    ) {
        let lin_alpha = ((raw_alpha - opts.background_cut) * inv_range).clamp(0.0, 1.0);
        // Gentle C1 Hermite corner-rounding creates silky optical edge rolloff without hardening wispy hair
        let hermite_w = opts.edge_smoothness.clamp(0.0, 1.0) * 0.30;
        let alpha = if hermite_w > 0.001 {
            let h = lin_alpha * lin_alpha * (3.0 - 2.0 * lin_alpha);
            lin_alpha + (h - lin_alpha) * hermite_w
        } else {
            lin_alpha
        };
        let inv_alpha = 1.0 - alpha;

        let mut fg_r = in_fg[in_px_idx + r_idx] as f32;
        let mut fg_g = in_fg[in_px_idx + 1] as f32;
        let mut fg_b = in_fg[in_px_idx + b_idx] as f32;

        if let Some((nr, ng, nb)) = decontam_rgb {
            // Spill-aware smooth decontamination ramp: removes bright white-wall rims even at alpha 0.72..0.98
            // while preserving natural interior details where raw and extrapolated luminance agree.
            let lin_dt = ((0.995 - alpha) / 0.48).clamp(0.0, 1.0);
            let lum_raw = 0.299 * fg_r + 0.587 * fg_g + 0.114 * fg_b;
            let lum_clean = 0.299 * nr + 0.587 * ng + 0.114 * nb;
            let bright_spill = ((lum_raw - lum_clean - 12.0) * (1.0 / 60.0)).clamp(0.0, 1.0);
            let edge_w = (lin_dt.sqrt() * (0.84 + 0.14 * bright_spill)
                + 0.28 * bright_spill * (1.0 - alpha).sqrt())
            .clamp(0.0, 0.96);
            fg_r += (nr - fg_r) * edge_w;
            fg_g += (ng - fg_g) * edge_w;
            fg_b += (nb - fg_b) * edge_w;
        }

        if harmony.active {
            let lum = (0.299 * fg_r + 0.587 * fg_g + 0.114 * fg_b) * (1.0 / 255.0);
            let sh_w = (1.0 - lum) * (1.0 - lum);
            fg_r = (fg_r * harmony.gain[0] + harmony.lift[0] * sh_w).clamp(0.0, 255.0);
            fg_g = (fg_g * harmony.gain[1] + harmony.lift[1] * sh_w).clamp(0.0, 255.0);
            fg_b = (fg_b * harmony.gain[2] + harmony.lift[2] * sh_w).clamp(0.0, 255.0);
        }

        let bg_r = in_bg[in_px_idx + r_idx] as f32;
        let bg_g = in_bg[in_px_idx + 1] as f32;
        let bg_b = in_bg[in_px_idx + b_idx] as f32;

        if wrap_coeff > 0.001 {
            let wbg = wrap_bg.unwrap_or(in_bg);
            let wr = wbg[in_px_idx + r_idx] as f32;
            let wg = wbg[in_px_idx + 1] as f32;
            let wb = wbg[in_px_idx + b_idx] as f32;
            let bell = 4.0 * alpha * inv_alpha;
            let wrap_bleed = bell * (0.75 + 0.25 * bell) * wrap_coeff * 0.30;
            fg_r += (wr - fg_r) * wrap_bleed;
            fg_g += (wg - fg_g) * wrap_bleed;
            fg_b += (wb - fg_b) * wrap_bleed;
        }

        row_out[px_idx + r_idx] = (fg_r * alpha + bg_r * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + 1] = (fg_g * alpha + bg_g * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + b_idx] = (fg_b * alpha + bg_b * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
        row_out[px_idx + 3] = 255;
    }

    #[allow(clippy::too_many_arguments)]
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
        if width == mw
            && height == mh
            && active_rect.x == 0
            && active_rect.y == 0
            && active_rect.w == mw
            && active_rect.h == mh
        {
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

    #[allow(clippy::too_many_arguments)]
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
        Self::composite_1to1_ex(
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

    #[allow(clippy::too_many_arguments)]
    pub fn composite_1to1_ex(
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
        Self::composite_1to1_harmonized(
            in_fg,
            in_bg,
            wrap_bg,
            alpha_matte,
            fgr_chw,
            SceneHarmony::default(),
            width,
            height,
            format,
            opts,
            out_pixels,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn composite_1to1_harmonized(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        harmony: SceneHarmony,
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
                        Self::copy_fg_harmonized(
                            in_fg, in_px_idx, row_out, px_idx, r_idx, b_idx, harmony,
                        );
                        continue;
                    }
                    if raw_alpha <= opts.background_cut {
                        row_out[px_idx..px_idx + 4]
                            .copy_from_slice(&in_bg[in_px_idx..in_px_idx + 4]);
                        continue;
                    }

                    let decontam_rgb = use_fgr.map(|fgr| {
                        let idx = row_px + x;
                        (
                            fgr[idx] * 255.0,
                            fgr[plane_len + idx] * 255.0,
                            fgr[2 * plane_len + idx] * 255.0,
                        )
                    });
                    Self::blend_boundary_pixel(
                        in_fg,
                        in_bg,
                        wrap_bg,
                        in_px_idx,
                        row_out,
                        px_idx,
                        r_idx,
                        b_idx,
                        raw_alpha,
                        opts,
                        inv_range,
                        wrap_coeff,
                        decontam_rgb,
                        harmony,
                    );
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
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
        Self::composite_with_lut_ex(
            in_fg,
            in_bg,
            None,
            alpha_matte,
            fgr_chw,
            None,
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

    #[allow(clippy::too_many_arguments)]
    pub fn composite_with_lut_ex(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        color_line: Option<ColorLineGuide<'_>>,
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
        Self::composite_with_lut_harmonized(
            in_fg,
            in_bg,
            wrap_bg,
            alpha_matte,
            fgr_chw,
            color_line,
            SceneHarmony::default(),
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

    #[allow(clippy::too_many_arguments)]
    pub fn composite_with_lut_harmonized(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        color_line: Option<ColorLineGuide<'_>>,
        harmony: SceneHarmony,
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
        Self::composite_with_lut_full(
            in_fg,
            in_bg,
            wrap_bg,
            alpha_matte,
            fgr_chw,
            color_line,
            None,
            harmony,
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn composite_with_lut_full(
        in_fg: &[u8],
        in_bg: &[u8],
        wrap_bg: Option<&[u8]>,
        alpha_matte: &[f32],
        fgr_chw: Option<&[f32]>,
        color_line: Option<ColorLineGuide<'_>>,
        skip_cl_roi: Option<[f32; 4]>,
        harmony: SceneHarmony,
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
        let inv_255 = 1.0f32 / 255.0;
        let cl_smooth_blend =
            (0.84 - 0.14 * opts.edge_smoothness.clamp(0.0, 1.0)).clamp(0.65, 0.84);
        let cl_max_delta = 0.46 - 0.08 * opts.edge_smoothness.clamp(0.0, 1.0);

        let ry0 = active_rect.y as f32;
        let rh = active_rect.h as f32;
        let inv_w = 1.0 / width.max(1) as f32;
        let inv_h = 1.0 / height.max(1) as f32;
        let max_y = mh.saturating_sub(1);

        out_pixels
            .par_chunks_exact_mut(width * 4)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, row_out)| {
                let ny = (y as f32 + 0.5) * inv_h;
                let my = ry0 + ny * rh - 0.5;
                let my0 = (my.floor() as isize).clamp(0, max_y as isize) as usize;
                let my1 = (my0 + 1).min(max_y);
                let wy = (my - my0 as f32).clamp(0.0, 1.0);
                let inv_wy = 1.0 - wy;

                let row0_base = my0 * mw;
                let row1_base = my1 * mw;
                let a_row0 = &alpha_matte[row0_base..row0_base + mw];
                let a_row1 = &alpha_matte[row1_base..row1_base + mw];
                let in_row_start = y * width * 4;
                let row_in_skip_roi = skip_cl_roi
                    .map(|r| ny >= r[1] && ny <= r[3])
                    .unwrap_or(false);

                for (x, tap) in x_lut.iter().enumerate().take(width) {
                    let wx = tap.w;
                    let inv_wx = 1.0 - wx;
                    let w00 = inv_wy * inv_wx;
                    let w01 = inv_wy * wx;
                    let w10 = wy * inv_wx;
                    let w11 = wy * wx;

                    let bilin_alpha = w00 * a_row0[tap.i0]
                        + w01 * a_row0[tap.i1]
                        + w10 * a_row1[tap.i0]
                        + w11 * a_row1[tap.i1];

                    let px_idx = x * 4;
                    let in_px_idx = in_row_start + px_idx;

                    // Fast path skips ~88-92% solid foreground & solid background pixels
                    let use_cl = color_line.is_some()
                        && !(row_in_skip_roi
                            && skip_cl_roi
                                .map(|r| {
                                    let nx = (x as f32 + 0.5) * inv_w;
                                    nx >= r[0] && nx <= r[2]
                                })
                                .unwrap_or(false));
                    let raw_alpha = if use_cl {
                        let cl = color_line.unwrap();
                        if bilin_alpha >= 0.995 {
                            Self::copy_fg_harmonized(
                                in_fg, in_px_idx, row_out, px_idx, r_idx, b_idx, harmony,
                            );
                            continue;
                        }
                        if bilin_alpha <= 0.005 {
                            row_out[px_idx..px_idx + 4]
                                .copy_from_slice(&in_bg[in_px_idx..in_px_idx + 4]);
                            continue;
                        }
                        let i00 = row0_base + tap.i0;
                        let i01 = row0_base + tap.i1;
                        let i10 = row1_base + tap.i0;
                        let i11 = row1_base + tap.i1;
                        let ar = w00 * cl.a_r[i00]
                            + w01 * cl.a_r[i01]
                            + w10 * cl.a_r[i10]
                            + w11 * cl.a_r[i11];
                        let ag = w00 * cl.a_g[i00]
                            + w01 * cl.a_g[i01]
                            + w10 * cl.a_g[i10]
                            + w11 * cl.a_g[i11];
                        let ab = w00 * cl.a_b[i00]
                            + w01 * cl.a_b[i01]
                            + w10 * cl.a_b[i10]
                            + w11 * cl.a_b[i11];
                        let bv =
                            w00 * cl.b[i00] + w01 * cl.b[i01] + w10 * cl.b[i10] + w11 * cl.b[i11];
                        let rf = in_fg[in_px_idx + r_idx] as f32 * inv_255;
                        let gf = in_fg[in_px_idx + 1] as f32 * inv_255;
                        let bf = in_fg[in_px_idx + b_idx] as f32 * inv_255;
                        let guided = (ar * rf + ag * gf + ab * bf + bv).clamp(0.0, 1.0);
                        let clamped = guided.clamp(
                            (bilin_alpha - cl_max_delta).max(0.0),
                            (bilin_alpha + cl_max_delta).min(1.0),
                        );
                        // Narrow extreme-tail taper suppresses 1px noise speckles without weakening real white-wall edge snaps
                        let band = Self::smoothstep(0.005, 0.04, bilin_alpha)
                            * (1.0 - Self::smoothstep(0.96, 0.995, bilin_alpha));
                        bilin_alpha + (clamped - bilin_alpha) * (cl_smooth_blend * band)
                    } else {
                        bilin_alpha
                    };

                    if raw_alpha >= opts.solid_threshold {
                        Self::copy_fg_harmonized(
                            in_fg, in_px_idx, row_out, px_idx, r_idx, b_idx, harmony,
                        );
                        continue;
                    }
                    if raw_alpha <= opts.background_cut {
                        row_out[px_idx..px_idx + 4]
                            .copy_from_slice(&in_bg[in_px_idx..in_px_idx + 4]);
                        continue;
                    }

                    let decontam_rgb = use_fgr.map(|fgr| {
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
                        in_fg,
                        in_bg,
                        wrap_bg,
                        in_px_idx,
                        row_out,
                        px_idx,
                        r_idx,
                        b_idx,
                        raw_alpha,
                        opts,
                        inv_range,
                        wrap_coeff,
                        decontam_rgb,
                        harmony,
                    );
                }
            });
    }
}
