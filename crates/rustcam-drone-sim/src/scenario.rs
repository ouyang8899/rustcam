//! Scenario configuration.
//!
//! A scenario describes the simulated vehicle: which autopilot it pretends to
//! be, where it starts, how it flies and which faults are injected. Keeping it
//! in a file makes a failing run reproducible.

use serde::Deserialize;

use crate::dynamics::MotionLimits;
use crate::profile::Autopilot;
use rustcam_drone_fc::link::LinkConfig;

/// Vehicle identity.
#[derive(Debug, Clone, Deserialize)]
pub struct VehicleSection {
    /// `px4` or `ardupilot`.
    pub autopilot: String,
    /// MAVLink vehicle type name; only `quadrotor` is supported today.
    #[serde(default = "default_vehicle_type")]
    pub r#type: String,
    /// Unique id reported in `AUTOPILOT_VERSION.uid`, lowercase hex.
    pub uid: String,
    /// MAVLink system id used for outbound addressing.
    #[serde(default = "default_sysid")]
    pub sysid: u32,
}

fn default_vehicle_type() -> String {
    "quadrotor".to_string()
}

fn default_sysid() -> u32 {
    1
}

/// Starting position.
#[derive(Debug, Clone, Deserialize)]
pub struct PositionSection {
    pub lat: f64,
    pub lon: f64,
    #[serde(default = "default_home_alt")]
    pub home_alt: f64,
}

fn default_home_alt() -> f64 {
    30.0
}

/// Flight dynamics and energy budget.
#[derive(Debug, Clone, Deserialize)]
pub struct FlightSection {
    #[serde(default = "default_max_climb_rate")]
    pub max_climb_rate: f64,
    #[serde(default = "default_max_speed")]
    pub max_speed: f64,
    #[serde(default = "default_battery_capacity")]
    pub battery_capacity: f64,
    #[serde(default = "default_battery_drain")]
    pub battery_drain: f64,
    /// Battery percentage below which the failsafe triggers.
    #[serde(default = "default_battery_failsafe")]
    pub battery_failsafe: f64,
    /// Initial GPS fix quality: 0 = none, 1 = 2D, 2 = 3D, 3 = DGPS.
    #[serde(default = "default_gps_fix")]
    pub gps_fix: u8,
}

fn default_max_climb_rate() -> f64 {
    2.5
}
fn default_max_speed() -> f64 {
    8.0
}
fn default_battery_capacity() -> f64 {
    96.0
}
fn default_battery_drain() -> f64 {
    0.02
}
fn default_battery_failsafe() -> f64 {
    20.0
}
fn default_gps_fix() -> u8 {
    3
}

impl Default for FlightSection {
    fn default() -> Self {
        FlightSection {
            max_climb_rate: default_max_climb_rate(),
            max_speed: default_max_speed(),
            battery_capacity: default_battery_capacity(),
            battery_drain: default_battery_drain(),
            battery_failsafe: default_battery_failsafe(),
            gps_fix: default_gps_fix(),
        }
    }
}

/// Link protocol parameters.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct LinkSection {
    /// `1` or `2`; absent means MAVLink 2.
    pub mavlink_version: Option<i32>,
    /// 64 hex characters; empty means no signing.
    #[serde(default)]
    pub signing_secret: String,
    /// Signing link id (0..=2); absent means 0.
    #[serde(default)]
    pub signing_link_id: Option<i32>,
    /// Whether unsigned frames are accepted.
    #[serde(default)]
    pub allow_unsigned: Option<bool>,
}

/// Fault injection schedule.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct FaultsSection {
    /// Seconds after start at which GPS is lost; 0 disables.
    #[serde(default)]
    pub gps_loss_at: u64,
    /// Seconds after start at which the link is dropped; 0 disables.
    #[serde(default)]
    pub link_drop_at: u64,
}

/// A complete scenario.
#[derive(Debug, Clone, Deserialize)]
pub struct Scenario {
    pub vehicle: VehicleSection,
    pub position: PositionSection,
    #[serde(default)]
    pub flight: FlightSection,
    #[serde(default)]
    pub link: LinkSection,
    #[serde(default)]
    pub faults: FaultsSection,
}

impl Scenario {
    /// Parse a scenario from TOML text.
    pub fn from_toml_str(text: &str) -> anyhow::Result<Scenario> {
        let scenario: Scenario = toml::from_str(text)?;
        scenario.validate()?;
        Ok(scenario)
    }

