//! Flight controller link parameters.
//!
//! The platform assigns each vehicle a MAVLink version and an optional signing
//! key. The adapter and the simulator both read these parameters from here so
//! that the two sides cannot drift apart on what a valid configuration is.

use ::mavlink::MavlinkVersion;

use rustcam_drone_core::hex::decode_exact_32;

/// Highest MAVLink 2 signing link id: 0 / 1 / 2 are primary, secondary and
/// tertiary link.
pub const MAX_SIGNING_LINK_ID: u8 = 2;

/// MAVLink 2 signing configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigningProfile {
    pub secret_key: [u8; 32],
    /// Link id of the signed stream. The id is part of the signature hash, so
    /// both ends of a link must use the same id.
    pub link_id: u8,
}

/// Protocol parameters of one flight controller link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinkConfig {
    /// `None` means automatic: accept any version on receive, send MAVLink 2.
    pub version: Option<MavlinkVersion>,
    /// `None` means signing is disabled.
    pub signing: Option<SigningProfile>,
    /// Whether unsigned frames are accepted on receive.
    pub allow_unsigned: bool,
}

/// Parse an assigned signing key; an empty string means signing is disabled.
///
/// The key must be 64 hex characters (32 bytes). A malformed key is an error
/// rather than a silent downgrade to unsigned traffic, which would let a
/// misconfigured vehicle look healthy until the link is actually established.
pub fn parse_signing_secret(hex: &str, link_id: u8) -> anyhow::Result<Option<SigningProfile>> {
    if link_id > MAX_SIGNING_LINK_ID {
        return Err(anyhow::anyhow!(
            "invalid MAVLink 2 signing link id `{link_id}`: 0..={MAX_SIGNING_LINK_ID}"
        ));
    }
    let trimmed = hex.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let secret_key = decode_exact_32(trimmed)
        .map_err(|e| anyhow::anyhow!("invalid MAVLink 2 signing secret: {e}"))?;
    Ok(Some(SigningProfile { secret_key, link_id }))
}

/// Map an assigned `mavlink_version` to a version choice.
///
/// `0` is the proto3 default and means "not specified", so it maps to
/// automatic handling rather than being rejected.
pub fn version_choice(raw: i32) -> anyhow::Result<Option<MavlinkVersion>> {
    match raw {
        0 => Ok(None),
        1 => Ok(Some(MavlinkVersion::V1)),
        2 => Ok(Some(MavlinkVersion::V2)),
        other => Err(anyhow::anyhow!("unsupported mavlink_version `{other}`")),
    }
}

impl LinkConfig {
    /// Build the link parameters from the values the platform assigns.
    pub fn from_assignment(
        mavlink_version: i32,
        signing_secret: &str,
        signing_link_id: u8,
        allow_unsigned: bool,
    ) -> anyhow::Result<LinkConfig> {
        Ok(LinkConfig {
            version: version_choice(mavlink_version)?,
            signing: parse_signing_secret(signing_secret, signing_link_id)?,
            allow_unsigned,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn blank_secret_means_no_signing() {
        assert_eq!(parse_signing_secret("", 0).unwrap(), None);
        assert_eq!(parse_signing_secret("   ", 0).unwrap(), None);
    }

    #[test]
    fn valid_secret_decodes_to_32_bytes() {
        let profile = parse_signing_secret(KEY, 0).unwrap().unwrap();
        assert_eq!(profile.secret_key.len(), 32);
        assert_eq!(profile.secret_key[0], 0x00);
        assert_eq!(profile.link_id, 0);
    }

    #[test]
    fn link_id_is_carried_into_the_profile() {
        let profile = parse_signing_secret(KEY, 2).unwrap().unwrap();
        assert_eq!(profile.link_id, 2);
    }

    #[test]
    fn link_id_outside_the_standard_range_is_rejected() {
        assert!(parse_signing_secret(KEY, 3).is_err());
        assert!(parse_signing_secret(KEY, 255).is_err());
    }

    #[test]
    fn malformed_secret_is_rejected() {
        assert!(parse_signing_secret("zz", 0).is_err());
        assert!(parse_signing_secret("0011", 0).is_err());
        assert!(parse_signing_secret(&"ab".repeat(33), 0).is_err());
    }

    #[test]
    fn version_choice_maps_assignment_values() {
        assert_eq!(version_choice(0).unwrap(), None);
        assert_eq!(version_choice(1).unwrap(), Some(MavlinkVersion::V1));
        assert_eq!(version_choice(2).unwrap(), Some(MavlinkVersion::V2));
        assert!(version_choice(3).is_err());
        assert!(version_choice(-1).is_err());
    }

    #[test]
    fn from_assignment_combines_version_and_secret() {
        let cfg = LinkConfig::from_assignment(1, KEY, 1, false).unwrap();
        assert_eq!(cfg.version, Some(MavlinkVersion::V1));
        assert!(cfg.signing.is_some());
        assert_eq!(cfg.signing.unwrap().link_id, 1);
        assert!(!cfg.allow_unsigned);
    }

    #[test]
    fn from_assignment_propagates_bad_secret() {
        assert!(LinkConfig::from_assignment(2, "nothex", 0, true).is_err());
    }

    #[test]
    fn from_assignment_propagates_bad_link_id() {
        assert!(LinkConfig::from_assignment(2, KEY, 7, true).is_err());
    }
}
