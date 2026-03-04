use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use anyhow::Result;

use crate::diagnostics::{Diagnostic, Severity};
use crate::ir::{NormalizedTestCase, PredicateAtom, SuiteIr};
use crate::plugins::{compile_suite, PluginId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivedStricterMode {
    Error,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComparePolicy {
    pub derived_stricter: DerivedStricterMode,
}

impl Default for ComparePolicy {
    fn default() -> Self {
        Self {
            derived_stricter: DerivedStricterMode::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareInput {
    pub ground_root: PathBuf,
    pub ground_plugin: PluginId,
    pub derived_root: PathBuf,
    pub derived_plugin: PluginId,
    pub policy: ComparePolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareStatus {
    Pass,
    PassWithWarnings,
    Fail,
}

impl CompareStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::PassWithWarnings => "PASS_WITH_WARNINGS",
            Self::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareReport {
    pub status: CompareStatus,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub ground_root: PathBuf,
    pub derived_root: PathBuf,
}

pub fn compare(input: &CompareInput) -> Result<CompareReport> {
    let ground = compile_suite(input.ground_plugin, &input.ground_root)?;
    let derived = compile_suite(input.derived_plugin, &input.derived_root)?;

    let mut diagnostics = Vec::new();
    diagnostics.extend(render_compile_errors("ground_truth", &ground));
    diagnostics.extend(render_compile_errors("derived", &derived));

    let ground_map = build_case_map(&ground, "ground_truth", &mut diagnostics);
    let derived_map = build_case_map(&derived, "derived", &mut diagnostics);

    let ground_keys: HashSet<&String> = ground_map.keys().collect();
    let derived_keys: HashSet<&String> = derived_map.keys().collect();

    for missing in ground_keys.difference(&derived_keys) {
        let g = ground_map.get(*missing).expect("exists");
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "TI3001".to_string(),
            message: format!("test missing in derived: {}", missing),
            ground_span: Some(g.source_span.clone()),
            derived_span: None,
            notes: vec!["ground_truth has a test with no derived counterpart".to_string()],
            help: Some("add equivalent derived test or rename to normalized match".to_string()),
        });
    }

    for extra in derived_keys.difference(&ground_keys) {
        let d = derived_map.get(*extra).expect("exists");
        diagnostics.push(Diagnostic {
            severity: derived_extra_severity(input.policy),
            code: "TI3002".to_string(),
            message: format!("extra test in derived: {}", extra),
            ground_span: None,
            derived_span: Some(d.source_span.clone()),
            notes: vec!["derived has a test with no ground_truth counterpart".to_string()],
            help: Some("remove extra derived test or add matching ground_truth coverage".to_string()),
        });
    }

    let mut keys: Vec<&String> = ground_keys.intersection(&derived_keys).copied().collect();
    keys.sort();
    for key in keys {
        let g = ground_map.get(key).expect("exists");
        let d = derived_map.get(key).expect("exists");
        compare_setup(g, d, input.policy, &mut diagnostics);
        compare_predicates(g, d, input.policy, &mut diagnostics);
    }

    let error_count = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warning_count = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();
    let status = if error_count > 0 {
        CompareStatus::Fail
    } else if warning_count > 0 {
        CompareStatus::PassWithWarnings
    } else {
        CompareStatus::Pass
    };

    Ok(CompareReport {
        status,
        error_count,
        warning_count,
        diagnostics,
        ground_root: input.ground_root.clone(),
        derived_root: input.derived_root.clone(),
    })
}

fn render_compile_errors(side: &str, suite: &SuiteIr) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for err in &suite.compile_errors {
        out.push(Diagnostic {
            severity: Severity::Error,
            code: err.code.clone(),
            message: format!("{} compile error: {}", side, err.message),
            ground_span: if side == "ground_truth" {
                err.span.clone()
            } else {
                None
            },
            derived_span: if side == "derived" {
                err.span.clone()
            } else {
                None
            },
            notes: vec![],
            help: Some("resolve unsupported parsing construct".to_string()),
        });
    }
    out
}

fn build_case_map<'a>(
    suite: &'a SuiteIr,
    side: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> BTreeMap<String, &'a NormalizedTestCase> {
    let mut map = BTreeMap::new();
    for test in &suite.tests {
        if let Some(existing) = map.insert(test.key.clone(), test) {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "TI0002".to_string(),
                message: format!("normalized key collision in {}: {}", side, test.key),
                ground_span: if side == "ground_truth" {
                    Some(existing.source_span.clone())
                } else {
                    None
                },
                derived_span: if side == "derived" {
                    Some(existing.source_span.clone())
                } else {
                    None
                },
                notes: vec!["ambiguous normalized test name mapping".to_string()],
                help: Some("rename tests to avoid normalization collisions".to_string()),
            });
        }
    }
    map
}

