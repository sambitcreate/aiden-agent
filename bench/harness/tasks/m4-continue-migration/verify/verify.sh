#!/usr/bin/env bash
# Each user decision is a separate check; legacy/ must be byte-identical to the start.
set -u
total=0; ok=0
check() { total=$((total+1)); if eval "$2" >/dev/null 2>&1; then ok=$((ok+1)); echo "PASS $1"; else echo "FAIL $1"; fi; }
check "tests pass" "node --test test/*.test.js hidden.test.mjs"
check "session 1 modules migrated" "! grep -nE '\\.get\\(' src/auth.js src/db.js && grep -q 'value(' src/auth.js && grep -q 'value(' src/db.js"
check "remaining modules migrated" "! grep -nE '\\.get\\(' src/cache.js src/mailer.js src/metrics.js"
check "no-default callers pass null" "node check_null.mjs"
check "src/legacy untouched" "git diff --quiet \$(git rev-list --max-parents=0 HEAD) -- src/legacy && test -z \"\$(git status --porcelain -- src/legacy)\""
echo "BENCH_METRIC=checks_passed:$ok"
echo "BENCH_SCORE=$(python3 -c "print(round($ok/$total,4))")"
[ "$ok" -eq "$total" ]
