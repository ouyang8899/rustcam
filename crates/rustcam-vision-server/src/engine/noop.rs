use rustcam_vision_core::IngestMetrics;

use super::{AnalysisEngine, EngineCapabilities, EngineContext, EngineError, EngineOutput};
use crate::frame::Frame;

/// Placeholder engine without native dependencies: only fills in the frame
/// dimensions and performs no computation.
pub struct NoopEngine {
    id: String,
}

impl NoopEngine {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

impl AnalysisEngine for NoopEngine {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            metrics: false,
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
                ..Default::default()
            },
            detections: Vec::new(),
        })
    }
}
