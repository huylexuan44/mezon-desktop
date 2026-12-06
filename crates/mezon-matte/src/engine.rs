use crate::beauty::{AlphaMaskRef, BeautyFilter, FaceSculptField};
use crate::compositor::{
    AdaptiveBackgroundModel, BilinearTap, BlobPruner, ColorLineUpsampler, Compositor,
    DualKawaseBlur, EdgeAlphaSmoother, EffectMode, EffectOptions, FastGuidedFilter,
    ForegroundDecontaminator, PixelFormat, RegionRect, SceneHarmonizer, SceneHarmony,
    TemporalAlphaFilter,
};
use crate::face_tracker::{FaceRegionMasks, FaceTracker};
use ort::session::Session;
use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};
use ort::value::{TensorRef, ValueType};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::time::Instant;
use thiserror::Error;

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
    /// Automatically selects best compiled GPU/NPU backend (CoreML -> DirectML -> CUDA -> CPU).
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
    pub fallback_width: usize,
    pub fallback_height: usize,
    pub prev_mask_decay: f32,
    /// Automatically load YuNet + 478-pt MediaPipe FaceLandmarker when beauty features are enabled.
    pub enable_face_tracker: bool,
    /// Optional explicit path to `face_detection_yunet_2023mar.onnx` (auto-discovered next to model if `None`).
    pub face_detector_path: Option<PathBuf>,
    /// Optional explicit path to `face_landmarks_478.onnx` (auto-discovered next to model if `None`).
    pub face_landmarks_path: Option<PathBuf>,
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
            enable_face_tracker: true,
            face_detector_path: None,
            face_landmarks_path: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PreprocXTap {
    x0_b: usize,
    x1_b: usize,
    wx: f32,
}

/// MezonMatte V2/V2.4 Native Desktop Matting Engine.
/// Auto-detects V2.1 (`src, prev_mask`), V2.3+ (`+ motion_diff`), and V2.4 Zoom-Grade
/// (`+ bg_diff, bg_conf` inputs and native full-res Color-Line `dgf_a, dgf_b` outputs).
pub struct MatteEngine {
    session: Session,
    backend: HardwareBackend,
    prev_mask_decay: f32,
    has_motion_diff: bool,
    has_bg_ref: bool,
    has_dgf_coeffs: bool,

    model_width: usize,
    model_height: usize,
    lr_width: usize,
    lr_height: usize,

    src_buf: Vec<f32>,
    prev_mask: Vec<f32>,
    motion_diff: Vec<f32>,
    zero_lr: Vec<f32>,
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
    dgf_a_buf: Vec<f32>,
    dgf_b_buf: Vec<f32>,
    last_has_fgr: bool,
    last_use_hd_color_line: bool,

    cached_src_dims: (usize, usize),
    cached_active_rect: RegionRect,
    preproc_x_lut: Vec<PreprocXTap>,
    comp_x_lut: Vec<BilinearTap>,

    temporal_filter: TemporalAlphaFilter,
    guided_filter: FastGuidedFilter,
    edge_smoother: EdgeAlphaSmoother,
    color_line: ColorLineUpsampler,
    decontaminator: ForegroundDecontaminator,
    blob_pruner: BlobPruner,
    bg_model: AdaptiveBackgroundModel,
    scene_harmonizer: SceneHarmonizer,
    blur: DualKawaseBlur,
    blurred_bg: Vec<u8>,
    wrap_bg_buf: Vec<u8>,
    wrap_bg_fp: u64,
    soft_vbg_buf: Vec<u8>,
    soft_vbg_fp: u64,
    soft_vbg_strength_bits: u32,
    beauty: BeautyFilter,
    beauty_buf: Vec<u8>,
    sculpt_buf: Vec<u8>,
    sculpt_alpha: Vec<f32>,
    face_tracker: Option<FaceTracker>,
    face_tracker_paths: Option<(PathBuf, PathBuf)>,
    face_tracker_init_attempted: bool,
    face_tracker_threads: usize,
    last_stats: EngineStats,
}

unsafe impl Send for MatteEngine {}

impl MatteEngine {
    pub fn new<P: AsRef<Path>>(model_path: P, config: MatteConfig) -> Result<Self, MatteError> {
        let model_path_ref = model_path.as_ref();
        let (builder, active_backend) = Self::configure_builder(&config)?;
        let session = builder.commit_from_file(model_path_ref)?;
        let face_paths = Self::resolve_face_tracker_paths(Some(model_path_ref), &config);
        Self::from_session(session, active_backend, &config, face_paths)
    }

    pub fn from_memory(model_bytes: &[u8], config: MatteConfig) -> Result<Self, MatteError> {
        let (builder, active_backend) = Self::configure_builder(&config)?;
        let session = builder.commit_from_memory(model_bytes)?;
        let face_paths = Self::resolve_face_tracker_paths(None, &config);
        Self::from_session(session, active_backend, &config, face_paths)
    }

    fn resolve_face_tracker_paths(
        model_path: Option<&Path>,
        config: &MatteConfig,
    ) -> Option<(PathBuf, PathBuf)> {
        if !config.enable_face_tracker {
            return None;
        }
        let parent = model_path.and_then(|p| p.parent());
        let det = config
            .face_detector_path
            .clone()
            .or_else(|| parent.map(|d| d.join("face_detection_yunet_2023mar.onnx")));
        let lms = config
            .face_landmarks_path
            .clone()
            .or_else(|| parent.map(|d| d.join("face_landmarks_478.onnx")));
        match (det, lms) {
            (Some(d), Some(l)) if d.is_file() && l.is_file() => Some((d, l)),
            _ => None,
        }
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
        face_tracker_paths: Option<(PathBuf, PathBuf)>,
    ) -> Result<Self, MatteError> {
        let has_src = session.inputs.iter().any(|i| i.name == "src");
        let has_prev = session.inputs.iter().any(|i| i.name == "prev_mask");
        let has_motion_diff = session.inputs.iter().any(|i| i.name == "motion_diff");
        let has_bg_ref = session.inputs.iter().any(|i| i.name == "bg_diff")
            && session.inputs.iter().any(|i| i.name == "bg_conf");
        let has_dgf_coeffs = session.outputs.iter().any(|o| o.name == "dgf_a")
            && session.outputs.iter().any(|o| o.name == "dgf_b");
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
            bg_ref = has_bg_ref,
            dgf_coeffs = has_dgf_coeffs,
            "MezonMatte V2 initialized"
        );

        let hr_pixels = model_width * model_height;
        let lr_pixels = lr_width * lr_height;
        let prev_mask_decay = config.prev_mask_decay.clamp(0.0, 1.0);

