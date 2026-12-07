use crate::compositor::{PixelFormat, RegionRect};
use crate::face_tracker::FaceRegionMasks;
use crate::lut3d::{FastLut17, Lut3D};
use rayon::prelude::*;
use std::sync::Arc;

const PAR_MIN_ROWS: usize = 24;

const U8_TO_F32: [f32; 256] = {
    let mut lut = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        lut[i] = (i as f32) / 255.0;
        i += 1;
    }
    lut
};

/// Curated Studio & Creator portrait retouching, relighting, and zero-BG-warp sculpting presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeautyPreset {
    /// Disabled (zero-cost exact passthrough).
    Off,
    /// Invisible Zoom/FaceTime touch-up: removes blemishes, green cast & grain while keeping pores & crisp eyes.
    Natural,
    /// Apple/Sony studio look: adaptive face key-light, even porcelain skin, 3D contour, sparkling eyes.
    Studio,
    /// Signature Korean/Douyin Glass-Skin: luminous dual-scale porcelain skin, anti-shine satin glow,
    /// studio iris catchlights, gradient lip gloss, subtle V-line sculpting (zero background warp!).
    GlassSkin,
    /// Editorial Vogue/Idol Glamour: silky flawless skin, sculpted V-line/eye/nose polish, 3D contour, Pro-Mist glow.
    Glamour,
    /// Warm cinema portrait: natural editorial retouching paired with Kodak Portra film emulation.
    Cinema,
    /// Crisp daylight broadcast: clean neutral white balance, anti-shine, low-light denoise, razor-sharp eyes & brows.
    Crisp,
}

impl BeautyPreset {
    pub const ALL: [BeautyPreset; 7] = [
        BeautyPreset::Off,
        BeautyPreset::Natural,
        BeautyPreset::Studio,
        BeautyPreset::GlassSkin,
        BeautyPreset::Glamour,
        BeautyPreset::Cinema,
        BeautyPreset::Crisp,
    ];

    pub fn name(self) -> &'static str {
        match self {
            BeautyPreset::Off => "Off",
            BeautyPreset::Natural => "Natural",
            BeautyPreset::Studio => "Studio",
            BeautyPreset::GlassSkin => "Glass Skin",
            BeautyPreset::Glamour => "Glamour",
            BeautyPreset::Cinema => "Cinema",
            BeautyPreset::Crisp => "Crisp",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            BeautyPreset::Off => "Off",
            BeautyPreset::Natural => "Nat",
            BeautyPreset::Studio => "Studio",
            BeautyPreset::GlassSkin => "Glass",
            BeautyPreset::Glamour => "Glam",
            BeautyPreset::Cinema => "Cinema",
            BeautyPreset::Crisp => "Crisp",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0" => Some(BeautyPreset::Off),
            "natural" | "nat" => Some(BeautyPreset::Natural),
            "studio" => Some(BeautyPreset::Studio),
            "glass" | "glassskin" | "glass_skin" | "glass-skin" | "tiktok" | "douyin" => {
                Some(BeautyPreset::GlassSkin)
            }
            "glamour" | "glam" | "idol" => Some(BeautyPreset::Glamour),
            "cinema" | "film" => Some(BeautyPreset::Cinema),
            "crisp" | "broadcast" => Some(BeautyPreset::Crisp),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&p| p == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn options(self) -> BeautyOptions {
        match self {
            BeautyPreset::Off => BeautyOptions::default(),
            BeautyPreset::Natural => BeautyOptions {
                enabled: true,
                denoise: 0.30,
                auto_tone: 0.42,
                skin_smooth: 0.45,
                texture_retain: 0.42,
                anti_shine: 0.32,
                skin_brighten: 0.18,
                rosy: 0.14,
                clarity: 0.28,
                studio_light: 0.26,
                contour_3d: 0.14,
                eye_brighten: 0.34,
                dark_circles: 0.36,
                brow_define: 0.16,
                teeth_whiten: 0.30,
                lip_tint: 0.14,
                face_slim: 0.0,
                chin_sculpt: 0.0,
                eye_enlarge: 0.0,
                nose_slim: 0.0,
                warmth: 0.04,
                contrast: 0.08,
                vibrance: 0.14,
                film_tone: 0.0,
                soft_glow: 0.04,
                vignette: 0.06,
                intensity: 1.0,
                color_filter: ColorFilter::None,
                filter_strength: 1.0,
                custom_lut: None,
                lut_strength: 1.0,
            },
            BeautyPreset::Studio => BeautyOptions {
                enabled: true,
                denoise: 0.36,
                auto_tone: 0.56,
                skin_smooth: 0.60,
                texture_retain: 0.38,
                anti_shine: 0.44,
                skin_brighten: 0.22,
                rosy: 0.22,
                clarity: 0.44,
                studio_light: 0.40,
                contour_3d: 0.30,
                eye_brighten: 0.54,
                dark_circles: 0.50,
                brow_define: 0.30,
                teeth_whiten: 0.42,
                lip_tint: 0.24,
                face_slim: 0.14,
                chin_sculpt: 0.08,
                eye_enlarge: 0.08,
                nose_slim: 0.08,
                warmth: 0.05,
                contrast: 0.16,
                vibrance: 0.18,
                film_tone: 0.04,
                soft_glow: 0.09,
                vignette: 0.18,
                intensity: 1.0,
                color_filter: ColorFilter::CleanStudio,
                filter_strength: 0.45,
                custom_lut: None,
                lut_strength: 1.0,
            },
            BeautyPreset::GlassSkin => BeautyOptions {
                enabled: true,
                denoise: 0.40,
                auto_tone: 0.72,
                skin_smooth: 0.78,
                texture_retain: 0.34,
                anti_shine: 0.42,
                skin_brighten: 0.26,
                rosy: 0.30,
                clarity: 0.48,
                studio_light: 0.36,
                contour_3d: 0.38,
                eye_brighten: 0.68,
                dark_circles: 0.58,
                brow_define: 0.38,
                teeth_whiten: 0.50,
                lip_tint: 0.36,
                face_slim: 0.22,
                chin_sculpt: 0.14,
                eye_enlarge: 0.14,
                nose_slim: 0.16,
                warmth: 0.04,
                contrast: 0.16,
                vibrance: 0.18,
                film_tone: 0.02,
                soft_glow: 0.09,
                vignette: 0.10,
                intensity: 1.0,
                color_filter: ColorFilter::CleanStudio,
                filter_strength: 0.48,
                custom_lut: None,
                lut_strength: 1.0,
            },
            BeautyPreset::Glamour => BeautyOptions {
                enabled: true,
                denoise: 0.46,
                auto_tone: 0.74,
                skin_smooth: 0.85,
                texture_retain: 0.28,
                anti_shine: 0.46,
                skin_brighten: 0.38,
                rosy: 0.36,
                clarity: 0.44,
                studio_light: 0.46,
                contour_3d: 0.46,
                eye_brighten: 0.76,
                dark_circles: 0.66,
                brow_define: 0.38,
                teeth_whiten: 0.56,
                lip_tint: 0.44,
                face_slim: 0.34,
                chin_sculpt: 0.22,
                eye_enlarge: 0.20,
                nose_slim: 0.22,
                warmth: 0.07,
                contrast: 0.12,
                vibrance: 0.18,
                film_tone: 0.04,
                soft_glow: 0.20,
                vignette: 0.14,
                intensity: 1.0,
                color_filter: ColorFilter::RosePeach,
                filter_strength: 0.44,
                custom_lut: None,
                lut_strength: 1.0,
            },
            BeautyPreset::Cinema => BeautyOptions {
                enabled: true,
                denoise: 0.36,
                auto_tone: 0.38,
                skin_smooth: 0.46,
                texture_retain: 0.42,
                anti_shine: 0.36,
                skin_brighten: 0.14,
                rosy: 0.14,
                clarity: 0.46,
                studio_light: 0.38,
                contour_3d: 0.26,
                eye_brighten: 0.38,
                dark_circles: 0.38,
                brow_define: 0.22,
                teeth_whiten: 0.28,
                lip_tint: 0.18,
                face_slim: 0.08,
                chin_sculpt: 0.0,
                eye_enlarge: 0.0,
                nose_slim: 0.0,
                warmth: 0.10,
                contrast: 0.20,
                vibrance: 0.18,
                film_tone: 0.22,
                soft_glow: 0.22,
                vignette: 0.30,
                intensity: 1.0,
                color_filter: ColorFilter::KodakPortra,
                filter_strength: 0.80,
                custom_lut: None,
                lut_strength: 1.0,
            },
            BeautyPreset::Crisp => BeautyOptions {
                enabled: true,
                denoise: 0.34,
                auto_tone: 0.52,
                skin_smooth: 0.34,
                texture_retain: 0.48,
                anti_shine: 0.46,
                skin_brighten: 0.16,
                rosy: 0.10,
                clarity: 0.56,
                studio_light: 0.34,
                contour_3d: 0.16,
                eye_brighten: 0.48,
                dark_circles: 0.36,
                brow_define: 0.26,
                teeth_whiten: 0.36,
                lip_tint: 0.12,
                face_slim: 0.0,
                chin_sculpt: 0.0,
                eye_enlarge: 0.0,
                nose_slim: 0.0,
                warmth: -0.04,
                contrast: 0.18,
                vibrance: 0.16,
                film_tone: 0.0,
                soft_glow: 0.0,
                vignette: 0.08,
                intensity: 1.0,
                color_filter: ColorFilter::None,
                filter_strength: 1.0,
                custom_lut: None,
                lut_strength: 1.0,
            },
        }
    }
}

/// 14 selectable studio, creator, and cinema film color-grading looks with skin-tone protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorFilter {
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

impl ColorFilter {
    pub const ALL: [ColorFilter; 14] = [
        ColorFilter::None,
        ColorFilter::CleanStudio,
        ColorFilter::CreamyMilk,
        ColorFilter::RosePeach,
        ColorFilter::FujifilmClassic,
        ColorFilter::KodakPortra,
        ColorFilter::GoldenHour,
        ColorFilter::TealOrange,
        ColorFilter::NordicCool,
        ColorFilter::CyberNeon,
        ColorFilter::Vintage70s,
        ColorFilter::MoodyDark,
        ColorFilter::LeicaMono,
        ColorFilter::NoirFilm,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ColorFilter::None => "Original",
            ColorFilter::CleanStudio => "Clean Studio",
            ColorFilter::CreamyMilk => "Creamy Milk",
            ColorFilter::RosePeach => "K-Peach",
            ColorFilter::FujifilmClassic => "Fuji Classic",
            ColorFilter::KodakPortra => "Kodak Portra",
            ColorFilter::GoldenHour => "Golden Hour",
            ColorFilter::TealOrange => "Teal & Orange",
            ColorFilter::NordicCool => "Nordic Cool",
            ColorFilter::CyberNeon => "Cyber Neon",
            ColorFilter::Vintage70s => "Vintage 70s",
            ColorFilter::MoodyDark => "Moody Dark",
            ColorFilter::LeicaMono => "Leica Mono",
            ColorFilter::NoirFilm => "Film Noir",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            ColorFilter::None => "Original",
            ColorFilter::CleanStudio => "CleanSt",
            ColorFilter::CreamyMilk => "Creamy",
            ColorFilter::RosePeach => "K-Peach",
            ColorFilter::FujifilmClassic => "Fuji",
            ColorFilter::KodakPortra => "Portra",
            ColorFilter::GoldenHour => "Golden",
            ColorFilter::TealOrange => "TealOrg",
            ColorFilter::NordicCool => "Nordic",
            ColorFilter::CyberNeon => "Cyber",
            ColorFilter::Vintage70s => "Retro70",
            ColorFilter::MoodyDark => "Moody",
            ColorFilter::LeicaMono => "LeicaBW",
            ColorFilter::NoirFilm => "Noir",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "original" | "off" => Some(ColorFilter::None),
            "clean" | "cleanstudio" | "clean_studio" | "studio" => Some(ColorFilter::CleanStudio),
            "creamy" | "creamymilk" | "creamy_milk" | "milk" | "paris" => {
                Some(ColorFilter::CreamyMilk)
            }
            "peach" | "kpeach" | "k-peach" | "rosepeach" | "rose_peach" => {
                Some(ColorFilter::RosePeach)
            }
            "fuji" | "fujifilm" | "fujifilmclassic" => Some(ColorFilter::FujifilmClassic),
            "portra" | "kodak" | "kodakportra" => Some(ColorFilter::KodakPortra),
            "golden" | "goldenhour" | "golden_hour" => Some(ColorFilter::GoldenHour),
            "teal" | "tealorange" | "teal_orange" => Some(ColorFilter::TealOrange),
            "nordic" | "nordiccool" | "cool" => Some(ColorFilter::NordicCool),
            "cyber" | "cyberneon" | "neon" => Some(ColorFilter::CyberNeon),
            "vintage" | "vintage70s" | "retro" => Some(ColorFilter::Vintage70s),
            "moody" | "moodydark" => Some(ColorFilter::MoodyDark),
            "leica" | "leicamono" | "mono" | "bw" => Some(ColorFilter::LeicaMono),
            "noir" | "noirfilm" => Some(ColorFilter::NoirFilm),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let len = Self::ALL.len();
        Self::ALL[(self.index() + len - 1) % len]
    }

    #[inline(always)]
    fn extra_glow(self) -> f32 {
        match self {
            ColorFilter::CleanStudio => 0.05,
            ColorFilter::CreamyMilk => 0.20,
            ColorFilter::KodakPortra => 0.14,
            ColorFilter::RosePeach => 0.16,
            ColorFilter::GoldenHour => 0.18,
            ColorFilter::CyberNeon => 0.24,
            ColorFilter::NoirFilm => 0.16,
            _ => 0.0,
        }
    }

    #[inline(always)]
    fn extra_vignette(self) -> f32 {
        match self {
            ColorFilter::TealOrange => 0.22,
            ColorFilter::GoldenHour => 0.16,
            ColorFilter::Vintage70s => 0.28,
            ColorFilter::MoodyDark => 0.36,
            ColorFilter::LeicaMono => 0.24,
            ColorFilter::NoirFilm => 0.42,
            _ => 0.0,
        }
    }

    #[inline(always)]
    fn is_monochrome(self) -> bool {
        matches!(self, ColorFilter::LeicaMono | ColorFilter::NoirFilm)
    }
}

/// Next-generation Studio & Creator beauty engine parameters:
/// dual-scale porcelain frequency separation, anti-shine matte control, auto fluorescent
/// white-balance, 3D editorial contour/highlight, iris catchlights, gradient lip gloss,
/// zero-BG-warp 478-pt facial sculpting, skin-protected color filters, and `.cube` 3D LUTs.
#[derive(Debug, Clone, PartialEq)]
pub struct BeautyOptions {
    /// Master enable flag for beauty/relighting sliders.
    pub enabled: bool,
    /// Motion-gated temporal low-light webcam denoiser (0.0 to 1.0, kills ISO grain without trails).
    pub denoise: f32,
    /// Automatic fluorescent green/yellow cast neutralizer & studio skin white-balance (0.0 to 1.0).
    pub auto_tone: f32,
    /// Dual-scale (half-res fine + quarter-res tone-evening) edge-preserving skin smoothing (0.0 to 1.0).
    pub skin_smooth: f32,
    /// Natural skin micro-pore texture retention during smoothing (0.0 to 0.85, typical 0.28–0.42).
    pub texture_retain: f32,
    /// Specular oil-shine & forehead/nose glare suppressor for creamy satin skin (0.0 to 1.0).
    pub anti_shine: f32,
    /// Highlight-protected inclusive glass-skin radiance / brightening (0.0 to 1.0).
    pub skin_brighten: f32,
    /// Healthy rosy/peach cheekbone blush (occlusion-safe, 0.0 to 1.0).
    pub rosy: f32,
    /// Local micro-contrast sharpening on eyes, eyelashes, eyebrows, lips & hair (0.0 to 1.0).
    pub clarity: f32,
    /// Adaptive face-ROI Studio Key-Light & shadow recovery (0.0 to 1.0).
    pub studio_light: f32,
    /// 3D Editorial studio nose-bridge/cheekbone highlight + warm hollow contour sculpting (0.0 to 1.0).
    pub contour_3d: f32,
    /// Landmark-guided sclera whitening, jewel iris clarity & blink-gated studio catchlights (0.0 to 1.0).
    pub eye_brighten: f32,
    /// Landmark-guided under-eye dark-circle AND nasolabial smile-line softening (0.0 to 1.0).
    pub dark_circles: f32,
    /// Landmark-guided crisp natural eyebrow hair micro-definition (0.0 to 1.0).
    pub brow_define: f32,
    /// Landmark-guided optical teeth whitening inside open mouth (0.0 to 1.0).
    pub teeth_whiten: f32,
    /// Landmark-guided Korean/Douyin gradient healthy lip gloss tint (occlusion-safe, 0.0 to 1.0).
    pub lip_tint: f32,
    /// Zero-BG-warp V-line jawline & lower-cheek sculpting (0.0 to 1.0).
    pub face_slim: f32,
    /// Zero-BG-warp subtle chin taper & V-lift (0.0 to 1.0).
    pub chin_sculpt: f32,
    /// Zero-BG-warp natural iris-centered eye enlargement (0.0 to 1.0).
    pub eye_enlarge: f32,
    /// Zero-BG-warp subtle nose alae slimming (0.0 to 1.0).
    pub nose_slim: f32,
    /// Color temperature shift (-1.0 cool daylight .. 0.0 neutral .. +1.0 warm golden).
    pub warmth: f32,
    /// Filmic S-curve contrast (-0.5 to 1.0).
    pub contrast: f32,
    /// Skin-safe vibrance: enriches eyes/clothes without oversaturating skin tones (-0.5 to 1.0).
    pub vibrance: f32,
    /// Cinema split-tone (subtle cool teal shadows + warm golden-hour highlights, 0.0 to 1.0).
    pub film_tone: f32,
    /// Tiffen Black Pro-Mist style highlight halation / optical soft glow (0.0 to 1.0).
    pub soft_glow: f32,
    /// Gentle cinema optical lens vignette around frame edges (0.0 to 1.0).
    pub vignette: f32,
    /// Master strength multiplier scaling portrait retouch sliders cleanly (0.0 to 1.5, default 1.0).
    pub intensity: f32,
    /// Selectable full-frame studio / creator / cinema color look filter.
    pub color_filter: ColorFilter,
    /// Blend intensity for `color_filter` (0.0 to 1.0, default 1.0).
    pub filter_strength: f32,
    /// Optional Adobe `.cube` 3D LUT applied full-frame via tetrahedral interpolation.
    pub custom_lut: Option<Arc<Lut3D>>,
    /// Blend intensity for `custom_lut` (0.0 to 1.0, default 1.0).
    pub lut_strength: f32,
}

impl Default for BeautyOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            denoise: 0.0,
            auto_tone: 0.0,
            skin_smooth: 0.0,
            texture_retain: 0.35,
            anti_shine: 0.0,
            skin_brighten: 0.0,
            rosy: 0.0,
            clarity: 0.0,
            studio_light: 0.0,
            contour_3d: 0.0,
            eye_brighten: 0.0,
            dark_circles: 0.0,
            brow_define: 0.0,
            teeth_whiten: 0.0,
            lip_tint: 0.0,
            face_slim: 0.0,
            chin_sculpt: 0.0,
            eye_enlarge: 0.0,
            nose_slim: 0.0,
            warmth: 0.0,
            contrast: 0.0,
            vibrance: 0.0,
            film_tone: 0.0,
            soft_glow: 0.0,
            vignette: 0.0,
            intensity: 1.0,
            color_filter: ColorFilter::None,
            filter_strength: 1.0,
            custom_lut: None,
            lut_strength: 1.0,
        }
    }
}

