#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Check the standalone toolkit's dependency and licensing boundary."""

from pathlib import Path
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
CRATES = ("canvas", "scene", "ui")
LEAVES = ("canvas", "scene")
UI_DEPENDENCIES = {
    "canvas",
    "scene",
    "cosmic-text",
    "freetype-rs",
    "taffy",
    "unicode-segmentation",
}

problems: list[str] = []


def manifest(crate: str) -> dict:
    with (ROOT / crate / "Cargo.toml").open("rb") as stream:
        return tomllib.load(stream)


with (ROOT / "Cargo.toml").open("rb") as stream:
    workspace = tomllib.load(stream)

if workspace["workspace"]["package"].get("license") != "MPL-2.0":
    problems.append("the workspace license must be MPL-2.0")

for crate in CRATES:
    package = manifest(crate)["package"]
    if package.get("license") != {"workspace": True}:
        problems.append(f"{crate}: the package must inherit the workspace license")
    if not (ROOT / crate / "LICENSE").is_file():
        problems.append(f"{crate}: LICENSE is missing")

def dependency_tables(document: dict):
    sections = ("dependencies", "dev-dependencies", "build-dependencies")
    for section in sections:
        yield section, document.get(section, {})
    for target in document.get("target", {}).values():
        for section in sections:
            yield f"target.{section}", target.get(section, {})


for crate in LEAVES:
    for section, dependencies in dependency_tables(manifest(crate)):
        if dependencies:
            problems.append(f"{crate}: {section} must stay empty, found {', '.join(dependencies)}")

ui_manifest = manifest("ui")
for section, dependencies in dependency_tables(ui_manifest):
    unknown = set(dependencies) - UI_DEPENDENCIES
    if unknown:
        problems.append(f"ui: {section} outside the whitelist: {', '.join(sorted(unknown))}")

ui_dependencies = ui_manifest.get("dependencies", {})

for local, expected in (("canvas", "../canvas"), ("scene", "../scene")):
    dependency = ui_dependencies.get(local, {})
    if not isinstance(dependency, dict) or dependency.get("path") != expected:
        problems.append(f"ui: {local} must be the local path dependency {expected}")

rust_files = [path for crate in CRATES for path in (ROOT / crate).rglob("*.rs")]
for path in sorted(rust_files):
    text = path.read_text(encoding="utf-8")
    relative = path.relative_to(ROOT)
    if not text.startswith("// SPDX-License-Identifier: MPL-2.0\n"):
        problems.append(f"{relative}: missing the MPL-2.0 SPDX header")
    for forbidden in ("std::process", "Command::new"):
        if forbidden in text:
            problems.append(f"{relative}: child-process surface {forbidden} is outside the toolkit")
    for private in ("iosevka-neg", "Iosevkaneg", "/home/"):
        if private in text:
            problems.append(f"{relative}: private host marker {private!r} must not be published")

if problems:
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    sys.exit(1)

print(f"boundary: 3 crates, {len(rust_files)} Rust files, MPL-2.0, dependency whitelist holds")
