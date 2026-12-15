//! Permission-point catalog: the authoritative list of rows in the
//! `permissions` table.
//!
//! A permission name is `obj:act`. Casbin splits it on the **first** colon
//! into `(object, action)`, see [`parse_permission`]. `sql/permissions.json` is
//! exported from this module by the `permission_catalog` binary, and
//! `tests/permission_catalog.rs` keeps the two in sync.

use super::errors::{AuthError, Result};

/// One permission point.
pub struct PermissionPoint {
    /// Full permission name, e.g. `drone:control:acquire`.
    pub name: &'static str,
    /// Casbin object, e.g. `drone`.
    pub object: &'static str,
    /// Casbin action, e.g. `control:acquire`.
    pub act: &'static str,
    /// Description stored in `permissions.description`.
    pub description: &'static str,
}

/// Every permission point the API enforces.
pub const CATALOG: &[PermissionPoint] = &[
    PermissionPoint {
        name: "user:read",
        object: "user",
        act: "read",
        description: "查看用户与角色",
    },
    PermissionPoint {
        name: "user:write",
        object: "user",
        act: "write",
        description: "创建、修改、删除用户并分配角色",
    },
    PermissionPoint {
        name: "role:manage",
        object: "role",
        act: "manage",
        description: "管理角色、角色继承与权限点",
    },
    PermissionPoint {
        name: "tour:view",
        object: "tour",
        act: "view",
        description: "查看视频轮询方案",
    },
    PermissionPoint {
        name: "tour:manage",
        object: "tour",
        act: "manage",
        description: "管理视频轮询方案",
    },
    PermissionPoint {
        name: "vision:view",
        object: "vision",
        act: "view",
        description: "查看视觉检测节点与分析结果",
    },
    PermissionPoint {
        name: "vision:manage",
        object: "vision",
        act: "manage",
        description: "提交与删除视觉检测任务",
    },
    PermissionPoint {
        name: "system:config",
        object: "system",
        act: "config",
        description: "查看系统运行时配置（含连接串密码明文）",
    },
    PermissionPoint {
        name: "drone:view",
        object: "drone",
        act: "view",
        description: "查看无人机",
    },
    PermissionPoint {
        name: "drone:telemetry:read",
        object: "drone",
        act: "telemetry:read",
        description: "读取遥测",
    },
    PermissionPoint {
        name: "drone:control:acquire",
        object: "drone",
        act: "control:acquire",
        description: "获取控制权",
    },
    PermissionPoint {
        name: "drone:control:preempt",
        object: "drone",
        act: "control:preempt",
        description: "抢占控制权",
    },
    PermissionPoint {
        name: "drone:control:release",
        object: "drone",
        act: "control:release",
        description: "释放控制权",
    },
    PermissionPoint {
        name: "drone:control:force_release",
        object: "drone",
        act: "control:force_release",
        description: "强制释放控制权",
    },
    PermissionPoint {
        name: "drone:control:takeover",
        object: "drone",
        act: "control:takeover",
        description: "应答控制权交接请求",
    },
    PermissionPoint {
        name: "drone:command:send",
        object: "drone",
        act: "command:send",
        description: "下发指令",
    },
    PermissionPoint {
        name: "drone:manage",
        object: "drone",
        act: "manage",
        description: "管理无人机档案、航线与围栏",
    },
];

/// Role grants as `(role name, permission name)`.
pub const GRANTS: &[(&str, &str)] = &[
    ("Admin", "user:read"),
    ("Admin", "user:write"),
    ("Admin", "role:manage"),
    ("Admin", "tour:view"),
    ("Admin", "tour:manage"),
    ("Admin", "vision:view"),
    ("Admin", "vision:manage"),
    ("Admin", "system:config"),
    ("Admin", "drone:view"),
    ("Admin", "drone:telemetry:read"),
    ("Admin", "drone:control:acquire"),
    ("Admin", "drone:control:preempt"),
    ("Admin", "drone:control:release"),
    ("Admin", "drone:control:force_release"),
    ("Admin", "drone:control:takeover"),
    ("Admin", "drone:command:send"),
    ("Admin", "drone:manage"),
    ("Operator", "user:read"),
    ("Operator", "tour:view"),
    ("Operator", "tour:manage"),
    ("Operator", "vision:view"),
    ("Operator", "vision:manage"),
    ("Operator", "system:config"),
    ("Viewer", "tour:view"),
    ("Viewer", "vision:view"),
];

