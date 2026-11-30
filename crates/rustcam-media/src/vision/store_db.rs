use std::sync::Arc;

use async_trait::async_trait;
use rustcam_vision_core::NodeTaskState;

use crate::domain::vision::{AnalysisQuery, VisionAnalysis, VisionNode};
use crate::error::Result;
use crate::infrastructure::db_repository::DbRepository;
use crate::vision::config::VisionConfig;
use crate::vision::store::VisionStore;

pub struct DbVisionStore {
    db: Arc<DbRepository>,
    config: Arc<VisionConfig>,
}

impl DbVisionStore {
    pub fn new(db: Arc<DbRepository>, config: Arc<VisionConfig>) -> Self {
        Self { db, config }
    }
}

#[async_trait]
impl VisionStore for DbVisionStore {
    async fn upsert_node(&self, node: &VisionNode) -> Result<VisionNode> {
        let sealed = if self.config.token_master_key.trim().is_empty() {
            String::new()
        } else {
            crate::vision::secret::SecretBox::from_hex(&self.config.token_master_key)
                .map_err(|e| crate::error::AppError::Internal(e.to_string()))?
                .seal(&node.task_token)
                .map_err(|e| crate::error::AppError::Internal(e.to_string()))?
        };
        self.db
            .upsert_vision_node(
                &node.node_id,
                &node.base_url,
                &sealed,
                &node.addr,
                node.capacity,
                &node.version,
                &node.engines,
                &node.models,
                &node.capabilities,
            )
            .await
    }

    async fn heartbeat(&self, node_id: &str, _tasks: &[NodeTaskState]) -> Result<()> {
        self.db.heartbeat_vision_node(node_id).await
    }

    async fn list_nodes(&self) -> Result<Vec<VisionNode>> {
        self.db.list_vision_nodes().await
    }

    async fn save_analysis(&self, analysis: &VisionAnalysis) -> Result<i64> {
        self.db.save_vision_analysis(analysis).await
    }

    async fn list_analyses(&self, query: &AnalysisQuery) -> Result<Vec<VisionAnalysis>> {
        self.db.list_vision_analyses(query).await
    }
}
