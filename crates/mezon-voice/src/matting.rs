mod model;

use std::path::{Path, PathBuf};

use mezon_matte::{
    BeautyFilter, BeautyOptions, BeautyPreset, ColorFilter, DualKawaseBlur, EffectMode,
    EffectOptions, EngineStats, FaceSculptField, FaceTracker, HardwareBackend, MatteConfig,
    MatteEngine, PixelFormat,
};
use serde::{Deserialize, Serialize};

pub use model::{
    DEFAULT_FACE_DETECTOR_URL, DEFAULT_FACE_LANDMARKS_URL, DEFAULT_MODEL_URL, FACE_DETECTOR_FILE,
    FACE_LANDMARKS_FILE, MODEL_FILE, prefetch_face_models, prefetch_model,
};

pub const MATTE_WIDTH: usize = 640;
pub const MATTE_HEIGHT: usize = 360;

const DEFAULT_BLUR_STRENGTH: f32 = 0.75;
const FAIL_CLOSED_BLUR_STRENGTH: f32 = 1.0;

static BG1_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg1.png");
static BG2_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg2.png");
static BG3_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg3.png");
static BG4_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg4.png");
static BG5_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg5.png");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VirtualBackgroundMode {
    #[default]
    None,
    Blur,
    Bg1,
    Bg2,
    Bg3,
    Bg4,
    Bg5,
    Custom(PathBuf),
}

impl VirtualBackgroundMode {
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn is_blur(&self) -> bool {
        matches!(self, Self::Blur)
    }

    pub fn custom_path(&self) -> Option<&Path> {
        match self {
            Self::Custom(path) => Some(path.as_path()),
            _ => None,
        }
    }
}

/// Curated studio portrait beauty presets persisted in Mezon Desktop settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BeautyPresetMode {
    #[default]
    Off,
    Natural,
    Studio,
    GlassSkin,
    Glamour,
    Cinema,
    Crisp,
}

impl BeautyPresetMode {
    pub const ALL: [BeautyPresetMode; 7] = [
        Self::Off,
        Self::Natural,
        Self::Studio,
        Self::GlassSkin,
        Self::Glamour,
        Self::Cinema,
        Self::Crisp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Natural => "Natural",
            Self::Studio => "Studio",
            Self::GlassSkin => "Glass Skin",
            Self::Glamour => "Glamour",
            Self::Cinema => "Cinema",
            Self::Crisp => "Crisp",
        }
    }

    pub fn to_matte_preset(self) -> BeautyPreset {
        match self {
            Self::Off => BeautyPreset::Off,
            Self::Natural => BeautyPreset::Natural,
            Self::Studio => BeautyPreset::Studio,
            Self::GlassSkin => BeautyPreset::GlassSkin,
            Self::Glamour => BeautyPreset::Glamour,
            Self::Cinema => BeautyPreset::Cinema,
            Self::Crisp => BeautyPreset::Crisp,
        }
    }
}

/// Skin-protected studio & cinematic color-grading filters persisted in Mezon Desktop settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BeautyFilterMode {
    #[default]
    None,
    CleanStudio,
    CreamyMilk,
    RosePeach,
    FujifilmClassic,
    KodakPortra,
    GoldenHour,
    TealOrange,
    NordicCool,
    CyberNeon,
    Vintage70s,
    MoodyDark,
    LeicaMono,
    NoirFilm,
}

impl BeautyFilterMode {
    pub const ALL: [BeautyFilterMode; 14] = [
        Self::None,
        Self::CleanStudio,
        Self::CreamyMilk,
        Self::RosePeach,
        Self::FujifilmClassic,
        Self::KodakPortra,
        Self::GoldenHour,
        Self::TealOrange,
        Self::NordicCool,
        Self::CyberNeon,
        Self::Vintage70s,
        Self::MoodyDark,
        Self::LeicaMono,
        Self::NoirFilm,
    ];

    pub fn label(self) -> &'static str {
        self.to_matte_filter().name()
    }

    pub fn to_matte_filter(self) -> ColorFilter {
        match self {
            Self::None => ColorFilter::None,
            Self::CleanStudio => ColorFilter::CleanStudio,
            Self::CreamyMilk => ColorFilter::CreamyMilk,
            Self::RosePeach => ColorFilter::RosePeach,
            Self::FujifilmClassic => ColorFilter::FujifilmClassic,
            Self::KodakPortra => ColorFilter::KodakPortra,
            Self::GoldenHour => ColorFilter::GoldenHour,
            Self::TealOrange => ColorFilter::TealOrange,
            Self::NordicCool => ColorFilter::NordicCool,
            Self::CyberNeon => ColorFilter::CyberNeon,
            Self::Vintage70s => ColorFilter::Vintage70s,
            Self::MoodyDark => ColorFilter::MoodyDark,
            Self::LeicaMono => ColorFilter::LeicaMono,
            Self::NoirFilm => ColorFilter::NoirFilm,
        }
    }
}

