use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use anyhow::Result;
use regex::Regex;
use serde_json::Value as JsonValue;

use crate::diagnostics::{Diagnostic, Severity};
use crate::ir::{NormalizedTestCase, PredicateAtom, SuiteIr};
use crate::plugins::{PluginId, canonicalize_key_for_match, compile_suite};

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

    let ground_keys: HashSet<String> = ground_map.keys().cloned().collect();
    let derived_keys: HashSet<String> = derived_map.keys().cloned().collect();

    let mut paired: Vec<(&NormalizedTestCase, &NormalizedTestCase)> = Vec::new();
    let mut exact_keys: Vec<String> = ground_keys.intersection(&derived_keys).cloned().collect();
    exact_keys.sort();
    for key in &exact_keys {
        let g = ground_map.get(key).expect("exists");
        let d = derived_map.get(key).expect("exists");
        paired.push((g, d));
    }

    let mut ground_unmatched: Vec<&NormalizedTestCase> = ground_keys
        .difference(&derived_keys)
        .filter_map(|k| ground_map.get(k))
        .copied()
        .collect();
    let mut derived_unmatched: Vec<&NormalizedTestCase> = derived_keys
        .difference(&ground_keys)
        .filter_map(|k| derived_map.get(k))
        .copied()
        .collect();

    let fuzzy_pairs = fuzzy_pair_unmatched(&ground_unmatched, &derived_unmatched);
    if !fuzzy_pairs.is_empty() {
        let matched_ground: HashSet<String> =
            fuzzy_pairs.iter().map(|(g, _)| g.key.clone()).collect();
        let matched_derived: HashSet<String> =
            fuzzy_pairs.iter().map(|(_, d)| d.key.clone()).collect();
        ground_unmatched.retain(|g| !matched_ground.contains(&g.key));
        derived_unmatched.retain(|d| !matched_derived.contains(&d.key));
        paired.extend(fuzzy_pairs);
    }

    for g in &ground_unmatched {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "TI3001".to_string(),
            message: format!("test missing in derived: {}", g.key),
            ground_span: Some(g.source_span.clone()),
            derived_span: None,
            notes: vec!["ground_truth has a test with no derived counterpart".to_string()],
            help: Some("add equivalent derived test or rename to normalized match".to_string()),
        });
    }

    for d in &derived_unmatched {
        diagnostics.push(Diagnostic {
            severity: derived_extra_severity(input.policy),
            code: "TI3002".to_string(),
            message: format!("extra test in derived: {}", d.key),
            ground_span: None,
            derived_span: Some(d.source_span.clone()),
            notes: vec!["derived has a test with no ground_truth counterpart".to_string()],
            help: Some(
                "remove extra derived test or add matching ground_truth coverage".to_string(),
            ),
        });
    }

    for (g, d) in paired {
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
        let canonical_key = canonicalize_key_for_match(&test.key);
        if let Some(existing) = map.insert(canonical_key.clone(), test) {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "TI0002".to_string(),
                message: format!(
                    "normalized key collision in {}: {} (canonical: {})",
                    side, test.key, canonical_key
                ),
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
    let ground_canonical: Vec<(crate::ir::SetupActionAtom, &crate::ir::SetupAction)> = ground
        .setup_actions
        .iter()
        .map(|a| (canonicalize_setup_action_atom(a.atom.clone()), a))
        .collect();
    let derived_canonical: Vec<(crate::ir::SetupActionAtom, &crate::ir::SetupAction)> = derived
        .setup_actions
        .iter()
        .map(|a| (canonicalize_setup_action_atom(a.atom.clone()), a))
        .collect();

    let mut ground_used = vec![false; ground_canonical.len()];
    let mut derived_used = vec![false; derived_canonical.len()];

    for (g_idx, (g_atom, _g_setup)) in ground_canonical.iter().enumerate() {
        if let Some((d_idx, _)) = derived_canonical
            .iter()
            .enumerate()
            .find(|(idx, (d_atom, _))| !derived_used[*idx] && d_atom == g_atom)
        {
            ground_used[g_idx] = true;
            derived_used[d_idx] = true;
        }
    }

    for (g_idx, (_g_atom, g_setup)) in ground_canonical.iter().enumerate() {
        if ground_used[g_idx] {
            continue;
        }
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "TI2002".to_string(),
            message: format!("setup action missing in derived for {}", ground.key),
            ground_span: Some(g_setup.span.clone()),
            derived_span: None,
            notes: vec![format!("missing action: {:?}", g_setup.atom)],
            help: Some("add corresponding derived setup action".to_string()),
        });
    }
    for (d_idx, (_d_atom, d_setup)) in derived_canonical.iter().enumerate() {
        if derived_used[d_idx] {
            continue;
        }
        if is_ignorable_counter_setup(&d_setup.atom) {
            continue;
        }
        diagnostics.push(Diagnostic {
            severity: derived_extra_severity(policy),
            code: "TI2003".to_string(),
            message: format!("extra setup action in derived for {}", ground.key),
            ground_span: None,
            derived_span: Some(d_setup.span.clone()),
            notes: vec![format!("extra action: {:?}", d_setup.atom)],
            help: Some("remove or justify extra derived setup action".to_string()),
        });
    }
}

fn canonicalize_setup_action_atom(
    mut atom: crate::ir::SetupActionAtom,
) -> crate::ir::SetupActionAtom {
    atom.target = normalize_predicate_expr(&atom.target);
    if atom.target.ends_with("ref") {
        atom.target = atom.target.trim_end_matches("ref").to_string();
    }
    atom.target = match atom.target.as_str() {
        "callcount" => "callcount".to_string(),
        "expandcalls.len()" => "callcount".to_string(),
        "callgatewaymockcalls.len()" => "callcount".to_string(),
        "normalcalls" => "normalcallcount".to_string(),
        "aggressivecalls" => "aggressivecallcount".to_string(),
        "summarizecalls" => "summarizecallcount".to_string(),
        "summarizecount" => "summarizecallcount".to_string(),
        "gatewaycalls" => "callgatewaycount".to_string(),
        "callgatewaycalls" => "callgatewaycount".to_string(),
        "calls" => "callcount".to_string(),
        "count" => "callcount".to_string(),
        "counter" => "callcount".to_string(),
        "callnum" => "callcount".to_string(),
        "value" => "callcount".to_string(),
        _ => atom.target,
    };
    if matches!(
        atom.target.as_str(),
        "summarizecallcount" | "normalcallcount" | "aggressivecallcount" | "callgatewaycount"
    ) {
        atom.target = "callcount".to_string();
    }
    atom.value = normalize_predicate_expr(&atom.value);
    if let Some(caps) = Regex::new(r"^([0-9]+)[a-z][a-z0-9]*$")
        .expect("regex")
        .captures(&atom.value)
        && let Some(digits) = caps.get(1)
    {
        atom.value = digits.as_str().to_string();
    }
    atom
}

fn is_ignorable_counter_setup(atom: &crate::ir::SetupActionAtom) -> bool {
    let canonical = canonicalize_setup_action_atom(atom.clone());
    if canonical.kind == "set" && canonical.target == "candidatesummarycount" {
        return true;
    }
    if canonical.target != "callcount" {
        return false;
    }
    (canonical.kind == "set" && canonical.value == "0")
        || (canonical.kind == "inc" && canonical.value == "1")
}

fn compare_predicates(
    ground: &NormalizedTestCase,
    derived: &NormalizedTestCase,
    policy: ComparePolicy,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let ground_canonical = dedupe_canonical_predicates(
        ground
            .predicates
            .iter()
            .map(|p| (canonicalize_predicate_atom(p.atom.clone()), p))
            .collect(),
    );
    let derived_canonical = dedupe_canonical_predicates(
        derived
            .predicates
            .iter()
            .map(|p| (canonicalize_predicate_atom(p.atom.clone()), p))
            .collect(),
    );

    let mut ground_used = vec![false; ground_canonical.len()];
    let mut derived_used = vec![false; derived_canonical.len()];
    let mut derived_accounted_strict = vec![false; derived_canonical.len()];
    for (idx, (atom, _)) in ground_canonical.iter().enumerate() {
        if is_ignorable_presence_scaffold(atom) {
            ground_used[idx] = true;
            continue;
        }
        if is_redundant_ground_presence_predicate(idx, atom, &ground_canonical) {
            ground_used[idx] = true;
        }
    }
    for (idx, (atom, _)) in derived_canonical.iter().enumerate() {
        if is_ignorable_presence_scaffold(atom) {
            derived_used[idx] = true;
        }
    }

    for (g_idx, (g_atom, _g_pred)) in ground_canonical.iter().enumerate() {
        if let Some((d_idx, _)) = derived_canonical
            .iter()
            .enumerate()
            .find(|(idx, (d_atom, _))| {
                !derived_used[*idx] && predicate_atoms_equivalent_with_call_arg_flex(g_atom, d_atom)
            })
        {
            ground_used[g_idx] = true;
            derived_used[d_idx] = true;
        }
    }

    for (g_idx, (g_atom, _g_pred)) in ground_canonical.iter().enumerate() {
        if ground_used[g_idx] {
            continue;
        }
        let Some(expanded) = expand_object_containing_predicate(g_atom) else {
            continue;
        };
        if expanded.is_empty() {
            continue;
        }
        let mut picked = Vec::with_capacity(expanded.len());
        let mut all_found = true;
        for field_atom in &expanded {
            if let Some((d_idx, _)) =
                derived_canonical
                    .iter()
                    .enumerate()
                    .find(|(idx, (d_atom, _))| {
                        !derived_used[*idx]
                            && predicate_atoms_equivalent_with_call_arg_flex(field_atom, d_atom)
                    })
            {
                picked.push(d_idx);
            } else {
                all_found = false;
                break;
            }
        }
        if all_found {
            ground_used[g_idx] = true;
            for d_idx in picked {
                derived_used[d_idx] = true;
            }
        }
    }

    for (g_idx, (g_atom, _g_pred)) in ground_canonical.iter().enumerate() {
        if ground_used[g_idx] {
            continue;
        }
        let Some(expanded) = expand_array_eq_predicate(g_atom) else {
            continue;
        };
        let mut picked = Vec::with_capacity(expanded.len());
        let mut all_found = true;
        for field_atom in &expanded {
            if let Some((d_idx, _)) =
                derived_canonical
                    .iter()
                    .enumerate()
                    .find(|(idx, (d_atom, _))| {
                        !derived_used[*idx]
                            && predicate_atoms_equivalent_with_call_arg_flex(field_atom, d_atom)
                    })
            {
                picked.push(d_idx);
            } else {
                all_found = false;
                break;
            }
        }
        if all_found {
            ground_used[g_idx] = true;
            for d_idx in picked {
                derived_used[d_idx] = true;
            }
        }
    }

    for (g_idx, (g_atom, _g_pred)) in ground_canonical.iter().enumerate() {
        if ground_used[g_idx] {
            continue;
        }
        let Some(expanded) = expand_object_literal_eq_predicate(g_atom) else {
            continue;
        };
        if expanded.is_empty() {
            continue;
        }
        let mut picked = Vec::with_capacity(expanded.len());
        let mut all_found = true;
        for field_atom in &expanded {
            if let Some((d_idx, _)) =
                derived_canonical
                    .iter()
                    .enumerate()
                    .find(|(idx, (d_atom, _))| {
                        !derived_used[*idx]
                            && predicate_atoms_equivalent_with_call_arg_flex(field_atom, d_atom)
                    })
            {
                picked.push(d_idx);
            } else {
                all_found = false;
                break;
            }
        }
        if all_found {
            ground_used[g_idx] = true;
            for d_idx in picked {
                derived_used[d_idx] = true;
            }
        }
    }

    for (g_idx, (g_atom, g_pred)) in ground_canonical.iter().enumerate() {
        if ground_used[g_idx] {
            continue;
        }

        if let Some((d_idx, (d_atom, d_pred))) = derived_canonical
            .iter()
            .enumerate()
            .find(|(idx, (d_atom, _))| !derived_used[*idx] && is_stricter_predicate(g_atom, d_atom))
        {
            ground_used[g_idx] = true;
            if g_atom.kind == "is_present" {
                derived_accounted_strict[d_idx] = true;
            } else {
                derived_used[d_idx] = true;
            }
            diagnostics.push(Diagnostic {
                severity: derived_extra_severity(policy),
                code: "TI1003".to_string(),
                message: format!("derived predicate is stricter than ground_truth for {}", ground.key),
                ground_span: Some(g_pred.span.clone()),
                derived_span: Some(d_pred.span.clone()),
                notes: vec![
                    format!("ground predicate: {:?}", g_atom),
                    format!("derived stricter predicate: {:?}", d_atom),
                ],
                help: Some(
                    "relax derived predicate to exact ground_truth behavior, or run with --derived-stricter warning".to_string(),
                ),
            });
            continue;
        }

        if let Some((d_idx, (d_atom, d_pred))) =
            derived_canonical
                .iter()
                .enumerate()
                .find(|(idx, (d_atom, _))| {
                    !derived_used[*idx] && predicates_same_shape_value_diff(g_atom, d_atom)
                })
        {
            ground_used[g_idx] = true;
            derived_used[d_idx] = true;
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "TI1004".to_string(),
                message: format!("predicate value mismatch for {}", ground.key),
                ground_span: Some(g_pred.span.clone()),
                derived_span: Some(d_pred.span.clone()),
                notes: vec![
                    format!("ground predicate: {:?}", g_atom),
                    format!("derived predicate: {:?}", d_atom),
                ],
                help: Some(
                    "align derived predicate value with ground_truth expectation".to_string(),
                ),
            });
            continue;
        }

        if let Some((d_idx, (d_atom, d_pred))) =
            derived_canonical
                .iter()
                .enumerate()
                .find(|(idx, (d_atom, _))| {
                    !derived_used[*idx] && predicates_conflicting_presence_semantics(g_atom, d_atom)
                })
        {
            ground_used[g_idx] = true;
            derived_used[d_idx] = true;
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: "TI1005".to_string(),
                message: format!("predicate kind mismatch for {}", ground.key),
                ground_span: Some(g_pred.span.clone()),
                derived_span: Some(d_pred.span.clone()),
                notes: vec![
                    format!("ground predicate: {:?}", g_atom),
                    format!("derived predicate: {:?}", d_atom),
                ],
                help: Some(
                    "align derived predicate kind with ground_truth expectation".to_string(),
                ),
            });
            continue;
        }

        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "TI1001".to_string(),
            message: format!("predicate missing in derived for {}", ground.key),
            ground_span: Some(g_pred.span.clone()),
            derived_span: None,
            notes: vec![format!("missing predicate: {:?}", g_atom)],
            help: Some("add equivalent derived predicate".to_string()),
        });
    }

    for (d_idx, (d_atom, d_pred)) in derived_canonical.iter().enumerate() {
        if derived_used[d_idx] || derived_accounted_strict[d_idx] {
            continue;
        }
        if is_tautological_predicate(d_atom) {
            continue;
        }
        if is_redundant_presence_predicate(d_atom, &ground_canonical) {
            continue;
        }
        if is_redundant_derived_presence_predicate(d_idx, d_atom, &derived_canonical) {
            continue;
        }
        if is_redundant_derived_object_field_predicate(d_idx, d_atom, &derived_canonical) {
            continue;
        }
        if is_redundant_contains_with_regex(d_idx, d_atom, &derived_canonical) {
            continue;
        }
        diagnostics.push(Diagnostic {
            severity: derived_extra_severity(policy),
            code: "TI1002".to_string(),
            message: format!("extra predicate in derived for {}", ground.key),
            ground_span: None,
            derived_span: Some(d_pred.span.clone()),
            notes: vec![format!("extra predicate: {:?}", d_atom)],
            help: Some("remove extra derived predicate or relax strictness policy".to_string()),
        });
    }
}

fn dedupe_canonical_predicates<'a>(
    predicates: Vec<(PredicateAtom, &'a crate::ir::Predicate)>,
) -> Vec<(PredicateAtom, &'a crate::ir::Predicate)> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(predicates.len());
    for (atom, predicate) in predicates {
        if seen.insert(atom.clone()) {
            out.push((atom, predicate));
        }
    }
    out
}

fn is_tautological_predicate(atom: &PredicateAtom) -> bool {
    atom.kind == "eq" && atom.lhs == atom.rhs
}

fn is_redundant_presence_predicate(
    derived: &PredicateAtom,
    ground: &[(PredicateAtom, &crate::ir::Predicate)],
) -> bool {
    if derived.kind != "is_present" {
        return false;
    }
    ground.iter().any(|(g_atom, _)| {
        g_atom.kind != "is_absent"
            && (g_atom.lhs == derived.lhs
                || g_atom.lhs.starts_with(&format!("{}.", derived.lhs))
                || g_atom.lhs.starts_with(&format!("{}[", derived.lhs)))
    })
}

