# Repository layout

Status: M3 exit criteria met at `v1.3.14`; build items outside them remain. The workspace, the L0 pipeline, the analysis crate, the V0 to V4 verification ladder, the `ferricast-report/1` report with Markdown and SARIF rendering, the safety gate, and operator mutation measured per rung exist. Planned crates that have no implementation yet contain a library stub.

## Tree

```
ferricast/
  Cargo.toml                    # workspace manifest and shared dependency versions
  rust-toolchain.toml           # pinned compiler, rustfmt and clippy
  rustfmt.toml
  clippy.toml
  README.md
  CONTRIBUTING.md
  crates/
    ferricast-schema/              # ferricast-ast/1 types and validation
      src/lib.rs
      tests/round_trip.rs
    ferricast-ir/                  # TIR types, IDs, dump and validator
      src/{lib,id,types,program,validate,dump}.rs
      tests/validation.rs
    ferricast-frontend/            # ferricast-ast/1 to TIR
      src/lib.rs
      tests/lowering.rs
    ferricast-analysis/            # CFG, liveness, definite assignment, UB findings
      src/{lib,cfg,liveness,definite,ub}.rs
      tests/analysis.rs
    ferricast-translate/           # TIR to Rust
      src/{lib,rust}.rs
      tests/translation.rs
    ferricast-rt/                  # runtime shipped with generated code
    ferricast-verify/              # V0 to V4, differential drivers, mutation and Miri
      src/{lib,driver,fuzz,hygiene,miri,mutation,safety,sandbox}.rs
    ferricast-report/              # ferricast-report/1 types, gate profiles, report.md
      src/{lib,gate}.rs
    ferricast-interop/             # shims, layout checks and build integration
    ferricast-orchestrator/        # pipeline driver, report assembly and cache
      src/lib.rs
    ferricast-cli/                 # command line
      src/main.rs
      tests/cli.rs
    ferricast-testkit/             # snippet harness and golden runner
  exporter/                     # C++ Clang LibTooling exporter
    CMakeLists.txt
    src/main.cpp
    README.md
  xtask/                        # workspace automation; `cargo run -p xtask -- ...`
  ci/
    fast.sh                     # no-Clang build, determinism and generated-crate check
    m0-exit.sh                  # M0 exit criteria through the real exporter
    m1-exit.sh                  # M1 corpus, property and mutation criteria
    m2-corpus.sh                # M2 sub-corpus progress, not the M2 exit criteria
    m2-refusals.sh              # the constructs outside the current M2 step are refused
    cpp-refusals.sh             # C++ input is refused by name until the C++ core (M6)
    m3-mutation.sh              # M3 mutation threshold across V2 to V4 on the M2 corpus
    m3-exit.sh                  # M3 exit criteria: threshold plus one-step `ferricast run`
    miri.sh                     # V4 Miri check for the nightly CI job
    check-docs.py               # Markdown link checker
  tests/                        # workspace-level test data, not a Cargo target
    fixtures/                   # committed C snippets and their exported ASTs
    golden/                     # expected translation output per case
  corpus/
    l0/                         # committed L0 teaching programs and case descriptions
    m2/                         # committed M2 programs, one directory per build point
  models/                       # library models (populated from M2)
  benchmarks/                   # benchmark protocol and manifests
  docs/
    README.md                   # index, conventions and status
    architecture/               # system structure and specifications
    guides/                     # task-oriented instructions
    reference/                  # glossary and worked examples
    project/                    # vision, roadmap, decisions, research, review
    audits/                     # point-in-time audit reports
```

## Why the tree has this shape

Cargo defines the Rust package layout. A package has its manifest, its library or binary sources under `src/`, and its integration tests under `tests/`. A package cannot be moved wholesale under a repository-level `src/` without breaking `cargo` discovery, and a repository-level `src/` would add a second layout that every tool and contributor must learn. The workspace therefore keeps packages in `crates/`, each with the standard local `src/` and `tests/`.

The top-level `tests/` is not a Cargo target because the workspace root is not a package. It holds data shared by several packages: exported fixtures and translation goldens. Cargo integration tests always live in `crates/<crate>/tests/`. The split is:

| Kind of test or data                              | Location                               |
| ------------------------------------------------- | -------------------------------------- |
| Unit test for a private function                  | `#[cfg(test)]` in the same source file |
| Integration test of one crate                     | `crates/<crate>/tests/`                |
| Golden translation case                           | `tests/golden/<milestone>/<case>/`     |
| C source plus exported AST used by several crates | `tests/fixtures/`                      |
| Committed evaluation program                      | `corpus/l0/<case>/`                    |
| Test toolchain wiring                             | `ci/*.sh` or `xtask`                   |

