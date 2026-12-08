//! Conformance runner.
//!
//! The same case set runs against a simulated vehicle and against real
//! hardware. A run that passes on the simulator and then passes on hardware
//! with the same observations is the evidence that the platform behaves the
//! same way in both.

pub mod assert;
pub mod baseline;
pub mod case;
pub mod cases;
pub mod config;
pub mod platform;
pub mod report;
pub mod runner;
