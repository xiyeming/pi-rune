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

除了 `@rune/ui` 自带的布局与文本组件（`col`/`row`/`box`/`text`/`genUi` 等），pi-client 还额外注册了以下直接调用 JS 回调的原生控件：

| 组件 | 主要 props | 回调 |
| --- | --- | --- |
| `ui.button` | `text`（或子文本）、`icon`（`plus`/`check`/`copy`/`close` 等）、`variant`（`contrast`/`primary`/`ghost`/`outline`/`danger`/`neutral`）、`size`（`small`/`normal`/`large`）、`disabled`、`loading` | `onPress(e)` |
| `ui.iconButton` | `icon`、`size`（`small` 24pt / `normal` 28pt）、`disabled`、`pressed`/`active`、`color`、`title`（提示） | `onPress(e)` |
| `ui.switch` | `checked`（必填布尔）、`disabled`、`label`（无障碍名称；也可外部另放文本） | `onChange(e)`，新状态在 `e.checked` |
| `ui.badge` | `text`、`tone`（`accent`/`success`/`warning`/`danger`/`neutral`/`info`） | 可选 `onPress(e)` |
| `ui.table` | `columns`（`"key"` 字符串或 `{key,label,width}`）、`rows`（对象或数组行，最多 200 行；缺省列名取首行非 `_` 前缀且非 `reply` 的字段）、`striped`（默认 `true`）、`compact`、`replyField`（默认 `"reply"`） | `onRowPress(e)`（事件含 `e.index` 与 `e.row`） |
| `ui.progress` | `value`、`max`（默认 100）、`label`、`tone`（`success`/`warning`/`danger`/`muted` 等）、`color`、`showValue`（默认 `true`） | — |
| `ui.checkbox` | `checked`、`disabled`、`label` | `onChange(e)`，新值在 `e.checked` |
| `ui.textInput` | `id`/`name`（或 `label`）作为输入缓冲 key、`value`、`placeholder`、`label`、`disabled`、`sendOnSubmit` | `onChange(e)` / `onSubmit(e)`（含 `e.value` 与 `e.text`）；`sendOnSubmit: true` 时回车还会把非空输入直接发到当前会话 |
| `ui.tabs` | `tabs`（字符串或 `{label, value}`）、`active`（`value`、`label` 或下标） | `onChange(e)`（也接受 `onPress`，含 `e.index`、`e.value`、`e.label`） |

**仅在用户真实点击时回传会话**：给 `ui.button` 设置 `reply` / `sendToSession` / `sendMessage`（非空字符串，或 `true` 表示发送按钮文字），或给 `ui.table` 行的 `replyField` 字段设置非空字符串，就会在用户真实点击时通过 `El::chain_on_press`（与 `onPress`/`onRowPress` 并存）把该文本发送到当前会话。插件 JS 代码无法在后台自行触发发送。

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
- `.psbc`：CLI 执行 `pi-client --precompile-script-plugins [目录]`（可放在任意命令行参数位置，可选目录参数不能以 `-` 开头；`pi-client --help` 可查看全部 CLI 参数）或在设置卡点击 `.psbc` 按钮生成 `<plugin>/.psbc/`（附 FNV 源指纹；源码变更后自动回退源码）。
- 预览内置示例（含 `pill` 自定义代码围栏和原生 Rust 围栏对比）：
  ```bash
  XDG_CONFIG_HOME=$(mktemp -d) ./target/debug/pi-client --scene script-fence --snap /tmp/script-fence.png
  ```
