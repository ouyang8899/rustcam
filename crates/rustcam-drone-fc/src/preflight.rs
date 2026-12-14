//! Command preflight checks.
//!
//! A real flight controller refuses commands that do not make sense in the
//! current state: taking off without a GPS lock, landing while already on the
//! ground, taking a photo while disarmed. The simulator must refuse them the
//! same way, otherwise it cannot reveal whether the platform handles refusals.
//!
//! Thresholds live in [`PreflightRules`] rather than in the code so they can be
//! corrected after measuring real hardware.

use ::mavlink::dialects::ardupilotmega::{MavCmd, MavResult};

/// Flight state the checks depend on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlightContext {
    pub armed: bool,
    pub in_air: bool,
    /// GPS fix quality: 0 = none, 1 = 2D, 2 = 3D, 3 = DGPS.
    pub gps_fix: u8,
    pub battery_pct: f64,
}

/// Outcome of a preflight check.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Accept,
    Reject { result: MavResult, reason: String },
}

/// Tunable thresholds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreflightRules {
    /// Minimum GPS fix quality required for takeoff (2 = 3D fix).
    pub min_gps_fix: u8,
    /// Minimum battery percentage required for takeoff.
    pub min_battery_pct: f64,
    /// Whether takeoff requires the vehicle to be armed.
    pub require_armed_for_takeoff: bool,
    /// Whether camera commands require the vehicle to be armed.
    pub require_armed_for_camera: bool,
    /// Whether gimbal commands require the vehicle to be armed.
    pub require_armed_for_gimbal: bool,
}

impl Default for PreflightRules {
    fn default() -> Self {
        PreflightRules {
            min_gps_fix: 2,
            min_battery_pct: 20.0,
            require_armed_for_takeoff: true,
            require_armed_for_camera: true,
            require_armed_for_gimbal: false,
        }
    }
}

