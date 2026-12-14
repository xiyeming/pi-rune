# 对话框：用的是 OpenCode 自己的，不是仿制品

[English](dialog.md) | **简体中文**

pi 的扩展对话框（`ctx.ui` → `extension_ui_request`）由 **OpenCode 自己的对话框代码**绘制，从同级的 `opencode-rune` checkout 以 path 依赖引入：

| 什么 | 来自哪里 |
|---|---|
| 尺寸、钳制、保留的顶边 | `opencode_ui::dialog::DialogSize`（Normal 480×368 · Tall 480×600 · Large 680×600 · XLarge 880×680 · Fullscreen） |
| 遮罩 + 居中 + Escape 带 | `opencode_ui::widgets::sized_modal` → `modal` |
| 卡片表面、圆角、高度、类别 | `opencode_ui::widgets::{dialog_card, DialogKind, Fit, sized}` |
| 窗口点数 | `cx.layout_size("root")`（我们的 shell 没有缩放变换） |
| 标题/正文样式 | `opencode_ui::dialog::TITLE`（15/20/530/−0.13）、`opencode_ui::widgets::{BODY, LABEL}`、`opencode_ui::style::UI` |
| 按钮 | `opencode_ui::widgets::button` + `rune_kit::ButtonVariant` + `opencode_ui::palette::kit` |
| 选项行 | `opencode_ui::dialog::{compact_results_col, compact_option_row}` |
| 调色板 | `opencode_ui::palette::{pal, Pal}` —— 与应用同一份 `themes.json` |
| 文本框 | `opencode_ui::style::field`，放在 `text-input-v2` 盒里 |

结构照抄 `features/session-menu/src/view.rs::confirm`（Desktop 的 `<Dialog fit>`）：

```text
卡片  radius 12 · layer-01 · --v2-elevation-overlay · clip_soft(0) · modal(点外面、Escape)
├─ 头部  col  padding 16  gap 4
│         标题   TITLE 15/20/530/−0.13   p.text
│         说明   BODY  13/20/440         p.muted，换行
└─ 底部  row  padding 16  gap 8
          spacer · Cancel（Ghost，autofocus）· 主按钮（Contrast）
```

按请求类型：

| pi 请求 | 卡片 | Fit | 主体 | 底部 |
|---|---|---|---|---|
| `confirm` | `Form` · Normal | `Content`（居中，与 `delete` 一样） | 标题 + 消息，都在头部 | Cancel · Allow |
| `select` | `List` · Large | `Fixed` | 可滚动的 `compact_option_row`，32 高、8/6 内边距、6pt 圆角、悬停底色 | Cancel |
| `input` | `Form` · Normal | `Content` | 头部标题 + 32pt 输入框 | Cancel · Continue |
| `editor` | `Form` · Tall | `Content` | 头部标题 + 多行输入框（120–180pt） | Cancel · Continue |

关闭由框架负责：`modal_tx(true, …)` 让 Tab 留在卡内，Escape 与点外面都取消。Cancel 带 `autofocus()`，和 Desktop 一样。

## 答复

每条路径都必须写回一个回复——这部分比像素更重要，因为 pi 会**阻塞扩展**等这个 `id`：

```rust
pub fn take_answer(state, answer) -> Option<(String, Reply)>   // 关卡片，纯函数
pub fn answer(state, answer, tx)                               // 发回复，然后 tx.instant()
```

`Reply::{Value, Confirmed, Cancelled}` 是自有类型，便于测试断言。`select` 的下标若已不匹配选项，回 `cancelled` 而不是什么都不发；空的 `input` 仍发 `""`，因为只有用户能表达"清空"。

## 验证

```sh
cargo run -p pi-client-desktop -- --snap /tmp/confirm.png --scene dialog-confirm
cargo run -p pi-client-desktop -- --snap /tmp/select.png  --scene dialog-select
cargo run -p pi-client-desktop -- --snap /tmp/input.png   --scene dialog-input
cargo test -p pi-client-desktop                            # 8 无头窗口 + 21 单元
```

无头测试断言的是截图断言不了的事：恰好一个 `role="dialog"` 且以请求标题为标签；每个选项一个 `role="option"` 并带其标签；输入框文字存在；以及回答一定产生线上回复。

## 故意尚未做到的地方

* `select` 里**没有搜索框**：pi 的选项不带查询，自己造一个过滤器就是另一个组件了。OpenCode 的列表对话框有，是因为它的列表很长。
* **没有 i18n**：标签是英文字面量。`opencode_i18n` 已在依赖图里（`opencode-ui` 的关闭按钮在用），接 `t!` 是后面机械性的活。
* **composer dock 的形态**（pi 的权限/提问形态，画在输入框位置而不是做成卡片）还没做；今天对话框总是占整个窗口。
* **对话框关闭后焦点不归还**输入框。Rune 有 `Tx::return_focus`，但要拿到输入框的 key，随 M1 shell 一起落地。
* **对话框后面的外壳**已用 `Pal` 配色和 OpenCode 的 `UI`/`BODY`/`LABEL` 样式，但还不是完整的 v2 chrome（没有 `frost` 表面、没有面板 chrome）。M1 之前它会比它托着的卡片朴素——卡片本身已经精确。