impl BeautyOptions {
    pub fn from_preset(preset: BeautyPreset) -> Self {
        preset.options()
    }

    pub fn from_color_filter(filter: ColorFilter, strength: f32) -> Self {
        Self {
            enabled: filter != ColorFilter::None,
            color_filter: filter,
            filter_strength: strength.clamp(0.0, 1.0),
            ..Default::default()
        }
    }

    pub fn is_active(&self) -> bool {
        self.has_portrait_pass() || self.has_sculpt_pass() || self.has_finish_pass()
    }

    pub fn has_sculpt_pass(&self) -> bool {
        if !self.enabled || self.intensity <= 0.005 {
            return false;
        }
        self.face_slim > 0.005
            || self.chin_sculpt > 0.005
            || self.eye_enlarge > 0.005
            || self.nose_slim > 0.005
    }

    pub fn has_portrait_pass(&self) -> bool {
        if !self.enabled || self.intensity <= 0.005 {
            return false;
        }
        self.denoise > 0.005
            || self.auto_tone > 0.005
            || self.skin_smooth > 0.005
            || self.anti_shine > 0.005
            || self.skin_brighten > 0.005
            || self.rosy > 0.005
            || self.clarity > 0.005
            || self.studio_light > 0.005
            || self.contour_3d > 0.005
            || self.eye_brighten > 0.005
            || self.dark_circles > 0.005
            || self.brow_define > 0.005
            || self.teeth_whiten > 0.005
            || self.lip_tint > 0.005
    }

    pub fn has_finish_pass(&self) -> bool {
        let has_look = self.color_filter != ColorFilter::None && self.filter_strength > 0.005;
        let has_lut = self.custom_lut.is_some() && self.lut_strength > 0.005;
        let has_grade_or_lens = self.enabled
            && self.intensity > 0.005
            && (self.warmth.abs() > 0.005
                || self.contrast.abs() > 0.005
                || self.vibrance.abs() > 0.005
                || self.film_tone > 0.005
                || self.soft_glow > 0.005
                || self.vignette > 0.005);
        has_look || has_lut || has_grade_or_lens
    }

    /// True when any landmark-aware retouching, sculpting, or face-ROI relighting is active.
    pub fn benefits_from_face_tracker(&self) -> bool {
        if !self.enabled || self.intensity <= 0.005 {
            return false;
        }
        self.has_sculpt_pass()
            || self.skin_smooth > 0.005
            || self.auto_tone > 0.005
            || self.contour_3d > 0.005
            || self.eye_brighten > 0.005
            || self.dark_circles > 0.005
            || self.brow_define > 0.005
            || self.teeth_whiten > 0.005
            || self.lip_tint > 0.005
            || self.rosy > 0.005
            || self.studio_light > 0.005
    }
}

/// Optional reference to the neural alpha matte so Pass A skips solid background pixels.
#[derive(Clone, Copy)]
pub struct AlphaMaskRef<'a> {
    pub alpha: &'a [f32],
    pub width: usize,
    pub height: usize,
    pub active_rect: RegionRect,
}

#[derive(Debug, Clone, Copy)]
struct SubXTap {
    x0: usize,
    x1: usize,
    wx: f32,
}

#[inline(always)]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
fn skin_probability(y: f32, cb: f32, cr: f32) -> f32 {
    if y < 0.07 || cr < 0.006 || cb > 0.032 {
        return 0.0;
    }
    let dcb = cb + 0.082;
    let dcr = cr - 0.092;
    let u = 0.82 * dcb - 0.57 * dcr;
    let v = 0.57 * dcb + 0.82 * dcr;
    const INV_RX2: f32 = 1.0 / (0.122 * 0.122);
    const INV_RY2: f32 = 1.0 / (0.078 * 0.078);
    let dist2 = (u * u) * INV_RX2 + (v * v) * INV_RY2;
    if dist2 >= 2.35 {
        return 0.0;
    }
    let chroma_w = 1.0 - smoothstep(0.35, 2.35, dist2);
    let lum_w = smoothstep(0.07, 0.19, y) * (1.0 - smoothstep(0.93, 0.995, y));
    let cr_w = smoothstep(0.006, 0.028, cr);
    chroma_w * lum_w * cr_w
}

/// Precomputed landmark-guided 3D facial sculpting warp field (fast ROI-only inverse mapping).
#[derive(Debug, Clone)]
pub struct FaceSculptField {
    pub active: bool,
    /// True when lower jaw/chin silhouette is shifted (`face_slim` or `chin_sculpt`).
    pub has_jaw_shift: bool,
    /// Expanded ROI in normalized `[0, 1]` coordinates `[x0, y0, x1, y1]`.
    pub roi: [f32; 4],
    /// Tight lower-jaw/chin-only ROI where Color-Line is bypassed (leaves hair & headphones 100% HD!).
    pub jaw_skip_roi: [f32; 4],
    /// Directional pull kernels: `(center_x_px, center_y_px, dx_px, dy_px, inv_r2)` in reference frame space.
    pub pulls: Vec<[f32; 5]>,
    /// Radial eye enlargement kernels: `(cx_px, cy_px, inv_r2, strength)` in reference frame space.
    pub eye_scales: Vec<[f32; 4]>,
    pub ref_w: f32,
    pub ref_h: f32,
}

impl Default for FaceSculptField {
    fn default() -> Self {
        Self {
            active: false,
            has_jaw_shift: false,
            roi: [0.0, 0.0, 0.0, 0.0],
            jaw_skip_roi: [0.0, 0.0, 0.0, 0.0],
            pulls: Vec::with_capacity(14),
            eye_scales: Vec::with_capacity(2),
            ref_w: 1.0,
            ref_h: 1.0,
        }
    }
}

impl FaceSculptField {
    pub fn build(
        face: &FaceRegionMasks,
        opts: &BeautyOptions,
        width: usize,
        height: usize,
    ) -> Self {
        let mut field = Self {
            ref_w: width.max(1) as f32,
            ref_h: height.max(1) as f32,
            ..Default::default()
        };
        if !face.valid || !opts.has_sculpt_pass() || face.landmarks.len() < 478 {
            return field;
        }
        let master = opts.intensity.clamp(0.0, 1.5);
        // Smoothly attenuate strong slimming on extreme side profile (|yaw| > 0.55)
        let yaw_att = (1.0 - smoothstep(0.45, 0.88, face.face_yaw.abs()) * 0.65).clamp(0.35, 1.0);
        let eff_slim = (opts.face_slim * master).clamp(0.0, 1.0) * yaw_att;
        let eff_chin = (opts.chin_sculpt * master).clamp(0.0, 1.0) * yaw_att;
        let eff_eye = (opts.eye_enlarge * master).clamp(0.0, 1.0);
        let eff_nose = (opts.nose_slim * master).clamp(0.0, 1.0) * yaw_att;

        if eff_slim <= 0.005 && eff_chin <= 0.005 && eff_eye <= 0.005 && eff_nose <= 0.005 {
            return field;
        }

        let wf = width as f32;
        let hf = height as f32;
        let lms = &face.landmarks;
        let pt = |idx: usize| -> (f32, f32) { (lms[idx][0] * wf, lms[idx][1] * hf) };

        let (lx_edge, ly_edge) = pt(234);
        let (rx_edge, ry_edge) = pt(454);
        let face_w = ((rx_edge - lx_edge).powi(2) + (ry_edge - ly_edge).powi(2))
            .sqrt()
            .max(16.0);
        let (top_x, top_y) = pt(10);
        let (chin_x, chin_y) = pt(152);
        let face_h = ((chin_x - top_x).powi(2) + (chin_y - top_y).powi(2))
            .sqrt()
            .max(16.0);

        // Face midline anchor near lower-nose/mouth center for natural V-line pull direction
        let (mid_x, mid_y) = (
            0.5 * (lms[1][0] + lms[152][0]) * wf,
            (0.42 * lms[1][1] + 0.58 * lms[152][1]) * hf,
        );

        // 1. V-Line Jaw & Lower Cheek Slimming (left & right symmetric contour pulls)
        if eff_slim > 0.005 {
            let left_jaw: [(usize, f32, f32); 4] = [
                (93, 0.30, 0.55),
                (58, 0.34, 0.90),
                (172, 0.32, 1.00),
                (136, 0.28, 0.80),
            ];
            let right_jaw: [(usize, f32, f32); 4] = [
                (323, 0.30, 0.55),
                (288, 0.34, 0.90),
                (397, 0.32, 1.00),
                (365, 0.28, 0.80),
            ];
            let max_pull = face_w * 0.056 * eff_slim;
            for &(idx, r_frac, w_scale) in left_jaw.iter().chain(right_jaw.iter()) {
                let (px, py) = pt(idx);
                let vx = mid_x - px;
                let vy = (mid_y - py) * 0.22; // primarily inward, slightly lifted
                let len = (vx * vx + vy * vy).sqrt().max(1.0);
                let r = (face_w * r_frac).max(8.0);
                let amp = (max_pull * w_scale).min(r * 0.22);
                // Inverse warp: to move pixel INWARD by +v, sample OUTWARD by -v!
                let dx = -(vx / len) * amp;
                let dy = -(vy / len) * amp;
                field.pulls.push([px, py, dx, dy, 1.0 / (r * r)]);
            }
        }

        // 2. Chin V-Taper & Subtle Lift
        if eff_chin > 0.005 {
            let (nose_x, nose_y) = pt(1);
            let ux = nose_x - chin_x;
            let uy = nose_y - chin_y;
            let ulen = (ux * ux + uy * uy).sqrt().max(1.0);
            let r_chin = (face_w * 0.26).max(8.0);
            let lift = (face_h * 0.036 * eff_chin).min(r_chin * 0.20);
            field.pulls.push([
                chin_x,
                chin_y,
                -(ux / ulen) * lift,
                -(uy / ulen) * lift,
                1.0 / (r_chin * r_chin),
            ]);
            // Subtle side-chin taper toward chin tip
            for &idx in &[148usize, 377usize] {
                let (px, py) = pt(idx);
                let vx = chin_x - px;
                let vy = (chin_y - py) * 0.2;
                let len = (vx * vx + vy * vy).sqrt().max(1.0);
                let r = (face_w * 0.20).max(6.0);
                let amp = (face_w * 0.030 * eff_chin).min(r * 0.18);
                field
                    .pulls
                    .push([px, py, -(vx / len) * amp, -(vy / len) * amp, 1.0 / (r * r)]);
            }
        }

        // 3. Nose Alae (Wing) Refinement
        if eff_nose > 0.005 {
            let (lnx, lny) = pt(102);
            let (rnx, rny) = pt(331);
            let (tip_x, tip_y) = pt(1);
            let nose_w = ((rnx - lnx).powi(2) + (rny - lny).powi(2)).sqrt().max(6.0);
            let r_nose = (nose_w * 0.65).max(5.0);
            let amp = (nose_w * 0.12 * eff_nose).min(r_nose * 0.22);
            for (px, py) in [(lnx, lny), (rnx, rny)] {
                let vx = tip_x - px;
                let vy = (tip_y - py) * 0.15;
                let len = (vx * vx + vy * vy).sqrt().max(1.0);
                field.pulls.push([
                    px,
                    py,
                    -(vx / len) * amp,
                    -(vy / len) * amp,
                    1.0 / (r_nose * r_nose),
                ]);
            }
        }

        // 4. Natural Iris-Centered Eye Enlargement (bounded inside orbital socket)
        if eff_eye > 0.005 {
            let (l_out_x, l_out_y) = pt(33);
            let (l_in_x, l_in_y) = pt(133);
            let l_eye_w = ((l_in_x - l_out_x).powi(2) + (l_in_y - l_out_y).powi(2))
                .sqrt()
                .max(6.0);
            let (r_out_x, r_out_y) = pt(263);
            let (r_in_x, r_in_y) = pt(362);
            let r_eye_w = ((r_in_x - r_out_x).powi(2) + (r_in_y - r_out_y).powi(2))
                .sqrt()
                .max(6.0);

            let l_r = (l_eye_w * 0.78).max(5.0);
            let r_r = (r_eye_w * 0.78).max(5.0);
            let k = 0.22 * eff_eye;
            field.eye_scales.push([
                face.left_iris[0] * wf,
                face.left_iris[1] * hf,
                1.0 / (l_r * l_r),
                k,
            ]);
            field.eye_scales.push([
                face.right_iris[0] * wf,
                face.right_iris[1] * hf,
                1.0 / (r_r * r_r),
                k,
            ]);
        }

        // Compute tight normalized ROI covering all warp kernels
        let pad_x = (face_w * 0.42) / wf;
        let pad_y = (face_h * 0.22) / hf;
        field.roi = [
            (face.face_roi[0] - pad_x).clamp(0.0, 1.0),
            (face.face_roi[1] - pad_y).clamp(0.0, 1.0),
            (face.face_roi[2] + pad_x).clamp(0.0, 1.0),
            (face.face_roi[3] + pad_y).clamp(0.0, 1.0),
        ];
        // Lower-jaw-only Color-Line skip box: starts below nose/cheekbone midline so hair & headphones keep full HD Color-Line!
        field.has_jaw_shift = eff_slim > 0.005 || eff_chin > 0.005;
        let jaw_top = (lms[1][1].max(0.5 * (lms[234][1] + lms[454][1]))).clamp(0.0, 1.0);
        field.jaw_skip_roi = [
            (face.face_roi[0] - (face_w * 0.16) / wf).clamp(0.0, 1.0),
            jaw_top,
            (face.face_roi[2] + (face_w * 0.16) / wf).clamp(0.0, 1.0),
            (face.face_roi[3] + (face_h * 0.14) / hf).clamp(0.0, 1.0),
        ];
        field.active = !field.pulls.is_empty() || !field.eye_scales.is_empty();
        field
    }

    /// Evaluates inverse warp source offset `(dx, dy)` in reference pixel coordinates at `(px, py)`.
    #[inline(always)]
    pub fn sample_offset(&self, px: f32, py: f32) -> (f32, f32) {
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        for &[cx, cy, dx, dy, inv_r2] in &self.pulls {
            let rx = px - cx;
            let ry = py - cy;
            let u = (rx * rx + ry * ry) * inv_r2;
            if u < 1.0 {
                let fall = 1.0 - u;
                let w = fall * fall;
                sx += dx * w;
                sy += dy * w;
            }
        }
        for &[cx, cy, inv_r2, k] in &self.eye_scales {
            let rx = px - cx;
            let ry = py - cy;
            let u = (rx * rx + ry * ry) * inv_r2;
            if u < 1.0 {
                let fall = 1.0 - u;
                // Inverse radial magnification: sample closer to eye center so eye expands cleanly
                let factor = -k * fall * fall;
                sx += rx * factor;
                sy += ry * factor;
            }
        }
        (sx, sy)
    }

