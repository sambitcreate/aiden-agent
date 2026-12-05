#!/bin/sh
# Offscreen smoke test of the built aiden-desktop binary (tests.md 3.3.2): --version, then every
# scene rendered with Rune's headless flags (--scene --snap --tree --settle) in light and dark,
# each into a throwaway profile and HOME. No window opens and nothing touches the real profile.
#   apps/aiden-desktop/scripts/smoke.sh [path/to/aiden-desktop]
# Without an argument it builds the binary (cargo build --locked) and uses it.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
workspace=$(cd "$here/../../.." && pwd)
if [ "$#" -ge 1 ]; then
  exe=$1
else
  target=${CARGO_TARGET_DIR:-$workspace/target}
  (cd "$workspace" && cargo build --locked -q -p aiden-desktop)
  exe=$target/debug/aiden-desktop
fi
[ -x "$exe" ] || { echo "Missing executable $exe" >&2; exit 1; }

root=$(mktemp -d "${TMPDIR:-/tmp}/aiden-desktop-smoke.XXXXXX")
trap 'rm -rf "$root"' EXIT HUP INT TERM

version=$(HOME="$root/home" "$exe" --version)
[ -n "$version" ] || { echo "--version printed nothing" >&2; exit 1; }

scenes="first-launch chat-history streaming approval-pending workspace-picker settings-appearance onboarding"
count=0
for scene in $scenes; do
  for theme in light dark; do
    out="$root/$scene-$theme"
    mkdir -p "$out/home"
    if ! HOME="$out/home" "$exe" --profile-dir "$out/profile" --scene "$scene" --theme "$theme" \
      --snap "$out/snap.png" --tree "$out/tree.json" --settle --frames 4 > "$out/log" 2>&1; then
      cat "$out/log" >&2 || true
      echo "aiden-desktop could not render scene $scene ($theme)" >&2
      exit 1
    fi
    [ -s "$out/snap.png" ] || { echo "Expected a non-empty snapshot for $scene ($theme)" >&2; exit 1; }
    case $scene in
      settings-appearance) expect='"Appearance"' ;;
      onboarding) expect='"Set up Aiden"' ;;
      *) expect='"New Agent"' ;;
    esac
    grep -q "$expect" "$out/tree.json" || {
      echo "The $scene ($theme) tree has no $expect" >&2
      exit 1
    }
    count=$((count + 1))
  done
done
echo "aiden-desktop $version rendered $count offscreen snapshots."
