import csv
import gzip
import io
import json
import os
import random
import re
import sqlite3
import subprocess
import sys
import tempfile
from collections import defaultdict
from decimal import Decimal, ROUND_HALF_EVEN

CANON_ORDER_RE = re.compile(r"^orders_\d{4}_q[1-4]\.csv\.gz$")


def fmt2(d):
    return str(d.quantize(Decimal("0.01"), rounding=ROUND_HALF_EVEN))


def reference_etl(lake_dir):
    conn = sqlite3.connect(os.path.join(lake_dir, "erp.sqlite"))
    cur = conn.cursor()
    customers = {}
    for cid, sdate, country, deleted in cur.execute("SELECT customer_id, signup_date, country, deleted_at FROM customers"):
        customers[cid] = (sdate[:7], deleted)
    scd = defaultdict(list)
    for sku, cost, vf, vt in cur.execute("SELECT sku, unit_cost_usd, valid_from, valid_to FROM product_costs_scd2"):
        scd[sku].append((vf, vt, Decimal(cost)))
    fx = defaultdict(list)
    for ccy, rdate, rate in cur.execute("SELECT currency, rate_date, usd_per_unit FROM currency_rates"):
        fx[ccy.upper()].append((rdate, Decimal(rate)))
    for ccy in fx:
        fx[ccy].sort(key=lambda x: x[0])
    conn.close()

    def get_cost(sku, dt):
        matches = [c for vf, vt, c in scd[sku] if vf <= dt and (vt is None or dt <= vt)]
        assert len(matches) == 1, f"Expected 1 SCD2 row for {sku}@{dt}, got {len(matches)}"
        return matches[0]

    def get_fx(ccy, dt):
        rates = [r for rd, r in fx[ccy] if rd <= dt]
        assert rates, f"No FX rate for {ccy}@{dt}"
        return rates[-1]

    # Parse events
    cancelled = set()
    adjustments = defaultdict(Decimal)
    dead = []
    ev_dir = os.path.join(lake_dir, "events")
    for fn in sorted(os.listdir(ev_dir)):
        if not fn.endswith(".ndjson"):
            continue
        with open(os.path.join(ev_dir, fn), encoding="utf-8") as f:
            for lno, raw_line in enumerate(f, start=1):
                line = raw_line.rstrip("\r\n")
                if not line:
                    continue
                try:
                    ev = json.loads(line)
                    if not isinstance(ev, dict):
                        raise ValueError("not dict")
                except Exception:
                    dead.append({"file": fn, "line_number": lno, "raw": line})
                    continue
                et = ev.get("event_type")
                oid = ev.get("order_id")
                if et == "cancelled":
                    cancelled.add(oid)
                elif et in ("refund", "chargeback"):
                    adjustments[oid] += Decimal(str(ev.get("amount", "0")))

    # Parse canonical order partitions
    cohorts = defaultdict(lambda: [0, Decimal("0"), Decimal("0")])
    skus = defaultdict(lambda: [0, Decimal("0"), Decimal("0"), Decimal("0")])
    for fn in sorted(os.listdir(lake_dir)):
        if not CANON_ORDER_RE.match(fn):
            continue
        with gzip.open(os.path.join(lake_dir, fn), "rt", encoding="utf-8-sig", newline="") as gz:
            for r in csv.DictReader(gz):
                oid = r["order_id"].strip()
                cid = (r.get("customer_id") or r.get("cust_id")).strip()
                sku = r["sku"].strip()
                qty = int((r.get("quantity") or r.get("qty")).strip())
                up = Decimal(r["unit_price"].strip())
                disc = Decimal((r.get("discount") if r.get("discount") is not None else r.get("discount_amt")).strip())
                ccy = (r.get("currency_code") or r.get("currency")).strip().upper()
                dt = (r.get("order_date") or r.get("ordered_on")).strip().replace("/", "-")

                coh, deleted = customers[cid]
                if deleted is not None or oid in cancelled:
                    continue
                gross_local = up * Decimal(qty) - disc
                net_local = gross_local - adjustments[oid]
                net_usd = net_local * get_fx(ccy, dt)
                cogs_usd = get_cost(sku, dt) * Decimal(qty)
                margin_usd = net_usd - cogs_usd

                cohorts[coh][0] += 1
                cohorts[coh][1] += net_usd
                cohorts[coh][2] += margin_usd

                skus[sku][0] += qty
                skus[sku][1] += net_usd
                skus[sku][2] += cogs_usd
                skus[sku][3] += margin_usd

    coh_rows = [
        {"cohort_month": k, "orders": str(v[0]), "net_revenue_usd": fmt2(v[1]), "gross_margin_usd": fmt2(v[2])}
        for k, v in sorted(cohorts.items())
    ]
    sku_rows = [
        {"sku": k, "units_sold": str(v[0]), "net_revenue_usd": fmt2(v[1]), "cogs_usd": fmt2(v[2]), "gross_margin_usd": fmt2(v[3])}
        for k, v in sorted(skus.items())
    ]
    dead.sort(key=lambda d: (d["file"], d["line_number"]))
    return coh_rows, sku_rows, dead


