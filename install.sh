#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$DIR/agy_statusline.rs"
BIN="$DIR/agy-statusline"
SETTINGS="$HOME/.gemini/antigravity-cli/settings.json"

echo "Compiling $SRC ..."
rustc --edition 2021 -O -C debuginfo=0 -C strip=symbols "$SRC" -o "$BIN"
chmod +x "$BIN"
echo "Built: $BIN"

mkdir -p "$(dirname "$SETTINGS")"
if [ -f "$SETTINGS" ]; then
  cp "$SETTINGS" "$SETTINGS.bak"
fi

python3 - "$SETTINGS" "$BIN" <<'PY'
import json, pathlib, sys
p = pathlib.Path(sys.argv[1])
bin_path = sys.argv[2]
raw = p.read_text(encoding="utf-8") if p.exists() else ""
cfg = json.loads(raw) if raw.strip() else {}
cfg["statusLine"] = {
    "type": "command",
    "command": bin_path,
    "enabled": True,
    "stack_with_default": False,
    "padding": 0,
}
p.write_text(json.dumps(cfg, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
PY

echo "已写入 agy statusLine 配置: $SETTINGS"
echo "重启 agy（或在 agy 内输入 /statusline enable）即可生效！"