- 要在真实对话里触发示例代码卡，让 Pi 在回复里输出一个 ```` ```pill ```` 代码围栏即可（内容里包含 `native` 时会回退成原生代码卡）。


## 工具渲染钩子与自定义条目钩子（`ctx.AddToolRender` / `ctx.AddCustomEntry`）

PsychoScript 插件可以直接在时间线内为工具调用和 pi 自定义扩展条目绘制原生 `ui.*` 卡片——通过 `TimelineHost` 已有的 `code_block` 接缝桥接（**未修改/fork `session-view`**）：

- **`ctx.AddToolRender({ id?, tools: ["bash"] | "bash", render(view, props) })`**：对每个名称匹配的 `Tool` 部件，宿主在其后插入一个极小的单行 JSON 负载代码围栏（语言 `pi-rune-tool`），由 `ensure_tool_hook_parts` 幂等维护并随工具输入/输出/状态变化同步更新。传给 `render` 的 `props`：
  - `toolName`（字符串）、`toolId`（字符串）、`status`（字符串，如 `"Completed"`）、`input`（尺寸在限额内且能解析为 JSON 时传解析后的对象/数组/值，否则传 JSON 字符串）、`output`（字符串，上限 8000 字符）。
  - 返回原生 `El`（`ui.*` 树）则在原工具行下方显示插件卡片；返回 `null`（或抛异常——异常写入插件日志 tooltip）则回退只显示原生行。
- **`ctx.AddCustomEntry({ id?, customTypes: ["my-type"] | customType: "my-type", render(view, props) })`**：pi 会话中的自定义扩展消息（`role == "custom"`）在 `display: true` 且 `customType` 匹配时经 `pi-rune-custom-entry` 围栏渲染你的卡片，`props` 为 `{ customType, content, details }`。**没有匹配钩子的非内部 `display: true` 自定义消息现在也会渲染成带 `customType` 标题的原生 Markdown 卡片**（旧行为是直接丢弃）；`pi-rune-todos` 和 `display: false` 仍然保持隐藏。
- 两类渲染器句柄都在热重载 `start` 时清空上一代并重建，且计入 `code_blocks_version`，保证时间线行 memo 正确刷新。

## 事件钩子（`ctx.OnEvent`，别名 `ctx.AddEventHook`）

- 声明：`ctx.OnEvent({ events: ["tool_call", "tool_result", "message"], handler(e) })`（也兼容 `"tool_execution_start"`/`"tool_execution_end"`/`"message_end"` 别名，以及 `run` 字段代替 `handler`）。
- 语义映射：`tool_call` = 工具执行前（`tool_execution_start`），`tool_result` = 工具执行后（`tool_execution_end`），`message` = 消息结束（`message_end`）。回调参数 `e` 为原生 pi 事件全部字段加 `e.eventName`。
- **运行时权限（默认关闭）**：仅在代码里声明钩子不会生效。到 **设置 → 扩展 → Script plugins** 找到带钩子的插件行，点 **`Hooks: OFF`** 切换为 **`Hooks: ON`** 才会派发。授权插件 ID 列表持久化在 `<config>/script-plugin-hooks.json`，**立即生效无需重载 VM**。
- **仅观察、不可同步拦截**：handler 通过 `script.spawn_fn(..., tx: None)` 在 VM 的 200ms 看门狗 / 64 MiB 堆限制内异步执行，**不能同步否决或篡改工具调用**；JS 异常被捕获，不会破坏 reducer 或时间线。
- **审计日志**：每次被允许的派发都记录一行（事件名、`ok`/`ERR`、耗时 ms、插件 ID）到每插件上限 100 条的审计缓冲。设置行显示钩子数与审计条数，悬停该行可查看最近 15 条；JS 错误同时写入插件日志 tooltip。

## minisign 签名校验、发布者信任与安装/更新审查

- **签名对象（规范化字节）**：`canonical_package_bytes(dir)` 将普通文件按 `/` 分隔相对路径排序，逐个编码为 `u32_le 路径字节长 || 路径字节 || u64_le 文件字节长 || 文件内容`。哈希时排除目录 `.psbc`、`.git`、`data`、`plugin-data` 与文件 `plugin.minisig`、`plugin.minisig.pub`、`signature.json`、`state.json`、`*.psbc`（缓存和运行时状态不会破坏签名）；拒绝符号链接；上限 256 个文件、单文件 8 MiB、总计 16 MiB。
- **签名格式**：分离式 minisign **预哈希**签名（`ED`，Ed25519 over Blake2b-512，对应 `minisign -H -Sm …`；旧式 `"Ed"` 拒绝）存为 `<插件目录>/plugin.minisig`。由于标准 `.minisig` 只含 8 字节 `key_id` 不含完整公钥，公钥按以下顺序解析：
  1. `.minisig` 第 1 行 untrusted comment 中的 `key=<base64公钥>` 标记（或第 4 行后的 `public key: <base64>` 行），并核对 `key_id`；
  2. 同目录下的 `plugin.minisig.pub`；
  3. 依次尝试本地信任库（TrustStore）里已信任的公钥——因此**已信任发布者用标准 `minisign` CLI 签出的包无需附带 `.pub` 即可直接通过校验**。
- **信任语义**：签名校验通过只代表「对这个公钥密码学有效」。只有该规范公钥已存在于 `<config>/trusted-publishers.json`（原子写入，`0600` 权限）才显示为 **`Signature: trusted`**。每行标签明确区分：`unsigned`（灰）/`INVALID`（红）/`valid (untrusted key)`（黄，附显示指纹）/`trusted`（绿，附指纹）。仅对密码学验证通过的包提供 **信任签名密钥** 按钮，悬停显示密钥指纹供你线下核对后再信任。
- **安装/更新审查流程**：**设置 → 扩展 → Script plugins → 安装 / 更新…** 选择含 `plugin.toml` 的源目录：
  1. 自动计算 `review_update` 并显示审查卡片：版本变化、新增/修改/删除文件计数、`plugin.json` permissions 与 `plugin.toml` capabilities 增减、更新前后签名状态，以及 `requires_reapproval` 提醒；全新安装同样展示完整审查卡片。
  2. 点 **确认安装 / 更新** 时会重新计算规范化内容的 FNV 指纹；若审查期间源文件发生任何变动，自动刷新审查卡片并要求**第二次确认**（TOCTOU 防护）。
  3. 文件先复制到同级 staging 目录（拒绝符号链接、跳过 `.git`/`.psbc`、上限 512 文件 / 64 MiB），再经原子 rename 交换替换（旧目录先改名 `.bak` 备份，失败自动回滚），最后重新扫描并加载 VM。

---

## M4-A：宿主数据 API、模型工具注册与工具安全拦截（进程内插件增强）

在 `plugin.toml` 中通过顶层自定义键声明宿主能力（与用户授权双重门控，**全部默认关闭**）：

```toml
id = "weather-tools"
name = "Weather Tools"
version = "0.2.0"
contract = "1.0"
entry = "init.js"
host_capabilities = ["kv", "fs-read", "fs-write", "net", "state-read", "dialog", "agent-tools", "tool-guard"]
fs_scope = ["<project>"]           # fs-read 允许读取的路径前缀（支持 <project> 占位；未声明 scope 时一律拒绝）
fs_write_scope = ["<project>/data"] # fs-write 允许写入的路径前缀（与读分开授权）
net_hosts = ["api.example.com", "*.example.org"] # net.fetch 域名白名单（禁止 "*" 全网通配）
```

- **授权方式（双重门控）**：插件在 `host_capabilities` 声明能力后，还需用户在 **Settings › Extensions › Script plugins › 宿主权限** 点击对应能力按钮切换为 `ON`（持久化于 `<config>/script-plugin-capabilities.json`，原子写、`0600` 权限）才真正生效；收回授权立即生效，**无需重载插件 VM**。插件更新若新增能力，同样在 Settings 明示为未授权待开启状态。
- **两种调用入口（同一套 API，自动标记来源并支持热重载无重复清理）**：
  - `defineWindow((ctx) => { ... })` 插件：直接使用 `ctx.AddTool`、`ctx.OnToolCall`、`ctx.storage`、`ctx.fs`、`ctx.net`、`ctx.host`、`ctx.ui`；
  - 普通 CommonJS 插件（`module.exports = { render(view) {...} }`）：在顶层或函数内 `const m4 = require("@pi-rune/m4")`，用 `m4.AddTool` / `m4.storage` 等调用同一套接口。
- **数据面 Promise API（`async_fn` + `Completer` 后台结算，UI 全程不阻塞）**：
  - `await m4.storage.get(key)` / `set(key, value)` / `delete(key)`（`kv` 权限）：私有 KV 存于 `<config>/plugins-data/<id>/kv.json`（单键 ≤256 KiB、总文件 ≤4 MiB，串行 worker 防并发覆盖，0600 原子写）。
  - `await m4.fs.read(path)` → `{ content, truncated }`；`list(path)` → `[{name, kind, size}]`；`exists(path)` → boolean（需 `fs-read` + `fs_scope`）；`await m4.fs.write(path, text)`（需 `fs-write` + `fs_write_scope`，临时文件原子 rename）。路径 canonical 后必须在声明的 scope 内，拒绝 `..` 与指向 scope 外的符号链接，单文件上限 512 KiB。
  - `await m4.net.fetch({ url, method, headers, body, timeoutMs })` → `{ status, contentType, body, truncated }`（需 `net` + `net_hosts` 白名单；禁止 `*` 通配、禁止 `169.254.169.254` 等链路本地元数据地址、禁带 `user:pass@`、禁伪造 `Host`/`Content-Length`/`Authorization` 头；`max_redirects(0)` 禁止自动跟随重定向绕过白名单；HTTP 4xx/5xx 作为正常 `{status}` 返回不 reject；响应体上限 2 MiB 截断并标 `truncated`）。
  - `m4.host.getState()` → 同步返回白名单快照 `{ projectPath, sessionId, sessionTitle, model, thinkingLevel, streaming, originLabel }`（不含任何令牌/密钥字段，需 `state-read`）。
  - `await m4.ui.confirm({ title, message })` / `select({ title, options })` / `input({ title, placeholder })`（需 `dialog` 权限）：弹出原生模态卡片返回结果 Promise（取消返回 `false`/`null`）。
- **模型工具注册 `AddTool({ name, label, description, parameters, timeoutMs?, execute })`（需 `agent-tools` 权限并已开启）**：
  - 仅在已授权 `agent-tools` 时工具清单才会发布给本机 `pi` 子进程；模型实际看到的工具名**强制加插件命名空间前缀** `<插件命名空间>__<name>`（如 `weather_tools__weather_query`），杜绝覆盖 `bash`/`edit`/`read` 等内置工具。描述前自动附 `[plugin <id>]` 标识。
  - `execute(args, meta)` 支持同步返回值或 `async`/Promise（返回字符串、`{content:[...], details}` 或普通 JSON 对象）。通过内置 `pi-rune-bridge.js` 扩展和桌面私有 loopback HTTP 桥（仅 `127.0.0.1` 随机端口 + 每次启动随机 Bearer Token，只通过子进程环境变量传递）桥接执行。pi 扩展在 `session_start`/`before_agent_start` 同步工具清单，插件禁用或热重载移除工具时自动调用 `pi.unregisterTool`。
  - 仅对**本机 Local `pi` 子进程**生效（不注入远端 SSH / 远端 Server 会话）。工具超时默认 30 秒（范围 5~120 秒），VM 内单次同步 CPU 片受插件 VM 限额保护，超时/异常返回文本错误给模型而不崩溃 pi。
- **工具安全拦截 `OnToolCall({ tools?, failClosed?, handler })`（需 `tool-guard` 权限 + 独立 `Guard: ON` 开关双重开启）**：
  - 与旧的只读 `OnEvent`（Hooks 开关）相互独立；未开启 Guard 时 pi 扩展 `tool_call` 零网络开销直接放行。
  - `handler(call)` **必须是同步函数**，`call = { toolName, toolCallId, input }`；返回 `{ block: true, reason: "原因", terminate: true? }` 否决执行（`terminate: true` 同时终止当前 agent turn），返回 `undefined`/`null` 放行。
  - pi 当前只消费 `block`/`reason`/`terminate`，**不支持改写工具入参**，因此本接口不提供 `input` 参数改写。
  - `failClosed`（默认 `false`）：当桥接超时（约 600ms）、队列满或 handler 异常时，`true` 拦截该工具调用，`false` 写审计日志后放行（注意 pi 原生对 `tool_call` handler 抛异常的处理是阻断执行，内置桥扩展已在 shim 层捕获异常按 `failClosed` 策略安全处理）。所有拦截结果逐插件记入现有 100 条审计缓冲。

