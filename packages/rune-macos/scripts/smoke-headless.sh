#!/bin/bash
set -euo pipefail

package_dir="$(cd "$(dirname "$0")/.." && pwd)"
binary="$package_dir/dist/Aiden Rune.app/Contents/MacOS/aiden-rune"
output_dir="$package_dir/dist/smoke"
usage() {
  cat <<'USAGE'
Usage: scripts/smoke-headless.sh [--binary PATH] [--output DIRECTORY]

Render choice, local, local-auth, connect, chat, streaming, approval, and error
fixture scenes in both themes without a window. Check PNGs and accessibility JSON.
Build the app with scripts/build-app.sh first, or pass a built binary.
USAGE
}
while [ "$#" -gt 0 ]; do
  case "$1" in
    --binary|--output)
      [ "$#" -ge 2 ] || { usage >&2; exit 2; }
      if [ "$1" = --binary ]; then binary="$2"; else output_dir="$2"; fi
      shift 2 ;;
    --help|-h) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done
[ -x "$binary" ] || { echo "Missing executable: $binary" >&2; exit 1; }
command -v python3 >/dev/null || { echo 'python3 is required to validate artifacts.' >&2; exit 1; }
mkdir -p "$output_dir"
output_dir="$(cd "$output_dir" && pwd)"
export AIDEN_ANALYTICS=0

for theme in light dark; do
  for scene in choice local local-auth connect chat streaming approval error; do
    stem="$output_dir/$scene-$theme"
    "$binary" --scene "$scene" --theme "$theme" --size 1200x800 --scale 1 \
      --at 1 --snap "$stem.png" --tree "$stem.json" > "$stem.log" 2>&1
    python3 - "$stem.png" "$stem.json" <<'PY'
import json
import struct
import sys
from pathlib import Path

png = Path(sys.argv[1]).read_bytes()
if png[:8] != b"\x89PNG\r\n\x1a\n" or len(png) < 24:
    raise SystemExit(f"Invalid PNG: {sys.argv[1]}")
if struct.unpack(">II", png[16:24]) != (1200, 800):
    raise SystemExit(f"Unexpected PNG dimensions: {sys.argv[1]}")
tree = json.loads(Path(sys.argv[2]).read_text())
if not isinstance(tree, dict) or not tree.get("accessibility"):
    raise SystemExit(f"Missing accessibility tree: {sys.argv[2]}")
PY
    echo "Rendered: $scene ($theme)"
  done
done
echo "Headless artifacts: $output_dir"
