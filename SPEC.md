# Test IR Equivalence Spec (v1.1)

Status: Draft v1.1  
Audience: implementers of `test-ir` core and language plugins  
Primary use case: compare `ground_truth` tests vs `derived` tests and emit actionable diagnostics for iteration loops.

## 0. Revision History

1. `v1.0`: Initial draft with architecture, IR concepts, comparator semantics, and future setup options.
2. `v1.1`: Adds normative sections for conformance profile, normalization contract, severity matrix, diagnostic code catalog, and harness manifest schema.

## 1. Goals

1. Determine whether two test suites are behaviorally equivalent under a static test IR.
2. Support arbitrary languages through a plugin registry (v1 ships with TypeScript and Rust plugins).
3. Produce rustc-style, assertion-level diagnostics with source spans.
4. Fail by default on any non-equivalence.
5. Allow a flag to downgrade strictly-stronger `derived` checks to warnings.

## 2. Non-Goals (v1)

1. Runtime execution or trace-based equivalence.
2. Full semantic proof of arbitrary helper code across files.
3. Automatic rewriting/fixing of derived tests.
4. Non-text output formats (no JSON diagnostics in v1).

## 3. Terminology

1. `ground_truth`: reference side for severity policy.
2. `derived`: generated/transpiled/ported side being validated.
3. `predicate`: an asserted behavioral claim (value, error, call contract, bound, pattern, etc.).
4. `setup action`: a state-shaping action that influences test behavior (fixtures, stubs, env, clock, seeds).
5. `equivalent`: both sides produce the same normalized setup-action sequence and the same predicate set for each matched test.

## 4. CLI Contract

Every run must explicitly label sides:

```bash
test-ir compare \
  --ground-root <path> --ground-lang <plugin_id> \
  --derived-root <path> --derived-lang <plugin_id> \
  [--derived-stricter warning|error]
```

Default:

1. `--derived-stricter error`
2. Any mismatch is a failure.

Optional policy:

1. `--derived-stricter warning`: only mismatches classified as "derived stricter than ground_truth" are downgraded to warnings.
2. Ground-truth gaps remain errors.

## 5. Plugin Registry

## 5.1 Registry

Core owns a plugin registry keyed by stable `plugin_id` (for example: `ts-vitest`, `rust-test`).

Each plugin registers:

1. `plugin_id`
2. `version`
3. `language`
4. compiler functions
5. capability metadata

## 5.2 Plugin Interface

Each language plugin MUST implement:

1. `discover_tests(root) -> [TestFileHandle]`
2. `compile_file(handle, context) -> FileIR | CompileError`
3. `normalize_test_name(raw_name) -> normalized_name` (must obey core normalization contract)
4. `capabilities() -> CapabilitySet`

`context` includes side label (`ground_truth` or `derived`) and config flags.

## 5.3 Helper Resolution Rules (v1)

1. Plugins MAY inline helper effects only when helper definitions are in the same file.
2. If equivalence depends on unresolved cross-file helper semantics, plugin MUST emit hard error (`unsupported_cross_file_semantics`).

## 6. Name Matching

Assumption: same names modulo casing and separators.

Normalization rules:

1. Lowercase.
2. Treat snake/camel/kebab/space/punctuation as token separators.
3. Join tokens with `_`.
4. Strip empty tokens.

Matching key:

1. `normalized_file_stem::normalized_test_name`

Collision policy:

1. Ambiguous normalized keys are hard errors.

## 7. Canonical Test IR

IR is language-neutral and static.

## 7.1 SuiteIR

```text
SuiteIR {
  side: ground_truth | derived,
  language: string,
  root: string,
  files: [FileIR],
  compile_errors: [HardError]
}
```

## 7.2 FileIR

```text
FileIR {
  path: string,
  normalized_file_stem: string,
  tests: [TestCaseIR]
}
```

## 7.3 TestCaseIR

```text
TestCaseIR {
  key: string,                      // normalized_file_stem::normalized_test_name
  raw_name: string,
  normalized_name: string,
  source_span: Span,
  setup_actions: [SetupAction],     // ordered, see section 8
  stimuli: [Stimulus],              // calls / inputs under test
  predicates: [Predicate],          // unordered set for equivalence checks
  predicate_spans: map<predicate_id, Span>
}
```

## 7.4 Span

```text
Span { file: string, line: u32, col: u32 }
```

## 8. Setup Action Model (Chosen v1 Approach)

v1 uses **action-sequence equivalence**.

A plugin MUST extract an ordered sequence of normalized setup actions that affect test state, including applicable setup hooks in scope (for example `beforeEach`, `beforeAll`) and in-test setup statements.

Supported action kinds (minimum v1 set):

