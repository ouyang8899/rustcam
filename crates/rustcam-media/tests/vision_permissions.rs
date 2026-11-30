use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Extension, Router};
use rustcam_media::auth::casbin::CasbinManager;
use rustcam_media::auth::config::{AuthConfig, JwtConfig};
use rustcam_media::auth::middleware::{AuthState, CurrentUser};
use rustcam_media::auth::models::{Permission, Role};
use rustcam_media::auth::repository::{
    InMemoryAuthRepository, PermissionRepository, RoleRepository,
};
use rustcam_media::auth::session_cache::SessionCache;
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
        let p = Permission::new((*name).into(), None);
        PermissionRepository::create(repo.as_ref(), &p)
            .await
            .unwrap();
        ids.push(p.id);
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
    let auth = AuthState {
        jwt_config: JwtConfig::default(),
        auth_config: AuthConfig::default(),
        casbin,
        repo: Arc::new(
            rustcam_media::auth::auth_db::PostgresAuthRepository::with_rb(rbatis::RBatis::new()),
        ),
        session_cache: Arc::new(SessionCache::new(60)),
        revoker: tokio::sync::broadcast::channel(16).0,
    };
    Router::new()
        .route("/vision/read", get(|| async { "ok" }))
        .route("/vision/write", post(|| async { "ok" }))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::new(auth),
            rustcam_media::vision::permissions::vision_permission_layer,
        ))
        .layer(Extension(CurrentUser {
            user: rustcam_media::auth::models::UserInfo {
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
        call(app(casbin.clone(), "Viewer"), Method::GET, "/vision/read").await,
        StatusCode::OK
    );
    assert_eq!(
        call(app(casbin, "Viewer"), Method::POST, "/vision/write").await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn operator_with_manage_can_write() {
    let casbin = casbin_with("Operator", &["vision:view", "vision:manage"]).await;
    assert_eq!(
        call(app(casbin, "Operator"), Method::POST, "/vision/write").await,
        StatusCode::OK
    );
}
