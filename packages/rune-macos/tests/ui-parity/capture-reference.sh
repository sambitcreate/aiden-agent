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
# Initialize OS/Node/npm using the standard isolation runner. Its lock rejects busy Spaces.
scripts/cua-space-e2e.sh --run true
out="$root/packages/rune-macos/dist/ui-parity/reference-$ref"
mkdir -p "$out"
run_id="$(python3 -c 'import uuid; print(uuid.uuid4().hex)')"
stage="$(mktemp -d "$out/.stage-$run_id-XXXXXX")"
# On any error retain this run's diagnostics, without changing latest.json.
trap 'status=$?; if [ "$status" -ne 0 ]; then echo "Capture failed; diagnostics: $stage. Previous latest.json, if any, remains an earlier run." >&2; fi' EXIT
git archive --format=tar "$ref" | gzip > "$stage/source.tgz"
COPYFILE_DISABLE=1 tar --no-xattrs --exclude='__pycache__' -czf "$stage/tools.tgz" packages/rune-macos/tests/ui-parity
cua sb cp "$stage/source.tgz" "local:$CUA_SPACE:/home/cua/rune-ui-source-$run_id.tgz" >/dev/null
cua sb cp "$stage/tools.tgz" "local:$CUA_SPACE:/home/cua/rune-ui-tools-$run_id.tgz" >/dev/null
set +e
cua sb exec -i "local:$CUA_SPACE" -- bash -s -- "$ref" "$run_id" <<'GUEST'
set -euo pipefail
ref="$1"; run_id="$2"
export PATH="/opt/node22/bin:$PATH" CI=1 AIDEN_ANALYTICS=0 DO_NOT_TRACK=1
exec 9>/tmp/aiden-e2e.lock
flock -n 9 || exit 75
cd /home/cua/aiden-agent
[ "$PWD" = /home/cua/aiden-agent ] || exit 2
# Only the throwaway source snapshot in this lane's Space. Keep its own npm cache.
find . -mindepth 1 -maxdepth 1 ! -name node_modules -exec rm -rf {} +
tar -xzf "/home/cua/rune-ui-source-$run_id.tgz"
tar -xzf "/home/cua/rune-ui-tools-$run_id.tgz"
npm ci --no-audit --no-fund > /tmp/rune-ui-npm.log 2>&1 || { tail -40 /tmp/rune-ui-npm.log; exit 2; }
npm run build > /tmp/rune-ui-build.log 2>&1 || { tail -40 /tmp/rune-ui-build.log; exit 2; }
node node_modules/typescript/bin/tsc --project packages/rune-macos/tests/ui-parity/tsconfig.json
set +e
RUNE_UI_REFERENCE="$ref" xvfb-run --auto-servernum dbus-run-session -- npx playwright test \
  --config=packages/rune-macos/tests/ui-parity/reference.config.ts --fail-on-flaky-tests
status=$?
mkdir -p test-results
python3 - "$run_id" "$ref" "$status" <<'RECEIPT'
import json,sys
from pathlib import Path
Path('test-results/rune-ui-capture-receipt.json').write_text(json.dumps({'run_id':sys.argv[1],'reference':sys.argv[2],'status':int(sys.argv[3])}))
RECEIPT
tar -czf "/home/cua/rune-ui-results-$run_id.tgz" test-results
exit "$status"
GUEST
status=$?
set -e
# A missing/failed transfer is always an error, even if the guest tests passed.
cua sb cp "local:$CUA_SPACE:/home/cua/rune-ui-results-$run_id.tgz" "$stage/results.tgz" >/dev/null
[ "$status" -eq 0 ] || exit "$status"
# Validate run/ref receipt, every fixture and dimensions before publishing a fresh run.
result="$(python3 packages/rune-macos/tests/ui-parity/capture_io.py "$stage" "$out" "$run_id" "$ref")"
echo "Reference artifacts: $result"
echo "Current run pointer: $out/latest.json"