fn default_beauty_intensity() -> f32 {
    1.0
}

/// User-facing studio beauty & color-filter configuration shared across store, voice, and camera.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeautySettings {
    pub preset: BeautyPresetMode,
    /// Optional color look override (`None` = use the selected preset's default color look).
    pub color_filter: Option<BeautyFilterMode>,
    /// Master intensity multiplier (`0.0..=1.5`, default `1.0`).
    #[serde(default = "default_beauty_intensity")]
    pub intensity: f32,
}

impl Default for BeautySettings {
    fn default() -> Self {
        Self {
            preset: BeautyPresetMode::Off,
            color_filter: None,
            intensity: 1.0,
        }
    }
}

impl BeautySettings {
    pub fn from_preset(preset: BeautyPresetMode) -> Self {
        Self {
            preset,
            color_filter: None,
            intensity: 1.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.preset != BeautyPresetMode::Off
            || self
                .color_filter
                .is_some_and(|filter| filter != BeautyFilterMode::None)
    }

    pub fn effective_filter(&self) -> BeautyFilterMode {
        if let Some(filter) = self.color_filter {
            return filter;
        }
        match self.preset {
            BeautyPresetMode::Off | BeautyPresetMode::Natural | BeautyPresetMode::Crisp => {
                BeautyFilterMode::None
            }
            BeautyPresetMode::Studio | BeautyPresetMode::GlassSkin => BeautyFilterMode::CleanStudio,
            BeautyPresetMode::Glamour => BeautyFilterMode::RosePeach,
            BeautyPresetMode::Cinema => BeautyFilterMode::KodakPortra,
        }
    }

    pub fn to_matte_options(&self) -> BeautyOptions {
        let mut opts = BeautyOptions::from_preset(self.preset.to_matte_preset());
        opts.intensity = self.intensity.clamp(0.0, 1.5);
        if let Some(filter) = self.color_filter {
            opts.color_filter = filter.to_matte_filter();
            if filter == BeautyFilterMode::None {
                opts.filter_strength = 0.0;
            } else {
                opts.filter_strength = 0.85;
                opts.enabled = true;
            }
        }
        if opts.color_filter != ColorFilter::None {
            opts.filter_strength = (opts.filter_strength * opts.intensity).clamp(0.0, 1.0);
        }
        opts
    }
}

fn decode_and_scale_bgra(
    bytes: &[u8],
    target_w: u32,
    target_h: u32,
) -> Result<Vec<u8>, image::ImageError> {
    let img = image::load_from_memory(bytes)?;
    let scaled = img.resize_to_fill(target_w, target_h, image::imageops::FilterType::Triangle);
    let rgba = scaled.to_rgba8();
    let mut bgra = Vec::with_capacity((target_w * target_h * 4) as usize);
    for px in rgba.as_raw().chunks_exact(4) {
        bgra.push(px[2]); // B
        bgra.push(px[1]); // G
        bgra.push(px[0]); // R
        bgra.push(255); // Opaque virtual background
    }
    Ok(bgra)
}

/// Lazily decodes and caches only the built-in background(s) actually selected at the active
/// camera resolution (5x faster first-click switch and 5x less RAM vs decoding all 5 upfront).
pub struct PreloadedBackgrounds {
    slots: [Option<Vec<u8>>; 5],
    pub width: u32,
    pub height: u32,
}

impl PreloadedBackgrounds {
    pub fn new(target_w: u32, target_h: u32) -> Self {
        Self {
            slots: [None, None, None, None, None],
            width: target_w,
            height: target_h,
        }
    }

    pub fn load_scaled(target_w: u32, target_h: u32) -> Self {
        Self::new(target_w, target_h)
    }

    fn slot_info(mode: &VirtualBackgroundMode) -> Option<(usize, &'static [u8])> {
        match mode {
            VirtualBackgroundMode::Bg1 => Some((0, BG1_BYTES)),
            VirtualBackgroundMode::Bg2 => Some((1, BG2_BYTES)),
            VirtualBackgroundMode::Bg3 => Some((2, BG3_BYTES)),
            VirtualBackgroundMode::Bg4 => Some((3, BG4_BYTES)),
            VirtualBackgroundMode::Bg5 => Some((4, BG5_BYTES)),
            _ => None,
        }
    }

