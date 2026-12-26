# High-Speed Remote Access Channels: Pricing, Comparison & Step-by-Step Setup

> Prices and plan specs below were fetched live from the official pricing pages on **2026-12-26**. Vendors change pricing and promotions; always confirm the final checkout price on the linked official pages.

## 1. Quick Recommendation

| Option | Speed & Latency | Price (checked 2026-12-26) | Fixed Address | Phone App Needed? | Best For |
|---|---|---|---|---|---|
| **Tailscale Tailnet (top pick)** | **Fastest** for phone <-> your own PC. Direct WireGuard P2P after NAT traversal (no third-party relay); DERP relay fallback (HK/Tokyo etc.) | **Free Personal $0 forever** (paid plans are team features, not bandwidth) | Fixed `100.x` IP + fixed `*.ts.net` MagicDNS | Yes (official Tailscale app) | Your own devices connecting to each other — fastest & most private |
| **cpolar (commercial tunnel)** | Low-latency CN/HK nodes, stable fixed domain | Free 1Mbps; **¥99/yr 2Mbps** fixed subdomain; **¥149/yr 3Mbps** custom domain | Paid fixed subdomain / custom domain | No, browser only | No phone app, stable fixed URL in China |
| **Oray 花生壳** | Low-latency domestic nodes | Annual per-bandwidth pricing on dynamic promo page — watch for monthly data caps | Paid fixed domain | No | Users preferring a web dashboard in China |
| **Self-hosted VPS + FRP + Caddy** | **Fully controllable** — depends on VPS line quality & bandwidth (CN2 GIA / optimized HK/CN lines are fast) | VPS cost (e.g. ~¥60–200/yr CN promo VPS, or ¥20–60/mo HK optimized) | Your own fixed domain + IP | No | Long-term fixed entry without third-party tunnel limits |
| Cloudflare Tunnel (built-in) | Free & easy on good overseas links; mainland links may fluctuate, temp domains take ~15–30s edge propagation | Free | Temp random / named fixed | No | Temporary fallback or overseas links |

### Money-Saving Warning: Cloudflare Pro/Business Does NOT Speed Up Tunnels
Upgrading a Cloudflare zone to Pro or Business **does not** accelerate Cloudflare Tunnel traffic from mainland China. Cloudflare's real China network acceleration (China Network) requires an Enterprise custom contract and ICP filing — expensive and not recommended for individual remote access.

## 2. Tailscale (Free $0 at Full Speed)

### Official Pricing (checked at `https://tailscale.com/pricing` on 2026-12-26)
Tailscale moved to new plan names — older blog posts saying "free tier 3 users / 100 devices" describe legacy plans:
- **Personal — $0 (Free forever)**: **Unlimited user devices**, **up to 6 users**, up to 3 ACL groups, up to 50 tagged resources to start. A single user connecting phone + PC uses only 1 user seat — completely free.
- **Standard — $8 per user / month**; **Premium — $18 per user / month** (for teams & advanced ACL management).
- **P2P bandwidth is NOT paywalled** — free plan runs at full direct WireGuard speed.

### Why It Is Faster & Safer
- Once NAT traversal succeeds, encrypted WireGuard packets travel **directly** between phone and PC without relaying through a public tunnel server.
- Using `tailscale serve` publishes a fixed `https://<machine>.<tailnet>.ts.net` URL with an automatic Let's Encrypt certificate that is **reachable only inside your Tailnet** — invisible to public internet scanners.
- **Mainland China caveats (honest notes)**:
  - If NAT traversal fails (e.g. symmetric NAT), traffic relays via DERP servers (nearest usually HK / Tokyo / Singapore). For heavy relay use you can run a custom DERP server on your own VPS (`https://tailscale.com/kb/1118/custom-derp-servers`) at VPS cost (~¥20–40/mo).
  - Control plane & OAuth login servers are overseas — **first-time login on PC and phone may require a proxy/VPN** in mainland China. Ongoing P2P traffic relies far less on the control plane.

### Step-by-Step
1. **Install on PC**:
   - Arch: `sudo pacman -S tailscale && sudo systemctl enable --now tailscaled`
   - Debian/Ubuntu official script: `curl -fsSL https://tailscale.com/install.sh | sh`
   - macOS / Windows: download official client from `https://tailscale.com/download`.
2. **Log in on PC**: run `sudo tailscale up` and open the printed `https://login.tailscale.com/...` URL in a browser (or click "登录 Tailscale" in pi-rune Settings).
3. **Phone app**: install official Tailscale from App Store / Google Play / `https://tailscale.com/download/android`, log into the **same account**, and switch to Connected.
4. **One-click HTTPS acceleration in pi-rune**:
   - Settings → Security → Remote Access: ensure "启用远程 Web 服务" is ON (`127.0.0.1` bind works fine with serve and is safest).
   - Click **「开启加速并复制」** on the Tailscale row. pi-rune runs `tailscale serve --bg --yes <port>` for you and copies `https://<machine>.<tailnet>.ts.net/#token=<token>` to the clipboard.
   - Open that link in your phone browser (on the same Tailnet). Bookmark it — the domain never changes.
   - Stop mapping anytime with the row's **「关闭映射」** button (`tailscale serve reset`).
   - If socket permission is denied, run `sudo tailscale set --operator=$USER` once in a terminal.

pi-rune automatically allows `*.ts.net` and Tailscale NIC IPs in its Host allowlist — no manual whitelist save needed.

## 3. cpolar (Paid Tunnel, No Phone App Required)

Official pricing page: `https://www.cpolar.com/pricing` (all plans listed as **unlimited traffic** with a **21-day money-back guarantee**):

