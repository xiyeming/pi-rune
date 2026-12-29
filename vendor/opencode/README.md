# Vendored OpenCode desktop Rust crates

Source: https://github.com/anomalyco/opencode (`packages/desktop/`)
Upstream commit: `a8fe768419b218adf18861efc1f11dd5c4de6dad`

Machine-readable source of truth for both tracked commits (OpenCode + Rune): **`../UPSTREAM.json`** (enforced by `scripts/check-pins.py`). See `../README.md` for the tracking & merge workflow.
Vendored baseline Rune pin: `1b03928e806150bd57155a6361e612a6f43629d9` (upstream's original pin at `a8fe7684`); the repo's current Rune `rev` is managed centrally by all `Cargo.toml` files together via `scripts/check-pins.py`.
License: MIT (`LICENSE`, upstream copyright preserved).

## Contents
- `crates/<name>/`: the 15 crates in the relative-path dependency closure needed by `pi-client`:
  `browser-policy`, `harness-log`, `net-trust`, `opencode-code-view`, `opencode-i18n`, `opencode-kit`, `opencode-pickers`, `opencode-plugin-spec`, `opencode-runtime`, `opencode-search`, `opencode-ui`, `rune-parts`, `session-view`, `terminal`, `ureq-web`.
  Layout mirrors `packages/desktop/` so relative `path = "../..."` dependencies, `include_str!` and
  `build.rs` paths work unchanged.
- `apps/desktop/assets/theme.json` and `themes.json`: read by `opencode-ui/build.rs` (`../../apps/desktop/assets/`).
- `plugins/` (only `tsconfig.json`, `opencode.d.ts`, `plugin.schema.json`, `types/ui.d.ts`, `types/plugin.d.ts`):
  embedded by `opencode-plugin-spec/src/lib.rs` (`../../../plugins/...`).

These 15 crates are listed in `[workspace] exclude` in the root `Cargo.toml` (their manifests no longer use `workspace = true` inheritance), so Cargo treats them as external path dependencies: their lints are capped like any dependency and workspace-wide `test`/`clippy` continue to cover pi-rune's own crates.

## Local modifications relative to upstream
- Each crate's `Cargo.toml` had its `workspace = true` dependency and `package` fields expanded to
  literal values from upstream `packages/desktop/Cargo.toml` (dependency `features` merged with the
  item's own features), and its `[lints]` set to upstream's workspace lints inline (where present) so
  this repository's stricter `[workspace.lints]` do not apply to upstream sources.
- Sibling `path = "../<crate>"` and Rune `git` `rev` dependencies are unchanged.

## Updating from upstream or bumping Rune
To refresh from upstream: copy the crate directories and asset/plugin files from a new `packages/desktop`
commit, re-run the same manifest expansion, and update the Rune git `rev` across this repo in one pass.
To bump Rune alone: update every `git = "https://github.com/anomalyco/rune"` `rev` in this repository
(root `Cargo.toml`, `apps/desktop/Cargo.toml`, `vendor/opencode/crates/*/Cargo.toml`) together — no
external `../opencode` checkout is needed. Verify with `python3 scripts/check-pins.py` and
`cargo test --workspace`.
