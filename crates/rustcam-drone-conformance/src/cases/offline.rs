//! Link loss.

use std::time::Duration;

use crate::case::{Case, Ctx, Outcome, Tier};

/// The platform marks the vehicle offline when the heartbeat stops.
pub const LINK_OFFLINE: Case = Case {
    id: "link.offline",
    title: "心跳中断后平台判离线",
    tier: Tier::Platform,
    requires: &["link.online"],
    // Needs the radio link to be cut on purpose; not automatable on hardware.
    manual_on_hardware: true,
    run: |ctx| Box::pin(run(ctx)),
};

async fn run(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    ctx.expect_offline(Duration::from_secs(30)).await?;
    Ok(Outcome::new())
}
