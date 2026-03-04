use std::fs;

use tempfile::TempDir;
use test_ir_core::{compile_suite, PluginId};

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
    let atoms: Vec<_> = suite.tests[0].predicates.iter().map(|p| p.atom.clone()).collect();

    assert!(atoms.iter().any(|a| {
        a.kind == "gte" && a.lhs == "complete.calls.len()" && a.rhs == "1"
    }));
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
    let atoms: Vec<_> = suite.tests[0].predicates.iter().map(|p| p.atom.clone()).collect();
    assert!(atoms.iter().any(|a| {
        a.kind == "contains" && a.lhs == "run().error" && a.rhs == "\"boom\""
    }));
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
    let atoms: Vec<_> = suite.tests[0].predicates.iter().map(|p| p.atom.clone()).collect();
    assert!(atoms.iter().any(|a| {
        a.kind == "eq" && a.lhs == "typeofrawmessage" && a.rhs == "\"string\""
    }));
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
    let atoms: Vec<_> = suite.tests[0].predicates.iter().map(|p| p.atom.clone()).collect();
    assert!(atoms.iter().any(|a| a.kind == "neq" && a.lhs == "value" && a.rhs == "5"));
}

#[test]
fn rust_let_expect_binding_emits_presence_predicate() {
    let suite = compile_rust(
        r#"#[test]
fn presence_from_expect_binding() {
    let conversation = store
        .get_conversation_by_session_id("abc")
        .expect("ok")
        .expect("exists");
    assert_eq!(conversation.id, 1);
}
"#,
    );

    assert_eq!(suite.tests.len(), 1);
    let atoms: Vec<_> = suite.tests[0].predicates.iter().map(|p| p.atom.clone()).collect();
    assert!(atoms.iter().any(|a| {
        a.kind == "is_present" && a.lhs == "conversation" && a.rhs.is_empty()
    }));
}
