
> **想把服务端直接部署到 VPS / NAS 自建运行（独立 3.6MB 纯 Rust 二进制 + systemd/Docker 沙箱）？** 见方案分析、安全模型与部署手册：[`docs/self-hosted-server.zh-CN.md`](self-hosted-server.zh-CN.md)。


> **想要更快、更稳的公网/私网通道（含免费 Tailscale 点对点、付费穿透 cpolar/花生壳、自建 VPS FRP 专线）的官方实核价格与逐步操作教程？** 见专文：[高速连接通道指南：价格与操作教程](high-speed-channels.zh-CN.md)。

# pi-rune 远程访问与手机连接指南

> 适用于 pi-client 内置的远程 Web 服务（`remote_web`）与 Cloudflare 外网隧道（`cf_tunnel`）。
> 本地代码与桌面设置页「内置操作文档」保持一致；默认安全关闭。

## 1. 这是什么，不是什么

pi-rune 可以在本机（或服务器）内置启动一个 **HTTP + SSE Web 服务**，让手机或其他电脑的浏览器通过网页连接到独立的 `pi --mode rpc` 会话：收发消息、插队/打断、查看工具进度，并在网页底部直接审批 `pi-rune-guard` 权限申请。

- **不经过、不劫持桌面 GUI 的会话进程**：每个远程会话由 `pi-supervisor` 独立拉起一个 `pi --mode rpc` 子进程（带内置 guard / todos / 历史自查等 `-e` 扩展）。这样手机会话和电脑桌面会话各自独立，不会两个进程抢写同一个 `.jsonl`。
- **与 M6 SSH 的区别**：M6 SSH 是「电脑上的 pi-client 去 SSH 连接远端 Linux/macOS 服务器跑 `pi`」；本功能是「本机开一个服务，让手机/别的设备远程连进来」。
- **纯 Rust `std` 实现 HTTP + SSE**：没有引入 WebSocket / tungstenite / axum 等额外重依赖；内嵌单文件手机网页 `src/remote_web_page.html` 不依赖任何外部 CDN，纯局域网无外网也能打开（走局域网时）。

## 2. 所有控制入口（随时实时连接或关闭）

| 入口 | 位置 / 命令 | 能做什么 |
|---|---|---|
| **对话表头地球图标** | 会话右上角，终端图标右侧 | **左键单击**：立即连接或立即关闭（开启时若原为 `127.0.0.1` 自动切到 `0.0.0.0` 让手机可连，并自动生成令牌）；**右键单击**：弹出菜单（开关、复制局域网/公网配对链接、启动/停止公网临时隧道、打开内置文档） |
| **图标颜色含义** | 表头地球图标 | **灰色**＝未连接；**绿色**＝远程 Web 已连接（本机/局域网可访问）；**蓝色**＝公网隧道已连接 |
| **输入框 `/remote` 命令** | 底部输入框（也在 `/` 斜杠菜单里） | `/remote` 切换开关；`/remote on` 开启；`/remote off` 关闭全部（Web + 隧道）；`/remote public` 启动公网临时隧道；`/remote stop` 只停公网隧道保留局域网 |
| **命令面板** | `Ctrl+K`（或 `Ctrl+Shift+P`） | 「远程访问：开启/关闭 Web 服务」、「复制远程配对链接到剪贴板」（优先公网链接，其次局域网）、「开启公网临时隧道（Cloudflare）」 |
| **设置页完整控制台** | 设置 → 安全 → 远程访问（手机浏览器） | 所有开关、监听地址/端口、令牌生成/复制/重生成、配对链接、Cloudflare 安装与启停、自有域名与 Token 输入框、内置操作手册 |
| **CLI 无窗口服务模式** | `pi-client --serve` | 不开桌面窗口单独提供远程 Web 服务（适合服务器/后台挂机） |

所有状态持久化在 `settings.json` 的 `remote_*` 字段中（`remote_enabled` 为 true 时，桌面启动会自动恢复本地服务）。


