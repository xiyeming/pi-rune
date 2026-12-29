#!/usr/bin/env python3
"""Show upstream commits added since the tracked OpenCode and Rune commits in vendor/UPSTREAM.json.

Uses GitHub's public REST API (`/commits?path=...` paginated up to a bounded page count, never
subject to compare API's 250-commit / 300-file truncation). No token required for public repos;
uses `GITHUB_TOKEN` or `GH_TOKEN` automatically if set.

Usage:
    python3 scripts/upstream-changes.py                 # summary + latest commits since tracked
    python3 scripts/upstream-changes.py --limit 80      # show up to 80 commits per repo
Pure stdlib (Python 3.8+).
"""

import argparse
import json
import os
from pathlib import Path
import sys
import urllib.error
import urllib.parse
import urllib.request


def api_get(url: str):
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "pi-rune-upstream-tracker"})
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")[:300]
        raise RuntimeError(f"GitHub API {url} failed: HTTP {exc.code} {body}") from exc


def commits_since(repo, tracked_sha, path=None, max_pages=4):
    """Fetch commits from upstream HEAD backwards until `tracked_sha` (exclusive)."""
    found = []
    reached = False
    for page in range(1, max_pages + 1):
        params = {"per_page": "100", "page": str(page)}
        if path:
            params["path"] = path
        url = f"https://api.github.com/repos/{repo}/commits?{urllib.parse.urlencode(params)}"
        batch = api_get(url)
        if not batch:
            break
        for c in batch:
            if c["sha"].lower() == tracked_sha.lower():
                reached = True
                break
            found.append(c)
        if reached or len(batch) < 100:
            break
    return found, reached


def short(s: str, n: int = 10) -> str:
    return s[:n]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--limit", type=int, default=40, help="Max commit lines to print per repo")
    args = parser.parse_args()

    tpath = args.client_root.resolve() / "vendor/UPSTREAM.json"
    tracking = json.loads(tpath.read_text(encoding="utf-8"))
    oc = tracking["opencode"]
    rn = tracking["rune"]

    print("Tracked upstream pins (source: vendor/UPSTREAM.json)")
    print(f"  opencode: {oc['commit']}  ({oc['repo']}, subtree {oc['subtree']}, {len(oc['crates'])} crates)")
    print(f"  rune:     {rn['commit']}  ({rn['repo']})\n")

    # 1) OpenCode commits touching the tracked subtree
    oc_repo_short = oc["repo"].replace("https://github.com/", "")
    print(f"=== OpenCode commits touching {oc['subtree']} since tracked commit ===")
    try:
        oc_commits, reached = commits_since(oc_repo_short, oc["commit"], oc["subtree"])
        if not reached:
            print(f"  WARNING: tracked commit {short(oc['commit'])} not reached within recent commit window (diverged or >400 commits).")
        print(f"  Found {len(oc_commits)} new commit(s) touching {oc['subtree']}." + ("" if reached else " (bounded scan)"))
        for c in oc_commits[: max(0, args.limit)]:
            date = (c.get("commit", {}).get("committer", {}) or {}).get("date", "")[:10]
            title = (c.get("commit", {}).get("message") or "").splitlines()[0]
            print(f"    {short(c['sha'])}  {date}  {title}")
        if len(oc_commits) > args.limit:
            print(f"    ... {len(oc_commits) - args.limit} more (pass --limit to show more)")
        crate_names = ",".join(oc["crates"])
        crates_filter = f"{oc['subtree']}/crates/{{{crate_names}}}"
        print("  To review/merge locally (in any clone of anomalyco/opencode):")
        print(f"    git fetch https://github.com/anomalyco/opencode <new-sha>")
        print(f"    git log --oneline {oc['commit']}..<new-sha> -- {crates_filter}")
        print(f"    git diff {oc['commit']}..<new-sha> -- packages/desktop/crates/<crate>/src")
        print("  After syncing vendored sources & assets, update opencode.commit in vendor/UPSTREAM.json and")
        print("  `Upstream commit:` in vendor/opencode/README.md together, then run `python3 scripts/check-pins.py`.")
    except Exception as exc:
        print(f"  ERROR fetching OpenCode commits: {exc}")

    # 2) Rune commits since tracked Rune commit
    rn_repo_short = rn["repo"].replace("https://github.com/", "")
    print(f"\n=== Rune commits since tracked commit ===")
    try:
        rn_commits, reached = commits_since(rn_repo_short, rn["commit"], None)
        if not reached:
            print(f"  NOTE: tracked Rune commit {short(rn['commit'])} not found in recent window (more than scanned commits behind).")
        print(f"  Found {len(rn_commits)} commit(s) newer than tracked" + ("" if reached else " in scan window") + ".")
        for c in rn_commits[: max(0, args.limit)]:
            date = (c.get("commit", {}).get("committer", {}) or {}).get("date", "")[:10]
            title = (c.get("commit", {}).get("message") or "").splitlines()[0]
            print(f"    {short(c['sha'])}  {date}  {title}")
        if len(rn_commits) > args.limit:
            print(f"    ... {len(rn_commits) - args.limit} more (pass --limit to show more)")
        print("  To bump Rune in one pass (all Cargo.toml revs + vendor/UPSTREAM.json):")
        print("    python3 scripts/check-pins.py --set-rune <sha>")
        print("    cargo check   # refresh Cargo.lock and verify compilation, then run tests")
    except Exception as exc:
        print(f"  ERROR fetching Rune commits: {exc}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
