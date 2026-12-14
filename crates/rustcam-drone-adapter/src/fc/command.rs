//! 指令映射与回执：把平台中立的 `Command` 翻译成 PX4 / ArduPilot 都能执行的
//! MAVLink 消息序列，并把 `COMMAND_ACK` 折回统一状态。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use ::mavlink::dialects::ardupilotmega::{
    MavCmd, MavFrame, MavMessage, MavModeFlag, MavResult, MavType, PositionTargetTypemask,
    COMMAND_LONG_DATA, SET_POSITION_TARGET_GLOBAL_INT_DATA,
};
use ::mavlink::MavHeader;

use super::FcLink;
use tokio::sync::mpsc;

use rustcam_drone_core::command::status;
use rustcam_drone_fc::components::{ ComponentRole, ComponentTargets };
use rustcam_drone_proto::common as proto;

use super::autopilot::{
    ardupilot_guided_mode, px4_custom_mode, AutopilotKind, PX4_MAIN_MODE_AUTO,
    PX4_SUB_MODE_AUTO_TAKEOFF, PX4_SUB_MODE_AUTO_VTOL_TAKEOFF,
};
use rustcam_drone_fc::profile::{ vehicle_class, VehicleClass };

const DEFAULT_TAKEOFF_ALT_M: f64 = 10.0;
const DEFAULT_GOTO_ALT_M: f64 = 30.0;
/// `MAV_CMD_DO_MOUNT_CONTROL` 的 param7：MAV_MOUNT_MODE_MAVLINK_TARGETING = 2。
const MOUNT_MODE_MAVLINK_TARGETING: f32 = 2.0;
/// `MAV_CMD_COMPONENT_ARM_DISARM` param1: 1 = arm, 0 = disarm.
const ARM_ACTION_ARM: f32 = 1.0;
/// 只发送位置（忽略速度 / 加速度 / 偏航 / 偏航角速度）的 type_mask。
const POSITION_ONLY_MASK: PositionTargetTypemask = PositionTargetTypemask::from_bits_truncate(
    PositionTargetTypemask::POSITION_TARGET_TYPEMASK_VX_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_VY_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_VZ_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_AX_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_AY_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_AZ_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_YAW_IGNORE.bits()
        | PositionTargetTypemask::POSITION_TARGET_TYPEMASK_YAW_RATE_IGNORE.bits(),
);

/// Home position as reported by the flight controller.
///
/// The platform speaks in height above home while PX4 navigation commands
/// want AMSL, so every altitude handed to the autopilot is converted here.
#[derive(Debug, Clone, Copy, Default)]
pub struct Home {
    pub lat: f64,
    pub lon: f64,
    /// Home altitude above sea level, in meters.
    pub alt: f64,
}

