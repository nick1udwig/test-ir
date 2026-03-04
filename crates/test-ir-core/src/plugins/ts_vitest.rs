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
        plugin_id: "ts-vitest".to_string(),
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
        if name.ends_with(".test.ts") || name.ends_with(".spec.ts") {
            out.push(path.to_path_buf());
        }
    }
    out.sort();
    out
}

fn normalized_file_stem(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let stem = name
        .strip_suffix(".test.ts")
        .or_else(|| name.strip_suffix(".spec.ts"))
        .or_else(|| name.strip_suffix(".ts"))
        .unwrap_or(name);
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
        r#"(?:it|test)\s*\(\s*["']([^"']+)["']\s*,\s*(?:async\s*)?\(\s*\)\s*=>\s*\{"#,
    )
    .expect("valid regex");

    for cap in test_re.captures_iter(src) {
        let Some(m) = cap.get(0) else { continue };
        let Some(name_match) = cap.get(1) else { continue };
        let raw_name = name_match.as_str().to_string();
        let normalized_name = normalize_name(&raw_name);
        let key = format!("{}::{}", file_stem, normalized_name);

        let open_brace = m.end() - 1;
        let Some(close_brace) = find_matching_brace(src, open_brace) else {
            compile_errors.push(CompileError {
                code: "E_TS_BRACE".to_string(),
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

    let re_set_obj = Regex::new(
        r"(?m)^\s*(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*\{\s*value\s*:\s*([0-9]+)\s*\}\s*;",
    )
    .expect("valid regex");
    let re_set_var =
        Regex::new(r"(?m)^\s*(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([0-9]+)\s*;")
            .expect("valid regex");
    let re_inc_obj =
        Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\.value\s*\+=\s*([0-9]+)\s*;")
            .expect("valid regex");
    let re_inc_var =
        Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\s*\+=\s*([0-9]+)\s*;")
            .expect("valid regex");

    for cap in re_set_obj.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "set".to_string(),
                target: format!("{}.value", &cap[1]),
                value: cap[2].to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }
    for cap in re_set_var.captures_iter(body) {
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
    for cap in re_inc_obj.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "inc".to_string(),
                target: format!("{}.value", &cap[1]),
                value: cap[2].to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }
    for cap in re_inc_var.captures_iter(body) {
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
    out
}

fn parse_predicates(file: &Path, src: &str, body: &str, body_offset: usize) -> Vec<Predicate> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = body[cursor..].find("expect(") {
        let start = cursor + found;
        let open = start + "expect".len();
        if body.as_bytes().get(open).copied() != Some(b'(') {
            cursor = start + 1;
            continue;
        }
        let Some(expect_close) = find_matching_paren(body, open) else {
            cursor = start + 1;
            continue;
        };
        let lhs_raw = &body[open + 1..expect_close];
        let lhs = normalize_expr(lhs_raw);

        let mut chain = skip_ws(body, expect_close + 1);
        let mut is_not = false;
        if body.get(chain..).unwrap_or_default().starts_with(".not") {
            is_not = true;
            chain += 4;
        }
        chain = skip_ws(body, chain);
        if body.as_bytes().get(chain).copied() != Some(b'.') {
            cursor = expect_close + 1;
            continue;
        }
        chain += 1;
        let matcher_start = chain;
        while let Some(b) = body.as_bytes().get(chain) {
            if (*b as char).is_ascii_alphanumeric() {
                chain += 1;
            } else {
                break;
            }
        }
        if matcher_start == chain {
            cursor = expect_close + 1;
            continue;
        }
        let matcher = &body[matcher_start..chain];
        chain = skip_ws(body, chain);

        let mut lhs_final = lhs.clone();
        let (kind, rhs, end_cursor) = match matcher {
            "toBe"
            | "toEqual"
            | "toContain"
            | "toMatch"
            | "toHaveLength"
            | "toBeLessThan"
            | "toBeLessThanOrEqual"
            | "toBeGreaterThan"
            | "toBeGreaterThanOrEqual" => {
                if body.as_bytes().get(chain).copied() != Some(b'(') {
                    cursor = expect_close + 1;
                    continue;
                }
                let Some(arg_close) = find_matching_paren(body, chain) else {
                    cursor = expect_close + 1;
                    continue;
                };
                let args = &body[chain + 1..arg_close];
                let arg = first_argument(args);
                let kind = match (matcher, is_not) {
                    ("toContain", true) => "not_contains",
                    ("toContain", false) => "contains",
                    ("toMatch", true) => "not_matches",
                    ("toMatch", false) => "matches_regex",
                    ("toHaveLength", true) => "neq",
                    ("toHaveLength", false) => "eq",
                    ("toBeLessThan", false) => "lt",
                    ("toBeLessThanOrEqual", false) => "lte",
                    ("toBeGreaterThan", false) => "gt",
                    ("toBeGreaterThanOrEqual", false) => "gte",
                    ("toBeLessThan", true) => "gte",
                    ("toBeLessThanOrEqual", true) => "gt",
                    ("toBeGreaterThan", true) => "lte",
                    ("toBeGreaterThanOrEqual", true) => "lt",
                    (_, true) => "neq",
                    (_, false) => "eq",
                };
                if matcher == "toHaveLength" {
                    lhs_final = format!("{}.len()", lhs);
                }
                (kind.to_string(), normalize_expr(arg), arg_close + 1)
            }
            "toBeDefined" | "toBeUndefined" | "toBeNull" => {
                let kind = match (matcher, is_not) {
                    ("toBeDefined", false) => "is_present",
                    ("toBeDefined", true) => "is_absent",
                    ("toBeUndefined", false) => "is_absent",
                    ("toBeUndefined", true) => "is_present",
                    ("toBeNull", false) => "is_absent",
                    ("toBeNull", true) => "is_present",
                    _ => "unknown",
                };
                (kind.to_string(), String::new(), chain)
            }
            _ => {
                cursor = expect_close + 1;
                continue;
            }
        };

        out.push(Predicate {
            atom: PredicateAtom {
                kind,
                lhs: lhs_final,
                rhs,
            },
            span: span_from_offset(file, src, body_offset + start),
        });
        cursor = end_cursor.max(expect_close + 1);
    }

    out.sort_by_key(|p| (p.span.line, p.span.col));
    out
}

fn normalize_expr(input: &str) -> String {
    let mut s = input
        .trim()
        .trim_end_matches(';')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();

    s = s.replace("!.", ".");
    s = s.replace(".length", ".len()");
    s = s.replace("undefined", "none");
    s = s.replace("null", "none");
    s = s.replace('_', "");
    s.to_ascii_lowercase()
}

fn find_matching_brace(src: &str, open_idx: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'{') {
        return None;
    }

    let mut depth: i32 = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut escaped = false;

    let mut idx = open_idx;
    while idx < bytes.len() {
        let ch = bytes[idx] as char;
        let next = bytes.get(idx + 1).copied().map(char::from);

        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
            }
            idx += 1;
            continue;
        }
        if in_block_comment {
            if ch == '*' && next == Some('/') {
                in_block_comment = false;
                idx += 2;
                continue;
            }
            idx += 1;
            continue;
        }

        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }

        if ch == '\\' && (in_single || in_double || in_backtick) {
            escaped = true;
            idx += 1;
            continue;
        }

        if !in_single && !in_double && !in_backtick {
            if ch == '/' && next == Some('/') {
                in_line_comment = true;
                idx += 2;
                continue;
            }
            if ch == '/' && next == Some('*') {
                in_block_comment = true;
                idx += 2;
                continue;
            }
        }

        if !in_double && !in_backtick && ch == '\'' {
            in_single = !in_single;
            idx += 1;
            continue;
        }
        if !in_single && !in_backtick && ch == '"' {
            in_double = !in_double;
            idx += 1;
            continue;
        }
        if !in_single && !in_double && ch == '`' {
            in_backtick = !in_backtick;
            idx += 1;
            continue;
        }

        if in_single || in_double || in_backtick {
            idx += 1;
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
        idx += 1;
    }
    None
}

