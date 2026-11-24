use rayon::prelude::*;

/// Input/output 4-byte pixel layout (GPUI on macOS/Windows often uses BGRA natively).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Bgra,
}

/// Active un-padded content rectangle inside the neural model tensor (handles non-16:9 webcams).
#[derive(Debug, Clone, Copy)]
pub struct RegionRect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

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

/// Motion-adaptive temporal EMA filter running at model output resolution (<0.4 ms via rayon).
/// Uses a 7×7 separable max-dilated RGB pixel motion map (NOT neural alpha jumps), so:
///   - Static background objects (e.g., ergonomic chair headrests/bolsters) stay rock-solid
///     even if raw neural alpha flickers.
///   - Fast-moving limbs never leave 1-pixel zero-crossing ghost ribbons where foreground and
///     background RGB momentarily match.
pub struct TemporalAlphaFilter {
    width: usize,
    height: usize,
    prev_rgb: Vec<[f32; 3]>,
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
            prev_rgb: vec![[0.0; 3]; n],
            prev_alpha: vec![0.0; n],
            motion_raw: vec![0.0; n],
            motion_tmp: vec![0.0; n],
            initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.prev_rgb.fill([0.0; 3]);
        self.prev_alpha.fill(0.0);
        self.motion_raw.fill(0.0);
        self.motion_tmp.fill(0.0);
        self.initialized = false;
    }

    /// Filters `raw_alpha` using 7×7 max-dilated planar CHW RGB `[3 * W * H]` pixel motion.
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
            self.prev_rgb
                .par_iter_mut()
                .enumerate()
                .for_each(|(i, rgb)| {
                    *rgb = [r_plane[i], g_plane[i], b_plane[i]];
                });
            self.initialized = true;
            return;
        }

        let stab = stability.clamp(0.0, 0.92);
        let sens = motion_sensitivity.max(1.0);
        // Sensor/H.264 noise floor (~6/255) so static background pixels get full temporal stability
        // while 7x7 dilated motion releases fast motion-blurred hands/arms cleanly with zero ribbons
        const NOISE_FLOOR: f32 = 0.025;
        const DILATE_R: usize = 3;

        // Pass 1: per-pixel max-channel RGB motion + 2-frame RGB EMA reference update
        self.motion_raw
            .par_iter_mut()
            .zip(self.prev_rgb.par_iter_mut())
            .enumerate()
            .for_each(|(i, (m_out, prev_c))| {
                let r = r_plane[i];
                let g = g_plane[i];
                let b = b_plane[i];
                *m_out = (r - prev_c[0])
                    .abs()
                    .max((g - prev_c[1]).abs())
                    .max((b - prev_c[2]).abs());
                prev_c[0] = 0.5 * prev_c[0] + 0.5 * r;
                prev_c[1] = 0.5 * prev_c[1] + 0.5 * g;
                prev_c[2] = 0.5 * prev_c[2] + 0.5 * b;
            });

        // Pass 2: horizontal 1D max dilation (radius 3)
        let motion_raw = &self.motion_raw;
        self.motion_tmp
            .par_chunks_exact_mut(w)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let src_row = &motion_raw[y * w..(y + 1) * w];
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
            });

        // Pass 3: vertical 1D max dilation (radius 3) fused with motion-gated alpha EMA
        let motion_tmp = &self.motion_tmp;
        out_alpha
            .par_chunks_exact_mut(w)
            .zip(self.prev_alpha.par_chunks_exact_mut(w))
            .enumerate()
            .for_each(|(y, (dst_row, prev_row))| {
                let y0 = y.saturating_sub(DILATE_R);
                let y1 = (y + DILATE_R).min(h - 1);
                let raw_row = &raw_alpha[y * w..(y + 1) * w];
                for (x, ((dst_cell, prev_cell), &raw_cell)) in dst_row
                    .iter_mut()
                    .zip(prev_row.iter_mut())
                    .zip(raw_row.iter())
                    .enumerate()
                {
                    let mut m = motion_tmp[y0 * w + x];
                    for yy in (y0 + 1)..=y1 {
                        let v = motion_tmp[yy * w + x];
                        if v > m {
                            m = v;
                        }
                    }
                    let eff_motion = (m - NOISE_FLOOR).max(0.0);
                    let keep_w = stab * (-sens * eff_motion).exp();
                    let smoothed = raw_cell * (1.0 - keep_w) + *prev_cell * keep_w;
                    *dst_cell = smoothed;
                    *prev_cell = smoothed;
                }
            });
    }
}