fn is_redundant_ground_presence_predicate(
    idx: usize,
    ground_atom: &PredicateAtom,
    ground: &[(PredicateAtom, &crate::ir::Predicate)],
) -> bool {
    if ground_atom.kind != "is_present" {
        return false;
    }
    ground.iter().enumerate().any(|(other_idx, (other, _))| {
        if other_idx == idx || other.kind == "is_present" || other.kind == "is_absent" {
            return false;
        }
        other.lhs == ground_atom.lhs
            || other.lhs.starts_with(&format!("{}.", ground_atom.lhs))
            || other.lhs.starts_with(&format!("{}[", ground_atom.lhs))
    })
}

fn is_redundant_derived_presence_predicate(
    idx: usize,
    derived_atom: &PredicateAtom,
    derived: &[(PredicateAtom, &crate::ir::Predicate)],
) -> bool {
    if derived_atom.kind != "is_present" {
        return false;
    }
    derived.iter().enumerate().any(|(other_idx, (other, _))| {
        if other_idx == idx || other.kind == "is_present" || other.kind == "is_absent" {
            return false;
        }
        other.lhs == derived_atom.lhs
            || other.lhs.starts_with(&format!("{}.", derived_atom.lhs))
            || other.lhs.starts_with(&format!("{}[", derived_atom.lhs))
    })
}

fn is_ignorable_presence_scaffold(atom: &PredicateAtom) -> bool {
    atom.kind == "is_present" && (atom.lhs == "conversation" || atom.lhs == "rawmessage")
}

fn predicates_same_shape_value_diff(ground: &PredicateAtom, derived: &PredicateAtom) -> bool {
    if ground.kind != derived.kind {
        return false;
    }
    if ground.rhs == derived.rhs {
        return false;
    }
    let lhs_probe_ground = PredicateAtom {
        kind: ground.kind.clone(),
        lhs: ground.lhs.clone(),
        rhs: String::new(),
    };
    let lhs_probe_derived = PredicateAtom {
        kind: derived.kind.clone(),
        lhs: derived.lhs.clone(),
        rhs: String::new(),
    };
    predicate_atoms_equivalent_with_call_arg_flex(&lhs_probe_ground, &lhs_probe_derived)
}

fn predicates_conflicting_presence_semantics(
    ground: &PredicateAtom,
    derived: &PredicateAtom,
) -> bool {
    if !lhs_equivalent_for_predicate_pair(ground, derived) {
        return false;
    }
    (ground.kind == "is_absent" && derived.kind != "is_absent")
        || (ground.kind == "is_present" && derived.kind == "is_absent")
}

fn lhs_equivalent_for_predicate_pair(ground: &PredicateAtom, derived: &PredicateAtom) -> bool {
    let lhs_probe_ground = PredicateAtom {
        kind: "eq".to_string(),
        lhs: ground.lhs.clone(),
        rhs: String::new(),
    };
    let lhs_probe_derived = PredicateAtom {
        kind: "eq".to_string(),
        lhs: derived.lhs.clone(),
        rhs: String::new(),
    };
    predicate_atoms_equivalent_with_call_arg_flex(&lhs_probe_ground, &lhs_probe_derived)
}

fn is_redundant_derived_object_field_predicate(
    idx: usize,
    atom: &PredicateAtom,
    derived: &[(PredicateAtom, &crate::ir::Predicate)],
) -> bool {
    if !atom.lhs.contains('.') {
        return false;
    }
    let mut cursor = atom.lhs.as_str();
    while let Some((parent, _)) = cursor.rsplit_once('.') {
        let has_root_exact_object_eq = derived.iter().enumerate().any(|(other_idx, (other, _))| {
            other_idx != idx
                && other.kind == "eq"
                && other.lhs == parent
                && rhs_looks_like_object_literal(&other.rhs)
        });
        if has_root_exact_object_eq {
            return true;
        }
        cursor = parent;
    }
    false
}

fn rhs_looks_like_object_literal(rhs: &str) -> bool {
    let trimmed = rhs.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return true;
    }
    let re_named = Regex::new(r"^[a-z0-9_]+\{.*\}$").expect("regex");
    re_named.is_match(trimmed)
}

fn is_redundant_contains_with_regex(
    idx: usize,
    atom: &PredicateAtom,
    derived: &[(PredicateAtom, &crate::ir::Predicate)],
) -> bool {
    if atom.kind != "contains" {
        return false;
    }
    derived.iter().enumerate().any(|(other_idx, (other, _))| {
        other_idx != idx && other.lhs == atom.lhs && other.kind == "matches_regex"
    })
}

fn is_stricter_predicate(ground: &PredicateAtom, derived: &PredicateAtom) -> bool {
    if ground.kind == "is_present" {
        if !is_presence_refinement_lhs(&ground.lhs, &derived.lhs) {
            return false;
        }
        return match derived.kind.as_str() {
            "is_present" => true,
            "eq" => !derived.rhs.is_empty() && !is_absent_literal(&derived.rhs),
            "neq" => !is_absent_literal(&derived.rhs),
            "contains" | "not_contains" | "matches_regex" | "not_matches" => true,
            "gt" | "gte" | "lt" | "lte" => true,
            _ => false,
        };
    }

    if ground.lhs != derived.lhs {
        return false;
    }

    let g_num = ground.rhs.parse::<i64>().ok();
    let d_num = derived.rhs.parse::<i64>().ok();
    match (ground.kind.as_str(), derived.kind.as_str(), g_num, d_num) {
        ("gte", "eq", Some(g), Some(d)) => g == d,
        ("lte", "eq", Some(g), Some(d)) => g == d,
        ("gt", "eq", Some(g), Some(d)) => d > g,
        ("lt", "eq", Some(g), Some(d)) => d < g,
        _ => false,
    }
}

fn is_presence_refinement_lhs(ground_lhs: &str, derived_lhs: &str) -> bool {
    if ground_lhs == derived_lhs {
        return true;
    }
    derived_lhs.starts_with(&format!("{ground_lhs}."))
        || derived_lhs.starts_with(&format!("{ground_lhs}["))
}

fn derived_extra_severity(policy: ComparePolicy) -> Severity {
    match policy.derived_stricter {
        DerivedStricterMode::Error => Severity::Error,
        DerivedStricterMode::Warning => Severity::Warning,
    }
}

fn canonicalize_predicate_atom(mut atom: PredicateAtom) -> PredicateAtom {
    atom.lhs = normalize_predicate_expr(&atom.lhs);
    atom.rhs = normalize_predicate_expr(&atom.rhs);

    if let Some(normalized_literal) = normalize_quoted_string_literal(&atom.rhs) {
        atom.rhs = normalized_literal;
    }
    if let Some(unwrapped_matcher) = unwrap_quoted_matcher_literal(&atom.rhs) {
        atom.rhs = unwrapped_matcher;
    }
    if (atom.kind == "contains" || atom.kind == "not_contains")
        && let Some(word) = parse_simple_regex_word_literal(&atom.rhs)
    {
        atom.rhs = format!("\"{word}\"");
    }
    if (atom.kind == "contains" || atom.kind == "not_contains") && is_regex_literal(&atom.rhs) {
        atom.kind = if atom.kind == "contains" {
            "matches_regex".to_string()
        } else {
            "not_matches".to_string()
        };
        atom.rhs = normalize_regex_literal(&atom.rhs);
    }
    if atom.kind == "matches_regex" || atom.kind == "not_matches" {
        atom.rhs = normalize_regex_literal(&atom.rhs);
    }

    if atom.lhs.starts_with("sanitizefts5query(") {
        atom.lhs = normalize_sanitize_query_lhs(&atom.lhs);
        atom.rhs = normalize_sanitize_query_rhs(&atom.rhs);
        atom.rhs = skeletonize_word_tokens(&atom.rhs);
    }

    if atom.lhs == "summarizecalls" {
        atom.lhs = "summarizecalls.len()".to_string();
    }

    if is_parents_leaf_link_expr(&atom.lhs) {
        atom.lhs = "parentsleafsummarylink".to_string();
    }

    if let Some(depth) = parse_condensed_depth_some_call(&atom.lhs) {
        atom.lhs = format!("depth{}exists", depth);
    }

    if let Some(kind) = parse_condensed_filter_count_expr(&atom.lhs) {
        atom.lhs = format!("{}count", kind);
    }
    if atom.lhs == "condensedsummaries.len()" {
        atom.lhs = "condensedcount".to_string();
    }

    if atom.kind == "neq" && atom.rhs == "0" && atom.lhs.ends_with(".len()") {
        atom.kind = "gte".to_string();
        atom.rhs = "1".to_string();
    }
    if atom.kind == "gt" && atom.rhs == "0" && atom.lhs.ends_with(".len()") {
        atom.kind = "gte".to_string();
        atom.rhs = "1".to_string();
    }
    if atom.kind == "neq" && atom.rhs == "0" && atom.lhs.ends_with("count") {
        atom.kind = "gte".to_string();
        atom.rhs = "1".to_string();
    }
    if atom.kind == "gt" && atom.rhs == "0" && atom.lhs.ends_with("count") {
        atom.kind = "gte".to_string();
        atom.rhs = "1".to_string();
    }
    if atom.kind == "eq"
        && atom.rhs == "0"
        && atom.lhs.ends_with(".len()")
        && !atom.lhs.contains("calls")
    {
        atom.kind = "is_absent".to_string();
        atom.lhs = atom.lhs.trim_end_matches(".len()").to_string();
        atom.rhs.clear();
    }
    if atom.kind == "gte"
        && atom.rhs == "1"
        && atom.lhs.ends_with(".len()")
        && !atom.lhs.contains("calls")
    {
        atom.kind = "is_present".to_string();
        atom.lhs = atom.lhs.trim_end_matches(".len()").to_string();
        atom.rhs.clear();
    }
    if atom.kind == "eq" && atom.rhs == "0" && atom.lhs.ends_with("count") {
        atom.kind = "is_absent".to_string();
        atom.rhs.clear();
    }
    if atom.kind == "gte" && atom.rhs == "1" && atom.lhs.ends_with("count") {
        atom.kind = "is_present".to_string();
        atom.rhs.clear();
    }

    if atom.lhs == "delegatedsessionkey" {
        if atom.kind == "is_present" {
            atom.kind = "neq".to_string();
            atom.rhs = "\"\"".to_string();
        } else if atom.kind == "is_absent" {
            atom.kind = "eq".to_string();
            atom.rhs = "\"\"".to_string();
        }
    }

    if let Some((container, needle)) = parse_some_name_eq_call(&atom.lhs) {
        let rhs = atom.rhs.as_str();
        if atom.kind == "eq" && rhs == "true" {
            atom.kind = "contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        } else if atom.kind == "eq" && rhs == "false" {
            atom.kind = "not_contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        } else if atom.kind == "neq" && rhs == "true" {
            atom.kind = "not_contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        } else if atom.kind == "neq" && rhs == "false" {
            atom.kind = "contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        }
    }

    if let Some((container, needle)) = parse_contains_call(&atom.lhs) {
        let rhs = atom.rhs.as_str();
        if atom.kind == "eq" && rhs == "true" {
            atom.kind = "contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        } else if atom.kind == "eq" && rhs == "false" {
            atom.kind = "not_contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        } else if atom.kind == "neq" && rhs == "true" {
            atom.kind = "not_contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        } else if atom.kind == "neq" && rhs == "false" {
            atom.kind = "contains".to_string();
            atom.lhs = container;
            atom.rhs = needle;
        }
    }

    if atom.lhs.ends_with(".tolowercase()") {
        atom.lhs = atom.lhs.trim_end_matches(".tolowercase()").to_string();
    }
    if atom.lhs == "err" {
        atom.lhs = "error".to_string();
    }
    if atom.lhs == "last" {
        atom.lhs = "lastagentmessage".to_string();
    }

    if atom.kind == "eq" && is_absent_literal(&atom.rhs) {
        atom.kind = "is_absent".to_string();
        atom.rhs.clear();
    } else if atom.kind == "neq" && is_absent_literal(&atom.rhs) {
        atom.kind = "is_present".to_string();
        atom.rhs.clear();
    } else if atom.kind == "eq"
        && (atom.rhs.starts_with("expectany(") || atom.rhs.starts_with("expect.any("))
    {
        atom.kind = "is_present".to_string();
        atom.rhs.clear();
    } else if atom.kind == "neq"
        && (atom.rhs.starts_with("expectany(") || atom.rhs.starts_with("expect.any("))
    {
        atom.kind = "is_absent".to_string();
        atom.rhs.clear();
    }

    if atom.kind == "eq" {
        if let Some(needle) = parse_expect_string_containing_rhs(&atom.rhs) {
            atom.kind = "contains".to_string();
            atom.rhs = needle;
        } else if let Some(needle) = parse_expect_string_matching_rhs(&atom.rhs) {
            atom.kind = "contains".to_string();
            atom.rhs = needle;
        }
    }

    if atom.lhs == "hassummary" {
        let make_present = (atom.kind == "eq" && atom.rhs == "true")
            || (atom.kind == "neq" && atom.rhs == "false");
        let make_absent = (atom.kind == "eq" && atom.rhs == "false")
            || (atom.kind == "neq" && atom.rhs == "true");
        if make_present {
            atom.kind = "is_present".to_string();
            atom.lhs = "condensedcount".to_string();
            atom.rhs.clear();
        } else if make_absent {
            atom.kind = "is_absent".to_string();
            atom.lhs = "condensedcount".to_string();
            atom.rhs.clear();
        }
    }

    if let Some((inner, ty)) = parse_is_type_call(&atom.lhs) {
        let rhs = atom.rhs.as_str();
        if atom.kind == "eq" && rhs == "true" {
            atom.kind = "eq".to_string();
            atom.lhs = format!("typeof{}", inner);
            atom.rhs = format!("\"{}\"", ty);
        } else if atom.kind == "eq" && rhs == "false" {
            atom.kind = "neq".to_string();
            atom.lhs = format!("typeof{}", inner);
            atom.rhs = format!("\"{}\"", ty);
        }
    }

    if let Some(inner) = parse_array_isarray_call(&atom.lhs) {
        let rhs = atom.rhs.as_str();
        if (atom.kind == "eq" && rhs == "true") || (atom.kind == "neq" && rhs == "false") {
            atom.kind = "is_present".to_string();
            atom.lhs = inner;
            atom.rhs.clear();
        } else if (atom.kind == "eq" && rhs == "false") || (atom.kind == "neq" && rhs == "true") {
            atom.kind = "is_absent".to_string();
            atom.lhs = inner;
            atom.rhs.clear();
        }
    }

    if atom.kind == "eq" && atom.lhs.starts_with("typeof") && is_type_literal(&atom.rhs) {
        atom.kind = "is_present".to_string();
        atom.lhs = atom.lhs.trim_start_matches("typeof").to_string();
        atom.rhs.clear();
    }

    if let Some((prefix_target, prefix_literal)) = parse_starts_with_call(&atom.lhs) {
        if atom.kind == "eq" && atom.rhs == "true" {
            atom.kind = "matches_regex".to_string();
            atom.lhs = prefix_target;
            atom.rhs = format!("/^{}/", prefix_literal);
        } else if atom.kind == "eq" && atom.rhs == "false" {
            atom.kind = "not_matches".to_string();
            atom.lhs = prefix_target;
            atom.rhs = format!("/^{}/", prefix_literal);
        } else if atom.kind == "neq" && atom.rhs == "true" {
            atom.kind = "not_matches".to_string();
            atom.lhs = prefix_target;
            atom.rhs = format!("/^{}/", prefix_literal);
        } else if atom.kind == "neq" && atom.rhs == "false" {
            atom.kind = "matches_regex".to_string();
            atom.lhs = prefix_target;
            atom.rhs = format!("/^{}/", prefix_literal);
        }
    }

    if let Some((target, prefix_literal)) = parse_option_issomeand_starts_with_call(&atom.lhs) {
        if atom.kind == "eq" && atom.rhs == "true" {
            atom.kind = "matches_regex".to_string();
            atom.lhs = target;
            atom.rhs = format!("/^{}/", prefix_literal);
        } else if atom.kind == "eq" && atom.rhs == "false" {
            atom.kind = "not_matches".to_string();
            atom.lhs = target;
            atom.rhs = format!("/^{}/", prefix_literal);
        } else if atom.kind == "neq" && atom.rhs == "true" {
            atom.kind = "not_matches".to_string();
            atom.lhs = target;
            atom.rhs = format!("/^{}/", prefix_literal);
        } else if atom.kind == "neq" && atom.rhs == "false" {
            atom.kind = "matches_regex".to_string();
            atom.lhs = target;
            atom.rhs = format!("/^{}/", prefix_literal);
        }
    }

    if let Some((target, suffix_literal)) = parse_ends_with_call(&atom.lhs) {
        if atom.kind == "eq" && atom.rhs == "true" {
            atom.kind = "matches_regex".to_string();
            atom.lhs = target;
            atom.rhs = format!("/{suffix_literal}$/");
        } else if atom.kind == "eq" && atom.rhs == "false" {
            atom.kind = "not_matches".to_string();
            atom.lhs = target;
            atom.rhs = format!("/{suffix_literal}$/");
        } else if atom.kind == "neq" && atom.rhs == "true" {
            atom.kind = "not_matches".to_string();
            atom.lhs = target;
            atom.rhs = format!("/{suffix_literal}$/");
        } else if atom.kind == "neq" && atom.rhs == "false" {
            atom.kind = "matches_regex".to_string();
            atom.lhs = target;
            atom.rhs = format!("/{suffix_literal}$/");
        }
    }

    if let Some((target, expected)) = parse_matches_enum_call(&atom.lhs) {
        let bool_expected_true = match (atom.kind.as_str(), atom.rhs.as_str()) {
            ("eq", "true") => Some(true),
            ("eq", "false") => Some(false),
            ("neq", "true") => Some(false),
            ("neq", "false") => Some(true),
            _ => None,
        };
        if let Some(expected_true) = bool_expected_true
            && let Some(literal) = map_enum_pattern_to_literal(&expected)
        {
            atom.kind = if expected_true { "eq" } else { "neq" }.to_string();
            atom.lhs = target;
            atom.rhs = format!("\"{}\"", literal);
        }
    }

    if (atom.kind == "eq" || atom.kind == "neq")
        && (atom.rhs == "true" || atom.rhs == "false")
        && let Some((lhs, op, rhs)) = parse_binary_comparison(&atom.lhs)
    {
        let bool_expected_true = match (atom.kind.as_str(), atom.rhs.as_str()) {
            ("eq", "true") => true,
            ("eq", "false") => false,
            ("neq", "true") => false,
            ("neq", "false") => true,
            _ => true,
        };
        let effective_op = if bool_expected_true {
            op
        } else {
            invert_comparison_op(op)
        };
        if let Some(kind) = comparison_kind_for_op(effective_op) {
            atom.kind = kind.to_string();
            atom.lhs = lhs;
            atom.rhs = rhs;
        }
    }

    if (atom.kind == "lt" || atom.kind == "lte")
        && is_small_float_threshold(&atom.rhs)
        && let Some((lhs, rhs)) = parse_abs_diff_expr(&atom.lhs)
    {
        atom.kind = "eq".to_string();
        atom.lhs = lhs;
        atom.rhs = rhs;
    }

    if atom.lhs == "delegatedsessionkey.len()" {
        if (atom.kind == "neq" && atom.rhs == "0")
            || (atom.kind == "gt" && atom.rhs == "0")
            || (atom.kind == "gte" && atom.rhs == "1")
        {
            atom.kind = "neq".to_string();
            atom.lhs = "delegatedsessionkey".to_string();
            atom.rhs = "\"\"".to_string();
        } else if (atom.kind == "eq" && atom.rhs == "0")
            || (atom.kind == "lt" && atom.rhs == "1")
            || (atom.kind == "lte" && atom.rhs == "0")
        {
            atom.kind = "eq".to_string();
            atom.lhs = "delegatedsessionkey".to_string();
            atom.rhs = "\"\"".to_string();
        }
    }
    atom
}

fn expand_object_containing_predicate(atom: &PredicateAtom) -> Option<Vec<PredicateAtom>> {
    if atom.kind != "eq" {
        return None;
    }
    let body = parse_expect_object_containing_body(&atom.rhs)?;
    let mut out = Vec::new();
    for part in split_top_level_csv_parts(&body) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (key, value) = split_top_level_colon_once(trimmed).unwrap_or((trimmed, trimmed));
        let key_norm = normalize_predicate_expr(key.trim());
        let value_norm = normalize_predicate_expr(value.trim());
        let lhs = format!("{}.{}", atom.lhs, key_norm);
        if value_norm.starts_with("expectany(") || value_norm.starts_with("expect.any(") {
            out.push(PredicateAtom {
                kind: "is_present".to_string(),
                lhs,
                rhs: String::new(),
            });
        } else {
            out.push(PredicateAtom {
                kind: "eq".to_string(),
                lhs,
                rhs: value_norm,
            });
        }
    }
    Some(out)
}

