# Self-hosted server `pi-rune-server`: threat model & deployment guide

[简体中文](self-hosted-server.zh-CN.md) | **English**

`pi-rune-server` (crate `crates/pi-server`, package name `pi-rune-server`) is a standalone, headless Rust server that hosts remote coding sessions by spawning `pi --mode rpc` child processes. It embeds the same responsive mobile Web UI (`remote_web_page.html` / `.css` / `.js`) and `pi-rune-guard.js` extension as desktop `pi-client --serve`, and reuses workspace `pi-protocol` and `pi-supervisor` — with **no Rune / OpenCode GUI dependencies compiled into the binary** and `#![forbid(unsafe_code)]`.

> Runtime requirement: the server schedules sessions, HTTP/SSE, auth and tool approvals, but the model engine is still the external **Pi CLI**. Install Pi (`npm install -g --ignore-scripts @earendil-works/pi-coding-agent`) and sign in to a model on the server itself.

## 1. Desktop `--serve` vs `pi-rune-server`

| Mode | Where code & sessions live | Where the server runs | Best for |
|---|---|---|---|
| **A. `pi-rune-server` (this guide)** | On the VPS / home server (`--workspace` roots) | VPS, NAS, or hardened Docker container | Let AI work directly on a Linux server's workspaces from your phone; 24/7 home build box |
| **B. Desktop `--serve` / remote SSH** | On your own PC | Your PC (`pi-client --serve`) or a remote host reached over SSH from the desktop | Leaving home and reconnecting to your home PC (see [remote-access.md](remote-access.md)) |

Why a separate binary instead of running desktop `pi-client --serve` on a headless VPS?

- `pi-client --serve` lives in `pi-client-desktop`, which links the whole Rune/OpenCode GUI stack (X11/Wayland build deps, much larger binary and build time).
- `pi-rune-server` adds server-grade hardening: `--workspace` canonical-path allowlists, strict RPC command allowlist (raw `Bash` / `ExportHtml` over `/command` return 403), `readonly` policy (`--tools read`), HTTP request-smuggling guards (rejects `Transfer-Encoding` and duplicate `Content-Length`), keep-alive with per-connection request caps, concurrency slot limit (503 on overload, never unbounded thread spawn), and Host / Origin allowlists.

Build note: `pi-rune-server` is a workspace member, and Cargo parses every member manifest on `-p pi-rune-server` — so `../opencode/packages/desktop` must exist as a sparse checkout even though no GUI crates are compiled (CI and the Dockerfile both do this).

## 2. Security model — read before exposing a port

1. **Pi is a remote code execution agent.** Anyone with the token and a prompt can cause code execution on the server (subject to policy/approvals). Treat the access token like the server's SSH private key.
2. **Master token + scoped secondary tokens (not OS-level multi-tenancy).** The master token (`admin` scope) remains fully backward compatible and unrestricted. Secondary tokens support `admin` / `full` / `readonly` scopes and optional workspace restrictions. These are capability scopes, not OS user accounts: do not share one instance between mutually untrusted users — run **one instance/container per user** with separate `--state-dir`, `--port`, `--workspace` and Unix user when hard OS isolation is required.
3. **Guard is a guardrail, not a sandbox.** `pi-rune-guard` prompts on risky shell commands and out-of-workspace/sensitive file access, but relies on human approval. Keep OS/container isolation (`systemd` hardening, Docker `read_only` + `cap_drop: [ALL]`, dedicated low-privilege user).

Hardening built in (covered by unit + TCP integration tests):