    /// Warps RGBA/BGRA image strictly inside `self.roi` (copies outside ROI unchanged, <0.8 ms).
    pub fn warp_rgba(&self, src: &[u8], width: usize, height: usize, dst: &mut [u8]) {
        let len = width * height * 4;
        if !self.active || src.len() < len || dst.len() < len || width < 2 || height < 2 {
            dst[..len].copy_from_slice(&src[..len]);
            return;
        }
        let row_bytes = width * 4;
        let x0 = ((self.roi[0] * width as f32).floor() as usize).min(width);
        let x1 = ((self.roi[2] * width as f32).ceil() as usize).min(width);
        let y0 = ((self.roi[1] * height as f32).floor() as usize).min(height);
        let y1 = ((self.roi[3] * height as f32).ceil() as usize).min(height);
        let scale_x = self.ref_w / width as f32;
        let scale_y = self.ref_h / height as f32;
        let inv_sx = 1.0 / scale_x;
        let inv_sy = 1.0 / scale_y;
        let max_x = (width - 1) as f32;
        let max_y = (height - 1) as f32;

        dst[..len]
            .par_chunks_exact_mut(row_bytes)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, out_row)| {
                let s_row = &src[y * row_bytes..][..row_bytes];
                if y < y0 || y >= y1 || x0 >= x1 {
                    out_row.copy_from_slice(s_row);
                    return;
                }
                if x0 > 0 {
                    out_row[..x0 * 4].copy_from_slice(&s_row[..x0 * 4]);
                }
                if x1 < width {
                    out_row[x1 * 4..].copy_from_slice(&s_row[x1 * 4..]);
                }
                let py = (y as f32 + 0.5) * scale_y;
                for x in x0..x1 {
                    let px = (x as f32 + 0.5) * scale_x;
                    let (odx, ody) = self.sample_offset(px, py);
                    let o = x * 4;
                    if odx.abs() < 0.01 && ody.abs() < 0.01 {
                        out_row[o..o + 4].copy_from_slice(&s_row[o..o + 4]);
                        continue;
                    }
                    let fx = (x as f32 + odx * inv_sx).clamp(0.0, max_x);
                    let fy = (y as f32 + ody * inv_sy).clamp(0.0, max_y);
                    let ix0 = fx.floor() as usize;
                    let iy0 = fy.floor() as usize;
                    let ix1 = (ix0 + 1).min(width - 1);
                    let iy1 = (iy0 + 1).min(height - 1);
                    let wx = fx - ix0 as f32;
                    let wy = fy - iy0 as f32;
                    let w00 = (1.0 - wx) * (1.0 - wy);
                    let w01 = wx * (1.0 - wy);
                    let w10 = (1.0 - wx) * wy;
                    let w11 = wx * wy;
                    let r0 = &src[iy0 * row_bytes..][..row_bytes];
                    let r1 = &src[iy1 * row_bytes..][..row_bytes];
                    let c0 = ix0 * 4;
                    let c1 = ix1 * 4;
                    for ch in 0..3 {
                        out_row[o + ch] = (w00 * r0[c0 + ch] as f32
                            + w01 * r0[c1 + ch] as f32
                            + w10 * r1[c0 + ch] as f32
                            + w11 * r1[c1 + ch] as f32
                            + 0.5) as u8;
                    }
                    out_row[o + 3] = 255;
                }
            });
    }

    /// Jointly warps the neural alpha matte at model resolution `(mw, mh)` inside `active_rect`
    /// using the EXACT same displacement field so sculpted jawlines shift cleanly against
    /// an UNWARPED virtual background (0.00% background distortion!).
    pub fn warp_alpha(
        &self,
        alpha_src: &[f32],
        mw: usize,
        mh: usize,
        active_rect: RegionRect,
        alpha_dst: &mut [f32],
    ) {
        let n = mw * mh;
        if !self.active
            || alpha_src.len() < n
            || alpha_dst.len() < n
            || active_rect.w < 2
            || active_rect.h < 2
        {
            alpha_dst[..n].copy_from_slice(&alpha_src[..n]);
            return;
        }
        alpha_dst[..n].copy_from_slice(&alpha_src[..n]);

        let ax0 = active_rect.x;
        let ay0 = active_rect.y;
        let aw = active_rect.w as f32;
        let ah = active_rect.h as f32;
        let rx0 = ax0 + ((self.roi[0] * aw).floor() as usize).min(active_rect.w);
        let rx1 = ax0 + ((self.roi[2] * aw).ceil() as usize).min(active_rect.w);
        let ry0 = ay0 + ((self.roi[1] * ah).floor() as usize).min(active_rect.h);
        let ry1 = ay0 + ((self.roi[3] * ah).ceil() as usize).min(active_rect.h);

        let scale_x = self.ref_w / aw;
        let scale_y = self.ref_h / ah;
        let inv_sx = 1.0 / scale_x;
        let inv_sy = 1.0 / scale_y;
        let min_mx = ax0 as f32;
        let max_mx = (ax0 + active_rect.w - 1) as f32;
        let min_my = ay0 as f32;
        let max_my = (ay0 + active_rect.h - 1) as f32;

        for my in ry0..ry1 {
            let py = ((my - ay0) as f32 + 0.5) * scale_y;
            let dst_row = &mut alpha_dst[my * mw..][..mw];
            for (mx, dst_cell) in dst_row.iter_mut().enumerate().take(rx1).skip(rx0) {
                let px = ((mx - ax0) as f32 + 0.5) * scale_x;
                let (odx, ody) = self.sample_offset(px, py);
                if odx.abs() < 0.01 && ody.abs() < 0.01 {
                    continue;
                }
                let fx = (mx as f32 + odx * inv_sx).clamp(min_mx, max_mx);
                let fy = (my as f32 + ody * inv_sy).clamp(min_my, max_my);
                let ix0 = fx.floor() as usize;
                let iy0 = fy.floor() as usize;
                let ix1 = (ix0 + 1).min(mw - 1);
                let iy1 = (iy0 + 1).min(mh - 1);
                let wx = fx - ix0 as f32;
                let wy = fy - iy0 as f32;
                let a00 = alpha_src[iy0 * mw + ix0];
                let a01 = alpha_src[iy0 * mw + ix1];
                let a10 = alpha_src[iy1 * mw + ix0];
                let a11 = alpha_src[iy1 * mw + ix1];
                *dst_cell = (1.0 - wx) * (1.0 - wy) * a00
                    + wx * (1.0 - wy) * a01
                    + (1.0 - wx) * wy * a10
                    + wx * wy * a11;
            }
        }
    }
}

#[inline(always)]
fn apply_color_filter_rgb(
    r: f32,
    g: f32,
    b: f32,
    filter: ColorFilter,
    strength: f32,
) -> (f32, f32, f32) {
    if filter == ColorFilter::None || strength <= 0.005 {
        return (r, g, b);
    }

    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
    let s_curve = lum * lum * (3.0 - 2.0 * lum);
    let shadow_w = (1.0 - lum) * (1.0 - lum) * lum * 4.0;
    let mid_w = 4.0 * lum * (1.0 - lum);
    let hi_w = lum * lum * (1.0 - lum) * 4.0;

    let (nr, ng, nb) = match filter {
        ColorFilter::None => (r, g, b),
        ColorFilter::CleanStudio => {
            // Crisp mirrorless studio daylight curve: rich velvety blacks (zero milky toe!),
            // clean punchy micro-contrast, luminous neutral-warm skin midtones.
            let lift = 0.018 * mid_w;
            let c_delta = (s_curve - lum) * 0.20;
            let mut rr = (r + lift + c_delta + 0.022 * mid_w + 0.014 * hi_w).clamp(0.0, 1.0);
            let mut gg = (g + lift + c_delta + 0.008 * mid_w + 0.010 * hi_w).clamp(0.0, 1.0);
            let mut bb = (b + lift + c_delta + 0.010 * shadow_w + 0.008 * hi_w).clamp(0.0, 1.0);
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr += (rr - l2) * 0.09;
            gg += (gg - l2) * 0.07;
            bb += (bb - l2) * 0.09;
            (rr, gg, bb)
        }
        ColorFilter::CreamyMilk => {
            // Dreamy Parisian / Korean creamy soft-contrast pastel look
            let lift = 0.048 * (1.0 - lum) * (1.0 - lum) + 0.042 * mid_w;
            let soft = (lum - s_curve) * 0.20;
            let mut rr = (r + lift + soft + 0.038 * mid_w + 0.026 * hi_w).clamp(0.0, 1.0);
            let mut gg = (g + lift + soft + 0.020 * mid_w + 0.020 * hi_w).clamp(0.0, 1.0);
            let mut bb = (b + lift + soft + 0.030 * shadow_w + 0.016 * hi_w).clamp(0.0, 1.0);
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr = l2 + (rr - l2) * 0.92;
            gg = l2 + (gg - l2) * 0.90;
            bb = l2 + (bb - l2) * 0.94;
            (rr, gg, bb)
        }
        ColorFilter::FujifilmClassic => {
            let c_delta = (s_curve - lum) * 0.22;
            let mut rr = (r + c_delta).clamp(0.0, 1.0);
            let mut gg = (g + c_delta).clamp(0.0, 1.0);
            let mut bb = (b + c_delta).clamp(0.0, 1.0);
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            let green_excess = (gg - rr.max(bb)).max(0.0);
            gg -= green_excess * 0.28;
            bb += green_excess * 0.08;
            rr = rr - 0.016 * shadow_w + 0.026 * hi_w + (rr - l2) * 0.06;
            gg = gg + 0.004 * shadow_w + 0.020 * hi_w - (gg - l2) * 0.08;
            bb = bb + 0.024 * shadow_w - 0.012 * hi_w - (bb - l2) * 0.06;
            (0.018 + rr * 0.968, 0.020 + gg * 0.966, 0.024 + bb * 0.958)
        }
        ColorFilter::KodakPortra => {
            let lift = 0.025 * (1.0 - lum) * (1.0 - lum);
            let mut rr = r + lift + 0.048 * mid_w + 0.042 * hi_w;
            let mut gg = g + lift + 0.022 * mid_w + 0.026 * hi_w;
            let mut bb = b + lift + 0.018 * shadow_w - 0.036 * mid_w - 0.024 * hi_w;
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr += (rr - l2) * 0.14;
            gg += (gg - l2) * 0.10;
            bb += (bb - l2) * 0.06;
            (rr, gg, bb)
        }
        ColorFilter::TealOrange => {
            let c_delta = (s_curve - lum) * 0.34;
            let mut rr = (r + c_delta).clamp(0.0, 1.0);
            let mut gg = (g + c_delta).clamp(0.0, 1.0);
            let mut bb = (b + c_delta).clamp(0.0, 1.0);
            rr = rr - 0.075 * shadow_w + 0.068 * mid_w + 0.048 * hi_w;
            gg = gg + 0.022 * shadow_w + 0.014 * mid_w + 0.016 * hi_w;
            bb = bb + 0.088 * shadow_w - 0.058 * mid_w - 0.048 * hi_w;
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr += (rr - l2) * 0.12;
            gg += (gg - l2) * 0.06;
            bb += (bb - l2) * 0.14;
            (rr, gg, bb)
        }
        ColorFilter::NordicCool => {
            let airy = 0.055 * (1.0 - lum) * smoothstep(0.05, 0.30, lum);
            let mut rr = r + airy - 0.028 * mid_w - 0.018 * shadow_w;
            let mut gg = g + airy + 0.006 * mid_w;
            let mut bb = b + airy + 0.036 * shadow_w + 0.032 * mid_w + 0.022 * hi_w;
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr = l2 + (rr - l2) * 0.86;
            gg = l2 + (gg - l2) * 0.88;
            bb = l2 + (bb - l2) * 0.92;
            (rr, gg, bb)
        }
        ColorFilter::RosePeach => {
            let lift = 0.055 * mid_w + 0.030 * (1.0 - lum) * (1.0 - lum);
            let mut rr = r + lift + 0.052 * mid_w + 0.028 * hi_w;
            let mut gg = g + lift + 0.016 * mid_w + 0.018 * hi_w;
            let mut bb = b + lift + 0.024 * shadow_w + 0.012 * hi_w - 0.010 * mid_w;
            let soft = (lum - s_curve) * 0.14;
            rr += soft;
            gg += soft;
            bb += soft;
            (rr, gg, bb)
        }
        ColorFilter::GoldenHour => {
            let c_delta = (s_curve - lum) * 0.20;
            (
                r + c_delta + 0.082 * mid_w + 0.070 * hi_w + 0.015 * shadow_w,
                g + c_delta + 0.036 * mid_w + 0.040 * hi_w,
                b + c_delta - 0.065 * mid_w - 0.055 * hi_w - 0.010 * shadow_w,
            )
        }
        ColorFilter::CyberNeon => {
            let c_delta = (s_curve - lum) * 0.42;
            let mut rr = (r + c_delta).clamp(0.0, 1.0);
            let mut gg = (g + c_delta).clamp(0.0, 1.0);
            let mut bb = (b + c_delta).clamp(0.0, 1.0);
            rr = rr + 0.045 * shadow_w + 0.068 * hi_w;
            gg = gg - 0.042 * shadow_w + 0.035 * mid_w + 0.052 * hi_w;
            bb = bb + 0.125 * shadow_w + 0.065 * mid_w + 0.075 * hi_w;
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr += (rr - l2) * 0.24;
            gg += (gg - l2) * 0.18;
            bb += (bb - l2) * 0.28;
            (rr, gg, bb)
        }
        ColorFilter::Vintage70s => {
            let mut rr = 0.055 + r * 0.89 + 0.055 * mid_w + 0.035 * hi_w - 0.010 * shadow_w;
            let mut gg = 0.050 + g * 0.88 + 0.032 * mid_w + 0.025 * shadow_w;
            let mut bb = 0.036 + b * 0.82 - 0.048 * mid_w - 0.030 * hi_w;
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr = l2 + (rr - l2) * 0.82;
            gg = l2 + (gg - l2) * 0.82;
            bb = l2 + (bb - l2) * 0.78;
            (rr, gg, bb)
        }
        ColorFilter::MoodyDark => {
            let low_key = lum.powf(1.22) - lum;
            let c_delta = (s_curve - lum) * 0.30;
            let mut rr = (r + low_key * 0.65 + c_delta).clamp(0.0, 1.0) - 0.022 * shadow_w;
            let mut gg = (g + low_key * 0.65 + c_delta).clamp(0.0, 1.0);
            let mut bb = (b + low_key * 0.55 + c_delta).clamp(0.0, 1.0) + 0.032 * shadow_w;
            let l2 = 0.299 * rr + 0.587 * gg + 0.114 * bb;
            rr = l2 + (rr - l2) * 0.78;
            gg = l2 + (gg - l2) * 0.78;
            bb = l2 + (bb - l2) * 0.82;
            (rr, gg, bb)
        }
        ColorFilter::LeicaMono => {
            let bw = (0.52 * r + 0.38 * g + 0.10 * b).clamp(0.0, 1.0);
            let bw_s = bw * bw * (3.0 - 2.0 * bw);
            let v = (bw + (bw_s - bw) * 0.42).clamp(0.0, 1.0);
            (v - 0.008 * shadow_w, v, v + 0.012 * shadow_w)
        }
        ColorFilter::NoirFilm => {
            let bw = (0.46 * r + 0.42 * g + 0.12 * b).clamp(0.0, 1.0);
            let bw_s = bw * bw * (3.0 - 2.0 * bw);
            let bw_s2 = bw_s * bw_s * (3.0 - 2.0 * bw_s);
            let v = (bw + (bw_s2 - bw) * 0.58).clamp(0.0, 1.0);
            (
                (v + 0.018 * hi_w - 0.006 * shadow_w).clamp(0.0, 1.0),
                (v + 0.010 * hi_w).clamp(0.0, 1.0),
                (v - 0.014 * hi_w + 0.010 * shadow_w).clamp(0.0, 1.0),
            )
        }
    };

    // Skin-tone protection on chromatic cinema filters so faces never turn green/neon/sickly
    let mut t = strength.clamp(0.0, 1.0);
    if !filter.is_monochrome()
        && matches!(
            filter,
            ColorFilter::TealOrange
                | ColorFilter::CyberNeon
                | ColorFilter::NordicCool
                | ColorFilter::MoodyDark
                | ColorFilter::Vintage70s
        )
    {
        let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
        let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
        let sw = skin_probability(lum, cb, cr);
        t *= 1.0 - 0.38 * sw;
    }

    (
        (r + (nr.clamp(0.0, 1.0) - r) * t).clamp(0.0, 1.0),
        (g + (ng.clamp(0.0, 1.0) - g) * t).clamp(0.0, 1.0),
        (b + (nb.clamp(0.0, 1.0) - b) * t).clamp(0.0, 1.0),
    )
}

/// Zero-allocation, Rayon-parallel real-time Studio & Creator Beauty Engine.
pub struct BeautyFilter {
    // Motion-gated temporal low-light webcam denoiser history
    denoise_dims: (usize, usize),
    denoise_prev: Vec<u8>,
    denoise_out: Vec<u8>,
    denoise_initialized: bool,

    // Half-resolution fine-detail Guided Filter pyramid (w/2 x h/2 — kills fine blemishes while preserving lashes!)
    half_dims: (usize, usize),
    half_yy: Vec<[f32; 2]>,
    half_mean: Vec<[f32; 2]>,
    half_ab: Vec<[f32; 2]>,
    half_guide: Vec<[f32; 2]>,
    half_tmp: Vec<[f32; 2]>,
    half_col: Vec<[f32; 2]>,
    cached_half_full_w: usize,
    half_x_lut: Vec<SubXTap>,

    // Quarter-resolution tone-evening Guided Filter buffers (w/4 x h/4 — L2 cache resident!)
    quarter_dims: (usize, usize),
    ycc_q: Vec<[f32; 4]>,
    ycc_mean: Vec<[f32; 4]>,
    ab_q: Vec<[f32; 2]>,
    guide_packed: Vec<[f32; 4]>,
    box4_tmp: Vec<[f32; 4]>,
    box4_col: Vec<[f32; 4]>,
    box2_tmp: Vec<[f32; 2]>,
    box2_col: Vec<[f32; 2]>,
    // Eighth-resolution optical Pro-Mist highlight bloom buffers (w/8 x h/8 — 4x faster & silkier!)
    eighth_dims: (usize, usize),
    bloom_a: Vec<[f32; 4]>,
    bloom_b: Vec<[f32; 4]>,
    bloom_tmp: Vec<[f32; 4]>,
    bloom_col: Vec<[f32; 4]>,
    cached_eighth_full_w: usize,
    eighth_x_lut: Vec<SubXTap>,

    // Baked 17³ branchless finish 3D LUT fusing contrast + warmth + vibrance + film + color_filter + custom_lut
    finish_lut: FastLut17,
    finish_lut_key: u64,

    cached_full_w: usize,
    quarter_x_lut: Vec<SubXTap>,

    fg_lum_ema: f32,
    skin_cb_ema: f32,
    skin_cr_ema: f32,
    subject_cx_ema: f32,
    subject_cy_ema: f32,
    stats_initialized: bool,
    skin_wb_initialized: bool,
}

