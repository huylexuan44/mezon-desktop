//! # Mezon-Matte V2
//!
//! Production-grade real-time video portrait matting and virtual background engine,
//! built specifically for the **Mezon Rust GPUI Desktop Application**.
//!
//! ## Architecture (V2)
//! - **Unified `PrevMask` ONNX Contract**: `src, prev_mask -> pha, fgr, next_mask`
//!   (auto-detects `pro` 640x360 DGF, `lite_dgf` 512x288 DGF, or `lite` 256x144 models).
//! - **Aspect-Preserving Letterbox + Bilinear Anti-Aliased Downsampling**: zero shimmer,
//!   zero aspect distortion on 4:3 / 16:9 / portrait webcams.
//! - **Motion-Adaptive Temporal EMA + Neural `fgr` Decontamination + Dual-Kawase Bokeh Blur**.
//! - **Latest-Frame-Wins GPUI Mailbox**: zero frame-queue lag during live WebRTC calls.

pub mod compositor;
pub mod engine;
pub mod gpui_adapter;

pub use compositor::{
    Compositor, DualKawaseBlur, EffectMode, EffectOptions, FastGuidedFilter, PixelFormat,
    RegionRect, TemporalAlphaFilter,
};
pub use engine::{EngineStats, HardwareBackend, MatteConfig, MatteEngine, MatteError};
pub use gpui_adapter::{CameraFrame, FrameSubmitter, GpuiMattingPipeline, ProcessedFrame};