/// Decide whether a command may be executed in the given state.
#[allow(deprecated)] // MAV_CMD_DO_MOUNT_CONTROL is legacy but still used by the platform.
pub fn check_command(cmd: MavCmd, ctx: &FlightContext, rules: &PreflightRules) -> Verdict {
    let denied = |reason: &str| Verdict::Reject {
        result: MavResult::MAV_RESULT_DENIED,
        reason: reason.to_string(),
    };

    match cmd {
        MavCmd::MAV_CMD_NAV_TAKEOFF | MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF => {
            if ctx.gps_fix < rules.min_gps_fix {
                return denied(&format!(
                    "gps fix {} is below the required {}",
                    ctx.gps_fix, rules.min_gps_fix
                ));
            }
            if ctx.battery_pct < rules.min_battery_pct {
                return denied(&format!(
                    "battery {:.0}% is below the required {:.0}%",
                    ctx.battery_pct, rules.min_battery_pct
                ));
            }
            if rules.require_armed_for_takeoff && !ctx.armed {
                return denied("takeoff requires the vehicle to be armed");
            }
            if ctx.in_air {
                return denied("vehicle is already airborne");
            }
            Verdict::Accept
        }
        MavCmd::MAV_CMD_NAV_LAND => {
            if !ctx.in_air {
                return denied("vehicle is not airborne");
            }
            Verdict::Accept
        }
        MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH => {
            if !ctx.in_air {
                return denied("vehicle is not airborne");
            }
            Verdict::Accept
        }
        MavCmd::MAV_CMD_DO_REPOSITION => {
            if !ctx.in_air {
                return denied("vehicle is not airborne");
            }
            Verdict::Accept
        }
        MavCmd::MAV_CMD_CONDITION_YAW => {
            if !ctx.in_air {
                return denied("vehicle is not airborne");
            }
            Verdict::Accept
        }
        MavCmd::MAV_CMD_DO_MOUNT_CONTROL => {
            if rules.require_armed_for_gimbal && !ctx.armed {
                return denied("gimbal control requires the vehicle to be armed");
            }
            Verdict::Accept
        }
        MavCmd::MAV_CMD_IMAGE_START_CAPTURE | MavCmd::MAV_CMD_VIDEO_START_CAPTURE => {
            if rules.require_armed_for_camera && !ctx.armed {
                return denied("camera capture requires the vehicle to be armed");
            }
            Verdict::Accept
        }
        _ => Verdict::Accept,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn airborne() -> FlightContext {
        FlightContext {
            armed: true,
            in_air: true,
            gps_fix: 3,
            battery_pct: 90.0,
        }
    }

    fn grounded() -> FlightContext {
        FlightContext {
            armed: false,
            in_air: false,
            gps_fix: 3,
            battery_pct: 90.0,
        }
    }

    #[test]
    fn takeoff_is_accepted_with_gps_lock_and_battery() {
        let ctx = FlightContext {
            armed: true,
            in_air: false,
            ..grounded()
        };
        assert_eq!(
            check_command(
                MavCmd::MAV_CMD_NAV_TAKEOFF,
                &ctx,
                &PreflightRules::default()
            ),
            Verdict::Accept
        );
    }

    #[test]
    fn takeoff_is_denied_without_gps_lock() {
        let ctx = FlightContext {
            gps_fix: 0,
            in_air: false,
            ..grounded()
        };
        let verdict = check_command(
            MavCmd::MAV_CMD_NAV_TAKEOFF,
            &ctx,
            &PreflightRules::default(),
        );
        assert!(matches!(verdict, Verdict::Reject { .. }));
    }

    #[test]
    fn takeoff_is_denied_on_low_battery() {
        let ctx = FlightContext {
            battery_pct: 5.0,
            in_air: false,
            ..grounded()
        };
        let verdict = check_command(
            MavCmd::MAV_CMD_NAV_TAKEOFF,
            &ctx,
            &PreflightRules::default(),
        );
        assert!(matches!(verdict, Verdict::Reject { .. }));
    }

    #[test]
    fn takeoff_is_denied_when_already_airborne() {
        assert!(matches!(
            check_command(
                MavCmd::MAV_CMD_NAV_TAKEOFF,
                &airborne(),
                &PreflightRules::default()
            ),
            Verdict::Reject { .. }
        ));
    }

    /// 飞控不会在未解锁时起飞，模拟器要如实反映。
    #[test]
    fn takeoff_requires_the_vehicle_to_be_armed() {
        assert!(matches!(
            check_command(
                MavCmd::MAV_CMD_NAV_TAKEOFF,
                &grounded(),
                &PreflightRules::default()
            ),
            Verdict::Reject { .. }
        ));
        let armed = FlightContext {
            armed: true,
            ..grounded()
        };
        assert_eq!(
            check_command(
                MavCmd::MAV_CMD_NAV_TAKEOFF,
                &armed,
                &PreflightRules::default()
            ),
            Verdict::Accept
        );
        // The VTOL takeoff follows the same rules.
        assert!(matches!(
            check_command(
                MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF,
                &grounded(),
                &PreflightRules::default()
            ),
            Verdict::Reject { .. }
        ));
    }

    #[test]
    fn land_is_denied_when_grounded() {
        assert!(matches!(
            check_command(
                MavCmd::MAV_CMD_NAV_LAND,
                &grounded(),
                &PreflightRules::default()
            ),
            Verdict::Reject { .. }
        ));
    }

    #[test]
    fn camera_capture_requires_armed_by_default() {
        assert!(matches!(
            check_command(
                MavCmd::MAV_CMD_IMAGE_START_CAPTURE,
                &grounded(),
                &PreflightRules::default()
            ),
            Verdict::Reject { .. }
        ));
    }

    #[test]
    fn gimbal_does_not_require_armed_by_default() {
        assert_eq!(
            check_command(
                MavCmd::MAV_CMD_DO_MOUNT_CONTROL,
                &grounded(),
                &PreflightRules::default()
            ),
            Verdict::Accept
        );
    }

    #[test]
    fn rules_can_require_armed_for_gimbal() {
        let rules = PreflightRules {
            require_armed_for_gimbal: true,
            ..PreflightRules::default()
        };
        assert!(matches!(
            check_command(MavCmd::MAV_CMD_DO_MOUNT_CONTROL, &grounded(), &rules),
            Verdict::Reject { .. }
        ));
    }
}