> **桌面会话 ↔ 网页会话实时互相同步**：在桌面内嵌模式下，手机网页打开后默认连接「桌面当前会话（实时同步）」（`desktop-live`）。它与桌面共用**同一个 `pi --mode rpc` 子进程**（不是另起进程）：桌面 `pi::poll` 泵出的事件在喂给桌面时间线的同时原样广播到网页 SSE，网页发出的 prompt/abort/权限回复通过命令通道写进桌面同一个 supervisor。桌面点权限卡片会同步关掉手机上的卡片，网页点权限按钮也会同步关掉桌面的弹窗，两边流式消息毫秒级双向同步。若在手机「会话」抽屉里改选其它历史记录，则进入独立子进程的历史副本模式（不与桌面实时互通）。

## 3. 场景一：同一 Wi-Fi 局域网手机连接

1. 在对话里点一下表头**地球图标**（或输入 `/remote on`）。首次开启会自动生成随机令牌。
2. **右键单击**表头地球图标，选「复制局域网配对链接」（或去设置页复制）。
   - 链接形如 `http://192.168.x.x:4179/#token=<令牌>`。
3. 把链接发到手机微信（如文件传输助手）、备忘录，用手机浏览器直接打开。
   - `#token=` 是 URL 片段（fragment），**不会作为 HTTP 请求发给服务器**；页面里的 JS 用它在本地调用 `/api/login` 换取 `HttpOnly` Cookie 后，自动把地址栏中的令牌抹掉。
4. 手机即可看到会话并发送消息、审批权限。用完在电脑上点一下地球或输入 `/remote off` 即可关闭。

## 4. 场景二：外网连接（Cloudflare Tunnel）

原理：`cloudflared` 在本机主动向外连接 Cloudflare 加密边缘节点，把公网 `https://…` 请求转发到本机 `127.0.0.1:<监听端口>`。因此：

- 不需要公网 IP、不需要路由器端口映射、全程 HTTPS 加密；
- pi-rune 远程服务监听地址保持 **`127.0.0.1`** 即可（更安全），端口必须与 Cloudflare 隧道里配置的 URL 端口一致（默认 `4179`）；
- pi-rune 的远程服务**不校验 Host 头**，任何隧道域名反代进来都能使用，只验证访问令牌。

### 4.1 临时域名（快速体验，无需自己域名）

1. **安装 `cloudflared`**（一次即可）：
   - 在设置页「外网公网连接」右侧点 **「下载安装 cloudflared」**：自动从 Cloudflare 官方 GitHub Release 下载到 `~/.config/pi-rune/bin/`（无需 sudo；下载优先用 `gh release download`，失败回退 `curl` 并自动探测本机 `https_proxy` 或本地 `127.0.0.1:7897` 代理；macOS 自动解压 `.tgz`，Windows 自动处理 `.exe` 命名）。
   - 也可用系统包管理器：`sudo pacman -S cloudflared`（Arch）、官方 deb/rpm、Windows winget 或 macOS `brew install cloudflared`。
2. 点 **「启动临时隧道」**（或在对话输入 `/remote public`）。内置参数为 `cloudflared tunnel --no-autoupdate --protocol http2 --url http://127.0.0.1:<port>`（HTTP/2 TCP 443 协议对国内网络和防火墙更稳定）。
3. 等 5~15 秒，状态栏显示 `https://<随机英文词>.trycloudflare.com`。
4. 复制自动生成的 **「外网配对链接」**（或在 `Ctrl+K` 执行「复制远程配对链接到剪贴板」）发到手机浏览器打开即可。
5. **限制**：临时域名每次重新启动隧道都会变化，停止隧道后旧域名立即失效。适合临时使用。

### 4.2 自己的域名（固定公网地址长期使用）

**前提**：你拥有一个域名，且其 DNS 服务器（NS）已托管到 Cloudflare（免费套餐即可，在域名注册商后台改 NS，生效需几分钟到数小时）。