- Master token stored in `<state>/server-token` with `0600` permissions (auto-generated strong random token when missing); constant-time comparison; `HttpOnly; SameSite=Strict` cookie (`Secure` behind HTTPS via `X-Forwarded-Proto`); master cookies invalidated immediately on master token rotation (restart after editing the master token file). Secondary tokens live in `<state>/tokens.json` as **SHA-256 hex hashes only** (`0600` file in a `0700` state dir) and can be minted, revoked and hot-reloaded online without restarting sessions.
- URL fragment pairing links `https://host/#token=…` — `#token=` never travels over HTTP, and the page exchanges it for a cookie and strips the fragment. `?token=` query auth is **rejected (401)**.
- Login brute-force rate limiting per real client IP + global window; `X-Forwarded-For` is only trusted with `--behind-proxy` from trusted proxies (default loopback; extra IPs via `PI_RUNE_TRUSTED_PROXIES`).
- Workspace jail: session `cwd` (after canonicalization) must be inside `--workspace`; `sessionPath` must be inside `<state>/sessions`. `--no-extensions` disables project `.pi` extensions by default (`--allow-project-extensions` opts in); `pi-rune-guard` is force-loaded from `<state>/guard/`.
- Resource caps: `--max-sessions` (default 8, max 64) child processes, `--idle-timeout` (default 1800 s) idle child reaper, max 128 concurrent HTTP connections, headers ≤ 32 KiB, body ≤ 12 MiB. Child `pi` processes receive stdin EOF and exit even if the server is `kill -9`ed (0 orphans verified).

## 3. Policies (`--policy`)

| Policy | Child `pi` behaviour | When to use |
|---|---|---|
| **`guarded`** (default) | `pi-rune-guard` in `smart` mode; risky commands/paths require browser approval; remote `/command` blocks raw Bash | Public/VPS daily use |
| `strict` | `pi-rune-guard` in `strict` mode — **every** tool call prompts for approval | Untrusted helpers or step-by-step supervision |
| `readonly` | Guard `smart` + `--tools read` — model only gets Pi's `read` tool (no bash/write/edit) | Code Q&A, review and debugging on untrusted code |
| `auto` | Guard `off`, approval extension **not loaded** — model executes tools freely | Throwaway isolated containers or fully trusted LAN only (startup prints a loud warning) |

`--allow-project-extensions` is off by default in all policies. User's previous "always allow" grants in `<state>/guard/permissions.json` are preserved when regenerating guard config.

## 4. CLI and environment reference

Run `pi-rune-server --help` for the authoritative list.

| Flag | Default / meaning |
|---|---|
| `--bind <IP>` | `127.0.0.1` (keep loopback behind Caddy/Nginx HTTPS; non-loopback requires a strong token) |
| `--port <PORT>` | `4179` (`0` = ephemeral free port) |
| `--workspace <DIR>` | Allowlist root for session `cwd`s (repeatable; aliases `--workspace-root`, `--dir`; default: cwd) |
| `--state-dir <DIR>` | State dir (`server-token`, `guard/`, `sessions/`, `.pi/`); default `$XDG_DATA_HOME/pi-rune-server` or `~/.local/share/pi-rune-server` |
| `--token-file <FILE>` | Read token from file, or generate a strong token with mode `0600` if missing (recommended) |
| `--token <STR>` | Pass token directly (visible in `ps`; not recommended on multi-user hosts) |
| `--policy <MODE>` | `guarded` (aliases `smart`), `strict`, `readonly` (alias `read-only`), `auto` (alias `off`) |
| `--max-sessions <N>` | Max live `pi` child processes (default 8, clamped 1–64; excess sessions get 429) |
| `--idle-timeout <SECS>` | Reap idle child processes after N seconds (default 1800; 0 disables; on-disk history remains resumable) |
| `--behind-proxy` | Trust `X-Forwarded-For` from trusted proxies (default `127.0.0.1`, `::1`) for rate limiting and `Secure` cookies |
| `--public-base <URL>` | Public base URL such as `https://pi.example.com` — adds its host to the Host allowlist and prints a full pairing link |
| `--extra-host <DOMAIN>` | Extra allowed Host header domain (repeatable) |
| `--allow-project-extensions` | Allow loading project `.pi/extensions` (off by default) |
| `--pi-bin <PATH>` | Path to the `pi` executable (default: `pi` from `PATH`) |

Environment variables:

