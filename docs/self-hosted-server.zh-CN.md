# 自建部署服务端 `pi-rune-server`：方案分析、安全模型与部署手册

> 本文对应新增 crate `crates/pi-server`（库 `pi_rune_server`，二进制 `pi-rune-server`）。
> 目标读者：想把一个纯 Rust 无界面服务端部署到 VPS、NAS 或家庭服务器上，通过浏览器（手机/平板/电脑）远程驱动 Pi 编程助手的用户或维护者。

---

## 1. 先厘清「自建部署」是哪一种场景（最容易混淆的起点）

「部署到服务器上」有两种完全不同的含义，选错会导致「连上了但改不到想要的文件」：

| 模式 | 代码/工作区在哪里 | 服务端进程在哪里 | 适合谁 | 实现方式 |
|---|---|---|---|---|
| **A. 服务端自托管（本文 `pi-rune-server`）** | **在服务器/VPS 上**（例如 `/srv/pi-workspaces`） | 直接跑在 VPS / NAS / Docker 容器里 | 希望 AI 直接在服务器上改代码、跑构建、操作服务器工作区；或家里一台 24h 开机的 Linux 小主机当专属开发机 | 本文的二进制 / systemd / Docker |
| **B. 控制你家电脑上的代码（中继转发）** | **在你家电脑上** | 跑在你家电脑上的桌面 pi-rune 或 `--serve` | 人出门了，想从手机连回家里电脑继续改家里的项目 | 已有方案：Tailscale 私网 / FRP / Caddy 反代到桌面端（见 `docs/high-speed-channels.zh-CN.md`） |

**为什么值得单独做一个 Rust 服务端，而不是直接部署现有桌面版 `--serve`？**
现有 `pi-client --serve` 与桌面 GUI 共用同一个 crate（`pi-client-desktop`）：
- 编译依赖整条 Rune/OpenCode GUI 栈（需要 X11/Wayland 编译库，二进制体量大），在无头服务器或 Docker 里构建又慢又重；
- 最初设计是「本机临时开个远程口」，没有为「多用户可触达的公网服务器」做纵深防御（见下节对比表）。

---

## 2. 方案选型对比：为什么不「复制粘贴桌面 `remote_web.rs`」也不直接跑 `--serve`

| 维度 | 桌面内置 `--serve`（现状） | 新独立 `pi-rune-server`（本方案） | 选型理由 |
|---|---|---|---|
| 依赖与构建 | 耦合 `apps/desktop`（GUI/Rune/OpenCode crates） | 仅依赖 `pi-protocol` + `pi-supervisor` + `serde_json` + `ignore` + `getrandom` | **零 GUI 依赖**，release 二进制实测仅 **约 3.6 MB**，Docker 多阶段构建几分钟完成 |
| 内存安全语言约束 | 工作区 `#![forbid(unsafe_code)]` | 同样 `#![forbid(unsafe_code)]`，无任何 `unsafe` | Rust 安全保证贯穿全栈 |
| 工作区目录圈定（CWD 白名单） | 传入任意 `cwd` 基本只检查目录存在 | `--workspace <目录>` 白名单（可多个），**所有会话 `cwd` canonicalize 后必须落在白名单根目录内**，否则 403 | 即使令牌泄露，攻击者也不能把工作目录指到 `/etc` 或别人私有目录去读写 |
| 会话文件恢复范围（`sessionPath`） | 宽松 | **只允许恢复本服务端 `<state>/sessions` 目录内的 `.jsonl`** | 隔离主机上其它用户的会话文件，防路径穿越 |
| 令牌管理 | 常经 `--token` 命令行参数（`ps` 可见） | 主令牌 `--token-file` / `<state>/server-token`（0600）+ **多令牌 scope 与哈希存储** `<state>/tokens.json`（只存 SHA-256 哈希、0600、支持只读/限 workspace/在线吊销） | 避免令牌出现在进程列表；非回环监听强制主令牌 ≥ 24 字符；协作者只给最小 scope 令牌 |
| 权限护栏（工具审批） | 加载桌面 5 个扩展 + skills | 默认挂载同一套 `pi-rune-guard.js`（server 独立 `permissions.json`，默认 `smart` 模式），并提供 `--policy` 四档 | 手机端**权限审批卡片照常弹出**；且默认加 `--no-extensions` **禁止项目内自动加载 `.pi/extensions` 代码**（官方明确 `--no-extensions` 仍保留显式 `-e` 参数，guard 不受影响） |
| RPC 命令白名单 | 有，桌面版已加固 | **同样严格白名单**：禁 `Bash`（直接执行 shell）、`ExportHtml`（任意路径写文件）、`NewSession`/`SwitchSession`/`Fork` 等；`Prompt` 走 AI + guard 审批 | 防止绕过权限弹窗直接通过协议接口执行 shell 或写任意文件 |
| 并发与 DoS 防护 | 每连接一线程无总上限、无子进程数上限、无闲置回收、SSE 无上限 | **总 HTTP 连接线程硬上限（默认 128）** 超限直接回 503 不新建线程；**并行会话子进程上限（默认 8）**；**闲置子进程超时自动回收（默认 30 分钟，磁盘历史保留）**；单会话 SSE 订阅数上限；头 32KB / 体 12MB 上限与 413 拒绝后关连接 | 公网暴露不被「开几千个连接/子进程/大 body」拖垮内存或 CPU |
| 登录防爆破与反代 XFF | 按 TCP `peer_ip`（反代后全是 `127.0.0.1` 连坐锁全站） | **仅 `--behind-proxy` 且来源在可信代理白名单（默认回环）时才采信 `X-Forwarded-For`**，从右往左跳过可信代理跳数取真实客户端 IP；按 IP 6 次/60s 锁 60s + **全局窗口分布式爆破保护** | 外部直连无法伪造 `X-Forwarded-For` 绕过限速；反代下也不会一人爆破把全站正常用户锁死 |
| HTTP 协议健壮性 | HTTP/1.0 风格 `Connection: close` 每次重新握手 | **HTTP/1.1 Keep-Alive 复用连接**（每连接最多 64 请求），严格 `Content-Length` 唯一来源：**拒绝 `Transfer-Encoding` 与重复 `Content-Length`**（防 CL.TE/TE.CL **HTTP 请求走私**），慢连接超时（头 10s 体 10s 写 15s） | 公网代理下少做握手降低延迟，同时封堵反代链路上的请求走私面 |
| 浏览器安全头与令牌 URL | 已有严格 CSP/XFO/Cookie 体系 | 保持一致并补齐：`HttpOnly; SameSite=Strict` Cookie（HTTPS 回源加 `Secure`、7 天有效期但换令牌立即全失效）、禁用 `?token=` 查询参数鉴权、严格 CSP `script-src 'self'`、`X-Frame-Options: DENY`、Host/Origin 白名单（含 `*.ts.net`、隧道域名、`--public-base`、`--extra-host`）、防伪盾徽章 | 与桌面端安全基线一致，前端 `/app.js` 原样复用 `include_str!` 保证**所有功能（分页/切模型/切会话/权限卡）天然一致** |
| 孤儿子进程问题 | GUI 强杀时部分辅助进程需看门狗 | `pi --mode rpc` 子进程 stdin 断开收到 EOF 会自行退出 | **实测服务端被 `kill -9` 强杀后，真实 `pi` 子进程全部自行退出（残留 0 个）** |

### 为什么不引入 `axum`/`tokio`/`hyper` 重写，也不把桌面 `remote_web.rs` 抽成大共享 crate？
- **不把桌面 `remote_web.rs` 硬抽共享 crate**：它深耦合桌面 `State`（桌面实时桥、全局弹窗、桌面 toast、`Prefs` 持久化、SSH/沙箱管理器）。强行抽象会大面积改动稳定的桌面代码，引入回归风险。
- **新服务端采用「共享内核 crates（协议/监督器）+ 共享前端静态资源 + 共享 guard JS 扩展」而非共享「桌面状态层代码」**：服务端状态模型（无桌面窗口、无 `desktop-live` 桥）独立干净，约千行纯 Rust，专注自托管威胁模型。
- **暂用 `std::net` 多线程 + 硬连接上限（128）而非 `tokio`**：自建单用户/家庭小队场景并发常在几十以内，128 线程上限足够；`std` 实现避免引入 tokio 大生态和异步生命周期复杂度，编译快、审计简单、体积只有 3.6MB。若未来要做成百上千用户的多租户平台，再演进 async 运行时（见第 10 节路线）。