impl Home {
    /// Height above home converted to AMSL; unchanged when home is unknown.
    fn amsl(&self, height_above_home: f64) -> f64 {
        if self.alt > 0.0 {
            self.alt + height_above_home
        } else {
            height_above_home
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanError(pub String);

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlanError {}

/// 指令执行序列中的一步；只有最后一步可能等待 ACK。
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub message: MavMessage,
    pub wait_ack: Option<u16>,
    pub label: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommandPlan {
    pub steps: Vec<Step>,
    /// 是否至少有一个等待 ACK 的步骤（决定回执是 accepted 还是 timeout）。
    pub expects_ack: bool,
}

#[derive(Debug, Default)]
pub struct PendingCommands {
    inner: Mutex<HashMap<u16, PendingEntry>>,
}

#[derive(Debug)]
struct PendingEntry {
    cmd_id: String,
    tx: mpsc::UnboundedSender<MavResult>,
}

impl PendingCommands {
    pub fn new() -> PendingCommands {
        PendingCommands::default()
    }

    /// 登记一条等待 ACK 的指令；同一 MAV_CMD 同时只允许一条在途。
    pub fn register(
        &self,
        command: u16,
        cmd_id: &str,
    ) -> Result<mpsc::UnboundedReceiver<MavResult>, PlanError> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&command) {
            return Err(PlanError(format!(
                "command {} is already pending (cmd_id={})",
                command, existing.cmd_id
            )));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        map.insert(
            command,
            PendingEntry {
                cmd_id: cmd_id.to_string(),
                tx,
            },
        );
        Ok(rx)
    }

    /// 把 ACK 投递给等待中的指令；`IN_PROGRESS` 保留登记，终态则移除。
    pub fn resolve(&self, command: u16, result: MavResult) -> bool {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get(&command) else {
            return false;
        };
        let sent = entry.tx.send(result).is_ok();
        if result != MavResult::MAV_RESULT_IN_PROGRESS {
            map.remove(&command);
        }
        sent
    }

    pub fn remove(&self, command: u16) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&command);
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------
// 指令 → MAVLink
// ---------------------------------------------------------------------------

/// 命令种类 → 目标组件角色。
///
/// 同一台机体上有多个组件（飞控、相机、云台），每类命令发往不同组件：
/// 导航类命令给飞控，拍照录像给相机，云台控制给云台。
pub fn role_of(kind: &str) -> ComponentRole {
    match kind {
        "camera" => ComponentRole::Camera,
        "gimbal" => ComponentRole::Gimbal,
        _ => ComponentRole::Autopilot,
    }
}

#[allow(deprecated)] // MAV_CMD_DO_MOUNT_CONTROL 仍是老云台兼容性最好的入口
pub fn plan(
    autopilot: AutopilotKind,
    vehicle_type: MavType,
    target_system: u8,
    targets: &ComponentTargets,
    home: Home,
    kind: &str,
    params: &HashMap<String, String>,
) -> Result<CommandPlan, PlanError> {
    let target_component = targets.of(role_of(kind));
    match kind {
        "takeoff" => plan_takeoff(
            autopilot,
            vehicle_type,
            target_system,
            target_component,
            home,
            params,
        ),
        "land" => Ok(CommandPlan {
            steps: vec![Step {
                message: command_long(
                    target_system,
                    target_component,
                    MavCmd::MAV_CMD_NAV_LAND,
                    [0.0, 0.0, 0.0, f32::NAN, 0.0, 0.0, 0.0],
                ),
                wait_ack: Some(MavCmd::MAV_CMD_NAV_LAND as u32 as u16),
                label: "nav_land",
            }],
            expects_ack: true,
        }),
        "rtl" => Ok(CommandPlan {
            steps: vec![Step {
                message: command_long(
                    target_system,
                    target_component,
                    MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH,
                    [0.0; 7],
                ),
                wait_ack: Some(MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH as u32 as u16),
                label: "nav_return_to_launch",
            }],
            expects_ack: true,
        }),
        "goto" => plan_goto(
            autopilot,
            vehicle_type,
            target_system,
            target_component,
            home,
            params,
        ),
        "gimbal" => plan_gimbal(target_system, target_component, params),
        "yaw" => plan_yaw(target_system, target_component, params),
        "camera" => plan_camera(target_system, target_component, params),
        other => Err(PlanError(format!("unsupported command kind `{other}`"))),
    }
}

/// Takeoff plan: arm, switch mode, then let the autopilot climb.
///
/// The airframe decides how the vehicle leaves the ground: a multirotor
/// climbs straight up, a fixed wing rolls into the air, and a VTOL climbs
/// vertically, transitions to fixed wing and loiters at the home point.
fn plan_takeoff(
    autopilot: AutopilotKind,
    vehicle_type: MavType,
    target_system: u8,
    target_component: u8,
    home: Home,
    params: &HashMap<String, String>,
) -> Result<CommandPlan, PlanError> {
    let alt = param_f64(params, "alt")?.unwrap_or(DEFAULT_TAKEOFF_ALT_M);
    if !(0.5..=500.0).contains(&alt) {
        return Err(PlanError(format!(
            "takeoff alt {alt} is out of range [0.5, 500]"
        )));
    }

    let mut steps = Vec::new();
    match autopilot {
        AutopilotKind::Px4 => {
            steps.push(Step {
                message: arm(target_system, target_component),
                wait_ack: Some(MavCmd::MAV_CMD_COMPONENT_ARM_DISARM as u32 as u16),
                label: "arm",
            });

            match vehicle_class(vehicle_type) {
                VehicleClass::Vtol => {
                    // A VTOL needs its own mode and command: climb vertically,
                    // transition to fixed wing, then loiter at the home point.
                    steps.push(Step {
                        message: px4_set_mode(
                            target_system,
                            px4_custom_mode(
                                PX4_MAIN_MODE_AUTO,
                                PX4_SUB_MODE_AUTO_VTOL_TAKEOFF,
                            ),
                        ),
                        wait_ack: None,
                        label: "px4_mode_auto_vtol_takeoff",
                    });
                    steps.push(Step {
                        message: command_long(
                            target_system,
                            target_component,
                            MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF,
                            [
                                alt as f32,      // param1: loiter height above takeoff altitude
                                0.0,             // param2: transition direction (0 = towards the loiter point)
                                0.0,             // param3
                                f32::NAN,        // param4: yaw (NaN = keep current heading)
                                home.lat as f32, // param5: loiter latitude
                                home.lon as f32, // param6: loiter longitude
                                home.amsl(alt) as f32, // param7: transition altitude (AMSL)
                            ],
                        ),
                        wait_ack: Some(MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF as u32 as u16),
                        label: "nav_vtol_takeoff",
                    });
                }
                VehicleClass::Plane => {
                    // A fixed wing rolls towards the loiter point, so it needs
                    // a real position instead of "stay where you are".
                    steps.push(Step {
                        message: px4_set_mode(
                            target_system,
                            px4_custom_mode(PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_TAKEOFF),
                        ),
                        wait_ack: None,
                        label: "px4_mode_auto_takeoff",
                    });
                    steps.push(Step {
                        message: command_long(
                            target_system,
                            target_component,
                            MavCmd::MAV_CMD_NAV_TAKEOFF,
                            [
                                0.0,
                                0.0,
                                0.0,
                                f32::NAN,
                                home.lat as f32,
                                home.lon as f32,
                                home.amsl(alt) as f32,
                            ],
                        ),
                        wait_ack: Some(MavCmd::MAV_CMD_NAV_TAKEOFF as u32 as u16),
                        label: "nav_takeoff",
                    });
                }
                _ => {
                    steps.push(Step {
                        message: px4_set_mode(
                            target_system,
                            px4_custom_mode(PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_TAKEOFF),
                        ),
                        wait_ack: None,
                        label: "px4_mode_auto_takeoff",
                    });
                    steps.push(Step {
                        message: command_long(
                            target_system,
                            target_component,
                            MavCmd::MAV_CMD_NAV_TAKEOFF,
                            [
                                0.0,
                                0.0,
                                0.0,
                                f32::NAN,
                                f32::NAN, // param5: latitude (NaN = current position)
                                f32::NAN, // param6: longitude (NaN = current position)
                                home.amsl(alt) as f32,
                            ],
                        ),
                        wait_ack: Some(MavCmd::MAV_CMD_NAV_TAKEOFF as u32 as u16),
                        label: "nav_takeoff",
                    });
                }
            }
        }
        AutopilotKind::ArduPilot => {
            steps.push(Step {
                message: arm(target_system, target_component),
                wait_ack: Some(MavCmd::MAV_CMD_COMPONENT_ARM_DISARM as u32 as u16),
                label: "arm",
            });
            steps.push(Step {
                message: set_mode(target_system, target_component, ardupilot_guided_mode(vehicle_type)),
                wait_ack: None,
                label: "ardupilot_mode_guided",
            });
            steps.push(Step {
                message: command_long(
                    target_system,
                    target_component,
                    MavCmd::MAV_CMD_NAV_TAKEOFF,
                    // ArduPilot reads the takeoff altitude above home and takes
                    // lat/lon 0 as "stay at the current position".
                    [0.0, 0.0, 0.0, f32::NAN, 0.0, 0.0, alt as f32],
                ),
                wait_ack: Some(MavCmd::MAV_CMD_NAV_TAKEOFF as u32 as u16),
                label: "nav_takeoff",
            });
        }
        _ => {
            steps.push(Step {
                message: arm(target_system, target_component),
                wait_ack: Some(MavCmd::MAV_CMD_COMPONENT_ARM_DISARM as u32 as u16),
                label: "arm",
            });
            steps.push(Step {
                message: command_long(
                    target_system,
                    target_component,
                    MavCmd::MAV_CMD_NAV_TAKEOFF,
                    [0.0, 0.0, 0.0, f32::NAN, f32::NAN, f32::NAN, alt as f32],
                ),
                wait_ack: Some(MavCmd::MAV_CMD_NAV_TAKEOFF as u32 as u16),
                label: "nav_takeoff",
            });
        }
    }

    Ok(CommandPlan {
        steps,
        expects_ack: true,
    })
}

fn plan_goto(
    autopilot: AutopilotKind,
    vehicle_type: MavType,
    target_system: u8,
    target_component: u8,
    home: Home,
    params: &HashMap<String, String>,
) -> Result<CommandPlan, PlanError> {
    let lat = param_f64(params, "lat")?.ok_or_else(|| PlanError("goto requires `lat`".into()))?;
    let lon = param_f64(params, "lon")?.ok_or_else(|| PlanError("goto requires `lon`".into()))?;
    let alt = param_f64(params, "alt")?.unwrap_or(DEFAULT_GOTO_ALT_M);
    if !(-90.0..=90.0).contains(&lat) {
        return Err(PlanError(format!("goto lat {lat} is out of range")));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(PlanError(format!("goto lon {lon} is out of range")));
    }

    match autopilot {
        // PX4 的 MAVLink 位置指令走 DO_REPOSITION；SET_POSITION_TARGET 只在 OFFBOARD
        // 下生效，直接发会被静默忽略。
        //
        // DO_REPOSITION 的 alt 参数是 **AMSL**（海拔），而产品侧给的是相对起飞点高度，
        // 因此这里要加上 home_alt 换算（规则 §7.4）。
        AutopilotKind::Px4 => {
            let alt_amsl = home.amsl(alt);
            Ok(CommandPlan {
                steps: vec![Step {
                    message: command_long(
                        target_system,
                        target_component,
                        MavCmd::MAV_CMD_DO_REPOSITION,
                        [
                            -1.0, // 使用飞控默认速度
                            0.0,  // bitmask
                            0.0,  // loiter 半径
                            f32::NAN,
                            lat as f32,
                            lon as f32,
                            alt_amsl as f32,
                        ],
                    ),
                    wait_ack: Some(MavCmd::MAV_CMD_DO_REPOSITION as u32 as u16),
                    label: "px4_do_reposition",
                }],
                expects_ack: true,
            })
        }
        // ArduPilot 先在 GUIDED 下接受 SET_POSITION_TARGET_GLOBAL_INT（无 ACK）。
        AutopilotKind::ArduPilot => Ok(CommandPlan {
            steps: vec![
                Step {
                    message: set_mode(
                        target_system,
                        target_component,
                        ardupilot_guided_mode(vehicle_type),
                    ),
                    wait_ack: None,
                    label: "ardupilot_mode_guided",
                },
                Step {
                    message: position_target(target_system, target_component, lat, lon, alt),
                    wait_ack: None,
                    label: "ardupilot_set_position_target",
                },
            ],
            expects_ack: false,
        }),
        _ => Ok(CommandPlan {
            steps: vec![Step {
                message: position_target(target_system, target_component, lat, lon, alt),
                wait_ack: None,
                label: "set_position_target",
            }],
            expects_ack: false,
        }),
    }
}

#[allow(deprecated)]
fn plan_gimbal(
    target_system: u8,
    target_component: u8,
    params: &HashMap<String, String>,
) -> Result<CommandPlan, PlanError> {
    let pitch = param_f64(params, "pitch")?.unwrap_or(0.0);
    let roll = param_f64(params, "roll")?.unwrap_or(0.0);
    let yaw = param_f64(params, "yaw")?.unwrap_or(0.0);
    Ok(CommandPlan {
        steps: vec![Step {
            message: command_long(
                target_system,
                target_component,
                MavCmd::MAV_CMD_DO_MOUNT_CONTROL,
                [
                    pitch as f32,
                    roll as f32,
                    yaw as f32,
                    0.0,
                    0.0,
                    0.0,
                    MOUNT_MODE_MAVLINK_TARGETING,
                ],
            ),
            wait_ack: Some(MavCmd::MAV_CMD_DO_MOUNT_CONTROL as u32 as u16),
            label: "do_mount_control",
        }],
        expects_ack: true,
    })
}

/// 机体转向：绝对角度（度），走 `MAV_CMD_CONDITION_YAW`。
fn plan_yaw(
    target_system: u8,
    target_component: u8,
    params: &HashMap<String, String>,
) -> Result<CommandPlan, PlanError> {
    let angle = param_f64(params, "angle")?
        .or_else(|| param_f64(params, "yaw").ok().flatten())
        .unwrap_or(0.0)
        .rem_euclid(360.0);
    let speed = param_f64(params, "speed")?
        .unwrap_or(30.0)
        .clamp(1.0, 180.0);
    Ok(CommandPlan {
        steps: vec![Step {
            message: command_long(
                target_system,
                target_component,
                MavCmd::MAV_CMD_CONDITION_YAW,
                [
                    angle as f32,
                    speed as f32,
                    0.0, // 0 = 最短方向
                    0.0, // 0 = 绝对角度
                    0.0,
                    0.0,
                    0.0,
                ],
            ),
            wait_ack: Some(MavCmd::MAV_CMD_CONDITION_YAW as u32 as u16),
            label: "condition_yaw",
        }],
        expects_ack: true,
    })
}

fn plan_camera(
    target_system: u8,
    target_component: u8,
    params: &HashMap<String, String>,
) -> Result<CommandPlan, PlanError> {
    let action = params
        .get("action")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "photo".to_string());

    let (command, values, label) = match action.as_str() {
        "photo" | "picture" | "capture" => {
            let interval = param_f64(params, "interval")?.unwrap_or(0.0).max(0.0) as f32;
            let count = param_f64(params, "count")?.unwrap_or(1.0).max(1.0) as f32;
            (
                MavCmd::MAV_CMD_IMAGE_START_CAPTURE,
                [0.0, interval, count, 0.0, 0.0, 0.0, 0.0],
                "image_start_capture",
            )
        }
        "video_start" | "video" => (
            MavCmd::MAV_CMD_VIDEO_START_CAPTURE,
            [0.0; 7],
            "video_start_capture",
        ),
        "video_stop" => (
            MavCmd::MAV_CMD_VIDEO_STOP_CAPTURE,
            [0.0; 7],
            "video_stop_capture",
        ),
        other => {
            return Err(PlanError(format!(
                "unsupported camera action `{other}` (photo|video_start|video_stop)"
            )))
        }
    };

    Ok(CommandPlan {
        steps: vec![Step {
            message: command_long(target_system, target_component, command, values),
            wait_ack: Some(command as u32 as u16),
            label,
        }],
        expects_ack: true,
    })
}

fn command_long(
    target_system: u8,
    target_component: u8,
    command: MavCmd,
    params: [f32; 7],
) -> MavMessage {
    MavMessage::COMMAND_LONG(COMMAND_LONG_DATA {
        param1: params[0],
        param2: params[1],
        param3: params[2],
        param4: params[3],
        param5: params[4],
        param6: params[5],
        param7: params[6],
        command,
        target_system,
        target_component,
        confirmation: 0,
    })
}

fn set_mode(target_system: u8, target_component: u8, custom_mode: u32) -> MavMessage {
    // SET_MODE 自 2015 年起被 MAV_CMD_DO_SET_MODE 取代；PX4 与 ArduPilot 均支持后者。
    command_long(
        target_system,
        target_component,
        MavCmd::MAV_CMD_DO_SET_MODE,
        [
            MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED.bits() as f32,
            custom_mode as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ],
    )
}

/// PX4 模式切换。
///
/// PX4 用自己的 `px4_custom_mode` 联合体解码 `MAVLINK_SET_MODE`：主模式在
/// bit 16..23，子模式在 bit 24..31。`MAV_CMD_DO_SET_MODE` 在 PX4 上不可用：
/// PX4 把 COMMAND_LONG 的参数原样转成内部指令，`param2` 被当作**主模式字节**、
/// `param3` 被当作**子模式字节**读取，打包后的 custom_mode 落到主模式 0 上，
/// 飞控会以 "Unsupported main mode" 拒绝切换。
#[allow(deprecated)] // SET_MODE 已被 MAVLink 规范废弃，但 PX4 只正确解码这一条
fn px4_set_mode(target_system: u8, custom_mode: u32) -> MavMessage {
    use ::mavlink::dialects::ardupilotmega::SET_MODE_DATA;

    MavMessage::SET_MODE(SET_MODE_DATA {
        target_system,
        base_mode: MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED,
        custom_mode,
    })
}

/// 解锁；PARAM2 保持 0 表示走正常的解锁前检查。
fn arm(target_system: u8, target_component: u8) -> MavMessage {
    command_long(
        target_system,
        target_component,
        MavCmd::MAV_CMD_COMPONENT_ARM_DISARM,
        [ARM_ACTION_ARM, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    )
}

#[allow(deprecated)] // MAV_FRAME_GLOBAL_RELATIVE_ALT_INT 是 GLOBAL_INT 消息的既有取值
fn position_target(
    target_system: u8,
    target_component: u8,
    lat: f64,
    lon: f64,
    alt: f64,
) -> MavMessage {
    MavMessage::SET_POSITION_TARGET_GLOBAL_INT(SET_POSITION_TARGET_GLOBAL_INT_DATA {
        time_boot_ms: 0,
        lat_int: (lat * 1e7).round() as i32,
        lon_int: (lon * 1e7).round() as i32,
        alt: alt as f32,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
        afx: 0.0,
        afy: 0.0,
        afz: 0.0,
        yaw: 0.0,
        yaw_rate: 0.0,
        type_mask: POSITION_ONLY_MASK,
        target_system,
        target_component,
        coordinate_frame: MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT,
    })
}

fn param_f64(params: &HashMap<String, String>, key: &str) -> Result<Option<f64>, PlanError> {
    match params.get(key) {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(None),
        Some(raw) => raw
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|_| PlanError(format!("parameter `{key}` is not a number: `{raw}`"))),
    }
}

// ---------------------------------------------------------------------------
// 执行
// ---------------------------------------------------------------------------

fn reply(
    cmd: &proto::Command,
    status: &str,
    code: i32,
    message: impl Into<String>,
) -> proto::CommandReply {
    proto::CommandReply {
        cmd_id: cmd.cmd_id.clone(),
        drone_tag: cmd.drone_tag.clone(),
        status: status.to_string(),
        code,
        message: message.into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    }
}

/// A sink for the MAVLink messages of one command plan.
///
/// The trait keeps the plan execution testable: a test can replace the
/// flight-controller link with a fake that answers the ACKs.
pub trait PlanSink {
    async fn send(&self, header: &MavHeader, msg: &MavMessage) -> anyhow::Result<()>;
}

impl PlanSink for FcLink {
    async fn send(&self, header: &MavHeader, msg: &MavMessage) -> anyhow::Result<()> {
        FcLink::send(self, header, msg).await
    }
}

/// 执行一条指令：发送 MAVLink 序列并等待 COMMAND_ACK。
#[allow(clippy::too_many_arguments)]
pub async fn execute<S: PlanSink>(
    sink: &S,
    header: MavHeader,
    pending: &PendingCommands,
    autopilot: AutopilotKind,
    vehicle_type: MavType,
    target_system: u8,
    targets: &ComponentTargets,
    home: Home,
    timeout: Duration,
    cmd: &proto::Command,
) -> proto::CommandReply {
    let now = chrono::Utc::now().timestamp_millis();
    if cmd.deadline_ms > 0 && cmd.deadline_ms <= now {
        return reply(
            cmd,
            status::TIMEOUT,
            408,
            "command deadline already exceeded before dispatch",
        );
    }
    let budget = if cmd.deadline_ms > 0 {
        Duration::from_millis((cmd.deadline_ms - now).max(0) as u64).min(timeout)
    } else {
        timeout
    };
    let started = std::time::Instant::now();

    let plan = match plan(
        autopilot,
        vehicle_type,
        target_system,
        targets,
        home,
        &cmd.r#type,
        &cmd.params,
    ) {
        Ok(p) => p,
        Err(e) => return reply(cmd, status::REJECTED, 400, e.to_string()),
    };

    let mut acked = false;
    for (idx, step) in plan.steps.iter().enumerate() {
        let ack_rx = match step.wait_ack {
            Some(command) => match pending.register(command, &cmd.cmd_id) {
                Ok(rx) => Some((command, rx)),
                Err(e) => return reply(cmd, status::FAILED, 409, e.to_string()),
            },
            None => None,
        };

        if let Err(e) = sink.send(&header, &step.message).await {
            if let Some((command, _)) = ack_rx {
                pending.remove(command);
            }
            return reply(
                cmd,
                status::FAILED,
                502,
                format!("failed to send {}: {e}", step.label),
            );
        }

        // 每一步的回执都要等到再发下一步：解锁失败、模式切换失败都不能
        // 被后面那条指令的 "accepted" 盖过去。
        if let Some((command, mut rx)) = ack_rx {
            match wait_ack(&mut rx, command, budget, started).await {
                Ok(MavResult::MAV_RESULT_ACCEPTED) => {
                    acked = true;
                }
                Ok(result) => {
                    pending.remove(command);
                    return reply(
                        cmd,
                        status::FAILED,
                        502,
                        format!("COMMAND_ACK rejected: {result:?}"),
                    );
                }
                Err(failure) => {
                    pending.remove(command);
                    return reply(cmd, failure.status, failure.code, failure.message);
                }
            }
        }

        // 模式切换与随后的动作指令之间留一点时间，避免飞控还没切完模式就收到动作。
        if step.wait_ack.is_none() && idx + 1 < plan.steps.len() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    if acked {
        return reply(cmd, status::ACCEPTED, 200, "COMMAND_ACK accepted");
    }

    reply(
        cmd,
        status::ACCEPTED,
        202,
        "dispatched (no MAVLink ACK for this command)",
    )
}

/// 一条指令的 ACK 没有按期到达。
struct AckFailure {
    status: &'static str,
    code: i32,
    message: String,
}

/// 等待一条指令的 COMMAND_ACK；`IN_PROGRESS` 表示还在执行，继续等。
async fn wait_ack(
    rx: &mut mpsc::UnboundedReceiver<MavResult>,
    command: u16,
    budget: Duration,
    started: std::time::Instant,
) -> Result<MavResult, AckFailure> {
    loop {
        let elapsed = started.elapsed();
        let remaining = budget.saturating_sub(elapsed);
        if remaining.is_zero() {
            return Err(AckFailure {
                status: status::TIMEOUT,
                code: 408,
                message: format!("no COMMAND_ACK for command {command} within {budget:?}"),
            });
        }
        return match tokio::time::timeout(remaining, rx.recv()).await {
            Err(_) => Err(AckFailure {
                status: status::TIMEOUT,
                code: 408,
                message: format!("no COMMAND_ACK for command {command} within {budget:?}"),
            }),
            Ok(None) => Err(AckFailure {
                status: status::FAILED,
                code: 502,
                message: format!("ACK channel closed for command {command}"),
            }),
            Ok(Some(MavResult::MAV_RESULT_IN_PROGRESS)) => continue,
            Ok(Some(result)) => Ok(result),
        };
    }
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use ::mavlink::dialects::ardupilotmega::MavMountMode;
    use std::sync::Arc;

    fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn command_long_of(msg: &MavMessage) -> &COMMAND_LONG_DATA {
        match msg {
            MavMessage::COMMAND_LONG(c) => c,
            other => panic!("expected COMMAND_LONG, got {other:?}"),
        }
    }

    /// 目标组件：飞控 1 / 相机 100 / 云台 154。
    fn targets() -> ComponentTargets {
        ComponentTargets {
            autopilot: 1,
            camera: 100,
            gimbal: 154,
        }
    }

    fn home() -> Home {
        Home {
            lat: 31.2304,
            lon: 121.4737,
            alt: 0.0,
        }
    }

    fn home_at(alt: f64) -> Home {
        Home { alt, ..home() }
    }

    /// PX4 模式切换用的 SET_MODE 消息。
    fn set_mode_of(msg: &MavMessage) -> u32 {
        match msg {
            MavMessage::SET_MODE(m) => m.custom_mode,
            other => panic!("expected SET_MODE, got {other:?}"),
        }
    }

    #[test]
    fn px4_takeoff_arms_switches_mode_then_climbs() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "15")]),
        )
        .unwrap();
        assert!(plan.expects_ack);
        assert_eq!(plan.steps.len(), 3);

        let arm = command_long_of(&plan.steps[0].message);
        assert_eq!(arm.command, MavCmd::MAV_CMD_COMPONENT_ARM_DISARM);
        assert!((arm.param1 - 1.0).abs() < 1e-6);
        assert_eq!(
            plan.steps[0].wait_ack,
            Some(MavCmd::MAV_CMD_COMPONENT_ARM_DISARM as u32 as u16)
        );

        assert_eq!(
            set_mode_of(&plan.steps[1].message),
            px4_custom_mode(PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_TAKEOFF)
        );

        let takeoff = command_long_of(&plan.steps[2].message);
        assert_eq!(takeoff.command, MavCmd::MAV_CMD_NAV_TAKEOFF);
        assert!((takeoff.param7 - 15.0).abs() < 1e-6);
        assert_eq!(
            plan.steps[2].wait_ack,
            Some(MavCmd::MAV_CMD_NAV_TAKEOFF as u32 as u16)
        );
    }

    /// PX4 把 DO_SET_MODE 的 param2 当主模式字节读，打包的 custom_mode 会被
    /// 拒成 "Unsupported main mode"；模式切换必须走 SET_MODE。
    #[test]
    fn px4_mode_switch_uses_set_mode() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "15")]),
        )
        .unwrap();
        assert!(matches!(plan.steps[1].message, MavMessage::SET_MODE(_)));
        for step in &plan.steps {
            if let MavMessage::COMMAND_LONG(c) = &step.message {
                assert_ne!(
                    c.command,
                    MavCmd::MAV_CMD_DO_SET_MODE,
                    "PX4 misreads DO_SET_MODE parameters"
                );
            }
        }
    }

    /// 多旋翼起飞原地爬升：经纬度传 NaN，飞控才认"当前位置"。
    #[test]
    fn px4_takeoff_keeps_the_current_position_for_a_multirotor() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "15")]),
        )
        .unwrap();
        let takeoff = command_long_of(&plan.steps[2].message);
        assert!(takeoff.param5.is_nan());
        assert!(takeoff.param6.is_nan());
    }

    /// 固定翼要朝一个真实方位滑跑起飞。
    #[test]
    fn px4_fixed_wing_takeoff_targets_the_home_point() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_FIXED_WING,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "15")]),
        )
        .unwrap();
        let takeoff = command_long_of(&plan.steps[2].message);
        assert_eq!(takeoff.command, MavCmd::MAV_CMD_NAV_TAKEOFF);
        assert!((takeoff.param5 - 31.2304).abs() < 1e-3);
        assert!((takeoff.param6 - 121.4737).abs() < 1e-3);
    }

    /// 垂起固定翼要用自己的模式与指令：垂直爬升后转换到固定翼。
    #[test]
    fn px4_vtol_takeoff_uses_the_vtol_command() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_VTOL_TAILSITTER_DUOROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "30")]),
        )
        .unwrap();
        assert_eq!(
            set_mode_of(&plan.steps[1].message),
            px4_custom_mode(PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_VTOL_TAKEOFF)
        );
        let takeoff = command_long_of(&plan.steps[2].message);
        assert_eq!(takeoff.command, MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF);
        assert!((takeoff.param5 - 31.2304).abs() < 1e-3);
        assert!((takeoff.param6 - 121.4737).abs() < 1e-3);
        assert_eq!(
            plan.steps[2].wait_ack,
            Some(MavCmd::MAV_CMD_NAV_VTOL_TAKEOFF as u32 as u16)
        );
    }

    /// PX4 的导航指令要 AMSL，产品侧给的是相对起飞点的高度。
    #[test]
    fn px4_takeoff_converts_relative_alt_to_amsl() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home_at(100.0),
            "takeoff",
            &params(&[("alt", "15")]),
        )
        .unwrap();
        let takeoff = command_long_of(&plan.steps[2].message);
        assert!(
            (takeoff.param7 - 115.0).abs() < 1e-3,
            "相对高度 15m + home 100m 应换算为 AMSL 115m，实际 {}",
            takeoff.param7
        );
    }

    #[test]
    fn ardupilot_takeoff_arms_and_enters_guided() {
        let plan = plan(
            AutopilotKind::ArduPilot,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(plan.steps.len(), 3);
        let arm = command_long_of(&plan.steps[0].message);
        assert_eq!(arm.command, MavCmd::MAV_CMD_COMPONENT_ARM_DISARM);
        let mode = command_long_of(&plan.steps[1].message);
        assert_eq!(mode.command, MavCmd::MAV_CMD_DO_SET_MODE);
        assert!((mode.param2 - 4.0).abs() < 1e-6);
        // ArduPilot 的起飞高度是相对起飞点的。
        assert!(
            (command_long_of(&plan.steps[2].message).param7 - DEFAULT_TAKEOFF_ALT_M as f32).abs()
                < 1e-6
        );
    }

    #[test]
    fn takeoff_alt_range_is_validated() {
        let err = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "900")]),
        )
        .unwrap_err();
        assert!(err.0.contains("out of range"));
        assert!(plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "takeoff",
            &params(&[("alt", "abc")]),
        )
        .is_err());
    }

    #[test]
    fn land_and_rtl_map_to_nav_commands() {
        let land = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "land",
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(
            command_long_of(&land.steps[0].message).command,
            MavCmd::MAV_CMD_NAV_LAND
        );

        let rtl = plan(
            AutopilotKind::ArduPilot,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "rtl",
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(
            command_long_of(&rtl.steps[0].message).command,
            MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH
        );
    }

    #[test]
    fn px4_goto_uses_do_reposition() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "goto",
            &params(&[("lat", "31.2304"), ("lon", "121.4737"), ("alt", "25")]),
        )
        .unwrap();
        assert_eq!(plan.steps.len(), 1);
        let c = command_long_of(&plan.steps[0].message);
        assert_eq!(c.command, MavCmd::MAV_CMD_DO_REPOSITION);
        assert!((c.param5 - 31.2304).abs() < 1e-4);
        assert!((c.param6 - 121.4737).abs() < 1e-4);
        assert!((c.param7 - 25.0).abs() < 1e-6);
        assert_eq!(
            plan.steps[0].wait_ack,
            Some(MavCmd::MAV_CMD_DO_REPOSITION as u32 as u16)
        );
    }

    #[test]
    fn px4_goto_converts_relative_alt_to_amsl() {
        // DO_REPOSITION 的 alt 是 AMSL；产品给的是相对起飞点高度，需加 home_alt。
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home_at(100.0),
            "goto",
            &params(&[("lat", "31.2304"), ("lon", "121.4737"), ("alt", "25")]),
        )
        .unwrap();
        let c = command_long_of(&plan.steps[0].message);
        assert!(
            (c.param7 - 125.0).abs() < 1e-6,
            "相对高度 25m + home 100m 应换算为 AMSL 125m，实际 {}",
            c.param7
        );
    }

    #[test]
    fn ardupilot_goto_sets_guided_and_position_target() {
        let plan = plan(
            AutopilotKind::ArduPilot,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "goto",
            &params(&[("lat", "31.2304"), ("lon", "121.4737")]),
        )
        .unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert!(!plan.expects_ack);
        match &plan.steps[0].message {
            MavMessage::COMMAND_LONG(m) => {
                assert_eq!(m.command, MavCmd::MAV_CMD_DO_SET_MODE);
                assert!((m.param2 - 4.0).abs() < 1e-6);
            }
            other => panic!("expected DO_SET_MODE, got {other:?}"),
        }
        match &plan.steps[1].message {
            MavMessage::SET_POSITION_TARGET_GLOBAL_INT(p) => {
                assert_eq!(p.lat_int, 312_304_000);
                assert_eq!(p.lon_int, 1_214_737_000);
                assert_eq!(
                    p.coordinate_frame,
                    MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT
                );
                assert!((p.alt - DEFAULT_GOTO_ALT_M as f32).abs() < 1e-6);
                assert!(p
                    .type_mask
                    .contains(PositionTargetTypemask::POSITION_TARGET_TYPEMASK_VX_IGNORE));
            }
            other => panic!("expected SET_POSITION_TARGET_GLOBAL_INT, got {other:?}"),
        }
    }

    #[test]
    fn goto_requires_valid_coordinates() {
        assert!(plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "goto",
            &params(&[("lat", "31.0")]),
        )
        .is_err());
        assert!(plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "goto",
            &params(&[("lat", "91.0"), ("lon", "121.0")]),
        )
        .is_err());
    }

    #[test]
    fn gimbal_maps_to_do_mount_control() {
        let plan = plan(
            AutopilotKind::ArduPilot,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "gimbal",
            &params(&[("pitch", "-30"), ("yaw", "45")]),
        )
        .unwrap();
        let c = command_long_of(&plan.steps[0].message);
        assert_eq!(c.command, MavCmd::MAV_CMD_DO_MOUNT_CONTROL);
        assert!((c.param1 + 30.0).abs() < 1e-6);
        assert!((c.param3 - 45.0).abs() < 1e-6);
        assert!((c.param7 - MOUNT_MODE_MAVLINK_TARGETING).abs() < 1e-6);
        // 与 mavlink 枚举保持一致，避免魔法数字漂移
        assert_eq!(
            MOUNT_MODE_MAVLINK_TARGETING as u32,
            MavMountMode::MAV_MOUNT_MODE_MAVLINK_TARGETING as u32
        );
    }

    #[test]
    fn camera_actions_map_to_capture_commands() {
        let photo = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "camera",
            &params(&[("action", "photo"), ("count", "3")]),
        )
        .unwrap();
        let c = command_long_of(&photo.steps[0].message);
        assert_eq!(c.command, MavCmd::MAV_CMD_IMAGE_START_CAPTURE);
        assert!((c.param3 - 3.0).abs() < 1e-6);

        let start = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "camera",
            &params(&[("action", "video_start")]),
        )
        .unwrap();
        assert_eq!(
            command_long_of(&start.steps[0].message).command,
            MavCmd::MAV_CMD_VIDEO_START_CAPTURE
        );

        let stop = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "camera",
            &params(&[("action", "video_stop")]),
        )
        .unwrap();
        assert_eq!(
            command_long_of(&stop.steps[0].message).command,
            MavCmd::MAV_CMD_VIDEO_STOP_CAPTURE
        );

        assert!(plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "camera",
            &params(&[("action", "selfie")]),
        )
        .is_err());
    }

    #[test]
    fn unknown_kind_is_rejected() {
        let err = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "self_destruct",
            &HashMap::new(),
        )
        .unwrap_err();
        assert!(err.0.contains("unsupported"));
    }

    /// 相机命令发往相机组件，不是飞控组件。
    #[test]
    fn camera_command_targets_the_camera_component() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "camera",
            &params(&[("action", "photo")]),
        )
        .unwrap();
        let c = command_long_of(&plan.steps[0].message);
        assert_eq!(c.target_component, 100);
    }

    /// 云台命令发往云台组件。
    #[test]
    fn gimbal_command_targets_the_gimbal_component() {
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            "gimbal",
            &params(&[("pitch", "10")]),
        )
        .unwrap();
        let c = command_long_of(&plan.steps[0].message);
        assert_eq!(c.target_component, 154);
    }

    /// 指令都发往飞控组件：组件号不写死。
    #[test]
    fn commands_target_the_assigned_autopilot_component() {
        let targets = ComponentTargets {
            autopilot: 42,
            camera: 100,
            gimbal: 154,
        };
        let plan = plan(
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets,
            home(),
            "takeoff",
            &params(&[("alt", "10")]),
        )
        .unwrap();
        assert_eq!(command_long_of(&plan.steps[0].message).target_component, 42);
        assert_eq!(command_long_of(&plan.steps[2].message).target_component, 42);
    }

    #[test]
    fn role_of_maps_command_kinds_to_components() {
        assert_eq!(role_of("takeoff"), ComponentRole::Autopilot);
        assert_eq!(role_of("rtl"), ComponentRole::Autopilot);
        assert_eq!(role_of("camera"), ComponentRole::Camera);
        assert_eq!(role_of("gimbal"), ComponentRole::Gimbal);
    }

    /// A fake flight controller: it records the messages and acknowledges the
    /// commands the plan waits for.
    struct FakeFc {
        pending: Arc<PendingCommands>,
        seen: Arc<std::sync::Mutex<Vec<MavMessage>>>,
        /// Command id that must be refused instead of acknowledged.
        reject: Option<u16>,
    }

    impl PlanSink for FakeFc {
        async fn send(&self, _header: &MavHeader, msg: &MavMessage) -> anyhow::Result<()> {
            self.seen.lock().unwrap().push(msg.clone());
            let command = match msg {
                MavMessage::COMMAND_LONG(c) => c.command as u16,
                _ => return Ok(()),
            };
            let result = if self.reject == Some(command) {
                MavResult::MAV_RESULT_DENIED
            } else {
                MavResult::MAV_RESULT_ACCEPTED
            };
            self.pending.resolve(command, result);
            Ok(())
        }
    }

    fn takeoff_command() -> proto::Command {
        proto::Command {
            cmd_id: "cmd-1".to_string(),
            drone_tag: "drone-1".to_string(),
            r#type: "takeoff".to_string(),
            params: [("alt".to_string(), "15".to_string())]
                .into_iter()
                .collect(),
            deadline_ms: 0,
            operator: "test".to_string(),
        }
    }

    /// 解锁、模式切换、起飞三步都要按顺序发出，每一步都要等到自己的回执。
    #[tokio::test]
    async fn execute_arms_switches_mode_and_waits_for_every_ack() {
        let pending = Arc::new(PendingCommands::new());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = FakeFc {
            pending: pending.clone(),
            seen: seen.clone(),
            reject: None,
        };
        let reply = execute(
            &sink,
            MavHeader {
                system_id: 1,
                component_id: 1,
                sequence: 0,
            },
            &pending,
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            Duration::from_secs(5),
            &takeoff_command(),
        )
        .await;
        assert_eq!(reply.status, status::ACCEPTED, "{}", reply.message);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(
            command_long_of(&seen[0]).command,
            MavCmd::MAV_CMD_COMPONENT_ARM_DISARM
        );
        assert!(matches!(seen[1], MavMessage::SET_MODE(_)));
        assert_eq!(
            command_long_of(&seen[2]).command,
            MavCmd::MAV_CMD_NAV_TAKEOFF
        );
    }

    /// 解锁被拒时不能再发后面的指令。
    #[tokio::test]
    async fn execute_stops_when_a_step_is_refused() {
        let pending = Arc::new(PendingCommands::new());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = FakeFc {
            pending: pending.clone(),
            seen: seen.clone(),
            reject: Some(MavCmd::MAV_CMD_COMPONENT_ARM_DISARM as u16),
        };
        let reply = execute(
            &sink,
            MavHeader {
                system_id: 1,
                component_id: 1,
                sequence: 0,
            },
            &pending,
            AutopilotKind::Px4,
            MavType::MAV_TYPE_QUADROTOR,
            1,
            &targets(),
            home(),
            Duration::from_secs(5),
            &takeoff_command(),
        )
        .await;
        assert_eq!(reply.status, status::FAILED);
        assert!(reply.message.contains("rejected"), "{}", reply.message);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn pending_commands_reject_duplicates_and_resolve() {
        let pending = PendingCommands::new();
        let mut rx = pending.register(84, "cmd-1").unwrap();
        assert!(pending
            .register(84, "cmd-2")
            .unwrap_err()
            .0
            .contains("already pending"));
        assert!(pending.resolve(84, MavResult::MAV_RESULT_IN_PROGRESS));
        assert_eq!(
            pending.len(),
            1,
            "in-progress ACK keeps the command pending"
        );
        assert_eq!(rx.try_recv().unwrap(), MavResult::MAV_RESULT_IN_PROGRESS);
        assert!(pending.resolve(84, MavResult::MAV_RESULT_ACCEPTED));
        assert!(pending.is_empty());
        assert_eq!(rx.try_recv().unwrap(), MavResult::MAV_RESULT_ACCEPTED);
        assert!(!pending.resolve(84, MavResult::MAV_RESULT_ACCEPTED));
    }
}
