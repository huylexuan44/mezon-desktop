//! # Mezon-Matte V2.4
//!
//! Production-grade real-time video portrait matting and virtual background engine,
//! built specifically for the **Mezon Rust GPUI Desktop Application**.
//!
//! ## Architecture (V2 / V2.3 / V2.4)
//! - **Unified Auto-Detected ONNX Contract**:
//!   `src, prev_mask[, motion_diff[, bg_diff, bg_conf]] -> pha, fgr, next_mask[, dgf_a, dgf_b]`
//!   (auto-detects V2.4 5-input/5-output, V2.3 3-input `motion_diff`, and legacy V2 2-input
//!   `pro_hd` 768x432, `pro` 640x360, `lite_dgf` 512x288, or `lite` 256x144 models).
//! - **Neutral ImageNet-Mean Letterbox + Bilinear/Area Anti-Aliased Downsampling**: zero shimmer,
//!   zero edge-smear or aspect distortion on 4:3 / 16:9 / portrait webcams, with active-rect
//!   masking on AE drift, motion mean, background memory, and `prev_mask` feedback.
//! - **Self-Calibrating Persistent Background Model + Active-Rect AE-Compensated Temporal EMA + Static-Room Prior + Connected-Component Distractor Filter**:
//!   rock-solid static chair/jacket suppression with instant ghost clearing, automatic pan/scene-cut reset,
//!   and zero ghosting on moving hands.
//! - **Native Full-Resolution RGB Color-Line HD Edge Upsampling + Interior-to-Edge Foreground Spill Decontamination + Foreground-Masked Dual-Kawase Bokeh Blur + Soft Blurred Light-Wrap**.
//! - **Latest-Frame-Wins GPUI Mailbox**: zero frame-queue lag during live WebRTC calls.

pub mod compositor;
pub mod engine;
pub mod gpui_adapter;

pub use compositor::{
    AdaptiveBackgroundModel, ColorLineGuide, ColorLineUpsampler, Compositor, DualKawaseBlur,
    EffectMode, EffectOptions, FastGuidedFilter, ForegroundDecontaminator, PixelFormat, RegionRect,
    TemporalAlphaFilter,
};
pub use engine::{EngineStats, HardwareBackend, MatteConfig, MatteEngine, MatteError};
pub use gpui_adapter::{CameraFrame, FrameSubmitter, GpuiMattingPipeline, ProcessedFrame};
