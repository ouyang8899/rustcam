use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::auth::casbin::CasbinManager;
use crate::auth::middleware::CurrentUser;
use crate::auth::models::UserInfo;
use crate::drone_gateway::permissions;
use crate::error::AppError;

/// User extractor for the drone gateway.
///
/// A request without `CurrentUser` is rejected with 401; there is no fallback
/// to a default account.
pub struct DroneUser(pub UserInfo);

impl<S: Send + Sync> FromRequestParts<S> for DroneUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<CurrentUser>()
            .map(|u| DroneUser(u.user.clone()))
            .ok_or_else(|| AppError::Auth("未认证：请求缺少用户身份".to_string()))
    }
}

/// Compute the message types the user may subscribe to on the WebSocket.
///
/// `drone:view` covers alerts, control and command receipts, `drone:telemetry:read`
/// covers telemetry.
pub async fn ws_scope(casbin: &CasbinManager, user: &UserInfo) -> Vec<&'static str> {
    let mut scope = Vec::new();
    if crate::auth::gate::allowed(casbin, user, &[permissions::VIEW]).await {
        scope.extend(["alert", "control", "command"]);
    }
    if crate::auth::gate::allowed(casbin, user, &[permissions::TELEMETRY_READ]).await {
        scope.push("telemetry");
    }
    scope
}
