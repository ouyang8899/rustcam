use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde_json::{json, Value};

use crate::vision::secret::SecretBox;
use crate::vision::VisionState;

type VisionExtension = Extension<Option<std::sync::Arc<VisionState>>>;

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

struct Target {
    base_url: String,
    token: String,
}

#[allow(clippy::result_large_err)]
async fn resolve_target(vision: &VisionState, node_id: &str) -> Result<Target, Response> {
    let nodes = vision
        .store
        .list_nodes()
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    let node = nodes
        .into_iter()
        .find(|n| n.node_id == node_id)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "vision server is not registered"))?;
    if node.base_url.trim().is_empty() {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "vision server base_url is empty",
        ));
    }
    let token = if vision.config.token_master_key.trim().is_empty() {
        String::new()
    } else {
        SecretBox::from_hex(&vision.config.token_master_key)
            .and_then(|sb| sb.open(&node.task_token_enc))
            .unwrap_or_default()
    };
    if token.is_empty() {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "vision server task token is unavailable",
        ));
    }
    Ok(Target {
        base_url: node.base_url.trim_end_matches('/').to_string(),
        token,
    })
}

async fn forward(
    vision: &VisionState,
    node_id: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Response {
    let target = match resolve_target(vision, node_id).await {
        Ok(target) => target,
        Err(response) => return response,
    };
    let mut request = vision
        .http_client
        .request(method, format!("{}{path}", target.base_url))
        .header("X-Vision-Token", &target.token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status();
            let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
            match response.bytes().await {
                Ok(bytes) => {
                    let mut out = (status, bytes).into_response();
                    if let Some(ct) = content_type {
                        out.headers_mut().insert(header::CONTENT_TYPE, ct);
                    }
                    out
                }
                Err(e) => error(
                    StatusCode::BAD_GATEWAY,
                    &format!("upstream body error: {e}"),
                ),
            }
        }
        Err(e) => error(
            StatusCode::BAD_GATEWAY,
            &format!("vision server unreachable: {e}"),
        ),
    }
}

#[allow(clippy::result_large_err)]
fn vision(
    state: &Option<std::sync::Arc<VisionState>>,
) -> Result<&std::sync::Arc<VisionState>, Response> {
    state.as_ref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "vision subsystem is not configured",
        )
    })
}

pub async fn health_handler(
    Path(node_id): Path<String>,
    Extension(state): VisionExtension,
) -> Response {
    let vision = match vision(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    forward(vision, &node_id, reqwest::Method::GET, "/api/v1/health", None).await
}

pub async fn list_tasks_handler(
    Path(node_id): Path<String>,
    Extension(state): VisionExtension,
) -> Response {
    let vision = match vision(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    forward(vision, &node_id, reqwest::Method::GET, "/api/v1/tasks", None).await
}

pub async fn create_task_handler(
    Path(node_id): Path<String>,
    Extension(state): VisionExtension,
    Json(body): Json<Value>,
) -> Response {
    let vision = match vision(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    forward(
        vision,
        &node_id,
        reqwest::Method::POST,
        "/api/v1/tasks",
        Some(body),
    )
    .await
}

pub async fn delete_task_handler(
    Path((node_id, task_id)): Path<(String, String)>,
    Extension(state): VisionExtension,
) -> Response {
    let vision = match vision(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    forward(
        vision,
        &node_id,
        reqwest::Method::DELETE,
        &format!("/api/v1/tasks/{task_id}"),
        None,
    )
    .await
}