`tests/` is the established Rust name for test material and is unambiguous next to `crates/<crate>/tests/` once the rule above is stated. Renaming it to `testdata/` would separate it from Cargo vocabulary without changing its role; the current name is kept because every path in exported fixtures, golden files and documentation already uses it.

## Package ownership

| Package                  | Owns                                                                | Implemented files                                               |
| ------------------------ | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| `ferricast-schema`       | `ferricast-ast/1` types, serialization and schema version           | `src/lib.rs`                                                    |
| `ferricast-ir`           | TIR types, IDs, program structure, validation and dump format       | `src/{id,types,program,validate,dump}.rs`                       |
| `ferricast-frontend`     | Schema to TIR lowering and translation-unit merge                   | `src/lib.rs`                                                    |
| `ferricast-analysis`     | CFG, liveness, definite assignment and UB checks for the M1 subset  | `src/{cfg,liveness,definite,ub}.rs`                             |
| `ferricast-translate`    | Type and expression mapping, statement emission, Rust printing      | `src/{lib,rust}.rs`                                             |
| `ferricast-rt`           | Runtime support for generated code: bytes, arena, checked, FFI, raw | `src/lib.rs` (stub)                                             |
| `ferricast-verify`       | V0 to V4 drivers, differential runs, sweeps, mutation and Miri      | `src/{lib,driver,fuzz,hygiene,miri,mutation,safety,sandbox}.rs` |
| `ferricast-report`       | `ferricast-report/1` types, validation, rendering and gate profiles | `src/{lib,gate}.rs`                                             |
| `ferricast-interop`      | Shim generation, layout assertions and build-system integration     | `src/lib.rs` (stub)                                             |
| `ferricast-orchestrator` | Pipeline driver, report assembly, scheduler and content cache       | `src/lib.rs`                                                    |
| `ferricast-cli`          | Command parsing, output and exit codes                              | `src/main.rs`                                                   |
| `ferricast-testkit`      | Snippet harness and golden runner                                   | `src/{lib,golden,harness}.rs`                                   |
| `exporter`               | Clang AST export, macro records and target layout                   | `src/main.cpp`                                                  |
| `xtask`                  | Workspace automation and golden blessing                            | `src/{main,lib}.rs`                                             |

## Dependency direction

The Cargo graph is the acyclic graph in [`overview.md`](overview.md) section 4. The list below is the stage order used to read the tree, not a blanket permission to add an edge. Every dependency must appear in that section; if a manifest needs an edge not shown there, record an ADR before adding it.

```
ferricast-schema
ferricast-ir
ferricast-frontend
ferricast-analysis
ferricast-translate
ferricast-verify
ferricast-report
ferricast-orchestrator
ferricast-interop
ferricast-orchestrator
ferricast-cli
```

`ferricast-rt` is standalone and is depended on by generated code, not by the tool. `ferricast-testkit` is a development dependency only.

## Placement rules

- A new pipeline stage module belongs in the owning package under `crates/<package>/src/`, named for what it defines.
- A test that exercises a package's public interface belongs in that package's `tests/` directory. A test that needs a golden case or a shared fixture uses `tests/`.
- A new corpus program is self-contained under `corpus/l0/<case>/` with `source.c` and `case.json`. Corpus programs are committed because they are evaluation inputs, not dependencies.
- External projects used for scale tests are fetched into a cache and never committed.
- A document belongs under the `docs/` section that matches its purpose, with an entry in `docs/README.md`.
- Repository-wide automation belongs in `xtask` when it is Rust or needs the workspace model, and in `ci/` when it only wires external tools. A shell script is not a home for logic that has a natural Rust implementation.

## Conventions

### Naming

Package directories use `kebab-case` with the `ferricast-` prefix. Rust modules and source files use `snake_case`. A file is named for the thing it defines, not for the layer it belongs to. Prefer `foo.rs` plus `foo/` over `mod.rs` for nested modules.

### Tests

Unit tests live in the file they test under `#[cfg(test)]`. Integration tests live in `crates/<crate>/tests/`, following Cargo's package layout. Workspace-level data lives in `tests/`: translation goldens at `tests/golden/<milestone>/<case>/` with `input.c` or `input.cpp`, `config.toml`, `expected.rs` and `expected.explain.json`, and exported fixtures under `tests/fixtures/`. The top-level `tests/` directory is data, not a Cargo test target.

### Documentation

