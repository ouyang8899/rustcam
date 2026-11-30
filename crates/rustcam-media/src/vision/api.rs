use std::sync::Arc;

use axum::extract::{Extension, Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rustcam_vision_core::{
    IngestPayload, NodeHeartbeatRequest, NodeHeartbeatResponse, NodeRegisterRequest,
    NodeRegisterResponse,
};
use serde::Deserialize;
use serde_json::json;

use crate::domain::vision::{AnalysisQuery, VisionNode};
use crate::vision::{ingest, VisionState};

#[allow(clippy::result_large_err)]
fn authorize(state: &VisionState, headers: &HeaderMap) -> Result<(), Response> {
    let token = state.config.ingest_token.trim();
    if token.is_empty() {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "vision ingest_token is not configured"})),
        )
            .into_response());
    }
    let presented = headers
        .get("X-Vision-Token")
        .and_then(|value| value.to_str().ok());
    if presented == Some(token) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid token"})),
        )
            .into_response())
    }
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "vision service is not configured"})),
    )
        .into_response()
}

fn internal(error: crate::error::AppError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": error.to_string()})),
    )
        .into_response()
}

pub async fn ingest_handler(
    Extension(vision): Extension<Option<Arc<VisionState>>>,
    headers: HeaderMap,
    Json(payload): Json<IngestPayload>,
) -> Response {
    let Some(vision) = vision else {
        return unavailable();
    };
    if let Err(response) = authorize(&vision, &headers) {
        return response;
    }
    match ingest::handle_ingest(&vision, payload).await {
        Ok(id) => (StatusCode::OK, Json(json!({"analysis_id": id}))).into_response(),
        Err(e) => internal(e),
    }
}

pub async fn register_node_handler(
    Extension(vision): Extension<Option<Arc<VisionState>>>,
    headers: HeaderMap,
    Json(request): Json<NodeRegisterRequest>,
) -> Response {
    let Some(vision) = vision else {
        return unavailable();
    };
    if let Err(response) = authorize(&vision, &headers) {
        return response;
    }
    let now = chrono::Utc::now();
    let node = VisionNode {
        node_id: request.node_id,
        addr: request.addr,
        base_url: request.base_url,
        task_token: request.task_token,
        task_token_enc: String::new(),
        capacity: request.capacity as i32,
        version: request.version,
        engines: request.engines,
        models: request.models,
        capabilities: request.capabilities,
        state: "online".into(),
        last_heartbeat: now,
        created_at: now,
        updated_at: now,
    };
    match vision.store.upsert_node(&node).await {
        Ok(saved) => Json(NodeRegisterResponse {
            node_id: saved.node_id,
            heartbeat_interval_secs: vision.config.node_heartbeat_interval_secs,
            assigned_task_ids: Vec::new(),
        })
        .into_response(),
        Err(e) => internal(e),
    }
}

pub async fn heartbeat_handler(
    Extension(vision): Extension<Option<Arc<VisionState>>>,
    headers: HeaderMap,
    Path(node_id): Path<String>,
    Json(request): Json<NodeHeartbeatRequest>,
) -> Response {
    let Some(vision) = vision else {
        return unavailable();
    };
    if let Err(response) = authorize(&vision, &headers) {
        return response;
    }
    match vision.store.heartbeat(&node_id, &request.tasks).await {
        Ok(()) => Json(NodeHeartbeatResponse {
            assigned_task_ids: Vec::new(),
        })
        .into_response(),
        Err(e) => internal(e),
    }
}

pub async fn list_nodes_handler(
    Extension(vision): Extension<Option<Arc<VisionState>>>,
) -> Response {
    let Some(vision) = vision else {
        return unavailable();
    };
    match vision.store.list_nodes().await {
        Ok(nodes) => {
            let nodes: Vec<serde_json::Value> = nodes
                .into_iter()
                .map(|node| {
                    json!({
                        "node_id": node.node_id,
                        "addr": node.addr,
                        "base_url": node.base_url,
                        "capacity": node.capacity,
                        "version": node.version,
                        "engines": node.engines,
                        "models": node.models,
                        "capabilities": node.capabilities,
                        "state": node.state,
                        "last_heartbeat": node.last_heartbeat,
                    })
                })
                .collect();
            Json(json!({ "nodes": nodes })).into_response()
        }
        Err(e) => internal(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct ResultsQuery {
    pub task_id: Option<String>,
    pub device_tag: Option<String>,
    pub channel_tag: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub async fn list_results_handler(
    Extension(vision): Extension<Option<Arc<VisionState>>>,
    Query(query): Query<ResultsQuery>,
) -> Response {
    let Some(vision) = vision else {
        return unavailable();
    };
    let parsed = AnalysisQuery {
        task_id: query.task_id,
        device_tag: query.device_tag,
        channel_tag: query.channel_tag,
        start: query
            .start
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| t.with_timezone(&chrono::Utc)),
        end: query
            .end
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| t.with_timezone(&chrono::Utc)),
        limit: query.limit.unwrap_or(100).clamp(1, 1000),
        offset: query.offset.unwrap_or(0).max(0),
    };
    match vision.store.list_analyses(&parsed).await {
        Ok(results) => {
            let results: Vec<serde_json::Value> = results
                .into_iter()
                .map(|a| {
                    json!({
                        "id": a.id,
                        "task_id": a.task_id,
                        "node_id": a.node_id,
                        "device_tag": a.device_tag,
                        "channel_tag": a.channel_tag,
                        "kind": a.kind,
                        "ts": a.ts,
                        "metrics": a.metrics,
                        "detections": a.detections,
                        "events": a.events,
                    })
                })
                .collect();
            Json(json!({ "results": results })).into_response()
        }
        Err(e) => internal(e),
    }
}