fn find_matching_paren(src: &str, open_idx: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'(') {
        return None;
    }

    let mut depth: i32 = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut escaped = false;

    let mut idx = open_idx;
    while idx < bytes.len() {
        let ch = bytes[idx] as char;
        let next = bytes.get(idx + 1).copied().map(char::from);

        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
            }
            idx += 1;
            continue;
        }
        if in_block_comment {
            if ch == '*' && next == Some('/') {
                in_block_comment = false;
                idx += 2;
                continue;
            }
            idx += 1;
            continue;
        }

        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }

        if ch == '\\' && (in_single || in_double || in_backtick) {
            escaped = true;
            idx += 1;
            continue;
        }

        if !in_single && !in_double && !in_backtick {
            if ch == '/' && next == Some('/') {
                in_line_comment = true;
                idx += 2;
                continue;
            }
            if ch == '/' && next == Some('*') {
                in_block_comment = true;
                idx += 2;
                continue;
            }
        }

        if !in_double && !in_backtick && ch == '\'' {
            in_single = !in_single;
            idx += 1;
            continue;
        }
        if !in_single && !in_backtick && ch == '"' {
            in_double = !in_double;
            idx += 1;
            continue;
        }
        if !in_single && !in_double && ch == '`' {
            in_backtick = !in_backtick;
            idx += 1;
            continue;
        }

        if in_single || in_double || in_backtick {
            idx += 1;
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
        idx += 1;
    }
    None
}

fn skip_ws(src: &str, mut idx: usize) -> usize {
    while idx < src.len() {
        let Some(ch) = src[idx..].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            idx += ch.len_utf8();
        } else {
            break;
        }
    }
    idx
}

fn first_argument(args: &str) -> &str {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut escaped = false;

    for (idx, ch) in args.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_single || in_double || in_backtick) {
            escaped = true;
            continue;
        }
        if !in_double && !in_backtick && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && !in_backtick && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && ch == '`' {
            in_backtick = !in_backtick;
            continue;
        }
        if in_single || in_double || in_backtick {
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
                return args[..idx].trim();
            }
            _ => {}
        }
    }
    args.trim()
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
