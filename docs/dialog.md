# The dialog: OpenCode's, not a lookalike

**English** | [简体中文](dialog.zh-CN.md)

pi's extension dialogs (`ctx.ui` → `extension_ui_request`) are drawn with **OpenCode's own dialog
code**, imported by path from the sibling `opencode-rune` checkout:

| What | Where it comes from |
|---|---|
| Sizes, clamping, kept top edge | `opencode_ui::dialog::DialogSize` (Normal 480×368 · Tall 480×600 · Large 680×600 · XLarge 880×680 · Fullscreen) |
| Scrim + centring + escape band | `opencode_ui::widgets::sized_modal` → `modal` |
| Card surface, radius, elevation, kind | `opencode_ui::widgets::{dialog_card, DialogKind, Fit, sized}` |
| Window in points | `cx.layout_size("root")` (our shell has no zoom transform) |
| Title / body type | `opencode_ui::dialog::TITLE` (15/20/530/−0.13), `opencode_ui::widgets::{BODY, LABEL}`, `opencode_ui::style::UI` |
| Buttons | `opencode_ui::widgets::button` + `rune_kit::ButtonVariant` + `opencode_ui::palette::kit` |
| Option rows | `opencode_ui::dialog::{compact_results_col, compact_option_row}` |
| Palette | `opencode_ui::palette::{pal, Pal}` — the same `themes.json` the app ships |
| Text field | `opencode_ui::style::field` in a `text-input-v2` box |

Structure copied from `features/session-menu/src/view.rs::confirm` (Desktop's `<Dialog fit>`):

```text
card   radius 12 · layer-01 · --v2-elevation-overlay · clip_soft(0) · modal(click-outside, Escape)
├─ header  col  padding 16  gap 4
│           title        TITLE 15/20/530/−0.13        p.text
│           description  BODY  13/20/440              p.muted, wrapped
└─ footer  row  padding 16  gap 8
            spacer · Cancel (Ghost, autofocus) · primary (Contrast)
```

Per request kind:

| pi request | Card | Fit | Body | Footer |
|---|---|---|---|---|
| `confirm` | `Form` · Normal | `Content` (centred, as `delete` is) | title + message, both in the header | Cancel · Allow |
| `select` | `List` · Large | `Fixed` | scrollable `compact_option_row`s, 32 tall, 8/6 insets, 6 pt corners, hover fill | Cancel |
| `input` | `Form` · Normal | `Content` | header title + 32 pt field | Cancel · Continue |
| `editor` | `Form` · Tall | `Content` | header title + multi-line field (120–180 pt) | Cancel · Continue |

Dismissal is the framework's: `modal_tx(true, …)` makes Tab stay inside, Escape and a press outside
both cancel. Cancel carries `autofocus()`, as Desktop's does.

## Answers

Every path writes a reply — this is the part that matters more than the pixels, because pi **blocks
the extension** on that `id`:

```rust
pub fn take_answer(state, answer) -> Option<(String, Reply)>   // closes the card, pure
pub fn answer(state, answer, tx)                               // sends it, then tx.instant()
```

`Reply::{Value, Confirmed, Cancelled}` is owned so it can be asserted in tests. A `select` whose
index no longer matches its options answers `cancelled` rather than nothing; an empty `input` still
sends `""` because only the user can mean "clear it".

## Verify

```sh
cargo run -p pi-client-desktop -- --snap /tmp/confirm.png --scene dialog-confirm
cargo run -p pi-client-desktop -- --snap /tmp/select.png  --scene dialog-select
cargo run -p pi-client-desktop -- --snap /tmp/input.png   --scene dialog-input
cargo test -p pi-client-desktop                            # 8 headless window + 21 unit
```

The headless tests assert the things a screenshot cannot: exactly one element with
`role="dialog"` labelled by the request's title, one `role="option"` per option carrying its label,
the field's text present, and that answering always yields a wire reply.

## Not yet faithful (deliberate)

* **No search field** in `select`: pi's options carry no query, and inventing a filter would be a
  different component. OpenCode's list dialogs show one because their lists are long.
* **No i18n**: labels are English literals. `opencode_i18n` is already in the graph (the close
  button in `opencode-ui` uses it), so wiring `t!` is a later, mechanical change.
* **The composer dock's faces** (pi's permission/question analogues, drawn in the composer's place
  rather than as a card) are not built yet; today a dialog always takes the window.
* **Focus is not returned** to the composer after a dialog closes. Rune offers `Tx::return_focus`;
  hooking it needs the composer's key, which lands with the M1 shell.
* **The shell behind the dialog** now uses `Pal` colours and OpenCode's `UI`/`BODY`/`LABEL` styles,
  but it is not yet the full v2 chrome (no `frost` surfaces, no panel chrome). Until M1 it will look
  plainer than the card it hosts — the card itself is already exact.
