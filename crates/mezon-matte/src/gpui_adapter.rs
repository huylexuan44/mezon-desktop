//! GPUI Desktop Integration Helper for Mezon Desktop Application.
//!
//! Uses a **latest-frame-wins 1-slot mailbox** so camera capture never builds up
//! multi-frame lag during live WebRTC calls, plus zero-clone buffer handover.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use crate::compositor::{EffectOptions, PixelFormat};
use crate::engine::{EngineStats, MatteConfig, MatteEngine, MatteError};

/// Raw video frame captured from camera.
#[derive(Clone)]
pub struct CameraFrame {
    pub width: usize,
    pub height: usize,
    /// Pixel format (RGBA8888 or BGRA8888 native to GPUI Metal/DXGI)
    pub format: PixelFormat,
    pub data: Vec<u8>,
    pub timestamp_us: u64,
}

/// Processed video frame ready for GPUI `RenderImage` / WebRTC encoder.
pub struct ProcessedFrame {
    pub width: usize,
    pub height: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
    pub timestamp_us: u64,
    pub stats: EngineStats,
}

enum MattingCommand {
    SetEffect(EffectOptions),
    SetVirtualBackground(Option<Vec<u8>>),
    ResetState,
}

struct MailboxState {
    latest_frame: Option<CameraFrame>,
    stopped: bool,
}

/// Non-blocking latest-frame-wins feeder handle (can be cloned and moved to camera thread).
#[derive(Clone)]
pub struct FrameSubmitter {
    mailbox: Arc<(Mutex<MailboxState>, Condvar)>,
}

impl FrameSubmitter {
    /// Submits the newest camera frame. If an older unprocessed frame is still waiting,
    /// it is immediately overwritten (eliminates WebRTC queue buildup / latency drift).
    pub fn submit(&self, frame: CameraFrame) {
        let (lock, cvar) = &*self.mailbox;
        if let Ok(mut state) = lock.lock()
            && !state.stopped
        {
            state.latest_frame = Some(frame);
            cvar.notify_one();
        }
    }
}

/// Background matting pipeline worker designed for Zed GPUI desktop integration.
pub struct GpuiMattingPipeline {
    mailbox: Arc<(Mutex<MailboxState>, Condvar)>,
    cmd_tx: Sender<MattingCommand>,
    running: Arc<AtomicBool>,
}

impl GpuiMattingPipeline {
    /// Spawns the dedicated native matting worker thread from a model path on disk.
    pub fn spawn(
        model_path: PathBuf,
        config: MatteConfig,
    ) -> Result<(Self, FrameSubmitter, Receiver<ProcessedFrame>), MatteError> {
        let engine = MatteEngine::new(&model_path, config)?;
        Self::spawn_with_engine(engine)
    }

    /// Spawns the dedicated native matting worker thread from embedded ONNX model bytes.
    pub fn spawn_from_memory(
        model_bytes: &[u8],
        config: MatteConfig,
    ) -> Result<(Self, FrameSubmitter, Receiver<ProcessedFrame>), MatteError> {
        let engine = MatteEngine::from_memory(model_bytes, config)?;
        Self::spawn_with_engine(engine)
    }

    fn spawn_with_engine(
        mut engine: MatteEngine,
    ) -> Result<(Self, FrameSubmitter, Receiver<ProcessedFrame>), MatteError> {
        let mailbox = Arc::new((
            Mutex::new(MailboxState {
                latest_frame: None,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let (cmd_tx, cmd_rx) = mpsc::channel::<MattingCommand>();
        let (output_tx, output_rx) = mpsc::channel::<ProcessedFrame>();
        let running = Arc::new(AtomicBool::new(true));

        let worker_mailbox = Arc::clone(&mailbox);
        let worker_running = Arc::clone(&running);

        std::thread::Builder::new()
            .name("mezon-gpui-matte-v2".into())
            .spawn(move || {
                let mut current_effect = EffectOptions::default();
                let mut virtual_bg: Option<Vec<u8>> = None;

                loop {
                    let frame = {
                        let (lock, cvar) = &*worker_mailbox;
                        let mut state = match lock.lock() {
                            Ok(s) => s,
                            Err(_) => break,
                        };
                        while state.latest_frame.is_none() && !state.stopped {
                            state = match cvar.wait(state) {
                                Ok(s) => s,
                                Err(_) => return,
                            };
                        }
                        if state.stopped {
                            break;
                        }
                        match state.latest_frame.take() {
                            Some(f) => f,
                            None => continue,
                        }
                    };

                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            MattingCommand::SetEffect(opts) => current_effect = opts,
                            MattingCommand::SetVirtualBackground(bg) => virtual_bg = bg,
                            MattingCommand::ResetState => engine.reset(),
                        }
                    }

                    let required_len = frame.width * frame.height * 4;
                    let mut out_buf = vec![0u8; required_len];

                    if let Err(err) = engine.process_frame(
                        &frame.data,
                        frame.width,
                        frame.height,
                        frame.format,
                        &current_effect,
                        virtual_bg.as_deref(),
                        &mut out_buf,
                    ) {
                        tracing::warn!("MezonMatte frame matting error: {err}");
                        if frame.data.len() == required_len {
                            out_buf.copy_from_slice(&frame.data);
                        }
                    }

                    let processed = ProcessedFrame {
                        width: frame.width,
                        height: frame.height,
                        format: frame.format,
                        data: out_buf,
                        timestamp_us: frame.timestamp_us,
                        stats: engine.stats(),
                    };

                    if output_tx.send(processed).is_err() {
                        break;
                    }
                }
                worker_running.store(false, Ordering::SeqCst);
            })
            .map_err(|e| MatteError::RuntimeError(format!("Failed to spawn worker thread: {e}")))?;

        let submitter = FrameSubmitter {
            mailbox: Arc::clone(&mailbox),
        };
        Ok((
            Self {
                mailbox,
                cmd_tx,
                running,
            },
            submitter,
            output_rx,
        ))
    }

    pub fn set_effect(&self, effect: EffectOptions) {
        let _ = self.cmd_tx.send(MattingCommand::SetEffect(effect));
    }

    pub fn set_virtual_background(&self, bg_pixels: Option<Vec<u8>>) {
        let _ = self
            .cmd_tx
            .send(MattingCommand::SetVirtualBackground(bg_pixels));
    }

    pub fn reset(&self) {
        let _ = self.cmd_tx.send(MattingCommand::ResetState);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        let (lock, cvar) = &*self.mailbox;
        if let Ok(mut state) = lock.lock() {
            state.stopped = true;
            cvar.notify_all();
        }
    }
}

impl Drop for GpuiMattingPipeline {
    fn drop(&mut self) {
        self.stop();
    }
}
