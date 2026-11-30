use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rustcam_vision_core::IngestPayload;
use serde_json::json;

use crate::domain::vision::VisionAnalysis;
use crate::domain::{Alarm, CreateAlarmRequest};
use crate::error::Result;
use crate::infrastructure::db_repository::DbRepository;
use crate::vision::VisionState;

#[async_trait]
pub trait VisionAlarmSink: Send + Sync {
    async fn save_alarm(&self, request: &CreateAlarmRequest) -> Result<Alarm>;
}

#[async_trait]
impl VisionAlarmSink for DbRepository {
    async fn save_alarm(&self, request: &CreateAlarmRequest) -> Result<Alarm> {
        DbRepository::save_alarm(self, request).await
    }
}

fn parse_ts(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|ts| ts.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

pub async fn handle_ingest(state: &VisionState, payload: IngestPayload) -> Result<i64> {
    let ts = parse_ts(&payload.ts);
    let device_id = state
        .devices
        .get(&payload.target.device_tag)
        .map(|device| device.id)
        .unwrap_or(0);

    let analysis = VisionAnalysis {
        id: 0,
        task_id: payload.task_id.clone(),
        node_id: if payload.node_id.is_empty() {
            "unknown".to_string()
        } else {
            payload.node_id.clone()
        },
        device_tag: payload.target.device_tag.clone(),
        channel_tag: payload.target.channel_tag.clone(),
        kind: payload.kind.as_str().to_string(),
        ts,
        metrics: serde_json::to_value(&payload.metrics).unwrap_or(serde_json::Value::Null),
        detections: serde_json::to_value(&payload.detections).unwrap_or_else(|_| json!([])),
        events: serde_json::to_value(&payload.events).unwrap_or_else(|_| json!([])),
        created_at: Utc::now(),
    };
    let analysis_id = state.store.save_analysis(&analysis).await?;

    for event in &payload.events {
        let request = CreateAlarmRequest {
            device_id,
            device_tag: payload.target.device_tag.clone(),
            channel_tag: Some(payload.target.channel_tag.clone()),
            alarm_id: Some(format!("{}:{}", payload.task_id, event.event_type)),
            alarm_type: event.event_type.clone(),
            alarm_time: ts,
            alarm_method: Some(1),
            alarm_priority: Some(2),
            description: Some(event.message.clone()),
        };
        let alarm = state.alarms.save_alarm(&request).await?;
        if let Some(ws) = &state.ws {
            ws.broadcast(
                "vision",
                json!({
                    "alarm_id": alarm.id,
                    "task_id": payload.task_id,
                    "event": event,
                }),
            );
        }
    }

    Ok(analysis_id)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use dashmap::DashMap;
    use rustcam_vision_core::{IngestEvent, IngestMetrics, IngestPayload, TaskKind, TaskTarget};

    use super::*;
    use crate::vision::config::VisionConfig;
    use crate::vision::store::InMemoryVisionStore;

    #[derive(Default)]
    struct RecordingAlarms {
        saved: Mutex<Vec<CreateAlarmRequest>>,
    }

    #[async_trait]
    impl VisionAlarmSink for RecordingAlarms {
        async fn save_alarm(&self, request: &CreateAlarmRequest) -> Result<Alarm> {
            self.saved.lock().unwrap().push(request.clone());
            Ok(Alarm {
                id: 1,
                device_id: request.device_id,
                device_tag: request.device_tag.clone(),
                channel_tag: request.channel_tag.clone(),
                alarm_id: request.alarm_id.clone(),
                alarm_type: request.alarm_type.clone(),
                alarm_time: request.alarm_time,
                alarm_method: request.alarm_method.unwrap_or(1),
                alarm_priority: request.alarm_priority.unwrap_or(0),
                description: request.description.clone(),
                processed: false,
                created_at: Utc::now(),
            })
        }
    }

    fn state(store: Arc<InMemoryVisionStore>, alarms: Arc<RecordingAlarms>) -> VisionState {
        VisionState {
            store,
            alarms,
            config: Arc::new(VisionConfig::default()),
            devices: Arc::new(DashMap::new()),
            ws: None,
            http_client: reqwest::Client::new(),
        }
    }

    fn payload(events: Vec<IngestEvent>) -> IngestPayload {
        IngestPayload {
            task_id: "t-1".into(),
            node_id: "node-a".into(),
            kind: TaskKind::Live,
            target: TaskTarget {
                device_tag: "dev-1".into(),
                channel_tag: "ch-1".into(),
                ..Default::default()
            },
            ts: "2026-11-28T00:00:00Z".into(),
            metrics: IngestMetrics {
                width: 1280,
                height: 720,
                ..Default::default()
            },
            detections: vec![],
            events,
        }
    }

    #[tokio::test]
    async fn ingest_stores_analysis() {
        let store = Arc::new(InMemoryVisionStore::new());
        let alarms = Arc::new(RecordingAlarms::default());
        let state = state(store.clone(), alarms.clone());
        let id = handle_ingest(&state, payload(vec![])).await.unwrap();
        assert!(id > 0);
        assert_eq!(store.analyses_len(), 1);
        assert!(alarms.saved.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ingest_creates_alarm_per_event() {
        let store = Arc::new(InMemoryVisionStore::new());
        let alarms = Arc::new(RecordingAlarms::default());
        let state = state(store, alarms.clone());
        handle_ingest(
            &state,
            payload(vec![IngestEvent {
                event_type: "vision_person".into(),
                class_name: "person".into(),
                score: 0.9,
                bbox: [1.0, 2.0, 3.0, 4.0],
                message: "person detected".into(),
            }]),
        )
        .await
        .unwrap();
        let saved = alarms.saved.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].alarm_type, "vision_person");
        assert_eq!(saved[0].device_id, 0);
        assert_eq!(saved[0].channel_tag.as_deref(), Some("ch-1"));
    }

    #[tokio::test]
    async fn duplicate_report_is_deduplicated_by_store() {
        let store = Arc::new(InMemoryVisionStore::new());
        let alarms = Arc::new(RecordingAlarms::default());
        let state = state(store.clone(), alarms);
        let first = handle_ingest(&state, payload(vec![])).await.unwrap();
        let second = handle_ingest(&state, payload(vec![])).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(store.analyses_len(), 1);
    }
}
