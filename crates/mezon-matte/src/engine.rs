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
    /// (`0.0` = stateless, `1.0` = full feedback default for retrained V2 models;
    /// lower e.g. `0.70` only if using legacy pre-fix weights with sticky background ghosts).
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
            prev_mask_decay: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PreprocXTap {
    x0_b: usize,
    x1_b: usize,
    wx: f32,
}

/// MezonMatte V2 Native Desktop Matting Engine.
pub struct MatteEngine {
    session: Session,
    backend: HardwareBackend,
    prev_mask_decay: f32,

    // Auto-detected static model geometry
    model_width: usize,
    model_height: usize,
    lr_width: usize,
    lr_height: usize,

    // Pre-allocated zero-copy neural I/O buffers (zero per-frame allocations)
    src_buf: Vec<f32>,
    prev_mask: Vec<f32>,
    raw_alpha: Vec<f32>,
    smooth_alpha: Vec<f32>,
    fgr_buf: Vec<f32>,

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
            threads = config.num_threads.max(1),
            "MezonMatte V2 initialized"
        );

        let hr_pixels = model_width * model_height;
        let lr_pixels = lr_width * lr_height;

        let prev_mask_decay = config.prev_mask_decay.clamp(0.0, 1.0);
        Ok(Self {
            session,
            backend: active_backend,
            prev_mask_decay,
            model_width,
            model_height,
            lr_width,
            lr_height,
            src_buf: vec![0.0f32; 3 * hr_pixels],
            prev_mask: vec![0.0f32; lr_pixels],
            raw_alpha: vec![0.0f32; hr_pixels],
            smooth_alpha: vec![0.0f32; hr_pixels],
            fgr_buf: vec![0.0f32; 3 * hr_pixels],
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

    /// Resets `prev_mask` and temporal smoothing buffers (call on camera switch / scene cut).
    pub fn reset(&mut self) {
        self.prev_mask.fill(0.0);
        self.raw_alpha.fill(0.0);
        self.smooth_alpha.fill(0.0);
        self.temporal_filter.reset();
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
        active_rect
    }

    /// Aspect-preserving letterbox (fit-inside with edge-clamp padding) into planar CHW f32 `[0, 1]`.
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

        if scale_x > 1.8 || scale_y > 1.8 {
            // Area / box average downsampling prevents high-frequency shimmer on 720p/1080p webcams
            r_plane
                .par_chunks_exact_mut(mw)
                .zip(g_plane.par_chunks_exact_mut(mw))
                .zip(b_plane.par_chunks_exact_mut(mw))
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(|(my, ((r_row, g_row), b_row))| {
                    let ay = my.saturating_sub(pad_y).min(active_h - 1);
                    let sy0 = ((ay as f32 * scale_y) as usize).min(max_sy);
                    let sy1 =
                        ((((ay + 1) as f32 * scale_y).ceil() as usize).max(sy0 + 1)).min(src_h);
                    let ny = sy1 - sy0;

                    for mx in 0..mw {
                        let ax = mx.saturating_sub(pad_x).min(active_w - 1);
                        let sx0 = ((ax as f32 * scale_x) as usize).min(max_sx);
                        let sx1 =
                            ((((ax + 1) as f32 * scale_x).ceil() as usize).max(sx0 + 1)).min(src_w);
                        let count = (ny * (sx1 - sx0)) as f32;
                        let inv_norm = inv_255 / count;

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
                    let ay = my.saturating_sub(pad_y).min(active_h - 1);
                    let fy = ((ay as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(max_sy);
                    let wy = fy - y0 as f32;
                    let inv_wy = 1.0 - wy;

                    let srow0 = &in_pixels[y0 * row_bytes..][..row_bytes];
                    let srow1 = &in_pixels[y1 * row_bytes..][..row_bytes];

                    for (mx, tap) in x_lut.iter().enumerate() {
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

        // 2. Zero-copy ONNX Runtime inference: (src, prev_mask) -> (pha, fgr, next_mask)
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
            let outputs = self.session.run(ort::inputs![
                "src" => src_ref,
                "prev_mask" => prev_ref,
            ])?;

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
            if (decay - 1.0).abs() < 1e-4 {
                self.prev_mask.copy_from_slice(next_slice);
            } else if decay <= 1e-4 {
                self.prev_mask.fill(0.0);
            } else {
                for (dst, &src) in self.prev_mask.iter_mut().zip(next_slice.iter()) {
                    *dst = (src * decay).clamp(0.0, 1.0);
                }
            }
        }
        let inference_ms = t_inf.elapsed().as_secs_f32() * 1000.0;

        // 3. Motion-adaptive temporal EMA + optional Fast Guided Filter (for `lite` models)
        let t_comp = Instant::now();
        self.temporal_filter.apply(
            &self.src_buf,
            &self.raw_alpha,
            opts.temporal_stability,
            opts.motion_sensitivity,
            &mut self.smooth_alpha,
        );

        if opts.enable_guided_filter {
            self.guided_filter
                .apply(&self.src_buf, &mut self.smooth_alpha, mw, mh, 3, 1e-3);
        }

        // 4. Prepare background or return alpha visualization
        let target_bg = match opts.mode {
            EffectMode::None => in_pixels,
            EffectMode::Blur { strength } => {
                if self.blurred_bg.len() < expected_len {
                    self.blurred_bg.resize(expected_len, 0);
                }
                self.blur.process_rgba(
                    in_pixels,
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

        // 5. High-fidelity alpha compositing (1:1 direct or cached-LUT scaled)
        let fgr_opt = has_fgr.then_some(self.fgr_buf.as_slice());
        if width == mw
            && height == mh
            && active_rect.x == 0
            && active_rect.y == 0
            && active_rect.w == mw
            && active_rect.h == mh
        {
            Compositor::composite_1to1(
                in_pixels,
                target_bg,
                &self.smooth_alpha,
                fgr_opt,
                width,
                height,
                format,
                opts,
                out_pixels,
            );
        } else {
            Compositor::composite_with_lut(
                in_pixels,
                target_bg,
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
                "[MezonMatte V2.1 Pro FP32 {}x{} {:?}] inf={:.2}ms | comp={:.2}ms | total={:.2}ms ({:.1} FPS)",
                w,
                h,
                fmt,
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
}
