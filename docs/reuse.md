# Reusing OpenCode (Rune)'s timeline (originally M0.5 with `opencode-rune`, now on `anomalyco/opencode` `packages/desktop`)

**English** | [简体中文](reuse.zh-CN.md)

**Verdict: GO — and shipped.** `session-view` renders a live pi session in the window without
patching a line of its code.

Proof, from the spike: a 40-line binary that builds an `opencode_kit::model::Transcript` out of
pi-shaped messages renders the real OpenCode timeline — user bubble, Markdown with inline-code
pills, a folded "Ran 1 command" tool group, live tail:

```
cargo run -q -p spike -- --snap /tmp/spike-timeline.png
rune: … instances 234, glyphs 215
```

## How to depend on it (no vendoring)

```toml
# apps/desktop/Cargo.toml (or any crate that needs the timeline)
session-view    = { path = "../../../opencode/packages/desktop/crates/session-view" }
opencode-pickers = { path = "../../../opencode/packages/desktop/crates/opencode-pickers" }
opencode-ui     = { path = "../../../opencode/packages/desktop/crates/opencode-ui" }
opencode-kit    = { path = "../../../opencode/packages/desktop/crates/opencode-kit" }
```

A path dependency **outside** our workspace resolves its own `workspace = true` fields — version,
edition, `rune` rev, features — against *its* workspace root. That is why no manifest rewriting is
needed, and why the `rune` rev is forced for us too: `packages/desktop/Cargo.toml` (the nested workspace root inside `anomalyco/opencode`) pins it.

Two consequences worth stating plainly:

* The sibling `opencode` checkout is a **hard build input**, not a convenience. CI pins
  `OPENCODE_REF` with `sparse-checkout: packages/desktop` (nothing in `packages/desktop` manifests or
  build scripts reaches outside `packages/desktop`).
* We do **not** get `packages/desktop/Cargo.lock`. Any feature their lockfile unified implicitly is now
  ours to name. Today that is the `rustls/ring` shim (see below), still locked by upstream at `0.23.46`.
* Model/thinking pickers now live in `opencode-pickers` (not `session_view::pickers`), `ColorPicker`/`Hsv`
  need `rune-kit` feature `extra-widgets`, and Rune `591bc516` uses first-party window/GPU/layout/text
  crates so **no git `[patch.crates-io]` entries** are needed.

## The friction, measured

Measured by building the 11-crate closure (`session-view` + `opencode-ui` + `opencode-kit` +
`opencode-runtime` + `opencode-search` + `opencode-i18n` + `rune-parts` + `net-trust` +
`browser-policy` + `harness-log` + `ureq-web`) in a fresh workspace.

| # | Friction | Cost | Fix |
|---|---|---|---|
| 1 | `net-trust` calls `rustls::crypto::ring`, which only exists with `rustls/ring`. Their lock unifies it through the app crate; we get nothing. | 1 line | `rustls = { version = "0.23", default-features = false, features = ["std", "ring"] }` as a dependency of any crate in our graph |
| 2 | `opencode-ui` `include_str!`s `../../apps/desktop/assets/{theme,themes}.json` — a library reaching up into the app. | 0 with path deps | fatal only if vendoring without also copying `apps/desktop/assets/` |
| 3 | Vendoring (the alternative) needs 10 manifests rewritten: `workspace = true` → literals, `rune*` re-pinned, `[lints]` dropped | ~1 h, mechanical | avoided entirely by path deps |
| 4 | Orphaned `Cargo.toml` fields (`license = {"workspace": true}`) break a naive rewrite | part of #3 | — |

Cold build of the closure: **~2.5 min** (warm cargo git cache). Our app's build after that: **1m50s**.

## Driving it from pi

`Transcript::prepare_page(session, messages)` is public, as are `Parts::from_vec`,
`ProseText::settled`, `ReasoningText::settled`, `Part::tool`, `ToolPayload::new`. So a client builds
the model itself — no OpenCode server, no SSE, no event-schema imitation.

`crates/pi-adapter` in this repo does the mapping, with tests. Three rules it encodes, each learned
the hard way:

1. **Message ids must be unique and non-empty** (`prepare_page` refuses the page otherwise). pi
   messages carry no id on the wire, so use the **session entry id** — which is also what keeps a
   row's identity stable when a page is re-read.
2. **`Assistant::completed` must be set for a finished reply.** Left empty, the timeline draws a
   live "Working" tail on a reply that ended long ago.
3. **A tool call with no result is `Running`, not `Completed`.** `Part::tool`'s status drives the
   row's glyph, its shimmer, and whether the group counts as live.

And one that is not about the model at all: **the session id must match**. The spike rendered
nothing on its first run because the host reported `session_view::fixture::SESSION_ID` while the
transcript was built for `"pi-session"`. `TimelineHost::transcript(session)` and
`active_session_id()` have to agree with whatever `prepare_page` was given.

## Upgrade policy

* Bump the `anomalyco/opencode` checkout and the Rune rev **together**, following the rev in
  `packages/desktop/Cargo.toml` (not Rune `dev` HEAD — upstream occasionally reverts Rune pins, e.g. pre-EG2).
