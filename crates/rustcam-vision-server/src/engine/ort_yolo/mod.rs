mod decode;
mod model;
mod nms;
mod preprocess;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::bail;
use ort::environment::Environment;
use rustcam_vision_core::TaskPayload;

use crate::config::{ModelConfig, Thresholds};
use crate::engine::{AnalysisEngine, EngineCapabilities, EngineContext, EngineError, EngineOutput};
use crate::frame::Frame;

pub use model::{ModelInputShape, ModelRunner};

const MAX_DETECTIONS_PER_MODEL: usize = 300;

pub struct OrtEngine {
    id: String,
    _environment: Environment,
    models: HashMap<String, Arc<ModelRunner>>,
    default_model_id: String,
    thresholds: Thresholds,
}

impl OrtEngine {
    pub fn new(
        id: String,
        configs: &[ModelConfig],
        thresholds: Thresholds,
    ) -> anyhow::Result<Self> {
        if configs.is_empty() {
            bail!("engine '{id}' requires at least one [[models]] entry");
        }
        let environment = ort::init()
            .with_name("rustcam-vision")
            .build()
            .map_err(|error| anyhow::anyhow!("initializing ONNX Runtime: {error}"))?;
        let mut models = HashMap::new();
        let mut order = Vec::new();
        for config in configs {
            if models.contains_key(&config.id) {
                bail!("duplicate model id: {}", config.id);
            }
            let runner = ModelRunner::load(config.clone(), &environment)?;
            tracing::info!(
                model_id = %config.id,
                path = %config.path,
                input_shape = ?runner.input_shape,
                labels = runner.labels.as_ref().map(|labels| labels.len()).unwrap_or(0),
                "loaded vision model"
            );
            order.push(config.id.clone());
            models.insert(config.id.clone(), Arc::new(runner));
        }
        let default_model_id = order[0].clone();
        Ok(Self {
            id,
            _environment: environment,
            models,
            default_model_id,
            thresholds,
        })
    }

    fn selected_models(&self, requested: &[String]) -> Result<Vec<Arc<ModelRunner>>, EngineError> {
        let mut selected = Vec::new();
        for id in dedup_ids(&self.default_model_id, requested) {
            let Some(model) = self.models.get(&id) else {
                return Err(EngineError::Rejected(format!("unknown model id: {id}")));
            };
            selected.push(model.clone());
        }
        Ok(selected)
    }
}

impl AnalysisEngine for OrtEngine {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            metrics: true,
            semantic: true,
        }
    }

    fn validate_task(&self, task: &TaskPayload) -> Result<(), EngineError> {
        for model in self.selected_models(&task.models)? {
            model.input_shape.resolve(task.input_size)?;
        }
        Ok(())
    }

    fn model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.models.keys().cloned().collect();
        ids.sort();
        ids
    }

    fn analyze(&self, frame: &Frame, ctx: &EngineContext<'_>) -> Result<EngineOutput, EngineError> {
        let metrics = crate::engine::opencv_onnx::metrics::compute_metrics(
            frame,
            ctx.prev,
            &self.thresholds,
        )?;
        let mut detections = Vec::new();
        for model in self.selected_models(ctx.models)? {
            let (width, height) = model.input_shape.resolve(ctx.task.input_size)?;
            tracing::debug!(
                task_id = %ctx.task.task_id,
                model_id = %model.id,
                input_size = ?(width, height),
                "running yolo inference"
            );
            let (input, transform) = preprocess::letterbox(frame, width, height)
                .map_err(|error| EngineError::Failed(error.to_string()))?;
            let raw = model.run(input, width, height).map_err(|error| {
                EngineError::Failed(format!(
                    "task {} model {}: {error}",
                    ctx.task.task_id, model.id
                ))
            })?;
            let model_detections = decode::decode_yolo(
                &raw,
                model.labels.as_deref(),
                &model.id,
                model.confidence,
                model.iou,
                &transform,
                frame.width,
                frame.height,
                MAX_DETECTIONS_PER_MODEL,
            )
            .map_err(|error| EngineError::Failed(error.to_string()))?;
            detections.extend(model_detections);
        }
        Ok(EngineOutput {
            metrics,
            detections,
        })
    }
}