    pub fn ensure_mode(&mut self, mode: &VirtualBackgroundMode) {
        let Some((idx, bytes)) = Self::slot_info(mode) else {
            return;
        };
        if self.slots[idx].is_some() {
            return;
        }
        let bgra = match decode_and_scale_bgra(bytes, self.width, self.height) {
            Ok(bgra) => bgra,
            Err(e) => {
                tracing::warn!("failed to decode vtbg image: {e}");
                vec![128; (self.width * self.height * 4) as usize]
            }
        };
        self.slots[idx] = Some(bgra);
    }

    pub fn get_bgra(&self, mode: &VirtualBackgroundMode) -> Option<&[u8]> {
        let (idx, _) = Self::slot_info(mode)?;
        self.slots[idx].as_deref()
    }
}

struct CachedCustomBg {
    path: PathBuf,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

pub struct MezonMatteProcessor {
    engine: Option<MatteEngine>,
    engine_generation: u64,
    failed_generation: Option<u64>,
    engine_face_generation: u64,
    engine_state_dirty: bool,
    standalone_state_dirty: bool,
    cached_bg: Option<PreloadedBackgrounds>,
    cached_custom_bg: Option<CachedCustomBg>,
    failed_custom_path: Option<PathBuf>,
    out_buf: Vec<u8>,
    fallback_blur: DualKawaseBlur,
    fallback_blur_buf: Vec<u8>,
    // Standalone beauty state so Beauty-only mode works at 0.0 ms matting cost even before VBG model loads
    standalone_beauty: BeautyFilter,
    standalone_face_tracker: Option<FaceTracker>,
    standalone_face_generation: u64,
    failed_face_generation: Option<u64>,
    standalone_sculpt_buf: Vec<u8>,
}

impl Default for MezonMatteProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl MezonMatteProcessor {
    pub fn new() -> Self {
        Self {
            engine: None,
            engine_generation: 0,
            failed_generation: None,
            engine_face_generation: 0,
            engine_state_dirty: false,
            standalone_state_dirty: false,
            cached_bg: None,
            cached_custom_bg: None,
            failed_custom_path: None,
            out_buf: Vec::new(),
            fallback_blur: DualKawaseBlur::new(),
            fallback_blur_buf: Vec::new(),
            standalone_beauty: BeautyFilter::new(),
            standalone_face_tracker: None,
            standalone_face_generation: 0,
            failed_face_generation: None,
            standalone_sculpt_buf: Vec::new(),
        }
    }

    fn engine_config() -> MatteConfig {
        MatteConfig {
            backend: HardwareBackend::Cpu,
            fallback_width: MATTE_WIDTH,
            fallback_height: MATTE_HEIGHT,
            ..Default::default()
        }
    }

    fn ensure_engine(&mut self) -> Option<&mut MatteEngine> {
        match model::try_model_bytes() {
            model::ModelLookup::Ready { bytes, generation } => {
                let needs_init = self.engine.is_none() || self.engine_generation != generation;
                if needs_init && self.failed_generation != Some(generation) {
                    match MatteEngine::from_memory(&bytes, Self::engine_config()) {
                        Ok(engine) => {
                            self.engine = Some(engine);
                            self.engine_generation = generation;
                            self.engine_face_generation = 0;
                            self.failed_generation = None;
                            self.engine_state_dirty = false;
                        }
                        Err(e) => {
                            tracing::warn!(
                                generation,
                                "Failed to initialize MezonMatte V2 Pro FP32 session: {e}"
                            );
                            self.failed_generation = Some(generation);
                        }
                    }
                }
            }
            model::ModelLookup::Loading | model::ModelLookup::Unavailable => {}
        }

        self.engine.as_mut()
    }

    pub fn stats(&self) -> Option<EngineStats> {
        self.engine.as_ref().map(MatteEngine::stats)
    }

    fn reset_engine_state(&mut self) {
        if self.engine_state_dirty {
            if let Some(engine) = self.engine.as_mut() {
                engine.reset();
            }
            self.engine_state_dirty = false;
        }
    }

    fn reset_standalone_state(&mut self) {
        if self.standalone_state_dirty {
            self.standalone_beauty.reset();
            if let Some(ft) = self.standalone_face_tracker.as_mut() {
                ft.reset();
            }
            self.standalone_state_dirty = false;
        }
    }