---

## 3. 安全威胁模型与防护逐项对照

### 3.1 最核心的安全事实（使用前必须理解）
1. **Pi 编程助手本质上是一个远程代码执行代理。** 拿到有效令牌并能和 AI 对话的人，可以让 AI 通过工具读写工作区文件、执行 shell（经审批或策略许可）。因此**令牌安全等级等同于服务器上该运行用户的 SSH 私钥安全等级**。
2. **Guard 审批是护栏而非绝对沙箱。** `guard` 默认 `smart` 模式会在危险 shell 命令、工作区外写入、敏感路径访问时弹审批卡到手机，由人点「允许」才执行；但它挡不住社会工程学诱导用户乱点批准，也不能替代 Linux 权限/容器边界。因此部署层建议叠加 systemd 沙箱或 Docker 隔离（下文第 7 节），限制进程即便被绕过也只能碰指定目录。
3. **主令牌 + 多令牌 scope（能力边界而非 OS 多租户沙箱）：** 主令牌代表 owner（`admin` 权限、不受 workspace 限制、行为与旧版完全兼容），另可签发带 `admin`/`full`/`readonly` scope 和 workspace 白名单的次级令牌，支持单独吊销与在线重载。这些 scope 限制的是 HTTP 能力范围，不是操作系统账号隔离：不要把同一个实例开放给彼此有恶意或强对抗的多租户；需要 OS 级硬隔离时仍应**给每个用户/团队起一个独立的实例或容器**（不同 `--state-dir`、端口、`--workspace` 与 Unix 用户）。

### 3.2 威胁与对策清单（均有实现与测试支撑）
| 攻击面 | 防护实现 | 对应测试 |
|---|---|---|
| 暴力穷举令牌 / 分布式慢爆破 | 128 位 CSPRNG 令牌（32 hex）；非回环 ≥24 字符强校验；同 IP 6 次失败锁 60 秒（返回 429 + `Retry-After`），锁定期内连正确密码也拒；另有全局 60 次/分钟分布式爆破熔断 | `login_rate_limit_*`、集成测试 5×401 后第 6 次 429 |
| 反代下伪造 `X-Forwarded-For` 绕过限速 / 反代连坐锁全站 | `X-Forwarded-For` 只在 `--behind-proxy` 开启 **且** 直连对端 IP 属于可信代理列表（默认 `127.0.0.1`/`::1`）时采信；从链尾向左跳过可信跳数取第一个非可信 IP | `xff_only_trusted_from_configured_proxy_*`、`xff_spoofing_cannot_bypass_rate_limit_*` |
| 令牌被写进代理访问日志（URL query） | 不支持 `?token=` 鉴权；令牌只走 Bearer 头 / Cookie / 登录 POST body；配对链接令牌放 URL fragment `#token=`（不经网络发送），前端登录后同步抹除片段 | 集成测试 `?token=正确令牌` 返回 **401** |
| 令牌泄露后跨出项目目录读敏感文件 | `cwd` canonicalize 后必须在 `--workspace` 白名单根目录内；`sessionPath` 必须在服务端 `<state>/sessions` 内；`--no-extensions` 防恶意仓库里的 `.pi` 扩展脚本自动执行；Cookie 7 天有效但换 token 立即全部失效 | 集成测试 `cwd=/etc` 403、`outside_ws` 403、`sessionPath` 目录外 403、子进程 argv 含 `--no-extensions` |
| 绕过审批直接执行命令 / 写任意文件 | 远程 `/command` 白名单禁 `Bash`/`ExportHtml`/`NewSession`/`SwitchSession`/`Fork` 等；模型跑命令只能 `Prompt` 并走 guard 审批；`readonly` 策略直接 `--tools read` 禁掉 bash/edit/write 工具 | 集成测试裸/包装 Bash RPC 均 **403** 且 `touch` 标记文件未生成 |
| 海量连接线程耗尽、子进程爆炸、内存 DoS | 总 HTTP 并发连接上限（默认 128，超限立即 503 不建线程）；`--max-sessions` 子进程上限（默认 8，超限 429）；闲置非忙会话超时自动关停回收（默认 1800s，历史仍存盘可恢复）；单会话 SSE 订阅上限；Header ≤ 32KB、Body ≤ 12MB（超限直接 413 关连接不读超大体） | 集成测试 `max-sessions=1` 第二会话 429 而同文件去重复用 200；闲置回收测试确认进程关停移除 |
| HTTP 请求走私（反代不一致解析） | 拒绝 `Transfer-Encoding` 头（返回 400）；拒绝重复 `Content-Length`（返回 400）；严格按唯一 `Content-Length` 精确消费字节并推进缓冲游标 | `keepalive_pipelining_and_smuggling_guards_work` 验证流水线两请求正常、重复 CL / TE 均 400 |
| CSRF / DNS 重绑定 / 点击劫持 / XSS | Host 白名单（本机 IP/回环、`*.ts.net`、`*.trycloudflare.com`、`--public-base`、`--extra-host`）；POST `Origin` 校验（拒绝 `Origin: null`）；Cookie `HttpOnly; SameSite=Strict`（HTTPS 加 `Secure`）；严格 CSP `script-src 'self'`（JS/CSS 外置）、`X-Frame-Options: DENY`、`Referrer-Policy: no-referrer` | 集成测试恶意 Host 403、恶意 Origin 带正确 Cookie POST 也 403、Cookie `Secure` 断言 |
| 令牌出现在 `ps` 进程参数 / 磁盘泄露 | 优先 `--token-file` 或自动生成写入 `<state>/server-token`（`OpenOptions.mode(0o600)` 原子写入 + 强制 chmod 0600）；状态与 session 目录 `0700`；**从不记录令牌或 prompt 正文到日志**（审计日志只记解析后的客户端 IP、动作类别与策略） | 配置测试 `server-token` 权限 `0o600` 断言；真实冒烟 `0o600` 实测 |
| 服务端崩溃/被 `kill -9` 留下孤儿 `pi` 进程 | `pi` RPC 子进程 stdin 管道在父死时关闭收到 EOF 自行退出；正常关闭路径 `Supervisor::Drop` 主动 `shutdown` + 回收 | **真实冒烟实测**：拉起真实 `pi` 子进程后对服务端发 `SIGKILL`，数秒内残留 `pi` 子进程数为 **0** |

---

## 4. 架构与模块划分

```
crates/pi-server/
├── Cargo.toml        # 纯非 GUI 依赖：pi-protocol, pi-supervisor, serde_json, ignore, getrandom, sha2
└── src/
    ├── lib.rs        # #![forbid(unsafe_code)]，导出各子模块
    ├── config.rs     # CLI 解析、主令牌文件/自动生成(0600)、工作区校验、guard 扩展与 permissions.json 物化、防伪盾
    ├── auth.rs       # 常量时间比较、Bearer/Cookie 候选令牌提取、可信代理 XFF 解析、按 IP + 全局限速器
    ├── tokens.rs     # Scope(admin/full/readonly)、Principal 路由与工作区权限、SHA-256 哈希 TokenStore(RwLock) 与 tokens.json 0600 原子持久化
    ├── control.rs    # extra-workspaces.json 持久化/热加载、reload_tokens/add_workspace 控制命令、Unix control.sock(0600) 非阻塞控制线程
    ├── metrics.rs    # Prometheus 文本渲染、原子计数器/连接与 SSE 仪表、Linux /proc VmRSS 纯 std 汇总
    ├── jsonl.rs      # 字节偏移游标分页读 .jsonl、会话标题/首条提问元信息、最近历史扫描（限服务端 session 目录）
    ├── session.rs    # SessionRegistry、pi 子进程启动参数（--session-dir/--no-extensions/-e guard/--tools read）、泵线程缓存、RPC 白名单、有效 workspace 根启动
    ├── server.rs     # TCP keep-alive 严格解析、连接并发槽位 RAII 限制、scope/工作区鉴权路由、Admin API、/metrics、SSE 心跳、集成测试
    └── main.rs       # 纯 CLI 入口与 --help、启动告警（公网绑定提示 / auto 策略提示）
```

