# PsychoScript 进程内脚本插件指南

pi-client 支持把 OpenCode 风格的脚本插件直接跑在客户端进程内的 `rune-psychoscript` VM 中，绘制原生 Rune `El`（不是 WebView，也不是外部 JSONL 进程）。与 `~/.config/pi-rune/plugins/<id>/` 下的子进程插件（`plugin.json`）并存互不影响。

## 目录与 `plugin.toml`

目录放在 `~/.config/pi-rune/plugins/<folder>/`（与子进程插件同一根目录，以存在 `plugin.toml` 而非 `plugin.json` 区分）：

```toml
id = "my-code-card"          # 小写、数字、连字符；不能以下划线/大写
name = "My Code Card"
version = "1.0.0"
contract = "1.0"             # 宿主的 ContractVersion::HOST 必须 runs(它)；"2.0" 会显示不兼容而不加载
entry = "init.js"            # 默认 init.js
capabilities = []            # "server-write" 才允许脚本调用 sendPrompt（默认拒绝）
```

## 两种入口形态

1. **普通渲染模块**：`module.exports = { render(view) { ... } }`（第一个参数是 `View`，渲染右栏插件标签页内容）。
2. **OpenCode `plugin.defineWindow`**（推荐，兼容上游生态写法）：

```js
const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

module.exports = plugin.defineWindow((ctx) => {
  // ctx.AddPanel / ctx.AddCommand / ctx.AddCodeBlock / ctx.GetService ...
});
```

`@opencode/plugin` 与 `@opencode/ui` 在 VM 内直接提供；`@opencode/ui` 在 `setup` 时别名到 `@rune/ui`，并内置 OpenCode 语义颜色 token（`surface-2`、`text-strong`、`text-weak` 等）解析。

## 贡献点

### `ctx.AddPanel({ id, title, order?, render(view, props) })`
在会话右侧栏新增一个标签页。`props` 含 `pluginId` 和当前 `sessionId`。右侧栏工具栏未桥接官方 `AddPanel` 的自定义容器容器属性时，`render` 返回的 Rune 组件树直接铺满标签页。

### `ctx.AddCommand({ id, title, slash?, run })`
加入命令面板（默认 `Ctrl/Cmd+K`）。命令 key 为 `<plugin.id>.<localId>`；`slash: { name: "..." }` 预留斜杠别名；`run()` 内可调用桥接服务或更新脚本状态。

### `ctx.AddCodeBlock({ id, languages, render(view, props) })`
替换回复 Markdown 中指定语言代码围栏的原生代码卡片（例如上游自带 `rune-ui` 插件正是用它把 ```` ```ui ```` 画成控件）。

- 仅匹配 `languages` 中声明的语言（大小写不敏感），其他语言保持原生代码卡与语法高亮。
- `props` 字段：`code`（围栏内源码）、`language`（语言标记）、`streaming`（是否仍在流式输出）、`sessionId`（会话 ID，有值时提供）。
- 返回 Rune UI 树替换原生卡片；**返回 `null` 或 `undefined` 则保留原生代码卡片**；渲染抛错也会安全回退到原生代码卡。
- 卡片内的按钮、开关等控件可正常交互：脚本状态改变后 `TimelineHost` 的 `code_blocks_version` 会驱动时间线重绘。

### `ctx.GetService(name)`
已桥接：
- `"Toast"`：`Info(title, body)`、`Success(...)`、`Error(...)`、`Show(...)` 映射为 pi-client 通知。
- `"Theme"`：`IsDark()`、`Resolve(colorToken)`。
- `"Commands"`：`Run(commandKey)` 执行已注册的脚本命令。

其他服务和未实现的 `ctx.Add*` 调用会落到宽松 JS `Proxy`（调用是 no-op、不崩启动），并在「设置 → 扩展 → Script plugins」卡片中以「未桥接」标签如实列出。

## 原生 `ui.*` 扩展组件

除了 `@rune/ui` 自带的布局与文本组件（`col`/`row`/`box`/`text`/`genUi` 等），pi-client 还额外注册了四个直接调用 JS 回调的原生控件：

| 组件 | 主要 props | 回调 |
| --- | --- | --- |
| `ui.button` | `text`（或子文本）、`icon`（`plus`/`check`/`copy`/`close` 等）、`variant`（`contrast`/`primary`/`ghost`/`outline`/`danger`/`neutral`）、`size`（`small`/`normal`/`large`）、`disabled`、`loading` | `onPress(e)` |
| `ui.iconButton` | `icon`、`size`（`small` 24pt / `normal` 28pt）、`disabled`、`pressed`/`active`、`color`、`title`（提示） | `onPress(e)` |
| `ui.switch` | `checked`（必填布尔）、`disabled`、`label`（无障碍名称；也可外部另放文本） | `onChange(e)`，新状态在 `e.checked` |
| `ui.badge` | `text`、`tone`（`accent`/`success`/`warning`/`danger`/`neutral`/`info`） | 可选 `onPress(e)` |

## 完整示例：自定义 `pill` 代码围栏 + 右栏面板

```js
const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

module.exports = plugin.defineWindow((ctx) => {
  const Toast = ctx.GetService("Toast");
  const cards = new Map();

  ctx.AddCodeBlock({
    id: "pill-card",
    languages: ["pill"],
    render(view, props) {
      const body = (props.code || "").trim();
      if (!body || body === "plain") return null; // 特殊内容回退原生代码卡
      let st = cards.get(body) || { on: true, n: 0 };
      cards.set(body, st);
      return ui.col({ pad: 10, gap: 8, radius: 8, fill: "surface-2", w: "full" }, [
        ui.row({ gap: 8, align: "center" }, [
          ui.badge({ text: "PLUGIN" }),
          ui.text(body, { size: 13, weight: 600, color: "text-strong" }),
        ]),
        ui.row({ gap: 10, align: "center" }, [
          ui.switch({ checked: st.on, label: "Enable option", onChange(e) { st.on = e.checked; } }),
          ui.button({ text: "+1 (" + st.n + ")", variant: "contrast", size: "small", onPress() { st.n += 1; } }),
          ui.iconButton({ icon: "copy", size: "small", onPress() { Toast.Info("Pill", body); } }),
        ]),
      ]);
    },
  });
});
```

## 热重载、`.psbc` 预编译与截图预览

- 在「设置 → 扩展 → 脚本插件（PsychoScript）」每行右侧点 **卸载**（确认后删除 `plugins/<folder>` 目录、卸载 VM 实例并关闭其右侧栏标签页）。脚本插件目录不会再出现在上方旧版「插件」列表里。
- 修改插件目录下的 `.js` 会自动热重载；重载时会在新 VM `start` 阶段清空上一代 `JsFn` 句柄（包括 `AddCodeBlock` 渲染器），再收集新贡献。
- `.psbc`：CLI 执行 `pi-client --precompile-script-plugins [目录]` 或在设置卡点击 `.psbc` 按钮生成 `<plugin>/.psbc/`（附 FNV 源指纹；源码变更后自动回退源码）。
- 预览内置示例（含 `pill` 自定义代码围栏和原生 Rust 围栏对比）：
  ```bash
  XDG_CONFIG_HOME=$(mktemp -d) ./target/debug/pi-client --scene script-fence --snap /tmp/script-fence.png
  ```
- 要在真实对话里触发示例代码卡，让 Pi 在回复里输出一个 ```` ```pill ```` 代码围栏即可（内容里包含 `native` 时会回退成原生代码卡）。
