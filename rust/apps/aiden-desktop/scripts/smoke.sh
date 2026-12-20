#!/bin/sh
# Offscreen smoke test of the built aiden-desktop binary (tests.md 3.3.2): --version,
# --unwind-check, --list-scenes, every scene rendered with Rune's headless flags
# (--scene --snap --tree --settle) in light and dark, and 3 deterministic --script replays,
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

# Self-checks must never create or touch a profile directory or HOME.
probe_home="$root/probe-home-unused"

version=$(HOME="$probe_home" "$exe" --version)
[ -n "$version" ] || { echo "--version printed nothing" >&2; exit 1; }

unwind_out=$(HOME="$probe_home" "$exe" --unwind-check 2>&1) || {
  echo "--unwind-check failed: $unwind_out" >&2
  exit 1
}

scenes=$(HOME="$probe_home" "$exe" --list-scenes)
[ -n "$scenes" ] || { echo "--list-scenes printed nothing" >&2; exit 1; }

if [ -e "$probe_home" ]; then
  echo "Self-check flags unexpectedly created $probe_home" >&2
  exit 1
fi

printf '%s\n' "$scenes" | grep -qx 'inline-visuals' || {
  echo "--list-scenes did not include inline-visuals" >&2
  exit 1
}

scene_count=0
count=0
for scene in $scenes; do
  scene_count=$((scene_count + 1))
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
      settings-appearance)
        grep -q '"Appearance"' "$out/tree.json" || {
          echo "The $scene ($theme) tree has no \"Appearance\"" >&2
          exit 1
        }
        ;;
      onboarding)
        grep -q '"Set up Aiden"' "$out/tree.json" || {
          echo "The $scene ($theme) tree has no \"Set up Aiden\"" >&2
          exit 1
        }
        ;;
      inline-visuals)
        grep -q '"Plan options"' "$out/tree.json" || {
          echo "The $scene ($theme) tree has no \"Plan options\"" >&2
          exit 1
        }
        grep -q '"Signups review"' "$out/tree.json" || {
          echo "The $scene ($theme) tree has no \"Signups review\"" >&2
          exit 1
        }
        ;;
      *)
        grep -q '"New Agent"' "$out/tree.json" || {
          echo "The $scene ($theme) tree has no \"New Agent\"" >&2
          exit 1
        }
        ;;
    esac
    count=$((count + 1))
  done
done

[ "$scene_count" -ge 8 ] || {
  echo "Expected at least 8 registered scenes from --list-scenes, got $scene_count" >&2
  exit 1
}

run_replay() {
  replay_name=$1
  replay_scene=$2
  replay_script="$here/replays/$replay_name.json"
  [ -f "$replay_script" ] || { echo "Missing replay script $replay_script" >&2; exit 1; }
  out="$root/replay-$replay_name"
  mkdir -p "$out/home"
  if ! HOME="$out/home" "$exe" --profile-dir "$out/profile" --scene "$replay_scene" --theme light \
    --script "$replay_script" --at mark:end+0.1 --settle \
    --snap "$out/snap.png" --tree "$out/tree.json" > "$out/log" 2>&1; then
    cat "$out/log" >&2 || true
    echo "aiden-desktop replay $replay_name failed on scene $replay_scene" >&2
    exit 1
  fi
  [ -s "$out/snap.png" ] || { echo "Expected a non-empty snapshot for replay $replay_name" >&2; exit 1; }
  [ -s "$out/tree.json" ] || { echo "Expected a non-empty tree for replay $replay_name" >&2; exit 1; }
}

replay_count=0

run_replay chat-switch chat-history
awk '
  /"key": "chat-title"/ { found=1; next }
  found && /"label": "Summarize the notes"/ { ok=1; exit }
  found { found=0 }
  END { exit !ok }
' "$root/replay-chat-switch/tree.json" || {
  echo "Replay chat-switch did not switch chat-title to \"Summarize the notes\"" >&2
  exit 1
}
replay_count=$((replay_count + 1))

run_replay streaming-stop streaming
awk '
  /"key": "agent-activity-label"/ { found=1; next }
  found && /"text": "Stopping…"/ { ok=1; exit }
  found { found=0 }
  END { exit !ok }
' "$root/replay-streaming-stop/tree.json" || {
  echo "Replay streaming-stop did not transition agent-activity-label to \"Stopping…\"" >&2
  exit 1
}
if grep -q '"text": "Responding…"' "$root/replay-streaming-stop/tree.json"; then
  echo "Replay streaming-stop still shows \"Responding…\" after Stop" >&2
  exit 1
fi
replay_count=$((replay_count + 1))

run_replay approval-accept approval-pending
grep -q '"text": "This approval is no longer waiting\."' "$root/replay-approval-accept/tree.json" || {
  echo "Replay approval-accept did not dispatch the approval decision" >&2
  exit 1
}
replay_count=$((replay_count + 1))

echo "aiden-desktop $version: $unwind_out; rendered $count offscreen snapshots across $scene_count scenes; verified $replay_count replays."
