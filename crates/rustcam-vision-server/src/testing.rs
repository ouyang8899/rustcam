use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rustcam_vision_core::{IngestMetrics, IngestPayload, TaskPayload};

use crate::config::{Thresholds, VisionConfig};
use crate::engine::{
    AnalysisEngine, EngineCapabilities, EngineContext, EngineError, EngineOutput, EngineRegistry,
};
use crate::frame::{Frame, FrameError};
use crate::pipeline::rules::Rules;
use crate::pipeline::source::{FrameReader, FrameSource, SourceError, SourceRegistry};
use crate::report::{ReportError, ReportSink};
use crate::runtime::VisionRuntime;

pub struct FakeEngine;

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

pub struct FakeSource {
    pub frames: u64,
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
pub struct RecordingSink {
    pub payloads: Mutex<Vec<IngestPayload>>,
}

#[async_trait]
impl ReportSink for RecordingSink {
    async fn report(&self, payload: IngestPayload) -> Result<(), ReportError> {
        self.payloads.lock().unwrap().push(payload);
        Ok(())
    }
}

pub fn runtime(frames: u64, capacity: usize) -> Arc<VisionRuntime> {
    let config = VisionConfig {
        source: "fake".into(),
        max_concurrent_tasks: capacity,
        report_interval_secs: 60,
        ..Default::default()
    };
    let engines = EngineRegistry::new();
    engines.register(Arc::new(FakeEngine));
    let mut sources = SourceRegistry::new();
    sources.register(Arc::new(FakeSource { frames }));
    Arc::new(VisionRuntime {
        config: Arc::new(config),
        engines: Arc::new(engines),
        sources: Arc::new(sources),
        rules: Arc::new(Rules::new(Thresholds::default(), 0)),
        reporter: None,
    })
}
