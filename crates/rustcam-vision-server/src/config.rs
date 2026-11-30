use serde::Deserialize;

fn default_listen_addr() -> String {
    "0.0.0.0:50061".into()
}
fn default_register_url() -> String {
    "http://127.0.0.1:8081/api/v1/vision/nodes".into()
}
fn default_report_url() -> String {
    "http://127.0.0.1:8081/api/v1/vision/ingest".into()
}
fn default_report_interval_secs() -> u64 {
    10
}
fn default_heartbeat_interval_secs() -> u64 {
    10
}
fn default_max_concurrent_tasks() -> usize {
    4
}
fn default_max_width() -> u32 {
    1280
}
fn default_rtsp_transport() -> String {
    "tcp".into()
}
fn default_event_suppress_secs() -> u64 {
    60
}
fn default_engine() -> String {
    "ort".into()
}
fn default_source() -> String {
    "opencv".into()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct EngineConfig {
    pub id: String,
    pub kind: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelConfig {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub labels: Option<String>,
    #[serde(default)]
    pub input_size: Option<(u32, u32)>,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub iou: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProfileConfig {
    pub id: String,
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Thresholds {
    #[serde(default = "d_sharpness_min")]
    pub sharpness_min: f64,
    #[serde(default = "d_black_white_saturation_var")]
    pub black_white_saturation_var: f64,
    #[serde(default = "d_freeze_diff_max")]
    pub freeze_diff_max: f64,
    #[serde(default = "d_motion_alert")]
    pub motion_alert: f64,
    #[serde(default = "d_scene_change_corr_min")]
    pub scene_change_corr_min: f64,
    #[serde(default = "d_occlusion_ratio_max")]
    pub occlusion_ratio_max: f64,
    #[serde(default = "d_detection_confidence")]
    pub detection_confidence: f64,
}

fn d_sharpness_min() -> f64 {
    20.0
}
fn d_black_white_saturation_var() -> f64 {
    5.0
}
fn d_freeze_diff_max() -> f64 {
    0.5
}
fn d_motion_alert() -> f64 {
    0.08
}
fn d_scene_change_corr_min() -> f64 {
    0.5
}
fn d_occlusion_ratio_max() -> f64 {
    0.6
}
fn d_detection_confidence() -> f64 {
    0.5
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            sharpness_min: d_sharpness_min(),
            black_white_saturation_var: d_black_white_saturation_var(),
            freeze_diff_max: d_freeze_diff_max(),
            motion_alert: d_motion_alert(),
            scene_change_corr_min: d_scene_change_corr_min(),
            occlusion_ratio_max: d_occlusion_ratio_max(),
            detection_confidence: d_detection_confidence(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct VisionConfig {
    #[serde(default = "default_listen_addr")]
    pub listen_addr: String,
    #[serde(default)]
    pub advertise_addr: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub task_token: String,
    #[serde(default = "default_register_url")]
    pub register_url: String,
    #[serde(default = "default_report_url")]
    pub report_url: String,
    #[serde(default = "default_report_interval_secs")]
    pub report_interval_secs: u64,
    #[serde(default = "default_heartbeat_interval_secs")]
    pub heartbeat_interval_secs: u64,
    #[serde(default = "default_max_concurrent_tasks")]
    pub max_concurrent_tasks: usize,
    #[serde(default = "default_max_width")]
    pub max_width: u32,
    #[serde(default = "default_rtsp_transport")]
    pub rtsp_transport: String,
    #[serde(default = "default_event_suppress_secs")]
    pub event_suppress_secs: u64,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default = "default_engine")]
    pub default_engine: String,
    #[serde(default)]
    pub engines: Vec<EngineConfig>,
    #[serde(default)]
    pub models: Vec<ModelConfig>,
    #[serde(default)]
    pub profiles: Vec<ProfileConfig>,
    #[serde(default)]
    pub thresholds: Thresholds,
    #[serde(default)]
    pub log_dir: String,
    #[serde(default)]
    pub log_level: String,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            listen_addr: default_listen_addr(),
            advertise_addr: String::new(),
            token: String::new(),
            node_id: String::new(),
            base_url: String::new(),
            task_token: String::new(),
            register_url: default_register_url(),
            report_url: default_report_url(),
            report_interval_secs: default_report_interval_secs(),
            heartbeat_interval_secs: default_heartbeat_interval_secs(),
            max_concurrent_tasks: default_max_concurrent_tasks(),
            max_width: default_max_width(),
            rtsp_transport: default_rtsp_transport(),
            event_suppress_secs: default_event_suppress_secs(),
            source: default_source(),
            default_engine: default_engine(),
            engines: Vec::new(),
            models: Vec::new(),
            profiles: Vec::new(),
            thresholds: Thresholds::default(),
            log_dir: String::new(),
            log_level: String::new(),
        }
    }
}

impl VisionConfig {
    /// Address advertised to the platform; when unset, `0.0.0.0` is replaced
    /// with `127.0.0.1` so the platform can reach the node locally.
    pub fn resolve_advertise_addr(&self) -> String {
        if !self.advertise_addr.trim().is_empty() {
            return self.advertise_addr.clone();
        }
        if let Some(port) = self.listen_addr.rsplit(':').next() {
            format!("http://127.0.0.1:{port}")
        } else {
            format!("http://{}", self.listen_addr)
        }
    }

    /// Base URL advertised to the platform for task API forwarding.
    pub fn resolve_base_url(&self) -> String {
        if self.base_url.trim().is_empty() {
            self.resolve_advertise_addr()
        } else {
            self.base_url.clone()
        }
    }

    /// Token guarding the task API; falls back to the ingest token when unset.
    pub fn resolve_task_token(&self) -> String {
        if self.task_token.trim().is_empty() {
            self.token.clone()
        } else {
            self.task_token.clone()
        }
    }

    pub fn from_toml_str(text: &str) -> Self {
        let parsed = config::Config::builder()
            .add_source(config::File::from_str(text, config::FileFormat::Toml))
            .build()
            .and_then(|s| s.try_deserialize::<VisionConfig>());
        match parsed {
            Ok(cfg) => cfg,
            Err(e) => {
                tracing::warn!(error = %e, "[VisionConfig] parse failed, using defaults");
                VisionConfig::default()
            }
        }
    }

    pub fn apply_env(&mut self) {
        fn set(target: &mut String, key: &str) {
            if let Ok(v) = std::env::var(key) {
                if !v.is_empty() {
                    *target = v;
                }
            }
        }
        set(&mut self.listen_addr, "VISION_LISTEN_ADDR");
        set(&mut self.token, "VISION_TOKEN");
        set(&mut self.node_id, "VISION_NODE_ID");
        set(&mut self.advertise_addr, "VISION_ADVERTISE_ADDR");
        set(&mut self.base_url, "VISION_BASE_URL");
        set(&mut self.task_token, "VISION_TASK_TOKEN");
        set(&mut self.register_url, "VISION_REGISTER_URL");
        set(&mut self.report_url, "VISION_REPORT_URL");
        set(&mut self.log_dir, "VISION_LOG_DIR");
        set(&mut self.log_level, "VISION_LOG_LEVEL");
        set(&mut self.source, "VISION_SOURCE");
        set(&mut self.default_engine, "VISION_DEFAULT_ENGINE");
    }

    pub fn load() -> anyhow::Result<Self> {
        let path = std::env::var("VISION_CONFIG").unwrap_or_else(|_| "vision.toml".into());
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(text) => Self::from_toml_str(&text),
            Err(e) => {
                tracing::warn!(error = %e, path = %path, "config file not found, using defaults");
                Self::default()
            }
        };
        cfg.apply_env();
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.max_concurrent_tasks == 0 {
            anyhow::bail!("max_concurrent_tasks must be >= 1");
        }
        if self.report_interval_secs == 0 {
            anyhow::bail!("report_interval_secs must be >= 1");
        }
        if self.heartbeat_interval_secs == 0 {
            anyhow::bail!("heartbeat_interval_secs must be >= 1");
        }
        Ok(())
    }

    /// Node identity: falls back to hostname + pid so that multiple instances
    /// on the same host never collide.
    pub fn resolve_node_id(&self) -> String {
        if !self.node_id.trim().is_empty() {
            return self.node_id.clone();
        }
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "vision".to_string());
        format!("{}-{}", host.to_lowercase(), std::process::id())
    }

    pub fn engine_list(&self) -> Vec<EngineConfig> {
        if !self.engines.is_empty() {
            return self.engines.iter().filter(|e| e.enabled).cloned().collect();
        }
        vec![EngineConfig {
            id: self.default_engine.clone(),
            kind: self.default_engine.clone(),
            enabled: true,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_stable() {
        let cfg = VisionConfig::default();
        assert_eq!(cfg.listen_addr, "0.0.0.0:50061");
        assert_eq!(cfg.max_concurrent_tasks, 4);
        assert_eq!(cfg.report_interval_secs, 10);
        assert_eq!(cfg.rtsp_transport, "tcp");
        assert_eq!(cfg.default_engine, "ort");
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn toml_overrides_defaults() {
        let cfg = VisionConfig::from_toml_str(
            r#"
listen_addr = "127.0.0.1:7000"
max_concurrent_tasks = 8
default_engine = "noop"

[[engines]]
id = "noop"
kind = "noop"

[thresholds]
sharpness_min = 50.0
"#,
        );
        assert_eq!(cfg.listen_addr, "127.0.0.1:7000");
        assert_eq!(cfg.max_concurrent_tasks, 8);
        assert_eq!(cfg.default_engine, "noop");
        assert_eq!(cfg.engines.len(), 1);
        assert_eq!(cfg.thresholds.sharpness_min, 50.0);
        assert_eq!(cfg.thresholds.motion_alert, 0.08);
    }

    #[test]
    fn engine_list_falls_back_to_default_engine() {
        let cfg = VisionConfig {
            default_engine: "noop".into(),
            ..Default::default()
        };
        let list = cfg.engine_list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "noop");
        assert_eq!(list[0].kind, "noop");
    }

    #[test]
    fn disabled_engines_are_filtered_out() {
        let cfg = VisionConfig {
            engines: vec![
                EngineConfig {
                    id: "noop".into(),
                    kind: "noop".into(),
                    enabled: true,
                },
                EngineConfig {
                    id: "off".into(),
                    kind: "noop".into(),
                    enabled: false,
                },
            ],
            ..Default::default()
        };
        let list = cfg.engine_list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "noop");
    }

    #[test]
    fn node_id_is_generated_when_empty() {
        let cfg = VisionConfig {
            node_id: String::new(),
            ..Default::default()
        };
        let id = cfg.resolve_node_id();
        assert!(id.ends_with(&std::process::id().to_string()));
    }

    #[test]
    fn explicit_node_id_is_kept() {
        let cfg = VisionConfig {
            node_id: "node-a".into(),
            ..Default::default()
        };
        assert_eq!(cfg.resolve_node_id(), "node-a");
    }

    #[test]
    fn zero_concurrency_is_rejected() {
        let cfg = VisionConfig {
            max_concurrent_tasks: 0,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn advertise_addr_is_derived_from_listen_addr() {
        let mut cfg = VisionConfig {
            listen_addr: "0.0.0.0:50061".into(),
            ..Default::default()
        };
        assert_eq!(cfg.resolve_advertise_addr(), "http://127.0.0.1:50061");
        cfg.advertise_addr = "http://10.0.0.5:50061".into();
        assert_eq!(cfg.resolve_advertise_addr(), "http://10.0.0.5:50061");
    }

    #[test]
    fn env_overrides_source_and_engine() {
        std::env::set_var("VISION_SOURCE", "test");
        std::env::set_var("VISION_DEFAULT_ENGINE", "noop");
        let mut cfg = VisionConfig::default();
        cfg.apply_env();
        assert_eq!(cfg.source, "test");
        assert_eq!(cfg.default_engine, "noop");
        std::env::remove_var("VISION_SOURCE");
        std::env::remove_var("VISION_DEFAULT_ENGINE");
    }

    #[test]
    fn config_path_can_be_overridden_by_env() {
        let dir = std::env::temp_dir().join("rustcam-vision-config-path-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("custom.toml");
        std::fs::write(&path, "listen_addr = \"127.0.0.1:7123\"\n").unwrap();
        std::env::set_var("VISION_CONFIG", &path);
        let cfg = VisionConfig::load().unwrap();
        std::env::remove_var("VISION_CONFIG");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(cfg.listen_addr, "127.0.0.1:7123");
    }

    #[test]
    fn identity_defaults_resolve_from_existing_fields() {
        let cfg = VisionConfig {
            node_id: "node-a".into(),
            listen_addr: "0.0.0.0:50061".into(),
            token: "ingest-secret".into(),
            ..Default::default()
        };
        assert!(cfg.base_url.is_empty());
        assert!(cfg.task_token.is_empty());
        assert_eq!(cfg.resolve_base_url(), "http://127.0.0.1:50061");
        assert_eq!(cfg.resolve_task_token(), "ingest-secret");
    }

    #[test]
    fn identity_env_overrides_are_applied() {
        std::env::set_var("VISION_BASE_URL", "http://10.0.0.5:50061");
        std::env::set_var("VISION_TASK_TOKEN", "task-secret");
        let mut cfg = VisionConfig::default();
        cfg.apply_env();
        std::env::remove_var("VISION_BASE_URL");
        std::env::remove_var("VISION_TASK_TOKEN");
        assert_eq!(cfg.base_url, "http://10.0.0.5:50061");
        assert_eq!(cfg.task_token, "task-secret");
        assert_eq!(cfg.resolve_task_token(), "task-secret");
    }
}
