//! Run reports.

use serde::{Deserialize, Serialize};

use crate::case::{CaseResult, CaseStatus};

/// A finished run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub name: String,
    pub results: Vec<CaseResult>,
}

impl Report {
    /// JUnit XML for CI archiving.
    pub fn junit_xml(&self) -> String {
        let mut xml = String::new();
        xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        xml.push_str(&format!(
            "<testsuites name=\"{}\" tests=\"{}\" failures=\"{}\" skipped=\"{}\">\n",
            escape(&self.name),
            self.results.len(),
            self.count(CaseStatus::Failed),
            self.count(CaseStatus::Skipped),
        ));
        xml.push_str(&format!("  <testsuite name=\"{}\">\n", escape(&self.name)));
        for result in &self.results {
            xml.push_str(&format!(
                "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\">\n",
                escape(result.tier.as_str()),
                escape(&result.id),
                result.duration_ms as f64 / 1000.0
            ));
            match result.status {
                CaseStatus::Failed => xml.push_str(&format!(
                    "      <failure message=\"{}\"/>\n",
                    escape(&result.detail)
                )),
                CaseStatus::Skipped | CaseStatus::Manual => {
                    xml.push_str("      <skipped/>\n");
                }
                CaseStatus::Passed => {}
            }
            xml.push_str("    </testcase>\n");
        }
        xml.push_str("  </testsuite>\n</testsuites>\n");
        xml
    }

    /// Markdown summary for humans.
    pub fn markdown(&self) -> String {
        let mut md = String::new();
        md.push_str(&format!("# Conformance report: {}\n\n", self.name));
        md.push_str("| case | layer | status | detail |\n");
        md.push_str("|---|---|---|---|\n");
        for result in &self.results {
            md.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                result.id,
                result.tier.as_str(),
                result.status.as_str(),
                result.detail.replace('|', "\\|")
            ));
        }
        md.push('\n');
        md
    }

    /// Write the structured result set as JSON.
    pub fn save_json(&self, path: &str) -> anyhow::Result<()> {
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    fn count(&self, status: CaseStatus) -> usize {
        self.results.iter().filter(|r| r.status == status).count()
    }
}

/// Escape text for XML attributes.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::case::Tier;

    fn sample() -> Report {
        Report {
            name: "px4-sim".to_string(),
            results: vec![
                CaseResult {
                    id: "link.online".to_string(),
                    title: "online".to_string(),
                    tier: Tier::Platform,
                    status: CaseStatus::Passed,
                    detail: String::new(),
                    duration_ms: 120,
                    observations: Vec::new(),
                },
                CaseResult {
                    id: "takeoff.accepted".to_string(),
                    title: "takeoff".to_string(),
                    tier: Tier::Platform,
                    status: CaseStatus::Failed,
                    detail: "mode is `AUTO.LOITER`".to_string(),
                    duration_ms: 900,
                    observations: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn junit_xml_counts_failures() {
        let xml = sample().junit_xml();
        assert!(xml.contains("tests=\"2\""));
        assert!(xml.contains("failures=\"1\""));
        assert!(xml.contains("<failure message="));
    }

    #[test]
    fn junit_xml_escapes_detail() {
        let mut report = sample();
        report.results[1].detail = "a < b & c".to_string();
        let xml = report.junit_xml();
        assert!(xml.contains("a &lt; b &amp; c"));
        assert!(!xml.contains("a < b"));
    }

    #[test]
    fn markdown_lists_every_case() {
        let md = sample().markdown();
        assert!(md.contains("link.online"));
        assert!(md.contains("takeoff.accepted"));
        assert!(md.contains("failed"));
    }
}