fn compare_setup(
    ground: &NormalizedTestCase,
    derived: &NormalizedTestCase,
    policy: ComparePolicy,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let min_len = ground.setup_actions.len().min(derived.setup_actions.len());
    for idx in 0..min_len {
        let g = &ground.setup_actions[idx];
        let d = &derived.setup_actions[idx];
        if g.atom != d.atom {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "TI2001".to_string(),
                message: format!(
                    "setup action mismatch in {} at position {}",
                    ground.key,
                    idx + 1
                ),
                ground_span: Some(g.span.clone()),
                derived_span: Some(d.span.clone()),
                notes: vec![
                    format!("ground: {:?}", g.atom),
                    format!("derived: {:?}", d.atom),
                ],
                help: Some("align derived setup action sequence to ground_truth".to_string()),
            });
        }
    }

    if ground.setup_actions.len() > derived.setup_actions.len() {
        for g in &ground.setup_actions[min_len..] {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "TI2002".to_string(),
                message: format!("setup action missing in derived for {}", ground.key),
                ground_span: Some(g.span.clone()),
                derived_span: None,
                notes: vec![format!("missing action: {:?}", g.atom)],
                help: Some("add corresponding derived setup action".to_string()),
            });
        }
    }
    if derived.setup_actions.len() > ground.setup_actions.len() {
        for d in &derived.setup_actions[min_len..] {
            diagnostics.push(Diagnostic {
                severity: derived_extra_severity(policy),
                code: "TI2003".to_string(),
                message: format!("extra setup action in derived for {}", ground.key),
                ground_span: None,
                derived_span: Some(d.span.clone()),
                notes: vec![format!("extra action: {:?}", d.atom)],
                help: Some("remove or justify extra derived setup action".to_string()),
            });
        }
    }
}

fn compare_predicates(
    ground: &NormalizedTestCase,
    derived: &NormalizedTestCase,
    policy: ComparePolicy,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut ground_counts: HashMap<PredicateAtom, Vec<_>> = HashMap::new();
    for p in &ground.predicates {
        ground_counts.entry(p.atom.clone()).or_default().push(p);
    }
    let mut derived_counts: HashMap<PredicateAtom, Vec<_>> = HashMap::new();
    for p in &derived.predicates {
        derived_counts.entry(p.atom.clone()).or_default().push(p);
    }

    for (atom, g_list) in &ground_counts {
        let d_count = derived_counts.get(atom).map_or(0, |v| v.len());
        if g_list.len() > d_count {
            for p in g_list.iter().skip(d_count) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    code: "TI1001".to_string(),
                    message: format!("predicate missing in derived for {}", ground.key),
                    ground_span: Some(p.span.clone()),
                    derived_span: None,
                    notes: vec![format!("missing predicate: {:?}", atom)],
                    help: Some("add equivalent derived predicate".to_string()),
                });
            }
        }
    }

    for (atom, d_list) in &derived_counts {
        let g_count = ground_counts.get(atom).map_or(0, |v| v.len());
        if d_list.len() > g_count {
            for p in d_list.iter().skip(g_count) {
                diagnostics.push(Diagnostic {
                    severity: derived_extra_severity(policy),
                    code: "TI1002".to_string(),
                    message: format!("extra predicate in derived for {}", ground.key),
                    ground_span: None,
                    derived_span: Some(p.span.clone()),
                    notes: vec![format!("extra predicate: {:?}", atom)],
                    help: Some("remove extra derived predicate or relax strictness policy".to_string()),
                });
            }
        }
    }
}

fn derived_extra_severity(policy: ComparePolicy) -> Severity {
    match policy.derived_stricter {
        DerivedStricterMode::Error => Severity::Error,
        DerivedStricterMode::Warning => Severity::Warning,
    }
}