    pub fn reset_states(&mut self) {
        self.reset_engine_state();
        self.reset_standalone_state();
    }

    fn sync_engine_face_tracker(&mut self) {
        match model::try_face_model_bytes() {
            model::FaceModelLookup::Ready {
                yunet,
                landmarks,
                generation,
            } => {
                if self.engine_face_generation == generation
                    || self.failed_face_generation == Some(generation)
                {
                    return;
                }
                if let Some(engine) = self.engine.as_mut() {
                    match FaceTracker::from_memory(&yunet, &landmarks, 2) {
                        Ok(ft) => {
                            engine.set_face_tracker(Some(ft));
                            self.engine_face_generation = generation;
                        }
                        Err(e) => {
                            tracing::warn!("Failed to initialize MatteEngine FaceTracker: {e}");
                            self.failed_face_generation = Some(generation);
                        }
                    }
                }
            }
            model::FaceModelLookup::Loading | model::FaceModelLookup::Unavailable => {}
        }
    }

    fn ensure_standalone_face_tracker(&mut self) {
        match model::try_face_model_bytes() {
            model::FaceModelLookup::Ready {
                yunet,
                landmarks,
                generation,
            } => {
                let needs_init = self.standalone_face_tracker.is_none()
                    || self.standalone_face_generation != generation;
                if needs_init && self.failed_face_generation != Some(generation) {
                    match FaceTracker::from_memory(&yunet, &landmarks, 2) {
                        Ok(ft) => {
                            self.standalone_face_tracker = Some(ft);
                            self.standalone_face_generation = generation;
                        }
                        Err(e) => {
                            tracing::warn!("Failed to initialize standalone FaceTracker: {e}");
                            self.failed_face_generation = Some(generation);
                        }
                    }
                }
            }
            model::FaceModelLookup::Loading | model::FaceModelLookup::Unavailable => {}
        }
    }

    /// Runs next-gen studio beauty directly on BGRA without loading or running the matting ONNX model.
    fn apply_standalone_beauty(
        &mut self,
        bgra_pixels: &mut [u8],
        width: usize,
        height: usize,
        beauty_opts: &BeautyOptions,
    ) {
        let len = width * height * 4;
        if !beauty_opts.is_active() || bgra_pixels.len() < len {
            return;
        }
        if beauty_opts.benefits_from_face_tracker() {
            self.ensure_standalone_face_tracker();
            if let Some(ft) = self.standalone_face_tracker.as_mut()
                && let Err(e) = ft.update(&bgra_pixels[..len], width, height, PixelFormat::Bgra)
            {
                tracing::warn!("Standalone FaceTracker error: {e}");
            }
        }

        if beauty_opts.has_portrait_pass() {
            if self.out_buf.len() < len {
                self.out_buf.resize(len, 0);
            }
            let fm_opt = self.standalone_face_tracker.as_ref().map(|ft| ft.masks());
            self.standalone_beauty.apply_portrait(
                &bgra_pixels[..len],
                width,
                height,
                PixelFormat::Bgra,
                beauty_opts,
                None,
                fm_opt,
                &mut self.out_buf[..len],
            );
            bgra_pixels[..len].copy_from_slice(&self.out_buf[..len]);
        }

        if beauty_opts.has_sculpt_pass()
            && let Some(ft) = self.standalone_face_tracker.as_ref()
        {
            let sculpt = FaceSculptField::build(ft.masks(), beauty_opts, width, height);
            if sculpt.active {
                if self.standalone_sculpt_buf.len() < len {
                    self.standalone_sculpt_buf.resize(len, 0);
                }
                sculpt.warp_rgba(
                    &bgra_pixels[..len],
                    width,
                    height,
                    &mut self.standalone_sculpt_buf[..len],
                );
                bgra_pixels[..len].copy_from_slice(&self.standalone_sculpt_buf[..len]);
            }
        }

        if beauty_opts.has_finish_pass() {
            self.standalone_beauty.apply_finish(
                &mut bgra_pixels[..len],
                width,
                height,
                PixelFormat::Bgra,
                beauty_opts,
            );
        }
        self.standalone_state_dirty = true;
    }

