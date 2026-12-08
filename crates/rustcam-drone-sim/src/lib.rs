//! MAVLink vehicle simulator.
//!
//! The simulator exposes the same MAVLink surface as a real flight
//! controller so that the platform adapter cannot tell the two apart. Its
//! behaviour is driven by the shared contract in `rustcam-drone-fc`, never by
//! the adapter's implementation.

#![allow(deprecated)] // The simulator must speak SET_MODE / DO_MOUNT_CONTROL and other legacy commands.

pub mod dynamics;
pub mod link;
pub mod preflight;
pub mod profile;
pub mod scenario;
pub mod vehicle;

use rustcam_drone_fc::link::LinkConfig;

/// Runtime options of the simulator.
#[derive(Debug, Clone)]
pub struct SimulatorOptions {
    pub addr: String,
    pub autopilot: profile::Autopilot,
    pub lat: f64,
    pub lon: f64,
    pub uid: u64,
    pub sysid: u32,
    /// Assigned MAVLink version and signing parameters.
    pub link: LinkConfig,
    /// Scenario override; command line arguments win over its values.
    pub scenario: Option<scenario::Scenario>,
}

/// Run the simulator until the link ends.
pub async fn run(options: SimulatorOptions) -> anyhow::Result<()> {
    vehicle::run_link(options).await
}
