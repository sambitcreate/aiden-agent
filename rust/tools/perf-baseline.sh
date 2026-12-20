#!/bin/sh
# Wave 0 memory / size baseline of a prebuilt aiden-desktop binary (plan §3.1, W0-2).
#
#   rust/tools/perf-baseline.sh [path/to/aiden-desktop]
#
# Without an argument it uses rust/target/debug/aiden-desktop. It never builds (build first, e.g.
# `cargo build --locked -p aiden-desktop` or `--profile release-quick`), so it cannot push the disk
# under the build floor by itself.
#
# For each scene it renders offscreen with Rune's headless flags (--scene --snap --tree --settle
# --frames) into a throwaway --profile-dir and HOME: no window opens and nothing touches the real
# profile or Keychain. It records:
#   - timed runs (RUNS, default 3): wall/user/sys time, max RSS and (macOS) peak memory footprint
#     from `/usr/bin/time -l` (GNU `time -v` on Linux), which read the counters at process exit and
#     so cannot race a fast --snap exit;
#   - one live-sampled run (LIVE_FRAMES frames, default 240, so the process stays up long enough):
#     macOS `footprint` (largest phys_footprint sample and phys_footprint_peak, bytes) and the latest
#     `vmmap -summary` taken while it runs; Linux
#     /proc/<pid>/smaps_rollup. Sampling perturbs timing, so this run's time is not a baseline, and
#     samples can miss the end-of-run --snap readback/encode: `time -l`'s peak is the peak;
#   - binary size and section sizes (`size -m` + `otool -l` on macOS, `size -A` on Linux).
#
# Environment: SCENES (default "chat-history"), RUNS (3), THEME (light), FRAMES (4),
# LIVE_FRAMES (240; 0 skips the live run), SAMPLE_INTERVAL (0.25 s).
#
# Limits (state them next to any number this prints):
#   - --snap renders into one offscreen texture (Rune `render_runtime_to_offscreen`), not a window's
#     CAMetalLayer swapchain, and starts no background effect warming. It does not measure a live
#     window's drawable/compositor memory, so it is not proof of the persistent-blur Metal cost.
#   - The built-in chat-history scene seeds two chats with two short messages: this is app launch +
#     shell render footprint, not large-history memory (see the desktop `manual` bench for that).
#   - Other cargo jobs on the host skew time; the header prints the load average.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
workspace=$(cd "$here/.." && pwd)
repo=$(cd "$workspace/.." && pwd)

if [ "$#" -ge 1 ]; then
  exe=$1
else
  exe=${CARGO_TARGET_DIR:-$workspace/target}/debug/aiden-desktop
fi
if [ ! -f "$exe" ] || [ ! -x "$exe" ]; then
  echo "perf-baseline: no executable aiden-desktop at $exe" >&2
  echo "perf-baseline: build it first (cd rust && cargo build --locked -p aiden-desktop)" >&2
  exit 1
fi
case $exe in
  /*) ;;
  *) exe=$(cd "$(dirname "$exe")" && pwd)/$(basename "$exe") ;;
esac

os=$(uname -s)
case $os in
  Darwin | Linux) ;;
  *) echo "perf-baseline: unsupported OS $os (macOS and Linux only)" >&2; exit 2 ;;
esac

scenes=${SCENES:-chat-history}
runs=${RUNS:-3}
theme=${THEME:-light}
frames=${FRAMES:-4}
live_frames=${LIVE_FRAMES:-240}
interval=${SAMPLE_INTERVAL:-0.25}

root=$(mktemp -d "${TMPDIR:-/tmp}/aiden-perf-baseline.XXXXXX")
trap 'rm -rf "$root"' EXIT HUP INT TERM

# Never print absolute host paths: the binary is named relative to the checkout when it is inside it.
case $exe in
  "$repo"/*) shown_exe=${exe#"$repo"/} ;;
  *) shown_exe="(outside checkout) $(basename "$exe")" ;;
esac

scrub() {
  sed -e "s#$root#<tmp>#g" -e "s#$repo#<repo>#g" -e "s#${HOME:-/nonexistent-home}#<home>#g"
}

kv() {
  # One machine-readable line: `[perf:baseline] key=value ...`.
  echo "[perf:baseline] $*"
}

# --- Header -----------------------------------------------------------------------------------
bytes=$(wc -c < "$exe" | tr -d ' ')
if [ "$os" = Darwin ]; then
  mtime=$(stat -f '%Sm' -t '%Y-%m-%dT%H:%M:%S' "$exe")
  osver="macOS $(sw_vers -productVersion) $(uname -m)"
  load=$(sysctl -n vm.loadavg | tr -d '{}' | sed 's/^ *//;s/ *$//')
else
  mtime=$(date -r "$exe" '+%Y-%m-%dT%H:%M:%S')
  osver="Linux $(uname -r) $(uname -m)"
  load=$(cut -d' ' -f1-3 /proc/loadavg)
