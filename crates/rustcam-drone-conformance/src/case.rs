//! Case model and execution context.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::assert::Observation;
use crate::platform::PlatformClient;

/// Which layer a case exercises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tier {
    /// Driven through the platform's gRPC API.
    Platform,
    /// Driven through a raw MAVLink endpoint.
    Link,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Platform => "platform",
            Tier::Link => "link",
        }
    }
}

/// Status of a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaseStatus {
    Passed,
    Failed,
    /// Conditions for the case were not met on this target.
    Skipped,
    /// Cannot be automated on this target; confirmed by a human.
    Manual,
}

impl CaseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CaseStatus::Passed => "passed",
            CaseStatus::Failed => "failed",
            CaseStatus::Skipped => "skipped",
            CaseStatus::Manual => "manual",
        }
    }
}

/// Values observed while running a case.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub observations: Vec<Observation>,
}

impl Outcome {
    pub fn new() -> Outcome {
        Outcome {
            observations: Vec::new(),
        }
    }

    pub fn with(mut self, observation: Observation) -> Outcome {
        self.observations.push(observation);
        self
    }
}

/// Result of one case.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseResult {
    pub id: String,
    pub title: String,
    pub tier: Tier,
    pub status: CaseStatus,
    pub detail: String,
    pub duration_ms: u64,
    pub observations: Vec<Observation>,
}

/// The body of a case: an async function borrowing the context.
pub type CaseBody = fn(
    &mut Ctx,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Outcome>> + '_>>;

/// A conformance case.
pub struct Case {
    pub id: &'static str,
    pub title: &'static str,
    pub tier: Tier,
    /// Cases that must pass before this one.
    pub requires: &'static [&'static str],
    /// Whether the case cannot be automated against real hardware.
    pub manual_on_hardware: bool,
    pub run: CaseBody,
}

/// Execution context handed to a case.
pub struct Ctx {
    pub platform: PlatformClient,
    pub drone_tag: String,
    /// Default timeout for assertions.
    pub timeout: Duration,
    /// Raw MAVLink endpoint used by link-level cases.
    pub fc_probe: Option<crate::config::FcProbeConfig>,
}

impl Ctx {
    /// Poll telemetry until the expected mode is observed.
    pub async fn expect_mode(&mut self, expected: &str, within: Duration) -> anyhow::Result<()> {
        let deadline = Instant::now() + within;
        let mut last = String::new();
        while Instant::now() < deadline {
            let tag = self.drone_tag.clone();
            if let Some(telemetry) = self.platform.get_telemetry(&tag).await? {
                last = telemetry.mode.clone();
                if last == expected {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        anyhow::bail!("mode is `{last}`, expected `{expected}` within {within:?}")
    }

    /// Poll telemetry until the relative altitude satisfies the predicate.
    pub async fn expect_rel_alt(
        &mut self,
        predicate: impl Fn(f64) -> bool,
        within: Duration,
    ) -> anyhow::Result<()> {
        let deadline = Instant::now() + within;
        let mut last = f64::NAN;
        while Instant::now() < deadline {
            let tag = self.drone_tag.clone();
            if let Some(telemetry) = self.platform.get_telemetry(&tag).await? {
                last = telemetry.rel_alt;
                if predicate(last) {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        anyhow::bail!("rel_alt is `{last}`, predicate not satisfied within {within:?}")
    }

    /// Poll telemetry until the battery drops below the threshold.
    pub async fn expect_battery_below(
        &mut self,
        threshold: f64,
        within: Duration,
    ) -> anyhow::Result<()> {
        let deadline = Instant::now() + within;
        let mut last = f64::NAN;
        while Instant::now() < deadline {
            let tag = self.drone_tag.clone();
            if let Some(telemetry) = self.platform.get_telemetry(&tag).await? {
                last = telemetry.battery_pct;
                if last < threshold {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        anyhow::bail!("battery is `{last}`, expected below `{threshold}` within {within:?}")
    }

    /// Poll until the platform reports the vehicle online.
    pub async fn expect_online(&mut self, within: Duration) -> anyhow::Result<()> {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            let tag = self.drone_tag.clone();
            let device = self.platform.get_device(&tag).await?;
            if device.online {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        anyhow::bail!("vehicle `{}` did not come online within {within:?}", self.drone_tag)
    }

    /// Poll until the platform reports the vehicle offline.
    pub async fn expect_offline(&mut self, within: Duration) -> anyhow::Result<()> {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            let tag = self.drone_tag.clone();
            let device = self.platform.get_device(&tag).await?;
            if !device.online {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        anyhow::bail!(
            "vehicle `{}` stayed online for {within:?}",
            self.drone_tag
        )
    }
}
