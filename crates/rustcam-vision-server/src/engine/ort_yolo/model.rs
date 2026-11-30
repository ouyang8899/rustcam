use std::fs;
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::{Shape, Tensor, TensorElementType, ValueType};

use super::decode::RawOutput;
use crate::config::ModelConfig;
use crate::engine::EngineError;

pub const DEFAULT_INPUT_SIZE: (u32, u32) = (640, 640);
pub const DEFAULT_CONFIDENCE: f32 = 0.25;
pub const DEFAULT_IOU: f32 = 0.45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelInputShape {
    Fixed { width: u32, height: u32 },
    Dynamic { width: u32, height: u32 },
}

impl ModelInputShape {
    /// Derives the usable input size from the model input dimensions. A model
    /// with concrete height and width is fixed; symbolic dimensions use the
    /// configured size, defaulting to 640x640.
    pub fn from_dims(dims: &[i64], configured: Option<(u32, u32)>) -> Result<Self> {
        if dims.len() != 4 {
            bail!("expected rank-4 input, got {dims:?}");
        }
        if dims[0] != 1 && dims[0] != -1 {
            bail!("expected batch 1 or dynamic, got {}", dims[0]);
        }
        if dims[1] != 3 {
            bail!("expected 3 input channels, got {}", dims[1]);
        }
        if let Some(size) = configured {
            validate_size(size)?;
        }
        if dims[2] == 0 || dims[3] == 0 {
            bail!("input dimensions must not be zero: {dims:?}");
        }
        if (dims[2] > 0) != (dims[3] > 0) {
            bail!("partially dynamic input is not supported: {dims:?}");
        }
        if dims[2] > 0 && dims[3] > 0 {
            let fixed = (dims[3] as u32, dims[2] as u32);
            validate_size(fixed)?;
            if let Some(configured) = configured {
                if configured != fixed {
                    bail!(
                        "fixed input {}x{} conflicts with configured {}x{}",
                        fixed.0,
                        fixed.1,
                        configured.0,
                        configured.1
                    );
                }
            }
            Ok(Self::Fixed {
                width: fixed.0,
                height: fixed.1,
            })
        } else {
            let (width, height) = configured.unwrap_or(DEFAULT_INPUT_SIZE);
            Ok(Self::Dynamic { width, height })
        }
    }

    /// Resolves the size used for one frame: the task size wins over the model
    /// default, and a fixed model rejects any other size.
    pub fn resolve(&self, task: Option<[u32; 2]>) -> Result<(u32, u32), EngineError> {
        match self {
            Self::Fixed { width, height } => {
                if let Some([w, h]) = task {
                    if (w, h) != (*width, *height) {
                        return Err(EngineError::Rejected(format!(
                            "input_size {}x{} does not match fixed model size {}x{}",
                            w, h, width, height
                        )));
                    }
                }
                Ok((*width, *height))
            }
            Self::Dynamic { width, height } => {
                let (w, h) = task.map(|[w, h]| (w, h)).unwrap_or((*width, *height));
                validate_size((w, h)).map_err(|error| EngineError::Rejected(error.to_string()))?;
                Ok((w, h))
            }
        }
    }
}

pub fn validate_size(size: (u32, u32)) -> Result<()> {
    let valid = |value: u32| (32..=4096).contains(&value) && value.is_multiple_of(32);
    if !valid(size.0) || !valid(size.1) {
        bail!(
            "input size must be within 32..=4096 and a multiple of 32: {}x{}",
            size.0,
            size.1
        );
    }
    Ok(())
}

pub struct ModelRunner {
    pub id: String,
    pub labels: Option<Vec<String>>,
    pub input_shape: ModelInputShape,
    pub confidence: f32,
    pub iou: f32,
    session: Mutex<Session>,
    input_name: String,
    output_name: String,
}

impl ModelRunner {
    /// Loads one ONNX model and validates its input and output signatures.
    pub fn load(config: ModelConfig, environment: &Environment) -> Result<Self> {
        if let Some(size) = config.input_size {
            validate_size(size)?;
        }
        let labels = match config.labels.as_deref() {
            Some(path) => Some(load_labels(path)?),
            None => None,
        };
        let session = Session::builder(environment)
            .with_context(|| format!("creating ORT session for model '{}'", config.id))?
            .commit_from_file(&config.path)
            .with_context(|| format!("loading model '{}' from {}", config.id, config.path))?;

        if session.inputs().len() != 1 {
            bail!(
                "model '{}' must have exactly one input, got {}",
                config.id,
                session.inputs().len()
            );
        }
        if session.outputs().len() != 1 {
            bail!(
                "model '{}' must have exactly one output, got {}",
                config.id,
                session.outputs().len()
            );
        }

        let input = &session.inputs()[0];
        let ValueType::Tensor { ty, shape, .. } = input.dtype() else {
            bail!("model '{}' input is not a tensor", config.id);
        };
        if *ty != TensorElementType::Float32 {
            bail!("model '{}' input must be f32, got {:?}", config.id, ty);
        }
        let dims: Vec<i64> = shape.iter().copied().collect();
        let input_shape = ModelInputShape::from_dims(&dims, config.input_size)
            .with_context(|| format!("validating input shape for model '{}'", config.id))?;

        let output = &session.outputs()[0];
        let ValueType::Tensor {
            shape: output_shape,
            ..
        } = output.dtype()
        else {
            bail!("model '{}' output is not a tensor", config.id);
        };
        if output_shape.len() != 3 {
            bail!(
                "model '{}' output must be rank 3, got {:?}",
                config.id,
                output_shape
            );
        }

        let confidence = config.confidence.unwrap_or(DEFAULT_CONFIDENCE as f64) as f32;
        let iou = config.iou.unwrap_or(DEFAULT_IOU as f64) as f32;
        if !(0.0..=1.0).contains(&confidence) {
            bail!("model '{}' confidence must be within 0..=1", config.id);
        }
        if !(0.0..=1.0).contains(&iou) {
            bail!("model '{}' iou must be within 0..=1", config.id);
        }

        Ok(Self {
            id: config.id,
            labels,
            input_shape,
            confidence,
            iou,
            input_name: input.name().to_string(),
            output_name: output.name().to_string(),
            session: Mutex::new(session),
        })
    }

