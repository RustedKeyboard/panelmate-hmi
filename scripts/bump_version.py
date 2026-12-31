#!/usr/bin/env python3
"""Bump PanelMate Open HMI version across Cargo manifests and runtime/app.py."""

from __future__ import annotations

import re
import sys
from pathlib import Path

TARGET_VERSION = "0.3.8"

CARGO_FILES = [
    Path("Cargo.toml"),
    Path("packaging/windows-release/Cargo.toml"),
]
RUNTIME_FILE = Path("runtime/app.py")


def bump_cargo_toml(path: Path, version: str) -> bool:
    content = path.read_text(encoding="utf-8")
    # Only replace the first [package] version entry so dependency versions stay untouched.
    updated, count = re.subn(
        r'(?m)^(\s*version\s*=\s*")[^"]+(")',
        rf"\g<1>{version}\2",
        content,
        count=1,
    )
    if count == 0:
        raise ValueError(f"Could not find package version in {path}")
    if updated == content:
        return False
    path.write_text(updated, encoding="utf-8")
    return True


def bump_runtime_app(path: Path, version: str) -> bool:
    content = path.read_text(encoding="utf-8")
    patterns = [
        r'(?m)^(__version__\s*=\s*["\'])[^"\']+(["\'])',
        r'(?m)^(APP_VERSION\s*=\s*["\'])[^"\']+(["\'])',
        r'(?m)^(VERSION\s*=\s*["\'])[^"\']+(["\'])',
        r'(?m)^(\s*["\']?version["\']?\s*[:=]\s*["\'])[^"\']+(["\'])',
    ]
    for pattern in patterns:
        updated, count = re.subn(pattern, rf"\g<1>{version}\2", content, count=1)
        if count > 0:
            if updated == content:
                return False
            path.write_text(updated, encoding="utf-8")
            return True
    raise ValueError(f"Could not find a version constant in {path}; update it manually.")


def main() -> int:
    version = sys.argv[1] if len(sys.argv) > 1 else TARGET_VERSION
    changed: list[str] = []

    for cargo_path in CARGO_FILES:
        if not cargo_path.exists():
            print(f"Missing {cargo_path}", file=sys.stderr)
            return 1
        if bump_cargo_toml(cargo_path, version):
            changed.append(str(cargo_path))

    if not RUNTIME_FILE.exists():
        print(f"Missing {RUNTIME_FILE}", file=sys.stderr)
        return 1
    if bump_runtime_app(RUNTIME_FILE, version):
        changed.append(str(RUNTIME_FILE))

    print(f"Target version: {version}")
    print("Updated files:", ", ".join(changed) if changed else "none (already at target)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())