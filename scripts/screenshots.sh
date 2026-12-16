#!/usr/bin/env bash
# Regenerates every screenshot in docs/screenshots from the headless scenes.
# Requires a built debug binary: cargo build -p pi-client-desktop
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="${BIN:-./target/debug/pi-client}"
OUT="docs/screenshots"
mkdir -p "$OUT"
ROOT_CFG="$(mktemp -d)"
trap 'rm -rf "$ROOT_CFG"' EXIT

write_cfg() { # cfgdir json-extra
  local dir="$1" extra="${2:-}"
  mkdir -p "$dir/pi-rune"
  python3 - "$dir/pi-rune/settings.json" "$extra" <<'CFGEOF'
import json, sys
path, extra = sys.argv[1], sys.argv[2]
data = {"version": 1, "language": "zh-CN"}
if extra:
    data.update(json.loads(extra))
open(path, "w", encoding="utf-8").write(json.dumps(data, ensure_ascii=False))
CFGEOF
}

shot() { # cfgdir scene outfile [size]
  local cfg="$1" scene="$2" out="$3" size="${4:-900x720}"
  XDG_CONFIG_HOME="$cfg" "$BIN" --size "$size" --scene "$scene" --snap "$OUT/$out.png" >/dev/null 2>&1
}

BASE="$ROOT_CFG/base"
write_cfg "$BASE" '{}'

# Welcome page has some recent projects to list.
HOME_CFG="$ROOT_CFG/home"
write_cfg "$HOME_CFG" '{}'
cat > "$HOME_CFG/pi-rune/projects.json" <<'JSON'
{
  "version": 1,
  "active": null,
  "projects": [
    {"path": "/home/u/src/pi-rune", "name": "pi-rune", "opened": 1790000000},
    {"path": "/home/u/src/acme-api", "name": "acme-api", "opened": 1789900000},
    {"path": "/home/u/src/acme-web", "name": "acme-web", "opened": 1789800000}
  ]
}
JSON

shot "$BASE" demo main
shot "$BASE" palette palette
shot "$BASE" ask-multi-input ask-dock
shot "$BASE" session-menu session-menu
shot "$BASE" notice notices
shot "$BASE" extension-ui extension-ui
shot "$BASE" settings-appearance settings-appearance 900x1500
shot "$HOME_CFG" home home
shot "$BASE" close-confirm close-confirm
shot "$BASE" settings-shortcuts settings-shortcuts
shot "$BASE" settings-about settings-about
shot "$BASE" settings-security settings-security
shot "$BASE" plugin-approval plugin-approval
shot "$BASE" settings-notifications settings-notifications 900x1000
shot "$BASE" settings-extensions extensions 900x1500
shot "$BASE" plugins plugins
shot "$BASE" project-tree project-tree
shot "$BASE" todo todo
shot "$BASE" session-batch session-batch
shot "$BASE" session-batch-delete session-batch-delete
TERM_CFG="$ROOT_CFG/terminal"
write_cfg "$TERM_CFG" '{"terminal":"bottom","terminal_height":240}'
shot "$TERM_CFG" terminal terminal 900x860
shot "$BASE" git-files files
shot "$BASE" git-changes changes
shot "$BASE" git-history git-history
shot "$BASE" task-editor tasks
shot "$BASE" file-tabs file-tabs
shot "$BASE" usage usage

for bg in starfield warp; do
  dir="$ROOT_CFG/$bg"
  write_cfg "$dir" "{\"background\":\"$bg\",\"background_dim\":0.05,\"background_hex\":\"#2a1f4a\",\"background_to_hex\":\"#0a0a1e\",\"panel_alpha\":0.35,\"panel_blur\":0}"
  shot "$dir" demo "$bg"
done

# WGSL shader grounds do not render in Rune's headless snapshot (black); capture them from a real
# window on Hyprland with grim when available.
capture_live() { # outfile
  local out="$1"
  "$BIN" --scene demo >/dev/null 2>&1 &
  local pid=$!
  sleep 5
  local geom
  geom=$(hyprctl clients -j 2>/dev/null | python3 -c 'import json,sys; pid=int(sys.argv[1]); cs=json.load(sys.stdin); m=[c for c in cs if c.get("pid")==pid] or [c for c in cs if c.get("class")=="" and c.get("title")=="pi"]; print("%d,%d %dx%d" % (m[0]["at"][0], m[0]["at"][1], m[0]["size"][0], m[0]["size"][1]) if m else "")' "$pid" || true)
  if [ -n "$geom" ]; then
    grim -g "$geom" "$OUT/$out.png" || true
  fi
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}

# Opt-in only: this opens three temporary real windows (fluid / waves / cybergrid) on the
# desktop until grim captures each one. Pass SHADER_SHOTS=1 when the shader screenshots need
# regenerating; the normal run leaves the committed PNGs alone and pops up nothing.
if [ "${SHADER_SHOTS:-0}" = "1" ]; then
  if command -v hyprctl >/dev/null 2>&1 && command -v grim >/dev/null 2>&1; then
    echo "capturing shader backgrounds from three temporary windows (SHADER_SHOTS=1)…"
    for spec in \
      "fluid|#6d4aff|#00c2ff|1.4" \
      "waves|#00c6ff|#7c3aed|1.2" \
      "cybergrid|#ff4fd8|#00e5ff|1.2"; do
      IFS='|' read -r bg from to intensity <<<"$spec"
      dir="$ROOT_CFG/$bg"
      write_cfg "$dir" "{\"background\":\"$bg\",\"background_dim\":0.0,\"background_hex\":\"$from\",\"background_to_hex\":\"$to\",\"effect_intensity\":$intensity,\"panel_alpha\":0.35,\"panel_blur\":0}"
      XDG_CONFIG_HOME="$dir" capture_live "$bg"
    done
  else
    echo "SHADER_SHOTS=1 needs Hyprland (hyprctl) + grim; skipping shader captures" >&2
  fi
fi

echo "wrote $(ls "$OUT" | wc -l) screenshots to $OUT"
