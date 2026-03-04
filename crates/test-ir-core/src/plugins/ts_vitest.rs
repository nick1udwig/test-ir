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
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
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

    let test_re =
        Regex::new(r#"(?:it|test)\s*\(\s*["']([^"']+)["']\s*,\s*(?:async\s*)?\(\s*\)\s*=>\s*\{"#)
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
    let re_inc_obj = Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\.value\s*\+=\s*([0-9]+)\s*;")
        .expect("valid regex");
    let re_inc_var =
        Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\s*\+=\s*([0-9]+)\s*;").expect("valid regex");
    let re_inc_obj_post =
        Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\.value\s*\+\+\s*;").expect("valid regex");
    let re_inc_var_post =
        Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\s*\+\+\s*;").expect("valid regex");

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
    for cap in re_inc_obj_post.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "inc".to_string(),
                target: format!("{}.value", &cap[1]),
                value: "1".to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }
    for cap in re_inc_var_post.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        out.push(SetupAction {
            atom: SetupActionAtom {
                kind: "inc".to_string(),
                target: cap[1].to_string(),
                value: "1".to_string(),
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }

    out.sort_by_key(|a| (a.span.line, a.span.col));
    out
}

fn parse_predicates(file: &Path, src: &str, body: &str, body_offset: usize) -> Vec<Predicate> {
    let mut out = Vec::new();
    let object_bindings = collect_const_object_bindings(body);
    let call_object_bindings = collect_const_call_object_bindings(body);
    let scalar_bindings = collect_const_scalar_bindings(body);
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
        let mut is_rejects = false;
        loop {
            if body.get(chain..).unwrap_or_default().starts_with(".not") {
                is_not = !is_not;
                chain += 4;
                chain = skip_ws(body, chain);
                continue;
            }
            if body
                .get(chain..)
                .unwrap_or_default()
                .starts_with(".rejects")
            {
                is_rejects = true;
                chain += 8;
                chain = skip_ws(body, chain);
                continue;
            }
            break;
        }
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

        let mut emitted: Vec<PredicateAtom> = Vec::new();
        let mut end_cursor = expect_close + 1;

        match matcher {
            "toBe"
            | "toEqual"
            | "toContain"
            | "toMatch"
            | "toHaveLength"
            | "toBeLessThan"
            | "toBeLessThanOrEqual"
            | "toBeGreaterThan"
            | "toBeGreaterThanOrEqual"
            | "toBeCloseTo" => {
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
                let arg_resolved = resolve_bound_scalar_literal(arg, &scalar_bindings);
                let mut lhs_final = lhs.clone();
                if (matcher == "toBe" || matcher == "toEqual") && !is_not {
                    if let Some(object_src) = extract_object_like_arg(arg).or_else(|| {
                        resolve_bound_object_literal(arg, &object_bindings, &call_object_bindings)
                    }) {
                        let mut lowered_fields = 0usize;
                        for (key, value) in parse_object_fields(&object_src) {
                            lowered_fields += 1;
                            let key_norm = normalize_expr(&key);
                            let field_lhs = format!("{}.{}", lhs, key_norm);
                            let value_norm = normalize_expr(&value);
                            if value_norm.starts_with("expect.any(")
                                || value_norm.starts_with("expectany(")
                            {
                                emitted.push(PredicateAtom {
                                    kind: "is_present".to_string(),
                                    lhs: field_lhs,
                                    rhs: String::new(),
                                });
                            } else {
                                emitted.push(PredicateAtom {
                                    kind: "eq".to_string(),
                                    lhs: field_lhs,
                                    rhs: value_norm,
                                });
                            }
                        }
                        if lowered_fields > 0 {
                            end_cursor = arg_close + 1;
                            for atom in emitted {
                                out.push(Predicate {
                                    atom,
                                    span: span_from_offset(file, src, body_offset + start),
                                });
                            }
                            cursor = end_cursor.max(expect_close + 1);
                            continue;
                        }
                    }
                }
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
                    ("toBeCloseTo", true) => "neq",
                    ("toBeCloseTo", false) => "eq",
                    (_, true) => "neq",
                    (_, false) => "eq",
                };
                if matcher == "toHaveLength" {
                    lhs_final = format!("{}.len()", lhs);
                }
                emitted.push(PredicateAtom {
                    kind: kind.to_string(),
                    lhs: lhs_final,
                    rhs: normalize_expr(&arg_resolved),
                });
                end_cursor = arg_close + 1;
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
                emitted.push(PredicateAtom {
                    kind: kind.to_string(),
                    lhs: lhs.clone(),
                    rhs: String::new(),
                });
            }
            "toBeTypeOf" => {
                if body.as_bytes().get(chain).copied() != Some(b'(') {
                    cursor = expect_close + 1;
                    continue;
                }
                let Some(arg_close) = find_matching_paren(body, chain) else {
                    cursor = expect_close + 1;
                    continue;
                };
                let arg_raw = first_argument(&body[chain + 1..arg_close]);
                let arg = normalize_expr(&resolve_bound_scalar_literal(arg_raw, &scalar_bindings));
                emitted.push(PredicateAtom {
                    kind: if is_not {
                        "neq".to_string()
                    } else {
                        "eq".to_string()
                    },
                    lhs: format!("typeof{}", lhs),
                    rhs: arg,
                });
                end_cursor = arg_close + 1;
            }
            "toHaveBeenCalledTimes" | "toHaveBeenCalledOnce" | "toHaveBeenCalled" => {
                let call_len_lhs = format!("{}.calls.len()", lhs);
                match matcher {
                    "toHaveBeenCalledTimes" => {
                        if body.as_bytes().get(chain).copied() != Some(b'(') {
                            cursor = expect_close + 1;
                            continue;
                        }
                        let Some(arg_close) = find_matching_paren(body, chain) else {
                            cursor = expect_close + 1;
                            continue;
                        };
                        let arg_raw = first_argument(&body[chain + 1..arg_close]);
                        let arg = normalize_expr(&resolve_bound_scalar_literal(
                            arg_raw,
                            &scalar_bindings,
                        ));
                        emitted.push(PredicateAtom {
                            kind: if is_not { "neq" } else { "eq" }.to_string(),
                            lhs: call_len_lhs,
                            rhs: arg,
                        });
                        end_cursor = arg_close + 1;
                    }
                    "toHaveBeenCalledOnce" => {
                        emitted.push(PredicateAtom {
                            kind: if is_not { "neq" } else { "eq" }.to_string(),
                            lhs: call_len_lhs,
                            rhs: "1".to_string(),
                        });
                    }
                    "toHaveBeenCalled" => {
                        if is_not {
                            emitted.push(PredicateAtom {
                                kind: "eq".to_string(),
                                lhs: call_len_lhs,
                                rhs: "0".to_string(),
                            });
                        } else {
                            emitted.push(PredicateAtom {
                                kind: "gte".to_string(),
                                lhs: call_len_lhs,
                                rhs: "1".to_string(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "toHaveBeenCalledWith" => {
                if body.as_bytes().get(chain).copied() != Some(b'(') {
                    cursor = expect_close + 1;
                    continue;
                }
                let Some(arg_close) = find_matching_paren(body, chain) else {
                    cursor = expect_close + 1;
                    continue;
                };
                let args_text = &body[chain + 1..arg_close];
                let args = split_top_level_args(args_text);
                let call_base = format!("{}.calls[0]", lhs);

                emitted.push(PredicateAtom {
                    kind: if is_not { "eq" } else { "gte" }.to_string(),
                    lhs: format!("{}.calls.len()", lhs),
                    rhs: if is_not {
                        "0".to_string()
                    } else {
                        "1".to_string()
                    },
                });

                if let Some(first_arg) = args.first() {
                    let first_arg_resolved =
                        resolve_bound_scalar_literal(first_arg, &scalar_bindings);
                    let normalized_arg = normalize_expr(&first_arg_resolved);
                    let object_arg = extract_object_like_arg(first_arg);
                    if let Some(object_src) = object_arg {
                        for (key, value) in parse_object_fields(&object_src) {
                            let key_norm = normalize_expr(&key);
                            let field_lhs = format!("{}.{}", call_base, key_norm);
                            let value_norm = normalize_expr(&value);
                            if value_norm.starts_with("expect.any(")
                                || value_norm.starts_with("expectany(")
                            {
                                emitted.push(PredicateAtom {
                                    kind: "is_present".to_string(),
                                    lhs: field_lhs,
                                    rhs: String::new(),
                                });
                            } else {
                                emitted.push(PredicateAtom {
                                    kind: "eq".to_string(),
                                    lhs: field_lhs,
                                    rhs: value_norm,
                                });
                            }
                        }
                    } else {
                        emitted.push(PredicateAtom {
                            kind: "eq".to_string(),
                            lhs: format!("{}.args[0]", call_base),
                            rhs: normalized_arg,
                        });
                    }
                }

                end_cursor = arg_close + 1;
            }
            "toMatchObject" => {
                if body.as_bytes().get(chain).copied() != Some(b'(') {
                    cursor = expect_close + 1;
                    continue;
                }
                let Some(arg_close) = find_matching_paren(body, chain) else {
                    cursor = expect_close + 1;
                    continue;
                };
                let arg = first_argument(&body[chain + 1..arg_close]);
                let arg_resolved = resolve_bound_scalar_literal(arg, &scalar_bindings);
                if let Some(object_src) = extract_object_like_arg(arg).or_else(|| {
                    resolve_bound_object_literal(arg, &object_bindings, &call_object_bindings)
                }) {
                    for (key, value) in parse_object_fields(&object_src) {
                        emitted.push(PredicateAtom {
                            kind: "eq".to_string(),
                            lhs: format!("{}.{}", lhs, normalize_expr(&key)),
                            rhs: normalize_expr(&value),
                        });
                    }
                } else {
                    emitted.push(PredicateAtom {
                        kind: "contains".to_string(),
                        lhs: lhs.clone(),
                        rhs: normalize_expr(&arg_resolved),
                    });
                }
                end_cursor = arg_close + 1;
            }
            "toThrow" if is_rejects => {
                if body.as_bytes().get(chain).copied() != Some(b'(') {
                    cursor = expect_close + 1;
                    continue;
                }
                let Some(arg_close) = find_matching_paren(body, chain) else {
                    cursor = expect_close + 1;
                    continue;
                };
                let arg_raw = first_argument(&body[chain + 1..arg_close]);
                let arg = normalize_expr(&resolve_bound_scalar_literal(arg_raw, &scalar_bindings));
                emitted.push(PredicateAtom {
                    kind: "contains".to_string(),
                    lhs: format!("{}.error", lhs),
                    rhs: arg,
                });
                end_cursor = arg_close + 1;
            }
            _ => {
                cursor = expect_close + 1;
                continue;
            }
        }

        for atom in emitted {
            out.push(Predicate {
                atom,
                span: span_from_offset(file, src, body_offset + start),
            });
        }
        cursor = end_cursor.max(expect_close + 1);
    }

    out.sort_by_key(|p| (p.span.line, p.span.col));
    out
}

fn normalize_expr(input: &str) -> String {
    let mut s = input.trim().trim_end_matches(';').to_string();

    s = unwrap_vi_mocked(&s);
    s = strip_ts_casts(&s);
    s = s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    s = s.replace("!.", ".");
    s = s.replace(".length", ".len()");
    s = s.replace("undefined", "none");
    s = s.replace("null", "none");
    s = s.replace("expect.any(", "expectany(");
    s = s.replace(".toisostring()", ".toiso()");
    s = s.replace(".torfc3339()", ".toiso()");
    s = s.replace('_', "");
    s.to_ascii_lowercase()
}

fn unwrap_vi_mocked(input: &str) -> String {
    let re = Regex::new(r#"vi\.mocked\(\s*([^,\)]+?)(?:\s*,\s*[^)]*?)?\s*\)"#).expect("valid");
    let mut current = input.to_string();
    loop {
        let next = re.replace_all(&current, "$1").to_string();
        if next == current {
            break current;
        }
        current = next;
    }
}

fn strip_ts_casts(input: &str) -> String {
    // Strip TypeScript `as <Type>` casts before whitespace compaction so literals
    // like `"assistant"` are not corrupted by over-eager `as...` matching.
    let mut s = input.to_string();
    let re_as = Regex::new(
        r"(?x)
        \s+as\s+
        (?:
            \{[^{}]*\}
            |
            [A-Za-z_][A-Za-z0-9_<>\[\]\{\}\|?:,\s]*
        )
    ",
    )
    .expect("valid regex");
    loop {
        let next = re_as.replace_all(&s, "").to_string();
        if next == s {
            break;
        }
        s = next;
    }
    s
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

fn split_top_level_args(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut escaped = false;
    let mut start = 0usize;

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
                out.push(args[start..idx].trim().to_string());
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < args.len() {
        out.push(args[start..].trim().to_string());
    }
    out
}

fn collect_const_object_bindings(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let re =
        Regex::new(r#"(?m)\b(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*\{"#).expect("regex");
    let mut cursor = 0usize;

    while cursor < body.len() {
        let Some(caps) = re.captures(&body[cursor..]) else {
            break;
        };
        let Some(all) = caps.get(0) else {
            break;
        };
        let Some(name) = caps.get(1) else {
            break;
        };
        let start = cursor + all.start();
        let open_rel = all.as_str().rfind('{').unwrap_or(0);
        let open = start + open_rel;
        let Some(close) = find_matching_brace(body, open) else {
            cursor = start + all.as_str().len();
            continue;
        };
        out.insert(name.as_str().to_string(), body[open..=close].to_string());
        cursor = close + 1;
    }

    out
}

fn collect_const_scalar_bindings(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let re =
        Regex::new(r#"(?m)\bconst\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;\n]+)\s*;"#).expect("regex");
    for caps in re.captures_iter(body) {
        let Some(name) = caps.get(1) else {
            continue;
        };
        let Some(value) = caps.get(2) else {
            continue;
        };
        let raw = value.as_str().trim();
        if is_scalar_literal_expr(raw) {
            out.insert(name.as_str().to_string(), raw.to_string());
        }
    }
    out
}

fn collect_const_call_object_bindings(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let re = Regex::new(
        r#"(?m)\b(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*[A-Za-z_][A-Za-z0-9_]*\s*\("#,
    )
    .expect("regex");
    let mut cursor = 0usize;

    while cursor < body.len() {
        let Some(caps) = re.captures(&body[cursor..]) else {
            break;
        };
        let Some(all) = caps.get(0) else {
            break;
        };
        let Some(name) = caps.get(1) else {
            break;
        };
        let start = cursor + all.start();
        let open_rel = all.as_str().rfind('(').unwrap_or(0);
        let open = start + open_rel;
        let Some(close) = find_matching_paren(body, open) else {
            cursor = start + all.as_str().len();
            continue;
        };
        let args = &body[open + 1..close];
        let first = first_argument(args);
        if let Some(object_src) = extract_object_like_arg(first) {
            let fields = parse_object_fields(&object_src)
                .into_iter()
                .filter(|(_, value)| is_scalar_literal_expr(value))
                .collect::<Vec<_>>();
            if !fields.is_empty() {
                let rebuilt = format!(
                    "{{{}}}",
                    fields
                        .iter()
                        .map(|(k, v)| format!("{k}:{v}"))
                        .collect::<Vec<_>>()
                        .join(",")
                );
                out.insert(name.as_str().to_string(), rebuilt);
            }
        }
        cursor = close + 1;
    }

    out
}

fn resolve_bound_object_literal(
    arg: &str,
    bindings: &HashMap<String, String>,
    call_bindings: &HashMap<String, String>,
) -> Option<String> {
    let trimmed = arg.trim();
    let re_ident = Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("regex");
    if !re_ident.is_match(trimmed) {
        return None;
    }
    bindings
        .get(trimmed)
        .cloned()
        .or_else(|| call_bindings.get(trimmed).cloned())
}

fn resolve_bound_scalar_literal(arg: &str, bindings: &HashMap<String, String>) -> String {
    let trimmed = arg.trim();
    let re_ident = Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("regex");
    if !re_ident.is_match(trimmed) {
        return trimmed.to_string();
    }
    bindings
        .get(trimmed)
        .cloned()
        .unwrap_or_else(|| trimmed.to_string())
}

fn is_scalar_literal_expr(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    if v.starts_with('"') && v.ends_with('"') {
        return true;
    }
    if v.starts_with('\'') && v.ends_with('\'') {
        return true;
    }
    if v.starts_with('`') && v.ends_with('`') && !v.contains("${") {
        return true;
    }
    if matches!(v, "true" | "false" | "null" | "undefined") {
        return true;
    }
    let num_re = Regex::new(r"^[0-9][0-9_]*(?:\.[0-9_]+)?$").expect("regex");
    num_re.is_match(v)
}

fn extract_object_like_arg(arg: &str) -> Option<String> {
    let trimmed = arg.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Some(trimmed.to_string());
    }
    let object_containing_re =
        Regex::new(r#"^\s*expect\s*\.\s*objectContaining\s*\((\{.*\})\)\s*$"#).expect("regex");
    object_containing_re
        .captures(trimmed)
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
}

fn parse_object_fields(object_src: &str) -> Vec<(String, String)> {
    let src = object_src.trim();
    let inner = src.strip_prefix('{').and_then(|s| s.strip_suffix('}'));
    let Some(inner) = inner else { return vec![] };

    let entries = split_top_level_args(inner);
    let mut out = Vec::new();
    for entry in entries {
        if entry.is_empty() {
            continue;
        }
        if let Some((k, v)) = split_field(&entry) {
            out.push((k, v));
        }
    }
    out
}

fn split_field(entry: &str) -> Option<(String, String)> {
    let mut depth_paren = 0i32;
    let mut depth_brace = 0i32;
    let mut depth_bracket = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut escaped = false;

    for (idx, ch) in entry.char_indices() {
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
            ':' if depth_paren == 0 && depth_brace == 0 && depth_bracket == 0 => {
                let key = entry[..idx]
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .to_string();
                let val = entry[idx + 1..].trim().to_string();
                return Some((key, val));
            }
            _ => {}
        }
    }
    let ident_re = Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("regex");
    let trimmed = entry.trim();
    if ident_re.is_match(trimmed) {
        return Some((trimmed.to_string(), trimmed.to_string()));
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
