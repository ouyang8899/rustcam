//! Whole-track geofence preflight for a mission plan.
//!
//! A point check is not enough: two allowed waypoints can still be joined by a
//! leg that crosses a no-fly zone. The plan is expanded into the legs the
//! vehicle actually flies and every leg is checked against every fence.

use geo::{Contains, Point};

use rustcam_drone_core::mission::{MissionItem, MissionPlan};

use crate::geofence;
use crate::state::{DroneState, FenceRecord};

/// One straight leg of the planned track: (lat, lon, altitude above home).
#[derive(Debug, Clone, Copy)]
pub struct Segment {
    pub from: (f64, f64, f64),
    pub to: (f64, f64, f64),
}

/// Expand the plan into the legs the vehicle actually flies.
///
/// `start` is the current position (lat, lon, relative altitude); `home` is
/// the return point, used for the leg back home after an RTL end action.
pub fn segments(
    plan: &MissionPlan,
    start: Option<(f64, f64, f64)>,
    home: Option<(f64, f64, f64)>,
) -> Vec<Segment> {
    let mut legs = Vec::new();
    let mut cursor: Option<(f64, f64, f64)> = start;
    for item in &plan.items {
        match item {
            MissionItem::Takeoff { alt } => {
                // The climb happens at the current position.
                if let Some(cur) = cursor {
                    legs.push(Segment {
                        from: cur,
                        to: (cur.0, cur.1, *alt),
                    });
                }
                cursor = cursor.map(|c| (c.0, c.1, *alt));
            }
            MissionItem::Waypoint { lat, lon, alt, .. } => {
                let target = (*lat, *lon, *alt);
                if let Some(cur) = cursor {
                    legs.push(Segment {
                        from: cur,
                        to: target,
                    });
                }
                cursor = Some(target);
            }
            MissionItem::Rtl => {
                // The vehicle flies back home along a straight line.
                if let (Some(cur), Some(home)) = (cursor, home) {
                    legs.push(Segment {
                        from: cur,
                        to: (home.0, home.1, cur.2),
                    });
                }
                break;
            }
            MissionItem::Land { .. } => break,
        }
    }
    legs
}

/// Reject the plan when any leg violates a fence that applies to the drone.
pub fn check(
    state: &DroneState,
    drone_tag: &str,
    plan: &MissionPlan,
    start: Option<(f64, f64, f64)>,
    home: Option<(f64, f64, f64)>,
) -> Result<(), String> {
    let legs = segments(plan, start, home);
    for entry in state.fences.iter() {
        let fence = entry.value();
        if !fence.enabled {
            continue;
        }
        if !fence.drone_tags.is_empty() && !fence.drone_tags.iter().any(|id| id == drone_tag) {
            continue;
        }
        for leg in &legs {
            if let Some(reason) = violates(fence, leg) {
                return Err(reason);
            }
        }
    }
    Ok(())
}

