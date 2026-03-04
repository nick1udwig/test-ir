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
    let to_be =
        Regex::new(r#"expect\s*\(([^)]*?)\)\s*\.(?:toBe|toEqual)\s*\(([^)]*?)\)"#).expect("regex");

    for cap in to_be.captures_iter(body) {
        let Some(m) = cap.get(0) else { continue };
        let lhs = normalize_expr(&cap[1]);
        let rhs = normalize_expr(&cap[2]);
        out.push(Predicate {
            atom: PredicateAtom {
                kind: "eq".to_string(),
                lhs,
                rhs,
            },
            span: span_from_offset(file, src, body_offset + m.start()),
        });
    }

    out.sort_by_key(|p| (p.span.line, p.span.col));
    out
}

fn normalize_expr(input: &str) -> String {
    input
        .trim()
        .trim_end_matches(';')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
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
    let mut escaped = false;

    for (idx, ch) in src.char_indices().skip_while(|(i, _)| *i < open_idx) {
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
