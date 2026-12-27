
> **想把服务端直接部署到 VPS / NAS 自建运行（独立纯 Rust 二进制 `pi-rune-server`）？** 见 [`docs/self-hosted-server.zh-CN.md`](self-hosted-server.zh-CN.md) 的安全方案分析与部署手册。

# 高速远程连接通道指南：价格、对比与逐步操作（2026-12-26 官方价格实核）

> 本文所有价格与套餐参数均于 **2026-12-26** 从对应官网价格页实抓核对。厂商可能调整价格或活动，下单前请以附带的官方价格页实时显示为准。

## 一、结论先行：想要快、稳，怎么选？

| 方案 | 速度/延迟预期 | 价格（2026-12-26 核对） | 固定地址 | 手机要装 App 吗 | 最适合谁 |
|---|---|---|---|---|---|
| **Tailscale 点对点私网（首选）** | **最快**。P2P 打洞成功后手机↔电脑 WireGuard 直连，不经第三方中转；失败回退 DERP 中继（香港/东京等） | **免费 Personal $0 永久免费**（付费仅团队功能） | 固定 Tailscale IP + 固定 `*.ts.net` 域名 | **要装**（官方 Tailscale App） | **只是你自己的设备连自己电脑**，追求极速与最高私密性 |
| **cpolar（国内商业穿透）** | 国内/香港节点直连延迟低，固定域名稳定不变 | 免费 1Mbps；**99 元/年 2Mbps** 固定子域名；**149 元/年 3Mbps** 自定义域名 | 付费档固定二级域名/自有域名 | **不用装**，浏览器直接开 | 不想在手机装 App、国内使用为主、求稳 |
| **花生壳（Oray）** | 国内老牌节点，延迟低 | 按带宽/年计费，价格页动态活动报价（务必看清是否限月流量） | 付费固定壳域名 | 不用装 | 国内传统用户、偏好网页后台配置 |
| **自建 VPS + FRP + Caddy** | **完全可控**。取决于你选的 VPS 线路与带宽（国内或香港 CN2/直连优化线路极快） | VPS 月租/年付（约 ¥60~200/年国内促销轻量，或 ¥20~60/月香港优化机） | 完全由你决定的固定域名 + IP | 不用装 | 愿意折腾一次、长期固定自用、不想依赖第三方穿透服务 |
| Cloudflare 临时/命名隧道（内置） | 海外链路好时免费方便；国内经代理链路可能波动、临时域名需 15~30 秒传播 | 免费 | 临时随机 / 命名固定 | 不用装 | 临时应急、海外网络环境 |

### 重要避坑：Cloudflare 升级付费不会加速 Tunnel
给 Cloudflare 升级 **Pro / Business** 订阅**不会**加速 Cloudflare Tunnel 从中国大陆到边缘节点的连接（常规付费套餐面向网站 CDN/WAF）。Cloudflare 真正的中国网络专线加速（China Network）属于 **Enterprise 企业定制且要求域名 ICP 备案**，成本高昂，个人用户不建议为此付费升级。

---

## 二、方案一：Tailscale 点对点私网（首选，免费 $0 满速）

### 官方最新价格（2026-12-26 `https://tailscale.com/pricing` 实抓）
注意 Tailscale 已启用新套餐体系，网上旧帖写的「免费版 3 个用户 / 100 台设备」已是旧版规则：
- **Personal 免费版：$0（Free forever 永久免费）**
  - **不限个人设备数（Unlimited user devices）**
  - **最多 6 个用户（Up to 6 users）**
  - 最多 3 个 ACL 组、起步 50 个 tagged 资源
  - 你自己 1 个账号下的手机 + 电脑 + 平板使用，免费版完全够用。
- **Standard：$8 / 用户 / 月**；**Premium：$18 / 用户 / 月**（面向团队权限管理、更多 ACL 等）。
- **关键点：免费版与付费版的点对点直连速度一样，不按带宽收费。想快不需要付费。**

### 为什么它更快、更私密
- **速度**：NAT 打洞成功后数据包在你的电脑和手机之间点对点直传（WireGuard UDP 加密隧道），不经过第三方公网中转服务器，带宽和延迟接近直连网络。
- **私密性**：用 `tailscale serve` 映射出的 HTTPS 域名只在你的私网（Tailnet）内可达，**公网上任何人（包括黑客扫描器）都无法连接它**。
- **诚实边界（中国大陆网络须知）**：
  - 如果 NAT 打洞失败（如严格对称型 NAT 运营商网络），会走 Tailscale 的 DERP 中继服务器（就近通常香港/东京/新加坡），延迟会比纯 P2P 略高但仍稳定。追求极致中继速度可在自己的 VPS 上自建 DERP（官方文档 `https://tailscale.com/kb/1118/custom-derp-servers`），成本就是 VPS 费用（约 ¥20~40/月）。
  - Tailscale 控制面与登录服务在海外，**首次登录授权（Google/Microsoft/GitHub/Apple 等）在大陆网络下可能需要代理/VPN** 才能顺畅打开登录页面；手机 App 首次登录同理。连接建立后日常使用对控制面依赖很低。