    /// Runs one frame through the model and returns the raw output tensor.
    pub fn run(&self, input: Vec<f32>, width: u32, height: u32) -> Result<RawOutput, EngineError> {
        let expected = 3usize
            .checked_mul(width as usize)
            .and_then(|value| value.checked_mul(height as usize))
            .ok_or_else(|| EngineError::Failed("input tensor size overflow".into()))?;
        if input.len() != expected {
            return Err(EngineError::Failed(format!(
                "input tensor has {} values, expected {}",
                input.len(),
                expected
            )));
        }
        let tensor =
            Tensor::<f32>::from_array((Shape::new([1, 3, height as i64, width as i64]), input))
                .map_err(|error| EngineError::Failed(format!("creating input tensor: {error}")))?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| EngineError::Failed("session lock poisoned".into()))?;
        let outputs = session
            .run(ort::inputs![self.input_name.as_str() => tensor])
            .map_err(|error| EngineError::Failed(format!("inference failed: {error}")))?;
        let (shape, data) = outputs[self.output_name.as_str()]
            .try_extract_tensor::<f32>()
            .map_err(|error| EngineError::Failed(format!("reading output tensor: {error}")))?;
        Ok(RawOutput {
            dims: shape.iter().map(|dim| *dim as usize).collect(),
            data: data.to_vec(),
        })
    }
}

fn load_labels(path: &str) -> Result<Vec<String>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading labels from {path}"))?;
    Ok(text.lines().map(|line| line.trim().to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_shape_uses_model_dimensions() {
        let shape = ModelInputShape::from_dims(&[1, 3, 640, 640], None).unwrap();
        assert_eq!(
            shape,
            ModelInputShape::Fixed {
                width: 640,
                height: 640
            }
        );
    }

    #[test]
    fn dynamic_shape_uses_configured_size() {
        let shape = ModelInputShape::from_dims(&[1, 3, -1, -1], Some((512, 384))).unwrap();
        assert_eq!(
            shape,
            ModelInputShape::Dynamic {
                width: 512,
                height: 384
            }
        );
    }

    #[test]
    fn fixed_shape_rejects_conflicting_config() {
        assert!(ModelInputShape::from_dims(&[1, 3, 640, 640], Some((512, 512))).is_err());
    }

    #[test]
    fn rejects_non_three_channel_input() {
        assert!(ModelInputShape::from_dims(&[1, 4, 640, 640], None).is_err());
    }

    #[test]
    fn rejects_non_rank_four_input() {
        assert!(ModelInputShape::from_dims(&[1, 3, 640], None).is_err());
    }

    #[test]
    fn fixed_shape_rejects_mismatched_task_size() {
        let shape = ModelInputShape::Fixed {
            width: 640,
            height: 640,
        };
        assert!(shape.resolve(Some([512, 512])).is_err());
        assert_eq!(shape.resolve(Some([640, 640])).unwrap(), (640, 640));
    }

    #[test]
    fn dynamic_shape_uses_task_size_first() {
        let shape = ModelInputShape::Dynamic {
            width: 640,
            height: 640,
        };
        assert_eq!(shape.resolve(Some([512, 384])).unwrap(), (512, 384));
        assert_eq!(shape.resolve(None).unwrap(), (640, 640));
    }

    #[test]
    fn reads_labels_and_keeps_empty_lines() {
        let path = std::env::temp_dir().join("rustcam-vision-labels-test.txt");
        std::fs::write(&path, "person\n\ncar\n").unwrap();
        let labels = load_labels(path.to_str().unwrap()).unwrap();
        assert_eq!(
            labels,
            vec!["person".to_string(), String::new(), "car".to_string()]
        );
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn missing_labels_file_is_an_error() {
        assert!(load_labels("definitely-missing-labels.txt").is_err());
    }

    #[test]
    #[ignore = "requires VISION_TEST_ONNX_MODEL pointing at a YOLOv8/11 ONNX file"]
    fn loads_a_real_yolo_model() {
        let path = std::env::var("VISION_TEST_ONNX_MODEL").unwrap();
        let environment = ort::init().with_name("vision-test").build().unwrap();
        let config = ModelConfig {
            id: "test".into(),
            path,
            labels: None,
            input_size: None,
            confidence: None,
            iou: None,
        };
        let runner = ModelRunner::load(config, &environment).unwrap();
        assert!(runner.input_shape.resolve(None).is_ok());
    }
}