**与桌面端复用共享的部分（保证体验一致、安全规则同源）：**
- 前端页面 `remote_web_page.html` / `.css` / `.js` 通过相对路径 `include_str!` 直接嵌入（Cargo 自动跟踪文件变化重编译），手机端已有的**分页加载、切换会话、切换模型、模型弹窗、权限审批卡、图片灯箱、路径补全**等全部原样可用。
- 权限扩展 `pi-rune-guard.js` 同样 `include_str!` 嵌入并物化到 `<state>/guard/` 下，使用服务端**自己的** `permissions.json`（`smart`/`strict`/`off` 随 `--policy` 生成，**保留用户之前点「总是允许」积累的 `allow` 列表**），不会读写桌面用户的 `~/.config/pi-rune`。
- 协议 RPC 与进程守护直接复用 workspace 的 `pi-protocol` 与 `pi-supervisor` crates。

---

## 5. 安全策略模式选择（`--policy`）

| 策略参数 | 子进程行为 | 适用场景 |
|---|---|---|
| **`guarded`（默认，强烈推荐公网使用）** | 挂载 `pi-rune-guard.js` 配置为 `smart`：危险 shell、工作区外/敏感路径读写弹审批卡到手机浏览器，你点「允许」才执行；禁用项目自动扩展；远程接口禁直接 Bash | 公网/VPS 日常使用，既安全又兼顾效率 |
| `strict` | guard 配置为 `strict`：**每一次工具调用（包括每次读文件/bash/编辑）都弹审批卡** | 给不可信协作者共享时、或你希望在手机上一单单盯着每步操作时 |
| `readonly` | 在 guard 基础上额外传 `--tools read`：**只开放 Pi 的 `read` 内置工具**——模型层面根本没有 bash / write / edit 工具 | 把实例开放给他人做**代码问答、代码审查、排错分析**而不希望改坏任何文件或执行任何命令（安全性最高的对外模式） |
| `auto` | guard `off`、不加载审批扩展：模型可直接执行工具 | **仅限**完全隔离的一次性容器或你完全信任的封闭内网，启动时终端会打印大字警告 |

---

## 6. TLS 加密与域名白名单设计说明

`pi-rune-server` 本体是 HTTP 服务（默认只监听 `127.0.0.1`），**不建议自己实现裸 TLS 密码栈**，而是交给久经考验的反向代理（Caddy 自动免费 Let's Encrypt 证书）或 Tailscale 私网加密：
- 服务端默认 `--bind 127.0.0.1`，外部直接 TCP 连不上本机端口，只能经 Caddy 443 进入。
- 启动时加 `--behind-proxy`：让限速器信任来自 `127.0.0.1` 的 Caddy 传来的 `X-Forwarded-For` 真实客户端 IP。
- 启动时加 `--public-base https://你的域名`：自动把该域名加进 Host 白名单并在终端打印完整配对链接（不必手动 `--extra-host`）。临时换域名也可随时追加 `--extra-host`（可多次传）。
- 若不用 `--public-base`，也可通过环境变量 `PI_RUNE_REMOTE_HOSTS="域名1,域名2"` 传入额外白名单域名（等价于可重复传 `--extra-host`）。
- 完整环境变量与参数别名（`pi-rune-server --help` 也可查看）：`--workspace` 支持别名 `--workspace-root` / `--dir`；`PI_RUNE_SERVER_TOKEN` 在未传 `--token` / `--token-file` 时作为访问令牌；`PI_RUNE_TRUSTED_PROXIES`（逗号分隔 IP）向可信代理默认白名单（`127.0.0.1, ::1`）追加额外代理 IP，用于 `--behind-proxy` 下的 XFF 真实客户端 IP 判定；默认 `--state-dir` 优先取 `$XDG_DATA_HOME/pi-rune-server`，未设置时为 `~/.local/share/pi-rune-server`。
- Caddy 回源带 `X-Forwarded-Proto https` 时，服务端自动给 Cookie 加 `Secure`，确保 Cookie 只在加密 HTTPS 连接上发送。

---

## 7. 部署实操指南

### 方案 A：裸机二进制 + systemd 加固沙箱 + Caddy（最推荐的 VPS 生产部署）

#### 第 1 步：准备代码与编译二进制（可在有 Rust 的机器上编译好后拷贝过去）
要求 Rust ≥ 1.101（与仓库 `Cargo.toml` 一致）：
```bash
cargo build --locked --release -p pi-rune-server
# 产物在 target/release/pi-rune-server（实测约 3.6 MB）
```
> 拷贝到其他 Linux 机器运行时：由于默认 glibc 动态链接，建议目标机器与编译机使用相近或更新的 glibc（如同为 Ubuntu 24.04/Debian 12+）；若需要完全静态免依赖可配置 `musl` target 交叉编译（未在本仓默认配置，按需使用）。

同时确保目标 VPS 上已安装 Node.js 22+ 和官方 **Pi CLI**：
```bash
npm install -g --ignore-scripts @earendil-works/pi-coding-agent
pi --version   # 确认 PATH 里可执行 `pi`；若装在非标准路径，ExecStart 追加 --pi-bin /完整/路径/pi
```

#### 第 2 步：创建专用低权限系统用户与目录
以 root 执行：
```bash
useradd -r -m -d /var/lib/pi-rune-server -s /usr/sbin/nologin pirune
mkdir -p /srv/pi-workspaces /var/lib/pi-rune-server
chown -R pirune:pirune /var/lib/pi-rune-server /srv/pi-workspaces
```
**安全要点**：不要把 `--workspace` 指到 `/root` 或其他用户的私有目录；代码放在 `/srv/pi-workspaces`（可 `git clone` 你的项目进去并 `chown -R pirune:pirune`）。

#### 第 3 步：为 `pirune` 用户配置模型 API 凭证（只需一次）
`pi-rune-server` 以 `pirune` 用户运行，`HOME=/var/lib/pi-rune-server`，Pi 的配置与登录凭据会读写 `/var/lib/pi-rune-server/.pi/agent/`：
```bash
sudo -u pirune HOME=/var/lib/pi-rune-server pi auth
# 按提示登录/填入你的模型 API Key；完成后验证：
sudo -u pirune HOME=/var/lib/pi-rune-server pi --list-models | head
```

#### 第 4 步：安装 systemd 加固单元与 Caddy
1. 复制本仓 `deploy/selfhost/pi-rune-server.service` 到 `/etc/systemd/system/pi-rune-server.service`，把里面的 `https://pi.example.com` 改成你自己的域名（若用非默认工作区路径，同步修改 `--workspace` 与 `ReadWritePaths`）。
   - 单元已内置：`NoNewPrivileges=true`（禁止 setuid/sudo 提权）、`ProtectSystem=strict` + `ReadWritePaths`（**全文件系统只读，只有 state 目录和指定工作区可写**）、`ProtectHome=true`（禁止访问服务器上其它用户的 `/home`）、`PrivateTmp=true`、内核/控制组保护、`MemoryMax=4G`、`CPUQuota=300%`、`TasksMax=512`。
2. 安装并启动：
   ```bash
   install -m 755 target/release/pi-rune-server /usr/local/bin/pi-rune-server
   systemctl daemon-reload
   systemctl enable --now pi-rune-server
   systemctl status pi-rune-server --no-pager
   journalctl -u pi-rune-server -n 20 --no-pager   # 日志里会打印初始配对链接与监听地址
   ```
   首次启动自动生成 `/var/lib/pi-rune-server/server-token`（权限 `0600`）并持久复用，重启不换令牌。
3. Caddy 配置：参考本仓 `deploy/selfhost/Caddyfile.example` 写入 `/etc/caddy/Caddyfile`（域名 DNS 已解析到 VPS，开放 80/443 端口），执行 `systemctl reload caddy`。Caddy 自动签发 HTTPS 证书，且原生支持 SSE 流式转发。

