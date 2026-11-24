mod model;

use mezon_matte::{
    DualKawaseBlur, EffectMode, EffectOptions, EngineStats, HardwareBackend, MatteConfig,
    MatteEngine,
};
use serde::{Deserialize, Serialize};

pub use model::{DEFAULT_MODEL_URL, MODEL_FILE, prefetch_model};

pub const MATTE_WIDTH: usize = 640;
pub const MATTE_HEIGHT: usize = 360;

const DEFAULT_BLUR_STRENGTH: f32 = 0.75;
const FAIL_CLOSED_BLUR_STRENGTH: f32 = 1.0;

static BG1_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg1.png");
static BG2_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg2.png");
static BG3_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg3.png");
static BG4_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg4.png");
static BG5_BYTES: &[u8] = include_bytes!("../assets/vtbg/bg5.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VirtualBackgroundMode {
    #[default]
    None = 0,
    Blur = 1,
    Bg1 = 2,
    Bg2 = 3,
    Bg3 = 4,
    Bg4 = 5,
    Bg5 = 6,
}

impl VirtualBackgroundMode {
    pub fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::Blur,
            2 => Self::Bg1,
            3 => Self::Bg2,
            4 => Self::Bg3,
            5 => Self::Bg4,
            6 => Self::Bg5,
            _ => Self::None,
        }
    }

    pub fn as_u8(&self) -> u8 {
        *self as u8
    }

    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::None)
    }
}

pub struct PreloadedBackgrounds {
    pub bg1: Vec<u8>,
    pub bg2: Vec<u8>,
    pub bg3: Vec<u8>,
    pub bg4: Vec<u8>,
    pub bg5: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl PreloadedBackgrounds {
    pub fn load_scaled(target_w: u32, target_h: u32) -> Self {
        let decode_and_scale = |bytes: &[u8]| -> Vec<u8> {
            match image::load_from_memory(bytes) {
                Ok(img) => {
                    let scaled = img.resize_to_fill(
                        target_w,
                        target_h,
                        image::imageops::FilterType::Triangle,
                    );
                    let mut bgra = Vec::with_capacity((target_w * target_h * 4) as usize);
                    for pixel in scaled.to_rgba8().pixels() {
                        bgra.push(pixel[2]); // B
                        bgra.push(pixel[1]); // G
                        bgra.push(pixel[0]); // R
                        bgra.push(255); // Opaque virtual background
                    }
                    bgra
                }
                Err(e) => {
                    tracing::warn!("failed to decode vtbg image: {e}");
                    vec![128; (target_w * target_h * 4) as usize]
                }
            }
        };

        Self {
            bg1: decode_and_scale(BG1_BYTES),
            bg2: decode_and_scale(BG2_BYTES),
            bg3: decode_and_scale(BG3_BYTES),
            bg4: decode_and_scale(BG4_BYTES),
            bg5: decode_and_scale(BG5_BYTES),
            width: target_w,
            height: target_h,
        }
    }

    pub fn get_bgra(&self, mode: VirtualBackgroundMode) -> Option<&[u8]> {
        match mode {
            VirtualBackgroundMode::Bg1 => Some(&self.bg1),
            VirtualBackgroundMode::Bg2 => Some(&self.bg2),
            VirtualBackgroundMode::Bg3 => Some(&self.bg3),
            VirtualBackgroundMode::Bg4 => Some(&self.bg4),
            VirtualBackgroundMode::Bg5 => Some(&self.bg5),
            _ => None,
        }
    }
}

pub struct MezonMatteProcessor {
    engine: Option<MatteEngine>,
    engine_generation: u64,
    failed_generation: Option<u64>,
    state_dirty: bool,
    cached_bg: Option<PreloadedBackgrounds>,
    out_buf: Vec<u8>,
    fallback_blur: DualKawaseBlur,
    fallback_blur_buf: Vec<u8>,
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
            state_dirty: false,
            cached_bg: None,
            out_buf: Vec::new(),
            fallback_blur: DualKawaseBlur::new(),
            fallback_blur_buf: Vec::new(),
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
                            self.failed_generation = None;
                            self.state_dirty = false;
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