Documentation is organized by purpose under `docs/`: `architecture/` for system structure, `guides/` for task-oriented instructions, `reference/` for lookup material, `project/` for planning and decisions, and `audits/` for point-in-time reports. `docs/README.md` is the index; every document is linked from it. Document numbers `01` to `15` are stable identifiers used by rule tables and cross-references, not filenames. A new document is added under the matching section and linked from the index; it takes the next free number or none.

Markdown uses one sentence or clause per line, padded tables and US spelling. Documentation states requirements and facts in the third person; it does not address a reader as an individual and does not record chat context. `README.md` is the index name used at every directory level because GitHub renders it automatically. `INDEX.md` is reserved for static-site generators and is not used.

### Code comments

Comments explain why, not what. Do not add decorative separator banners. Public Rust items get `///` documentation. Every `unsafe` block gets a `// SAFETY:` comment stating the invariant.

### Formatting

Rust uses `rustfmt` with the pinned configuration; C++ uses `clang-format`. No JavaScript or TypeScript formatter is configured because the repository contains neither language.

### Errors and findings

Pipeline stages return `Result<Output, StageError>` plus a stream of `Finding` values. Panics indicate a ferricast bug and are caught at the item boundary. Test code may panic; production pipeline code does not.

### Determinism

Use ordered collections or sort by a stable key before output. Do not read the clock, environment or network in a stage that affects generated bytes. Seeds and budgets are recorded.

### Identifiers

Rules use the prefixes in [`translation.md`](translation.md) section 19: `TR-0xx` types, `TR-1xx` items, `TR-2xx` pointers, `TR-3xx` control flow, `TR-4xx` expressions, `TR-5xx` library mapping, `TR-6xx` preprocessor, `IDM-nnn` idioms. Analysis rules use `OWN-`, `NUL-`, `ARR-` and `UB-`.

### Schema versions

The schema names are `ferricast-ast/1`, `tir/1` and `ferricast-report/1`. A breaking change bumps the integer and the reader refuses an unknown major version.

### Licenses

The repository is Apache-2.0. Do not add per-file license headers unless a dependency or policy requires them.

### Versions and tags

`spec-v1.0.x` tags the specification set. `v1.0.x` tags implementation states. Tags are annotated and their messages start with the tag name. A tag is created only after its exit criteria pass, and it publishes exactly one commit — a build point, a repair or a document state. Nothing is batched into a tag: a step that is worth a commit is worth its own tag.

### Commits

Follow [`CONTRIBUTING.md`](../../CONTRIBUTING.md): Conventional Commits, one purpose per commit, a body that explains why, and no attribution footers.

## Version history