fi
commit=$(git -C "$repo" rev-parse --short HEAD 2>/dev/null || echo unknown)
dirty=clean
if ! git -C "$repo" diff --quiet HEAD 2>/dev/null; then dirty=dirty; fi
# The rustc the checkout resolves (rust-toolchain.toml through rustup), not necessarily the one
# that built a prebuilt binary.
rustc_version=$( (cd "$workspace" && rustc --version) 2>/dev/null || echo unknown)
free_kib=$(df -k "$workspace" | awk 'NR==2 {print $4}')
version=$(HOME="$root/version-home" "$exe" --version 2>/dev/null || echo unknown)

echo "== aiden-desktop perf baseline"
kv "binary=$shown_exe version=\"$version\" bytes=$bytes mtime=$mtime"
kv "commit=$commit tree=$dirty checkout_rustc=\"$rustc_version\" os=\"$osver\" loadavg=\"$load\" disk_free_gib=$((free_kib / 1048576))"
kv "scenes=\"$scenes\" runs=$runs theme=$theme frames=$frames live_frames=$live_frames"

# --- Binary sections ---------------------------------------------------------------------------
echo "== binary sections"
if [ "$os" = Darwin ]; then
  size -m "$exe" > "$root/size.txt"
  # Segment totals and the sections later waves track (__eh_frame: W4-4 unwind tuning).
  awk '
    /^Segment / { seg=$2; sub(":", "", seg); total[seg]=$3 }
    /Section (__text|__eh_frame|__unwind_info|__const|__gcc_except_tab|__cstring):/ {
      sec=$2; sub(":", "", sec); printf "[perf:baseline] section %s,%s=%s\n", seg, sec, $3
    }
    END { for (s in total) printf "[perf:baseline] segment %s=%s\n", s, total[s] }
  ' "$root/size.txt" | sort
  otool -l "$exe" > "$root/otool.txt"
  fixups=none
  if grep -q 'LC_DYLD_CHAINED_FIXUPS' "$root/otool.txt"; then fixups=LC_DYLD_CHAINED_FIXUPS
  elif grep -q 'LC_DYLD_INFO_ONLY' "$root/otool.txt"; then fixups=LC_DYLD_INFO_ONLY
  fi
  minos=$(awk '/LC_BUILD_VERSION/ {b=1} b && $1=="minos" {print $2; exit}' "$root/otool.txt")
  kv "load_commands fixups=$fixups minos=${minos:-unknown}"
elif command -v size > /dev/null 2>&1; then
  size -A "$exe" | awk '$1 ~ /^\.(text|eh_frame|eh_frame_hdr|rodata|data\.rel\.ro|gcc_except_table|data|bss)$/ {
    printf "[perf:baseline] section %s=%s\n", $1, $2
  }'
else
  kv "sections=unavailable (no size(1))"
fi

# --- Runs --------------------------------------------------------------------------------------
# render <dir> <scene> <frames>: the offscreen command line, in its own HOME and profile.
render_args() {
  printf '%s\n' --profile-dir "$1/profile" --scene "$2" --theme "$theme" --snap "$1/snap.png" \
    --tree "$1/tree.json" --settle --frames "$3"
}

check_render() {
  dir=$1; scene=$2
  if [ ! -s "$dir/snap.png" ]; then
    scrub < "$dir/log" >&2 || true
    echo "perf-baseline: no snapshot for $scene" >&2
    exit 1
  fi
  grep -q '"New Agent"' "$dir/tree.json" || {
    echo "perf-baseline: the $scene tree has no \"New Agent\"" >&2
    exit 1
  }
}

time_field() {
  # time_field <file> <label>: the number before `label` in BSD `time -l` output.
  awk -v label="$2" 'index($0, label) { print $1; exit }' "$1"
}

gnu_time=
if [ "$os" = Linux ] && /usr/bin/time -v true > /dev/null 2>&1; then gnu_time=/usr/bin/time; fi