    /// Load a scenario from a file.
    pub fn load(path: &str) -> anyhow::Result<Scenario> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("read scenario `{path}`: {e}"))?;
        Scenario::from_toml_str(&text)
    }

    /// Autopilot flavour.
    pub fn autopilot(&self) -> anyhow::Result<Autopilot> {
        Autopilot::parse(&self.vehicle.autopilot)
    }

    /// Motion limits derived from the flight section.
    pub fn motion_limits(&self) -> MotionLimits {
        MotionLimits {
            max_climb_rate: self.flight.max_climb_rate,
            max_speed: self.flight.max_speed,
            ..MotionLimits::default()
        }
    }

    /// Protocol parameters for the simulated link.
    pub fn link_config(&self) -> anyhow::Result<LinkConfig> {
        let signing_link_id = u8::try_from(self.link.signing_link_id.unwrap_or(0))
            .map_err(|_| anyhow::anyhow!("invalid signing_link_id in [link] section"))?;
        LinkConfig::from_assignment(
            self.link.mavlink_version.unwrap_or(2),
            &self.link.signing_secret,
            signing_link_id,
            self.link.allow_unsigned.unwrap_or(true),
        )
    }

    /// Fault injection times in seconds since start.
    pub fn fault_times(&self) -> (Option<f64>, Option<f64>) {
        let gps = if self.faults.gps_loss_at == 0 {
            None
        } else {
            Some(self.faults.gps_loss_at as f64)
        };
        let link = if self.faults.link_drop_at == 0 {
            None
        } else {
            Some(self.faults.link_drop_at as f64)
        };
        (gps, link)
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.vehicle.r#type != "quadrotor" {
            anyhow::bail!(
                "unsupported vehicle type `{}` (only quadrotor is supported)",
                self.vehicle.r#type
            );
        }
        if !(-90.0..=90.0).contains(&self.position.lat) {
            anyhow::bail!("scenario lat {} is out of range", self.position.lat);
        }
        if !(-180.0..=180.0).contains(&self.position.lon) {
            anyhow::bail!("scenario lon {} is out of range", self.position.lon);
        }
        if self.flight.battery_failsafe >= self.flight.battery_capacity {
            anyhow::bail!("battery_failsafe must be below battery_capacity");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
[vehicle]
autopilot = "px4"
uid = "0011223344556677"

[position]
lat = 31.2304
lon = 121.4737
"#;

    #[test]
    fn minimal_scenario_parses_with_defaults() {
        let scenario = Scenario::from_toml_str(MINIMAL).unwrap();
        assert_eq!(scenario.vehicle.autopilot, "px4");
        assert_eq!(scenario.vehicle.sysid, 1);
        assert_eq!(scenario.position.home_alt, 30.0);
        assert_eq!(scenario.flight.max_climb_rate, 2.5);
        assert_eq!(scenario.flight.gps_fix, 3);
        assert!(scenario.faults.gps_loss_at == 0);
    }

    #[test]
    fn autopilot_is_parsed() {
        let scenario = Scenario::from_toml_str(MINIMAL).unwrap();
        assert_eq!(scenario.autopilot().unwrap(), Autopilot::Px4);
    }

    #[test]
    fn unsupported_vehicle_type_is_rejected() {
        let text = format!("{MINIMAL}\n");
        let text = text.replace(
            "autopilot = \"px4\"",
            "autopilot = \"px4\"\ntype = \"quadrotor\"",
        );
        let bad = text.replace("type = \"quadrotor\"", "type = \"fixedwing\"");
        assert!(Scenario::from_toml_str(&bad).is_err());
    }

    #[test]
    fn out_of_range_position_is_rejected() {
        let bad = MINIMAL.replace("lat = 31.2304", "lat = 999.0");
        assert!(Scenario::from_toml_str(&bad).is_err());
    }

    #[test]
    fn failsafe_above_capacity_is_rejected() {
        let text = format!(
            "{MINIMAL}\n[flight]\nbattery_capacity = 50.0\nbattery_failsafe = 60.0\n"
        );
        assert!(Scenario::from_toml_str(&text).is_err());
    }

    #[test]
    fn motion_limits_come_from_the_flight_section() {
        let text = format!("{MINIMAL}\n[flight]\nmax_climb_rate = 4.0\nmax_speed = 12.0\n");
        let scenario = Scenario::from_toml_str(&text).unwrap();
        let limits = scenario.motion_limits();
        assert_eq!(limits.max_climb_rate, 4.0);
        assert_eq!(limits.max_speed, 12.0);
    }

    #[test]
    fn link_section_produces_a_link_config() {
        let text = format!(
            "{MINIMAL}\n[link]\nmavlink_version = 1\nsigning_secret = \"\"\nallow_unsigned = true\n"
        );
        let scenario = Scenario::from_toml_str(&text).unwrap();
        let link = scenario.link_config().unwrap();
        assert_eq!(link.version, Some(::mavlink::MavlinkVersion::V1));
        assert!(link.signing.is_none());
    }
}
