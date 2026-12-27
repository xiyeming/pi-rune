
> **Looking for faster, more stable channels (free Tailscale P2P, paid tunnels like cpolar/Oray, self-hosted FRP+Caddy) with verified prices and step-by-step guides?** See [High-Speed Channels Guide](high-speed-channels.md).

# Remote Access & Phone Connections

> Guide to pi-client's built-in remote Web server (`remote_web`) and Cloudflare Tunnel integration (`cf_tunnel`).
> A Chinese version is available at [remote-access.zh-CN.md](remote-access.zh-CN.md). Remote access is **off by default**.

## 1. Overview

pi-rune can run an embedded **HTTP + SSE Web server** on your machine so a phone (or another computer) browser can connect to dedicated `pi --mode rpc` sessions: send prompts, steer/abort, watch tool progress, and approve `pi-rune-guard` permission dialogs from the bottom of the page.

- **Isolated child sessions**: every remote session spawns its own `pi --mode rpc` supervisor via `pi-supervisor` with the bundled guard/todos/history extensions. It never hijacks or double-writes the desktop GUI's running session.
- **No heavy WebSocket stack**: pure `std::net` HTTP POST + Server-Sent Events (SSE), zero `tungstenite`/`axum` dependencies. The embedded single-file mobile page (`src/remote_web_page.html`) uses no external CDNs.
- **Direction vs M6 SSH**: M6 SSH is the desktop client connecting *out* to a remote Linux/macOS host over SSH; this feature opens a local service for phones/other devices to connect *into*.

## 2. Ways to Control Remote Access (Live)

| Control | Where | Actions |
|---|---|---|
| **Header globe icon** | Session header (next to terminal icon) | **Left-click**: live connect/disconnect (opening automatically switches loopback bind to `0.0.0.0` for phone LAN reachability and generates a token). **Right-click**: context menu (toggle, copy LAN/public pairing links, start/stop public tunnel, open built-in guide) |
| **Icon state color** | Globe icon ink | Grey = off; Green = remote Web listening; Accent/blue = public tunnel running |
| **`/remote` slash command** | Composer (also in `/` menu) | `/remote` toggle · `/remote on` · `/remote off` (stops web + tunnel) · `/remote public` (start quick public tunnel) · `/remote stop` (stop public tunnel, keep LAN) |
| **Command palette** | `Ctrl+K` / `Ctrl+Shift+P` | Toggle Web service · Copy remote pairing link to clipboard (prefers public URL) · Start public Cloudflare tunnel |
| **Settings console** | Settings → Security → Remote access | Switches, bind/port, token rotate/copy, pairing links, Cloudflare install/start/stop, named tunnel domain/token fields, expandable built-in manual |
| **Headless CLI** | `pi-client --serve` | Run the server without opening a desktop window |

Settings persist in `settings.json` (`remote_*`); when `remote_enabled` is true the desktop restores the local Web service on launch.


> **Live desktop ↔ web sync**: in embedded desktop mode, the phone page auto-connects to "桌面当前会话（实时同步）" (`desktop-live`), which shares the **same `pi --mode rpc` child process** as the desktop GUI. Desktop `pi::poll` broadcasts records to live SSE subscribers while web commands/replies are routed into the desktop's own supervisor. Permission dialogs resolve on both ends simultaneously. Picking another history file in the drawer opens it in an independent session instead.

## 3. LAN Phone Access (Same Wi-Fi)

1. Left-click the **globe icon** (or `/remote on`).
2. **Right-click** the globe icon and choose **Copy LAN pairing link** (or use Settings → Security).
   - Format: `http://192.168.x.x:4179/#token=<token>`.
3. Send the link to your phone and open it in the browser.
   - The `#token=` URL fragment is **never sent over HTTP**; the page exchanges it for an `HttpOnly` cookie via `POST /api/login`, then removes the fragment from the address bar.
4. Close access anytime with the header globe or `/remote off`.

## 4. External Internet Access via Cloudflare Tunnel