* Run `python3 scripts/check-pins.py` after every bump (CI runs it in strict `--opencode-rev` mode too).
* After a bump: `cargo test`, then `cargo run -p pi-client-desktop -- --snap --scene timeline`, and
  compare the image. The failure mode of a bad bump is visual or behavioral, not just a compile error
  (upstream moved wide-screen toasts to a fixed bottom pin; pi-client wraps `toast_layer` to keep clearing composer).
* Small, frequent bumps (weekly or on verified OpenCode commits) are cheaper than multi-thousand-commit jumps.
  Prefer a local adapter change over patching upstream crates.

## What not to reuse

* `opencode-ui`'s `session-view`-independent parts are fine to use as-is (palette, typography,
  widgets, dialog sizing). Its `Pal` is the design system we want anyway.
* Do **not** take `opencode-kit`'s transport, `servers`, or `client` modules: pi speaks a different
  protocol, and `opencode-kit`'s client is an OpenCode HTTP/SSE client. Only its `model` module is
  shared vocabulary.
* Skip `opencode-feature-*` crates entirely: they are app bindings (host traits, slots, overlays)
  for a shell we are not building.

## How it is wired now

```rust
// state.rs — the seam
impl session_view::TimelineHost for State {
    fn knobs(&self) -> &Knobs { &self.knobs }
    fn clock(&self) -> f64 { self.clock }
    fn active_session_id(&self) -> Option<&str> { Some(&self.session_id) }
    fn transcript(&self, s: &str) -> Option<&Transcript> { (s == self.session_id).then_some(&self.transcript) }
    fn transcript_version(&self, s: &str) -> Option<u64> { (s == self.session_id).then_some(self.rows_version) }
    // …and eight delegated accessors for the window's own timeline state:
    session_view::delegate_view_state!(view);
}

// view.rs — the region
session_view::read_only(state, p, &state.session_id, Some(&state.transcript))
```

`State::transcript` is `opencode_kit::model::Transcript`, mutated in place by the reducer:

| pi event | transcript mutation |
|---|---|
| `message_end` (user) | `messages.push(Message::User { id, text: ProseText::settled(..) })` + `touch_rows` |
| `message_start` (assistant) | `messages.push(Message::Assistant(..))`, `open_reply = Some(len-1)` |
| `text_delta` / `thinking_delta` | `parts.update(i, \|p\| text.push_str(delta))` + `touch_text` |
| `text_end` / `thinking_end` | `parts.set(i, Part::Text { ProseText::settled(content) })` |
| `toolcall_end` | `parts.set(i, Part::tool(id, name, status, .., ToolPayload::new(name, input, Null)))` |
| `tool_execution_end` | rewrite that part's payload, keeping `payload.input()` for the row's title |
| `message_end` (assistant) | rebuild `parts` from the message, stamp `completed` |

Two rules that make this cheap and correct:

* **`touch_text` vs `touch_rows`.** Only a structural change bumps
  `Transcript::structural_rev`, which is what the projection is keyed on. A streamed word bumps the
  view's version only, so the transcript is not re-projected per token.
* **`contentIndex` addresses parts, so `Parts` is padded** with empty `Part::Text` when pi skips a
  block. Without that, a tool call at index 1 followed by text at index 2 would land in the wrong
  slot.

## Build profile

Adding the timeline makes debug links expensive: with default DWARF the target directory reached
**36 GB** and a test link ran past 15 minutes. The workspace now sets `[profile.dev] debug = 0`
and `strip = "debuginfo"`, dependencies at `-O1`, `rune` at `-O2`. A cold rebuild is ~5½ minutes;
after that, test cycles are seconds.

## Composer attachments

Reference: `sesstion-view::composer::attachments` (`features/composer-input` for the upload state
machine, which a local client does not need).

| Reference | Here |
|---|---|
| `THUMB = (78, 52)` bitmap thumbnail | not drawn: decoding pixels needs a media pipeline, so every attachment is a **card** — which is exactly what the reference draws for a file it has not decoded |
| `card_frame`: `w(160)`, `padding(8)`, `gap(6)`, `radius(6)`, `fill(p.hover)`, `Pal::ring_in(p.border)` | identical |
| `CARD_TITLE` 11/14/530/0.05 over `CARD_SUBTITLE` 11/14/440/0.05 muted, both `truncate_fade` | identical |
| `remove_button`: 16×16, `radius(8)`, `absolute(w − 12, −4)`, `fill(p.icon_muted)`, `outline(1, 0, p.icon_contrast)` | identical, glyph `×` instead of the XMARK icon |
| strip: `px(8) pt(8) pb(4) gap(8)` | identical |
| `paste(s, &ClipboardContent)`: bitmap → PNG attachment, file paths → read | same, but only image paths: pi's protocol has no channel for a text-file reference |

What differs is the *transport*: OpenCode uploads or inlines a blob the server can address; pi takes
base64 in `prompt.images`, so `attach::images()` encodes at send time and the bytes are dropped from
the window as soon as the command is written.
