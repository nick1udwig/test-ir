use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use regex::Regex;
use walkdir::WalkDir;

use crate::ir::{
    CompileError, NormalizedTestCase, Predicate, PredicateAtom, SetupAction, SetupActionAtom,
    SourceSpan, SuiteIr,
};
use crate::plugins::normalize_name;

pub fn compile(root: &Path) -> Result<SuiteIr> {
    let mut tests = Vec::new();
    let mut compile_errors = Vec::new();

    for file in discover_files(root) {
        let src = std::fs::read_to_string(&file)?;
        let file_stem = normalized_file_stem(&file);
        let case_result = compile_file(&file, &src, &file_stem);
        tests.extend(case_result.0);
        compile_errors.extend(case_result.1);
    }

    Ok(SuiteIr {
        plugin_id: "rust-test".to_string(),
        root: root.to_path_buf(),
        tests,
        compile_errors,
    })
}

fn discover_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".rs") {
            out.push(path.to_path_buf());
        }
    }
    out.sort();
    out
}

fn normalized_file_stem(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let stem = name.strip_suffix(".rs").unwrap_or(name);
    normalize_name(stem)
}

fn compile_file(
    file: &Path,
    src: &str,
    file_stem: &str,
) -> (Vec<NormalizedTestCase>, Vec<CompileError>) {
    let mut tests = Vec::new();
    let mut compile_errors = Vec::new();

    let test_re = Regex::new(
        r#"(?ms)#\s*\[\s*(?:tokio::)?test(?:\s*\([^)]*\))?\s*\]\s*(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*\([^)]*\)\s*\{"#,
    )
    .expect("valid regex");

    for cap in test_re.captures_iter(src) {
        let Some(m) = cap.get(0) else { continue };
        let Some(name_match) = cap.get(1) else {
            continue;
        };
        let raw_name = name_match.as_str().to_string();
        let normalized_name = normalize_name(&raw_name);
        let key = format!("{}::{}", file_stem, normalized_name);

        let open_brace = m.end() - 1;
        let Some(close_brace) = find_matching_brace(src, open_brace) else {
            compile_errors.push(CompileError {
                code: "E_RS_BRACE".to_string(),
                message: format!("failed to parse test body for {}", raw_name),
                span: Some(span_from_offset(file, src, m.start())),
            });
            continue;
        };

        let body_start = open_brace + 1;
        let body = &src[body_start..close_brace];

        let setup_actions = parse_setup_actions(file, src, body, body_start);
        let predicates = parse_predicates(file, src, body, body_start);

        tests.push(NormalizedTestCase {
            key,
            raw_name,
            normalized_name,
            source_span: span_from_offset(file, src, m.start()),
            setup_actions,
            predicates,
        });
    }

    (tests, compile_errors)
}

fn parse_setup_actions(file: &Path, src: &str, body: &str, body_offset: usize) -> Vec<SetupAction> {
    let mut out = Vec::new();

    let re_set = Regex::new(
        r"(?m)^\s*let\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([0-9]+)(?:_[A-Za-z0-9]+)?\s*;",
    )
    .expect("valid regex");
    let re_set_wrapped = Regex::new(
        r"(?m)^\s*let\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*[^;\n]*new\(\s*([0-9]+)(?:_[A-Za-z0-9]+)?\s*\)\s*[^;\n]*;",
    )
    .expect("valid regex");
    let re_inc =
        Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\s*\+=\s*([0-9]+)\s*;").expect("regex");
    let re_inc_wrapped =
        Regex::new(r"(?m)^\s*\*?([A-Za-z_][A-Za-z0-9_]*)[^;\n]*\+=\s*([0-9]+)\s*;").expect("regex");

    for cap in re_set.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "set".to_string(),
                target: cap[1].to_string(),
                value: cap[2].to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }
    for cap in re_set_wrapped.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "set".to_string(),
                target: cap[1].to_string(),
                value: cap[2].to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }
    for cap in re_inc.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "inc".to_string(),
                target: cap[1].to_string(),
                value: cap[2].to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }
    for cap in re_inc_wrapped.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "inc".to_string(),
                target: cap[1].to_string(),
                value: cap[2].to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }

    out.sort_by_key(|a| (a.span.line, a.span.col));
    out.dedup_by(|a, b| a.atom == b.atom && a.span.line == b.span.line && a.span.col == b.span.col);
    out
}

