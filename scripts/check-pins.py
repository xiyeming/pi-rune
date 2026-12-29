#!/usr/bin/env python3
"""Verify (or update) Rune and vendored OpenCode upstream pin records.

All UI crates (session-view, opencode-ui, etc.) are vendored under `vendor/opencode/`, so no
sibling `../opencode` checkout is required. This script checks:
1. Every `Cargo.toml` in the repo with a `https://github.com/anomalyco/rune` git dep pins the same
   `rev` (and no leftover Rune patch lives under `[patch.crates-io]`).
2. `vendor/UPSTREAM.json` records that exact Rune commit and the vendored OpenCode commit.
3. `vendor/opencode/README.md`'s `Upstream commit` matches `UPSTREAM.json`, and the crate list in
   `UPSTREAM.json` matches the directories under `vendor/opencode/crates/`.

Usage:
    python3 scripts/check-pins.py                        # verify (CI runs this)
    python3 scripts/check-pins.py --set-rune <sha|branch|tag>  # bump all Rune revs + UPSTREAM.json together
Pure stdlib.
"""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

RUNE_GIT = "https://github.com/anomalyco/rune"
INLINE_TABLE = re.compile(r"^\s*([A-Za-z0-9_-]+)\s*=\s*\{([^\n}]*)\}", re.MULTILINE)
REV_RE = re.compile(r'\brev\s*=\s*"([0-9a-fA-F]{7,40})"')
UPSTREAM_JSON_REL = Path("vendor/UPSTREAM.json")
OPENCODE_README_REL = Path("vendor/opencode/README.md")


def rune_inline_entries(text: str):
    for match in INLINE_TABLE.finditer(text):
        body = match.group(2)
        if f'git = "{RUNE_GIT}"' not in body and f"git = '{RUNE_GIT}'" not in body:
            continue
        line_no = text.count("\n", 0, match.start()) + 1
        yield line_no, match.group(1), body


def resolve_rune_commit(spec: str) -> str:
    """Accept a full 40-hex commit or resolve a short SHA / branch / tag via `git ls-remote`."""
    s = spec.strip()
    if re.fullmatch(r"[0-9a-fA-F]{40}", s):
        return s.lower()
    proc = subprocess.run(
        ["git", "ls-remote", RUNE_GIT, s, f"{s}^{{}}", f"refs/tags/{s}", f"refs/tags/{s}^{{}}", f"refs/heads/{s}"],
        text=True, capture_output=True, timeout=60,
    )
    if proc.returncode != 0 or not proc.stdout.strip():
        raise RuntimeError(f"could not resolve Rune revision `{s}` via git ls-remote: {proc.stderr.strip()}")
    # Prefer dereferenced tag (`^{}`), then exact match.
    lines = [l.split() for l in proc.stdout.splitlines() if len(l.split()) >= 2]
    for sha, ref in lines:
        if ref.endswith("^{}"):
            return sha.lower()
    return lines[0][0].lower()


def load_tracking(root: Path):
    p = root / UPSTREAM_JSON_REL
    if not p.is_file():
        return None, f"{p} missing (expected tracking record for opencode and Rune commits)"
    try:
        data = json.loads(p.read_text(encoding="utf-8"))
    except Exception as exc:
        return None, f"{p} invalid JSON: {exc}"
    return data, None


def write_tracking(data: dict, root: Path) -> None:
    (root / UPSTREAM_JSON_REL).write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def set_rune_rev(root: Path, new_rev: str) -> int:
    manifests = [m for m in sorted(root.rglob("Cargo.toml")) if "target" not in m.parts]
    replaced = 0
    files_touched = 0
    for m in manifests:
        text = m.read_text(encoding="utf-8")
        changed = 0
        out_lines = []
        for line in text.splitlines(keepends=True):
            if f'git = "{RUNE_GIT}"' in line or f"git = '{RUNE_GIT}'" in line:
                new_line, n = REV_RE.subn(f'rev = "{new_rev}"', line)
                if n:
                    changed += n
                    line = new_line
            out_lines.append(line)
        if changed:
            m.write_text("".join(out_lines), encoding="utf-8")
            replaced += changed
            files_touched += 1

    tracking, err = load_tracking(root)
    if err:
        print(f"ERROR: {err}", file=sys.stderr)
        return 2
    tracking.setdefault("rune", {})["commit"] = new_rev
    write_tracking(tracking, root)
    print(f"Updated {replaced} Rune rev entries across {files_touched} manifests and {UPSTREAM_JSON_REL} to {new_rev}")


