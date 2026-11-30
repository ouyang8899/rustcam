use std::sync::Arc;
use std::time::Duration;

use rustcam_vision_core::{
    NodeHeartbeatRequest, NodeHeartbeatResponse, NodeRegisterRequest, NodeRegisterResponse,
    NodeTaskState,
};

use crate::config::VisionConfig;
use crate::manager::TaskManager;

pub struct NodeClient {
    client: reqwest::Client,
    config: Arc<VisionConfig>,
    node_id: String,
    base_url: String,
    task_token: String,
    advertise_addr: String,
    manager: Arc<TaskManager>,
    engines: Vec<String>,
    models: Vec<String>,
    capabilities: Vec<String>,
}

impl NodeClient {
    pub fn new(
        config: Arc<VisionConfig>,
        node_id: String,
        manager: Arc<TaskManager>,
        engines: Vec<String>,
        models: Vec<String>,
        capabilities: Vec<String>,
    ) -> Self {
        let advertise_addr = config.resolve_advertise_addr();
        let base_url = config.resolve_base_url();
        let task_token = config.resolve_task_token();
        Self {
            client: reqwest::Client::new(),
            config,
            node_id,
            base_url,
            task_token,
            advertise_addr,
            manager,
            engines,
            models,
            capabilities,
        }
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.config.token.is_empty() {
            request
        } else {
            request.header("X-Vision-Token", &self.config.token)
        }
    }

    pub async fn register(&self) -> anyhow::Result<NodeRegisterResponse> {
        let body = NodeRegisterRequest {
            node_id: self.node_id.clone(),
            addr: self.advertise_addr.clone(),
            capacity: self.manager.capacity() as u32,
            version: env!("CARGO_PKG_VERSION").to_string(),
            engines: self.engines.clone(),
            models: self.models.clone(),
            capabilities: self.capabilities.clone(),
            base_url: self.base_url.clone(),
            task_token: self.task_token.clone(),
        };
        let response = self
            .auth(self.client.post(&self.config.register_url).json(&body))
            .send()
            .await?;
        if !response.status().is_success() {
            anyhow::bail!("register failed with status {}", response.status());
        }
        Ok(response.json::<NodeRegisterResponse>().await?)
    }

    pub async fn heartbeat(&self) -> anyhow::Result<NodeHeartbeatResponse> {
        let tasks: Vec<NodeTaskState> = self
            .manager
            .statuses()
            .into_iter()
            .map(|status| NodeTaskState {
                task_id: status.task_id,
                state: status.state.as_str().to_string(),
            })
            .collect();
        let url = format!(
            "{}/{}/heartbeat",
            self.config.register_url.trim_end_matches('/'),
            self.node_id
        );
        let response = self
            .auth(self.client.post(url).json(&NodeHeartbeatRequest { tasks }))
            .send()
            .await?;
        if !response.status().is_success() {
            anyhow::bail!("heartbeat failed with status {}", response.status());
        }
        Ok(response.json::<NodeHeartbeatResponse>().await?)
    }