### 逐步操作过程

#### 第 1 步：电脑安装并启动 Tailscale
- **Arch / Omarchy Linux**：
  ```bash
  sudo pacman -S tailscale && sudo systemctl enable --now tailscaled
  ```
- **Ubuntu / Debian 官方一键脚本**：
  ```bash
  curl -fsSL https://tailscale.com/install.sh | sh
  ```
- **macOS / Windows**：到官方下载页 `https://tailscale.com/download` 下载官方客户端安装并启动。

#### 第 2 步：登录电脑端
在终端执行（或直接在 pi-rune 设置卡片点「登录 Tailscale」按钮自动打开浏览器）：
```bash
sudo tailscale up
```
终端会输出一个 `https://login.tailscale.com/a/...` 链接，复制到浏览器打开并登录你的账号。

#### 第 3 步：手机安装 App 并登录**同一个账号**
- iPhone：App Store 搜索「Tailscale」（国区若没有请用外区 Apple ID）。
- 安卓：Google Play 或官网 `https://tailscale.com/download/android` 下载官方 APK。
- 打开 App 登录**与电脑完全相同**的账号，把开关切到 **Connected**。

#### 第 4 步：在 pi-rune 一键开启固定加密 HTTPS 加速链接
1. 打开 pi-rune **设置 → 安全 → 远程访问**，确认「启用远程 Web 服务」已打开（监听地址用「仅本机 `127.0.0.1`」最安全，也能配合加速链接工作）。
2. 找到新增的 **「⚡ 高速通道：Tailscale 点对点私网」** 卡片行，点 **「开启加速并复制」**。
   - 软件内部执行的是官方后台映射命令：`tailscale serve --bg --yes 4179`（把你的本地端口映射到 Tailscale 提供的固定 `https://<电脑设备名>.<tailnet名>.ts.net` 域名，Tailscale 自动申请免费 Let's Encrypt HTTPS 证书）。
   - 开启成功后，带访问令牌的完整配对链接（`https://<设备>.<尾网>.ts.net/#token=<令牌>`）**已自动复制到剪贴板**。
3. 把链接发到手机（仅自己可见的渠道），用手机自带浏览器打开即可。域名固定不变，可以收藏或「添加到主屏幕」。
4. 想关闭这个 HTTPS 映射时点同行的 **「关闭映射」**（内部执行 `tailscale serve reset`），不会断开 Tailscale 本身。

如果 Tailscale CLI 提示 socket 权限不足，在终端执行一次 `sudo tailscale set --operator=$USER` 授权你的普通用户操作 Tailscale 即可。

本软件已内置把 `*.ts.net` 与 Tailscale 网卡 IP 加入防重绑定 Host 白名单，无需手动保存。安全核对方式与其他通道相同：确认手机顶部防伪盾与电脑设置里显示的一致。

---

## 三、方案二：cpolar（付费国内穿透，手机免装 App）

### 官方价格（2026-12-26 `https://www.cpolar.com/pricing` 实抓）
官方价格页明确标注：**所有套餐不限流量，附 21 天退款保证**。

| 套餐 | 官方标价 | 带宽 | 关键功能与数量 |
|---|---|---|---|
| 免费版 Free | 永久免费 ¥0 | 1Mbps | 随机 URL 二级域名、随机 TCP 端口、1 在线进程 / 4 隧道 |
| **基础版 Base** | **99 元/年** | 2Mbps | 保留 **3 个固定二级子域名**、8 隧道/进程（含免费版功能） |
| **专业版 Pro** | **149 元/年** | 3Mbps | **可自定义域名**、保留 5 个域名、保留 2 个 TCP 地址、端到端 HTTPS 隧道 |
| **商业版 Business** | **204 元/年** | 3Mbps | **IP 白名单隧道访问**、1 个泛域名、8 个保留域名、6 个保留 TCP 地址、2 在线进程 / 20 隧道、优先客服 |
| NAS10/20M | 600 起/年 | 10M / 20Mbps | 面向 NAS 高带宽场景 |
| NAS30M | 1800 元/年 | 30Mbps | 面向极高带宽场景 |

**带宽怎么选**：
- 纯文本对话 + 流式回复：1~2Mbps 足够（Base 99 元/年性价比最高）。
- 经常发截图/图片、大段代码加载：建议 Pro 149 元/年（3Mbps）起步更顺滑。
- 免费版官方文档明确「随机公网地址 24 小时内会变化」，只适合临时测试。

