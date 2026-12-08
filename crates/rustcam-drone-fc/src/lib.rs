//! Flight controller protocol contract.
//!
//! This crate holds the facts about how the platform talks to a flight
//! controller: link parameters, mode encodings, command preconditions and
//! message rates. The adapter and the simulator both depend on it so that the
//! same flight controller semantics are not written down twice.

pub mod components;
pub mod link;
pub mod preflight;
pub mod profile;
pub mod rates;
