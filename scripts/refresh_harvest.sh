#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LOSSLESS_ROOT="${LOSSLESS_ROOT:-/root/git/lossless-claw}"
SIEVE_ROOT="${SIEVE_ROOT:-/root/git/sieve-lcm}"

if [[ ! -d "$LOSSLESS_ROOT/test" ]]; then
  echo "missing source directory: $LOSSLESS_ROOT/test" >&2
  exit 1
fi
if [[ ! -d "$SIEVE_ROOT/tests" ]]; then
  echo "missing source directory: $SIEVE_ROOT/tests" >&2
  exit 1
fi

mkdir -p "$REPO_ROOT/fixtures/harvest/lossless-claw" "$REPO_ROOT/fixtures/harvest/sieve-lcm"

rsync -a --delete "$LOSSLESS_ROOT/test/" "$REPO_ROOT/fixtures/harvest/lossless-claw/test/"
rsync -a --delete "$SIEVE_ROOT/tests/" "$REPO_ROOT/fixtures/harvest/sieve-lcm/tests/"

LOSSLESS_COMMIT="$(git -C "$LOSSLESS_ROOT" rev-parse HEAD)"
SIEVE_COMMIT="$(git -C "$SIEVE_ROOT" rev-parse HEAD)"
HARVEST_DATE="$(date -u +%F)"

cat > "$REPO_ROOT/fixtures/harvest/METADATA.md" <<META
# Harvest Metadata

This corpus is copied from upstream repositories for regression coverage in test-ir.

- Harvest date (UTC): $HARVEST_DATE
- Source (TypeScript ground corpus): $LOSSLESS_ROOT/test
- Source commit (lossless-claw): $LOSSLESS_COMMIT
- Source (Rust derived corpus): $SIEVE_ROOT/tests
- Source commit (sieve-lcm): $SIEVE_COMMIT

Layout in this repository:

- fixtures/harvest/lossless-claw/test/*.test.ts
- fixtures/harvest/sieve-lcm/tests/*.rs

Refresh procedure:

./scripts/refresh_harvest.sh
META

echo "harvest refreshed"
echo "  lossless-claw: $LOSSLESS_COMMIT"
echo "  sieve-lcm:     $SIEVE_COMMIT"
