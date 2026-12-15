//! Route rules for the vision endpoints.
//!
//! Reads require `vision:view`, task submission and deletion require
//! `vision:manage`.

use crate::auth::gate::RouteRule;

/// Vision routes and the permission each one needs.
pub const VISION_RULES: &[RouteRule] = &[
    RouteRule {
        path: "/api/v1/vision/nodes",
        method: "GET",
        permissions: &["vision:view"],
    },
    RouteRule {
        path: "/api/v1/vision/results",
        method: "GET",
        permissions: &["vision:view"],
    },
    RouteRule {
        path: "/api/v1/vision/servers/{node_id}/health",
        method: "GET",
        permissions: &["vision:view"],
    },
    RouteRule {
        path: "/api/v1/vision/servers/{node_id}/tasks",
        method: "GET",
        permissions: &["vision:view"],
    },
    RouteRule {
        path: "/api/v1/vision/servers/{node_id}/tasks",
        method: "POST",
        permissions: &["vision:manage"],
    },
    RouteRule {
        path: "/api/v1/vision/servers/{node_id}/tasks/{task_id}",
        method: "DELETE",
        permissions: &["vision:manage"],
    },
];
