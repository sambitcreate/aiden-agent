#!/usr/bin/env bash
# check-task.sh <task-id> [reference-script]: copy repo, run verify untouched (and after reference if given).
set -u
REF=""; [ -n "${2:-}" ] && REF="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
T=$(cd "$(dirname "$0")/../tasks/$1" && pwd)
W=$(mktemp -d ${TMPDIR:-/tmp}/bench-check.XXXX)
cp -R $T/repo/. $W/ 2>/dev/null; cd $W
[ -f $T/setup.sh ] && bash $T/setup.sh >/dev/null
git init -q -b main 2>/dev/null; git add -A; git -c user.email=b@x -c user.name=b commit -qm start 2>/dev/null
if [ -n "$REF" ]; then bash "$REF"; fi
cp -R $T/verify/. $W/
git add -A >/dev/null
bash verify.sh > out.txt 2>&1; c=$?; tail -40 out.txt; echo "exit=$c"
