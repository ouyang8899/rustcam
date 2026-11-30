use dashmap::DashMap;
use rustcam_vision_core::IngestEvent;

use crate::config::Thresholds;
use crate::engine::EngineOutput;

pub struct Rules {
    thresholds: Thresholds,
    suppress_secs: u64,
    last_fired: DashMap<String, i64>,
}

impl Rules {
    pub fn new(thresholds: Thresholds, suppress_secs: u64) -> Self {
        Self {
            thresholds,
            suppress_secs,
            last_fired: DashMap::new(),
        }
    }

    pub fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    pub fn evaluate(&self, task_id: &str, out: &EngineOutput, now_ms: i64) -> Vec<IngestEvent> {
        let mut events = Vec::new();
        let m = &out.metrics;

        if m.sharpness < self.thresholds.sharpness_min
            && self.fire(task_id, "vision_quality_blur", now_ms)
        {
            events.push(quality_event(
                "vision_quality_blur",
                format!(
                    "sharpness {:.1} below {:.1}",
                    m.sharpness, self.thresholds.sharpness_min
                ),
            ));
        }
        if m.black_white && self.fire(task_id, "vision_quality_black", now_ms) {
            events.push(quality_event(
                "vision_quality_black",
                "black/white frame".into(),
            ));
        }
        if m.frozen && self.fire(task_id, "vision_quality_frozen", now_ms) {
            events.push(quality_event(
                "vision_quality_frozen",
                "frame frozen".into(),
            ));
        }
        if m.occluded && self.fire(task_id, "vision_quality_occluded", now_ms) {
            events.push(quality_event(
                "vision_quality_occluded",
                "view occluded".into(),
            ));
        }
        if m.scene_changed && self.fire(task_id, "vision_scene_changed", now_ms) {
            events.push(quality_event(
                "vision_scene_changed",
                "scene changed".into(),
            ));
        }
        if m.motion > self.thresholds.motion_alert && self.fire(task_id, "vision_motion", now_ms) {
            events.push(quality_event(
                "vision_motion",
                format!(
                    "motion {:.3} above {:.3}",
                    m.motion, self.thresholds.motion_alert
                ),
            ));
        }

        for detection in &out.detections {
            if detection.score < self.thresholds.detection_confidence {
                continue;
            }
            let event_type = format!("vision_{}", detection.class_name);
            if !self.fire(task_id, &event_type, now_ms) {
                continue;
            }
            events.push(IngestEvent {
                event_type,
                class_name: detection.class_name.clone(),
                score: detection.score,
                bbox: detection.bbox,
                message: format!(
                    "{} detected with score {:.3}",
                    detection.class_name, detection.score
                ),
            });
        }

        events
    }

    fn fire(&self, task_id: &str, event_type: &str, now_ms: i64) -> bool {
        if self.suppress_secs == 0 {
            return true;
        }
        let key = format!("{task_id}:{event_type}");
        let suppress_ms = (self.suppress_secs * 1000) as i64;
        let suppressed = self
            .last_fired
            .get(&key)
            .map(|last| now_ms - *last < suppress_ms)
            .unwrap_or(false);
        if suppressed {
            return false;
        }
        self.last_fired.insert(key, now_ms);
        true
    }
}

fn quality_event(event_type: &str, message: String) -> IngestEvent {
    IngestEvent {
        event_type: event_type.to_string(),
        message,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustcam_vision_core::{IngestDetection, IngestMetrics};

    fn metrics(sharpness: f64) -> IngestMetrics {
        IngestMetrics {
            sharpness,
            ..Default::default()
        }
    }

    fn rules(suppress_secs: u64) -> Rules {
        let thresholds = Thresholds {
            sharpness_min: 20.0,
            motion_alert: 0.08,
            detection_confidence: 0.5,
            ..Default::default()
        };
        Rules::new(thresholds, suppress_secs)
    }

    fn output(metrics: IngestMetrics) -> EngineOutput {
        EngineOutput {
            metrics,
            detections: Vec::new(),
        }
    }

    #[test]
    fn blur_event_fires_once_then_suppressed() {
        let rules = rules(60);
        let out = output(metrics(1.0));
        assert_eq!(rules.evaluate("t-1", &out, 1_000).len(), 1);
        assert!(rules.evaluate("t-1", &out, 2_000).is_empty());
        assert_eq!(rules.evaluate("t-1", &out, 61_000).len(), 1);
    }

    #[test]
    fn sharp_frame_produces_no_blur_event() {
        let rules = rules(60);
        assert!(rules
            .evaluate("t-1", &output(metrics(500.0)), 1_000)
            .is_empty());
    }

    #[test]
    fn zero_suppress_always_fires() {
        let rules = rules(0);
        let out = output(metrics(1.0));
        assert_eq!(rules.evaluate("t-1", &out, 1_000).len(), 1);
        assert_eq!(rules.evaluate("t-1", &out, 1_001).len(), 1);
    }

    #[test]
    fn suppression_is_per_task() {
        let rules = rules(60);
        let out = output(metrics(1.0));
        assert_eq!(rules.evaluate("t-1", &out, 1_000).len(), 1);
        assert_eq!(rules.evaluate("t-2", &out, 1_000).len(), 1);
    }

    #[test]
    fn frozen_and_black_events_are_reported() {
        let rules = rules(60);
        let out = output(IngestMetrics {
            frozen: true,
            black_white: true,
            sharpness: 500.0,
            ..Default::default()
        });
        let events = rules.evaluate("t-1", &out, 1_000);
        let types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
        assert!(types.contains(&"vision_quality_frozen"));
        assert!(types.contains(&"vision_quality_black"));
    }

    #[test]
    fn motion_above_threshold_fires() {
        let rules = rules(60);
        let out = output(IngestMetrics {
            motion: 0.5,
            sharpness: 500.0,
            ..Default::default()
        });
        let events = rules.evaluate("t-1", &out, 1_000);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "vision_motion");
    }

    #[test]
    fn detection_below_confidence_is_ignored() {
        let rules = rules(60);
        let out = EngineOutput {
            metrics: metrics(500.0),
            detections: vec![IngestDetection {
                class_name: "person".into(),
                score: 0.4,
                bbox: [0.0, 0.0, 1.0, 1.0],
                model_id: "person".into(),
            }],
        };
        assert!(rules.evaluate("t-1", &out, 1_000).is_empty());
    }

    #[test]
    fn detection_above_confidence_emits_class_event() {
        let rules = rules(60);
        let out = EngineOutput {
            metrics: metrics(500.0),
            detections: vec![IngestDetection {
                class_name: "person".into(),
                score: 0.9,
                bbox: [1.0, 2.0, 3.0, 4.0],
                model_id: "person".into(),
            }],
        };
        let events = rules.evaluate("t-1", &out, 1_000);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "vision_person");
        assert_eq!(events[0].bbox, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(events[0].score, 0.9);
    }
}
