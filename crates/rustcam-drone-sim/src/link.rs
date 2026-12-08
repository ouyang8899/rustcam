//! Link setup for the simulator.
//!
//! The simulator must be able to speak the same protocol variants as the
//! flight controller it replaces, otherwise the adapter cannot be validated
//! against it.

use ::mavlink::{AsyncMavConnection, SigningConfig};

use rustcam_drone_fc::link::{LinkConfig, SigningProfile};

/// Apply the requested protocol version and signing configuration.
pub fn apply_link_config<M: Sync + Send>(
    conn: &mut impl AsyncMavConnection<M>,
    link: &LinkConfig,
) {
    match link.version {
        Some(version) => {
            conn.set_allow_recv_any_version(false);
            conn.set_protocol_version(version);
        }
        None => {
            conn.set_allow_recv_any_version(true);
        }
    }
    match &link.signing {
        Some(SigningProfile {
            secret_key,
            link_id,
        }) => {
            conn.setup_signing(Some(SigningConfig::new(
                *secret_key,
                *link_id,
                true,
                link.allow_unsigned,
            )));
        }
        None => {
            conn.setup_signing(None);
        }
    }
}