    /// Keeps the node registered at a fixed interval; consecutive heartbeat
    /// failures fall back to re-registration.
    pub async fn run(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let interval = Duration::from_secs(self.config.heartbeat_interval_secs.max(1));
        let mut backoff_secs = 1u64;
        'registration: loop {
            match self.register().await {
                Ok(response) => {
                    tracing::info!(
                        node_id = %self.node_id,
                        heartbeat_secs = response.heartbeat_interval_secs,
                        "registered with platform"
                    );
                }
                Err(e) => {
                    tracing::warn!(error = %e, "node registration failed, retrying");
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        _ = shutdown.changed() => return,
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue 'registration;
                }
            }

            loop {
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = shutdown.changed() => return,
                }
                if *shutdown.borrow() {
                    return;
                }
                match self.heartbeat().await {
                    Ok(response) => {
                        if !response.assigned_task_ids.is_empty() {
                            tracing::debug!(
                                count = response.assigned_task_ids.len(),
                                "platform reported assigned tasks (M1 does not reconcile)"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "heartbeat failed, re-registering");
                        backoff_secs = 1;
                        continue 'registration;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Json, Router};
    use rustcam_vision_core::{Sampling, TaskKind, TaskPayload, TaskSource, TaskTarget};

    use crate::manager::TaskManager;

    #[derive(Default)]
    struct Captured {
        registers: Mutex<Vec<NodeRegisterRequest>>,
        heartbeats: Mutex<Vec<NodeHeartbeatRequest>>,
        heartbeat_tokens: Mutex<Vec<Option<String>>>,
        heartbeat_failures: AtomicUsize,
    }

    async fn spawn_platform(captured: Arc<Captured>) -> String {
        let app = Router::new()
            .route(
                "/nodes",
                post({
                    let captured = captured.clone();
                    move |Json(body): Json<NodeRegisterRequest>| {
                        let captured = captured.clone();
                        async move {
                            captured.registers.lock().unwrap().push(body);
                            Json(serde_json::json!({
                                "node_id": "node-a",
                                "heartbeat_interval_secs": 5,
                                "assigned_task_ids": []
                            }))
                        }
                    }
                }),
            )
            .route(
                "/nodes/{node_id}/heartbeat",
                post({
                    let captured = captured.clone();
                    move |headers: HeaderMap, Json(body): Json<NodeHeartbeatRequest>| {
                        let captured = captured.clone();
                        async move {
                            captured.heartbeat_tokens.lock().unwrap().push(
                                headers
                                    .get("X-Vision-Token")
                                    .and_then(|value| value.to_str().ok())
                                    .map(str::to_string),
                            );
                            captured.heartbeats.lock().unwrap().push(body);
                            if captured.heartbeat_failures.load(Ordering::SeqCst) > 0 {
                                captured.heartbeat_failures.fetch_sub(1, Ordering::SeqCst);
                                (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    Json(serde_json::json!({"error": "flapping"})),
                                )
                            } else {
                                (
                                    StatusCode::OK,
                                    Json(serde_json::json!({"assigned_task_ids": []})),
                                )
                            }
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    fn client(base: String) -> (Arc<NodeClient>, Arc<TaskManager>) {
        let config = Arc::new(VisionConfig {
            register_url: format!("{base}/nodes"),
            token: "secret".into(),
            ..Default::default()
        });
        let manager = Arc::new(TaskManager::new(crate::testing::runtime(10_000_000, 4)));
        let client = Arc::new(NodeClient::new(
            config,
            "node-a".into(),
            manager.clone(),
            vec!["fake".into()],
            vec!["person".into()],
            vec!["metrics".into(), "semantic".into()],
        ));
        (client, manager)
    }

    fn task(task_id: &str) -> TaskPayload {
        TaskPayload {
            task_id: task_id.into(),
            kind: TaskKind::Live,
            target: TaskTarget {
                device_tag: "dev-1".into(),
                channel_tag: "ch-1".into(),
                ..Default::default()
            },
            source: TaskSource::Live {
                rtsp_url: "rtsp://127.0.0.1:554/a".into(),
            },
            engine: "fake".into(),
            models: vec![],
            input_size: None,
            sampling: Sampling { fps: 1.0 },
            priority: 0,
        }
    }

    #[tokio::test]
    async fn register_sends_capacity_and_engines() {
        let captured = Arc::new(Captured::default());
        let base = spawn_platform(captured.clone()).await;
        let (client, _manager) = client(base);
        let response = client.register().await.unwrap();
        assert_eq!(response.heartbeat_interval_secs, 5);
        let registers = captured.registers.lock().unwrap();
        assert_eq!(registers.len(), 1);
        assert_eq!(registers[0].capacity, 4);
        assert_eq!(registers[0].engines, vec!["fake".to_string()]);
        assert_eq!(registers[0].addr, "http://127.0.0.1:50061");
        assert_eq!(registers[0].base_url, "http://127.0.0.1:50061");
        assert_eq!(registers[0].task_token, "secret");
        assert_eq!(registers[0].models, vec!["person".to_string()]);
        assert_eq!(
            registers[0].capabilities,
            vec!["metrics".to_string(), "semantic".to_string()]
        );
    }

    #[tokio::test]
    async fn heartbeat_reports_running_tasks() {
        let captured = Arc::new(Captured::default());
        let base = spawn_platform(captured.clone()).await;
        let (client, manager) = client(base);
        manager.submit(task("t-1")).unwrap();
        client.heartbeat().await.unwrap();

        let heartbeats = captured.heartbeats.lock().unwrap().clone();
        let tokens = captured.heartbeat_tokens.lock().unwrap().clone();
        assert!(manager.remove("t-1"));

        assert_eq!(heartbeats.len(), 1);
        let states: Vec<(&str, &str)> = heartbeats[0]
            .tasks
            .iter()
            .map(|state| (state.task_id.as_str(), state.state.as_str()))
            .collect();
        assert!(
            states.contains(&("t-1", "running")),
            "unexpected task states: {states:?}"
        );
        assert_eq!(tokens, vec![Some("secret".to_string())]);
    }

    #[tokio::test]
    async fn heartbeat_failures_re_register_without_stopping() {
        let captured = Arc::new(Captured::default());
        captured.heartbeat_failures.store(2, Ordering::SeqCst);
        let base = spawn_platform(captured.clone()).await;

        let config = Arc::new(VisionConfig {
            register_url: format!("{base}/nodes"),
            heartbeat_interval_secs: 1,
            ..Default::default()
        });
        let manager = Arc::new(TaskManager::new(crate::testing::runtime(1, 1)));
        let client = Arc::new(NodeClient::new(
            config,
            "node-a".into(),
            manager,
            vec![],
            vec![],
            vec![],
        ));
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(client.run(shutdown_rx));

        for _ in 0..600 {
            if captured.registers.lock().unwrap().len() >= 3
                && captured.heartbeats.lock().unwrap().len() >= 3
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(captured.registers.lock().unwrap().len() >= 3);
        assert!(captured.heartbeats.lock().unwrap().len() >= 3);

        shutdown_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .unwrap()
            .unwrap();
    }
}
