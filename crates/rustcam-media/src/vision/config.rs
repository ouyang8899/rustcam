use serde::{Deserialize, Serialize};

fn default_heartbeat_interval_secs() -> u64 {
    10
}
fn default_heartbeat_timeout_secs() -> u64 {
    30
}
fn default_max_concurrent_tasks() -> usize {
    4
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VisionConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub ingest_token: String,
    #[serde(default = "default_heartbeat_interval_secs")]
    pub node_heartbeat_interval_secs: u64,
    #[serde(default = "default_heartbeat_timeout_secs")]
    pub node_heartbeat_timeout_secs: u64,
    #[serde(default = "default_max_concurrent_tasks")]
    pub max_concurrent_tasks: usize,
    #[serde(default)]
    pub token_master_key: String,
}

impl VisionConfig {
    /// Reads the at-rest encryption key from the environment when configured.
    pub fn apply_env(&mut self) {
        if let Ok(value) = std::env::var("VISION_TOKEN_MASTER_KEY") {
            let value = value.trim().to_string();
            if !value.is_empty() {
                self.token_master_key = value;
            }
        }
    }

    /// Rejects a malformed master key at startup.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.token_master_key.trim().is_empty() {
            return Ok(());
        }
        crate::vision::secret::SecretBox::from_hex(&self.token_master_key)
            .map_err(|e| anyhow::anyhow!("VISION_TOKEN_MASTER_KEY invalid: {e}"))?;
        Ok(())
    }
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ingest_token: String::new(),
            node_heartbeat_interval_secs: default_heartbeat_interval_secs(),
            node_heartbeat_timeout_secs: default_heartbeat_timeout_secs(),
            max_concurrent_tasks: default_max_concurrent_tasks(),
            token_master_key: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_disable_auto_dispatch() {
        let cfg = VisionConfig::default();
        assert!(!cfg.enabled);
        assert!(cfg.ingest_token.is_empty());
        assert_eq!(cfg.node_heartbeat_interval_secs, 10);
        assert_eq!(cfg.node_heartbeat_timeout_secs, 30);
    }

    #[test]
    fn master_key_is_default_empty_and_env_overridable() {
        let mut cfg = VisionConfig::default();
        assert_eq!(cfg.token_master_key, "");
        std::env::set_var("VISION_TOKEN_MASTER_KEY", "ab".repeat(32));
        cfg.apply_env();
        std::env::remove_var("VISION_TOKEN_MASTER_KEY");
        assert_eq!(cfg.token_master_key, "ab".repeat(32));
        assert!(cfg.validate().is_ok());
        cfg.token_master_key = "00".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn toml_section_parses() {
        let cfg: VisionConfig = toml::from_str(
            r#"
enabled = true
ingest_token = "abc"
node_heartbeat_interval_secs = 5
"#,
        )
        .unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.ingest_token, "abc");
        assert_eq!(cfg.node_heartbeat_interval_secs, 5);
        assert_eq!(cfg.node_heartbeat_timeout_secs, 30);
    }
}
