//! Control lease behaviour.

use crate::case::{Case, Ctx, Outcome, Tier};

/// The lease can be taken, renewed and released.
pub const CONTROL_LEASE: Case = Case {
    id: "control.lease",
    title: "控制权可获取、续租与释放",
    tier: Tier::Platform,
    requires: &["link.online"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run(ctx)),
};

async fn run(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    ctx.platform
        .acquire_control(&ctx.drone_tag, "conformance-a", 30)
        .await?;
    let state = ctx.platform.get_control_state(&ctx.drone_tag).await?;
    if !state.held {
        anyhow::bail!("control state reports no holder after acquire");
    }
    ctx.platform
        .release_control(&ctx.drone_tag, "conformance-a")
        .await?;
    let state = ctx.platform.get_control_state(&ctx.drone_tag).await?;
    if state.held {
        anyhow::bail!("control state still reports a holder after release");
    }
    Ok(Outcome::new())
}

/// The handover negotiation follows the operator-control contract.
///
/// A holder that forbids takeover turns a second request into a negotiation
/// instead of a transfer; the holder decides, and `yield` hands the lease over.
pub const CONTROL_TAKEOVER: Case = Case {
    id: "control.takeover",
    title: "控制权接管位与交接协商",
    tier: Tier::Platform,
    requires: &["link.online"],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run_takeover(ctx)),
};

async fn run_takeover(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    // 持有者声明禁止自动接管。
    let lease = ctx
        .platform
        .acquire_control_with_takeover(&ctx.drone_tag, "conformance-a", 30, false)
        .await?;
    if !lease.granted {
        anyhow::bail!("control lease not granted: {}", lease.reason);
    }

    // 他人申请不得直接夺走控制权，只能转入协商。
    let denied = ctx
        .platform
        .acquire_control_with_takeover(&ctx.drone_tag, "conformance-b", 30, true)
        .await?;
    if denied.granted {
        anyhow::bail!("takeover bit must block an automatic handover");
    }

    // 交接请求对持有人可见。
    let state = ctx.platform.get_control_state(&ctx.drone_tag).await?;
    let pending = state
        .pending
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no pending handover request is visible"))?;
    if pending.requester != "conformance-b" {
        anyhow::bail!(
            "pending requester is `{}`, expected `conformance-b`",
            pending.requester
        );
    }

    // 持有人让出 → 控制权移交请求人。
    let handover = ctx
        .platform
        .respond_takeover(&ctx.drone_tag, "conformance-a", "yield")
        .await?;
    if !handover.granted {
        anyhow::bail!("handover was not granted: {}", handover.reason);
    }
    let state = ctx.platform.get_control_state(&ctx.drone_tag).await?;
    let holder = state
        .lease
        .as_ref()
        .map(|l| l.holder.clone())
        .unwrap_or_default();
    if holder != "conformance-b" {
        anyhow::bail!("control holder is `{holder}`, expected `conformance-b`");
    }

    ctx.platform
        .release_control(&ctx.drone_tag, "conformance-b")
        .await?;
    Ok(Outcome::new())
}
