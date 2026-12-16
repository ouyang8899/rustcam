//! Landing.

use std::time::Duration;

use rustcam_drone_proto::common::Command;

use crate::case::{Case, Ctx, Outcome, Tier};

/// The vehicle lands and reports being on the ground.
pub const LAND_GROUND: Case = Case {
    id: "land.ground",
    title: "降落：高度归零并落在地面上",
    tier: Tier::Platform,
    requires: &["takeoff.accepted"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run(ctx)),
};

async fn run(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    let reply = ctx
        .platform
        .send_command(Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "land".to_string(),
            params: Default::default(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    // The platform answers a dispatched command with `sent`; the terminal
    // result arrives later as a command event.
    if !matches!(reply.status.as_str(), "sent" | "accepted" | "succeeded") {
        anyhow::bail!("land reply status is `{}`: {}", reply.status, reply.message);
    }
    ctx.expect_rel_alt(|v| v <= 1.0, Duration::from_secs(90))
        .await?;
    let telemetry = ctx
        .platform
        .get_telemetry(&ctx.drone_tag)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no telemetry after land"))?;
    Ok(Outcome::new().with(crate::assert::Observation::new(
        "rel_alt",
        telemetry.rel_alt,
        "m",
    )))
}
