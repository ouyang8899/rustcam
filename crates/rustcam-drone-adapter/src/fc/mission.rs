//! Mission upload: translate a platform mission plan into MAVLink items.
//!
//! The flight controller drives the upload: after `MISSION_COUNT` it asks for
//! every item with `MISSION_REQUEST_INT`, and answers the last one with
//! `MISSION_ACK`. Pushing items without waiting for the request would be
//! dropped as out-of-sequence by both PX4 and ArduPilot.

use ::mavlink::dialects::ardupilotmega::{
    MavCmd, MavFrame, MavMessage, MavMissionResult, MavType, FENCE_POINT_DATA, MISSION_COUNT_DATA,
    MISSION_ITEM_INT_DATA,
};
use rustcam_drone_core::command::status;
use rustcam_drone_core::mission::{MissionItem, MissionPlan, OnboardFence};
use rustcam_drone_fc::profile::{
    ardupilot_guided_mode, AutopilotKind, PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_LOITER,
    PX4_SUB_MODE_AUTO_MISSION,
};
use rustcam_drone_proto::common as proto;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

use tokio::sync::watch;

use super::command::{self, Home, PlanError};

/// Frame used for every waypoint: altitude relative to the take-off point.
///
/// `MAV_FRAME_GLOBAL_RELATIVE_ALT_INT` is deprecated by MAVLink in favour of
/// `MAV_FRAME_GLOBAL_RELATIVE_ALT`, but the older value is what PX4 1.14 and
/// ArduPilot 4.x expect in `MISSION_ITEM_INT`, so the deprecated frame stays.
#[allow(deprecated)]
const WAYPOINT_FRAME: MavFrame = MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT;

/// ArduPilot `AUTO` mode value per vehicle class.
pub fn ardupilot_auto_mode(vehicle_type: MavType) -> u32 {
    match vehicle_type {
        MavType::MAV_TYPE_FIXED_WING
        | MavType::MAV_TYPE_VTOL_TAILSITTER_DUOROTOR
        | MavType::MAV_TYPE_VTOL_TAILSITTER_QUADROTOR
        | MavType::MAV_TYPE_VTOL_TILTROTOR
        | MavType::MAV_TYPE_VTOL_FIXEDROTOR
        | MavType::MAV_TYPE_VTOL_TAILSITTER
        | MavType::MAV_TYPE_VTOL_RESERVED5 => 10,
        _ => 3,
    }
}

/// Compile a mission plan into the ordered MAVLink mission items.
///
/// The take-off item carries a different altitude depending on the autopilot:
/// PX4 reads it as AMSL, ArduPilot reads it above the take-off point.
pub fn compile_items(
    plan: &MissionPlan,
    autopilot: AutopilotKind,
    home: Home,
) -> Result<Vec<MavMessage>, PlanError> {
    let mut msgs = Vec::with_capacity(plan.items.len());
    for (seq, item) in plan.items.iter().enumerate() {
        let (command, x, y, z, param3, param4) = match item {
            MissionItem::Takeoff { alt } => {
                let z = match autopilot {
                    AutopilotKind::Px4 => home.amsl(*alt) as f32,
                    _ => *alt as f32,
                };
                (MavCmd::MAV_CMD_NAV_TAKEOFF, 0, 0, z, 0.0, 0.0)
            }
            MissionItem::Waypoint {
                lat,
                lon,
                alt,
                hold_sec,
                speed,
            } => (
                MavCmd::MAV_CMD_NAV_WAYPOINT,
                (lat * 1e7) as i32,
                (lon * 1e7) as i32,
                *alt as f32,
                *hold_sec as f32,
                speed.unwrap_or(0.0) as f32,
            ),
            MissionItem::Rtl => (MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH, 0, 0, 0.0, 0.0, 0.0),
            MissionItem::Land { lat, lon, alt } => (
                MavCmd::MAV_CMD_NAV_LAND,
                (lat * 1e7) as i32,
                (lon * 1e7) as i32,
                *alt as f32,
                0.0,
                0.0,
            ),
        };
        msgs.push(MavMessage::MISSION_ITEM_INT(MISSION_ITEM_INT_DATA {
            param1: 0.0,
            param2: 0.0,
            param3,
            param4,
            x,
            y,
            z,
            seq: seq as u16,
            command,
            target_system: 0,
            target_component: 0,
            frame: WAYPOINT_FRAME,
            current: 0,
            autocontinue: 1,
        }));
    }
    Ok(msgs)
}

