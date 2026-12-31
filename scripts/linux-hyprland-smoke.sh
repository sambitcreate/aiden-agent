#!/usr/bin/env bash
# Manual / VM headless Hyprland + PipeWire smoke verification for Aiden Agent
# on Arch Linux and Omarchy.
#
# What this script verifies inside an isolated private D-Bus + XDG session:
#   1. Headless Hyprland compositor startup (AQ_BACKENDS=headless,
#      WLR_BACKENDS=headless, LIBSEAT_BACKEND=noop, WLR_HEADLESS_OUTPUTS=1)
#   2. PipeWire + WirePlumber startup (socket availability)
#   3. xdg-desktop-portal-hyprland startup (and xdg-desktop-portal if installed)
#   4. gnome-keyring-daemon Secret Service startup (org.freedesktop.secrets)
#   5. Aiden Agent launch on Wayland and `hyprctl clients -j` window class check
#      (`com.sambitcreate.aiden-agent`)
#   6. Wayland clipboard (`wl-copy` via stdin + `wl-paste`) and `wtype` smoke
#
# Required Arch Linux packages:
#   sudo pacman -S --needed hyprland pipewire wireplumber \
#     xdg-desktop-portal xdg-desktop-portal-hyprland gnome-keyring dbus \
#     wl-clipboard wtype jq
#
# Usage:
#   scripts/linux-hyprland-smoke.sh [options]
#
# Options:
#   --app <path>       Path or binary name for Aiden Agent (default: aiden-agent)
#   --timeout <sec>    Seconds to wait for compositor and window (default: 30)
#   --extra-arg <arg>  Extra flag to pass to Aiden (repeatable, e.g. --no-sandbox)
#   --check-deps       Check required binaries and exit without launching
#   --keep-logs        Keep temporary smoke directory and logs on exit
#   -h, --help         Show this help text

set -euo pipefail

APP_BIN="aiden-agent"
TIMEOUT_SECONDS=30
CHECK_DEPS_ONLY=false
KEEP_LOGS=false
EXTRA_ARGS=()

usage() {
  sed -n '2,29p' "$0" | sed 's/^# \{0,1\}//'
}

while [[ "$#" -gt 0 ]]; do
  case "$1" in
    --app)
      [[ "$#" -ge 2 ]] || { echo "Missing value for --app" >&2; exit 2; }
      APP_BIN="$2"
      shift 2
      ;;
    --timeout)
      [[ "$#" -ge 2 ]] || { echo "Missing value for --timeout" >&2; exit 2; }
      TIMEOUT_SECONDS="$2"
      shift 2
      ;;
    --extra-arg)
      [[ "$#" -ge 2 ]] || { echo "Missing value for --extra-arg" >&2; exit 2; }
      EXTRA_ARGS+=("$2")
      shift 2
      ;;
    --check-deps)
      CHECK_DEPS_ONLY=true
      shift
      ;;
    --keep-logs)
      KEEP_LOGS=true
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ ! "$TIMEOUT_SECONDS" =~ ^[1-9][0-9]*$ ]]; then
  echo "Invalid --timeout value: $TIMEOUT_SECONDS (expected positive integer)" >&2
  exit 2
fi

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "linux-hyprland-smoke.sh must be run on Linux (Arch/Omarchy VM or host)." >&2
  exit 1
fi

find_hyprland_binary() {
  for candidate in Hyprland hyprland; do
    if command -v "$candidate" >/dev/null 2>&1; then
      command -v "$candidate"
      return 0
    fi
  done
  return 1
}

