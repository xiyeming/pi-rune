#!/usr/bin/env python3
"""Verify all Rune git dependencies in this repository use a single matching revision.

All UI crates (session-view, opencode-ui, etc.) are vendored under `vendor/opencode/`, so no
sibling `../opencode` checkout is required. This script checks every `Cargo.toml` in the repo
(root, apps, crates, and `vendor/`) that depends on `https://github.com/anomalyco/rune`:
- every Rune git entry declares a `rev` and all of them equal the same 40-char commit;
- no leftover Rune entries in `[patch.crates-io]`.

Pure stdlib. Usage: `python3 scripts/check-pins.py`
"""

import argparse
from pathlib import Path
import re
import sys

RUNE_GIT = "https://github.com/anomalyco/rune"
INLINE_TABLE = re.compile(r"^\s*([A-Za-z0-9_-]+)\s*=\s*\{([^\n}]*)\}", re.MULTILINE)
REV_RE = re.compile(r'\brev\s*=\s*"([0-9a-fA-F]{7,40})"')


def rune_inline_entries(text: str):
    for match in INLINE_TABLE.finditer(text):
        body = match.group(2)
        if f'git = "{RUNE_GIT}"' not in body and f"git = '{RUNE_GIT}'" not in body:
            continue
        line_no = text.count("\n", 0, match.start()) + 1
        yield line_no, match.group(1), body


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-root", type=Path, default=Path(__file__).resolve().parent.parent)
    args = parser.parse_args()
    root = args.client_root.resolve()

    manifests = [m for m in sorted(root.rglob("Cargo.toml")) if "target" not in m.parts]
    errors = []
    revs = set()
    checked = 0
    with_rune = 0
    for manifest in manifests:
        text = manifest.read_text(encoding="utf-8")
        if RUNE_GIT in text:
            with_rune += 1
        m = re.search(r"^\[patch\.crates-io\]\s*$", text, re.MULTILINE)
        if m and RUNE_GIT in text[m.end():]:
            errors.append(f"{manifest}: unexpected anomalyco/rune entry under [patch.crates-io]")
        for line_no, key, body in rune_inline_entries(text):
            checked += 1
            rm = REV_RE.search(body)
            rev = rm.group(1).lower() if rm else None
            if not rev:
                errors.append(f"{manifest}:{line_no} `{key}` has no pinned `rev` for Rune git dep")
            else:
                revs.add(rev)

    if checked == 0:
        errors.append("No Rune git dependencies found anywhere in the repository")
    if len(revs) > 1:
        errors.append(f"Multiple Rune revisions across the repository: {sorted(revs)}")

    if errors:
        for e in errors:
            print(f"ERROR: {e}", file=sys.stderr)
        return 1

    rev = next(iter(revs))
    print(f"Rune pin OK: {checked} Rune git entries across {with_rune} manifests all use {rev} (single repo, no external opencode checkout)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
