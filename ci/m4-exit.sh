#!/usr/bin/env bash
# M4 progress: configuration conditions reach the generated crate.
#
# Every case under corpus/m4/ is exported with the build flags its export.json
# records, then translated and verified against the C original compiled with the
# same flags. The script also checks that the crate keeps the conditions as
# `#[cfg]` attributes, that the manifest declares the features, that the crate
# builds with and without its default features, and that conditions ferricast does
# not classify are refused by name.
#
# This is not the M4 exit criteria of docs/project/roadmap.md: macro use sites
# are still expanded, and the configuration modes (`listed`, `derived`) are not
# implemented. It reports what the current build point covers.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

exporter="$root/exporter/build/ferricast-exporter"
if [[ ! -x "$exporter" ]]; then
  echo "missing $exporter; build exporter/ first" >&2
  exit 4
fi

cargo build --quiet -p ferricast-cli
ferricast="$root/target/debug/ferricast"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

total_calls=0
passed_calls=0
cases=0
failures=0

for case_dir in corpus/m4/*/; do
  [[ -f "$case_dir/source.c" && -f "$case_dir/case.json" ]] || continue
  name=$(basename "$case_dir")
  out="$work/$name"
  mkdir -p "$out/ast"

  python3 - "$root" "$case_dir" "$out" <<'PY'
import json
import os
import sys

root, case_dir, out = sys.argv[1], sys.argv[2], sys.argv[3]
source = os.path.abspath(os.path.join(case_dir, "source.c"))
export_path = os.path.join(case_dir, "export.json")
flags = {"std": "c11", "defines": []}
if os.path.exists(export_path):
    with open(export_path, encoding="utf-8") as handle:
        flags = {**flags, **json.load(handle)}
defines = " ".join(f"-D{name}" for name in flags["defines"])
command = {
    "directory": root,
    "file": source,
    "command": (
        f"clang -std={flags['std']} {defines} -c {source} "
        f"-o {os.path.join(os.path.dirname(out), 'case.o')}"
    ),
}
with open(os.path.join(out, "compile_commands.json"), "w", encoding="utf-8") as handle:
    json.dump([command], handle, indent=2)
PY

  if ! "$ferricast" export --compdb "$out/compile_commands.json" --exporter "$exporter" \
      --out "$out" >/dev/null; then
    echo "FAIL $name: export" >&2
    failures=$((failures + 1))
    continue
  fi
  if ! "$ferricast" analyze --out "$out" >/dev/null; then
    echo "FAIL $name: analyze" >&2
    failures=$((failures + 1))
    continue
  fi
  if ! "$ferricast" translate --out "$out" >/dev/null; then
    echo "FAIL $name: translate" >&2
    failures=$((failures + 1))
    continue
  fi

  if ! python3 - "$case_dir" "$out" <<'PY'; then
import json
import os
import sys

case_dir, out = sys.argv[1], sys.argv[2]
expect_path = os.path.join(case_dir, "expect.json")
if not os.path.exists(expect_path):
    raise SystemExit(0)
with open(expect_path, encoding="utf-8") as handle:
    expect = json.load(handle)

problems = []
with open(os.path.join(out, "rust/src/lib.rs"), encoding="utf-8") as handle:
    lib = handle.read()
for line in expect.get("contains", []):
    if line not in lib:
        problems.append(f"generated crate is missing {line!r}")
for line in expect.get("absent", []):
    if line in lib:
        problems.append(f"generated crate still has {line!r}")
with open(os.path.join(out, "rust/Cargo.toml"), encoding="utf-8") as handle:
    manifest = handle.read()
for line in expect.get("manifest_contains", []):
    if line not in manifest:
        problems.append(f"manifest is missing {line!r}")
if problems:
    print("\n".join(problems), file=sys.stderr)
    raise SystemExit(1)
PY
    echo "FAIL $name: generated crate" >&2
    failures=$((failures + 1))
    continue
  fi

  # The manifest must build as emitted, and the other configuration must be
  # expressible: with the default features off the crate still compiles.
  if ! (cd "$out/rust" && cargo build --quiet --offline 2>/dev/null); then
    echo "FAIL $name: generated crate does not build with its default features" >&2
    failures=$((failures + 1))
    continue
  fi
  if ! (cd "$out/rust" && cargo build --quiet --offline --no-default-features 2>/dev/null); then
    echo "FAIL $name: generated crate does not build without default features" >&2
    failures=$((failures + 1))
    continue
  fi

  if ! "$ferricast" verify --case "$case_dir/case.json" --source "$case_dir/source.c" \
      --out "$out" --format json --min-kill-rate 95 >"$out/report.json"; then
    echo "FAIL $name: verify" >&2
    cat "$out/report.json" >&2 || true
    failures=$((failures + 1))
    continue
  fi

  read -r calls passed < <(python3 - "$out/report.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    report = json.load(handle)
print(report["calls"][1], report["calls"][0])
PY
)
  total_calls=$((total_calls + calls))
  passed_calls=$((passed_calls + passed))
  cases=$((cases + 1))
  echo "pass $name: V2 $passed/$calls"
done

# Conditions ferricast cannot classify are refused by name instead of becoming a
# cfg that selects code the C build never compiled.
refuse() {
  local label=$1
  local source=$2
  local stage=$3
  local needle=$4
  local dir
  dir=$(mktemp -d "$work/refuse-XXXXXX")
  mkdir -p "$dir/out/ast"
  python3 - "$dir" "$source" <<'PY'
import json
import os
import sys

directory, source = sys.argv[1], sys.argv[2]
command = {
    "directory": directory,
    "file": source,
    "command": f"clang -std=c11 -c {source} -o {os.path.join(directory, 'case.o')}",
}
with open(os.path.join(directory, "compile_commands.json"), "w", encoding="utf-8") as handle:
    json.dump([command], handle, indent=2)
PY
  if ! "$ferricast" export --compdb "$dir/compile_commands.json" --exporter "$exporter" \
      --out "$dir/out" >/dev/null 2>&1; then
    echo "FAIL refusal $label: export" >&2
    failures=$((failures + 1))
    return
  fi
  local report="$dir/report.txt"
  if "$ferricast" "$stage" --out "$dir/out" >/dev/null 2>"$report"; then
    echo "FAIL refusal $label: $stage accepted it" >&2
    failures=$((failures + 1))
    return
  fi
  if ! grep -q "$needle" "$report"; then
    echo "FAIL refusal $label: message does not name $needle" >&2
    cat "$report" >&2
    failures=$((failures + 1))
    return
  fi
  echo "pass refusal $label"
}

cat >"$work/value.c" <<'EOF'
#if VERSION >= 3
int version_gated(void) {
    return 3;
}
#else
int version_gated(void) {
    return 0;
}
#endif
EOF

cat >"$work/compiler.c" <<'EOF'
#ifdef __GNUC__
int compiler_gated(void) {
    return 1;
}
#endif
EOF

cat >"$work/value-bare.c" <<'EOF'
#define VERSION 3
#if VERSION
int version_gated(void) {
    return 1;
}
#endif
EOF

cat >"$work/statement.c" <<'EOF'
int pick(int x) {
#if defined(USE_FAST)
    return x + 1;
#else
    return x - 1;
#endif
}
EOF

cat >"$work/field.c" <<'EOF'
struct point {
    int x;
#ifdef PADDED
    int y;
#else
    int z;
#endif
};

int point_x(struct point value) {
    return value.x;
}
EOF

refuse "value-atom" "$work/value.c" analyze "value atom"
refuse "compiler-atom" "$work/compiler.c" translate "compiler atom"
refuse "statement-condition" "$work/statement.c" translate "statement-level condition"
refuse "value-atom-bare" "$work/value-bare.c" translate "value atom"
refuse "field-condition" "$work/field.c" analyze "field-level condition"

# A macro redefined after #undef is one definition, the one in force, not a
# duplicate the schema rejects.
cat >"$work/redefine.c" <<'EOF'
#define LIMIT 1
#undef LIMIT
#define LIMIT 2
int get(void) { return LIMIT; }
EOF
dir=$(mktemp -d "$work/redefine-XXXXXX")
mkdir -p "$dir/out/ast"
python3 - "$dir" "$work/redefine.c" <<'PY'
import json
import os
import sys

directory, source = sys.argv[1], sys.argv[2]
command = {
    "directory": directory,
    "file": source,
    "command": f"clang -std=c11 -c {source} -o {os.path.join(directory, 'case.o')}",
}
with open(os.path.join(directory, "compile_commands.json"), "w", encoding="utf-8") as handle:
    json.dump([command], handle, indent=2)
PY
if ! "$ferricast" export --compdb "$dir/compile_commands.json" --exporter "$exporter" \
    --out "$dir/out" >/dev/null 2>&1; then
  echo "FAIL redefine: export" >&2
  failures=$((failures + 1))
elif ! python3 - "$dir" <<'PY'
import glob
import json
import sys

(path,) = glob.glob(sys.argv[1] + "/out/ast/*.tast")
document = json.load(open(path))
macros = document["translation_units"][0]["macros"]
keep = [item for item in macros if item["name"] == "LIMIT"]
sys.exit(0 if len(keep) == 1 and keep[0]["body"] == "2" else 1)
PY
then
  echo "FAIL redefine: the export does not keep the last definition" >&2
  failures=$((failures + 1))
else
  echo "pass redefine: the last definition after #undef is the one exported"
fi

if ((failures > 0)); then
  echo "$failures M4 check(s) failed" >&2
  exit 1
fi
if ((cases == 0)); then
  echo "no M4 cases ran" >&2
  exit 1
fi
if ((passed_calls != total_calls)); then
  echo "V2 differential passed $passed_calls of $total_calls calls" >&2
  exit 1
fi
echo "M4 configuration: $passed_calls/$total_calls calls agree across $cases case(s); refusals hold"
