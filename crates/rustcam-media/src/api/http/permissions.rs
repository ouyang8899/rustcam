//! Route rules for the routes mounted in the main HTTP router.

use crate::auth::gate::RouteRule;

/// `/api/v1/users*` routes.
pub const USER_RULES: &[RouteRule] = &[
    RouteRule {
        path: "/api/v1/users",
        method: "GET",
        permissions: &["user:read"],
    },
    RouteRule {
        path: "/api/v1/users",
        method: "POST",
        permissions: &["user:write"],
    },
    RouteRule {
        path: "/api/v1/users/{id}",
        method: "GET",
        permissions: &["user:read"],
    },
    RouteRule {
        path: "/api/v1/users/{id}",
        method: "PUT",
        permissions: &["user:write"],
    },
    RouteRule {
        path: "/api/v1/users/{id}",
        method: "DELETE",
        permissions: &["user:write"],
    },
    RouteRule {
        path: "/api/v1/users/{id}/roles",
        method: "PUT",
        permissions: &["user:write"],
    },
    RouteRule {
        path: "/api/v1/users/{id}/super",
        method: "PUT",
        permissions: &["user:write"],
    },
];

/// `/api/v1/roles*` and `/api/v1/permissions*` routes.
pub const ROLE_RULES: &[RouteRule] = &[
    RouteRule {
        path: "/api/v1/roles",
        method: "GET",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/roles",
        method: "POST",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/roles/{id}",
        method: "GET",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/roles/{id}",
        method: "PUT",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/roles/{id}",
        method: "DELETE",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/roles/{id}/permissions",
        method: "PUT",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/roles/{id}/parents",
        method: "PUT",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/permissions",
        method: "GET",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/permissions",
        method: "POST",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/permissions/{id}",
        method: "PUT",
        permissions: &["role:manage"],
    },
    RouteRule {
        path: "/api/v1/permissions/{id}",
        method: "DELETE",
        permissions: &["role:manage"],
    },
];

/// `/api/v1/tour-schemes*` routes.
pub const TOUR_RULES: &[RouteRule] = &[
    RouteRule {
        path: "/api/v1/tour-schemes",
        method: "GET",
        permissions: &["tour:view"],
    },
    RouteRule {
        path: "/api/v1/tour-schemes",
        method: "POST",
        permissions: &["tour:manage"],
    },
    RouteRule {
        path: "/api/v1/tour-schemes/{id}",
        method: "GET",
        permissions: &["tour:view"],
    },
    RouteRule {
        path: "/api/v1/tour-schemes/{id}",
        method: "PUT",
        permissions: &["tour:manage"],
    },
    RouteRule {
        path: "/api/v1/tour-schemes/{id}",
        method: "DELETE",
        permissions: &["tour:manage"],
    },
];

/// `/api/v1/system/config/secret` route.
pub const SYSTEM_RULES: &[RouteRule] = &[RouteRule {
    path: "/api/v1/system/config/secret",
    method: "GET",
    permissions: &["system:config"],
}];
