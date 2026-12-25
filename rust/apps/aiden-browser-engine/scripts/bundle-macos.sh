#!/usr/bin/env bash
set -euo pipefail

# Builds, trims, signs, and bundles `Aiden Browser Engine.app` into
# `rust/target/Aiden Browser Engine.app` (or a custom destination passed as `$1`).
#
# Build-time download of the CEF 156.4.0 binary SDK by `cef-dll-sys` is allowed
# as a developer build input (cached under `$CEF_PATH`, default `~/.local/share/cef`).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_DIR="$(cd "$SCRIPT_DIR/../../.." && pwd)"
REPO_DIR="$(cd "$RUST_DIR/.." && pwd)"
PROFILE="${AIDEN_BROWSER_ENGINE_PROFILE:-debug}"
DEST_APP="${1:-$RUST_DIR/target/Aiden Browser Engine.app}"

# rustup first: its cargo follows rust-toolchain.toml, Homebrew's does not.
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
export CEF_PATH="${CEF_PATH:-$HOME/.local/share/cef}"
mkdir -p "$CEF_PATH"

BUILD_FLAGS=(--package aiden-browser-engine --bins --locked)
if [[ "$PROFILE" == "release" ]]; then
  BUILD_FLAGS+=(--release)
fi

echo "Building aiden-browser-engine ($PROFILE)..."
SLOT="$REPO_DIR/.orch/slot" # queues builds where several share one machine
[[ -x "$SLOT" ]] || SLOT=env
(cd "$RUST_DIR" && "$SLOT" cargo build "${BUILD_FLAGS[@]}")

BIN_DIR="${CARGO_TARGET_DIR:-$RUST_DIR/target}/$PROFILE"
MAIN_BIN="$BIN_DIR/aiden-browser-engine"
HELPER_BIN="$BIN_DIR/aiden-browser-engine-helper"
CEF_DIR="$("$MAIN_BIN" --print-cef-dir)"
[[ -d "$CEF_DIR/Chromium Embedded Framework.framework" ]] || {
  echo "Chromium Embedded Framework.framework not found in CEF_DIR=$CEF_DIR" >&2
  exit 1
}

ENGINE_VERSION="156.4.0"
STAGE="$DEST_APP.staging.$$"
rm -rf "$STAGE"
mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Frameworks" "$STAGE/Contents/Resources"

cp "$MAIN_BIN" "$STAGE/Contents/MacOS/aiden-browser-engine"

cat > "$STAGE/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>aiden-browser-engine</string>
  <key>CFBundleDisplayName</key><string>Aiden Browser Engine</string>
  <key>CFBundleIdentifier</key><string>com.aiden.browser-engine</string>
  <key>CFBundleExecutable</key><string>aiden-browser-engine</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$ENGINE_VERSION</string>
  <key>CFBundleShortVersionString</key><string>$ENGINE_VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><string>1</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSEnvironment</key><dict>
    <key>MallocNanoZone</key><string>0</string>
  </dict>
</dict></plist>
PLIST
/usr/bin/plutil -convert xml1 "$STAGE/Contents/Info.plist"

ditto "$CEF_DIR/Chromium Embedded Framework.framework" "$STAGE/Contents/Frameworks/Chromium Embedded Framework.framework"
# Keep macOS bundle lean: remove SwiftShader software Vulkan fallback and non-English locales.
rm -f "$STAGE/Contents/Frameworks/Chromium Embedded Framework.framework/Libraries/libvk_swiftshader.dylib"
rm -f "$STAGE/Contents/Frameworks/Chromium Embedded Framework.framework/Libraries/vk_swiftshader_icd.json"
find "$STAGE/Contents/Frameworks/Chromium Embedded Framework.framework/Resources" -maxdepth 1 -name '*.lproj' ! -name 'en.lproj' -exec rm -rf {} +

SIGN_ID="${MAC_APP_SIGN:--}"

for SUFFIX in "Helper" "Helper (GPU)" "Helper (Renderer)" "Helper (Plugin)" "Helper (Alerts)"; do
  HNAME="aiden-browser-engine $SUFFIX"
  HAPP="$STAGE/Contents/Frameworks/$HNAME.app"
  mkdir -p "$HAPP/Contents/MacOS"
  cp "$HELPER_BIN" "$HAPP/Contents/MacOS/$HNAME"
  ID_SUFFIX="$(echo "$SUFFIX" | tr ' ()' '-' | tr '[:upper:]' '[:lower:]' | sed 's/--*/-/g; s/-$//')"
  cat > "$HAPP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>$HNAME</string>
  <key>CFBundleDisplayName</key><string>$HNAME</string>
  <key>CFBundleIdentifier</key><string>com.aiden.browser-engine.$ID_SUFFIX</string>
  <key>CFBundleExecutable</key><string>$HNAME</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$ENGINE_VERSION</string>
  <key>CFBundleShortVersionString</key><string>$ENGINE_VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><string>1</string>
  <key>LSEnvironment</key><dict>
    <key>MallocNanoZone</key><string>0</string>
  </dict>
</dict></plist>
PLIST
  /usr/bin/plutil -convert xml1 "$HAPP/Contents/Info.plist"
  codesign --force --sign "$SIGN_ID" "$HAPP" >/dev/null 2>&1 || codesign --force --sign - "$HAPP" >/dev/null 2>&1 || true
done

codesign --force --deep --sign "$SIGN_ID" "$STAGE/Contents/Frameworks/Chromium Embedded Framework.framework" >/dev/null 2>&1 \
  || codesign --force --deep --sign - "$STAGE/Contents/Frameworks/Chromium Embedded Framework.framework" >/dev/null 2>&1 || true
codesign --force --sign "$SIGN_ID" "$STAGE" >/dev/null 2>&1 || codesign --force --sign - "$STAGE" >/dev/null 2>&1 || true

mkdir -p "$(dirname "$DEST_APP")"
rm -rf "$DEST_APP.old"
[ -d "$DEST_APP" ] && mv "$DEST_APP" "$DEST_APP.old"
mv "$STAGE" "$DEST_APP"
rm -rf "$DEST_APP.old"

echo "Bundled: $DEST_APP"
