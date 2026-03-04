# Fixture Harness Inputs

These fixtures are intentionally tiny and deterministic.

Purpose:

1. Provide basic pass/fail harness coverage before implementing comparator logic.
2. Exercise both `ground_truth -> derived` directions for TypeScript and Rust.
3. Include both stateless and stateful test semantics.

Each case directory has:

1. `ground_truth/` root
2. `derived/` root

Language-specific layout follows typical conventions:

1. TypeScript (Vitest): `test/*.test.ts`
2. Rust tests: `tests/*.rs`
