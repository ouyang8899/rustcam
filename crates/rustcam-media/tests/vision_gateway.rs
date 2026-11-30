use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::routing::{any, get};
use axum::Router;
use chrono::Utc;
use dashmap::DashMap;
use rustcam_media::domain::vision::VisionNode;
use rustcam_media::vision::config::VisionConfig;
use rustcam_media::vision::store::{InMemoryVisionStore, VisionStore};
use rustcam_media::vision::VisionState;
use tower::ServiceExt;

#[derive(Default)]
struct Captured {
    methods: Mutex<Vec<String>>,
    paths: Mutex<Vec<String>>,
    tokens: Mutex<Vec<Option<String>>>,
    bodies: Mutex<Vec<String>>,
}

#[derive(Default)]
struct Snapshot {
    methods: Vec<String>,
    paths: Vec<String>,
    tokens: Vec<Option<String>>,
    bodies: Vec<String>,
}

impl Captured {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            methods: self.methods.lock().unwrap().clone(),
            paths: self.paths.lock().unwrap().clone(),
            tokens: self.tokens.lock().unwrap().clone(),
            bodies: self.bodies.lock().unwrap().clone(),
        }
    }
}

fn vision_state(store: Arc<InMemoryVisionStore>, master: &str) -> VisionState {
    VisionState {
        store,
        alarms: Arc::new(NoopAlarms),
        config: Arc::new(VisionConfig {
            token_master_key: master.into(),
            ..Default::default()
        }),
        devices: Arc::new(DashMap::new()),
        ws: None,
        http_client: reqwest::Client::new(),
    }
}

struct NoopAlarms;
#[async_trait::async_trait]
impl rustcam_media::vision::ingest::VisionAlarmSink for NoopAlarms {
    async fn save_alarm(
        &self,
        _request: &rustcam_media::domain::CreateAlarmRequest,
    ) -> rustcam_media::error::Result<rustcam_media::domain::Alarm> {
        unreachable!()
    }
}

async fn upstream(captured: Arc<Captured>) -> String {
    let app = Router::new()
        .route("/api/v1/health", get(|| async { "healthy" }))
        .route(
            "/api/v1/tasks",
            any({
                let captured = captured.clone();
                move |req: Request| {
                    let captured = captured.clone();
                    async move {
                        captured
                            .methods
                            .lock()
                            .unwrap()
                            .push(req.method().to_string());
                        captured
                            .paths
                            .lock()
                            .unwrap()
                            .push(req.uri().path().to_string());
                        captured.tokens.lock().unwrap().push(
                            req.headers()
                                .get("X-Vision-Token")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string),
                        );
                        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                            .await
                            .unwrap();
                        captured
                            .bodies
                            .lock()
                            .unwrap()
                            .push(String::from_utf8_lossy(&bytes).to_string());
                        StatusCode::ACCEPTED
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn node(base: &str, sealed: &str) -> VisionNode {
    VisionNode {
        node_id: "node-a".into(),
        addr: base.into(),
        base_url: base.into(),
        task_token: String::new(),
        task_token_enc: sealed.into(),
        capacity: 4,
        version: String::new(),
        engines: vec![],
        models: vec![],
        capabilities: vec![],
        state: "online".into(),
        last_heartbeat: Utc::now(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[tokio::test]
async fn gateway_forwards_task_submission_with_decrypted_token() {
    const MASTER: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let sealed = rustcam_media::vision::secret::SecretBox::from_hex(MASTER)
        .unwrap()
        .seal("task-secret")
        .unwrap();
    let captured = Arc::new(Captured::default());
    let base = upstream(captured.clone()).await;

    let store = Arc::new(InMemoryVisionStore::new());
    let _ = store
        .upsert_node(&node(&base, &sealed))
        .await
        .unwrap();
    let state = vision_state(store, MASTER);
    let app = Router::new()
        .route(
            "/api/v1/vision/servers/{node_id}/tasks",
            axum::routing::post(rustcam_media::vision::gateway::create_task_handler),
        )
        .layer(axum::Extension(Some(Arc::new(state))));

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/vision/servers/node-a/tasks")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"task_id":"t-1","kind":"live"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let captured = captured.snapshot();
    assert_eq!(captured.methods[0], "POST");
    assert_eq!(captured.paths[0], "/api/v1/tasks");
    assert_eq!(captured.tokens[0].as_deref(), Some("task-secret"));
    assert!(captured.bodies[0].contains("t-1"));
}

#[tokio::test]
async fn unknown_node_returns_404() {
    let store = Arc::new(InMemoryVisionStore::new());
    let state = vision_state(
        store,
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
    );
    let app = Router::new()
        .route(
            "/api/v1/vision/servers/{node_id}/tasks",
            get(rustcam_media::vision::gateway::list_tasks_handler),
        )
        .layer(axum::Extension(Some(Arc::new(state))));
    let status = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/vision/servers/missing/tasks")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn missing_master_key_returns_503() {
    let captured = Arc::new(Captured::default());
    let base = upstream(captured.clone()).await;
    let store = Arc::new(InMemoryVisionStore::new());
    let _ = store
        .upsert_node(&node(&base, ""))
        .await
        .unwrap();
    let state = vision_state(store, "");
    let app = Router::new()
        .route(
            "/api/v1/vision/servers/{node_id}/tasks",
            get(rustcam_media::vision::gateway::list_tasks_handler),
        )
        .layer(axum::Extension(Some(Arc::new(state))));
    let status = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/vision/servers/node-a/tasks")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(captured.snapshot().methods.is_empty());
}
