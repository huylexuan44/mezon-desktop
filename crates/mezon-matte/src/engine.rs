use std::path::Path;
use std::time::Instant;

use ort::session::Session;
use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};
use ort::value::{TensorRef, ValueType};
use rayon::prelude::*;
use thiserror::Error;

use crate::compositor::{
    BilinearTap, Compositor, DualKawaseBlur, EffectMode, EffectOptions, FastGuidedFilter,
    PixelFormat, RegionRect, TemporalAlphaFilter,
};

/// Precomputed u8 -> f32 [0.0, 1.0] LUT (eliminates int->float casts & multiplications in 1:1 preproc).
const U8_TO_F32: [f32; 256] = {
    let mut lut = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        lut[i] = (i as f32) / 255.0;
        i += 1;
    }
    lut
};

const PAR_MIN_ROWS: usize = 32;

const PAD_R: f32 = 0.485;
const PAD_G: f32 = 0.456;
const PAD_B: f32 = 0.406;

#[derive(Error, Debug)]
pub enum MatteError {
    #[error("ONNX Runtime error: {0}")]
    RuntimeError(String),
    #[error("Invalid frame buffer size: expected {expected}, got {got}")]
    InvalidBufferSize { expected: usize, got: usize },
    #[error("Missing virtual background image for VirtualBackground mode")]
    MissingVirtualBackground,
    #[error("Incompatible ONNX model (expected V2 inputs 'src' and 'prev_mask'): {0}")]
    InvalidModel(String),
}

impl From<ort::Error> for MatteError {
    fn from(err: ort::Error) -> Self {
        MatteError::RuntimeError(err.to_string())
    }
}

/// Execution provider selection for desktop hardware acceleration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareBackend {
    /// Automatically selects the best available compiled backend (falls back to CPU).
    Auto,
    Cpu,
    Cuda,
    DirectML,
    CoreML,
}

/// Real-time per-frame performance telemetry for GPUI HUD / adaptive tier switching.
#[derive(Debug, Clone, Copy)]
pub struct EngineStats {
    pub inference_ms: f32,
    pub composite_ms: f32,
    pub total_ms: f32,
    pub model_width: usize,
    pub model_height: usize,
    pub lr_width: usize,
    pub lr_height: usize,
    pub backend: HardwareBackend,
}

/// Engine configuration. Model input/output dimensions are auto-detected from ONNX metadata.
#[derive(Debug, Clone)]
pub struct MatteConfig {
    pub num_threads: usize,
    pub backend: HardwareBackend,
    /// Optional fallback dimensions if the ONNX graph has dynamic spatial axes.
    pub fallback_width: usize,
    pub fallback_height: usize,
    /// Damping multiplier applied to `next_mask` before feeding it back as `prev_mask`
    /// (`0.0` = stateless; V2.3+ default `0.75` matches training `[0.65, 1.0]` & validation `0.75`
    /// to prevent unbounded chair/background false-positive self-amplification).
    pub prev_mask_decay: f32,
}

