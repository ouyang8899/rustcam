use crate::auth::AuthState;
use crate::context::ServiceRegistry;
use crate::drone_gateway::client::{DroneApi, DroneClient};
use std::sync::Arc;

#[derive(Clone)]
pub struct FullState {
    pub app: AppState,
    pub auth: AuthState,
}

#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<ServiceRegistry>,
    /// drone-service 客户端；未配置时为 None（drone 接口返回 503）
    pub drone: Option<Arc<dyn DroneApi>>,
    pub vision: Option<Arc<crate::vision::VisionState>>,
}

impl AppState {
    pub fn from_registry(registry: &Arc<ServiceRegistry>) -> Self {
        Self {
            registry: registry.clone(),
            drone: None,
            vision: None,
        }
    }

    pub fn with_drone(mut self, client: Arc<DroneClient>) -> Self {
        self.drone = Some(client);
        self
    }

    pub fn with_vision(mut self, vision: Arc<crate::vision::VisionState>) -> Self {
        self.vision = Some(vision);
        self
    }
}
