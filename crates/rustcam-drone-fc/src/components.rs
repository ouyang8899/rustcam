//! Component addressing: which component of a vehicle a command is for.
//!
//! MAVLink carries the addressee in the message body (`target_component`),
//! not in the frame header: the header component id identifies the sender.
//! One vehicle hosts several components (autopilot, camera, gimbal) and each
//! command kind goes to a different one, so the platform assigns a component
//! id per role.

use std::collections::BTreeMap;

use ::mavlink::dialects::ardupilotmega::MavComponent;

/// Role a command is addressed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentRole {
    /// Flight controller: navigation, takeoff, landing, return to launch, yaw.
    Autopilot,
    /// Camera: still and video capture.
    Camera,
    /// Gimbal: mount control.
    Gimbal,
}

impl ComponentRole {
    /// Key of the role in the assigned component table.
    pub fn key(&self) -> &'static str {
        match self {
            ComponentRole::Autopilot => "autopilot",
            ComponentRole::Camera => "camera",
            ComponentRole::Gimbal => "gimbal",
        }
    }

    /// Component id used when the platform assigned none.
    pub fn default_component_id(&self) -> u8 {
        match self {
            ComponentRole::Autopilot => MavComponent::MAV_COMP_ID_AUTOPILOT1 as u8,
            ComponentRole::Camera => MavComponent::MAV_COMP_ID_CAMERA as u8,
            ComponentRole::Gimbal => MavComponent::MAV_COMP_ID_GIMBAL as u8,
        }
    }
}

/// Component ids assigned by the platform, per role.
#[derive(Debug, Clone)]
pub struct ComponentTable {
    explicit: BTreeMap<String, u8>,
    registered_autopilot: u8,
}

impl Default for ComponentTable {
    fn default() -> ComponentTable {
        ComponentTable {
            explicit: BTreeMap::new(),
            registered_autopilot: ComponentRole::Autopilot.default_component_id(),
        }
    }
}

impl ComponentTable {
    /// Build the table from a platform assignment.
    ///
    /// Entries outside the valid component id range are dropped: an
    /// unusable id would silently misroute commands. The `autopilot` role is
    /// dropped as well: the flight controller component id is registered on
    /// its own field, and two sources for one address would fight.
    pub fn new(explicit: &BTreeMap<String, i32>, registered_autopilot: i32) -> ComponentTable {
        let explicit = explicit
            .iter()
            .filter(|(_, id)| **id > 0 && **id <= 255)
            .filter(|(role, _)| !role.eq_ignore_ascii_case(ComponentRole::Autopilot.key()))
            .map(|(role, id)| (role.trim().to_ascii_lowercase(), *id as u8))
            .collect();
        ComponentTable {
            explicit,
            registered_autopilot: registered_autopilot.clamp(1, 255) as u8,
        }
    }

    /// Component id the platform assigned for a role.
    pub fn assigned(&self, role: ComponentRole) -> Option<u8> {
        self.explicit.get(role.key()).copied()
    }

    /// Resolve the component id the commands of a role go to.
    ///
    /// Priority: the assigned component id, then the measured flight
    /// controller component id, then the registered one, then the MAVLink
    /// default for the role.
    pub fn resolve(&self, role: ComponentRole, measured_autopilot: Option<u8>) -> u8 {
        if let Some(id) = self.assigned(role) {
            return id;
        }
        match role {
            ComponentRole::Autopilot => measured_autopilot
                .filter(|id| *id > 0)
                .unwrap_or(self.registered_autopilot),
            _ => role.default_component_id(),
        }
    }
}

/// Target component ids of one vehicle, one per role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentTargets {
    pub autopilot: u8,
    pub camera: u8,
    pub gimbal: u8,
}

impl ComponentTargets {
    /// Resolve every role against the assigned table.
    pub fn resolve(table: &ComponentTable, measured_autopilot: Option<u8>) -> ComponentTargets {
        ComponentTargets {
            autopilot: table.resolve(ComponentRole::Autopilot, measured_autopilot),
            camera: table.resolve(ComponentRole::Camera, measured_autopilot),
            gimbal: table.resolve(ComponentRole::Gimbal, measured_autopilot),
        }
    }

    /// Component id of one role.
    pub fn of(&self, role: ComponentRole) -> u8 {
        match role {
            ComponentRole::Autopilot => self.autopilot,
            ComponentRole::Camera => self.camera,
            ComponentRole::Gimbal => self.gimbal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(explicit: &[(&str, i32)], registered: i32) -> ComponentTable {
        let explicit = explicit
            .iter()
            .map(|(role, id)| (role.to_string(), *id))
            .collect();
        ComponentTable::new(&explicit, registered)
    }

    #[test]
    fn default_component_ids_follow_the_mavlink_standard() {
        assert_eq!(ComponentRole::Autopilot.default_component_id(), 1);
        assert_eq!(ComponentRole::Camera.default_component_id(), 100);
        assert_eq!(ComponentRole::Gimbal.default_component_id(), 154);
    }

    #[test]
    fn role_keys_are_stable() {
        assert_eq!(ComponentRole::Autopilot.key(), "autopilot");
        assert_eq!(ComponentRole::Camera.key(), "camera");
        assert_eq!(ComponentRole::Gimbal.key(), "gimbal");
    }

    #[test]
    fn assigned_component_id_wins_over_measurement() {
        let table = table(&[("camera", 42)], 1);
        assert_eq!(table.resolve(ComponentRole::Camera, Some(7)), 42);
        assert_eq!(table.assigned(ComponentRole::Camera), Some(42));
        assert_eq!(table.assigned(ComponentRole::Gimbal), None);
    }

    #[test]
    fn measured_component_id_wins_over_the_registered_one() {
        let table = table(&[], 5);
        assert_eq!(table.resolve(ComponentRole::Autopilot, Some(9)), 9);
        assert_eq!(table.resolve(ComponentRole::Autopilot, None), 5);
    }

    #[test]
    fn roles_without_assignment_fall_back_to_the_standard_id() {
        let table = table(&[], 1);
        assert_eq!(table.resolve(ComponentRole::Camera, Some(3)), 100);
        assert_eq!(table.resolve(ComponentRole::Gimbal, Some(3)), 154);
    }

    #[test]
    fn unusable_component_ids_are_dropped() {
        let table = table(&[("camera", 0), ("gimbal", 300)], 1);
        assert_eq!(table.assigned(ComponentRole::Camera), None);
        assert_eq!(table.assigned(ComponentRole::Gimbal), None);
    }

    /// 飞控组件 id 由登记字段决定：组件表里再写一份会被忽略。
    #[test]
    fn autopilot_role_is_not_taken_from_the_component_table() {
        let table = table(&[("autopilot", 42)], 1);
        assert_eq!(table.assigned(ComponentRole::Autopilot), None);
        assert_eq!(table.resolve(ComponentRole::Autopilot, Some(7)), 7);
    }

    #[test]
    fn targets_resolve_every_role() {
        let table = table(&[("camera", 100)], 1);
        let targets = ComponentTargets::resolve(&table, Some(1));
        assert_eq!(targets.of(ComponentRole::Autopilot), 1);
        assert_eq!(targets.of(ComponentRole::Camera), 100);
        assert_eq!(targets.of(ComponentRole::Gimbal), 154);
    }
}