| Plan | Price | Bandwidth | Key Specs |
|---|---|---|---|
| Free | ¥0 forever | 1Mbps | Random subdomain (official docs note random URLs change within 24h), 1 process / 4 tunnels |
| **Base** | **¥99/year** | 2Mbps | **3 reserved fixed subdomains**, 8 tunnels/process |
| **Pro** | **¥149/year** | 3Mbps | **Custom domain support**, 5 reserved domains, 2 reserved TCP ports, end-to-end HTTPS |
| **Business** | **¥204/year** | 3Mbps | **IP allowlist tunnel access**, 1 wildcard domain, 8 reserved domains, 2 processes / 20 tunnels |
| NAS10/20M | from ¥600/year | 10 / 20Mbps | NAS high-bandwidth tier |
| NAS30M | ¥1800/year | 30Mbps | 30Mbps tier |

Steps:
1. Install Linux official script:
   ```bash
   curl -L https://www.cpolar.com/static/downloads/install-release-cpolar.sh | sudo bash
   ```
   Windows/macOS installers: `https://www.cpolar.com/download`. Local dashboard: `http://127.0.0.1:9200`.
2. Auth & test: `cpolar authtoken <YOUR_TOKEN>` then `cpolar http 4179`.
3. **Fixed subdomain (Base ¥99/yr+)**:
   - Dashboard → 预留 → 保留二级子域名: pick region and lowercase name, save.
   - Open `http://127.0.0.1:9200` → 隧道管理 → 隧道列表 → edit tunnel → domain type **二级子域名 (Sub Domain)** with your reserved name → update.
   - Copy the fixed `https://` URL shown under 状态 → 在线隧道列表.
4. **Custom domain (Pro ¥149/yr+) & ICP rule (from official docs)**:
   - Mainland regions (`cn`, `cn_vip`, `cn_top`) **require an ICP-filed domain**.
   - **No ICP filing? Pick Hong Kong (`hk`) or US (`us`) region — filing NOT required there.**
   - Reserve domain under 预留 → 保留自定义域名 → add the provided **CNAME** record at your DNS provider → configure custom domain in Web UI.
5. **Whitelist in pi-rune**: paste the fixed `https://` base into **「自有域名 / 外部穿透域名白名单」** and click **「保存白名单」** (whitelist only — does not launch Cloudflare tunnel). Then open on phone:
   `https://<your-fixed-domain>/#token=<access-token>`

## 4. Oray 花生壳

- Official pricing page: `https://hsk.oray.com/price/` (dynamically rendered promotional annual pricing with 10/16/32/50Mbps tiers — check the live page for exact yuan amounts).
- **Watch out for monthly data caps**: cheap entry tiers often limit you to e.g. 1GB/month, which long-context AI coding sessions easily exceed. Pick an **unmetered** plan.
- Map type HTTPS to `127.0.0.1:4179` → whitelist the shell domain via **「保存白名单」** → open `https://<shell-domain>/#token=<token>`.

## 5. Self-Hosted VPS + FRP + Caddy (Full Control)

Budget reference (not a guaranteed price): CN lightweight cloud promo VPS ~¥60–200/year (3–6Mbps) or Hong Kong CN2 GIA / optimized routes ~¥20–60/mo (no ICP needed with non-CN hosting regions). Pure text + SSE runs smoothly on 2–3Mbps VPS bandwidth; image-heavy use prefers ≥5Mbps.

Security: FRP's mapped port (`18443`) is bound **only to `127.0.0.1`** on the VPS via `proxyBindAddr`, so the public internet can ONLY enter through Caddy on 443 HTTPS (with automatic Let's Encrypt). Fields verified against official `frps_full_example.toml` / `frpc_full_example.toml`.

Generate token: `openssl rand -hex 32`.

VPS `/etc/frp/frps.toml`:
```toml
bindAddr = "0.0.0.0"
bindPort = 7000
proxyBindAddr = "127.0.0.1"
auth.method = "token"
auth.token = "YOUR_64_HEX_TOKEN"
transport.tls.force = true
```

Local PC `~/.config/frp/frpc.toml`:
```toml
serverAddr = "YOUR_VPS_PUBLIC_IP"
serverPort = 7000
auth.method = "token"
auth.token = "YOUR_64_HEX_TOKEN"
transport.tls.enable = true

[[proxies]]
name = "pi-rune-remote"
type = "tcp"
localIP = "127.0.0.1"
localPort = 4179
remotePort = 18443
```

VPS `/etc/caddy/Caddyfile` (DNS `A` record of `pi.example.com` points to VPS IP first):
```text
pi.example.com {
    encode zstd gzip
    reverse_proxy 127.0.0.1:18443 {
        header_up X-Forwarded-Proto https
    }
}
```

Firewall / cloud security group — open **ONLY**: `22/tcp` (SSH), `80/tcp` (ACME cert), `443/tcp` (+ `443/udp`), `7000/tcp` (frpc control, token+TLS protected). **Do NOT open `18443`.**

Run `frps -c /etc/frp/frps.toml` on VPS and `frpc -c ~/.config/frp/frpc.toml` on PC. Verify `https://pi.example.com/api/health` returns `"pi-rune-remote"`, whitelist `https://pi.example.com` in pi-rune via **「保存白名单」**, then open `https://pi.example.com/#token=<token>` on phone.

## 6. Security Reminders
Always compare the phone's **🛡 anti-phishing badge** with the desktop badge. Keep HTTPS for all public links. Never post pairing links publicly; click **重新生成令牌** on PC immediately if a link leaks (invalidates all old cookies/tokens).