- `PI_RUNE_SERVER_TOKEN` — token used when neither `--token` nor `--token-file` is given (explicit flags win).
- `PI_RUNE_TRUSTED_PROXIES` — comma-separated extra trusted proxy IPs appended to `127.0.0.1, ::1` for `--behind-proxy` XFF resolution.
- `PI_RUNE_REMOTE_HOSTS` — comma-separated extra allowed Host header names (equivalent to repeatable `--extra-host`).
- `PI_RUNE_SERVER_TOKEN` / `PI_RUNE_TRUSTED_PROXIES` are read at process start. Rotating the **master** token (`--token`, `--token-file`, `PI_RUNE_SERVER_TOKEN` or `server-token`) on disk still takes effect on restart; **secondary** tokens in `<state>/tokens.json` and extra workspace roots can be hot-reloaded online (see §6).

## 5. Deployment

### Option A — bare binary + hardened systemd + Caddy (recommended VPS setup)

Templates ship in `deploy/selfhost/pi-rune-server.service` and `deploy/selfhost/Caddyfile.example` (full step-by-step commands in [the Chinese walkthrough](self-hosted-server.zh-CN.md), sections 7.A):

1. Build: `cargo build --locked --release -p pi-rune-server` (with sibling `../opencode` sparse checkout `packages/desktop`, same as CI). Or download a prebuilt archive from GitHub Releases (5 targets: `linux-x64`, `linux-arm64`, `macos-arm64`, `macos-x64`, `windows-x64`; every archive includes `deploy/pi-rune-server.service` and `deploy/Caddyfile.example` plus `.sha256` checksums — systemd is only used on Linux).
2. Create a dedicated system user `pirune` (state dir `/var/lib/pi-rune-server`, workspace root `/srv/pi-workspaces`, owned by `pirune`). Run `sudo -u pirune pi auth` once so model credentials live in `/var/lib/pi-rune-server/.pi/agent`.
3. Install `pi-rune-server.service` to `/etc/systemd/system/` (verify with `systemd-analyze verify`), edit `--workspace` / `--public-base` / `--state-dir` to match your paths, then `systemctl daemon-reload && systemctl enable --now pi-rune-server`.
4. Point Caddy (`Caddyfile.example`: `reverse_proxy 127.0.0.1:4179` with `header_up X-Forwarded-Proto https`) at `127.0.0.1:4179`, keeping the server bound to `127.0.0.1` and running with `--behind-proxy` and `--public-base https://pi.example.com`.
5. Open the printed pairing link `https://pi.example.com/#token=<token>` on your phone.

### Option B — hardened Docker / Compose

`deploy/selfhost/Dockerfile` is a two-stage build (`rust:1-bookworm` builder → `node:22-bookworm-slim` runtime with Pi CLI installed, `tini` as PID 1, non-root `pirune` uid 10001, `HOME=/data`). The builder sparse-clones pinned `anomalyco/opencode` (`packages/desktop`, `ARG OPENCODE_REF`) into `/opencode` so Cargo workspace path dependencies resolve; `.dockerignore` at the repo root keeps `target/` and `.git` out of the build context.

1. By default Compose uses the image `CMD` (`pi-rune-server --bind 0.0.0.0 --port 4179 --state-dir /data --workspace /workspaces --token-file /data/server-token --policy guarded --behind-proxy`). Ports publish only to host loopback `127.0.0.1:4179:4179`.
2. To set `--public-base`, edit `deploy/selfhost/docker-compose.yml`: Compose `command:` **replaces** the image `CMD` rather than appending to it, so uncomment the provided **full** `command:` list (starting with `pi-rune-server`) and change `https://pi.example.com` to your domain. Keep `--bind 0.0.0.0` inside the container — omitting it binds container loopback and makes the published host port unreachable.
3. Edit the `./workspaces:/workspaces` bind mount to point at your concrete project directory (never `/` or `/var/run/docker.sock`) and `chown -R 10001:10001` it on the host.
4. Start and authenticate:
   ```bash
   cd deploy/selfhost
   docker compose up -d --build
   docker compose exec -e HOME=/data pirune-server pi auth
   docker compose exec pirune-server cat /data/server-token
   ```
