#!/usr/bin/env bash
# The crates.io surface: every publishable crate must package as it stands.
#
# `cargo package --no-verify` validates the manifest a publish would send — the
# required fields, the resolved dependency list with its exact pins, and the
# file set Cargo takes from version control — without building anything. The
# build a real publish performs is `cargo publish --dry-run`, which needs the
# registry; this check is the part CI can run on every push.
#
# `xtask` is deliberately absent: it is workspace automation and sets
# `publish = false`.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

# Dependency order: a crate appears after every crate it depends on, which is
# also the order `cargo publish` has to walk.
crates=(
  recast-ir
  recast-schema
  recast-rt
  recast-interop
  recast-testkit
  recast-report
  recast-frontend
  recast-analysis
  recast-translate
  recast-verify
  recast-orchestrator
  recast-c
)

for crate in "${crates[@]}"; do
  cargo package --quiet --no-verify -p "$crate" >/dev/null
  echo "packages $crate"
done

echo "the workspace packages for crates.io: ${#crates[@]} crate(s)"
