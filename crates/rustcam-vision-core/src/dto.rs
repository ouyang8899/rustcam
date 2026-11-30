use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Live,
    File,
}

impl TaskKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskKind::Live => "live",
            TaskKind::File => "file",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTarget {
    pub device_tag: String,
    pub channel_tag: String,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub stream_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TaskSource {
    Live {
        rtsp_url: String,
    },
    File {
        file_url: String,
        #[serde(default)]
        start_time: Option<String>,
        #[serde(default)]
        end_time: Option<String>,
    },
}

impl TaskSource {
    pub fn url(&self) -> &str {
        match self {
            TaskSource::Live { rtsp_url } => rtsp_url,
            TaskSource::File { file_url, .. } => file_url,
        }
    }

    pub fn kind(&self) -> TaskKind {
        match self {
            TaskSource::Live { .. } => TaskKind::Live,
            TaskSource::File { .. } => TaskKind::File,
        }
    }
}

fn default_fps() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sampling {
    #[serde(default = "default_fps")]
    pub fps: f64,
}

impl Default for Sampling {
    fn default() -> Self {
        Self { fps: default_fps() }
    }
}

fn default_engine() -> String {
    "ort".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskPayload {
    pub task_id: String,
    pub kind: TaskKind,
    pub target: TaskTarget,
    pub source: TaskSource,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub input_size: Option<[u32; 2]>,
    #[serde(default)]
    pub sampling: Sampling,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IngestMetrics {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub bitrate_kbps: i64,
    pub brightness: f64,
    pub contrast: f64,
    pub sharpness: f64,
    pub black_white: bool,
    pub frozen: bool,
    pub occluded: bool,
    pub motion: f64,
    pub scene_changed: bool,
    pub rotation_deg: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IngestDetection {
    #[serde(rename = "class")]
    pub class_name: String,
    pub score: f64,
    pub bbox: [f64; 4],
    #[serde(default)]
    pub model_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IngestEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(rename = "class")]
    #[serde(default)]
    pub class_name: String,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub bbox: [f64; 4],
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestPayload {
    pub task_id: String,
    #[serde(default)]
    pub node_id: String,
    pub kind: TaskKind,
    pub target: TaskTarget,
    pub ts: String,
    #[serde(default)]
    pub metrics: IngestMetrics,
    #[serde(default)]
    pub detections: Vec<IngestDetection>,
    #[serde(default)]
    pub events: Vec<IngestEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRegisterRequest {
    pub node_id: String,
    pub addr: String,
    pub capacity: u32,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub engines: Vec<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub task_token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeRegisterResponse {
    pub node_id: String,
    pub heartbeat_interval_secs: u64,
    #[serde(default)]
    pub assigned_task_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeTaskState {
    pub task_id: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeHeartbeatRequest {
    #[serde(default)]
    pub tasks: Vec<NodeTaskState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeHeartbeatResponse {
    #[serde(default)]
    pub assigned_task_ids: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task() -> TaskPayload {
        TaskPayload {
            task_id: "t-1".into(),
            kind: TaskKind::Live,
            target: TaskTarget {
                device_tag: "dev-1".into(),
                channel_tag: "ch-1".into(),
                app: "live".into(),
                stream_key: "dev-1_ch-1".into(),
            },
            source: TaskSource::Live {
                rtsp_url: "rtsp://127.0.0.1:554/live/dev-1_ch-1".into(),
            },
            engine: "opencv_onnx".into(),
            models: vec!["person".into()],
            input_size: None,
            sampling: Sampling { fps: 2.0 },
            priority: 5,
        }
    }

    #[test]
    fn task_payload_round_trips() {
        let task = sample_task();
        let json = serde_json::to_string(&task).unwrap();
        let back: TaskPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(task, back);
    }

    #[test]
    fn task_payload_accepts_minimal_json() {
        let json = r#"{
            "task_id": "t-2",
            "kind": "file",
            "target": {"device_tag": "d", "channel_tag": "c"},
            "source": {"type": "file", "file_url": "http://x/a.mp4"}
        }"#;
        let task: TaskPayload = serde_json::from_str(json).unwrap();
        assert_eq!(task.engine, "ort");
        assert_eq!(task.sampling.fps, 1.0);
        assert!(task.models.is_empty());
    }

    #[test]
    fn task_payload_accepts_missing_input_size() {
        let json = r#"{
            "task_id": "t-3",
            "kind": "live",
            "target": {"device_tag": "d", "channel_tag": "c"},
            "source": {"type": "live", "rtsp_url": "rtsp://x/y"}
        }"#;
        let task: TaskPayload = serde_json::from_str(json).unwrap();
        assert_eq!(task.input_size, None);
    }

    #[test]
    fn task_payload_round_trips_input_size() {
        let mut task = sample_task();
        task.input_size = Some([512, 384]);
        let json = serde_json::to_string(&task).unwrap();
        let back: TaskPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(back.input_size, Some([512, 384]));
    }

    #[test]
    fn ingest_payload_round_trips() {
        let payload = IngestPayload {
            task_id: "t-1".into(),
            node_id: "node-a".into(),
            kind: TaskKind::Live,
            target: TaskTarget::default(),
            ts: "2026-11-28T00:00:00Z".into(),
            metrics: IngestMetrics {
                width: 1280,
                height: 720,
                sharpness: 123.0,
                ..Default::default()
            },
            detections: vec![IngestDetection {
                class_name: "person".into(),
                score: 0.9,
                bbox: [1.0, 2.0, 3.0, 4.0],
                model_id: "person".into(),
            }],
            events: vec![IngestEvent {
                event_type: "vision_person".into(),
                class_name: "person".into(),
                score: 0.9,
                bbox: [1.0, 2.0, 3.0, 4.0],
                message: "person detected".into(),
            }],
        };
        let json = serde_json::to_string(&payload).unwrap();
        let back: IngestPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(payload, back);
    }

    #[test]
    fn event_type_serializes_as_type_key() {
        let event = IngestEvent {
            event_type: "vision_motion".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("\"type\":\"vision_motion\""));
    }

    #[test]
    fn class_name_is_wired_as_class_key() {
        let detection = IngestDetection {
            class_name: "person".into(),
            score: 0.87,
            bbox: [1.0, 2.0, 3.0, 4.0],
            model_id: "person".into(),
        };
        let json = serde_json::to_string(&detection).unwrap();
        assert!(json.contains("\"class\":\"person\""));
        assert!(!json.contains("class_name"));
        let back: IngestDetection = serde_json::from_str(&json).unwrap();
        assert_eq!(back.class_name, "person");

        let event = IngestEvent {
            event_type: "vision_person".into(),
            class_name: "person".into(),
            score: 0.87,
            bbox: [1.0, 2.0, 3.0, 4.0],
            message: "person detected".into(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("\"class\":\"person\""));
        assert!(!json.contains("class_name"));
        let back: IngestEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back.class_name, "person");
    }

    #[test]
    fn node_register_request_defaults_new_identity_fields() {
        let req: NodeRegisterRequest = serde_json::from_str(
            r#"{"node_id":"n1","addr":"http://127.0.0.1:50061","capacity":4}"#,
        )
        .unwrap();
        assert_eq!(req.base_url, "");
        assert_eq!(req.task_token, "");
    }

    #[test]
    fn node_register_request_round_trips_identity_fields() {
        let req = NodeRegisterRequest {
            node_id: "n1".into(),
            addr: "http://127.0.0.1:50061".into(),
            capacity: 4,
            version: "0.1.0".into(),
            engines: vec!["noop".into()],
            models: vec![],
            capabilities: vec!["metrics".into()],
            base_url: "http://10.0.0.5:50061".into(),
            task_token: "task-secret".into(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: NodeRegisterRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(req, back);
        assert!(json.contains("\"task_token\":\"task-secret\""));
    }
}
