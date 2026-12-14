# Borrowings from rust-anything

A point-in-time comparison of [rust-anything](https://github.com/rust-anything/rust-anything) against ferricast, and the ordered list of practices worth taking. Status: **analysis**, not a specification. Read it with [`research.md`](research.md), which covers the translation literature; this page covers a workflow tool, not a translator.

Snapshot: rust-anything at `acbe0d6` (its `docs/STATUS.md` updated 2026-11-23), ferricast at `v1.3.16`. Every claim below was checked against that checkout or against this repository's code; the non-claims section lists what was not run.

---

## 1. What rust-anything is

A language-agnostic **migration orchestrator**. It does not translate source; an agent writes the port, and the tool supplies the plan, the scaffolding and the proof:

| Layer       | What it provides                                                                                                                                                                 |
| ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Plan        | `analyze` (units, readiness, `start_here`, blocked reasons), `map`/`PORT_MAP.md`, `wave`/`ports`, an MCP server the agent queries                                                |
| Languages   | 11 unit adapters (TS/JS, Python, C, Go, Ruby, Java, Kotlin, PHP, PowerShell, C#); C++, Swift, Dart, CUDA and Assembly are whole-app only                                         |
| Evidence    | `record`/`replay`/`diff` over `cases.jsonl`, `--from-tests`, coverage of the original, generated cases, `--pin-clock`/`--step-clock`                                             |
| Safety      | `gate`: fmt, clippy, tests, test-growth, error paths, size budget, recorded-literal check, lockfile, advisories, build, API surface, behavior, known-diffs ledger, coverage line |
| Cutover     | `bridge`, `swap`, `shadow` (runtime compare then fall back), `enable`/`disable` (reversible marked block), generated `cutover.sh`, `REPORT.md`                                   |
| Whole app   | `app record`/`app replay` with args, stdin, files, env; HTTP and SMTP sinks; `--db-reset`/`--db-dump`; a language-agnostic rewrite check                                         |
| Performance | `bench` with per-case numbers and a verdict                                                                                                                                      |

Two assets stand out: **evidence discipline** (a recording that outlives the source it was made from is refused, a known difference that no longer differs is a failure, tampered cases and recorded literals are caught) and **reversible cutover** (shadow, then one marked block that can be switched back). Neither is its language adapters, which do not cover the C++ ABI path ferricast lives in.

## 2. What ferricast already has

Do not rebuild these; they were on an earlier draft of this list and are implemented:

- Function-exercise coverage: `summary.coverage.functions_exercised_pct` in `ferricast-report`, assembled in `ferricast-orchestrator`. It is case-driven, not instrumented, and `lines_pct` is always `None`.
- `report.md` and `report.sarif` (SARIF 2.1.0), re-renderable with `ferricast report`, with the claim-language lint.
- `ferricast explain` and `ferricast diff` (before/after report comparison, Markdown and JSON).
- Mutation testing with per-rung kill attribution and a CI threshold (`ci/m3-mutation.sh`).
- A fixed seed in V3 (deterministic mutation fuzzing) and `GATE-005` byte-for-byte translation determinism.
- `.github/workflows/ci.yml` with fast, corpus, refusal, mutation, Miri and Windows jobs.

What is genuinely absent is **provenance binding**, **accepted-difference discipline**, **timing evidence**, **instrumented coverage**, and every step of the **incremental cutover story** (M5).

## 3. Borrowing backlog

Ordered by value per unit of work. Sizes follow [`roadmap.md`](roadmap.md) (S/M/L/XL). Each item names the acceptance criterion it must meet before it counts as done.

### Tier 1: makes existing evidence trustworthy

| #   | Item                                                       | Ferricast gap                                                                                                                                        | Size | Acceptance criterion                                                                                                                                                                                                                                   |
| --- | ---------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1   | **Case provenance and stale refusal**                      | `ferricast-case/1` stores `calls`, `sweeps`, `test_command` only. A case recorded against old C still verifies a changed function, silently.         | S    | The case carries a source hash, config hash and tool version; `verify` refuses (named reason, non-zero exit) when any differs; `export --refresh-cases` rewrites them; a test pins stale and fresh paths.                                              |
| 2   | **Known-differences ledger that fails when it goes stale** | `ferricast-report` has no accepted-difference concept; today an accepted divergence would have to be dropped or tolerated forever.                   | M    | `known-diffs.jsonl` records call, original, translated, reason and author; the gate counts new entries and fails on an entry that no longer differs; `--allow-diff` appends with a reason; the report renders the count.                               |
| 3   | **Line and branch coverage of the original, gated**        | Only function-exercise percentage exists, and no rule thresholds it.                                                                                 | M    | Coverage is measured from the original's test run, stored per file and function, rendered in `report.md`, and a profile rule fails below a configured threshold; `summary.coverage.lines_pct` stops being `None`.                                      |
| 4   | **Determinism pack**                                       | V3 fixes its seed, but locale, timezone, `ASLR`, pointer values and host environment are not pinned, so a differential can pass or fail by accident. | S    | `ferricast verify` runs the original and the translation under a fixed locale, `TZ`, seed and (where possible) disabled ASLR; a `[determinism]` section records it in the report; a probe case with time and address output is stable across two runs. |
| 5   | **Error-path gate rule**                                   | No check that failures were translated as failures rather than as silent success.                                                                    | S    | The gate compares error behavior per case (exit status, error return, panic) and fails when the original signals an error and the translation does not; a corpus case pins both directions.                                                            |

### Tier 2: widens what evidence can be produced

| #   | Item                                                | Ferricast gap                                                                                                         | Size | Acceptance criterion                                                                                                                                                                                                                                                                                  |
| --- | --------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | ---- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 6   | **Type-boundary case generator**                    | Cases are hand-written; no systematic generator from parameter and return types.                                      | M    | A generator derives cases from TIR types (integers at boundaries, null and non-null pointers, arrays at extent edges, records field by field, strings with and without terminators) and writes valid `ferricast-case/1`; generated cases are marked so a reader can tell them from hand-written ones. |
| 7   | **`--from-tests` shim**                             | Existing test suites cannot feed the differential directly.                                                           | L    | `ferricast record --from-tests <command>` captures calls made by a C test binary and writes them as a case; the shim is per-test-runner, documented, and refuses with a named reason when it cannot interpose.                                                                                        |
| 8   | **Fresh-seed fuzzing with shrinking and promotion** | V3 is deterministic mutation fuzzing with a fixed seed; no shrinking and no way to promote a finding into the corpus. | M    | `ferricast verify --fuzz-seed fresh` explores new inputs; a failing input is shrunk to a minimal case and can be written into the corpus with one command; a gate rule fails when the corpus has not been re-fuzzed in N runs.                                                                        |
| 9   | **Risk map and ranked start-here**                  | Analysis reports tiers and findings per function but no cross-function risk view or migration order.                  | L    | `ferricast plan` writes a risk map (tier, UB reliance, fan-in, test coverage) and a ranked `start_here` list with the reason for each rank; `plan --explain <function>` prints the inputs to the rank; an M5 exit check reads it.                                                                     |

### Tier 3: cutover and whole-app work (M5 and later)

| #   | Item                                 | Ferricast gap                                                                                         | Size | Acceptance criterion                                                                                                                                                                                                                   |
| --- | ------------------------------------ | ----------------------------------------------------------------------------------------------------- | ---- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 10  | **Shadow mode with a fallback rate** | M5's shadow mode is specified but unbuilt.                                                            | L    | The original and the Rust module both run, results are compared, the original answers on mismatch, and the report records the fallback rate per module.                                                                                |
| 11  | **Reversible enable/disable**        | No marked in-place switch; the migration story is "swap the whole binary".                            | L    | One marked block selects the Rust module; `ferricast enable <module>` and `disable` restore the original file byte for byte; a test pins both directions.                                                                              |
| 12  | **Whole-app effects recording**      | Ferricast only compares function returns; a port can duplicate an email or a DB write and still pass. | XL   | `ferricast app record` captures args, stdin, files, HTTP and SMTP effects and database rows per run; `replay --build` compares a rewrite in any language, including effects; divergences name the effect, never just "output differs". |

### Tier 4: small, high-leverage additions

| #   | Item                                                                    | Ferricast gap                                                           | Size | Acceptance criterion                                                                                                                                                              |
| --- | ----------------------------------------------------------------------- | ----------------------------------------------------------------------- | ---- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 13  | **GitHub Action with SARIF annotations**                                | SARIF is rendered but nothing uploads it; CI is a plain workflow.       | S    | `action.yml` installs ferricast, runs `ferricast gate`, uploads `report.sarif` to code scanning, and fails the job on the configured verdict; a fixture PR shows findings inline. |
| 14  | **`ferricast doctor --json` and a machine-readable toolchain manifest** | `doctor` is human-readable only, so CI cannot assert environment drift. | S    | `doctor --json` emits tool versions, sandbox capabilities and pinned toolchain; the report embeds the same object; a test pins the keys.                                          |

Items 1, 2 and 5 are the small set that makes every existing verification claim survive contact with a changing codebase. Items 3, 4, 6 and 14 make the evidence measurable. Item 12 is a separate product track and should not gate a release.

## 4. What not to borrow

- **Agent-driven translation in the core path.** rust-anything's value is partly that an LLM writes the port. ADR-001 and ADR-003 keep the translator deterministic and let a proposer layer exist only outside the deciding path; importing the agent loop would dissolve the trust model.
- **Its language adapters and JSON dispatcher bridges.** They target managed runtimes and GC languages; ferricast's boundary is the C ABI and C++ layout, and its `bridge` work is already specified differently in document 08.
- **Source rewriting for `enable`.** rust-anything edits the original file in place. ferricast's M5 contract is a link-swap and a build-file switch, which does not put a rewriter near production sources.
- **The eval harness.** Its own evals have no published agent results, so it is not evidence ferricast can cite.

## 5. If we contribute upstream

Sorted by value to rust-anything, all verified as missing:

1. **Publish eval results.** Its evals page states no results are published; until then its skill claims are unmeasured, and the harness exists.
2. **C++ unit adapter**, the largest adoption gap: `analyze` cannot read C++ at all, while C++ projects are the ones under memory-safety pressure.
3. **`shadow` for PHP, C# and PowerShell** (today `shadow` refuses for those rows).
4. **Coverage for every language**, not only TS/JS.
5. **Mutation testing as a command** rather than an ad-hoc technique inside one demo.
6. **Coverage-guided fuzzing** with shrinking; `fuzz` finds planted mismatches but does not learn from coverage.
7. **Windows parity** for the full test suite; the Windows job runs a small subset.
8. **Reversible `enable` for the remaining languages**, or an explicit statement that shadow is the only supported answer there.

## 6. Verification and non-claims

Checked in code or by running the tools' own documentation:

- `ferricast` CLI commands, `ferricast-case/1` fields, `summary.coverage`, `GATE-005`, SARIF rendering, and the mutation harness, by reading `crates/ferricast-cli/src/main.rs`, `crates/ferricast-schema/src/lib.rs`, `crates/ferricast-report/src/lib.rs` and `crates/ferricast-verify/src/mutation.rs`.
- rust-anything's command surface, the per-language matrix and the known-diffs/literal/coverage gates, by reading its `README.md`, `docs/STATUS.md`, `docs/how-it-works.md` and `src/gate.rs`.

Not run: rust-anything's gate, its evals, or any real port through either tool. Its benchmark numbers (18x batch, 0.56x per call) are quoted from its documentation, not reproduced. No source file was changed for this page, so no ferricast test run was required.