**方式 A：网页控制台 + pi-rune 按钮（推荐）**
1. 打开 `https://one.dash.cloudflare.com/` 登录 → 左侧 **Networks（网络）→ Tunnels（隧道）→ Create a tunnel**。
2. 类型选 **Cloudflared** → 名称填 `pi-rune` → Save tunnel。
3. 在安装说明里找到 `--token eyJ...` 那一长串（通常以 `eyJ` 开头），复制该 **Tunnel Token**。
4. 进入隧道 **Public Hostname（公开主机名）** 标签 → **Add a public hostname**：
   - Subdomain：填 `pi`（或任意想要的子域名前缀）；
   - Domain：选择你的域名（得到完整地址如 `pi.example.com`）；
   - Type：选 `HTTP`；URL：填 **`127.0.0.1:4179`**（端口必须与 pi-rune 当前远程监听端口一致！）；
   - 点 Save public hostname 保存。
5. 回到 pi-rune 设置 → 安全 → 远程访问：
   - 「自有域名」框填 `https://pi.example.com`（带 `https://`，不带路径或 `#` 后缀）；
   - 「命名隧道 Token」框粘贴 `eyJ...`；
   - 点 **「启动命名隧道」**。
6. 下方出现固定外网配对链接 `https://pi.example.com/#token=<令牌>`，复制到手机打开即可收藏使用。

Token 保存与传递说明：Token 保存在本机 `settings.json`（请勿分享该文件）；启动 cloudflared 时通过环境变量 **`TUNNEL_TOKEN`** 传入，不会出现在 `ps` 命令行参数列表中。

**方式 B：纯命令行管理（Token 不经过 pi-rune 设置页）**

```bash
cloudflared tunnel login
cloudflared tunnel create pi-rune
cloudflared tunnel route dns pi-rune pi.example.com
```

编辑 `~/.cloudflared/config.yml`（替换真实 UUID）：

```yaml
tunnel: <你的隧道UUID>
credentials-file: ~/.cloudflared/<你的隧道UUID>.json
ingress:
  - hostname: pi.example.com
    service: http://127.0.0.1:4179
  - service: http_status:404
```

终端运行 `cloudflared tunnel run pi-rune`（Linux 也可 `sudo cloudflared service install <Token>` 装成开机自启系统服务）。此时只需保持 pi-rune 本地远程服务开启，手机用 `https://pi.example.com/#token=<访问令牌>` 访问即可。设置页内置手册中的命令块旁均带「复制」按钮。

## 5. CLI `--serve` 参数参考

```bash
pi-client --serve [--bind <地址>] [--port <端口>] [--token <令牌>] [--dir <默认项目目录>]
```

- `--bind`：默认读 `settings.json` 的 `remote_bind`（出厂默认 `127.0.0.1`）。
- `--port`：默认读 `remote_port`（出厂默认 `4179`）；传 `--port 0` 可绑定随机空闲端口（启动后终端会打印真实端口号）。
- `--token`：未传或为空时优先用设置里的 `remote_token`，仍为空则**自动生成强随机令牌并打印到终端**（因此 CLI 下 `--bind 0.0.0.0` 也不会无令牌启动）。
- `--dir`：远程新建会话时的默认工作目录（不传用进程当前工作目录）。
- 停止：终端按 `Ctrl+C` 或向进程发终止信号，所有远程子进程随后干净退出。

## 6. 手机网页功能与安全模型

- **令牌与 Cookie**：`/api/login` 校验通过后下发 `Set-Cookie: pw_token=<token>; Path=/; HttpOnly; SameSite=Strict`。`HttpOnly` 防页面脚本读取，`SameSite=Strict` 加上服务端不返回 CORS 头可防跨站表单 CSRF。API 同时兼容 `Authorization: Bearer <token>` 和 `?token=` 查询参数。
- **会话与消息**：SSE 订阅时服务端先发送最近 400 帧环形事件快照再注册实时流，随后自动补发一次 `get_messages` 确保拿到权威全量历史。运行中页面每约 600ms 节流拉取一次消息列表，工具状态实时显示在底部状态条。
- **权限审批卡片**：guard 权限弹窗以 `extension_ui_request` 通过 SSE 实时推到手机，页面自动解析 `pi-rune:permission:v1` 标记提取干净标题、命令/路径代码块及「工作区外/敏感位置」警示徽标。按钮防重复点击（点击即禁用），回复发送成功后服务端广播 `web_ui_resolved` 消息，让所有打开该会话的标签页同步收起这张卡。
- **泄露应急处理**：怀疑链接泄露时，在设置页点 **「重新生成」令牌**。所有已下发的 Cookie 都因比对最新令牌而失效，旧配对链接立即作废；也可随时点「停止外网隧道」或关闭「启用远程 Web 服务」。

