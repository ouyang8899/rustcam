pub mod metrics;

use super::{AnalysisEngine, EngineCapabilities, EngineContext, EngineError, EngineOutput};
use crate::config::Thresholds;
use crate::frame::Frame;

/// M1 computes metrics only; semantic capability is enabled when ONNX is wired in M3.
pub struct OpenCvEngine {
    id: String,
    max_width: u32,
    thresholds: Thresholds,
}

impl OpenCvEngine {
    pub fn new(id: impl Into<String>, max_width: u32, thresholds: Thresholds) -> Self {
        Self {
            id: id.into(),
            max_width,
            thresholds,
        }
    }

    pub fn max_width(&self) -> u32 {
        self.max_width
    }
}

impl AnalysisEngine for OpenCvEngine {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            metrics: true,
            semantic: false,
        }
    }

    fn analyze(&self, frame: &Frame, ctx: &EngineContext<'_>) -> Result<EngineOutput, EngineError> {
        let metrics = metrics::compute_metrics(frame, ctx.prev, &self.thresholds)?;
        Ok(EngineOutput {
            metrics,
            detections: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustcam_vision_core::{Sampling, TaskKind, TaskSource, TaskTarget};

    fn ctx_task() -> rustcam_vision_core::TaskPayload {
        rustcam_vision_core::TaskPayload {
            task_id: "t-1".into(),
            kind: TaskKind::Live,
            target: TaskTarget::default(),
            source: TaskSource::Live {
                rtsp_url: "rtsp://127.0.0.1:554/a".into(),
            },
            engine: "opencv_onnx".into(),
            models: vec![],
            input_size: None,
            sampling: Sampling::default(),
            priority: 0,
        }
    }

    fn uniform_frame(value: u8) -> Frame {
        Frame::rgb8(1, 16, 16, vec![value; 16 * 16 * 3]).unwrap()
    }

    fn checkerboard_frame() -> Frame {
        let mut pixels = Vec::with_capacity(16 * 16 * 3);
        for y in 0..16 {
            for x in 0..16 {
                if (x + y) % 4 < 2 {
                    pixels.extend_from_slice(&[255, 0, 0]);
                } else {
                    pixels.extend_from_slice(&[128, 128, 128]);
                }
            }
        }
        Frame::rgb8(1, 16, 16, pixels).unwrap()
    }

    #[test]
    fn capabilities_are_metrics_only_in_m1() {
        let engine = OpenCvEngine::new("opencv_onnx", 1280, Thresholds::default());
        assert!(engine.capabilities().metrics);
        assert!(!engine.capabilities().semantic);
        assert_eq!(engine.max_width(), 1280);
    }

    #[test]
    fn analyze_rejects_frame_with_wrong_buffer() {
        let engine = OpenCvEngine::new("opencv_onnx", 1280, Thresholds::default());
        let frame = Frame {
            ts_ms: 0,
            width: 4,
            height: 4,
            pixels: std::sync::Arc::new(vec![0; 5]),
        };
        let task = ctx_task();
        let ctx = EngineContext {
            task: &task,
            models: &[],
            prev: None,
        };
        assert!(engine.analyze(&frame, &ctx).is_err());
    }

    #[test]
    fn analyze_computes_metrics_for_uniform_gray_frame() {
        let engine = OpenCvEngine::new("opencv_onnx", 1280, Thresholds::default());
        let frame = uniform_frame(120);
        let task = ctx_task();
        let ctx = EngineContext {
            task: &task,
            models: &[],
            prev: None,
        };

        let out = engine
            .analyze(&frame, &ctx)
            .expect("uniform frame should be analyzed");

        assert_eq!(out.metrics.width, 16);
        assert_eq!(out.metrics.height, 16);
        assert!((out.metrics.brightness - 120.0).abs() < 1.0);
        assert!(out.metrics.contrast.abs() < 1.0);
        assert!(out.metrics.sharpness < 1.0);
        assert!(out.metrics.black_white);
        assert!(out.metrics.occluded);
        assert_eq!(out.metrics.motion, 0.0);
        assert!(!out.metrics.frozen);
        assert!(!out.metrics.scene_changed);
        assert_eq!(out.metrics.rotation_deg, 0);
        assert!(out.detections.is_empty());
    }

    #[test]
    fn analyze_computes_metrics_for_patterned_frame_with_changed_prev() {
        let engine = OpenCvEngine::new("opencv_onnx", 1280, Thresholds::default());
        let frame = checkerboard_frame();
        let prev = uniform_frame(0);
        let task = ctx_task();
        let ctx = EngineContext {
            task: &task,
            models: &[],
            prev: Some(&prev),
        };

        let out = engine
            .analyze(&frame, &ctx)
            .expect("patterned frame should be analyzed");

        assert_eq!(out.metrics.width, 16);
        assert_eq!(out.metrics.height, 16);
        assert!((out.metrics.brightness - 102.0).abs() < 1.0);
        assert!((out.metrics.contrast - 26.0).abs() < 1.0);
        assert!((out.metrics.sharpness - 43_264.0).abs() < 2_000.0);
        assert!(!out.metrics.black_white);
        assert!(!out.metrics.occluded);
        assert!((out.metrics.motion - 0.4).abs() < 0.01);
        assert!(!out.metrics.frozen);
        assert!(out.metrics.scene_changed);
        assert_eq!(out.metrics.rotation_deg, 0);
    }

    #[test]
    fn analyze_reports_frozen_when_prev_is_identical() {
        let engine = OpenCvEngine::new("opencv_onnx", 1280, Thresholds::default());
        let frame = uniform_frame(120);
        let prev = uniform_frame(120);
        let task = ctx_task();
        let ctx = EngineContext {
            task: &task,
            models: &[],
            prev: Some(&prev),
        };

        let out = engine
            .analyze(&frame, &ctx)
            .expect("frame with identical prev should be analyzed");

        assert_eq!(out.metrics.motion, 0.0);
        assert!(out.metrics.frozen);
        assert!(!out.metrics.scene_changed);
    }
}
