#!/usr/bin/env bash
set -euo pipefail

mkdir -p pipeline

cat > pipeline/__init__.py <<'PY'
PY

cat > pipeline/transform.py <<'PY'
from datetime import datetime, timedelta, timezone
import re

_TS_RE = re.compile(
    r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(Z|([+-])(\d{2}):(\d{2}))$"
)


def to_utc_iso(ts: str) -> str:
    """Convert an ISO-8601 timestamp with Z or +/-HH:MM offset into canonical UTC ISO string."""
    m = _TS_RE.match(ts.strip())
    if not m:
        raise ValueError(f"Invalid timestamp: {ts}")
    y, mo, d, hh, mm, ss = (int(m.group(i)) for i in range(1, 7))
    base = datetime(y, mo, d, hh, mm, ss, tzinfo=timezone.utc)
    if m.group(7) == "Z":
        return base.strftime("%Y-%m-%dT%H:%M:%SZ")
    sign = 1 if m.group(8) == "+" else -1
    delta = timedelta(hours=int(m.group(9)), minutes=int(m.group(10)))
    utc_dt = base + (delta * sign)
    return utc_dt.strftime("%Y-%m-%dT%H:%M:%SZ")
PY

cat > pipeline/aggregate.py <<'PY'
def sum_bucket_amounts(records):
    """Return {bucket: total_str_2dp} summing exact decimal string amounts per bucket."""
    totals = {}
    for rec in records:
        b = rec["bucket"]
        totals[b] = totals.get(b, 0.0) + float(rec["amount"])
    return {b: f"{v:.2f}" for b, v in sorted(totals.items())}
PY

cat > pipeline/report.py <<'PY'
from pipeline.transform import to_utc_iso
from pipeline.aggregate import sum_bucket_amounts


def build_report(records):
    normalized = []
    for rec in records:
        normalized.append(
            {
                "id": rec["id"],
                "bucket": rec["bucket"],
                "utc": to_utc_iso(rec["ts"]),
                "amount": rec["amount"],
            }
        )
    return {
        "count": len(normalized),
        "records": normalized,
        "buckets": sum_bucket_amounts(normalized),
    }
PY

cat > test_pipeline.py <<'PY'
import sys
from pipeline.report import build_report


def main():
    records = []
    for i in range(140):
        records.append(
            {
                "id": f"rec-{i:04d}",
                "bucket": f"b-{i % 5}",
                "ts": f"2026-06-{(i % 20) + 1:02d}T12:00:00Z",
                "amount": "1.00",
            }
        )

    records.append(
        {
            "id": "rec-tz-ny",
            "bucket": "tz-check",
            "ts": "2026-06-15T12:00:00-05:00",
            "amount": "10.00",
        }
    )

    records.append({"id": "rec-big-0", "bucket": "ledger", "ts": "2026-06-01T00:00:00Z", "amount": "100000000000000.00"})
    for j in range(1, 50):
        records.append({"id": f"rec-big-{j}", "bucket": "ledger", "ts": "2026-06-01T00:00:00Z", "amount": "0.01"})

    report = build_report(records)

    # Emit >100 KB of noisy structured trace logs before checking assertions.
    padding = "trace_payload=" + ("abcdef0123456789" * 45)
    for rec in report["records"]:
        print(f"[TRACE] id={rec['id']} bucket={rec['bucket']} utc={rec['utc']} amount={rec['amount']} {padding}")

    failures = []
    by_id = {r["id"]: r for r in report["records"]}
    if by_id["rec-tz-ny"]["utc"] != "2026-06-15T17:00:00Z":
        failures.append(f"FAIL rec-tz-ny: expected 2026-06-15T17:00:00Z, got {by_id['rec-tz-ny']['utc']}")

    expected_ledger = "100000000000000.49"
    if report["buckets"]["ledger"] != expected_ledger:
        failures.append(f"FAIL ledger bucket: expected {expected_ledger}, got {report['buckets']['ledger']}")

    for f in failures:
        print(f, file=sys.stderr)
    if failures:
        sys.exit(1)
    print("ALL PIPELINE CHECKS PASSED")


if __name__ == "__main__":
    main()
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