for scene in $scenes; do
  echo "== scene $scene"
  i=1
  while [ "$i" -le "$runs" ]; do
    dir="$root/$scene-run$i"
    mkdir -p "$dir/home"
    # shellcheck disable=SC2046 # render_args prints one argument per line; none has spaces.
    if [ "$os" = Darwin ]; then
      if ! HOME="$dir/home" /usr/bin/time -l -o "$dir/time.txt" "$exe" $(render_args "$dir" "$scene" "$frames") \
        > "$dir/log" 2>&1; then
        scrub < "$dir/log" >&2 || true
        echo "perf-baseline: aiden-desktop failed on $scene (run $i)" >&2
        exit 1
      fi
      check_render "$dir" "$scene"
      real=$(awk '/ real / { print $1; exit }' "$dir/time.txt")
      user=$(awk '/ real / { print $3; exit }' "$dir/time.txt")
      sys=$(awk '/ real / { print $5; exit }' "$dir/time.txt")
      rss=$(time_field "$dir/time.txt" "maximum resident set size")
      peak=$(time_field "$dir/time.txt" "peak memory footprint")
      kv "scene=$scene run=$i real_s=$real user_s=$user sys_s=$sys max_rss_bytes=$rss peak_footprint_bytes=$peak"
    elif [ -n "$gnu_time" ]; then
      if ! HOME="$dir/home" "$gnu_time" -v -o "$dir/time.txt" "$exe" $(render_args "$dir" "$scene" "$frames") \
        > "$dir/log" 2>&1; then
        scrub < "$dir/log" >&2 || true
        echo "perf-baseline: aiden-desktop failed on $scene (run $i)" >&2
        exit 1
      fi
      check_render "$dir" "$scene"
      real=$(awk -F': ' '/Elapsed \(wall clock\)/ { print $2; exit }' "$dir/time.txt")
      user=$(awk -F': ' '/User time/ { print $2; exit }' "$dir/time.txt")
      sys=$(awk -F': ' '/System time/ { print $2; exit }' "$dir/time.txt")
      rss_kib=$(awk -F': ' '/Maximum resident set size/ { print $2; exit }' "$dir/time.txt")
      kv "scene=$scene run=$i wall=$real user_s=$user sys_s=$sys max_rss_bytes=$((rss_kib * 1024))"
    else
      # No GNU time: wall clock only (memory comes from the live run's smaps_rollup).
      start=$(date +%s)
      if ! HOME="$dir/home" "$exe" $(render_args "$dir" "$scene" "$frames") > "$dir/log" 2>&1; then
        scrub < "$dir/log" >&2 || true
        echo "perf-baseline: aiden-desktop failed on $scene (run $i)" >&2
        exit 1
      fi
      check_render "$dir" "$scene"
      kv "scene=$scene run=$i wall_s=$(($(date +%s) - start)) max_rss_bytes=unavailable"
    fi
    i=$((i + 1))
  done

  [ "$live_frames" -gt 0 ] || continue
  # Live-sampled run: the process renders live_frames frames so `footprint`/`vmmap` (or
  # smaps_rollup) can read it while it runs. Keeps the largest footprint sample.
  dir="$root/$scene-live"
  mkdir -p "$dir/home"
  # shellcheck disable=SC2046
  HOME="$dir/home" "$exe" $(render_args "$dir" "$scene" "$live_frames") > "$dir/log" 2>&1 &
  pid=$!
  samples=0
  best=0
  peak_best=0
  while kill -0 "$pid" 2> /dev/null; do
    if [ "$os" = Darwin ]; then
      footprint --noCategories -f bytes -p "$pid" > "$dir/footprint.txt" 2> /dev/null || true
      fp=$(awk '$1 == "phys_footprint:" { print $2; exit }' "$dir/footprint.txt")
      if [ -n "${fp:-}" ]; then
        samples=$((samples + 1))
        [ "$fp" -gt "$best" ] && best=$fp
        fp_peak=$(awk '$1 == "phys_footprint_peak:" { print $2; exit }' "$dir/footprint.txt")
        [ -n "${fp_peak:-}" ] && [ "$fp_peak" -gt "$peak_best" ] && peak_best=$fp_peak
        # Keep the latest complete vmmap summary: the one nearest the rendered steady state.
        if vmmap -summary "$pid" > "$dir/vmmap.tmp" 2> /dev/null && grep -q '^Physical footprint' "$dir/vmmap.tmp"; then
          mv "$dir/vmmap.tmp" "$dir/vmmap.txt"
        fi
      fi
    elif [ -r "/proc/$pid/smaps_rollup" ]; then
      cp "/proc/$pid/smaps_rollup" "$dir/smaps.tmp" 2> /dev/null && mv "$dir/smaps.tmp" "$dir/smaps_rollup" || true
      samples=$((samples + 1))
    fi
    sleep "$interval"
  done
  if ! wait "$pid"; then
    scrub < "$dir/log" >&2 || true
    echo "perf-baseline: aiden-desktop failed on the live $scene run" >&2
    exit 1
  fi
  check_render "$dir" "$scene"
  if [ "$os" = Darwin ]; then
    kv "scene=$scene live_frames=$live_frames footprint_samples=$samples phys_footprint_max_bytes=$best phys_footprint_peak_bytes=$peak_best"
    if [ -s "$dir/vmmap.txt" ]; then
      # The summary's TOTAL line and the physical footprint lines, without paths.
      grep -E '^(Physical footprint|TOTAL)' "$dir/vmmap.txt" | scrub | sed 's/^/[perf:baseline] vmmap /'
    else
      kv "scene=$scene vmmap=unavailable (process exited before a summary)"
    fi
  else
    if [ -s "$dir/smaps_rollup" ]; then
      grep -E '^(Rss|Pss|Pss_Anon|Anonymous|Private_Dirty):' "$dir/smaps_rollup" \
        | awk -v s="$scene" '{ printf "[perf:baseline] scene=%s smaps %s %s kB\n", s, $1, $2 }'
    else
      kv "scene=$scene smaps_rollup=unavailable (samples=$samples)"
    fi
  fi
done

echo "== done (offscreen --snap; not a live-window CAMetalLayer measurement)"
