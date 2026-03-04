use std::fs;

use tempfile::TempDir;
use test_ir_core::{PluginId, compile_suite};

fn compile_ts(source: &str) -> test_ir_core::SuiteIr {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join("ground");
    fs::create_dir_all(root.join("test")).expect("mkdir");
    fs::write(root.join("test/sample.test.ts"), source).expect("write ts");
    compile_suite(PluginId::TsVitest, &root).expect("compile ts")
}

fn compile_rust(source: &str) -> test_ir_core::SuiteIr {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join("derived");
    fs::create_dir_all(root.join("tests")).expect("mkdir");
    fs::write(root.join("tests/sample.rs"), source).expect("write rust");
    compile_suite(PluginId::RustTest, &root).expect("compile rust")
}

#[test]
fn ts_to_have_been_called_with_object_containing_is_lowered() {
    let suite = compile_ts(
        r#"import { expect, it, vi } from "vitest";
it("called with", () => {
  const complete = vi.fn();
  complete({ conversationId: 42, when: Date.now() });
  expect(vi.mocked(complete)).toHaveBeenCalledWith(
    expect.objectContaining({ conversationId: 42, when: expect.any(Number) })
  );
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();

    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "gte" && a.lhs == "complete.calls.len()" && a.rhs == "1" })
    );
    assert!(atoms.iter().any(|a| {
        a.kind == "eq" && a.lhs == "complete.calls[0].conversationid" && a.rhs == "42"
    }));
    assert!(atoms.iter().any(|a| {
        a.kind == "is_present" && a.lhs == "complete.calls[0].when" && a.rhs.is_empty()
    }));
}

#[test]
fn ts_rejects_to_throw_is_parsed() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("rejects", async () => {
  const run = async () => { throw new Error("boom"); };
  await expect(run()).rejects.toThrow("boom");
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "contains" && a.lhs == "run().error" && a.rhs == "\"boom\"" })
    );
}

#[test]
fn ts_to_be_typeof_uses_typeof_equality() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("type", () => {
  const rawMessage = "x";
  expect(rawMessage).toBeTypeOf("string");
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "typeofrawmessage" && a.rhs == "\"string\"" })
    );
}

#[test]
fn ts_scalar_const_binding_is_resolved_for_matcher_rhs() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("scalar binding", () => {
  const expected = "HEARTBEAT_OK";
  expect(result.content).toBe(expected);
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "result.content" && a.rhs == "\"heartbeatok\"" })
    );
}

#[test]
fn ts_string_literals_starting_with_as_are_preserved() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("assistant literal", () => {
  expect("assistant").toBe("assistant");
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "\"assistant\"" && a.rhs == "\"assistant\"" })
    );
}

#[test]
fn ts_to_equal_object_containing_is_lowered_to_field_predicates() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("object containing lower", () => {
  expect(expandCalls[0]?.args?.[0]).toEqual(
    expect.objectContaining({ summaryId: "sumA", tokenCap: 120 })
  );
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(atoms.iter().any(|a| {
        a.kind == "eq"
            && a.lhs.ends_with(".summaryid")
            && a.lhs.contains("expandcalls[0]")
            && a.rhs == "\"suma\""
    }));
    assert!(atoms.iter().any(|a| {
        a.kind == "eq"
            && a.lhs.ends_with(".tokencap")
            && a.lhs.contains("expandcalls[0]")
            && a.rhs == "120"
    }));
}

#[test]
fn ts_to_equal_named_object_literal_binding_is_lowered_to_fields() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("named object lower", () => {
  const expectedResult = {
    totalTokens: 100,
    status: "ok",
  };
  const result = {
    totalTokens: 100,
    status: "ok",
  };
  expect(result).toEqual(expectedResult);
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.totaltokens" && a.rhs == "100")
    );
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.status" && a.rhs == "\"ok\"")
    );
}