fn parse_predicates(file: &Path, src: &str, body: &str, body_offset: usize) -> Vec<Predicate> {
    let mut out = Vec::new();
    let scalar_bindings = collect_simple_let_scalar_bindings(body);
    out.extend(parse_let_presence_predicates(file, src, body, body_offset));
    out.extend(parse_match_variant_predicates(file, src, body, body_offset));
    out.extend(parse_assert_eq_predicates(
        file,
        src,
        body,
        body_offset,
        &scalar_bindings,
    ));
    out.extend(parse_assert_ne_predicates(
        file,
        src,
        body,
        body_offset,
        &scalar_bindings,
    ));
    out.extend(parse_assert_predicates(
        file,
        src,
        body,
        body_offset,
        &scalar_bindings,
    ));

    out.sort_by_key(|p| (p.span.line, p.span.col));
    out
}

fn parse_let_presence_predicates(
    file: &Path,
    src: &str,
    body: &str,
    body_offset: usize,
) -> Vec<Predicate> {
    let mut out = Vec::new();
    let let_re = Regex::new(r#"(?ms)let\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.+?);"#)
        .expect("valid regex");

    for cap in let_re.captures_iter(body) {
        let Some(all) = cap.get(0) else { continue };
        let name = cap.get(1).map_or("", |m| m.as_str());
        let rhs = cap.get(2).map_or("", |m| m.as_str());

        if name.is_empty() {
            continue;
        }
        if !rhs.contains(".expect(") && !rhs.contains(".unwrap(") {
            continue;
        }
        if !should_emit_presence_for_binding(name, rhs) {
            continue;
        }

        out.push(Predicate {
            atom: PredicateAtom {
                kind: "is_present".to_string(),
                lhs: normalize_expr(name),
                rhs: String::new(),
            },
            span: span_from_offset(file, src, body_offset + all.start()),
        });
    }

    out
}

fn should_emit_presence_for_binding(name: &str, rhs: &str) -> bool {
    let n = normalize_expr(name);
    if n == "leafsummary"
        || n == "storedfile"
        || n == "fileid"
        || n == "fileidmatch"
        || n == "describeresult"
        || n == "createdsummary"
        || n == "condensedpart"
        || n == "leafpart"
    {
        return true;
    }
    n == "conversation"
        && (rhs.contains("get_conversation_by_session_id")
            || rhs.contains("get_or_create_conversation"))
}

fn collect_simple_let_scalar_bindings(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let re =
        Regex::new(r#"(?m)\blet\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;\n]+)\s*;"#).expect("regex");
    for caps in re.captures_iter(body) {
        let Some(name) = caps.get(1) else {
            continue;
        };
        let Some(value) = caps.get(2) else {
            continue;
        };
        let raw = value.as_str().trim();
        if let Some(normalized) = normalize_scalar_binding_value(raw) {
            out.insert(name.as_str().to_string(), normalized);
        }
    }
    out
}

fn normalize_scalar_binding_value(value: &str) -> Option<String> {
    let v = value.trim();
    if is_simple_scalar_literal_expr(v) {
        return Some(v.to_string());
    }
    for suffix in [".to_string()", ".to_owned()"] {
        if let Some(inner) = v.strip_suffix(suffix) {
            let inner = inner.trim();
            if is_simple_scalar_literal_expr(inner) {
                return Some(inner.to_string());
            }
        }
    }
    let re_string_from = Regex::new(r#"^String::from\((.+)\)$"#).expect("regex");
    if let Some(caps) = re_string_from.captures(v) {
        let inner = caps.get(1)?.as_str().trim();
        if is_simple_scalar_literal_expr(inner) {
            return Some(inner.to_string());
        }
    }
    None
}

fn is_simple_scalar_literal_expr(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    if (v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')) {
        return true;
    }
    if v.starts_with("r#\"") && v.ends_with("\"#") {
        return true;
    }
    if matches!(v, "true" | "false" | "None") {
        return true;
    }
    let num_re = Regex::new(r"^-?[0-9][0-9_]*(?:\.[0-9_]+)?$").expect("regex");
    num_re.is_match(v)
}

fn resolve_bound_scalar_literal(expr: &str, bindings: &HashMap<String, String>) -> String {
    let trimmed = expr.trim();
    let re_ident = Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("regex");
    if !re_ident.is_match(trimmed) {
        return trimmed.to_string();
    }
    bindings
        .get(trimmed)
        .cloned()
        .unwrap_or_else(|| trimmed.to_string())
}

fn parse_assert_ne_predicates(
    file: &Path,
    src: &str,
    body: &str,
    body_offset: usize,
    scalar_bindings: &HashMap<String, String>,
) -> Vec<Predicate> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = body[cursor..].find("assert_ne!(") {
        let start = cursor + found;
        let open = start + "assert_ne!".len();
        if body.as_bytes().get(open).copied() != Some(b'(') {
            cursor = start + 1;
            continue;
        }
        let Some(close) = find_matching_paren(body, open) else {
            cursor = start + 1;
            continue;
        };
        let args = &body[open + 1..close];
        if let Some((lhs, rhs)) = split_top_level_comma(args) {
            let rhs_raw = first_macro_arg(rhs);
            let rhs_resolved = resolve_bound_scalar_literal(rhs_raw, scalar_bindings);
            out.push(Predicate {
                atom: PredicateAtom {
                    kind: "neq".to_string(),
                    lhs: normalize_expr(lhs),
                    rhs: normalize_expr(&rhs_resolved),
                },
                span: span_from_offset(file, src, body_offset + start),
            });
        }
        cursor = close + 1;
    }
    out
}

fn parse_assert_eq_predicates(
    file: &Path,
    src: &str,
    body: &str,
    body_offset: usize,
    scalar_bindings: &HashMap<String, String>,
) -> Vec<Predicate> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = body[cursor..].find("assert_eq!(") {
        let start = cursor + found;
        let open = start + "assert_eq!".len();
        if body.as_bytes().get(open).copied() != Some(b'(') {
            cursor = start + 1;
            continue;
        }
        let Some(close) = find_matching_paren(body, open) else {
            cursor = start + 1;
            continue;
        };
        let args = &body[open + 1..close];
        if let Some((lhs, rhs)) = split_top_level_comma(args) {
            let lhs_norm = normalize_expr(lhs);
            let rhs_first = first_macro_arg(rhs);
            let rhs_resolved = resolve_bound_scalar_literal(rhs_first, scalar_bindings);
            let rhs_norm = normalize_expr(&rhs_resolved);
            out.push(Predicate {
                atom: PredicateAtom {
                    kind: "eq".to_string(),
                    lhs: lhs_norm.clone(),
                    rhs: rhs_norm.clone(),
                },
                span: span_from_offset(file, src, body_offset + start),
            });

            if let Some(fields) = parse_struct_literal_fields(&rhs_resolved) {
                for (field, value) in fields {
                    out.push(Predicate {
                        atom: PredicateAtom {
                            kind: "eq".to_string(),
                            lhs: format!("{}.{}", lhs_norm, normalize_expr(&field)),
                            rhs: normalize_expr(&strip_option_wrapper(&value)),
                        },
                        span: span_from_offset(file, src, body_offset + start),
                    });
                }
            } else if let Some(fields) = parse_struct_literal_fields(lhs) {
                for (field, value) in fields {
                    out.push(Predicate {
                        atom: PredicateAtom {
                            kind: "eq".to_string(),
                            lhs: format!("{}.{}", rhs_norm, normalize_expr(&field)),
                            rhs: normalize_expr(&strip_option_wrapper(&value)),
                        },
                        span: span_from_offset(file, src, body_offset + start),
                    });
                }
            }
        }
        cursor = close + 1;
    }
    out
}

fn parse_struct_literal_fields(input: &str) -> Option<Vec<(String, String)>> {
    let expr = input.trim();
    let open = expr.find('{')?;
    let close = find_matching_brace(expr, open)?;
    if close + 1 != expr.len() {
        return None;
    }
    let body = expr[open + 1..close].trim();
    if body.is_empty() {
        return Some(vec![]);
    }
    let mut out = Vec::new();
    for part in split_top_level_parts(body) {
        if part.is_empty() {
            continue;
        }
        if let Some((k, v)) = split_top_level_colon(&part) {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Some(out)
}

fn strip_option_wrapper(input: &str) -> String {
    let mut s = input.trim().to_string();
    loop {
        let trimmed = s.trim();
        if trimmed.starts_with("Some(") && trimmed.ends_with(')') {
            s = trimmed[5..trimmed.len() - 1].to_string();
            continue;
        }
        break;
    }
    s
}

fn split_top_level_parts(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut start = 0usize;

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
                out.push(input[start..idx].trim().to_string());
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < input.len() {
        out.push(input[start..].trim().to_string());
    }
    out
}

fn split_top_level_colon(input: &str) -> Option<(&str, &str)> {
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
                let lhs = input[..idx].trim();
                let rhs = input[idx + 1..].trim();
                return Some((lhs, rhs));
            }
            _ => {}
        }
    }
    None
}