/// Look up a permission point by its full name.
pub fn find(name: &str) -> Option<&'static PermissionPoint> {
    CATALOG.iter().find(|p| p.name == name)
}

/// Split a permission name into its casbin object and action.
///
/// A name without a colon acts on any object. Invalid names (empty, holding
/// whitespace, or with an empty object or action) are rejected so that a typo
/// cannot silently widen or narrow a permission.
pub fn parse_permission(name: &str) -> Result<(&str, &str)> {
    let trimmed = name.trim();

    if trimmed.is_empty() {
        return Err(AuthError::BadRequest(
            "Permission name is empty".to_string(),
        ));
    }

    if trimmed.chars().any(|c| c.is_whitespace()) {
        return Err(AuthError::BadRequest(format!(
            "Permission name contains whitespace: {}",
            name
        )));
    }

    match trimmed.split_once(':') {
        Some((obj, act)) => {
            if obj.is_empty() || act.is_empty() {
                return Err(AuthError::BadRequest(format!(
                    "Permission name must be in `obj:act` form: {}",
                    name
                )));
            }
            Ok((obj, act))
        }
        None => Ok(("*", trimmed)),
    }
}

/// Serialize the catalog and the grants as the JSON document consumed by
/// `sql/migrate_permissions.py`.
///
/// `serde_json` sorts object keys, so the output is byte-stable.
pub fn export_json() -> String {
    let permissions: Vec<serde_json::Value> = CATALOG
        .iter()
        .map(|p| {
            serde_json::json!({
                "name": p.name,
                "object": p.object,
                "act": p.act,
                "description": p.description,
            })
        })
        .collect();

    let grants: Vec<serde_json::Value> = GRANTS
        .iter()
        .map(|(role, permission)| {
            serde_json::json!({ "role": role, "permission": permission })
        })
        .collect();

    let document = serde_json::json!({
        "permissions": permissions,
        "grants": grants,
    });

    let mut text = serde_json::to_string_pretty(&document).expect("catalog serializes");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_name_is_split_into_object_and_action() {
        assert_eq!(parse_permission("device:read").unwrap(), ("device", "read"));
        assert_eq!(parse_permission("read").unwrap(), ("*", "read"));
        assert!(parse_permission("").is_err());
        assert!(parse_permission("bad name").is_err());
        assert!(parse_permission("device:").is_err());
        assert!(parse_permission(":read").is_err());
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
    fn catalog_has_no_duplicate_names() {
        for (index, point) in CATALOG.iter().enumerate() {
            assert!(
                !CATALOG[..index].iter().any(|p| p.name == point.name),
                "duplicate permission point {}",
                point.name
            );
        }
    }

    #[test]
    fn catalog_has_the_expected_size() {
        assert_eq!(CATALOG.len(), 17);
        assert_eq!(GRANTS.len(), 25);
    }

    #[test]
    fn grants_reference_catalog_entries() {
        for (role, name) in GRANTS {
            assert!(
                find(name).is_some(),
                "grant for {role} references unknown permission {name}"
            );
        }
    }

    #[test]
    fn every_permission_point_is_granted_to_admin() {
        for point in CATALOG {
            assert!(
                GRANTS
                    .iter()
                    .any(|(role, name)| *role == "Admin" && *name == point.name),
                "Admin is missing the grant for {}",
                point.name
            );
        }
    }

    #[test]
    fn exported_json_is_valid_and_complete() {
        let text = export_json();
        let document: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(document["permissions"].as_array().unwrap().len(), 17);
        assert_eq!(document["grants"].as_array().unwrap().len(), 25);
        assert!(text.ends_with('\n'));
    }
}
