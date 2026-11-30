use rustcam_vision_core::TaskPayload;

use super::{FrameReader, FrameSource, SourceError};
use crate::frame::{Frame, FrameError};

/// Deterministic gradient frame source: no camera required, used by CI, unit
/// tests and end-to-end smoke runs.
pub struct SyntheticSource {
    width: u32,
    height: u32,
    frames: u64,
    fps: f64,
}

impl Default for SyntheticSource {
    fn default() -> Self {
        Self::new(320, 180, 10, 1.0)
    }
}

impl SyntheticSource {
    pub fn new(width: u32, height: u32, frames: u64, fps: f64) -> Self {
        Self {
            width,
            height,
            frames,
            fps: if fps > 0.0 { fps } else { 1.0 },
        }
    }
}

impl FrameSource for SyntheticSource {
    fn kind(&self) -> &'static str {
        "test"
    }

    fn open(&self, _task: &TaskPayload) -> Result<Box<dyn FrameReader>, SourceError> {
        Ok(Box::new(SyntheticReader {
            width: self.width,
            height: self.height,
            total: self.frames,
            step_ms: (1000.0 / self.fps) as i64,
            seq: 0,
        }))
    }
}

struct SyntheticReader {
    width: u32,
    height: u32,
    total: u64,
    step_ms: i64,
    seq: u64,
}

impl SyntheticReader {
    fn render(&self) -> Result<Frame, SourceError> {
        let w = self.width.max(1);
        let h = self.height.max(1);
        let len = Frame::rgb8_len(w, h).ok_or(FrameError::TooLarge {
            width: w,
            height: h,
        })?;
        let mut data = Vec::with_capacity(len);
        for y in 0..h {
            for x in 0..w {
                data.push((x as u64 * 255 / w as u64) as u8);
                data.push((y as u64 * 255 / h as u64) as u8);
                data.push((self.seq * 7) as u8);
            }
        }
        Frame::rgb8(self.seq as i64 * self.step_ms, w, h, data).map_err(Into::into)
    }
}

impl FrameReader for SyntheticReader {
    fn next_frame(&mut self) -> Result<Option<Frame>, SourceError> {
        if self.seq >= self.total {
            return Ok(None);
        }
        let frame = self.render()?;
        self.seq += 1;
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustcam_vision_core::{Sampling, TaskKind, TaskSource, TaskTarget};

    fn live_task() -> TaskPayload {
        TaskPayload {
            task_id: "t".into(),
            kind: TaskKind::Live,
            target: TaskTarget::default(),
            source: TaskSource::Live {
                rtsp_url: "rtsp://x/y".into(),
            },
            engine: "noop".into(),
            models: vec![],
            input_size: None,
            sampling: Sampling::default(),
            priority: 0,
        }
    }

    #[test]
    fn frames_are_deterministic() {
        let source = SyntheticSource::new(3, 1, 2, 10.0);
        let task = live_task();
        let mut reader = source.open(&task).unwrap();
        let first = reader.next_frame().unwrap().unwrap();
        let second = reader.next_frame().unwrap().unwrap();
        assert_eq!(first.ts_ms, 0);
        assert_eq!(second.ts_ms, 100);
        assert_ne!(first.pixels, second.pixels);
        assert_eq!(first.pixels.len(), 9);
    }

    #[test]
    fn zero_fps_is_clamped() {
        let source = SyntheticSource::new(2, 2, 2, 0.0);
        let mut reader = source.open(&live_task()).unwrap();
        let _first = reader.next_frame().unwrap().unwrap();
        let second = reader.next_frame().unwrap().unwrap();
        assert_eq!(second.ts_ms, 1000);
    }
}