#[test]
fn ts_to_equal_named_helper_result_binding_lowers_scalar_object_fields() {
    let suite = compile_ts(
        r#"import { expect, it } from "vitest";
it("named helper result lower", () => {
  const expectedResult = makeExpansionResult({
    expansions: [{ summaryId: "sum_a" }],
    totalTokens: 100,
    status: "ok",
  });
  const result = expectedResult;
  expect(result).toEqual(expectedResult);
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.totaltokens" && a.rhs == "100")
    );
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.status" && a.rhs == "\"ok\"")
    );
    assert!(
        !atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.expansions")
    );
}

#[test]
fn ts_setup_actions_parse_postfix_increments() {
    let suite = compile_ts(
        r#"import { it } from "vitest";
it("setup ++", () => {
  let callCount = 0;
  callCount++;
});
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let setups: Vec<_> = suite.tests[0]
        .setup_actions
        .iter()
        .map(|a| a.atom.clone())
        .collect();
    assert!(
        setups
            .iter()
            .any(|a| a.kind == "set" && a.target == "callCount" && a.value == "0")
    );
    assert!(
        setups
            .iter()
            .any(|a| a.kind == "inc" && a.target == "callCount" && a.value == "1")
    );
}

#[test]
fn rust_assert_ne_macro_is_parsed() {
    let suite = compile_rust(
        r#"#[test]
fn not_equal() {
    let value = 7;
    assert_ne!(value, 5);
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "neq" && a.lhs == "value" && a.rhs == "5")
    );
}

#[test]
fn rust_scalar_let_binding_is_resolved_for_assert_eq_rhs() {
    let suite = compile_rust(
        r#"#[test]
fn scalar_binding_rhs() {
    let expected = "heartbeat_ok";
    assert_eq!(message.content, expected);
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms.iter().any(|a| {
            a.kind == "eq" && a.lhs == "message.content" && a.rhs == "\"heartbeatok\""
        })
    );
}

#[test]
fn rust_scalar_let_binding_with_to_string_is_resolved_for_assert_eq_rhs() {
    let suite = compile_rust(
        r#"#[test]
fn scalar_binding_rhs_to_string() {
    let expected = "sum_leaf_abc123".to_string();
    assert_eq!(result.id, expected);
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "result.id" && a.rhs == "\"sumleafabc123\"" })
    );
}

#[test]
fn rust_let_expect_binding_emits_presence_predicate() {
    let suite = compile_rust(
        r#"#[test]
fn presence_from_expect_binding() {
    let leaf_summary = Some("sum_1")
        .expect("ok")
        .expect("exists");
    assert_eq!(leaf_summary, "sum_1");
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "is_present" && a.lhs == "leafsummary" && a.rhs.is_empty() })
    );
}

#[test]
fn rust_let_expect_binding_for_file_id_emits_presence_predicate() {
    let suite = compile_rust(
        r#"#[test]
fn presence_from_file_id_binding() {
    let file_id = Regex::new("file_[a-z0-9]+")
        .expect("regex")
        .find("file_deadbeef")
        .map(|m| m.as_str().to_string())
        .expect("file id");
    assert_eq!(file_id, "file_deadbeef");
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "is_present" && a.lhs == "fileid" && a.rhs.is_empty())
    );
}

#[test]
fn rust_let_expect_binding_does_not_emit_generic_conversation_presence() {
    let suite = compile_rust(
        r#"#[test]
fn no_generic_presence_binding() {
    let conversation = Some(1).expect("exists");
    assert_eq!(conversation, 1);
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        !atoms
            .iter()
            .any(|a| { a.kind == "is_present" && a.lhs == "conversation" && a.rhs.is_empty() })
    );
}

#[test]
fn rust_expect_binding_for_conversation_emits_presence() {
    let suite = compile_rust(
        r#"#[test]
fn infers_presence() {
    let conversation = store
        .get_or_create_conversation("s", None)
        .expect("ok");
    assert_eq!(conversation.conversation_id, 1);
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "is_present" && a.lhs == "conversation" && a.rhs.is_empty() })
    );
}

