mod compare;
mod diagnostics;
mod harness;
mod ir;
mod plugins;

pub use compare::{
    compare, CompareInput, ComparePolicy, CompareReport, CompareStatus, DerivedStricterMode,
};
pub use diagnostics::{render_diagnostic, render_report};
pub use harness::{run_harness_manifest, HarnessCase, HarnessManifest, HarnessRunResult};
pub use ir::{NormalizedTestCase, Predicate, SetupAction, SourceSpan, SuiteIr};
pub use plugins::{compile_suite, normalize_name, PluginId};

/// Returns the crate version.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