/// Mission protocol channels shared between the reader task and the uploader.
///
/// The reader publishes what the flight controller said; the uploader consumes
/// it while the mission command is in flight. `watch` keeps the latest value,
/// so a request that arrives before the uploader subscribed is not lost.
#[derive(Clone)]
pub struct MissionChannel {
    requests: watch::Sender<Option<u16>>,
    acks: watch::Sender<Option<MavMissionResult>>,
    total: Arc<AtomicU16>,
}

impl MissionChannel {
    pub fn new() -> MissionChannel {
        let (requests, _) = watch::channel(None);
        let (acks, _) = watch::channel(None);
        MissionChannel {
            requests,
            acks,
            total: Arc::new(AtomicU16::new(0)),
        }
    }

    /// Number of items of the uploaded mission; 0 until an upload succeeds.
    pub fn total(&self) -> u16 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn set_total(&self, total: u16) {
        self.total.store(total, Ordering::Relaxed);
    }

    /// Forget the protocol traffic of a finished transaction.
    ///
    /// Requests and the ack are latched, so a leftover value from a failed
    /// upload would satisfy the next upload's waits without the flight
    /// controller ever asking.
    pub fn reset(&self) {
        self.requests.send_replace(None);
        self.acks.send_replace(None);
    }

    /// The flight controller asks for the mission item with this index.
    pub fn publish_request(&self, seq: u16) {
        self.requests.send_replace(Some(seq));
    }

    /// The flight controller answered the mission upload.
    pub fn publish_ack(&self, result: MavMissionResult) {
        self.acks.send_replace(Some(result));
    }

    pub fn subscribe_requests(&self) -> watch::Receiver<Option<u16>> {
        self.requests.subscribe()
    }

    pub fn subscribe_acks(&self) -> watch::Receiver<Option<MavMissionResult>> {
        self.acks.subscribe()
    }
}

impl Default for MissionChannel {
    fn default() -> Self {
        MissionChannel::new()
    }
}

