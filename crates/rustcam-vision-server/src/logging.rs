//! Log initialization: console plus hourly-rolling files.
//!
//! Mirrors `rustcam-drone-core::logging` so every service writes the same
//! layout: a stdout layer and a `non_blocking` file layer under `./logs`
//! by default, overridable through `VISION_LOG_DIR` / `log_level`.

use std::sync::Once;

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

static INIT: Once = Once::new();

/// Resolve the log directory: the configured value when set, else `./logs`.
pub fn resolve_log_dir(dir: &str) -> String {
    let dir = dir.trim();
    if dir.is_empty() {
        "./logs".to_string()
    } else {
        dir.to_string()
    }
}

fn level_filter(level: &str) -> &'static str {
    match level.trim().to_ascii_lowercase().as_str() {
        "trace" => "trace",
        "debug" => "debug",
        "warn" => "warn",
        "error" => "error",
        _ => "info",
    }
}

/// Initialize the subscriber (idempotent). Writes to stdout and to
/// `vision-server.YYYY-MM-DD-HH` under `dir`, falling back to `./logs`.
pub fn init(dir: &str, level: &str) {
    INIT.call_once(|| {
        let dir = resolve_log_dir(dir);
        let _ = std::fs::create_dir_all(&dir);

        let file_appender = RollingFileAppender::new(Rotation::HOURLY, &dir, "vision-server");
        let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

        let filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new(level_filter(level)));

        let subscriber = tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(false)
                    .with_file(true)
                    .with_line_number(true)
                    .with_writer(std::io::stdout),
            )
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(false)
                    .with_file(true)
                    .with_line_number(true)
                    .with_writer(non_blocking),
            );

        let _ = subscriber.try_init();
        // The guard must outlive the process or buffered writes are dropped.
        std::mem::forget(guard);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_dir_defaults_to_logs() {
        assert_eq!(resolve_log_dir(""), "./logs");
        assert_eq!(resolve_log_dir("   "), "./logs");
    }

    #[test]
    fn configured_dir_is_used() {
        assert_eq!(resolve_log_dir("../var/log/vision"), "../var/log/vision");
    }

    #[test]
    fn level_filter_recognises_known_levels() {
        assert_eq!(level_filter("DEBUG"), "debug");
        assert_eq!(level_filter("warn"), "warn");
        assert_eq!(level_filter("nonsense"), "info");
    }
}
