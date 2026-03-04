# Implementation Status

Last updated: 2026-03-04

This document tracks what is implemented in code vs what remains from [`SPEC.md`](./SPEC.md).

## Implemented

1. Rust workspace with core and CLI crates.
2. CLI commands:
1. `compare`
2. `harness`
3. Explicit side labels and language plugin selection in CLI.
4. Plugin registry with two plugin IDs:
1. `ts-vitest`
2. `rust-test`
5. Static suite compilation to internal IR:
1. test discovery
2. normalized test keys
3. source spans
4. setup action extraction (MVP subset)
5. predicate extraction (MVP subset)
6. Comparator behavior:
1. pairing by normalized key
2. setup sequence comparison
3. predicate set comparison
4. strict default severity
5. `--derived-stricter warning` downgrade mode for derived extras
7. Rustc-style text diagnostics and status summary output.
8. Fixture harness runner driven by `fixtures/harness_cases.yaml`.
9. Automated tests:
1. harness expected outcome matrix
2. stricter-derived warning policy behavior

## Current MVP Extraction Coverage

TypeScript (`ts-vitest`):

1. Discovers `*.test.ts` and `*.spec.ts`.
2. Parses `it(...)` and `test(...)` function bodies.
3. Extracts equality predicates from `expect(...).toBe(...)` and `expect(...).toEqual(...)`.
4. Extracts basic setup actions:
1. numeric `set` assignments
2. `+=` increments
3. object `.value` forms used by fixture harness

Rust (`rust-test`):

1. Discovers `*.rs`.
2. Parses `#[test] fn ...`.
3. Extracts equality predicates from `assert_eq!(...)`.
4. Extracts basic setup actions:
1. numeric `let` / `let mut` assignments
2. `+=` increments

## Not Yet Implemented

1. Full predicate-class coverage from spec section 9:
1. containment/pattern/numeric bounds/type/null/throw/mock-call-order families.
2. Async test attribute coverage beyond basic `#[test]` extraction (for example `#[tokio::test]`).
3. Setup extraction for hooks and broader fixture/mocking semantics (`beforeEach`, `beforeAll`, mock APIs).
4. Stimuli modeling in IR (currently omitted in MVP comparator behavior).
5. Capability negotiation and enforcement as a first-class contract object.
6. Hard-error surface for all unsupported constructs described in spec.
7. Stable and exhaustive diagnostic code catalog implementation.
8. Formal serialized IR schema and version negotiation at runtime.
9. Coverage needed for the motivating full-repo comparison (`lossless-claw` vs `sieve-lcm`).

## Next Implementation Focus

1. Expand parser support to `#[tokio::test]` and common assertion families in both plugins.
2. Add setup-hook extraction (`beforeEach`/`beforeAll`) for TS.
3. Introduce unsupported-construct hard-error reporting for known out-of-profile patterns.
4. Add regression tests using slices from motivating repositories.
