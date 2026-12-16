//! Flight state machine of the simulated vehicle.
//!
//! The state machine is deliberately independent of the platform adapter: the
//! simulator must behave like a flight controller, not like a mirror of what
//! the adapter happens to implement.

use std::time::Duration;

use ::mavlink::dialects::ardupilotmega::{
    GpsFixType, MavBatteryFunction, MavBatteryType, MavCmd, MavFrame, MavLandedState, MavMessage,
    MavMissionResult, MavModeFlag, MavParamType, MavProtocolCapability, MavResult, MavSeverity,
    MavState, MavSysStatusSensor, ATTITUDE_DATA, ATTITUDE_QUATERNION_DATA, BATTERY_STATUS_DATA,
    COMMAND_ACK_DATA, EXTENDED_SYS_STATE_DATA, GLOBAL_POSITION_INT_DATA, GPS_RAW_INT_DATA,
    HEARTBEAT_DATA, HOME_POSITION_DATA, MISSION_ACK_DATA, MISSION_CURRENT_DATA,
    MISSION_ITEM_REACHED_DATA, MISSION_REQUEST_INT_DATA, PARAM_VALUE_DATA, RADIO_STATUS_DATA,
    STATUSTEXT_DATA, SYS_STATUS_DATA, VFR_HUD_DATA,
};
use ::mavlink::MavHeader;
use ::mavlink::{connect_async, AsyncConnection, AsyncMavConnection};

use crate::dynamics::MotionLimits;
use crate::profile::Autopilot;
use crate::SimulatorOptions;
use rustcam_drone_fc::preflight::{FlightContext, PreflightRules};
use rustcam_drone_fc::profile::{
    PX4_MAIN_MODE_AUTO, PX4_MAIN_MODE_MANUAL, PX4_MAIN_MODE_RATTITUDE, PX4_SUB_MODE_AUTO_MISSION,
};

/// ArduPilot `AUTO` mode value for a multirotor.
const ARDUPILOT_AUTO_MODE: u32 = 3;

/// Simulation tick period, in seconds.
pub const TICK_SECS: f64 = 0.1;
/// `AUTOPILOT_VERSION` resend period, in seconds.
pub const VERSION_REPORT_SECS: u64 = 5;
/// Default unique id reported in `AUTOPILOT_VERSION.uid`.
pub const DEFAULT_UID: u64 = 0x0011_2233_4455_6677;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Takeoff,
    GoTo,
    Land,
    Rtl,
    Hover,
    Mission,
}

#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
}

/// One uploaded mission item.
#[derive(Debug, Clone, Copy)]
pub struct SimMissionItem {
    pub command: MavCmd,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    pub hold_sec: f64,
}

pub struct Vehicle {
    autopilot: Autopilot,
    lat: f64,
    lon: f64,
    alt: f64,
    home_lat: f64,
    home_lon: f64,
    home_alt: f64,
    armed: bool,
    battery: f64,
    phase: Phase,
    target: Option<Target>,
    takeoff_alt: f64,
    custom_mode: u32,
    yaw_deg: f64,
    /// Flight controller unique id (`AUTOPILOT_VERSION.uid`).
    uid: u64,
    /// `AUTOPILOT_VERSION_REQUEST` received: reply with one `AUTOPILOT_VERSION`.
    pub version_requested: bool,
    limits: MotionLimits,
    /// GPS fix quality: 0 = none, 1 = 2D, 2 = 3D, 3 = DGPS.
    gps_fix: u8,
    /// Thresholds used by the preflight checks.
    rules: PreflightRules,
    /// Battery percentage below which the failsafe engages.
    pub battery_failsafe: f64,
    /// Set when a failsafe is active; reported through STATUSTEXT.
    pub failsafe_active: bool,
    /// Seconds since the simulator started; drives the fault injection schedule.
    pub elapsed_secs: f64,
    /// GPS loss injection time, in seconds since start.
    pub gps_loss_at: Option<f64>,
    /// Link drop injection time, in seconds since start.
    pub link_drop_at: Option<f64>,
    /// Battery drain rate in percent per second.
    battery_drain: f64,
    /// Onboard parameters addressed by PARAM_REQUEST_READ / PARAM_SET.
    params: [f32; 8],
    /// Mission items uploaded by the ground station.
    mission_items: Vec<SimMissionItem>,
    /// Number of mission items the ground station announced.
    mission_expected: u16,
    /// Index of the mission item the vehicle is flying.
    mission_index: usize,
    /// Messages produced by incoming requests, drained and sent by the link.
    outbox: Vec<MavMessage>,
}

impl Vehicle {
    pub fn new(
        autopilot: Autopilot,
        lat: f64,
        lon: f64,
        uid: u64,
        home_alt: f64,
        limits: MotionLimits,
    ) -> Vehicle {
        Vehicle {
            autopilot,
            lat,
            lon,
            alt: home_alt,
            home_lat: lat,
            home_lon: lon,
            home_alt,
            armed: false,
            battery: 96.0,
            phase: Phase::Idle,
            target: None,
            takeoff_alt: home_alt + 10.0,
            custom_mode: default_mode(autopilot),
            yaw_deg: 0.0,
            uid,
            version_requested: false,
            limits,
            gps_fix: 3,
            rules: PreflightRules::default(),
            battery_failsafe: 20.0,
            failsafe_active: false,
            elapsed_secs: 0.0,
            gps_loss_at: None,
            link_drop_at: None,
            battery_drain: 0.02,
            params: [0.0; 8],
            mission_items: Vec::new(),
            mission_expected: 0,
            mission_index: 0,
            outbox: Vec::new(),
        }
    }

