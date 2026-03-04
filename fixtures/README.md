# Fixture Harness Inputs

This directory contains two fixture categories:

1. `cases/`: intentionally tiny deterministic harness fixtures.
2. `harvest/`: real-world corpora copied from `lossless-claw` and `sieve-lcm`.

## Tiny Cases (`cases/`)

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

## Harvested Corpus (`harvest/`)

Purpose:

1. Regression coverage over non-trivial, production-like tests.
2. Guard parser/extractor behavior against real assertion patterns.
3. Provide a slow end-to-end compare target for `ts-vitest` vs `rust-test`.

Metadata and provenance are in `fixtures/harvest/METADATA.md`.
