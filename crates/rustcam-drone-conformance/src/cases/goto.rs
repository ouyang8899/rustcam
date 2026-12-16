//! Position command semantics.

use std::time::Duration;

use rustcam_drone_proto::common::Command;

use crate::case::{Case, Ctx, Outcome, Tier};

/// The vehicle reaches the requested position and altitude.
pub const GOTO_SEMANTICS: Case = Case {
    id: "goto.semantics",
    title: "定点指令的高度语义与到位判定正确",
    tier: Tier::Platform,
    requires: &["takeoff.accepted"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run(ctx)),
};

async fn run(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    let telemetry = ctx
        .platform
        .get_telemetry(&ctx.drone_tag)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no telemetry before goto"))?;
    // Offset by roughly 50 m north of the current position so the vehicle has
    // to move; the exact target is irrelevant, the semantics are.
    let target_lat = telemetry.lat + 0.0005;
    let target_lon = telemetry.lon;
    let target_rel_alt = telemetry.rel_alt + 5.0;

    let reply = ctx
        .platform
        .send_command(Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "goto".to_string(),
            params: [
                ("lat".to_string(), format!("{target_lat}")),
                ("lon".to_string(), format!("{target_lon}")),
                ("alt".to_string(), format!("{target_rel_alt}")),
            ]
            .into_iter()
            .collect(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    // The platform answers a dispatched command with `sent`; the terminal
    // result arrives later as a command event.
    if !matches!(reply.status.as_str(), "sent" | "accepted" | "succeeded") {
        anyhow::bail!("goto reply status is `{}`: {}", reply.status, reply.message);
    }

    ctx.expect_rel_alt(
        |v| (v - target_rel_alt).abs() < 3.0,
        Duration::from_secs(60),
    )
    .await?;

    let telemetry = ctx
        .platform
        .get_telemetry(&ctx.drone_tag)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no telemetry after goto"))?;
    let lat_error = (telemetry.lat - target_lat).abs();
    Ok(Outcome::new()
        .with(crate::assert::Observation::new("rel_alt", telemetry.rel_alt, "m"))
        .with(crate::assert::Observation::new(
            "lat_error",
            lat_error * 111_320.0,
            "m",
        )))
}
