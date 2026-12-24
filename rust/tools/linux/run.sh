#!/usr/bin/env bash
# Linux golden recipe (master plan 5.7, 7.3 item 7; tests.md 3.6 and 3.8).
#
# Runs inside rust/tools/linux/Dockerfile with the repository bind-mounted at /work:
#
#   docker build --tag aiden-rust-linux --file rust/tools/linux/Dockerfile rust/tools/linux
#   docker run --rm --volume "$PWD:/work" --volume aiden-rust-target:/target aiden-rust-linux goldens
#
# Modes:
#   goldens        run the golden profile on Linux (tree, rect and pixel goldens)
#   capture        capture Linux Chromium references with rust/tools/reference-shots
#   all            capture, then goldens (the first run that adds a story)
#
# Environment honoured on the way in: AIDEN_CAPTURE_SHARD / AIDEN_CAPTURE_STORY (capture a subset),
#   AIDEN_CAPTURE_MILESTONE (hide list, default v1.0; lib/v01-hidden.mjs),
# AIDEN_GOLDEN_ARGS (extra cargo test arguments, e.g. "-p aiden-feature-settings about").
set -euo pipefail

REPO=/work
RUST_DIR="$REPO/rust"
# The target lives on a mounted volume: the shared checkout's rust/target holds macOS artifacts.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/target}"

# Linux references and the pinned test font: the Liberation 2.1.5 faces checked in at
# rust/parity/fonts/liberation (exact bytes, SHA256SUMS beside them). They are the only Liberation
# faces fontconfig sees in the container, so the capture's Chromium and Rune shape text with the
# same files; Rune registers them through AIDEN_GOLDEN_FONT/_MONO/_FACES.
FONT_DIR="$RUST_DIR/parity/fonts/liberation"
export AIDEN_GOLDEN_PLATFORM=linux
export AIDEN_REFERENCE_PLATFORM=linux
export AIDEN_GOLDEN_FONT="${AIDEN_GOLDEN_FONT:-$FONT_DIR/LiberationSans-Regular.ttf}"
export AIDEN_GOLDEN_FONT_MONO="${AIDEN_GOLDEN_FONT_MONO:-$FONT_DIR/LiberationMono-Regular.ttf}"
export AIDEN_GOLDEN_FONT_FACES="${AIDEN_GOLDEN_FONT_FACES:-$(find "$FONT_DIR" -name '*.ttf' | sort | paste -sd: -)}"
export AIDEN_REFERENCE_FONT_SANS="${AIDEN_REFERENCE_FONT_SANS:-Liberation Sans}"
export AIDEN_REFERENCE_FONT_MONO="${AIDEN_REFERENCE_FONT_MONO:-Liberation Mono}"

# lavapipe is the only Vulkan device in the image; pin its ICD so wgpu never spends time probing.
if [[ -z "${VK_ICD_FILENAMES:-}" ]]; then
  icd="$(ls /usr/share/vulkan/icd.d/lvp_icd.*.json 2>/dev/null | head -n 1 || true)"
  if [[ -n "$icd" ]]; then
    export VK_ICD_FILENAMES="$icd"
  fi
fi

mode="${1:-all}"

# Installs the checked-in faces as the container's only Liberation fonts and proves fontconfig
# (Chromium's font source on Linux) resolves the pinned families to those files.
pin_fonts() {
  (cd "$FONT_DIR" && sha256sum --check --quiet SHA256SUMS) || {
    echo "run.sh: rust/parity/fonts/liberation does not match its SHA256SUMS" >&2
    return 1
  }
  rm -rf /usr/share/fonts/truetype/liberation /usr/share/fonts/truetype/liberation2 /usr/local/share/fonts/aiden-pinned
  mkdir -p /usr/local/share/fonts/aiden-pinned
  cp "$FONT_DIR"/*.ttf /usr/local/share/fonts/aiden-pinned/
  fc-cache --force >/dev/null
  local query file
  for query in "Liberation Sans" "Liberation Sans:bold" "Liberation Sans:italic" "Liberation Mono" "Liberation Mono:bold"; do
    file="$(fc-match --format '%{file}' "$query")"
    if [[ "$file" != /usr/local/share/fonts/aiden-pinned/* ]]; then
      echo "run.sh: fontconfig resolves '$query' to $file, not the pinned faces" >&2
      return 1
    fi
  done
  echo "run.sh: pinned test fonts $(find "$FONT_DIR" -name '*.ttf' -printf '%f ')"
}

# Captures must not touch /work/node_modules: that directory belongs to the macOS checkout and
# npm ci would replace its native binaries. The capture therefore runs in a throwaway copy with
# Linux dependencies installed; only rust/parity/reference/<shard>/<story>/linux-<variant>/ comes
# back to the repository.
capture() {
  pin_fonts
  local work=/tmp/aiden-capture
  mkdir -p "$work"
  echo "run.sh: syncing the capture inputs to $work"
  tar -C "$REPO" -cf - \
    --exclude=./node_modules \
    --exclude=./rust/target \
    --exclude=./build \
    --exclude=./.git \
    package.json package-lock.json tsconfig.json vite.config.ts component-sink.html \
    renderer main protocol resources rust/tools rust/parity/fixtures rust/parity/reference/RENDER_CONTRACT.json \
    | tar -C "$work" -xf -
  if [[ ! -d "$work/node_modules" ]]; then
    echo "run.sh: installing capture dependencies (npm ci)"
    (cd "$work" && npm ci --ignore-scripts --no-audit --no-fund >/dev/null)
  fi
  local args=(--milestone "${AIDEN_CAPTURE_MILESTONE:-v1.0}")
  if [[ -n "${AIDEN_CAPTURE_SHARD:-}" ]]; then
    args+=(--shard "$AIDEN_CAPTURE_SHARD")
  fi
  if [[ -n "${AIDEN_CAPTURE_STORY:-}" ]]; then
    args+=(--story "$AIDEN_CAPTURE_STORY")
  fi
  echo "run.sh: capturing Linux references with rust/tools/reference-shots ${args[*]}"
  (cd "$work" && node rust/tools/reference-shots/run.mjs "${args[@]}")
  echo "run.sh: copying the captured linux-* reference directories back to the repository"
  local source_dir="$work/rust/parity/reference"
  local count=0
  while IFS= read -r dir; do
    local relative="${dir#"$source_dir"/}"
    local target="$REPO/rust/parity/reference/$relative"
    # Replace, never merge: `cp -R dir existing` would nest a second copy inside the target.
    rm -rf "$target"
    mkdir -p "$(dirname "$target")"
    cp -R "$dir" "$target"
    count=$((count + 1))
  done < <(find "$source_dir" -type d -name 'linux-*' -prune)
  echo "run.sh: $count Linux reference director(ies) in the repository"
}

goldens() {
  pin_fonts
  echo "run.sh: lavapipe ICD ${VK_ICD_FILENAMES:-<none>}"
  vulkaninfo --summary | sed -n '1,40p' || true
  echo "run.sh: running the golden profile on Linux"
  cd "$RUST_DIR"
  # AIDEN_GOLDEN_ARGS narrows a local run; CI runs every golden test. --no-fail-fast: one failing
  # crate must not hide the results of the others.
  # shellcheck disable=SC2086 # the args are space-separated test filters
  cargo test --locked --no-fail-fast --test golden ${AIDEN_GOLDEN_ARGS:-}
}

case "$mode" in
  goldens)
    goldens
    ;;
  capture)
    capture
    ;;
  all)
    capture
    goldens
    ;;
  *)
    echo "run.sh: unknown mode '$mode' (goldens|capture|all)" >&2
    exit 2
    ;;
esac
