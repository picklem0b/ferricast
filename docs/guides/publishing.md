# Publishing to crates.io

The workspace publishes as twelve crates. This page records the names, the order and the exact
commands, so a release does not depend on remembering which crate depends on which.

## Names

The product, the CLI crate and every library share one name, `ferricast`, with a suffix for the
stage. The CLI crate is `ferricast-cli` and installs the `ferricast` binary, which is the usual
shape for a Rust command-line project (`ripgrep` installs `rg`, `fd-find` installs `fd`).

| Crate                           | Published as             | Notes                                                          |
| ------------------------------- | ------------------------ | -------------------------------------------------------------- |
| `crates/ferricast-ir`           | `ferricast-ir`           |                                                                |
| `crates/ferricast-schema`       | `ferricast-schema`       |                                                                |
| `crates/ferricast-rt`           | `ferricast-rt`           | Runtime support for generated code                             |
| `crates/ferricast-interop`      | `ferricast-interop`      |                                                                |
| `crates/ferricast-testkit`      | `ferricast-testkit`      | Test helpers; published so corpus checks can reuse them        |
| `crates/ferricast-report`       | `ferricast-report`       |                                                                |
| `crates/ferricast-frontend`     | `ferricast-frontend`     |                                                                |
| `crates/ferricast-analysis`     | `ferricast-analysis`     |                                                                |
| `crates/ferricast-translate`    | `ferricast-translate`    |                                                                |
| `crates/ferricast-verify`       | `ferricast-verify`       |                                                                |
| `crates/ferricast-orchestrator` | `ferricast-orchestrator` |                                                                |
| `crates/ferricast-cli`          | `ferricast-cli`          | Installs the `ferricast` binary: `cargo install ferricast-cli` |

`xtask` sets `publish = false`; it is workspace automation, not a library.

## Versioning and pins

All crates share the workspace version and release together, so every internal dependency is
pinned exactly:

```toml
ferricast-ir = { path = "../ferricast-ir", version = "=1.4.0" }
```

The exact pin is the rule document 06 section 13 already states for generated crates
(`ferricast-rt = { version = "=<exact>" }`): the stages of one release are only tested against each
other, and a mixed set would translate with one TIR and verify with another. A release bumps the
workspace version and every internal pin in the same commit.

## Checking before a release

```bash
python3 ci/publish-check.py
```

The check has two halves, because they answer different questions and only one of them works on a
fresh repository:

1. **The manifest**, statically: every publishable crate carries a description, license and
   repository, its `version` is inherited from the workspace, and every internal dependency is an
   exact pin to that version. No network, and it catches what crates.io would reject.
2. **The package**: `cargo package --no-verify` for each crate in dependency order. Cargo resolves
   an exact-pinned dependency against the registry, so a crate whose dependency has never been
   published cannot be packaged yet. The check reports that as `waiting for <crate> on the
   registry` rather than a failure; once the dependency is published, the same run packages the
   crate for real. Any other error is a failure.

CI runs the check on every push, so a manifest that cannot be published fails the build rather
than the release.

## Publishing

`cargo login` once, with a token from <https://crates.io/settings/tokens>; it is stored in
`~/.cargo/credentials.toml`. Then publish in dependency order, because a crate's published
manifest names its dependencies by version and the registry has to already hold them:

```bash
# Layer 1: no internal dependencies.
cargo publish -p ferricast-ir
cargo publish -p ferricast-schema
cargo publish -p ferricast-rt
cargo publish -p ferricast-interop
cargo publish -p ferricast-testkit
cargo publish -p ferricast-report        # external dependencies only (serde, serde_json, sha2)

# Layer 2: one internal dependency each.
cargo publish -p ferricast-frontend
cargo publish -p ferricast-analysis
cargo publish -p ferricast-translate
cargo publish -p ferricast-verify

# Layer 3: the pipeline.
cargo publish -p ferricast-orchestrator

# Layer 4: the command line.
cargo publish -p ferricast-cli
```

The index takes a moment to serve a new crate; if a later publish reports that a dependency "does
not have a version in the registry", wait a minute and run the same command again. Nothing is
published twice by retrying: the missing crate is the one that failed.

`cargo publish --dry-run -p <crate>` runs everything except the upload, including the verification
build, and is the closest check to a real publish. It only works once the crate's dependencies are
on the registry.

## What publishing does not ship

The exporter is a C++ program built with CMake (`exporter/`), not a crate. `ferricast-cli` can
analyze, translate and verify an export that already exists, but `ferricast export` needs the
exporter binary, which is built from the repository. Shipping it inside the crate would mean
shipping platform binaries and a build dependency on Clang; the workspace does not do that, and the
CLI names the missing tool and its fix when the exporter is absent.