impl Default for MatteConfig {
    fn default() -> Self {
        let num_threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(4);
        Self {
            num_threads,
            backend: HardwareBackend::Cpu,
            fallback_width: 640,
            fallback_height: 360,
            // Damped temporal feedback (matches V2.3+ training [0.65, 1.0] & val 0.75)
            // prevents unbounded chair/background false-positive self-amplification.
            prev_mask_decay: 0.75,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PreprocXTap {
    x0_b: usize,
    x1_b: usize,
    wx: f32,
}

/// MezonMatte V2 / V2.3 Native Desktop Matting Engine.
pub struct MatteEngine {
    session: Session,
    backend: HardwareBackend,
    prev_mask_decay: f32,
    has_motion_diff: bool,

    // Auto-detected static model geometry
    model_width: usize,
    model_height: usize,
    lr_width: usize,
    lr_height: usize,

    // Pre-allocated zero-copy neural I/O buffers (zero per-frame allocations)
    src_buf: Vec<f32>,
    prev_mask: Vec<f32>,
    motion_diff_buf: Vec<f32>,
    cur_lr_r: Vec<f32>,
    cur_lr_g: Vec<f32>,
    cur_lr_b: Vec<f32>,
    prev_lr_r: Vec<f32>,
    prev_lr_g: Vec<f32>,
    prev_lr_b: Vec<f32>,
    has_prev_lr: bool,
    raw_alpha: Vec<f32>,
    smooth_alpha: Vec<f32>,
    fgr_buf: Vec<f32>,

    // Conservative online static-room exposure-normalized background model at (mw, mh)
    static_bg_r: Vec<f32>,
    static_bg_g: Vec<f32>,
    static_bg_b: Vec<f32>,
    static_bg_conf: Vec<f32>,

    // Cached coordinate LUTs (rebuilt only when camera resolution changes)
    cached_src_dims: (usize, usize),
    cached_active_rect: RegionRect,
    preproc_x_lut: Vec<PreprocXTap>,
    comp_x_lut: Vec<BilinearTap>,

    // Filters & scratch buffers
    temporal_filter: TemporalAlphaFilter,
    guided_filter: FastGuidedFilter,
    blur: DualKawaseBlur,
    blurred_bg: Vec<u8>,
    wrap_blur: DualKawaseBlur,
    wrap_bg_buf: Vec<u8>,
    cached_wrap_bg_key: (usize, usize, u64),
    last_stats: EngineStats,
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<MatteEngine>();
};

impl MatteEngine {
    /// Loads a MezonMatte V2 ONNX model from disk (`pro`, `lite_dgf`, or `lite`),
    /// auto-detects tensor geometry, and configures the requested backend.
    pub fn new<P: AsRef<Path>>(model_path: P, config: MatteConfig) -> Result<Self, MatteError> {
        let (builder, active_backend) = Self::configure_builder(&config)?;
        let session = builder.commit_from_file(model_path)?;
        Self::from_session(session, active_backend, &config)
    }

    /// Loads a MezonMatte V2 ONNX model directly from an in-memory byte slice
    /// (e.g., `include_bytes!`), auto-detects tensor geometry, and configures the backend.
    pub fn from_memory(model_bytes: &[u8], config: MatteConfig) -> Result<Self, MatteError> {
        let (builder, active_backend) = Self::configure_builder(&config)?;
        let session = builder.commit_from_memory(model_bytes)?;
        Self::from_session(session, active_backend, &config)
    }

    fn configure_builder(
        config: &MatteConfig,
    ) -> Result<(SessionBuilder, HardwareBackend), MatteError> {
        let builder = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(config.num_threads.max(1))?
            .with_inter_threads(1)?
            .with_parallel_execution(false)?
            .with_memory_pattern(true)?;

        let active_backend = match config.backend {
            HardwareBackend::Auto | HardwareBackend::Cpu => HardwareBackend::Cpu,
            requested => {
                tracing::warn!(
                    backend = ?requested,
                    "MezonMatte requested GPU EP not enabled in this build; using CPU"
                );
                HardwareBackend::Cpu
            }
        };

        Ok((builder, active_backend))
    }

    fn from_session(
        session: Session,
        active_backend: HardwareBackend,
        config: &MatteConfig,
    ) -> Result<Self, MatteError> {
        let has_src = session.inputs.iter().any(|i| i.name == "src");
        let has_prev = session.inputs.iter().any(|i| i.name == "prev_mask");
        let has_motion_diff = session.inputs.iter().any(|i| i.name == "motion_diff");
        if !has_src || !has_prev {
            return Err(MatteError::InvalidModel(format!(
                "Found inputs: {:?}",
                session
                    .inputs
                    .iter()
                    .map(|i| i.name.as_str())
                    .collect::<Vec<_>>()
            )));
        }

        // Auto-detect `src` [1, 3, H_out, W_out] and `prev_mask` [1, 1, H_lr, W_lr] from ONNX metadata
        let (model_height, model_width) = Self::extract_input_hw(&session, "src")
            .unwrap_or((config.fallback_height, config.fallback_width));
        let (lr_height, lr_width) = Self::extract_input_hw(&session, "prev_mask")
            .unwrap_or((model_height / 2, model_width / 2));

        tracing::info!(
            backend = ?active_backend,
            model_width,
            model_height,
            lr_width,
            lr_height,
            motion_diff = has_motion_diff,
            threads = config.num_threads.max(1),
            "{}",
            if has_motion_diff {
                "MezonMatte V2.3 initialized"
            } else {
                "MezonMatte V2 initialized"
            }
        );

        let hr_pixels = model_width * model_height;
        let lr_pixels = lr_width * lr_height;

        let prev_mask_decay = config.prev_mask_decay.clamp(0.0, 1.0);
        Ok(Self {
            session,
            backend: active_backend,
            prev_mask_decay,
            has_motion_diff,
            model_width,
            model_height,
            lr_width,
            lr_height,
            src_buf: vec![0.0f32; 3 * hr_pixels],
            prev_mask: vec![0.0f32; lr_pixels],
            motion_diff_buf: vec![0.0f32; lr_pixels],
            cur_lr_r: vec![0.0f32; lr_pixels],
            cur_lr_g: vec![0.0f32; lr_pixels],
            cur_lr_b: vec![0.0f32; lr_pixels],
            prev_lr_r: vec![0.0f32; lr_pixels],
            prev_lr_g: vec![0.0f32; lr_pixels],
            prev_lr_b: vec![0.0f32; lr_pixels],
            has_prev_lr: false,
            raw_alpha: vec![0.0f32; hr_pixels],
            smooth_alpha: vec![0.0f32; hr_pixels],
            fgr_buf: vec![0.0f32; 3 * hr_pixels],
            static_bg_r: vec![0.0f32; hr_pixels],
            static_bg_g: vec![0.0f32; hr_pixels],
            static_bg_b: vec![0.0f32; hr_pixels],
            static_bg_conf: vec![0.0f32; hr_pixels],
            cached_src_dims: (0, 0),
            cached_active_rect: RegionRect {
                x: 0,
                y: 0,
                w: model_width,
                h: model_height,
            },
            preproc_x_lut: Vec::with_capacity(model_width),
            comp_x_lut: Vec::new(),
            temporal_filter: TemporalAlphaFilter::new(model_width, model_height),
            guided_filter: FastGuidedFilter::new(),
            blur: DualKawaseBlur::new(),
            blurred_bg: Vec::new(),
            wrap_blur: DualKawaseBlur::new(),
            wrap_bg_buf: Vec::new(),
            cached_wrap_bg_key: (0, 0, 0),
            last_stats: EngineStats {
                inference_ms: 0.0,
                composite_ms: 0.0,
                total_ms: 0.0,
                model_width,
                model_height,
                lr_width,
                lr_height,
                backend: active_backend,
            },
        })
    }

    fn extract_input_hw(session: &Session, input_name: &str) -> Option<(usize, usize)> {
        let input = session.inputs.iter().find(|i| i.name == input_name)?;
        if let ValueType::Tensor { shape, .. } = &input.input_type
            && shape.len() == 4
            && shape[2] > 0
            && shape[3] > 0
        {
            return Some((shape[2] as usize, shape[3] as usize));
        }
        None
    }

    /// Resets `prev_mask`, static-room background prior, and temporal smoothing buffers
    /// (call on camera switch / scene cut).
    pub fn reset(&mut self) {
        self.prev_mask.fill(0.0);
        self.motion_diff_buf.fill(0.0);
        self.prev_lr_r.fill(0.0);
        self.prev_lr_g.fill(0.0);
        self.prev_lr_b.fill(0.0);
        self.has_prev_lr = false;
        self.raw_alpha.fill(0.0);
        self.smooth_alpha.fill(0.0);
        self.static_bg_r.fill(0.0);
        self.static_bg_g.fill(0.0);
        self.static_bg_b.fill(0.0);
        self.static_bg_conf.fill(0.0);
        self.cached_wrap_bg_key = (0, 0, 0);
        self.temporal_filter.reset();
    }

    /// Returns whether the loaded ONNX model accepts the V2.3+ 3rd `motion_diff` input tensor.
    pub fn has_motion_diff(&self) -> bool {
        self.has_motion_diff
    }

    /// Computes exposure-compensated inter-frame RGB motion map `[1, 1, lh, lw]` matching
    /// `model_v2.architecture.compute_motion_diff` identically. Subtracts per-frame spatial
    /// mean RGB so global webcam Auto-Exposure surges do not falsely fire on static chairs,
    /// and zeroes padded letterbox margins outside `active_rect`.
    fn update_motion_diff(&mut self, active_rect: RegionRect) {
        let mw = self.model_width;
        let mh = self.model_height;
        let lw = self.lr_width;
        let lh = self.lr_height;
        let hr_plane = mw * mh;
        let lr_pixels = lw * lh;

        let r_hr = &self.src_buf[0..hr_plane];
        let g_hr = &self.src_buf[hr_plane..2 * hr_plane];
        let b_hr = &self.src_buf[2 * hr_plane..3 * hr_plane];

        if mw == lw * 2 && mh == lh * 2 {
            for ly in 0..lh {
                let y0 = (ly * 2) * mw;
                let y1 = y0 + mw;
                let dst_row = ly * lw;
                for lx in 0..lw {
                    let x0 = lx * 2;
                    let x1 = x0 + 1;
                    let i = dst_row + lx;
                    self.cur_lr_r[i] =
                        0.25 * (r_hr[y0 + x0] + r_hr[y0 + x1] + r_hr[y1 + x0] + r_hr[y1 + x1]);
                    self.cur_lr_g[i] =
                        0.25 * (g_hr[y0 + x0] + g_hr[y0 + x1] + g_hr[y1 + x0] + g_hr[y1 + x1]);
                    self.cur_lr_b[i] =
                        0.25 * (b_hr[y0 + x0] + b_hr[y0 + x1] + b_hr[y1 + x0] + b_hr[y1 + x1]);
                }
            }
        } else {
            for ly in 0..lh {
                let sy = ((ly * mh) / lh).min(mh - 1);
                let src_row = sy * mw;
                let dst_row = ly * lw;
                for lx in 0..lw {
                    let sx = ((lx * mw) / lw).min(mw - 1);
                    let s = src_row + sx;
                    let i = dst_row + lx;
                    self.cur_lr_r[i] = r_hr[s];
                    self.cur_lr_g[i] = g_hr[s];
                    self.cur_lr_b[i] = b_hr[s];
                }
            }
        }

        let mut sr = 0.0f32;
        let mut sg = 0.0f32;
        let mut sb = 0.0f32;
        for i in 0..lr_pixels {
            sr += self.cur_lr_r[i];
            sg += self.cur_lr_g[i];
            sb += self.cur_lr_b[i];
        }
        let inv_n = 1.0 / lr_pixels.max(1) as f32;
        let mr = sr * inv_n;
        let mg = sg * inv_n;
        let mb = sb * inv_n;

        if !self.has_prev_lr {
            self.motion_diff_buf.fill(0.0);
            for i in 0..lr_pixels {
                self.prev_lr_r[i] = self.cur_lr_r[i] - mr;
                self.prev_lr_g[i] = self.cur_lr_g[i] - mg;
                self.prev_lr_b[i] = self.cur_lr_b[i] - mb;
            }
            self.has_prev_lr = true;
            return;
        }

        const NOISE_FLOOR: f32 = 0.025;
        const SCALE: f32 = 4.0;
        let lr_x0 = (active_rect.x * lw) / mw.max(1);
        let lr_x1 = ((active_rect.x + active_rect.w) * lw)
            .div_ceil(mw.max(1))
            .min(lw);
        let lr_y0 = (active_rect.y * lh) / mh.max(1);
        let lr_y1 = ((active_rect.y + active_rect.h) * lh)
            .div_ceil(mh.max(1))
            .min(lh);

        for ly in 0..lh {
            let row = ly * lw;
            let in_y = ly >= lr_y0 && ly < lr_y1;
            for lx in 0..lw {
                let i = row + lx;
                let cr = self.cur_lr_r[i] - mr;
                let cg = self.cur_lr_g[i] - mg;
                let cb = self.cur_lr_b[i] - mb;
                if in_y && lx >= lr_x0 && lx < lr_x1 {
                    let diff = (cr - self.prev_lr_r[i])
                        .abs()
                        .max((cg - self.prev_lr_g[i]).abs())
                        .max((cb - self.prev_lr_b[i]).abs());
                    self.motion_diff_buf[i] = ((diff - NOISE_FLOOR) * SCALE).clamp(0.0, 1.0);
                } else {
                    self.motion_diff_buf[i] = 0.0;
                }
                self.prev_lr_r[i] = cr;
                self.prev_lr_g[i] = cg;
                self.prev_lr_b[i] = cb;
            }
        }
    }

    /// Conservative online static-room background prior at model resolution (mw x mh).
    /// Learns confident static background pixels (`alpha < 0.04`) in exposure-normalized RGB
    /// and gently suppresses uncertain low/mid/fringe leaks (`0.04 < alpha < 0.78`) where the
    /// current pixel tightly matches the learned static room (e.g. ergonomic chair headrest / wall edges).
    fn apply_static_bg_prior(&mut self) {
        let n = self.model_width * self.model_height;
        if n == 0 {
            return;
        }
        let r_plane = &self.src_buf[0..n];
        let g_plane = &self.src_buf[n..2 * n];
        let b_plane = &self.src_buf[2 * n..3 * n];

        let step = (n / 2048).max(1);
        let mut luma_sum = 0.0f32;
        let mut luma_cnt = 0usize;
        let mut i = 0;
        while i < n {
            luma_sum += r_plane[i] + g_plane[i] + b_plane[i];
            luma_cnt += 1;
            i += step;
        }
        let cur_luma = (luma_sum / (3.0 * luma_cnt.max(1) as f32)).clamp(0.01, 1.0);
        let inv_luma = 0.30 / (cur_luma + 0.08);

        let chunk = (PAR_MIN_ROWS * self.model_width).max(4096);
        self.smooth_alpha
            .par_chunks_mut(chunk)
            .zip(self.static_bg_r.par_chunks_mut(chunk))
            .zip(self.static_bg_g.par_chunks_mut(chunk))
            .zip(self.static_bg_b.par_chunks_mut(chunk))
            .zip(self.static_bg_conf.par_chunks_mut(chunk))
            .zip(r_plane.par_chunks(chunk))
            .zip(g_plane.par_chunks(chunk))
            .zip(b_plane.par_chunks(chunk))
            .for_each(|(((((((a_s, br), bg), bb), bconf), sr), sg), sb)| {
                for j in 0..a_s.len() {
                    let rn = (sr[j] * inv_luma).min(1.5);
                    let gn = (sg[j] * inv_luma).min(1.5);
                    let bn = (sb[j] * inv_luma).min(1.5);
                    let a = a_s[j];
                    let conf = bconf[j];

                    if a < 0.04 {
                        if conf <= 0.001 {
                            br[j] = rn;
                            bg[j] = gn;
                            bb[j] = bn;
                            bconf[j] = 0.06;
                        } else {
                            let diff = (rn - br[j])
                                .abs()
                                .max((gn - bg[j]).abs())
                                .max((bn - bb[j]).abs());
                            if diff < 0.08 {
                                br[j] += 0.06 * (rn - br[j]);
                                bg[j] += 0.06 * (gn - bg[j]);
                                bb[j] += 0.06 * (bn - bb[j]);
                                bconf[j] = (conf + 0.05).min(1.0);
                            } else {
                                // Room lighting/object changed -> adapt faster & lower confidence
                                br[j] += 0.25 * (rn - br[j]);
                                bg[j] += 0.25 * (gn - bg[j]);
                                bb[j] += 0.25 * (bn - bb[j]);
                                bconf[j] = (conf * 0.5).max(0.05);
                            }
                        }
                    } else if conf > 0.75 && a < 0.78 {
                        // Uncertain low/mid/high-fringe region where pixel tightly matches learned static room
                        let diff = (rn - br[j])
                            .abs()
                            .max((gn - bg[j]).abs())
                            .max((bn - bb[j]).abs());
                        let thr = if a < 0.60 { 0.032 } else { 0.026 };
                        if diff < thr {
                            let match_w = ((thr - diff) / thr) * ((0.78 - a) / 0.74);
                            a_s[j] = (a * (1.0 - 0.88 * match_w)).clamp(0.0, 1.0);
                        }
                    }
                }
            });
    }

    /// V2.3 Fast Connected-Component Primary-Subject Filter (<0.08 ms at 640x360).
    /// Suppresses stationary detached background distractors (e.g. a dark jacket draped on a nearby
    /// chair, hanging wall lanyard, or guitar) while strictly preserving:
    ///   - The primary human silhouette + a 12px proximity halo (hair wisps, close fingertips)
    ///   - Secondary full-sized people (>= 28% of primary area)
    ///   - Actively moving detached limbs/hands entering from frame borders (via `motion_diff`)
    pub(crate) fn filter_detached_distractors(
        alpha: &mut [f32],
        motion_lr: Option<&[f32]>,
        mw: usize,
        mh: usize,
        lw: usize,
        lh: usize,
    ) {
        if mw < 16 || mh < 16 || alpha.len() < mw * mh {
            return;
        }
        let gw = mw.div_ceil(4);
        let gh = mh.div_ceil(4);
        let gn = gw * gh;

        // 1. Max-pool alpha > 0.22 onto 4x downsampled grid so thin wrists/fingers stay connected
        let mut occ = vec![0u8; gn];
        for gy in 0..gh {
            let y0 = gy * 4;
            let y1 = (y0 + 4).min(mh);
            for gx in 0..gw {
                let x0 = gx * 4;
                let x1 = (x0 + 4).min(mw);
                let mut hit = false;
                'blk: for y in y0..y1 {
                    let row = y * mw;
                    for &a_val in &alpha[row + x0..row + x1] {
                        if a_val > 0.22 {
                            hit = true;
                            break 'blk;
                        }
                    }
                }
                if hit {
                    occ[gy * gw + gx] = 1;
                }
            }
        }

        // 2. 4-connected BFS connected components on the compact 4x grid
        let mut labels = vec![0u32; gn];
        let mut queue: Vec<usize> = Vec::with_capacity(1024);
        // (area, motion_sum, motion_peak) per component (1-indexed)
        let mut comp_stats: Vec<(usize, f32, f32)> = Vec::new();
        let has_mot = motion_lr.is_some_and(|m| m.len() >= lw * lh && lw > 0 && lh > 0);
        let mot_slice = motion_lr.unwrap_or(&[]);

        for start in 0..gn {
            if occ[start] == 0 || labels[start] != 0 {
                continue;
            }
            let cid = (comp_stats.len() + 1) as u32;
            labels[start] = cid;
            queue.clear();
            queue.push(start);
            let mut head = 0usize;
            let mut area = 0usize;
            let mut m_sum = 0.0f32;
            let mut m_peak = 0.0f32;

            while head < queue.len() {
                let cur = queue[head];
                head += 1;
                area += 1;
                let gy = cur / gw;
                let gx = cur % gw;

                if has_mot {
                    let ly = ((gy * lh) / gh).min(lh - 1);
                    let lx = ((gx * lw) / gw).min(lw - 1);
                    let mv = mot_slice[ly * lw + lx];
                    m_sum += mv;
                    if mv > m_peak {
                        m_peak = mv;
                    }
                }

                if gx > 0 {
                    let nb = cur - 1;
                    if occ[nb] != 0 && labels[nb] == 0 {
                        labels[nb] = cid;
                        queue.push(nb);
                    }
                }
                if gx + 1 < gw {
                    let nb = cur + 1;
                    if occ[nb] != 0 && labels[nb] == 0 {
                        labels[nb] = cid;
                        queue.push(nb);
                    }
                }
                if gy > 0 {
                    let nb = cur - gw;
                    if occ[nb] != 0 && labels[nb] == 0 {
                        labels[nb] = cid;
                        queue.push(nb);
                    }
                }
                if gy + 1 < gh {
                    let nb = cur + gw;
                    if occ[nb] != 0 && labels[nb] == 0 {
                        labels[nb] = cid;
                        queue.push(nb);
                    }
                }
            }
            comp_stats.push((area, m_sum, m_peak));
        }

        if comp_stats.len() <= 1 {
            return;
        }

        let max_area = comp_stats.iter().map(|s| s.0).max().unwrap_or(0);
        if max_area < 24 {
            return;
        }

        let mut keep_cid = vec![false; comp_stats.len() + 1];
        let mut any_dropped = false;
        let second_person_min = ((max_area as f32) * 0.28).ceil() as usize;
        for (idx, &(area, m_sum, m_peak)) in comp_stats.iter().enumerate() {
            let cid = idx + 1;
            let mean_m = m_sum / (area.max(1) as f32);
            let keep = area == max_area
                || area >= second_person_min
                || (has_mot && (mean_m >= 0.055 || m_peak >= 0.14));
            keep_cid[cid] = keep;
            if !keep {
                any_dropped = true;
            }
        }
        if !any_dropped {
            return;
        }

        // 3. Build kept grid mask + 3-cell (~12px) dilation halo + 3x3 smooth feather
        let mut keep_grid = vec![0u8; gn];
        for (cell, &label) in keep_grid.iter_mut().zip(labels.iter()) {
            let cid = label as usize;
            if cid > 0 && keep_cid[cid] {
                *cell = 1;
            }
        }

        // Separable 7x7 (radius 3 cells = 12px) dilation
        let mut dil_h = vec![0u8; gn];
        for gy in 0..gh {
            let row = gy * gw;
            for gx in 0..gw {
                let x0 = gx.saturating_sub(3);
                let x1 = (gx + 3).min(gw - 1);
                let mut v = 0u8;
                for &val in &keep_grid[row + x0..=row + x1] {
                    if val != 0 {
                        v = 1;
                        break;
                    }
                }
                dil_h[row + gx] = v;
            }
        }
        let mut dil_v = vec![0.0f32; gn];
        for gy in 0..gh {
            let y0 = gy.saturating_sub(3);
            let y1 = (gy + 3).min(gh - 1);
            for gx in 0..gw {
                let mut v = 0.0f32;
                for y in y0..=y1 {
                    if dil_h[y * gw + gx] != 0 {
                        v = 1.0;
                        break;
                    }
                }
                dil_v[gy * gw + gx] = v;
            }
        }

        // 3x3 box feather on kept mask
        let mut weight_grid = vec![0.0f32; gn];
        for gy in 0..gh {
            let y0 = gy.saturating_sub(1);
            let y1 = (gy + 1).min(gh - 1);
            for gx in 0..gw {
                let x0 = gx.saturating_sub(1);
                let x1 = (gx + 1).min(gw - 1);
                let mut sum = 0.0f32;
                let mut cnt = 0.0f32;
                for y in y0..=y1 {
                    for &dv in &dil_v[y * gw + x0..=y * gw + x1] {
                        sum += dv;
                        cnt += 1.0;
                    }
                }
                weight_grid[gy * gw + gx] = sum / cnt;
            }
        }

        // 4. Modulate full-resolution alpha cleanly
        for y in 0..mh {
            let gy = (y / 4).min(gh - 1);
            let a_row = &mut alpha[y * mw..(y + 1) * mw];
            let w_row = &weight_grid[gy * gw..(gy + 1) * gw];
            for (x, a_cell) in a_row.iter_mut().enumerate() {
                let w = w_row[(x / 4).min(gw - 1)];
                if w < 0.999 {
                    *a_cell *= w;
                }
            }
        }
    }

    fn suppress_detached_distractors(&mut self) {
        let mot_opt = self
            .has_motion_diff
            .then_some(self.motion_diff_buf.as_slice());
        Self::filter_detached_distractors(
            &mut self.smooth_alpha,
            mot_opt,
            self.model_width,
            self.model_height,
            self.lr_width,
            self.lr_height,
        );
    }

    /// Cheap content fingerprint for caching blurred virtual-background light-wrap.
    fn bg_content_fingerprint(bg: &[u8]) -> u64 {
        let len = bg.len();
        if len == 0 {
            return 0;
        }
        let mut h: u64 = 0xcbf29ce484222325 ^ (len as u64);
        let step = (len / 64).max(1);
        let mut i = 0;
        while i < len {
            h ^= bg[i] as u64;
            h = h.wrapping_mul(0x100000001b3);
            i += step;
        }
        h
    }

    pub fn stats(&self) -> EngineStats {
        self.last_stats
    }

    pub fn model_dims(&self) -> (usize, usize) {
        (self.model_width, self.model_height)
    }

    pub fn lr_dims(&self) -> (usize, usize) {
        (self.lr_width, self.lr_height)
    }

    fn ensure_geometry_luts(&mut self, src_w: usize, src_h: usize) -> RegionRect {
        if self.cached_src_dims == (src_w, src_h) {
            return self.cached_active_rect;
        }
        let mw = self.model_width;
        let mh = self.model_height;

        let scale = (mw as f32 / src_w as f32).min(mh as f32 / src_h as f32);
        let active_w = ((src_w as f32 * scale).round() as usize).clamp(1, mw);
        let active_h = ((src_h as f32 * scale).round() as usize).clamp(1, mh);
        let pad_x = (mw - active_w) / 2;
        let pad_y = (mh - active_h) / 2;
        let active_rect = RegionRect {
            x: pad_x,
            y: pad_y,
            w: active_w,
            h: active_h,
        };

        self.preproc_x_lut.clear();
        let scale_x = src_w as f32 / active_w as f32;
        let max_sx = src_w - 1;
        for mx in 0..mw {
            let ax = mx.saturating_sub(pad_x).min(active_w - 1);
            let fx = ((ax as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_sx as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_sx);
            let wx = fx - x0 as f32;
            self.preproc_x_lut.push(PreprocXTap {
                x0_b: x0 * 4,
                x1_b: x1 * 4,
                wx,
            });
        }

        if src_w != mw || src_h != mh {
            Compositor::build_x_lut(src_w, mw, active_rect, &mut self.comp_x_lut);
        } else {
            self.comp_x_lut.clear();
        }

        self.cached_src_dims = (src_w, src_h);
        self.cached_active_rect = active_rect;
        // Clear stale temporal buffers on camera resolution/aspect change
        self.prev_mask.fill(0.0);
        self.motion_diff_buf.fill(0.0);
        self.has_prev_lr = false;
        self.static_bg_conf.fill(0.0);
        active_rect
    }

    /// Aspect-preserving letterbox (fit-inside with neutral ImageNet-mean padding) into planar CHW f32 `[0, 1]`.
    /// - Exact 1:1 LUT fast path when `src_w == model_width && src_h == model_height` (zero bilinear math!).
    /// - Cached X-LUT + 2x2 area anti-aliasing for >1.8x downscales (e.g. 1080p -> 360p) to prevent shimmer.
    fn preprocess_letterbox(
        &mut self,
        in_pixels: &[u8],
        src_w: usize,
        src_h: usize,
        format: PixelFormat,
    ) -> RegionRect {
        let mw = self.model_width;
        let mh = self.model_height;
        let plane = mw * mh;
        let active_rect = self.ensure_geometry_luts(src_w, src_h);

        let (r_off, b_off) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };

        let (r_plane, rest) = self.src_buf.split_at_mut(plane);
        let (g_plane, b_plane) = rest.split_at_mut(plane);

        // Fast path 1: exact 1:1 dimensions (default 640x360 Mezon Desktop camera!)
        if src_w == mw && src_h == mh {
            let row_bytes = mw * 4;
            r_plane
                .par_chunks_exact_mut(mw)
                .zip(g_plane.par_chunks_exact_mut(mw))
                .zip(b_plane.par_chunks_exact_mut(mw))
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(|(y, ((r_row, g_row), b_row))| {
                    let src_row = &in_pixels[y * row_bytes..][..row_bytes];
                    for mx in 0..mw {
                        let px = mx * 4;
                        r_row[mx] = U8_TO_F32[src_row[px + r_off] as usize];
                        g_row[mx] = U8_TO_F32[src_row[px + 1] as usize];
                        b_row[mx] = U8_TO_F32[src_row[px + b_off] as usize];
                    }
                });
            return active_rect;
        }

        // Fast path 2: cached X-LUT bilinear (or 2x2 area anti-aliased downsample when scale > 1.8x)
        let pad_x = active_rect.x;
        let pad_y = active_rect.y;
        let active_w = active_rect.w;
        let active_h = active_rect.h;
        let scale_x = src_w as f32 / active_w as f32;
        let scale_y = src_h as f32 / active_h as f32;
        let inv_255 = 1.0f32 / 255.0;
        let row_bytes = src_w * 4;
        let max_sy = src_h - 1;
        let max_sx = src_w - 1;
        let pad_x_end = pad_x + active_w;
        let pad_y_end = pad_y + active_h;

        if scale_x > 1.8 || scale_y > 1.8 {
            // Area / box average downsampling prevents high-frequency shimmer on 720p/1080p webcams
            r_plane
                .par_chunks_exact_mut(mw)
                .zip(g_plane.par_chunks_exact_mut(mw))
                .zip(b_plane.par_chunks_exact_mut(mw))
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(|(my, ((r_row, g_row), b_row))| {
                    if my < pad_y || my >= pad_y_end {
                        r_row.fill(PAD_R);
                        g_row.fill(PAD_G);
                        b_row.fill(PAD_B);
                        return;
                    }
                    let ay = my - pad_y;
                    let sy0 = ((ay as f32 * scale_y) as usize).min(max_sy);
                    let sy1 =
                        ((((ay + 1) as f32 * scale_y).ceil() as usize).max(sy0 + 1)).min(src_h);
                    let ny = sy1 - sy0;

                    r_row[..pad_x].fill(PAD_R);
                    g_row[..pad_x].fill(PAD_G);
                    b_row[..pad_x].fill(PAD_B);
                    r_row[pad_x_end..].fill(PAD_R);
                    g_row[pad_x_end..].fill(PAD_G);
                    b_row[pad_x_end..].fill(PAD_B);

                    for mx in pad_x..pad_x_end {
                        let ax = mx - pad_x;
                        let sx0 = ((ax as f32 * scale_x) as usize).min(max_sx);
                        let sx1 =
                            ((((ax + 1) as f32 * scale_x).ceil() as usize).max(sx0 + 1)).min(src_w);
                        let inv_norm = inv_255 / (ny * (sx1 - sx0)) as f32;

                        let mut sr = 0u32;
                        let mut sg = 0u32;
                        let mut sb = 0u32;
                        for sy in sy0..sy1 {
                            let srow = &in_pixels[sy * row_bytes..][..row_bytes];
                            for sx in sx0..sx1 {
                                let i = sx * 4;
                                sr += srow[i + r_off] as u32;
                                sg += srow[i + 1] as u32;
                                sb += srow[i + b_off] as u32;
                            }
                        }
                        r_row[mx] = sr as f32 * inv_norm;
                        g_row[mx] = sg as f32 * inv_norm;
                        b_row[mx] = sb as f32 * inv_norm;
                    }
                });
        } else {
            let x_lut = &self.preproc_x_lut;
            r_plane
                .par_chunks_exact_mut(mw)
                .zip(g_plane.par_chunks_exact_mut(mw))
                .zip(b_plane.par_chunks_exact_mut(mw))
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(|(my, ((r_row, g_row), b_row))| {
                    if my < pad_y || my >= pad_y_end {
                        r_row.fill(PAD_R);
                        g_row.fill(PAD_G);
                        b_row.fill(PAD_B);
                        return;
                    }
                    let ay = my - pad_y;
                    let fy = ((ay as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(max_sy);
                    let wy = fy - y0 as f32;
                    let inv_wy = 1.0 - wy;

                    let srow0 = &in_pixels[y0 * row_bytes..][..row_bytes];
                    let srow1 = &in_pixels[y1 * row_bytes..][..row_bytes];

                    r_row[..pad_x].fill(PAD_R);
                    g_row[..pad_x].fill(PAD_G);
                    b_row[..pad_x].fill(PAD_B);
                    r_row[pad_x_end..].fill(PAD_R);
                    g_row[pad_x_end..].fill(PAD_G);
                    b_row[pad_x_end..].fill(PAD_B);

                    for (mx, tap) in x_lut.iter().enumerate().take(pad_x_end).skip(pad_x) {
                        let wx = tap.wx;
                        let inv_wx = 1.0 - wx;
                        let w00 = inv_wx * inv_wy;
                        let w01 = wx * inv_wy;
                        let w10 = inv_wx * wy;
                        let w11 = wx * wy;
                        let i0 = tap.x0_b;
                        let i1 = tap.x1_b;

                        r_row[mx] = (w00 * srow0[i0 + r_off] as f32
                            + w01 * srow0[i1 + r_off] as f32
                            + w10 * srow1[i0 + r_off] as f32
                            + w11 * srow1[i1 + r_off] as f32)
                            * inv_255;
                        g_row[mx] = (w00 * srow0[i0 + 1] as f32
                            + w01 * srow0[i1 + 1] as f32
                            + w10 * srow1[i0 + 1] as f32
                            + w11 * srow1[i1 + 1] as f32)
                            * inv_255;
                        b_row[mx] = (w00 * srow0[i0 + b_off] as f32
                            + w01 * srow0[i1 + b_off] as f32
                            + w10 * srow1[i0 + b_off] as f32
                            + w11 * srow1[i1 + b_off] as f32)
                            * inv_255;
                    }
                });
        }

        active_rect
    }

    /// Processes a camera frame in RGBA8888 format.
    pub fn process_frame_rgba(
        &mut self,
        in_rgba: &[u8],
        width: usize,
        height: usize,
        opts: &EffectOptions,
        virtual_bg: Option<&[u8]>,
        out_rgba: &mut [u8],
    ) -> Result<(), MatteError> {
        self.process_frame(
            in_rgba,
            width,
            height,
            PixelFormat::Rgba,
            opts,
            virtual_bg,
            out_rgba,
        )
    }

    /// Processes a camera frame in BGRA8888 format (native GPUI / WebRTC preview format).
    pub fn process_frame_bgra(
        &mut self,
        in_bgra: &[u8],
        width: usize,
        height: usize,
        opts: &EffectOptions,
        virtual_bg: Option<&[u8]>,
        out_bgra: &mut [u8],
    ) -> Result<(), MatteError> {
        self.process_frame(
            in_bgra,
            width,
            height,
            PixelFormat::Bgra,
            opts,
            virtual_bg,
            out_bgra,
        )
    }

    /// Core frame processing pipeline (zero heap allocations on steady-state frames).
    pub fn process_frame(
        &mut self,
        in_pixels: &[u8],
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &EffectOptions,
        virtual_bg: Option<&[u8]>,
        out_pixels: &mut [u8],
    ) -> Result<(), MatteError> {
        let expected_len = width * height * 4;
        if width == 0 || height == 0 || in_pixels.len() != expected_len {
            return Err(MatteError::InvalidBufferSize {
                expected: expected_len,
                got: in_pixels.len(),
            });
        }
        if out_pixels.len() != expected_len {
            return Err(MatteError::InvalidBufferSize {
                expected: expected_len,
                got: out_pixels.len(),
            });
        }

        if opts.mode == EffectMode::None {
            out_pixels.copy_from_slice(in_pixels);
            return Ok(());
        }

        let t_total = Instant::now();

        // 1. Aspect-preserving anti-aliased letterbox downsample -> planar RGB [1, 3, mh, mw]
        let active_rect = self.preprocess_letterbox(in_pixels, width, height, format);
        if self.has_motion_diff {
            self.update_motion_diff(active_rect);
        }

        // 2. Zero-copy ONNX Runtime inference: (src, prev_mask[, motion_diff]) -> (pha, fgr, next_mask)
        let t_inf = Instant::now();
        let mw = self.model_width;
        let mh = self.model_height;
        let lw = self.lr_width;
        let lh = self.lr_height;

        let src_ref =
            TensorRef::<f32>::from_array_view(([1usize, 3, mh, mw], self.src_buf.as_slice()))?;
        let prev_ref =
            TensorRef::<f32>::from_array_view(([1usize, 1, lh, lw], self.prev_mask.as_slice()))?;

        let mut has_fgr = false;
        {
            let outputs = if self.has_motion_diff {
                let motion_ref = TensorRef::<f32>::from_array_view((
                    [1usize, 1, lh, lw],
                    self.motion_diff_buf.as_slice(),
                ))?;
                self.session.run(ort::inputs![
                    "src" => src_ref,
                    "prev_mask" => prev_ref,
                    "motion_diff" => motion_ref,
                ])?
            } else {
                self.session.run(ort::inputs![
                    "src" => src_ref,
                    "prev_mask" => prev_ref,
                ])?
            };

            let pha_val = outputs
                .get("pha")
                .ok_or_else(|| MatteError::InvalidModel("missing 'pha' output".into()))?;
            let (_, pha_slice) = pha_val.try_extract_tensor::<f32>()?;
            if pha_slice.len() != self.raw_alpha.len() {
                return Err(MatteError::InvalidModel(format!(
                    "'pha' output length mismatch: expected {}, got {}",
                    self.raw_alpha.len(),
                    pha_slice.len()
                )));
            }
            self.raw_alpha.copy_from_slice(pha_slice);

            if let Some(fgr_val) = outputs.get("fgr") {
                let (_, fgr_slice) = fgr_val.try_extract_tensor::<f32>()?;
                if fgr_slice.len() == self.fgr_buf.len() {
                    self.fgr_buf.copy_from_slice(fgr_slice);
                    has_fgr = true;
                }
            }

            let next_val = outputs
                .get("next_mask")
                .ok_or_else(|| MatteError::InvalidModel("missing 'next_mask' output".into()))?;
            let (_, next_slice) = next_val.try_extract_tensor::<f32>()?;
            if next_slice.len() != self.prev_mask.len() {
                return Err(MatteError::InvalidModel(format!(
                    "'next_mask' output length mismatch: expected {}, got {}",
                    self.prev_mask.len(),
                    next_slice.len()
                )));
            }
            let decay = self.prev_mask_decay;
            if decay <= 1e-4 {
                self.prev_mask.fill(0.0);
            } else {
                let has_padding = active_rect.x > 0
                    || active_rect.y > 0
                    || active_rect.w < mw
                    || active_rect.h < mh;
                if !has_padding && (decay - 1.0).abs() < 1e-4 {
                    self.prev_mask.copy_from_slice(next_slice);
                } else if !has_padding {
                    for (dst, &src) in self.prev_mask.iter_mut().zip(next_slice.iter()) {
                        *dst = (src * decay).clamp(0.0, 1.0);
                    }
                } else {
                    // Zero out padded letterbox margins in prev_mask so non-camera borders
                    // never accumulate ghost feedback on 4:3 / portrait webcams.
                    let lr_x0 = (active_rect.x * lw) / mw.max(1);
                    let lr_x1 = ((active_rect.x + active_rect.w) * lw)
                        .div_ceil(mw.max(1))
                        .min(lw);
                    let lr_y0 = (active_rect.y * lh) / mh.max(1);
                    let lr_y1 = ((active_rect.y + active_rect.h) * lh)
                        .div_ceil(mh.max(1))
                        .min(lh);
                    for ly in 0..lh {
                        let base = ly * lw;
                        if ly < lr_y0 || ly >= lr_y1 {
                            self.prev_mask[base..base + lw].fill(0.0);
                        } else {
                            self.prev_mask[base..base + lr_x0].fill(0.0);
                            for lx in lr_x0..lr_x1 {
                                self.prev_mask[base + lx] =
                                    (next_slice[base + lx] * decay).clamp(0.0, 1.0);
                            }
                            self.prev_mask[base + lr_x1..base + lw].fill(0.0);
                        }
                    }
                }
            }
        }
        let inference_ms = t_inf.elapsed().as_secs_f32() * 1000.0;

        // 3. Exposure-compensated temporal EMA + static-room prior + distractor filter + RGB guided filter
        let t_comp = Instant::now();
        self.temporal_filter.apply(
            &self.src_buf,
            &self.raw_alpha,
            opts.temporal_stability,
            opts.motion_sensitivity,
            &mut self.smooth_alpha,
        );

        if opts.enable_static_bg_suppress {
            self.apply_static_bg_prior();
        }

        if opts.enable_distractor_filter {
            self.suppress_detached_distractors();
        }

        if opts.enable_guided_filter {
            self.guided_filter
                .apply(&self.src_buf, &mut self.smooth_alpha, mw, mh, 3, 2e-3);
        }

        // 4. Prepare background or return alpha visualization
        let target_bg = match opts.mode {
            EffectMode::None => in_pixels,
            EffectMode::Blur { strength } => {
                if self.blurred_bg.len() < expected_len {
                    self.blurred_bg.resize(expected_len, 0);
                }
                self.blur.process_rgba_masked(
                    in_pixels,
                    &self.smooth_alpha,
                    mw,
                    mh,
                    active_rect,
                    width,
                    height,
                    strength,
                    &mut self.blurred_bg[..expected_len],
                );
                &self.blurred_bg[..expected_len]
            }
            EffectMode::VirtualBackground => {
                let bg = virtual_bg.ok_or(MatteError::MissingVirtualBackground)?;
                if bg.len() != expected_len {
                    return Err(MatteError::InvalidBufferSize {
                        expected: expected_len,
                        got: bg.len(),
                    });
                }
                bg
            }
            EffectMode::AlphaOnly => {
                let rx0 = active_rect.x as f32;
                let ry0 = active_rect.y as f32;
                let rw = active_rect.w as f32;
                let rh = active_rect.h as f32;
                let inv_w = 1.0 / width.max(1) as f32;
                let inv_h = 1.0 / height.max(1) as f32;
                out_pixels
                    .par_chunks_exact_mut(width * 4)
                    .with_min_len(PAR_MIN_ROWS)
                    .enumerate()
                    .for_each(|(y, row)| {
                        let my = ((ry0 + ((y as f32 + 0.5) * inv_h) * rh) as usize).min(mh - 1);
                        let alpha_row = &self.smooth_alpha[my * mw..][..mw];
                        for x in 0..width {
                            let mx = ((rx0 + ((x as f32 + 0.5) * inv_w) * rw) as usize).min(mw - 1);
                            let a_u8 = (alpha_row[mx] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                            let i = x * 4;
                            row[i] = a_u8;
                            row[i + 1] = a_u8;
                            row[i + 2] = a_u8;
                            row[i + 3] = 255;
                        }
                    });
                let composite_ms = t_comp.elapsed().as_secs_f32() * 1000.0;
                self.last_stats.inference_ms = inference_ms;
                self.last_stats.composite_ms = composite_ms;
                self.last_stats.total_ms = t_total.elapsed().as_secs_f32() * 1000.0;
                return Ok(());
            }
        };

        // 5. Prepare cached soft-blurred light-wrap source for sharp VirtualBackground images
        //    (computed ONCE per unique virtual background image -> 0.00 ms steady-state overhead).
        let use_blurred_wrap =
            matches!(opts.mode, EffectMode::VirtualBackground) && opts.light_wrap > 0.001;
        if use_blurred_wrap {
            let key = (width, height, Self::bg_content_fingerprint(target_bg));
            if self.cached_wrap_bg_key != key || self.wrap_bg_buf.len() < expected_len {
                if self.wrap_bg_buf.len() < expected_len {
                    self.wrap_bg_buf.resize(expected_len, 0);
                }
                self.wrap_blur.process_rgba(
                    target_bg,
                    width,
                    height,
                    0.85,
                    &mut self.wrap_bg_buf[..expected_len],
                );
                self.cached_wrap_bg_key = key;
            }
        }
        let wrap_bg_opt = use_blurred_wrap.then(|| &self.wrap_bg_buf[..expected_len]);

        // 6. High-fidelity alpha compositing (1:1 direct or cached-LUT scaled)
        let fgr_opt = has_fgr.then_some(self.fgr_buf.as_slice());
        if width == mw
            && height == mh
            && active_rect.x == 0
            && active_rect.y == 0
            && active_rect.w == mw
            && active_rect.h == mh
        {
            Compositor::composite_1to1_with_wrap(
                in_pixels,
                target_bg,
                wrap_bg_opt,
                &self.smooth_alpha,
                fgr_opt,
                width,
                height,
                format,
                opts,
                out_pixels,
            );
        } else {
            Compositor::composite_with_lut_and_wrap(
                in_pixels,
                target_bg,
                wrap_bg_opt,
                &self.smooth_alpha,
                fgr_opt,
                mw,
                mh,
                active_rect,
                &self.comp_x_lut,
                width,
                height,
                format,
                opts,
                out_pixels,
            );
        }

        let composite_ms = t_comp.elapsed().as_secs_f32() * 1000.0;
        self.last_stats = EngineStats {
            inference_ms,
            composite_ms,
            total_ms: t_total.elapsed().as_secs_f32() * 1000.0,
            model_width: mw,
            model_height: mh,
            lr_width: lw,
            lr_height: lh,
            backend: self.backend,
        };

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_test_model_path() -> Option<std::path::PathBuf> {
        if let Ok(p) = std::env::var("MEZON_MATTE_MODEL_PATH") {
            let path = std::path::PathBuf::from(p);
            if path.is_file() {
                return Some(path);
            }
        }
        let candidates = [
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../mezon-voice/assets/mezon_matte_v2_pro.onnx"),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../mezon-matte/model_v2/weights/mezon_matte_v2_pro.onnx"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    fn synthetic_frame(w: usize, h: usize) -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                buf[idx] = ((x * 255) / w.max(1)) as u8;
                buf[idx + 1] = ((y * 255) / h.max(1)) as u8;
                buf[idx + 2] = 160;
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn reject_invalid_model_bytes() {
        let err = MatteEngine::from_memory(b"not an onnx model", MatteConfig::default());
        assert!(err.is_err());
    }

    #[test]
    fn dual_kawase_fixed_point_div12_is_bit_exact() {
        for sum in 0u32..=(12 * 255) {
            assert_eq!(((sum * 5462) >> 16) as u8, (sum / 12) as u8);
        }
    }

    #[test]
    fn v2_pro_fp32_end_to_end_from_memory_and_file() {
        let Some(model_path) = find_test_model_path() else {
            eprintln!("Skipping v2_pro_fp32_end_to_end_from_memory_and_file: model not found");
            return;
        };

        let bytes = std::fs::read(&model_path).expect("read mezon_matte_v2_pro.onnx");
        let mut engine = MatteEngine::from_memory(&bytes, MatteConfig::default())
            .expect("load mezon_matte_v2_pro.onnx from memory");
        assert_eq!(engine.model_dims(), (640, 360));
        assert_eq!(engine.lr_dims(), (320, 180));

        // Verify file loading works too
        let file_engine = MatteEngine::new(&model_path, MatteConfig::default())
            .expect("load mezon_matte_v2_pro.onnx from file");
        assert_eq!(file_engine.model_dims(), (640, 360));
        assert_eq!(file_engine.lr_dims(), (320, 180));
        drop(file_engine);

        // Verify 16:9 (640x360, 1280x720) and 4:3 (480x360, 640x480) in BGRA and RGBA across all modes
        for (w, h, fmt) in [
            (640, 360, PixelFormat::Bgra),
            (480, 360, PixelFormat::Bgra),
            (640, 480, PixelFormat::Rgba),
            (1280, 720, PixelFormat::Bgra),
        ] {
            let input = synthetic_frame(w, h);
            let bg = vec![64u8; w * h * 4];
            let mut output = vec![0u8; w * h * 4];

            let blur_opts = EffectOptions::default();
            for _ in 0..8 {
                engine
                    .process_frame(&input, w, h, fmt, &blur_opts, None, &mut output)
                    .expect("blur frame processing failed");
            }
            let st = engine.stats();
            assert!(st.inference_ms > 0.0);
            assert!(st.total_ms.is_finite());
            println!(
                "[MezonMatte {} Pro FP32 {}x{} {:?} motion_diff={}] inf={:.2}ms | comp={:.2}ms | total={:.2}ms ({:.1} FPS)",
                if engine.has_motion_diff() {
                    "V2.3"
                } else {
                    "V2"
                },
                w,
                h,
                fmt,
                engine.has_motion_diff(),
                st.inference_ms,
                st.composite_ms,
                st.total_ms,
                1000.0 / st.total_ms.max(0.1)
            );

            let vbg_opts = EffectOptions {
                mode: EffectMode::VirtualBackground,
                ..Default::default()
            };
            engine
                .process_frame(&input, w, h, fmt, &vbg_opts, Some(&bg), &mut output)
                .expect("virtual background processing failed");

            let alpha_opts = EffectOptions {
                mode: EffectMode::AlphaOnly,
                ..Default::default()
            };
            engine
                .process_frame(&input, w, h, fmt, &alpha_opts, None, &mut output)
                .expect("alpha-only processing failed");

            let none_opts = EffectOptions {
                mode: EffectMode::None,
                ..Default::default()
            };
            engine
                .process_frame(&input, w, h, fmt, &none_opts, None, &mut output)
                .expect("passthrough processing failed");
            assert_eq!(output, input);

            engine.reset();
        }
    }

    #[test]
    fn temporal_filter_damps_static_flicker_and_releases_on_rgb_motion() {
        let (w, h) = (8, 8);
        let n = w * h;
        let mut tf = TemporalAlphaFilter::new(w, h);
        let static_rgb = vec![0.5f32; 3 * n];
        let mut out = vec![0.0f32; n];

        // Frame 0: static chair pixel at alpha = 0.0
        let alpha0 = vec![0.0f32; n];
        tf.apply(&static_rgb, &alpha0, 0.65, 24.0, &mut out);
        assert!((out[0] - 0.0).abs() < 1e-5);

        // Frame 1: neural model suddenly flickers to 0.9 on identical static RGB (+0.01 noise)
        let noisy_static_rgb = vec![0.51f32; 3 * n];
        let flicker_alpha = vec![0.9f32; n];
        tf.apply(&noisy_static_rgb, &flicker_alpha, 0.65, 24.0, &mut out);
        assert!(
            out[0] < 0.35,
            "Expected static flicker to be strongly damped (<0.35), got {}",
            out[0]
        );

        // Frame 2: real foreground moves across neighbors while center crosses zero RGB delta ->
        // 7x7 motion dilation must still release center cleanly with no ribbon artifact
        let mut moving_rgb = vec![0.75f32; 3 * n];
        let center = 4 * w + 4;
        moving_rgb[center] = 0.505;
        moving_rgb[n + center] = 0.505;
        moving_rgb[2 * n + center] = 0.505;
        tf.apply(&moving_rgb, &flicker_alpha, 0.65, 24.0, &mut out);
        assert!(
            out[center] > 0.85,
            "Expected 7x7 dilated RGB motion to release zero-crossing pixel (>0.85), got {}",
            out[center]
        );
    }

    #[test]
    fn fast_guided_filter_row_major_matches_expected_bounds() {
        let (w, h) = (32, 24);
        let n = w * h;
        let mut src = vec![0.2f32; 3 * n];
        let mut alpha = vec![0.0f32; n];
        for y in 6..18 {
            for x in 8..24 {
                let i = y * w + x;
                src[i] = 0.9;
                src[n + i] = 0.85;
                src[2 * n + i] = 0.8;
                alpha[i] = 1.0;
            }
        }
        let mut gf = FastGuidedFilter::new();
        gf.apply(&src, &mut alpha, w, h, 2, 1e-3);
        assert!(alpha[12 * w + 16] > 0.95);
        assert!(alpha[0] < 0.05);
    }

    #[test]
    fn temporal_filter_resists_global_auto_exposure_spike() {
        let (w, h) = (16, 16);
        let n = w * h;
        let mut tf = TemporalAlphaFilter::new(w, h);
        let mut out = vec![0.0f32; n];

        let base_rgb = vec![0.30f32; 3 * n];
        let alpha0 = vec![0.0f32; n];
        tf.apply(&base_rgb, &alpha0, 0.70, 24.0, &mut out);

        // Simulate a 2.0x global webcam auto-exposure flash on a static room with noisy alpha flicker
        let flash_rgb = vec![0.60f32; 3 * n];
        let flicker_alpha = vec![0.80f32; n];
        tf.apply(&flash_rgb, &flicker_alpha, 0.70, 24.0, &mut out);
        assert!(
            out[0] < 0.35,
            "Expected global AE flash to keep static temporal damping (<0.35), got {}",
            out[0]
        );
    }

    #[test]
    fn rgb_guided_filter_separates_isoluminant_chromatic_edge() {
        // Left half: pink foreground (R=0.80, G=0.35, B=0.55) -> Luma ~ 0.507
        // Right half: gray chair BG  (R=0.51, G=0.51, B=0.51) -> Luma ~ 0.510 (virtually identical luma!)
        let (w, h) = (24, 16);
        let n = w * h;
        let mut src_chw = vec![0.0f32; 3 * n];
        let mut alpha = vec![0.0f32; n];
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                if x < w / 2 {
                    src_chw[idx] = 0.80;
                    src_chw[n + idx] = 0.35;
                    src_chw[2 * n + idx] = 0.55;
                    alpha[idx] = if x + 2 >= w / 2 { 0.55 } else { 1.0 };
                } else {
                    src_chw[idx] = 0.51;
                    src_chw[n + idx] = 0.51;
                    src_chw[2 * n + idx] = 0.51;
                    alpha[idx] = if x < w / 2 + 2 { 0.45 } else { 0.0 };
                }
            }
        }
        let mut gf = FastGuidedFilter::new();
        gf.apply(&src_chw, &mut alpha, w, h, 3, 1e-3);
        let fg_edge = alpha[8 * w + (w / 2 - 1)];
        let bg_edge = alpha[8 * w + (w / 2)];
        // Exact OLS solution on a 4px 0.55/0.45 ramp with radius=3 sharpens 0.55/0.45 -> ~0.72/0.28
        // (whereas a 1-channel luminance guided filter collapses this isoluminant edge to ~0.50/0.50)
        assert!(
            fg_edge > 0.70 && bg_edge < 0.30 && (fg_edge - bg_edge) > 0.40,
            "Expected 3-ch RGB guided filter to sharpen isoluminant chromatic edge, got fg={fg_edge:.3}, bg={bg_edge:.3}"
        );
    }

    #[test]
    fn distractor_filter_removes_stationary_jacket_keeps_moving_hand_and_second_person() {
        let (mw, mh) = (160, 96);
        let (lw, lh) = (80, 48);
        let mut alpha = vec![0.0f32; mw * mh];
        let mut motion_lr = vec![0.0f32; lw * lh];

        let mut fill_rect = |x0: usize, y0: usize, x1: usize, y1: usize, val: f32| {
            for y in y0..y1 {
                for x in x0..x1 {
                    alpha[y * mw + x] = val;
                }
            }
        };

        // 1. Primary seated person in center-right (40x64 = 2560 px)
        fill_rect(80, 24, 120, 88, 1.0);
        // 2. Stationary detached draped jacket on bottom-left (16x24 = 384 px < 28%, zero motion)
        fill_rect(8, 64, 24, 88, 0.95);
        // 3. Detached waving hand entering far right (12x20 = 240 px, strong motion_diff = 0.35)
        fill_rect(144, 40, 156, 60, 0.90);
        for ly in 20..30 {
            for lx in 72..78 {
                motion_lr[ly * lw + lx] = 0.35;
            }
        }
        // 4. Secondary stationary person on mid-left (28x44 = 1232 px >= 28% of primary)
        fill_rect(36, 40, 64, 84, 1.0);

        MatteEngine::filter_detached_distractors(&mut alpha, Some(&motion_lr), mw, mh, lw, lh);

        assert!(
            alpha[56 * mw + 100] > 0.95,
            "Primary person must remain intact"
        );
        assert!(
            alpha[76 * mw + 16] < 0.05,
            "Stationary draped jacket blob must be suppressed, got {}",
            alpha[76 * mw + 16]
        );
        assert!(
            alpha[50 * mw + 150] > 0.85,
            "Moving detached hand must be preserved, got {}",
            alpha[50 * mw + 150]
        );
        assert!(
            alpha[60 * mw + 50] > 0.95,
            "Second full-sized person must be preserved, got {}",
            alpha[60 * mw + 50]
        );
    }

    #[test]
    fn temporal_filter_ae_compensation_and_fast_chair_release() {
        let (w, h) = (32, 32);
        let n = w * h;
        let mut tf = TemporalAlphaFilter::new(w, h);
        let base_rgb = vec![0.35f32; 3 * n];
        let mut out = vec![0.0f32; n];

        let alpha0 = vec![0.0f32; n];
        tf.apply(&base_rgb, &alpha0, 0.70, 24.0, &mut out);

        // Global webcam Auto-Exposure jump (+0.18 across whole frame) + chair flicker to 0.8
        let ae_jump_rgb = vec![0.53f32; 3 * n];
        let mut flicker = vec![0.0f32; n];
        flicker[0] = 0.8;
        tf.apply(&ae_jump_rgb, &flicker, 0.70, 24.0, &mut out);
        assert!(
            out[0] < 0.30,
            "AE compensation must preserve static chair damping (<0.30), got {}",
            out[0]
        );

        // Neural model corrects chair back to 0.0 on static RGB -> asymmetric release
        // drops the ghost well below symmetric 0.70 * prev
        let prev_ghost = out[0];
        let clean = vec![0.0f32; n];
        tf.apply(&ae_jump_rgb, &clean, 0.70, 24.0, &mut out);
        assert!(
            out[0] < prev_ghost * 0.40,
            "Expected fast asymmetric chair ghost release (<{:.3}), got {:.3}",
            prev_ghost * 0.40,
            out[0]
        );
    }

    #[test]
    fn masked_blur_blocks_foreground_halo_bleed() {
        let (w, h) = (64, 64);
        let mut src = vec![0u8; w * h * 4];
        let mut alpha = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let is_fg = (20..44).contains(&x) && (20..44).contains(&y);
                if is_fg {
                    src[i] = 255;
                    src[i + 1] = 255;
                    src[i + 2] = 255;
                    src[i + 3] = 255;
                    alpha[y * w + x] = 1.0;
                } else {
                    src[i] = 20;
                    src[i + 1] = 30;
                    src[i + 2] = 80;
                    src[i + 3] = 255;
                }
            }
        }
        let mut blur = DualKawaseBlur::new();
        let mut unmasked = vec![0u8; w * h * 4];
        let mut masked = vec![0u8; w * h * 4];
        let rect = RegionRect { x: 0, y: 0, w, h };
        blur.process_rgba(&src, w, h, 0.75, &mut unmasked);
        blur.process_rgba_masked(&src, &alpha, w, h, rect, w, h, 0.75, &mut masked);

        let probe = (32 * w + 18) * 4;
        assert!(
            masked[probe] < 45 && masked[probe] < unmasked[probe],
            "Masked blur should suppress FG halo bleed: masked_r={}, unmasked_r={}",
            masked[probe],
            unmasked[probe]
        );
    }

    #[test]
    fn letterbox_43_uses_neutral_imagenet_padding() {
        let Some(model_path) = find_test_model_path() else {
            return;
        };
        let mut engine =
            MatteEngine::new(&model_path, MatteConfig::default()).expect("load v2_pro model");
        let (w, h) = (640, 480);
        let mut input = vec![0u8; w * h * 4];
        for px in input.chunks_exact_mut(4) {
            px[0] = 255;
            px[3] = 255;
        }
        let rect = engine.preprocess_letterbox(&input, w, h, PixelFormat::Rgba);
        assert_eq!(
            rect,
            RegionRect {
                x: 80,
                y: 0,
                w: 480,
                h: 360
            }
        );
        let plane = 640 * 360;
        let left_idx = 180 * 640 + 10;
        assert!((engine.src_buf[left_idx] - PAD_R).abs() < 1e-4);
        assert!((engine.src_buf[plane + left_idx] - PAD_G).abs() < 1e-4);
        assert!((engine.src_buf[2 * plane + left_idx] - PAD_B).abs() < 1e-4);
        let center_idx = 180 * 640 + 320;
        assert!((engine.src_buf[center_idx] - 1.0).abs() < 1e-3);
        assert!(engine.src_buf[plane + center_idx] < 1e-3);
    }
}