    pub fn reset_states(&mut self) {
        if self.state_dirty {
            if let Some(engine) = self.engine.as_mut() {
                engine.reset();
            }
            self.state_dirty = false;
        }
    }

    pub fn fail_closed(
        &mut self,
        bgra_pixels: &mut [u8],
        width: usize,
        height: usize,
        mode: VirtualBackgroundMode,
    ) {
        let expected_len = width.saturating_mul(height).saturating_mul(4);
        if width == 0 || height == 0 || bgra_pixels.len() < expected_len {
            return;
        }

        // For image background modes, replace the frame with the chosen background image
        if mode != VirtualBackgroundMode::Blur {
            self.ensure_backgrounds(width, height);
            if let Some(bg) = self.cached_bg.as_ref().and_then(|c| c.get_bgra(mode)) {
                let len = expected_len.min(bg.len());
                bgra_pixels[..len].copy_from_slice(&bg[..len]);
                return;
            }
        }

        // For blur mode (or fallback if background image loading failed):
        // Heavily blur the entire frame so no private content is leaked.
        self.blur_entire_frame(&mut bgra_pixels[..expected_len], width, height);
    }

    fn ensure_backgrounds(&mut self, width: usize, height: usize) {
        if self
            .cached_bg
            .as_ref()
            .is_none_or(|bg| bg.width != width as u32 || bg.height != height as u32)
        {
            self.cached_bg = Some(PreloadedBackgrounds::load_scaled(
                width as u32,
                height as u32,
            ));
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

    pub fn process_frame(
        &mut self,
        bgra_pixels: &mut [u8],
        width: usize,
        height: usize,
        mode: VirtualBackgroundMode,
    ) {
        if !mode.is_enabled() {
            self.reset_states();
            return;
        }

        let expected_len = width.saturating_mul(height).saturating_mul(4);
        if width == 0 || height == 0 || bgra_pixels.len() < expected_len {
            return;
        }

        if mode != VirtualBackgroundMode::Blur {
            self.ensure_backgrounds(width, height);
        }

        if self.ensure_engine().is_none() {
            self.fail_closed(bgra_pixels, width, height, mode);
            return;
        }

        let opts = EffectOptions {
            mode: if mode == VirtualBackgroundMode::Blur {
                EffectMode::Blur {
                    strength: DEFAULT_BLUR_STRENGTH,
                }
            } else {
                EffectMode::VirtualBackground
            },
            ..Default::default()
        };

        let virtual_bg = if mode == VirtualBackgroundMode::Blur {
            None
        } else {
            self.cached_bg.as_ref().and_then(|c| c.get_bgra(mode))
        };

        if self.out_buf.len() < expected_len {
            self.out_buf.resize(expected_len, 0);
        }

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
                self.state_dirty = true;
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
    fn none_mode_leaves_frame_untouched_without_loading_engine() {
        let mut processor = MezonMatteProcessor::new();
        let original = synthetic_bgra_frame(64, 36);
        let mut frame = original.clone();

        processor.process_frame(&mut frame, 64, 36, VirtualBackgroundMode::None);

        assert_eq!(frame, original);
        assert!(processor.stats().is_none());
    }

    #[test]
    fn fail_closed_masks_frame_for_blur_and_image_modes() {
        let mut processor = MezonMatteProcessor::new();
        let original = synthetic_bgra_frame(64, 36);

        let mut img_frame = original.clone();
        processor.fail_closed(&mut img_frame, 64, 36, VirtualBackgroundMode::Bg2);
        assert_ne!(img_frame, original);

        let mut blur_frame = original.clone();
        processor.fail_closed(&mut blur_frame, 64, 36, VirtualBackgroundMode::Blur);
        assert_ne!(blur_frame, original);
    }
}
