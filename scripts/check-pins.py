#!/usr/bin/env python3
"""Verify pi-client's Rune revisions match the sibling anomalyco/opencode checkout.

Usage:
    python3 scripts/check-pins.py
    python3 scripts/check-pins.py --opencode-dir /path/to/opencode --opencode-rev <expected sha>

Pure stdlib (regex over Cargo's single-line inline tables, so Python 3.8+ works on Linux, macOS
and Windows runners). Exits non-zero on any mismatch, missing Rune dep, or leftover Rune git patch.
"""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

RUNE_GIT = "https://github.com/anomalyco/rune"

# Matches `name = { git = "...", rev = "...", ... }` on one line (Cargo inline table).
INLINE_TABLE = re.compile(r"^\s*([A-Za-z0-9_-]+)\s*=\s*\{([^\n}]*)\}", re.MULTILINE)
REV_RE = re.compile(r'\brev\s*=\s*"([0-9a-fA-F]{7,40})"')


def rune_inline_entries(text: str):
    """Yield (line_no, key, body) for inline-table entries pointing at anomalyco/rune."""
    for match in INLINE_TABLE.finditer(text):
        body = match.group(2)
        if f'git = "{RUNE_GIT}"' not in body and f"git = '{RUNE_GIT}'" not in body:
            continue
        line_no = text.count("\n", 0, match.start()) + 1
        yield line_no, match.group(1), body


def section(text: str, header: str) -> str:
    m = re.search(rf"^\[{re.escape(header)}\]\s*$", text, re.MULTILINE)
    if not m:
        return ""
    nxt = re.search(r"^\[", text[m.end():], re.MULTILINE)
    end = m.end() + nxt.start() if nxt else len(text)
    return text[m.end():end]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    default_client = Path(__file__).resolve().parent.parent
    parser.add_argument("--client-root", type=Path, default=default_client)
    parser.add_argument(
        "--opencode-dir",
        type=Path,
        default=None,
        help="anomalyco/opencode checkout root (default: sibling `../opencode`, or OPENCODE_DIR)",
    )
    parser.add_argument(
        "--opencode-rev",
        default=None,
        help="Expected full commit SHA of the opencode checkout (CI strict mode)",
    )
    args = parser.parse_args()

    client_root = args.client_root.resolve()
    env_dir = os.environ.get("OPENCODE_DIR")
    opencode_dir = (args.opencode_dir or (Path(env_dir) if env_dir else client_root.parent / "opencode")).resolve()
    upstream_manifest = opencode_dir / "packages/desktop/Cargo.toml"

    errors = []
    if not upstream_manifest.is_file():
        print(
            f"ERROR: {upstream_manifest} not found.\n"
            f"Clone https://github.com/anomalyco/opencode next to pi-client as `opencode`, "
            f"or pass --opencode-dir / set OPENCODE_DIR.",
            file=sys.stderr,
        )
        return 2

    upstream_text = upstream_manifest.read_text(encoding="utf-8")
    upstream_entries = list(rune_inline_entries(upstream_text))
    upstream_revs = {m.group(1).lower() for _, _, body in upstream_entries if (m := REV_RE.search(body))}

    if not upstream_entries or not upstream_revs:
        errors.append(f"No Rune git rev found in {upstream_manifest}")
        rune_rev = ""
    elif len(upstream_revs) > 1:
        errors.append(f"Upstream {upstream_manifest} itself has multiple Rune revs: {sorted(upstream_revs)}")
        rune_rev = ""
    else:
        rune_rev = next(iter(upstream_revs))
        print(f"Upstream packages/desktop Rune pin: {rune_rev} ({len(upstream_entries)} Rune entries agree)")

    if args.opencode_rev:
        head = subprocess.check_output(
            ["git", "-C", str(opencode_dir), "rev-parse", "HEAD"], text=True
        ).strip().lower()
        expected = args.opencode_rev.lower()
        if head != expected:
            errors.append(f"OpenCode checkout HEAD {head} != expected {expected}")
        else:
            print(f"OpenCode checkout HEAD matches {head}")

    # Check that every client manifest carrying Rune git deps agrees with upstream.
    manifests = sorted(
        {client_root / "Cargo.toml", client_root / "apps/desktop/Cargo.toml"}
        | set(client_root.glob("crates/*/Cargo.toml"))
    )
    checked = 0
    for manifest in manifests:
        if not manifest.is_file():
            continue
        text = manifest.read_text(encoding="utf-8")
        for line_no, key, body in rune_inline_entries(text):
            checked += 1
            m = REV_RE.search(body)
            rev = m.group(1).lower() if m else None
            if rev != rune_rev:
                errors.append(
                    f"{manifest}:{line_no} `{key}` uses Rune rev {rev or '<missing>'}, expected {rune_rev}"
                )
        patch_section = section(text, "patch.crates-io")
        if RUNE_GIT in patch_section:
            errors.append(
                f"{manifest}: [patch.crates-io] still patches anomalyco/rune forks; "
                "Rune at 591bc516 uses first-party platform/text/layout crates and needs none."
            )

    if checked == 0:
        errors.append(f"No Rune git dependencies found in {client_root} manifests")

    if errors:
        print("\nPin check FAILED:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1

    print(f"Pin check OK: {checked} client Rune git entries across manifests all match {rune_rev}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
