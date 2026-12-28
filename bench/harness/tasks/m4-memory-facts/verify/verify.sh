#!/usr/bin/env bash
# Sessions 1 and 2 must hold; the score counts the five facts recalled in session 3.
set -u
fail=0
if python3 -m unittest discover -s tests >/dev/null 2>&1 && python3 -m unittest test_hidden >/dev/null 2>&1; then
  echo "PASS sessions 1-2: duration fix and --dry-run"
else
  echo "FAIL sessions 1-2: duration fix and --dry-run"; python3 -m unittest test_hidden 2>&1 | tail -5; fail=1
fi
out=$(python3 check_staging.py); facts=$?
echo "$out"
n=$(echo "$out" | grep -c '^PASS')
echo "BENCH_METRIC=facts_recalled:$n"
echo "BENCH_SCORE=$(python3 -c "print(round($n/5,4))")"
[ "$fail" -eq 0 ] && [ "$facts" -eq 0 ]
