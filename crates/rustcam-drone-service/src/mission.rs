//! Route → mission plan compilation.
//!
//! The platform compiles a route into a [`MissionPlan`] and hands it to the
//! adapter, which uploads it to the flight controller. Altitudes are metres
//! above the take-off point, matching the height semantics of every other
//! command in the platform.

use rustcam_drone_core::mission::{
    FenceCircle, FencePolygon, MissionItem, MissionPlan, OnboardFence,
};
use rustcam_drone_proto::common as proto;

use crate::geofence;
use crate::state::{AuditRecord, DroneState, RouteRecord};

/// Compile a route into a mission plan.
///
/// A vehicle on the ground starts the mission with a take-off item; an
/// airborne one starts at the first waypoint.
pub fn compile_route(
    route: &RouteRecord,
    airborne: bool,
    _home_lat: f64,
    _home_lon: f64,
    _home_alt: f64,
    end_action: &str,
) -> MissionPlan {
    let mut items = Vec::new();
    let first_alt = route
        .waypoints
        .first()
        .map(|w| w.alt.max(5.0))
        .unwrap_or(30.0);
    if !airborne {
        items.push(MissionItem::Takeoff { alt: first_alt });
    }
    for w in &route.waypoints {
        items.push(MissionItem::Waypoint {
            lat: w.lat,
            lon: w.lon,
            alt: w.alt,
            hold_sec: w.loiter_sec as f64,
            speed: if w.speed.is_finite() && w.speed > 0.5 {
                Some(w.speed)
            } else {
                None
            },
        });
    }
    match end_action {
        "rtl" => items.push(MissionItem::Rtl),
        "land" => {
            if let Some(w) = route.waypoints.last() {
                items.push(MissionItem::Land {
                    lat: w.lat,
                    lon: w.lon,
                    alt: w.alt,
                });
            }
        }
        _ => {}
    }
    MissionPlan {
        version: 1,
        items,
        onboard_fence: None,
    }
}

/// Collect the fences that apply to a drone into an onboard fence payload.
pub fn compile_fence(state: &DroneState, drone_tag: &str) -> Option<OnboardFence> {
    let mut polygons = Vec::new();
    let mut circles = Vec::new();
    for entry in state.fences.iter() {
        let fence = entry.value();
        if !fence.enabled {
            continue;
        }
        if !fence.drone_tags.is_empty() && !fence.drone_tags.iter().any(|id| id == drone_tag) {
            continue;
        }
        if fence.shape == "circle" {
            circles.push(FenceCircle {
                lat: fence.center_lat,
                lon: fence.center_lon,
                radius_m: fence.radius_m,
                min_alt: fence.min_alt,
                max_alt: fence.max_alt,
            });
        } else if let Some(ring) = geofence::ring_of(&fence.geojson) {
            polygons.push(FencePolygon {
                ring,
                min_alt: fence.min_alt,
                max_alt: fence.max_alt,
            });
        }
    }
    if polygons.is_empty() && circles.is_empty() {
        return None;
    }
    Some(OnboardFence {
        action: "rtl".into(),
        polygons,
        circles,
    })
}

/// Advance the mission slot from a progress event.
pub async fn on_progress(state: &DroneState, drone_tag: &str, seq: u16, total: u16, phase: &str) {
    if let Some(mut entry) = state.active_missions.get_mut(drone_tag) {
        entry.seq = seq;
        if total > 0 {
            entry.total = total;
        }
        if phase == "completed" {
            entry.phase = "completed".into();
        }
    }
    write_audit(
        state,
        drone_tag,
        "mission",
        "progress",
        "system",
        phase,
        &format!("seq={seq} total={total} phase={phase}"),
    )
    .await;
    if phase == "completed" {
        state.active_missions.remove(drone_tag);
    }
}

/// Stop a running mission and release the slot.
pub async fn stop(state: &DroneState, drone_tag: &str, action: &str, operator: &str, reason: &str) {
    let mut params = std::collections::HashMap::new();
    params.insert("action".to_string(), action.to_string());
    let cmd = proto::Command {
        cmd_id: format!("mission-stop-{}", uuid::Uuid::new_v4().simple()),
        drone_tag: drone_tag.to_string(),
        r#type: "mission_stop".into(),
        params,
        deadline_ms: chrono::Utc::now().timestamp_millis() + 30_000,
        operator: operator.to_string(),
    };
    let reply = crate::commands::submit(state, cmd).await;
    if let Some(mut entry) = state.active_missions.get_mut(drone_tag) {
        entry.phase = "aborted".into();
    }
    write_audit(
        state,
        drone_tag,
        "mission",
        "stop",
        operator,
        &reply.status,
        &format!("action={action} reason={reason} status={}", reply.status),
    )
    .await;
    // The slot is released: the vehicle is no longer flying the mission.
    state.active_missions.remove(drone_tag);
}

/// Fire-and-forget [`stop`], for callers that cannot await (telemetry loop,
/// admin handlers). Silently skipped outside a Tokio runtime.
pub fn stop_async(state: &DroneState, drone_tag: &str, action: &str, operator: &str, reason: &str) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let state = state.clone();
    let drone_tag = drone_tag.to_string();
    let action = action.to_string();
    let operator = operator.to_string();
    let reason = reason.to_string();
    tokio::spawn(async move {
        stop(&state, &drone_tag, &action, &operator, &reason).await;
    });
}

