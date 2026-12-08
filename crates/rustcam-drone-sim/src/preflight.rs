//! Simulator-side preflight glue.
//!
//! The rules live in the contract crate; this module only maps the
//! simulator's state onto the contract's [`FlightContext`].

use ::mavlink::dialects::ardupilotmega::{MavCmd, MavResult};
use rustcam_drone_fc::preflight::{check_command, FlightContext, PreflightRules, Verdict};

/// Decide whether the simulator may execute a command right now.
pub fn evaluate(
    cmd: MavCmd,
    ctx: &FlightContext,
    rules: &PreflightRules,
) -> Result<MavResult, String> {
    match check_command(cmd, ctx, rules) {
        Verdict::Accept => Ok(MavResult::MAV_RESULT_ACCEPTED),
        Verdict::Reject { result: _, reason } => Err(reason),
    }
}