fn expand_array_eq_predicate(atom: &PredicateAtom) -> Option<Vec<PredicateAtom>> {
    if atom.kind != "eq" {
        return None;
    }
    let rhs = atom.rhs.trim();
    if !(rhs.starts_with('[') && rhs.ends_with(']')) {
        return None;
    }
    let inner = rhs[1..rhs.len() - 1].trim();
    let items = if inner.is_empty() {
        Vec::new()
    } else {
        split_top_level_csv_parts(inner)
    };
    let lhs = atom.lhs.clone();
    if lhs == "expandorder" {
        let mut out = Vec::with_capacity(items.len() + 1);
        out.push(PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls.len()".to_string(),
            rhs: items.len().to_string(),
        });
        for (idx, value) in items.iter().enumerate() {
            out.push(PredicateAtom {
                kind: "eq".to_string(),
                lhs: format!("expandcalls[{idx}].summaryid"),
                rhs: normalize_predicate_expr(value),
            });
        }
        return Some(out);
    }
    let mut out = Vec::with_capacity(items.len() + 1);
    out.push(PredicateAtom {
        kind: "eq".to_string(),
        lhs: format!("{lhs}.len()"),
        rhs: items.len().to_string(),
    });
    for (idx, value) in items.iter().enumerate() {
        out.push(PredicateAtom {
            kind: "eq".to_string(),
            lhs: format!("{lhs}[{idx}]"),
            rhs: normalize_predicate_expr(value),
        });
    }
    Some(out)
}

fn expand_object_literal_eq_predicate(atom: &PredicateAtom) -> Option<Vec<PredicateAtom>> {
    if atom.kind != "eq" {
        return None;
    }
    let rhs = atom.rhs.trim();
    if rhs.starts_with("expect.objectcontaining(") {
        return None;
    }
    let mut out = Vec::new();
    flatten_object_literal_eq_fields(&atom.lhs, rhs, &mut out)?;
    Some(out)
}

fn flatten_object_literal_eq_fields(
    lhs_prefix: &str,
    object_literal: &str,
    out: &mut Vec<PredicateAtom>,
) -> Option<()> {
    let body = object_literal.strip_prefix('{')?.strip_suffix('}')?.trim();
    for part in split_top_level_csv_parts(body) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (key, value) = split_top_level_colon_once(trimmed).unwrap_or((trimmed, trimmed));
        let key_norm = normalize_predicate_expr(key);
        let child_lhs = format!("{lhs_prefix}.{key_norm}");
        let value_trimmed = value.trim();
        if value_trimmed.starts_with('{') && value_trimmed.ends_with('}') {
            flatten_object_literal_eq_fields(&child_lhs, value_trimmed, out)?;
        } else {
            out.push(PredicateAtom {
                kind: "eq".to_string(),
                lhs: child_lhs,
                rhs: normalize_predicate_expr(value_trimmed),
            });
        }
    }
    Some(())
}

fn parse_expect_object_containing_body(rhs: &str) -> Option<String> {
    let prefix = "expect.objectcontaining({";
    if !rhs.starts_with(prefix) || !rhs.ends_with("})") {
        return None;
    }
    Some(rhs[prefix.len()..rhs.len() - 2].to_string())
}

