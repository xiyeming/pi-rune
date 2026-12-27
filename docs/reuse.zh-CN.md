# 复用 OpenCode (Rune) 的时间线（最初 M0.5 基于 `opencode-rune`，现迁至 `anomalyco/opencode` 的 `packages/desktop`）

[English](reuse.md) | **简体中文**

**结论：GO —— 并且已落地。** `session-view` 不改它一行代码，就在窗口里渲染出真实的 pi 会话。

spike 的证据：一个 40 行的二进制，把 pi 形状的消息组装成 `opencode_kit::model::Transcript`，就渲染出真正的 OpenCode 时间线——用户气泡、带行内代码 pill 的 Markdown、折叠的"Ran 1 command"工具组、实时尾部：

```
cargo run -q -p spike -- --snap /tmp/spike-timeline.png
rune: … instances 234, glyphs 215
```

## 怎么依赖（不 vendoring）

```toml
# apps/desktop/Cargo.toml（任何需要时间线的 crate）
session-view     = { path = "../../../opencode/packages/desktop/crates/session-view" }
opencode-pickers = { path = "../../../opencode/packages/desktop/crates/opencode-pickers" }
opencode-ui      = { path = "../../../opencode/packages/desktop/crates/opencode-ui" }
opencode-kit     = { path = "../../../opencode/packages/desktop/crates/opencode-kit" }
```

工作区**之外**的 path 依赖，它的 `workspace = true` 字段（version、edition、`rune` rev、features）会对着**它自己的**工作区根解析。所以不用改写 manifest，`rune` 的 rev 对我们也强制成上游 pin：`anomalyco/opencode` 内的 `packages/desktop/Cargo.toml`（嵌套工作区根）钉住了它。

两个必须说清的后果：

* 同级 `opencode` checkout 是**硬性构建输入**。CI 用 `OPENCODE_REF` 配合 `sparse-checkout: packages/desktop` 稀疏检出（已核实 `packages/desktop` 内 manifest 与 build.rs 无逃逸到目录外的引用）。
* 我们**拿不到** `packages/desktop/Cargo.lock`。它们 lockfile 隐式统一的 feature 要我们自己写出来。目前仍是 `rustls/ring` shim（上游 lock 仍为 `0.23.46`）。
* 模型/思考档选择器已拆到独立 crate `opencode-pickers`（不再是 `session_view::pickers`），`ColorPicker`/`Hsv` 需要 `rune-kit` 的 `extra-widgets` feature；Rune `591bc516` 起窗口/GPU/布局/文本均为第一方 crate，**不再需要 git `[patch.crates-io]`**。

## 摩擦点，实测

在一个全新的工作区里，编译 11 个 crate 的闭包（`session-view` + `opencode-ui` + `opencode-kit` + `opencode-runtime` + `opencode-search` + `opencode-i18n` + `rune-parts` + `net-trust` + `browser-policy` + `harness-log` + `ureq-web`）测出来：

| # | 摩擦点 | 成本 | 修法 |
|---|---|---|---|
| 1 | `net-trust` 调 `rustls::crypto::ring`，只有开了 `rustls/ring` 才存在。它们的 lock 是在 app crate 里统一的，我们继承不到。 | 1 行 | 在依赖图里任一 crate 加 `rustls = { version = "0.23", default-features = false, features = ["std", "ring"] }` |
| 2 | `opencode-ui` 用 `include_str!` 读 `../../apps/desktop/assets/{theme,themes}.json`——库往上伸手到 app。 | 用 path 依赖时为 0 | 只有 vendoring 又没一并拷 `apps/desktop/assets/` 才致命 |
| 3 | Vendoring（另一条路）需要重写 10 个 manifest：`workspace = true` → 字面量、`rune*` 重钉、`[lints]` 丢掉 | ~1 小时，机械 | 用 path 依赖完全避开 |
| 4 | 孤立的 `Cargo.toml` 字段（`license = {"workspace": true}`）会让朴素重写直接翻车 | 属 #3 | —— |

闭包冷编译：**~2.5 分钟**（已有 cargo git 缓存）。之后本应用构建：**1m50s**。

## 从 pi 驱动它

`Transcript::prepare_page(session, messages)` 是公开的，`Parts::from_vec`、`ProseText::settled`、`ReasoningText::settled`、`Part::tool`、`ToolPayload::new` 也是。所以客户端自己组装模型——不需要 OpenCode server、不需要 SSE、不模拟事件 schema。

本仓库的 `crates/pi-adapter` 负责映射，带测试。它编码了三条规则，每条都是踩过才知道的：

1. **消息 id 必须唯一且非空**（否则 `prepare_page` 拒绝整页）。pi 的消息线上不带 id，所以用**会话条目 id**——这也让同一行在重读一页时身份保持稳定。
2. **`Assistant::completed` 必须在完成的回复上设置**。留空的话，时间线会在这早已结束的回复上画出实时的 "Working" 尾巴。
3. **没有结果的工具调用是 `Running`，不是 `Completed`**。`Part::tool` 的状态决定行的图标、微光，以及这个组算不算 live。

还有一条与模型无关：**session id 必须对上**。spike 第一次什么都没渲染，因为宿主报的是 `session_view::fixture::SESSION_ID`，而 transcript 是按 `"pi-session"` 建的。`TimelineHost::transcript(session)` 与 `active_session_id()` 必须与传给 `prepare_page` 的一致。

## 升级策略