        Ok(Self {
            session,
            backend: active_backend,
            prev_mask_decay,
            has_motion_diff,
            has_bg_ref,
            has_dgf_coeffs,
            model_width,
            model_height,
            lr_width,
            lr_height,
            src_buf: vec![0.0f32; 3 * hr_pixels],
            prev_mask: vec![0.0f32; lr_pixels],
            motion_diff: vec![0.0f32; lr_pixels],
            zero_lr: vec![0.0f32; lr_pixels],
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
            dgf_a_buf: vec![0.0f32; if has_dgf_coeffs { 3 * lr_pixels } else { 0 }],
            dgf_b_buf: vec![0.0f32; if has_dgf_coeffs { lr_pixels } else { 0 }],
            last_has_fgr: false,
            last_use_hd_color_line: false,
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
            edge_smoother: EdgeAlphaSmoother::new(),
            color_line: ColorLineUpsampler::new(),
            decontaminator: ForegroundDecontaminator::new(),
            blob_pruner: BlobPruner::new(),
            bg_model: AdaptiveBackgroundModel::new(lr_width, lr_height),
            scene_harmonizer: SceneHarmonizer::new(),
            blur: DualKawaseBlur::new(),
            blurred_bg: Vec::new(),
            wrap_bg_buf: Vec::new(),
            wrap_bg_fp: 0,
            soft_vbg_buf: Vec::new(),
            soft_vbg_fp: 0,
            soft_vbg_strength_bits: 0,
            beauty: BeautyFilter::new(),
            beauty_buf: Vec::new(),
            sculpt_buf: Vec::new(),
            sculpt_alpha: vec![0.0f32; hr_pixels],
            face_tracker: None,
            face_tracker_paths,
            face_tracker_init_attempted: false,
            face_tracker_threads: config.num_threads.clamp(1, 4),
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
        let outlet = session.inputs.iter().find(|i| i.name == input_name)?;
        if let ValueType::Tensor { shape, .. } = &outlet.input_type
            && shape.len() == 4
            && shape[2] > 0
            && shape[3] > 0
        {
            return Some((shape[2] as usize, shape[3] as usize));
        }
        None
    }

    pub fn reset(&mut self) {
        self.prev_mask.fill(0.0);
        self.motion_diff.fill(0.0);
        self.prev_lr_r.fill(0.0);
        self.prev_lr_g.fill(0.0);
        self.prev_lr_b.fill(0.0);
        self.has_prev_lr = false;
        self.raw_alpha.fill(0.0);
        self.smooth_alpha.fill(0.0);
        self.sculpt_alpha.fill(0.0);
        self.temporal_filter.reset();
        self.bg_model.reset();
        self.scene_harmonizer.reset();
        self.beauty.reset();
        if let Some(ft) = self.face_tracker.as_mut() {
            ft.reset();
        }
    }

    /// Lazily initializes the YuNet + 478-point MediaPipe FaceTracker on first beauty use.
    fn ensure_face_tracker(&mut self) {
        if self.face_tracker.is_some() || self.face_tracker_init_attempted {
            return;
        }
        self.face_tracker_init_attempted = true;
        if let Some((ref det_path, ref lms_path)) = self.face_tracker_paths {
            match FaceTracker::new(det_path, lms_path, self.face_tracker_threads) {
                Ok(ft) => {
                    tracing::info!(
                        "MezonMatte V2 FaceTracker initialized (YuNet + 478-pt MediaPipe)"
                    );
                    self.face_tracker = Some(ft);
                }
                Err(err) => {
                    tracing::warn!(
                        "MezonMatte V2 failed to initialize FaceTracker ({err}); continuing with skin-color beauty"
                    );
                }
            }
        }
    }

    /// Attaches or replaces a pre-built `FaceTracker` (e.g., loaded asynchronously from memory/cache).
    pub fn set_face_tracker(&mut self, tracker: Option<FaceTracker>) {
        self.face_tracker = tracker;
        self.face_tracker_init_attempted = self.face_tracker.is_some();
    }

    pub fn has_face_tracker(&self) -> bool {
        self.face_tracker.is_some()
    }

    pub fn face_masks(&self) -> Option<&FaceRegionMasks> {
        self.face_tracker.as_ref().map(|ft| ft.masks())
    }

    pub fn has_motion_diff(&self) -> bool {
        self.has_motion_diff
    }

    pub fn has_bg_ref(&self) -> bool {
        self.has_bg_ref
    }

    pub fn has_dgf_coeffs(&self) -> bool {
        self.has_dgf_coeffs
    }

    fn fingerprint_bg(bg: &[u8], width: usize, height: usize) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325u64;
        h ^= width as u64;
        h = h.wrapping_mul(0x100000001b3);
        h ^= height as u64;
        h = h.wrapping_mul(0x100000001b3);
        let len = bg.len();
        if len > 0 {
            let step = (len / 64).max(1);
            let mut i = 0usize;
            while i < len {
                h ^= bg[i] as u64;
                h = h.wrapping_mul(0x100000001b3);
                i += step;
            }
            h ^= bg[len - 1] as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h | 1 // never 0 so 0 remains "uninitialized"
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
        self.motion_diff.fill(0.0);
        self.has_prev_lr = false;
        self.bg_model.reset();
        self.temporal_filter.reset();
        active_rect
    }

    fn lr_active_rect(&self, active_rect: RegionRect) -> RegionRect {
        let mw = self.model_width.max(1);
        let mh = self.model_height.max(1);
        let lw = self.lr_width;
        let lh = self.lr_height;
        let x0 = (active_rect.x * lw) / mw;
        let x1 = ((active_rect.x + active_rect.w) * lw).div_ceil(mw).min(lw);
        let y0 = (active_rect.y * lh) / mh;
        let y1 = ((active_rect.y + active_rect.h) * lh).div_ceil(mh).min(lh);
        RegionRect {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0),
            h: y1.saturating_sub(y0),
        }
    }

    /// Computes exposure-compensated inter-frame RGB motion map at LR resolution matching
    /// `model_v2.architecture.compute_motion_diff` identically. Subtracts per-frame spatial
    /// mean RGB so global webcam Auto-Exposure surges do not falsely fire on static chairs.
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

        let lr_rect = self.lr_active_rect(active_rect);
        let lr_x0 = lr_rect.x;
        let lr_x1 = lr_rect.x + lr_rect.w;
        let lr_y0 = lr_rect.y;
        let lr_y1 = lr_rect.y + lr_rect.h;

        // Compute spatial mean RGB strictly over active camera pixels so constant gray
        // letterbox padding (e.g. 25% of a 4:3 frame) never dilutes AE compensation.
        let mut sr = 0.0f32;
        let mut sg = 0.0f32;
        let mut sb = 0.0f32;
        let mut active_cnt = 0usize;
        for ly in lr_y0..lr_y1 {
            let row = ly * lw;
            for lx in lr_x0..lr_x1 {
                let i = row + lx;
                sr += self.cur_lr_r[i];
                sg += self.cur_lr_g[i];
                sb += self.cur_lr_b[i];
                active_cnt += 1;
            }
        }
        let inv_n = 1.0 / active_cnt.max(1) as f32;
        let mr = sr * inv_n;
        let mg = sg * inv_n;
        let mb = sb * inv_n;

