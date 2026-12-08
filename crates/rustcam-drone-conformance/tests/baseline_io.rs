//! File round trip of the baseline format.
//!
//! The test lives in an integration test because it writes to disk, and
//! cargo provides a writable scratch directory for those.

use rustcam_drone_conformance::baseline::Baseline;
use rustcam_drone_conformance::case::{CaseResult, CaseStatus, Tier};

fn result(id: &str, observation: (&str, f64)) -> CaseResult {
    CaseResult {
        id: id.to_string(),
        title: id.to_string(),
        tier: Tier::Platform,
        status: CaseStatus::Passed,
        detail: String::new(),
        duration_ms: 0,
        observations: vec![rustcam_drone_conformance::assert::Observation::new(
            observation.0, observation.1, "m",
        )],
    }
}

#[test]
fn baseline_round_trips_through_json() {
    let baseline = Baseline::from_results("sim", &[result("c", ("rel_alt", 10.0))]);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("rustcam-fc-conformance-baseline-test.json")
        .to_string_lossy()
        .to_string();

    baseline.save(&path).unwrap();
    let loaded = Baseline::load(&path).unwrap();
    assert_eq!(loaded.observations.len(), baseline.observations.len());
    assert_eq!(loaded.name, baseline.name);

    let _ = std::fs::remove_file(&path);
}
