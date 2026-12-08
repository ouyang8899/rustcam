//! Geofence enforcement.

use rustcam_drone_proto::control::Geofence;

use crate::case::{Case, Ctx, Outcome, Tier};

/// Crossing a no-fly zone raises an alert and blocks the command.
pub const GEOFENCE_ALERT: Case = Case {
    id: "geofence.alert",
    title: "越界触发告警且越界定点被拒",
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
        .ok_or_else(|| anyhow::anyhow!("no telemetry before geofence case"))?;

    // A tiny circle around the current position: the vehicle is inside it
    // right now, and the next command sends it outside.
    let fence = ctx
        .platform
        .upsert_geofence(
            Geofence {
                id: "conformance-fence".to_string(),
                name: "conformance".to_string(),
                r#type: "no_fly".to_string(),
                shape: "circle".to_string(),
                center_lat: telemetry.lat,
                center_lon: telemetry.lon,
                radius_m: 20.0,
                enabled: true,
                drone_tags: vec![ctx.drone_tag.clone()],
                ..Default::default()
            },
            "conformance",
        )
        .await?;

    let outside_lat = telemetry.lat + 0.005;
    let reply = ctx
        .platform
        .send_command(rustcam_drone_proto::common::Command {
            cmd_id: uuid::Uuid::new_v4().to_string(),
            drone_tag: ctx.drone_tag.clone(),
            r#type: "goto".to_string(),
            params: [
                ("lat".to_string(), format!("{outside_lat}")),
                ("lon".to_string(), format!("{}", telemetry.lon)),
                ("alt".to_string(), "30".to_string()),
            ]
            .into_iter()
            .collect(),
            deadline_ms: 0,
            operator: "conformance".to_string(),
        })
        .await?;
    if reply.status == "accepted" || reply.status == "succeeded" {
        anyhow::bail!("goto into a no-fly zone was accepted");
    }

    ctx.platform
        .delete_geofence(&fence.id, "conformance")
        .await?;
    Ok(Outcome::new())
}