5. Reverse proxy `https://pi.example.com` to `http://127.0.0.1:4179` with host Caddy/Nginx. Compose defaults enable `read_only: true` (with tmpfs `/tmp` and writable `/data`, `/workspaces` volumes), `cap_drop: [ALL]`, `no-new-privileges:true`, `pids_limit: 512`, `mem_limit: 4g`, `cpus: 2.0`.

### Option C — no public ports at all: Tailscale

Bind to the VPS's Tailscale IP (`--bind 100.x.y.z`) or keep `127.0.0.1` and run `tailscale serve --bg --yes 4179` for an automatic `https://vps.<tailnet>.ts.net` certificate (`*.ts.net` is already in the Host allowlist). Details in [high-speed-channels.md](high-speed-channels.md) / [中文](high-speed-channels.zh-CN.md).

## 6. Operations

- **Rotate master token (kick all master-token devices)**: write a new random token (`openssl rand -hex 16`, ≥ 24 chars for non-loopback binds) into the master token file and restart the service — old master cookies stop working immediately. To kick **one** secondary token without a restart or affecting other tokens/sessions, revoke it via the Admin API below.
- **Logs**: `journalctl -u pi-rune-server -f`. Audit logs record resolved client IP, action category (login ok/fail/lockout, session create/close/reap, approval reply) and policy — never tokens, prompt text or file contents.
- **Backups**: back up `<state>/sessions/` (`.jsonl` history) and `<state>/.pi/agent/` (Pi credentials/settings).

### 6.1 Multi-token scopes and Admin API

All `/api/admin/*` endpoints require an **`admin` scope** credential (the master token is `admin`; secondary `admin` tokens also work): missing/invalid credentials get `401`, non-admin tokens get `403`.

| Method & route | Behaviour |
|---|---|
| `GET /api/admin/tokens` | Returns a **JSON array** of metadata objects only: `id`, `name`, `scope`, `workspaces`, `created_at`. Never returns hashes or plaintext tokens. |
| `POST /api/admin/tokens` | Body `{"name":"...","scope":"full\|readonly\|admin","workspaces":["/optional/root"]}`. Generates a strong random 256-bit token (`random_hex(32)`), stores only its SHA-256 hash in `tokens.json`, and returns `{"id","token","name","scope","workspaces","created_at"}` — **plaintext `token` is returned only here, once**. `workspaces` may be omitted or `[]` (all server workspaces). |
| `DELETE /api/admin/tokens/<id>` | Revokes `<id>`: removes it from `tokens.json` and memory immediately. Other tokens and the master token keep working. |
| `POST /api/admin/tokens/revoke` | Same as DELETE, with JSON body `{"id":"<tokenId>"}`. |
| `POST /api/admin/reload` | Reloads `extra-workspaces.json` and `tokens.json` online (`{"ok":true,"count":N,"workspaces":[...]}` on success). Works on all platforms including Windows/macOS and remote admins. |

Scope semantics:

