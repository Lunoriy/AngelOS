#!/usr/bin/env python3
"""Documentation gate: relative links exist and the changelog covers the version.

Checks every Markdown file that ships with the project: README.md and
docs/**/*.md. A relative link that points at a missing path fails the check.
Absolute links (http, https, mailto) are not followed.

A link without a file extension is a wiki-style page link: `[Architecture](Architecture)`
resolves to `Architecture.md` next to the page. That is how docs/wiki/ is written,
and it is the only case where an extension is added.

The second check reads the version from kernel/Cargo.toml and fails when
CHANGELOG.md has no section for it.

Exit status: 0 when everything resolves, 1 when anything is missing.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
SKIP_PREFIXES = ("http://", "https://", "mailto:", "tel:", "#")


def markdown_files() -> list[Path]:
    files = [ROOT / "README.md"]
    docs = ROOT / "docs"
    if docs.is_dir():
        files.extend(sorted(docs.rglob("*.md")))
    return [path for path in files if path.is_file()]


def resolves(resolved: Path) -> bool:
    if resolved.exists():
        return True
    # Wiki-style page link: no extension in the link, the page is a `.md` file.
    if not resolved.suffix:
        return resolved.with_name(resolved.name + ".md").exists()
    return False


def check_links(path: Path) -> list[str]:
    errors: list[str] = []
    text = path.read_text(encoding="utf-8", errors="replace")
    for match in LINK.finditer(text):
        target = match.group(1).strip()
        if target.startswith("<") and target.endswith(">"):
            target = target[1:-1]
        if not target or target.startswith(SKIP_PREFIXES) or "://" in target:
            continue
        target = target.split("#", 1)[0].strip()
        if not target:
            continue
        resolved = (path.parent / target).resolve()
        try:
            shown = resolved.relative_to(ROOT)
        except ValueError:
            errors.append(f"{path.relative_to(ROOT)}: link leaves the repository: {target}")
            continue
        if not resolves(resolved):
            errors.append(f"{path.relative_to(ROOT)}: missing path: {shown}")
    return errors


def kernel_version() -> str | None:
    cargo = ROOT / "kernel" / "Cargo.toml"
    if not cargo.is_file():
        return None
    for line in cargo.read_text(encoding="utf-8").splitlines():
        if line.startswith("version"):
            parts = line.split('"')
            if len(parts) >= 2:
                return parts[1]
    return None


def check_changelog() -> list[str]:
    changelog = ROOT / "CHANGELOG.md"
    if not changelog.is_file():
        return ["CHANGELOG.md is missing"]
    version = kernel_version()
    if version is None:
        return ["kernel/Cargo.toml has no version"]
    text = changelog.read_text(encoding="utf-8")
    if f"[{version}]" not in text:
        return [
            f"CHANGELOG.md has no entry for version {version} "
            f"(add a section such as '## [{version}] - YYYY-MM-DD')"
        ]
    return []


def main() -> int:
    files = markdown_files()
    errors: list[str] = []
    for path in files:
        errors.extend(check_links(path))
    errors.extend(check_changelog())
    if errors:
        print("documentation check failed:")
        for error in errors:
            print(f"  {error}")
        return 1
    print(f"documentation check passed: {len(files)} files, every relative link resolves")
    return 0


if __name__ == "__main__":
    sys.exit(main())
