use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use axum::{Extension, Router};
use rustcam_media::auth::casbin::CasbinManager;
use rustcam_media::auth::gate::{PermissionGate, RouteRule};
use rustcam_media::auth::middleware::CurrentUser;
use rustcam_media::auth::models::{Permission, Role, UserInfo};
use rustcam_media::auth::repository::{
    InMemoryAuthRepository, PermissionRepository, RoleRepository,
};
use tower::ServiceExt;

fn model_path() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../casbin_model.conf").to_string()
}

async fn casbin_with(role_name: &str, permissions: &[&str]) -> Arc<CasbinManager> {
    let repo = Arc::new(InMemoryAuthRepository::new());
    let role = Role::new(role_name.into(), None);
    RoleRepository::create(repo.as_ref(), &role).await.unwrap();

    let mut ids = Vec::new();
    for name in permissions {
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

fn app(casbin: Arc<CasbinManager>, role: &str, rules: &'static [RouteRule]) -> Router {
    let router = Router::new()
        .route("/api/v1/users", get(|| async { "ok" }).post(|| async { "ok" }))
        .route("/api/v1/tour-schemes", get(|| async { "ok" }))
        .route("/api/v1/system/config/secret", get(|| async { "ok" }))
        .route_layer(axum::middleware::from_fn_with_state(
            PermissionGate::new(casbin, rules),
            rustcam_media::auth::gate::authorize,
        ));

    router.layer(Extension(CurrentUser {
        user: UserInfo {
            id: uuid::Uuid::nil(),
            username: "tester".into(),
            roles: vec![role.into()],
            is_super: false,
        },
        sid: uuid::Uuid::nil(),
    }))
}

async fn call(app: Router, method: Method, uri: &str) -> StatusCode {
    app.oneshot(
        Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

#[tokio::test]
async fn user_read_permission_allows_listing_users() {
    let casbin = casbin_with("Operator", &["user:read"]).await;
    let status = call(
        app(
            casbin,
            "Operator",
            rustcam_media::api::http::permissions::USER_RULES,
        ),
        Method::GET,
        "/api/v1/users",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn user_read_permission_denies_writing_users() {
    let casbin = casbin_with("Operator", &["user:read"]).await;
    let status = call(
        app(
            casbin,
            "Operator",
            rustcam_media::api::http::permissions::USER_RULES,
        ),
        Method::POST,
        "/api/v1/users",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_route_without_a_rule_is_denied() {
    let casbin = casbin_with("Admin", &["tour:view", "tour:manage"]).await;
    let status = call(
        app(
            casbin,
            "Admin",
            rustcam_media::api::http::permissions::TOUR_RULES,
        ),
        Method::GET,
        "/api/v1/system/config/secret",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