## 7. 跨平台支持矩阵

| 功能 | Windows 10/11 | macOS | Linux | 说明 |
|---|---|---|---|---|
| 远程 Web 服务 / `--serve` / `/remote` / 表头开关 | ✅ | ✅ | ✅ | 纯 `std::net`，零 Unix 专属运行时 API |
| Cloudflare 临时与命名隧道 / 内置一键下载 | ✅ | ✅ | ✅ | Linux 裸二进制；Windows `.exe`（ARM 走 x64 仿真）；macOS `.tgz` 系统 `tar` 解压并去隔离属性 |
| M2 历史自查与 Handoff | ✅ | ✅ | ✅ | Node `fs` 解析 JSONL |
| M3 原生 `ui.*` 控件与卡片回传 | ✅ | ✅ | ✅ | Rune 原生元素与 `chain_on_press` |
| M4 Diff 行批注 | ✅ | ✅ | ✅ | 路径 `Path::join` 兼容 |
| M5 协作 Markdown 文档 | ✅ | ✅ | ✅ | 原子写与配置目录跨平台 |
| M6 SSH 会话与远程 SSH 终端 | ✅ | ✅ | ✅ | Win10/11 自带 OpenSSH 客户端；本地超时控制用纯 Rust `Child` 实现不依赖 GNU `timeout`。**远端目标主机要求 Linux/macOS**（远端脚本用 POSIX 命令） |
| M1 tmux 持久终端与 AI `term_*` | ⚠️ 自动回退 | ✅（需装 tmux） | ✅（需装 tmux） | Windows 原生无 tmux 时自动回退普通 PTY 标签并隐藏 tmux 菜单项；WSL 装有 tmux 可正常使用 |

- **客户端同款视觉渲染**：助手回复采用无重框正文 + Markdown-lite 渲染（标题/加粗/行内代码/列表/安全外链）+ 带语言头与复制按钮的语法着色代码卡（DOM 构建零 XSS）+ 按 `toolCallId` 配对嵌套的工具折叠卡（参数/输出/错误状态点）+「思考过程」折叠；`/` 与 `@` 弹层为 OpenCode 风格紧凑单行菜单（图标徽标 + 左标题 + 右说明截断 + 选中淡主题底）。
## 8. 手机网页交互功能补充

- **自动加载历史**：打开页面按优先级自动恢复最近会话（本浏览器上次活动会话 → 桌面当前会话 → 该项目最新 `.jsonl` 历史），无需手动点选即可看到历史消息；右上角「会话」抽屉支持关键词过滤历史和新建目录会话。
- **`/` 命令补全**：输入 `/` 自动弹出 Pi `get_commands` 实时命令列表（含内置命令）并按前缀/包含匹配排序，支持触屏点选或方向键 + Enter。
- **`@` 文件补全**：输入 `@关键词` 后台调用 `GET /api/files?cwd=…&q=…`（基于 `ignore::WalkBuilder` 遵守 `.gitignore`、跳过 `node_modules`/`target` 等目录、8 秒内存缓存）返回匹配文件列表，点选后把路径（含空格自动加反引号）插入光标处。
- **图片显示与发送**：历史用户/工具返回消息里的 `image` base64 块直接渲染缩略图，点击可看大图灯箱；点输入框左侧「图片」按钮可相册选图或拍照，前端 canvas 自动压缩至最长边 1568px JPEG（约数百 KB）后随 prompt `images: [{type:"image", data, mimeType}]` 一起发送。



