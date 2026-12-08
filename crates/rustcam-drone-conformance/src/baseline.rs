//! Observed baselines and tolerance comparison.
//!
//! The spec baseline says what must hold; the observed baseline records what
//! a specific target actually did. Comparing a simulated run against a
//! hardware run turns "the simulator is close enough to the real thing" into
//! a checked statement.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::case::CaseResult;

/// Observed values of one run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baseline {
    /// Name of the run this baseline came from.
    pub name: String,
    /// Observation name → value.
    pub observations: BTreeMap<String, f64>,
}

impl Baseline {
    /// Build a baseline from the results of a run.
    pub fn from_results(name: &str, results: &[CaseResult]) -> Baseline {
        let mut observations = BTreeMap::new();
        for result in results {
            for observation in &result.observations {
                observations
                    .entry(format!("{}.{}", result.id, observation.name))
                    .or_insert(observation.value);
            }
        }
        Baseline {
            name: name.to_string(),
            observations,
        }
    }

    /// Write the baseline as JSON.
    pub fn save(&self, path: &str) -> anyhow::Result<()> {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Read a baseline from JSON.
    pub fn load(path: &str) -> anyhow::Result<Baseline> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("read baseline `{path}`: {e}"))?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Compare against another baseline, returning one message per difference.
    ///
    /// `tolerance` is a relative fraction: `0.15` accepts a 15% deviation.
    /// Observations missing on either side are reported as differences.
    pub fn compare(&self, other: &Baseline, tolerance: f64) -> Vec<String> {
        let mut differences = Vec::new();
        for (name, value) in &self.observations {
            match other.observations.get(name) {
                None => differences.push(format!("`{name}` missing in `{}`", other.name)),
                Some(other_value) => {
                    let limit = value.abs() * tolerance;
                    if (value - other_value).abs() > limit {
                        differences.push(format!(
                            "`{name}` differs: {} vs {} (tolerance {:.0}%)",
                            value, other_value, tolerance * 100.0
                        ));
                    }
                }
            }
        }
        for name in other.observations.keys() {
            if !self.observations.contains_key(name) {
                differences.push(format!("`{name}` missing in `{}`", self.name));
            }
        }
        differences
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::case::{CaseResult, CaseStatus, Tier};

    fn result(id: &str, observation: (&str, f64)) -> CaseResult {
        CaseResult {
            id: id.to_string(),
            title: id.to_string(),
            tier: Tier::Platform,
            status: CaseStatus::Passed,
            detail: String::new(),
            duration_ms: 0,
            observations: vec![crate::assert::Observation::new(observation.0, observation.1, "m")],
        }
    }

    #[test]
    fn identical_baselines_have_no_differences() {
        let results = vec![result("takeoff.accepted", ("rel_alt", 12.0))];
        let a = Baseline::from_results("sim", &results);
        let b = Baseline::from_results("live", &results);
        assert!(a.compare(&b, 0.15).is_empty());
    }

    #[test]
    fn difference_within_tolerance_is_accepted() {
        let a = Baseline::from_results("sim", &[result("c", ("rel_alt", 10.0))]);
        let b = Baseline::from_results("live", &[result("c", ("rel_alt", 11.0))]);
        assert!(a.compare(&b, 0.15).is_empty());
    }

    #[test]
    fn difference_beyond_tolerance_is_reported() {
        let a = Baseline::from_results("sim", &[result("c", ("rel_alt", 10.0))]);
        let b = Baseline::from_results("live", &[result("c", ("rel_alt", 20.0))]);
        let differences = a.compare(&b, 0.15);
        assert_eq!(differences.len(), 1);
        assert!(differences[0].contains("rel_alt"));
    }

    #[test]
    fn missing_observation_is_reported() {
        let a = Baseline::from_results("sim", &[result("c", ("rel_alt", 10.0))]);
        let b = Baseline::from_results("live", &[]);
        assert_eq!(a.compare(&b, 0.15).len(), 1);
    }
}