#### 第 5 步：手机/电脑浏览器连接与核验
- 浏览器打开 `https://你的域名/#token=<访问令牌>`（查看令牌：`sudo cat /var/lib/pi-rune-server/server-token`，或看启动日志）。页面登录后自动抹掉 URL 里的 token 并保存 HttpOnly Cookie。
- 核对手机页面顶部 **🛡 防伪盾** 图案+字符；访问模型弹窗看是否能列出你的模型并切换，发一条简单消息确认回复正常。
- 若提示 `forbidden host header`（403）：说明域名没在 `--public-base` / `--extra-host` 白名单里，改 unit 文件后 `systemctl daemon-reload && systemctl restart pi-rune-server` 即可（不要用环境变量改 Host 绕过校验的方式去关安全）。

---

### 方案 B：Docker / Docker Compose 加固容器部署

本仓已提供 `deploy/selfhost/Dockerfile` 与 `deploy/selfhost/docker-compose.yml`：
- 多阶段构建：第一阶段 `rust:1-bookworm` 先把固定版本 `anomalyco/opencode`（`packages/desktop`，`ARG OPENCODE_REF`，默认与 CI 的 `OPENCODE_REF` 一致）稀疏检出到 `/opencode`——Cargo 解析工作区任何成员 `-p` 时都会读取 `apps/desktop/Cargo.toml` 的 `../../../opencode/...` 路径依赖，缺少该稀疏检出会导致容器构建失败——然后只编译 `pi-rune-server` 包；第二阶段 `node:22-bookworm-slim` 按官方 quickstart 命令 `npm install -g --ignore-scripts @earendil-works/pi-coding-agent` 安装 Pi CLI。仓库根目录新增 `.dockerignore` 排除 `/target`（本地可能达 20GB+）、`.git` 与 `dist`，避免把数 GB 构建产物塞进 Docker 构建上下文。
- 以非 root 用户 `pirune`（uid 10001，`HOME=/data`）运行；镜像入口用 `tini` 正确转发信号与回收僵尸进程。

步骤：
1. 编辑 `deploy/selfhost/docker-compose.yml`：
   - 默认不覆盖 `command`，直接使用镜像 `CMD`（已带 `--bind 0.0.0.0`、`--workspace /workspaces`、`--token-file /data/server-token`、`--policy guarded`、`--behind-proxy`）。若要设置固定域名 `--public-base`，取消注释 compose 里给出的**完整** `command:` 列表并把末尾 `https://pi.example.com` 改成你的域名——注意 Compose 的 `command:` 是**整体替换**镜像 `CMD` 而非追加参数，且容器内必须保留 `--bind 0.0.0.0`（默认 `127.0.0.1` 会导致映射端口不可达）；
   - volumes 的 `./workspaces:/workspaces` 改成你要挂载的**具体项目目录**（例如 `/srv/projects/my-app:/workspaces`），并在宿主机把该目录 `chown -R 10001:10001` 授权给容器内 `pirune` 用户。
2. 加固项已在 Compose 默认开启：
   - 端口只发布到宿主机回环 `127.0.0.1:4179:4179`（公网无法直连容器端口，只能走宿主机 Caddy）；
   - `read_only: true`（根文件系统只读，另挂 `/tmp` tmpfs 与可写 `/data`、`/workspaces` 卷）；
   - `cap_drop: [ALL]`、`no-new-privileges:true`、`pids_limit: 512`、`mem_limit: 4g`、`cpus: 2.0`。
3. 构建启动并配置模型凭证：
   ```bash
   cd deploy/selfhost
   docker compose up -d --build
   # 为容器内的 Pi 登录模型 API Key（HOME 指向持久化卷 /data，凭证保存在 /data/.pi/agent）
   docker compose exec -e HOME=/data pirune-server pi auth
   # 查看首启自动生成的令牌
   docker compose exec pirune-server cat /data/server-token
   ```
4. 在宿主机用 Caddy 把 `https://pi.example.com` 反代到 `http://127.0.0.1:4179`（参考 `Caddyfile.example`，与方案 A 同一文件即可），手机访问配对链接。

**Docker 绝对禁忌**：**不要把 `/var/run/docker.sock` 或宿主机 `/` 挂进容器**，也不要用 `--privileged` 跑——否则容器内的 AI/shell 一旦被执行就等于拿到宿主机 root。

---

### 方案 C：完全不开公网端口 —— Tailscale 私网内自建服务端（最高私密性）
如果访问者只有你自己/团队几台设备，连公网域名和证书都可以省掉：
1. VPS 与手机都安装并登录 Tailscale（详见 `docs/high-speed-channels.zh-CN.md`）。
2. 在 VPS 上启动 `pi-rune-server` 绑在 VPS 的 **Tailscale IP**（如 `100.101.102.103`）或保持 `127.0.0.1` 用 `tailscale serve`：
   ```bash
   # 方式一：直接绑定 tailscale0 IP（访问走 WireGuard 加密内网）
   pi-rune-server --bind 100.101.102.103 --port 4179 --workspace /srv/pi-workspaces --state-dir /var/lib/pi-rune-server
   # 手机打开 http://100.101.102.103:4179/#token=<令牌>（Host 含监听 IP 自动在 local_ips 白名单内）

   # 方式二：绑 127.0.0.1 用 Tailscale 自动 HTTPS 证书暴露成固定 https://vps.tailnet.ts.net（不带公网暴露）
   pi-rune-server --bind 127.0.0.1 --port 4179 ...
   tailscale serve --bg --yes 4179
   # 手机浏览器打开 https://vps.<你的tailnet>.ts.net/#token=<令牌>（*.ts.net 已在 Host 白名单）
   ```

---

## 8. 日常运维与安全操作

- **轮换主令牌（踢出所有主令牌设备）**：编辑或重写主令牌文件内容（建议至少 32 位随机十六进制）后重启服务（次级令牌请用下面的吊销接口单独踢出，无需重启）：
  ```bash
  sudo -u pirune sh -c 'umask 077; openssl rand -hex 16 > /var/lib/pi-rune-server/server-token'
  sudo systemctl restart pi-rune-server
  ```
  所有旧令牌签发的 Cookie 立即全部失效。
- **备份**：备份 `state_dir/sessions/`（对话历史 `.jsonl`）和 Pi 配置目录（`state_dir/.pi/agent/`）即可恢复完整会话与配置；无需备份 `server-token` 若准备轮换。
- **查看审计日志**：`journalctl -u pi-rune-server -f`。日志只记录解析后的客户端 IP、动作类型（登录成功/失败/锁定、会话创建/关闭/回收、UI 审批回复）与策略，**不记录 prompt 内容、不记录文件内容、不记录令牌**。如需 fail2ban 联动封禁，可直接对 `action=login_failed` 日志行匹配 IP 写 jail 规则。
- **调整资源限额**：会话多开 `--max-sessions`（默认 8）与 `MemoryMax`（默认 4G）一起按比例调；注意每个 `pi` 子进程约占几十到几百 MB RSS（视扩展与会话大小）。

---

### 8.1 多令牌 scope 与管理 API（Admin API）

所有 `/api/admin/*` 接口都要求 **`admin` scope**：主令牌天然是 `admin`，也可签发次级 `admin` 令牌。未认证/无效令牌返回 `401`，非 `admin` 令牌返回 `403`。

| 方法与路由 | 行为与返回 |
|---|---|
| `GET /api/admin/tokens` | 返回 **JSON 数组**，每项只含元数据 `id`、`name`、`scope`、`workspaces`、`created_at`——绝不返回 `token_hash` 或明文令牌 |
| `POST /api/admin/tokens` | body：`{"name":"...","scope":"full\|readonly\|admin","workspaces":["/可选目录"]}`。用 `random_hex(32)` 生成 256-bit 强随机明文令牌，只把 SHA-256 哈希写入 `tokens.json` 并更新内存；返回 `{"id","token","name","scope","workspaces","created_at"}`，**明文 `token` 仅本次返回一次**。`workspaces` 省略或 `[]` 表示全部服务端工作区 |
| `DELETE /api/admin/tokens/<id>` | 立即从 `tokens.json` 和内存移除该令牌；下一次请求即失效，其他次级令牌与主令牌不受影响，运行中的会话不中断 |
| `POST /api/admin/tokens/revoke` | DELETE 的等价别名，body：`{"id":"<令牌id>"}` |
| `POST /api/admin/reload` | 在线重载 `extra-workspaces.json` 与 `tokens.json`；成功返回 `{"ok":true,"count":N,"workspaces":[...]}`；跨平台（含 Windows/macOS）和远程管理员均可用 |

