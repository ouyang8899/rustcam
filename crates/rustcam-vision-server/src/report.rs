#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rustcam_vision_core::{
    IngestDetection, IngestEvent, IngestMetrics, IngestPayload, TaskPayload,
};

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("http error: {0}")]
    Http(String),
    #[error("server rejected payload with status {0}")]
    Rejected(u16),
}

#[async_trait]
pub trait ReportSink: Send + Sync {
    async fn report(&self, payload: IngestPayload) -> Result<(), ReportError>;
}

pub struct HttpReporter {
    client: reqwest::Client,
    url: String,
    token: String,
    node_id: String,
    max_attempts: u32,
    base_backoff_ms: u64,
}

impl HttpReporter {
    pub fn new(
        url: impl Into<String>,
        token: impl Into<String>,
        node_id: impl Into<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: url.into(),
            token: token.into(),
            node_id: node_id.into(),
            max_attempts: 3,
            base_backoff_ms: 200,
        }
    }

    pub fn with_backoff(mut self, max_attempts: u32, base_backoff_ms: u64) -> Self {
        self.max_attempts = max_attempts.max(1);
        self.base_backoff_ms = base_backoff_ms;
        self
    }
}

#[async_trait]
impl ReportSink for HttpReporter {
    async fn report(&self, payload: IngestPayload) -> Result<(), ReportError> {
        let mut payload = payload;
        if payload.node_id.is_empty() {
            payload.node_id = self.node_id.clone();
        }
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            let mut request = self.client.post(&self.url).json(&payload);
            if !self.token.is_empty() {
                request = request.header("X-Vision-Token", &self.token);
            }
            let retryable = match request.send().await {
                Ok(resp) if resp.status().is_success() => return Ok(()),
                // 4xx is a contract error; retrying is pointless.
                Ok(resp) if resp.status().is_client_error() => {
                    return Err(ReportError::Rejected(resp.status().as_u16()));
                }
                Ok(resp) => {
                    if attempt >= self.max_attempts {
                        return Err(ReportError::Rejected(resp.status().as_u16()));
                    }
                    true
                }
                Err(e) => {
                    if attempt >= self.max_attempts {
                        return Err(ReportError::Http(e.to_string()));
                    }
                    true
                }
            };
            if retryable {
                let delay = self.base_backoff_ms * 2u64.pow(attempt - 1);
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
        }
    }
}

pub fn build_payload(
    task: &TaskPayload,
    metrics: IngestMetrics,
    detections: Vec<IngestDetection>,
    events: Vec<IngestEvent>,
) -> IngestPayload {
    IngestPayload {
        task_id: task.task_id.clone(),
        node_id: String::new(),
        kind: task.kind,
        target: task.target.clone(),
        ts: chrono::Utc::now().to_rfc3339(),
        metrics,
        detections,
        events,
    }
}

#[derive(Default)]
struct MetricsSum {
    samples: u64,
    width: u64,
    height: u64,
    fps: f64,
    bitrate_kbps: i64,
    brightness: f64,
    contrast: f64,
    sharpness: f64,
    motion: f64,
    black_white: bool,
    frozen: bool,
    occluded: bool,
    scene_changed: bool,
    rotation_deg: i32,
}

/// Averages the metric samples in the reporting window; booleans are OR-ed.
#[derive(Default)]
pub struct MetricsAccumulator {
    sum: MetricsSum,
}

impl MetricsAccumulator {
    pub fn push(&mut self, m: IngestMetrics) {
        let s = &mut self.sum;
        s.samples += 1;
        s.width = m.width as u64;
        s.height = m.height as u64;
        s.fps = m.fps;
        s.bitrate_kbps = m.bitrate_kbps;
        s.brightness += m.brightness;
        s.contrast += m.contrast;
        s.sharpness += m.sharpness;
        s.motion += m.motion;
        s.black_white |= m.black_white;
        s.frozen |= m.frozen;
        s.occluded |= m.occluded;
        s.scene_changed |= m.scene_changed;
        s.rotation_deg = m.rotation_deg;
    }

    pub fn is_empty(&self) -> bool {
        self.sum.samples == 0
    }

    pub fn take_average(&mut self) -> Option<IngestMetrics> {
        if self.sum.samples == 0 {
            return None;
        }
        let n = self.sum.samples as f64;
        let s = std::mem::take(&mut self.sum);
        Some(IngestMetrics {
            width: s.width as u32,
            height: s.height as u32,
            fps: s.fps,
            bitrate_kbps: s.bitrate_kbps,
            brightness: s.brightness / n,
            contrast: s.contrast / n,
            sharpness: s.sharpness / n,
            black_white: s.black_white,
            frozen: s.frozen,
            occluded: s.occluded,
            motion: s.motion / n,
            scene_changed: s.scene_changed,
            rotation_deg: s.rotation_deg,
        })
    }
}

#[derive(Default)]
pub struct WindowAccumulator {
    metrics: MetricsAccumulator,
    detections: Vec<IngestDetection>,
}

impl WindowAccumulator {
    pub fn push_metrics(&mut self, metrics: IngestMetrics) {
        self.metrics.push(metrics);
    }

    pub fn push_detections(&mut self, detections: &[IngestDetection]) {
        self.detections.extend_from_slice(detections);
    }

