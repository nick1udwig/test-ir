# test-ir

MVP scaffold for a language-agnostic static test equivalence tool.

This repository currently includes:

1. Project spec: [`SPEC.md`](./SPEC.md)
2. Rust workspace:
   1. `crates/test-ir-core` (MVP comparator + plugins)
   2. `crates/test-ir-cli` (CLI)
3. Fixture harness inputs under `fixtures/` for early development.

## Quick Sanity Check

```bash
cargo test
```

## Compare Command

```bash
cargo run -p test-ir-cli -- compare \
  --ground-root fixtures/cases/add_pass_ts_ground/ground_truth \
  --ground-lang ts-vitest \
  --derived-root fixtures/cases/add_pass_ts_ground/derived \
  --derived-lang rust-test
```

## Harness Command

See [`fixtures/harness_cases.yaml`](./fixtures/harness_cases.yaml).

Run all fixture cases:

```bash
cargo run -p test-ir-cli -- harness --manifest fixtures/harness_cases.yaml
```

Harness coverage:

1. Stateless arithmetic pass/fail
2. Stateful counter pass/fail
3. Both directions for `ground_truth` (`ts-vitest` and `rust-test`)
