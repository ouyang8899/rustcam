//! CLI entry point of the conformance runner.

use std::process::ExitCode;

use rustcam_drone_conformance::baseline::Baseline;
use rustcam_drone_conformance::config::RunConfig;
use rustcam_drone_conformance::report::Report;
use rustcam_drone_conformance::runner::Runner;

fn usage() -> &'static str {
    "rustcam-fc-conformance <command>\n\n\
     Commands:\n  \
     list                                            list the case set\n  \
     run --config <file> [--record <file>]          run the case set\n  \
     compare <a.json> <b.json> [--tolerance <frac>] compare two baselines\n"
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(|s| s.as_str()).unwrap_or("");

    match command {
        "list" => {
            for case in rustcam_drone_conformance::cases::all() {
                println!(
                    "{:<24} {:<9} {}",
                    case.id,
                    case.tier.as_str(),
                    case.title
                );
            }
            ExitCode::SUCCESS
        }
        "run" => {
            let Some(config_path) = flag(&args, "--config") else {
                eprintln!("run requires --config <file>");
                return ExitCode::FAILURE;
            };
            let config = match RunConfig::load(&config_path) {
                Ok(config) => config,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let mut runner = match Runner::new(config).await {
                Ok(runner) => runner,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let results = match runner.run().await {
                Ok(results) => results,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let report = Report {
                name: runner.config.name.clone(),
                results,
            };
            println!("{}", report.markdown());
            let json_path = format!("{}.json", report.name);
            if let Err(e) = report.save_json(&json_path) {
                eprintln!("write `{json_path}`: {e}");
            }
            if let Some(record) = flag(&args, "--record") {
                let baseline = Baseline::from_results(&report.name, &report.results);
                if let Err(e) = baseline.save(&record) {
                    eprintln!("write `{record}`: {e}");
                }
            }
            let failed = report
                .results
                .iter()
                .filter(|r| r.status == rustcam_drone_conformance::case::CaseStatus::Failed)
                .count();
            if failed > 0 {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        "compare" => {
            let Some((left, right)) = args.get(1).zip(args.get(2)) else {
                eprintln!("compare requires two baseline files");
                return ExitCode::FAILURE;
            };
            let tolerance = flag(&args, "--tolerance")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.15);
            let (Ok(a), Ok(b)) = (Baseline::load(left), Baseline::load(right)) else {
                eprintln!("failed to read baselines");
                return ExitCode::FAILURE;
            };
            let differences = a.compare(&b, tolerance);
            if differences.is_empty() {
                println!("baselines match within {:.0}% tolerance", tolerance * 100.0);
                ExitCode::SUCCESS
            } else {
                for difference in &differences {
                    println!("{difference}");
                }
                ExitCode::FAILURE
            }
        }
        _ => {
            println!("{}", usage());
            ExitCode::FAILURE
        }
    }
}

/// Read a `--flag value` pair.
fn flag(args: &[String], name: &str) -> Option<String> {
    let index = args.iter().position(|a| a == name)?;
    args.get(index + 1).cloned()
}