三种 scope 语义：

| scope | 允许范围 | 明确拒绝（403） |
|---|---|---|
| `admin` | 一切接口，含 `/api/admin/*` 令牌管理与重载（次级 `admin` 若带非空 `workspaces`，会话操作仍受工作区限制；**主令牌不受工作区限制**） | — |
| `full` | 允许工作区内的会话创建、`/command`（`prompt` 等白名单 RPC）、`/reply`、关闭、`/models`、`/set-model`、`/messages`、`/events` SSE、`/overview`、`/files` | 所有 `/api/admin/*` |
| `readonly`（输入别名 `read_only` 在签发和加载时都接受） | **仅限**：`GET /api/overview`、`GET /api/sessions/<id>/messages`（含 `?rpc=1`）、`GET /api/sessions/<id>/models`、`GET /api/sessions/<id>/events`、`GET /api/file-content`、`GET /api/symbol-defs`（另允许 `POST /api/logout` 清 Cookie） | `POST /api/sessions` 新建、一切 `/command`（含 `prompt`/bash/model）、`/reply`、`/set-model`、`/close`、`/api/files` 以及所有 `/api/admin/*` |

次级令牌通过 `Authorization: Bearer <token>` 鉴权（也支持 `pw_token` Cookie 或 `POST /api/login` 提交 `{"token":"..."}` 换 Cookie）。常量时间比较用于主令牌及次级令牌的 SHA-256 哈希比对。

**工作区限制规则**：带非空 `workspaces` 的次级令牌：
- 新建会话的 `cwd` canonicalize 后必须等于或位于其某个允许目录内（且该允许目录本身必须在服务端原始或追加的有效工作区根内）；受限令牌未传 `cwd` 时默认使用其第一个允许根目录；
- 访问其工作区之外的会话时，**所有 `/api/sessions/<id>/...` 路由统一返回 403**（含 `messages`/`models`/`events`/`command`/`reply`/`set-model`/`close`）；
- `/api/overview` 中只出现允许范围内的会话、最近文件与工作区根。

签发/吊销示例：

```bash
MASTER=$(sudo cat /var/lib/pi-rune-server/server-token)
# 签发 full 令牌（把返回 JSON 里的 token 字段立即保存好，服务端不存明文）
curl -s -X POST -H "Authorization: Bearer $MASTER" -H "Content-Type: application/json" \
  -d '{"name":"mobile-full","scope":"full"}' http://127.0.0.1:4179/api/admin/tokens

# 签发仅限 project-a 的只读审阅令牌
curl -s -X POST -H "Authorization: Bearer $MASTER" -H "Content-Type: application/json" \
  -d '{"name":"reviewer","scope":"readonly","workspaces":["/srv/pi-workspaces/project-a"]}' \
  http://127.0.0.1:4179/api/admin/tokens

# 查看元数据列表与吊销
curl -s -H "Authorization: Bearer $MASTER" http://127.0.0.1:4179/api/admin/tokens
curl -s -X DELETE -H "Authorization: Bearer $MASTER" http://127.0.0.1:4179/api/admin/tokens/<id>
```

### 8.2 `tokens.json` 格式与「外部编辑 + 在线重载」流程

次级令牌持久化在 `<state>/tokens.json`（文件 `0600`，状态目录 `0700`），内存中放在共享 `RwLock` 中供所有请求线程读取。磁盘上**只存 SHA-256 十六进制哈希**，绝不存次级令牌明文。

标准格式为 JSON 数组（加载时也兼容 `{"tokens":[...]}` 对象包装）：

```json
[
  {
    "id": "a1b2c3d4",
    "name": "reviewer",
    "token_hash": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "scope": "readonly",
    "workspaces": ["/srv/pi-workspaces/project-a"],
    "created_at": 1766000000
  }
]
```

字段说明：
- `id`：唯一标识。通过 Admin API 签发生成的 `id` 为不重复的 8 位短十六进制；外部手写若省略 `id`，自动取 `token_hash` 前 12 位。重复 `id` 会判为无效。
- `token_hash`：64 位十六进制 SHA-256（小写或大写输入均可，加载后统一小写比对）。计算命令：`printf %s "$TOKEN" | sha256sum`（macOS 用 `shasum -a 256`）。
- `scope`：`admin` / `full` / `readonly`（输入兼容 `read_only`），未知 scope 判为无效。
- `workspaces`：可选字符串数组，每个路径 canonicalize 后必须是已存在目录且等于/位于服务端有效 workspace 根目录内；空数组或省略 = 不限制（全部有效服务端工作区）。
- `created_at`：Unix 秒时间戳（省略默认 `0`）。

外部手工改令牌文件的安全流程（不重启、不打断会话）：
1. 用脚本生成完整 JSON，先写临时文件 `chmod 600` 再原子 `mv` 替换 `<state>/tokens.json`（避免半截文件被读到）。若删除 `tokens.json` 后重载，则清空全部次级令牌。
2. 调用 `POST /api/admin/reload` 或下方 Unix Socket 的 `reload_tokens`；服务启动时也会自动加载 `tokens.json`。
3. **失败保护**：若文件是畸形 JSON、非法 scope、非 64 位 hex 哈希、重复 `id` 或越界 `workspaces`，重载返回 `{"ok":false,"error":"..."}`，**继续保留重载前已加载的有效令牌**，绝不会因一次写坏文件把鉴权清空。文件不存在不算错误，返回 `{"ok":true,"count":0}`。

### 8.3 在线热重载与追加工作区：为什么用 `control.sock` 而不是 `SIGHUP`

本 crate 强制 `#![forbid(unsafe_code)]`：在 POSIX 系统上注册信号处理器（`libc` 的 `sigaction`/`signal` 及 signal handler FFI）必须写 `unsafe` 代码，而 Rust 标准库没有安全可移植的 `SIGHUP` 注册 API。因此本服务端**刻意不使用 `SIGHUP`**，改用「本地 Unix Domain Socket + 受 `admin` 保护的 HTTP 接口」，热重载只替换令牌表与工作区根列表，**绝不重启或打断正在运行的 `pi` 子进程和活动会话**。

#### Unix 控制套接字 `<state>/control.sock`（仅 Unix，`#[cfg(unix)]`）
- 启动时先删除残留的旧 socket 文件再 `bind`，权限设为 **`0600`**（位于 `0700` 状态目录内），正常退出服务时自动删除。只有同 Unix 用户（或 root）能连接——请把 socket 写权限视同本机管理员权限。
- 协议：每连接一行 JSON 请求，返回一行 JSON 响应（行尾 `\n`）。读取使用非阻塞 socket + **整体 2 秒截止时间**和 64 KiB 上限，客户端只连不发或一直不发换行也不会挂死控制线程。所有控制操作共享同一个 `AppState`，不影响子进程。

| 请求行 | 成功响应 | 失败/边界 |
|---|---|---|
| `{"cmd":"reload_tokens"}` | `{"ok":true,"count":N}` | 立即重读 `tokens.json`；文件不存在返回 `count:0` 并清空次级令牌；JSON 或字段非法返回 `{"ok":false,"error":"..."}` 并保留旧令牌 |
| `{"cmd":"add_workspace","path":"/srv/new-project"}` | `{"ok":true,"workspaces":["/原始根","/srv/new-project"]}` | canonicalize 后要求 `is_dir`；路径不存在或是普通文件返回 `{"ok":false,"error":"..."}` |

`add_workspace` 会先把追加根列表持久化到 `<state>/extra-workspaces.json`（权限 `0600`，JSON 字符串数组），成功后再更新共享的 `Arc<RwLock<Vec<PathBuf>>>`；服务重启时也会从该文件加载。会话 `cwd` 校验同时检查「原始 `--workspace` 根 + 运行时追加根」；**原始 `--workspace` 根永远不会被移除**。

用 Python 标准库调用示例（`socat - UNIX-CONNECT:...` 或支持 UDS 的 `nc -U` 亦可）：

```bash
python3 - <<'PY'
import json, socket
for req in [
    {"cmd": "reload_tokens"},
    {"cmd": "add_workspace", "path": "/srv/new-project"},
]:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(3)
        s.connect("/var/lib/pi-rune-server/control.sock")
        s.sendall((json.dumps(req) + "\n").encode())
        print(s.makefile().readline().strip())
PY
```