    /// Returns the averaged metrics and every detection seen in the window.
    pub fn take_window(&mut self) -> Option<(IngestMetrics, Vec<IngestDetection>)> {
        let metrics = self.metrics.take_average()?;
        let detections = std::mem::take(&mut self.detections);
        Some((metrics, detections))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};
    use rustcam_vision_core::{Sampling, TaskKind, TaskSource, TaskTarget};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn task() -> TaskPayload {
        TaskPayload {
            task_id: "t-1".into(),
            kind: TaskKind::Live,
            target: TaskTarget::default(),
            source: TaskSource::Live {
                rtsp_url: "rtsp://127.0.0.1:554/a".into(),
            },
            engine: "noop".into(),
            models: vec![],
            input_size: None,
            sampling: Sampling::default(),
            priority: 0,
        }
    }

    #[test]
    fn accumulator_averages_numeric_fields() {
        let mut acc = MetricsAccumulator::default();
        acc.push(IngestMetrics {
            width: 640,
            height: 360,
            brightness: 10.0,
            sharpness: 100.0,
            ..Default::default()
        });
        acc.push(IngestMetrics {
            width: 640,
            height: 360,
            brightness: 30.0,
            sharpness: 300.0,
            ..Default::default()
        });
        let avg = acc.take_average().unwrap();
        assert_eq!(avg.width, 640);
        assert_eq!(avg.brightness, 20.0);
        assert_eq!(avg.sharpness, 200.0);
        assert!(acc.is_empty());
    }

    #[test]
    fn accumulator_ors_booleans() {
        let mut acc = MetricsAccumulator::default();
        acc.push(IngestMetrics::default());
        acc.push(IngestMetrics {
            frozen: true,
            ..Default::default()
        });
        assert!(acc.take_average().unwrap().frozen);
    }

    #[test]
    fn empty_accumulator_yields_nothing() {
        let mut acc = MetricsAccumulator::default();
        assert!(acc.take_average().is_none());
    }

    #[test]
    fn window_accumulator_returns_metrics_and_detections() {
        let mut accumulator = WindowAccumulator::default();
        accumulator.push_metrics(IngestMetrics {
            width: 640,
            height: 360,
            brightness: 10.0,
            ..Default::default()
        });
        accumulator.push_metrics(IngestMetrics {
            width: 640,
            height: 360,
            brightness: 30.0,
            ..Default::default()
        });
        accumulator.push_detections(&[IngestDetection {
            class_name: "person".into(),
            score: 0.9,
            bbox: [0.1, 0.1, 0.2, 0.2],
            model_id: "yolo".into(),
        }]);
        accumulator.push_detections(&[IngestDetection {
            class_name: "car".into(),
            score: 0.8,
            bbox: [0.3, 0.3, 0.4, 0.4],
            model_id: "yolo".into(),
        }]);

        let (metrics, detections) = accumulator.take_window().unwrap();
        assert_eq!(metrics.brightness, 20.0);
        assert_eq!(detections.len(), 2);
        assert_eq!(detections[0].class_name, "person");
        assert!(accumulator.take_window().is_none());
    }

    #[test]
    fn payload_carries_task_identity() {
        let payload = build_payload(&task(), IngestMetrics::default(), vec![], vec![]);
        assert_eq!(payload.task_id, "t-1");
        assert_eq!(payload.kind, TaskKind::Live);
    }

    async fn spawn_retry_server(
        attempts: Arc<AtomicUsize>,
        bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    ) -> String {
        let app = Router::new().route(
            "/ingest",
            post(move |Json(payload): Json<serde_json::Value>| {
                let attempts = attempts.clone();
                let bodies = bodies.clone();
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                    bodies.lock().unwrap().push(payload);
                    if n == 1 {
                        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "retry")
                    } else {
                        (axum::http::StatusCode::OK, "ok")
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/ingest")
    }

    #[tokio::test]
    async fn http_reporter_retries_on_server_error() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let url = spawn_retry_server(attempts.clone(), bodies.clone()).await;
        let reporter = HttpReporter::new(url, "secret", "node-a").with_backoff(3, 10);
        let detection = IngestDetection {
            class_name: "person".into(),
            score: 0.9,
            bbox: [1.0, 2.0, 3.0, 4.0],
            model_id: "person".into(),
        };
        let event = IngestEvent {
            event_type: "vision_person".into(),
            class_name: "person".into(),
            score: 0.9,
            bbox: [1.0, 2.0, 3.0, 4.0],
            message: "person detected".into(),
        };
        reporter
            .report(build_payload(
                &task(),
                IngestMetrics::default(),
                vec![detection],
                vec![event],
            ))
            .await
            .unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        for body in bodies.iter() {
            assert_eq!(body["task_id"].as_str(), Some("t-1"));
            assert_eq!(body["kind"].as_str(), Some("live"));
            assert_eq!(body["detections"][0]["class"].as_str(), Some("person"));
            assert!(body["detections"][0].get("class_name").is_none());
            assert_eq!(body["events"][0]["class"].as_str(), Some("person"));
            assert!(body["events"][0].get("class_name").is_none());
        }
    }

    #[tokio::test]
    async fn http_reporter_does_not_retry_on_client_error() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let app = Router::new().route(
            "/ingest",
            post(move || {
                let attempts = counter.clone();
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    (axum::http::StatusCode::BAD_REQUEST, "bad")
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let reporter =
            HttpReporter::new(format!("http://{addr}/ingest"), "", "node-a").with_backoff(3, 10);
        let err = reporter
            .report(build_payload(
                &task(),
                IngestMetrics::default(),
                vec![],
                vec![],
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, ReportError::Rejected(400)));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }
}
