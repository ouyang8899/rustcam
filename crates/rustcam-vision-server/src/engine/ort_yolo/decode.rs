use rustcam_vision_core::IngestDetection;

use super::nms::{nms_per_class, Candidate};
use super::preprocess::Letterbox;

#[derive(Debug, Clone, PartialEq)]
pub struct RawOutput {
    pub dims: Vec<usize>,
    pub data: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("unsupported YOLO output shape: {0:?}")]
    UnsupportedShape(Vec<usize>),
    #[error("output data length {actual} does not match shape {shape:?}")]
    DataLength { actual: usize, shape: Vec<usize> },
}

/// Decodes a YOLOv8/11 output tensor into detections with normalized
/// original-image coordinates.
#[allow(clippy::too_many_arguments)]
pub fn decode_yolo(
    raw: &RawOutput,
    labels: Option<&[String]>,
    model_id: &str,
    confidence: f32,
    iou: f32,
    transform: &Letterbox,
    src_width: u32,
    src_height: u32,
    max_detections: usize,
) -> Result<Vec<IngestDetection>, DecodeError> {
    if raw.dims.len() != 3 || raw.dims[0] != 1 {
        return Err(DecodeError::UnsupportedShape(raw.dims.clone()));
    }
    if raw.dims[1] == raw.dims[2] {
        return Err(DecodeError::UnsupportedShape(raw.dims.clone()));
    }
    let channel_first = raw.dims[1] < raw.dims[2];
    let (channels, count) = if channel_first {
        (raw.dims[1], raw.dims[2])
    } else {
        (raw.dims[2], raw.dims[1])
    };
    if channels < 5 {
        return Err(DecodeError::UnsupportedShape(raw.dims.clone()));
    }
    let expected = raw.dims.iter().product::<usize>();
    if raw.data.len() != expected {
        return Err(DecodeError::DataLength {
            actual: raw.data.len(),
            shape: raw.dims.clone(),
        });
    }
    let classes = channels - 4;
    let value = |channel: usize, index: usize| {
        if channel_first {
            raw.data[channel * count + index]
        } else {
            raw.data[index * channels + channel]
        }
    };
    let mut candidates = Vec::new();
    for index in 0..count {
        let mut best_class = 0;
        let mut best_score = f32::NEG_INFINITY;
        for class in 0..classes {
            let score = value(4 + class, index);
            if score > best_score {
                best_score = score;
                best_class = class;
            }
        }
        if !best_score.is_finite() || best_score < confidence {
            continue;
        }
        let cx = value(0, index);
        let cy = value(1, index);
        let width = value(2, index);
        let height = value(3, index);
        let bbox = [
            cx - width / 2.0,
            cy - height / 2.0,
            cx + width / 2.0,
            cy + height / 2.0,
        ];
        if !bbox.iter().all(|value| value.is_finite()) {
            continue;
        }
        candidates.push(Candidate {
            class_id: best_class,
            score: best_score,
            bbox,
        });
    }

    let src_width = src_width.max(1) as f32;
    let src_height = src_height.max(1) as f32;
    let kept = nms_per_class(candidates, iou, max_detections);
    Ok(kept
        .into_iter()
        .map(|candidate| {
            let x1 = ((candidate.bbox[0] - transform.pad_x as f32) / transform.scale / src_width)
                .clamp(0.0, 1.0);
            let y1 = ((candidate.bbox[1] - transform.pad_y as f32) / transform.scale / src_height)
                .clamp(0.0, 1.0);
            let x2 = ((candidate.bbox[2] - transform.pad_x as f32) / transform.scale / src_width)
                .clamp(0.0, 1.0);
            let y2 = ((candidate.bbox[3] - transform.pad_y as f32) / transform.scale / src_height)
                .clamp(0.0, 1.0);
            let class_name = labels
                .and_then(|labels| labels.get(candidate.class_id))
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("class_{}", candidate.class_id));
            IngestDetection {
                class_name,
                score: candidate.score as f64,
                bbox: [x1 as f64, y1 as f64, x2 as f64, y2 as f64],
                model_id: model_id.to_string(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ort_yolo::preprocess::Letterbox;

    fn channel_first_output() -> RawOutput {
        let count = 8;
        let channels = 6;
        let mut data = vec![0.0f32; channels * count];
        let mut set = |channel: usize, index: usize, value: f32| {
            data[channel * count + index] = value;
        };
        set(0, 0, 10.0);
        set(1, 0, 10.0);
        set(2, 0, 4.0);
        set(3, 0, 4.0);
        set(4, 0, 0.9);
        set(5, 0, 0.1);

        set(0, 1, 11.0);
        set(1, 1, 10.0);
        set(2, 1, 4.0);
        set(3, 1, 4.0);
        set(4, 1, 0.8);
        set(5, 1, 0.1);

        set(0, 2, 5.0);
        set(1, 2, 5.0);
        set(2, 2, 2.0);
        set(3, 2, 2.0);
        set(4, 2, 0.1);
        set(5, 2, 0.7);

        RawOutput {
            dims: vec![1, channels, count],
            data,
        }
    }

    fn channel_last_output() -> RawOutput {
        let first = channel_first_output();
        let count = 8;
        let channels = 6;
        let mut data = vec![0.0f32; first.data.len()];
        for channel in 0..channels {
            for index in 0..count {
                data[index * channels + channel] = first.data[channel * count + index];
            }
        }
        RawOutput {
            dims: vec![1, count, channels],
            data,
        }
    }

    fn transform() -> Letterbox {
        Letterbox {
            scale: 1.0,
            pad_x: 0,
            pad_y: 0,
        }
    }

    fn assert_bbox_close(actual: [f64; 4], expected: [f64; 4]) {
        for (actual, expected) in actual.iter().zip(expected.iter()) {
            assert!(
                (actual - expected).abs() < 1e-5,
                "expected bbox {expected:?}, got {actual:?}"
            );
        }
    }

    #[test]
    fn decodes_channel_first_output_and_suppresses_nms() {
        let labels = vec!["person".to_string(), "car".to_string()];
        let detections = decode_yolo(
            &channel_first_output(),
            Some(&labels),
            "yolo",
            0.25,
            0.45,
            &transform(),
            20,
            20,
            300,
        )
        .unwrap();
        assert_eq!(detections.len(), 2);
        assert_eq!(detections[0].class_name, "person");
        assert!((detections[0].score - 0.9).abs() < 1e-6);
        assert_bbox_close(detections[0].bbox, [0.4, 0.4, 0.6, 0.6]);
        assert_eq!(detections[1].class_name, "car");
        assert_bbox_close(detections[1].bbox, [0.2, 0.2, 0.3, 0.3]);
    }

    #[test]
    fn decodes_channel_last_output() {
        let labels = vec!["person".to_string(), "car".to_string()];
        let detections = decode_yolo(
            &channel_last_output(),
            Some(&labels),
            "yolo",
            0.25,
            0.45,
            &transform(),
            20,
            20,
            300,
        )
        .unwrap();
        assert_eq!(detections.len(), 2);
        assert_eq!(detections[0].class_name, "person");
        assert_eq!(detections[1].class_name, "car");
    }

    #[test]
    fn falls_back_to_class_index_names() {
        let detections = decode_yolo(
            &channel_first_output(),
            None,
            "yolo",
            0.25,
            0.45,
            &transform(),
            20,
            20,
            300,
        )
        .unwrap();
        assert_eq!(detections[0].class_name, "class_0");
        assert_eq!(detections[1].class_name, "class_1");
    }

    #[test]
    fn filters_low_confidence_candidates() {
        let detections = decode_yolo(
            &channel_first_output(),
            None,
            "yolo",
            0.95,
            0.45,
            &transform(),
            20,
            20,
            300,
        )
        .unwrap();
        assert!(detections.is_empty());
    }

    #[test]
    fn rejects_unsupported_output_shape() {
        let raw = RawOutput {
            dims: vec![1, 6],
            data: vec![0.0; 6],
        };
        assert!(decode_yolo(&raw, None, "yolo", 0.25, 0.45, &transform(), 20, 20, 300).is_err());
    }
}