/// Fast O(N) Separable Box-Filter Guided Filter in Rust for ultra-light `lite` (256x144) models.
#[derive(Default)]
pub struct FastGuidedFilter {
    guide: Vec<f32>,
    ip: Vec<f32>,
    ii: Vec<f32>,
    scratch: Vec<f32>,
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
        dst: &mut [f32],
    ) {
        let win = (2 * r + 1) as f32;
        let inv_win = 1.0 / win;

        // Horizontal pass (parallel over rows)
        tmp.par_chunks_exact_mut(w)
            .enumerate()
            .for_each(|(y, out_row)| {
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
            });

        // Vertical pass
        for x in 0..w {
            let mut sum = tmp[x] * (r as f32 + 1.0);
            for y in 1..=r {
                sum += tmp[y.min(h - 1) * w + x];
            }
            for y in 0..h {
                dst[y * w + x] = sum * inv_win;
                let add_y = (y + r + 1).min(h - 1);
                let sub_y = y.saturating_sub(r);
                sum += tmp[add_y * w + x] - tmp[sub_y * w + x];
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
            &mut self.mean_i,
        );
        Self::box_filter_separable(alpha, w, h, radius, &mut self.scratch, &mut self.mean_p);
        Self::box_filter_separable(&self.ip, w, h, radius, &mut self.scratch, &mut self.mean_ip);
        Self::box_filter_separable(&self.ii, w, h, radius, &mut self.scratch, &mut self.mean_ii);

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
            &mut self.mean_a,
        );
        Self::box_filter_separable(
            &self.b_buf,
            w,
            h,
            radius,
            &mut self.scratch,
            &mut self.mean_b,
        );

        for (i, dst_alpha) in alpha.iter_mut().enumerate().take(n) {
            *dst_alpha = (self.mean_a[i] * self.guide[i] + self.mean_b[i]).clamp(0.0, 1.0);
        }
    }
}

/// Fast CPU Dual-Kawase Bokeh Blur in Rust (parallelized via rayon).
/// Channel-order agnostic: operates identically on RGBA8888 and BGRA8888.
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
    fn sample(img: &[u8], w: usize, h: usize, x: isize, y: isize, c: usize) -> u8 {
        let cx = x.clamp(0, w as isize - 1) as usize;
        let cy = y.clamp(0, h as isize - 1) as usize;
        img[(cy * w + cx) * 4 + c]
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
        let d_off = (offset.round() as isize).max(1);
        dst.par_chunks_exact_mut(dw * 4)
            .enumerate()
            .for_each(|(dy, row)| {
                let sy = ((dy * sh) / dh) as isize;
                for dx in 0..dw {
                    let sx = ((dx * sw) / dw) as isize;
                    let dst_idx = dx * 4;
                    for c in 0..3 {
                        let mut sum = Self::sample(src, sw, sh, sx, sy, c) as u32 * 4;
                        sum += Self::sample(src, sw, sh, sx - d_off, sy - d_off, c) as u32;
                        sum += Self::sample(src, sw, sh, sx + d_off, sy - d_off, c) as u32;
                        sum += Self::sample(src, sw, sh, sx - d_off, sy + d_off, c) as u32;
                        sum += Self::sample(src, sw, sh, sx + d_off, sy + d_off, c) as u32;
                        row[dst_idx + c] = (sum >> 3) as u8;
                    }
                    row[dst_idx + 3] = 255;
                }
            });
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
        let d_off = (offset.round() as isize).max(1);
        dst.par_chunks_exact_mut(dw * 4)
            .enumerate()
            .for_each(|(dy, row)| {
                let sy = ((dy * sh) / dh) as isize;
                for dx in 0..dw {
                    let sx = ((dx * sw) / dw) as isize;
                    let dst_idx = dx * 4;
                    for c in 0..3 {
                        let mut sum = 0u32;
                        sum += Self::sample(src, sw, sh, sx - d_off * 2, sy, c) as u32;
                        sum += Self::sample(src, sw, sh, sx - d_off, sy + d_off, c) as u32 * 2;
                        sum += Self::sample(src, sw, sh, sx, sy + d_off * 2, c) as u32;
                        sum += Self::sample(src, sw, sh, sx + d_off, sy + d_off, c) as u32 * 2;
                        sum += Self::sample(src, sw, sh, sx + d_off * 2, sy, c) as u32;
                        sum += Self::sample(src, sw, sh, sx + d_off, sy - d_off, c) as u32 * 2;
                        sum += Self::sample(src, sw, sh, sx, sy - d_off * 2, c) as u32;
                        sum += Self::sample(src, sw, sh, sx - d_off, sy - d_off, c) as u32 * 2;
                        row[dst_idx + c] = (sum / 12) as u8;
                    }
                    row[dst_idx + 3] = 255;
                }
            });
    }
}

/// Production-Grade Alpha Compositor with un-letterbox UV mapping, neural `fgr`
/// color spill decontamination, and natural ambient edge light-wrapping.
pub struct Compositor;

