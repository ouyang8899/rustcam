use std::path::PathBuf;

use rustcam_media::api::http::permissions::{ROLE_RULES, SYSTEM_RULES, TOUR_RULES, USER_RULES};
use rustcam_media::auth::gate::RouteRule;
use rustcam_media::auth::permissions::{export_json, find, parse_permission, CATALOG, GRANTS};
use rustcam_media::drone_gateway::permissions::DRONE_RULES;
use rustcam_media::vision::permissions::VISION_RULES;

fn catalog_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sql/permissions.json")
}

fn all_rules() -> Vec<&'static RouteRule> {
    USER_RULES
        .iter()
        .chain(ROLE_RULES)
        .chain(TOUR_RULES)
        .chain(SYSTEM_RULES)
        .chain(VISION_RULES)
        .chain(DRONE_RULES)
        .collect()
}

/// The drone routes, pinned so that the table and the router cannot drift.
const DRONE_ROUTES: &[(&str, &str)] = &[
    ("/api/v1/drone/ping", "GET"),
    ("/api/v1/drone/drones", "GET"),
    ("/api/v1/drone/drones", "POST"),
    ("/api/v1/drone/drones/{drone_tag}", "GET"),
    ("/api/v1/drone/drones/{drone_tag}", "PUT"),
    ("/api/v1/drone/drones/{drone_tag}", "DELETE"),
    ("/api/v1/drone/drones/{drone_tag}/cameras", "GET"),
    ("/api/v1/drone/drones/{drone_tag}/cameras", "POST"),
    (
        "/api/v1/drone/drones/{drone_tag}/cameras/{camera_device_tag}",
        "DELETE",
    ),
    ("/api/v1/drone/devices", "GET"),
    ("/api/v1/drone/devices/{drone_tag}", "GET"),
    ("/api/v1/drone/{drone_tag}/command", "POST"),
    ("/api/v1/drone/{drone_tag}/telemetry", "GET"),
    ("/api/v1/drone/devices/{drone_tag}/telemetry", "GET"),
    ("/api/v1/drone/commands/{cmd_id}", "GET"),
    ("/api/v1/drone/{drone_tag}/commands/{cmd_id}", "GET"),
    ("/api/v1/drone/routes", "GET"),
    ("/api/v1/drone/routes", "POST"),
    ("/api/v1/drone/routes/{id}", "PUT"),
    ("/api/v1/drone/routes/{id}", "DELETE"),
    ("/api/v1/drone/routes/{id}/execute", "POST"),
    ("/api/v1/drone/fences", "GET"),
    ("/api/v1/drone/fences", "POST"),
    ("/api/v1/drone/fences/{id}", "PUT"),
    ("/api/v1/drone/fences/{id}", "DELETE"),
    ("/api/v1/drone/geofences", "GET"),
    ("/api/v1/drone/geofences", "POST"),
    ("/api/v1/drone/geofences/{id}", "PUT"),
    ("/api/v1/drone/geofences/{id}", "DELETE"),
    ("/api/v1/drone/alerts", "GET"),
    ("/api/v1/drone/audits", "GET"),
    ("/api/v1/drone/replay", "GET"),
    ("/api/v1/drone/control/acquire", "POST"),
    ("/api/v1/drone/control/preempt", "POST"),
    ("/api/v1/drone/control/release", "POST"),
    ("/api/v1/drone/control/renew", "POST"),
    ("/api/v1/drone/control/takeover/respond", "POST"),
    ("/api/v1/drone/control/force_release", "POST"),
    ("/api/v1/drone/control/{drone_tag}/{control_type}", "GET"),
    ("/api/v1/drone/ws-ticket", "POST"),
    ("/api/v1/drone/adapters", "GET"),
    ("/api/v1/drone/adapters", "POST"),
    ("/api/v1/drone/adapters/{adapter_id}", "GET"),
    ("/api/v1/drone/adapters/{adapter_id}", "PUT"),
    ("/api/v1/drone/adapters/{adapter_id}", "DELETE"),
    ("/api/v1/drone/adapters/{adapter_id}/restore", "POST"),
];

#[test]
fn exported_json_matches_the_committed_file() {
    let path = catalog_path();
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read {}: {e}; regenerate it with `cargo run -p rustcam-media --bin permission_catalog -- sql/permissions.json`",
            path.display()
        )
    });

    assert_eq!(
        committed,
        export_json(),
        "sql/permissions.json is out of date; regenerate it with `cargo run -p rustcam-media --bin permission_catalog -- sql/permissions.json`"
    );
}

#[test]
fn every_rule_permission_is_in_the_catalog() {
    for rule in all_rules() {
        for name in rule.permissions {
            assert!(
                find(name).is_some(),
                "rule {} {} references the unknown permission {name}",
                rule.path,
                rule.method
            );
        }
    }
}

#[test]
fn every_grant_is_in_the_catalog() {
    for (role, name) in GRANTS {
        assert!(
            find(name).is_some(),
            "grant for role {role} references the unknown permission {name}"
        );
    }
}

#[test]
fn catalog_names_match_their_object_and_action() {
    for point in CATALOG {
        let (obj, act) = parse_permission(point.name).unwrap();
        assert_eq!(obj, point.object, "object mismatch for {}", point.name);
        assert_eq!(act, point.act, "action mismatch for {}", point.name);
    }
}

#[test]
fn every_catalog_entry_is_used_by_a_rule() {
    for point in CATALOG {
        assert!(
            all_rules()
                .iter()
                .any(|rule| rule.permissions.contains(&point.name)),
            "permission {} is not used by any route rule",
            point.name
        );
    }
}

#[test]
fn drone_rules_cover_exactly_the_drone_routes() {
    for (path, method) in DRONE_ROUTES {
        assert!(
            DRONE_RULES
                .iter()
                .any(|rule| rule.path == *path && rule.method == *method),
            "route {method} {path} has no permission rule"
        );
    }

    for rule in DRONE_RULES {
        assert!(
            DRONE_ROUTES
                .iter()
                .any(|(path, method)| *path == rule.path && *method == rule.method),
            "rule {} {} does not match a drone route",
            rule.path,
            rule.method
        );
    }
}