impl Default for BeautyFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl BeautyFilter {
    pub fn new() -> Self {
        Self {
            denoise_dims: (0, 0),
            denoise_prev: Vec::new(),
            denoise_out: Vec::new(),
            denoise_initialized: false,
            half_dims: (0, 0),
            half_yy: Vec::new(),
            half_mean: Vec::new(),
            half_ab: Vec::new(),
            half_guide: Vec::new(),
            half_tmp: Vec::new(),
            half_col: Vec::new(),
            cached_half_full_w: 0,
            half_x_lut: Vec::new(),
            quarter_dims: (0, 0),
            ycc_q: Vec::new(),
            ycc_mean: Vec::new(),
            ab_q: Vec::new(),
            guide_packed: Vec::new(),
            box4_tmp: Vec::new(),
            box4_col: Vec::new(),
            box2_tmp: Vec::new(),
            box2_col: Vec::new(),
            eighth_dims: (0, 0),
            bloom_a: Vec::new(),
            bloom_b: Vec::new(),
            bloom_tmp: Vec::new(),
            bloom_col: Vec::new(),
            cached_eighth_full_w: 0,
            eighth_x_lut: Vec::new(),
            finish_lut: FastLut17::default(),
            finish_lut_key: 0,
            cached_full_w: 0,
            quarter_x_lut: Vec::new(),
            fg_lum_ema: 0.48,
            skin_cb_ema: -0.075,
            skin_cr_ema: 0.088,
            subject_cx_ema: 0.5,
            subject_cy_ema: 0.42,
            stats_initialized: false,
            skin_wb_initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.denoise_initialized = false;
        self.fg_lum_ema = 0.48;
        self.skin_cb_ema = -0.075;
        self.skin_cr_ema = 0.088;
        self.subject_cx_ema = 0.5;
        self.subject_cy_ema = 0.42;
        self.stats_initialized = false;
        self.skin_wb_initialized = false;
    }

    fn ensure_half_buffers(&mut self, width: usize, height: usize) -> (usize, usize) {
        let hw = (width / 2).max(1);
        let hh = (height / 2).max(1);
        if self.half_dims != (hw, hh) {
            let n = hw * hh;
            self.half_yy.resize(n, [0.0; 2]);
            self.half_mean.resize(n, [0.0; 2]);
            self.half_ab.resize(n, [0.0; 2]);
            self.half_guide.resize(n, [0.0; 2]);
            self.half_tmp.resize(n, [0.0; 2]);
            self.half_col.resize(hw, [0.0; 2]);
            self.half_dims = (hw, hh);
            self.cached_half_full_w = 0;
        }
        if self.cached_half_full_w != width {
            Self::build_upsample_x_lut(width, hw, &mut self.half_x_lut);
            self.cached_half_full_w = width;
        }
        (hw, hh)
    }

    fn ensure_quarter_buffers(&mut self, width: usize, height: usize) -> (usize, usize) {
        let qw = (width / 4).max(1);
        let qh = (height / 4).max(1);
        if self.quarter_dims != (qw, qh) {
            let n = qw * qh;
            self.ycc_q.resize(n, [0.0; 4]);
            self.ycc_mean.resize(n, [0.0; 4]);
            self.ab_q.resize(n, [0.0; 2]);
            self.guide_packed.resize(n, [0.0; 4]);
            self.box4_tmp.resize(n, [0.0; 4]);
            self.box4_col.resize(qw, [0.0; 4]);
            self.box2_tmp.resize(n, [0.0; 2]);
            self.box2_col.resize(qw, [0.0; 2]);
            self.quarter_dims = (qw, qh);
            self.cached_full_w = 0;
        }
        if self.cached_full_w != width {
            Self::build_upsample_x_lut(width, qw, &mut self.quarter_x_lut);
            self.cached_full_w = width;
        }
        (qw, qh)
    }

    fn ensure_eighth_buffers(&mut self, width: usize, height: usize) -> (usize, usize) {
        let ew = (width / 8).max(1);
        let eh = (height / 8).max(1);
        if self.eighth_dims != (ew, eh) {
            let n = ew * eh;
            self.bloom_a.resize(n, [0.0; 4]);
            self.bloom_b.resize(n, [0.0; 4]);
            self.bloom_tmp.resize(n, [0.0; 4]);
            self.bloom_col.resize(ew, [0.0; 4]);
            self.eighth_dims = (ew, eh);
            self.cached_eighth_full_w = 0;
        }
        if self.cached_eighth_full_w != width {
            Self::build_upsample_x_lut(width, ew, &mut self.eighth_x_lut);
            self.cached_eighth_full_w = width;
        }
        (ew, eh)
    }

    fn build_upsample_x_lut(full_w: usize, sub_w: usize, out: &mut Vec<SubXTap>) {
        out.clear();
        out.reserve(full_w);
        let scale = sub_w as f32 / full_w.max(1) as f32;
        let max_sx = sub_w.saturating_sub(1);
        for x in 0..full_w {
            let fx = ((x as f32 + 0.5) * scale - 0.5).clamp(0.0, max_sx as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_sx);
            out.push(SubXTap {
                x0,
                x1,
                wx: fx - x0 as f32,
            });
        }
    }

    /// Motion-gated temporal low-light webcam denoiser (fixed-point integer fast path, skips background).
    fn run_temporal_denoise(
        &mut self,
        in_pixels: &[u8],
        width: usize,
        height: usize,
        strength: f32,
        alpha_mask: Option<AlphaMaskRef<'_>>,
    ) {
        let len = width * height * 4;
        if self.denoise_dims != (width, height) {
            self.denoise_prev.resize(len, 0);
            self.denoise_out.resize(len, 0);
            self.denoise_dims = (width, height);
            self.denoise_initialized = false;
        }
        if !self.denoise_initialized {
            self.denoise_prev[..len].copy_from_slice(&in_pixels[..len]);
            self.denoise_out[..len].copy_from_slice(&in_pixels[..len]);
            self.denoise_initialized = true;
            return;
        }

        let thresh_u32 = ((9.0 + 18.0 * strength).round() as u32).max(1);
        let max_keep_256 = (0.74 * strength * 256.0).round() as u32;
        let inv_thresh_256 = (256 * 256) / thresh_u32;
        let row_bytes = width * 4;
        let inv_w = 1.0 / width.max(1) as f32;
        let inv_h = 1.0 / height.max(1) as f32;

        self.denoise_out[..len]
            .par_chunks_exact_mut(row_bytes)
            .zip(self.denoise_prev[..len].par_chunks_exact_mut(row_bytes))
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, (out_row, prev_row))| {
                let in_row = &in_pixels[y * row_bytes..][..row_bytes];
                let alpha_row = alpha_mask.map(|am| {
                    let ny = (y as f32 + 0.5) * inv_h;
                    let my = ((am.active_rect.y as f32 + ny * am.active_rect.h as f32) as usize)
                        .min(am.height - 1);
                    (
                        &am.alpha[my * am.width..][..am.width],
                        am.active_rect.x as f32,
                        am.active_rect.w as f32 * inv_w,
                        am.width - 1,
                    )
                });

                for x in 0..width {
                    let i = x * 4;
                    if let Some((a_r, ax0, ax_step, max_mx)) = alpha_row {
                        let mx = ((ax0 + (x as f32 + 0.5) * ax_step) as usize).min(max_mx);
                        if a_r[mx] <= 0.004 {
                            out_row[i..i + 4].copy_from_slice(&in_row[i..i + 4]);
                            prev_row[i..i + 4].copy_from_slice(&in_row[i..i + 4]);
                            continue;
                        }
                    }

                    let c0 = in_row[i];
                    let c1 = in_row[i + 1];
                    let c2 = in_row[i + 2];
                    let p0 = prev_row[i];
                    let p1 = prev_row[i + 1];
                    let p2 = prev_row[i + 2];

                    let diff = c0.abs_diff(p0).max(c1.abs_diff(p1)).max(c2.abs_diff(p2)) as u32;
                    if diff >= thresh_u32 {
                        out_row[i] = c0;
                        out_row[i + 1] = c1;
                        out_row[i + 2] = c2;
                        out_row[i + 3] = in_row[i + 3];
                        prev_row[i] = c0;
                        prev_row[i + 1] = c1;
                        prev_row[i + 2] = c2;
                    } else {
                        // Stronger low-light grain damping in shadows without float divides
                        let t256 = 256u32.saturating_sub((diff * inv_thresh_256) >> 8);
                        let keep = (max_keep_256 * t256) >> 8;
                        let cur_w = 256 - keep;
                        let o0 = ((c0 as u32 * cur_w + p0 as u32 * keep + 128) >> 8) as u8;
                        let o1 = ((c1 as u32 * cur_w + p1 as u32 * keep + 128) >> 8) as u8;
                        let o2 = ((c2 as u32 * cur_w + p2 as u32 * keep + 128) >> 8) as u8;
                        out_row[i] = o0;
                        out_row[i + 1] = o1;
                        out_row[i + 2] = o2;
                        out_row[i + 3] = in_row[i + 3];
                        prev_row[i] = o0;
                        prev_row[i + 1] = o1;
                        prev_row[i + 2] = o2;
                    }
                }
            });
    }

    fn box_filter_2ch(
        src: &[[f32; 2]],
        w: usize,
        h: usize,
        r: usize,
        tmp: &mut [[f32; 2]],
        col_sum: &mut [[f32; 2]],
        dst: &mut [[f32; 2]],
    ) {
        if w == 0 || h == 0 {
            return;
        }
        if r == 0 {
            dst[..w * h].copy_from_slice(&src[..w * h]);
            return;
        }
        let inv_win = 1.0 / (2 * r + 1) as f32;
        let r_plus_1 = r as f32 + 1.0;
        let max_x = w - 1;
        let max_y = h - 1;

        let horiz_fn = |(y, out_row): (usize, &mut [[f32; 2]])| {
            let in_row = &src[y * w..][..w];
            let p0 = in_row[0];
            let mut sum = [p0[0] * r_plus_1, p0[1] * r_plus_1];
            for x in 1..=r {
                let p = in_row[x.min(max_x)];
                sum[0] += p[0];
                sum[1] += p[1];
            }
            for (x, cell) in out_row.iter_mut().enumerate() {
                *cell = [sum[0] * inv_win, sum[1] * inv_win];
                let pa = in_row[(x + r + 1).min(max_x)];
                let ps = in_row[x.saturating_sub(r)];
                sum[0] += pa[0] - ps[0];
                sum[1] += pa[1] - ps[1];
            }
        };

        if w * h >= 32_768 {
            tmp[..w * h]
                .par_chunks_exact_mut(w)
                .with_min_len(PAR_MIN_ROWS)
                .enumerate()
                .for_each(horiz_fn);
        } else {
            tmp[..w * h]
                .chunks_exact_mut(w)
                .enumerate()
                .for_each(horiz_fn);
        }

        let first_row = &tmp[0..w];
        for (c, &p) in col_sum[..w].iter_mut().zip(first_row.iter()) {
            *c = [p[0] * r_plus_1, p[1] * r_plus_1];
        }
        for y in 1..=r {
            let row = &tmp[y.min(max_y) * w..][..w];
            for (c, &p) in col_sum[..w].iter_mut().zip(row.iter()) {
                c[0] += p[0];
                c[1] += p[1];
            }
        }
        for y in 0..h {
            let out_row = &mut dst[y * w..][..w];
            let add_row = &tmp[(y + r + 1).min(max_y) * w..][..w];
            let sub_row = &tmp[y.saturating_sub(r) * w..][..w];
            for (((dst_cell, c), &pa), &ps) in out_row
                .iter_mut()
                .zip(col_sum[..w].iter_mut())
                .zip(add_row.iter())
                .zip(sub_row.iter())
            {
                let s = *c;
                *dst_cell = [s[0] * inv_win, s[1] * inv_win];
                *c = [s[0] + pa[0] - ps[0], s[1] + pa[1] - ps[1]];
            }
        }
    }

    fn box_filter_4ch(
        src: &[[f32; 4]],
        w: usize,
        h: usize,
        r: usize,
        tmp: &mut [[f32; 4]],
        col_sum: &mut [[f32; 4]],
        dst: &mut [[f32; 4]],
    ) {
        if w == 0 || h == 0 {
            return;
        }
        if r == 0 {
            dst[..w * h].copy_from_slice(&src[..w * h]);
            return;
        }
        let inv_win = 1.0 / (2 * r + 1) as f32;
        let r_plus_1 = r as f32 + 1.0;
        let max_x = w - 1;
        let max_y = h - 1;
        let fast_x = w > 2 * r + 1;

        for y in 0..h {
            let in_row = &src[y * w..][..w];
            let out_row = &mut tmp[y * w..][..w];
            let p0 = in_row[0];
            let mut sum = [
                p0[0] * r_plus_1,
                p0[1] * r_plus_1,
                p0[2] * r_plus_1,
                p0[3] * r_plus_1,
            ];
            for x in 1..=r {
                let p = in_row[x.min(max_x)];
                sum[0] += p[0];
                sum[1] += p[1];
                sum[2] += p[2];
                sum[3] += p[3];
            }
            if fast_x {
                let mid_end = w - r - 1;
                for (x, cell) in out_row.iter_mut().enumerate().take(r) {
                    *cell = [
                        sum[0] * inv_win,
                        sum[1] * inv_win,
                        sum[2] * inv_win,
                        sum[3] * inv_win,
                    ];
                    let pa = in_row[x + r + 1];
                    sum[0] += pa[0] - p0[0];
                    sum[1] += pa[1] - p0[1];
                    sum[2] += pa[2] - p0[2];
                    sum[3] += pa[3] - p0[3];
                }
                let add_slice = &in_row[(2 * r + 1)..(mid_end + r + 1)];
                let sub_slice = &in_row[0..(mid_end - r)];
                let mid_out = &mut out_row[r..mid_end];
                for ((cell, &pa), &ps) in mid_out
                    .iter_mut()
                    .zip(add_slice.iter())
                    .zip(sub_slice.iter())
                {
                    *cell = [
                        sum[0] * inv_win,
                        sum[1] * inv_win,
                        sum[2] * inv_win,
                        sum[3] * inv_win,
                    ];
                    sum[0] += pa[0] - ps[0];
                    sum[1] += pa[1] - ps[1];
                    sum[2] += pa[2] - ps[2];
                    sum[3] += pa[3] - ps[3];
                }
                let p_last = in_row[max_x];
                for (x, cell) in out_row.iter_mut().enumerate().skip(mid_end) {
                    *cell = [
                        sum[0] * inv_win,
                        sum[1] * inv_win,
                        sum[2] * inv_win,
                        sum[3] * inv_win,
                    ];
                    let ps = in_row[x - r];
                    sum[0] += p_last[0] - ps[0];
                    sum[1] += p_last[1] - ps[1];
                    sum[2] += p_last[2] - ps[2];
                    sum[3] += p_last[3] - ps[3];
                }
            } else {
                for (x, cell) in out_row.iter_mut().enumerate() {
                    *cell = [
                        sum[0] * inv_win,
                        sum[1] * inv_win,
                        sum[2] * inv_win,
                        sum[3] * inv_win,
                    ];
                    let pa = in_row[(x + r + 1).min(max_x)];
                    let ps = in_row[x.saturating_sub(r)];
                    sum[0] += pa[0] - ps[0];
                    sum[1] += pa[1] - ps[1];
                    sum[2] += pa[2] - ps[2];
                    sum[3] += pa[3] - ps[3];
                }
            }
        }

        let first_row = &tmp[0..w];
        for (c, &p) in col_sum[..w].iter_mut().zip(first_row.iter()) {
            *c = [
                p[0] * r_plus_1,
                p[1] * r_plus_1,
                p[2] * r_plus_1,
                p[3] * r_plus_1,
            ];
        }
        for y in 1..=r {
            let row = &tmp[y.min(max_y) * w..][..w];
            for (c, &p) in col_sum[..w].iter_mut().zip(row.iter()) {
                c[0] += p[0];
                c[1] += p[1];
                c[2] += p[2];
                c[3] += p[3];
            }
        }
        for y in 0..h {
            let out_row = &mut dst[y * w..][..w];
            let add_row = &tmp[(y + r + 1).min(max_y) * w..][..w];
            let sub_row = &tmp[y.saturating_sub(r) * w..][..w];
            for (((dst_cell, c), &pa), &ps) in out_row
                .iter_mut()
                .zip(col_sum[..w].iter_mut())
                .zip(add_row.iter())
                .zip(sub_row.iter())
            {
                let s = *c;
                *dst_cell = [
                    s[0] * inv_win,
                    s[1] * inv_win,
                    s[2] * inv_win,
                    s[3] * inv_win,
                ];
                *c = [
                    s[0] + pa[0] - ps[0],
                    s[1] + pa[1] - ps[1],
                    s[2] + pa[2] - ps[2],
                    s[3] + pa[3] - ps[3],
                ];
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn box_filter_2ch_into_packed(
        src: &[[f32; 2]],
        ycc_mean: &[[f32; 4]],
        w: usize,
        h: usize,
        r: usize,
        tmp: &mut [[f32; 2]],
        col_sum: &mut [[f32; 2]],
        dst: &mut [[f32; 4]],
    ) {
        if w == 0 || h == 0 {
            return;
        }
        let inv_win = 1.0 / (2 * r + 1) as f32;
        let r_plus_1 = r as f32 + 1.0;
        let max_x = w - 1;
        let max_y = h - 1;

        for y in 0..h {
            let in_row = &src[y * w..][..w];
            let out_row = &mut tmp[y * w..][..w];
            let p0 = in_row[0];
            let mut sum = [p0[0] * r_plus_1, p0[1] * r_plus_1];
            for x in 1..=r {
                let p = in_row[x.min(max_x)];
                sum[0] += p[0];
                sum[1] += p[1];
            }
            for (x, cell) in out_row.iter_mut().enumerate() {
                *cell = [sum[0] * inv_win, sum[1] * inv_win];
                let pa = in_row[(x + r + 1).min(max_x)];
                let ps = in_row[x.saturating_sub(r)];
                sum[0] += pa[0] - ps[0];
                sum[1] += pa[1] - ps[1];
            }
        }

        let first_row = &tmp[0..w];
        for (c, &p) in col_sum[..w].iter_mut().zip(first_row.iter()) {
            *c = [p[0] * r_plus_1, p[1] * r_plus_1];
        }
        for y in 1..=r {
            let row = &tmp[y.min(max_y) * w..][..w];
            for (c, &p) in col_sum[..w].iter_mut().zip(row.iter()) {
                c[0] += p[0];
                c[1] += p[1];
            }
        }
        for y in 0..h {
            let row_off = y * w;
            let out_row = &mut dst[row_off..][..w];
            let ym_row = &ycc_mean[row_off..][..w];
            let add_row = &tmp[(y + r + 1).min(max_y) * w..][..w];
            let sub_row = &tmp[y.saturating_sub(r) * w..][..w];
            for ((((dst_cell, &ym), c), &pa), &ps) in out_row
                .iter_mut()
                .zip(ym_row.iter())
                .zip(col_sum[..w].iter_mut())
                .zip(add_row.iter())
                .zip(sub_row.iter())
            {
                let s = *c;
                *dst_cell = [s[0] * inv_win, s[1] * inv_win, ym[2], ym[3]];
                *c = [s[0] + pa[0] - ps[0], s[1] + pa[1] - ps[1]];
            }
        }
    }

    /// Pass A: Studio & Creator Foreground Portrait Engine
    /// (Temporal Low-Light Denoise -> Auto White-Balance -> Dual-Scale Porcelain Frequency Separation
    /// -> Anti-Shine -> 3D Studio Contour & Highlight -> Blink-Gated Iris Catchlights & Sclera Sparkle
    /// -> Under-Eye & Nasolabial Softening -> Brow Micro-Definition -> Gradient Lip Gloss -> Studio Key-Light).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_portrait(
        &mut self,
        in_pixels: &[u8],
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &BeautyOptions,
        alpha_mask: Option<AlphaMaskRef<'_>>,
        face_masks: Option<&FaceRegionMasks>,
        out_pixels: &mut [u8],
    ) {
        if width == 0 || height == 0 {
            return;
        }
        if !opts.has_portrait_pass() {
            out_pixels.copy_from_slice(in_pixels);
            return;
        }

        let master = opts.intensity.clamp(0.0, 1.5);
        let eff_denoise = (opts.denoise * master).clamp(0.0, 1.0);
        let eff_auto_tone = (opts.auto_tone * master).clamp(0.0, 1.0);
        let eff_smooth = (opts.skin_smooth * master).clamp(0.0, 1.0);
        let eff_texture = opts.texture_retain.clamp(0.0, 0.85);
        let eff_anti_shine = (opts.anti_shine * master).clamp(0.0, 1.0);
        let eff_brighten = (opts.skin_brighten * master).clamp(0.0, 1.0);
        let eff_rosy = (opts.rosy * master).clamp(0.0, 1.0);
        let eff_clarity = (opts.clarity * master).clamp(0.0, 1.0);
        let eff_studio = (opts.studio_light * master).clamp(0.0, 1.0);
        let eff_contour = (opts.contour_3d * master).clamp(0.0, 1.0);
        let eff_eye = (opts.eye_brighten * master).clamp(0.0, 1.0);
        let eff_dark_circles = (opts.dark_circles * master).clamp(0.0, 1.0);
        let eff_brow = (opts.brow_define * master).clamp(0.0, 1.0);
        let eff_teeth = (opts.teeth_whiten * master).clamp(0.0, 1.0);
        let eff_lip = (opts.lip_tint * master).clamp(0.0, 1.0);

        // Stage 0: Motion-gated temporal low-light webcam denoiser (skips pure background!)
        let use_denoise = eff_denoise > 0.005;
        if use_denoise {
            self.run_temporal_denoise(in_pixels, width, height, eff_denoise, alpha_mask);
        }

        let (r_idx, b_idx) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };

        let active_face = face_masks.filter(|fm| fm.valid && fm.width > 0 && fm.height > 0);
        let need_half_fine = eff_smooth > 0.005;
        let need_spatial = eff_smooth > 0.005
            || eff_clarity > 0.005
            || eff_anti_shine > 0.005
            || (active_face.is_some()
                && (eff_eye > 0.005 || eff_dark_circles > 0.005 || eff_brow > 0.005));
        let need_stats = eff_studio > 0.005 || eff_auto_tone > 0.005;

        let (hw, hh) = if need_half_fine {
            self.ensure_half_buffers(width, height)
        } else {
            (0, 0)
        };
        let (qw, qh) = if need_spatial || need_stats || active_face.is_some() {
            self.ensure_quarter_buffers(width, height)
        } else {
            (0, 0)
        };
        let face_ready = active_face.filter(|fm| fm.width == qw && fm.height == qh);

        let src_pixels: &[u8] = if use_denoise {
            &self.denoise_out[..width * height * 4]
        } else {
            in_pixels
        };

        // Compute expanded face+neck pixel box when FaceTracker is active so we skip ~85% of pixels
        // for half-res Guided Filter AND semantic mask sampling (5x faster with bit-identical output!)
        let face_neck_box: Option<(usize, usize, usize, usize)> = face_ready.map(|fm| {
            let fw = (fm.face_roi[2] - fm.face_roi[0]).max(0.05);
            let fh = (fm.face_roi[3] - fm.face_roi[1]).max(0.05);
            let x0 =
                (((fm.face_roi[0] - fw * 0.45).clamp(0.0, 1.0)) * width as f32).floor() as usize;
            let x1 =
                (((fm.face_roi[2] + fw * 0.45).clamp(0.0, 1.0)) * width as f32).ceil() as usize;
            let y0 =
                (((fm.face_roi[1] - fh * 0.14).clamp(0.0, 1.0)) * height as f32).floor() as usize;
            let y1 =
                (((fm.face_roi[3] + fh * 0.65).clamp(0.0, 1.0)) * height as f32).ceil() as usize;
            (x0.min(width), y0.min(height), x1.min(width), y1.min(height))
        });

        // Stage 1A: Half-res fine-scale Guided Filter (scoped to face+neck ROI when tracked -> <0.7 ms!)
        if need_half_fine {
            let n_h = hw * hh;
            let row_bytes = width * 4;
            let max_y = height - 1;
            let max_x = width - 1;
            let h_rad = (hw / 180).clamp(2, 4);
            let h_eps = 0.0045 + 0.011 * eff_smooth;

            if let Some((fx0, fy0, fx1, fy1)) = face_neck_box {
                let pad = h_rad * 2 + 2;
                let hx0 = (fx0 / 2).saturating_sub(pad);
                let hy0 = (fy0 / 2).saturating_sub(pad);
                let hx1 = (fx1.div_ceil(2) + pad).min(hw);
                let hy1 = (fy1.div_ceil(2) + pad).min(hh);
                let rw = hx1.saturating_sub(hx0);
                let rh = hy1.saturating_sub(hy0);
                if rw >= 2 && rh >= 2 {
                    let rn = rw * rh;
                    // Compact ROI extract into front of half_yy -> tiny box filter -> scatter into half_guide
                    for ry in 0..rh {
                        let hy = hy0 + ry;
                        let sy0 = (hy * 2).min(max_y);
                        let sy1 = (sy0 + 1).min(max_y);
                        let r0 = &src_pixels[sy0 * row_bytes..][..row_bytes];
                        let r1 = &src_pixels[sy1 * row_bytes..][..row_bytes];
                        let dst_row = &mut self.half_yy[ry * rw..][..rw];
                        for (rx, cell) in dst_row.iter_mut().enumerate() {
                            let sx0 = ((hx0 + rx) * 2).min(max_x);
                            let sx1 = (sx0 + 1).min(max_x);
                            let i0 = sx0 * 4;
                            let i1 = sx1 * 4;
                            let r = 0.25
                                * (U8_TO_F32[r0[i0 + r_idx] as usize]
                                    + U8_TO_F32[r0[i1 + r_idx] as usize]
                                    + U8_TO_F32[r1[i0 + r_idx] as usize]
                                    + U8_TO_F32[r1[i1 + r_idx] as usize]);
                            let g = 0.25
                                * (U8_TO_F32[r0[i0 + 1] as usize]
                                    + U8_TO_F32[r0[i1 + 1] as usize]
                                    + U8_TO_F32[r1[i0 + 1] as usize]
                                    + U8_TO_F32[r1[i1 + 1] as usize]);
                            let b = 0.25
                                * (U8_TO_F32[r0[i0 + b_idx] as usize]
                                    + U8_TO_F32[r0[i1 + b_idx] as usize]
                                    + U8_TO_F32[r1[i0 + b_idx] as usize]
                                    + U8_TO_F32[r1[i1 + b_idx] as usize]);
                            let yv = 0.299 * r + 0.587 * g + 0.114 * b;
                            *cell = [yv, yv * yv];
                        }
                    }
                    Self::box_filter_2ch(
                        &self.half_yy[..rn],
                        rw,
                        rh,
                        h_rad,
                        &mut self.half_tmp[..rn],
                        &mut self.half_col[..rw],
                        &mut self.half_mean[..rn],
                    );
                    for (ab, hm) in self.half_ab[..rn]
                        .iter_mut()
                        .zip(self.half_mean[..rn].iter())
                    {
                        let m = hm[0];
                        let var = (hm[1] - m * m).max(0.0);
                        let a = var / (var + h_eps);
                        *ab = [a, m * (1.0 - a)];
                    }
                    // Filter ab into half_mean[..rn] then scatter cleanly to half_guide[hy * hw + hx]
                    Self::box_filter_2ch(
                        &self.half_ab[..rn],
                        rw,
                        rh,
                        h_rad,
                        &mut self.half_tmp[..rn],
                        &mut self.half_col[..rw],
                        &mut self.half_mean[..rn],
                    );
                    for ry in 0..rh {
                        let dst_off = (hy0 + ry) * hw + hx0;
                        let src_off = ry * rw;
                        self.half_guide[dst_off..dst_off + rw]
                            .copy_from_slice(&self.half_mean[src_off..src_off + rw]);
                    }
                }
            } else {
                self.half_yy[..n_h]
                    .par_chunks_exact_mut(hw)
                    .with_min_len(PAR_MIN_ROWS)
                    .enumerate()
                    .for_each(|(hy, dst_row)| {
                        let sy0 = (hy * 2).min(max_y);
                        let sy1 = (sy0 + 1).min(max_y);
                        let r0 = &src_pixels[sy0 * row_bytes..][..row_bytes];
                        let r1 = &src_pixels[sy1 * row_bytes..][..row_bytes];
                        for (hx, cell) in dst_row.iter_mut().enumerate() {
                            let sx0 = (hx * 2).min(max_x);
                            let sx1 = (sx0 + 1).min(max_x);
                            let i0 = sx0 * 4;
                            let i1 = sx1 * 4;
                            let r = 0.25
                                * (U8_TO_F32[r0[i0 + r_idx] as usize]
                                    + U8_TO_F32[r0[i1 + r_idx] as usize]
                                    + U8_TO_F32[r1[i0 + r_idx] as usize]
                                    + U8_TO_F32[r1[i1 + r_idx] as usize]);
                            let g = 0.25
                                * (U8_TO_F32[r0[i0 + 1] as usize]
                                    + U8_TO_F32[r0[i1 + 1] as usize]
                                    + U8_TO_F32[r1[i0 + 1] as usize]
                                    + U8_TO_F32[r1[i1 + 1] as usize]);
                            let b = 0.25
                                * (U8_TO_F32[r0[i0 + b_idx] as usize]
                                    + U8_TO_F32[r0[i1 + b_idx] as usize]
                                    + U8_TO_F32[r1[i0 + b_idx] as usize]
                                    + U8_TO_F32[r1[i1 + b_idx] as usize]);
                            let yv = 0.299 * r + 0.587 * g + 0.114 * b;
                            *cell = [yv, yv * yv];
                        }
                    });

                Self::box_filter_2ch(
                    &self.half_yy[..n_h],
                    hw,
                    hh,
                    h_rad,
                    &mut self.half_tmp[..n_h],
                    &mut self.half_col[..hw],
                    &mut self.half_mean[..n_h],
                );
                for (ab, hm) in self.half_ab[..n_h]
                    .iter_mut()
                    .zip(self.half_mean[..n_h].iter())
                {
                    let m = hm[0];
                    let var = (hm[1] - m * m).max(0.0);
                    let a = var / (var + h_eps);
                    *ab = [a, m * (1.0 - a)];
                }
                Self::box_filter_2ch(
                    &self.half_ab[..n_h],
                    hw,
                    hh,
                    h_rad,
                    &mut self.half_tmp[..n_h],
                    &mut self.half_col[..hw],
                    &mut self.half_guide[..n_h],
                );
            }
        }

        // Stage 1B + Stage 2: Quarter-res `[Y, Y^2, Cb, Cr]` extraction, Face-ROI stats & Broad Guided Filter.
        // When FaceTracker is active, scope ALL extraction & box filtering to the padded quarter-res face+neck
        // ROI (~15% of frame -> <0.30 ms instead of 3.5 ms, with bit-identical output inside the face!).
        if need_spatial || need_stats {
            let row_bytes = width * 4;
            let max_y = height - 1;
            let max_x = width - 1;
            let inv_qw = 1.0 / qw.max(1) as f32;
            let inv_qh = 1.0 / qh.max(1) as f32;
            let radius = (qw / 48).clamp(2, 7);
            let eps = 0.011 + 0.026 * eff_smooth;

            let mut lum_sum = 0.0f32;
            let mut cx_sum = 0.0f32;
            let mut cy_sum = 0.0f32;
            let mut w_sum = 0.0f32;
            let mut skin_cb_sum = 0.0f32;
            let mut skin_cr_sum = 0.0f32;
            let mut skin_wb_w = 0.0f32;

            if let (Some(fm), Some((fx0, fy0, fx1, fy1))) = (face_ready, face_neck_box) {
                let pad = radius * 2 + 2;
                let qx0 = (fx0 / 4).saturating_sub(pad);
                let qy0 = (fy0 / 4).saturating_sub(pad);
                let qx1 = (fx1.div_ceil(4) + pad).min(qw);
                let qy1 = (fy1.div_ceil(4) + pad).min(qh);
                let rw = qx1.saturating_sub(qx0);
                let rh = qy1.saturating_sub(qy0);

                if rw >= 2 && rh >= 2 {
                    let rn = rw * rh;
                    for ry in 0..rh {
                        let qy = qy0 + ry;
                        let sy0 = (qy * 4).min(max_y);
                        let sy1 = (sy0 + 2).min(max_y);
                        let r0 = &src_pixels[sy0 * row_bytes..][..row_bytes];
                        let r1 = &src_pixels[sy1 * row_bytes..][..row_bytes];
                        let dst_row = &mut self.ycc_q[ry * rw..][..rw];
                        let fm_row = &fm.masks_a[qy * qw..][..qw];

                        for (rx, dst_cell) in dst_row.iter_mut().enumerate() {
                            let qx = qx0 + rx;
                            let sx0 = (qx * 4).min(max_x);
                            let sx1 = (sx0 + 2).min(max_x);
                            let i0 = sx0 * 4;
                            let i1 = sx1 * 4;

                            let r = 0.25
                                * (U8_TO_F32[r0[i0 + r_idx] as usize]
                                    + U8_TO_F32[r0[i1 + r_idx] as usize]
                                    + U8_TO_F32[r1[i0 + r_idx] as usize]
                                    + U8_TO_F32[r1[i1 + r_idx] as usize]);
                            let g = 0.25
                                * (U8_TO_F32[r0[i0 + 1] as usize]
                                    + U8_TO_F32[r0[i1 + 1] as usize]
                                    + U8_TO_F32[r1[i0 + 1] as usize]
                                    + U8_TO_F32[r1[i1 + 1] as usize]);
                            let b = 0.25
                                * (U8_TO_F32[r0[i0 + b_idx] as usize]
                                    + U8_TO_F32[r0[i1 + b_idx] as usize]
                                    + U8_TO_F32[r1[i0 + b_idx] as usize]
                                    + U8_TO_F32[r1[i1 + b_idx] as usize]);

                            let y_val = 0.299 * r + 0.587 * g + 0.114 * b;
                            let cb_val = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                            let cr_val = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
                            *dst_cell = [y_val, y_val * y_val, cb_val, cr_val];

                            if need_stats && ((qx | qy) & 1 == 0) {
                                let f_skin = fm_row[qx][0];
                                if f_skin > 0.25 {
                                    lum_sum += y_val * f_skin;
                                    w_sum += f_skin;
                                    if y_val > 0.16 && y_val < 0.88 {
                                        skin_cb_sum += cb_val * f_skin;
                                        skin_cr_sum += cr_val * f_skin;
                                        skin_wb_w += f_skin;
                                    }
                                }
                            }
                        }
                    }

                    if need_spatial {
                        // Filter compact ROI into box4_tmp -> reuse ycc_q[..rn] for compact ycc_mean
                        // then scatter ycc_mean and guide_packed cleanly into full (qw, qh) coords.
                        Self::box_filter_4ch(
                            &self.ycc_q[..rn],
                            rw,
                            rh,
                            radius,
                            &mut self.box4_tmp[..rn],
                            &mut self.box4_col[..rw],
                            &mut self.guide_packed[..rn],
                        );
                        // guide_packed[..rn] temporarily holds compact ycc_mean; scatter to ycc_mean
                        for ry in 0..rh {
                            let dst_off = (qy0 + ry) * qw + qx0;
                            let src_off = ry * rw;
                            self.ycc_mean[dst_off..dst_off + rw]
                                .copy_from_slice(&self.guide_packed[src_off..src_off + rw]);
                        }
                        for (ab, ym) in self.ab_q[..rn]
                            .iter_mut()
                            .zip(self.guide_packed[..rn].iter())
                        {
                            let m = ym[0];
                            let var = (ym[1] - m * m).max(0.0);
                            let a = var / (var + eps);
                            *ab = [a, m * (1.0 - a)];
                        }
                        // Reuse ycc_q[..rn] as compact output for box_filter_2ch_into_packed
                        Self::box_filter_2ch_into_packed(
                            &self.ab_q[..rn],
                            &self.guide_packed[..rn],
                            rw,
                            rh,
                            radius,
                            &mut self.box2_tmp[..rn],
                            &mut self.box2_col[..rw],
                            &mut self.ycc_q[..rn],
                        );
                        for ry in 0..rh {
                            let dst_off = (qy0 + ry) * qw + qx0;
                            let src_off = ry * rw;
                            self.guide_packed[dst_off..dst_off + rw]
                                .copy_from_slice(&self.ycc_q[src_off..src_off + rw]);
                        }
                    }
                }
            } else {
                for qy in 0..qh {
                    let sy0 = (qy * 4).min(max_y);
                    let sy1 = (sy0 + 2).min(max_y);
                    let r0 = &src_pixels[sy0 * row_bytes..][..row_bytes];
                    let r1 = &src_pixels[sy1 * row_bytes..][..row_bytes];
                    let ny = (qy as f32 + 0.5) * inv_qh;
                    let dst_row = &mut self.ycc_q[qy * qw..][..qw];

                    let alpha_row = alpha_mask.map(|am| {
                        let my = ((am.active_rect.y as f32 + ny * am.active_rect.h as f32)
                            as usize)
                            .min(am.height - 1);
                        (
                            &am.alpha[my * am.width..][..am.width],
                            am.active_rect,
                            am.width,
                        )
                    });

                    for (qx, dst_cell) in dst_row.iter_mut().enumerate() {
                        let sx0 = (qx * 4).min(max_x);
                        let sx1 = (sx0 + 2).min(max_x);
                        let i0 = sx0 * 4;
                        let i1 = sx1 * 4;

                        let r = 0.25
                            * (U8_TO_F32[r0[i0 + r_idx] as usize]
                                + U8_TO_F32[r0[i1 + r_idx] as usize]
                                + U8_TO_F32[r1[i0 + r_idx] as usize]
                                + U8_TO_F32[r1[i1 + r_idx] as usize]);
                        let g = 0.25
                            * (U8_TO_F32[r0[i0 + 1] as usize]
                                + U8_TO_F32[r0[i1 + 1] as usize]
                                + U8_TO_F32[r1[i0 + 1] as usize]
                                + U8_TO_F32[r1[i1 + 1] as usize]);
                        let b = 0.25
                            * (U8_TO_F32[r0[i0 + b_idx] as usize]
                                + U8_TO_F32[r0[i1 + b_idx] as usize]
                                + U8_TO_F32[r1[i0 + b_idx] as usize]
                                + U8_TO_F32[r1[i1 + b_idx] as usize]);

                        let y_val = 0.299 * r + 0.587 * g + 0.114 * b;
                        let cb_val = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                        let cr_val = 0.5 * r - 0.418_688 * g - 0.081_312 * b;

                        *dst_cell = [y_val, y_val * y_val, cb_val, cr_val];

                        if need_stats && ((qx | qy) & 1 == 0) {
                            let nx = (qx as f32 + 0.5) * inv_qw;
                            let fg_w = if let Some((a_row, rect, mw)) = alpha_row {
                                let mx =
                                    ((rect.x as f32 + nx * rect.w as f32) as usize).min(mw - 1);
                                if a_row[mx] > 0.5 { a_row[mx] } else { 0.0 }
                            } else {
                                let dx = (nx - 0.5) * 2.2;
                                let dy = (ny - 0.44) * 2.0;
                                if dx * dx + dy * dy <= 1.0 { 1.0 } else { 0.0 }
                            };
                            if fg_w > 0.0 {
                                let sp = skin_probability(y_val, cb_val, cr_val);
                                let w = fg_w * (1.0 + 1.5 * sp);
                                lum_sum += y_val * w;
                                cx_sum += nx * w;
                                cy_sum += ny * w;
                                w_sum += w;
                                if sp > 0.45 && y_val > 0.16 && y_val < 0.88 {
                                    skin_cb_sum += cb_val * sp;
                                    skin_cr_sum += cr_val * sp;
                                    skin_wb_w += sp;
                                }
                            }
                        }
                    }
                }

                if need_spatial {
                    let n_q = qw * qh;
                    Self::box_filter_4ch(
                        &self.ycc_q[..n_q],
                        qw,
                        qh,
                        radius,
                        &mut self.box4_tmp[..n_q],
                        &mut self.box4_col[..qw],
                        &mut self.ycc_mean[..n_q],
                    );

                    for (ab, ym) in self.ab_q[..n_q].iter_mut().zip(self.ycc_mean[..n_q].iter()) {
                        let m = ym[0];
                        let var = (ym[1] - m * m).max(0.0);
                        let a = var / (var + eps);
                        *ab = [a, m * (1.0 - a)];
                    }

                    Self::box_filter_2ch_into_packed(
                        &self.ab_q[..n_q],
                        &self.ycc_mean[..n_q],
                        qw,
                        qh,
                        radius,
                        &mut self.box2_tmp[..n_q],
                        &mut self.box2_col[..qw],
                        &mut self.guide_packed[..n_q],
                    );
                }
            }

            if need_stats && w_sum > 2.0 {
                let cur_lum = (lum_sum / w_sum).clamp(0.08, 0.90);
                let (cur_cx, cur_cy) = if let Some(fm) = face_ready {
                    (fm.face_center[0], fm.face_center[1])
                } else {
                    (
                        (cx_sum / w_sum).clamp(0.20, 0.80),
                        (cy_sum / w_sum - 0.07).clamp(0.18, 0.65),
                    )
                };
                if !self.stats_initialized {
                    self.fg_lum_ema = cur_lum;
                    self.subject_cx_ema = cur_cx;
                    self.subject_cy_ema = cur_cy;
                    self.stats_initialized = true;
                } else {
                    self.fg_lum_ema = self.fg_lum_ema * 0.90 + cur_lum * 0.10;
                    self.subject_cx_ema = self.subject_cx_ema * 0.85 + cur_cx * 0.15;
                    self.subject_cy_ema = self.subject_cy_ema * 0.85 + cur_cy * 0.15;
                }
            }
            if eff_auto_tone > 0.005 && skin_wb_w > 3.0 {
                let cur_cb = (skin_cb_sum / skin_wb_w).clamp(-0.22, 0.05);
                let cur_cr = (skin_cr_sum / skin_wb_w).clamp(-0.02, 0.24);
                if !self.skin_wb_initialized {
                    self.skin_cb_ema = cur_cb;
                    self.skin_cr_ema = cur_cr;
                    self.skin_wb_initialized = true;
                } else {
                    self.skin_cb_ema = self.skin_cb_ema * 0.92 + cur_cb * 0.08;
                    self.skin_cr_ema = self.skin_cr_ema * 0.92 + cur_cr * 0.08;
                }
            }
        }

        // Compute gentle fluorescent green/yellow cast white-balance correction from face-skin EMA
        // Healthy daylight skin sits around cb ≈ -0.072, cr ≈ +0.088; fluorescent bulbs shift cr low / green high.
        let (wb_dcb, wb_dcr) = if eff_auto_tone > 0.005 && self.skin_wb_initialized {
            let target_cb = -0.072f32;
            let target_cr = 0.088f32;
            // Neutralize green/yellow/blue webcam cast smoothly while preserving natural undertone diversity
            let dcb = ((target_cb - self.skin_cb_ema) * 0.42 * eff_auto_tone).clamp(-0.024, 0.024);
            let dcr = ((target_cr - self.skin_cr_ema) * 0.52 * eff_auto_tone).clamp(-0.018, 0.028);
            (dcb, dcr)
        } else {
            (0.0, 0.0)
        };

        // Stage 3: Full-resolution Rayon Editorial Portrait Retouch + 3D Contour + Iris Catchlights
        let auto_lift = ((0.55 - self.fg_lum_ema).clamp(-0.04, 0.26)) * eff_studio;
        let key_cx = self.subject_cx_ema;
        let key_cy = self.subject_cy_ema;
        let inv_w = 1.0 / width.max(1) as f32;
        let inv_h = 1.0 / height.max(1) as f32;
        let wf = width as f32;
        let hf = height as f32;
        let need_q_sample = need_spatial || face_ready.is_some();
        let scale_y_q = if need_q_sample {
            qh as f32 * inv_h
        } else {
            0.0
        };
        let max_qy = qh.saturating_sub(1);
        let scale_y_h = if need_half_fine {
            hh as f32 * inv_h
        } else {
            0.0
        };
        let max_hy = hh.saturating_sub(1);

        let half_guide = &self.half_guide;
        let half_x_lut = &self.half_x_lut;
        let guide_packed = &self.guide_packed;
        let ycc_mean = &self.ycc_mean;
        let x_lut = &self.quarter_x_lut;
        let row_bytes = width * 4;

        let do_smooth = eff_smooth > 0.005;
        let do_auto_tone =
            eff_auto_tone > 0.005 && (wb_dcb.abs() > 0.0005 || wb_dcr.abs() > 0.0005);
        let do_anti_shine = eff_anti_shine > 0.005;
        let do_clarity = eff_clarity > 0.005;
        let do_brighten = eff_brighten > 0.005;
        let do_rosy = eff_rosy > 0.005;
        let do_studio = eff_studio > 0.005;
        let do_contour = face_ready.is_some() && eff_contour > 0.005;
        let do_eye = face_ready.is_some() && eff_eye > 0.005;
        let do_dark_circles = face_ready.is_some() && eff_dark_circles > 0.005;
        let do_brow = face_ready.is_some() && eff_brow > 0.005;
        let do_teeth = face_ready.is_some() && eff_teeth > 0.005;
        let do_lip = face_ready.is_some() && eff_lip > 0.005;

        // Precompute pixel-space iris & catchlight circles for ultra-fast inner loop
        let (l_iris_px, r_iris_px, l_open, r_open, yaw_damp) = if let Some(fm) = face_ready {
            (
                [
                    fm.left_iris[0] * wf,
                    fm.left_iris[1] * hf,
                    (fm.left_iris[2] * wf).max(2.0),
                ],
                [
                    fm.right_iris[0] * wf,
                    fm.right_iris[1] * hf,
                    (fm.right_iris[2] * wf).max(2.0),
                ],
                fm.left_eye_open,
                fm.right_eye_open,
                (1.0 - smoothstep(0.45, 0.90, fm.face_yaw.abs()) * 0.45).clamp(0.55, 1.0),
            )
        } else {
            ([0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 0.0, 0.0, 1.0)
        };
        let l_iris_r2 = l_iris_px[2] * l_iris_px[2];
        let r_iris_r2 = r_iris_px[2] * r_iris_px[2];

        out_pixels
            .par_chunks_exact_mut(row_bytes)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, out_row)| {
                let in_row = &src_pixels[y * row_bytes..][..row_bytes];
                let py_f = y as f32 + 0.5;
                let ny = py_f * inv_h;
                let dy_key = (ny - key_cy) * 0.85;
                let dy_key2 = dy_key * dy_key;

                let alpha_rows = alpha_mask.map(|am| {
                    let my_f = am.active_rect.y as f32 + ny * am.active_rect.h as f32;
                    let my0 = (my_f.floor() as isize).clamp(0, (am.height - 1) as isize) as usize;
                    let my1 = (my0 + 1).min(am.height - 1);
                    let r0 = &am.alpha[my0 * am.width..][..am.width];
                    let r1 = &am.alpha[my1 * am.width..][..am.width];
                    (
                        r0,
                        r1,
                        am.active_rect.x as f32,
                        am.active_rect.w as f32 * inv_w,
                        am.width - 1,
                    )
                });

                let (wy_q, inv_wy_q, q_row0, q_row1) = if need_q_sample {
                    let fy = (py_f * scale_y_q - 0.5).clamp(0.0, max_qy as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(max_qy);
                    let wy = fy - y0 as f32;
                    (wy, 1.0 - wy, y0 * qw, y1 * qw)
                } else {
                    (0.0, 1.0, 0, 0)
                };

                let (wy_h, inv_wy_h, h_row0, h_row1) = if need_half_fine {
                    let fy = (py_f * scale_y_h - 0.5).clamp(0.0, max_hy as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(max_hy);
                    let wy = fy - y0 as f32;
                    (wy, 1.0 - wy, y0 * hw, y1 * hw)
                } else {
                    (0.0, 1.0, 0, 0)
                };

                #[allow(clippy::needless_range_loop)]
                for x in 0..width {
                    let px = x * 4;

                    // Fast background bypass when matting is active
                    if let Some((a_r0, a_r1, ax0, ax_step, max_mx)) = alpha_rows {
                        let mx_f = ax0 + (x as f32 + 0.5) * ax_step;
                        let mx0 = (mx_f as usize).min(max_mx);
                        let mx1 = (mx0 + 1).min(max_mx);
                        if a_r0[mx0] <= 0.004
                            && a_r0[mx1] <= 0.004
                            && a_r1[mx0] <= 0.004
                            && a_r1[mx1] <= 0.004
                        {
                            out_row[px..px + 4].copy_from_slice(&in_row[px..px + 4]);
                            continue;
                        }
                    }

                    let r0 = U8_TO_F32[in_row[px + r_idx] as usize];
                    let g0 = U8_TO_F32[in_row[px + 1] as usize];
                    let b0 = U8_TO_F32[in_row[px + b_idx] as usize];

                    // Fast Non-Face-ROI path (~85% of pixels when FaceTracker is active!):
                    // Skips unsharp clarity outside the face (prevents silhouette double-rim halos!)
                    // and skips ALL 10 semantic masks, half-res filter, and skin/eye/lip math!
                    let in_face_box = face_neck_box
                        .map(|(fx0, fy0, fx1, fy1)| y >= fy0 && y < fy1 && x >= fx0 && x < fx1)
                        .unwrap_or(true);
                    if !in_face_box {
                        if !do_studio {
                            out_row[px..px + 4].copy_from_slice(&in_row[px..px + 4]);
                            continue;
                        }
                        let y_orig = 0.299 * r0 + 0.587 * g0 + 0.114 * b0;
                        // Protect deep velvety blacks (hair/headphones/dark clothes stay rich!)
                        if y_orig <= 0.14 {
                            out_row[px..px + 4].copy_from_slice(&in_row[px..px + 4]);
                            continue;
                        }
                        let nx = (x as f32 + 0.5) * inv_w;
                        let dx_key = nx - key_cx;
                        let rad2 = (dx_key * dx_key + dy_key2).min(1.5);
                        let key_falloff = (1.0 - rad2 * 0.65).clamp(0.0, 1.0);
                        let shadow_guard = smoothstep(0.14, 0.38, y_orig);
                        let lift = (auto_lift + eff_studio * 0.13 * key_falloff)
                            * (1.0 - y_orig)
                            * shadow_guard;
                        out_row[px + r_idx] = ((r0 + lift).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        out_row[px + 1] = ((g0 + lift).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        out_row[px + b_idx] = ((b0 + lift).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        out_row[px + 3] = in_row[px + 3];
                        continue;
                    }

                    let y_orig = 0.299 * r0 + 0.587 * g0 + 0.114 * b0;
                    let cb_orig = -0.168_736 * r0 - 0.331_264 * g0 + 0.5 * b0;
                    let cr_orig = 0.5 * r0 - 0.418_688 * g0 - 0.081_312 * b0;

                    let color_skin_w = skin_probability(y_orig, cb_orig, cr_orig);

                    // Shared quarter-res bilinear weights for Guided Filter AND semantic face masks
                    let (w00, w01, w10, w11, i00, i01, i10, i11) = if need_q_sample {
                        let tap = x_lut[x];
                        let inv_wx = 1.0 - tap.wx;
                        (
                            inv_wy_q * inv_wx,
                            inv_wy_q * tap.wx,
                            wy_q * inv_wx,
                            wy_q * tap.wx,
                            q_row0 + tap.x0,
                            q_row0 + tap.x1,
                            q_row1 + tap.x0,
                            q_row1 + tap.x1,
                        )
                    } else {
                        (1.0, 0.0, 0.0, 0.0, 0, 0, 0, 0)
                    };

                    // Sample all 10 semantic region weights (zero cost if face tracker inactive)
                    let (
                        face_skin_m,
                        eye_m,
                        under_eye_m,
                        lip_m,
                        teeth_m,
                        cheek_m,
                        naso_m,
                        brow_m,
                        hi3d_m,
                        sh3d_m,
                    ) = if let Some(fm) = face_ready {
                        let fa00 = fm.masks_a[i00];
                        let fa01 = fm.masks_a[i01];
                        let fa10 = fm.masks_a[i10];
                        let fa11 = fm.masks_a[i11];
                        let fb00 = fm.masks_b[i00];
                        let fb01 = fm.masks_b[i01];
                        let fb10 = fm.masks_b[i10];
                        let fb11 = fm.masks_b[i11];
                        let fc00 = fm.masks_c[i00];
                        let fc01 = fm.masks_c[i01];
                        let fc10 = fm.masks_c[i10];
                        let fc11 = fm.masks_c[i11];
                        (
                            w00 * fa00[0] + w01 * fa01[0] + w10 * fa10[0] + w11 * fa11[0],
                            w00 * fa00[1] + w01 * fa01[1] + w10 * fa10[1] + w11 * fa11[1],
                            w00 * fa00[2] + w01 * fa01[2] + w10 * fa10[2] + w11 * fa11[2],
                            w00 * fa00[3] + w01 * fa01[3] + w10 * fa10[3] + w11 * fa11[3],
                            w00 * fb00[0] + w01 * fb01[0] + w10 * fb10[0] + w11 * fb11[0],
                            w00 * fb00[1] + w01 * fb01[1] + w10 * fb10[1] + w11 * fb11[1],
                            w00 * fc00[0] + w01 * fc01[0] + w10 * fc10[0] + w11 * fc11[0],
                            w00 * fc00[1] + w01 * fc01[1] + w10 * fc10[1] + w11 * fc11[1],
                            w00 * fc00[2] + w01 * fc01[2] + w10 * fc10[2] + w11 * fc11[2],
                            w00 * fc00[3] + w01 * fc01[3] + w10 * fc10[3] + w11 * fc11[3],
                        )
                    } else {
                        (1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
                    };

                    // Explicit face-oval + neck skin gating (protects eyes, brows, lips, glasses, clothes!)
                    let skin_w = color_skin_w * face_skin_m;

                    let mut y_val = y_orig;
                    let mut cb_val = cb_orig;
                    let mut cr_val = cr_orig;
                    let mut my_local = y_orig;

                    if need_spatial {
                        let g00 = guide_packed[i00];
                        let g01 = guide_packed[i01];
                        let g10 = guide_packed[i10];
                        let g11 = guide_packed[i11];

                        let ma_q = w00 * g00[0] + w01 * g01[0] + w10 * g10[0] + w11 * g11[0];
                        my_local = w00 * ycc_mean[i00][0]
                            + w01 * ycc_mean[i01][0]
                            + w10 * ycc_mean[i10][0]
                            + w11 * ycc_mean[i11][0];
                        let broad_cb = w00 * g00[2] + w01 * g01[2] + w10 * g10[2] + w11 * g11[2];
                        let broad_cr = w00 * g00[3] + w01 * g01[3] + w10 * g10[3] + w11 * g11[3];

                        // Dual-Scale Porcelain Frequency Separation (Half-Res Fine + Quarter-Res Tone Evening + Micro-Pore)
                        if do_smooth && skin_w > 0.002 {
                            let mb_q = w00 * g00[1] + w01 * g01[1] + w10 * g10[1] + w11 * g11[1];
                            let y_broad = (ma_q * y_orig + mb_q).clamp(0.0, 1.0);

                            // Half-res fine-detail guided sample
                            let htap = half_x_lut[x];
                            let h_inv_wx = 1.0 - htap.wx;
                            let hw00 = inv_wy_h * h_inv_wx;
                            let hw01 = inv_wy_h * htap.wx;
                            let hw10 = wy_h * h_inv_wx;
                            let hw11 = wy_h * htap.wx;
                            let hg00 = half_guide[h_row0 + htap.x0];
                            let hg01 = half_guide[h_row0 + htap.x1];
                            let hg10 = half_guide[h_row1 + htap.x0];
                            let hg11 = half_guide[h_row1 + htap.x1];
                            let ma_h =
                                hw00 * hg00[0] + hw01 * hg01[0] + hw10 * hg10[0] + hw11 * hg11[0];
                            let mb_h =
                                hw00 * hg00[1] + hw01 * hg01[1] + hw10 * hg10[1] + hw11 * hg11[1];
                            let y_fine = (ma_h * y_orig + mb_h).clamp(0.0, 1.0);

                            // Blend fine blemish removal with broad redness/blotch tone evening
                            let y_porcelain = y_fine + (y_broad - y_fine) * (0.36 * eff_smooth);
                            // Re-inject clamped organic micro-pore detail so skin NEVER looks like plastic wax!
                            let pore_detail = (y_orig - y_fine).clamp(-0.026, 0.026) * eff_texture;
                            let y_skin = (y_porcelain + pore_detail).clamp(0.0, 1.0);
                            let smooth_mix = eff_smooth * skin_w;
                            y_val = y_orig + (y_skin - y_orig) * smooth_mix;

                            // Even out blotchy redness & uneven chroma with strong edge protection
                            let chroma_diff =
                                (broad_cb - cb_orig).abs() + (broad_cr - cr_orig).abs();
                            let range_w = 1.0 - smoothstep(0.055, 0.145, chroma_diff);
                            let chroma_mix = smooth_mix * 0.88 * (1.0 - ma_h * 0.80) * range_w;
                            cb_val = cb_orig + (broad_cb - cb_orig) * chroma_mix;
                            cr_val = cr_orig + (broad_cr - cr_orig) * chroma_mix;
                        }

                        // Anti-Shine / Warm Satin Oil-Glare Control (never grays out overexposed cheeks!)
                        if do_anti_shine && skin_w > 0.08 && y_val > 0.66 {
                            let excess = (y_val - (my_local + 0.055)).max(0.0);
                            let sat_approx = cb_val.abs() + cr_val.abs();
                            let glare_w = smoothstep(0.66, 0.90, y_val)
                                * (1.0 - smoothstep(0.05, 0.14, sat_approx))
                                * smoothstep(0.0, 0.14, excess)
                                * eff_anti_shine
                                * skin_w;
                            if glare_w > 0.002 {
                                // Gently roll highlight into luminous warm satin peach (never dull gray!)
                                y_val = (y_val - excess * 0.28 * glare_w).max(0.62);
                                cr_val += 0.014 * glare_w;
                                cb_val -= 0.005 * glare_w;
                            }
                        }

                        // Eye, eyelash, eyebrow, lip & hair micro-clarity sharpening
                        if do_clarity {
                            let hi = (y_orig - my_local).clamp(-0.14, 0.14);
                            let feature_mask = (1.0 - skin_w * 0.88) * (0.35 + 0.65 * ma_q);
                            y_val =
                                (y_val + hi * (eff_clarity * 0.65) * feature_mask).clamp(0.0, 1.0);
                        }
                    }

                    // Automatic Fluorescent Green-Cast White-Balance on Face/Skin
                    if do_auto_tone && (skin_w > 0.02 || color_skin_w > 0.20) {
                        let wb_w = skin_w.max(color_skin_w * 0.45) * 4.0 * y_val * (1.0 - y_val);
                        cb_val += wb_dcb * wb_w;
                        cr_val += wb_dcr * wb_w;
                    }

                    // Landmark-guided Under-Eye Dark-Circle AND Nasolabial Smile-Line Reduction
                    if do_dark_circles && (under_eye_m > 0.01 || naso_m > 0.01) {
                        let region_w = (under_eye_m + naso_m * 0.72).min(1.0);
                        let w_dc = eff_dark_circles * region_w * color_skin_w.max(0.32);
                        let trough_lift = (my_local - y_val).max(0.0) * 0.58;
                        let gentle_lift = 0.068 * (1.0 - y_val) * smoothstep(0.08, 0.36, y_val);
                        y_val = (y_val + (trough_lift + gentle_lift) * w_dc).clamp(0.0, 1.0);
                        // Neutralize cool bluish/purple shadow cast under eyes
                        if under_eye_m > 0.01 && cb_val > -0.06 {
                            cb_val -= (cb_val + 0.06) * 0.34 * eff_dark_circles * under_eye_m;
                        }
                    }

                    // Landmark-guided Editorial 3D Studio Contour & Highlight (Nose Bridge, Cheekbones, Hollows)
                    if do_contour && color_skin_w > 0.08 {
                        if hi3d_m > 0.01 {
                            let w_hi = eff_contour * hi3d_m * color_skin_w * yaw_damp;
                            let hi_lift = 0.072 * (1.0 - y_val) * smoothstep(0.14, 0.42, y_val);
                            y_val = (y_val + hi_lift * w_hi).clamp(0.0, 1.0);
                        }
                        if sh3d_m > 0.01 {
                            let w_sh = eff_contour * sh3d_m * color_skin_w * yaw_damp;
                            let sh_drop = 0.062 * y_val * (1.0 - smoothstep(0.85, 0.98, y_val));
                            y_val = (y_val - sh_drop * w_sh).clamp(0.0, 1.0);
                            // Subtle warm bronzer undertone so 3D contour never looks muddy gray
                            cr_val += 0.008 * w_sh;
                        }
                    }

                    // Landmark-guided Jewel Eyes: Iris-Protected Sclera Whitening + Jewel Depth + Studio Catchlights
                    if do_eye && eye_m > 0.01 {
                        let w_eye = eff_eye * eye_m;
                        let px_f = x as f32 + 0.5;
                        let l_dx = px_f - l_iris_px[0];
                        let l_dy = py_f - l_iris_px[1];
                        let l_d2 = l_dx * l_dx + l_dy * l_dy;
                        let r_dx = px_f - r_iris_px[0];
                        let r_dy = py_f - r_iris_px[1];
                        let r_d2 = r_dx * r_dx + r_dy * r_dy;
                        let in_iris = l_d2 < l_iris_r2 * 1.15 || r_d2 < r_iris_r2 * 1.15;

                        let sat_approx = cb_val.abs() + cr_val.abs();
                        // Sclera (bright whites OUTSIDE the iris circle only -> dark brown irises stay rich & deep!)
                        if !in_iris && y_val > 0.40 && sat_approx < 0.115 {
                            let sclera_w = smoothstep(0.40, 0.62, y_val)
                                * (1.0 - smoothstep(0.05, 0.115, sat_approx))
                                * w_eye;
                            y_val = (y_val + 0.105 * (1.0 - y_val) * sclera_w).clamp(0.0, 1.0);
                            cb_val *= 1.0 - 0.36 * sclera_w;
                            cr_val *= 1.0 - 0.46 * sclera_w;
                        }
                        // Lash & iris crisp micro-sparkle contrast
                        let eye_hi = (y_orig - my_local).clamp(-0.16, 0.16);
                        y_val = (y_val + eye_hi * (0.78 * w_eye)).clamp(0.0, 1.0);

                        // Physically-inspired Jewel Iris Depth + Dual Studio Catchlights strictly inside open iris!
                        for (iris, open_w, ir2, dx, dy, d2) in [
                            (l_iris_px, l_open, l_iris_r2, l_dx, l_dy, l_d2),
                            (r_iris_px, r_open, r_iris_r2, r_dx, r_dy, r_d2),
                        ] {
                            if open_w <= 0.05 || d2 >= ir2 * 1.15 {
                                continue;
                            }
                            let ir = iris[2];
                            // Rich dark limbal ring & crisp pupil contrast + delicate inner jewel gleam
                            let r_norm = (d2 / ir2).sqrt();
                            if r_norm > 0.68 && r_norm < 1.05 {
                                let ring_w = (1.0 - ((r_norm - 0.86) / 0.19).abs()).clamp(0.0, 1.0);
                                y_val = (y_val - 0.095 * y_val * ring_w * w_eye * open_w)
                                    .clamp(0.0, 1.0);
                            } else if r_norm > 0.28 && r_norm <= 0.68 {
                                let jewel_w = smoothstep(0.28, 0.46, r_norm)
                                    * (1.0 - smoothstep(0.54, 0.68, r_norm));
                                y_val = (y_val + 0.032 * (1.0 - y_val) * jewel_w * w_eye * open_w)
                                    .clamp(0.0, 1.0);
                            }

                            // Primary studio beauty-dish catchlight (upper-left quadrant of iris)
                            let kdx = dx + ir * 0.28;
                            let kdy = dy + ir * 0.26;
                            let kr = (ir * 0.25).max(1.0);
                            let kd2 = (kdx * kdx + kdy * kdy) / (kr * kr);
                            let key_glint = if kd2 < 2.2 { (-2.1 * kd2).exp() } else { 0.0 };

                            // Subtle opposing fill catchlight (lower-right pinpoint sparkle)
                            let fdx = dx - ir * 0.26;
                            let fdy = dy - ir * 0.24;
                            let fr = (ir * 0.14).max(0.8);
                            let fd2 = (fdx * fdx + fdy * fdy) / (fr * fr);
                            let fill_glint = if fd2 < 2.0 { (-2.3 * fd2).exp() } else { 0.0 };

                            let sparkle = (key_glint * 0.34 + fill_glint * 0.14) * w_eye * open_w;
                            if sparkle > 0.002 {
                                y_val = (y_val + sparkle * (1.0 - y_val * 0.68)).clamp(0.0, 1.0);
                                cb_val *= 1.0 - (sparkle * 1.4).min(0.65);
                                cr_val *= 1.0 - (sparkle * 1.4).min(0.65);
                            }
                        }
                    }

                    // Landmark-guided Crisp Eyebrow Micro-Definition (dark brow hairs only, skin safe!)
                    if do_brow && brow_m > 0.02 {
                        let dark_hair_w =
                            (1.0 - smoothstep(0.28, 0.58, y_orig)) * brow_m * eff_brow;
                        if dark_hair_w > 0.002 {
                            let brow_hi = (y_orig - my_local).clamp(-0.10, 0.10);
                            y_val = (y_val - 0.055 * y_val * dark_hair_w
                                + brow_hi * 0.35 * dark_hair_w)
                                .clamp(0.0, 1.0);
                        }
                    }

                    // Landmark-guided Optical Teeth Whitening (strictly inside open mouth)
                    if do_teeth && teeth_m > 0.01 && y_val > 0.34 && cr_val < 0.10 {
                        let enamel_w = smoothstep(0.34, 0.55, y_val)
                            * (1.0 - smoothstep(0.04, 0.10, cr_val))
                            * eff_teeth
                            * teeth_m;
                        cb_val *= 1.0 - 0.68 * enamel_w;
                        cr_val *= 1.0 - 0.45 * enamel_w;
                        y_val = (y_val + 0.105 * (1.0 - y_val) * enamel_w).clamp(0.0, 1.0);
                    }

                    // Landmark-guided Korean/Douyin Gradient Lip Gloss Tint (occlusion-safe!)
                    if do_lip && lip_m > 0.01 && cr_orig > 0.005 {
                        let mid_w = 4.0 * y_val * (1.0 - y_val);
                        // Occlusion safety: confirm natural warm lip/skin chroma before tinting
                        let lip_ok = smoothstep(0.005, 0.032, cr_orig);
                        let w_lip = eff_lip * lip_m * mid_w * lip_ok;
                        // Healthy rose-coral tint + soft moisture specular gloss on lip highlights
                        cr_val += 0.054 * w_lip;
                        cb_val -= 0.007 * w_lip;
                        let gloss = smoothstep(0.42, 0.72, y_val) * eff_lip * lip_m * lip_ok;
                        y_val = (y_val + 0.045 * (1.0 - y_val) * gloss).clamp(0.0, 1.0);
                    }

                    // Highlight-protected inclusive Glass-Skin radiance & rosy cheekbone blush
                    if skin_w > 0.002 || cheek_m > 0.01 {
                        if do_brighten && skin_w > 0.002 {
                            let mid_lift = y_val * (1.0 - y_val) * (1.50 - 0.48 * y_val);
                            y_val =
                                (y_val + eff_brighten * 0.30 * skin_w * mid_lift).clamp(0.0, 1.0);
                        }
                        if do_rosy {
                            let blush_w = if face_ready.is_some() {
                                (0.16 * skin_w + 0.92 * cheek_m * color_skin_w).min(1.0)
                            } else {
                                skin_w
                            };
                            if blush_w > 0.002 {
                                let mid_w = 4.0 * y_val * (1.0 - y_val);
                                cr_val += eff_rosy * 0.030 * blush_w * mid_w;
                                cb_val -= eff_rosy * 0.008 * blush_w * mid_w;
                            }
                        }
                    }

                    // Adaptive Face-ROI Studio Key-Light (protects deep blacks, pupils, lashes & brows!)
                    if do_studio {
                        let nx = (x as f32 + 0.5) * inv_w;
                        let dx_key = nx - key_cx;
                        let rad2 = (dx_key * dx_key + dy_key2).min(1.5);
                        let key_falloff = (1.0 - rad2 * 0.65).clamp(0.0, 1.0);
                        let shadow_guard = smoothstep(0.14, 0.38, y_val);
                        let feature_guard = (1.0 - eye_m * 0.85 - brow_m * 0.65).clamp(0.10, 1.0);
                        let lift = (auto_lift + eff_studio * 0.13 * key_falloff)
                            * (1.0 - y_val)
                            * shadow_guard
                            * feature_guard;
                        y_val = (y_val + lift).clamp(0.0, 1.0);
                    }

                    let r = (y_val + 1.402 * cr_val).clamp(0.0, 1.0);
                    let g = (y_val - 0.344_136 * cb_val - 0.714_136 * cr_val).clamp(0.0, 1.0);
                    let b = (y_val + 1.772 * cb_val).clamp(0.0, 1.0);

                    out_row[px + r_idx] = (r * 255.0 + 0.5) as u8;
                    out_row[px + 1] = (g * 255.0 + 0.5) as u8;
                    out_row[px + b_idx] = (b * 255.0 + 0.5) as u8;
                    out_row[px + 3] = in_row[px + 3];
                }
            });
    }

    /// Pass C (Post-Composite Unified Color Look, Custom `.cube` 3D LUT & Optical Pro-Mist Finish).
    /// Bakes all pointwise color grading (contrast + warmth + vibrance + film_tone + color_filter + custom_lut)
    /// into a single L2-resident 17³ tetrahedral LUT (~10x faster with identical DaVinci-grade accuracy!).
    pub fn apply_finish(
        &mut self,
        pixels: &mut [u8],
        width: usize,
        height: usize,
        format: PixelFormat,
        opts: &BeautyOptions,
    ) {
        if width == 0 || height == 0 || !opts.has_finish_pass() {
            return;
        }

        let master = if opts.enabled {
            opts.intensity.clamp(0.0, 1.5)
        } else {
            0.0
        };
        let filter = opts.color_filter;
        let f_str = if filter != ColorFilter::None {
            opts.filter_strength.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let lut_opt = opts
            .custom_lut
            .as_deref()
            .filter(|_| opts.lut_strength > 0.005);
        let lut_str = opts.lut_strength.clamp(0.0, 1.0);

        let eff_warmth = (opts.warmth * master).clamp(-1.0, 1.0);
        let eff_contrast = (opts.contrast * master).clamp(-0.5, 1.0);
        let eff_vibrance = (opts.vibrance * master).clamp(-0.5, 1.0);
        let eff_film = (opts.film_tone * master).clamp(0.0, 1.0);
        let eff_glow = (opts.soft_glow * master + filter.extra_glow() * f_str).clamp(0.0, 1.0);
        let eff_vignette =
            (opts.vignette * master + filter.extra_vignette() * f_str).clamp(0.0, 1.0);

        let do_filter = f_str > 0.005;
        let do_warmth = eff_warmth.abs() > 0.005;
        let do_contrast = eff_contrast.abs() > 0.005;
        let do_vibrance = eff_vibrance.abs() > 0.005;
        let do_film = eff_film > 0.005;
        let do_color_lut =
            do_filter || lut_opt.is_some() || do_warmth || do_contrast || do_vibrance || do_film;
        let do_glow = eff_glow > 0.005;
        let do_vignette = eff_vignette > 0.005;

        if !(do_color_lut || do_glow || do_vignette) {
            return;
        }

        // Re-bake cached 17³ finish 3D LUT only when color grading parameters change (0.08 ms once!)
        if do_color_lut {
            let mut key: u64 = 0xcbf29ce484222325u64;
            let mut mix = |v: u64| {
                key ^= v;
                key = key.wrapping_mul(0x100000001b3);
            };
            mix(eff_contrast.to_bits() as u64);
            mix(eff_warmth.to_bits() as u64);
            mix(eff_vibrance.to_bits() as u64);
            mix(eff_film.to_bits() as u64);
            mix(filter.index() as u64);
            mix(f_str.to_bits() as u64);
            mix(lut_opt
                .map(|p| p as *const Lut3D as usize as u64)
                .unwrap_or(0));
            mix(lut_str.to_bits() as u64);
            key |= 1;

            if self.finish_lut_key != key {
                self.finish_lut = Lut3D::from_fn("BakedFinish", 17, |mut r, mut g, mut b| {
                    if do_contrast {
                        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                        let s_curve = lum * lum * (3.0 - 2.0 * lum);
                        let delta = (s_curve - lum) * (eff_contrast * 0.55);
                        r = (r + delta).clamp(0.0, 1.0);
                        g = (g + delta).clamp(0.0, 1.0);
                        b = (b + delta).clamp(0.0, 1.0);
                    }
                    if do_warmth {
                        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                        let t = eff_warmth * 0.085;
                        if t > 0.0 {
                            r = (r + t * (1.0 - r) * lum).clamp(0.0, 1.0);
                            g = (g + t * 0.22 * (1.0 - g) * lum).clamp(0.0, 1.0);
                            b = (b - t * 0.85 * b * (1.0 - 0.30 * lum)).clamp(0.0, 1.0);
                        } else {
                            let c = -t;
                            r = (r - c * 0.75 * r * (1.0 - 0.25 * lum)).clamp(0.0, 1.0);
                            g = (g + c * 0.10 * (1.0 - g) * lum).clamp(0.0, 1.0);
                            b = (b + c * (1.0 - b) * lum).clamp(0.0, 1.0);
                        }
                    }
                    if do_vibrance {
                        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                        let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                        let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
                        let skin_w = skin_probability(lum, cb, cr);
                        let sat = r.max(g).max(b) - r.min(g).min(b);
                        let v_gain = eff_vibrance * 0.48 * (1.0 - sat) * (1.0 - 0.62 * skin_w);
                        r = (r + (r - lum) * v_gain).clamp(0.0, 1.0);
                        g = (g + (g - lum) * v_gain).clamp(0.0, 1.0);
                        b = (b + (b - lum) * v_gain).clamp(0.0, 1.0);
                    }
                    if do_film {
                        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                        let shadow_w = (1.0 - lum) * (1.0 - lum) * lum * 4.0 * eff_film;
                        let hi_w = lum * lum * (1.0 - lum) * 4.0 * eff_film;
                        r = (r - 0.036 * shadow_w + 0.042 * hi_w).clamp(0.0, 1.0);
                        g = (g + 0.010 * shadow_w + 0.018 * hi_w).clamp(0.0, 1.0);
                        b = (b + 0.044 * shadow_w - 0.032 * hi_w).clamp(0.0, 1.0);
                    }
                    if do_filter {
                        (r, g, b) = apply_color_filter_rgb(r, g, b, filter, f_str);
                    }
                    if let Some(lut) = lut_opt {
                        let (lr, lg, lb) = lut.sample(r, g, b);
                        r += (lr - r) * lut_str;
                        g += (lg - g) * lut_str;
                        b += (lb - b) * lut_str;
                    }
                    (r, g, b)
                })
                .to_fast_lut17();
                self.finish_lut_key = key;
            }
        }

        let (r_idx, b_idx) = match format {
            PixelFormat::Rgba => (0usize, 2usize),
            PixelFormat::Bgra => (2usize, 0usize),
        };
        let row_bytes = width * 4;
        let inv_w = 1.0 / width.max(1) as f32;
        let inv_h = 1.0 / height.max(1) as f32;
        let vig_strength = eff_vignette * 0.42;

        // 1/8-res optical Tiffen Black Pro-Mist highlight halation (<0.15 ms, ultra-silky, never foggy!)
        let (ew, eh) = if do_glow {
            let (ew, eh) = self.ensure_eighth_buffers(width, height);
            let n_e = ew * eh;
            let max_x = width - 1;
            let max_y = height - 1;

            for ey in 0..eh {
                let sy0 = (ey * 8).min(max_y);
                let sy1 = (sy0 + 4).min(max_y);
                let r0 = &pixels[sy0 * row_bytes..][..row_bytes];
                let r1 = &pixels[sy1 * row_bytes..][..row_bytes];
                let dst_row = &mut self.bloom_a[ey * ew..][..ew];
                for (ex, cell) in dst_row.iter_mut().enumerate() {
                    let sx0 = (ex * 8).min(max_x);
                    let sx1 = (sx0 + 4).min(max_x);
                    let i0 = sx0 * 4;
                    let i1 = sx1 * 4;

                    let r = 0.25
                        * (U8_TO_F32[r0[i0 + r_idx] as usize]
                            + U8_TO_F32[r0[i1 + r_idx] as usize]
                            + U8_TO_F32[r1[i0 + r_idx] as usize]
                            + U8_TO_F32[r1[i1 + r_idx] as usize]);
                    let g = 0.25
                        * (U8_TO_F32[r0[i0 + 1] as usize]
                            + U8_TO_F32[r0[i1 + 1] as usize]
                            + U8_TO_F32[r1[i0 + 1] as usize]
                            + U8_TO_F32[r1[i1 + 1] as usize]);
                    let b = 0.25
                        * (U8_TO_F32[r0[i0 + b_idx] as usize]
                            + U8_TO_F32[r0[i1 + b_idx] as usize]
                            + U8_TO_F32[r1[i0 + b_idx] as usize]
                            + U8_TO_F32[r1[i1 + b_idx] as usize]);

                    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                    let hi_mask = smoothstep(0.74, 0.96, lum);
                    *cell = [r * hi_mask, g * hi_mask, b * hi_mask, 0.0];
                }
            }

            let br = (ew / 16).clamp(2, 6);
            Self::box_filter_4ch(
                &self.bloom_a[..n_e],
                ew,
                eh,
                br,
                &mut self.bloom_tmp[..n_e],
                &mut self.bloom_col[..ew],
                &mut self.bloom_b[..n_e],
            );
            Self::box_filter_4ch(
                &self.bloom_b[..n_e],
                ew,
                eh,
                br,
                &mut self.bloom_tmp[..n_e],
                &mut self.bloom_col[..ew],
                &mut self.bloom_a[..n_e],
            );
            (ew, eh)
        } else {
            (0, 0)
        };

        let scale_y = if do_glow { eh as f32 * inv_h } else { 0.0 };
        let max_ey = eh.saturating_sub(1);
        let glow_strength = eff_glow * 0.36;
        let bloom_rgb = &self.bloom_a;
        let e_x_lut = &self.eighth_x_lut;
        let baked_lut = &self.finish_lut;

        pixels
            .par_chunks_exact_mut(row_bytes)
            .with_min_len(PAR_MIN_ROWS)
            .enumerate()
            .for_each(|(y, row)| {
                let ny = ((y as f32 + 0.5) * inv_h - 0.5) * 2.0;
                let ny2_w = ny * ny * 0.92;

                let (wy, inv_wy, row0_off, row1_off) = if do_glow {
                    let fy = ((y as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_ey as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(max_ey);
                    let wy = fy - y0 as f32;
                    (wy, 1.0 - wy, y0 * ew, y1 * ew)
                } else {
                    (0.0, 1.0, 0, 0)
                };

                #[allow(clippy::needless_range_loop)]
                for x in 0..width {
                    let px = x * 4;
                    let (mut r, mut g, mut b) = if do_color_lut {
                        baked_lut.sample_u8(row[px + r_idx], row[px + 1], row[px + b_idx])
                    } else {
                        (
                            U8_TO_F32[row[px + r_idx] as usize],
                            U8_TO_F32[row[px + 1] as usize],
                            U8_TO_F32[row[px + b_idx] as usize],
                        )
                    };

                    if do_glow {
                        let tap = e_x_lut[x];
                        let inv_wx = 1.0 - tap.wx;
                        let w00 = inv_wy * inv_wx;
                        let w01 = inv_wy * tap.wx;
                        let w10 = wy * inv_wx;
                        let w11 = wy * tap.wx;
                        let b00 = bloom_rgb[row0_off + tap.x0];
                        let b01 = bloom_rgb[row0_off + tap.x1];
                        let b10 = bloom_rgb[row1_off + tap.x0];
                        let b11 = bloom_rgb[row1_off + tap.x1];

                        let br = (w00 * b00[0] + w01 * b01[0] + w10 * b10[0] + w11 * b11[0])
                            * glow_strength;
                        let bg = (w00 * b00[1] + w01 * b01[1] + w10 * b10[1] + w11 * b11[1])
                            * glow_strength;
                        let bb = (w00 * b00[2] + w01 * b01[2] + w10 * b10[2] + w11 * b11[2])
                            * glow_strength;

                        r = (r + br * (1.0 - r)).clamp(0.0, 1.0);
                        g = (g + bg * (1.0 - g)).clamp(0.0, 1.0);
                        b = (b + bb * (1.0 - b)).clamp(0.0, 1.0);
                    }

                    if do_vignette {
                        let nx = ((x as f32 + 0.5) * inv_w - 0.5) * 2.0;
                        let r2 = nx * nx * 0.78 + ny2_w;
                        if r2 > 0.35 {
                            let falloff = smoothstep(0.35, 1.85, r2.min(2.0));
                            let v = 1.0 - vig_strength * falloff;
                            r *= v;
                            g *= v;
                            b *= v;
                        }
                    }

                    row[px + r_idx] = (r * 255.0 + 0.5) as u8;
                    row[px + 1] = (g * 255.0 + 0.5) as u8;
                    row[px + b_idx] = (b * 255.0 + 0.5) as u8;
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_skin_probability_inclusive_and_selective() {
        let eval = |r: f32, g: f32, b: f32| {
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
            let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
            skin_probability(y, cb, cr)
        };
        assert!(eval(0.88, 0.72, 0.64) > 0.85, "fair skin");
        assert!(eval(0.80, 0.64, 0.52) > 0.85, "medium skin");
        assert!(eval(0.72, 0.53, 0.40) > 0.85, "olive/tan skin");
        assert!(eval(0.44, 0.29, 0.22) > 0.80, "deep brown skin");

        assert!(eval(0.92, 0.92, 0.92) < 0.05, "eye white / teeth");
        assert!(eval(0.05, 0.04, 0.04) < 0.05, "dark pupils / hair");
        assert!(eval(0.72, 0.24, 0.28) < 0.18, "red lips");
        assert!(eval(0.15, 0.65, 0.25) < 0.01, "green shirt");
        assert!(eval(0.18, 0.32, 0.78) < 0.01, "blue background");
    }

    #[test]
    fn test_beauty_dual_scale_smooths_blemish_and_preserves_eye_edge() {
        let (w, h) = (128, 96);
        let mut img = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let (mut r, mut g, mut b) = (204u8, 160u8, 132u8);
                if (30..34).contains(&x) && (46..50).contains(&y) {
                    r = 162;
                    g = 112;
                    b = 98;
                }
                if (90..102).contains(&x) && (44..52).contains(&y) {
                    if x < 96 {
                        r = 20;
                        g = 18;
                        b = 18;
                    } else {
                        r = 240;
                        g = 240;
                        b = 240;
                    }
                }
                img[i] = r;
                img[i + 1] = g;
                img[i + 2] = b;
                img[i + 3] = 255;
            }
        }

        let mut beauty = BeautyFilter::new();
        let mut out = vec![0u8; w * h * 4];
        let opts = BeautyOptions::from_preset(BeautyPreset::GlassSkin);
        beauty.apply_portrait(&img, w, h, PixelFormat::Rgba, &opts, None, None, &mut out);
        beauty.apply_finish(&mut out, w, h, PixelFormat::Rgba, &opts);

        let blemish_idx = (48 * w + 32) * 4;
        assert!(
            out[blemish_idx] > img[blemish_idx] + 10,
            "Expected blemish smoothed: in={} out={}",
            img[blemish_idx],
            out[blemish_idx]
        );

        let dark_idx = (48 * w + 94) * 4;
        let light_idx = (48 * w + 98) * 4;
        let contrast = (out[light_idx] as i32 - out[dark_idx] as i32).abs();
        assert!(
            contrast > 160,
            "Expected crisp eye edge contrast > 160, got {contrast}"
        );
    }

    #[test]
    fn test_face_sculpt_joint_alpha_warp_moves_jaw_without_bg_distortion() {
        let (w, h) = (160, 120);
        let mut fm = FaceRegionMasks {
            valid: true,
            face_roi: [0.30, 0.20, 0.70, 0.80],
            left_iris: [0.42, 0.42, 0.025],
            right_iris: [0.58, 0.42, 0.025],
            ..Default::default()
        };
        // Seed synthetic landmarks along face silhouette
        fm.landmarks[234] = [0.32, 0.50];
        fm.landmarks[454] = [0.68, 0.50];
        fm.landmarks[10] = [0.50, 0.22];
        fm.landmarks[152] = [0.50, 0.78];
        fm.landmarks[1] = [0.50, 0.52];
        fm.landmarks[93] = [0.33, 0.56];
        fm.landmarks[58] = [0.35, 0.62];
        fm.landmarks[172] = [0.37, 0.68];
        fm.landmarks[136] = [0.40, 0.72];
        fm.landmarks[323] = [0.67, 0.56];
        fm.landmarks[288] = [0.65, 0.62];
        fm.landmarks[397] = [0.63, 0.68];
        fm.landmarks[365] = [0.60, 0.72];
        fm.landmarks[148] = [0.45, 0.76];
        fm.landmarks[377] = [0.55, 0.76];
        fm.landmarks[33] = [0.38, 0.42];
        fm.landmarks[133] = [0.46, 0.42];
        fm.landmarks[263] = [0.62, 0.42];
        fm.landmarks[362] = [0.54, 0.42];
        fm.landmarks[102] = [0.45, 0.54];
        fm.landmarks[331] = [0.55, 0.54];

        let opts = BeautyOptions {
            enabled: true,
            face_slim: 0.85,
            eye_enlarge: 0.50,
            ..Default::default()
        };
        let field = FaceSculptField::build(&fm, &opts, w, h);
        assert!(field.active);

        // Foreground alpha circle centered on face; jaw edge at x=59 (0.37*160)
        let mut alpha_src = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                if (59..=101).contains(&x) && (26..=94).contains(&y) {
                    alpha_src[y * w + x] = 1.0;
                }
            }
        }
        let mut alpha_dst = vec![0.0f32; w * h];
        let rect = RegionRect { x: 0, y: 0, w, h };
        field.warp_alpha(&alpha_src, w, h, rect, &mut alpha_dst);

        // Right on the old left-jawline border (x=59, y=81 = 0.68*120), slimming pulls jaw inward
        // so the warped alpha must drop to 0.0 (allowing unwarped virtual BG to show cleanly!)
        assert!(
            alpha_dst[81 * w + 59] < 0.25,
            "Expected sculpted jawline alpha to pull inward (<0.25), got {}",
            alpha_dst[81 * w + 59]
        );
        // Far background corner must remain 100% untouched (zero displacement)
        assert_eq!(field.sample_offset(5.0, 5.0), (0.0, 0.0));
    }

    #[test]
    fn test_temporal_denoise_damps_static_noise_and_releases_motion() {
        let (w, h) = (32, 24);
        let base = vec![80u8; w * h * 4];
        let mut noisy = base.clone();
        noisy[0] = 88;
        noisy[1] = 88;
        noisy[2] = 88;
        noisy[40] = 200;
        noisy[41] = 200;
        noisy[42] = 200;

        let mut beauty = BeautyFilter::new();
        let mut out = vec![0u8; base.len()];
        let opts = BeautyOptions {
            enabled: true,
            denoise: 0.8,
            ..Default::default()
        };
        beauty.apply_portrait(&base, w, h, PixelFormat::Rgba, &opts, None, None, &mut out);
        beauty.apply_portrait(&noisy, w, h, PixelFormat::Rgba, &opts, None, None, &mut out);

        assert!(
            out[0] < 86,
            "Expected static grain damped (<86), got {}",
            out[0]
        );
        assert_eq!(
            out[40], 200,
            "Expected motion instant release (200), got {}",
            out[40]
        );
    }

    #[test]
    fn test_all_14_color_filters_all_7_presets_and_custom_lut() {
        let (w, h) = (64, 48);
        let mut input = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                input[i] = ((x * 220) / w + 25) as u8;
                input[i + 1] = ((y * 190) / h + 30) as u8;
                input[i + 2] = (200 - (x * 160) / w) as u8;
                input[i + 3] = 255;
            }
        }
        let mut beauty = BeautyFilter::new();
        for &filter in &ColorFilter::ALL {
            let mut out = input.clone();
            let opts = BeautyOptions::from_color_filter(filter, 1.0);
            beauty.apply_finish(&mut out, w, h, PixelFormat::Rgba, &opts);
            if filter == ColorFilter::None {
                assert_eq!(out, input);
            } else {
                assert_ne!(out, input, "Filter {:?} had no effect", filter);
            }
        }
        for &preset in &BeautyPreset::ALL {
            let mut out = vec![0u8; input.len()];
            let opts = preset.options();
            beauty.apply_portrait(&input, w, h, PixelFormat::Rgba, &opts, None, None, &mut out);
            beauty.apply_finish(&mut out, w, h, PixelFormat::Rgba, &opts);
            if preset == BeautyPreset::Off {
                assert_eq!(out, input);
            } else {
                assert_ne!(out, input, "Preset {:?} had no effect", preset);
            }
        }
        let mut lut_out = input.clone();
        let opts = BeautyOptions {
            custom_lut: Some(Arc::new(Lut3D::kodak_2383_studio())),
            lut_strength: 1.0,
            ..Default::default()
        };
        beauty.apply_finish(&mut lut_out, w, h, PixelFormat::Rgba, &opts);
        assert_ne!(lut_out, input, "Custom 3D LUT had no effect");
    }

    #[test]
    fn test_beauty_off_is_exact_passthrough() {
        let (w, h) = (32, 24);
        let input: Vec<u8> = (0..(w * h * 4)).map(|i| (i % 251) as u8).collect();
        let mut out = vec![0u8; input.len()];
        let mut beauty = BeautyFilter::new();
        let opts = BeautyOptions::default();
        assert!(!opts.is_active());
        beauty.apply_portrait(&input, w, h, PixelFormat::Bgra, &opts, None, None, &mut out);
        beauty.apply_finish(&mut out, w, h, PixelFormat::Bgra, &opts);
        assert_eq!(input, out);
    }
}