/// Resolves the models a task runs: an empty request uses the first configured
/// model, and repeated ids keep their first position.
fn dedup_ids(default: &str, requested: &[String]) -> Vec<String> {
    let source: Vec<String> = if requested.is_empty() {
        vec![default.to_string()]
    } else {
        requested.to_vec()
    };
    let mut seen = HashSet::new();
    source
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_requested_model_ids_in_order() {
        let requested = vec!["car".to_string(), "person".to_string(), "car".to_string()];
        assert_eq!(
            dedup_ids("person", &requested),
            vec!["car".to_string(), "person".to_string()]
        );
        assert_eq!(dedup_ids("person", &[]), vec!["person".to_string()]);
    }

    #[test]
    fn rejects_engine_without_models() {
        assert!(OrtEngine::new("ort".into(), &[], Thresholds::default()).is_err());
    }

    #[test]
    fn rejects_missing_model_file() {
        let configs = vec![ModelConfig {
            id: "missing".into(),
            path: "definitely-missing-model.onnx".into(),
            labels: None,
            input_size: None,
            confidence: None,
            iou: None,
        }];
        assert!(OrtEngine::new("ort".into(), &configs, Thresholds::default()).is_err());
    }

    #[test]
    #[ignore = "requires VISION_TEST_ONNX_MODEL pointing at a YOLOv8/11 ONNX file"]
    fn runs_real_yolo_inference() {
        use rustcam_vision_core::{Sampling, TaskKind, TaskSource, TaskTarget};

        let model_path = std::env::var("VISION_TEST_ONNX_MODEL").unwrap();
        let labels = std::env::var("VISION_TEST_ONNX_LABELS").ok();
        let models = vec![ModelConfig {
            id: "test".into(),
            path: model_path,
            labels: labels.clone(),
            input_size: None,
            confidence: Some(0.25),
            iou: Some(0.45),
        }];
        let engine = OrtEngine::new("ort".into(), &models, Thresholds::default()).unwrap();
        let task = TaskPayload {
            task_id: "t-1".into(),
            kind: TaskKind::Live,
            target: TaskTarget::default(),
            source: TaskSource::Live {
                rtsp_url: "rtsp://127.0.0.1:554/a".into(),
            },
            engine: "ort".into(),
            models: vec![],
            input_size: None,
            sampling: Sampling::default(),
            priority: 0,
        };
        let mut pixels = vec![0u8; 32 * 32 * 3];
        for y in 0..32 {
            for x in 0..32 {
                let offset = (y * 32 + x) * 3;
                if x < 16 {
                    pixels[offset] = 255;
                } else {
                    pixels[offset + 1] = 255;
                }
            }
        }
        let frame = Frame::rgb8(0, 32, 32, pixels).unwrap();
        let ctx = EngineContext {
            task: &task,
            models: &[],
            prev: None,
        };
        let output = engine.analyze(&frame, &ctx).unwrap();
        assert_eq!(output.metrics.width, 32);
        for detection in output.detections {
            assert!((0.0..=1.0).contains(&detection.score));
            assert!(detection
                .bbox
                .iter()
                .all(|value| (0.0..=1.0).contains(value)));
        }

        let Ok(image_path) = std::env::var("VISION_TEST_IMAGE") else {
            return;
        };
        use opencv::core::AlgorithmHint;
        use opencv::prelude::*;

        let image = opencv::imgcodecs::imread(&image_path, opencv::imgcodecs::IMREAD_COLOR)
            .expect("test image must be readable");
        let (height, width) = (image.rows(), image.cols());
        let mut rgb = opencv::core::Mat::default();
        opencv::imgproc::cvt_color(
            &image,
            &mut rgb,
            opencv::imgproc::COLOR_BGR2RGB,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )
        .expect("color conversion must succeed");
        let frame = Frame::rgb8(
            0,
            width as u32,
            height as u32,
            rgb.data_bytes().unwrap().to_vec(),
        )
        .unwrap();
        let output = engine.analyze(&frame, &ctx).unwrap();
        for detection in &output.detections {
            println!("detection {detection:?}");
            assert!((0.0..=1.0).contains(&detection.score));
            assert!(detection
                .bbox
                .iter()
                .all(|value| (0.0..=1.0).contains(value)));
        }
        assert!(
            !output.detections.is_empty(),
            "expected detections in the test image"
        );
    }
}