| Tag                   | State                                                                                                                                                |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `spec-v1.0.x`         | Specification set.                                                                                                                                   |
| `v1.0.0`              | Approved structure and package ownership.                                                                                                            |
| `v1.0.1` to `v1.0.9`  | M0 build points: exporter, frontend, TIR, translation, CLI and CI.                                                                                   |
| `v1.0.10`             | M0 exit criteria.                                                                                                                                    |
| `v1.0.11`             | M0 audit repairs.                                                                                                                                    |
| `v1.1.0` to `v1.1.5`  | M1 build points: schema, IR, exporter, frontend, analysis, translation.                                                                              |
| `v1.1.6` to `v1.1.10` | M1 build points: verification, CLI, corpus, CI and documents.                                                                                        |
| `v1.1.11`             | M1 exit criteria.                                                                                                                                    |
| `v1.1.12`             | M1 references point at the page tags.                                                                                                                |
| `v1.1.13`             | M1 audit repairs.                                                                                                                                    |
| `v1.1.14`             | M1 repair note: the signed-`char` check.                                                                                                             |
| `v1.1.15`             | M1 repair: literal typing.                                                                                                                           |
| `v1.1.16`             | M1 repair: a constant cast folds.                                                                                                                    |
| `v1.1.17`             | M1 repair: a void cast discards.                                                                                                                     |
| `v1.1.18`             | M1 repair: a cast before a comparison.                                                                                                               |
| `v1.1.19`             | M1 repair: unsigned constants.                                                                                                                       |
| `v1.1.20`             | M1 repair: every statement of a switch arm.                                                                                                          |
| `v1.1.21`             | M1 repair: `continue` leaves the switch.                                                                                                             |
| `v1.1.22`             | M1 repair: typedef record names.                                                                                                                     |
| `v1.1.23`             | M1 repair: array arguments in the V2 driver.                                                                                                         |
| `v1.1.24`             | M1 repair: index bases.                                                                                                                              |
| `v1.1.25`             | M1 repair: compound shifts.                                                                                                                          |
| `v1.1.26`             | M1 repair: typedef initializers.                                                                                                                     |
| `v1.1.27`             | M1 repair: typedef spellings in the V2 driver.                                                                                                       |
| `v1.1.28`             | M1 repair: style of the repair set.                                                                                                                  |
| `v1.1.29`             | M1 audit: the third pass recorded.                                                                                                                   |
| `v1.2.0`              | M2 opens: the workspace version is 1.2.0.                                                                                                            |
| `v1.2.1`              | M2: a pointer to one object is a reference.                                                                                                          |
| `v1.2.2`              | M2: the V2 driver owns and observes a pointer argument.                                                                                              |
| `v1.2.3`              | M2: the pointer corpus and `ci/m2-corpus.sh`.                                                                                                        |
| `v1.2.4`              | M2: `ci/m2-refusals.sh` checks the refusal list.                                                                                                     |
| `v1.2.5`              | M2: the audit records the pointer step.                                                                                                              |
| `v1.1.30`             | M1 audit: the tag lists include `v1.1.29`.                                                                                                           |
| `v1.2.6`              | M2 repair: reborrow at a call, refuse a parameter reassignment.                                                                                      |
| `v1.2.7`              | M2 repair: a slice call drops the length argument.                                                                                                   |
| `v1.2.8`              | M2 repair: an array argument decays at the call.                                                                                                     |
| `v1.2.9`              | M2 repair: a slice parameter read as one object is refused.                                                                                          |
| `v1.2.10`             | M2 repair: slice length, keyword names and aliased mutable calls.                                                                                    |
| `v1.2.11`             | M2 audit: the tag lists include `v1.2.10`.                                                                                                           |
| `v1.2.12`             | M2 repair: a slice call carries its length.                                                                                                          |
| `v1.2.13`             | M2 repair: a mutable slice argument is a place the driver owns.                                                                                      |
| `v1.2.14`             | M2 audit: the tag lists include `v1.2.13`.                                                                                                           |
| `v1.2.15`             | M2 repair: a later slice is narrowed to the call's count.                                                                                            |
| `v1.2.16`             | M2 audit: the tag lists include `v1.2.15`.                                                                                                           |
| `v1.2.17`             | M2 repair: an unpaired length is refused with the shape found.                                                                                       |
| `v1.2.18`             | M2 audit: the tag lists include `v1.2.17`.                                                                                                           |
| `v1.2.19`             | M2 repair: a second mutable borrow and a pointer to a pointer.                                                                                       |
| `v1.2.20`             | M2 audit: the tag lists include `v1.2.19`.                                                                                                           |
| `v1.2.21`             | M2 repair: an empty mutable string is a null pointer with count zero.                                                                                |
| `v1.2.22`             | M2 audit: the tag lists include `v1.2.21`.                                                                                                           |
| `v1.2.23`             | M2 repair: a union is refused by name.                                                                                                               |
| `v1.2.24`             | M2 audit: the tag lists include `v1.2.23`.                                                                                                           |
| `v1.2.25`             | M2: a record behind a pointer, and a driver that observes its fields.                                                                                |
| `v1.2.26`             | M2 audit: the tag lists include `v1.2.25`.                                                                                                           |
| `v1.3.0`              | M3 opens: the workspace version is 1.3.0 and the opening audit records the gap.                                                                      |
| `v1.3.1`              | The README banner and stack badges.                                                                                                                  |
| `v1.3.2`              | No AI attribution in commit messages.                                                                                                                |
| `v1.3.3`              | M3: `ferricast-report/1`, report artifacts and the safety gate.                                                                                      |
| `v1.3.4`              | M3 audit: the page and tag lists record `v1.3.3`.                                                                                                    |
| `v1.3.5`              | M3 repair: the report's `unsafe_inventory` key matches document 07.                                                                                  |
| `v1.3.6`              | M3: V1 hygiene, V3 fuzzing, V4 safety checks, SARIF and the `run`, `explain` and `diff` commands.                                                    |
| `v1.3.7`              | M3 repair: C++ input is refused by name.                                                                                                             |
| `v1.3.8`              | M3: CI runs the M2 corpus, M2 refusals and C++ refusals; `corpus/m2/scan`.                                                                           |
| `v1.3.9`              | M3 repair: the C++ refusal check names the language with `-x c++`.                                                                                   |
| `v1.3.10`             | M3 audit: the page and tag lists record `v1.3.7` to `v1.3.9`.                                                                                        |
| `v1.3.11`             | M3 repair: a floating compound assignment and a shadowed local are refused by name; `corpus/m2/scopes`.                                              |
| `v1.3.12`             | M3 repair: `UB-005` no longer reports the base of a store as a read.                                                                                 |
| `v1.3.13`             | M3: operator mutation across the V2 calls, V2 sweeps and V3 fuzz inputs, per-rung counts, and the 98% threshold on the M2 corpus.                    |
| `v1.3.14`             | M3 repair: `ferricast run` exports from a compile database, and `ci/m3-exit.sh` checks the exit criteria end to end.                                 |
| `v1.3.15`             | M3: V4 gets a Miri test target with one test per V2 call, run when the host provides `cargo miri`.                                                   |
| `v1.3.16`             | CI: a nightly `miri` job runs the V4 Miri check; the other jobs keep the pinned stable toolchain.                                                    |
| `v1.3.17`             | M2 heap: `corpus/m2/heap`, one-object `malloc` as `Box`, `free` as drop, and the heap refusals in `ci/m2-refusals.sh`.                               |
| `v1.4.1`              | M4: the exporter reports macros and the defined names.                                                                                               |
| `v1.4.2`              | M4: the exporter reports conditional regions.                                                                                                        |
| `v1.4.3`              | M4: the schema carries macros, regions and defines; the CLI keeps them.                                                                              |
| `v1.4.4`              | M4: the schema validates macros, regions and defines.                                                                                                |
| `v1.4.5`              | M4: `ConfigCondition` models a condition as a formula over atoms.                                                                                    |
| `v1.4.6`              | M4: the platform table and compiler list live beside the classification.                                                                             |
| `v1.4.7`              | M4: every item carries the condition that selected it.                                                                                               |
| `v1.4.8`              | M4: `Program` records the defines and aggregates the conditions.                                                                                     |
| `v1.4.9`              | M4: the dump prints the cfg line of a conditional item.                                                                                              |
| `v1.4.10`             | M4: `preprocess` classifies macros with the document 05 taxonomy.                                                                                    |
| `v1.4.11`             | M4: the constant parser keeps the value and C type of a macro.                                                                                       |
| `v1.4.12`             | M4: the condition parser builds a formula of classified atoms.                                                                                       |
| `v1.4.13`             | M4: items are selected by their innermost conditional region.                                                                                        |
| `v1.4.14`             | M4: object-like literal macros become `const` items.                                                                                                 |
| `v1.4.15`             | M4: the frontend records the enabled feature atoms.                                                                                                  |
| `v1.4.16`             | M4: a condition maps to a `cfg` predicate or is refused by name.                                                                                     |
| `v1.4.17`             | M4: `#[cfg]` attributes are rendered on every conditional item.                                                                                      |
| `v1.4.18`             | M4: the manifest declares `[features]` with the exported defaults.                                                                                   |
| `v1.4.19`             | M4: V4 compiles the crate with `--cfg feature`.                                                                                                      |
| `v1.4.20`             | M4: the C build and sanitizers use the exported `-D` defines.                                                                                        |
| `v1.4.21`             | M4: `corpus/m4/config` pins the three configuration shapes.                                                                                          |
| `v1.4.22`             | M4: `ci/m4-exit.sh` checks the configuration end to end.                                                                                             |
| `v1.4.23`             | M4: CI runs `ci/m4-exit.sh`.                                                                                                                         |
| `v1.4.24`             | M4: the unused configuration helpers are removed.                                                                                                    |
| `v1.4.25`             | M4: the audit, README and layout pages record the series.                                                                                            |
| `v1.4.26`             | M4: a conditional directive inside a function body is refused by name instead of losing the branch.                                                  |
| `v1.4.27`             | M4: `#if VERSION` on a literal macro is a value atom, refused instead of emitted as a feature.                                                       |
| `v1.4.28`             | M4: a macro redefined after `#undef` exports the definition in force, not a duplicate.                                                               |
| `v1.4.29`             | M4: feature atoms become lower-case Cargo features (`use_fast`), per document 06.                                                                    |
| `v1.4.30`             | M4: the audit states the taxonomy's `XMacro` gap and the checks the script actually runs.                                                            |
| `v1.4.31`             | M4: the conjunction test and the corpus expectation use the lower-case feature.                                                                      |
| `v1.4.32`             | M4: a conditional directive inside a record is refused by name instead of losing the other branches' layout.                                         |
| `v1.4.33`             | M4: `XMacro` completes the taxonomy, the platform table widens, float exponents parse, and duplicate conjuncts fold.                                 |
| `v1.4.34`             | The project is `ferricast`: every crate name is free on crates.io, the CLI is `ferricast-cli`, and `ci/publish-check.py` checks the publish surface. |
| `v1.4.35`             | The float-suffix parser uses the char-array pattern `clippy -D warnings` requires, so the workspace lints clean. |
