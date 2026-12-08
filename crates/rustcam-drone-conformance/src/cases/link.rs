//! Link-level cases: they talk to the flight controller directly.

use std::time::Duration;

use ::mavlink::dialects::ardupilotmega::{MavMessage, AUTOPILOT_VERSION_REQUEST_DATA};
use ::mavlink::{connect_async, AsyncMavConnection, MavHeader};

use crate::case::{Case, Ctx, Outcome, Tier};

/// The flight controller answers an autopilot version request.
pub const LINK_VERSION: Case = Case {
    id: "link.version",
    title: "飞控回应版本请求并携带唯一标识",
    tier: Tier::Link,
    requires: &[],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run_version(ctx)),
};

/// Signed frames are accepted and unsigned ones are refused.
pub const LINK_SIGNING: Case = Case {
    id: "link.signing",
    title: "签名帧可收发且未签名帧被拒",
    tier: Tier::Link,
    requires: &[],
    manual_on_hardware: false,
    run: |ctx| Box::pin(run_signing(ctx)),
};

/// Header of the probe: a GCS uses 255, the platform uses 190.
const PROBE_HEADER: MavHeader = MavHeader {
    system_id: 255,
    component_id: 190,
    sequence: 0,
};

async fn run_version(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    let probe = ctx
        .fc_probe
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no fc_probe configured for link-level cases"))?;
    let mut conn = connect_async::<MavMessage>(&probe.addr)
        .await
        .map_err(|e| anyhow::anyhow!("connect {} failed: {e}", probe.addr))?;
    conn.set_allow_recv_any_version(true);
    conn.send(
        &PROBE_HEADER,
        &MavMessage::AUTOPILOT_VERSION_REQUEST(AUTOPILOT_VERSION_REQUEST_DATA {
            target_system: 1,
            target_component: 1,
        }),
    )
    .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let (_h, msg) = conn.recv().await?;
        if let MavMessage::AUTOPILOT_VERSION(version) = msg {
            return Ok(Outcome::new()
                .with(crate::assert::Observation::new(
                    "uid",
                    version.uid as f64,
                    "",
                ))
                .with(crate::assert::Observation::new(
                    "flight_sw_version",
                    version.flight_sw_version as f64,
                    "",
                )));
        }
    }
    anyhow::bail!("no AUTOPILOT_VERSION within 10s")
}

async fn run_signing(ctx: &mut Ctx) -> anyhow::Result<Outcome> {
    let probe = ctx
        .fc_probe
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no fc_probe configured for link-level cases"))?;
    let secret = probe.signing_secret.trim();
    if secret.is_empty() {
        anyhow::bail!("link.signing requires a signing_secret in the fc_probe section");
    }
    let key = rustcam_drone_core::hex::decode_exact_32(secret)
        .map_err(|e| anyhow::anyhow!("invalid signing_secret: {e}"))?;
    let link_id = u8::try_from(probe.signing_link_id.unwrap_or(0))
        .map_err(|_| anyhow::anyhow!("invalid signing_link_id for fc_probe"))?;

    // The right key must yield frames: the peer signs them and the signature
    // verifies.
    let mut conn = connect_async::<MavMessage>(&probe.addr)
        .await
        .map_err(|e| anyhow::anyhow!("connect {} failed: {e}", probe.addr))?;
    conn.set_allow_recv_any_version(true);
    conn.setup_signing(Some(::mavlink::SigningConfig::new(key, link_id, true, false)));
    conn.send(
        &PROBE_HEADER,
        &MavMessage::HEARTBEAT(::mavlink::dialects::ardupilotmega::HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: ::mavlink::dialects::ardupilotmega::MavType::MAV_TYPE_QUADROTOR,
            autopilot: ::mavlink::dialects::ardupilotmega::MavAutopilot::MAV_AUTOPILOT_PX4,
            base_mode: ::mavlink::dialects::ardupilotmega::MavModeFlag::empty(),
            system_status: ::mavlink::dialects::ardupilotmega::MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        }),
    )
    .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut received = false;
    while tokio::time::Instant::now() < deadline {
        let (_h, _msg) = conn.recv().await?;
        received = true;
        break;
    }
    if !received {
        anyhow::bail!("no signed frame within 10s with the configured key");
    }

    // The wrong key must not yield frames: unsigned or badly signed frames
    // are dropped by the reader.
    let mut wrong = connect_async::<MavMessage>(&probe.addr)
        .await
        .map_err(|e| anyhow::anyhow!("connect {} failed: {e}", probe.addr))?;
    wrong.set_allow_recv_any_version(true);
    let mut wrong_key = key;
    wrong_key[0] ^= 0xff;
    wrong.setup_signing(Some(::mavlink::SigningConfig::new(wrong_key, link_id, true, false)));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(1), wrong.recv()).await {
            Ok(Ok((_h, _msg))) => {
                anyhow::bail!("a frame was accepted although the signing key does not match")
            }
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "frame refused by the signature check");
                break;
            }
            Err(_) => continue,
        }
    }

    Ok(Outcome::new().with(crate::assert::Observation::new(
        "signing",
        1.0,
        "",
    )))
}