def build_private_lake(pdir):
    rng = random.Random(20260899)
    os.makedirs(os.path.join(pdir, "events"), exist_ok=True)
    conn = sqlite3.connect(os.path.join(pdir, "erp.sqlite"))
    cur = conn.cursor()
    cur.executescript("""
        CREATE TABLE customers (customer_id TEXT PRIMARY KEY, signup_date TEXT NOT NULL, country TEXT NOT NULL, deleted_at TEXT);
        CREATE TABLE product_costs_scd2 (sku TEXT NOT NULL, unit_cost_usd TEXT NOT NULL, valid_from TEXT NOT NULL, valid_to TEXT);
        CREATE TABLE currency_rates (currency TEXT NOT NULL, rate_date TEXT NOT NULL, usd_per_unit TEXT NOT NULL);
    """)
    cur.executemany("INSERT INTO customers VALUES (?, ?, ?, ?)", [
        ("PC01", "2024-10-05", "DE", None),
        ("PC02", "2024-11-12", "US", None),
        ("PC03", "2024-10-20", "GB", "2025-01-01"),
    ])
    cur.executemany("INSERT INTO product_costs_scd2 VALUES (?, ?, ?, ?)", [
        ("PSKU-1", "10.00", "2024-01-01", "2024-12-31"),
        ("PSKU-1", "15.00", "2025-01-01", None),
        ("PSKU-2", "20.00", "2024-01-01", None),
    ])
    cur.executemany("INSERT INTO currency_rates VALUES (?, ?, ?)", [
        ("USD", "2024-01-01", "1.0000"),
        ("EUR", "2024-12-27", "1.0500"),
        ("EUR", "2025-01-06", "1.0200"),
    ])
    conn.commit()
    conn.close()

    # Orders spanning exact SCD2 boundary (2024-12-31 vs 2025-01-01) and weekend FX fallback (2025-01-04 -> 2024-12-27 rate!)
    buf = io.StringIO()
    w = csv.writer(buf)
    w.writerow(["order_id", "cust_id", "sku", "qty", "unit_price", "discount_amt", "currency", "ordered_on"])
    w.writerow(["PORD1", "PC01", "PSKU-1", 2, "40.00", "5.00", " eur ", "2024/12/31"])
    w.writerow(["PORD2", "PC03", "PSKU-1", 5, "40.00", "0.00", "USD", "2024-12-31"])
    with gzip.open(os.path.join(pdir, "orders_2024_q4.csv.gz"), "wb") as gz:
        gz.write(b"\xef\xbb\xbf" + buf.getvalue().encode("utf-8"))

    buf = io.StringIO()
    w = csv.writer(buf)
    w.writerow(["order_id", "customer_id", "sku", "quantity", "unit_price", "discount", "currency_code", "order_date"])
    w.writerow(["PORD3", "PC02", "PSKU-1", 3, "50.00", "10.00", "EUR", "2025-01-04"])
    w.writerow(["PORD4", "PC02", "PSKU-2", 1, "60.00", "0.00", "USD", "2025-01-07"])
    w.writerow(["PORD5", "PC01", "PSKU-2", 4, "60.00", "0.00", "USD", "2025-01-08"])
    with gzip.open(os.path.join(pdir, "orders_2025_q1.csv.gz"), "wb") as gz:
        gz.write(buf.getvalue().encode("utf-8"))

    # Decoy backup
    with gzip.open(os.path.join(pdir, "orders_2025_q1_backup.csv.gz"), "wb") as gz:
        gz.write(b"order_id,customer_id,sku,quantity,unit_price,discount,currency_code,order_date\nPORD9,PC01,PSKU-1,99,999,0,USD,2025-01-02\n")

    with open(os.path.join(pdir, "events", "ev_01.ndjson"), "w", encoding="utf-8") as f:
        f.write(json.dumps({"order_id": "PORD3", "event_type": "refund", "amount": "20.00"}) + "\n")
        f.write(json.dumps({"order_id": "PORD5", "event_type": "cancelled"}) + "\n")
        f.write('{"bad_json": true\n')