#[test]
fn rust_setup_actions_parse_wrapped_counters_and_ref_increments() {
    let suite = compile_rust(
        r#"use std::sync::Arc;
use parking_lot::Mutex;

#[test]
fn setup_counters() {
    let normal_calls = Arc::new(Mutex::new(0_i64));
    let normal_calls_ref = normal_calls.clone();
    *normal_calls_ref.lock() += 1;
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let setups: Vec<_> = suite.tests[0]
        .setup_actions
        .iter()
        .map(|a| a.atom.clone())
        .collect();
    assert!(
        setups
            .iter()
            .any(|a| a.kind == "set" && a.target == "normal_calls" && a.value == "0")
    );
    assert!(
        setups
            .iter()
            .any(|a| a.kind == "inc" && a.target == "normal_calls_ref" && a.value == "1")
    );
}

#[test]
fn rust_nested_contains_inside_any_does_not_misparse_as_top_level_contains() {
    let suite = compile_rust(
        r#"#[test]
fn nested_contains() {
    assert!(messages.iter().any(|message| message.content.is_some_and(|text| text.contains("<summaryid="))));
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(!atoms.iter().any(|a| a.kind == "contains"));
    assert!(atoms.iter().any(|a| a.kind == "eq" && a.rhs == "true"));
}

#[test]
fn rust_nested_contains_inside_any_with_as_str_does_not_misparse() {
    let suite = compile_rust(
        r#"#[test]
fn nested_contains_with_as_str() {
    assert!(
        assemble_result
            .messages
            .iter()
            .any(|message| message.content.as_str().is_some_and(|text| text.contains("<summary id=")))
    );
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(!atoms.iter().any(|a| a.kind == "contains"));
    assert!(atoms.iter().any(|a| a.kind == "eq" && a.rhs == "true"));
}

#[test]
fn rust_assert_eq_struct_literal_emits_field_predicates() {
    let suite = compile_rust(
        r#"#[derive(Debug, PartialEq)]
struct ExpandInput {
    summary_id: &'static str,
    token_cap: Option<i32>,
    include_messages: Option<bool>,
}

#[test]
fn struct_eq_fields() {
    let call = ExpandInput { summary_id: "sum_a", token_cap: Some(300), include_messages: Some(true) };
    assert_eq!(
        call,
        ExpandInput {
            summary_id: "sum_a",
            token_cap: Some(300),
            include_messages: Some(true),
        }
    );
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "call.summaryid" && a.rhs == "\"suma\"" })
    );
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "call.tokencap" && a.rhs == "300" })
    );
    assert!(
        atoms
            .iter()
            .any(|a| { a.kind == "eq" && a.lhs == "call.includemessages" && a.rhs == "true" })
    );
}

#[test]
fn rust_match_describe_summary_arm_emits_result_type_predicate() {
    let suite = compile_rust(
        r#"#[test]
fn describe_summary_match() {
    match result.result {
        DescribeResultType::Summary(summary) => {
            assert_eq!(summary.id, "sum_1");
        }
        DescribeResultType::File(_) => panic!("expected summary"),
    }
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.type" && a.rhs == "\"summary\"")
    );
}

#[test]
fn rust_match_describe_file_arm_emits_result_type_predicate() {
    let suite = compile_rust(
        r#"#[test]
fn describe_file_match() {
    match result.result {
        DescribeResultType::Summary(_) => panic!("expected file"),
        DescribeResultType::File(file) => {
            assert_eq!(file.storage_uri, "s3://bucket/data.csv");
        }
    }
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(
        atoms
            .iter()
            .any(|a| a.kind == "eq" && a.lhs == "result.type" && a.rhs == "\"file\"")
    );
}

#[test]
fn rust_regex_is_match_assert_emits_matches_regex_predicate() {
    let suite = compile_rust(
        r#"#[test]
fn regex_match() {
    let error = "Expansion authorization failed: Grant has expired"
        .to_lowercase()
        .replace(' ', "");
    assert!(Regex::new("(?i)authorizationfailed.expired").unwrap().is_match(&error));
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0]
        .predicates
        .iter()
        .map(|p| p.atom.clone())
        .collect();
    assert!(atoms.iter().any(|a| {
        a.kind == "matches_regex" && a.lhs == "error" && a.rhs == "/authorizationfailed.expired/i"
    }));
}
