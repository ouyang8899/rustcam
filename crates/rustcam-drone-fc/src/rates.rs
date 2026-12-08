//! Message emission rates.
//!
//! The values follow the MAVLink standard's recommended rates. They live in
//! the contract crate so the simulator and the conformance expectations agree
//! on what "normal" traffic looks like.

/// Per-message emission rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageRates {
    pub heartbeat_hz: u32,
    pub position_hz: u32,
    pub attitude_hz: u32,
    pub vfr_hud_hz: u32,
    pub status_hz: u32,
    pub home_period_secs: u64,
    pub version_period_secs: u64,
}

impl Default for MessageRates {
    fn default() -> Self {
        MessageRates {
            heartbeat_hz: 1,
            position_hz: 5,
            attitude_hz: 10,
            vfr_hud_hz: 5,
            status_hz: 2,
            home_period_secs: 30,
            version_period_secs: 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rates_match_the_mavlink_recommendation() {
        let rates = MessageRates::default();
        assert_eq!(rates.heartbeat_hz, 1);
        assert_eq!(rates.position_hz, 5);
        assert_eq!(rates.attitude_hz, 10);
        assert_eq!(rates.vfr_hud_hz, 5);
    }

    #[test]
    fn all_rates_are_positive() {
        let rates = MessageRates::default();
        assert!(rates.heartbeat_hz > 0);
        assert!(rates.position_hz > 0);
        assert!(rates.attitude_hz > 0);
        assert!(rates.vfr_hud_hz > 0);
        assert!(rates.status_hz > 0);
        assert!(rates.home_period_secs > 0);
        assert!(rates.version_period_secs > 0);
    }
}