### 逐步操作过程（官方文档流程）
#### 第 1 步：安装客户端
- **Linux 官方一键脚本**（安装后自带本地 Web 管理后台 `http://127.0.0.1:9200`）：
  ```bash
  curl -L https://www.cpolar.com/static/downloads/install-release-cpolar.sh | sudo bash
  ```
- **Windows / macOS**：到 `https://www.cpolar.com/download` 下载安装包安装。

#### 第 2 步：绑定 Authtoken 并测试隧道
在 cpolar 官网后台复制你的 Authtoken，然后执行（或在 Web UI `127.0.0.1:9200` 里配置）：
```bash
cpolar authtoken 在这里粘贴你的Authtoken
cpolar http 4179
```
执行后终端会显示公网转发地址（临时测试用随机地址即可访问验证）。

#### 第 3 步 A：固定二级子域名（需 Base 99 元/年及以上）
1. 登录 cpolar 官网后台 → 左侧 **「预留」→「保留二级子域名」**：
   - 选择服务器地区，名称填纯小写字母组合（如 `pirunexmy`），保存后复制这个子域名。
2. 浏览器打开本机管理界面 `http://127.0.0.1:9200` → 左侧 **「隧道管理 → 隧道列表」** → 找到隧道点 **「编辑」**：
   - 域名类型改为 **「二级子域名（Sub Domain）」**，填入刚保留的名称 → 点 **「更新」**。
3. 左侧 **「状态 → 在线隧道列表」** 中显示的固定公网 `https://` 地址就是你的长期固定地址（如 `https://pirunexmy.cpolar.cn` 或对应后缀）。

#### 第 3 步 B：绑定自己的域名（需 Pro 149 元/年及以上）——备案避坑必看
官方文档明确规则：
- **国内节点（`cn`、`cn_vip`、`cn_top`）的自定义域名必须已完成 ICP 备案**！
- **没有备案域名怎么办？选地区时选香港（`hk`）或美国（`us`）节点，就无需 ICP 备案！**
- 操作步骤：官网后台 **「预留 → 保留自定义域名」** 填入完整域名（如 `pi.example.com`）→ 获得系统分配的 CNAME 值 → 去你的域名注册商 DNS 管理添加一条 CNAME 记录指向它 → 回 `127.0.0.1:9200` Web UI 把隧道域名类型改为 **「自定义域名」** 并填入完整域名 → 更新。

#### 第 4 步：在 pi-rune 保存白名单并拼接手机链接（必做）
为防止 DNS 重绑定，本软件默认拒绝陌生 Host 域名。拿到固定公网地址后：
1. 把固定 HTTPS 地址（如 `https://pirunexmy.cpolar.cn`）粘贴到 pi-rune 设置远程访问里的 **「自有域名 / 外部穿透域名白名单」** 输入框，点旁边的 **「保存白名单」**（只加白名单，不会启动 Cloudflare 隧道）。
2. 在「访问令牌」行点「复制令牌」复制你的访问令牌。
3. 手机浏览器打开：
   ```text
   https://你的固定域名/#token=这里粘贴访问令牌
   ```
   令牌输入后页面会自动抹除地址栏片段并种下加密 Cookie，之后收藏纯域名即可。

---

## 四、方案二补充：花生壳（Oray）

- 官网：`https://hsk.oray.com/`，价格页：`https://hsk.oray.com/price/`。
- **价格说明（如实交代）**：花生壳价格页为前端动态渲染的实时活动报价（按年计费，页面列有 10Mbps / 16Mbps / 32Mbps / 50Mbps 等带宽档位），金额随活动浮动，请以你打开官网时的实时标价为准。
- **选购两个必看指标**：
  1. **流量限制**：部分低价入门档带 **「限 1GB/月」** 这类月流量额度！AI 编程会话上下文很大，一次长对话往返可能几 MB 到几十 MB，月用超 1GB 很容易——**务必选不限流量的版本**。
  2. **带宽**：纯文字 1~3Mbps 起步，多图建议更高。
- **操作步骤**：官网下载安装花生壳客户端并登录 → 控制台「添加映射」→ 选 HTTPS 类型 → 内网主机 `127.0.0.1`、内网端口 `4179`、外网域名用分配的固定壳域名 → 保存后同样执行上方「保存白名单」→ 手机访问 `https://壳域名/#token=令牌`。

---

## 五、方案三：自建 VPS + FRP + Caddy（最可控的公网高速固定专线）

