pub mod noop;
pub mod stats;

#[cfg(feature = "engine-opencv")]
pub mod opencv_onnx;

#[cfg(feature = "engine-ort")]
pub mod ort_yolo;

use std::sync::Arc;

use dashmap::DashMap;
use rustcam_vision_core::{IngestDetection, IngestMetrics, TaskPayload};

use crate::config::{EngineConfig, VisionConfig};
use crate::frame::Frame;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineCapabilities {
    pub metrics: bool,
    pub semantic: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineOutput {
    pub metrics: IngestMetrics,
    pub detections: Vec<IngestDetection>,
}

pub struct EngineContext<'a> {
    pub task: &'a TaskPayload,
    pub models: &'a [String],
    pub prev: Option<&'a Frame>,
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine unavailable: {0}")]
    Unavailable(String),
    #[error("engine failed: {0}")]
    Failed(String),
    #[error("engine rejected task: {0}")]
    Rejected(String),
}

pub trait AnalysisEngine: Send + Sync {
    fn id(&self) -> &str;
    fn capabilities(&self) -> EngineCapabilities;
    fn analyze(&self, frame: &Frame, ctx: &EngineContext<'_>) -> Result<EngineOutput, EngineError>;
    fn validate_task(&self, _task: &TaskPayload) -> Result<(), EngineError> {
        Ok(())
    }
    fn model_ids(&self) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Default)]
pub struct EngineRegistry {
    engines: DashMap<String, Arc<dyn AnalysisEngine>>,
}

impl EngineRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, engine: Arc<dyn AnalysisEngine>) {
        self.engines.insert(engine.id().to_string(), engine);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn AnalysisEngine>> {
        self.engines.get(id).map(|entry| entry.value().clone())
    }

    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.engines.iter().map(|e| e.key().clone()).collect();
        ids.sort();
        ids
    }

    /// Capabilities of every registered engine, merged.
    pub fn capabilities(&self) -> EngineCapabilities {
        self.engines
            .iter()
            .fold(EngineCapabilities::default(), |mut caps, entry| {
                let engine = entry.value().capabilities();
                caps.metrics |= engine.metrics;
                caps.semantic |= engine.semantic;
                caps
            })
    }

    /// Model IDs advertised by every registered engine, sorted and deduplicated.
    pub fn model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .engines
            .iter()
            .flat_map(|entry| entry.value().model_ids())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn capability_names(&self) -> Vec<String> {
        let caps = self.capabilities();
        let mut names = Vec::new();
        if caps.metrics {
            names.push("metrics".to_string());
        }
        if caps.semantic {
            names.push("semantic".to_string());
        }
        names
    }

    /// Builds the registry from the `[[engines]]` entries of `vision.toml`.
    /// An explicitly configured engine whose kind was not compiled in fails at
    /// startup; a synthesized default falls back to a compiled-in engine kind.
    pub fn build(config: &VisionConfig) -> anyhow::Result<Self> {
        let registry = Self::new();
        for entry in entries_to_build(config) {
            match entry.kind.as_str() {
                "noop" => {
                    #[cfg(feature = "engine-noop")]
                    registry.register(Arc::new(noop::NoopEngine::new(entry.id.clone())));
                    #[cfg(not(feature = "engine-noop"))]
                    anyhow::bail!("engine '{}' needs feature engine-noop", entry.id);
                }
                "opencv_onnx" => {
                    #[cfg(feature = "engine-opencv")]
                    registry.register(Arc::new(opencv_onnx::OpenCvEngine::new(
                        entry.id.clone(),
                        config.max_width,
                        config.thresholds.clone(),
                    )));
                    #[cfg(not(feature = "engine-opencv"))]
                    anyhow::bail!("engine '{}' needs feature engine-opencv", entry.id);
                }
                "ort" => {
                    #[cfg(feature = "engine-ort")]
                    registry.register(Arc::new(ort_yolo::OrtEngine::new(
                        entry.id.clone(),
                        &config.models,
                        config.thresholds.clone(),
                    )?));
                    #[cfg(not(feature = "engine-ort"))]
                    anyhow::bail!("engine '{}' needs feature engine-ort", entry.id);
                }
                other => anyhow::bail!("unknown engine kind: {other}"),
            }
        }
        Ok(registry)
    }
}

/// The engine kinds this build knows about.
const KNOWN_KINDS: [&str; 3] = ["noop", "opencv_onnx", "ort"];

/// The engine kinds this build can instantiate, in fallback order.
fn compiled_kinds() -> Vec<&'static str> {
    let mut kinds = Vec::new();
    if cfg!(feature = "engine-noop") {
        kinds.push("noop");
    }
    if cfg!(feature = "engine-opencv") {
        kinds.push("opencv_onnx");
    }
    if cfg!(feature = "engine-ort") {
        kinds.push("ort");
    }
    kinds
}