fn parse_assert_predicates(
    file: &Path,
    src: &str,
    body: &str,
    body_offset: usize,
    scalar_bindings: &HashMap<String, String>,
) -> Vec<Predicate> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = body[cursor..].find("assert!(") {
        let start = cursor + found;
        let open = start + "assert!".len();
        if body.as_bytes().get(open).copied() != Some(b'(') {
            cursor = start + 1;
            continue;
        }
        let Some(close) = find_matching_paren(body, open) else {
            cursor = start + 1;
            continue;
        };
        let args = &body[open + 1..close];
        let cond = first_macro_arg(args).trim();
        if let Some(pred) =
            parse_assert_condition(cond, file, src, body_offset + start, scalar_bindings)
        {
            out.push(pred);
        }
        cursor = close + 1;
    }
    out
}

fn parse_match_variant_predicates(
    file: &Path,
    src: &str,
    body: &str,
    body_offset: usize,
) -> Vec<Predicate> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = body[cursor..].find("match") {
        let start = cursor + found;
        if !is_match_keyword_boundary(body, start, start + "match".len()) {
            cursor = start + "match".len();
            continue;
        }
        let mut expr_start = start + "match".len();
        while expr_start < body.len() && body.as_bytes()[expr_start].is_ascii_whitespace() {
            expr_start += 1;
        }
        let Some(open_brace) = find_top_level_char(body, expr_start, '{') else {
            cursor = start + "match".len();
            continue;
        };
        let expr = body[expr_start..open_brace].trim();
        if expr.is_empty() {
            cursor = open_brace + 1;
            continue;
        }
        let Some(close_brace) = find_matching_brace(body, open_brace) else {
            cursor = open_brace + 1;
            continue;
        };
        let arms = body[open_brace + 1..close_brace].trim();
        if let Some(literal) = infer_nonpanic_match_variant_literal(arms) {
            let lhs = normalize_match_target_expr(expr, literal);
            out.push(Predicate {
                atom: PredicateAtom {
                    kind: "eq".to_string(),
                    lhs,
                    rhs: format!("\"{literal}\""),
                },
                span: span_from_offset(file, src, body_offset + start),
            });
        }
        cursor = close_brace + 1;
    }
    out
}