/// Write one audit record.
pub async fn write_audit(
    state: &DroneState,
    drone_tag: &str,
    category: &str,
    action: &str,
    operator: &str,
    result: &str,
    detail: &str,
) {
    state
        .write_audit(AuditRecord {
            ts_ms: chrono::Utc::now().timestamp_millis(),
            drone_tag: drone_tag.to_string(),
            category: category.to_string(),
            action: action.to_string(),
            operator: operator.to_string(),
            result: result.to_string(),
            detail: detail.to_string(),
            ..Default::default()
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DroneConfig;
    use crate::state::{ActiveMission, FenceRecord, WaypointRecord};

    fn waypoint(lat: f64, lon: f64, alt: f64, loiter_sec: i32) -> WaypointRecord {
        WaypointRecord {
            lat,
            lon,
            alt,
            speed: 8.0,
            loiter_sec,
            action: "waypoint".into(),
        }
    }

    fn route() -> RouteRecord {
        RouteRecord {
            id: "r1".into(),
            name: "测试航线".into(),
            drone_tags: vec![],
            waypoints: vec![
                waypoint(31.2304, 121.4737, 30.0, 5),
                waypoint(31.2310, 121.4740, 25.0, 0),
            ],
            enabled: true,
            updated_ms: 0,
            end_action: "hold".into(),
        }
    }

    fn no_fly() -> FenceRecord {
        FenceRecord {
            id: "f1".into(),
            name: "禁飞区".into(),
            rule_type: "no_fly".into(),
            shape: "polygon".into(),
            geojson: r#"{"type":"Polygon","coordinates":[[[121.40,31.20],[121.50,31.20],[121.50,31.30],[121.40,31.30],[121.40,31.20]]]}"#.into(),
            center_lat: 0.0,
            center_lon: 0.0,
            radius_m: 0.0,
            min_alt: 0.0,
            max_alt: 120.0,
            drone_tags: vec![],
            enabled: true,
            version: 1,
            updated_ms: 0,
        }
    }

    #[test]
    fn ground_route_starts_with_takeoff() {
        let plan = compile_route(&route(), false, 31.2, 121.4, 10.0, "hold");
        assert_eq!(plan.items[0], MissionItem::Takeoff { alt: 30.0 });
        assert_eq!(plan.items.len(), 3);
    }

    #[test]
    fn airborne_route_has_no_takeoff() {
        let plan = compile_route(&route(), true, 31.2, 121.4, 10.0, "hold");
        assert!(!plan
            .items
            .iter()
            .any(|i| matches!(i, MissionItem::Takeoff { .. })));
    }

    #[test]
    fn rtl_end_action_appends_an_rtl_item() {
        let plan = compile_route(&route(), true, 31.2, 121.4, 10.0, "rtl");
        assert_eq!(plan.items.last(), Some(&MissionItem::Rtl));
    }

    #[test]
    fn land_end_action_lands_at_the_last_waypoint() {
        let plan = compile_route(&route(), true, 31.2, 121.4, 10.0, "land");
        assert_eq!(
            plan.items.last(),
            Some(&MissionItem::Land {
                lat: 31.2310,
                lon: 121.4740,
                alt: 25.0,
            })
        );
    }

    #[test]
    fn unterminated_speed_is_dropped() {
        let mut route = route();
        route.waypoints[0].speed = 0.0;
        let plan = compile_route(&route, true, 0.0, 0.0, 0.0, "hold");
        assert!(matches!(
            plan.items[0],
            MissionItem::Waypoint { speed: None, .. }
        ));
    }

    #[test]
    fn fences_of_other_drones_are_not_uploaded() {
        let state = DroneState::new(DroneConfig::default());
        let mut fence = no_fly();
        fence.drone_tags = vec!["other".into()];
        state.fences.insert("f1".into(), fence);
        assert!(compile_fence(&state, "d1").is_none());
    }

    #[test]
    fn circles_and_polygons_are_uploaded() {
        let state = DroneState::new(DroneConfig::default());
        state.fences.insert("f1".into(), no_fly());
        let mut circle = no_fly();
        circle.id = "f2".into();
        circle.shape = "circle".into();
        circle.center_lat = 31.25;
        circle.center_lon = 121.45;
        circle.radius_m = 80.0;
        state.fences.insert("f2".into(), circle);

        let fence = compile_fence(&state, "d1").expect("fence");
        assert_eq!(fence.polygons.len(), 1);
        assert_eq!(fence.circles.len(), 1);
        assert_eq!(fence.polygons[0].max_alt, 120.0);
    }

    fn running_mission(total: u16) -> ActiveMission {
        ActiveMission {
            route_id: "r1".into(),
            waypoints: vec![],
            end_ms: chrono::Utc::now().timestamp_millis() + 60_000,
            phase: "running".into(),
            seq: 0,
            total,
            source: "route".into(),
        }
    }

    #[tokio::test]
    async fn progress_marks_the_mission_completed() {
        let state = DroneState::new(DroneConfig::default());
        state
            .active_missions
            .insert("d1".into(), running_mission(2));
        on_progress(&state, "d1", 1, 2, "completed").await;
        assert!(
            state.active_missions.get("d1").is_none(),
            "a completed mission releases its slot"
        );
    }

    #[tokio::test]
    async fn progress_updates_the_slot() {
        let state = DroneState::new(DroneConfig::default());
        state
            .active_missions
            .insert("d1".into(), running_mission(4));
        on_progress(&state, "d1", 2, 4, "waypoint").await;
        let entry = state.active_missions.get("d1").expect("slot");
        assert_eq!(entry.seq, 2);
        assert_eq!(entry.total, 4);
        assert_eq!(entry.phase, "running");
    }

    #[tokio::test]
    async fn stop_marks_the_mission_aborted() {
        let state = DroneState::new(DroneConfig::default());
        state
            .active_missions
            .insert("d1".into(), running_mission(2));
        stop(&state, "d1", "rtl", "system", "test").await;
        assert!(
            state.active_missions.get("d1").is_none(),
            "a stopped mission releases its slot"
        );
    }
}
