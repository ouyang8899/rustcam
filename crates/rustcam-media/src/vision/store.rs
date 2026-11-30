use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::Utc;
use rustcam_vision_core::NodeTaskState;

use crate::domain::vision::{AnalysisQuery, VisionAnalysis, VisionNode};
use crate::error::Result;

#[async_trait]
pub trait VisionStore: Send + Sync {
    async fn upsert_node(&self, node: &VisionNode) -> Result<VisionNode>;
    async fn heartbeat(&self, node_id: &str, tasks: &[NodeTaskState]) -> Result<()>;
    async fn list_nodes(&self) -> Result<Vec<VisionNode>>;
    async fn save_analysis(&self, analysis: &VisionAnalysis) -> Result<i64>;
    async fn list_analyses(&self, query: &AnalysisQuery) -> Result<Vec<VisionAnalysis>>;
}

#[derive(Default)]
pub struct InMemoryVisionStore {
    nodes: Mutex<HashMap<String, VisionNode>>,
    analyses: Mutex<Vec<VisionAnalysis>>,
    next_id: Mutex<i64>,
}

impl InMemoryVisionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn analyses_len(&self) -> usize {
        self.analyses.lock().unwrap().len()
    }
}

#[async_trait]
impl VisionStore for InMemoryVisionStore {
    async fn upsert_node(&self, node: &VisionNode) -> Result<VisionNode> {
        let mut nodes = self.nodes.lock().unwrap();
        let created_at = nodes
            .get(&node.node_id)
            .map(|existing| existing.created_at)
            .unwrap_or_else(Utc::now);
        let stored = VisionNode {
            created_at,
            updated_at: Utc::now(),
            ..node.clone()
        };
        nodes.insert(stored.node_id.clone(), stored.clone());
        Ok(stored)
    }

    async fn heartbeat(&self, node_id: &str, _tasks: &[NodeTaskState]) -> Result<()> {
        let mut nodes = self.nodes.lock().unwrap();
        if let Some(node) = nodes.get_mut(node_id) {
            node.last_heartbeat = Utc::now();
            node.state = "online".into();
        }
        Ok(())
    }

    async fn list_nodes(&self) -> Result<Vec<VisionNode>> {
        let mut nodes: Vec<VisionNode> = self.nodes.lock().unwrap().values().cloned().collect();
        nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        Ok(nodes)
    }

    async fn save_analysis(&self, analysis: &VisionAnalysis) -> Result<i64> {
        let mut analyses = self.analyses.lock().unwrap();
        if let Some(existing) = analyses
            .iter()
            .find(|a| a.task_id == analysis.task_id && a.ts == analysis.ts)
        {
            return Ok(existing.id);
        }
        let mut next_id = self.next_id.lock().unwrap();
        *next_id += 1;
        let id = *next_id;
        analyses.push(VisionAnalysis {
            id,
            ..analysis.clone()
        });
        Ok(id)
    }

    async fn list_analyses(&self, query: &AnalysisQuery) -> Result<Vec<VisionAnalysis>> {
        let analyses = self.analyses.lock().unwrap();
        let mut matched: Vec<VisionAnalysis> = analyses
            .iter()
            .filter(|a| {
                query
                    .task_id
                    .as_deref()
                    .map(|v| a.task_id == v)
                    .unwrap_or(true)
                    && query
                        .device_tag
                        .as_deref()
                        .map(|v| a.device_tag == v)
                        .unwrap_or(true)
                    && query
                        .channel_tag
                        .as_deref()
                        .map(|v| a.channel_tag == v)
                        .unwrap_or(true)
                    && query.start.map(|v| a.ts >= v).unwrap_or(true)
                    && query.end.map(|v| a.ts <= v).unwrap_or(true)
            })
            .cloned()
            .collect();
        matched.sort_by_key(|a| std::cmp::Reverse(a.ts));
        Ok(matched
            .into_iter()
            .skip(query.offset.max(0) as usize)
            .take(query.limit.max(0) as usize)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str) -> VisionNode {
        VisionNode {
            node_id: id.into(),
            addr: "http://127.0.0.1:50061".into(),
            base_url: String::new(),
            task_token: String::new(),
            task_token_enc: String::new(),
            capacity: 4,
            version: "0.1.0".into(),
            engines: vec!["noop".into()],
            models: vec![],
            capabilities: vec!["metrics".into()],
            state: "online".into(),
            last_heartbeat: Utc::now(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn stored_node_carries_plaintext_token_but_no_ciphertext() {
        let store = InMemoryVisionStore::new();
        let node = VisionNode {
            node_id: "n1".into(),
            addr: "http://x".into(),
            base_url: "http://x".into(),
            task_token: "task-secret".into(),
            task_token_enc: String::new(),
            capacity: 4,
            version: String::new(),
            engines: vec![],
            models: vec![],
            capabilities: vec![],
            state: "online".into(),
            last_heartbeat: chrono::Utc::now(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let cloned = node.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let saved = rt.block_on(store.upsert_node(&cloned)).unwrap();
        assert_eq!(saved.task_token, "task-secret");
        assert_eq!(saved.task_token_enc, "");
    }

    fn analysis(task_id: &str, ts: chrono::DateTime<Utc>) -> VisionAnalysis {
        VisionAnalysis {
            id: 0,
            task_id: task_id.into(),
            node_id: "node-a".into(),
            device_tag: "dev-1".into(),
            channel_tag: "ch-1".into(),
            kind: "live".into(),
            ts,
            metrics: json!({"width": 1280}),
            detections: json!([]),
            events: json!([]),
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn upsert_keeps_created_at() {
        let store = InMemoryVisionStore::new();
        let first = store.upsert_node(&node("node-a")).await.unwrap();
        let second = store
            .upsert_node(&VisionNode {
                capacity: 8,
                ..node("node-a")
            })
            .await
            .unwrap();
        assert_eq!(first.created_at, second.created_at);
        assert_eq!(second.capacity, 8);
        assert_eq!(store.list_nodes().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn heartbeat_marks_node_online() {
        let store = InMemoryVisionStore::new();
        store
            .upsert_node(&VisionNode {
                state: "offline".into(),
                ..node("node-a")
            })
            .await
            .unwrap();
        store.heartbeat("node-a", &[]).await.unwrap();
        assert_eq!(store.list_nodes().await.unwrap()[0].state, "online");
    }

    #[tokio::test]
    async fn duplicate_analysis_is_deduplicated() {
        let store = InMemoryVisionStore::new();
        let ts = Utc::now();
        let first = store.save_analysis(&analysis("t-1", ts)).await.unwrap();
        let second = store.save_analysis(&analysis("t-1", ts)).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(store.analyses_len(), 1);
    }

    #[tokio::test]
    async fn analyses_are_filtered_and_paginated() {
        let store = InMemoryVisionStore::new();
        let base = Utc::now();
        store.save_analysis(&analysis("t-1", base)).await.unwrap();
        store
            .save_analysis(&analysis("t-2", base + chrono::Duration::seconds(1)))
            .await
            .unwrap();
        store
            .save_analysis(&VisionAnalysis {
                device_tag: "dev-2".into(),
                ..analysis("t-3", base + chrono::Duration::seconds(2))
            })
            .await
            .unwrap();

        let by_task = store
            .list_analyses(&AnalysisQuery {
                task_id: Some("t-2".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(by_task.len(), 1);

        let by_device = store
            .list_analyses(&AnalysisQuery {
                device_tag: Some("dev-2".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(by_device.len(), 1);

        let page = store
            .list_analyses(&AnalysisQuery {
                limit: 2,
                offset: 1,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].task_id, "t-2");
    }
}