* 同时升 `opencode` checkout 与 Rune rev，Rune rev 以 `packages/desktop/Cargo.toml` 为准（不要直接拿 Rune `dev` HEAD——上游曾当天回退 pin，如 pre-EG2）。
* 每次升级后运行 `python3 scripts/check-pins.py`（CI 也会以 `--opencode-rev` 严格模式检查）。
* 升级后：`cargo test`，再 `cargo run -p pi-client-desktop -- --snap --scene timeline` 比对图片。升错的表现可能是视觉或行为上的，不只是编译错误（例如上游把宽屏 toast 改为固定贴底，pi-client 用 `toast_layer` 包装修正避让）。
* 小步高频升级（每周或跟随已验证的上游提交）远便宜于跨几千个提交跳版；改动优先在本仓库 adapter/包装层做，不改上游 crate。

## 不该复用的部分

* `opencode-ui` 里与 `session-view` 无关的部分可以直接用（调色板、排版、控件、对话框尺寸）。它的 `Pal` 本来就是我们想要的设计系统。
* **不要**拿 `opencode-kit` 的 transport、`servers`、`client` 模块：pi 说的是另一套协议，而 `opencode-kit` 的 client 是 OpenCode 的 HTTP/SSE 客户端。只有它的 `model` 模块是共享词汇。
* 跳过 `opencode-feature-*` crate：它们是我们并不打算构建的那种 shell 的应用绑定（host traits、slots、overlays）。

## 现在的接法

```rust
// state.rs — 接缝
impl session_view::TimelineHost for State {
    fn knobs(&self) -> &Knobs { &self.knobs }
    fn clock(&self) -> f64 { self.clock }
    fn active_session_id(&self) -> Option<&str> { Some(&self.session_id) }
    fn transcript(&self, s: &str) -> Option<&Transcript> { (s == self.session_id).then_some(&self.transcript) }
    fn transcript_version(&self, s: &str) -> Option<u64> { (s == self.session_id).then_some(self.rows_version) }
    // …以及八个委托给窗口自身时间线状态的访问器：
    session_view::delegate_view_state!(view);
}

// view.rs — 区域
session_view::read_only(state, p, &state.session_id, Some(&state.transcript))
```

`State::transcript` 是 `opencode_kit::model::Transcript`，由 reducer 就地修改：

| pi 事件 | transcript 修改 |
|---|---|
| `message_end`（user） | `messages.push(Message::User { id, text: ProseText::settled(..) })` + `touch_rows` |
| `message_start`（assistant） | `messages.push(Message::Assistant(..))`，`open_reply = Some(len-1)` |
| `text_delta` / `thinking_delta` | `parts.update(i, \|p\| text.push_str(delta))` + `touch_text` |
| `text_end` / `thinking_end` | `parts.set(i, Part::Text { ProseText::settled(content) })` |
| `toolcall_end` | `parts.set(i, Part::tool(id, name, status, .., ToolPayload::new(name, input, Null)))` |
| `tool_execution_end` | 重写该 part 的 payload，保留 `payload.input()` 作为行的标题 |
| `message_end`（assistant） | 从消息重建 `parts`，盖上 `completed` |

让这套既便宜又正确的两条规则：

* **`touch_text` 与 `touch_rows`。** 只有结构变化才 bump `Transcript::structural_rev`——投影是按它做键的。流出的一个字只 bump 视图版本，所以 transcript 不会每个 token 都重新投影。
* **`contentIndex` 是按 part 下标寻址的，所以 `Parts` 要补齐**（pi 跳过的块用空 `Part::Text` 占位）。否则"index 1 是工具调用、index 2 是文本"就会落到错槽。

## 构建 profile

接入时间线让 debug 链接代价高昂：默认 DWARF 下 `target/` 到过 **36 GB**，一次链接跑过 15 分钟。现在工作区设了 `[profile.dev] debug = 0`、`strip = "debuginfo"`，依赖 `-O1`、`rune` `-O2`。冷编译 ~5 分半；之后测试周期是秒级。

## 输入框附件

参考：`session-view::composer::attachments`（`features/composer-input` 是上传状态机，本地客户端不需要）。

| 参考 | 这里 |
|---|---|
| `THUMB = (78, 52)` 位图缩略图 | 不画：解码像素需要媒体管线，所以每个附件都是**卡片**——这正是参考对"还没解码的文件"画的样子 |
| `card_frame`：`w(160)`、`padding(8)`、`gap(6)`、`radius(6)`、`fill(p.hover)`、`Pal::ring_in(p.border)` | 完全一致 |
| `CARD_TITLE` 11/14/530/0.05 压在 `CARD_SUBTITLE` 11/14/440/0.05 muted 上，均 `truncate_fade` | 完全一致 |
| `remove_button`：16×16、`radius(8)`、`absolute(w − 12, −4)`、`fill(p.icon_muted)`、`outline(1, 0, p.icon_contrast)` | 完全一致，字形用 `×` 代替 XMARK 图标 |
| 条带：`px(8) pt(8) pb(4) gap(8)` | 完全一致 |
| `paste(s, &ClipboardContent)`：位图 → PNG 附件，文件路径 → 读入 | 相同，但只限图片路径：pi 的协议没有文本文件引用的通道 |

不同的是**传输**：OpenCode 上传或内联一个服务端能寻址的 blob；pi 在 `prompt.images` 里收 base64，所以 `attach::images()` 在发送时编码，命令写出后字节立刻从窗口释放。
