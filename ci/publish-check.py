#!/usr/bin/env python3
"""Check the crates.io surface of the workspace.

Two halves, because they answer different questions and only one of them works
on a fresh repository:

1. The manifest a publish would send: every publishable crate names itself, its
   description, its license and its repository, and every internal dependency
   carries an exact pin to the workspace version. This is static, needs no
   network, and catches the mistake crates.io would reject.
2. The package itself: `cargo package --no-verify` for each crate. Cargo has to
   resolve an exact-pinned dependency against the registry, so a crate whose
   dependency has never been published cannot be packaged yet. That is expected
   before the first release and is reported as waiting; once the dependency is
   on the registry the same run packages the crate for real.
"""

from __future__ import annotations

import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Dependency order: a crate appears after every crate it depends on, which is
# also the order `cargo publish` has to walk.
CRATES = [
    "ferricast-ir",
    "ferricast-schema",
    "ferricast-rt",
    "ferricast-interop",
    "ferricast-testkit",
    "ferricast-report",
    "ferricast-frontend",
    "ferricast-analysis",
    "ferricast-translate",
    "ferricast-verify",
    "ferricast-orchestrator",
    "ferricast-cli",
]

DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")


def load(path: Path) -> dict:
    with path.open("rb") as handle:
        return tomllib.load(handle)


def workspace_version() -> str:
    return load(ROOT / "Cargo.toml")["workspace"]["package"]["version"]


def crate_directory(name: str) -> Path:
    return ROOT / "crates" / name


def inherits(package: dict, field: str) -> bool:
    """Whether `field` is inherited from the workspace or set literally."""
    value = package.get(field)
    return isinstance(value, str) and value != "" or isinstance(value, dict)


def check_manifest(name: str, version: str) -> list[str]:
    path = crate_directory(name) / "Cargo.toml"
    if not path.exists():
        return [f"{name}: no Cargo.toml at {path.relative_to(ROOT)}"]
    manifest = load(path)
    package = manifest.get("package", {})
    problems = []

    if package.get("name") != name:
        problems.append(f"{name}: package name is {package.get('name')!r}")
    if package.get("publish") is False:
        problems.append(f"{name}: publish = false, but it is listed for release")
    for field in ("description", "license", "repository"):
        if not inherits(package, field):
            problems.append(f"{name}: [package] has no {field}; crates.io requires it")
    if package.get("version", {}).get("workspace") is not True:
        problems.append(f"{name}: version is not the workspace version")

    for table in DEPENDENCY_TABLES:
        for dependency, spec in manifest.get(table, {}).items():
            if not dependency.startswith("ferricast-") or not isinstance(spec, dict):
                continue
            if "path" not in spec:
                problems.append(f"{name}: {dependency} has no path")
            pin = spec.get("version")
            if pin != f"={version}":
                problems.append(
                    f"{name}: {dependency} pins {pin!r}; every internal dependency is "
                    f"pinned to the release it was built against (={version})"
                )
    return problems


def check_xtask() -> list[str]:
    path = ROOT / "xtask" / "Cargo.toml"
    package = load(path).get("package", {})
    if package.get("publish") is not False:
        return ["xtask: publish is not false; workspace automation is not a library"]
    return []


def package(name: str) -> str:
    """Package one crate. Returns 'packaged', 'waiting' or raises."""
    result = subprocess.run(
        ["cargo", "package", "--quiet", "--no-verify", "-p", name],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if result.returncode == 0:
        return "packaged"
    output = result.stdout + result.stderr
    missing = [crate for crate in CRATES if f"no matching package named `{crate}`" in output]
    if missing:
        return f"waiting for {missing[0]} on the registry"
    sys.stderr.write(output)
    raise SystemExit(f"{name}: cargo package failed")


def main() -> int:
    version = workspace_version()
    problems = check_xtask()
    for crate in CRATES:
        problems.extend(check_manifest(crate, version))
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1

    for crate in CRATES:
        print(f"{crate}: {package(crate)}")
    print(f"the workspace publishes {len(CRATES)} crate(s) at {version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
