# test-ir

Scaffold for a language-agnostic test equivalence tool.

This repository currently includes:

1. Project spec: [`SPEC.md`](./SPEC.md)
2. Rust workspace scaffold:
   1. `crates/test-ir-core` (placeholder core crate)
   2. `crates/test-ir-cli` (placeholder CLI crate)
3. Fixture harness inputs under `fixtures/` for early development.

The main comparator/plugin implementation is intentionally not started yet.

## Quick Sanity Check

```bash
cargo check
```

## Fixture Harness

See [`fixtures/harness_cases.yaml`](./fixtures/harness_cases.yaml).

It defines trivial cross-language cases covering:

1. Stateless arithmetic pass/fail
2. Stateful counter pass/fail
3. Both directions for `ground_truth` (`ts-vitest` and `rust-test`)