fn is_match_keyword_boundary(src: &str, start: usize, end: usize) -> bool {
    let prev_ok = start == 0
        || !src
            .as_bytes()
            .get(start - 1)
            .copied()
            .map(is_ident_byte)
            .unwrap_or(false);
    let next_ok = end >= src.len()
        || !src
            .as_bytes()
            .get(end)
            .copied()
            .map(is_ident_byte)
            .unwrap_or(false);
    prev_ok && next_ok
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn infer_nonpanic_match_variant_literal(arms_src: &str) -> Option<&'static str> {
    let mut nonpanic_literal: Option<&'static str> = None;
    let mut has_panic_variant = false;

    for (pattern, body) in parse_match_arms(arms_src) {
        let Some(literal) = map_match_variant_pattern_to_literal(pattern.trim()) else {
            continue;
        };
        if is_panic_arm(&body) {
            has_panic_variant = true;
            continue;
        }
        if nonpanic_literal.is_some() {
            return None;
        }
        nonpanic_literal = Some(literal);
    }

    if has_panic_variant {
        return nonpanic_literal;
    }
    None
}

fn map_match_variant_pattern_to_literal(pattern: &str) -> Option<&'static str> {
    let normalized = normalize_expr(pattern);
    let compact = normalized.replace("::", "");
    if compact.starts_with("describeresulttypesummary(") || compact == "describeresulttypesummary" {
        return Some("summary");
    }
    if compact.starts_with("describeresulttypefile(") || compact == "describeresulttypefile" {
        return Some("file");
    }
    None
}

fn is_panic_arm(arm_body: &str) -> bool {
    let normalized = normalize_expr(arm_body);
    normalized.contains("panic!(")
        || normalized.contains("unreachable!(")
        || normalized.contains("todo!(")
}

fn normalize_match_target_expr(expr: &str, literal: &str) -> String {
    let lhs = normalize_expr(expr);
    if (literal == "summary" || literal == "file") && lhs.ends_with(".result") {
        let base = lhs.trim_end_matches(".result");
        return format!("{base}.type");
    }
    lhs
}

