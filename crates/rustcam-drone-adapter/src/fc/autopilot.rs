//! 飞控差异层：识别 PX4 / ArduPilot，并把各自的模式编码翻译成统一名称。
//!
//! 模式编码的事实来源是 `rustcam-drone-fc`：契约 crate 持有唯一的实现，
//! 这里只保留适配器专用的飞控类型提示。

use ::mavlink::dialects::ardupilotmega::MavAutopilot;

pub use rustcam_drone_fc::profile::{
    ardupilot_guided_mode, ardupilot_mode_name, px4_custom_mode, px4_mode_name, AutopilotKind,
    PX4_MAIN_MODE_AUTO, PX4_SUB_MODE_AUTO_TAKEOFF, PX4_SUB_MODE_AUTO_VTOL_TAKEOFF,
};

/// 配置里的飞控类型提示；`auto` 表示完全按心跳识别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutopilotHint {
    #[default]
    Auto,
    Px4,
    ArduPilot,
}

impl AutopilotHint {
    pub fn parse(raw: &str) -> anyhow::Result<AutopilotHint> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(AutopilotHint::Auto),
            "px4" => Ok(AutopilotHint::Px4),
            "ardupilot" | "ardupilotmega" | "apm" => Ok(AutopilotHint::ArduPilot),
            other => anyhow::bail!("unsupported autopilot hint `{other}`"),
        }
    }

    /// 心跳识别出的类型优先；识别不出时回落到配置提示。
    pub fn resolve(self, detected: MavAutopilot) -> AutopilotKind {
        match AutopilotKind::from_mav(detected) {
            AutopilotKind::Px4 => AutopilotKind::Px4,
            AutopilotKind::ArduPilot => AutopilotKind::ArduPilot,
            _ => match self {
                AutopilotHint::Px4 => AutopilotKind::Px4,
                AutopilotHint::ArduPilot => AutopilotKind::ArduPilot,
                AutopilotHint::Auto => AutopilotKind::from_mav(detected),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_is_only_a_fallback() {
        assert_eq!(
            AutopilotHint::Px4.resolve(MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA),
            AutopilotKind::ArduPilot
        );
        assert_eq!(
            AutopilotHint::Px4.resolve(MavAutopilot::MAV_AUTOPILOT_INVALID),
            AutopilotKind::Px4
        );
        assert_eq!(
            AutopilotHint::Auto.resolve(MavAutopilot::MAV_AUTOPILOT_INVALID),
            AutopilotKind::Unknown
        );
    }

    #[test]
    fn hint_parser_is_case_insensitive() {
        assert_eq!(AutopilotHint::parse("AUTO").unwrap(), AutopilotHint::Auto);
        assert_eq!(AutopilotHint::parse("PX4").unwrap(), AutopilotHint::Px4);
        assert_eq!(
            AutopilotHint::parse("ArduPilot").unwrap(),
            AutopilotHint::ArduPilot
        );
        assert_eq!(AutopilotHint::parse("apm").unwrap(), AutopilotHint::ArduPilot);
        assert!(AutopilotHint::parse("dji").is_err());
    }
}
