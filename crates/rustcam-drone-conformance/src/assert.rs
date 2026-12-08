//! Assertions and the values they observe.
//!
//! Assertions poll until a condition holds or the deadline passes. Flight is
//! a continuous process, so an instantaneous check would be meaningless.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A numeric value observed during a case.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub name: String,
    pub value: f64,
    pub unit: String,
}

impl Observation {
    pub fn new(name: &str, value: f64, unit: &str) -> Observation {
        Observation {
            name: name.to_string(),
            value,
            unit: unit.to_string(),
        }
    }
}

impl fmt::Display for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={:.3}{}", self.name, self.value, self.unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_renders_name_value_and_unit() {
        let observation = Observation::new("climb_rate", 2.5, "m/s");
        assert_eq!(observation.to_string(), "climb_rate=2.500m/s");
    }
}