        if !self.has_prev_lr {
            self.motion_diff.fill(0.0);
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
                    self.motion_diff[i] = ((diff - NOISE_FLOOR) * SCALE).clamp(0.0, 1.0);
                } else {
                    self.motion_diff[i] = 0.0;
                }
                self.prev_lr_r[i] = cr;
                self.prev_lr_g[i] = cg;
                self.prev_lr_b[i] = cb;
            }
        }
    }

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

                    for mx in pad_x..pad_x_end {
                        let tap = x_lut[mx];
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

    #[allow(clippy::too_many_arguments)]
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

        let beauty_active = opts.beauty.is_active();
        if opts.mode == EffectMode::None {
            if !beauty_active {
                out_pixels.copy_from_slice(in_pixels);
                return Ok(());
            }
            // Beauty-only mode without virtual background/blur: skip matting ONNX completely!
            let t_total = Instant::now();
            let mut cur_slice: &[u8] = in_pixels;

            if opts.beauty.benefits_from_face_tracker() {
                self.ensure_face_tracker();
                if let Some(ft) = self.face_tracker.as_mut()
                    && let Err(err) = ft.update(in_pixels, width, height, format)
                {
                    tracing::warn!("MezonMatte FaceTracker error: {err}");
                }
            }

            if opts.beauty.has_portrait_pass() {
                if self.beauty_buf.len() < expected_len {
                    self.beauty_buf.resize(expected_len, 0);
                }
                let fm_opt = self.face_tracker.as_ref().map(|ft| ft.masks());
                self.beauty.apply_portrait(
                    cur_slice,
                    width,
                    height,
                    format,
                    &opts.beauty,
                    None,
                    fm_opt,
                    &mut self.beauty_buf[..expected_len],
                );
                cur_slice = &self.beauty_buf[..expected_len];
            }

            if opts.beauty.has_sculpt_pass() {
                let sculpt = self
                    .face_tracker
                    .as_ref()
                    .map(|ft| FaceSculptField::build(ft.masks(), &opts.beauty, width, height))
                    .unwrap_or_default();
                if sculpt.active {
                    sculpt.warp_rgba(cur_slice, width, height, out_pixels);
                } else {
                    out_pixels.copy_from_slice(cur_slice);
                }
            } else {
                out_pixels.copy_from_slice(cur_slice);
            }

            if opts.beauty.has_finish_pass() {
                self.beauty
                    .apply_finish(out_pixels, width, height, format, &opts.beauty);
            }

            let fx_ms = t_total.elapsed().as_secs_f32() * 1000.0;
            self.last_stats = EngineStats {
                inference_ms: 0.0,
                composite_ms: fx_ms,
                total_ms: fx_ms,
                model_width: self.model_width,
                model_height: self.model_height,
                lr_width: self.lr_width,
                lr_height: self.lr_height,
                backend: self.backend,
            };
            return Ok(());
        }

        let t_total = Instant::now();
        let active_rect = self.preprocess_letterbox(in_pixels, width, height, format);
        let lr_active = self.lr_active_rect(active_rect);
        let track_lr = self.has_motion_diff || self.has_bg_ref || opts.enable_bg_memory;
        if track_lr {
            self.update_motion_diff(active_rect);
        }
        if opts.enable_bg_memory {
            self.bg_model.prepare_inputs_in_rect(
                &self.cur_lr_r,
                &self.cur_lr_g,
                &self.cur_lr_b,
                lr_active,
            );
        }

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
        let mut got_dgf_coeffs = false;
        {
            let outputs = if self.has_bg_ref && self.has_motion_diff {
                let mot_ref = TensorRef::<f32>::from_array_view((
                    [1usize, 1, lh, lw],
                    self.motion_diff.as_slice(),
                ))?;
                let (bg_d_slice, bg_c_slice) = if opts.enable_bg_memory {
                    (
                        self.bg_model.bg_diff.as_slice(),
                        self.bg_model.bg_conf.as_slice(),
                    )
                } else {
                    (self.zero_lr.as_slice(), self.zero_lr.as_slice())
                };
                let bg_diff_ref =
                    TensorRef::<f32>::from_array_view(([1usize, 1, lh, lw], bg_d_slice))?;
                let bg_conf_ref =
                    TensorRef::<f32>::from_array_view(([1usize, 1, lh, lw], bg_c_slice))?;
                self.session.run(ort::inputs![
                    "src" => src_ref,
                    "prev_mask" => prev_ref,
                    "motion_diff" => mot_ref,
                    "bg_diff" => bg_diff_ref,
                    "bg_conf" => bg_conf_ref,
                ])?
            } else if self.has_motion_diff {
                let mot_ref = TensorRef::<f32>::from_array_view((
                    [1usize, 1, lh, lw],
                    self.motion_diff.as_slice(),
                ))?;
                self.session.run(ort::inputs![
                    "src" => src_ref,
                    "prev_mask" => prev_ref,
                    "motion_diff" => mot_ref,
                ])?
            } else {
                self.session.run(ort::inputs![
                    "src" => src_ref,
                    "prev_mask" => prev_ref,
                ])?
            };

            let (_, pha_slice) = outputs["pha"].try_extract_tensor::<f32>()?;
            self.raw_alpha.copy_from_slice(pha_slice);

            if let Some(fgr_val) = outputs.get("fgr") {
                let (_, fgr_slice) = fgr_val.try_extract_tensor::<f32>()?;
                if fgr_slice.len() == self.fgr_buf.len() {
                    self.fgr_buf.copy_from_slice(fgr_slice);
                    has_fgr = true;
                }
            }

            if self.has_dgf_coeffs
                && let (Some(a_val), Some(b_val)) = (outputs.get("dgf_a"), outputs.get("dgf_b"))
            {
                let (_, a_slice) = a_val.try_extract_tensor::<f32>()?;
                let (_, b_slice) = b_val.try_extract_tensor::<f32>()?;
                if a_slice.len() == self.dgf_a_buf.len() && b_slice.len() == self.dgf_b_buf.len() {
                    self.dgf_a_buf.copy_from_slice(a_slice);
                    self.dgf_b_buf.copy_from_slice(b_slice);
                    got_dgf_coeffs = true;
                }
            }

            let (_, next_slice) = outputs["next_mask"].try_extract_tensor::<f32>()?;
            if opts.enable_bg_memory {
                self.bg_model.update_from_mask_in_rect(
                    &self.cur_lr_r,
                    &self.cur_lr_g,
                    &self.cur_lr_b,
                    next_slice,
                    &self.motion_diff,
                    lr_active,
                );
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
                // On V2.3+ models lacking native bg_diff conditioning, break static chair lock-in
                if opts.enable_bg_memory && !self.has_bg_ref {
                    self.bg_model
                        .damp_static_bg_feedback(&mut self.prev_mask, &self.motion_diff);
                }
            }
        }
        let inference_ms = t_inf.elapsed().as_secs_f32() * 1000.0;

        let t_comp = Instant::now();
        self.temporal_filter.apply_in_rect(
            &self.src_buf,
            &self.raw_alpha,
            active_rect,
            opts.temporal_stability,
            opts.motion_sensitivity,
            &mut self.smooth_alpha,
        );

        if opts.enable_blob_pruning {
            self.blob_pruner
                .prune(&mut self.smooth_alpha, mw, mh, lw, lh);
        }

        if opts.enable_guided_filter {
            self.guided_filter
                .apply(&self.src_buf, &mut self.smooth_alpha, mw, mh, 3, 1e-3);
        }

        if opts.edge_smoothness > 0.005 {
            self.edge_smoother.apply(
                &self.src_buf,
                &mut self.smooth_alpha,
                mw,
                mh,
                opts.edge_smoothness,
            );
        }

        let is_1to1 = width == mw
            && height == mh
            && active_rect.x == 0
            && active_rect.y == 0
            && active_rect.w == mw
            && active_rect.h == mh;

        let use_hd_color_line =
            opts.enable_hd_edge_refine && !is_1to1 && (width > mw || height > mh);
        if use_hd_color_line {
            if got_dgf_coeffs {
                self.color_line.load_neural_coeffs(
                    &self.dgf_a_buf,
                    &self.dgf_b_buf,
                    lw,
                    lh,
                    &self.raw_alpha,
                    &self.smooth_alpha,
                    mw,
                    mh,
                );
            } else {
                self.color_line
                    .fit(&self.src_buf, &self.smooth_alpha, mw, mh, 1, 2e-3);
            }
        }
        self.last_has_fgr = has_fgr;
        self.last_use_hd_color_line = use_hd_color_line;

        self.composite_from_cached_state(
            in_pixels,
            width,
            height,
            format,
            active_rect,
            opts,
            virtual_bg,
            true,
            out_pixels,
        )?;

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

    /// Re-composites the most recently processed frame using different `EffectOptions` or
    /// `virtual_bg` WITHOUT re-running ONNX inference or advancing temporal state.
    /// Ideal for multi-panel QA previews and split-screen comparisons.
    #[allow(clippy::too_many_arguments)]
    pub fn recomposite_last_frame(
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
        let active_rect = self.ensure_geometry_luts(width, height);
        self.composite_from_cached_state(
            in_pixels,
            width,
            height,
            format,
            active_rect,
            opts,
            virtual_bg,
            false,
            out_pixels,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn composite_from_cached_state(
        &mut self,
        in_pixels: &[u8],
        width: usize,
        height: usize,
        format: PixelFormat,
        active_rect: RegionRect,
        opts: &EffectOptions,
        virtual_bg: Option<&[u8]>,
        advance_face_tracker: bool,
        out_pixels: &mut [u8],
    ) -> Result<(), MatteError> {
        let expected_len = width * height * 4;
        let mw = self.model_width;
        let mh = self.model_height;
        let lw = self.lr_width;
        let lh = self.lr_height;
        let has_fgr = self.last_has_fgr;
        let beauty_portrait = opts.beauty.has_portrait_pass();
        let beauty_sculpt = opts.beauty.has_sculpt_pass();
        let beauty_finish = opts.beauty.has_finish_pass();
        let is_1to1 = width == mw
            && height == mh
            && active_rect.x == 0
            && active_rect.y == 0
            && active_rect.w == mw
            && active_rect.h == mh;
        let use_hd_color_line =
            opts.enable_hd_edge_refine && self.last_use_hd_color_line && !is_1to1;

        if opts.mode != EffectMode::AlphaOnly && opts.beauty.benefits_from_face_tracker() {
            self.ensure_face_tracker();
            if advance_face_tracker
                && let Some(ft) = self.face_tracker.as_mut()
                && let Err(err) = ft.update(in_pixels, width, height, format)
            {
                tracing::warn!("MezonMatte FaceTracker error: {err}");
            }
        }

        // Pre-compute Zero-BG-Warp Joint Facial Sculpting field (warps BOTH foreground & alpha cleanly!)
        let sculpt_field = if opts.mode != EffectMode::AlphaOnly && beauty_sculpt {
            self.face_tracker
                .as_ref()
                .map(|ft| FaceSculptField::build(ft.masks(), &opts.beauty, width, height))
                .unwrap_or_default()
        } else {
            FaceSculptField::default()
        };
        if sculpt_field.active {
            if self.sculpt_alpha.len() != mw * mh {
                self.sculpt_alpha.resize(mw * mh, 0.0);
            }
            sculpt_field.warp_alpha(
                &self.smooth_alpha,
                mw,
                mh,
                active_rect,
                &mut self.sculpt_alpha,
            );
        }

        let (target_bg, wrap_bg_opt): (&[u8], Option<&[u8]>) = match opts.mode {
            EffectMode::None => (in_pixels, None),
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
                let slice = &self.blurred_bg[..expected_len];
                (slice, Some(slice))
            }
            EffectMode::VirtualBackground => {
                let bg = virtual_bg.ok_or(MatteError::MissingVirtualBackground)?;
                if bg.len() != expected_len {
                    return Err(MatteError::InvalidBufferSize {
                        expected: expected_len,
                        got: bg.len(),
                    });
                }
                let fp = Self::fingerprint_bg(bg, width, height);
                let wrap_slice = if opts.light_wrap > 0.001 {
                    if self.wrap_bg_buf.len() < expected_len || self.wrap_bg_fp != fp {
                        if self.wrap_bg_buf.len() < expected_len {
                            self.wrap_bg_buf.resize(expected_len, 0);
                        }
                        self.blur.process_rgba(
                            bg,
                            width,
                            height,
                            0.92,
                            &mut self.wrap_bg_buf[..expected_len],
                        );
                        self.wrap_bg_fp = fp;
                    }
                    Some(&self.wrap_bg_buf[..expected_len])
                } else {
                    None
                };

                let bg_display = if opts.bg_soft_blur > 0.01 {
                    let sb_bits = opts.bg_soft_blur.clamp(0.0, 1.0).to_bits();
                    if self.soft_vbg_buf.len() < expected_len
                        || self.soft_vbg_fp != fp
                        || self.soft_vbg_strength_bits != sb_bits
                    {
                        if self.soft_vbg_buf.len() < expected_len {
                            self.soft_vbg_buf.resize(expected_len, 0);
                        }
                        self.blur.process_rgba(
                            bg,
                            width,
                            height,
                            opts.bg_soft_blur.clamp(0.0, 1.0),
                            &mut self.soft_vbg_buf[..expected_len],
                        );
                        self.soft_vbg_fp = fp;
                        self.soft_vbg_strength_bits = sb_bits;
                    }
                    &self.soft_vbg_buf[..expected_len]
                } else {
                    bg
                };
                (bg_display, wrap_slice)
            }
            EffectMode::AlphaOnly => {
                let ry0 = active_rect.y as f32;
                let rh = active_rect.h as f32;
                let inv_h = 1.0 / height.max(1) as f32;
                let max_y = mh.saturating_sub(1);
                let (r_idx, b_idx) = match format {
                    PixelFormat::Rgba => (0usize, 2usize),
                    PixelFormat::Bgra => (2usize, 0usize),
                };
                let inv_255 = 1.0f32 / 255.0;
                let cl_smooth_blend =
                    (0.84 - 0.14 * opts.edge_smoothness.clamp(0.0, 1.0)).clamp(0.65, 0.84);
                let cl_max_delta = 0.46 - 0.08 * opts.edge_smoothness.clamp(0.0, 1.0);
                let cl_opt = use_hd_color_line.then(|| self.color_line.as_guide());
                let x_lut = &self.comp_x_lut;

                if is_1to1 {
                    out_pixels
                        .par_chunks_exact_mut(width * 4)
                        .with_min_len(PAR_MIN_ROWS)
                        .enumerate()
                        .for_each(|(y, row)| {
                            let alpha_row = &self.smooth_alpha[y * mw..][..mw];
                            for (x, &a_val) in alpha_row.iter().enumerate().take(width) {
                                let a_u8 = (a_val * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                                let i = x * 4;
                                row[i] = a_u8;
                                row[i + 1] = a_u8;
                                row[i + 2] = a_u8;
                                row[i + 3] = 255;
                            }
                        });
                } else {
                    out_pixels
                        .par_chunks_exact_mut(width * 4)
                        .with_min_len(PAR_MIN_ROWS)
                        .enumerate()
                        .for_each(|(y, row)| {
                            let my = ry0 + ((y as f32 + 0.5) * inv_h) * rh - 0.5;
                            let my0 = (my.floor() as isize).clamp(0, max_y as isize) as usize;
                            let my1 = (my0 + 1).min(max_y);
                            let wy = (my - my0 as f32).clamp(0.0, 1.0);
                            let inv_wy = 1.0 - wy;
                            let row0 = my0 * mw;
                            let row1 = my1 * mw;
                            let a0 = &self.smooth_alpha[row0..row0 + mw];
                            let a1 = &self.smooth_alpha[row1..row1 + mw];
                            let in_row = y * width * 4;

                            for (x, tap) in x_lut.iter().enumerate().take(width) {
                                let wx = tap.w;
                                let inv_wx = 1.0 - wx;
                                let w00 = inv_wy * inv_wx;
                                let w01 = inv_wy * wx;
                                let w10 = wy * inv_wx;
                                let w11 = wy * wx;
                                let bilin = w00 * a0[tap.i0]
                                    + w01 * a0[tap.i1]
                                    + w10 * a1[tap.i0]
                                    + w11 * a1[tap.i1];
                                let a = if let Some(cl) = cl_opt {
                                    if bilin <= 0.005 || bilin >= 0.995 {
                                        bilin
                                    } else {
                                        let i00 = row0 + tap.i0;
                                        let i01 = row0 + tap.i1;
                                        let i10 = row1 + tap.i0;
                                        let i11 = row1 + tap.i1;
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
                                        let bv = w00 * cl.b[i00]
                                            + w01 * cl.b[i01]
                                            + w10 * cl.b[i10]
                                            + w11 * cl.b[i11];
                                        let ipx = in_row + x * 4;
                                        let rf = in_pixels[ipx + r_idx] as f32 * inv_255;
                                        let gf = in_pixels[ipx + 1] as f32 * inv_255;
                                        let bf = in_pixels[ipx + b_idx] as f32 * inv_255;
                                        let guided =
                                            (ar * rf + ag * gf + ab * bf + bv).clamp(0.0, 1.0);
                                        let clamped = guided.clamp(
                                            (bilin - cl_max_delta).max(0.0),
                                            (bilin + cl_max_delta).min(1.0),
                                        );
                                        let t0 = ((bilin - 0.005) / 0.035).clamp(0.0, 1.0);
                                        let s0 = t0 * t0 * (3.0 - 2.0 * t0);
                                        let t1 = ((bilin - 0.96) / 0.035).clamp(0.0, 1.0);
                                        let s1 = 1.0 - t1 * t1 * (3.0 - 2.0 * t1);
                                        bilin + (clamped - bilin) * (cl_smooth_blend * s0 * s1)
                                    }
                                } else {
                                    bilin
                                };
                                let a_u8 = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                                let i = x * 4;
                                row[i] = a_u8;
                                row[i + 1] = a_u8;
                                row[i + 2] = a_u8;
                                row[i + 3] = 255;
                            }
                        });
                }
                return Ok(());
            }
        };

        // Pass A: Pre-Composite Studio Foreground Beauty (skips pure background pixels!)
        let beauty_fg_slice: &[u8] = if beauty_portrait {
            if self.beauty_buf.len() < expected_len {
                self.beauty_buf.resize(expected_len, 0);
            }
            let alpha_ref = AlphaMaskRef {
                alpha: &self.smooth_alpha,
                width: mw,
                height: mh,
                active_rect,
            };
            let fm_opt = self.face_tracker.as_ref().map(|ft| ft.masks());
            self.beauty.apply_portrait(
                in_pixels,
                width,
                height,
                format,
                &opts.beauty,
                Some(alpha_ref),
                fm_opt,
                &mut self.beauty_buf[..expected_len],
            );
            &self.beauty_buf[..expected_len]
        } else {
            in_pixels
        };

        // Pass B: Zero-BG-Warp Foreground Sculpting (applied BEFORE compositing onto clean BG!)
        let fg_ready: &[u8] = if sculpt_field.active {
            if self.sculpt_buf.len() < expected_len {
                self.sculpt_buf.resize(expected_len, 0);
            }
            sculpt_field.warp_rgba(
                beauty_fg_slice,
                width,
                height,
                &mut self.sculpt_buf[..expected_len],
            );
            &self.sculpt_buf[..expected_len]
        } else {
            beauty_fg_slice
        };

        let active_alpha: &[f32] = if sculpt_field.active {
            &self.sculpt_alpha
        } else {
            &self.smooth_alpha
        };

        let harmony = if opts.mode == EffectMode::VirtualBackground && opts.bg_harmonize > 0.005 {
            self.scene_harmonizer.update(
                fg_ready,
                target_bg,
                active_alpha,
                mw,
                mh,
                active_rect,
                width,
                height,
                format,
                opts.bg_harmonize,
            )
        } else {
            SceneHarmony::default()
        };

        let decontam_fgr_opt = if opts.enable_decontam {
            let clean = self.decontaminator.compute(
                &self.src_buf,
                active_alpha,
                has_fgr.then_some(self.fgr_buf.as_slice()),
                mw,
                mh,
                lw,
                lh,
            );
            Some(clean)
        } else {
            None
        };

        let (comp_fg, comp_bg, comp_wrap, fgr_opt) =
            (fg_ready, target_bg, wrap_bg_opt, decontam_fgr_opt);

        if is_1to1 {
            Compositor::composite_1to1_harmonized(
                comp_fg,
                comp_bg,
                comp_wrap,
                active_alpha,
                fgr_opt,
                harmony,
                width,
                height,
                format,
                opts,
                out_pixels,
            );
        } else {
            let cl_opt = use_hd_color_line.then(|| self.color_line.as_guide());
            // Only bypass Color-Line on the lower jaw/chin region shifted by face_slim/chin_sculpt,
            // preserving 100% crisp HD Color-Line upsampling on hair & headphones!
            let skip_cl_roi = sculpt_field
                .has_jaw_shift
                .then_some(sculpt_field.jaw_skip_roi);
            Compositor::composite_with_lut_full(
                comp_fg,
                comp_bg,
                comp_wrap,
                active_alpha,
                fgr_opt,
                cl_opt,
                skip_cl_roi,
                harmony,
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

        // Pass C: Unified Post-Composite Color Filter, .cube 3D LUT, Pro-Mist Glow & Optical Vignette
        if beauty_finish {
            self.beauty
                .apply_finish(out_pixels, width, height, format, &opts.beauty);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_test_model_path() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("MEZON_MATTE_MODEL_PATH") {
            let path = PathBuf::from(p);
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

    #[test]
    fn reject_invalid_model_bytes() {
        let err = MatteEngine::from_memory(b"not an onnx model", MatteConfig::default());
        assert!(err.is_err());
    }

    #[test]
    fn test_v2_onnx_end_to_end() {
        let Some(model_path) = find_test_model_path() else {
            eprintln!("Skipping test_v2_onnx_end_to_end: model not found");
            return;
        };

        let bytes = std::fs::read(&model_path).expect("read mezon_matte_v2_pro.onnx");
        let mut engine = MatteEngine::from_memory(&bytes, MatteConfig::default())
            .expect("Failed to load mezon_matte_v2_pro.onnx from memory");
        assert_eq!(engine.model_dims(), (640, 360));
        assert_eq!(engine.lr_dims(), (320, 180));

        let file_engine = MatteEngine::new(&model_path, MatteConfig::default())
            .expect("Failed to load mezon_matte_v2_pro.onnx from file");
        assert_eq!(file_engine.model_dims(), (640, 360));
        drop(file_engine);

        for (w, h, fmt) in [
            (640, 360, PixelFormat::Bgra),
            (1280, 720, PixelFormat::Rgba),
            (640, 480, PixelFormat::Bgra),
        ] {
            let input = vec![128u8; w * h * 4];
            let mut output = vec![0u8; w * h * 4];
            let opts = EffectOptions::default();

            for _ in 0..8 {
                engine
                    .process_frame(&input, w, h, fmt, &opts, None, &mut output)
                    .expect("Frame processing failed");
            }
            let st = engine.stats();
            assert!(st.inference_ms > 0.0 && st.total_ms.is_finite());
        }
    }

    #[test]
    fn test_temporal_filter_damps_static_flicker_and_releases_on_rgb_motion() {
        let (w, h) = (8, 8);
        let n = w * h;
        let mut tf = TemporalAlphaFilter::new(w, h);
        let static_rgb = vec![0.5f32; 3 * n];
        let mut out = vec![0.0f32; n];

        let alpha0 = vec![0.0f32; n];
        tf.apply(&static_rgb, &alpha0, 0.65, 24.0, &mut out);
        assert!((out[0] - 0.0).abs() < 1e-5);

        let noisy_static_rgb = vec![0.51f32; 3 * n];
        let flicker_alpha = vec![0.9f32; n];
        tf.apply(&noisy_static_rgb, &flicker_alpha, 0.65, 24.0, &mut out);
        assert!(
            out[0] < 0.35,
            "Expected static flicker damped (<0.35), got {}",
            out[0]
        );

        let mut moving_rgb = vec![0.75f32; 3 * n];
        let center = 4 * w + 4;
        moving_rgb[center] = 0.505;
        moving_rgb[n + center] = 0.505;
        moving_rgb[2 * n + center] = 0.505;
        tf.apply(&moving_rgb, &flicker_alpha, 0.65, 24.0, &mut out);
        assert!(
            out[center] > 0.85,
            "Expected 7x7 dilated RGB motion release (>0.85), got {}",
            out[center]
        );
    }

    #[test]
    fn test_temporal_filter_ae_compensation_and_fast_chair_release() {
        let (w, h) = (32, 32);
        let n = w * h;
        let mut tf = TemporalAlphaFilter::new(w, h);
        let base_rgb = vec![0.35f32; 3 * n];
        let mut out = vec![0.0f32; n];

        // Frame 0: clean background (alpha=0.0) everywhere
        let alpha0 = vec![0.0f32; n];
        tf.apply(&base_rgb, &alpha0, 0.70, 24.0, &mut out);

        // Frame 1: global webcam Auto-Exposure jump (+0.18 across whole frame) + chair flicker to 0.8
        let ae_jump_rgb = vec![0.53f32; 3 * n];
        let mut flicker = vec![0.0f32; n];
        flicker[0] = 0.8;
        tf.apply(&ae_jump_rgb, &flicker, 0.70, 24.0, &mut out);
        assert!(
            out[0] < 0.30,
            "AE compensation must preserve static chair damping (<0.30), got {}",
            out[0]
        );

        // Frame 2: neural model corrects chair back to 0.0 on static RGB -> asymmetric release
        // should drop the ghost well below symmetric 0.70 * prev (~0.17 -> <0.08)!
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
    fn test_masked_blur_blocks_foreground_halo_bleed() {
        let (w, h) = (64, 64);
        // Bright white person in center (x in 20..44, y in 20..44) over dark blue background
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

        // Check pixel 2px outside the bright foreground edge (x=18, y=32):
        // Unmasked bleeds bright white; masked must stay near background R=20!
        let probe = (32 * w + 18) * 4;
        assert!(
            masked[probe] < 45 && masked[probe] < unmasked[probe],
            "Masked blur should suppress FG halo bleed: masked_r={}, unmasked_r={}",
            masked[probe],
            unmasked[probe]
        );
    }

    #[test]
    fn test_43_letterbox_neutral_padding_and_prev_mask_zeroing() {
        let Some(model_path) = find_test_model_path() else {
            return;
        };
        let mut engine = MatteEngine::new(&model_path, MatteConfig::default())
            .expect("Failed to load mezon_matte_v2_pro.onnx");
        // Bright red 640x480 (4:3) input -> centered 480x360 active_rect inside 640x360
        let (w, h) = (640, 480);
        let mut input = vec![0u8; w * h * 4];
        for i in (0..input.len()).step_by(4) {
            input[i] = 255;
            input[i + 3] = 255;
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
        // Left margin (x=10, y=180) must be neutral ImageNet mean, NOT edge-replicated red!
        let left_idx = 180 * 640 + 10;
        assert!((engine.src_buf[left_idx] - PAD_R).abs() < 1e-4);
        assert!((engine.src_buf[plane + left_idx] - PAD_G).abs() < 1e-4);
        assert!((engine.src_buf[2 * plane + left_idx] - PAD_B).abs() < 1e-4);
        // Active center (x=320, y=180) must be red (1.0, 0.0, 0.0)
        let center_idx = 180 * 640 + 320;
        assert!((engine.src_buf[center_idx] - 1.0).abs() < 1e-3);
        assert!(engine.src_buf[plane + center_idx] < 1e-3);
    }

    #[test]
    fn test_phase1_decontam_eliminates_white_wall_fringe_halo() {
        let (mw, mh) = (32, 32);
        let (lw, lh) = (16, 16);
        let n = mw * mh;
        // Dark subject (RGB=0.08) on left half, bright white wall (RGB=0.95) on right half
        let mut src = vec![0.0f32; 3 * n];
        let mut alpha = vec![0.0f32; n];
        for y in 0..mh {
            for x in 0..mw {
                let i = y * mw + x;
                let (rgb, a) = if x < 14 {
                    (0.08, 1.0)
                } else if x == 14 {
                    (0.45, 0.55)
                } else if x == 15 {
                    (0.82, 0.15) // contaminated white-wall outer fringe!
                } else {
                    (0.95, 0.0)
                };
                src[i] = rgb;
                src[n + i] = rgb;
                src[2 * n + i] = rgb;
                alpha[i] = a;
            }
        }
        let mut dec = ForegroundDecontaminator::new();
        let clean = dec.compute(&src, &alpha, None, mw, mh, lw, lh);
        let fringe_idx = 16 * mw + 15;
        // Clean extrapolated foreground color at x=15 (alpha=0.15) must be pulled strongly toward dark subject!
        assert!(
            clean[fringe_idx] < 0.35,
            "Expected dark extrapolated foreground on white-wall fringe (<0.35), got {}",
            clean[fringe_idx]
        );
    }

    #[test]
    fn test_phase1_blob_pruner_drops_tiny_artifact_keeps_two_people() {
        let (mw, mh) = (64, 64);
        let (lw, lh) = (32, 32);
        let mut alpha = vec![0.0f32; mw * mh];
        // Main person (20x40)
        for y in 20..60 {
            for x in 6..26 {
                alpha[y * mw + x] = 1.0;
            }
        }
        // Second person (16x36)
        for y in 24..60 {
            for x in 38..54 {
                alpha[y * mw + x] = 1.0;
            }
        }
        // Tiny floating background guitar/wall artifact (4x4 near top-left)
        for y in 4..8 {
            for x in 4..8 {
                alpha[y * mw + x] = 0.85;
            }
        }
        let mut pruner = BlobPruner::new();
        pruner.prune(&mut alpha, mw, mh, lw, lh);
        assert!(
            alpha[40 * mw + 16] > 0.95,
            "Primary person must remain intact"
        );
        assert!(
            alpha[40 * mw + 46] > 0.95,
            "Second person must remain intact"
        );
        assert!(
            alpha[6 * mw + 6] < 0.20,
            "Tiny detached floating blob must be suppressed, got {}",
            alpha[6 * mw + 6]
        );
    }

    #[test]
    fn test_phase1_adaptive_bg_learns_chair_and_resets_on_pan() {
        let (lw, lh) = (32, 18);
        let n = lw * lh;
        let mut bgm = AdaptiveBackgroundModel::new(lw, lh);
        let room_r = vec![0.40f32; n];
        let room_g = vec![0.42f32; n];
        let room_b = vec![0.45f32; n];
        let zero_mask = vec![0.0f32; n];
        let zero_mot = vec![0.0f32; n];

        for _ in 0..15 {
            bgm.prepare_inputs(&room_r, &room_g, &room_b);
            bgm.update_from_mask(&room_r, &room_g, &room_b, &zero_mask, &zero_mot);
        }
        assert!(
            bgm.bg_conf[0] > 0.9,
            "Static room should reach high bg_conf"
        );

        // Break static chair lock-in on uncertain prev_mask matching static room
        let mut prev_mask = vec![0.65f32; n];
        bgm.prepare_inputs(&room_r, &room_g, &room_b);
        bgm.damp_static_bg_feedback(&mut prev_mask, &zero_mot);
        assert!(
            prev_mask[0] < 0.40,
            "Static confirmed background must damp uncertain prev_mask lock-in"
        );

        // Sudden camera pan / room change must auto-decay bg_conf
        let panned_r = vec![0.85f32; n];
        let panned_g = vec![0.15f32; n];
        let panned_b = vec![0.10f32; n];
        bgm.prepare_inputs(&panned_r, &panned_g, &panned_b);
        assert!(
            bgm.bg_conf[0] < 0.50,
            "Camera pan must auto-decay bg_conf, got {}",
            bgm.bg_conf[0]
        );
    }

    #[test]
    fn test_phase1_color_line_upsampler_sharpens_hd_edge() {
        let (mw, mh) = (32, 16);
        let (w, h) = (64, 32);
        let n = mw * mh;
        let mut src_chw = vec![0.0f32; 3 * n];
        let mut alpha = vec![0.0f32; n];
        for y in 0..mh {
            for x in 0..mw {
                let i = y * mw + x;
                let is_fg = x < 16;
                let v = if is_fg { 0.1 } else { 0.9 };
                src_chw[i] = v;
                src_chw[n + i] = v;
                src_chw[2 * n + i] = v;
                // Slightly blurred transition across x=15..16
                alpha[i] = if x < 15 {
                    1.0
                } else if x == 15 {
                    0.75
                } else if x == 16 {
                    0.25
                } else {
                    0.0
                };
            }
        }
        let mut cl = ColorLineUpsampler::new();
        cl.fit(&src_chw, &alpha, mw, mh, 1, 2e-3);

        let mut in_fg = vec![0u8; w * h * 4];
        let in_bg = vec![20u8; w * h * 4]; // dark virtual bg
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let v = if x < 32 { 25u8 } else { 235u8 }; // sharp HD step at x=32!
                in_fg[i] = v;
                in_fg[i + 1] = v;
                in_fg[i + 2] = v;
                in_fg[i + 3] = 255;
            }
        }
        let mut x_lut = Vec::new();
        let rect = RegionRect {
            x: 0,
            y: 0,
            w: mw,
            h: mh,
        };
        Compositor::build_x_lut(w, mw, rect, &mut x_lut);
        let opts = EffectOptions {
            mode: EffectMode::VirtualBackground,
            light_wrap: 0.0,
            enable_decontam: false,
            ..Default::default()
        };
        let mut out_bilin = vec![0u8; w * h * 4];
        let mut out_cl = vec![0u8; w * h * 4];
        Compositor::composite_with_lut_ex(
            &in_fg,
            &in_bg,
            None,
            &alpha,
            None,
            None,
            mw,
            mh,
            rect,
            &x_lut,
            w,
            h,
            PixelFormat::Rgba,
            &opts,
            &mut out_bilin,
        );
        Compositor::composite_with_lut_ex(
            &in_fg,
            &in_bg,
            None,
            &alpha,
            None,
            Some(cl.as_guide()),
            mw,
            mh,
            rect,
            &x_lut,
            w,
            h,
            PixelFormat::Rgba,
            &opts,
            &mut out_cl,
        );
        // Right outside the sharp HD edge (x=32, white wall pixel): ColorLine must bleed far less white!
        let px = (16 * w + 32) * 4;
        assert!(
            out_cl[px] < out_bilin[px],
            "ColorLine HD upsampler should reduce white wall bleed on x=32: cl={} vs bilin={}",
            out_cl[px],
            out_bilin[px]
        );
    }

    #[test]
    fn test_review_43_padding_does_not_dilute_temporal_ae_or_motion_mean() {
        // 4:3 active region inside 64x36 plane: x=8..56 (75% active, 25% constant gray padding)
        let (w, h) = (64, 36);
        let n = w * h;
        let rect = RegionRect {
            x: 8,
            y: 0,
            w: 48,
            h: 36,
        };
        let mut tf = TemporalAlphaFilter::new(w, h);
        let mut frame0 = vec![0.45f32; 3 * n];
        let mut frame1 = vec![0.45f32; 3 * n];
        for y in 0..h {
            for x in rect.x..(rect.x + rect.w) {
                let i = y * w + x;
                // Active region undergoes a +0.20 global webcam AE surge while padding stays constant 0.45
                frame0[i] = 0.30;
                frame0[n + i] = 0.30;
                frame0[2 * n + i] = 0.30;
                frame1[i] = 0.50;
                frame1[n + i] = 0.50;
                frame1[2 * n + i] = 0.50;
            }
        }
        let alpha0 = vec![0.0f32; n];
        let mut flicker = vec![0.0f32; n];
        // Place flicker right on the 4:3 border (x=8) AND interior (x=32) to test both AE accuracy and border dilation
        flicker[18 * w + 8] = 0.80;
        flicker[18 * w + 32] = 0.80;

        let mut out = vec![0.0f32; n];
        tf.apply_in_rect(&frame0, &alpha0, rect, 0.75, 24.0, &mut out);
        tf.apply_in_rect(&frame1, &flicker, rect, 0.75, 24.0, &mut out);

        // If 25% gray padding diluted AE by 0.25x, residual would be 0.05 > NOISE_FLOOR (0.025),
        // releasing keep_w from 0.75 down to 0.41 (out ~ 0.47). With active_rect masking, residual is 0.0 -> out = 0.20!
        assert!(
            out[18 * w + 32] < 0.25,
            "4:3 padding must not dilute interior AE compensation (got {:.3})",
            out[18 * w + 32]
        );
        assert!(
            out[18 * w + 8] < 0.25,
            "4:3 padding must not bleed AE delta across active border (got {:.3})",
            out[18 * w + 8]
        );
    }

    #[test]
    fn test_review_resolution_change_resets_temporal_filter_and_43_motion_mean() {
        let Some(model_path) = find_test_model_path() else {
            return;
        };
        let mut engine = MatteEngine::new(&model_path, MatteConfig::default()).unwrap();
        let (mw, mh) = engine.model_dims();
        let n = mw * mh;

        // Seed geometry for 640x360 and prime temporal_filter with a bright silhouette (alpha=1.0)
        let _ = engine.ensure_geometry_luts(640, 360);
        let dummy_src = vec![0.5f32; 3 * n];
        let solid_alpha = vec![1.0f32; n];
        let mut out = vec![0.0f32; n];
        engine
            .temporal_filter
            .apply(&dummy_src, &solid_alpha, 0.80, 24.0, &mut out);
        assert!((out[0] - 1.0).abs() < 1e-5);

        // Switch camera aspect/resolution to 4:3 (640x480) -> ensure_geometry_luts must reset temporal_filter
        let rect_43 = engine.ensure_geometry_luts(640, 480);

        // Next call with zero raw_alpha must output exact 0.0 (no 0.80 bleed from previous 16:9 silhouette!)
        let zero_alpha = vec![0.0f32; n];
        engine.temporal_filter.apply_in_rect(
            &dummy_src,
            &zero_alpha,
            rect_43,
            0.80,
            24.0,
            &mut out,
        );
        assert!(
            out[0] < 1e-5,
            "Resolution/aspect change must reset temporal_filter so old silhouette never bleeds (got {:.4})",
            out[0]
        );

        // Verify 4:3 global AE jump (+60/255 = +0.235) produces ZERO false motion_diff inside active_rect
        let frame_dark = vec![70u8; 640 * 480 * 4];
        let frame_bright = vec![130u8; 640 * 480 * 4];
        let r0 = engine.preprocess_letterbox(&frame_dark, 640, 480, PixelFormat::Rgba);
        engine.update_motion_diff(r0);
        let r1 = engine.preprocess_letterbox(&frame_bright, 640, 480, PixelFormat::Rgba);
        engine.update_motion_diff(r1);
        let max_mot = engine.motion_diff.iter().copied().fold(0.0f32, f32::max);
        assert!(
            max_mot < 1e-4,
            "4:3 padding must not dilute motion_diff spatial mean on global AE surge (max_mot={:.4})",
            max_mot
        );
    }

    #[test]
    fn test_beauty_and_smooth_virtual_background_end_to_end() {
        use crate::beauty::{BeautyOptions, BeautyPreset};

        let Some(model_path) = find_test_model_path() else {
            return;
        };
        let mut engine = MatteEngine::new(&model_path, MatteConfig::default()).unwrap();
        let (w, h) = (320, 180);
        let mut input = vec![0u8; w * h * 4];
        let mut bg = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                // Warm skin-colored oval in center over bright room wall
                let dx = (x as f32 - 160.0) / 55.0;
                let dy = (y as f32 - 90.0) / 70.0;
                if dx * dx + dy * dy < 1.0 {
                    input[i] = 198;
                    input[i + 1] = 158;
                    input[i + 2] = 132;
                } else {
                    input[i] = 230;
                    input[i + 1] = 230;
                    input[i + 2] = 225;
                }
                input[i + 3] = 255;

                bg[i] = 40;
                bg[i + 1] = 65;
                bg[i + 2] = 95;
                bg[i + 3] = 255;
            }
        }
        let mut out = vec![0u8; w * h * 4];

        // 1. Beauty-only fast path (EffectMode::None) skips matting ONNX completely
        let opts_beauty_only = EffectOptions {
            mode: EffectMode::None,
            beauty: BeautyOptions::from_preset(BeautyPreset::GlassSkin),
            ..Default::default()
        };
        engine
            .process_frame(
                &input,
                w,
                h,
                PixelFormat::Rgba,
                &opts_beauty_only,
                None,
                &mut out,
            )
            .expect("Beauty-only fast path failed");
        assert_eq!(engine.stats().inference_ms, 0.0);
        assert_ne!(out, input);

        // 2. Smooth Virtual Background + GlassSkin Beauty combined
        let opts_vbg_beauty = EffectOptions {
            mode: EffectMode::VirtualBackground,
            edge_smoothness: 0.55,
            bg_soft_blur: 0.12,
            bg_harmonize: 0.22,
            light_wrap: 0.22,
            beauty: BeautyOptions::from_preset(BeautyPreset::GlassSkin),
            ..Default::default()
        };
        engine
            .process_frame(
                &input,
                w,
                h,
                PixelFormat::Rgba,
                &opts_vbg_beauty,
                Some(&bg),
                &mut out,
            )
            .expect("Smooth VBG + GlassSkin failed");
        assert!(engine.stats().inference_ms > 0.0);
        assert_ne!(out, input);
    }

    #[test]
    fn test_edge_alpha_smoother_smooths_jagged_boundary_leaves_solid_intact() {
        let (w, h) = (32, 32);
        let n = w * h;
        let src = vec![0.5f32; 3 * n];
        let mut alpha = vec![0.0f32; n];
        // Jagged 1px alternating notch along x=16 boundary
        for y in 0..h {
            let cut = if y % 2 == 0 { 16 } else { 15 };
            for x in 0..cut {
                alpha[y * w + x] = 1.0;
            }
        }
        let mut smoother = EdgeAlphaSmoother::new();
        smoother.apply(&src, &mut alpha, w, h, 0.65);
        // Solid interior (x=4) and solid background (x=28) remain untouched!
        assert_eq!(alpha[16 * w + 4], 1.0);
        assert_eq!(alpha[16 * w + 28], 0.0);
        // Jagged boundary pixel (x=15, y=17) gets smoothly anti-aliased into (0.1..0.9)!
        let edge_a = alpha[17 * w + 15];
        assert!(
            edge_a > 0.15 && edge_a < 0.85,
            "Expected jagged boundary smoothed into (0.15..0.85), got {edge_a}"
        );
    }
}
