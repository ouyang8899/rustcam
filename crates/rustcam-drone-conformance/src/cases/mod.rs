//! The case set.
//!
//! Every case runs unchanged against a simulated vehicle and against real
//! hardware. A case that needs different logic per target does not belong
//! here.

mod control;
mod establish;
mod failsafe;
mod geofence;
mod goto;
mod land;
mod link;
mod mission;
mod offline;
mod rtl;
mod takeoff;

use crate::case::Case;

/// All cases in execution order.
pub fn all() -> &'static [&'static Case] {
    &[
        &establish::LINK_ONLINE,
        &takeoff::TAKEOFF_ACCEPTED,
        &takeoff::TAKEOFF_DENIED,
        &goto::GOTO_SEMANTICS,
        &rtl::RTL_HOME,
        &land::LAND_GROUND,
        &failsafe::BATTERY_FAILSAFE,
        &geofence::GEOFENCE_ALERT,
        &control::CONTROL_LEASE,
        &control::CONTROL_TAKEOVER,
        &offline::LINK_OFFLINE,
        &link::LINK_VERSION,
        &link::LINK_SIGNING,
        &mission::MISSION_ACCEPTED,
        &mission::MISSION_ABORT,
    ]
}