- **`admin`**: everything, including token administration and `/api/admin/reload`. Secondary `admin` tokens with non-empty `workspaces` are still confined to those workspaces for session operations; the **master token is unrestricted**.
- **`full`**: session create/prompt/command/reply/close, models get/set, messages, events SSE and overview within allowed workspaces. Gets `403` on all `/api/admin/*` routes.
- **`readonly`** (input alias **`read_only`** also accepted when minting or loading): **only** `GET /api/overview`, `GET /api/sessions/<id>/messages` (including `?rpc=1`), `GET /api/sessions/<id>/models`, `GET /api/sessions/<id>/events`, `GET /api/file-content`, `GET /api/symbol-defs` (plus `POST /api/logout`). Gets `403` on `POST /api/sessions`, mutating `/command` (`prompt`/bash/model etc.), `/reply`, `/set-model`, `/close`, `/api/files`, and all `/api/admin/*`.
- **Workspace restrictions**: a secondary token with non-empty `workspaces` can only create sessions whose canonical `cwd` equals or is inside one of those allowed directories (which must themselves be inside the server's original or added workspace roots). It gets `403` on every `/api/sessions/<id>/...` route for sessions outside its allowed roots, and sees only its allowed sessions/roots in `/api/overview`.
- Secondary tokens authenticate with `Authorization: Bearer <token>` (and also via `pw_token` cookie or `POST /api/login` with `{"token":"..."}`).

Examples:

```bash
MASTER=$(sudo cat /var/lib/pi-rune-server/server-token)
# Mint a full token (save the printed .token — it is never stored in plaintext):
curl -s -X POST -H "Authorization: Bearer $MASTER" -H "Content-Type: application/json" \
  -d '{"name":"mobile-full","scope":"full"}' http://127.0.0.1:4179/api/admin/tokens

# Mint a read-only reviewer token limited to one workspace:
curl -s -X POST -H "Authorization: Bearer $MASTER" -H "Content-Type: application/json" \
  -d '{"name":"reviewer","scope":"readonly","workspaces":["/srv/pi-workspaces/project-a"]}' \
  http://127.0.0.1:4179/api/admin/tokens

curl -s -H "Authorization: Bearer $MASTER" http://127.0.0.1:4179/api/admin/tokens
curl -s -X DELETE -H "Authorization: Bearer $MASTER" http://127.0.0.1:4179/api/admin/tokens/<id>
```

### 6.2 `tokens.json` schema and external edit + reload

`<state>/tokens.json` is a JSON array (an object `{"tokens":[...]}` is also accepted on load) with file mode `0600` (state dir `0700`). Only SHA-256 hex hashes are stored, never plaintext secondary tokens:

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

Field rules:

- `id`: unique identifier (admin-minted IDs are unique 8-char short hex; missing `id` on external entries defaults to the first 12 hex chars of `token_hash`). Duplicate IDs are rejected.
- `token_hash`: 64-character hex SHA-256 of the plaintext token. Generate with `printf %s "$TOKEN" | sha256sum` (or `shasum -a 256`).
- `scope`: `"admin"`, `"full"`, or `"readonly"` (`"read_only"` accepted as input alias).
- `workspaces`: optional array of canonical directory paths, each equal to or inside the server's effective workspace roots. Empty or omitted = all effective server workspaces.
- `created_at`: Unix seconds (defaults to `0` when omitted).

External edit flow (no restart, no interrupted sessions):

1. Compute the new token's hash and write a complete valid `tokens.json` with mode `0600` (prefer atomic write-temp-then-rename so readers never see a half-written file). Removing the file and reloading clears all secondary tokens.
2. Trigger reload via `POST /api/admin/reload` or control-socket `reload_tokens` below. Startup also loads `tokens.json`.
3. If the file is **malformed JSON or contains invalid entries/scopes/workspaces**, reload returns `{"ok":false,"error":"..."}` and **keeps the previously loaded valid tokens** — a bad write never wipes auth. A missing file is not an error and loads an empty secondary set (`count: 0`).

### 6.3 Online reload and added workspaces without `SIGHUP`

`pi-rune-server` deliberately does **not** use `SIGHUP` for reload. The crate is compiled with `#![forbid(unsafe_code)]`, and POSIX signal handler registration (`sigaction`/`signal` in `libc`) requires `unsafe` FFI (Rust's `std` offers no safe portable `SIGHUP` API). Instead, online control uses an authenticated HTTP admin endpoint and a local Unix domain socket, so running `pi` child processes and active sessions are **never restarted or interrupted**.

**Unix socket `<state>/control.sock`** (`#[cfg(unix)]` — Unix platforms only):

- Bound at startup after removing a stale socket file, mode `0600` inside the `0700` state dir. Removed on clean server shutdown.
- Protocol: one line-delimited JSON request per connection -> one JSON response line. Reads are non-blocking with a bounded 2-second overall deadline and 64 KiB cap, so a client that never sends a newline cannot hang the control thread.
- Same Unix user (`0600` socket) is required to connect — treat socket access as local admin access.

Commands:

| Request line | Success response | Notes |
|---|---|---|
| `{"cmd":"reload_tokens"}` | `{"ok":true,"count":N}` | Re-reads `tokens.json` immediately. Missing file -> `count:0`; malformed -> `{"ok":false,"error":"..."}` and previous tokens kept. |
| `{"cmd":"add_workspace","path":"/srv/new-project"}` | `{"ok":true,"workspaces":["/original/ws","/srv/new-project"]}` | Canonicalizes path and requires `is_dir`; nonexistent or non-directory paths return `{"ok":false,"error":"..."}`. |

`add_workspace` persists the extra roots to `<state>/extra-workspaces.json` (`0600`, JSON array of path strings) **before** applying them in memory, and loads that file on startup. Session `cwd` checks consult original `--workspace` roots plus these extra roots; **original `--workspace` roots are never removed**.

Client example (stdlib Python; `nc -U` also works if it supports UDS):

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

On Windows or for remote operators, use HTTP `POST /api/admin/reload` with an `admin` token. To add extra roots remotely (when local socket access is unavailable), edit `<state>/extra-workspaces.json` (JSON array of existing directory strings, `0600`) and call `POST /api/admin/reload`.

### 6.4 Read-only Prometheus `/metrics`

- Routes: `GET /metrics` (alias `GET /api/metrics`).
- Authentication: unauthenticated `200` **only when the direct TCP peer IP is loopback** (`127.0.0.1` or `::1`; X-Forwarded-For is not used for this decision). For any non-loopback direct peer IP, an `admin` credential is required — otherwise `401` (no credentials / invalid token) or `403` (non-admin token). Keep Prometheus on the host (or scrape via loopback tunnel) rather than exposing `/metrics` publicly.
- Content-Type: `text/plain; version=0.0.4; charset=utf-8`; Prometheus text format with `# HELP` and `# TYPE` lines and a trailing newline. **Never contains tokens, token hashes, prompt text or file paths.**

| Metric | Type | Meaning |
|---|---|---|
| `pi_rune_sessions_active` | gauge | Currently live `pi` child sessions in the registry |
| `pi_rune_sessions_created_total` | counter | Total newly spawned sessions (excludes `.jsonl` dedupe reuses) |
| `pi_rune_http_requests_total` | counter | HTTP requests handled (incremented per request) |
| `pi_rune_login_failures_total` | counter | Failed `/api/login` attempts |
| `pi_rune_rate_limit_rejections_total` | counter | Login requests rejected by login rate limiting (`429` lockouts) |
| `pi_rune_http_connections_current` | gauge | Occupied HTTP connection slots (RAII-guarded; returns to 0 when idle; a scrape itself briefly occupies 1 slot) |
| `pi_rune_sse_connections_current` | gauge | Currently active SSE event streams |
| `pi_rune_child_rss_bytes` | gauge | Sum of VmRSS in bytes of live `pi` children. **Linux-specific**: pure `std::fs` reads of `/proc/<pid>/status` `VmRSS` × 1024 for direct children matching live session cwds; non-Linux platforms report `0` |
| `pi_rune_tokens_configured` | gauge | Number of configured secondary tokens in memory |

Minimal Prometheus scrape config on the same host:

```yaml
scrape_configs:
  - job_name: pi-rune-server
    static_configs:
      - targets: ['127.0.0.1:4179']
```

## 7. Connecting clients

### Browser (primary)

Open the startup pairing link `https://<domain>/#token=<token>` (or `http://<tailscale-ip>:4179/#token=<token>`). The page trades the fragment token for an `HttpOnly` cookie (7-day validity, revoked on token change) and immediately removes `#token=` from the address bar.

### HTTP / SSE API (`Authorization: Bearer <token>`)

Bearer credentials can be the master token or any non-revoked secondary token (scope and workspace rules in §6.1 apply).

```bash
TOKEN=$(sudo cat /var/lib/pi-rune-server/server-token)
BASE="https://pi.example.com"

curl -s "$BASE/api/health"                                               # unauthenticated
curl -s -H "Authorization: Bearer $TOKEN" "$BASE/api/overview?recent=5"
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"cwd":"/srv/pi-workspaces"}' "$BASE/api/sessions"                  # cwd under --workspace (or added extra root) and token workspaces
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"command":{"type":"prompt","message":"Hello"}}' "$BASE/api/sessions/<sessionId>/command"
curl -N -H "Authorization: Bearer $TOKEN" "$BASE/api/sessions/<sessionId>/events"
```

- More session endpoints: `GET /api/sessions/<sessionId>/messages?rpc=1` (messages + `busy` + `model`), `/models`, `POST .../set-model`.
- File search and reading (workspace-jailed):
  - `GET /api/files?cwd=<dir>&q=<query>` searches files under a workspace root (`full`/`admin` scopes only; `readonly` gets `403`).
  - `GET /api/file-content?path=<absolute or relative path>&cwd=<optional workspace root>` reads a single text file so remote desktop clients can open file links. Allowed for **`admin`**, **`full`**, and **`readonly`** tokens (master/admin/full/readonly all pass; unauthenticated requests get `401`), subject to both the token's `workspaces` restriction and the server's effective workspace roots. If `path` is relative it is resolved against `cwd` (when given and allowed) or the principal's first allowed workspace. Both `path` and `cwd` must canonicalize inside effective workspace roots and the token's allowed roots — outside paths, `..` escapes and symlinks resolving outside the jail return `403`.
  - `GET /api/symbol-defs?names=<comma-separated symbols>&cwd=<optional workspace root>` locates definition lines for backticked code symbols in replies so remote inline-code symbol links jump straight to the definition. Allowed for **`admin`**, **`full`**, and **`readonly`** tokens; `cwd` must canonicalize inside both effective and token workspaces (`403` otherwise). `names` accepts at most 16 valid identifiers (`400` when missing/empty after filtering). The server runs a bounded lexical definition scan (`readonly` safe: skips `.git`/`node_modules`/`target`/`venv` etc., files ≤512 KiB, 2.5 s soft budget) and returns `{ "symbols": { "<name>": [{ "path": "<relative to cwd>", "line": <1-based>, "column": <byte col>, "text": "<preview>" }] } }`.
  - Response on a regular file: `200` with `{"path": "<canonical path>", "rel": "<path relative to matched workspace root>", "size": <total bytes>, "mtimeMs": <mtime unix ms>, "truncated": bool, "binary": false, "content": "<text>"}`. Text larger than **512 KiB** is cut to the first 512 KiB (`truncated: true`, trimmed at a valid UTF-8 boundary). If a NUL byte appears in the first 8 KiB, the file is treated as binary and returns `{"path": "...", "binary": true, "size": <bytes>, "content": null, "truncated": false}`. Nonexistent files return `404`, directories/non-regular files `400` (and missing `path` `400`).
- SSE query options on `GET .../events`: default (no params) replays the last ≤400 web frames for browser bootstrapping. `?live=1` skips history replay and suppresses the automatic `sse_connect` `GetMessages` nudge. `?live=1&full=1` subscribes to a separate **lossless native pi frame stream** (`full_subs`) carrying raw `Event` JSON, `Response` JSON and all `extension_ui_request` methods (including `setStatus`/`setWidget`/`setTitle`/`set_editor_text` which web projection omits), in native pi keys, plus lightweight `web_ui_resolved` broadcast frames (so another browser answering a permission card also closes it in desktop). `full` subscribers never receive web history replay (desktop remote backend uses this).
- Permission replies: `POST /api/sessions/<sessionId>/reply` with body `{"id":"<requestId>","confirmed":true}` (or `{"id":"...","value":"允许一次"}` for string options). `web_ui_resolved` broadcasts close the same card in other open tabs.

### Desktop `pi-client` GUI window (native remote backend — supported)

The desktop GUI window **can now use a `pi-rune-server` instance directly as its native session backend** via `remote_backend.rs` (an `AgentSupervisor` wrapper in `state.supervisor` holding either a local `Supervisor` or a `RemoteSupervisor`, so transcript, streaming, composer, steering, models, thinking levels, todos and guard approval dialogs render natively in the Rune window):

1. Configure servers in UI via **either quick entry or Settings** (both open the **same modal dialog**):
   - **Quick entries** (no page navigation; modal sits above your current session and keeps the draft): click the **server icon** in the session header for a menu to create a session on any server, edit any server's config in place, **Add remote server…** or **Manage all servers…**; or click the small **`▾` chevron** next to a project `+` button in the sidebar and choose `+ Add remote server…` / `Manage remote servers…`. Command palette (`Ctrl/Cmd+K`) also has `Add remote server…`, `Manage remote servers…` and `New remote session · <name>` items.
   - **Settings**: **Settings › General › Remote servers (`pi-rune-server`)** manages the full profile list (Add / Edit / Test / Refresh / Delete / Set global default), plus project default target and global default target (`Local` or `Last chosen target`).
   - Profiles persist in `<config>/remote-servers.json` (`0600` file, `0700` dir, atomic rename; previous `settings.json` single URL/token fields are migrated into the first profile once). In the modal the **token is masked by default** (Show / edit to reveal; paste supported), URL is validated, and **Test connection** runs in the background against `/api/health` + `/api/overview` (reports `policy`, workspaces to pick from and latency; friendly errors for 401 and Host allowlist 403). Use **`full` or `admin` scope** tokens for interactive desktop sessions (`readonly` tokens can read and `/api/file-content` but `/command` POSTs return 403, which the desktop shows as clear faults). Editing URL/token affects new connections; already-running sessions keep their existing connection until re-opened.
2. **Mixed local & remote sessions concurrently**:
   - Every session/draft has its own `SessionOrigin` and `SessionTarget` carried across background parking. Sidebar rows show **`本地` / `远程` / `SSH` badges** (`Local` / `Remote` / `SSH` in English UI), the header shows the current origin badge, and the composer has a `Run target` chip row (showing remote cwd & policy for remote sessions).
   - Server `recentFiles` and live `sessions` are merged and deduped into `.jsonl` paths and placed under the matching local project tree (directory mapping via explicit binding / workspace roots; unmatched ones sit in a `Remote sessions (other folders)` group). The sidebar `All / Local / Remote` filter narrows by origin.
3. **Choosing where a new session runs**:
   - Project **`+`** creates a lazy draft using project/global default target; the adjacent **`▾`** dropdown explicitly picks `Local`, `SSH` (when bound) or any configured server. `New session` / `/new` follows the same default rule; `/new local` forces local and `/new remote [name]` picks a server by name (or first configured server when unnamed).
   - On an **unstarted draft** the composer `Run target` chip is clickable to switch target instantly (lazy — nothing spawned yet); after first prompt/attach it becomes locked read-only (tooltip explains starting a new session or Handoff).
4. **Isolation, lifecycle & remote files**:
   - Local child process cap (`MAX_LIVE_SESSIONS = 6` and idle sleep) counts only real local/SSH child processes; HTTP remote sessions have their own attach cap (`24`) so remote tabs never evict local `pi` children or get evicted by them.
   - Clicking a sidebar local `.jsonl` opens a local `pi`. Remote row `Hide` uses a separate `remote-hidden.json`; remote rows never trigger local file deletion or local `hidden.json` writes. Permanent deletion of server `.jsonl` files is intentionally not exposed in this phase. Renaming the open remote session uses `SetSessionName`.
   - Remote Todo loads via whitelisted `GetEntries` (tag `entries`); `@` file completion on remote sessions queries the server's `GET /api/files?cwd=…&q=…` (never inserts local-only paths); Markdown and tool file links on remote sessions fetch `GET /api/file-content` in the background and open in a **read-only** viewer (`Ctrl+S` is disabled and never writes locally; >512 KiB previews show truncated notice).
   - `NewSession`/`SwitchSession` over RPC create/resume via `/api/sessions` and wait for SSE re-attach before responding. Commands refused by server policy (raw `Bash` `!` mode, `ExportHtml`, `Fork`/`Clone`) become ordinary failed RPC responses with fault notices.
   - Disconnecting (`shutdown()` / close view) disconnects HTTP/SSE and leaves busy server children to the server's `--idle-timeout` reaper. When another browser answers a guard card, `web_ui_resolved` also reaches `full_subs` and closes the dialog on desktop. Use HTTPS (`--behind-proxy` + Caddy) off-LAN. Local Files/Git panels show a banner noting they display the local checkout while a remote session is active.