/// Upload a mission to the flight controller and start it.
///
/// The flight controller drives the upload: it asks for every item, and the
/// mission only starts once it acknowledged the last one.
pub async fn execute<S: command::PlanSink>(
    sink: &S,
    header: ::mavlink::MavHeader,
    channel: &MissionChannel,
    autopilot: AutopilotKind,
    vehicle_type: MavType,
    target_system: u8,
    target_component: u8,
    home: Home,
    timeout: std::time::Duration,
    cmd: &proto::Command,
) -> proto::CommandReply {
    if cmd.r#type == "mission_stop" {
        let action = cmd
            .params
            .get("action")
            .map(|s| s.as_str())
            .unwrap_or("hold");
        let msgs = match stop_plan(
            autopilot,
            vehicle_type,
            target_system,
            target_component,
            action,
        ) {
            Ok(msgs) => msgs,
            Err(e) => return command::reply(cmd, status::REJECTED, 400, e.to_string()),
        };
        for msg in msgs {
            if let Err(e) = sink.send(&header, &msg).await {
                return command::reply(
                    cmd,
                    status::FAILED,
                    502,
                    format!("failed to stop mission: {e}"),
                );
            }
        }
        return command::reply(cmd, status::ACCEPTED, 200, "mission stopped");
    }
    let raw = cmd.params.get("mission").cloned().unwrap_or_default();
    let plan = match MissionPlan::from_json(&raw) {
        Ok(plan) => plan,
        Err(e) => return command::reply(cmd, status::REJECTED, 400, e),
    };
    let items = match compile_items(&plan, autopilot, home) {
        Ok(items) => items,
        Err(e) => return command::reply(cmd, status::REJECTED, 400, e.to_string()),
    };
    if items.is_empty() {
        return command::reply(cmd, status::REJECTED, 400, "mission has no items");
    }
    // Subscribe before announcing the count: the flight controller may ask for
    // the first item immediately.
    channel.reset();
    let mut requests = channel.subscribe_requests();
    let mut acks = channel.subscribe_acks();

    let count = MavMessage::MISSION_COUNT(MISSION_COUNT_DATA {
        count: items.len() as u16,
        target_system,
        target_component,
    });
    if let Err(e) = sink.send(&header, &count).await {
        return command::reply(
            cmd,
            status::FAILED,
            502,
            format!("failed to send MISSION_COUNT: {e}"),
        );
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut sent = 0usize;
    while sent < items.len() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return command::reply(cmd, status::TIMEOUT, 408, "mission upload timed out");
        }
        // Wait until the flight controller asks for an item that was not sent
        // yet; a request for a later item means the earlier ones are due too.
        loop {
            let requested = *requests.borrow_and_update();
            if requested.is_some_and(|seq| seq as usize >= sent) {
                break;
            }
            if tokio::time::timeout(remaining, requests.changed())
                .await
                .is_err()
            {
                return command::reply(cmd, status::TIMEOUT, 408, "mission upload timed out");
            }
        }
        if let Err(e) = sink.send(&header, &items[sent]).await {
            return command::reply(
                cmd,
                status::FAILED,
                502,
                format!("failed to send mission item: {e}"),
            );
        }
        sent += 1;
    }

    let result = loop {
        let acked = *acks.borrow_and_update();
        if let Some(result) = acked {
            break result;
        }
        if tokio::time::timeout(timeout, acks.changed()).await.is_err() {
            return command::reply(cmd, status::TIMEOUT, 408, "no MISSION_ACK");
        }
    };
    if result != MavMissionResult::MAV_MISSION_ACCEPTED {
        return command::reply(
            cmd,
            status::FAILED,
            502,
            format!("MISSION_ACK rejected: {result:?}"),
        );
    }
    channel.set_total(items.len() as u16);

    // The onboard fence must be in place before the mission starts.
    if let Some(fence) = &plan.onboard_fence {
        match fence_plan(fence, autopilot, target_system, target_component) {
            Ok(points) => {
                for point in points {
                    if let Err(e) = sink.send(&header, &point).await {
                        tracing::warn!(error = %e, "failed to upload the onboard fence");
                        break;
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "onboard fence rejected"),
        }
    }

    // Leave the loiter mode for the mission mode: PX4 AUTO.MISSION, ArduPilot AUTO.
    let mode = match autopilot {
        AutopilotKind::Px4 => command::command_long(
            target_system,
            target_component,
            MavCmd::MAV_CMD_DO_SET_MODE,
            [
                0.0,
                PX4_MAIN_MODE_AUTO as f32,
                PX4_SUB_MODE_AUTO_MISSION as f32,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
        ),
        _ => command::command_long(
            target_system,
            target_component,
            MavCmd::MAV_CMD_DO_SET_MODE,
            [
                0.0,
                ardupilot_auto_mode(vehicle_type) as f32,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
        ),
    };
    if let Err(e) = sink.send(&header, &mode).await {
        return command::reply(
            cmd,
            status::FAILED,
            502,
            format!("failed to switch mission mode: {e}"),
        );
    }
    command::reply(cmd, status::ACCEPTED, 200, "mission uploaded and started")
}

/// Build the message sequence that stops a running mission.
///
/// Leaving the mission mode is the authoritative stop: a flight controller that
/// is no longer in mission mode will not advance to the next item.
pub fn stop_plan(
    autopilot: AutopilotKind,
    vehicle_type: MavType,
    target_system: u8,
    target_component: u8,
    action: &str,
) -> Result<Vec<MavMessage>, PlanError> {
    let hold_mode: [f32; 7] = match autopilot {
        AutopilotKind::Px4 => [
            0.0,
            PX4_MAIN_MODE_AUTO as f32,
            PX4_SUB_MODE_AUTO_LOITER as f32,
            0.0,
            0.0,
            0.0,
            0.0,
        ],
        _ => [
            0.0,
            ardupilot_guided_mode(vehicle_type) as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ],
    };
    let mut msgs = vec![command::command_long(
        target_system,
        target_component,
        MavCmd::MAV_CMD_DO_SET_MODE,
        hold_mode,
    )];
    match action.trim().to_ascii_lowercase().as_str() {
        "hold" => {}
        "rtl" => msgs.push(command::command_long(
            target_system,
            target_component,
            MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH,
            [0.0; 7],
        )),
        "land" => msgs.push(command::command_long(
            target_system,
            target_component,
            MavCmd::MAV_CMD_NAV_LAND,
            [0.0; 7],
        )),
        other => {
            return Err(PlanError(format!(
                "unsupported mission_stop action `{other}`"
            )))
        }
    }
    Ok(msgs)
}

/// Build the onboard fence upload for the given autopilot.
///
/// PX4 does not accept generic polygon fences over MAVLink, so it gets an
/// empty plan and relies on the platform-side preflight plus telemetry
/// alerting.
pub fn fence_plan(
    fence: &OnboardFence,
    autopilot: AutopilotKind,
    target_system: u8,
    target_component: u8,
) -> Result<Vec<MavMessage>, PlanError> {
    if autopilot != AutopilotKind::ArduPilot {
        return Ok(Vec::new());
    }
    let mut msgs = Vec::new();
    let mut idx = 1u8;
    for polygon in &fence.polygons {
        let count = polygon.ring.len() as u8;
        for (lon, lat) in &polygon.ring {
            msgs.push(MavMessage::FENCE_POINT(FENCE_POINT_DATA {
                lat: *lat as f32,
                lng: *lon as f32,
                target_system,
                target_component,
                idx,
                count,
            }));
            idx = idx.wrapping_add(1);
        }
    }
    for circle in &fence.circles {
        // ArduPilot has no circle fence message: approximate it with a polygon.
        const SEGMENTS: usize = 16;
        let mut ring = Vec::with_capacity(SEGMENTS);
        for i in 0..SEGMENTS {
            let bearing = i as f64 / SEGMENTS as f64 * std::f64::consts::TAU;
            ring.push((
                circle.lon + circle.radius_m * bearing.sin() / 111_320.0,
                circle.lat + circle.radius_m * bearing.cos() / 111_320.0,
            ));
        }
        let count = ring.len() as u8;
        for (lon, lat) in &ring {
            msgs.push(MavMessage::FENCE_POINT(FENCE_POINT_DATA {
                lat: *lat as f32,
                lng: *lon as f32,
                target_system,
                target_component,
                idx,
                count,
            }));
            idx = idx.wrapping_add(1);
        }
    }
    Ok(msgs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Test double for the MAVLink sink: records everything that was sent.
    #[derive(Clone, Default)]
    struct FakeSink {
        sent: Arc<Mutex<Vec<MavMessage>>>,
    }

    impl FakeSink {
        fn sent(&self) -> Vec<MavMessage> {
            self.sent.lock().expect("lock").clone()
        }
    }

    impl command::PlanSink for FakeSink {
        async fn send(
            &self,
            _header: &::mavlink::MavHeader,
            msg: &MavMessage,
        ) -> anyhow::Result<()> {
            self.sent.lock().expect("lock").push(msg.clone());
            Ok(())
        }
    }

    fn header() -> ::mavlink::MavHeader {
        ::mavlink::MavHeader {
            system_id: 255,
            component_id: 190,
            sequence: 0,
        }
    }

    /// Wait until the uploader announced the mission count.
    ///
    /// The uploader clears leftover protocol traffic when it starts, so the
    /// fake flight controller must only answer after the count went out.
    async fn wait_for_count(sink: &FakeSink) {
        for _ in 0..200 {
            if sink
                .sent()
                .iter()
                .any(|m| matches!(m, MavMessage::MISSION_COUNT(_)))
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("uploader did not send MISSION_COUNT");
    }

    fn mission_command(items: Vec<MissionItem>) -> proto::Command {
        let plan = MissionPlan {
            version: 1,
            items,
            onboard_fence: None,
        };
        proto::Command {
            cmd_id: "c1".into(),
            drone_tag: "d1".into(),
            r#type: "mission".into(),
            params: [("mission".to_string(), plan.to_json())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "op".into(),
        }
    }

    #[tokio::test]
    async fn upload_answers_every_request_and_acks() {
        let sink = FakeSink::default();
        let channel = MissionChannel::new();
        let cmd = mission_command(vec![
            MissionItem::Takeoff { alt: 30.0 },
            MissionItem::Waypoint {
                lat: 31.2304,
                lon: 121.4737,
                alt: 25.0,
                hold_sec: 0.0,
                speed: None,
            },
        ]);

        let channel_for_task = channel.clone();
        let sink_for_task = sink.clone();
        let handle = tokio::spawn(async move {
            execute(
                &sink_for_task,
                header(),
                &channel_for_task,
                AutopilotKind::Px4,
                MavType::MAV_TYPE_QUADROTOR,
                1,
                1,
                Home::default(),
                std::time::Duration::from_secs(5),
                &cmd,
            )
            .await
        });

        // The flight controller asks for both items.
        wait_for_count(&sink).await;
        for seq in 0..2u16 {
            channel.publish_request(seq);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        channel.publish_ack(MavMissionResult::MAV_MISSION_ACCEPTED);

        let reply = handle.await.expect("join");
        assert_eq!(reply.status, status::ACCEPTED);
        assert_eq!(sink.sent().len(), 4, "count + two items + mode switch");
    }

    #[tokio::test]
    async fn a_rejected_mission_is_not_started() {
        let sink = FakeSink::default();
        let channel = MissionChannel::new();
        let cmd = mission_command(vec![MissionItem::Takeoff { alt: 30.0 }]);

        let channel_for_task = channel.clone();
        let sink_for_task = sink.clone();
        let handle = tokio::spawn(async move {
            execute(
                &sink_for_task,
                header(),
                &channel_for_task,
                AutopilotKind::Px4,
                MavType::MAV_TYPE_QUADROTOR,
                1,
                1,
                Home::default(),
                std::time::Duration::from_secs(5),
                &cmd,
            )
            .await
        });

        wait_for_count(&sink).await;
        channel.publish_request(0);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        channel.publish_ack(MavMissionResult::MAV_MISSION_ERROR);

        let reply = handle.await.expect("join");
        assert_eq!(reply.status, status::FAILED);
        assert_eq!(sink.sent().len(), 2, "count and one item, no mode switch");
    }

    #[tokio::test]
    async fn an_invalid_mission_is_rejected() {
        let sink = FakeSink::default();
        let channel = MissionChannel::new();
        let cmd = proto::Command {
            cmd_id: "c2".into(),
            drone_tag: "d1".into(),
            r#type: "mission".into(),
            params: [("mission".to_string(), "not json".into())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "op".into(),
        };
        let reply = execute(
            &sink,
            header(),
            &channel,
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            1,
            Home::default(),
            std::time::Duration::from_secs(1),
            &cmd,
        )
        .await;
        assert_eq!(reply.status, status::REJECTED);
        assert!(sink.sent().is_empty());
    }

    #[test]
    fn stop_plan_switches_mode_before_the_action() {
        let msgs =
            stop_plan(AutopilotKind::Px4, MavType::MAV_TYPE_QUADROTOR, 1, 1, "rtl").expect("plan");
        assert!(matches!(
            &msgs[0],
            MavMessage::COMMAND_LONG(c) if c.command == MavCmd::MAV_CMD_DO_SET_MODE
        ));
        assert!(matches!(
            &msgs[1],
            MavMessage::COMMAND_LONG(c) if c.command == MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH
        ));
    }

    #[test]
    fn stop_plan_hold_only_switches_mode() {
        let msgs = stop_plan(
            AutopilotKind::ArduPilot,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            1,
            "hold",
        )
        .expect("plan");
        assert_eq!(msgs.len(), 1);
    }

    #[test]
    fn stop_plan_rejects_an_unknown_action() {
        assert!(stop_plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            1,
            "dance"
        )
        .is_err());
    }

    #[tokio::test]
    async fn mission_stop_sends_the_stop_plan() {
        let sink = FakeSink::default();
        let channel = MissionChannel::new();
        let cmd = proto::Command {
            cmd_id: "c3".into(),
            drone_tag: "d1".into(),
            r#type: "mission_stop".into(),
            params: [("action".to_string(), "hold".into())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "op".into(),
        };
        let reply = execute(
            &sink,
            header(),
            &channel,
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            1,
            Home::default(),
            std::time::Duration::from_secs(1),
            &cmd,
        )
        .await;
        assert_eq!(reply.status, status::ACCEPTED);
        assert_eq!(sink.sent().len(), 1);
    }

    #[test]
    fn px4_has_no_onboard_fence_plan() {
        let fence = OnboardFence {
            action: "rtl".into(),
            polygons: vec![],
            circles: vec![],
        };
        assert!(fence_plan(&fence, AutopilotKind::Px4, 1, 1)
            .expect("plan")
            .is_empty());
    }

    #[test]
    fn ardupilot_fence_emits_points() {
        let fence = OnboardFence {
            action: "rtl".into(),
            polygons: vec![rustcam_drone_core::mission::FencePolygon {
                ring: vec![
                    (121.40, 31.20),
                    (121.50, 31.20),
                    (121.50, 31.30),
                    (121.40, 31.30),
                ],
                min_alt: 0.0,
                max_alt: 120.0,
            }],
            circles: vec![],
        };
        let msgs = fence_plan(&fence, AutopilotKind::ArduPilot, 1, 1).expect("plan");
        assert_eq!(msgs.len(), 4, "one FENCE_POINT per vertex");
        assert!(matches!(&msgs[0], MavMessage::FENCE_POINT(p) if p.idx == 1 && p.count == 4));
    }

    #[test]
    fn ardupilot_circle_fence_is_approximated_by_a_polygon() {
        let fence = OnboardFence {
            action: "land".into(),
            polygons: vec![],
            circles: vec![rustcam_drone_core::mission::FenceCircle {
                lat: 31.2,
                lon: 121.4,
                radius_m: 50.0,
                min_alt: 0.0,
                max_alt: 100.0,
            }],
        };
        let msgs = fence_plan(&fence, AutopilotKind::ArduPilot, 1, 1).expect("plan");
        assert_eq!(msgs.len(), 16);
        assert!(matches!(&msgs[0], MavMessage::FENCE_POINT(p) if p.count == 16));
    }

    fn plan() -> MissionPlan {
        MissionPlan {
            version: 1,
            items: vec![
                MissionItem::Takeoff { alt: 30.0 },
                MissionItem::Waypoint {
                    lat: 31.2304,
                    lon: 121.4737,
                    alt: 25.0,
                    hold_sec: 5.0,
                    speed: Some(8.0),
                },
            ],
            onboard_fence: None,
        }
    }

    #[test]
    fn px4_takeoff_item_uses_amsl() {
        let home = Home {
            lat: 31.0,
            lon: 121.0,
            alt: 10.0,
        };
        let msgs = compile_items(&plan(), AutopilotKind::Px4, home).expect("compile");
        let MavMessage::MISSION_ITEM_INT(item) = &msgs[0] else {
            panic!("expected mission item");
        };
        assert_eq!(item.command, MavCmd::MAV_CMD_NAV_TAKEOFF);
        assert_eq!(item.z, 40.0, "PX4 reads the takeoff altitude as AMSL");
        #[allow(deprecated)]
        {
            assert_eq!(item.frame, MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT);
        }
    }

    #[test]
    fn ardupilot_takeoff_item_uses_relative_altitude() {
        let home = Home {
            lat: 31.0,
            lon: 121.0,
            alt: 10.0,
        };
        let msgs = compile_items(&plan(), AutopilotKind::ArduPilot, home).expect("compile");
        let MavMessage::MISSION_ITEM_INT(item) = &msgs[0] else {
            panic!("expected mission item");
        };
        assert_eq!(
            item.z, 30.0,
            "ArduPilot reads the takeoff altitude above home"
        );
    }

    #[test]
    fn waypoint_item_carries_hold_time_and_speed() {
        let home = Home::default();
        let msgs = compile_items(&plan(), AutopilotKind::Px4, home).expect("compile");
        let MavMessage::MISSION_ITEM_INT(item) = &msgs[1] else {
            panic!("expected mission item");
        };
        assert_eq!(item.command, MavCmd::MAV_CMD_NAV_WAYPOINT);
        assert_eq!(item.param3, 5.0);
        assert_eq!(item.param4, 8.0);
        assert_eq!(item.x, (31.2304 * 1e7) as i32);
        assert_eq!(item.y, (121.4737 * 1e7) as i32);
        assert_eq!(item.seq, 1);
        assert_eq!(item.autocontinue, 1);
    }

    #[test]
    fn ardupilot_auto_mode_depends_on_the_vehicle_class() {
        assert_eq!(ardupilot_auto_mode(MavType::MAV_TYPE_QUADROTOR), 3);
        assert_eq!(ardupilot_auto_mode(MavType::MAV_TYPE_FIXED_WING), 10);
    }
}
