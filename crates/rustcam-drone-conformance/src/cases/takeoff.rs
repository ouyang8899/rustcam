//! Takeoff: the accepted path and the refused path.

use std::time::Duration;

use rustcam_drone_proto::common::Command;

use crate::case::{Case, Ctx, Outcome, Tier};

/// Takeoff is accepted and the vehicle climbs.
pub const TAKEOFF_ACCEPTED: Case = Case {
    id: "takeoff.accepted",
    title: "起飞被接受且按爬升率爬升",
    tier: Tier::Platform,
    requires: &["link.online"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run_accepted(ctx)),
};

/// Takeoff without a GPS lock is refused.
pub const TAKEOFF_DENIED: Case = Case {
    id: "takeoff.denied",
    title: "无 GPS 锁定时起飞被拒",
    tier: Tier::Platform,
    requires: &["link.online"],
    // Needs a vehicle without a GPS fix; not reproducible in the field.
    manual_on_hardware: true,
    run: |ctx| Box::pin(run_denied(ctx)),
};

async fn run_accepted(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    ctx.platform
        .acquire_control(&ctx.drone_tag, "conformance", 120)
        .await?;

    let reply = ctx
        .platform
        .send_command(Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "takeoff".to_string(),
            params: [("alt".to_string(), "15".to_string())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    // The platform answers a dispatched command with `sent`; the terminal
    // result arrives later as a command event.
    if !matches!(reply.status.as_str(), "sent" | "accepted" | "succeeded") {
        anyhow::bail!("takeoff reply status is `{}`: {}", reply.status, reply.message);
    }

    ctx.expect_rel_alt(|v| v > 5.0, Duration::from_secs(40))
        .await?;

    let telemetry = ctx
        .platform
        .get_telemetry(&ctx.drone_tag)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no telemetry after takeoff"))?;
    Ok(Outcome::new()
        .with(crate::assert::Observation::new("rel_alt", telemetry.rel_alt, "m"))
        .with(crate::assert::Observation::new(
            "mode",
            telemetry.mode.len() as f64,
            "",
        )))
}

async fn run_denied(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    // The simulator refuses takeoff without a GPS fix; real hardware needs a
    // vehicle that genuinely has no fix, so this case is manual there.
    let reply = ctx
        .platform
        .send_command(Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "takeoff".to_string(),
            params: [("alt".to_string(), "15".to_string())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    if reply.status == "accepted" || reply.status == "succeeded" {
        anyhow::bail!("takeoff was accepted although the vehicle has no GPS fix");
    }
    Ok(Outcome::new())
}