### 预算参考（非承诺价）
- **国内轻量云促销机**：约 ¥60~200/年 入门机型，带宽常见 3~6Mbps 峰值，国内手机访问延迟极低且无需考虑跨境线路（用域名需备案，纯 IP+自有证书或解析按当地规则）。
- **中国香港 / 亚太优化线路 VPS**：常见 ¥20~60/月或年付特价机。想域名免备案又低延迟，优先选明确标注 **CN2 GIA / 直连优化回程** 的线路（普通国际线路高峰期丢包仍会慢）。
- **带宽计算**：瓶颈在 VPS 下行带宽（Mbps）。纯文本 + SSE 2~3Mbps 很流畅，常传图建议 ≥5Mbps；你电脑宽带上行（普遍 30Mbps 以上）通常不是瓶颈。

### 安全架构说明
下面的配置把 FRP 的代理映射端口 `18443` 强制只绑定在 VPS 的 **`127.0.0.1`**（`proxyBindAddr`），公网用户无法直接连这个端口；所有外部流量必须经过 **Caddy 的 443 HTTPS** 并携带 FRP 自身的强随机 Token + 强制 TLS 加密。配置字段已对照 FRP 官方最新 `frps_full_example.toml` / `frpc_full_example.toml` 核对。

### 逐步操作

#### 1. 生成强随机 Token
```bash
openssl rand -hex 32
```

#### 2. VPS 服务端配置 `/etc/frp/frps.toml`
从 `https://github.com/fatedier/frp/releases` 下载与 VPS 架构匹配的包，把 `frps` 放到 `/usr/local/bin/frps`，写入：
```toml
bindAddr = "0.0.0.0"
bindPort = 7000
# 关键：所有隧道映射端口只绑 VPS 本机回环，公网无法绕过 Caddy 直连！
proxyBindAddr = "127.0.0.1"
auth.method = "token"
auth.token = "这里粘贴你刚生成的64位强随机Token"
transport.tls.force = true
```

#### 3. 你电脑上的客户端配置 `~/.config/frp/frpc.toml`
同版本包里取出 `frpc` 放到 `/usr/local/bin/frpc`，写入：
```toml
serverAddr = "你的VPS公网IP"
serverPort = 7000
auth.method = "token"
auth.token = "这里粘贴与frps完全相同的强随机Token"
transport.tls.enable = true

[[proxies]]
name = "pi-rune-remote"
type = "tcp"
localIP = "127.0.0.1"
localPort = 4179
remotePort = 18443
```

#### 4. VPS 安装 Caddy 并配置自动 HTTPS
- 先在你的域名 DNS 里给 `pi.example.com` 加一条 **A 记录**指向 VPS 公网 IP。
- 按官方 `https://caddyserver.com/docs/install` 安装 Caddy，编辑 `/etc/caddy/Caddyfile`：
  ```text
  pi.example.com {
      encode zstd gzip
      reverse_proxy 127.0.0.1:18443 {
          header_up X-Forwarded-Proto https
      }
  }
  ```
  （Caddy 会自动申请并续期免费 Let's Encrypt 证书；`X-Forwarded-Proto https` 让 pi-rune 自动给登录 Cookie 加上 `Secure` 标记；Caddy 对 SSE 流式响应默认即时转发无需额外插件。）

#### 5. 防火墙与安全组端口清单
在 VPS 云控制台「安全组」和系统防火墙里**只放行**：
- `22/tcp`（SSH 管理）
- `80/tcp`（Caddy 申请/续期证书）
- `443/tcp` 与 `443/udp`（公网 HTTPS 访问）
- `7000/tcp`（你的电脑 frpc 连接服务端的控制通道，有强 token 与 TLS 保护；若家里是固定公网 IP 也可只对家庭 IP 开放）
- **不要放行 `18443`**！它只允许 VPS 本机的 Caddy 访问。

#### 6. 启动与验证
```bash
# VPS 上启动 frps 并重载 Caddy
/usr/local/bin/frps -c /etc/frp/frps.toml
systemctl reload caddy

# 你自己的电脑上启动 frpc
/usr/local/bin/frpc -c ~/.config/frp/frpc.toml
```
验证通过标准：浏览器或终端访问 `https://pi.example.com/api/health` 返回含 `"pi-rune-remote"` 的 JSON。
然后回到 pi-rune 设置，把 `https://pi.example.com` 填进 **「自有域名 / 外部穿透域名白名单」** 点 **「保存白名单」**，手机即可用 `https://pi.example.com/#token=<令牌>` 固定访问。

---

## 六、无论用哪个通道，都请保留的安全习惯
- 核对手机页面顶部的 **🛡 防伪盾** 与电脑「设置 → 远程访问」卡片上的标识完全一致（防假域名钓鱼）。
- 内网 HTTP 仅限可信家庭 Wi-Fi；公网请优先使用带 `https://` 的固定加密链接或 Tailscale 加密隧道。
- 配对链接不要发到公开群或文档；怀疑泄露随时回电脑点「重新生成令牌」，所有旧链接与已登录 Cookie 立即失效。
