//! Battery failsafe.

use std::time::Duration;

use crate::case::{Case, Ctx, Outcome, Tier};

/// A low battery triggers the failsafe and the vehicle returns home.
pub const BATTERY_FAILSAFE: Case = Case {
    id: "failsafe.battery",
    title: "低电量触发 failsafe 并自动返航",
    tier: Tier::Platform,
    requires: &["takeoff.accepted"],
    // Needs a vehicle whose battery can be driven low on purpose.
    manual_on_hardware: true,
    run: |ctx| Box::pin(run(ctx)),
};

async fn run(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    ctx.expect_battery_below(30.0, Duration::from_secs(120))
        .await?;
    let telemetry = ctx
        .platform
        .get_telemetry(&ctx.drone_tag)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no telemetry during failsafe"))?;
    Ok(Outcome::new().with(crate::assert::Observation::new(
        "battery_pct",
        telemetry.battery_pct,
        "%",
    )))
}
