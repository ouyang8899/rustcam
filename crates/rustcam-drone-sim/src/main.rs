//! MAVLink vehicle simulator for the RustCam mobile-eye stack.

use anyhow::Context;

use rustcam_drone_sim::profile::Autopilot;
use rustcam_drone_sim::vehicle::DEFAULT_UID;
use rustcam_drone_sim::SimulatorOptions;

/// Parse a unique id: hexadecimal text (optionally prefixed with `0x`) to u64.
///
/// The platform registers the value as a lowercase hexadecimal string, so only
/// hexadecimal digits are accepted, up to 16 digits (the u64 range).
fn parse_uid(text: &str) -> anyhow::Result<u64> {
    let t = text.trim();
    let hex = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t)
        .trim();
    if hex.is_empty() {
        anyhow::bail!("uid is empty");
    }
    if hex.len() > 16 {
        anyhow::bail!("uid `{hex}` exceeds 16 hex digits (u64)");
    }
    u64::from_str_radix(hex, 16).with_context(|| format!("invalid uid `{hex}`"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let mut options = SimulatorOptions {
        addr: "udpout:127.0.0.1:14540".to_string(),
        autopilot: Autopilot::Px4,
        lat: 31.2304_f64,
        lon: 121.4737_f64,
        uid: DEFAULT_UID,
        sysid: 1_u32,
        link: rustcam_drone_fc::link::LinkConfig::default(),
        scenario: None,
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--addr" if i + 1 < args.len() => {
                options.addr = args[i + 1].clone();
                i += 2;
            }
            "--autopilot" if i + 1 < args.len() => {
                options.autopilot = Autopilot::parse(&args[i + 1])?;
                i += 2;
            }
            "--lat" if i + 1 < args.len() => {
                options.lat = args[i + 1].parse().context("invalid --lat")?;
                i += 2;
            }
            "--lon" if i + 1 < args.len() => {
                options.lon = args[i + 1].parse().context("invalid --lon")?;
                i += 2;
            }
            "--uid" if i + 1 < args.len() => {
                options.uid = parse_uid(&args[i + 1]).context("invalid --uid")?;
                i += 2;
            }
            "--sysid" if i + 1 < args.len() => {
                options.sysid = args[i + 1].parse().context("invalid --sysid")?;
                i += 2;
            }
            "--scenario" if i + 1 < args.len() => {
                options.scenario = Some(rustcam_drone_sim::scenario::Scenario::load(&args[i + 1])?);
                i += 2;
            }
            "--config" if i + 1 < args.len() => {
                options.scenario = Some(rustcam_drone_sim::scenario::Scenario::load(&args[i + 1])?);
                i += 2;
            }
            "--help" | "-h" => {
                println!(
                    "rustcam-drone-sim [--addr udpout:127.0.0.1:14540] [--autopilot px4|ardupilot] \
                     [--lat 31.23] [--lon 121.47] [--uid 0011223344556677] [--sysid 1]"
                );
                return Ok(());
            }
            other => {
                tracing::warn!(arg = %other, "unknown argument");
                i += 1;
            }
        }
    }

    // The environment variable outranks the default, but not an explicit CLI value.
    if !args.iter().any(|a| a == "--uid") {
        if let Ok(v) = std::env::var("DRONE_SIM_UID") {
            options.uid = parse_uid(&v).context("invalid DRONE_SIM_UID")?;
        }
    }

    // Scenario values act as defaults; explicit command line arguments win.
    if let Some(scenario) = options.scenario.take() {
        if !args.iter().any(|a| a == "--autopilot") {
            options.autopilot = scenario.autopilot()?;
        }
        if !args.iter().any(|a| a == "--lat") {
            options.lat = scenario.position.lat;
        }
        if !args.iter().any(|a| a == "--lon") {
            options.lon = scenario.position.lon;
        }
        if !args.iter().any(|a| a == "--uid") {
            options.uid = parse_uid(&scenario.vehicle.uid)?;
        }
        if !args.iter().any(|a| a == "--sysid") {
            options.sysid = scenario.vehicle.sysid;
        }
        options.link = scenario.link_config()?;
        options.scenario = Some(scenario);
    }

    tracing::info!(
        addr = %options.addr,
        autopilot = ?options.autopilot,
        lat = options.lat,
        lon = options.lon,
        uid = format_args!("{:016x}", options.uid),
        sysid = options.sysid,
        version = ?options.link.version,
        signed = options.link.signing.is_some(),
        "drone simulator starting"
    );

    rustcam_drone_sim::run(options).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uid_accepts_plain_hex() {
        assert_eq!(parse_uid("0011223344556677").unwrap(), 0x0011_2233_4455_6677);
        assert_eq!(
            parse_uid("  0011223344556677  ").unwrap(),
            0x0011_2233_4455_6677
        );
    }

    #[test]
    fn parse_uid_accepts_0x_prefix() {
        assert_eq!(
            parse_uid("0x1122334455667788").unwrap(),
            0x1122_3344_5566_7788
        );
        assert_eq!(
            parse_uid("0X1122334455667788").unwrap(),
            0x1122_3344_5566_7788
        );
    }

    #[test]
    fn parse_uid_rejects_invalid_text() {
        assert!(parse_uid("").is_err());
        assert!(parse_uid("zz").is_err());
        assert!(parse_uid("0x").is_err());
        assert!(parse_uid("0011 2233").is_err());
    }

    #[test]
    fn parse_uid_rejects_overflow_beyond_u64() {
        // 17 hex digits exceed the u64 range.
        assert!(parse_uid("112233445566778899").is_err());
    }

    #[test]
    fn parse_uid_rejects_empty_after_trim() {
        assert!(parse_uid("   ").is_err());
    }
}
