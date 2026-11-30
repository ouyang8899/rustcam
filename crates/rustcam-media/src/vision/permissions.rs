use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde_json::json;

use crate::auth::middleware::{AuthState, CurrentUser};

/// Enforces `vision:view` for reads and `vision:manage` for writes.
pub async fn vision_permission_layer(
    State(auth): State<Arc<AuthState>>,
    Extension(user): Extension<CurrentUser>,
    request: Request,
    next: Next,
) -> Response {
    let act = match *request.method() {
        Method::GET | Method::HEAD => "view",
        _ => "manage",
    };
    if user.user.is_super {
        return next.run(request).await;
    }
    for role in &user.user.roles {
        if auth.casbin.enforce(role, "vision", act).await {
            return next.run(request).await;
        }
    }
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": "vision permission denied", "required": act })),
    )
        .into_response()
}
