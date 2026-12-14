![ferricast: verified C and C++ to Rust translation](docs/assets/banner.jpg)

# ferricast

**Verified C/C++ to Rust translation.** Ownership-aware, deterministic, and honest about what it proved.

[![CI](https://img.shields.io/github/actions/workflow/status/picklem0b/ferricast/ci.yml?branch=main&label=CI&logo=githubactions&logoColor=white)](https://github.com/picklem0b/ferricast/actions/workflows/ci.yml)
![Rust 1.85](https://img.shields.io/badge/Rust-1.85-000000?logo=rust&logoColor=white)
![C11](https://img.shields.io/badge/C-11-283593?logo=c&logoColor=white)
![C++17](https://img.shields.io/badge/C%2B%2B-17-00599C?logo=cplusplus&logoColor=white)
![License Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-D22128?logo=apache&logoColor=white)
[![Docs](https://img.shields.io/badge/Docs-specs%20and%20audits-4B5563?logo=readthedocs&logoColor=white)](docs/README.md)

## Status

**M1 complete.** The M0 slice is tagged `v1.0.1` to `v1.0.11`; the M1 build points are `v1.1.0` to `v1.1.10`, `v1.1.11` records the exit criteria and `v1.1.12` the reference pass. The audit repairs are `v1.1.13` to `v1.1.28`, one tag per defect; `v1.1.29` records the third pass and `v1.1.30` adds it to the tag lists. [`docs/audits/m0.md`](docs/audits/m0.md) and [`docs/audits/m1.md`](docs/audits/m1.md) record the checks and remaining limits. `ci/m0-exit.sh` checks the original vertical slice, and `ci/m1-exit.sh` runs the L0 corpus: 10 cases, 181 differential calls, three 10^6-iteration property sweeps and operator mutation, all passing. **M2 is in progress**, one tag per step: `v1.2.0` opens the series, `v1.2.1` translates a pointer to a single object as a reference, `v1.2.2` owns and observes an output parameter in the V2 driver, `v1.2.3` adds the pointer corpus and `ci/m2-corpus.sh`, `v1.2.4` adds `ci/m2-refusals.sh`, and `v1.2.5` records the step in [`docs/audits/m2.md`](docs/audits/m2.md) with the assumption behind it and the remaining work. The audit repairs are `v1.2.6` to `v1.2.21`, one tag per defect or set of defects: reborrow at a call, the length argument dropped by a slice call, an array argument decaying at the call, a slice parameter read as one object, the slice-length, keyword-name and aliased-mutable-call refusals, a slice call carrying its length, a mutable slice argument the driver owns, and a longer later slice narrowed to the call's count. `v1.2.22` records the last repair; `v1.2.23` refuses a union by name instead of emitting its fields side by side, `v1.2.24` records it, and `v1.2.25` translates a record behind a pointer (`p->field`) with a V2 driver that observes the record's fields, recorded at `v1.2.26`. **M3 is complete** at `v1.3.14`: [`docs/audits/m3.md`](docs/audits/m3.md) audits the verification and gate surface. `v1.3.3` adds the `ferricast-report/1` crate and the safety gate: `ferricast verify` writes `report.json` and `report.md` with per-item evidence, skipped rungs, a determinism check and the limitations statement; `ferricast gate` evaluates the report against a profile and writes `verify/gate.json`; `ferricast report` re-renders `report.md` from `report.json`. `v1.3.4` records the build point; `v1.3.5` repairs the report's unsafe-inventory key to match document 07. `v1.3.6` completes the verification ladder: V1 static hygiene, V3 deterministic mutation fuzzing, V4 sanitizer and overflow-checked runs, a sandbox runner, SARIF, the claim-language lint, the `run`, `explain` and `diff` commands, and evidence classes E1 to E4. `standard` now reaches `ACCEPT_WITH_NOTES` for an exercised translation; `strict` turns the notes into failures. `v1.3.7` refuses C++ input by name in the exporter, before it can be read as C; `v1.3.8` adds the M2 corpus, M2 refusals and C++ refusals to CI and a scanning and accounting case (`corpus/m2/scan`); `v1.3.9` makes the refusal check name the language instead of depending on the `clang++` driver; `v1.3.10` records the three build points; `v1.3.11` refuses the two constructs that lowered to different behavior — a compound assignment on an integer with a floating operand, and a local that shadows an enclosing one — and adds `corpus/m2/scopes` for the scopes that must keep translating; `v1.3.12` stops `UB-005` from reporting the base of a store, so `p.x = 1` and `a[0] = 1` are no longer reads of `p` and `a` while a pointer base and a subscript still are. `v1.3.13` measures operator mutation across each input set the ladder executed — the V2 calls, any property sweeps and the V3 fuzz driver — and kills 62 of 62 mutants on the M2 corpus (100%) with no survivors; the report records the per-rung counts and the mutants the build rejected. `v1.3.14` makes `ferricast run` export from a compile database, so a fresh directory needs one command, and adds `ci/m3-exit.sh`, which checks the mutation threshold, a validated report with its limitations statement, GATE-005, and one-step `ferricast run` end to end. `v1.3.15` gives V4 a Miri test target: one test per V2 call, run under `cargo miri` when the host provides it; the build host does not, so V4 records Miri as a note here. `v1.3.16` runs that target in CI: a `miri` job installs nightly with the `miri` and `rust-src` components and runs `ci/miri.sh`, while the other jobs stay on the pinned stable toolchain. `v1.3.17` returns to M2 and opens the heap: `T *p = malloc(sizeof(T))` is a `Box` of one object, `free(p)` is its drop, and a value written through the pointer or its fields is part of the differential; `corpus/m2/heap` pins eight calls and the M2 corpus is 5 cases and 72 calls. A heap array, `calloc`/`realloc`, `malloc` outside a declaration, a use after free, a second `free`, `free` of a non-heap pointer and a heap pointer passed to a call are refused by name (32 of 32 refusals). **M4 is in progress**, one tag per step. `v1.4.1` makes the exporter report every `#define` and the names the build defined; `v1.4.2` adds every conditional branch as a line range with its condition; `v1.4.3` carries both in `ferricast-ast/1` and keeps the defines across the CLI's split and merge; `v1.4.4` validates them; `v1.4.5` models a condition as a formula over classified atoms; `v1.4.6` puts the platform table and compiler list beside the classification; `v1.4.7` attaches the selecting condition to every item; `v1.4.8` records the defines and aggregates the conditions; `v1.4.9` prints the `cfg` line in the dump; `v1.4.10` adds `ferricast_frontend::preprocess` with the document 05 macro taxonomy; `v1.4.11` parses an object-like literal into a constant with its C type; `v1.4.12` parses a region condition into a formula; `v1.4.13` selects each item by its innermost region and removes include guards; `v1.4.14` lowers a literal macro to a `const` item; `v1.4.15` records the enabled feature atoms; `v1.4.16` maps a condition to a `cfg` predicate or refuses it by name; `v1.4.17` renders the attribute on every conditional item; `v1.4.18` declares `[features]` in the generated manifest with the exported configuration as the default; `v1.4.19` compiles the crate with `--cfg feature`; `v1.4.20` builds the reference C with the exported `-D` defines; `v1.4.21` adds `corpus/m4/config`; `v1.4.22` adds `ci/m4-exit.sh`; `v1.4.23` runs it in CI; `v1.4.24` removes the configuration helpers no code path used; `v1.4.25` records the series in [`docs/audits/m4.md`](docs/audits/m4.md); `v1.4.26` refuses a conditional directive inside a function body by name instead of translating the selected branch as unconditional; `v1.4.27` classifies `#if VERSION` on a literal macro as a value atom and refuses it, instead of emitting a feature that would test the wrong thing; `v1.4.28` exports the definition in force after `#undef`, so a valid redefinition is not refused as a duplicate; `v1.4.29` spells a feature atom as a lower-case Cargo feature (`use_fast`), as document 06 specifies; `v1.4.30` removes the audit's overclaims and `v1.4.31` corrects the conjunction test to that spelling; `v1.4.32` refuses a conditional directive that covers part of a record by name instead of translating one branch's layout as the record's layout in every configuration; `v1.4.33` completes the taxonomy with `XMacro`, widens the platform table to the BSDs, Solaris, Haiku, MinGW, wasm, PowerPC, RISC-V, s390x and MIPS, turns a float literal with an exponent or a sign into a `const`, and folds duplicate conjuncts and unconditional terms instead of dropping a conjunction's predicates; `v1.4.34` renames the project to `ferricast`, whose crate names are all free on crates.io, and adds the publish surface ([`docs/guides/publishing.md`](docs/guides/publishing.md)); `v1.4.35` repairs the char-pattern lint the workspace denies. Macro use sites are still expanded: the macro trail, `macro_rules!`/`fn` emission, value atoms and the `listed`/`derived` configuration modes remain open, as the audit says. The M3 exit criteria are met at `v1.3.14`. Link-swap stubs and the tier map remain build items outside the exit criteria. M2's exit criteria remain open and the audit says so. The specification documents define the full system: a Clang-based exporter, structured TIR, ownership and memory-safety analysis, tiered translation, a verification ladder, a safety gate and incremental C-ABI migration.

M1 translates scalars, control flow, structs by value, fixed arrays, string literals, enums and constants to safe Rust at T0, and verifies each corpus case against its C original. Heap ownership, macros and interop start at M2 and later milestones. C++ input is refused by name: the C++ core is milestone M6, and until it exists no C++ construct is translated (`ci/cpp-refusals.sh` checks that every C++-only construct, and a database that mixes C and C++, fails with exit code 3 and a named reason instead of being read as C).

## What works now

- **Exporter** (`exporter/`): Clang LibTooling reads `compile_commands.json` and writes `ferricast-ast/1`, including target facts and typed function bodies for the L0 subset.
- **Frontend** (`ferricast-frontend`): lowers the export to TIR with interned types, stable item and node identifiers, explicit implicit casts and a canonical dump.
- **Validator** (`ferricast-ir`): enforces the M0 invariants from document 04 and reports every violation with a path.
- **Analysis** (`ferricast-analysis`): derives a CFG, runs liveness and definite-assignment checks, and reports the M1 undefined-behavior rules (`UB-001`, `UB-005`, `UB-007`, `UB-008`).
- **Translation** (`ferricast-translate`): emits Rust through a typed syntax tree, wrapping unsigned arithmetic explicitly, turning a pointer plus `size_t` pair into a slice only when the pointer is indexed and the length is only a length, and making a one-object `malloc` a `Box` whose `free` is the drop.
- **Verification** (`ferricast-verify`): V0 compilation, V1 static hygiene, V2 differential execution against the C original, deterministic property sweeps and mutation fuzzing (V3), sanitizer and overflow-checked runs (V4), operator mutation testing and a sandboxed runner.
- **Report and gate** (`ferricast-report`, `ferricast-orchestrator`): the `ferricast-report/1` schema, `report.md` with a limitations statement, evidence classes and a determinism check; profiles and rules GATE-001 to GATE-009 with a `gate.json` decision.
- **CLI** (`ferricast`): `init`, `export`, `analyze`, `translate`, `verify`, `gate`, `report`, `version` and `doctor`, with the documented exit codes.
- **Tests** (`ferricast-testkit`, `xtask`): snippet harness, golden runner, `xtask bless`, and CI that builds the generated crate and compares two runs byte for byte.

## Example

```c
int sum(const int *a, size_t n) {
    int s = 0;
    for (size_t i = 0; i < n; i++) s += a[i];
    return s;
}
```

becomes:

```rust
#![forbid(unsafe_code)]
#![allow(dead_code, non_camel_case_types, non_snake_case, unused_labels)]

/// ferricast: translated from input.c:3
pub fn sum(a: &[i32]) -> i32 {
    let mut s: i32 = 0;
    let mut i: usize = 0;
    while i < a.len() {
        s += a[i];
        i = i.wrapping_add(1);
    }
    s
}
```

## Quick start

```sh
cargo test --workspace
cargo run -p xtask -- check-goldens
cargo run -p ferricast-cli -- version
```

Build the exporter once (requirements and flags in [`exporter/README.md`](exporter/README.md)):

```sh
cmake -S exporter -B exporter/build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build exporter/build

cargo run -p ferricast-cli -- init
cargo run -p ferricast-cli -- export --compdb build/compile_commands.json \
  --exporter exporter/build/ferricast-exporter
cargo run -p ferricast-cli -- analyze
cargo run -p ferricast-cli -- translate
cargo run -p ferricast-cli -- run --case corpus/l0/slices/case.json \
  --source corpus/l0/slices/source.c
```

The command-line crate is `ferricast-cli` and it installs the `ferricast` binary: `cargo install ferricast-cli`. [`docs/guides/publishing.md`](docs/guides/publishing.md) lists every crate, the exact version pins and the publish order.

`ferricast run` translates, verifies and gates in one step. It writes a compiling crate to `ferricast-out/rust/`, `ferricast-out/report/report.json`, `report.md` and `report.sarif`, and `ferricast-out/verify/gate.json`. `ferricast explain <item>` reads one item's evidence back from the report, and `ferricast diff` compares two reports. `ferricast doctor` names every tool it checks and the fix for a missing one.

## Repository layout

| Path                | Purpose                                                      |
| ------------------- | ------------------------------------------------------------ |
| `docs/`             | Specification, architecture, guides, project records and audits |
| `crates/`           | Rust workspace: schema, IR, frontend, analysis, translate, verify, report, orchestrator, CLI, testkit |
| `exporter/`         | C++ Clang LibTooling exporter                                |
| `ci/`               | Fast pipeline, M0/M1 exit checks, M2 corpus and refusals, C++ refusals and documentation checks |
| `tests/golden/`     | C input, exported AST and expected Rust                      |
| `tests/fixtures/`   | Shared C fixtures and their exported AST                     |
| `corpus/l0/`        | Committed L0 evaluation programs and case descriptions       |
| `models/`           | Library models for libc, POSIX and C++, from M2              |
| `benchmarks/`       | Overhead measurement protocol and manifests                  |
| `xtask/`            | Workspace automation and golden blessing                     |

## Documentation

Start with [`docs/README.md`](docs/README.md) for the index, conventions and status. Implementation work should then read [`docs/guides/implementation.md`](docs/guides/implementation.md). The critical review is [`docs/project/review-v1.md`](docs/project/review-v1.md) and the repository layout is [`docs/architecture/repository-layout.md`](docs/architecture/repository-layout.md).

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md). Work on `dev`, use Conventional Commits, tag annotated only at verified states, and never commit directly to `main`. A wrong translation that passes the gate is the most serious kind of bug.

## License

Apache-2.0. See [`LICENSE`](LICENSE).
