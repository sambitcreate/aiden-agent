#!/bin/bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: scripts/build-app.sh [--install]

Build the native app, its self-contained Node host, and an ad-hoc signed bundle.
Output: packages/rune-macos/dist/Aiden Rune.app
--install copies it to ~/Applications, preserving any previous Rune app as a backup.
It does not launch the app or change Aiden Agent.
USAGE
}

install_app=false
case "${1:-}" in
  --install) install_app=true ;;
  --help|-h) usage; exit 0 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then usage >&2; exit 2; fi
if [ "$(uname -s)" != Darwin ]; then
  echo 'Packaging requires macOS, Xcode command-line tools, and Rust.' >&2
  exit 1
fi

package_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_dir="$(cd "$package_dir/../.." && pwd)"
target_dir="$package_dir/target"
dist_dir="$package_dir/dist"
app_dir="$dist_dir/Aiden Rune.app"
binary_name=aiden-rune
version=0.2.0

for tool in cargo codesign ditto plutil python3; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 1; }
done
[ -f "$package_dir/Cargo.lock" ] || { echo 'Cargo.lock is required for a repeatable build.' >&2; exit 1; }
[ -f "$repo_dir/resources/app-icon.icns" ] || { echo 'Missing Aiden app icon.' >&2; exit 1; }
[ -d "$repo_dir/packages/cli/node_modules" ] || { echo 'Run npm ci in packages/cli before packaging.' >&2; exit 1; }
[ -d "$repo_dir/node_modules" ] || { echo 'Run npm ci at the repository root before packaging its locked UI assets.' >&2; exit 1; }
runtime_dir="$(python3 "$package_dir/scripts/fetch-node.py")"
NODE_OPTIONS= NODE_PATH= "$runtime_dir/node" "$repo_dir/packages/cli/scripts/build.mjs"

# Keep builds small on developer Macs. These settings also apply to dependencies.
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_PROFILE_RELEASE_INCREMENTAL=false
cargo build --manifest-path "$package_dir/Cargo.toml" --locked --release \
  --bin "$binary_name" --target-dir "$target_dir"

mkdir -p "$dist_dir"
stage_dir="$(mktemp -d "$dist_dir/.app-stage.XXXXXX")"
install_stage=''
cleanup() {
  rm -rf "$stage_dir"
  if [ -n "$install_stage" ]; then rm -rf "$install_stage"; fi
}
trap cleanup EXIT
stage_app="$stage_dir/Aiden Rune.app"
mkdir -p "$stage_app/Contents/MacOS" "$stage_app/Contents/Resources" "$stage_app/Contents/Helpers"
cp "$target_dir/release/$binary_name" "$stage_app/Contents/MacOS/$binary_name"
chmod 755 "$stage_app/Contents/MacOS/$binary_name"
cp "$repo_dir/resources/app-icon.icns" "$stage_app/Contents/Resources/app-icon.icns"
python3 "$package_dir/scripts/generate-notices.py" \
  --output "$stage_app/Contents/Resources/ThirdPartyNotices"
cp "$runtime_dir/node" "$stage_app/Contents/Helpers/node"
chmod 755 "$stage_app/Contents/Helpers/node"
codesign --verify --strict "$stage_app/Contents/Helpers/node"
mkdir -p "$stage_app/Contents/Resources/host"
ditto "$repo_dir/packages/cli/dist/app" "$stage_app/Contents/Resources/host/app"
# Voice is outside this standalone prototype. Keep the normal CLI artifact intact.
rm -rf "$stage_app/Contents/Resources/host/app/node_modules/sherpa-onnx-node"
python3 "$package_dir/scripts/generate-host-notices.py" --runtime "$runtime_dir" \
  --output "$stage_app/Contents/Resources/ThirdPartyNotices/host"
cat > "$stage_app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Aiden Rune</string>
  <key>CFBundleName</key><string>Aiden Rune</string>
  <key>CFBundleExecutable</key><string>$binary_name</string>
  <key>CFBundleIdentifier</key><string>com.aiden.rune.prototype</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>4</string>
  <key>CFBundleIconFile</key><string>app-icon.icns</string>
  <key>NSPrincipalClass</key><string>NSApplication</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>Aiden Rune connects to the Aiden Agent computer you choose on your local network.</string>
</dict></plist>
PLIST
plutil -lint "$stage_app/Contents/Info.plist"
codesign --force --sign - --timestamp=none "$stage_app"
codesign --verify --strict --verbose=2 "$stage_app"
rm -rf "$app_dir"
mv "$stage_app" "$app_dir"
echo "Packaged: $app_dir"

if [ "$install_app" = true ]; then
  applications_dir="$HOME/Applications"
  destination="$applications_dir/Aiden Rune.app"
  mkdir -p "$applications_dir"
  if [ -L "$destination" ]; then
    echo 'Refusing to replace a symlink at the installation path.' >&2
    exit 1
  fi
  install_stage="$(mktemp -d "$applications_dir/.aiden-rune-install.XXXXXX")"
  ditto "$app_dir" "$install_stage/Aiden Rune.app"
  codesign --verify --strict "$install_stage/Aiden Rune.app"
  backup=''
  if [ -e "$destination" ]; then
    backup="$destination.backup-$(date -u +%Y%m%dT%H%M%SZ)-$$"
    mv "$destination" "$backup"
  fi
  if ! mv "$install_stage/Aiden Rune.app" "$destination"; then
    if [ -n "$backup" ]; then mv "$backup" "$destination"; fi
    exit 1
  fi
  echo "Installed: $destination"
  if [ -n "$backup" ]; then echo "Previous Rune app preserved: $backup"; fi
fi
