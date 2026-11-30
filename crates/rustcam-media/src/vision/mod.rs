pub mod api;
pub mod config;
pub mod gateway;
pub mod ingest;
pub mod permissions;
pub mod secret;
pub mod store;
pub mod store_db;

use std::sync::Arc;

use dashmap::DashMap;

use crate::application::ws_broadcaster::WsBroadcaster;
use crate::domain::device::Device;
use crate::vision::config::VisionConfig;
use crate::vision::ingest::VisionAlarmSink;
use crate::vision::store::VisionStore;

#[derive(Clone)]
pub struct VisionState {
    pub store: Arc<dyn VisionStore>,
    pub alarms: Arc<dyn VisionAlarmSink>,
    pub config: Arc<VisionConfig>,
    pub devices: Arc<DashMap<String, Device>>,
    pub ws: Option<Arc<WsBroadcaster>>,
    /// Reused upstream HTTP client for platform-to-vision-server forwarding.
    pub http_client: reqwest::Client,
}
