use std::sync::Arc;

use crate::config::VisionConfig;
use crate::engine::EngineRegistry;
use crate::pipeline::rules::Rules;
use crate::pipeline::source::SourceRegistry;
use crate::report::ReportSink;

/// Process-wide shared dependencies: every task reuses the same engines,
/// frame-source constructors, rules, and reporter.
pub struct VisionRuntime {
    pub config: Arc<VisionConfig>,
    pub engines: Arc<EngineRegistry>,
    pub sources: Arc<SourceRegistry>,
    pub rules: Arc<Rules>,
    pub reporter: Option<Arc<dyn ReportSink>>,
}