    pub fn fail_closed(
        &mut self,
        bgra_pixels: &mut [u8],
        width: usize,
        height: usize,
        mode: &VirtualBackgroundMode,
    ) {
        let expected_len = width.saturating_mul(height).saturating_mul(4);
        if width == 0 || height == 0 || bgra_pixels.len() < expected_len {
            return;
        }

        // For image background modes, replace the frame with the chosen background image
        if !mode.is_blur() {
            self.ensure_background_for_mode(mode, width, height);
            if let Some(bg) =
                Self::lookup_background_bgra(&self.cached_bg, &self.cached_custom_bg, mode)
            {
                let len = expected_len.min(bg.len());
                bgra_pixels[..len].copy_from_slice(&bg[..len]);
                return;
            }
        }

        // For blur mode (or fallback if background image loading failed):
        // Heavily blur the entire frame so no private content is leaked.
        self.blur_entire_frame(&mut bgra_pixels[..expected_len], width, height);
    }

    fn ensure_background_for_mode(
        &mut self,
        mode: &VirtualBackgroundMode,
        width: usize,
        height: usize,
    ) {
        match mode {
            VirtualBackgroundMode::None | VirtualBackgroundMode::Blur => {}
            VirtualBackgroundMode::Custom(path) => {
                self.ensure_custom_background(path, width, height);
            }
            VirtualBackgroundMode::Bg1
            | VirtualBackgroundMode::Bg2
            | VirtualBackgroundMode::Bg3
            | VirtualBackgroundMode::Bg4
            | VirtualBackgroundMode::Bg5 => {
                self.ensure_backgrounds(width, height, mode);
            }
        }
    }

    fn ensure_backgrounds(&mut self, width: usize, height: usize, mode: &VirtualBackgroundMode) {
        if self
            .cached_bg
            .as_ref()
            .is_none_or(|bg| bg.width != width as u32 || bg.height != height as u32)
        {
            self.cached_bg = Some(PreloadedBackgrounds::new(width as u32, height as u32));
        }
        if let Some(bg) = self.cached_bg.as_mut() {
            bg.ensure_mode(mode);
        }
    }

