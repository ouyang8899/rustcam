//! Autopilot flavour of the simulated vehicle.
//!
//! PX4 and ArduPilot differ in mode encoding and in which commands they
//! accept. The encodings themselves live in the contract crate; this module
//! only picks the flavour and adapts it to the simulator's own state machine.

use ::mavlink::dialects::ardupilotmega::{MavAutopilot, MavType};

/// Autopilot flavour to simulate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autopilot {
    Px4,
    ArduPilot,
}

impl Autopilot {
    /// MAVLink autopilot id reported in HEARTBEAT.
    pub fn mav(self) -> MavAutopilot {
        match self {
            Autopilot::Px4 => MavAutopilot::MAV_AUTOPILOT_PX4,
            Autopilot::ArduPilot => MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA,
        }
    }

    /// Parse the CLI / config value.
    pub fn parse(raw: &str) -> anyhow::Result<Autopilot> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "px4" => Ok(Autopilot::Px4),
            "ardupilot" | "apm" => Ok(Autopilot::ArduPilot),
            other => anyhow::bail!("unsupported autopilot `{other}`"),
        }
    }

    /// MAVLink vehicle type reported in HEARTBEAT.
    pub fn vehicle_type(self) -> MavType {
        MavType::MAV_TYPE_QUADROTOR
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_both_flavours() {
        assert_eq!(Autopilot::parse("px4").unwrap(), Autopilot::Px4);
        assert_eq!(Autopilot::parse("PX4").unwrap(), Autopilot::Px4);
        assert_eq!(Autopilot::parse("ardupilot").unwrap(), Autopilot::ArduPilot);
        assert_eq!(Autopilot::parse("apm").unwrap(), Autopilot::ArduPilot);
    }

    #[test]
    fn parse_rejects_unknown_flavour() {
        assert!(Autopilot::parse("dji").is_err());
    }
}
