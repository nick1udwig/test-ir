mod compare;
mod diagnostics;
mod harness;
mod ir;
mod plugins;

pub use compare::{
    CompareInput, ComparePolicy, CompareReport, CompareStatus, DerivedStricterMode, compare,
};
pub use diagnostics::{render_diagnostic, render_report};
pub use harness::{HarnessCase, HarnessManifest, HarnessRunResult, run_harness_manifest};
pub use ir::{NormalizedTestCase, Predicate, SetupAction, SourceSpan, SuiteIr};
pub use plugins::{PluginId, compile_suite, normalize_name};

/// Returns the crate version.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
