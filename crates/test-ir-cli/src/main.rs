use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use test_ir_core::{
    CompareInput, ComparePolicy, CompareStatus, DerivedStricterMode, PluginId, compare,
    render_report, run_harness_manifest,
};

#[derive(Parser, Debug)]
#[command(name = "test-ir")]
#[command(about = "Static test equivalence checker (MVP)")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    Compare {
        #[arg(long)]
        ground_root: PathBuf,
        #[arg(long)]
        ground_lang: String,
        #[arg(long)]
        derived_root: PathBuf,
        #[arg(long)]
        derived_lang: String,
        #[arg(long, value_enum, default_value = "error")]
        derived_stricter: DerivedStricterArg,
    },
    Harness {
        #[arg(long, default_value = "fixtures/harness_cases.yaml")]
        manifest: PathBuf,
        #[arg(long, value_enum, default_value = "error")]
        derived_stricter: DerivedStricterArg,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DerivedStricterArg {
    Error,
    Warning,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {}", err);
        std::process::exit(2);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Compare {
            ground_root,
            ground_lang,
            derived_root,
            derived_lang,
            derived_stricter,
        } => {
            let ground_plugin: PluginId = ground_lang.parse()?;
            let derived_plugin: PluginId = derived_lang.parse()?;
            let report = compare(&CompareInput {
                ground_root,
                ground_plugin,
                derived_root,
                derived_plugin,
                policy: ComparePolicy {
                    derived_stricter: map_stricter_mode(derived_stricter),
                },
            })?;
            print!("{}", render_report(&report));
            if report.status == CompareStatus::Fail {
                std::process::exit(1);
            }
        }
        Commands::Harness {
            manifest,
            derived_stricter,
        } => {
            let result = run_harness_manifest(
                &manifest,
                ComparePolicy {
                    derived_stricter: map_stricter_mode(derived_stricter),
                },
            )?;

            for case in &result.case_results {
                println!(
                    "case={} expected={} actual={} result={}",
                    case.id,
                    case.expected_outcome,
                    case.actual_status.as_str(),
                    if case.passed_expectation {
                        "ok"
                    } else {
                        "mismatch"
                    }
                );
            }
            println!(
                "harness: {} case(s), {} failed expectation(s)",
                result.total_cases, result.failed_expectations
            );

            if result.failed_expectations > 0 {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn map_stricter_mode(arg: DerivedStricterArg) -> DerivedStricterMode {
    match arg {
        DerivedStricterArg::Error => DerivedStricterMode::Error,
        DerivedStricterArg::Warning => DerivedStricterMode::Warning,
    }
}
