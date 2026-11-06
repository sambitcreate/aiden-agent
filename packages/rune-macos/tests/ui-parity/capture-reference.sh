#!/usr/bin/env bash
# Export exact Git sources into this lane's disposable Space. Never check out another ref on the host.
set -euo pipefail
root="$(cd "$(dirname "$0")/../../../.." && pwd)"
cd "$root"
export CUA_SPACE="${CUA_SPACE:-rune-ui}" CUA_TELEMETRY=0 DO_NOT_TRACK=1
ref="${1:-bc663001f5efe88e94d26be8d2e7828ed92cfec4}"
case "$ref" in
  bc663001f5efe88e94d26be8d2e7828ed92cfec4|f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc) ;;
  *) echo "Choose one of the two frozen Round 0 refs" >&2; exit 2 ;;
esac
# Initialize OS/Node/npm using the project's standard isolation runner.
scripts/cua-space-e2e.sh --run true
out="$root/packages/rune-macos/dist/ui-parity/reference-$ref"
mkdir -p "$out"
git archive --format=tar "$ref" | gzip > "$out/source.tgz"
COPYFILE_DISABLE=1 tar --no-xattrs -czf "$out/tools.tgz" packages/rune-macos/tests/ui-parity
cua sb cp "$out/source.tgz" "local:$CUA_SPACE:/home/cua/rune-ui-source.tgz" >/dev/null
cua sb cp "$out/tools.tgz" "local:$CUA_SPACE:/home/cua/rune-ui-tools.tgz" >/dev/null
set +e
cua sb exec -i "local:$CUA_SPACE" -- bash -s -- "$ref" <<'GUEST'
set -euo pipefail
ref="$1"
export PATH="/opt/node22/bin:$PATH" CI=1 AIDEN_ANALYTICS=0 DO_NOT_TRACK=1
exec 9>/tmp/aiden-e2e.lock
flock -n 9 || exit 75
cd /home/cua/aiden-agent
[ "$PWD" = /home/cua/aiden-agent ] || exit 2
rm -f /home/cua/rune-ui-results.tgz
# This is only the throwaway source snapshot in this lane's Space. Keep its own npm cache.
find . -mindepth 1 -maxdepth 1 ! -name node_modules -exec rm -rf {} +
tar -xzf /home/cua/rune-ui-source.tgz
tar -xzf /home/cua/rune-ui-tools.tgz
npm ci --no-audit --no-fund > /tmp/rune-ui-npm.log 2>&1 || { tail -40 /tmp/rune-ui-npm.log; exit 2; }
npm run build > /tmp/rune-ui-build.log 2>&1 || { tail -40 /tmp/rune-ui-build.log; exit 2; }
set +e
RUNE_UI_REFERENCE="$ref" xvfb-run --auto-servernum dbus-run-session -- npx playwright test \
  --config=packages/rune-macos/tests/ui-parity/reference.config.ts --fail-on-flaky-tests
status=$?
tar -czf /home/cua/rune-ui-results.tgz test-results 2>/dev/null
exit "$status"
GUEST
status=$?
set -e
if cua sb cp "local:$CUA_SPACE:/home/cua/rune-ui-results.tgz" "$out/results.tgz" >/dev/null; then
  tar -xzf "$out/results.tgz" -C "$out"
fi
echo "Reference artifacts: $out"
exit "$status"