#### HTTP 重载接口（全平台 / 远程可用）
- `POST /api/admin/reload`（需 `admin` scope）：依次重载 `extra-workspaces.json` 与 `tokens.json`，适合 Windows/macOS（无 Unix socket）和远程管理员。
- 远程追加工作区（无法本机连 socket 时）：以 `0600` 权限写好 `<state>/extra-workspaces.json`（已存在目录路径的 JSON 字符串数组），再调用 `POST /api/admin/reload`；非目录/不存在条目会使重载返回 `ok:false` 并保留旧列表。

### 8.4 本机只读 Prometheus `/metrics` 监控

- 路由：`GET /metrics`（别名 `GET /api/metrics`）。
- 鉴权规则：
  - **直连 TCP 对端 IP 是回环地址**（`127.0.0.1` 或 `::1`，看 socket 直连对端、不看 `X-Forwarded-For`）时，**无需任何令牌**直接返回 `200`；本机 Prometheus 抓取零配置。
  - 非回环直连对端必须提供 **`admin` 凭据**：无凭据/无效令牌返回 `401`，非 `admin` 令牌返回 `403`。
- 响应 `Content-Type` 为 `text/plain; version=0.0.4; charset=utf-8`，标准 Prometheus 文本格式（含 `# HELP` 与 `# TYPE` 行，末尾带换行），**绝不包含任何令牌、令牌哈希、prompt 或文件路径**。

| 指标名 | 类型 | 含义 |
|---|---|---|
| `pi_rune_sessions_active` | gauge | 当前存活的 `pi` 子进程会话数 |
| `pi_rune_sessions_created_total` | counter | 累计新拉起会话数（同一 `.jsonl` 去重复用不计新增） |
| `pi_rune_http_requests_total` | counter | 累计处理的 HTTP 请求数（每请求递增） |
| `pi_rune_login_failures_total` | counter | `/api/login` 失败登录次数 |
| `pi_rune_rate_limit_rejections_total` | counter | 登录限速器拒绝次数（触发锁定后的 `429`） |
| `pi_rune_http_connections_current` | gauge | 当前占用的 HTTP 连接槽位数（RAII Guard 获取/释放自动增减，请求全部结束后回到 0；抓取当次自身短暂占 1 个槽） |
| `pi_rune_sse_connections_current` | gauge | 当前活跃的 SSE 事件流连接数 |
| `pi_rune_child_rss_bytes` | gauge | 存活 `pi` 子进程常驻内存 RSS 总和（字节）。**Linux 特有**：用纯 `std::fs` 读取 `/proc/<pid>/status` 的 `VmRSS` × 1024（只统计 PPID 为本进程且 cwd 匹配存活会话的直接子进程）；非 Linux 平台恒为 `0` |
| `pi_rune_tokens_configured` | gauge | 当前内存中配置的次级令牌数量 |

本机 Prometheus 抓取配置示例：

```yaml
scrape_configs:
  - job_name: pi-rune-server
    static_configs:
      - targets: ['127.0.0.1:4179']
```

## 9. 验证矩阵与诚实边界（哪些测过了、哪些还没做）

### 已实际验证（本仓自动测试与实机冒烟）
1. **单元测试**（随 `cargo test -p pi-rune-server` 离线运行，无需网络）：
   - 令牌文件 `0600` 权限与跨重启持久化、公网弱令牌拒绝、`readonly` 策略；
   - 常量时间比较与 Cookie/Bearer 鉴权；
   - 可信代理 XFF 链右向左解析与外部 XFF 伪造忽略；按 IP 6 次限速锁定与清除隔离；
   - `.jsonl` 字节游标分页精确无重叠无漏条；
   - **TCP 集成测试（脚本模拟 `pi` RPC 子进程，离线确定性）**：
     - 工作区外 `cwd`（`/etc`、外部目录）403、服务端 `session_root` 外 `sessionPath` 403；
     - 会话去重与同文件复用、`--max-sessions` 429 上限；
     - 裸/包装 `Bash` RPC 均 403 且 marker 文件未生成、`Prompt` 200；
     - 分页 `limit`/`before` 返回精确条数、`?rpc=1` 返回消息+`busy`+`model`；
     - `/models`、`/set-model` 成功与失败 400 错误透传；
     - 子进程 argv 含 `--no-extensions`、`--session-dir` 与 guard `-e`；
     - 登录限速不被人为伪造 XFF 绕过、反代下不同客户端 IP 桶互不干扰；
     - 同一 socket 两条流水线请求都返回 200（keep-alive 游标正确），重复 `Content-Length` 与 `Transfer-Encoding` 均 400；
     - 多令牌签发/元数据列表（不含明文与哈希）/DELETE 与 POST 吊销、`tokens.json` 不含明文且权限 `0600`、非 admin 403、被吊销令牌立即 401 而主令牌仍 200；
     - `readonly`（含 `read_only` 别名）可读 overview/messages/models 但对建会话、`/command`、`/reply`、`/set-model`、`/api/admin/*` 全 403；workspace 受限令牌越界建会话与跨工作区访问所有 `:id` 接口均 403；
     - Unix `control.sock`（0600）外部写入 `tokens.json` 后 `reload_tokens` 立即生效、畸形 JSON/坏字段重载保留旧令牌、异常请求后控制线程存活；`add_workspace` 拒绝不存在/非目录路径、持久化 `extra-workspaces.json` 0600 并使额外目录 `cwd` 建会话通过；HTTP `/api/admin/reload` 同时热加载两者；
     - `/metrics` 回环无鉴权 200 含全部 `# HELP`/`# TYPE` 指标名且不泄露令牌、计数器与连接槽位 RAII 归零校验、`metrics_access_decision` 对模拟非回环 IP 返回 401/403。
2. **真实 `pi` CLI 冒烟（本机 release 二进制 + 真实 Pi 1.11）**：
   - 自动令牌文件权限实测 `0o600`；
   - 拉起真实 `pi` 子进程，`/models` 纯 HTTP 返回 **6 个真实模型**（当前模型 `Kimi K3.2 Flash`）；
   - `Bash` RPC 实测 **403**；
   - **对服务端 `kill -9` 强杀后，真实 `pi` 子进程在数秒内全部退出（0 孤儿）**；
   - 重启令牌复用一致。

### 尚未实现 / 适用边界（如实告知，不假装企业级多租户）
- **能力 scope 而非多租户账号系统**：已实现主令牌 + 次级令牌的 `admin`/`full`/`readonly` scope、哈希存储、workspace 白名单、单独吊销与在线重载；但没有用户账号数据库/登录用户体系，也不能替代 OS 级多租户隔离（互不信任租户请仍按「一用户一实例/容器」隔离，见 3.1）。
- **TLS 外置**：二进制本身不提供内置 rustls 监听（推荐 Caddy 或 Tailscale serve，更稳更易自动续证）。
- **主令牌轮换与限速状态**：**主令牌**文件/CLI/env 的修改仍在重启后生效（重启也会使旧主令牌 Cookie 全部失效）；**次级令牌**在 `tokens.json` 中支持免重启热重载与秒级吊销。登录限速计数存内存，进程重启清零（单机防爆破足够）。
- **热重载与 RSS 指标的平台差异**：Unix `control.sock` 仅在 Unix 平台提供（Windows 用 `POST /api/admin/reload`）；`pi_rune_child_rss_bytes` 只在 Linux 通过 `/proc` 计算真实 RSS，其他平台输出 `0`。
- **systemd/Docker 模板部署运行**：配置文件本身遵循通用 systemd 指令（多数新版 systemd 支持 `ProtectSystem=strict`、`MemoryMax` 等）；本次在 Linux 开发机上完成了模板编写与对应程序行为验证，unit 文件已通过本机 `systemd-analyze verify` 语法零告警校验，但**没有在真实多租户公网 VPS 上以 `pirune` 用户完整启动跑过一轮**，上生产前请在你的目标发行版执行 `systemd-analyze verify pi-rune-server.service` 检查后启动测试一次。
- **旧版 systemd 或特殊内核**：`SystemCallArchitectures=native` 等指令需 systemd ≥ 230（现代发行版均满足）。

---

## 10. 后续可选演进方向

