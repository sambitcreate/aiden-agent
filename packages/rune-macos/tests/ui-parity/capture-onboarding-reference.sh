#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../../../.." && pwd)"
cd "$root"
export CUA_SPACE="${CUA_SPACE:-rune-ui-onboarding}" CUA_TELEMETRY=0 DO_NOT_TRACK=1
ref=f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc
reuse="${RUNE_CAPTURE_REUSE:-0}"
if [ "$reuse" != 1 ]; then scripts/cua-space-e2e.sh --run true; fi
out="$root/packages/rune-macos/dist/ui-parity/onboarding-reference-$ref"
mkdir -p "$out"
run_id="$(python3 -c 'import uuid; print(uuid.uuid4().hex)')"
stage="$(mktemp -d "$out/.stage-$run_id-XXXXXX")"
trap 'status=$?; if [ "$status" -ne 0 ]; then echo "Capture failed; diagnostics retained at $stage" >&2; fi' EXIT
git archive --format=tar "$ref" | gzip > "$stage/source.tgz"
COPYFILE_DISABLE=1 tar --no-xattrs --exclude='__pycache__' -czf "$stage/tools.tgz" packages/rune-macos/tests/ui-parity
cua sb cp "$stage/source.tgz" "local:$CUA_SPACE:/home/cua/onboarding-source-$run_id.tgz" >/dev/null
cua sb cp "$stage/tools.tgz" "local:$CUA_SPACE:/home/cua/onboarding-tools-$run_id.tgz" >/dev/null
set +e
cua sb exec -i "local:$CUA_SPACE" -- bash -s -- "$ref" "$run_id" "$reuse" <<'GUEST'
set -euo pipefail
ref="$1"; run_id="$2"; reuse="$3"
export PATH="/opt/node22/bin:$PATH" CI=1 AIDEN_ANALYTICS=0 DO_NOT_TRACK=1
exec 9>/tmp/aiden-e2e.lock
flock -n 9 || exit 75
cd /home/cua/aiden-agent
[ "$PWD" = /home/cua/aiden-agent ] || exit 2
if [ "$reuse" = 1 ]; then
  python3 - "/home/cua/onboarding-source-$run_id.tgz" <<'VERIFY'
import hashlib,sys,tarfile
from pathlib import Path
with tarfile.open(sys.argv[1]) as archive:
    for item in archive:
        if item.isfile():
            assert hashlib.sha256(archive.extractfile(item).read()).digest()==hashlib.sha256(Path(item.name).read_bytes()).digest(),item.name
        elif item.issym():
            assert Path(item.name).readlink()==Path(item.linkname),item.name
assert Path('build/main/index.js').is_file()
print('Verified cached exact-f7 source inventory; reusing its prior successful build')
VERIFY
else
  find . -mindepth 1 -maxdepth 1 ! -name node_modules -exec rm -rf {} +
  tar -xzf "/home/cua/onboarding-source-$run_id.tgz"
fi
tar -xzf "/home/cua/onboarding-tools-$run_id.tgz"
if [ "$reuse" != 1 ]; then
  npm ci --no-audit --no-fund > /tmp/rune-onboarding-npm.log 2>&1 || { tail -30 /tmp/rune-onboarding-npm.log; exit 2; }
  npm run build > /tmp/rune-onboarding-build.log 2>&1 || { tail -30 /tmp/rune-onboarding-build.log; exit 2; }
fi
node node_modules/typescript/bin/tsc --project packages/rune-macos/tests/ui-parity/onboarding-tsconfig.json || exit 2
set +e
RUNE_UI_REFERENCE="$ref" xvfb-run --auto-servernum dbus-run-session -- npx playwright test --config=packages/rune-macos/tests/ui-parity/onboarding-reference.config.ts --fail-on-flaky-tests
status=$?
python3 - "$run_id" "$ref" "$status" <<'RECEIPT'
import json,sys
from pathlib import Path
Path('test-results/onboarding-receipt.json').write_text(json.dumps({'run_id':sys.argv[1],'reference':sys.argv[2],'status':int(sys.argv[3])}))
RECEIPT
tar -czf "/home/cua/onboarding-results-$run_id.tgz" test-results
exit "$status"
GUEST
status=$?
set -e
cua sb cp "local:$CUA_SPACE:/home/cua/onboarding-results-$run_id.tgz" "$stage/results.tgz" >/dev/null
[ "$status" -eq 0 ] || exit "$status"
python3 - "$stage" "$out" "$run_id" "$ref" <<'PUBLISH'
import json,sys,tarfile,struct
from pathlib import Path
sys.path.insert(0,'packages/rune-macos/tests/ui-parity')
from capture_io import publish
stage,out,run_id,ref=sys.argv[1:]
stage=Path(stage)
with tarfile.open(stage/'results.tgz') as archive:
    archive.extractall(stage/'extracted',filter='data')
receipt=json.loads((stage/'extracted/test-results/onboarding-receipt.json').read_text())
assert receipt=={'run_id':run_id,'reference':ref,'status':0},receipt
states='profile-empty profile-filled-focus profile-minimum profile-saving profile-error provider-unconnected profile-back provider-resume provider-custom-error provider-custom-cancel provider-expanded provider-secret-prompt provider-auth-cancel provider-no-models tour-skipped tour-minimum provider-resume-after-skip tour-ready workspace-unselected workspace-picker workspace-cancel completed-resume'.split()
required=['source.tgz','tools.tgz','results.tgz','extracted/test-results/onboarding-receipt.json']
metadata_files=list((stage/'extracted/test-results').glob('**/*.json'))
for theme in ('light','dark'):
    for state in states:
        found=[p for p in metadata_files if p.stem==state and json.loads(p.read_text()).get('theme')==theme]
        assert len(found)==1,(theme,state,found)
        item=found[0]; data=json.loads(item.read_text())
        expected=[720,560] if state in ('profile-minimum','tour-minimum') else [1200,800]
        assert data['reference']==ref and data['viewport']==expected,(item,data['viewport'])
        assert struct.unpack('>II',item.with_suffix('.png').read_bytes()[16:24])==tuple(expected)
        required.extend(str(p.relative_to(stage)) for p in (item,item.with_suffix('.png'),item.with_suffix('.aria.txt')))
print(publish(stage,out,run_id,{'kind':'onboarding-reference','reference':ref,'states':states,'themes':['light','dark']},required))
PUBLISH
