use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use axum::{Extension, Router};
use rustcam_media::auth::casbin::CasbinManager;
use rustcam_media::auth::gate::PermissionGate;
use rustcam_media::auth::middleware::CurrentUser;
use rustcam_media::auth::models::{Permission, Role, UserInfo};
use rustcam_media::auth::repository::{
    InMemoryAuthRepository, PermissionRepository, RoleRepository,
};
use rustcam_media::vision::permissions::VISION_RULES;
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

fn app(casbin: Arc<CasbinManager>, role: &str) -> Router {
    let router = Router::new()
        .route("/api/v1/vision/nodes", get(|| async { "ok" }))
        .route(
            "/api/v1/vision/servers/{node_id}/tasks",
            axum::routing::post(|| async { "ok" }),
        )
        .route("/api/v1/vision/unregistered", get(|| async { "ok" }))
        .route_layer(axum::middleware::from_fn_with_state(
            PermissionGate::new(casbin, VISION_RULES),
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
async fn viewer_can_read_but_not_write() {
    let casbin = casbin_with("Viewer", &["vision:view"]).await;
    assert_eq!(
        call(
            app(casbin.clone(), "Viewer"),
            Method::GET,
            "/api/v1/vision/nodes"
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        call(
            app(casbin, "Viewer"),
            Method::POST,
            "/api/v1/vision/servers/node-a/tasks"
        )
        .await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn operator_with_manage_can_write() {
    let casbin = casbin_with("Operator", &["vision:view", "vision:manage"]).await;
    assert_eq!(
        call(
            app(casbin, "Operator"),
            Method::POST,
            "/api/v1/vision/servers/node-a/tasks"
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_route_without_a_rule_is_denied() {
    let casbin = casbin_with("Admin", &["vision:view", "vision:manage"]).await;
    assert_eq!(
        call(
            app(casbin, "Admin"),
            Method::GET,
            "/api/v1/vision/unregistered"
        )
        .await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn head_uses_the_get_rule() {
    let casbin = casbin_with("Viewer", &["vision:view"]).await;
    assert_eq!(
        call(
            app(casbin, "Viewer"),
            Method::HEAD,
            "/api/v1/vision/nodes"
        )
        .await,
        StatusCode::OK
    );
}
