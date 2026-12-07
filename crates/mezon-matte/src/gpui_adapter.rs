//! GPUI Desktop Integration Helper for Mezon Desktop Application.
//!
//! Uses a **latest-frame-wins 1-slot mailbox**, a **bounded output channel** (prevents unbounded
//! memory growth when GPUI is hidden/minimized), and a **zero-allocation recycled buffer pool**
//! so camera capture never builds up lag or churns multi-megabyte heap allocations per frame.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};

use crate::beauty::BeautyOptions;
use crate::compositor::{EffectOptions, PixelFormat};
use crate::engine::{EngineStats, MatteConfig, MatteEngine, MatteError};

const MAX_POOLED_BUFFERS: usize = 3;
const OUTPUT_QUEUE_BOUND: usize = 2;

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
    SetBeauty(BeautyOptions),
    SetVirtualBackground(Option<Vec<u8>>),
    ResetState,
}

struct MailboxState {
    latest_frame: Option<CameraFrame>,
    stopped: bool,
}

/// Small thread-safe `Vec<u8>` pool for zero-allocation steady-state frame processing.
struct BufferPool {
    buffers: Mutex<Vec<Vec<u8>>>,
}

impl BufferPool {
    fn new() -> Self {
        Self {
            buffers: Mutex::new(Vec::with_capacity(MAX_POOLED_BUFFERS)),
        }
    }

    fn take(&self, required_len: usize) -> Vec<u8> {
        if let Ok(mut pool) = self.buffers.lock()
            && let Some(mut buf) = pool.pop()
        {
            if buf.len() != required_len {
                buf.resize(required_len, 0);
            }
            return buf;
        }
        vec![0u8; required_len]
    }

    fn put(&self, buf: Vec<u8>) {
        if buf.capacity() == 0 {
            return;
        }
        if let Ok(mut pool) = self.buffers.lock()
            && pool.len() < MAX_POOLED_BUFFERS
        {
            pool.push(buf);
        }
    }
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
        let _ = self.submit_and_recycle(frame);
    }

    /// Submits the newest camera frame and returns the overwritten stale frame's buffer
    /// (if any) so the camera capture thread can reuse its allocation immediately.
    pub fn submit_and_recycle(&self, frame: CameraFrame) -> Option<Vec<u8>> {
        let (lock, cvar) = &*self.mailbox;
        if let Ok(mut state) = lock.lock()
            && !state.stopped
        {
            let dropped = state.latest_frame.replace(frame).map(|old| old.data);
            cvar.notify_one();
            return dropped;
        }
        None
    }
}

/// Background matting pipeline worker designed for Zed GPUI desktop integration.
pub struct GpuiMattingPipeline {
    mailbox: Arc<(Mutex<MailboxState>, Condvar)>,
    cmd_tx: Sender<MattingCommand>,
    pool: Arc<BufferPool>,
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
        let pool = Arc::new(BufferPool::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<MattingCommand>();
        let (output_tx, output_rx) = mpsc::sync_channel::<ProcessedFrame>(OUTPUT_QUEUE_BOUND);
        let running = Arc::new(AtomicBool::new(true));

        let worker_mailbox = Arc::clone(&mailbox);
        let worker_pool = Arc::clone(&pool);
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
                            MattingCommand::SetBeauty(beauty) => current_effect.beauty = beauty,
                            MattingCommand::SetVirtualBackground(bg) => virtual_bg = bg,
                            MattingCommand::ResetState => engine.reset(),
                        }
                    }

                    let required_len = frame.width * frame.height * 4;
                    let mut out_buf = worker_pool.take(required_len);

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

                    // Recycle the consumed input buffer if pool has spare capacity
                    worker_pool.put(frame.data);

                    let processed = ProcessedFrame {
                        width: frame.width,
                        height: frame.height,
                        format: frame.format,
                        data: out_buf,
                        timestamp_us: frame.timestamp_us,
                        stats: engine.stats(),
                    };

                    match output_tx.try_send(processed) {
                        Ok(()) => {}
                        Err(TrySendError::Full(dropped)) => {
                            // UI stalled/minimized: drop frame cleanly and recycle its buffer
                            worker_pool.put(dropped.data);
                        }
                        Err(TrySendError::Disconnected(_)) => break,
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
                pool,
                running,
            },
            submitter,
            output_rx,
        ))
    }

    /// Returns a consumed `ProcessedFrame::data` buffer back to the worker pool for
    /// zero-allocation steady-state GPUI rendering.
    pub fn recycle_buffer(&self, buf: Vec<u8>) {
        self.pool.put(buf);
    }

    pub fn set_effect(&self, effect: EffectOptions) {
        let _ = self.cmd_tx.send(MattingCommand::SetEffect(effect));
    }

    pub fn set_beauty(&self, beauty: BeautyOptions) {
        let _ = self.cmd_tx.send(MattingCommand::SetBeauty(beauty));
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
