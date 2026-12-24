#!/usr/bin/env python3
"""Typst version of the project, for the Typst update procedure.

  typst_versions.py check    exit 1 when the Typst version is not the same
                             everywhere (./manage.sh check)
  typst_versions.py status   the version in use and the latest one on
                             crates.io (./manage.sh info)

All the crates of Typst (`typst`, `typst-*`) move together: Cargo.lock must
hold one version of them, the manifests of `core` and `world` must ask for
that minor version, and the documents that name it must name the same.
`typst-syntax` may appear a second time, pulled by typstyle-core while it
waits for a release on the new Typst: only a warning, formatting then reads
the older syntax.

Python 3.10 (the CI runner): no tomllib, the files are read with regexes.
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LOCKFILE = ROOT / "Cargo.lock"
MANIFESTS = [ROOT / "crates/core/Cargo.toml", ROOT / "crates/world/Cargo.toml"]

# Documents that name the Typst minor version: (file, pattern with the
# version as group 1). Every match must be the version in use.
MENTIONS = [
    ("README.md", r"badge/typst-(\d+\.\d+)-"),
    ("README.md", r'alt="Typst (\d+\.\d+)"'),
    ("crates/world/README.md", r"badge/typst-(\d+\.\d+)-"),
    ("crates/world/README.md", r'alt="Typst (\d+\.\d+)"'),
    ("crates/world/README.md", r"docs\.rs/typst/(\d+\.\d+)/"),
    ("crates/world/README.md", r'^typst(?:-[a-z]+)? = "(\d+\.\d+)"'),
    ("crates/world/README.md", r"follows Typst exactly \((\d+\.\d+)\)"),
]


def is_typst(name):
    return name == "typst" or name.startswith("typst-")


def locked_typst():
    """{crate: [versions]} of the registry crates of Typst in Cargo.lock."""
    crates = {}
    for block in LOCKFILE.read_text(encoding="utf-8").split("[[package]]")[1:]:
        name = re.search(r'^name = "([^"]+)"', block, re.M)
        version = re.search(r'^version = "([^"]+)"', block, re.M)
        # Path crates of the workspace (typst-ide-app, typst-ide-world) have
        # no source.
        if name and version and is_typst(name[1]) and re.search(r"^source = ", block, re.M):
            crates.setdefault(name[1], []).append(version[1])
    return crates


def dependents(crate, version):
    """Packages of Cargo.lock that depend on `crate` at `version`."""
    found = []
    for block in LOCKFILE.read_text(encoding="utf-8").split("[[package]]")[1:]:
        name = re.search(r'^name = "([^"]+)"', block, re.M)
        deps = re.search(r"^dependencies = \[(.*?)\]", block, re.M | re.S)
        if name and deps and re.search(rf'"{re.escape(crate)} {re.escape(version)}"', deps[1]):
            found.append(name[1])
    return found


def typst_version(crates):
    """The version of the `typst` crate, the one of the project."""
    versions = crates.get("typst", [])
    return versions[0] if len(versions) == 1 else None


def minor(version):
    return ".".join(version.split(".")[:2])


def check():
    errors, warnings = [], []
    crates = locked_typst()
    version = typst_version(crates)
    if version is None:
        print(f"    Cargo.lock: {len(crates.get('typst', []))} versions of typst, expected 1")
        return 1

    for crate, versions in sorted(crates.items()):
        if version not in versions:
            errors.append(f"Cargo.lock: {crate} {', '.join(versions)} instead of {version}")
        others = [v for v in versions if v != version]
        if others and version in versions:
            message = f"Cargo.lock: {crate} also in {', '.join(others)}"
            users = sorted({u for v in others for u in dependents(crate, v)})
            if users:
                message += f" (for {', '.join(users)})"
            # typstyle-core may lag behind a new Typst: only a warning.
            (warnings if crate == "typst-syntax" else errors).append(message)

    want = minor(version)
    for manifest in MANIFESTS:
        text = manifest.read_text(encoding="utf-8")
        pattern = r'^(typst(?:-[a-z]+)?) = (?:"([^"]+)"|\{[^}]*version = "([^"]+)")'
        for match in re.finditer(pattern, text, re.M):
            requirement = match[2] or match[3]
            if minor(requirement) != want:
                rel = manifest.relative_to(ROOT)
                errors.append(f'{rel}: {match[1]} = "{requirement}" instead of "{want}"')

    for rel, pattern in MENTIONS:
        text = (ROOT / rel).read_text(encoding="utf-8")
        matches = list(re.finditer(pattern, text, re.M))
        if not matches:
            errors.append(f"{rel}: no match for {pattern!r} (update MENTIONS in {Path(__file__).name})")
        for match in matches:
            if match[1] != want:
                line = text.count("\n", 0, match.start()) + 1
                errors.append(f"{rel}:{line}: Typst {match[1]} instead of {want}")

    for warning in warnings:
        print(f"    warning: {warning}")
    for error in errors:
        print(f"    {error}")
    if not errors:
        print(f"    Typst {version}: one version in Cargo.lock, manifests and documents agree")
    return 1 if errors else 0


def latest_on_crates_io():
    """Latest version of `typst` on crates.io, or None (offline, no cargo)."""
    try:
        out = subprocess.run(
            ["cargo", "search", "typst", "--limit", "1"],
            capture_output=True, text=True, timeout=20, check=True,
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    match = re.search(r'^typst = "([^"]+)"', out, re.M)
    return match[1] if match else None


def status():
    crates = locked_typst()
    version = typst_version(crates) or "?"
    latest = latest_on_crates_io()
    print(f"    {'Typst (Cargo.lock)':<28} {version}")
    if latest is None:
        print(f"    {'Typst (crates.io)':<28} (unreachable)")
    elif latest == version:
        print(f"    {'Typst (crates.io)':<28} {latest}, up to date")
    else:
        print(f"    {'Typst (crates.io)':<28} {latest}, see 'Typst updates' in docs/DEVELOPMENT.md")
    return 0


if __name__ == "__main__":
    commands = {"check": check, "status": status}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        print(f"usage: {Path(__file__).name} check|status", file=sys.stderr)
        sys.exit(64)
    sys.exit(commands[sys.argv[1]]())
