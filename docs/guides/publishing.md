# Publishing to crates.io

The workspace publishes as twelve crates. This page records the names, the order and the exact
commands, so a release does not depend on remembering which crate depends on which.

## Names

Two names this project would have liked are already taken on crates.io by an unrelated
project (a regex and AST text rewriter): `recast` and `recast-cli`. The rest of the workspace
publishes under its own name.

| Crate                 | Published as          | Notes                                                        |
| --------------------- | --------------------- | ------------------------------------------------------------ |
| `crates/recast-ir`    | `recast-ir`           |                                                              |
| `crates/recast-schema`| `recast-schema`       |                                                              |
| `crates/recast-rt`    | `recast-rt`           | Runtime support for generated code                           |
| `crates/recast-interop` | `recast-interop`    |                                                              |
| `crates/recast-testkit` | `recast-testkit`    | Test helpers; published so the corpus checks can reuse them  |
| `crates/recast-report` | `recast-report`      |                                                              |
| `crates/recast-frontend` | `recast-frontend`  |                                                              |
| `crates/recast-analysis` | `recast-analysis`  |                                                              |
| `crates/recast-translate` | `recast-translate` |                                                             |
| `crates/recast-verify` | `recast-verify`      |                                                              |
| `crates/recast-orchestrator` | `recast-orchestrator` |                                                     |
| `crates/recast-c`     | `recast-c`            | Installs the `recast` binary: `cargo install recast-c`        |

`xtask` sets `publish = false`; it is workspace automation, not a library.

The CLI crate is `recast-c` because `recast-cli` is taken, while the binary it installs keeps the
product's name. `cargo install recast-c` therefore gives you a `recast` command, the same way
`fd-find` installs `fd`.

## Versioning and pins

All crates share the workspace version and release together, so every internal dependency is
pinned exactly:

```toml
recast-ir = { path = "../recast-ir", version = "=1.4.0" }
```

The exact pin is the rule document 06 section 13 already states for generated crates
(`recast-rt = { version = "=<exact>" }`): the stages of one release are only tested against each
other, and a mixed set would translate with one TIR and verify with another. A release bumps the
workspace version and every internal pin in the same commit, which
`cargo package --no-verify` refuses to accept otherwise.

## Checking the metadata before a release

```bash
bash ci/publish-check.sh
```

The script packages every publishable crate with `cargo package --no-verify` from a clean tree.
That validates the fields crates.io requires (description, license, repository), the resolved
dependency list with its exact pins, and the file set Cargo takes from version control, without a
network round trip or a build. CI runs it on every push, so a manifest that cannot be published
fails the build rather than the release.

## Publishing

`cargo login` once, with a token from <https://crates.io/settings/tokens>; it is stored in
`~/.cargo/credentials.toml`. Then publish in dependency order, because a crate's published
manifest names its dependencies by version and the registry has to already hold them:

```bash
# Layer 1: no internal dependencies.
cargo publish -p recast-ir
cargo publish -p recast-schema
cargo publish -p recast-rt
cargo publish -p recast-interop
cargo publish -p recast-testkit
cargo publish -p recast-report        # external dependencies only (serde, serde_json, sha2)

# Layer 2: one internal dependency each.
cargo publish -p recast-frontend
cargo publish -p recast-analysis
cargo publish -p recast-translate
cargo publish -p recast-verify

# Layer 3: the pipeline.
cargo publish -p recast-orchestrator

# Layer 4: the command line.
cargo publish -p recast-c
```

The index takes a moment to serve a new crate; if a later publish reports that a dependency
"does not have a version in the registry", wait a minute and run the same command again. Nothing
is published twice by retrying: the missing crate is the one that failed.

`cargo publish --dry-run -p <crate>` runs everything except the upload, including the verification
build, and is the closest check to a real publish. It only works once the crate's dependencies are
on the registry.

## What publishing does not ship

The exporter is a C++ program built with CMake (`exporter/`), not a crate. `recast-c` can analyze,
translate and verify an export that already exists, but `recast export` needs the exporter binary,
which is built from the repository. Shipping it inside the crate would mean shipping platform
binaries and a build dependency on Clang; the workspace does not do that, and the CLI says so when
the exporter is missing.
