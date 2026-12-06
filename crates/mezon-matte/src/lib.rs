//! # Mezon-Matte V2.4 + Studio Beauty
//!
//! Real-time video portrait matting, smooth virtual background, zero-halo bokeh,
//! and next-generation 478-point 3D studio beauty engine for Mezon Desktop (Rust + GPUI).

pub mod beauty;
pub mod compositor;
pub mod engine;
pub mod face_tracker;
pub mod gpui_adapter;
pub mod lut3d;

pub use beauty::{
    AlphaMaskRef, BeautyFilter, BeautyOptions, BeautyPreset, ColorFilter, FaceSculptField,
};
pub use compositor::{
    AdaptiveBackgroundModel, BilinearTap, BlobPruner, ColorLineGuide, ColorLineUpsampler,
    Compositor, DualKawaseBlur, EdgeAlphaSmoother, EffectMode, EffectOptions, FastGuidedFilter,
    ForegroundDecontaminator, PixelFormat, RegionRect, SceneHarmonizer, SceneHarmony,
    TemporalAlphaFilter,
};
pub use engine::{EngineStats, HardwareBackend, MatteConfig, MatteEngine, MatteError};
pub use face_tracker::{FaceRegionMasks, FaceTracker};
pub use gpui_adapter::{CameraFrame, FrameSubmitter, GpuiMattingPipeline, ProcessedFrame};
pub use lut3d::{FastLut17, Lut3D, LutError};
