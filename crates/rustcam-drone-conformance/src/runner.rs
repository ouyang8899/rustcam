//! Case scheduling.

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};

use crate::case::{CaseResult, CaseStatus, Ctx, Outcome};
use crate::config::RunConfig;
use crate::platform::PlatformClient;

/// Runs the case set against one target.
pub struct Runner {
    pub config: RunConfig,
    simulator: Option<Child>,
}

impl Runner {
    /// Prepare the target: start the simulator when the run targets one.
    pub async fn new(config: RunConfig) -> anyhow::Result<Runner> {
        let simulator = match &config.simulator {
            Some(exe) => {
                let child = Command::new(exe)
                    .args(&config.simulator_args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                // Give the simulator a moment to bind its socket.
                tokio::time::sleep(Duration::from_secs(1)).await;
                Some(child)
            }
            None => None,
        };
        Ok(Runner { config, simulator })
    }

    /// Run every case whose prerequisites passed.
    pub async fn run(&mut self) -> anyhow::Result<Vec<CaseResult>> {
        let probe = self.config.fc_probes.first().cloned();
        let mut results: Vec<CaseResult> = Vec::new();
        let mut passed: Vec<String> = Vec::new();

        for case in crate::cases::all() {
            let mut ctx = Ctx {
                platform: PlatformClient::connect(&self.config.platform).await?,
                drone_tag: self.config.drone_tag.clone(),
                timeout: Duration::from_secs(30),
                fc_probe: probe.clone(),
            };

            let blocked = case
                .requires
                .iter()
                .any(|req| !passed.iter().any(|p| p == req));
            let skipped = blocked;
            let manual = !skipped && case.manual_on_hardware && !self.config.is_simulated();

            let (status, detail, observations, duration_ms) = if skipped {
                (
                    CaseStatus::Skipped,
                    "prerequisite case did not pass".to_string(),
                    Vec::new(),
                    0,
                )
            } else if manual {
                (
                    CaseStatus::Manual,
                    "cannot be automated against real hardware".to_string(),
                    Vec::new(),
                    0,
                )
            } else {
                let started = Instant::now();
                let outcome: anyhow::Result<Outcome> = (case.run)(&mut ctx).await;
                let duration_ms = started.elapsed().as_millis() as u64;
                match outcome {
                    Ok(Outcome { observations }) => {
                        (CaseStatus::Passed, String::new(), observations, duration_ms)
                    }
                    Err(e) => (CaseStatus::Failed, e.to_string(), Vec::new(), duration_ms),
                }
            };

            if status == CaseStatus::Passed {
                passed.push(case.id.to_string());
            }
            results.push(CaseResult {
                id: case.id.to_string(),
                title: case.title.to_string(),
                tier: case.tier,
                status,
                detail,
                duration_ms,
                observations,
            });
        }

        // The platform connection is created per case so a broken connection
        // in one case does not poison the next one.
        Ok(results)
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        if let Some(child) = self.simulator.as_mut() {
            let _ = child.start_kill();
        }
    }
}
