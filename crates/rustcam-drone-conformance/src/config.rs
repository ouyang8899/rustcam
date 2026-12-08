//! Runner configuration.
//!
//! A run describes what to test against: the platform endpoint, the vehicle
//! to exercise, and optionally the simulator process and the raw MAVLink
//! endpoint used by link-level cases.

use serde::Deserialize;

/// Raw MAVLink endpoint used by link-level cases.
#[derive(Debug, Clone, Deserialize)]
pub struct FcProbeConfig {
    /// MAVLink address, same syntax as the platform's `mavlink_addr`.
    pub addr: String,
    /// 64 hex characters; empty means no signing.
    #[serde(default)]
    pub signing_secret: String,
    /// Signing link id (0..=2); absent means 0.
    #[serde(default)]
    pub signing_link_id: Option<i32>,
}

/// One conformance run.
#[derive(Debug, Clone, Deserialize)]
pub struct RunConfig {
    /// Run name, used in reports.
    pub name: String,
    /// Platform gRPC endpoint, e.g. `http://127.0.0.1:50051`.
    pub platform: String,
    /// Vehicle tag to exercise.
    pub drone_tag: String,
    /// Simulator executable; absent means the target is real hardware.
    #[serde(default)]
    pub simulator: Option<String>,
    /// Extra arguments for the simulator process.
    #[serde(default)]
    pub simulator_args: Vec<String>,
    /// Raw MAVLink endpoints for link-level cases.
    #[serde(default, rename = "fc_probe")]
    pub fc_probes: Vec<FcProbeConfig>,
}

impl RunConfig {
    /// Parse a run configuration from TOML text.
    pub fn from_toml_str(text: &str) -> anyhow::Result<RunConfig> {
        let config: RunConfig = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    /// Load a run configuration from a file.
    pub fn load(path: &str) -> anyhow::Result<RunConfig> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("read run config `{path}`: {e}"))?;
        RunConfig::from_toml_str(&text)
    }

    /// Whether the target is a simulated vehicle.
    pub fn is_simulated(&self) -> bool {
        self.simulator.is_some()
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.name.trim().is_empty() {
            anyhow::bail!("run name must not be empty");
        }
        if self.platform.trim().is_empty() {
            anyhow::bail!("platform endpoint must not be empty");
        }
        if self.drone_tag.trim().is_empty() {
            anyhow::bail!("drone_tag must not be empty");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
name = "px4-sim"
platform = "http://127.0.0.1:50051"
drone_tag = "drone-001"
simulator = "target/debug/rustcam-drone-sim.exe"
simulator_args = ["--addr", "udpout:127.0.0.1:14540"]
"#;

    #[test]
    fn minimal_config_parses() {
        let config = RunConfig::from_toml_str(MINIMAL).unwrap();
        assert_eq!(config.name, "px4-sim");
        assert_eq!(config.drone_tag, "drone-001");
        assert!(config.is_simulated());
        assert_eq!(config.simulator_args.len(), 2);
        assert!(config.fc_probes.is_empty());
    }

    #[test]
    fn live_target_has_no_simulator() {
        let text = r#"
name = "px4-live"
platform = "http://127.0.0.1:50051"
drone_tag = "drone-001"
"#;
        let config = RunConfig::from_toml_str(text).unwrap();
        assert!(!config.is_simulated());
    }

    #[test]
    fn fc_probe_section_parses() {
        let text = format!(
            "{MINIMAL}\n[[fc_probe]]\naddr = \"udpin:0.0.0.0:14550\"\nsigning_secret = \"\"\n"
        );
        let config = RunConfig::from_toml_str(&text).unwrap();
        assert_eq!(config.fc_probes.len(), 1);
        assert_eq!(config.fc_probes[0].addr, "udpin:0.0.0.0:14550");
    }

    #[test]
    fn empty_required_fields_are_rejected() {
        assert!(RunConfig::from_toml_str(
            r#"
name = ""
platform = "http://127.0.0.1:50051"
drone_tag = "drone-001"
"#
        )
        .is_err());
        assert!(RunConfig::from_toml_str(
            r#"
name = "x"
platform = ""
drone_tag = "drone-001"
"#
        )
        .is_err());
        assert!(RunConfig::from_toml_str(
            r#"
name = "x"
platform = "http://127.0.0.1:50051"
drone_tag = ""
"#
        )
        .is_err());
    }
}