原 Phase 2 规划中的三项能力——**按 SHA-256 哈希存储与 scope/workspace 限制的多令牌（含在线单独吊销）、免重启的令牌与工作区在线热重载（Unix `control.sock` + `POST /api/admin/reload`，替代 `SIGHUP`）、本机回环免鉴权的只读 `/metrics`**——均已实现并测试（见 8.1–8.4），不再列为待办。

未来如有更大规模需求再考虑（当前不过度设计）：
1. **async 运行时（tokio + axum）**：若需支撑数百至上千并发在线 SSE 连接而不占用等量线程，再切到 async；自用/小团队当前 128 连接硬上限的多线程模型更简单可靠。
2. **多实例集中管理**：多实例场景可用外部编排器统一管理各实例的 `admin` API 与 `/metrics`，本进程内保持零数据库依赖。


---

## 11. GitHub Actions 自动打包与 Release 资产（已接入流水线）

### CI 检查（每次 PR / main 推送）
`.github/workflows/ci.yml` 新增了独立的 **`server`（`pi-rune-server`）门禁任务**：不依赖桌面 X11/Wayland 图形库，只运行 `cargo test --locked -p pi-rune-server` 和 `cargo clippy --locked -p pi-rune-server --all-targets -- -D warnings`（禁止任何 clippy 告警），大约 1~2 分钟跑完。服务端代码改坏了测试或 lint 会直接挡住合并。

### Release 自动打包（打 `v*` tag 或手动 `workflow_dispatch` 触发）
`.github/workflows/release.yml` 新增了独立的 **`build-server` 矩阵任务**，一次产出 **5 个平台的预编译服务端压缩包 + 对应的 `.sha256` 校验文件**（与桌面包一起上传到同一个 GitHub Release）：

| 目标平台标识 `<name>` | 压缩包文件名示例 | 构建环境 / 兼容基线 |
|---|---|---|
| `linux-x64` | `pi-rune-server-<版本>-linux-x64.tar.gz` | `ubuntu-22.04` 原生编译（glibc 2.35，兼容 Debian 11/12+、Ubuntu 22.04/24.04+ 等主流 Linux） |
| `linux-arm64` | `pi-rune-server-<版本>-linux-arm64.tar.gz` | `ubuntu-22.04` + `aarch64-linux-gnu-gcc` 交叉链接（纯 Rust 依赖无 C 库障碍），同样 glibc 2.35 基线（ARM VPS / ARM NAS / 树莓派 64 位） |
| `macos-arm64` | `pi-rune-server-<版本>-macos-arm64.tar.gz` | `macos-15` Apple Silicon |
| `macos-x64` | `pi-rune-server-<版本>-macos-x64.tar.gz` | `macos-15-intel` Intel Mac |
| `windows-x64` | `pi-rune-server-<版本>-windows-x64.zip` | `windows-latest` MSVC（`.zip` 内含 `pi-rune-server.exe`） |

- **每个压缩包内含**：可执行二进制、`README-server.txt`（快速启动与 API 连接说明），全部 5 个平台的压缩包均附带 `deploy/pi-rune-server.service`（加固 systemd 单元，仅 Linux 使用）和 `deploy/Caddyfile.example`（反代模板），下载解压就有现成服务模板。
- **校验文件**：每个压缩包旁边生成 `.sha256`（格式兼容标准 `sha256sum -c`）。下载后可在同目录执行：
  ```bash
  sha256sum -c pi-rune-server-<版本>-linux-x64.tar.gz.sha256   # 输出“成功 / OK”
  ```
- **发布原子性保障**：最终发布任务 `publish` 已改为 `needs: [build, build-server]`——桌面安装包和 server 包**任何一边失败都不会去创建/更新 Release**，避免发布出缺包的半成品 Release。产物命名统一 `pi-rune-server-...`（与服务端制品上传前缀 `pi-rune-server-pkg-*` 配合被 publish 的 `pi-rune-*` 模式自动收集），不会和桌面包同名覆盖。
- **必须同时安装 Pi CLI 本体（重要）**：`pi-rune-server` 只是用 Rust 写的宿主/调度器（管理会话、HTTP/SSE、安全、权限代理），它内部通过 `pi-supervisor` 拉起**外部的 `pi` 可执行文件**（`pi --mode rpc`）作为模型引擎。因此目标服务器上**即使下载了预编译 server 二进制，也仍然需要安装官方 Pi CLI 和登录模型 API Key**（`npm install -g --ignore-scripts @earendil-works/pi-coding-agent`）。可以用 `--pi-bin /完整路径/pi` 指定非 PATH 路径。

---

## 12. 客户端如何连接 `pi-rune-server`？

分三种「客户端」理解，边界如下：

### 1）浏览器客户端（主推：手机、平板、笔记本浏览器零安装）
`pi-rune-server` 内嵌了与桌面远程完全相同的手机/响应式 Web 页面（自带模型切换、长会话分页、多会话切换、权限审批卡、图片上传等）。部署并配好 HTTPS 反代后：
1. 在服务器日志里找到启动时打印的配对链接（或查看令牌文件拼接），形如：
   - 公网 HTTPS：`https://pi.example.com/#token=<访问令牌>`
   - 局域网私网：`http://<服务器内网IP>:4179/#token=<访问令牌>`
   - Tailscale 私网：`https://<设备>.<tailnet>.ts.net/#token=<访问令牌>` 或 `http://100.x.x.x:4179/#token=<访问令牌>`
2. 手机/电脑浏览器直接打开这个完整链接——页面自动把令牌换取 `HttpOnly` Cookie 并立即抹掉地址栏中的 `#token=`。之后直接访问纯域名 `https://pi.example.com/` 即可（Cookie 7 天有效，换令牌立即失效）。

### 2）脚本 / 第三方工具 / API 客户端（标准 HTTP + Bearer + SSE）
服务端原生支持 `Authorization: Bearer <令牌>` 鉴权（常量时间比较，和 Cookie 二选一即可，脚本不需要先调 `/api/login`）：
```bash
TOKEN=$(sudo cat /var/lib/pi-rune-server/server-token)
BASE="https://pi.example.com"

# 1. 无需鉴权的健康检查
curl -s "$BASE/api/health"

# 2. 用 Bearer 令牌拉概览与模型列表（纯 JSON 响应）
curl -s -H "Authorization: Bearer $TOKEN" "$BASE/api/overview?recent=5"
curl -s -H "Authorization: Bearer $TOKEN" "$BASE/api/sessions/<sessionId>/models"

# 3. 新建会话（cwd 必须在服务端 --workspace 或已追加的额外工作区根内，且符合令牌 scope/工作区限制）
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"cwd":"/srv/pi-workspaces"}' "$BASE/api/sessions"

# 4. 向会话下发 prompt（仅允许白名单 RPC；裸 Bash/ExportHtml 会返回 403）
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"command":{"type":"prompt","message":"你好"}}' "$BASE/api/sessions/<sessionId>/command"

# 5. 订阅实时 SSE 流（消息增量、权限弹窗 extension_ui_request 都从这里推；也可直接定时 HTTP GET /messages?rpc=1 拉取）
curl -N -H "Authorization: Bearer $TOKEN" "$BASE/api/sessions/<sessionId>/events"
```
`/events` SSE 查询参数：默认（不带参数）会先回放最近 ≤400 条网页格式历史帧便于浏览器初始化；`?live=1` 跳过历史回放并关闭连接时的自动 `sse_connect` `GetMessages`；`?live=1&full=1` 订阅独立的**无损原生 pi 帧流**（`full_subs`：原始 `Event` JSON、`Response` JSON，以及包含 `setStatus`/`setWidget`/`setTitle`/`set_editor_text` 在内的全部原生 `extension_ui_request`，并附带轻量的 `web_ui_resolved` 广播帧供跨客户端同步关闭已答复权限卡）。桌面原生远端后端即用此通道。

权限弹窗回复接口：`POST /api/sessions/<sessionId>/reply`，body 如 `{"id":"<requestId>","confirmed":true}` 或 `{"id":"...","value":"允许一次"}`（字符串选项）。