/// The engine entries to build. When the operator configured no engines, the
/// synthesized default is replaced by an engine kind that is compiled in, so a
/// default configuration can always start. An explicitly configured engine
/// that is not compiled in stays an error.
fn entries_to_build(config: &VisionConfig) -> Vec<EngineConfig> {
    let entries = config.engine_list();
    if !config.engines.is_empty() {
        return entries;
    }
    let Some(default) = entries.first() else {
        return entries;
    };
    let compiled = compiled_kinds();
    if KNOWN_KINDS.contains(&default.kind.as_str()) && !compiled.contains(&default.kind.as_str()) {
        if let Some(kind) = compiled.first().copied() {
            return vec![EngineConfig {
                id: kind.to_string(),
                kind: kind.to_string(),
                enabled: true,
            }];
        }
    }
    if default.kind == "ort" && config.models.is_empty() {
        let kind = if cfg!(feature = "engine-opencv") {
            "opencv_onnx"
        } else {
            compiled.first().copied().unwrap_or("ort")
        };
        return vec![EngineConfig {
            id: kind.to_string(),
            kind: kind.to_string(),
            enabled: true,
        }];
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EngineConfig, VisionConfig};
    use rustcam_vision_core::{Sampling, TaskKind, TaskSource, TaskTarget};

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

    fn frame() -> Frame {
        Frame::rgb8(0, 4, 2, vec![7; 24]).unwrap()
    }

    struct SemanticEngine;

    impl AnalysisEngine for SemanticEngine {
        fn id(&self) -> &str {
            "semantic"
        }
        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities {
                metrics: true,
                semantic: true,
            }
        }
        fn analyze(
            &self,
            _frame: &Frame,
            _ctx: &EngineContext<'_>,
        ) -> Result<EngineOutput, EngineError> {
            Ok(EngineOutput::default())
        }
        fn model_ids(&self) -> Vec<String> {
            vec!["person".into(), "car".into()]
        }
    }

    #[test]
    fn registry_aggregates_capabilities_and_models() {
        let registry = EngineRegistry::new();
        registry.register(Arc::new(noop::NoopEngine::new("noop")));
        registry.register(Arc::new(SemanticEngine));
        assert!(registry.capabilities().metrics);
        assert!(registry.capabilities().semantic);
        assert_eq!(
            registry.model_ids(),
            vec!["car".to_string(), "person".to_string()]
        );
        assert_eq!(
            registry.capability_names(),
            vec!["metrics".to_string(), "semantic".to_string()]
        );
    }

    #[test]
    fn registry_registers_and_looks_up_engines() {
        let registry = EngineRegistry::new();
        registry.register(Arc::new(noop::NoopEngine::new("noop")));
        assert!(registry.get("noop").is_some());
        assert!(registry.get("missing").is_none());
        assert_eq!(registry.ids(), vec!["noop".to_string()]);
    }

    #[test]
    fn noop_engine_reports_dimensions_and_no_detections() {
        let engine = noop::NoopEngine::new("noop");
        let task = task();
        let frame = frame();
        let ctx = EngineContext {
            task: &task,
            models: &[],
            prev: None,
        };
        let out = engine.analyze(&frame, &ctx).unwrap();
        assert_eq!(out.metrics.width, 4);
        assert_eq!(out.metrics.height, 2);
        assert!(out.detections.is_empty());
        assert!(!engine.capabilities().semantic);
        assert!(!engine.capabilities().metrics);
    }

    #[test]
    fn build_uses_configured_engine_list() {
        let config = VisionConfig {
            engines: vec![EngineConfig {
                id: "noop-a".into(),
                kind: "noop".into(),
                enabled: true,
            }],
            ..Default::default()
        };
        let result = EngineRegistry::build(&config);
        if cfg!(feature = "engine-noop") {
            assert_eq!(result.unwrap().ids(), vec!["noop-a".to_string()]);
        } else {
            assert!(result.is_err());
        }
    }

    #[test]
    fn build_falls_back_to_a_compiled_engine_for_the_synthesized_default() {
        let result = EngineRegistry::build(&VisionConfig::default());
        if cfg!(feature = "engine-opencv") {
            assert_eq!(result.unwrap().ids(), vec!["opencv_onnx".to_string()]);
        } else if cfg!(feature = "engine-noop") {
            assert_eq!(result.unwrap().ids(), vec!["noop".to_string()]);
        } else {
            assert!(result.is_err());
        }
    }

    #[test]
    fn build_rejects_unknown_kind() {
        let config = VisionConfig {
            engines: vec![EngineConfig {
                id: "weird".into(),
                kind: "weird".into(),
                enabled: true,
            }],
            ..Default::default()
        };
        assert!(EngineRegistry::build(&config).is_err());
    }

    #[test]
    fn build_rejects_opencv_kind_without_feature() {
        let config = VisionConfig {
            engines: vec![EngineConfig {
                id: "cv".into(),
                kind: "opencv_onnx".into(),
                enabled: true,
            }],
            ..Default::default()
        };
        let result = EngineRegistry::build(&config);
        if cfg!(feature = "engine-opencv") {
            assert!(result.is_ok());
        } else {
            assert!(result.is_err());
        }
    }
}
