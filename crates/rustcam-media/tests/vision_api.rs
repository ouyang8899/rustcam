use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use chrono::Utc;
use dashmap::DashMap;
use tower::ServiceExt;

use rustcam_media::domain::{Alarm, CreateAlarmRequest};
use rustcam_media::vision::config::VisionConfig;
use rustcam_media::vision::ingest::VisionAlarmSink;
use rustcam_media::vision::store::InMemoryVisionStore;
use rustcam_media::vision::VisionState;

#[derive(Default)]
struct RecordingAlarms {
    saved: Mutex<Vec<CreateAlarmRequest>>,
}

#[async_trait]
impl VisionAlarmSink for RecordingAlarms {
    async fn save_alarm(
        &self,
        request: &CreateAlarmRequest,
    ) -> rustcam_media::error::Result<Alarm> {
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

fn vision_state(
    token: &str,
    store: Arc<InMemoryVisionStore>,
    alarms: Arc<RecordingAlarms>,
) -> VisionState {
    VisionState {
        store,
        alarms,
        config: Arc::new(VisionConfig {
            enabled: false,
            ingest_token: token.into(),
            node_heartbeat_interval_secs: 10,
            node_heartbeat_timeout_secs: 30,
            max_concurrent_tasks: 4,
            token_master_key: String::new(),
        }),
        devices: Arc::new(DashMap::new()),
        ws: None,
        http_client: reqwest::Client::new(),
    }
}

fn app(state: Option<Arc<VisionState>>) -> Router {
    Router::new()
        .route(
            "/api/v1/vision/ingest",
            post(rustcam_media::vision::api::ingest_handler),
        )
        .route(
            "/api/v1/vision/nodes",
            post(rustcam_media::vision::api::register_node_handler)
                .get(rustcam_media::vision::api::list_nodes_handler),
        )
        .route(
            "/api/v1/vision/nodes/{node_id}/heartbeat",
            post(rustcam_media::vision::api::heartbeat_handler),
        )
        .route(
            "/api/v1/vision/results",
            get(rustcam_media::vision::api::list_results_handler),
        )
        .layer(axum::Extension(state))
}

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: &'static str,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("X-Vision-Token", token);
    }
    let body = if body.is_empty() {
        Body::empty()
    } else {
        builder = builder.header("Content-Type", "application/json");
        Body::from(body)
    };
    let response = app.oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

const INGEST_BODY: &str = r#"{
    "task_id": "t-1",
    "node_id": "node-a",
    "kind": "live",
    "target": {"device_tag": "dev-1", "channel_tag": "ch-1"},
    "ts": "2026-11-28T00:00:00Z",
    "metrics": {"width": 1280, "height": 720, "sharpness": 12.5},
    "detections": [],
    "events": [{"type": "vision_motion", "message": "motion 0.5"}]
}"#;

#[tokio::test]
async fn ingest_requires_token() {
    let store = Arc::new(InMemoryVisionStore::new());
    let alarms = Arc::new(RecordingAlarms::default());
    let app = app(Some(Arc::new(vision_state("secret", store, alarms))));
    let (status, _) = send(app, "POST", "/api/v1/vision/ingest", None, INGEST_BODY).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ingest_rejects_when_token_not_configured() {
    let store = Arc::new(InMemoryVisionStore::new());
    let alarms = Arc::new(RecordingAlarms::default());
    let app = app(Some(Arc::new(vision_state("", store, alarms))));
    let (status, _) = send(app, "POST", "/api/v1/vision/ingest", None, INGEST_BODY).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ingest_persists_analysis_and_alarm() {
    let store = Arc::new(InMemoryVisionStore::new());
    let alarms = Arc::new(RecordingAlarms::default());
    let app = app(Some(Arc::new(vision_state(
        "secret",
        store.clone(),
        alarms.clone(),
    ))));
    let (status, body) = send(
        app,
        "POST",
        "/api/v1/vision/ingest",
        Some("secret"),
        INGEST_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(store.analyses_len(), 1);
    assert_eq!(alarms.saved.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ingest_deduplicates_identical_reports() {
    let store = Arc::new(InMemoryVisionStore::new());
    let alarms = Arc::new(RecordingAlarms::default());
    let state = Arc::new(vision_state("secret", store.clone(), alarms));
    let app = app(Some(state));
    send(
        app.clone(),
        "POST",
        "/api/v1/vision/ingest",
        Some("secret"),
        INGEST_BODY,
    )
    .await;
    send(
        app,
        "POST",
        "/api/v1/vision/ingest",
        Some("secret"),
        INGEST_BODY,
    )
    .await;
    assert_eq!(store.analyses_len(), 1);
}

#[tokio::test]
async fn node_registration_and_heartbeat_are_recorded() {
    let store = Arc::new(InMemoryVisionStore::new());
    let alarms = Arc::new(RecordingAlarms::default());
    let app = app(Some(Arc::new(vision_state(
        "secret",
        store.clone(),
        alarms,
    ))));
    let (status, body) = send(
        app.clone(),
        "POST",
        "/api/v1/vision/nodes",
        Some("secret"),
        r#"{"node_id":"node-a","addr":"http://127.0.0.1:50061","capacity":4,"engines":["noop"],"base_url":"http://127.0.0.1:50061","task_token":"task-secret"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"heartbeat_interval_secs\":10"));

    let (status, _) = send(
        app.clone(),
        "POST",
        "/api/v1/vision/nodes/node-a/heartbeat",
        Some("secret"),
        r#"{"tasks":[{"task_id":"t-1","state":"running"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send(app, "GET", "/api/v1/vision/nodes", None, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"node_id\":\"node-a\""));
    assert!(body.contains("\"state\":\"online\""));
    assert!(body.contains("\"base_url\":\"http://127.0.0.1:50061\""));
    assert!(!body.contains("task_token"));
}

#[tokio::test]
async fn results_are_queryable_by_device() {
    let store = Arc::new(InMemoryVisionStore::new());
    let alarms = Arc::new(RecordingAlarms::default());
    let app = app(Some(Arc::new(vision_state("secret", store, alarms))));
    send(
        app.clone(),
        "POST",
        "/api/v1/vision/ingest",
        Some("secret"),
        INGEST_BODY,
    )
    .await;
    let (status, body) = send(
        app,
        "GET",
        "/api/v1/vision/results?device_tag=dev-1",
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"task_id\":\"t-1\""));
}

#[tokio::test]
async fn disabled_vision_returns_503() {
    let app = app(None);
    let (status, _) = send(
        app,
        "POST",
        "/api/v1/vision/ingest",
        Some("secret"),
        INGEST_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}