- **手机提示 502 Bad Gateway**：① pi-rune 本地远程服务没开；② Cloudflare Public Hostname 的 URL 端口与当前监听端口不一致（默认 `4179`）；③ 隧道刚启动前 5 秒边缘尚未就绪，稍等刷新。
- **一直停在「正在分配临时域名」**：查看设置里「外网公网连接」状态栏的日志尾部；内置已强制 `--protocol http2` 避免 QUIC/UDP 被墙，若仍不通可在终端手动跑 `cloudflared tunnel --protocol http2 --url http://127.0.0.1:4179` 检查网络。
- **手机反复跳回输入令牌框 / 401**：令牌被重新生成过或链接 `#token=` 部分被截断，回电脑重新复制完整配对链接。
- **隧道进程意外退出后按钮状态没刷新**：设置 → 安全页会在打开时自动轮询同步按钮和状态（`pi::poll` 仅在安全设置页可见时驱动该重绘，不影响日常会话性能）。

## 9. 开发者参考：模块与 HTTP API

- 模块：
  - `apps/desktop/src/remote_web.rs`：HTTP 解析、SSE 订阅与 400 帧环形缓冲、`WebSession` 泵线程（35ms `poll`+`drain`）、会话创建（复用 `guard::launch` 与 `sandbox::wrap`）、配对链接、`--serve` 入口。
  - `apps/desktop/src/cf_tunnel.rs`：cloudflared 二进制查找/自动安装（`asset_for` 平台资产映射）、快速与命名隧道托管、`extract_trycloudflare_url`、状态轮询 `poll_ui`。
  - `apps/desktop/src/remote_web_page.html`：内嵌单文件手机前端（令牌登录、会话抽屉、消息渲染、权限卡片）。
- 端点：
  - `GET /api/health`：公开健康检查（返回版本）。
  - `POST /api/login`：body `{token}`，校验后返回 Cookie。
  - `GET /api/overview`：返回 `defaultCwd`、活动 Web 会话 `sessions` 与最近本机 `.jsonl` 文件 `recentFiles`。
  - `POST /api/sessions`：body `{cwd, sessionPath?}` 创建会话，返回 `{sessionId}`。
  - `POST /api/sessions/:id/command`：body `{command: <Command JSON>, tag?}` 发送 `pi_protocol::Command`。
  - `POST /api/sessions/:id/reply`：body `{id, value?|confirmed?|cancelled?}` 回复扩展 UI 权限请求。
  - `POST /api/sessions/:id/close`：关闭并回收该会话子进程。
  - `GET /api/sessions/:id/events`：SSE 事件流（带 15 秒心跳 `: ping` 与 `X-Accel-Buffering: no`）。
- 测试：
  - 默认 `cargo test --workspace` 全部离线（使用临时配置目录 `set_config_dir_override`、端口 `0` 随机绑定、假 `cloudflared` 脚本验证生命周期，跨模块共享 `global_server_test_lock` 互斥锁串行操作全局服务/隧道单例）。
  - 真实公网冒烟测试（需本机联网与 cloudflared）单独运行：
    `cargo test -p pi-client-desktop --lib live_cloudflared_quick_reaches_local_server_over_public_https -- --ignored --nocapture`

## 10. 安全加固与防劫持说明

- **防暴力破解**：128 位随机令牌；非 loopback 禁空令牌；同源 IP 登录失败 6 次锁定 60 秒（HTTP 429）。
- **防点击劫持与 XSS**：严格 CSP `script-src 'self'`（JS 外置为 `/app.js`，禁内联脚本）、`X-Frame-Options: DENY` + `frame-ancestors 'none'`、`Referrer-Policy: no-referrer`。
- **防 DNS 重绑定与 CSRF**：Host 头白名单（本机 IP/网卡 IP、隧道域名、已保存自有域名、`*.trycloudflare.com`，外部自建域名可用「保存白名单」按钮或环境变量 `PI_RUNE_REMOTE_HOSTS` 加入）+ POST `Origin` 同源校验；Cookie `HttpOnly; SameSite=Strict`，经 HTTPS 隧道自动加 `Secure`。
- **令牌不进日志**：禁用 `?token=` 查询参数鉴权；配对令牌仅放在 `#token=` URL 片段（不随 HTTP 请求发送）。
- **命令白名单**：远程 `/command` 禁止 `Bash` 直执行 shell、`ExportHtml` 任意路径写文件、`NewSession`/`SwitchSession` 等协议命令；模型执行命令必须走 `Prompt` 并受 `guard` 权限审批。
- **使用提醒**：局域网 HTTP 明文链路仅建议在可信 Wi-Fi 使用；不可信网络请只用 HTTPS 隧道链接。

