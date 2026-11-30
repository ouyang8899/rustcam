pub mod synthetic;

#[cfg(feature = "source-opencv")]
pub mod opencv;

use std::sync::Arc;

use rustcam_vision_core::TaskPayload;

use crate::config::VisionConfig;
use crate::frame::{Frame, FrameError};

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("source unavailable: {0}")]
    Unavailable(String),
    #[error("open failed: {0}")]
    Open(String),
    #[error("read failed: {0}")]
    Read(String),
    #[error(transparent)]
    Frame(#[from] FrameError),
}

pub trait FrameReader: Send {
    /// `Ok(None)` means the source is exhausted (a recording was read to the
    /// end); a live source only returns when it fails.
    fn next_frame(&mut self) -> Result<Option<Frame>, SourceError>;
}

pub trait FrameSource: Send + Sync {
    fn kind(&self) -> &'static str;
    fn open(&self, task: &TaskPayload) -> Result<Box<dyn FrameReader>, SourceError>;
}

#[derive(Default)]
pub struct SourceRegistry {
    sources: Vec<Arc<dyn FrameSource>>,
}

impl SourceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, source: Arc<dyn FrameSource>) {
        self.sources.push(source);
    }

    pub fn get(&self, kind: &str) -> Option<Arc<dyn FrameSource>> {
        self.sources
            .iter()
            .find(|s| s.kind() == kind)
            .map(Arc::clone)
    }

    pub fn kinds(&self) -> Vec<&'static str> {
        self.sources.iter().map(|s| s.kind()).collect()
    }

    pub fn build(config: &VisionConfig) -> anyhow::Result<Self> {
        let source = match config.source.as_str() {
            "test" => test_source()?,
            "opencv" => opencv_source(config)?,
            other => anyhow::bail!("unknown source kind: {other}"),
        };
        let mut registry = Self::new();
        registry.register(source);
        Ok(registry)
    }
}

#[cfg(feature = "source-test")]
fn test_source() -> anyhow::Result<Arc<dyn FrameSource>> {
    Ok(Arc::new(synthetic::SyntheticSource::default()))
}

#[cfg(not(feature = "source-test"))]
fn test_source() -> anyhow::Result<Arc<dyn FrameSource>> {
    anyhow::bail!("source 'test' needs feature source-test")
}

#[cfg(feature = "source-opencv")]
fn opencv_source(config: &VisionConfig) -> anyhow::Result<Arc<dyn FrameSource>> {
    Ok(Arc::new(opencv::OpenCvSource::new(
        config.max_width,
        config.rtsp_transport.clone(),
    )))
}

#[cfg(not(feature = "source-opencv"))]
fn opencv_source(_config: &VisionConfig) -> anyhow::Result<Arc<dyn FrameSource>> {
    anyhow::bail!("source 'opencv' needs feature source-opencv")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustcam_vision_core::{Sampling, TaskKind, TaskSource, TaskTarget};

    fn live_task() -> TaskPayload {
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
    fn registry_finds_registered_source() {
        let mut registry = SourceRegistry::new();
        registry.register(Arc::new(synthetic::SyntheticSource::default()));
        assert!(registry.get("test").is_some());
        assert!(registry.get("opencv").is_none());
        assert_eq!(registry.kinds(), vec!["test"]);
    }

    #[test]
    fn build_test_source_from_config() {
        let config = VisionConfig {
            source: "test".into(),
            ..Default::default()
        };
        let result = SourceRegistry::build(&config);
        if cfg!(feature = "source-test") {
            assert!(result.unwrap().get("test").is_some());
        } else {
            assert!(result.is_err());
        }
    }

    #[test]
    fn build_opencv_source_depends_on_feature() {
        let config = VisionConfig {
            source: "opencv".into(),
            ..Default::default()
        };
        let result = SourceRegistry::build(&config);
        if cfg!(feature = "source-opencv") {
            assert!(result.is_ok());
        } else {
            assert!(result.is_err());
        }
    }

    #[test]
    fn build_rejects_unknown_source() {
        let config = VisionConfig {
            source: "nope".into(),
            ..Default::default()
        };
        assert!(SourceRegistry::build(&config).is_err());
    }

    #[test]
    fn synthetic_reader_ends_after_configured_frames() {
        let source = synthetic::SyntheticSource::new(4, 2, 3, 25.0);
        let mut reader = source.open(&live_task()).unwrap();
        for _ in 0..3 {
            let frame = reader.next_frame().unwrap().expect("frame");
            assert_eq!(frame.width, 4);
            assert_eq!(frame.height, 2);
            assert_eq!(frame.pixels.len(), 24);
        }
        assert!(reader.next_frame().unwrap().is_none());
    }
}
