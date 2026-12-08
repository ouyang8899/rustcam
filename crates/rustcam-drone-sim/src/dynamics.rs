//! Motion model and its limits.
//!
//! A real vehicle cannot jump to a target altitude or turn instantly. The
//! limits below keep the simulated trajectory physically plausible so that
//! timing-sensitive platform logic (climb rate checks, arrival detection) is
//! exercised the same way it will be on hardware.

/// Speed and rate limits of the simulated vehicle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionLimits {
    /// Maximum climb / descent rate in m/s.
    pub max_climb_rate: f64,
    /// Maximum horizontal speed in m/s.
    pub max_speed: f64,
    /// Maximum turn rate in degrees per second.
    pub max_turn_rate_deg: f64,
}

impl Default for MotionLimits {
    fn default() -> Self {
        MotionLimits {
            max_climb_rate: 2.5,
            max_speed: 8.0,
            max_turn_rate_deg: 90.0,
        }
    }
}

/// Outcome of a single motion step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    pub yaw_deg: f64,
    pub reached: bool,
}

/// Move the position towards the target within one time step.
///
/// Horizontal motion is capped to `limits.max_speed` and vertical motion to
/// `limits.max_climb_rate`, so the trajectory never exceeds what a real
/// airframe could do. `reached` is set once the remaining distance falls
/// inside the arrival tolerance.
#[allow(clippy::too_many_arguments)]
pub fn step_towards(
    from_lat: f64,
    from_lon: f64,
    from_alt: f64,
    to_lat: f64,
    to_lon: f64,
    to_alt: f64,
    max_speed: f64,
    dt: f64,
    limits: &MotionLimits,
) -> Step {
    let d_lat = to_lat - from_lat;
    let d_lon = to_lon - from_lon;
    let meters_lat = d_lat * 111_320.0;
    let meters_lon = d_lon * 111_320.0 * from_lat.to_radians().cos().abs().max(0.1);
    let horizontal = (meters_lat * meters_lat + meters_lon * meters_lon).sqrt();
    let vertical = to_alt - from_alt;

    if horizontal < 1.0 && vertical.abs() < 0.5 {
        return Step {
            lat: to_lat,
            lon: to_lon,
            alt: to_alt,
            yaw_deg: bearing_deg(from_lat, from_lon, to_lat, to_lon),
            reached: true,
        };
    }

    let speed = max_speed.min(limits.max_speed);
    let horizontal_step = (speed * dt).min(horizontal);
    let fraction = if horizontal > 0.0001 {
        horizontal_step / horizontal
    } else {
        0.0
    };
    let mut lat = from_lat + d_lat * fraction;
    let mut lon = from_lon + d_lon * fraction;

    let max_vertical_step = limits.max_climb_rate * dt;
    let vertical_step = vertical.clamp(-max_vertical_step, max_vertical_step);
    let mut alt = from_alt + vertical_step;

    let remaining_horizontal = horizontal - horizontal_step;
    let remaining_vertical = (to_alt - alt).abs();
    let reached = remaining_horizontal < 1.0 && remaining_vertical < 0.5;
    if reached {
        lat = to_lat;
        lon = to_lon;
        alt = to_alt;
    }

    let yaw_deg = if reached {
        bearing_deg(from_lat, from_lon, to_lat, to_lon)
    } else {
        bearing_deg(from_lat, from_lon, lat, lon)
    };

    Step {
        lat,
        lon,
        alt,
        yaw_deg,
        reached,
    }
}

/// Bearing from one point to another, in degrees.
pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let phi1 = lat1.to_radians();
    let phi2 = lat2.to_radians();
    let dlambda = (lon2 - lon1).to_radians();
    let y = dlambda.sin() * phi2.cos();
    let x = phi1.cos() * phi2.sin() - phi1.sin() * phi2.cos() * dlambda.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_is_reached_after_repeated_steps() {
        let limits = MotionLimits::default();
        let (mut lat, mut lon, mut alt) = (31.0, 121.0, 30.0);
        let mut reached = false;
        for _ in 0..10_000 {
            let step = step_towards(lat, lon, alt, 31.001, 121.001, 40.0, 8.0, 0.1, &limits);
            (lat, lon, alt) = (step.lat, step.lon, step.alt);
            if step.reached {
                reached = true;
                break;
            }
        }
        assert!(reached, "vehicle should eventually arrive");
        assert!((lat - 31.001).abs() < 1e-9);
        assert!((lon - 121.001).abs() < 1e-9);
        assert!((alt - 40.0).abs() < 1e-9);
    }

    #[test]
    fn climb_rate_is_capped() {
        let limits = MotionLimits {
            max_climb_rate: 1.0,
            ..MotionLimits::default()
        };
        let step = step_towards(31.0, 121.0, 30.0, 31.0, 121.0, 100.0, 8.0, 1.0, &limits);
        // One second at 1 m/s can climb at most one metre.
        assert!((step.alt - 31.0).abs() < 1e-9, "alt={}", step.alt);
        assert_eq!((step.lat, step.lon), (31.0, 121.0));
        assert!(!step.reached);
    }

    #[test]
    fn bearing_is_zero_for_northward_target() {
        let bearing = bearing_deg(31.0, 121.0, 32.0, 121.0);
        assert!(bearing.abs() < 1.0 || (bearing - 360.0).abs() < 1.0);
    }
}
