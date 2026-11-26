//! # Mezon-Matte V2.3
//!
//! Production-grade real-time video portrait matting and virtual background engine,
//! built specifically for the **Mezon Rust GPUI Desktop Application**.
//!
//! ## Architecture (V2 / V2.3)
//! - **Unified `PrevMask` ONNX Contract**: `src, prev_mask[, motion_diff] -> pha, fgr, next_mask`
//!   (auto-detects V2.3 3-input `motion_diff` and legacy V2 2-input `pro` 640x360 DGF,
//!   `lite_dgf` 512x288 DGF, or `lite` 256x144 models).
//! - **Aspect-Preserving Letterbox + Bilinear Anti-Aliased Downsampling**: zero shimmer,
//!   zero aspect distortion on 4:3 / 16:9 / portrait webcams.
//! - **Exposure-Compensated Temporal EMA + Static-Room Prior + Connected-Component Distractor Filter**:
//!   rock-solid static chair/jacket suppression with zero ghosting on moving hands.
//! - **3-Channel RGB Color-Line Guided Filter + Neural `fgr` Decontamination + Soft Blurred Light-Wrap**.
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