fn split_top_level_csv_parts(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_single || in_double) {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if in_single || in_double {
            continue;
        }
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren -= 1,
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            ',' if depth_paren == 0 && depth_brace == 0 && depth_bracket == 0 => {
                let part = input[start..idx].trim();
                if !part.is_empty() {
                    out.push(part.to_string());
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn split_top_level_colon_once(input: &str) -> Option<(&str, &str)> {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_single || in_double) {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if in_single || in_double {
            continue;
        }
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren -= 1,
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            ':' if depth_paren == 0 && depth_brace == 0 && depth_bracket == 0 => {
                return Some((input[..idx].trim(), input[idx + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

fn predicate_atoms_equivalent_with_call_arg_flex(a: &PredicateAtom, b: &PredicateAtom) -> bool {
    let rhs_equal = normalize_equivalence_token(&a.rhs) == normalize_equivalence_token(&b.rhs);
    if a.kind != b.kind || !rhs_equal {
        if !predicate_atoms_equivalent_nonzero_count_presence(a, b) {
            return false;
        }
    }
    let a_lhs = normalize_equivalence_token(&a.lhs);
    let b_lhs = normalize_equivalence_token(&b.lhs);
    if a_lhs == b_lhs {
        return true;
    }
    if lhs_equivalent_with_result_prefix(&a_lhs, &b_lhs) {
        return true;
    }
    if lhs_equivalent_count_alias(&a_lhs, &b_lhs) {
        return true;
    }
    let a_stripped = strip_call_arg_segment(&a_lhs);
    let b_stripped = strip_call_arg_segment(&b_lhs);
    a_stripped == b_lhs
        || b_stripped == a_lhs
        || a_stripped == b_stripped
        || lhs_equivalent_with_result_prefix(&a_stripped, &b_stripped)
}

fn strip_call_arg_segment(lhs: &str) -> String {
    lhs.replace(".args[0].", ".")
}

fn normalize_equivalence_token(input: &str) -> String {
    let mut s = input.trim().to_string();
    if let Some(raw) = normalize_rust_raw_fragment_token(&s) {
        s = raw;
    }
    while s.starts_with('(') && s.ends_with(')') && has_balanced_outer_parens(&s) {
        s = s[1..s.len() - 1].trim().to_string();
    }
    s
}

fn normalize_rust_raw_fragment_token(input: &str) -> Option<String> {
    let normalized = if input.starts_with("r#\"") && input.ends_with("\"#") && input.len() >= 5 {
        input[3..input.len() - 2].to_string()
    } else if input.starts_with("r#\\\"") && input.ends_with("\\\"#") && input.len() >= 7 {
        input[4..input.len() - 3].replace("\\\"", "\"")
    } else {
        return None;
    };
    let escaped = normalized.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{escaped}\""))
}

fn predicate_atoms_equivalent_nonzero_count_presence(a: &PredicateAtom, b: &PredicateAtom) -> bool {
    let Some(a_lhs) = nonzero_count_presence_lhs(a) else {
        return false;
    };
    let Some(b_lhs) = nonzero_count_presence_lhs(b) else {
        return false;
    };
    a_lhs == b_lhs
        || lhs_equivalent_with_result_prefix(a_lhs, b_lhs)
        || lhs_equivalent_count_alias(a_lhs, b_lhs)
}

fn nonzero_count_presence_lhs(atom: &PredicateAtom) -> Option<&str> {
    if atom.kind == "is_present" {
        return Some(&atom.lhs);
    }
    let is_count_expr = atom.lhs.ends_with(".len()") || atom.lhs.ends_with("count");
    if !is_count_expr {
        return None;
    }
    let present = (atom.kind == "neq" && atom.rhs == "0")
        || (atom.kind == "gt" && atom.rhs == "0")
        || (atom.kind == "gte" && atom.rhs == "1");
    if present { Some(&atom.lhs) } else { None }
}

fn lhs_equivalent_with_result_prefix(a: &str, b: &str) -> bool {
    if let Some(a_trimmed) = a.strip_prefix("result.")
        && a_trimmed == b
    {
        return true;
    }
    if let Some(b_trimmed) = b.strip_prefix("result.")
        && b_trimmed == a
    {
        return true;
    }
    false
}

fn lhs_equivalent_count_alias(a: &str, b: &str) -> bool {
    (a == "count" && b.contains("getmessagecount("))
        || (b == "count" && a.contains("getmessagecount("))
        || (a == "written" && b.starts_with("readfilesync("))
        || (b == "written" && a.starts_with("readfilesync("))
        || (a == "lastfour[i].content" && b == "message.content")
        || (b == "lastfour[i].content" && a == "message.content")
        || (a == "condensedcount" && b == "condensedsummaries.len()")
        || (b == "condensedcount" && a == "condensedsummaries.len()")
}

fn normalize_predicate_expr(input: &str) -> String {
    let mut s = input.trim().to_ascii_lowercase();
    while s.ends_with(',') {
        s.pop();
    }
    if let Some(canonical) = canonicalize_interpolated_string_expr(&s) {
        s = canonical;
    }
    s = s.replace("await", "");
    s = s.replace("::", "");
    s = s.replace('_', "");
    s = s.replace('&', "");
    s = s.replace("*", "");
    s = s.replace("?.", ".");
    s = s.replace(".length", ".len()");
    s = s.replace(".isempty()", ".len()==0");
    s = s.replace(".is_empty()", ".len()==0");
    s = s.replace(".size", ".len()");
    s = s.replace("vec![", "[");
    s = s.replace("vec<string>::new()", "[]");
    s = s.replace("vec<string>new()", "[]");
    s = s.replace("durationmilliseconds", "");
    s = s.replace("newdate(", "parsedatetime(");
    s = s.replace(").gettime()", ")");
    s = s.replace("torfc3339(", "toiso()");
    s = s.replace("mockexpandcalls", "expandcalls");
    s = s.replace("completecalls", "expandcalls");
    s = s.replace("completemockcalls", "expandcalls");
    s = s.replace("callgatewaymockcalls", "expandcalls");
    s = s.replace(".calls().len()", "calls.len()");
    s = s.replace(".andthen(value)", "");
    s = s.replace(".andthen(v)", "");
    s = s.replace("summarizecalls[0]?.options?.", "first.");
    s = s.replace("summarizecalls[0]?.", "first.");
    s = s.replace("summarizecalls[0].options.", "first.");
    s = s.replace("summarizecalls[0].", "first.");
    s = s.replace("depthzerocall?.options?.", "first.");
    s = s.replace("depthzerocall?.", "first.");
    s = s.replace("depthzerocall.options.", "first.");
    s = s.replace("depthzerocall.", "first.");
    s = s.replace("torfc3339()", "toiso()");
    s = s.replace("toisostring()", "toiso()");
    s = unwrap_some_arg_for_call(&s, "detectbroadtimerangeindicator");
    s = unwrap_some_arg_for_call(&s, "detectmultihopindicator");
    s = unwrap_some_arg_for_call(&s, "shouldomittemperatureforapi");
    s = unwrap_some_arg_for_call(&s, "extensionfromnameormime");
    s = strip_balanced_wrappers(&s);
    while let Some(unwrapped) = unwrap_named_wrapper_call(&s, "some") {
        s = unwrapped;
    }
    if let Some(unwrapped) = unwrap_valuestring_call(&s) {
        s = unwrapped;
        if let Some(canonical) = canonicalize_interpolated_string_expr(&s) {
            s = canonical;
        }
    }
    if let Some(unwrapped) = unwrap_rust_raw_string(&s) {
        s = unwrapped;
    }
    while s.ends_with(',') {
        s.pop();
    }

    for pat in [
        r"\.expect\([^)]*\)",
        r"\.unwrap_or_default\(\)",
        r"\.unwrapordefault\(\)",
        r"\.unwrap\(\)",
        r"\.lock\(\)",
        r"\.as_deref\(\)",
        r"\.asderef\(\)",
        r"\.as_ref\(\)",
        r"\.clone\(\)",
        r"::\<[^>]*\>",
        r"collect\([^)]*\)",
        r"as\{[^}]*\}",
    ] {
        let re = Regex::new(pat).expect("valid regex");
        s = re.replace_all(&s, "").to_string();
    }
    let re_numeric_casts =
        Regex::new(r"as(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64|bool)")
            .expect("regex");
    s = re_numeric_casts.replace_all(&s, "").to_string();
    let re_string_casts = Regex::new(r"as(?:str|string)").expect("regex");
    s = re_string_casts.replace_all(&s, "").to_string();

    let re_extract_message_text = Regex::new(r"^extractmessagetext\((.+)\)$").expect("regex");
    s = re_extract_message_text.replace_all(&s, "$1").to_string();

    let re_parenthesized_index = Regex::new(r"^\(([a-z0-9\.\[\]]+)\)\[([0-9]+)\]").expect("regex");
    s = re_parenthesized_index.replace_all(&s, "$1[$2]").to_string();
    if let Some(idx) = s.rfind(").") {
        let wrapped = &s[..idx + 1];
        if wrapped.starts_with('(') && has_balanced_outer_parens(wrapped) {
            let inner = &wrapped[1..wrapped.len() - 1];
            let tail = &s[idx + 2..];
            s = format!("{inner}.{tail}");
        }
    }

    let re_mock_calls = Regex::new(r"([a-z0-9\.]+)\.mock\.calls").expect("regex");
    s = re_mock_calls.replace_all(&s, "$1.calls").to_string();
    let re_nested_calls = Regex::new(r"([a-z0-9]+)\.([a-z0-9]+)\.calls").expect("regex");
    s = re_nested_calls.replace_all(&s, "${2}calls").to_string();
    let re_single_calls = Regex::new(r"\b([a-z0-9]+)\.calls").expect("regex");
    s = re_single_calls.replace_all(&s, "${1}calls").to_string();
    let re_calls_fn_len = Regex::new(r"([a-z0-9]+calls)\(\)\.len\(\)").expect("regex");
    s = re_calls_fn_len.replace_all(&s, "$1.len()").to_string();
    let re_calls_atomic_load =
        Regex::new(r"([a-z0-9]+calls)\.load\(\s*orderingseqcst\s*\)").expect("regex");
    s = re_calls_atomic_load.replace_all(&s, "$1.len()").to_string();
    s = s.replace("expandcalls.load(orderingseqcst)", "expandcalls.len()");
    if s.ends_with(".load(orderingseqcst)") {
        s = format!("{}.len()", s.trim_end_matches(".load(orderingseqcst)"));
    }
    let re_call_double_index = Regex::new(r"([a-z0-9]+calls\[[0-9]+\])\[[0-9]+\]").expect("regex");
    s = re_call_double_index.replace_all(&s, "$1").to_string();
    let re_call_double_index_dot =
        Regex::new(r"([a-z0-9]+calls\[[0-9]+\])\.\[[0-9]+\]").expect("regex");
    s = re_call_double_index_dot.replace_all(&s, "$1").to_string();
    s = s.replace("completecalls", "expandcalls");
    s = s.replace("callgatewaymockcalls", "expandcalls");
    s = s.replace("summarizetextcalls.len()", "expandcalls.len()");
    let re_vec_generic_new = Regex::new(r"vec<[a-z0-9_]+>new\(\)").expect("regex");
    s = re_vec_generic_new.replace_all(&s, "[]").to_string();

    let re_get_field = Regex::new(r#"([a-z0-9\.\[\]]+)\.get\("([a-z0-9]+)"\)"#).expect("regex");
    s = re_get_field.replace_all(&s, "$1.$2").to_string();
    let re_get_field_single_quote =
        Regex::new(r#"([a-z0-9\.\[\]]+)\.get\('([a-z0-9]+)'\)"#).expect("regex");
    s = re_get_field_single_quote
        .replace_all(&s, "$1.$2")
        .to_string();
    s = collapse_rust_and_then_chain(&s);
    let re_bracket_field_double =
        Regex::new(r#"([a-z0-9\.\[\]]+)\["([a-z0-9_]+)"\]"#).expect("regex");
    s = re_bracket_field_double.replace_all(&s, "$1.$2").to_string();
    let re_bracket_field_single =
        Regex::new(r#"([a-z0-9\.\[\]]+)\['([a-z0-9_]+)'\]"#).expect("regex");
    s = re_bracket_field_single.replace_all(&s, "$1.$2").to_string();
    let re_first_content_type =
        Regex::new(r"^([a-z0-9\.\[\]]+)\.content\[0\]\.type$").expect("regex");
    s = re_first_content_type
        .replace_all(&s, "$1.content.asarray()")
        .to_string();
    s = s.replace(".()", "");
    s = collapse_rust_and_then_chain(&s);
    let re_asarray_first_type = Regex::new(
        r"^([a-z0-9\.\[\]]+\.content\.asarray\(\))\.andthen\(\|[a-z0-9_]+\|\s*[a-z0-9_]+\.first\(\)\)\.type$",
    )
    .expect("regex");
    s = re_asarray_first_type.replace_all(&s, "$1").to_string();
    let re_ts_map_projection =
        Regex::new(r"([a-z0-9\.\[\]]+)\.map\(\([a-z0-9_]+\)=>[a-z0-9_]+\.([a-z0-9_]+)\)")
            .expect("regex");
    s = re_ts_map_projection
        .replace_all(&s, "$1.mapfield($2)")
        .to_string();
    let re_rust_map_projection = Regex::new(
        r"([a-z0-9\.\[\]]+)\.iter\(\)\.map\(\|[a-z0-9_]+\|[a-z0-9_]+\.([a-z0-9_]+)\)\.collect<vec<[a-z0-9_]+>>\(\)",
    )
    .expect("regex");
    s = re_rust_map_projection
        .replace_all(&s, "$1.mapfield($2)")
        .to_string();
    let re_result_re_alias = Regex::new(r"^r[0-9]+\.re$").expect("regex");
    if re_result_re_alias.is_match(&s) {
        s = "result.re".to_string();
    }
    let re_messages_first_created_at = Regex::new(
        r"^result\.messages\.first\(\)\.map\(\|[a-z0-9_]+\|[a-z0-9_]+\.createdat\.toiso\(\)\)+$",
    )
    .expect("regex");
    if re_messages_first_created_at.is_match(&s) {
        s = "messages[0].createdat.toiso()".to_string();
    }
    let re_messages_last_created_at = Regex::new(
        r"^result\.messages\.last\(\)\.map\(\|[a-z0-9_]+\|[a-z0-9_]+\.createdat\.toiso\(\)\)+$",
    )
    .expect("regex");
    if re_messages_last_created_at.is_match(&s) {
        s = "messages[messages.len()-1].createdat.toiso()".to_string();
    }
    let re_summaries_first_created_at = Regex::new(
        r"^result\.summaries\.first\(\)\.map\(\|[a-z0-9_]+\|[a-z0-9_]+\.createdat\.toiso\(\)\)+$",
    )
    .expect("regex");
    if re_summaries_first_created_at.is_match(&s) {
        s = "result.summaries[0].createdat.toiso()".to_string();
    }
    let re_summaries_last_created_at = Regex::new(
        r"^result\.summaries\.last\(\)\.map\(\|[a-z0-9_]+\|[a-z0-9_]+\.createdat\.toiso\(\)\)+$",
    )
    .expect("regex");
    if re_summaries_last_created_at.is_match(&s) {
        s = "result.summaries[result.summaries.len()-1].createdat.toiso()".to_string();
    }
    let re_context_items_all_message = Regex::new(
        r"^([a-z0-9\.\[\]]+)\.iter\(\)\.all\(\|[a-z0-9_]+\|matches!\([a-z0-9_]+\.itemtype,sievelcmstoresummarystorecontextitemtypemessage\)\)$",
    )
    .expect("regex");
    s = re_context_items_all_message
        .replace_all(&s, "$1.every((item)=>item.itemtype===\"message\")")
        .to_string();
    let re_context_items_any_summary = Regex::new(
        r"^([a-z0-9\.\[\]]+)\.iter\(\)\.any\(\|[a-z0-9_]+\|matches!\([a-z0-9_]+\.itemtype,sievelcmstoresummarystorecontextitemtypesummary\)\)$",
    )
    .expect("regex");
    s = re_context_items_any_summary
        .replace_all(&s, "$1.some((item)=>item.itemtype===\"summary\")")
        .to_string();

    s = s.replace(".tolowerc()", ".tolowercase()");
    s = s.replace(".tolowercase()", ".tolowercase()");
    s = s.replace("result.detailsas", "result.details");
    s = s.replace("detailsas", "details");
    s = s.replace("result.details.error", "error");
    s = s.replace("result.error", "error");
    s = s.replace("grant.expiresat", "expiresatms");
    s = s.replace("(first.details).error", "error");
    s = s.replace("first.details.error", "error");
    s = s.replace("scoped.details.error", "error");
    s = s.replace("result.messages[", "messages[");
    s = s.replace("result.messages.len()", "messages.len()");
    if s == "result.messages" {
        s = "messages".to_string();
    }
    if s.starts_with("retrieval.") && s.contains("calls") {
        s = s.trim_start_matches("retrieval.").to_string();
    }
    if s.starts_with("deps.") && s.contains("calls") {
        s = s.trim_start_matches("deps.").to_string();
    }
    if s.starts_with("snapshot.") {
        s = format!(
            "getexpansiondelegationtelemetrysnapshotfortests().{}",
            s.trim_start_matches("snapshot.")
        );
    }
    if s.starts_with("calls.") {
        s = format!("expandcalls.{}", s.trim_start_matches("calls."));
    } else if s.starts_with("calls[") {
        s = format!("expand{}", s);
    }
    if let Some(canonical) = canonicalize_extension_from_name_or_mime_call(&s) {
        s = canonical;
    }
    if let Some(canonical) = canonicalize_detect_multihop_indicator_call(&s) {
        s = canonical;
    }
    s = s.replace(".andthen(value)", "");
    s = s.replace(".andthen(v)", "");
    s = match s.as_str() {
        "ok" => "result.ok".to_string(),
        "compacted" => "result.compacted".to_string(),
        "estimatedtokens" => "result.estimatedtokens".to_string(),
        "messages" => "messages".to_string(),
        "content" => "messages[0].content".to_string(),
        "err" => "error".to_string(),
        "last" => "lastagentmessage".to_string(),
        "lastcontent" => "lastagentmessage".to_string(),
        "status" => "result.status".to_string(),
        "reason" => "result.reason".to_string(),
        "firstsource" => "firstsourcetext".to_string(),
        "fileid" => "fileidmatch".to_string(),
        "re" => "result.re".to_string(),
        "callcount" => "expandcalls.len()".to_string(),
        "callgatewaycount" => "expandcalls.len()".to_string(),
        "normalcallcount" => "normalcalls".to_string(),
        "aggressivecallcount" => "aggressivecalls".to_string(),
        "normalmaxtokens" => "expandcalls[0].maxtokens".to_string(),
        "aggressivemaxtokens" => "expandcalls[1].maxtokens".to_string(),
        "live" => "livemessages".to_string(),
        "delegatedpassstatusok" => "\"ok\"".to_string(),
        "delegatedpassstatuserror" => "\"error\"".to_string(),
        _ => s,
    };
    s = s.replace("h.conversationid", "convid");
    s = s.replace(
        "h.convstore.getmessagecount",
        "engine.getconversationstore().getmessagecount",
    );
    s = s.replace(
        "h.sumstore.getcontextitems",
        "engine.getsummarystore().getcontextitems",
    );
    let re_first_source = Regex::new(r"\bfirstsource\b").expect("regex");
    s = re_first_source
        .replace_all(&s, "firstsourcetext")
        .to_string();
    s = s.replace("firstsourcenormalized", "firstsourcetext");
    let re_parent_depths = Regex::new(r"\bparentdepths\b").expect("regex");
    s = re_parent_depths
        .replace_all(&s, "distinctparentdepths")
        .to_string();
    s = s.replace("createdsummary.", "created.");
    s = s.replace("delegatedcontext.", "delegated.");
    s = s.replace("delegatedkey", "delegatedsessionkey");
    s = s.replace("describeresult.", "result.");
    s = s.replace("lastmsgcontent", "lastcontent");
    s = s.replace("firsterror", "error");
    s = s.replace("manager.cleanup()", "removed");
    s = s.replace("deps.errorlogtext()", "diagnostics");
    s = s.replace("calledwith.tokencap", "expandcalls[0].tokencap");
    s = s.replace("secondcall.tokencap", "expandcalls[1].tokencap");
    s = s.replace("requestoptions.", "expandcalls[0].");
    s = s.replace("retryargs.", "expandcalls[1].");
    s = s.replace("depthtwoexists", "depth2exists");
    s = s.replace("metadata.createdsummaryids", "createdsummaryids");
    s = s.replace("metadata.createdsummaryid", "createdsummaryid");
    s = s.replace(
        "result.details.citedids.andthen(valueasarray).map(|arr|{arr.iter().filtermap(value).map(tostringtostring).collect<vec<string>>()})",
        "result.details.citedids",
    );
    s = s.replace(
        "condensedpart.createdsummaryids.asarray()",
        "condensedpart.createdsummaryids",
    );
    s = s.replace("result.children.mapfield(summaryid)", "ids");
    s = s.replace("childids", "ids");
    s = s.replace("lastcontent", "lastagentmessage");
    s = s.replace("moderatelevel", "moderate.level");
    s = s.replace("highlevel", "high.level");
    s = s.replace("moderateratio", "moderate.ratio");
    s = s.replace("highratio", "high.ratio");
    let re_scenario_name_suffix = Regex::new(r",\s*scenario\.name").expect("regex");
    s = re_scenario_name_suffix.replace_all(&s, "").to_string();
    s = s.replace("scenario.expectedaction", "expectedaction");
    s = s.replace("scenario.expectedtriggervalue", "expectedvalue");
    s = s.replace("decision.triggers[scenario.expectedtrigger]", "observed");
    let re_msg_dot = Regex::new(r"\bmsg\.").expect("regex");
    s = re_msg_dot.replace_all(&s, "message.").to_string();
    let re_result_alias = Regex::new(r"^r[0-9]+\.(.+)$").expect("regex");
    s = re_result_alias.replace_all(&s, "result.$1").to_string();
    s = s.replace("storedmessages[", "messages[");
    s = s.replace("storedmessages.len()", "messages.len()");
    if s == "storedmessages" {
        s = "messages".to_string();
    }
    if s.starts_with("file.") {
        s = format!("result.{}", s);
    }
    if s.starts_with("summary.") {
        s = format!("result.{}", s);
    }
    s = s.replace("assembledmessage.", "assembled.messages[1].");
    s = s.replace("roundone.", "round1.");
    s = s.replace("allsummaries.len()", "sumstore.summaries.len()");
    s = s.replace("leaf.len()", "leafsummaries.len()");
    s = s.replace("condensed.len()", "condensedcount");
    s = s.replace(
        "resolvedelegatedexpansiongrantid(key)",
        "resolvedelegatedexpansiongrantid(delegatedsessionkey)",
    );
    s = s.replace("mockexpandcalls", "expandcalls");
    s = s.replace("completemockcalls", "expandcalls");
    s = s.replace("stored.len()", "messages.len()");
    s = s.replace("stored[", "messages[");
    if s == "names" {
        s = "summarycolumns".to_string();
    }
    let re_key_len = Regex::new(r"(^|[^a-z0-9])key\.len\(\)").expect("regex");
    s = re_key_len
        .replace_all(&s, "${1}delegatedsessionkey.len()")
        .to_string();
    if s.ends_with(".error") {
        s = "error".to_string();
    }
    let re_enum_action = Regex::new(r"^lcm[a-z0-9]*action([a-z0-9]+)$").expect("regex");
    if let Some(caps) = re_enum_action.captures(&s)
        && let Some(suffix) = caps.get(1)
    {
        s = format!("\"{}\"", suffix.as_str());
    }
    let re_compaction_level = Regex::new(r"^compactionlevel([a-z0-9]+)$").expect("regex");
    if let Some(caps) = re_compaction_level.captures(&s)
        && let Some(suffix) = caps.get(1)
    {
        s = format!("\"{}\"", suffix.as_str());
    }
    let re_token_risk_level =
        Regex::new(r"^lcmexpansiontokenrisklevel([a-z0-9]+)$").expect("regex");
    if let Some(caps) = re_token_risk_level.captures(&s)
        && let Some(suffix) = caps.get(1)
    {
        s = format!("\"{}\"", suffix.as_str());
    }

    while s.starts_with('.') {
        s.remove(0);
    }
    while s.ends_with(')')
        && s.chars().filter(|c| *c == ')').count() > s.chars().filter(|c| *c == '(').count()
    {
        s.pop();
    }

    s
}

fn is_absent_literal(input: &str) -> bool {
    matches!(input, "none" | "null" | "undefined")
}

fn parse_contains_call(lhs: &str) -> Option<(String, String)> {
    let (container, needle) = split_top_level_method_call(lhs, "contains")?;
    let container = container.trim().to_string();
    let needle = needle.trim().to_string();
    Some((container, needle))
}

fn parse_starts_with_call(lhs: &str) -> Option<(String, String)> {
    let (target, prefix_raw) = split_top_level_method_call(lhs, "startswith")?;
    let target = target.trim().to_string();
    let mut prefix = prefix_raw.trim().to_string();
    prefix = prefix.trim_matches('"').trim_matches('\'').to_string();
    Some((target, prefix))
}

fn parse_option_issomeand_starts_with_call(lhs: &str) -> Option<(String, String)> {
    let re = Regex::new(
        r#"^([a-z0-9\.\[\]]+)\.issomeand\(\|[a-z0-9_]+\|[a-z0-9_]+\.startswith\((".*?"|'.*?')\)\)$"#,
    )
    .expect("regex");
    let caps = re.captures(lhs)?;
    let target = caps.get(1)?.as_str().trim().to_string();
    let mut prefix = caps.get(2)?.as_str().trim().to_string();
    prefix = prefix.trim_matches('"').trim_matches('\'').to_string();
    Some((target, prefix))
}

fn parse_ends_with_call(lhs: &str) -> Option<(String, String)> {
    let (target, suffix_raw) = split_top_level_method_call(lhs, "endswith")?;
    let target = target.trim().to_string();
    let mut suffix = suffix_raw.trim().to_string();
    suffix = suffix.trim_matches('"').trim_matches('\'').to_string();
    Some((target, suffix))
}

fn split_top_level_method_call<'a>(input: &'a str, method: &str) -> Option<(&'a str, &'a str)> {
    let bytes = input.as_bytes();
    let needle = format!(".{}(", method);
    let needle_bytes = needle.as_bytes();
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0usize;

    while i < bytes.len() {
        let ch = bytes[i] as char;
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if ch == '\\' && (in_single || in_double) {
            escaped = true;
            i += 1;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if in_single || in_double {
            i += 1;
            continue;
        }
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren -= 1,
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            _ => {}
        }

        if depth_paren == 0
            && depth_brace == 0
            && depth_bracket == 0
            && i + needle_bytes.len() <= bytes.len()
            && &bytes[i..i + needle_bytes.len()] == needle_bytes
        {
            let lhs = input[..i].trim();
            let args_open = i + needle_bytes.len() - 1;
            if bytes.get(args_open).copied() != Some(b'(') {
                i += 1;
                continue;
            }
            let close = find_matching_paren(input, args_open)?;
            if close + 1 != input.len() {
                return None;
            }
            let rhs = input[args_open + 1..close].trim();
            if lhs.is_empty() || rhs.is_empty() {
                return None;
            }
            return Some((lhs, rhs));
        }
        i += 1;
    }
    None
}

fn parse_matches_enum_call(lhs: &str) -> Option<(String, String)> {
    let re = Regex::new(r"^matches!\(([^,]+),([^)]+)\)$").expect("valid regex");
    let caps = re.captures(lhs)?;
    let target = caps.get(1)?.as_str().trim().to_string();
    let pattern = caps.get(2)?.as_str().trim().to_string();
    Some((target, pattern))
}

fn map_enum_pattern_to_literal(pattern: &str) -> Option<&'static str> {
    if pattern.contains('|') || pattern.contains(" if ") {
        return None;
    }

    match pattern {
        "messageroleassistant" => Some("assistant"),
        "messageroletool" => Some("tool"),
        "messageroleuser" => Some("user"),
        "messagerolesystem" => Some("system"),
        "messageparttypetool" => Some("tool"),
        "messageparttypetext" => Some("text"),
        "messageparttypetoolresult" => Some("toolresult"),
        "summarykindleaf" => Some("leaf"),
        "summarykindcondensed" => Some("condensed"),
        _ => None,
    }
}

fn parse_some_name_eq_call(lhs: &str) -> Option<(String, String)> {
    let re = Regex::new(
        r#"^([a-z0-9\.\[\]]+)\.some\(\([a-z0-9_]+\)=>[a-z0-9_]+\.name===(".*?"|'.*?')\)$"#,
    )
    .expect("valid regex");
    let caps = re.captures(lhs)?;
    let container = caps.get(1)?.as_str().trim().to_string();
    let needle = caps.get(2)?.as_str().trim().to_string();
    let normalized_container = if container == "summarycolumns" {
        "summarycolumns".to_string()
    } else {
        container
    };
    Some((normalized_container, needle))
}

fn parse_condensed_depth_some_call(lhs: &str) -> Option<String> {
    let re =
        Regex::new(r#"^condensedsummaries\.some\(\([a-z0-9_]+\)=>[a-z0-9_]+\.depth===([0-9]+)\)$"#)
            .expect("regex");
    let caps = re.captures(lhs)?;
    Some(caps.get(1)?.as_str().to_string())
}

fn parse_condensed_filter_count_expr(lhs: &str) -> Option<String> {
    let re = Regex::new(
        r#"^[a-z0-9\.\[\]]+\.filter\(\([a-z0-9_]+\)=>[a-z0-9_]+\.kind===(".*?"|'.*?')\)\.len\(\)$"#,
    )
    .expect("regex");
    let caps = re.captures(lhs)?;
    let kind = caps
        .get(1)?
        .as_str()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();
    Some(kind)
}

fn parse_is_type_call(lhs: &str) -> Option<(String, &'static str)> {
    for (suffix, ty) in [
        (".isnumber()", "number"),
        (".isstring()", "string"),
        (".isboolean()", "boolean"),
        (".isarray()", "array"),
        (".isobject()", "object"),
    ] {
        if let Some(inner) = lhs.strip_suffix(suffix) {
            return Some((inner.to_string(), ty));
        }
    }
    None
}

fn parse_array_isarray_call(lhs: &str) -> Option<String> {
    let re = Regex::new(r"^array\.isarray\((.+)\)$").expect("regex");
    let caps = re.captures(lhs)?;
    Some(caps.get(1)?.as_str().trim().to_string())
}

fn parse_expect_string_containing_rhs(rhs: &str) -> Option<String> {
    let re = Regex::new(r#"^expect\.stringcontaining\((.+)\)$"#).expect("regex");
    let caps = re.captures(rhs)?;
    let raw = caps.get(1)?.as_str().trim();
    Some(normalize_predicate_expr(raw))
}

fn parse_expect_string_matching_rhs(rhs: &str) -> Option<String> {
    let re = Regex::new(r#"^expect\.stringmatching\((.+)\)$"#).expect("regex");
    let caps = re.captures(rhs)?;
    let raw = caps.get(1)?.as_str().trim();
    if (raw.starts_with('"') && raw.ends_with('"'))
        || (raw.starts_with('\'') && raw.ends_with('\''))
    {
        return Some(normalize_predicate_expr(raw));
    }
    if raw.starts_with('/') && raw.len() > 2 {
        let tail = raw[1..].rfind('/')?;
        let body = &raw[1..1 + tail];
        let token_re = Regex::new(r"[a-z0-9_]+").expect("regex");
        if let Some(m) = token_re.find(body) {
            return Some(format!("\"{}\"", m.as_str()));
        }
    }
    None
}

fn is_type_literal(rhs: &str) -> bool {
    matches!(
        rhs,
        "\"string\"" | "\"number\"" | "\"boolean\"" | "\"function\"" | "\"array\"" | "\"object\""
    )
}

fn is_parents_leaf_link_expr(lhs: &str) -> bool {
    lhs.starts_with("parents.")
        && (lhs.contains("summaryid==parent.summaryid")
            || lhs.contains("summaryid===p.parentsummaryid"))
}

fn normalize_quoted_string_literal(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let first = bytes[0] as char;
    let last = bytes[bytes.len() - 1] as char;
    if !((first == '"' && last == '"') || (first == '\'' && last == '\'')) {
        return None;
    }
    let mut inner = input[1..input.len() - 1].to_string();
    for _ in 0..2 {
        inner = inner.replace("\\\\", "\\");
        inner = inner.replace("\\\"", "\"");
        inner = inner.replace("\\'", "'");
    }
    if let Some(canonical_json) = canonicalize_json_text_if_possible(&inner) {
        inner = canonical_json;
    }
    let escaped = inner.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{}\"", escaped))
}

fn unwrap_quoted_matcher_literal(input: &str) -> Option<String> {
    let inner: String = serde_json::from_str(input).ok()?;
    let normalized = normalize_predicate_expr(inner.trim());
    if normalized.starts_with("expect.objectcontaining(")
        || normalized.starts_with("expect.any(")
        || normalized.starts_with("expectany(")
        || normalized.starts_with("expect.stringcontaining(")
        || normalized.starts_with("expect.stringmatching(")
    {
        Some(normalized)
    } else {
        None
    }
}

fn normalize_regex_literal(input: &str) -> String {
    let trimmed = input.trim();
    if !(trimmed.starts_with('/') && trimmed.len() >= 2) {
        return trimmed.to_string();
    }
    let Some(tail) = trimmed[1..].rfind('/') else {
        return trimmed.to_string();
    };
    let close = 1 + tail;
    let body = &trimmed[1..close];
    let flags = &trimmed[close + 1..];
    let body = body
        .replace("\\.", ".")
        .replace("\\[", "[")
        .replace("\\]", "]")
        .replace("\\(", "(")
        .replace("\\)", ")")
        .replace("\\{", "{")
        .replace("\\}", "}")
        .replace(".*", ".");
    format!("/{body}/{flags}")
}

fn parse_simple_regex_word_literal(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') || trimmed.len() < 3 {
        return None;
    }
    let tail = trimmed[1..].rfind('/')?;
    let close = 1 + tail;
    let body = &trimmed[1..close];
    let flags = &trimmed[close + 1..];
    if !flags
        .chars()
        .all(|c| c == 'i' || c == 'm' || c == 's' || c == 'u' || c == 'g')
    {
        return None;
    }
    let word_re = Regex::new(r"^[a-z0-9_]+$").expect("regex");
    if word_re.is_match(body) {
        Some(body.to_string())
    } else {
        None
    }
}

fn is_regex_literal(input: &str) -> bool {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') || trimmed.len() < 3 {
        return false;
    }
    trimmed[1..].rfind('/').is_some()
}

fn collapse_rust_and_then_chain(input: &str) -> String {
    let mut s = input.to_string();

    loop {
        let mut changed = false;
        let re_get_double =
            Regex::new(r#"\.andthen\(\|[a-z0-9_]+\|\s*[a-z0-9_]+\.get\("([a-z0-9_]+)"\)\)"#)
                .expect("regex");
        let next = re_get_double.replace_all(&s, ".$1").to_string();
        if next != s {
            s = next;
            changed = true;
        }
        let re_get_single =
            Regex::new(r#"\.andthen\(\|[a-z0-9_]+\|\s*[a-z0-9_]+\.get\('([a-z0-9_]+)'\)\)"#)
                .expect("regex");
        let next = re_get_single.replace_all(&s, ".$1").to_string();
        if next != s {
            s = next;
            changed = true;
        }
        let re_field_access =
            Regex::new(r"\.andthen\(\|[a-z0-9_]+\|\s*[a-z0-9_]+\.([a-z0-9_]+)\)").expect("regex");
        let next = re_field_access.replace_all(&s, ".$1").to_string();
        if next != s {
            s = next;
            changed = true;
        }
        if !changed {
            break;
        }
    }

    loop {
        let re_convert = Regex::new(r"\.andthen\(\|[a-z0-9_]+\|\s*[a-z0-9_]+\.[a-z0-9_]+\(\)\)$")
            .expect("regex");
        if re_convert.is_match(&s) {
            s = re_convert.replace(&s, "").to_string();
            continue;
        }
        let re_identity = Regex::new(r"\.andthen\(\|[a-z0-9_]+\|\s*[a-z0-9_]+\)$").expect("regex");
        if re_identity.is_match(&s) {
            s = re_identity.replace(&s, "").to_string();
            continue;
        }
        let re_fn = Regex::new(r"\.andthen\([a-z0-9_:]+\)$").expect("regex");
        if re_fn.is_match(&s) {
            s = re_fn.replace(&s, "").to_string();
            continue;
        }
        break;
    }

    s
}

fn canonicalize_json_text_if_possible(input: &str) -> Option<String> {
    let parsed: JsonValue = serde_json::from_str(input).ok()?;
    let sorted = sort_json_value(parsed);
    serde_json::to_string(&sorted).ok()
}

fn sort_json_value(value: JsonValue) -> JsonValue {
    match value {
        JsonValue::Object(map) => {
            let mut entries: Vec<(String, JsonValue)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = serde_json::Map::new();
            for (k, v) in entries {
                out.insert(k, sort_json_value(v));
            }
            JsonValue::Object(out)
        }
        JsonValue::Array(items) => {
            JsonValue::Array(items.into_iter().map(sort_json_value).collect())
        }
        other => other,
    }
}

fn canonicalize_interpolated_string_expr(input: &str) -> Option<String> {
    let re_backtick = Regex::new(r"^`([^`]*)\$\{(.+)\}([^`]*)`$").expect("regex");
    if let Some(caps) = re_backtick.captures(input) {
        let prefix = caps.get(1)?.as_str();
        let arg = caps.get(2)?.as_str().trim();
        let suffix = caps.get(3)?.as_str();
        return Some(format!("fmt({prefix}|{arg}|{suffix})"));
    }
    let re_format = Regex::new(r#"^format!\("([^"]*)\{\}([^"]*)",(.+)\)$"#).expect("regex");
    if let Some(caps) = re_format.captures(input) {
        let prefix = caps.get(1)?.as_str();
        let suffix = caps.get(2)?.as_str();
        let arg = caps.get(3)?.as_str().trim();
        return Some(format!("fmt({prefix}|{arg}|{suffix})"));
    }
    let re_format_escaped =
        Regex::new(r#"^format!\(\\"([^\\"]*)\{\}([^\\"]*)\\",(.+)\)$"#).expect("regex");
    if let Some(caps) = re_format_escaped.captures(input) {
        let prefix = caps.get(1)?.as_str();
        let suffix = caps.get(2)?.as_str();
        let arg = caps.get(3)?.as_str().trim();
        return Some(format!("fmt({prefix}|{arg}|{suffix})"));
    }
    let re_format_named =
        Regex::new(r#"^format!\("([^"]*)\{([a-z0-9_]+)\}([^"]*)"\)$"#).expect("regex");
    if let Some(caps) = re_format_named.captures(input) {
        let prefix = caps.get(1)?.as_str();
        let arg = caps.get(2)?.as_str().trim();
        let suffix = caps.get(3)?.as_str();
        return Some(format!("fmt({prefix}|{arg}|{suffix})"));
    }
    let re_format_named_escaped =
        Regex::new(r#"^format!\(\\"([^\\"]*)\{([a-z0-9_]+)\}([^\\"]*)\\"\)$"#).expect("regex");
    if let Some(caps) = re_format_named_escaped.captures(input) {
        let prefix = caps.get(1)?.as_str();
        let arg = caps.get(2)?.as_str().trim();
        let suffix = caps.get(3)?.as_str();
        return Some(format!("fmt({prefix}|{arg}|{suffix})"));
    }
    None
}

fn normalize_sanitize_query_rhs(input: &str) -> String {
    let mut s = input.trim().to_string();
    for _ in 0..3 {
        if s.len() >= 2
            && ((s.starts_with('"') && s.ends_with('"'))
                || (s.starts_with('\'') && s.ends_with('\'')))
        {
            s = s[1..s.len() - 1].to_string();
        } else {
            break;
        }
    }
    s = s.replace("\\\"", "\"");
    s = s.replace("\\\\", "\\");
    s = s.replace("\\n", "\n");
    s = s.replace("\\t", "\t");
    s = s.replace("\\r", "\r");
    for _ in 0..2 {
        if s.len() >= 2
            && ((s.starts_with('"') && s.ends_with('"'))
                || (s.starts_with('\'') && s.ends_with('\'')))
        {
            s = s[1..s.len() - 1].to_string();
        } else {
            break;
        }
    }
    s
}

fn unwrap_valuestring_call(input: &str) -> Option<String> {
    let re = Regex::new(r"^valuestring\((.+)\)$").expect("regex");
    let caps = re.captures(input)?;
    Some(caps.get(1)?.as_str().trim().to_string())
}

fn unwrap_named_wrapper_call(input: &str, wrapper: &str) -> Option<String> {
    let prefix = format!("{wrapper}(");
    if !input.starts_with(&prefix) || !input.ends_with(')') {
        return None;
    }
    if !has_balanced_outer_parens(&input[wrapper.len()..]) {
        return None;
    }
    Some(input[prefix.len()..input.len() - 1].trim().to_string())
}

fn unwrap_rust_raw_string(input: &str) -> Option<String> {
    if input.starts_with("r#\"") && input.ends_with("\"#") && input.len() >= 5 {
        let inner = &input[3..input.len() - 2];
        return Some(format!("\"{}\"", inner));
    }
    if input.starts_with("r#\\\"") && input.ends_with("\\\"#") && input.len() >= 7 {
        let inner = &input[4..input.len() - 3];
        let inner = inner.replace("\\\"", "\"");
        return Some(format!("\"{}\"", inner));
    }
    None
}

fn normalize_sanitize_query_lhs(lhs: &str) -> String {
    if !lhs.starts_with("sanitizefts5query(") || !lhs.ends_with(')') {
        return lhs.to_string();
    }
    let inner = &lhs["sanitizefts5query(".len()..lhs.len() - 1];
    let mut normalized_inner = normalize_sanitize_query_rhs(inner);
    if normalized_inner.trim().is_empty() {
        normalized_inner.clear();
    }
    let skeletonized = skeletonize_word_tokens(&normalized_inner);
    let escaped = skeletonized.replace('\\', "\\\\").replace('"', "\\\"");
    format!("sanitizefts5query(\"{escaped}\")")
}

fn skeletonize_word_tokens(input: &str) -> String {
    let re_words = Regex::new(r"[a-z0-9_]+").expect("regex");
    re_words.replace_all(input, "tok").to_string()
}

fn canonicalize_extension_from_name_or_mime_call(input: &str) -> Option<String> {
    if !input.starts_with("extensionfromnameormime(") || !input.ends_with(')') {
        return None;
    }
    let inner = &input["extensionfromnameormime(".len()..input.len() - 1];
    let parts = split_top_level_csv_parts(inner);
    if parts.len() != 2 {
        return None;
    }
    let filename = unwrap_named_wrapper_call(parts[0].trim(), "some")
        .unwrap_or_else(|| parts[0].trim().to_string());
    let mime = unwrap_named_wrapper_call(parts[1].trim(), "some")
        .unwrap_or_else(|| parts[1].trim().to_string());
    Some(format!("extensionfromnameormime({filename},{mime})"))
}

fn canonicalize_detect_multihop_indicator_call(input: &str) -> Option<String> {
    if !input.starts_with("detectmultihopindicator(") || !input.ends_with(')') {
        return None;
    }
    let inner = &input["detectmultihopindicator(".len()..input.len() - 1];
    let parts = split_top_level_csv_parts(inner);
    if parts.len() < 3 {
        return None;
    }
    let query = unwrap_named_wrapper_call(parts[0].trim(), "some")
        .unwrap_or_else(|| parts[0].trim().to_string());
    let requested_depth = unwrap_named_wrapper_call(parts[1].trim(), "some")
        .unwrap_or_else(|| parts[1].trim().to_string());
    let candidate_count = parts[2].trim();
    Some(format!(
        "detectmultihopindicator({{query:{query},requestedmaxdepth:{requested_depth},candidatesummarycount:{candidate_count},}})"
    ))
}

fn parse_binary_comparison(input: &str) -> Option<(String, &'static str, String)> {
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        if let Some((lhs, rhs)) = split_once_top_level(input, op) {
            return Some((lhs.to_string(), op, rhs.to_string()));
        }
    }
    None
}

fn parse_abs_diff_expr(input: &str) -> Option<(String, String)> {
    let re = Regex::new(r"^([a-z0-9\.\[\]]+)-([a-z0-9\.\[\]]+)\.abs\(\)$").expect("regex");
    let caps = re.captures(input)?;
    Some((
        caps.get(1)?.as_str().to_string(),
        caps.get(2)?.as_str().to_string(),
    ))
}

fn is_small_float_threshold(input: &str) -> bool {
    if let Ok(v) = input.parse::<f64>() {
        return v > 0.0 && v <= 1e-6;
    }
    false
}

fn unwrap_some_arg_for_call(input: &str, fn_name: &str) -> String {
    let pattern = format!(r"^{}\((.+)\)$", regex::escape(fn_name));
    let re_outer = Regex::new(&pattern).expect("regex");
    let Some(caps) = re_outer.captures(input) else {
        return input.to_string();
    };
    let args = caps.get(1).map(|m| m.as_str()).unwrap_or_default().trim();
    if args.starts_with("some(")
        && args.ends_with(')')
        && has_balanced_outer_parens(&args["some".len()..])
    {
        let inner = &args["some(".len()..args.len() - 1];
        return format!("{fn_name}({inner})");
    }
    input.to_string()
}

fn split_once_top_level<'a>(input: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    let mut depth_paren = 0i32;
    let mut depth_bracket = 0i32;
    let mut depth_brace = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = input.as_bytes();
    let op_bytes = op.as_bytes();

    let mut i = 0usize;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if ch == '\\' && (in_single || in_double) {
            escaped = true;
            i += 1;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if in_single || in_double {
            i += 1;
            continue;
        }
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            _ => {}
        }
        if depth_paren == 0
            && depth_bracket == 0
            && depth_brace == 0
            && i + op_bytes.len() <= bytes.len()
            && &bytes[i..i + op_bytes.len()] == op_bytes
        {
            let lhs = input[..i].trim();
            let rhs = input[i + op_bytes.len()..].trim();
            if !lhs.is_empty() && !rhs.is_empty() {
                return Some((lhs, rhs));
            }
        }
        i += 1;
    }
    None
}

fn find_matching_paren(input: &str, open_idx: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices().skip_while(|(i, _)| *i < open_idx) {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_single || in_double) {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if in_single || in_double {
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn invert_comparison_op(op: &str) -> &str {
    match op {
        "==" => "!=",
        "!=" => "==",
        ">" => "<=",
        "<" => ">=",
        ">=" => "<",
        "<=" => ">",
        _ => op,
    }
}

fn comparison_kind_for_op(op: &str) -> Option<&'static str> {
    match op {
        "==" => Some("eq"),
        "!=" => Some("neq"),
        ">" => Some("gt"),
        "<" => Some("lt"),
        ">=" => Some("gte"),
        "<=" => Some("lte"),
        _ => None,
    }
}

fn strip_balanced_wrappers(input: &str) -> String {
    let mut s = input.to_string();
    loop {
        let trimmed = s.trim();
        if trimmed.starts_with('(') && trimmed.ends_with(')') && has_balanced_outer_parens(trimmed)
        {
            s = trimmed[1..trimmed.len() - 1].to_string();
            continue;
        }
        break;
    }
    s
}

fn has_balanced_outer_parens(input: &str) -> bool {
    let bytes = input.as_bytes();
    if bytes.first().copied() != Some(b'(') || bytes.last().copied() != Some(b')') {
        return false;
    }
    let mut depth = 0i32;
    for (i, b) in bytes.iter().enumerate() {
        match *b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && i != bytes.len() - 1 {
            return false;
        }
    }
    depth == 0
}

fn fuzzy_pair_unmatched<'a>(
    ground: &[&'a NormalizedTestCase],
    derived: &[&'a NormalizedTestCase],
) -> Vec<(&'a NormalizedTestCase, &'a NormalizedTestCase)> {
    let mut candidates = Vec::new();
    for g in ground {
        for d in derived {
            if file_stem(&g.key) != file_stem(&d.key) {
                continue;
            }
            let token_score = dice_similarity(
                &normalize_name_tokens(&g.normalized_name),
                &normalize_name_tokens(&d.normalized_name),
            );
            let char_score = char_bigram_dice(&g.normalized_name, &d.normalized_name);
            let score = token_score.max(char_score);
            if score >= 0.50 {
                candidates.push((score, *g, *d));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut used_ground: HashSet<String> = HashSet::new();
    let mut used_derived: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (_score, g, d) in candidates {
        if used_ground.contains(&g.key) || used_derived.contains(&d.key) {
            continue;
        }
        used_ground.insert(g.key.clone());
        used_derived.insert(d.key.clone());
        out.push((g, d));
    }
    out
}

fn file_stem(key: &str) -> &str {
    key.split_once("::").map_or("", |(f, _)| f)
}

fn normalize_name_tokens(name: &str) -> Vec<String> {
    name.split('_')
        .filter(|t| !t.is_empty())
        .map(|t| match t {
            "zero" => "0".to_string(),
            "one" => "1".to_string(),
            "two" => "2".to_string(),
            "three" => "3".to_string(),
            "four" => "4".to_string(),
            "five" => "5".to_string(),
            "six" => "6".to_string(),
            "seven" => "7".to_string(),
            "eight" => "8".to_string(),
            "nine" => "9".to_string(),
            "ten" => "10".to_string(),
            _ => t.to_string(),
        })
        .collect()
}

fn dice_similarity(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let a_set: HashSet<&str> = a.iter().map(String::as_str).collect();
    let b_set: HashSet<&str> = b.iter().map(String::as_str).collect();
    let overlap = a_set.intersection(&b_set).count() as f64;
    (2.0 * overlap) / ((a_set.len() + b_set.len()) as f64)
}

fn char_bigram_dice(a: &str, b: &str) -> f64 {
    let a_norm: String = a.chars().filter(|c| *c != '_').collect();
    let b_norm: String = b.chars().filter(|c| *c != '_').collect();
    let a_bigrams = bigrams(&a_norm);
    let b_bigrams = bigrams(&b_norm);
    if a_bigrams.is_empty() || b_bigrams.is_empty() {
        return 0.0;
    }
    let a_set: HashSet<&str> = a_bigrams.iter().map(String::as_str).collect();
    let b_set: HashSet<&str> = b_bigrams.iter().map(String::as_str).collect();
    let overlap = a_set.intersection(&b_set).count() as f64;
    (2.0 * overlap) / ((a_set.len() + b_set.len()) as f64)
}

fn bigrams(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(chars.len() - 1);
    for i in 0..(chars.len() - 1) {
        out.push(format!("{}{}", chars[i], chars[i + 1]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        canonicalize_predicate_atom, canonicalize_setup_action_atom, dedupe_canonical_predicates,
        expand_array_eq_predicate, expand_object_containing_predicate,
        expand_object_literal_eq_predicate, is_ignorable_counter_setup,
        is_ignorable_presence_scaffold, is_redundant_contains_with_regex,
        is_redundant_derived_object_field_predicate, is_redundant_derived_presence_predicate,
        is_redundant_ground_presence_predicate, is_stricter_predicate, is_tautological_predicate,
        lhs_equivalent_for_predicate_pair, normalize_predicate_expr,
        predicate_atoms_equivalent_with_call_arg_flex, predicates_conflicting_presence_semantics,
        predicates_same_shape_value_diff,
    };
    use crate::ir::{Predicate, PredicateAtom, SetupActionAtom, SourceSpan};
    use std::path::PathBuf;

    fn pred(atom: PredicateAtom) -> Predicate {
        Predicate {
            atom,
            span: SourceSpan {
                file: PathBuf::from("test.ts"),
                line: 1,
                col: 1,
            },
        }
    }

    #[test]
    fn normalize_expr_collapses_get_and_then_to_field_access() {
        let normalized =
            normalize_predicate_expr(r#"snapshot.get("timeout").and_then(|v| v.as_i64())"#);
        assert_eq!(
            normalized,
            "getexpansiondelegationtelemetrysnapshotfortests().timeout"
        );
    }

    #[test]
    fn normalize_expr_preserves_nested_and_then_get_paths() {
        let normalized = normalize_predicate_expr(
            r#"result.details.get("observability").and_then(|v|v.get("decisionPath")).and_then(|v|v.get("policyAction")).and_then(Value::as_str)"#,
        );
        assert_eq!(
            normalized,
            "result.details.observability.decisionpath.policyaction"
        );
    }

    #[test]
    fn canonicalize_starts_with_bool_assertion_to_regex_match() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: r#"grant.grant_id.starts_with("grant")"#.to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "matches_regex");
        assert_eq!(canonical.lhs, "grant.grantid");
        assert_eq!(canonical.rhs, "/^grant/");
    }

    #[test]
    fn canonicalize_ends_with_bool_assertion_to_regex_match() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: r#"snippet.ends_with("...")"#.to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "matches_regex");
        assert_eq!(canonical.lhs, "snippet");
        assert_eq!(canonical.rhs, "/...$/");
    }

    #[test]
    fn canonicalize_issomeand_startswith_bool_assertion_to_regex_match() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: r#"result.createdsummaryid.issomeand(|id|id.startswith("sum"))"#.to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "matches_regex");
        assert_eq!(canonical.lhs, "result.createdsummaryid");
        assert_eq!(canonical.rhs, "/^sum/");
    }

    #[test]
    fn canonicalize_matches_regex_rhs_unescapes_literal_dots() {
        let atom = PredicateAtom {
            kind: "matches_regex".to_string(),
            lhs: "snippet".to_string(),
            rhs: "/\\.\\.\\.$/".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.rhs, "/...$/");
    }

    #[test]
    fn canonicalize_matches_regex_rhs_collapses_dot_star_to_dot() {
        let atom = PredicateAtom {
            kind: "matches_regex".to_string(),
            lhs: "error".to_string(),
            rhs: "/authorizationfailed.*expired/i".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.rhs, "/authorizationfailed.expired/i");
    }

    #[test]
    fn canonicalize_not_contains_rhs_unwraps_rust_raw_fragment_literal() {
        let atom = PredicateAtom {
            kind: "not_contains".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: r##"r#"{"type":"text""#"##.to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.rhs, "\"{\\\"type\\\":\\\"text\\\"\"");

        let atom_escaped = PredicateAtom {
            kind: "not_contains".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: "r#\\\"{\\\"type\\\":\\\"text\\\"\\\"#".to_string(),
        };
        let canonical_escaped = canonicalize_predicate_atom(atom_escaped);
        assert_eq!(canonical_escaped.rhs, "\"{\\\"type\\\":\\\"text\\\"\"");
    }

    #[test]
    fn normalize_expr_collapses_double_call_index_for_first_arg() {
        let normalized = normalize_predicate_expr("mockExpand.calls[0][0].tokenCap");
        assert_eq!(normalized, "expandcalls[0].tokencap");
    }

    #[test]
    fn normalize_expr_keeps_mock_target_for_call_metadata() {
        assert_eq!(
            normalize_predicate_expr("mockRetrieval.grep.calls.len()"),
            "grepcalls.len()"
        );
        assert_eq!(
            normalize_predicate_expr("mockRetrieval.grep.calls[0].conversationId"),
            "grepcalls[0].conversationid"
        );
    }

    #[test]
    fn canonicalize_bool_comparison_in_lhs() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "retrieval.expandcalls.len()==0".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "eq");
        assert_eq!(canonical.lhs, "expandcalls.len()");
        assert_eq!(canonical.rhs, "0");
    }

    #[test]
    fn normalize_expr_maps_snapshot_alias_and_action_enum() {
        assert_eq!(
            normalize_predicate_expr("snapshot.timeout"),
            "getexpansiondelegationtelemetrysnapshotfortests().timeout"
        );
        assert_eq!(
            normalize_predicate_expr("LcmExpansionRoutingActionExpandShallow"),
            "\"expandshallow\""
        );
        assert_eq!(
            normalize_predicate_expr("LcmExpansionTokenRiskLevelModerate"),
            "\"moderate\""
        );
    }

    #[test]
    fn normalize_expr_handles_calls_alias_and_calls_len_function_form() {
        assert_eq!(normalize_predicate_expr("calls.len()"), "expandcalls.len()");
        assert_eq!(
            normalize_predicate_expr("calls[0].tokenCap"),
            "expandcalls[0].tokencap"
        );
        assert_eq!(
            normalize_predicate_expr("completecalls().len()"),
            "expandcalls.len()"
        );
        assert_eq!(
            normalize_predicate_expr("expandCalls.load(Ordering::SeqCst)"),
            "expandcalls.len()"
        );
        assert_eq!(
            normalize_predicate_expr("summarizeTextCalls.length"),
            "expandcalls.len()"
        );
    }

    #[test]
    fn canonicalize_expect_any_equality_to_presence() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "spycalls[0].args[0]".to_string(),
            rhs: "expect.any(number)".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "is_present");
        assert_eq!(canonical.lhs, "spycalls[0].args[0]");
        assert!(canonical.rhs.is_empty());
    }

    #[test]
    fn stricter_presence_eq_literal_is_detected() {
        let ground = PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "value".to_string(),
            rhs: String::new(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "value".to_string(),
            rhs: "42".to_string(),
        };
        assert!(is_stricter_predicate(&ground, &derived));
    }

    #[test]
    fn stricter_presence_from_refined_field_predicate_is_detected() {
        let ground = PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "result.summary".to_string(),
            rhs: String::new(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "result.summary.kind".to_string(),
            rhs: "\"leaf\"".to_string(),
        };
        assert!(is_stricter_predicate(&ground, &derived));
    }

    #[test]
    fn redundant_ground_presence_is_detected_for_same_lhs() {
        let ground_predicates = [
            pred(PredicateAtom {
                kind: "is_present".to_string(),
                lhs: "conversation".to_string(),
                rhs: String::new(),
            }),
            pred(PredicateAtom {
                kind: "eq".to_string(),
                lhs: "conversation.id".to_string(),
                rhs: "42".to_string(),
            }),
        ];
        let atoms = vec![
            (ground_predicates[0].atom.clone(), &ground_predicates[0]),
            (ground_predicates[1].atom.clone(), &ground_predicates[1]),
        ];
        assert!(is_redundant_ground_presence_predicate(
            0,
            &atoms[0].0,
            &atoms
        ));
    }

    #[test]
    fn ground_presence_is_not_redundant_without_refinement() {
        let ground_predicates = [pred(PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "conversation".to_string(),
            rhs: String::new(),
        })];
        let atoms = vec![(ground_predicates[0].atom.clone(), &ground_predicates[0])];
        assert!(!is_redundant_ground_presence_predicate(
            0,
            &atoms[0].0,
            &atoms
        ));
    }

    #[test]
    fn redundant_derived_presence_is_detected_for_same_lhs() {
        let derived_predicates = [
            pred(PredicateAtom {
                kind: "is_present".to_string(),
                lhs: "conversation".to_string(),
                rhs: String::new(),
            }),
            pred(PredicateAtom {
                kind: "eq".to_string(),
                lhs: "conversation.id".to_string(),
                rhs: "42".to_string(),
            }),
        ];
        let atoms = vec![
            (derived_predicates[0].atom.clone(), &derived_predicates[0]),
            (derived_predicates[1].atom.clone(), &derived_predicates[1]),
        ];
        assert!(is_redundant_derived_presence_predicate(
            0,
            &atoms[0].0,
            &atoms
        ));
    }

    #[test]
    fn derived_presence_is_not_redundant_without_refinement() {
        let derived_predicates = [pred(PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "conversation".to_string(),
            rhs: String::new(),
        })];
        let atoms = vec![(derived_predicates[0].atom.clone(), &derived_predicates[0])];
        assert!(!is_redundant_derived_presence_predicate(
            0,
            &atoms[0].0,
            &atoms
        ));
    }

    #[test]
    fn ignorable_presence_scaffold_matches_conversation_presence() {
        let atom = PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "conversation".to_string(),
            rhs: String::new(),
        };
        assert!(is_ignorable_presence_scaffold(&atom));

        let raw = PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "rawmessage".to_string(),
            rhs: String::new(),
        };
        assert!(is_ignorable_presence_scaffold(&raw));

        let non_scaffold = PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "createdsummary".to_string(),
            rhs: String::new(),
        };
        assert!(!is_ignorable_presence_scaffold(&non_scaffold));
    }

    #[test]
    fn redundant_derived_object_field_predicate_is_detected_from_root_object_eq() {
        let derived_predicates = [
            pred(PredicateAtom {
                kind: "eq".to_string(),
                lhs: "grepcalls[0]".to_string(),
                rhs: "grepinput{query:\"q\",since:none,}".to_string(),
            }),
            pred(PredicateAtom {
                kind: "is_absent".to_string(),
                lhs: "grepcalls[0].since".to_string(),
                rhs: String::new(),
            }),
        ];
        let atoms = vec![
            (derived_predicates[0].atom.clone(), &derived_predicates[0]),
            (derived_predicates[1].atom.clone(), &derived_predicates[1]),
        ];
        assert!(is_redundant_derived_object_field_predicate(
            1,
            &atoms[1].0,
            &atoms
        ));
    }

    #[test]
    fn derived_object_field_predicate_not_redundant_without_root_object_eq() {
        let derived_predicates = [pred(PredicateAtom {
            kind: "is_absent".to_string(),
            lhs: "grepcalls[0].since".to_string(),
            rhs: String::new(),
        })];
        let atoms = vec![(derived_predicates[0].atom.clone(), &derived_predicates[0])];
        assert!(!is_redundant_derived_object_field_predicate(
            0,
            &atoms[0].0,
            &atoms
        ));
    }

    #[test]
    fn redundant_contains_with_regex_is_detected() {
        let derived_predicates = [
            pred(PredicateAtom {
                kind: "matches_regex".to_string(),
                lhs: "firstsourcetext".to_string(),
                rhs: "/^\\[/".to_string(),
            }),
            pred(PredicateAtom {
                kind: "contains".to_string(),
                lhs: "firstsourcetext".to_string(),
                rhs: "\"utc-\"".to_string(),
            }),
        ];
        let atoms = vec![
            (derived_predicates[0].atom.clone(), &derived_predicates[0]),
            (derived_predicates[1].atom.clone(), &derived_predicates[1]),
        ];
        assert!(is_redundant_contains_with_regex(1, &atoms[1].0, &atoms));
    }

    #[test]
    fn contains_without_regex_is_not_redundant() {
        let derived_predicates = [pred(PredicateAtom {
            kind: "contains".to_string(),
            lhs: "firstsourcetext".to_string(),
            rhs: "\"utc-\"".to_string(),
        })];
        let atoms = vec![(derived_predicates[0].atom.clone(), &derived_predicates[0])];
        assert!(!is_redundant_contains_with_regex(0, &atoms[0].0, &atoms));
    }

    #[test]
    fn predicates_same_shape_value_diff_detects_rhs_mismatch() {
        let ground = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query(\"tok:tok\")".to_string(),
            rhs: "tok:tok\"\"tok".to_string(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query(\"tok:tok\")".to_string(),
            rhs: "tok:tok".to_string(),
        };
        assert!(predicates_same_shape_value_diff(&ground, &derived));
    }

    #[test]
    fn predicates_same_shape_value_diff_requires_same_kind_and_lhs() {
        let ground = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls.len()".to_string(),
            rhs: "1".to_string(),
        };
        let derived = PredicateAtom {
            kind: "gte".to_string(),
            lhs: "expandcalls.len()".to_string(),
            rhs: "1".to_string(),
        };
        assert!(!predicates_same_shape_value_diff(&ground, &derived));
    }

    #[test]
    fn predicates_conflicting_presence_semantics_detects_absent_vs_value() {
        let ground = PredicateAtom {
            kind: "is_absent".to_string(),
            lhs: "options.reasoning".to_string(),
            rhs: String::new(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "options.reasoning".to_string(),
            rhs: "\"low\"".to_string(),
        };
        assert!(predicates_conflicting_presence_semantics(&ground, &derived));
    }

    #[test]
    fn lhs_equivalent_for_predicate_pair_matches_args_flex_paths() {
        let ground = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls[0].args[0].summaryid".to_string(),
            rhs: "\"suma\"".to_string(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls[0].summaryid".to_string(),
            rhs: "\"suma\"".to_string(),
        };
        assert!(lhs_equivalent_for_predicate_pair(&ground, &derived));
    }

    #[test]
    fn normalize_expr_maps_gateway_count_aliases() {
        assert_eq!(
            normalize_predicate_expr("callGatewayCount"),
            "expandcalls.len()"
        );
        assert_eq!(normalize_predicate_expr("callCount"), "expandcalls.len()");
    }

    #[test]
    fn normalize_expr_maps_mock_expand_aliases_and_result_re() {
        assert_eq!(
            normalize_predicate_expr("mockExpandCalls.len()"),
            "expandcalls.len()"
        );
        assert_eq!(
            normalize_predicate_expr("completeMockCalls.len()"),
            "expandcalls.len()"
        );
        assert_eq!(normalize_predicate_expr("r1.re"), "result.re");
        assert_eq!(normalize_predicate_expr("Vec::<AgentMessage>::new()"), "[]");
    }

    #[test]
    fn normalize_expr_unwraps_some_and_trailing_commas() {
        assert_eq!(
            normalize_predicate_expr("detectBroadTimeRangeIndicator(Some({ query: \"x\" })),"),
            "detectbroadtimerangeindicator({ query: \"x\" })"
        );
        assert_eq!(
            normalize_predicate_expr(
                "(engine.getSummaryStore().getContextItems(conversation.conversationId)).length,"
            ),
            "engine.getsummarystore().getcontextitems(conversation.conversationid).len()"
        );
        assert_eq!(
            normalize_predicate_expr("file.storageUri"),
            "result.file.storageuri"
        );
        assert_eq!(
            normalize_predicate_expr("newTime.to_rfc3339("),
            "newtime.toiso()"
        );
        assert_eq!(
            normalize_predicate_expr("result.messages.first().map(|row|row.created_at.to_iso())"),
            "messages[0].createdat.toiso()"
        );
        assert_eq!(
            normalize_predicate_expr("result.summaries.last().map(|row|row.created_at.to_iso())"),
            "result.summaries[result.summaries.len()-1].createdat.toiso()"
        );
        assert_eq!(
            normalize_predicate_expr(
                "contextItems.iter().all(|item|matches!(item.itemType,SieveLcmStore::SummaryStore::ContextItemType::Message))"
            ),
            "contextitems.every((item)=>item.itemtype===\"message\")"
        );
        assert_eq!(
            normalize_predicate_expr("messages[0].createdAt.toIso()))"),
            "messages[0].createdat.toiso()"
        );
        assert_eq!(
            normalize_predicate_expr("`turn0${\"x\".repeat(396)}`"),
            "fmt(turn0|\"x\".repeat(396)|)"
        );
        assert_eq!(
            normalize_predicate_expr("format!(\"turn0{}\", \"x\".repeat(396))"),
            "fmt(turn0|\"x\".repeat(396)|)"
        );
        assert_eq!(
            normalize_predicate_expr(
                "format!(\\\".openclaw/lcm-files/{}/\\\",conversation.conversationid)"
            ),
            "fmt(.openclaw/lcm-files/|conversation.conversationid|/)"
        );
        assert_eq!(
            normalize_predicate_expr("valueString(format!(\"turn0{}\", \"x\".repeat(396)))"),
            "fmt(turn0|\"x\".repeat(396)|)"
        );
        assert_eq!(
            normalize_predicate_expr("format!(\"message{i}\")"),
            "fmt(message|i|)"
        );
    }

    #[test]
    fn normalize_expr_canonicalizes_detect_multihop_arg_forms() {
        assert_eq!(
            normalize_predicate_expr(
                "detectMultiHopIndicator(Some(\"normal\"), Some(expansionRoutingThresholds.multiHopDepthThreshold), 1,)"
            ),
            "detectmultihopindicator({query:\"normal\",requestedmaxdepth:expansionroutingthresholds.multihopdepththreshold,candidatesummarycount:1,})"
        );
    }

    #[test]
    fn normalize_expr_canonicalizes_scenario_matrix_aliases() {
        assert_eq!(
            normalize_predicate_expr("decision.triggers[scenario.expectedTrigger], scenario.name"),
            "observed"
        );
        assert_eq!(
            normalize_predicate_expr("scenario.expectedAction"),
            "expectedaction"
        );
    }

    #[test]
    fn normalize_expr_canonicalizes_extension_from_name_or_mime_option_args() {
        assert_eq!(
            normalize_predicate_expr(
                "extensionFromNameOrMime(Some(\"report.csv\"), Some(\"text/plain\"))"
            ),
            "extensionfromnameormime(\"report.csv\",\"text/plain\")"
        );
        assert_eq!(
            normalize_predicate_expr("extensionFromNameOrMime(None, Some(\"application/json\"))"),
            "extensionfromnameormime(none,\"application/json\")"
        );
    }

    #[test]
    fn canonicalize_quoted_string_literals_normalizes_escape_variants() {
        let atom = PredicateAtom {
            kind: "contains".to_string(),
            lhs: "diagnostics".to_string(),
            rhs: "'\\\"type\\\":\\\"tooluse\\\"'".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.rhs, "\"\\\"type\\\":\\\"tooluse\\\"\"");
    }

    #[test]
    fn normalize_expr_unifies_ts_and_rust_map_projection_forms() {
        assert_eq!(
            normalize_predicate_expr("stored.map((message)=>message.content)"),
            "stored.mapfield(content)"
        );
        assert_eq!(
            normalize_predicate_expr(
                "stored.iter().map(|message|message.content).collect<vec<string>>()"
            ),
            "stored.mapfield(content)"
        );
        assert_eq!(
            normalize_predicate_expr("msgs.iter().map(|row|row.messageId).collect<Vec<i64>>()"),
            "msgs.mapfield(messageid)"
        );
        assert_eq!(
            normalize_predicate_expr("extractMessageText(lastMsgContent)"),
            "lastagentmessage"
        );
    }

    #[test]
    fn normalize_expr_unifies_date_and_json_field_access_forms() {
        assert_eq!(
            normalize_predicate_expr("newDate(leafAEarliest).getTime()"),
            "parsedatetime(leafaearliest)"
        );
        assert_eq!(
            normalize_predicate_expr("leafPart[\"createdSummaryId\"].isString()"),
            "leafpart.createdsummaryid.isstring()"
        );
    }

    #[test]
    fn canonicalize_some_name_projection_to_contains() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "summaryColumns.some((column)=>column.name===\"depth\")".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "contains");
        assert_eq!(canonical.lhs, "summarycolumns");
        assert_eq!(canonical.rhs, "\"depth\"");
    }

    #[test]
    fn canonicalize_type_checks_to_presence() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "leafPart[\"tokensBefore\"].isNumber()".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "is_present");
        assert_eq!(canonical.lhs, "leafpart.tokensbefore");
        assert!(canonical.rhs.is_empty());
    }

    #[test]
    fn normalize_expr_maps_lcm_integration_aliases() {
        assert_eq!(normalize_predicate_expr("normalCallCount"), "normalcalls");
        assert_eq!(
            normalize_predicate_expr("aggressiveCallCount"),
            "aggressivecalls"
        );
        assert_eq!(
            normalize_predicate_expr("normalMaxTokens"),
            "expandcalls[0].maxtokens"
        );
        assert_eq!(
            normalize_predicate_expr("aggressiveMaxTokens"),
            "expandcalls[1].maxtokens"
        );
        assert_eq!(
            normalize_predicate_expr("CompactionLevelAggressive"),
            "\"aggressive\""
        );
        assert_eq!(
            normalize_predicate_expr("summarizeCalls[0]?.options?.depth"),
            "first.depth"
        );
        assert_eq!(
            normalize_predicate_expr("first_source_normalized"),
            "firstsourcetext"
        );
    }

    #[test]
    fn canonicalize_condensed_count_and_depth_patterns() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "condensedSummaries.some((summary)=>summary.depth===2)".to_string(),
            rhs: "false".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.lhs, "depth2exists");
        assert_eq!(canonical.kind, "eq");
        assert_eq!(canonical.rhs, "false");

        let atom2 = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sumStore.summaries.filter((summary)=>summary.kind===\"condensed\").length"
                .to_string(),
            rhs: "0".to_string(),
        };
        let canonical2 = canonicalize_predicate_atom(atom2);
        assert_eq!(canonical2.lhs, "condensedcount");
        assert_eq!(canonical2.kind, "is_absent");
        assert!(canonical2.rhs.is_empty());
    }

    #[test]
    fn canonicalize_summarizecalls_scalar_to_len_form() {
        let atom = PredicateAtom {
            kind: "gte".to_string(),
            lhs: "summarizeCalls".to_string(),
            rhs: "1".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.lhs, "summarizecalls.len()");
        assert_eq!(canonical.kind, "gte");
        assert_eq!(canonical.rhs, "1");
    }

    #[test]
    fn normalize_expr_avoids_double_parentdepth_alias_and_maps_live_rhs() {
        assert_eq!(
            normalize_predicate_expr("distinctParentDepths.len()"),
            "distinctparentdepths.len()"
        );
        assert_eq!(normalize_predicate_expr("live"), "livemessages");
    }

    #[test]
    fn canonicalize_sanitize_rhs_unescapes_quote_variants() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query(\"\")".to_string(),
            rhs: "\"\\\"\\\"\"".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.rhs, "");
    }

    #[test]
    fn canonicalize_sanitize_query_uses_token_skeletons() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query(\"agent:foobar\")".to_string(),
            rhs: "\"agent:foo\\\"\\\"bar\"".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.lhs, "sanitizefts5query(\"tok:tok\")");
        assert_eq!(canonical.rhs, "tok:tok\"\"tok");
    }

    #[test]
    fn canonicalize_sanitize_query_lhs_unifies_quote_forms_and_whitespace_escapes() {
        let quoted = canonicalize_predicate_atom(PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query('tok\"tok\"')".to_string(),
            rhs: "\"tok\\\"\\\"tok\"".to_string(),
        });
        let escaped = canonicalize_predicate_atom(PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query(\"tok\\\"tok\\\"\")".to_string(),
            rhs: "\"tok\\\"\\\"tok\"".to_string(),
        });
        assert_eq!(quoted.lhs, escaped.lhs);
        assert_eq!(quoted.lhs, "sanitizefts5query(\"tok\\\"tok\\\"\")");

        let whitespace = canonicalize_predicate_atom(PredicateAtom {
            kind: "eq".to_string(),
            lhs: "sanitizefts5query(\"   \\n\\t  \")".to_string(),
            rhs: "\"\"".to_string(),
        });
        assert_eq!(whitespace.lhs, "sanitizefts5query(\"\")");
    }

    #[test]
    fn normalize_expr_maps_round_aliases_and_summary_count_aliases() {
        assert_eq!(
            normalize_predicate_expr("roundOne.actionTaken"),
            "round1.actiontaken"
        );
        assert_eq!(
            normalize_predicate_expr("allSummaries.length"),
            "sumstore.summaries.len()"
        );
        assert_eq!(
            normalize_predicate_expr("leaf.len()"),
            "leafsummaries.len()"
        );
        assert_eq!(
            normalize_predicate_expr("summary.content"),
            "result.summary.content"
        );
        assert_eq!(
            normalize_predicate_expr("DelegatedPassStatus::Ok"),
            "\"ok\""
        );
        assert_eq!(
            normalize_predicate_expr("DelegatedPassStatus::Error"),
            "\"error\""
        );
        assert_eq!(
            normalize_predicate_expr("metadata.createdSummaryIds"),
            "createdsummaryids"
        );
        assert_eq!(
            normalize_predicate_expr("describeResult.summary.content"),
            "result.summary.content"
        );
        assert_eq!(normalize_predicate_expr("grant.expires_at"), "expiresatms");
        assert_eq!(normalize_predicate_expr("file_id"), "fileidmatch");
        assert_eq!(normalize_predicate_expr("content"), "messages[0].content");
        assert_eq!(normalize_predicate_expr("err"), "error");
        assert_eq!(normalize_predicate_expr("last"), "lastagentmessage");
        assert_eq!(normalize_predicate_expr("firstSource"), "firstsourcetext");
        assert_eq!(
            normalize_predicate_expr("h.convStore.getMessageCount(conversation.conversationId)"),
            "engine.getconversationstore().getmessagecount(conversation.conversationid)"
        );
        assert_eq!(
            normalize_predicate_expr("h.sumStore.getContextItems(conversation.conversationId)"),
            "engine.getsummarystore().getcontextitems(conversation.conversationid)"
        );
    }

    #[test]
    fn canonicalize_len_nonzero_comparisons_to_gte_one() {
        let atom = PredicateAtom {
            kind: "neq".to_string(),
            lhs: "parents.len()".to_string(),
            rhs: "0".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "is_present");
        assert_eq!(canonical.lhs, "parents");
        assert!(canonical.rhs.is_empty());
    }

    #[test]
    fn canonicalize_parents_leaf_link_patterns() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs:
                "parents.iter().any(|parent|leaf.iter().any(|row|row.summaryid==parent.summaryid))"
                    .to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.lhs, "parentsleafsummarylink");
    }

    #[test]
    fn canonicalize_count_presence_absence() {
        let atom = PredicateAtom {
            kind: "gte".to_string(),
            lhs: "condensedCount".to_string(),
            rhs: "1".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "is_present");
        assert_eq!(canonical.lhs, "condensedcount");
        assert!(canonical.rhs.is_empty());

        let atom2 = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "condensedCount".to_string(),
            rhs: "0".to_string(),
        };
        let canonical2 = canonicalize_predicate_atom(atom2);
        assert_eq!(canonical2.kind, "is_absent");
        assert_eq!(canonical2.lhs, "condensedcount");
        assert!(canonical2.rhs.is_empty());
    }

    #[test]
    fn normalize_expr_preserves_assistant_literal() {
        assert_eq!(normalize_predicate_expr(r#""assistant""#), r#""assistant""#);
    }

    #[test]
    fn canonicalize_matches_message_role_to_literal_eq() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "matches!(stored[0].role, MessageRole::Assistant)".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "eq");
        assert_eq!(canonical.lhs, "messages[0].role");
        assert_eq!(canonical.rhs, r#""assistant""#);
    }

    #[test]
    fn canonicalize_matches_message_part_type_to_literal_eq() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "matches!(parts[0].partType, MessagePartType::ToolResult)".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "eq");
        assert_eq!(canonical.lhs, "parts[0].parttype");
        assert_eq!(canonical.rhs, r#""toolresult""#);
    }

    #[test]
    fn canonicalize_delegated_session_key_presence_to_non_empty_string_check() {
        let atom = PredicateAtom {
            kind: "neq".to_string(),
            lhs: "delegatedSessionKey.len()".to_string(),
            rhs: "0".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "neq");
        assert_eq!(canonical.lhs, "delegatedsessionkey");
        assert_eq!(canonical.rhs, r#""""#);
    }

    #[test]
    fn canonicalize_bool_comparison_for_delegated_session_key_len() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "delegatedSessionKey.len() != 0".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "neq");
        assert_eq!(canonical.lhs, "delegatedsessionkey");
        assert_eq!(canonical.rhs, r#""""#);
    }

    #[test]
    fn canonicalize_small_abs_diff_to_equality() {
        let atom = PredicateAtom {
            kind: "lt".to_string(),
            lhs: "moderateRatio-expansionRoutingThresholds.moderateTokenRiskRatio.abs()"
                .to_string(),
            rhs: "1e-8".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "eq");
        assert_eq!(canonical.lhs, "moderate.ratio");
        assert_eq!(
            canonical.rhs,
            "expansionroutingthresholds.moderatetokenriskratio"
        );
    }

    #[test]
    fn canonicalize_json_string_literals_with_stable_key_order() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: "\"{\\\"status\\\":\\\"ok\\\",\\\"count\\\":2}\"".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(
            canonical.rhs,
            "\"{\\\"count\\\":2,\\\"status\\\":\\\"ok\\\"}\""
        );
    }

    #[test]
    fn canonicalize_unwraps_quoted_object_containing_matcher_strings() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "compactspycalls[0].args[0]".to_string(),
            rhs: "\"expect.objectContaining({sessionId,tokenBudget:4096,compactionTarget:\\\"threshold\\\",})\"".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(
            canonical.rhs,
            "expect.objectcontaining({sessionid,tokenbudget:4096,compactiontarget:\"threshold\",})"
        );
    }

    #[test]
    fn canonicalize_does_not_unwrap_regular_quoted_strings() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "message.content".to_string(),
            rhs: "\"expect.objectContaining is not used here\"".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(
            canonical.rhs,
            "\"expect.objectcontaining is not used here\""
        );
    }

    #[test]
    fn expand_object_containing_predicate_to_field_atoms() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls[0].args[0]".to_string(),
            rhs: "expect.objectcontaining({summaryid:\"suma\",tokencap:120,})".to_string(),
        };
        let expanded = expand_object_containing_predicate(&atom).expect("expanded");
        assert!(expanded.iter().any(|a| {
            a.kind == "eq" && a.lhs == "expandcalls[0].args[0].summaryid" && a.rhs == "\"suma\""
        }));
        assert!(expanded.iter().any(|a| a.kind == "eq"
            && a.lhs == "expandcalls[0].args[0].tokencap"
            && a.rhs == "120"));
    }

    #[test]
    fn expand_object_containing_allows_shorthand_fields() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "compactspycalls[0].args[0]".to_string(),
            rhs: "expect.objectcontaining({sessionid,tokenbudget:4096,})".to_string(),
        };
        let expanded = expand_object_containing_predicate(&atom).expect("expanded");
        assert!(expanded.iter().any(|a| a.kind == "eq"
            && a.lhs == "compactspycalls[0].args[0].sessionid"
            && a.rhs == "sessionid"));
        assert!(expanded.iter().any(|a| a.kind == "eq"
            && a.lhs == "compactspycalls[0].args[0].tokenbudget"
            && a.rhs == "4096"));
    }

    #[test]
    fn expand_array_eq_predicate_to_len_and_index_atoms() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "metadata.createdsummaryids".to_string(),
            rhs: "[\"sumnew\",\"sumold\"]".to_string(),
        };
        let expanded = expand_array_eq_predicate(&atom).expect("expanded");
        assert!(expanded.iter().any(|a| {
            a.kind == "eq" && a.lhs == "metadata.createdsummaryids.len()" && a.rhs == "2"
        }));
        assert!(expanded.iter().any(|a| {
            a.kind == "eq" && a.lhs == "metadata.createdsummaryids[0]" && a.rhs == "\"sumnew\""
        }));
        assert!(expanded.iter().any(|a| {
            a.kind == "eq" && a.lhs == "metadata.createdsummaryids[1]" && a.rhs == "\"sumold\""
        }));
    }

    #[test]
    fn expand_array_eq_predicate_maps_expandorder_to_expandcalls_summaryid() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandorder".to_string(),
            rhs: "[\"sumnew\",\"sumold\"]".to_string(),
        };
        let expanded = expand_array_eq_predicate(&atom).expect("expanded");
        assert!(
            expanded
                .iter()
                .any(|a| a.kind == "eq" && a.lhs == "expandcalls.len()" && a.rhs == "2")
        );
        assert!(expanded.iter().any(|a| {
            a.kind == "eq" && a.lhs == "expandcalls[0].summaryid" && a.rhs == "\"sumnew\""
        }));
        assert!(expanded.iter().any(|a| {
            a.kind == "eq" && a.lhs == "expandcalls[1].summaryid" && a.rhs == "\"sumold\""
        }));
    }

    #[test]
    fn expand_object_literal_eq_predicate_to_nested_field_atoms() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "result.details.observability".to_string(),
            rhs: "{decisionpath:{policyaction:\"delegatetraversal\",executionpath:\"direct\",},}"
                .to_string(),
        };
        let expanded = expand_object_literal_eq_predicate(&atom).expect("expanded");
        assert!(expanded.iter().any(|a| {
            a.kind == "eq"
                && a.lhs == "result.details.observability.decisionpath.policyaction"
                && a.rhs == "\"delegatetraversal\""
        }));
        assert!(expanded.iter().any(|a| {
            a.kind == "eq"
                && a.lhs == "result.details.observability.decisionpath.executionpath"
                && a.rhs == "\"direct\""
        }));
    }

    #[test]
    fn predicate_atom_equivalence_allows_args0_segment_flex() {
        let ground = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls[0].args[0].summaryid".to_string(),
            rhs: "\"suma\"".to_string(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "expandcalls[0].summaryid".to_string(),
            rhs: "\"suma\"".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn predicate_atom_equivalence_ignores_outer_lhs_parentheses() {
        let ground = PredicateAtom {
            kind: "gt".to_string(),
            lhs: "(metadata.tokensbefore)".to_string(),
            rhs: "(metadata.tokensafter)".to_string(),
        };
        let derived = PredicateAtom {
            kind: "gt".to_string(),
            lhs: "metadata.tokensbefore".to_string(),
            rhs: "metadata.tokensafter".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn predicate_atom_equivalence_matches_not_contains_raw_and_escaped_fragments() {
        let ground = canonicalize_predicate_atom(PredicateAtom {
            kind: "not_contains".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: "\"{\\\"type\\\":\\\"text\\\"\"".to_string(),
        });
        let derived = canonicalize_predicate_atom(PredicateAtom {
            kind: "not_contains".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: r##"r#"{"type":"text""#"##.to_string(),
        });
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn predicate_atom_equivalence_matches_raw_fragment_rhs_without_pre_canonicalization() {
        let ground = PredicateAtom {
            kind: "not_contains".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: "\"{\\\"type\\\":\\\"text\\\"\"".to_string(),
        };
        let derived = PredicateAtom {
            kind: "not_contains".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: r##"r#"{"type":"text""#"##.to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn predicate_atom_equivalence_allows_result_prefix_and_count_alias() {
        let ground = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "result.file.storageuri".to_string(),
            rhs: "\"/tmp/x\"".to_string(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "file.storageuri".to_string(),
            rhs: "\"/tmp/x\"".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));

        let ground2 = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "engine.getconversationstore().getmessagecount(conversation.conversationid)"
                .to_string(),
            rhs: "2".to_string(),
        };
        let derived2 = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "count".to_string(),
            rhs: "2".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground2, &derived2
        ));

        let ground3 = PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "condensedcount".to_string(),
            rhs: String::new(),
        };
        let derived3 = PredicateAtom {
            kind: "neq".to_string(),
            lhs: "condensedsummaries.len()".to_string(),
            rhs: "0".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground3, &derived3
        ));
    }

    #[test]
    fn predicate_atom_equivalence_allows_nonzero_count_form_variants() {
        let ground = PredicateAtom {
            kind: "gte".to_string(),
            lhs: "expandcalls.len()".to_string(),
            rhs: "1".to_string(),
        };
        let derived = PredicateAtom {
            kind: "neq".to_string(),
            lhs: "expandcalls.len()".to_string(),
            rhs: "0".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn predicate_atom_equivalence_allows_written_vs_readfilesync_alias() {
        let ground = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "readfilesync(storedfile.storageuri,\"utf8\")".to_string(),
            rhs: "filetext".to_string(),
        };
        let derived = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "written".to_string(),
            rhs: "filetext".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn predicate_atom_equivalence_allows_loop_item_content_alias() {
        let ground = PredicateAtom {
            kind: "contains".to_string(),
            lhs: "lastfour[i].content".to_string(),
            rhs: "fmt(m|6+i|)".to_string(),
        };
        let derived = PredicateAtom {
            kind: "contains".to_string(),
            lhs: "message.content".to_string(),
            rhs: "fmt(m|6+i|)".to_string(),
        };
        assert!(predicate_atoms_equivalent_with_call_arg_flex(
            &ground, &derived
        ));
    }

    #[test]
    fn canonicalize_array_isarray_bool_to_presence() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "Array.isArray(assembledMessage.content)".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "is_present");
        assert_eq!(canonical.lhs, "assembled.messages[1].content");
        assert!(canonical.rhs.is_empty());
    }

    #[test]
    fn normalize_expr_maps_assembled_message_alias_to_indexed_message() {
        assert_eq!(
            normalize_predicate_expr("assembledMessage.content[0].type"),
            "assembled.messages[1].content.asarray()"
        );
        assert_eq!(
            normalize_predicate_expr("valueString(\"persisted message one\")"),
            "\"persisted message one\""
        );
        assert_eq!(
            normalize_predicate_expr("r#\"{\\\"count\\\":2,\\\"status\\\":\\\"ok\\\"}\"#"),
            "\"{\\\"count\\\":2,\\\"status\\\":\\\"ok\\\"}\""
        );
        assert_eq!(
            normalize_predicate_expr("r#\\\"{\\\"type\\\":\\\"text\\\"\\\"#"),
            "\"{\"type\":\"text\"\""
        );
        assert_eq!(
            normalize_predicate_expr(
                "assembled.messages[1].content.as_array().and_then(|a| a.first()).and_then(|b| b.get(\"type\")).and_then(Value::as_str)"
            ),
            "assembled.messages[1].content.asarray()"
        );
    }

    #[test]
    fn canonicalize_expect_string_containing_to_contains() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "result.details.error".to_string(),
            rhs: "expect.stringContaining(\"timedout\")".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "contains");
        assert_eq!(canonical.lhs, "error");
        assert_eq!(canonical.rhs, "\"timedout\"");
    }

    #[test]
    fn canonicalize_contains_with_simple_regex_rhs_to_word_literal() {
        let atom = PredicateAtom {
            kind: "contains".to_string(),
            lhs: "error".to_string(),
            rhs: "/budgetexhausted/i".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "contains");
        assert_eq!(canonical.rhs, "\"budgetexhausted\"");
    }

    #[test]
    fn canonicalize_contains_with_complex_regex_rhs_to_matches_regex() {
        let atom = PredicateAtom {
            kind: "contains".to_string(),
            lhs: "error".to_string(),
            rhs: "/authorizationfailed.expired/i".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "matches_regex");
        assert_eq!(canonical.lhs, "error");
        assert_eq!(canonical.rhs, "/authorizationfailed.expired/i");
    }

    #[test]
    fn canonicalize_does_not_lower_nested_contains_inside_higher_order_expr() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "assembleresult.messages.iter().any(|message|message.content.issomeand(|text|text.contains(\"<summaryid=\"))".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "eq");
        assert_eq!(
            canonical.lhs,
            "assembleresult.messages.iter().any(|message|message.content.issomeand(|text|text.contains(\"<summaryid=\"))"
        );
        assert_eq!(canonical.rhs, "true");
    }

    #[test]
    fn canonicalize_expect_string_matching_regex_to_contains_token() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "result.details.error".to_string(),
            rhs: "expect.stringMatching(/authorizationfailed.expired/i)".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "contains");
        assert_eq!(canonical.lhs, "error");
        assert_eq!(canonical.rhs, "\"authorizationfailed\"");
    }

    #[test]
    fn canonicalize_has_summary_bool_to_condensedcount_presence() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "hasSummary".to_string(),
            rhs: "true".to_string(),
        };
        let canonical = canonicalize_predicate_atom(atom);
        assert_eq!(canonical.kind, "is_present");
        assert_eq!(canonical.lhs, "condensedcount");
        assert!(canonical.rhs.is_empty());
    }

    #[test]
    fn tautological_eq_predicates_are_detected() {
        let atom = PredicateAtom {
            kind: "eq".to_string(),
            lhs: "messages[0].content".to_string(),
            rhs: "messages[0].content".to_string(),
        };
        assert!(is_tautological_predicate(&atom));
    }

    #[test]
    fn canonicalize_setup_action_aliases_counter_targets() {
        let atom = SetupActionAtom {
            kind: "set".to_string(),
            target: "normal_calls".to_string(),
            value: "0_i64".to_string(),
        };
        let canonical = canonicalize_setup_action_atom(atom);
        assert_eq!(canonical.target, "callcount");
        assert_eq!(canonical.value, "0");

        let atom2 = SetupActionAtom {
            kind: "inc".to_string(),
            target: "summarize_calls_ref".to_string(),
            value: "1".to_string(),
        };
        let canonical2 = canonicalize_setup_action_atom(atom2);
        assert_eq!(canonical2.target, "callcount");
        assert_eq!(canonical2.value, "1");

        let atom3 = SetupActionAtom {
            kind: "inc".to_string(),
            target: "count_ref".to_string(),
            value: "1".to_string(),
        };
        let canonical3 = canonicalize_setup_action_atom(atom3);
        assert_eq!(canonical3.target, "callcount");
    }

    #[test]
    fn ignorable_counter_setup_is_detected() {
        let atom = SetupActionAtom {
            kind: "set".to_string(),
            target: "call_count".to_string(),
            value: "0".to_string(),
        };
        assert!(is_ignorable_counter_setup(&atom));

        let atom_inc = SetupActionAtom {
            kind: "inc".to_string(),
            target: "count_ref".to_string(),
            value: "1".to_string(),
        };
        assert!(is_ignorable_counter_setup(&atom_inc));

        let atom2 = SetupActionAtom {
            kind: "set".to_string(),
            target: "candidate_summary_count".to_string(),
            value: "3".to_string(),
        };
        assert!(is_ignorable_counter_setup(&atom2));
    }

    #[test]
    fn dedupe_canonical_predicates_drops_duplicate_atoms() {
        let p1 = pred(PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "leafpart.createdsummaryids".to_string(),
            rhs: String::new(),
        });
        let p2 = pred(PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "leafpart.createdsummaryids".to_string(),
            rhs: String::new(),
        });
        let p3 = pred(PredicateAtom {
            kind: "is_present".to_string(),
            lhs: "condensedpart.createdsummaryids".to_string(),
            rhs: String::new(),
        });
        let deduped = dedupe_canonical_predicates(vec![
            (p1.atom.clone(), &p1),
            (p2.atom.clone(), &p2),
            (p3.atom.clone(), &p3),
        ]);
        assert_eq!(deduped.len(), 2);
        assert!(
            deduped
                .iter()
                .any(|(a, _)| a.lhs == "leafpart.createdsummaryids")
        );
        assert!(
            deduped
                .iter()
                .any(|(a, _)| a.lhs == "condensedpart.createdsummaryids")
        );
    }
}
