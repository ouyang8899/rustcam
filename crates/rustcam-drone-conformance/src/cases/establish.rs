//! Link establishment.

use std::time::Duration;

use rustcam_drone_proto::common::Empty;

use crate::case::{Case, Ctx, Outcome, Tier};

/// The platform sees the vehicle online and agrees on its unique id.
pub const LINK_ONLINE: Case = Case {
    id: "link.online",
    title: "平台看到机体在线且唯一标识一致",
    tier: Tier::Platform,
    requires: &[],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run(ctx)),
};

async fn run(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    ctx.expect_online(Duration::from_secs(20)).await?;

    let device = ctx.platform.get_device(&ctx.drone_tag).await?;
    let telemetry = device
        .last_telemetry
        .ok_or_else(|| anyhow::anyhow!("no telemetry for `{}`", ctx.drone_tag))?;

    let registered = registered_unique_id(ctx).await?;
    let reported = telemetry.unique_id.trim();
    if !registered.is_empty() && !reported.is_empty() && registered != reported {
        anyhow::bail!(
            "unique id mismatch: platform registered `{registered}`, vehicle reports `{reported}`"
        );
    }

    Ok(Outcome::new()
        .with(crate::assert::Observation::new("rel_alt", telemetry.rel_alt, "m"))
        .with(crate::assert::Observation::new(
            "unique_id_len",
            reported.len() as f64,
            "",
        )))
}

/// The unique id the platform has registered for the vehicle.
async fn registered_unique_id(ctx: &mut Ctx) -> anyhow::Result<String> {
    let list = ctx
        .platform
        .admin
        .list_drone_profiles(Empty {})
        .await?
        .into_inner();
    Ok(list
        .profiles
        .into_iter()
        .find(|p| p.drone_tag == ctx.drone_tag)
        .map(|p| p.unique_id.trim().to_string())
        .unwrap_or_default())
}
