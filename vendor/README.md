# Upstream tracking & merge guide (`vendor/`)

This repository vendors OpenCode's desktop Rust crates directly inside the repo so builds, CI, and
Docker never fetch an external `anomalyco/opencode` checkout. Upstream commits are tracked in
**`vendor/UPSTREAM.json`** (single machine-readable source of truth, verified in CI).

## Tracked commits

- `opencode.commit` — the upstream `anomalyco/opencode` commit whose `packages/desktop/` crates are vendored here.
  - `opencode.subtree` (`packages/desktop`), `opencode.crates` (the 15 vendored crate names), and
    `opencode.extra_files` (theme JSONs and plugin `.d.ts` / schema files) list everything tracked.
  - Kept in sync with `Upstream commit:` in `vendor/opencode/README.md` (`check-pins.py` enforces equality).
- `rune.commit` — the current Rune `rev` used by every `git = "https://github.com/anomalyco/rune"` dependency in the repository.
  - `rune.baseline_from_opencode` records the original Rune pin that accompanied `opencode.commit` upstream (historical reference only).
  - Kept in sync with all `Cargo.toml` files (`check-pins.py` enforces equality).

## Check what changed upstream since our tracked commits

```sh
python3 scripts/upstream-changes.py            # summary + recent commits since tracked commits
python3 scripts/upstream-changes.py --limit 80 # show more commits
```

It uses GitHub's public REST API (no token needed for public repos; set `GH_TOKEN` to avoid rate limits).

## Merging upstream OpenCode changes (when `opencode` moves forward)

1. Fetch the target OpenCode commit in any clone of `anomalyco/opencode` and review the diff of the
   tracked crates (`upstream-changes.py` prints the exact `git log` / `git diff` command template).
2. Copy source / asset updates into `vendor/opencode/` preserving the directory layout:
   - Copy changed files under `packages/desktop/crates/<crate>/src`, `tests`, `build.rs`, `build_support.rs`,
     `locales`, etc. over `vendor/opencode/crates/<crate>/...`.
     **No `.rs` file was modified when vendoring** — local edits live only in each crate's `Cargo.toml`
     (where `workspace = true` entries were expanded to literals and `[lints]` inlined) — so source
     files can be copied over directly.
   - If a crate's **`Cargo.toml`** changed upstream:
     - new crates / path dependencies: check for any new sibling `crates/<new>` dependency in any
       `target` cfg section — if added, copy that crate into `vendor/opencode/crates/` too and add it
       to `opencode.crates` in `UPSTREAM.json`;
     - changed version/feature requirements: merge them into the corresponding literal dependency
       in `vendor/opencode/crates/<crate>/Cargo.toml` (keep versions/features explicit, never `workspace = true`);
     - do **not** reintroduce `workspace = true` inheritance (vendored crates are in root `workspace.exclude`).
   - If `extra_files` (`theme.json`, `themes.json`, the 5 `plugins/` files) changed, copy them from
     `packages/desktop/...` to the same relative path under `vendor/opencode/`.
3. Update both records together:
   - `"opencode.commit"` in `vendor/UPSTREAM.json`;
   - the `Upstream commit: `<sha>`` line in `vendor/opencode/README.md`.
4. Verify:

```sh
python3 scripts/check-pins.py
python3 scripts/check-selfhost-deploy.py
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
```

## Upgrading Rune to a newer commit

Run the built-in synchroniser (updates all ~39 `rev` entries across every `Cargo.toml` **and**
`rune.commit` in `vendor/UPSTREAM.json` together, then runs verification):

```sh
python3 scripts/check-pins.py --set-rune <40-char-sha>   # branch/tag/short sha also auto-resolved via git ls-remote
cargo check    # refreshes Cargo.lock and checks compilation (run online once)
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
```

If Rune API changes break a vendored crate, edit its source under `vendor/opencode/crates/` directly in this repo.
