use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use serde::Deserialize;

use crate::compare::{compare, CompareInput, ComparePolicy, CompareStatus};
use crate::plugins::PluginId;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct HarnessManifest {
    pub version: u32,
    pub cases: Vec<HarnessCase>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct HarnessCase {
    pub id: String,
    pub description: String,
    pub expected_outcome: String,
    pub ground_lang: String,
    pub derived_lang: String,
    pub ground_root: String,
    pub derived_root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessCaseResult {
    pub id: String,
    pub expected_outcome: String,
    pub actual_status: CompareStatus,
    pub passed_expectation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRunResult {
    pub total_cases: usize,
    pub failed_expectations: usize,
    pub case_results: Vec<HarnessCaseResult>,
}

pub fn run_harness_manifest(path: &Path, policy: ComparePolicy) -> Result<HarnessRunResult> {
    let content = std::fs::read_to_string(path)?;
    let manifest: HarnessManifest = serde_yaml::from_str(&content)?;
    let base = path
        .parent()
        .ok_or_else(|| anyhow!("manifest path has no parent: {}", path.display()))?;

    let mut case_results = Vec::new();

    for case in manifest.cases {
        let ground_plugin: PluginId = case.ground_lang.parse()?;
        let derived_plugin: PluginId = case.derived_lang.parse()?;
        let ground_root = resolve_case_path(base, &case.ground_root);
        let derived_root = resolve_case_path(base, &case.derived_root);

        let report = compare(&CompareInput {
            ground_root,
            ground_plugin,
            derived_root,
            derived_plugin,
            policy,
        })?;

        let expected_pass = case.expected_outcome == "pass";
        let actual_pass = matches!(
            report.status,
            CompareStatus::Pass | CompareStatus::PassWithWarnings
        );
        case_results.push(HarnessCaseResult {
            id: case.id,
            expected_outcome: case.expected_outcome,
            actual_status: report.status,
            passed_expectation: expected_pass == actual_pass,
        });
    }

    let total_cases = case_results.len();
    let failed_expectations = case_results
        .iter()
        .filter(|r| !r.passed_expectation)
        .count();

    Ok(HarnessRunResult {
        total_cases,
        failed_expectations,
        case_results,
    })
}

fn resolve_case_path(base: &Path, raw: &str) -> PathBuf {
    let as_path = Path::new(raw);
    if as_path.is_absolute() {
        return as_path.to_path_buf();
    }
    let candidates = [
        PathBuf::from(raw),
        base.join(as_path),
        base.parent()
            .map(|p| p.join(as_path))
            .unwrap_or_else(|| base.join(as_path)),
    ];
    for candidate in candidates {
        if candidate.exists() {
            return candidate;
        }
    }
    base.join(as_path)
}