def verify(root: Path) -> int:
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

    tracking, terr = load_tracking(root)
    if terr:
        errors.append(terr)
    else:
        oc = tracking.get("opencode", {})
        rn = tracking.get("rune", {})
        oc_commit = str(oc.get("commit", "")).lower()
        rn_commit = str(rn.get("commit", "")).lower()
        if not re.fullmatch(r"[0-9a-f]{40}", oc_commit):
            errors.append(f"{UPSTREAM_JSON_REL}: opencode.commit must be a full 40-char sha, got `{oc_commit}`")
        if not re.fullmatch(r"[0-9a-f]{40}", rn_commit):
            errors.append(f"{UPSTREAM_JSON_REL}: rune.commit must be a full 40-char sha, got `{rn_commit}`")
        if len(revs) == 1 and rn_commit and rn_commit not in revs:
            errors.append(
                f"{UPSTREAM_JSON_REL} rune.commit ({rn_commit}) != Cargo.toml Rune rev ({next(iter(revs))}). "
                f"Sync with `python3 scripts/check-pins.py --set-rune {next(iter(revs))}`."
            )
        # Vendored crate directory set must match recorded list.
        crates_dir = root / "vendor/opencode/crates"
        actual_crates = sorted(p.name for p in crates_dir.iterdir() if p.is_dir()) if crates_dir.is_dir() else []
        if sorted(oc.get("crates", [])) != actual_crates:
            errors.append(
                f"{UPSTREAM_JSON_REL} opencode.crates ({sorted(oc.get('crates', []))}) != directories under vendor/opencode/crates ({actual_crates})"
            )
        # Source commit must agree with provenance note in vendor/opencode/README.md.
        readme = root / OPENCODE_README_REL
        if readme.is_file() and re.fullmatch(r"[0-9a-f]{40}", oc_commit):
            m = re.search(r"^Upstream commit:\s*`([0-9a-fA-F]{40})`", readme.read_text(encoding="utf-8"), re.MULTILINE)
            if not m:
                errors.append(f"{OPENCODE_README_REL} missing `Upstream commit: `<sha>`` line")
            elif m.group(1).lower() != oc_commit:
                errors.append(f"{OPENCODE_README_REL} Upstream commit ({m.group(1)}) != {UPSTREAM_JSON_REL} ({oc_commit})")
        # Extra referenced files must exist in vendor/.
        for rel in oc.get("extra_files", []):
            if not (root / "vendor/opencode" / rel).is_file():
                errors.append(f"Tracked extra vendored file missing: vendor/opencode/{rel}")

    if errors:
        for e in errors:
            print(f"ERROR: {e}", file=sys.stderr)
        return 1

    rev = next(iter(revs))
    oc_commit = tracking["opencode"]["commit"]
    print(f"Upstream pins OK: Rune {rev} ({checked} git entries across {with_rune} manifests); OpenCode {oc_commit} (vendored in vendor/opencode, no external checkout)")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--set-rune", default=None, help="Update all Rune rev entries and vendor/UPSTREAM.json to this commit/branch/tag")
    args = parser.parse_args()
    root = args.client_root.resolve()
    if args.set_rune:
        try:
            new_rev = resolve_rune_commit(args.set_rune)
        except Exception as exc:
            print(f"ERROR: {exc}", file=sys.stderr)
            return 2
        rc = set_rune_rev(root, new_rev)
        if rc != 0:
            return rc
    return verify(root)


if __name__ == "__main__":
    sys.exit(main())