    /// State the contract's preflight rules depend on.
    pub fn flight_context(&self) -> FlightContext {
        FlightContext {
            armed: self.armed,
            in_air: self.alt > self.home_alt + 0.5,
            gps_fix: self.gps_fix,
            battery_pct: self.battery,
        }
    }

    fn set_px4_mode(&mut self, main: u32, sub: u32) {
        self.custom_mode = ((sub & 0xFF) << 24) | ((main & 0xFF) << 16);
        if main == PX4_MAIN_MODE_AUTO && sub == PX4_SUB_MODE_AUTO_MISSION {
            self.start_mission();
        }
    }

    /// The mission mode starts the uploaded mission, also when the vehicle is
    /// already airborne.
    fn start_mission(&mut self) {
        if self.mission_expected > 0 && self.mission_items.len() as u16 == self.mission_expected {
            self.phase = Phase::Mission;
            self.mission_index = 0;
        }
    }

    fn set_guided(&mut self) {
        match self.autopilot {
            Autopilot::Px4 => self.set_px4_mode(4, 3), // AUTO.LOITER
            Autopilot::ArduPilot => self.custom_mode = 4,
        }
    }

    /// Ask the ground station for one mission item.
    fn request_mission_item(&mut self, seq: u16) {
        self.outbox
            .push(MavMessage::MISSION_REQUEST_INT(MISSION_REQUEST_INT_DATA {
                target_system: 1,
                target_component: 1,
                seq,
            }));
    }