1. `fixture_create(type, binding, args_norm)`
2. `mock_define(target, mode)` where mode includes return/throw/impl details
3. `mock_reset(target)`
4. `env_set(key, value_norm)`
5. `env_unset(key)`
6. `clock_set(instant_norm)` / `clock_reset`
7. `seed_data(store, payload_hash_or_norm)`
8. `state_write(target, value_norm)` for explicit local setup writes that feed assertions

Rules:

1. Order matters.
2. Same action kind with different normalized payload is non-equivalent.
3. Missing/extra setup action is non-equivalent.
4. Unknown setup construct required for interpretation is hard error.

## 9. Predicate Model

A predicate is a normalized behavioral claim. Predicate IDs are stable within a test.

Minimum predicate kinds (all first-class in v1):

1. `eq(subject, expected)`
2. `neq(subject, expected)`
3. `contains(subject, fragment)`
4. `not_contains(subject, fragment)`
5. `matches_regex(subject, pattern)`
6. `gt/gte/lt/lte(subject, value)`
7. `is_null/is_not_null(subject)`
8. `is_undefined/is_defined(subject)` (or option equivalent)
9. `is_type(subject, type_name)`
10. `throws(error_matcher)` / `returns_err(error_matcher)`
11. `mock_call_count(target, op, count)` where `op in {eq,gte,lte}`
12. `mock_call_args(target, call_index_or_any, matcher)`
13. `mock_call_order(order_constraints)`

Matcher semantics are strict:

1. `objectContaining(...)` and exact object equality are **not equivalent**.
2. Subset, exact, and pattern matchers are distinct predicate forms.

## 10. Equivalence Algorithm

## 10.1 Compile Phase

1. Load both plugins from registry.
2. Discover tests for each side.
3. Compile each test file to IR.
4. If any hard compile error exists, run fails.

## 10.2 Pairing Phase

1. Match tests by normalized key.
2. `ground_truth` unmatched tests -> error.
3. `derived` unmatched tests -> error by default; warning only when `--derived-stricter warning`.

## 10.3 Per-Test Comparison

For each matched pair:

1. Compare setup action sequences (ordered exact equivalence).
2. Compare stimuli.
3. Compare predicate sets.
4. Compare mock contracts (count, args, order) as predicates.

Classification:

1. `missing_in_derived` (ground predicate/setup absent in derived) -> error.
2. `extra_in_derived` (derived-only predicate/setup/test) -> error, or warning with downgrade flag.
3. `shape_mismatch` (same intent slot but different matcher semantics) -> error unless classified as strict-derived-only and downgrade flag is enabled.
4. `unsupported_construct` -> hard error.

Pass criteria:

1. `PASS`: no errors/warnings.
2. `PASS (with warnings)`: only downgraded derived-stricter findings and no errors.
3. `FAIL`: any error or hard error.

## 11. Severity Policy

Default (`--derived-stricter error`):

1. Any non-equivalence is an error.

Downgrade mode (`--derived-stricter warning`):

1. Derived extra tests/predicates/setup actions may be warnings.
2. Ground-truth missing coverage always error.
3. Hard errors always fail.

## 12. Hard Error Conditions

The following are hard errors (non-downgradable):

1. Parse failure for relevant test sections.
2. Unsupported construct needed to derive setup/stimulus/predicate semantics.
3. Unresolved cross-file helper semantics needed for equivalence.
4. Ambiguous normalized test key collisions.
5. Plugin capability mismatch for required predicate classes.

## 13. Diagnostics (rustc-style text)

Output is plain text only.

Diagnostic requirements:

1. Assertion-level granularity.
2. Source spans for both sides.
3. Stable error codes.
4. Clear fix direction for derived side.

Example:

```text
error[TI1003]: predicate mismatch: exact object equality vs subset matcher
  --> ground_truth: test/lcm-tools.test.ts:142:5
   |
142| expect(retrieval.grep).toHaveBeenCalledWith(expect.objectContaining({ conversationId: 42 }))
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   |
  ::: derived: tests/lcm_tools.rs:368:5
   |
368| assert_eq!(grep_calls[0].conversation_id, Some(42));
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   |
   = note: matcher semantics differ; subset matcher is not equivalent to exact full-argument contract
   = help: align derived predicate semantics with ground_truth
```

Example setup mismatch:

```text
error[TI2001]: setup action sequence differs
  --> ground_truth: test/summarize.test.ts:57:5
   |
57 | vi.clearAllMocks();
   | ^^^^^^^^^^^^^^^^^^
   |
  ::: derived: tests/summarize.rs:...:...
   |
   = note: missing corresponding `mock_reset` action in derived setup sequence
```

## 14. Capability Negotiation

Core computes required predicate/setup capabilities from both suites.

Rules:

1. If a side uses a predicate kind not supported by its plugin compiler, emit hard error.
2. Plugins must declare support explicitly.
3. No silent fallback to weaker semantics.

## 15. Versioning

1. IR schema is versioned (`ir_version = 1`).
2. Plugins declare compatible IR versions.
3. Core rejects incompatible plugin/schema combinations with hard error.