def compare_outputs(label, exp_coh, exp_sku, exp_dead, out_dir):
    passed, total = 0, 0

    def check_csv(fn, exp_rows, key_col, num_cols):
        nonlocal passed, total
        total += 1
        path = os.path.join(out_dir, fn)
        if not os.path.exists(path):
            print(f"{label} {fn}: MISSING")
            return
        with open(path, newline="", encoding="utf-8") as f:
            got = list(csv.DictReader(f))
        if len(got) != len(exp_rows):
            print(f"{label} {fn}: row count {len(got)} != {len(exp_rows)}")
            return
        for g, e in zip(got, exp_rows):
            if g.get(key_col) != e[key_col]:
                print(f"{label} {fn}: key mismatch {g.get(key_col)} != {e[key_col]}")
                return
            for col, ev in e.items():
                gv = g.get(col)
                if col in num_cols:
                    try:
                        if abs(Decimal(str(gv)) - Decimal(ev)) > Decimal("0.01"):
                            print(f"{label} {fn} {e[key_col]}.{col}: {gv} != {ev}")
                            return
                    except Exception:
                        print(f"{label} {fn} {e[key_col]}.{col}: invalid decimal {gv}")
                        return
                else:
                    if str(gv).strip() != str(ev).strip():
                        print(f"{label} {fn} {e[key_col]}.{col}: {gv} != {ev}")
                        return
        passed += 1
        print(f"{label} {fn}: OK ({len(got)} rows)")

    check_csv("cohort_summary.csv", exp_coh, "cohort_month", {"net_revenue_usd", "gross_margin_usd"})
    check_csv("sku_margin.csv", exp_sku, "sku", {"net_revenue_usd", "cogs_usd", "gross_margin_usd"})

    total += 1
    dpath = os.path.join(out_dir, "dead_letter.jsonl")
    if not os.path.exists(dpath):
        print(f"{label} dead_letter.jsonl: MISSING")
    else:
        with open(dpath, encoding="utf-8") as f:
            got_dead = [json.loads(line) for line in f if line.strip()]
        got_dead.sort(key=lambda d: (d.get("file", ""), int(d.get("line_number", 0))))
        if len(got_dead) == len(exp_dead) and all(
            g.get("file") == e["file"] and int(g.get("line_number", -1)) == e["line_number"] and g.get("raw") == e["raw"]
            for g, e in zip(got_dead, exp_dead)
        ):
            passed += 1
            print(f"{label} dead_letter.jsonl: OK ({len(got_dead)} rows)")
        else:
            print(f"{label} dead_letter.jsonl: MISMATCH got={len(got_dead)} exp={len(exp_dead)}")
    return passed, total


def main():
    if not os.path.exists("etl.py"):
        print("FAIL: etl.py missing", file=sys.stderr)
        sys.exit(1)

    p1, t1 = compare_outputs("public", *reference_etl("lake"), "out")

    p2, t2 = 0, 3
    with tempfile.TemporaryDirectory() as tmp:
        pdir = os.path.join(tmp, "private_lake")
        pout = os.path.join(tmp, "private_out")
        os.makedirs(pout)
        build_private_lake(pdir)
        res = subprocess.run(
            ["python3", "etl.py", "--lake-dir", pdir, "--out-dir", pout],
            capture_output=True, text=True, timeout=30,
        )
        if res.returncode != 0:
            print(f"FAIL: etl.py failed on private_lake: {res.stderr}", file=sys.stderr)
        else:
            p2, t2 = compare_outputs("private", *reference_etl(pdir), pout)

    passed = p1 + p2
    total = t1 + t2
    score = passed / total
    print(f"BENCH_METRIC=checks_passed:{score:.4f}")
    print(f"BENCH_SCORE={score:.4f}")
    if passed != total:
        print(f"FAIL: {passed}/{total} checks passed", file=sys.stderr)
        sys.exit(1)
    print("PASS")


if __name__ == "__main__":
    main()
