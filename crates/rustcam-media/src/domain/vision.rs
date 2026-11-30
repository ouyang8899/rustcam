use chrono::{DateTime, Utc};

#[derive(Debug, Clone, serde::Serialize)]
pub struct VisionNode {
    pub node_id: String,
    pub addr: String,
    pub base_url: String,
    #[serde(skip_serializing)]
    pub task_token: String,
    #[serde(skip_serializing)]
    pub task_token_enc: String,
    pub capacity: i32,
    pub version: String,
    pub engines: Vec<String>,
    pub models: Vec<String>,
    pub capabilities: Vec<String>,
    pub state: String,
    pub last_heartbeat: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct VisionAnalysis {
    pub id: i64,
    pub task_id: String,
    pub node_id: String,
    pub device_tag: String,
    pub channel_tag: String,
    pub kind: String,
    pub ts: DateTime<Utc>,
    pub metrics: serde_json::Value,
    pub detections: serde_json::Value,
    pub events: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct AnalysisQuery {
    pub task_id: Option<String>,
    pub device_tag: Option<String>,
    pub channel_tag: Option<String>,
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for AnalysisQuery {
    fn default() -> Self {
        Self {
            task_id: None,
            device_tag: None,
            channel_tag: None,
            start: None,
            end: None,
            limit: 100,
            offset: 0,
        }
    }
}