/// Whether one leg breaks one fence rule.
fn violates(fence: &FenceRecord, leg: &Segment) -> Option<String> {
    let rule = geofence::normalize_rule(&fence.rule_type);
    // Only the part of the leg inside the fence altitude band can break a
    // horizontal rule; the altitude itself is checked by the band slice.
    let (t0, t1) = band_slice(fence, leg);
    if t1 <= t0 {
        return None;
    }
    let (lat0, lon0) = (leg.from.0, leg.from.1);
    let (lat1, lon1) = (leg.to.0, leg.to.1);
    let a = (lerp(lat0, lat1, t0), lerp(lon0, lon1, t0));
    let b = (lerp(lat0, lat1, t1), lerp(lon0, lon1, t1));
    let broken = match rule {
        // A work area is broken when the leg leaves the allowed polygon.
        "work" => !stays_inside(fence, a, b),
        // A no-fly zone is broken when the leg touches the polygon.
        _ => touches(fence, a, b),
    };
    if !broken {
        return None;
    }
    Some(format!(
        "航段 ({lat0:.6}, {lon0:.6}) → ({lat1:.6}, {lon1:.6}) 违反围栏 `{}`",
        fence.name
    ))
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Parameter interval of the leg that sits inside the fence altitude band.
fn band_slice(fence: &FenceRecord, leg: &Segment) -> (f64, f64) {
    let min = if fence.min_alt > 0.0 {
        fence.min_alt
    } else {
        f64::MIN
    };
    let max = if fence.max_alt > 0.0 {
        fence.max_alt
    } else {
        f64::MAX
    };
    let (h0, h1) = (leg.from.2, leg.to.2);
    let (lo, hi) = if h0 <= h1 { (h0, h1) } else { (h1, h0) };
    if hi < min || lo > max {
        return (0.0, 0.0);
    }
    // Solve for the t values where the altitude crosses the band edges.
    let mut t0 = 0.0;
    let mut t1 = 1.0;
    if (h1 - h0).abs() > f64::EPSILON {
        let t_min = (min - h0) / (h1 - h0);
        let t_max = (max - h0) / (h1 - h0);
        t0 = t_min.min(t_max).max(0.0);
        t1 = t_max.max(t_min).min(1.0);
    }
    (t0, t1)
}

/// Whether the sub-segment touches the fence area.
fn touches(fence: &FenceRecord, a: (f64, f64), b: (f64, f64)) -> bool {
    if fence.shape == "circle" {
        return point_to_segment_m(fence.center_lat, fence.center_lon, a.0, a.1, b.0, b.1)
            <= fence.radius_m;
    }
    match geofence::multi_polygon(fence) {
        Some(mp) => {
            let p0 = Point::new(a.1, a.0);
            let p1 = Point::new(b.1, b.0);
            if mp.contains(&p0) || mp.contains(&p1) {
                return true;
            }
            // The segment may still cross the boundary without an endpoint
            // inside: test every edge of every ring.
            mp.0.iter().any(|polygon| {
                polygon.exterior().0.windows(2).any(|edge| {
                    segments_intersect(
                        (a.1, a.0),
                        (b.1, b.0),
                        (edge[0].x, edge[0].y),
                        (edge[1].x, edge[1].y),
                    )
                })
            })
        }
        None => false,
    }
}

/// Whether the whole sub-segment stays inside the fence area.
fn stays_inside(fence: &FenceRecord, a: (f64, f64), b: (f64, f64)) -> bool {
    if fence.shape == "circle" {
        return point_to_segment_m(fence.center_lat, fence.center_lon, a.0, a.1, b.0, b.1)
            <= fence.radius_m;
    }
    match geofence::multi_polygon(fence) {
        Some(mp) => {
            let p0 = Point::new(a.1, a.0);
            let p1 = Point::new(b.1, b.0);
            mp.contains(&p0) && mp.contains(&p1)
        }
        None => false,
    }
}

/// Distance from a point to a segment, in metres (equirectangular approximation).
fn point_to_segment_m(plat: f64, plon: f64, alat: f64, alon: f64, blat: f64, blon: f64) -> f64 {
    // Project to a local metre frame around the point.
    let m_per_deg_lat = 111_320.0;
    let m_per_deg_lon = 111_320.0 * plat.to_radians().cos().abs().max(0.01);
    let ax = (alon - plon) * m_per_deg_lon;
    let ay = (alat - plat) * m_per_deg_lat;
    let bx = (blon - plon) * m_per_deg_lon;
    let by = (blat - plat) * m_per_deg_lat;
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f64::EPSILON {
        return (ax * ax + ay * ay).sqrt();
    }
    let t = ((-ax * dx - ay * dy) / len_sq).clamp(0.0, 1.0);
    let px = ax + t * dx;
    let py = ay + t * dy;
    (px * px + py * py).sqrt()
}

/// Whether two segments intersect (orientation test).
fn segments_intersect(a0: (f64, f64), a1: (f64, f64), b0: (f64, f64), b1: (f64, f64)) -> bool {
    let d1 = orientation(a0, a1, b0);
    let d2 = orientation(a0, a1, b1);
    let d3 = orientation(b0, b1, a0);
    let d4 = orientation(b0, b1, a1);
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    // Collinear touching counts as an intersection.
    (d1 == 0.0 && on_segment(a0, a1, b0))
        || (d2 == 0.0 && on_segment(a0, a1, b1))
        || (d3 == 0.0 && on_segment(b0, b1, a0))
        || (d4 == 0.0 && on_segment(b0, b1, a1))
}

fn orientation(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn on_segment(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> bool {
    p.0 >= a.0.min(b.0) - 1e-12
        && p.0 <= a.0.max(b.0) + 1e-12
        && p.1 >= a.1.min(b.1) - 1e-12
        && p.1 <= a.1.max(b.1) + 1e-12
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DroneConfig;
    use crate::state::FenceRecord;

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

    fn plan_between(a: (f64, f64), b: (f64, f64), alt: f64) -> MissionPlan {
        MissionPlan {
            version: 1,
            items: vec![
                MissionItem::Waypoint {
                    lat: a.0,
                    lon: a.1,
                    alt,
                    hold_sec: 0.0,
                    speed: None,
                },
                MissionItem::Waypoint {
                    lat: b.0,
                    lon: b.1,
                    alt,
                    hold_sec: 0.0,
                    speed: None,
                },
            ],
            onboard_fence: None,
        }
    }

    #[test]
    fn leg_crossing_the_fence_is_rejected() {
        let state = DroneState::new(DroneConfig::default());
        state.fences.insert("f1".into(), no_fly());
        let plan = plan_between((31.15, 121.45), (31.35, 121.45), 30.0);
        assert!(check(&state, "d1", &plan, None, None).is_err());
    }

    #[test]
    fn leg_outside_the_fence_is_accepted() {
        let state = DroneState::new(DroneConfig::default());
        state.fences.insert("f1".into(), no_fly());
        let plan = plan_between((31.15, 121.30), (31.35, 121.30), 30.0);
        assert!(check(&state, "d1", &plan, None, None).is_ok());
    }

    #[test]
    fn low_pass_under_the_fence_band_is_accepted() {
        let state = DroneState::new(DroneConfig::default());
        let mut fence = no_fly();
        fence.min_alt = 50.0;
        state.fences.insert("f1".into(), fence);
        let plan = plan_between((31.15, 121.45), (31.35, 121.45), 30.0);
        assert!(check(&state, "d1", &plan, None, None).is_ok());
    }

    #[test]
    fn climbing_through_the_fence_band_is_rejected() {
        let state = DroneState::new(DroneConfig::default());
        let mut fence = no_fly();
        fence.min_alt = 50.0;
        state.fences.insert("f1".into(), fence);
        let plan = MissionPlan {
            version: 1,
            items: vec![
                MissionItem::Waypoint {
                    lat: 31.15,
                    lon: 121.45,
                    alt: 30.0,
                    hold_sec: 0.0,
                    speed: None,
                },
                MissionItem::Waypoint {
                    lat: 31.35,
                    lon: 121.45,
                    alt: 80.0,
                    hold_sec: 0.0,
                    speed: None,
                },
            ],
            onboard_fence: None,
        };
        assert!(check(&state, "d1", &plan, None, None).is_err());
    }

    #[test]
    fn work_fence_rejects_a_leg_that_leaves_the_area() {
        let state = DroneState::new(DroneConfig::default());
        let mut fence = no_fly();
        fence.rule_type = "work".into();
        state.fences.insert("f1".into(), fence);
        // 一端在允许区内，另一端在区外。
        let plan = plan_between((31.25, 121.45), (31.35, 121.45), 30.0);
        assert!(check(&state, "d1", &plan, None, None).is_err());
    }

    #[test]
    fn fence_of_another_drone_is_ignored() {
        let state = DroneState::new(DroneConfig::default());
        let mut fence = no_fly();
        fence.drone_tags = vec!["other".into()];
        state.fences.insert("f1".into(), fence);
        let plan = plan_between((31.15, 121.45), (31.35, 121.45), 30.0);
        assert!(check(&state, "d1", &plan, None, None).is_ok());
    }

    #[test]
    fn takeoff_leg_is_vertical() {
        let plan = MissionPlan {
            version: 1,
            items: vec![MissionItem::Takeoff { alt: 40.0 }],
            onboard_fence: None,
        };
        let legs = segments(&plan, Some((31.2, 121.4, 0.0)), None);
        assert_eq!(legs.len(), 1);
        assert_eq!(legs[0].from, (31.2, 121.4, 0.0));
        assert_eq!(legs[0].to, (31.2, 121.4, 40.0));
    }

    #[test]
    fn rtl_leg_runs_back_home() {
        let plan = MissionPlan {
            version: 1,
            items: vec![
                MissionItem::Waypoint {
                    lat: 31.30,
                    lon: 121.50,
                    alt: 30.0,
                    hold_sec: 0.0,
                    speed: None,
                },
                MissionItem::Rtl,
            ],
            onboard_fence: None,
        };
        let legs = segments(&plan, Some((31.2, 121.4, 0.0)), Some((31.2, 121.4, 0.0)));
        let last = legs.last().expect("legs");
        assert_eq!(last.to, (31.2, 121.4, 30.0));
    }
}
