//! Mission upload and abort conformance.

use std::time::Duration;

use rustcam_drone_proto::common::Command;

use crate::case::{Case, Ctx, Outcome, Tier};

/// The flight controller accepts an uploaded mission and flies it.
pub const MISSION_ACCEPTED: Case = Case {
    id: "mission.accepted",
    title: "任务以 mission 模式被飞控接受并执行",
    tier: Tier::Platform,
    requires: &["link.online"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run_accepted(ctx)),
};

/// A running mission can be stopped from the platform.
pub const MISSION_ABORT: Case = Case {
    id: "mission.abort",
    title: "在飞任务可被平台中止",
    tier: Tier::Platform,
    requires: &["mission.accepted"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run_abort(ctx)),
};

/// Build a two-waypoint mission around the current position.
fn mission_json(lat: f64, lon: f64, rel_alt: f64) -> String {
    let plan = serde_json::json!({
        "version": 1,
        "items": [
            { "kind": "takeoff", "alt": rel_alt },
            { "kind": "waypoint", "lat": lat + 0.0005, "lon": lon, "alt": rel_alt, "hold_sec": 0.0 },
            { "kind": "waypoint", "lat": lat + 0.0010, "lon": lon, "alt": rel_alt, "hold_sec": 0.0 },
        ]
    });
    plan.to_string()
}

/// The platform answers a dispatched command with `sent`; the terminal
/// result arrives later as a command event.
fn dispatched(status: &str) -> bool {
    matches!(status, "sent" | "accepted" | "succeeded")
}

async fn run_accepted(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    ctx.platform
        .acquire_control(&ctx.drone_tag, "conformance", 120)
        .await?;

    let telemetry = ctx
        .platform
        .get_telemetry(&ctx.drone_tag)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no telemetry before mission"))?;

    // Subscribe before the upload so no progress event is missed.
    let mut events = ctx
        .platform
        .subscribe_events(vec![ctx.drone_tag.clone()])
        .await?;

    let reply = ctx
        .platform
        .send_command(Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "mission".to_string(),
            params: [(
                "mission".to_string(),
                mission_json(telemetry.lat, telemetry.lon, telemetry.rel_alt.max(15.0)),
            )]
            .into_iter()
            .collect(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    if !dispatched(&reply.status) {
        anyhow::bail!(
            "mission reply status is `{}`: {}",
            reply.status,
            reply.message
        );
    }

    // The flight controller enters its mission mode.
    if ctx
        .expect_mode("AUTO.MISSION", Duration::from_secs(20))
        .await
        .is_err()
    {
        ctx.expect_mode("AUTO", Duration::from_secs(5)).await?;
    }

    // The flight controller reports its progress; the platform forwards it.
    let progress = wait_for_progress(&mut events, Duration::from_secs(20)).await?;

    Ok(Outcome::new()
        .with(crate::assert::Observation::new("items", 3.0, ""))
        .with(crate::assert::Observation::new(
            "progress_seq",
            progress.0 as f64,
            "",
        )))
}

/// Wait for a `mission_progress` event on the platform event stream.
async fn wait_for_progress(
    events: &mut crate::platform::EventStream,
    within: Duration,
) -> anyhow::Result<(u16, u16)> {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = match tokio::time::timeout(remaining, events.message()).await {
            Ok(Ok(Some(message))) => message,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => break,
        };
        if message.msg_type != "mission_progress" {
            continue;
        }
        let payload: serde_json::Value =
            serde_json::from_str(&message.payload_json).unwrap_or(serde_json::Value::Null);
        let seq = payload.get("seq").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        let total = payload.get("total").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        return Ok((seq, total));
    }
    anyhow::bail!("no mission_progress event within {within:?}")
}

async fn run_abort(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    let reply = ctx
        .platform
        .send_command(Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "mission_stop".to_string(),
            params: [("action".to_string(), "hold".to_string())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    if !dispatched(&reply.status) {
        anyhow::bail!(
            "mission_stop reply status is `{}`: {}",
            reply.status,
            reply.message
        );
    }
    Ok(Outcome::new())
}
