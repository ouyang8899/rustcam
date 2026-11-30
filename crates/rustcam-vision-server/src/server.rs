use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use rustcam_vision_core::TaskPayload;
use serde_json::json;

use crate::manager::{TaskManager, TaskManagerError};

#[derive(Clone)]
pub struct AppState {
    pub manager: Arc<TaskManager>,
    pub node_id: String,
    pub token: String,
    pub task_token: String,
    pub started_at: Instant,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/tasks", get(list_tasks).post(create_task))
        .route("/api/v1/tasks/{task_id}", delete(delete_task))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            token_guard,
        ))
        .with_state(state)
}

async fn token_guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if state.token.is_empty() {
        return next.run(request).await;
    }
    let presented = request
        .headers()
        .get("X-Vision-Token")
        .and_then(|value| value.to_str().ok());
    let accepted = presented == Some(state.token.as_str())
        || (!state.task_token.is_empty() && presented == Some(state.task_token.as_str()));
    if accepted {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid token"})),
        )
            .into_response()
    }
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let statuses = state.manager.statuses();
    Json(json!({
        "status": "ok",
        "node_id": state.node_id,
        "version": env!("CARGO_PKG_VERSION"),
        "capacity": state.manager.capacity(),
        "active_tasks": state.manager.active_count(),
        "tasks": statuses.len(),
        "uptime_secs": state.started_at.elapsed().as_secs(),
    }))
}

async fn list_tasks(State(state): State<AppState>) -> impl IntoResponse {
    let tasks: Vec<serde_json::Value> = state
        .manager
        .statuses()
        .into_iter()
        .map(|status| {
            json!({
                "task_id": status.task_id,
                "kind": status.kind.as_str(),
                "device_tag": status.device_tag,
                "channel_tag": status.channel_tag,
                "state": status.state.as_str(),
                "started_at_ms": status.started_at_ms,
                "last_error": status.last_error,
            })
        })
        .collect();
    Json(json!({ "tasks": tasks }))
}

async fn create_task(State(state): State<AppState>, Json(task): Json<TaskPayload>) -> Response {
    match state.manager.submit(task) {
        Ok(()) => (StatusCode::ACCEPTED, Json(json!({"accepted": true}))).into_response(),
        Err(TaskManagerError::Invalid(e)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
        Err(TaskManagerError::CapacityExceeded(capacity)) => (
            StatusCode::CONFLICT,
            Json(json!({"error": format!("capacity {capacity} reached")})),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

async fn delete_task(State(state): State<AppState>, Path(task_id): Path<String>) -> Response {
    if state.manager.remove(&task_id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "task not found"})),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use crate::manager::TaskManager;

    fn state(capacity: usize, token: &str) -> AppState {
        AppState {
            manager: Arc::new(TaskManager::new(crate::testing::runtime(
                1_000_000, capacity,
            ))),
            node_id: "node-a".into(),
            token: token.into(),
            task_token: token.into(),
            started_at: Instant::now(),
        }
    }

    fn task_json(task_id: &str) -> String {
        format!(
            r#"{{"task_id":"{task_id}","kind":"live",
                "target":{{"device_tag":"d","channel_tag":"c"}},
                "source":{{"type":"live","rtsp_url":"rtsp://127.0.0.1:554/a"}},
                "engine":"fake","sampling":{{"fps":1.0}}}}"#
        )
    }

    async fn call(
        app: Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<String>,
    ) -> (StatusCode, String) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            builder = builder.header("X-Vision-Token", token);
        }
        let body = match body {
            Some(body) => {
                builder = builder.header("Content-Type", "application/json");
                Body::from(body)
            }
            None => Body::empty(),
        };
        let response = app.oneshot(builder.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).to_string())
    }

    #[tokio::test]
    async fn health_requires_token_when_configured() {
        let app = router(state(4, "secret"));
        let (status, _) = call(app, "GET", "/api/v1/health", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn health_reports_node_and_capacity() {
        let app = router(state(4, "secret"));
        let (status, body) = call(app, "GET", "/api/v1/health", Some("secret"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"node_id\":\"node-a\""));
        assert!(body.contains("\"capacity\":4"));
    }

    #[tokio::test]
    async fn token_is_checked_before_body_parsing() {
        let app = router(state(4, "secret"));
        let (status, _) = call(
            app,
            "POST",
            "/api/v1/tasks",
            Some("wrong"),
            Some("not-json".to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn create_and_list_task() {
        let app = router(state(4, ""));
        let (status, _) = call(
            app.clone(),
            "POST",
            "/api/v1/tasks",
            None,
            Some(task_json("t-1")),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);

        let (status, body) = call(app, "GET", "/api/v1/tasks", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"task_id\":\"t-1\""));
        assert!(body.contains("\"state\":\"running\""));
    }

    #[tokio::test]
    async fn invalid_task_returns_bad_request() {
        let app = router(state(4, ""));
        let (status, _) = call(
            app,
            "POST",
            "/api/v1/tasks",
            None,
            Some(r#"{"task_id":"","kind":"live","target":{"device_tag":"d","channel_tag":"c"},"source":{"type":"live","rtsp_url":"rtsp://x/y"}}"#.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn capacity_conflict_returns_409() {
        let app = router(state(1, ""));
        let (first, _) = call(
            app.clone(),
            "POST",
            "/api/v1/tasks",
            None,
            Some(task_json("t-1")),
        )
        .await;
        assert_eq!(first, StatusCode::ACCEPTED);
        let (second, _) = call(app, "POST", "/api/v1/tasks", None, Some(task_json("t-2"))).await;
        assert_eq!(second, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn delete_reports_not_found() {
        let app = router(state(4, ""));
        let (status, _) = call(app, "DELETE", "/api/v1/tasks/missing", None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn delete_existing_task_returns_204() {
        let app = router(state(4, ""));
        call(
            app.clone(),
            "POST",
            "/api/v1/tasks",
            None,
            Some(task_json("t-1")),
        )
        .await;
        let (status, _) = call(app.clone(), "DELETE", "/api/v1/tasks/t1", None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(app, "DELETE", "/api/v1/tasks/t-1", None, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn task_token_is_accepted_by_guard() {
        let mut s = state(2, "ingest-secret");
        s.task_token = "task-secret".into();
        let app = router(s);
        let (status, _) = call(app, "GET", "/api/v1/tasks", Some("task-secret"), None).await;
        assert_eq!(status, StatusCode::OK);
        let app = router(state(2, "ingest-secret"));
        let (status, _) = call(app, "GET", "/api/v1/tasks", Some("task-secret"), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}