    pub fn heartbeat(&self) -> MavMessage {
        let mut base = MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED;
        if self.armed {
            base |= MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED;
        }
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: self.custom_mode,
            mavtype: self.autopilot.vehicle_type(),
            autopilot: self.autopilot.mav(),
            base_mode: base,
            system_status: if self.armed {
                MavState::MAV_STATE_ACTIVE
            } else {
                MavState::MAV_STATE_STANDBY
            },
            mavlink_version: 3,
        })
    }

    /// Firmware version information carrying the unique id.
    ///
    /// The `uid` field is the 64-bit identifier of a MAVLink 2
    /// `AUTOPILOT_VERSION`; the platform-side registration must match it (an
    /// empty registration disables the check).
    pub fn autopilot_version(&self) -> MavMessage {
        let capabilities = MavProtocolCapability::MAV_PROTOCOL_CAPABILITY_MISSION_FLOAT
            | MavProtocolCapability::MAV_PROTOCOL_CAPABILITY_PARAM_FLOAT
            | MavProtocolCapability::MAV_PROTOCOL_CAPABILITY_SET_POSITION_TARGET_GLOBAL_INT
            | MavProtocolCapability::MAV_PROTOCOL_CAPABILITY_MAVLINK2;
        MavMessage::AUTOPILOT_VERSION(::mavlink::dialects::ardupilotmega::AUTOPILOT_VERSION_DATA {
            capabilities,
            uid: self.uid,
            // Version number per MAVLink encoding: major<<24 | minor<<16 | patch<<8 | type.
            flight_sw_version: 1 << 24,
            middleware_sw_version: 0,
            os_sw_version: 0,
            board_version: 0,
            vendor_id: 0,
            product_id: 0,
            flight_custom_version: *b"SIMUATOR",
            middleware_custom_version: [0; 8],
            os_custom_version: [0; 8],
        })
    }

    pub fn telemetry(&self) -> Vec<MavMessage> {
        let rel_alt = (self.alt - self.home_alt).max(0.0);
        let mut msgs = vec![
            MavMessage::ATTITUDE(ATTITUDE_DATA {
                time_boot_ms: 0,
                roll: 0.0,
                pitch: 0.0,
                yaw: (self.yaw_deg).to_radians() as f32,
                rollspeed: 0.0,
                pitchspeed: 0.0,
                yawspeed: 0.0,
            }),
            MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
                time_boot_ms: 0,
                lat: (self.lat * 1e7).round() as i32,
                lon: (self.lon * 1e7).round() as i32,
                alt: (self.alt * 1000.0).round() as i32,
                relative_alt: (rel_alt * 1000.0).round() as i32,
                vx: 0,
                vy: 0,
                vz: 0,
                hdg: ((self.yaw_deg.rem_euclid(360.0)) * 100.0).round() as u16,
            }),
            MavMessage::GPS_RAW_INT(GPS_RAW_INT_DATA {
                time_usec: 0,
                lat: (self.lat * 1e7).round() as i32,
                lon: (self.lon * 1e7).round() as i32,
                alt: (self.alt * 1000.0).round() as i32,
                eph: 80,
                epv: 120,
                vel: 0,
                cog: 0,
                fix_type: GpsFixType::GPS_FIX_TYPE_3D_FIX,
                satellites_visible: 16,
            }),
            MavMessage::SYS_STATUS(SYS_STATUS_DATA {
                onboard_control_sensors_present: MavSysStatusSensor::empty(),
                onboard_control_sensors_enabled: MavSysStatusSensor::empty(),
                onboard_control_sensors_health: MavSysStatusSensor::empty(),
                load: 120,
                voltage_battery: 16_600,
                current_battery: 800,
                battery_remaining: self.battery.clamp(0.0, 100.0) as i8,
                drop_rate_comm: 0,
                errors_comm: 0,
                errors_count1: 0,
                errors_count2: 0,
                errors_count3: 0,
                errors_count4: 0,
            }),
            MavMessage::HOME_POSITION(HOME_POSITION_DATA {
                latitude: (self.home_lat * 1e7).round() as i32,
                longitude: (self.home_lon * 1e7).round() as i32,
                altitude: (self.home_alt * 1000.0).round() as i32,
                x: 0.0,
                y: 0.0,
                z: 0.0,
                q: [1.0, 0.0, 0.0, 0.0],
                approach_x: 0.0,
                approach_y: 0.0,
                approach_z: 0.0,
            }),
            MavMessage::EXTENDED_SYS_STATE(EXTENDED_SYS_STATE_DATA {
                vtol_state:
                    ::mavlink::dialects::ardupilotmega::MavVtolState::MAV_VTOL_STATE_UNDEFINED,
                landed_state: if self.armed && rel_alt > 0.5 {
                    MavLandedState::MAV_LANDED_STATE_IN_AIR
                } else {
                    MavLandedState::MAV_LANDED_STATE_ON_GROUND
                },
            }),
            MavMessage::ATTITUDE_QUATERNION(ATTITUDE_QUATERNION_DATA {
                time_boot_ms: 0,
                q1: 1.0,
                q2: 0.0,
                q3: 0.0,
                q4: 0.0,
                rollspeed: 0.0,
                pitchspeed: 0.0,
                yawspeed: 0.0,
            }),
            MavMessage::VFR_HUD(VFR_HUD_DATA {
                airspeed: 0.0,
                groundspeed: 0.0,
                alt: self.alt as f32,
                climb: 0.0,
                heading: self.yaw_deg as i16,
                throttle: 50,
            }),
            MavMessage::BATTERY_STATUS(BATTERY_STATUS_DATA {
                current_consumed: -1,
                energy_consumed: -1,
                temperature: i16::MAX,
                voltages: {
                    let mut cells = [u16::MAX; 10];
                    cells[0] = (self.battery * 120.0) as u16;
                    cells
                },
                current_battery: -1,
                id: 0,
                battery_function: MavBatteryFunction::MAV_BATTERY_FUNCTION_ALL,
                mavtype: MavBatteryType::MAV_BATTERY_TYPE_LIPO,
                battery_remaining: self.battery as i8,
            }),
            MavMessage::RADIO_STATUS(RADIO_STATUS_DATA {
                rssi: 200,
                remrssi: 200,
                ..Default::default()
            }),
        ];

        if self.failsafe_active {
            msgs.push(MavMessage::STATUSTEXT(STATUSTEXT_DATA {
                severity: MavSeverity::MAV_SEVERITY_CRITICAL,
                text: "Battery failsafe: returning to launch".into(),
            }));
        }

        msgs
    }

    pub fn step(&mut self, dt: f64) {
        self.elapsed_secs += dt;
        self.apply_faults();
        self.apply_failsafe();

        if self.armed {
            self.battery = (self.battery - self.battery_drain * dt).max(0.0);
        }
        match self.phase {
            Phase::Idle | Phase::Hover => {}
            Phase::Takeoff => {
                self.alt += 2.0 * dt;
                if self.alt >= self.takeoff_alt {
                    self.alt = self.takeoff_alt;
                    // A take-off inside a mission continues with the next item.
                    self.phase = if self.mission_expected > 0 {
                        Phase::Mission
                    } else {
                        Phase::Hover
                    };
                }
            }
            Phase::Mission => {
                self.step_mission(dt);
            }
            Phase::GoTo => {
                if let Some(t) = self.target {
                    let reached = self.move_towards(t, 8.0, dt);
                    if reached {
                        self.phase = Phase::Hover;
                    }
                } else {
                    self.phase = Phase::Hover;
                }
            }
            Phase::Rtl => {
                let home = Target {
                    lat: self.home_lat,
                    lon: self.home_lon,
                    alt: self.home_alt + 15.0,
                };
                let reached = self.move_towards(home, 10.0, dt);
                if reached {
                    self.phase = Phase::Land;
                }
            }
            Phase::Land => {
                self.alt -= 1.5 * dt;
                if self.alt <= self.home_alt {
                    self.alt = self.home_alt;
                    self.armed = false;
                    self.phase = Phase::Idle;
                    self.set_guided();
                }
            }
        }
    }

    /// Fly the current mission item and advance when it is done.
    fn step_mission(&mut self, dt: f64) {
        let Some(item) = self.mission_items.get(self.mission_index).copied() else {
            self.phase = Phase::Hover;
            return;
        };
        match item.command {
            MavCmd::MAV_CMD_NAV_TAKEOFF => {
                self.takeoff_alt = self.home_alt + item.alt;
                self.phase = Phase::Takeoff;
                self.mission_index += 1;
            }
            MavCmd::MAV_CMD_NAV_WAYPOINT => {
                let target = Target {
                    lat: item.lat,
                    lon: item.lon,
                    alt: self.home_alt + item.alt,
                };
                if self.move_towards(target, 8.0, dt) {
                    self.outbox.push(MavMessage::MISSION_ITEM_REACHED(
                        MISSION_ITEM_REACHED_DATA {
                            seq: self.mission_index as u16,
                        },
                    ));
                    self.mission_index += 1;
                    if self.mission_index as u16 >= self.mission_expected {
                        self.phase = Phase::Hover;
                    }
                }
            }
            MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH => {
                self.phase = Phase::Rtl;
                self.mission_index += 1;
            }
            MavCmd::MAV_CMD_NAV_LAND => {
                self.phase = Phase::Land;
                self.mission_index += 1;
            }
            _ => {
                self.mission_index += 1;
            }
        }
        self.outbox
            .push(MavMessage::MISSION_CURRENT(MISSION_CURRENT_DATA {
                seq: self.mission_index as u16,
            }));
    }

    /// Apply the configured fault injection schedule.
    fn apply_faults(&mut self) {
        if let Some(at) = self.gps_loss_at {
            if self.elapsed_secs >= at {
                self.gps_fix = 0;
            }
        }
    }

    /// Engage the failsafe when the battery drops below the threshold.
    ///
    /// A real autopilot returns home on low battery rather than continuing the
    /// mission, and the platform has to observe that behaviour.
    fn apply_failsafe(&mut self) {
        if self.failsafe_active {
            return;
        }
        if self.battery < self.battery_failsafe && self.phase != Phase::Idle {
            self.failsafe_active = true;
            self.phase = Phase::Rtl;
            tracing::warn!(
                battery = self.battery,
                threshold = self.battery_failsafe,
                "battery failsafe engaged; returning to launch"
            );
        }
    }

    fn move_towards(&mut self, target: Target, speed: f64, dt: f64) -> bool {
        let step = crate::dynamics::step_towards(
            self.lat,
            self.lon,
            self.alt,
            target.lat,
            target.lon,
            target.alt,
            speed,
            dt,
            &self.limits,
        );
        self.lat = step.lat;
        self.lon = step.lon;
        self.alt = step.alt;
        self.yaw_deg = step.yaw_deg;
        step.reached
    }

    pub fn on_message(&mut self, msg: MavMessage) -> Option<(MavCmd, MavResult)> {
        match msg {
            MavMessage::COMMAND_LONG(cmd) => {
                let result = self.apply_command(cmd.command, &cmd);
                Some((cmd.command, result))
            }
            MavMessage::SET_POSITION_TARGET_GLOBAL_INT(target) => {
                if target.coordinate_frame == MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT
                    || target.coordinate_frame == MavFrame::MAV_FRAME_GLOBAL_INT
                {
                    self.target = Some(Target {
                        lat: target.lat_int as f64 / 1e7,
                        lon: target.lon_int as f64 / 1e7,
                        alt: self.home_alt + target.alt as f64,
                    });
                    self.phase = Phase::GoTo;
                    self.set_guided();
                }
                None
            }
            MavMessage::MISSION_COUNT(count) => {
                // The ground station announces how many items it will upload:
                // the flight controller asks for them one by one.
                self.mission_items.clear();
                self.mission_expected = count.count;
                if count.count > 0 {
                    self.request_mission_item(0);
                }
                None
            }
            MavMessage::MISSION_ITEM_INT(item) => {
                self.mission_items.push(SimMissionItem {
                    command: item.command,
                    lat: item.x as f64 / 1e7,
                    lon: item.y as f64 / 1e7,
                    alt: item.z as f64,
                    hold_sec: item.param3 as f64,
                });
                let next = self.mission_items.len() as u16;
                if next < self.mission_expected {
                    self.request_mission_item(next);
                } else {
                    self.outbox.push(MavMessage::MISSION_ACK(MISSION_ACK_DATA {
                        target_system: 1,
                        target_component: 1,
                        mavtype: MavMissionResult::MAV_MISSION_ACCEPTED,
                    }));
                }
                None
            }
            MavMessage::SET_MODE(mode) => {
                // PX4 only honours the custom mode when the flag is set.
                if mode
                    .base_mode
                    .contains(MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED)
                {
                    self.custom_mode = mode.custom_mode;
                }
                None
            }
            MavMessage::AUTOPILOT_VERSION_REQUEST(_) => {
                // After connecting the adapter requests the firmware version:
                // reply with an AUTOPILOT_VERSION carrying the uid.
                self.version_requested = true;
                None
            }
            MavMessage::PARAM_REQUEST_READ(req) => {
                let idx = self.param_index(&req.param_id[..]);
                let value = self.params.get(idx as usize).copied().unwrap_or(0.0);
                self.outbox.push(MavMessage::PARAM_VALUE(PARAM_VALUE_DATA {
                    param_value: value,
                    param_count: self.params.len() as u16,
                    param_index: idx,
                    param_id: param_name(idx).into(),
                    param_type: MavParamType::MAV_PARAM_TYPE_REAL32,
                }));
                None
            }
            MavMessage::PARAM_SET(set) => {
                let idx = self.param_index(&set.param_id[..]);
                if let Some(slot) = self.params.get_mut(idx as usize) {
                    *slot = set.param_value;
                }
                self.outbox.push(MavMessage::PARAM_VALUE(PARAM_VALUE_DATA {
                    param_value: set.param_value,
                    param_count: self.params.len() as u16,
                    param_index: idx,
                    param_id: param_name(idx).into(),
                    param_type: MavParamType::MAV_PARAM_TYPE_REAL32,
                }));
                None
            }
            _ => None,
        }
    }

    fn param_index(&self, id: &[u8]) -> u16 {
        let len = id.iter().position(|&b| b == 0).unwrap_or(id.len());
        let id = &id[..len];
        PARAM_NAMES
            .iter()
            .position(|n| n.as_bytes() == id)
            .unwrap_or(0) as u16
    }

    fn apply_command(
        &mut self,
        command: MavCmd,
        cmd: &::mavlink::dialects::ardupilotmega::COMMAND_LONG_DATA,
    ) -> MavResult {
        let ctx = self.flight_context();
        if let Err(reason) = crate::preflight::evaluate(command, &ctx, &self.rules) {
            tracing::warn!(command = ?command, reason = %reason, "command rejected by preflight");
            return MavResult::MAV_RESULT_DENIED;
        }
        match command {
            MavCmd::MAV_CMD_COMPONENT_ARM_DISARM => {
                self.armed = cmd.param1 > 0.5;
                if self.armed {
                    self.phase = Phase::Hover;
                }
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_NAV_TAKEOFF | MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF => {
                // PX4 reads param7 as AMSL, ArduPilot as height above home.
                let rel = match self.autopilot {
                    Autopilot::Px4 => cmd.param7 as f64 - self.home_alt,
                    Autopilot::ArduPilot => cmd.param7 as f64,
                };
                let rel = if rel > 0.5 { rel } else { 10.0 };
                self.takeoff_alt = self.home_alt + rel;
                self.phase = Phase::Takeoff;
                match self.autopilot {
                    Autopilot::Px4 => {
                        if command == MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF {
                            self.set_px4_mode(4, 10); // AUTO.VTOL_TAKEOFF
                        } else {
                            self.set_px4_mode(4, 2); // AUTO.TAKEOFF
                        }
                    }
                    Autopilot::ArduPilot => self.custom_mode = 4,
                }
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_NAV_LAND => {
                self.armed = true;
                self.phase = Phase::Land;
                match self.autopilot {
                    Autopilot::Px4 => self.set_px4_mode(4, 6),
                    Autopilot::ArduPilot => self.custom_mode = 9,
                }
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH => {
                self.armed = true;
                self.phase = Phase::Rtl;
                match self.autopilot {
                    Autopilot::Px4 => self.set_px4_mode(4, 5),
                    Autopilot::ArduPilot => self.custom_mode = 6,
                }
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_DO_REPOSITION => {
                // DO_REPOSITION param7 is AMSL, matching the adapter's conversion
                // (relative altitude + home_alt); an invalid param7 keeps the
                // current altitude.
                let alt_amsl = if cmd.param7.is_finite() && cmd.param7 > 0.0 {
                    cmd.param7 as f64
                } else {
                    self.alt
                };
                self.target = Some(Target {
                    lat: cmd.param5 as f64,
                    lon: cmd.param6 as f64,
                    alt: alt_amsl,
                });
                self.armed = true;
                self.phase = Phase::GoTo;
                match self.autopilot {
                    Autopilot::Px4 => self.set_px4_mode(4, 3),
                    Autopilot::ArduPilot => self.custom_mode = 4,
                }
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_CONDITION_YAW => {
                // Absolute heading: param1 is the angle in degrees, param2 the rate.
                self.yaw_deg = (cmd.param1 as f64).rem_euclid(360.0);
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_DO_SET_MODE => {
                match self.autopilot {
                    // PX4 forwards the COMMAND_LONG parameters into its internal
                    // command and reads param2 as the main mode byte and param3
                    // as the sub mode byte; a packed custom mode lands on main
                    // mode 0 and is refused with "Unsupported main mode".
                    Autopilot::Px4 => {
                        let main = cmd.param2 as u32;
                        if !(PX4_MAIN_MODE_MANUAL..=PX4_MAIN_MODE_RATTITUDE).contains(&main) {
                            tracing::warn!(main, "Unsupported main mode");
                            return MavResult::MAV_RESULT_DENIED;
                        }
                        self.set_px4_mode(main, cmd.param3 as u32);
                    }
                    // ArduPilot reads param2 as the numeric mode.
                    Autopilot::ArduPilot => {
                        let custom = cmd.param2 as u32;
                        if custom > 0 {
                            self.custom_mode = custom;
                        }
                        if custom == ARDUPILOT_AUTO_MODE {
                            self.start_mission();
                        }
                    }
                }
                MavResult::MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_DO_MOUNT_CONTROL
            | MavCmd::MAV_CMD_IMAGE_START_CAPTURE
            | MavCmd::MAV_CMD_VIDEO_START_CAPTURE
            | MavCmd::MAV_CMD_VIDEO_STOP_CAPTURE => MavResult::MAV_RESULT_ACCEPTED,
            _ => MavResult::MAV_RESULT_UNSUPPORTED,
        }
    }
}

const PARAM_NAMES: [&str; 8] = [
    "FS_BATT_LOW",
    "FS_GCS_ENABLE",
    "RTL_ALT",
    "WPNAV_SPEED",
    "MOT_SPIN_MIN",
    "ANGLE_MAX",
    "SYSID_THISMAV",
    "SIM_GPS_FIX",
];

fn param_name(idx: u16) -> &'static str {
    PARAM_NAMES.get(idx as usize).copied().unwrap_or("PARAM")
}

fn default_mode(autopilot: Autopilot) -> u32 {
    match autopilot {
        Autopilot::Px4 => (3 << 24) | (4 << 16), // AUTO.LOITER
        Autopilot::ArduPilot => 4,               // GUIDED
    }
}

fn header(system_id: u32) -> MavHeader {
    MavHeader {
        system_id,
        component_id: 1,
        sequence: 0,
    }
}

async fn send_many(
    conn: &AsyncConnection<MavMessage>,
    header: &MavHeader,
    msgs: &[MavMessage],
) -> anyhow::Result<()> {
    for m in msgs {
        conn.send(header, m)
            .await
            .map_err(|e| anyhow::anyhow!("send failed: {e}"))?;
    }
    Ok(())
}

/// Run the MAVLink link until it ends.
///
/// The link is re-established on failure so the simulator keeps working after
/// a transient network error, mirroring how a real radio link behaves.
pub async fn run_link(options: SimulatorOptions) -> anyhow::Result<()> {
    loop {
        if let Err(e) = run_once(&options).await {
            tracing::warn!(error = %e, "simulator link ended");
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn run_once(options: &SimulatorOptions) -> anyhow::Result<()> {
    let mut conn = connect_async::<MavMessage>(&options.addr)
        .await
        .map_err(|e| anyhow::anyhow!("connect {} failed: {e}", options.addr))?;
    crate::link::apply_link_config(&mut conn, &options.link);
    let home_alt = options
        .scenario
        .as_ref()
        .map(|s| s.position.home_alt)
        .unwrap_or(30.0);
    let limits = options
        .scenario
        .as_ref()
        .map(|s| s.motion_limits())
        .unwrap_or_default();
    let mut vehicle = Vehicle::new(
        options.autopilot,
        options.lat,
        options.lon,
        options.uid,
        home_alt,
        limits,
    );
    if let Some(scenario) = options.scenario.as_ref() {
        vehicle.gps_fix = scenario.flight.gps_fix;
        vehicle.battery = scenario.flight.battery_capacity;
        vehicle.battery_drain = scenario.flight.battery_drain;
        vehicle.battery_failsafe = scenario.flight.battery_failsafe;
        let (gps_loss_at, link_drop_at) = scenario.fault_times();
        vehicle.gps_loss_at = gps_loss_at;
        vehicle.link_drop_at = link_drop_at;
    }
    let header = header(options.sysid);

    let mut tick = tokio::time::interval(Duration::from_secs_f64(TICK_SECS));
    let mut heartbeat = tokio::time::interval(Duration::from_secs(1));
    let mut telemetry = tokio::time::interval(Duration::from_millis(200));
    let mut version = tokio::time::interval(Duration::from_secs(VERSION_REPORT_SECS));

    // Report version and unique id right after connecting: the adapter may
    // request the version only after the first heartbeat.
    conn.send(&header, &vehicle.autopilot_version())
        .await
        .map_err(|e| anyhow::anyhow!("autopilot_version failed: {e}"))?;

    loop {
        tokio::select! {
            recv = conn.recv() => {
                match recv {
                    Ok((_header, msg)) => {
                        if let Some((command, result)) = vehicle.on_message(msg) {
                            let ack = MavMessage::COMMAND_ACK(COMMAND_ACK_DATA { command, result });
                            conn.send(&header, &ack).await.map_err(|e| anyhow::anyhow!("ack failed: {e}"))?;
                            tracing::info!(command = ?command, result = ?result, "command acknowledged");
                        }
                        if vehicle.version_requested {
                            vehicle.version_requested = false;
                            conn.send(&header, &vehicle.autopilot_version())
                                .await
                                .map_err(|e| anyhow::anyhow!("autopilot_version failed: {e}"))?;
                            tracing::info!(uid = format_args!("{:016x}", options.uid), "autopilot version reported");
                        }
                        let responses = std::mem::take(&mut vehicle.outbox);
                        for msg in responses {
                            conn.send(&header, &msg)
                                .await
                                .map_err(|e| anyhow::anyhow!("request response failed: {e}"))?;
                        }
                    }
                    Err(e) => return Err(anyhow::anyhow!("recv failed: {e}")),
                }
            }
            _ = heartbeat.tick() => {
                conn.send(&header, &vehicle.heartbeat())
                    .await
                    .map_err(|e| anyhow::anyhow!("heartbeat failed: {e}"))?;
            }
            _ = telemetry.tick() => {
                send_many(&conn, &header, &vehicle.telemetry()).await?;
            }
            _ = version.tick() => {
                conn.send(&header, &vehicle.autopilot_version())
                    .await
                    .map_err(|e| anyhow::anyhow!("autopilot_version failed: {e}"))?;
            }
            _ = tick.tick() => vehicle.step(TICK_SECS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mavlink::dialects::ardupilotmega::{
        MISSION_COUNT_DATA, MISSION_ITEM_INT_DATA, PARAM_REQUEST_READ_DATA, PARAM_SET_DATA,
    };

    #[test]
    fn takeoff_climbs_and_hovers() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.takeoff_alt = v.home_alt + 5.0;
        v.phase = Phase::Takeoff;
        for _ in 0..100 {
            v.step(0.1);
        }
        assert!((v.alt - v.takeoff_alt).abs() < 0.01);
        assert_eq!(v.phase, Phase::Hover);
    }

    #[test]
    fn goto_moves_towards_target() {
        let mut v = Vehicle::new(
            Autopilot::ArduPilot,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.target = Some(Target {
            lat: 31.001,
            lon: 121.001,
            alt: v.home_alt + 10.0,
        });
        v.phase = Phase::GoTo;
        for _ in 0..2000 {
            v.step(0.1);
            if v.phase == Phase::Hover {
                break;
            }
        }
        assert_eq!(v.phase, Phase::Hover);
        assert!((v.lat - 31.001).abs() < 1e-6);
        assert!((v.lon - 121.001).abs() < 1e-6);
    }

    #[test]
    fn land_disarms_at_home_alt() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.armed = true;
        v.alt = v.home_alt + 3.0;
        v.phase = Phase::Land;
        for _ in 0..100 {
            v.step(0.1);
        }
        assert!(!v.armed);
        assert_eq!(v.alt, v.home_alt);
        assert_eq!(v.phase, Phase::Idle);
    }

    #[test]
    fn mission_upload_answers_requests_and_acks() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.on_message(MavMessage::MISSION_COUNT(MISSION_COUNT_DATA {
            count: 2,
            target_system: 1,
            target_component: 1,
        }));
        // The flight controller asks for the first item.
        assert!(matches!(
            v.outbox
                .iter()
                .find(|m| matches!(m, MavMessage::MISSION_REQUEST_INT(_))),
            Some(MavMessage::MISSION_REQUEST_INT(r)) if r.seq == 0
        ));
        v.outbox.clear();
        v.on_message(MavMessage::MISSION_ITEM_INT(MISSION_ITEM_INT_DATA {
            seq: 0,
            command: MavCmd::MAV_CMD_NAV_WAYPOINT,
            frame: MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT,
            x: (31.2304 * 1e7) as i32,
            y: (121.4737 * 1e7) as i32,
            z: 30.0,
            autocontinue: 1,
            ..Default::default()
        }));
        assert!(matches!(
            v.outbox
                .iter()
                .find(|m| matches!(m, MavMessage::MISSION_REQUEST_INT(_))),
            Some(MavMessage::MISSION_REQUEST_INT(r)) if r.seq == 1
        ));
    }

    #[test]
    fn mission_mode_starts_an_uploaded_mission_in_the_air() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.armed = true;
        v.alt = v.home_alt + 30.0;
        v.mission_items = vec![SimMissionItem {
            command: MavCmd::MAV_CMD_NAV_WAYPOINT,
            lat: 31.0005,
            lon: 121.0010,
            alt: 30.0,
            hold_sec: 0.0,
        }];
        v.mission_expected = 1;
        assert!(!matches!(v.phase, Phase::Mission));

        v.set_px4_mode(PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_MISSION);
        assert!(
            matches!(v.phase, Phase::Mission),
            "the mission mode must start the uploaded mission"
        );
    }

    #[test]
    fn mission_flies_waypoints_in_order() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.armed = true;
        v.alt = v.home_alt + 30.0;
        v.mission_items = vec![
            SimMissionItem {
                command: MavCmd::MAV_CMD_NAV_WAYPOINT,
                lat: 31.0005,
                lon: 121.0010,
                alt: 30.0,
                hold_sec: 0.0,
            },
            SimMissionItem {
                command: MavCmd::MAV_CMD_NAV_WAYPOINT,
                lat: 31.0010,
                lon: 121.0015,
                alt: 30.0,
                hold_sec: 0.0,
            },
        ];
        v.mission_expected = 2;
        v.phase = Phase::Mission;
        v.mission_index = 0;

        for _ in 0..4000 {
            v.step(0.1);
            if v.mission_index >= 2 {
                break;
            }
        }

        assert_eq!(v.mission_index, 2, "should have reached the last waypoint");
        assert!(v
            .outbox
            .iter()
            .any(|m| matches!(m, MavMessage::MISSION_ITEM_REACHED(_))));
    }

    #[test]
    fn autopilot_version_message_carries_uid() {
        let v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            0x0011_2233_4455_6677,
            30.0,
            MotionLimits::default(),
        );
        match v.autopilot_version() {
            MavMessage::AUTOPILOT_VERSION(ver) => {
                assert_eq!(ver.uid, 0x0011_2233_4455_6677);
            }
            other => panic!("expected AUTOPILOT_VERSION, got {other:?}"),
        }
    }

    #[test]
    fn autopilot_version_request_asks_for_version_reply() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            0x0011_2233_4455_6677,
            30.0,
            MotionLimits::default(),
        );
        assert!(!v.version_requested);
        v.on_message(MavMessage::AUTOPILOT_VERSION_REQUEST(
            ::mavlink::dialects::ardupilotmega::AUTOPILOT_VERSION_REQUEST_DATA {
                target_system: 1,
                target_component: 1,
            },
        ));
        assert!(v.version_requested);
    }

    #[test]
    fn commands_update_state_and_ack() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        // A vehicle has to be armed before it can take off.
        let (_, arm_result) = v.on_message(arm_command()).unwrap();
        assert_eq!(arm_result, MavResult::MAV_RESULT_ACCEPTED);
        // PX4 reads the takeoff altitude as AMSL.
        let (cmd, result) = v
            .on_message(command(
                MavCmd::MAV_CMD_NAV_TAKEOFF,
                v.home_alt as f32 + 12.0,
            ))
            .unwrap();
        assert_eq!(cmd, MavCmd::MAV_CMD_NAV_TAKEOFF);
        assert_eq!(result, MavResult::MAV_RESULT_ACCEPTED);
        assert!(v.armed);
        assert_eq!(v.phase, Phase::Takeoff);
        assert!((v.takeoff_alt - (v.home_alt + 12.0)).abs() < 1e-9);
    }

    /// 未解锁时飞控不会起飞。
    #[test]
    fn takeoff_while_disarmed_is_denied() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        let (_, result) = v
            .on_message(command(MavCmd::MAV_CMD_NAV_TAKEOFF, 12.0))
            .unwrap();
        assert_eq!(result, MavResult::MAV_RESULT_DENIED);
        assert_eq!(v.phase, Phase::Idle);
    }

    /// PX4 把 DO_SET_MODE 的 param2 当主模式字节读：打包的 custom_mode
    /// 落到主模式 0 上，飞控会拒绝这次模式切换。
    #[test]
    fn px4_refuses_a_packed_custom_mode_in_do_set_mode() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        let before = v.custom_mode;
        let mut msg = command(MavCmd::MAV_CMD_DO_SET_MODE, 0.0);
        if let MavMessage::COMMAND_LONG(c) = &mut msg {
            c.param1 = 1.0;
            c.param2 = 0x0204_0000u32 as f32; // AUTO.TAKEOFF packed the PX4 way
        }
        let (_, result) = v.on_message(msg).unwrap();
        assert_eq!(result, MavResult::MAV_RESULT_DENIED);
        assert_eq!(v.custom_mode, before);
    }

    /// SET_MODE 是 PX4 唯一正确解码的模式切换消息。
    #[test]
    fn px4_switches_mode_through_set_mode() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        let custom_mode = 0x0204_0000u32; // AUTO.TAKEOFF
        v.on_message(MavMessage::SET_MODE(
            ::mavlink::dialects::ardupilotmega::SET_MODE_DATA {
                target_system: 1,
                base_mode: MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED,
                custom_mode,
            },
        ));
        assert_eq!(v.custom_mode, custom_mode);
    }

    fn command(cmd: MavCmd, param7: f32) -> MavMessage {
        MavMessage::COMMAND_LONG(::mavlink::dialects::ardupilotmega::COMMAND_LONG_DATA {
            param1: 0.0,
            param2: 0.0,
            param3: 0.0,
            param4: 0.0,
            param5: 0.0,
            param6: 0.0,
            param7,
            command: cmd,
            target_system: 1,
            target_component: 1,
            confirmation: 0,
        })
    }

    fn arm_command() -> MavMessage {
        let mut msg = command(MavCmd::MAV_CMD_COMPONENT_ARM_DISARM, 0.0);
        if let MavMessage::COMMAND_LONG(c) = &mut msg {
            c.param1 = 1.0;
        }
        msg
    }

    #[test]
    fn takeoff_without_gps_lock_is_denied() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.gps_fix = 0;
        let (cmd, result) = v
            .on_message(command(MavCmd::MAV_CMD_NAV_TAKEOFF, 12.0))
            .unwrap();
        assert_eq!(cmd, MavCmd::MAV_CMD_NAV_TAKEOFF);
        assert_eq!(result, MavResult::MAV_RESULT_DENIED);
        assert!(!v.armed);
        assert_eq!(v.phase, Phase::Idle);
    }

    #[test]
    fn land_while_grounded_is_denied() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        let (_, result) = v
            .on_message(command(MavCmd::MAV_CMD_NAV_LAND, 0.0))
            .unwrap();
        assert_eq!(result, MavResult::MAV_RESULT_DENIED);
    }

    #[test]
    fn camera_capture_while_disarmed_is_denied() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        let (_, result) = v
            .on_message(command(MavCmd::MAV_CMD_IMAGE_START_CAPTURE, 0.0))
            .unwrap();
        assert_eq!(result, MavResult::MAV_RESULT_DENIED);
    }

    #[test]
    fn low_battery_triggers_return_to_launch() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.battery = 19.0;
        v.armed = true;
        v.alt = 40.0;
        v.phase = Phase::Hover;
        v.battery_failsafe = 20.0;
        v.step(0.1);
        assert!(v.failsafe_active);
        assert_eq!(v.phase, Phase::Rtl);
        assert!(v
            .telemetry()
            .iter()
            .any(|m| matches!(m, MavMessage::STATUSTEXT(_))));
    }

    #[test]
    fn gps_loss_does_not_trigger_return_to_launch() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.battery = 90.0;
        v.armed = true;
        v.alt = 40.0;
        v.phase = Phase::Hover;
        v.gps_fix = 0;
        for _ in 0..10 {
            v.step(0.1);
        }
        assert!(!v.failsafe_active);
        assert_eq!(v.phase, Phase::Hover);
    }

    #[test]
    fn param_set_then_read_round_trips() {
        let mut v = Vehicle::new(
            Autopilot::Px4,
            31.0,
            121.0,
            DEFAULT_UID,
            30.0,
            MotionLimits::default(),
        );
        v.on_message(MavMessage::PARAM_SET(PARAM_SET_DATA {
            param_value: 42.0,
            param_id: "SYSID_THISMAV".into(),
            ..Default::default()
        }));
        assert_eq!(v.params[6], 42.0);

        v.outbox.clear();
        v.on_message(MavMessage::PARAM_REQUEST_READ(PARAM_REQUEST_READ_DATA {
            param_index: -1,
            param_id: "SYSID_THISMAV".into(),
            ..Default::default()
        }));
        assert!(matches!(v.outbox[0], MavMessage::PARAM_VALUE(_)));
    }
}
