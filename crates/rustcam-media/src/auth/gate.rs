//! The single place where API permissions are enforced.
//!
//! Every protected route is described by a [`RouteRule`]. The [`authorize`]
//! middleware resolves the rule for the incoming request and checks it against
//! casbin. A request whose route has no rule is denied.

use std::sync::Arc;

use axum::{
    extract::{MatchedPath, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};

use super::casbin::CasbinManager;
use super::middleware::CurrentUser;
use super::models::UserInfo;
use super::permissions;
use crate::error::AppError;

/// One protected route.
pub struct RouteRule {
    /// Route pattern, identical to axum's `MatchedPath`
    /// (e.g. `/api/v1/drone/drones/{drone_tag}`).
    pub path: &'static str,
    /// Upper-case HTTP method. A HEAD request falls back to the GET rule.
    pub method: &'static str,
    /// Permission names (e.g. `drone:view`). Any one hit grants access.
    pub permissions: &'static [&'static str],
}

/// The casbin manager plus the rules of the routes it guards.
#[derive(Clone)]
pub struct PermissionGate {
    pub casbin: Arc<CasbinManager>,
    pub rules: &'static [RouteRule],
}

impl PermissionGate {
    pub fn new(casbin: Arc<CasbinManager>, rules: &'static [RouteRule]) -> Self {
        Self { casbin, rules }
    }
}

/// Whether the user holds any of the permissions.
///
/// Super admins hold everything. Otherwise one role hitting one permission
/// grants access. Permission names outside the catalog are skipped, so a rule
/// that was never registered fails closed.
pub async fn allowed(casbin: &CasbinManager, user: &UserInfo, permissions: &[&str]) -> bool {
    if user.is_super {
        return true;
    }

    for &name in permissions {
        let Some(point) = permissions::find(name) else {
            tracing::warn!(
                permission = name,
                "permission is not in the catalog, skipping"
            );
            continue;
        };
        for role in &user.roles {
            if casbin.enforce(role, point.object, point.act).await {
                return true;
            }
        }
    }

    false
}

/// Find the rule that governs a request.
///
/// The exact method wins; a HEAD request falls back to the GET rule of the
/// same path.
pub fn find_rule(
    rules: &'static [RouteRule],
    path: &str,
    method: &str,
) -> Option<&'static RouteRule> {
    if let Some(rule) = rules
        .iter()
        .find(|r| r.path == path && r.method == method)
    {
        return Some(rule);
    }
    if method == "HEAD" {
        return rules.iter().find(|r| r.path == path && r.method == "GET");
    }
    None
}

/// Middleware that enforces the rules of a [`PermissionGate`].
pub async fn authorize(State(gate): State<PermissionGate>, req: Request, next: Next) -> Response {
    let Some(user) = req.extensions().get::<CurrentUser>().cloned() else {
        return AppError::Auth("未认证：请求缺少用户身份".to_string()).into_response();
    };

    let path = req
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());
    let method = req.method().as_str().to_string();

    let Some(rule) = find_rule(gate.rules, &path, &method) else {
        return AppError::Forbidden(format!(
            "权限不足：路由 {method} {path} 未登记权限点"
        ))
        .into_response();
    };

    if !allowed(&gate.casbin, &user.user, rule.permissions).await {
        return AppError::Forbidden(format!(
            "权限不足：需要 {}",
            rule.permissions.join(" 或 ")
        ))
        .into_response();
    }

    next.run(req).await
}

/// Attach the permission gate to a router.
///
/// The gate is installed with `route_layer`, so it runs before the request
/// body is parsed.
pub fn guarded<R>(
    casbin: Arc<CasbinManager>,
    rules: &'static [RouteRule],
    router: Router<R>,
) -> Router<R>
where
    R: Clone + Send + Sync + 'static,
{
    router.route_layer(axum::middleware::from_fn_with_state(
        PermissionGate::new(casbin, rules),
        authorize,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::models::{Permission, Role};
    use crate::auth::repository::{
        InMemoryAuthRepository, PermissionRepository, RoleRepository,
    };
    use uuid::Uuid;

    fn model_path() -> String {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../casbin_model.conf").to_string()
    }

    async fn casbin_with(role_name: &str, permission_names: &[&str]) -> Arc<CasbinManager> {
        let repo = Arc::new(InMemoryAuthRepository::new());
        let role = Role::new(role_name.into(), None);
        RoleRepository::create(repo.as_ref(), &role).await.unwrap();

        let mut ids = Vec::new();
        for name in permission_names {
            let permission = Permission::new((*name).into(), None);
            PermissionRepository::create(repo.as_ref(), &permission)
                .await
                .unwrap();
            ids.push(permission.id);
        }
        RoleRepository::set_role_permissions(repo.as_ref(), role.id, &ids)
            .await
            .unwrap();

        Arc::new(
            CasbinManager::new_with_model_path(model_path(), repo)
                .await
                .unwrap(),
        )
    }

    fn user(roles: &[&str], is_super: bool) -> UserInfo {
        UserInfo {
            id: Uuid::nil(),
            username: "tester".into(),
            roles: roles.iter().map(|r| (*r).to_string()).collect(),
            is_super,
        }
    }

    #[tokio::test]
    async fn one_role_hitting_one_permission_grants_access() {
        let casbin = casbin_with("Viewer", &["drone:view"]).await;
        let viewer = user(&["Viewer"], false);

        assert!(allowed(&casbin, &viewer, &["drone:view"]).await);
        assert!(!allowed(&casbin, &viewer, &["drone:manage"]).await);
        assert!(allowed(&casbin, &viewer, &["drone:manage", "drone:view"]).await);
    }

    #[tokio::test]
    async fn a_user_without_the_role_is_denied() {
        let casbin = casbin_with("Viewer", &["drone:view"]).await;
        let other = user(&["Operator"], false);

        assert!(!allowed(&casbin, &other, &["drone:view"]).await);
    }

    #[tokio::test]
    async fn super_admin_holds_every_permission() {
        let casbin = casbin_with("Viewer", &[]).await;
        let admin = user(&["Viewer"], true);

        assert!(allowed(&casbin, &admin, &["drone:control:force_release"]).await);
    }

    #[tokio::test]
    async fn permission_outside_the_catalog_is_skipped() {
        let casbin = casbin_with("Admin", &["device:read"]).await;
        let admin = user(&["Admin"], false);

        assert!(!allowed(&casbin, &admin, &["device:read"]).await);
    }

    #[test]
    fn head_falls_back_to_the_get_rule() {
        const RULES: &[RouteRule] = &[RouteRule {
            path: "/api/v1/vision/nodes",
            method: "GET",
            permissions: &["vision:view"],
        }];

        assert!(find_rule(RULES, "/api/v1/vision/nodes", "GET").is_some());
        assert!(find_rule(RULES, "/api/v1/vision/nodes", "HEAD").is_some());
        assert!(find_rule(RULES, "/api/v1/vision/nodes", "POST").is_none());
        assert!(find_rule(RULES, "/api/v1/vision/other", "GET").is_none());
    }
}