`cloudflared` dials out to Cloudflare's encrypted edge and forwards public HTTPS traffic to local `127.0.0.1:<port>` — no public IP or router port-forwarding needed, and traffic is encrypted with HTTPS. Keep pi-rune's remote bind on **`127.0.0.1`** when using a tunnel. The remote server does **not** filter on `Host`, so any tunnel hostname works as long as the token matches.

### 4.1 Temporary Domain (`*.trycloudflare.com`)

1. **Install `cloudflared` once**:
   - Click **下载安装 cloudflared** in Settings → Security → Remote access. Downloads from Cloudflare's official GitHub releases into `~/.config/pi-rune/bin/` (no sudo; prefers `gh release download`, falls back to `curl` with auto-detected `https_proxy` or local `127.0.0.1:7897` proxy). Linux gets a bare binary, Windows `.exe` (Windows ARM runs x64 via built-in emulation), macOS `.tgz` extracted via system `tar` and quarantine-cleared.
   - Or use your package manager (`pacman -S cloudflared`, `brew install cloudflared`, winget, official deb/rpm).
2. Click **启动临时隧道** (or `/remote public`). Spawns `cloudflared tunnel --no-autoupdate --protocol http2 --url http://127.0.0.1:<port>` (`http2` over TCP 443 is more reliable than QUIC on firewalled networks).
3. In 5–15s the status row shows `https://<words>.trycloudflare.com`.
4. Copy the **External pairing link** (`https://…/#token=<token>`) via the button or `Ctrl+K` → Copy remote pairing link, and open it on your phone.
5. Limitation: the temporary hostname changes every time the tunnel restarts; stopping the tunnel invalidates it immediately.

### 4.2 Your Own Domain (Named Tunnel — Fixed Address)

**Prerequisite**: a domain whose DNS (nameservers) is hosted on Cloudflare (free tier is fine).

