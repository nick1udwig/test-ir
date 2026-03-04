use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use test_ir_core::{
    compare, run_harness_manifest, CompareInput, ComparePolicy, CompareStatus, DerivedStricterMode,
    PluginId,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

#[test]
fn harness_manifest_matches_expected_outcomes() {
    let manifest = repo_root().join("fixtures/harness_cases.yaml");
    let result = run_harness_manifest(&manifest, ComparePolicy::default()).expect("run harness");
    assert_eq!(result.total_cases, 8);
    assert_eq!(result.failed_expectations, 0);
}

#[test]
fn derived_extra_tests_can_be_downgraded_to_warning() {
    let tmp = TempDir::new().expect("tempdir");
    let ground_root = tmp.path().join("ground");
    let derived_root = tmp.path().join("derived");
    fs::create_dir_all(ground_root.join("test")).expect("ground dir");
    fs::create_dir_all(derived_root.join("test")).expect("derived dir");

    fs::write(
        ground_root.join("test/arithmetic.test.ts"),
        r#"import { describe, expect, it } from "vitest";
describe("arith", () => {
  it("adds", () => {
    expect(1 + 2).toBe(3);
  });
});
"#,
    )
    .expect("write ground");

    fs::write(
        derived_root.join("test/arithmetic.test.ts"),
        r#"import { describe, expect, it } from "vitest";
describe("arith", () => {
  it("adds", () => {
    expect(1 + 2).toBe(3);
  });
  it("extra check", () => {
    expect(2 + 2).toBe(4);
  });
});
"#,
    )
    .expect("write derived");

    let report_error = compare(&CompareInput {
        ground_root: ground_root.clone(),
        ground_plugin: PluginId::TsVitest,
        derived_root: derived_root.clone(),
        derived_plugin: PluginId::TsVitest,
        policy: ComparePolicy {
            derived_stricter: DerivedStricterMode::Error,
        },
    })
    .expect("compare error mode");
    assert_eq!(report_error.status, CompareStatus::Fail);

    let report_warning = compare(&CompareInput {
        ground_root,
        ground_plugin: PluginId::TsVitest,
        derived_root,
        derived_plugin: PluginId::TsVitest,
        policy: ComparePolicy {
            derived_stricter: DerivedStricterMode::Warning,
        },
    })
    .expect("compare warning mode");
    assert_eq!(report_warning.status, CompareStatus::PassWithWarnings);
}

#[test]
fn derived_stricter_predicate_respects_policy_mode() {
    let tmp = TempDir::new().expect("tempdir");
    let ground_root = tmp.path().join("ground");
    let derived_root = tmp.path().join("derived");
    fs::create_dir_all(ground_root.join("test")).expect("ground dir");
    fs::create_dir_all(derived_root.join("test")).expect("derived dir");

    fs::write(
        ground_root.join("test/strictness.test.ts"),
        r#"import { describe, expect, it, vi } from "vitest";
describe("strict", () => {
  it("predicate strictness", () => {
    const fnx = vi.fn();
    fnx(1);
    expect(fnx).toHaveBeenCalled();
  });
});
"#,
    )
    .expect("write ground");

    fs::write(
        derived_root.join("test/strictness.test.ts"),
        r#"import { describe, expect, it, vi } from "vitest";
describe("strict", () => {
  it("predicate strictness", () => {
    const fnx = vi.fn();
    fnx(1);
    expect(fnx).toHaveBeenCalledTimes(1);
  });
});
"#,
    )
    .expect("write derived");

    let report_error = compare(&CompareInput {
        ground_root: ground_root.clone(),
        ground_plugin: PluginId::TsVitest,
        derived_root: derived_root.clone(),
        derived_plugin: PluginId::TsVitest,
        policy: ComparePolicy {
            derived_stricter: DerivedStricterMode::Error,
        },
    })
    .expect("compare error mode");
    assert_eq!(report_error.status, CompareStatus::Fail);
    assert!(report_error
        .diagnostics
        .iter()
        .any(|d| d.code == "TI1003"));

    let report_warning = compare(&CompareInput {
        ground_root,
        ground_plugin: PluginId::TsVitest,
        derived_root,
        derived_plugin: PluginId::TsVitest,
        policy: ComparePolicy {
            derived_stricter: DerivedStricterMode::Warning,
        },
    })
    .expect("compare warning mode");
    assert_eq!(report_warning.status, CompareStatus::PassWithWarnings);
    assert!(report_warning
        .diagnostics
        .iter()
        .any(|d| d.code == "TI1003"));
}