    fn ensure_custom_background(&mut self, path: &Path, width: usize, height: usize) {
        let target_w = width as u32;
        let target_h = height as u32;
        if self
            .cached_custom_bg
            .as_ref()
            .is_some_and(|bg| bg.path == path && bg.width == target_w && bg.height == target_h)
        {
            return;
        }
        if self.failed_custom_path.as_deref() == Some(path) {
            return;
        }
        match std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                decode_and_scale_bgra(&bytes, target_w, target_h).map_err(|e| e.to_string())
            }) {
            Ok(bgra) => {
                self.cached_custom_bg = Some(CachedCustomBg {
                    path: path.to_path_buf(),
                    width: target_w,
                    height: target_h,
                    bgra,
                });
                self.failed_custom_path = None;
            }
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    "failed to load custom virtual background: {e}"
                );
                self.cached_custom_bg = None;
                self.failed_custom_path = Some(path.to_path_buf());
            }
        }
    }

    fn lookup_background_bgra<'a>(
        cached_bg: &'a Option<PreloadedBackgrounds>,
        cached_custom_bg: &'a Option<CachedCustomBg>,
        mode: &VirtualBackgroundMode,
    ) -> Option<&'a [u8]> {
        match mode {
            VirtualBackgroundMode::Custom(path) => cached_custom_bg
                .as_ref()
                .filter(|bg| bg.path == *path)
                .map(|bg| bg.bgra.as_slice()),
            _ => cached_bg.as_ref().and_then(|c| c.get_bgra(mode)),
        }
    }

    fn blur_entire_frame(&mut self, bgra_pixels: &mut [u8], width: usize, height: usize) {
        let len = width * height * 4;
        if bgra_pixels.len() < len {
            return;
        }

        if self.fallback_blur_buf.len() < len {
            self.fallback_blur_buf.resize(len, 0);
        }

        let blurred = &mut self.fallback_blur_buf[..len];
        self.fallback_blur.process_rgba(
            &bgra_pixels[..len],
            width,
            height,
            FAIL_CLOSED_BLUR_STRENGTH,
            blurred,
        );
        bgra_pixels[..len].copy_from_slice(blurred);
    }

    /// Zero-memcpy variant of [`Self::process_frame`] for owned `Vec<u8>` preview buffers:
    /// swaps the output buffer with `bgra_pixels` in O(1) instead of copying the full frame back.
    pub fn process_frame_vec(
        &mut self,
        bgra_pixels: &mut Vec<u8>,
        width: usize,
        height: usize,
        mode: &VirtualBackgroundMode,
    ) {
        self.process_frame_vec_with_beauty(
            bgra_pixels,
            width,
            height,
            mode,
            &BeautySettings::default(),
        );
    }

    /// Processes a BGRA frame with Smooth Virtual Background / Zero-Halo Bokeh and/or Next-Gen Studio Beauty.
    pub fn process_frame_vec_with_beauty(
        &mut self,
        bgra_pixels: &mut Vec<u8>,
        width: usize,
        height: usize,
        mode: &VirtualBackgroundMode,
        beauty: &BeautySettings,
    ) {
        let beauty_active = beauty.is_active();
        if !mode.is_enabled() && !beauty_active {
            self.reset_states();
            return;
        }

        let expected_len = width.saturating_mul(height).saturating_mul(4);
        if width == 0 || height == 0 || bgra_pixels.len() < expected_len {
            return;
        }

        let beauty_opts = beauty.to_matte_options();

        // Beauty-only fast path: zero matting ONNX cost, works immediately even while VBG model downloads!
        if !mode.is_enabled() {
            self.reset_engine_state();
            self.apply_standalone_beauty(
                &mut bgra_pixels[..expected_len],
                width,
                height,
                &beauty_opts,
            );
            return;
        }
        self.reset_standalone_state();

        self.ensure_background_for_mode(mode, width, height);

        if self.ensure_engine().is_none() {
            self.fail_closed(bgra_pixels, width, height, mode);
            return;
        }
        if beauty_opts.benefits_from_face_tracker() {
            self.sync_engine_face_tracker();
        }

        if self.out_buf.len() != expected_len {
            self.out_buf.resize(expected_len, 0);
        }

        let virtual_bg = if mode.is_blur() {
            None
        } else {
            match Self::lookup_background_bgra(&self.cached_bg, &self.cached_custom_bg, mode) {
                Some(bg) => Some(bg),
                None => {
                    self.fail_closed(bgra_pixels, width, height, mode);
                    return;
                }
            }
        };

        let opts = EffectOptions {
            mode: if mode.is_blur() {
                EffectMode::Blur {
                    strength: DEFAULT_BLUR_STRENGTH,
                }
            } else {
                EffectMode::VirtualBackground
            },
            beauty: beauty_opts,
            ..Default::default()
        };

        let result = {
            let engine = self.engine.as_mut().expect("engine verified above");
            engine.process_frame_bgra(
                &bgra_pixels[..expected_len],
                width,
                height,
                &opts,
                virtual_bg,
                &mut self.out_buf[..expected_len],
            )
        };

        match result {
            Ok(()) => {
                if bgra_pixels.len() == expected_len {
                    std::mem::swap(bgra_pixels, &mut self.out_buf);
                } else {
                    bgra_pixels[..expected_len].copy_from_slice(&self.out_buf[..expected_len]);
                }
                self.engine_state_dirty = true;
            }
            Err(e) => {
                tracing::warn!("MezonMatte V2 inference failed: {e}");
                self.fail_closed(bgra_pixels, width, height, mode);
            }
        }
    }

    pub fn process_frame(
        &mut self,
        bgra_pixels: &mut [u8],
        width: usize,
        height: usize,
        mode: &VirtualBackgroundMode,
    ) {
        self.process_frame_with_beauty(
            bgra_pixels,
            width,
            height,
            mode,
            &BeautySettings::default(),
        );
    }

    pub fn process_frame_with_beauty(
        &mut self,
        bgra_pixels: &mut [u8],
        width: usize,
        height: usize,
        mode: &VirtualBackgroundMode,
        beauty: &BeautySettings,
    ) {
        let beauty_active = beauty.is_active();
        if !mode.is_enabled() && !beauty_active {
            self.reset_states();
            return;
        }

        let expected_len = width.saturating_mul(height).saturating_mul(4);
        if width == 0 || height == 0 || bgra_pixels.len() < expected_len {
            return;
        }

        let beauty_opts = beauty.to_matte_options();

        if !mode.is_enabled() {
            self.reset_engine_state();
            self.apply_standalone_beauty(
                &mut bgra_pixels[..expected_len],
                width,
                height,
                &beauty_opts,
            );
            return;
        }
        self.reset_standalone_state();

        self.ensure_background_for_mode(mode, width, height);

        if self.ensure_engine().is_none() {
            self.fail_closed(bgra_pixels, width, height, mode);
            return;
        }
        if beauty_opts.benefits_from_face_tracker() {
            self.sync_engine_face_tracker();
        }

        if self.out_buf.len() < expected_len {
            self.out_buf.resize(expected_len, 0);
        }

        let virtual_bg = if mode.is_blur() {
            None
        } else {
            match Self::lookup_background_bgra(&self.cached_bg, &self.cached_custom_bg, mode) {
                Some(bg) => Some(bg),
                None => {
                    self.fail_closed(bgra_pixels, width, height, mode);
                    return;
                }
            }
        };

        let opts = EffectOptions {
            mode: if mode.is_blur() {
                EffectMode::Blur {
                    strength: DEFAULT_BLUR_STRENGTH,
                }
            } else {
                EffectMode::VirtualBackground
            },
            beauty: beauty_opts,
            ..Default::default()
        };

        let frame_slice = &mut bgra_pixels[..expected_len];
        let result = {
            let engine = self.engine.as_mut().expect("engine verified above");
            engine.process_frame_bgra(
                frame_slice,
                width,
                height,
                &opts,
                virtual_bg,
                &mut self.out_buf[..expected_len],
            )
        };

        match result {
            Ok(()) => {
                frame_slice.copy_from_slice(&self.out_buf[..expected_len]);
                self.engine_state_dirty = true;
            }
            Err(e) => {
                tracing::warn!("MezonMatte V2 inference failed: {e}");
                self.fail_closed(frame_slice, width, height, mode);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_bgra_frame(w: usize, h: usize) -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                buf[idx] = ((x * 255) / w.max(1)) as u8;
                buf[idx + 1] = ((y * 255) / h.max(1)) as u8;
                buf[idx + 2] = 180;
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn default_cdn_url_points_to_komu_matte() {
        assert_eq!(
            DEFAULT_MODEL_URL,
            "https://cdn.komu.vn/matte/mezon_matte_v2_pro.onnx"
        );
    }

    #[test]
    fn serde_roundtrips_builtin_and_custom_modes() {
        for (mode, expected_json) in [
            (VirtualBackgroundMode::None, "\"none\""),
            (VirtualBackgroundMode::Blur, "\"blur\""),
            (VirtualBackgroundMode::Bg1, "\"bg1\""),
            (VirtualBackgroundMode::Bg5, "\"bg5\""),
        ] {
            let encoded = serde_json::to_string(&mode).expect("serialize mode");
            assert_eq!(encoded, expected_json);
            let decoded: VirtualBackgroundMode =
                serde_json::from_str(&encoded).expect("deserialize mode");
            assert_eq!(decoded, mode);
        }

        let custom = VirtualBackgroundMode::Custom(PathBuf::from("/tmp/custom-bg.png"));
        let encoded = serde_json::to_string(&custom).expect("serialize custom mode");
        let decoded: VirtualBackgroundMode =
            serde_json::from_str(&encoded).expect("deserialize custom mode");
        assert_eq!(decoded, custom);
        assert!(decoded.is_enabled());
        assert_eq!(decoded.custom_path(), Some(Path::new("/tmp/custom-bg.png")));
    }

    #[test]
    fn none_mode_leaves_frame_untouched_without_loading_engine() {
        let mut processor = MezonMatteProcessor::new();
        let original = synthetic_bgra_frame(64, 36);
        let mut frame = original.clone();

        processor.process_frame(&mut frame, 64, 36, &VirtualBackgroundMode::None);

        assert_eq!(frame, original);
        assert!(processor.stats().is_none());
    }

    #[test]
    fn fail_closed_masks_frame_for_blur_and_image_modes() {
        let mut processor = MezonMatteProcessor::new();
        let original = synthetic_bgra_frame(64, 36);

        let mut img_frame = original.clone();
        processor.fail_closed(&mut img_frame, 64, 36, &VirtualBackgroundMode::Bg2);
        assert_ne!(img_frame, original);

        let mut blur_frame = original.clone();
        processor.fail_closed(&mut blur_frame, 64, 36, &VirtualBackgroundMode::Blur);
        assert_ne!(blur_frame, original);
    }

    #[test]
    fn custom_background_fail_closed_uses_uploaded_image_and_falls_back_when_missing() {
        let tmp_path =
            std::env::temp_dir().join(format!("mezon_custom_vtbg_test_{}.png", std::process::id()));
        let mut img = image::RgbaImage::new(8, 8);
        for pixel in img.pixels_mut() {
            *pixel = image::Rgba([10, 200, 30, 255]); // RGB -> BGRA = [30, 200, 10, 255]
        }
        img.save(&tmp_path).expect("write custom png");

        let mut processor = MezonMatteProcessor::new();
        let original = synthetic_bgra_frame(16, 12);
        let mut custom_frame = original.clone();
        let mode = VirtualBackgroundMode::Custom(tmp_path.clone());
        processor.fail_closed(&mut custom_frame, 16, 12, &mode);
        assert_eq!(&custom_frame[0..4], &[30, 200, 10, 255]);

        let _ = std::fs::remove_file(&tmp_path);

        let mut missing_frame = original.clone();
        let missing_mode = VirtualBackgroundMode::Custom(tmp_path.with_extension("missing.png"));
        processor.fail_closed(&mut missing_frame, 16, 12, &missing_mode);
        assert_ne!(missing_frame, original);
    }

    #[test]
    fn beauty_settings_serde_and_standalone_processing() {
        let beauty = BeautySettings {
            preset: BeautyPresetMode::GlassSkin,
            color_filter: Some(BeautyFilterMode::RosePeach),
            intensity: 0.85,
        };
        let encoded = serde_json::to_string(&beauty).expect("serialize beauty");
        let decoded: BeautySettings = serde_json::from_str(&encoded).expect("deserialize beauty");
        assert_eq!(decoded, beauty);
        assert!(decoded.is_active());

        // Standalone beauty-only path modifies warm skin frame even without matting model loaded
        let mut processor = MezonMatteProcessor::new();
        let mut frame = vec![0u8; 64 * 48 * 4];
        for px in frame.chunks_exact_mut(4) {
            px[0] = 132; // B
            px[1] = 160; // G
            px[2] = 205; // R (skin tone in BGRA)
            px[3] = 255;
        }
        let original = frame.clone();
        processor.process_frame_vec_with_beauty(
            &mut frame,
            64,
            48,
            &VirtualBackgroundMode::None,
            &beauty,
        );
        assert_ne!(frame, original);
        assert!(processor.stats().is_none());
    }

    #[test]
    fn preset_off_with_color_filter_scales_strength_with_intensity() {
        let low = BeautySettings {
            preset: BeautyPresetMode::Off,
            color_filter: Some(BeautyFilterMode::KodakPortra),
            intensity: 0.50,
        };
        let mid = BeautySettings {
            intensity: 1.00,
            ..low.clone()
        };
        let high = BeautySettings {
            intensity: 1.25,
            ..low.clone()
        };

        let low_opts = low.to_matte_options();
        let mid_opts = mid.to_matte_options();
        let high_opts = high.to_matte_options();
        assert!((low_opts.filter_strength - 0.425).abs() < 1e-5);
        assert!((mid_opts.filter_strength - 0.85).abs() < 1e-5);
        assert!((high_opts.filter_strength - 1.0).abs() < 1e-5);

        let base = synthetic_bgra_frame(32, 24);
        let mut frame_low = base.clone();
        let mut frame_mid = base.clone();
        let mut frame_high = base.clone();
        let mut proc_low = MezonMatteProcessor::new();
        let mut proc_mid = MezonMatteProcessor::new();
        let mut proc_high = MezonMatteProcessor::new();
        proc_low.process_frame_with_beauty(
            &mut frame_low,
            32,
            24,
            &VirtualBackgroundMode::None,
            &low,
        );
        proc_mid.process_frame_with_beauty(
            &mut frame_mid,
            32,
            24,
            &VirtualBackgroundMode::None,
            &mid,
        );
        proc_high.process_frame_with_beauty(
            &mut frame_high,
            32,
            24,
            &VirtualBackgroundMode::None,
            &high,
        );
        assert_ne!(frame_low, base);
        assert_ne!(frame_low, frame_mid);
        assert_ne!(frame_mid, frame_high);
    }

    #[test]
    fn beauty_only_mode_resets_dirty_engine_state() {
        let beauty = BeautySettings {
            preset: BeautyPresetMode::Natural,
            color_filter: None,
            intensity: 1.0,
        };
        let mut processor = MezonMatteProcessor::new();
        let mut frame = synthetic_bgra_frame(32, 24);

        processor.engine_state_dirty = true;
        processor.process_frame_vec_with_beauty(
            &mut frame,
            32,
            24,
            &VirtualBackgroundMode::None,
            &beauty,
        );
        assert!(!processor.engine_state_dirty);
        assert!(processor.standalone_state_dirty);

        processor.engine_state_dirty = true;
        processor.process_frame_with_beauty(
            &mut frame,
            32,
            24,
            &VirtualBackgroundMode::None,
            &beauty,
        );
        assert!(!processor.engine_state_dirty);
        assert!(processor.standalone_state_dirty);
    }
}