### 10.1 手机端防劫持专项加固

- **防伪盾标识（防假网站钓鱼）**：本机持久密钥 `remote_server_secret`（Unix 权限 `0600`，永不上网）算出固定徽章（如 `🦊🌊⭐ · 7A3F`）。桌面「设置 → 远程访问」卡片与手机页面 `#secbar` 同时展示；手机徽章与电脑不一致说明连到了假冒服务器。
- **URL 片段零窗口抹除**：`#token=` 在页面脚本第一帧同步用 `history.replaceState` 抹除后才发起 `/api/login` 网络请求；`window.opener` 清空防反向标签页劫持；令牌输入框 `autocomplete="off"` 避免云密码同步。
- **权限审批防点击劫持（Tapjacking）**：允许/批准类按钮改为长按 0.7 秒进度确认（拒绝/取消单击立即生效，失误偏向安全侧）；拦截按钮长按触发的安卓右键菜单与文本选择；所有审批按钮校验 `event.isTrusted`（脚本注入 `.click()` 无效）；隐藏或 iframe 页面禁止批准。
- **密码学随机令牌**：令牌改用 `getrandom` 系统 CSPRNG 生成 128 位随机值，不再使用时钟/PID 哈希。
- **手机端实时状态条**：手机顶部显示 `🔒 HTTPS 加密` 或 `⚠ HTTP 明文` 与防伪盾徽章，点击「手机防劫持」按钮可直接查看系统权限（安卓悬浮窗/无障碍、iOS 描述文件与根证书）自查清单。

### 10.2 Web 端自由选择切换会话

- 右上角「会话」抽屉列出：`桌面当前会话（实时同步）`、`网页独立会话`（带生成中/待审批状态与右侧关闭按钮）、`历史会话`（最近 200 条，自定义会话名或首条提问预览、相对时间、按项目标签筛选与关键词搜索）。
- **进程去重**：恢复已打开的 `.jsonl` 直接切到已有进程；若该文件正是桌面窗口当前会话，自动切到 `desktop-live` 实时桥——同一个 `.jsonl` 绝不同时被两个独立进程打开写入。仅允许恢复 `PI_CODING_AGENT_SESSION_DIR`（默认 `~/.pi/agent/sessions`）内的 `.jsonl`。
- **跨会话权限隔离**：权限卡按会话 ID 分桶（`permsBySess`）保存，SSE 回调绑定各自会话 ID；后台会话权限请求不会覆盖前台会话，且在输入框上方弹出可一键跳转的提示条；回复使用卡片渲染时捕获的会话 ID。
- **记忆选择**：刷新页面优先恢复用户上次选择的会话，而非强制跳回桌面会话。
- **无桌面会话自动回退与免焦点同步**：桌面未点开具体对话时，Web 自动打开磁盘最近的历史会话而不显示空白；实时桥通过 waker + 50ms 心跳排帧驱动，手机切到桌面实时会话时无需点击/聚焦桌面窗口。顶部「切换会话」按钮与标题旁「切换 ▾」均可打开切换抽屉。

- **长会话游标分页**：Web 打开历史会话第一页直接从 `.jsonl` 尾部按字节偏移游标读取最近 40 条消息（无需等待后台子进程冷启动，也不传输全量 JSON），顶部「↑ 加载更早的消息」按 40 条/页向上分页且保持滚动位置；流式实时尾窗与磁盘页重叠去重拼接。程序化滚动到底/恢复位置使用 `behavior: "instant"`，避免 CSS `scroll-behavior: smooth` 导致长会话滚动动画卡顿。
