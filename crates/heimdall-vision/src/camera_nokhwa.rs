//! Hardware webcam capture via `nokhwa` (enabled by the `camera` feature).
//!
//! The `nokhwa::Camera` handle is not `Send`, so it is owned by a dedicated
//! capture thread; `NokhwaFrameSource` communicates with that thread over
//! channels. The camera is opened only when the controller calls
//! [`FrameSource::open`] (the camera privacy gate restricts that to armed
//! sessions) and released on [`FrameSource::close`].

use crate::camera::FrameSource;
use crate::frame::Frame;
use crate::pipeline::VisionError;
use heimdall_core::session::SessionEpoch;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{
    ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
    Resolution,
};
use nokhwa::{query, Camera};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

/// Lists available camera devices as `"index: name"` strings.
pub fn list_cameras() -> Result<Vec<String>, VisionError> {
    let cams = query(ApiBackend::Auto)
        .map_err(|e| VisionError::Camera(format!("camera enumeration failed: {e}")))?;
    Ok(cams.into_iter().map(|c| format!("{}: {}", c.index(), c.human_name())).collect())
}

enum ThreadCmd {
    Capture,
    Close,
}

enum ThreadReply {
    Opened(Result<(), String>),
    Frame(Result<(u32, u32, Vec<u8>, u64), String>),
    Closed,
}

/// `nokhwa`-backed frame source (MSMF on Windows, AVFoundation on macOS, V4L2 on Linux).
pub struct NokhwaFrameSource {
    index: u32,
    width: u32,
    height: u32,
    fps: u32,
    cmd_tx: Option<Sender<ThreadCmd>>,
    reply_rx: Option<Receiver<ThreadReply>>,
    handle: Option<JoinHandle<()>>,
    epoch: Option<SessionEpoch>,
    frame_index: u64,
    last_ts_ms: u64,
}

impl NokhwaFrameSource {
    pub fn new(index: u32, width: u32, height: u32, fps: u32) -> Self {
        Self {
            index,
            width: width.max(1),
            height: height.max(1),
            fps: fps.max(1),
            cmd_tx: None,
            reply_rx: None,
            handle: None,
            epoch: None,
            frame_index: 0,
            last_ts_ms: 0,
        }
    }
}

impl FrameSource for NokhwaFrameSource {
    fn open(&mut self, epoch: SessionEpoch) -> Result<(), VisionError> {
        if self.cmd_tx.is_some() {
            return Ok(());
        }
        let (cmd_tx, cmd_rx) = mpsc::channel::<ThreadCmd>();
        let (reply_tx, reply_rx) = mpsc::channel::<ThreadReply>();
        let (index, width, height, fps) = (self.index, self.width, self.height, self.fps);

        let handle = std::thread::Builder::new()
            .name("heimdall-camera".into())
            .spawn(move || {
                let format =
                    CameraFormat::new(Resolution::new(width, height), FrameFormat::MJPEG, fps);
                let requested =
                    RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(format));
                let mut camera = match Camera::new(CameraIndex::Index(index), requested) {
                    Ok(camera) => camera,
                    Err(err) => {
                        let _ = reply_tx.send(ThreadReply::Opened(Err(format!(
                            "failed to open camera: {err}"
                        ))));
                        return;
                    }
                };
                if let Err(err) = camera.open_stream() {
                    let _ = reply_tx.send(ThreadReply::Opened(Err(format!(
                        "failed to start camera stream: {err}"
                    ))));
                    return;
                }
                let mut last_ts = 0u64;
                let _ = reply_tx.send(ThreadReply::Opened(Ok(())));
                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        ThreadCmd::Capture => {
                            let result = (|| -> Result<(u32, u32, Vec<u8>, u64), String> {
                                let buffer = camera
                                    .frame()
                                    .map_err(|e| format!("camera capture failed: {e}"))?;
                                let decoded = buffer
                                    .decode_image::<RgbFormat>()
                                    .map_err(|e| format!("camera frame decode failed: {e}"))?;
                                let w = decoded.width();
                                let h = decoded.height();
                                let bytes = decoded.into_raw();
                                let now_ms = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map(|d| d.as_millis() as u64)
                                    .unwrap_or(0);
                                let ts = now_ms.max(last_ts);
                                last_ts = ts;
                                Ok((w, h, bytes, ts))
                            })();
                            let _ = reply_tx.send(ThreadReply::Frame(result));
                        }
                        ThreadCmd::Close => {
                            let _ = camera.stop_stream();
                            let _ = reply_tx.send(ThreadReply::Closed);
                            break;
                        }
                    }
                }
            })
            .map_err(|e| VisionError::Camera(format!("failed to spawn camera thread: {e}")))?;

        match reply_rx.recv() {
            Ok(ThreadReply::Opened(Ok(()))) => {
                self.cmd_tx = Some(cmd_tx);
                self.reply_rx = Some(reply_rx);
                self.handle = Some(handle);
                self.epoch = Some(epoch);
                self.frame_index = 0;
                self.last_ts_ms = 0;
                Ok(())
            }
            Ok(ThreadReply::Opened(Err(err))) => {
                let _ = handle.join();
                Err(VisionError::Camera(err))
            }
            _ => {
                let _ = handle.join();
                Err(VisionError::Camera("camera thread did not start".into()))
            }
        }
    }

    fn close(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(ThreadCmd::Close);
        }
        self.reply_rx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.epoch = None;
    }

    fn is_open(&self) -> bool {
        self.cmd_tx.is_some()
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
        let Some(tx) = self.cmd_tx.as_ref() else {
            return Ok(None);
        };
        let Some(rx) = self.reply_rx.as_ref() else {
            return Ok(None);
        };
        tx.send(ThreadCmd::Capture)
            .map_err(|_| VisionError::Camera("camera thread stopped".into()))?;
        match rx.recv().map_err(|_| VisionError::Camera("camera thread stopped".into()))? {
            ThreadReply::Frame(Ok((w, h, bytes, ts))) => {
                let ts = ts.max(self.last_ts_ms);
                self.last_ts_ms = ts;
                let index = self.frame_index;
                self.frame_index += 1;
                Ok(Some(Frame::new(
                    self.epoch.unwrap_or_else(SessionEpoch::initial),
                    index,
                    ts,
                    w,
                    h,
                    bytes,
                )))
            }
            ThreadReply::Frame(Err(err)) => Err(VisionError::Camera(err)),
            ThreadReply::Opened(_) | ThreadReply::Closed => Ok(None),
        }
    }

    fn description(&self) -> String {
        format!("nokhwa camera #{} {}x{}@{}fps", self.index, self.width, self.height, self.fps)
    }
}
