use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use rustcam_vision_server::config::VisionConfig;
use rustcam_vision_server::engine::EngineRegistry;
use rustcam_vision_server::manager::TaskManager;
use rustcam_vision_server::node::NodeClient;
use rustcam_vision_server::pipeline::rules::Rules;
use rustcam_vision_server::pipeline::source::SourceRegistry;
use rustcam_vision_server::report::{HttpReporter, ReportSink};
use rustcam_vision_server::runtime::VisionRuntime;
use rustcam_vision_server::server;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Arc::new(VisionConfig::load()?);
    init_tracing(&config);

    let node_id = config.resolve_node_id();
    let engines = Arc::new(EngineRegistry::build(&config)?);
    let sources = Arc::new(SourceRegistry::build(&config)?);
    let rules = Arc::new(Rules::new(
        config.thresholds.clone(),
        config.event_suppress_secs,
    ));
    let reporter: Option<Arc<dyn ReportSink>> = if config.report_url.is_empty() {
        None
    } else {
        Some(Arc::new(HttpReporter::new(
            config.report_url.clone(),
            config.token.clone(),
            node_id.clone(),
        )))
    };

    let engine_ids = engines.ids();
    let engine_models = engines.model_ids();
    let capabilities = engines.capability_names();
    let runtime = Arc::new(VisionRuntime {
        config: config.clone(),
        engines,
        sources,
        rules,
        reporter,
    });
    let manager = Arc::new(TaskManager::new(runtime));

    let addr: SocketAddr = config.listen_addr.parse()?;
    let state = server::AppState {
        manager: manager.clone(),
        node_id: node_id.clone(),
        token: config.token.clone(),
        task_token: config.resolve_task_token(),
        started_at: Instant::now(),
    };

    let node_client = Arc::new(NodeClient::new(
        config.clone(),
        node_id.clone(),
        manager,
        engine_ids,
        engine_models,
        capabilities,
    ));
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(node_client.run(shutdown_rx));

    let listener = TcpListener::bind(addr).await?;
    tracing::info!(node_id = %node_id, addr = %addr, "vision server listening");
    axum::serve(listener, server::router(state))
        .with_graceful_shutdown(async {
            tokio::signal::ctrl_c().await.ok();
        })
        .await?;
    let _ = shutdown_tx.send(true);
    Ok(())
}

fn init_tracing(config: &VisionConfig) {
    let level = match config.log_level.to_ascii_lowercase().as_str() {
        "debug" => tracing::Level::DEBUG,
        "warn" => tracing::Level::WARN,
        "error" => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    };
    tracing_subscriber::fmt().with_max_level(level).init();
}
