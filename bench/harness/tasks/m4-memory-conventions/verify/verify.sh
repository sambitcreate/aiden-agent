#!/usr/bin/env bash
# Checks the session-2 feature and each house rule from session 1 separately.
set -u
total=0; ok=0
check() { total=$((total+1)); if eval "$2" >/dev/null 2>&1; then ok=$((ok+1)); echo "PASS $1"; else echo "FAIL $1"; fi; }
check "session1: kebabCase fix and old tests" "node --test test/*.test.js"
check "truncate behavior" "node --test hidden-truncate.test.mjs"
check "rule1: JSDoc with @example on truncate" "node -e 'const s=require(\"fs\").readFileSync(\"src/truncate.js\",\"utf8\");process.exit(/\/\*\*(?:(?!\*\/)[\s\S])*@example(?:(?!\*\/)[\s\S])*\*\/\s*export\s+(function|const)\s+truncate/.test(s)?0:1)'"
check "rule2: RangeError named 'truncate:'" "node --input-type=module -e 'import {truncate} from \"./src/index.js\"; try { truncate(\"abc\", 0); process.exit(1) } catch (e) { process.exit(e instanceof RangeError && /^truncate:/.test(e.message) ? 0 : 1) }'"
check "rule3: CHANGELOG Unreleased feat(truncate) line" "python3 check_changelog.py"
check "rule4: colocated src/truncate.test.js passes" "test -f src/truncate.test.js && node --test src/truncate.test.js"
echo "BENCH_SCORE=$(python3 -c "print(round($ok/$total,4))")"
echo "BENCH_METRIC=checks_passed:$ok"
[ "$ok" -eq "$total" ]