fn find_top_level_char(input: &str, start: usize, target: char) -> Option<usize> {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices().skip_while(|(i, _)| *i < start) {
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
        if depth_paren == 0 && depth_brace == 0 && depth_bracket == 0 && ch == target {
            return Some(idx);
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
    }
    None
}

fn parse_match_arms(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;

    while cursor < input.len() {
        while cursor < input.len() {
            let b = input.as_bytes()[cursor];
            if b.is_ascii_whitespace() || b == b',' {
                cursor += 1;
            } else {
                break;
            }
        }
        if cursor >= input.len() {
            break;
        }

        let Some(op_idx) = find_top_level_operator_pos(input, cursor, "=>") else {
            break;
        };
        let pattern = input[cursor..op_idx].trim().to_string();
        if pattern.is_empty() {
            break;
        }

        let mut body_start = op_idx + "=>".len();
        while body_start < input.len() && input.as_bytes()[body_start].is_ascii_whitespace() {
            body_start += 1;
        }
        if body_start >= input.len() {
            break;
        }

        let body_end = if input.as_bytes().get(body_start).copied() == Some(b'{') {
            find_matching_brace(input, body_start)
                .map(|idx| idx + 1)
                .unwrap_or(input.len())
        } else {
            find_top_level_char(input, body_start, ',').unwrap_or(input.len())
        };
        let body = input[body_start..body_end].trim().to_string();
        if !body.is_empty() {
            out.push((pattern, body));
        }

        cursor = body_end;
    }

    out
}

fn find_top_level_operator_pos(input: &str, start: usize, op: &str) -> Option<usize> {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = input.as_bytes();
    let op_bytes = op.as_bytes();

    let mut i = start;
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

        if depth_paren == 0
            && depth_brace == 0
            && depth_bracket == 0
            && i + op_bytes.len() <= bytes.len()
            && &bytes[i..i + op_bytes.len()] == op_bytes
        {
            return Some(i);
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
        i += 1;
    }
    None
}

fn parse_assert_condition(
    cond: &str,
    file: &Path,
    src: &str,
    absolute_offset: usize,
    scalar_bindings: &HashMap<String, String>,
) -> Option<Predicate> {
    if let Some((lhs, rhs)) = split_top_level_operator(cond, ">=") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "gte".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if let Some((lhs, rhs)) = split_top_level_operator(cond, "<=") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "lte".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if let Some((lhs, rhs)) = split_top_level_operator(cond, ">") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "gt".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if let Some((lhs, rhs)) = split_top_level_operator(cond, "<") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "lt".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if let Some((lhs, rhs)) = split_top_level_operator(cond, "==") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "eq".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if let Some((lhs, rhs)) = split_top_level_operator(cond, "!=") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "neq".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if let Some(stripped) = cond.trim().strip_prefix('!') {
        let stripped = resolve_bound_scalar_literal(stripped, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "eq".to_string(),
                lhs: normalize_expr(&stripped),
                rhs: "false".to_string(),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if cond.trim().ends_with(".is_some()") {
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "is_present".to_string(),
                lhs: normalize_expr(cond.trim().trim_end_matches(".is_some()")),
                rhs: String::new(),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }
    if cond.trim().ends_with(".is_none()") {
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "is_absent".to_string(),
                lhs: normalize_expr(cond.trim().trim_end_matches(".is_none()")),
                rhs: String::new(),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }

    if let Some((matcher, target)) = split_top_level_method_call(cond, "is_match")
        && let Some(regex_literal) = regex_literal_from_constructor_expr(matcher, scalar_bindings)
    {
        let target = resolve_bound_scalar_literal(target, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "matches_regex".to_string(),
                lhs: normalize_expr(&target),
                rhs: normalize_expr(&regex_literal),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }

    if let Some((lhs, rhs)) = split_top_level_method_call(cond, "contains") {
        let rhs = resolve_bound_scalar_literal(rhs, scalar_bindings);
        return Some(Predicate {
            atom: PredicateAtom {
                kind: "contains".to_string(),
                lhs: normalize_expr(lhs),
                rhs: normalize_expr(&rhs),
            },
            span: span_from_offset(file, src, absolute_offset),
        });
    }

    let _ = scalar_bindings;
    Some(Predicate {
        atom: PredicateAtom {
            kind: "eq".to_string(),
            lhs: normalize_expr(cond.trim()),
            rhs: "true".to_string(),
        },
        span: span_from_offset(file, src, absolute_offset),
    })
}

fn regex_literal_from_constructor_expr(
    expr: &str,
    scalar_bindings: &HashMap<String, String>,
) -> Option<String> {
    let open = find_regex_new_open_paren(expr)?;
    let close = find_matching_paren(expr, open)?;
    let pattern_expr = expr[open + 1..close].trim();
    let pattern_expr = resolve_bound_scalar_literal(pattern_expr, scalar_bindings);
    let mut pattern = parse_string_literal_value(&pattern_expr)?;
    let mut flags = String::new();
    if let Some(stripped) = pattern.strip_prefix("(?i)") {
        pattern = stripped.to_string();
        flags.push('i');
    }
    pattern = pattern.replace('/', "\\/");
    if flags.is_empty() {
        Some(format!("/{pattern}/"))
    } else {
        Some(format!("/{pattern}/{flags}"))
    }
}

fn find_regex_new_open_paren(expr: &str) -> Option<usize> {
    for needle in ["Regex::new(", "regex::Regex::new(", "regex::new("] {
        if let Some(idx) = expr.find(needle) {
            return Some(idx + needle.len() - 1);
        }
    }
    None
}

fn parse_string_literal_value(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if let Some(inner) = trimmed
        .strip_prefix("r#\"")
        .and_then(|s| s.strip_suffix("\"#"))
    {
        return Some(inner.to_string());
    }
    if let Some(inner) = trimmed
        .strip_prefix("r\"")
        .and_then(|s| s.strip_suffix('"'))
    {
        return Some(inner.to_string());
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0] as char;
        let last = bytes[bytes.len() - 1] as char;
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            let mut inner = trimmed[1..trimmed.len() - 1].to_string();
            inner = inner.replace("\\\\", "\\");
            inner = inner.replace("\\\"", "\"");
            inner = inner.replace("\\'", "'");
            return Some(inner);
        }
    }
    None
}

fn normalize_expr(input: &str) -> String {
    let mut s = input
        .trim()
        .trim_end_matches(';')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();

    s = s.replace(".to_string()", "");
    s = s.replace("None", "none");
    s = s.replace("_", "");

    loop {
        if s.starts_with("Some(") && s.ends_with(')') {
            s = s
                .trim_start_matches("Some(")
                .trim_end_matches(')')
                .to_string();
            continue;
        }
        if s.starts_with('&') {
            s = s.trim_start_matches('&').to_string();
            continue;
        }
        break;
    }

    s.to_ascii_lowercase()
}

fn first_macro_arg(args: &str) -> &str {
    split_top_level_comma(args)
        .map(|(first, _)| first)
        .unwrap_or(args)
}

fn split_top_level_comma(input: &str) -> Option<(&str, &str)> {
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
                let lhs = input[..idx].trim();
                let rhs = input[idx + 1..].trim();
                return Some((lhs, rhs));
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_operator<'a>(input: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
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
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            _ => {}
        }

        if depth_paren == 0
            && depth_brace == 0
            && depth_bracket == 0
            && i + op_bytes.len() <= bytes.len()
            && &bytes[i..i + op_bytes.len()] == op_bytes
        {
            let lhs = input[..i].trim();
            let rhs = input[i + op_bytes.len()..].trim();
            return Some((lhs, rhs));
        }
        i += 1;
    }
    None
}

fn split_top_level_method_call<'a>(input: &'a str, method: &str) -> Option<(&'a str, &'a str)> {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = input.as_bytes();
    let needle = format!(".{}(", method);
    let needle_bytes = needle.as_bytes();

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
            if !lhs.is_empty() && !rhs.is_empty() {
                return Some((lhs, rhs));
            }
            return None;
        }
        i += 1;
    }
    None
}

fn find_matching_paren(src: &str, open_idx: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in src.char_indices().skip_while(|(i, _)| *i < open_idx) {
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

fn find_matching_brace(src: &str, open_idx: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'{') {
        return None;
    }

    let mut depth: i32 = 0;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for (idx, ch) in src.char_indices().skip_while(|(i, _)| *i < open_idx) {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_double || in_single) {
            escaped = true;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if in_double || in_single {
            continue;
        }
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn span_from_offset(file: &Path, src: &str, offset: usize) -> SourceSpan {
    let mut line = 1usize;
    let mut col = 1usize;
    for (idx, ch) in src.char_indices() {
        if idx >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    SourceSpan {
        file: file.to_path_buf(),
        line,
        col,
    }
}
