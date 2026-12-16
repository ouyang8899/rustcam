//! Mission contract shared by the platform and the adapter.
//!
//! The platform compiles a route into a [`MissionPlan`] and ships it as JSON
//! in the `mission` command parameter; the adapter translates it into MAVLink
//! mission items. Altitudes are metres above the take-off point, matching the
//! height semantics of every other command in the platform.

use serde::{Deserialize, Serialize};

/// A compiled mission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionPlan {
    pub version: u32,
    pub items: Vec<MissionItem>,
    /// Fence to install on the flight controller, if it supports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboard_fence: Option<OnboardFence>,
}

/// One item of a mission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MissionItem {
    /// Climb to `alt` metres above the take-off point.
    Takeoff { alt: f64 },
    /// Fly to a position and hover there for `hold_sec` seconds.
    Waypoint {
        lat: f64,
        lon: f64,
        alt: f64,
        #[serde(default)]
        hold_sec: f64,
        #[serde(default)]
        speed: Option<f64>,
    },
    /// Return to the take-off point.
    Rtl,
    /// Descend to the ground at the given position.
    Land { lat: f64, lon: f64, alt: f64 },
}

/// A fence the flight controller enforces itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnboardFence {
    /// Action on breach: `rtl` or `land`.
    pub action: String,
    #[serde(default)]
    pub polygons: Vec<FencePolygon>,
    #[serde(default)]
    pub circles: Vec<FenceCircle>,
}

/// A polygonal fence; `ring` holds `(lon, lat)` pairs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FencePolygon {
    pub ring: Vec<(f64, f64)>,
    pub min_alt: f64,
    pub max_alt: f64,
}

/// A circular fence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FenceCircle {
    pub lat: f64,
    pub lon: f64,
    pub radius_m: f64,
    pub min_alt: f64,
    pub max_alt: f64,
}

impl MissionPlan {
    /// Serialise the plan for transport in a command parameter.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Parse a plan received from the platform.
    pub fn from_json(raw: &str) -> Result<MissionPlan, String> {
        serde_json::from_str(raw).map_err(|e| format!("invalid mission json: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                MissionItem::Rtl,
            ],
            onboard_fence: None,
        }
    }

    #[test]
    fn mission_plan_round_trips_through_json() {
        let plan = plan();
        let back = MissionPlan::from_json(&plan.to_json()).expect("parse");
        assert_eq!(plan, back);
    }

    #[test]
    fn mission_item_uses_tagged_json() {
        let json = serde_json::json!({"kind": "takeoff", "alt": 12.0});
        let item: MissionItem = serde_json::from_value(json).expect("parse");
        assert_eq!(item, MissionItem::Takeoff { alt: 12.0 });
    }

    #[test]
    fn invalid_json_is_rejected() {
        assert!(MissionPlan::from_json("not json").is_err());
    }

    #[test]
    fn onboard_fence_survives_the_round_trip() {
        let mut plan = plan();
        plan.onboard_fence = Some(OnboardFence {
            action: "rtl".into(),
            polygons: vec![FencePolygon {
                ring: vec![(121.4, 31.2), (121.5, 31.2), (121.5, 31.3)],
                min_alt: 0.0,
                max_alt: 120.0,
            }],
            circles: vec![FenceCircle {
                lat: 31.25,
                lon: 121.45,
                radius_m: 500.0,
                min_alt: 0.0,
                max_alt: 120.0,
            }],
        });
        let back = MissionPlan::from_json(&plan.to_json()).expect("parse");
        assert_eq!(plan, back);
    }
}