**A. Dashboard + pi-rune buttons**
1. Open `https://one.dash.cloudflare.com/` → **Networks → Tunnels → Create a tunnel**.
2. Choose **Cloudflared**, name it (e.g. `pi-rune`), save.
3. Copy the **Tunnel Token** (`eyJ...`) shown in the connector command (`--token eyJ...`).
4. Go to **Public Hostname → Add a public hostname**:
   - Subdomain: `pi` (or your choice) · Domain: your domain (e.g. `pi.example.com`)
   - Type: `HTTP` · URL: **`127.0.0.1:4179`** (port must match pi-rune's remote port!)
   - Save public hostname.
5. In pi-rune Settings → Security → Remote access: enter `https://pi.example.com` in **自有域名**, paste the token in **命名隧道 Token**, click **启动命名隧道**.
6. The fixed pairing link `https://pi.example.com/#token=<token>` appears below. Token is stored in local `settings.json` and passed to cloudflared via the **`TUNNEL_TOKEN` environment variable** (never on process argv).

**B. CLI-managed (token never touches pi-rune settings)**

```bash
cloudflared tunnel login
cloudflared tunnel create pi-rune
cloudflared tunnel route dns pi-rune pi.example.com
```

`~/.cloudflared/config.yml`:

```yaml
tunnel: <UUID>
credentials-file: ~/.cloudflared/<UUID>.json
ingress:
  - hostname: pi.example.com
    service: http://127.0.0.1:4179
  - service: http_status:404
```

Run `cloudflared tunnel run pi-rune` (or `sudo cloudflared service install <Token>` as a system service). Leave the local Web service on in pi-rune and use `https://pi.example.com/#token=<token>` on your phone.

## 5. CLI `--serve` Reference

```bash
pi-client --serve [--bind <addr>] [--port <port>] [--token <secret>] [--dir <default-cwd>]
```

- Defaults come from `settings.json` (`127.0.0.1:4179` out of the box).
- `--token` falls back to the saved `remote_token` in `settings.json` when omitted or blank; if still blank it **auto-generates a random token** and prints it at startup (so `--bind 0.0.0.0` from the CLI never runs tokenless). `--port 0` binds an ephemeral free port (printed at startup).
- `Ctrl+C` stops the server process; child `pi` processes exit when their stdin pipe closes (EOF).
- Run `pi-client --help` for all CLI flags. (`--precompile-script-plugins [dir]` works at any argument position; `--help` does not open the GUI.)

## 6. Mobile UI & Security Model

- Cookie `pw_token` is `HttpOnly; SameSite=Strict` with no CORS headers (prevents cross-site CSRF); Bearer header only (`?token=` disabled) are also accepted for API calls.
- SSE sends a 400-frame ring snapshot followed by an authoritative `get_messages` response; runtime streaming refreshes are throttled (~600ms). Tool progress appears in a status strip.
- Permission dialogs render clean parsed `pi-rune:permission:v1` titles, code blocks and risk badges. Buttons disable on click; `/reply` broadcasts `web_ui_resolved` over SSE so all tabs close that card.
- **Token leak response**: click **重新生成** (Regenerate token) in Settings — every issued cookie and old pairing link is invalidated immediately. Or stop the tunnel / turn off the Web service.

## 7. Cross-Platform Matrix

| Feature | Windows 10/11 | macOS | Linux | Notes |
|---|---|---|---|---|
| Remote Web / `--serve` / `/remote` / header toggle | ✅ | ✅ | ✅ | Pure `std::net` |
| Cloudflare tunnels & auto-installer | ✅ | ✅ | ✅ | OS-specific asset matrix (`asset_for`) |
| M2 history & Handoff / M3 `ui.*` / M4 diff notes / M5 docs | ✅ | ✅ | ✅ | Platform-neutral Rust/JS |
| M6 SSH sessions & SSH terminal | ✅ | ✅ | ✅ | Win OpenSSH built in; pure-Rust local child timeout; **remote target host must be Linux/macOS** |
| M1 tmux persistent terminals & `term_*` | ⚠️ falls back | ✅ | ✅ | Native Windows has no tmux: falls back to plain PTY, hides tmux menu items and returns clear guidance from `term_*`; works inside WSL with tmux |

- **Client-style rendering**: assistant replies use open prose + Markdown-lite (headings, bold, inline code, lists, safe links) + syntax-highlighted code cards with copy buttons + `toolCallId`-paired collapsible tool cards with nested arguments/output + thinking folds; `/` and `@` use compact OpenCode-style single-row popovers with badges.
## 8. Mobile Web Interaction Features

- **Auto history load**: opens last active web session → desktop's active session → latest project `.jsonl` automatically; drawer supports history keyword search and new-session cwd creation.
- **`/` command completion**: popup sourced live from Pi `get_commands` (plus built-ins), prefix/substring ranked, touch & keyboard navigable.
- **`@` file completion**: debounced `GET /api/files` backed by `ignore::WalkBuilder` (respects `.gitignore`, skips heavy dirs, 8s cache) with click-to-insert paths (backticked when containing spaces).
- **Images**: renders base64 `image` blocks from user/tool messages with tap-to-zoom lightbox; 「图片」picker/camera button downscales via canvas to ≤1568px JPEG and sends as `images: [{type:"image", data, mimeType}]`.



- **502 Bad Gateway on phone**: local Web service off, Public Hostname port mismatch, or tunnel edge still converging (first ~5s).
- **Temporary URL not appearing**: check the log tail in the tunnel status row; confirm network reaches Cloudflare on TCP 443 (HTTP/2 mode).
- **401 / login prompt reappears**: token was regenerated or `#token=` fragment was cut off — copy the full pairing link again.

## 9. Developer Map & API

- Files: `apps/desktop/src/remote_web.rs` (HTTP/SSE/session pump), `apps/desktop/src/cf_tunnel.rs` (cloudflared manager), `apps/desktop/src/remote_web_page.html` (mobile SPA), integrations in `settings.rs` (Security card), `view.rs` (`remote_toggle`), `pi.rs` (`/remote`, auto-boot), `palette.rs`.
- Endpoints: `GET /api/health` (public), `POST /api/login`, `GET /api/overview`, `POST /api/sessions`, `POST /api/sessions/:id/command`, `POST /api/sessions/:id/reply`, `POST /api/sessions/:id/close`, `GET /api/sessions/:id/events` (SSE with 15s `: ping` keepalive and `X-Accel-Buffering: no`).
- Tests: default `cargo test --workspace` is fully offline (temp config dir override, port 0, fake `cloudflared` script with a shared cross-module global lock). Opt-in real public smoke test:
  `cargo test -p pi-client-desktop --lib live_cloudflared_quick_reaches_local_server_over_public_https -- --ignored --nocapture`

## 10. Built-in Hardening Against Hijacking

- **Brute-force defense**: 128-bit random tokens; empty tokens forbidden on non-loopback binds; per-IP login lockout (60s) after 6 failed attempts.
- **Anti-clickjacking & XSS**: strict CSP `script-src 'self'` (external `/app.js`, inline scripts blocked), `X-Frame-Options: DENY` + `frame-ancestors 'none'`, `Referrer-Policy: no-referrer`.
- **DNS rebinding & CSRF defense**: Host allowlist (loopback, local NIC IPs, tunnel hosts, saved custom domain, `*.trycloudflare.com`; extra hosts via Settings or `PI_RUNE_REMOTE_HOSTS`) + POST `Origin` check; `HttpOnly; SameSite=Strict` cookies with `Secure` added automatically on forwarded HTTPS.
- **No tokens in URLs/logs**: `?token=` query auth removed; pairing tokens travel only in the `#token=` fragment.
- **Command allowlist**: remote `/command` refuses `Bash` direct shell execution, `ExportHtml` arbitrary-path writes, `NewSession`/`SwitchSession` etc.; model command execution goes through `Prompt` and `guard` permission prompts.

### 10.1 Phone-Side Anti-Hijacking Hardening

- **Anti-phish visual badge**: a persistent machine-local secret (`remote_server_secret`, `0600` on Unix, never transmitted) derives a stable emoji + hex badge shown both on the desktop Settings remote card and the phone's `#secbar`. A phishing server cannot compute the same badge.
- **Zero-window fragment wipe**: `#token=` is stripped via `history.replaceState` synchronously *before* `/api/login` starts; `window.opener` cleared; token input uses `autocomplete="off"`.
- **Tapjacking-resistant approvals**: allow/approve buttons require a 700ms press-and-hold (deny/cancel stay single-tap, fail-safe); Android long-press context menu & selection suppressed; permission buttons verify `event.isTrusted` (scripted `.click()` rejected); hidden or framed pages cannot submit approvals.
- **CSPRNG tokens**: tokens come from OS CSPRNG via `getrandom` (128-bit entropy), replacing clock/PID hash tokens.
- **Live security strip on phone**: shows `🔒 HTTPS` vs `⚠ HTTP` status, the badge, and a one-tap on-phone checklist covering Android overlay/accessibility permissions and iOS configuration profiles / rogue root CAs.

### 10.2 Free Session Switching on Web

- The Sessions drawer groups `Desktop live session`, `Web sessions` (streaming/pending badges, one-tap close button for the child process) and `Recent history` (up to 200 entries, custom session name or first prompt, relative time, project filter chips + keyword search).
- **Process deduplication**: opening an `.jsonl` that is already open switches to the existing child; opening the desktop's current `.jsonl` switches to `desktop-live` instead of spawning a competing process. Resume paths must live inside the Pi session store.
- **Per-session permission queues**: permission cards are bucketed by session id and SSE handlers bind their session id, so background sessions never overwrite the visible transcript; a tap-to-jump banner alerts you when a background session needs approval.
- **Sticky choice**: reloading restores your last selected session first.
- **Auto-fallback & focus-free live bridge**: if desktop has no opened conversation, Web automatically opens the most recent real history session instead of an empty screen; the live bridge wakes and ticks via GUI waker + 50ms `wake_after`, so phone sync never requires focusing the desktop window. Top-right "切换会话" and title-row "切换 ▾" both open the switcher.

- **Cursor-paginated long histories**: page 1 (latest 40 messages) is read straight from the `.jsonl` tail by byte-offset cursor without waiting for child RPC startup or shipping full JSON; an on-page "load earlier" button prepends 40-message pages while preserving scroll position. Live RPC tail window stitches overlap-free with history pages; scroll jumps use instant behavior.