## 16. Future Work (If v1 Setup Model Proves Too Strict)

v1 uses setup **action-sequence equivalence**. If false negatives are too high, consider:

## 16.1 Future Option 2: Abstract State-Fact Equivalence

Compile setup into normalized state facts (for example mock return maps, clock state, env map), then compare fact sets rather than raw action sequences.

Tradeoffs:

1. Better behavioral matching across syntactic differences.
2. Higher compiler complexity and inference risk.

## 16.2 Future Option 3: Constraint-Based Equivalence

Encode setup semantics as constraints and check logical equivalence/implication.

Tradeoffs:

1. Strongest semantic notion of equivalence.
2. Highest implementation complexity and likely lower explainability.

## 17. Implementation Order (v1)

1. Build core comparator + registry scaffolding.
2. Implement `ts-vitest` plugin compiler to SuiteIR.
3. Implement `rust-test` plugin compiler to SuiteIR.
4. Implement test matching + mismatch classification.
5. Implement rustc-style diagnostics.
6. Add policy flag `--derived-stricter`.

## 18. Conformance Profile (v1.1)

This section defines what MUST be supported for an implementation to claim `v1.1` conformance.

Core requirements:

1. Bidirectional comparison with explicit `ground_truth` and `derived` labels.
2. Static-only analysis (no runtime execution required).
3. Setup action sequence comparison (ordered).
4. Predicate set comparison.
5. Rustc-style plain text diagnostics with stable error codes.

Plugin requirements:

1. `ts-vitest` plugin MUST support:
1. test discovery in `*.test.ts` and `*.spec.ts`
2. extraction of `it(...)` / `test(...)` blocks
3. equality predicates from `toBe` and `toEqual`
4. simple setup writes/increments used in v1 fixture harness
2. `rust-test` plugin MUST support:
1. test discovery in `*.rs`
2. extraction of `#[test] fn ...`
3. equality predicates from `assert_eq!`
4. simple setup writes/increments used in v1 fixture harness
3. Required semantics beyond supported profile MUST produce hard errors (no silent fallback).

## 19. Normalization Contract (v1.1)

Name normalization:

1. Lowercase all alphanumeric tokens.
2. Normalize camel/snake/kebab/space/punctuation separators to `_`.
3. Collapse repeated separators.
4. Trim leading/trailing separators.

Expression normalization (minimum):

1. Remove insignificant whitespace.
2. Preserve operator and literal tokens.
3. Preserve property access as-is (for example `counter.value`).
4. No algebraic rewrites in v1.1 (for example no commutativity transforms).

Setup action normalization (minimum):

1. Kind + target + normalized value define setup identity.
2. Setup sequence order is significant.

## 20. Severity Matrix (v1.1)

| Mismatch class | `--derived-stricter error` | `--derived-stricter warning` |
|---|---|---|
| Missing test in derived | error | error |
| Extra test in derived | error | warning |
| Missing setup action in derived | error | error |
| Extra setup action in derived | error | warning |
| Missing predicate in derived | error | error |
| Extra predicate in derived | error | warning |
| Shape mismatch (non-equivalent semantics) | error | error unless classified as strict-derived-only |
| Unsupported construct | hard error | hard error |

Exit semantics:

1. Any `error` or `hard error` => `FAIL`.
2. No errors and at least one warning => `PASS_WITH_WARNINGS`.
3. No errors/warnings => `PASS`.

## 21. Diagnostic Code Catalog (v1.1)

Reserved code ranges:

1. `TI0xxx`: framework and normalization errors.
2. `TI1xxx`: predicate equivalence errors.
3. `TI2xxx`: setup equivalence errors.
4. `TI3xxx`: test pairing and membership errors.

Known codes (minimum set in v1.1):

1. `TI0002`: normalized key collision.
2. `TI1001`: predicate missing in derived.
3. `TI1002`: extra predicate in derived.
4. `TI2001`: setup action mismatch at aligned position.
5. `TI2002`: setup action missing in derived.
6. `TI2003`: extra setup action in derived.
7. `TI3001`: test missing in derived.
8. `TI3002`: extra test in derived.

## 22. Harness Manifest Schema (v1.1)

`harness_cases.yaml` is normative for fixture-driven validation.

Required top-level fields:

1. `version: <u32>`
2. `cases: [case]`

Required case fields:

1. `id: string`
2. `description: string`
3. `expected_outcome: "pass" | "fail"`
4. `ground_lang: plugin_id`
5. `derived_lang: plugin_id`
6. `ground_root: path`
7. `derived_root: path`

Path resolution:

1. Absolute paths are used directly.
2. Relative paths may resolve from current working directory.
3. If not found, relative paths may resolve from manifest directory.
4. If still not found, resolver may try one parent directory above manifest (for repo-relative manifests).
