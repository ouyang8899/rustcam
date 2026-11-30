#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub class_id: usize,
    pub score: f32,
    pub bbox: [f32; 4],
}

pub fn iou(a: [f32; 4], b: [f32; 4]) -> f32 {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = a[2].min(b[2]);
    let y2 = a[3].min(b[3]);
    let intersection = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let area_a = (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
    let area_b = (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
    let union = area_a + area_b - intersection;
    if union <= 0.0 {
        0.0
    } else {
        intersection / union
    }
}

/// Keeps the highest scoring boxes, suppressing overlaps only within the same
/// class and truncating the result to `max` detections.
pub fn nms_per_class(
    mut candidates: Vec<Candidate>,
    iou_threshold: f32,
    max: usize,
) -> Vec<Candidate> {
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept = Vec::new();
    for candidate in candidates {
        if kept.iter().any(|kept: &Candidate| {
            kept.class_id == candidate.class_id && iou(kept.bbox, candidate.bbox) > iou_threshold
        }) {
            continue;
        }
        kept.push(candidate);
    }
    kept.truncate(max);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(class_id: usize, score: f32, bbox: [f32; 4]) -> Candidate {
        Candidate {
            class_id,
            score,
            bbox,
        }
    }

    #[test]
    fn suppresses_overlapping_same_class_boxes() {
        let kept = nms_per_class(
            vec![
                candidate(0, 0.9, [0.0, 0.0, 10.0, 10.0]),
                candidate(0, 0.8, [1.0, 1.0, 11.0, 11.0]),
            ],
            0.45,
            300,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].score, 0.9);
    }

    #[test]
    fn keeps_overlapping_boxes_from_different_classes() {
        let kept = nms_per_class(
            vec![
                candidate(0, 0.9, [0.0, 0.0, 10.0, 10.0]),
                candidate(1, 0.8, [1.0, 1.0, 11.0, 11.0]),
            ],
            0.45,
            300,
        );
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn truncates_to_max_detections() {
        let kept = nms_per_class(
            vec![
                candidate(0, 0.9, [0.0, 0.0, 1.0, 1.0]),
                candidate(1, 0.8, [2.0, 2.0, 3.0, 3.0]),
            ],
            0.45,
            1,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].score, 0.9);
    }
}
