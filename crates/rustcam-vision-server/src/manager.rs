use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use dashmap::DashMap;
use rustcam_vision_core::{TaskKind, TaskPayload, TaskValidationError};
use tokio_util::sync::CancellationToken;

use crate::engine::AnalysisEngine;
use crate::runtime::VisionRuntime;

const STATE_RUNNING: u8 = 1;
const STATE_STOPPED: u8 = 2;
const STATE_FAILED: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Stopped,
    Failed,
}

impl TaskState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskState::Running => "running",
            TaskState::Stopped => "stopped",
            TaskState::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskStatus {
    pub task_id: String,
    pub kind: TaskKind,
    pub device_tag: String,
    pub channel_tag: String,
    pub state: TaskState,
    pub started_at_ms: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TaskManagerError {
    #[error(transparent)]
    Invalid(#[from] TaskValidationError),
    #[error("capacity reached: {0}")]
    CapacityExceeded(usize),
    #[error("engine not found: {0}")]
    EngineNotFound(String),
    #[error("{0}")]
    EngineRejected(String),
    #[error("source not available: {0}")]
    SourceNotFound(String),
}

struct Entry {
    task: TaskPayload,
    generation: u64,
    stop: CancellationToken,
    state: Arc<AtomicU8>,
    error: Arc<Mutex<Option<String>>>,
    started_at_ms: i64,
}

pub struct TaskManager {
    runtime: Arc<VisionRuntime>,
    tasks: Arc<DashMap<String, Entry>>,
    next_generation: AtomicU64,
}

impl TaskManager {
    pub fn new(runtime: Arc<VisionRuntime>) -> Self {
        Self {
            runtime,
            tasks: Arc::new(DashMap::new()),
            next_generation: AtomicU64::new(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.runtime.config.max_concurrent_tasks.max(1)
    }

    pub fn active_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|e| e.state.load(Ordering::SeqCst) == STATE_RUNNING)
            .count()
    }

    fn select_engine(
        &self,
        task: &TaskPayload,
    ) -> Result<Arc<dyn AnalysisEngine>, TaskManagerError> {
        if let Some(engine) = self.runtime.engines.get(&task.engine) {
            return Ok(engine);
        }
        // The wire default engine id may differ from the single compiled-in
        // engine id; only that exact mismatch is eligible for fallback.
        if task.engine == self.runtime.config.default_engine {
            let ids = self.runtime.engines.ids();
            if ids.len() == 1 {
                if let Some(engine) = self.runtime.engines.get(&ids[0]) {
                    return Ok(engine);
                }
            }
        }
        Err(TaskManagerError::EngineNotFound(task.engine.clone()))
    }

    pub fn submit(&self, task: TaskPayload) -> Result<(), TaskManagerError> {
        task.validate()?;
        let engine = self.select_engine(&task)?;
        engine
            .validate_task(&task)
            .map_err(|error| TaskManagerError::EngineRejected(error.to_string()))?;
        let source_kind = self.runtime.config.source.clone();
        let source = self
            .runtime
            .sources
            .get(&source_kind)
            .ok_or(TaskManagerError::SourceNotFound(source_kind))?;

        let is_replacement = self.tasks.contains_key(&task.task_id);
        if !is_replacement && self.active_count() >= self.capacity() {
            return Err(TaskManagerError::CapacityExceeded(self.capacity()));
        }

        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst);
        let stop = CancellationToken::new();
        let state = Arc::new(AtomicU8::new(STATE_RUNNING));
        let error = Arc::new(Mutex::new(None));
        let task_id = task.task_id.clone();

        if let Some(old) = self.tasks.get(&task_id) {
            old.stop.cancel();
        }
        self.tasks.insert(
            task_id.clone(),
            Entry {
                task: task.clone(),
                generation,
                stop: stop.clone(),
                state: state.clone(),
                error: error.clone(),
                started_at_ms: chrono::Utc::now().timestamp_millis(),
            },
        );

        let tasks = self.tasks.clone();
        let runtime = self.runtime.clone();
        tokio::spawn(async move {
            let result = crate::pipeline::run::run_task(task, stop, runtime, engine, source).await;
            match result {
                Ok(()) => state.store(STATE_STOPPED, Ordering::SeqCst),
                Err(e) => {
                    state.store(STATE_FAILED, Ordering::SeqCst);
                    *error.lock().unwrap() = Some(e.to_string());
                    tracing::warn!(task_id = %task_id, error = %e, "vision task failed");
                }
            }
            let finished_cleanly = state.load(Ordering::SeqCst) == STATE_STOPPED;
            if finished_cleanly {
                let same_generation = tasks
                    .get(&task_id)
                    .map(|entry| entry.generation == generation)
                    .unwrap_or(false);
                if same_generation {
                    tasks.remove(&task_id);
                }
            }
        });

        Ok(())
    }

    pub fn remove(&self, task_id: &str) -> bool {
        match self.tasks.remove(task_id) {
            Some((_, entry)) => {
                entry.stop.cancel();
                true
            }
            None => false,
        }
    }

    pub fn statuses(&self) -> Vec<TaskStatus> {
        let mut statuses: Vec<TaskStatus> = self
            .tasks
            .iter()
            .map(|entry| TaskStatus {
                task_id: entry.task.task_id.clone(),
                kind: entry.task.kind,
                device_tag: entry.task.target.device_tag.clone(),
                channel_tag: entry.task.target.channel_tag.clone(),
                state: match entry.state.load(Ordering::SeqCst) {
                    STATE_FAILED => TaskState::Failed,
                    STATE_STOPPED => TaskState::Stopped,
                    _ => TaskState::Running,
                },
                started_at_ms: entry.started_at_ms,
                last_error: entry.error.lock().unwrap().clone(),
            })
            .collect();
        statuses.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        statuses
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use rustcam_vision_core::{
        IngestMetrics, IngestPayload, Sampling, TaskKind, TaskSource, TaskTarget,
    };

    use crate::config::{Thresholds, VisionConfig};
    use crate::engine::{
        noop::NoopEngine, AnalysisEngine, EngineCapabilities, EngineContext, EngineError,
        EngineOutput, EngineRegistry,
    };
    use crate::frame::{Frame, FrameError};
    use crate::pipeline::rules::Rules;
    use crate::pipeline::source::{FrameReader, FrameSource, SourceError, SourceRegistry};
    use crate::report::{ReportError, ReportSink};
    use crate::runtime::VisionRuntime;

    struct FakeEngine;

    impl AnalysisEngine for FakeEngine {
        fn id(&self) -> &str {
            "fake"
        }
        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities {
                metrics: true,
                semantic: false,
            }
        }
        fn analyze(
            &self,
            frame: &Frame,
            _ctx: &EngineContext<'_>,
        ) -> Result<EngineOutput, EngineError> {
            Ok(EngineOutput {
                metrics: IngestMetrics {
                    width: frame.width,
                    height: frame.height,
                    sharpness: 999.0,
                    ..Default::default()
                },
                detections: Vec::new(),
            })
        }
    }

    struct FakeSource {
        frames: u64,
    }

    struct DetectionEngine;

    impl AnalysisEngine for DetectionEngine {
        fn id(&self) -> &str {
            "detect"
        }
        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities {
                metrics: true,
                semantic: true,
            }
        }
        fn analyze(
            &self,
            frame: &Frame,
            _ctx: &EngineContext<'_>,
        ) -> Result<EngineOutput, EngineError> {
            Ok(EngineOutput {
                metrics: IngestMetrics {
                    width: frame.width,
                    height: frame.height,
                    sharpness: 999.0,
                    ..Default::default()
                },
                detections: vec![rustcam_vision_core::IngestDetection {
                    class_name: "person".into(),
                    score: 0.1,
                    bbox: [0.1, 0.1, 0.2, 0.2],
                    model_id: "yolo".into(),
                }],
            })
        }
    }

    struct RejectingEngine;

    impl AnalysisEngine for RejectingEngine {
        fn id(&self) -> &str {
            "reject"
        }
        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities::default()
        }
        fn analyze(
            &self,
            _frame: &Frame,
            _ctx: &EngineContext<'_>,
        ) -> Result<EngineOutput, EngineError> {
            Err(EngineError::Failed("must not run".into()))
        }
        fn validate_task(&self, _task: &TaskPayload) -> Result<(), EngineError> {
            Err(EngineError::Rejected("unknown model".into()))
        }
    }

    struct FakeReader {
        frames: u64,
        seq: u64,
    }

    impl FrameReader for FakeReader {
        fn next_frame(&mut self) -> Result<Option<Frame>, SourceError> {
            if self.seq >= self.frames {
                return Ok(None);
            }
            let seq = self.seq;
            self.seq += 1;
            Frame::rgb8(seq as i64 * 40, 2, 2, vec![seq as u8; 12])
                .map(Some)
                .map_err(|e: FrameError| SourceError::Frame(e))
        }
    }

    impl FrameSource for FakeSource {
        fn kind(&self) -> &'static str {
            "fake"
        }
        fn open(&self, _task: &TaskPayload) -> Result<Box<dyn FrameReader>, SourceError> {
            Ok(Box::new(FakeReader {
                frames: self.frames,
                seq: 0,
            }))
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        payloads: Mutex<Vec<IngestPayload>>,
    }

    #[async_trait]
    impl ReportSink for RecordingSink {
        async fn report(&self, payload: IngestPayload) -> Result<(), ReportError> {
            self.payloads.lock().unwrap().push(payload);
            Ok(())
        }
    }

    fn runtime(frames: u64, reporter: Option<Arc<dyn ReportSink>>) -> Arc<VisionRuntime> {
        runtime_with_engine(frames, reporter, Arc::new(FakeEngine))
    }

    fn runtime_with_engine(
        frames: u64,
        reporter: Option<Arc<dyn ReportSink>>,
        engine: Arc<dyn AnalysisEngine>,
    ) -> Arc<VisionRuntime> {
        let config = VisionConfig {
            source: "fake".into(),
            max_concurrent_tasks: 1,
            report_interval_secs: 60,
            ..Default::default()
        };
        let engines = EngineRegistry::new();
        engines.register(engine);
        let mut sources = SourceRegistry::new();
        sources.register(Arc::new(FakeSource { frames }));
        Arc::new(VisionRuntime {
            config: Arc::new(config),
            engines: Arc::new(engines),
            sources: Arc::new(sources),
            rules: Arc::new(Rules::new(Thresholds::default(), 0)),
            reporter,
        })
    }

    fn runtime_with_noop_engine(
        frames: u64,
        reporter: Option<Arc<dyn ReportSink>>,
    ) -> Arc<VisionRuntime> {
        let config = VisionConfig {
            source: "fake".into(),
            max_concurrent_tasks: 1,
            report_interval_secs: 60,
            ..Default::default()
        };
        let engines = EngineRegistry::new();
        engines.register(Arc::new(NoopEngine::new("noop")));
        let mut sources = SourceRegistry::new();
        sources.register(Arc::new(FakeSource { frames }));
        Arc::new(VisionRuntime {
            config: Arc::new(config),
            engines: Arc::new(engines),
            sources: Arc::new(sources),
            rules: Arc::new(Rules::new(Thresholds::default(), 0)),
            reporter,
        })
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
            sampling: Sampling { fps: 1000.0 },
            priority: 0,
        }
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        for _ in 0..400 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("condition not met within timeout");
    }

    #[tokio::test]
    async fn completed_task_reports_metrics_and_is_removed() {
        let sink = Arc::new(RecordingSink::default());
        let manager = TaskManager::new(runtime(3, Some(sink.clone())));
        manager.submit(task("t-1")).unwrap();
        wait_until(|| manager.statuses().is_empty()).await;
        wait_until(|| !sink.payloads.lock().unwrap().is_empty()).await;
        let payloads = sink.payloads.lock().unwrap();
        assert_eq!(payloads[0].task_id, "t-1");
        assert_eq!(payloads[0].metrics.width, 2);
    }

    #[tokio::test]
    async fn capacity_is_enforced_for_new_tasks() {
        let manager = TaskManager::new(runtime(1_000_000, None));
        manager.submit(task("t-1")).unwrap();
        let err = manager.submit(task("t-2")).unwrap_err();
        assert!(matches!(err, TaskManagerError::CapacityExceeded(1)));
        assert!(manager.remove("t-1"));
    }

    #[tokio::test]
    async fn duplicate_task_replaces_existing_at_capacity() {
        let manager = TaskManager::new(runtime(1_000_000, None));
        manager.submit(task("t-1")).unwrap();
        manager.submit(task("t-1")).unwrap();
        assert_eq!(manager.statuses().len(), 1);
        assert!(manager.remove("t-1"));
    }

    #[tokio::test]
    async fn invalid_task_is_rejected() {
        let manager = TaskManager::new(runtime(1, None));
        let mut invalid = task("t-1");
        invalid.sampling.fps = 0.0;
        assert!(matches!(
            manager.submit(invalid).unwrap_err(),
            TaskManagerError::Invalid(_)
        ));
    }

    #[tokio::test]
    async fn unknown_engine_is_rejected() {
        let manager = TaskManager::new(runtime(1, None));
        let mut unknown = task("t-1");
        unknown.engine = "nope".into();
        assert!(matches!(
            manager.submit(unknown).unwrap_err(),
            TaskManagerError::EngineNotFound(_)
        ));
    }

    #[tokio::test]
    async fn engine_validation_rejection_is_reported() {
        let manager = TaskManager::new(runtime_with_engine(1, None, Arc::new(RejectingEngine)));
        let mut task = task("t-1");
        task.engine = "reject".into();
        assert!(matches!(
            manager.submit(task).unwrap_err(),
            TaskManagerError::EngineRejected(_)
        ));
    }

    #[tokio::test]
    async fn completed_task_reports_accumulated_detections() {
        let sink = Arc::new(RecordingSink::default());
        let manager = TaskManager::new(runtime_with_engine(
            3,
            Some(sink.clone()),
            Arc::new(DetectionEngine),
        ));
        let mut task = task("t-1");
        task.engine = "detect".into();
        manager.submit(task).unwrap();
        wait_until(|| manager.statuses().is_empty()).await;
        wait_until(|| !sink.payloads.lock().unwrap().is_empty()).await;
        let payloads = sink.payloads.lock().unwrap();
        assert_eq!(payloads[0].detections.len(), 3);
        assert_eq!(payloads[0].detections[0].class_name, "person");
    }

    #[tokio::test]
    async fn remove_unknown_task_returns_false() {
        let manager = TaskManager::new(runtime(1, None));
        assert!(!manager.remove("missing"));
    }

    #[tokio::test]
    async fn statuses_expose_task_target() {
        let manager = TaskManager::new(runtime(1_000_000, None));
        manager.submit(task("t-1")).unwrap();
        let statuses = manager.statuses();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].device_tag, "dev-1");
        assert_eq!(statuses[0].channel_tag, "ch-1");
        assert_eq!(statuses[0].state, TaskState::Running);
        manager.remove("t-1");
    }

    #[tokio::test]
    async fn noop_engine_zero_metrics_produce_no_quality_events() {
        let sink = Arc::new(RecordingSink::default());
        let manager = TaskManager::new(runtime_with_noop_engine(3, Some(sink.clone())));
        let mut defaulted = task("t-1");
        defaulted.engine = "noop".into();
        manager.submit(defaulted).unwrap();
        wait_until(|| manager.statuses().is_empty()).await;
        wait_until(|| !sink.payloads.lock().unwrap().is_empty()).await;

        let payloads = sink.payloads.lock().unwrap();
        assert_eq!(payloads[0].metrics.width, 2);
        let would_fire = Rules::new(Thresholds::default(), 0).evaluate(
            "t-1",
            &EngineOutput {
                metrics: payloads[0].metrics.clone(),
                detections: Vec::new(),
            },
            0,
        );
        assert!(!would_fire.is_empty());
        assert!(payloads.iter().all(|p| p.events.is_empty()));
    }

    #[tokio::test]
    async fn configured_default_engine_falls_back_to_single_registered_engine() {
        let manager = TaskManager::new(runtime(1_000_000, None));
        let mut defaulted = task("t-1");
        defaulted.engine = "ort".into();
        manager.submit(defaulted).unwrap();
        assert_eq!(manager.statuses().len(), 1);
        assert!(manager.remove("t-1"));
    }

    #[tokio::test]
    async fn absent_default_engine_is_rejected_with_multiple_engines() {
        let runtime = runtime(1_000_000, None);
        runtime.engines.register(Arc::new(NoopEngine::new("noop")));
        let manager = TaskManager::new(runtime);
        let mut defaulted = task("t-1");
        defaulted.engine = "ort".into();
        assert!(matches!(
            manager.submit(defaulted).unwrap_err(),
            TaskManagerError::EngineNotFound(_)
        ));
    }
}