find_portal_binary() {
  local name="$1"
  for candidate in \
    "/usr/lib/${name}" \
    "/usr/libexec/${name}" \
    "$(command -v "$name" 2>/dev/null || true)"; do
    if [[ -n "$candidate" && -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

check_dependencies() {
  local missing=()
  local required_cmds=(
    dbus-run-session
    hyprctl
    pipewire
    wireplumber
    gnome-keyring-daemon
    wl-copy
    wl-paste
    wtype
    jq
  )

  for cmd in "${required_cmds[@]}"; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
      missing+=("$cmd")
    fi
  done

  if ! find_hyprland_binary >/dev/null 2>&1; then
    missing+=("Hyprland/hyprland")
  fi

  if ! command -v "$APP_BIN" >/dev/null 2>&1 && [[ ! -x "$APP_BIN" ]]; then
    missing+=("$APP_BIN")
  fi

  if ! find_portal_binary xdg-desktop-portal-hyprland >/dev/null 2>&1; then
    missing+=("xdg-desktop-portal-hyprland")
  fi

  if [[ "${#missing[@]}" -gt 0 ]]; then
    echo "Missing required executables for Hyprland smoke test: ${missing[*]}" >&2
    echo "Install on Arch/Omarchy with:" >&2
    echo "  sudo pacman -S --needed hyprland pipewire wireplumber xdg-desktop-portal xdg-desktop-portal-hyprland gnome-keyring dbus wl-clipboard wtype jq" >&2
    return 1
  fi
  return 0
}

if [[ "$CHECK_DEPS_ONLY" == true ]]; then
  check_dependencies
  echo "All headless Hyprland + PipeWire smoke dependencies are present."
  exit 0
fi

# Prepare isolated smoke directories and scrub host display/session env BEFORE
# starting dbus-run-session so dbus-daemon and any D-Bus-activated services
# never inherit the host's live desktop session or keyring.
if [[ "${AIDEN_HYPRLAND_SMOKE_IN_DBUS:-0}" != "1" ]]; then
  check_dependencies
  SMOKE_ROOT="$(mktemp -d /tmp/aiden-hyprland-smoke.XXXXXX)"
  mkdir -p \
    "$SMOKE_ROOT/runtime" \
    "$SMOKE_ROOT/home" \
    "$SMOKE_ROOT/config/hypr" \
    "$SMOKE_ROOT/data" \
    "$SMOKE_ROOT/cache" \
    "$SMOKE_ROOT/logs"
  chmod 0700 "$SMOKE_ROOT/runtime"

  reexec_args=(--app "$APP_BIN" --timeout "$TIMEOUT_SECONDS")
  if [[ "$KEEP_LOGS" == true ]]; then
    reexec_args+=(--keep-logs)
  fi
  for extra in ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}; do
    reexec_args+=(--extra-arg "$extra")
  done

  exec env \
    -u DISPLAY \
    -u WAYLAND_DISPLAY \
    -u HYPRLAND_INSTANCE_SIGNATURE \
    -u DBUS_SESSION_BUS_ADDRESS \
    HOME="$SMOKE_ROOT/home" \
    XDG_RUNTIME_DIR="$SMOKE_ROOT/runtime" \
    XDG_CONFIG_HOME="$SMOKE_ROOT/config" \
    XDG_DATA_HOME="$SMOKE_ROOT/data" \
    XDG_CACHE_HOME="$SMOKE_ROOT/cache" \
    XDG_CURRENT_DESKTOP="Hyprland" \
    XDG_SESSION_TYPE="wayland" \
    AQ_BACKENDS="headless" \
    WLR_BACKENDS="headless" \
    LIBSEAT_BACKEND="noop" \
    WLR_HEADLESS_OUTPUTS="1" \
    WLR_RENDERER_ALLOW_SOFTWARE="1" \
    AIDEN_ANALYTICS="0" \
    AIDEN_HYPRLAND_SMOKE_ROOT="$SMOKE_ROOT" \
    dbus-run-session -- env AIDEN_HYPRLAND_SMOKE_IN_DBUS=1 "$0" "${reexec_args[@]}"
fi

SMOKE_ROOT="${AIDEN_HYPRLAND_SMOKE_ROOT:?Missing AIDEN_HYPRLAND_SMOKE_ROOT}"
LOG_DIR="$SMOKE_ROOT/logs"
HYPRLAND_BIN="$(find_hyprland_binary)"

PIDS=()

cleanup() {
  local exit_code=$?
  for ((idx = ${#PIDS[@]} - 1; idx >= 0; idx -= 1)); do
    local pid="${PIDS[$idx]}"
    if kill -0 "$pid" 2>/dev/null; then
      kill -TERM "$pid" 2>/dev/null || true
    fi
  done
  sleep 0.5
  for ((idx = ${#PIDS[@]} - 1; idx >= 0; idx -= 1)); do
    local pid="${PIDS[$idx]}"
    if kill -0 "$pid" 2>/dev/null; then
      kill -KILL "$pid" 2>/dev/null || true
    fi
  done

  if [[ "$exit_code" -ne 0 ]]; then
    echo "--- Headless Hyprland smoke failed (exit $exit_code) ---" >&2
    for log_file in "$LOG_DIR"/*.log; do
      if [[ -f "$log_file" ]]; then
        echo "=== $(basename "$log_file") ===" >&2
        tail -n 40 "$log_file" >&2 || true
      fi
    done
  fi

  if [[ "$KEEP_LOGS" == true ]]; then
    echo "Preserved smoke artifacts and logs in: $SMOKE_ROOT"
  else
    rm -rf "$SMOKE_ROOT"
  fi
  trap - EXIT
  exit "$exit_code"
}
trap cleanup EXIT
# Signals exit nonzero so an interrupted smoke never reports success; the EXIT
# trap then runs cleanup once with that status.
trap 'exit 130' INT
trap 'exit 143' TERM

wait_for() {
  local label="$1"
  local timeout_sec="$2"
  shift 2
  local deadline=$((SECONDS + timeout_sec))
  while (( SECONDS < deadline )); do
    if "$@"; then
      return 0
    fi
    sleep 0.25
  done
  echo "Timed out after ${timeout_sec}s waiting for: ${label}" >&2
  return 1
}

echo "[1/6] Starting gnome-keyring-daemon (Secret Service) in isolated session..."
# Unlock with an ephemeral empty smoke password over stdin (never argv).
printf '\n' | gnome-keyring-daemon --foreground --unlock --components=secrets >"$LOG_DIR/gnome-keyring.log" 2>&1 &
KEYRING_PID="$!"
PIDS+=("$KEYRING_PID")
if command -v gdbus >/dev/null 2>&1; then
  wait_for "org.freedesktop.secrets on session D-Bus" "$TIMEOUT_SECONDS" \
    bash -c 'gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets 2>/dev/null | grep -q "true"'
else
  sleep 0.5
  if ! kill -0 "$KEYRING_PID" 2>/dev/null; then
    echo "gnome-keyring-daemon exited unexpectedly during startup." >&2
    exit 1
  fi
fi
echo "      OK: gnome-keyring-daemon active"

echo "[2/6] Starting PipeWire and WirePlumber..."
pipewire >"$LOG_DIR/pipewire.log" 2>&1 &
PIDS+=("$!")
wait_for "PipeWire socket ($XDG_RUNTIME_DIR/pipewire-0)" "$TIMEOUT_SECONDS" \
  test -S "$XDG_RUNTIME_DIR/pipewire-0"
wireplumber >"$LOG_DIR/wireplumber.log" 2>&1 &
WIREPLUMBER_PID="$!"
PIDS+=("$WIREPLUMBER_PID")
sleep 0.5
if ! kill -0 "$WIREPLUMBER_PID" 2>/dev/null; then
  echo "WirePlumber exited unexpectedly during startup." >&2
  exit 1
fi
echo "      OK: PipeWire and WirePlumber running"

echo "[3/6] Starting headless Hyprland compositor ($HYPRLAND_BIN)..."
cat >"$XDG_CONFIG_HOME/hypr/hyprland.conf" <<'EOF'
animations {
  enabled = false
}
misc {
  disable_hyprland_logo = true
  disable_splash_rendering = true
}
EOF

"$HYPRLAND_BIN" --config "$XDG_CONFIG_HOME/hypr/hyprland.conf" >"$LOG_DIR/hyprland.log" 2>&1 &
PIDS+=("$!")

resolve_hyprland_env() {
  local old_nullglob
  old_nullglob="$(shopt -p nullglob || true)"
  shopt -s nullglob
  local socks=("$XDG_RUNTIME_DIR"/wayland-*)
  local sig_dirs=("$XDG_RUNTIME_DIR"/hypr/*)
  eval "$old_nullglob"

  local sock=""
  for candidate in ${socks[@]+"${socks[@]}"}; do
    if [[ -S "$candidate" ]]; then
      sock="$candidate"
      break
    fi
  done
  if [[ -z "$sock" ]]; then
    return 1
  fi
  export WAYLAND_DISPLAY="$(basename "$sock")"

  local sig_dir=""
  for candidate in ${sig_dirs[@]+"${sig_dirs[@]}"}; do
    if [[ -d "$candidate" ]]; then
      sig_dir="$candidate"
      break
    fi
  done
  if [[ -z "$sig_dir" ]]; then
    return 1
  fi
  export HYPRLAND_INSTANCE_SIGNATURE="$(basename "$sig_dir")"
  hyprctl monitors -j >/dev/null 2>&1
}

wait_for "headless Hyprland Wayland socket and hyprctl" "$TIMEOUT_SECONDS" resolve_hyprland_env
if command -v dbus-update-activation-environment >/dev/null 2>&1; then
  dbus-update-activation-environment \
    WAYLAND_DISPLAY \
    XDG_CURRENT_DESKTOP \
    XDG_SESSION_TYPE \
    HYPRLAND_INSTANCE_SIGNATURE \
    XDG_RUNTIME_DIR \
    HOME \
    XDG_CONFIG_HOME \
    XDG_DATA_HOME \
    XDG_CACHE_HOME
fi
echo "      OK: Hyprland ready (WAYLAND_DISPLAY=$WAYLAND_DISPLAY, HYPRLAND_INSTANCE_SIGNATURE=$HYPRLAND_INSTANCE_SIGNATURE)"

echo "[4/6] Starting xdg-desktop-portal-hyprland..."
PORTAL_HYPRLAND="$(find_portal_binary xdg-desktop-portal-hyprland)"
"$PORTAL_HYPRLAND" >"$LOG_DIR/xdg-desktop-portal-hyprland.log" 2>&1 &
PORTAL_HYPRLAND_PID="$!"
PIDS+=("$PORTAL_HYPRLAND_PID")
if PORTAL_MAIN="$(find_portal_binary xdg-desktop-portal 2>/dev/null || true)" && [[ -n "$PORTAL_MAIN" ]]; then
  "$PORTAL_MAIN" --replace >"$LOG_DIR/xdg-desktop-portal.log" 2>&1 &
  PIDS+=("$!")
fi
sleep 0.5
if ! kill -0 "$PORTAL_HYPRLAND_PID" 2>/dev/null; then
  echo "xdg-desktop-portal-hyprland exited unexpectedly during startup." >&2
  exit 1
fi
echo "      OK: xdg-desktop-portal-hyprland running"

echo "[5/6] Verifying wl-copy (stdin), wl-paste, and wtype in headless Wayland..."
smoke_clip="aiden-hyprland-clipboard-smoke-$$"
printf '%s' "$smoke_clip" | wl-copy
actual_clip="$(wl-paste --no-newline)"
if [[ "$actual_clip" != "$smoke_clip" ]]; then
  echo "Clipboard round-trip mismatch: expected '$smoke_clip', got '$actual_clip'" >&2
  exit 1
fi
wtype "ok" >"$LOG_DIR/wtype.log" 2>&1
echo "      OK: wl-copy/wl-paste round-trip and wtype succeeded"

echo "[6/6] Launching Aiden Agent on Wayland and checking hyprctl clients -j class..."
"$APP_BIN" --ozone-platform=wayland ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"} >"$LOG_DIR/aiden-agent.log" 2>&1 &
AIDEN_PID="$!"
PIDS+=("$AIDEN_PID")

aiden_window_deadline=$((SECONDS + TIMEOUT_SECONDS))
found_aiden_window=false
while (( SECONDS < aiden_window_deadline )); do
  if ! kill -0 "$AIDEN_PID" 2>/dev/null; then
    echo "Aiden Agent exited prematurely before creating a Wayland window." >&2
    exit 1
  fi
  clients_json="$(hyprctl clients -j 2>/dev/null || printf '[]')"
  if printf '%s' "$clients_json" | jq -e '
    any(.[]; .class == "com.sambitcreate.aiden-agent" or .initialClass == "com.sambitcreate.aiden-agent")
  ' >/dev/null 2>&1; then
    found_aiden_window=true
    break
  fi
  sleep 0.25
done
if [[ "$found_aiden_window" != true ]]; then
  echo "Timed out after ${TIMEOUT_SECONDS}s waiting for Aiden Agent window with class com.sambitcreate.aiden-agent." >&2
  exit 1
fi

echo "      OK: Found Aiden Agent window in hyprctl clients -j:"
hyprctl clients -j | jq '[.[] | select(.class == "com.sambitcreate.aiden-agent" or .initialClass == "com.sambitcreate.aiden-agent") | {class, initialClass, title, floating, xwayland}]'
echo "PASS: Headless Hyprland + PipeWire + Portal + Keyring + Wayland smoke succeeded."
