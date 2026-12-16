//! Permission points and route rules for the drone gateway.
//!
//! REST reuses JWT + casbin, with the policy coming from the `permissions`
//! and `role_permissions` tables. WebSocket access uses a one-time ticket.
//!
//! A permission name is `obj:act`; casbin splits it on the **first** colon
//! into `(obj, act)`, see `auth::permissions::parse_permission`.

use crate::auth::gate::RouteRule;

/// Permission object of the drone endpoints.
pub const PERM_OBJECT: &str = "drone";

/// View drones (device list, details, control state, alerts, audits).
pub const VIEW: &str = "drone:view";
/// Read telemetry.
pub const TELEMETRY_READ: &str = "drone:telemetry:read";
/// Acquire control (including renewal).
pub const CONTROL_ACQUIRE: &str = "drone:control:acquire";
/// Preempt control.
pub const CONTROL_PREEMPT: &str = "drone:control:preempt";
/// Release control.
pub const CONTROL_RELEASE: &str = "drone:control:release";
/// Force control release (administrators).
pub const CONTROL_FORCE_RELEASE: &str = "drone:control:force_release";
/// Answer a control handover request (yield/reject).
pub const CONTROL_TAKEOVER: &str = "drone:control:takeover";
/// Send a command.
pub const COMMAND_SEND: &str = "drone:command:send";
/// Manage drone records, routes and geofences.
pub const MANAGE: &str = "drone:manage";

/// Message types the WebSocket paths allow.
pub fn ws_msg_types(kind: &str) -> &'static [&'static str] {
    match kind {
        "telemetry" => &["telemetry"],
        "alerts" => &["alert"],
        "control" => &["control"],
        "commands" => &["command"],
        "events" => &[
            "telemetry",
            "alert",
            "control",
            "command",
            "mission_progress",
        ],
        _ => &[],
    }
}

/// Whether the WebSocket path is supported.
pub fn is_ws_kind(kind: &str) -> bool {
    !ws_msg_types(kind).is_empty()
}

/// Drone routes and the permission each one needs.
///
/// A route without an entry is denied.
pub const DRONE_RULES: &[RouteRule] = &[
    RouteRule {
        path: "/api/v1/drone/ping",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/drones",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/drones",
        method: "POST",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/drones/{drone_tag}",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/drones/{drone_tag}",
        method: "PUT",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/drones/{drone_tag}",
        method: "DELETE",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/drones/{drone_tag}/cameras",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/drones/{drone_tag}/cameras",
        method: "POST",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/drones/{drone_tag}/cameras/{camera_device_tag}",
        method: "DELETE",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/devices",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/devices/{drone_tag}",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/{drone_tag}/command",
        method: "POST",
        permissions: &[COMMAND_SEND],
    },
    RouteRule {
        path: "/api/v1/drone/{drone_tag}/telemetry",
        method: "GET",
        permissions: &[TELEMETRY_READ],
    },
    RouteRule {
        path: "/api/v1/drone/devices/{drone_tag}/telemetry",
        method: "GET",
        permissions: &[TELEMETRY_READ],
    },
    RouteRule {
        path: "/api/v1/drone/commands/{cmd_id}",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/{drone_tag}/commands/{cmd_id}",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/routes",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/routes",
        method: "POST",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/routes/{id}",
        method: "PUT",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/routes/{id}",
        method: "DELETE",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/routes/{id}/execute",
        method: "POST",
        permissions: &[COMMAND_SEND],
    },
    RouteRule {
        path: "/api/v1/drone/fences",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/fences",
        method: "POST",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/fences/{id}",
        method: "PUT",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/fences/{id}",
        method: "DELETE",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/geofences",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/geofences",
        method: "POST",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/geofences/{id}",
        method: "PUT",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/geofences/{id}",
        method: "DELETE",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/alerts",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/audits",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/replay",
        method: "GET",
        permissions: &[TELEMETRY_READ],
    },
    RouteRule {
        path: "/api/v1/drone/control/acquire",
        method: "POST",
        permissions: &[CONTROL_ACQUIRE],
    },
    RouteRule {
        path: "/api/v1/drone/control/preempt",
        method: "POST",
        permissions: &[CONTROL_PREEMPT],
    },
    RouteRule {
        path: "/api/v1/drone/control/release",
        method: "POST",
        permissions: &[CONTROL_RELEASE],
    },
    RouteRule {
        path: "/api/v1/drone/control/renew",
        method: "POST",
        permissions: &[CONTROL_ACQUIRE],
    },
    RouteRule {
        path: "/api/v1/drone/control/takeover/respond",
        method: "POST",
        permissions: &[CONTROL_TAKEOVER],
    },
    RouteRule {
        path: "/api/v1/drone/control/force_release",
        method: "POST",
        permissions: &[CONTROL_FORCE_RELEASE],
    },
    RouteRule {
        path: "/api/v1/drone/control/{drone_tag}/{control_type}",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/ws-ticket",
        method: "POST",
        permissions: &[VIEW, TELEMETRY_READ],
    },
    RouteRule {
        path: "/api/v1/drone/adapters",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/adapters",
        method: "POST",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/adapters/{adapter_id}",
        method: "GET",
        permissions: &[VIEW],
    },
    RouteRule {
        path: "/api/v1/drone/adapters/{adapter_id}",
        method: "PUT",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/adapters/{adapter_id}",
        method: "DELETE",
        permissions: &[MANAGE],
    },
    RouteRule {
        path: "/api/v1/drone/adapters/{adapter_id}/restore",
        method: "POST",
        permissions: &[MANAGE],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_path_maps_to_single_msg_type() {
        assert_eq!(ws_msg_types("telemetry"), &["telemetry"]);
        assert_eq!(ws_msg_types("alerts"), &["alert"]);
        assert_eq!(ws_msg_types("control"), &["control"]);
        assert_eq!(ws_msg_types("commands"), &["command"]);
        assert_eq!(ws_msg_types("events").len(), 5);
        assert!(ws_msg_types("unknown").is_empty());
    }

    #[test]
    fn events_channel_carries_mission_progress() {
        assert!(ws_msg_types("events").contains(&"mission_progress"));
    }

    #[test]
    fn the_drone_table_has_46_entries() {
        assert_eq!(DRONE_RULES.len(), 46);
    }

    #[test]
    fn permission_constants_are_catalog_names() {
        for name in [
            VIEW,
            TELEMETRY_READ,
            CONTROL_ACQUIRE,
            CONTROL_PREEMPT,
            CONTROL_RELEASE,
            CONTROL_FORCE_RELEASE,
            CONTROL_TAKEOVER,
            COMMAND_SEND,
            MANAGE,
        ] {
            let (obj, act) = name.split_once(':').expect("permission names are obj:act");
            assert_eq!(obj, PERM_OBJECT);
            assert!(!act.is_empty());
            assert!(
                crate::auth::permissions::find(name).is_some(),
                "{name} is not in the catalog"
            );
        }
    }
}