impl Compositor {
    #[inline(always)]
    fn bilinear_sample(plane: &[f32], mw: usize, mh: usize, mx: f32, my: f32) -> f32 {
        let mx0 = (mx.floor() as isize).clamp(0, mw as isize - 1) as usize;
        let my0 = (my.floor() as isize).clamp(0, mh as isize - 1) as usize;
        let mx1 = (mx0 + 1).min(mw - 1);
        let my1 = (my0 + 1).min(mh - 1);
        let wx = (mx - mx0 as f32).clamp(0.0, 1.0);
        let wy = (my - my0 as f32).clamp(0.0, 1.0);

        let v00 = plane[my0 * mw + mx0];
        let v01 = plane[my0 * mw + mx1];
        let v10 = plane[my1 * mw + mx0];
        let v11 = plane[my1 * mw + mx1];

        (1.0 - wy) * ((1.0 - wx) * v00 + wx * v01) + wy * ((1.0 - wx) * v10 + wx * v11)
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
        let inv_range = 1.0 / (opts.solid_threshold - opts.background_cut).max(0.01);
        let wrap_coeff = opts.light_wrap.clamp(0.0, 0.5);
        let plane_len = mw * mh;

        let (r_idx, b_idx) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };

        let rx0 = active_rect.x as f32;
        let ry0 = active_rect.y as f32;
        let rw = active_rect.w as f32;
        let rh = active_rect.h as f32;
        let inv_w = 1.0 / width.max(1) as f32;
        let inv_h = 1.0 / height.max(1) as f32;

        out_pixels
            .par_chunks_exact_mut(width * 4)
            .enumerate()
            .for_each(|(y, row_out)| {
                let my = ry0 + ((y as f32 + 0.5) * inv_h) * rh - 0.5;
                let in_row_start = y * width * 4;

                for x in 0..width {
                    let mx = rx0 + ((x as f32 + 0.5) * inv_w) * rw - 0.5;
                    let raw_alpha = Self::bilinear_sample(alpha_matte, mw, mh, mx, my);

                    let px_idx = x * 4;
                    let in_px_idx = in_row_start + px_idx;

                    // 1. Fast paths for solid interior / pure background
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

                    // 2. Smooth boundary mapping preserving sub-pixel hair strands
                    let alpha = ((raw_alpha - opts.background_cut) * inv_range).clamp(0.0, 1.0);
                    let inv_alpha = 1.0 - alpha;

                    let mut fg_r = in_fg[in_px_idx + r_idx] as f32;
                    let mut fg_g = in_fg[in_px_idx + 1] as f32;
                    let mut fg_b = in_fg[in_px_idx + b_idx] as f32;

                    // 3. Neural Foreground Color Decontamination (removes room wall halos of ANY color!)
                    if opts.enable_decontam
                        && let Some(fgr) = fgr_chw
                    {
                        // Blend neural decontaminated RGB strongest near semi-transparent hair edges
                        let edge_w = (4.0 * alpha * inv_alpha).clamp(0.0, 1.0) * 0.85;
                        let nr = Self::bilinear_sample(&fgr[0..plane_len], mw, mh, mx, my) * 255.0;
                        let ng =
                            Self::bilinear_sample(&fgr[plane_len..2 * plane_len], mw, mh, mx, my)
                                * 255.0;
                        let nb = Self::bilinear_sample(
                            &fgr[2 * plane_len..3 * plane_len],
                            mw,
                            mh,
                            mx,
                            my,
                        ) * 255.0;
                        fg_r = fg_r * (1.0 - edge_w) + nr * edge_w;
                        fg_g = fg_g * (1.0 - edge_w) + ng * edge_w;
                        fg_b = fg_b * (1.0 - edge_w) + nb * edge_w;
                    }

                    let bg_r = in_bg[in_px_idx + r_idx] as f32;
                    let bg_g = in_bg[in_px_idx + 1] as f32;
                    let bg_b = in_bg[in_px_idx + b_idx] as f32;

                    // 4. Ambient Edge Light-Wrapping
                    if wrap_coeff > 0.001 {
                        let edge_factor = 4.0 * alpha * inv_alpha;
                        let wrap_bleed = edge_factor * wrap_coeff * 0.4;
                        fg_r = fg_r * (1.0 - wrap_bleed) + bg_r * wrap_bleed;
                        fg_g = fg_g * (1.0 - wrap_bleed) + bg_g * wrap_bleed;
                        fg_b = fg_b * (1.0 - wrap_bleed) + bg_b * wrap_bleed;
                    }

                    // 5. Alpha Composite
                    row_out[px_idx + r_idx] =
                        (fg_r * alpha + bg_r * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
                    row_out[px_idx + 1] =
                        (fg_g * alpha + bg_g * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
                    row_out[px_idx + b_idx] =
                        (fg_b * alpha + bg_b * inv_alpha + 0.5).clamp(0.0, 255.0) as u8;
                    row_out[px_idx + 3] = 255;
                }
            });
    }
}
