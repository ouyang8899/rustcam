use std::sync::Arc;

use opencv::core::{AlgorithmHint, Mat, Size};
use opencv::prelude::*;
use opencv::videoio::{VideoCapture, CAP_ANY};
use opencv::{imgproc, videoio};
use rustcam_vision_core::{TaskPayload, TaskSource};

use super::{FrameReader, FrameSource, SourceError};
use crate::frame::{Frame, FrameError};

pub struct OpenCvSource {
    max_width: u32,
    rtsp_transport: String,
}

impl OpenCvSource {
    pub fn new(max_width: u32, rtsp_transport: String) -> Self {
        Self {
            max_width,
            rtsp_transport,
        }
    }
}

impl FrameSource for OpenCvSource {
    fn kind(&self) -> &'static str {
        "opencv"
    }

    fn open(&self, task: &TaskPayload) -> Result<Box<dyn FrameReader>, SourceError> {
        let url = task.source.url().to_string();
        if matches!(task.source, TaskSource::Live { .. }) {
            std::env::set_var(
                "OPENCV_FFMPEG_CAPTURE_OPTIONS",
                format!("rtsp_transport;{}", self.rtsp_transport),
            );
        }
        let cap = VideoCapture::from_file(&url, CAP_ANY)
            .map_err(|e| SourceError::Open(format!("{url}: {e}")))?;
        if !cap
            .is_opened()
            .map_err(|e| SourceError::Open(e.to_string()))?
        {
            return Err(SourceError::Open(format!("cannot open {url}")));
        }
        let fps = cap.get(videoio::CAP_PROP_FPS).unwrap_or(0.0).max(0.0);
        Ok(Box::new(OpenCvReader {
            cap,
            max_width: self.max_width,
            fps,
        }))
    }
}

struct OpenCvReader {
    cap: VideoCapture,
    max_width: u32,
    // Captured for the metrics stage; this reader does not consume it yet.
    #[allow(dead_code)]
    fps: f64,
}

impl OpenCvReader {
    fn to_rgb(&self, bgr: &Mat) -> Result<Frame, SourceError> {
        let mut source = bgr
            .try_clone()
            .map_err(|e| SourceError::Read(e.to_string()))?;
        let mut width = source.cols().max(1) as u32;
        let mut height = source.rows().max(1) as u32;

        if self.max_width > 0 && width > self.max_width {
            let scale = self.max_width as f64 / width as f64;
            width = self.max_width;
            height = ((height as f64) * scale).round().max(1.0) as u32;
            let mut resized = Mat::default();
            imgproc::resize(
                &source,
                &mut resized,
                Size::new(width as i32, height as i32),
                0.0,
                0.0,
                imgproc::INTER_AREA,
            )
            .map_err(|e| SourceError::Read(e.to_string()))?;
            source = resized;
        }

        let mut rgb = Mat::default();
        imgproc::cvt_color(
            &source,
            &mut rgb,
            imgproc::COLOR_BGR2RGB,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )
        .map_err(|e| SourceError::Read(e.to_string()))?;

        let bytes = rgb
            .data_bytes()
            .map_err(|e| SourceError::Read(e.to_string()))?;
        let expected =
            Frame::rgb8_len(width, height).ok_or(FrameError::TooLarge { width, height })?;
        if bytes.len() < expected {
            return Err(SourceError::Read(format!(
                "mat has {} bytes, expected {expected}",
                bytes.len()
            )));
        }
        let ts_ms = chrono::Utc::now().timestamp_millis();
        Frame::rgb8(ts_ms, width, height, bytes[..expected].to_vec()).map_err(Into::into)
    }
}

impl FrameReader for OpenCvReader {
    fn next_frame(&mut self) -> Result<Option<Frame>, SourceError> {
        let mut bgr = Mat::default();
        let ok = self
            .cap
            .read(&mut bgr)
            .map_err(|e| SourceError::Read(e.to_string()))?;
        if !ok || bgr.empty() {
            return Ok(None);
        }
        self.to_rgb(&bgr).map(Some)
    }
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Arc<OpenCvSource>>();
}