工作区文件检索与读取接口：
- `GET /api/files?cwd=<目录>&q=<关键词>`：在指定工作区根内检索文件名（仅 `admin`/`full` scope 可用，`readonly` 返回 `403`）。
- `GET /api/file-content?path=<绝对或相对路径>&cwd=<可选工作区根>`：读取单个文本文件内容，供远端桌面端点开文件链接预览。允许 **`admin`**、**`full`**、**`readonly`** 三种 scope 令牌及主令牌调用（未带或无效凭证返回 `401`），并同时受令牌自身 `workspaces` 白名单与服务端有效工作区根限制。`path` 为相对路径时相对于 `cwd`（若给定且允许）或调用方第一个允许的工作区根解析。`path` 与 `cwd` canonicalize 后都必须落在服务端有效工作区根及令牌允许根内：越界路径、`..` 逃逸以及指向工作区外的符号链接均返回 `403`。
  - `GET /api/symbol-defs?names=<逗号分隔符号名>&cwd=<可选工作区根>`：定位回复中反引号代码符号的定义行，供远端桌面端点击符号直接跳到定义位置。允许 **`admin`**、**`full`**、**`readonly`** 三种 scope 令牌调用；`cwd` canonicalize 后必须落在有效工作区与令牌白名单内（越界返回 `403`）；`names` 最多接受 16 个合法标识符（缺失或过滤后为空返回 `400`）。服务端执行有界的词法定义扫描（跳过 `.git`/`node_modules`/`target`/`venv` 等目录、单文件 ≤512 KiB、软时间预算 2.5 秒），返回 `{ "symbols": { "<名称>": [{ "path": "<相对 cwd 路径>", "line": <1-based 行号>, "column": <字节列>, "text": "<行预览>" }] } }`。
  - 普通文件成功响应 `200`：`{"path": "<canonical 路径>", "rel": "<相对匹配工作区根的路径>", "size": <总字节数>, "mtimeMs": <修改时间 Unix 毫秒>, "truncated": bool, "binary": false, "content": "<文本>"}`。超过 **512 KiB** 的文本只返回前 512 KiB 并置 `truncated: true`（在合法 UTF-8 字符边界截断）。前 8 KiB 内出现 NUL 字节则判定为二进制，返回 `{"path": "...", "binary": true, "size": <字节数>, "content": null, "truncated": false}`。
  - 错误码：文件不存在返回 `404`；目录或非普通文件返回 `400`；缺少 `path` 参数返回 `400`。

### 3）桌面 GUI 客户端（`pi-client` 窗口本身）——已支持原生 HTTP/SSE 远端后端

桌面窗口**已经可以直接连接 `pi-rune-server` 作为原生会话后端**（`apps/desktop/src/remote_backend.rs` 的 `AgentSupervisor` 包装本地 `Supervisor` 或 `RemoteSupervisor` 放在同一 `state.supervisor` 插槽，对话流式时间线、插队/排队、模型/思考等级、审批弹窗全部走原生 Rune 界面渲染）：

1. **多服务器配置支持快捷入口与设置双入口（共用同一个编辑弹窗）**：
   - **快捷入口（不跳页面，浮在当前会话上方，不丢草稿）**：点击会话标题栏的**服务器图标**打开菜单，可在任意服务器新建会话、就地「编辑」某台服务器配置、「添加远端服务器…」或「管理全部服务器…」；也可点侧栏项目 `+` 旁的 **`▾` 小箭头**选目标或菜单底部的「添加远端服务器… / 管理远端服务器…」。命令面板（`Ctrl/Cmd+K`）也有 `Add remote server…`、`Manage remote servers…` 与每台服务器的 `New remote session · <名称>` 项。
   - **设置页**：**设置 → 常规 → 远端服务器（pi-rune-server）** 提供完整列表管理（添加 / 编辑 / 测试刷新 / 删除确认 / 设全局默认目标、项目默认目标与全局默认目标「本机 / 上次选择的目标」）。
   - 配置文件为 `<config>/remote-servers.json`（文件权限 `0600`、目录 `0700`、临时文件原子 rename；旧 `settings.json` 单地址/令牌字段自动迁移成第一个配置一次）。弹窗里**令牌默认遮罩**（显示 `已设置（N 位）`，点「显示 / 修改」才展开输入框，避免光标错位），URL 校验 `http(s)://`，**测试连接**在后台请求 `/api/health` + `/api/overview`，返回策略、可选工作区下拉和延迟，并对 401 与 Host 白名单 403 给出针对性提示。交互式桌面会话请用 **`full` 或 `admin` 权限**令牌（`readonly` 令牌能读概览/消息/`file-content`，但 `/command` POST 会 403，桌面会给出明确错误提示）。修改 URL/令牌只作用于新连接，已运行会话保持原连接跑完当前回合。
2. **本地与多台远程并发混跑与显式标识**：
   - 每个会话/草稿携带自己的 `SessionOrigin` 与 `SessionTarget`（`SessionState` 泊车/恢复原样保留）。侧栏每行显示 **`本地`（灰）/ `远程`（蓝）/ `SSH`（绿）胶囊徽标**，会话标题栏有点徽标，输入框下方有「运行位置」chip 条（远端会话旁附服务端 cwd 与审批策略提示）；侧栏搜索下方有 **`全部 / 本地 / 远程`** 筛选片。
   - 服务端 `recentFiles` 与存活 `sessions` 合并去重成 `.jsonl` 行，按项目↔远端目录映射（显式绑定或工作区根目录匹配）并入对应本地项目树下，匹配不上的放「远程会话（其他目录）」组。远端行后台运行/等待输入/未读/错误状态与通知照常工作。
3. **新建会话选本地还是远程**：
   - 项目 **`+`** 主体按默认目标建懒草稿，旁侧 **`▾`** 显式选「本地 / SSH（若已绑定）/ 某台远端服务器」；`Ctrl/Cmd+N`、`/new` 遵循项目默认（项目右键菜单也可直接选「默认新建：本机 / 远端 …」）→ 全局默认。
   - 草稿**尚未开始**（未启动后端且无消息）时，输入框下方「运行位置」chip 可点击下拉切换目标（纯懒启动状态修改，零进程开销）；发出首条消息建立后端后 chip 锁定只读（悬停提示需新建会话或 Handoff 换机器）。斜杠支持 `/new local` 与 `/new remote [服务器名]`。
4. **隔离、生命周期与远端文件闭环**：
   - 本地子进程上限（`MAX_LIVE_SESSIONS = 6` 与 10 分钟空闲休眠）只统计本机/SSH 子进程；HTTP 远端会话走独立的 24 个附加连接上限，远端标签不会挤占或触发回收本地 `pi`，本地回收也不会误断远端流。
   - 侧栏本地 `.jsonl` 行仍打开本地 `pi`。远端行「隐藏」存独立的 `remote-hidden.json`（键为 `server_id + remote_path`），远端行**绝不触发本地文件删除或本地 `hidden.json` 写入**；本阶段不开放删除服务端 `.jsonl` 永久文件。当前已连接的远端会话可用右键「重命名当前远端会话…」（走 `SetSessionName` RPC）。
   - 远端 Todo 通过白名单内 `GetEntries`（tag `"entries"`）拉取；远端会话里 `@` 文件补全改为后台请求服务端 `GET /api/files?cwd=…&q=…`（不会把本机路径插进远端 prompt，也不会把远端图片路径误当本地图片附件）；远端回复里的 Markdown 文件链接与 `read`/`edit`/`write` 工具行文件按钮改走后台 `GET /api/file-content`，在桌面以**只读预览**打开（头部标 `远端 · 只读`，`Ctrl+S` 拒绝写本地盘，超 512 KiB 提示截断）。
   - `NewSession`/`SwitchSession` RPC 映射为 `/api/sessions` 新建/恢复并等 SSE 重连后才回应。服务端策略拒绝的命令（裸 `Bash` `!` shell 直执、`ExportHtml`、`Fork`/`Clone`）作为普通失败 RPC 弹 fault，不静默丢失。
   - 桌面断开只断 HTTP/SSE，忙碌的服务端子进程留给 `--idle-timeout` 回收器（合上笔记本不打断回合）。其他浏览器答完权限卡时服务端把 `web_ui_resolved` 同时推给 `full_subs`，桌面收到后自动关闭对应弹窗。非内网环境请走 Caddy HTTPS。查看远端会话时本地文件/Git 面板顶部显示「此面板显示本地工作区」提示条。
