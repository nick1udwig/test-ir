use std::collections::BTreeSet;
use std::path::PathBuf;

use test_ir_core::{CompareInput, ComparePolicy, CompareStatus, PluginId, compare, compile_suite};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn harvested_root() -> PathBuf {
    repo_root().join("fixtures/harvest")
}

#[test]
fn harvested_corpus_compiles_with_stable_coverage() {
    let root = harvested_root();

    let ts_suite = compile_suite(PluginId::TsVitest, &root.join("lossless-claw"))
        .expect("compile harvested ts suite");
    let rust_suite = compile_suite(PluginId::RustTest, &root.join("sieve-lcm"))
        .expect("compile harvested rust suite");

    assert!(
        ts_suite.compile_errors.is_empty(),
        "unexpected ts compile errors: {:?}",
        ts_suite.compile_errors
    );
    assert!(
        rust_suite.compile_errors.is_empty(),
        "unexpected rust compile errors: {:?}",
        rust_suite.compile_errors
    );

    assert_eq!(ts_suite.tests.len(), 212, "ts harvested test count drifted");
    assert_eq!(
        rust_suite.tests.len(),
        212,
        "rust harvested test count drifted"
    );

    let ts_stems: BTreeSet<String> = ts_suite
        .tests
        .iter()
        .filter_map(|t| t.key.split_once("::").map(|(stem, _)| stem.to_string()))
        .collect();
    let rust_stems: BTreeSet<String> = rust_suite
        .tests
        .iter()
        .filter_map(|t| t.key.split_once("::").map(|(stem, _)| stem.to_string()))
        .collect();

    assert_eq!(ts_stems.len(), 14);
    assert_eq!(rust_stems.len(), 14);

    for required in ["engine", "expansion_auth", "lcm_integration", "summarize"] {
        assert!(ts_stems.contains(required), "missing ts stem: {required}");
        assert!(
            rust_stems.contains(required),
            "missing rust stem: {required}"
        );
    }
}

#[test]
#[ignore = "slow: full real-world corpus compare"]
fn harvested_full_corpus_compare_passes() {
    let root = harvested_root();
    let report = compare(&CompareInput {
        ground_root: root.join("lossless-claw"),
        ground_plugin: PluginId::TsVitest,
        derived_root: root.join("sieve-lcm"),
        derived_plugin: PluginId::RustTest,
        policy: ComparePolicy::default(),
    })
    .expect("compare harvested corpora");

    assert_eq!(
        report.status,
        CompareStatus::Pass,
        "{:#?}",
        report.diagnostics
    );
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
}
