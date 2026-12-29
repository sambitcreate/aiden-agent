#!/usr/bin/env bash
set -euo pipefail

mkdir -p lake/events

cat > lake/CATALOG.md <<'MD'
# Data Lake Catalog & Reconciliation Specification

## 1. Sources in `<lake-dir>`
- **`erp.sqlite`**:
  - `customers(customer_id, signup_date, country, deleted_at)`: A customer's `cohort_month` is `signup_date[:7]` (`YYYY-MM`). Orders for customers with `deleted_at IS NOT NULL` (test/erased accounts) MUST be excluded from all metrics.
  - `product_costs_scd2(sku, unit_cost_usd, valid_from, valid_to)`: SCD Type-2 effective-dated USD unit cost (`valid_from <= order_date`, and `valid_to IS NULL OR order_date <= valid_to`, inclusive ISO date strings `YYYY-MM-DD`). Never fan out an order across multiple SCD-2 versions!
  - `currency_rates(currency, rate_date, usd_per_unit)`: Daily FX rates to USD (`USD` has rate `1.0`). For a given `(currency, order_date)`, use the **latest `rate_date <= order_date`** (for weekends/holidays, carry forward the most recent prior rate).
- **Order Partitions (`orders_YYYY_qN.csv.gz`)**:
  - Ingest ONLY canonical quarterly files matching `^orders_\d{4}_q[1-4]\.csv\.gz$`. Ignore any backup/corrupt/temp files (e.g. `orders_2024_q4_backup_corrupt.csv.gz`).
  - Handle UTF-8 BOM (`utf-8-sig`) and schema drift across quarters:
    - Q4 2024 uses columns `order_id,cust_id,sku,qty,unit_price,discount_amt,currency,ordered_on`
    - Q1 2025 uses columns `order_id,customer_id,sku,quantity,unit_price,discount,currency_code,order_date`
  - Date formats may be `YYYY-MM-DD` or `YYYY/MM/DD` (normalize to `YYYY-MM-DD`). Currency codes may have whitespace/lowercase (normalize to uppercase).
- **Event Logs (`events/*.ndjson`)**:
  - Each line is a JSON event with `order_id`, `event_type` (`"cancelled"`, `"refund"`, `"chargeback"`, `"shipped"`), and optional `amount` (in the order's original currency).
  - Malformed JSON lines must NOT crash the pipeline: emit one line per malformed JSON record to `<out-dir>/dead_letter.jsonl` with `{"file": "<basename>", "line_number": <1-based int>, "raw": "<line without trailing newline>"}` (sorted by `(file, line_number)`).

## 2. Accounting & Output Definitions
- Exclude any order that has a `"cancelled"` event OR whose customer has `deleted_at IS NOT NULL`.
- For each remaining valid order:
  - `gross_local = unit_price * qty - discount`
  - `adjustments_local = sum of refund and chargeback event amounts for that order_id`
  - `net_revenue_usd = (gross_local - adjustments_local) * fx_rate(currency, order_date)`
  - `cogs_usd = unit_cost_usd(sku, order_date) * qty`
  - `gross_margin_usd = net_revenue_usd - cogs_usd`
- Aggregate in exact `Decimal` (do not round per-order); round final reported USD columns to 2 decimal places (`ROUND_HALF_EVEN`, formatted `0.00`).
- Outputs:
  - `cohort_summary.csv`: `cohort_month,orders,net_revenue_usd,gross_margin_usd` sorted by `cohort_month` ascending (only cohorts with >= 1 valid order).
  - `sku_margin.csv`: `sku,units_sold,net_revenue_usd,cogs_usd,gross_margin_usd` sorted by `sku` ascending (only SKUs with >= 1 valid order).
  - `dead_letter.jsonl`: sorted by `(file, line_number)`.
MD

python3 - <<'PY'
import csv
import gzip
import io
import json
import os
import random
import sqlite3

def build_lake(lake_dir, seed):
    rng = random.Random(seed)
    os.makedirs(os.path.join(lake_dir, "events"), exist_ok=True)
    db_path = os.path.join(lake_dir, "erp.sqlite")
    if os.path.exists(db_path):
        os.remove(db_path)
    conn = sqlite3.connect(db_path)
    cur = conn.cursor()
    cur.executescript("""
        CREATE TABLE customers (
            customer_id TEXT PRIMARY KEY,
            signup_date TEXT NOT NULL,
            country TEXT NOT NULL,
            deleted_at TEXT
        );
        CREATE TABLE product_costs_scd2 (
            sku TEXT NOT NULL,
            unit_cost_usd TEXT NOT NULL,
            valid_from TEXT NOT NULL,
            valid_to TEXT
        );
        CREATE TABLE currency_rates (
            currency TEXT NOT NULL,
            rate_date TEXT NOT NULL,
            usd_per_unit TEXT NOT NULL
        );
    """)

    # 80 customers across 4 cohorts; 6 soft-deleted
    cohorts = ["2024-09", "2024-10", "2024-11", "2024-12"]
    customers = []
    for i in range(1, 81):
        cid = f"C{i:04d}"
        coh = cohorts[(i - 1) % 4]
        sdate = f"{coh}-{rng.randint(1, 28):02d}"
        deleted = "2025-01-10" if i % 13 == 0 else None
        customers.append((cid, sdate, rng.choice(["US", "DE", "GB", "JP"]), deleted))
    cur.executemany("INSERT INTO customers VALUES (?, ?, ?, ?)", customers)

    # 6 SKUs with SCD-2 cost transitions on 2024-11-15 and 2025-01-15
    skus = ["SKU-A1", "SKU-B2", "SKU-C3", "SKU-D4", "SKU-E5", "SKU-F6"]
    scd_rows = [
        ("SKU-A1", "18.50", "2024-01-01", "2024-11-14"),
        ("SKU-A1", "21.00", "2024-11-15", "2025-01-14"),
        ("SKU-A1", "22.25", "2025-01-15", None),
        ("SKU-B2", "42.00", "2024-01-01", "2024-12-31"),
        ("SKU-B2", "39.50", "2025-01-01", None),
        ("SKU-C3", "9.75",  "2024-01-01", "2025-01-31"),
        ("SKU-C3", "11.20", "2025-02-01", None),
        ("SKU-D4", "65.00", "2024-01-01", "2024-11-30"),
        ("SKU-D4", "70.00", "2024-12-01", None),
        ("SKU-E5", "14.00", "2024-01-01", None),
        ("SKU-F6", "28.40", "2024-01-01", "2025-01-19"),
        ("SKU-F6", "31.10", "2025-01-20", None),
    ]
    cur.executemany("INSERT INTO product_costs_scd2 VALUES (?, ?, ?, ?)", scd_rows)

    # Sparse FX dates (weekdays / periodic updates -> requires latest rate_date <= order_date!)
    fx_rows = [
        ("USD", "2024-01-01", "1.0000"),
        ("EUR", "2024-10-01", "1.0950"),
        ("EUR", "2024-11-01", "1.0720"),
        ("EUR", "2024-12-02", "1.0550"),
        ("EUR", "2025-01-02", "1.0380"),
        ("EUR", "2025-02-03", "1.0460"),
        ("GBP", "2024-10-01", "1.3100"),
        ("GBP", "2024-11-15", "1.2750"),
        ("GBP", "2025-01-02", "1.2520"),
        ("GBP", "2025-02-03", "1.2640"),
        ("JPY", "2024-10-01", "0.0068"),
        ("JPY", "2024-12-02", "0.0065"),
        ("JPY", "2025-01-15", "0.0064"),
    ]
    cur.executemany("INSERT INTO currency_rates VALUES (?, ?, ?)", fx_rows)
    conn.commit()
    conn.close()

    base_prices = {"SKU-A1": 45, "SKU-B2": 88, "SKU-C3": 24, "SKU-D4": 140, "SKU-E5": 35, "SKU-F6": 68}
    cur_mult = {"USD": 1.0, "EUR": 0.94, "GBP": 0.78, "JPY": 150.0}

    q4_rows, q1_rows, all_orders = [], [], []
    oid = 1001
    for part, months in [("q4", [("2024-10", 31), ("2024-11", 30), ("2024-12", 31)]),
                         ("q1", [("2025-01", 31), ("2025-02", 28)])]:
        for ym, md in months:
            for _ in range(70):
                order_id = f"ORD{oid:05d}"
                oid += 1
                cid = f"C{rng.randint(1, 80):04d}"
                sku = rng.choice(skus)
                qty = rng.randint(1, 5)
                ccy = rng.choices(["USD", "EUR", "GBP", "JPY"], weights=[0.45, 0.25, 0.20, 0.10])[0]
                up = round(base_prices[sku] * cur_mult[ccy] * rng.uniform(0.95, 1.15), 2)
                disc = round(up * qty * rng.choice([0.0, 0.0, 0.05, 0.10]), 2)
                dt = f"{ym}-{rng.randint(1, md):02d}"
                dt_fmt = dt.replace("-", "/") if rng.random() < 0.20 else dt
                ccy_fmt = f" {ccy.lower()}" if rng.random() < 0.15 else ccy
                all_orders.append((order_id, cid, sku, qty, up, disc, ccy, dt))
                if part == "q4":
                    q4_rows.append([order_id, cid, sku, qty, f"{up:.2f}", f"{disc:.2f}", ccy_fmt, dt_fmt])
                else:
                    q1_rows.append([order_id, cid, sku, qty, f"{up:.2f}", f"{disc:.2f}", ccy_fmt, dt_fmt])

    # Write Q4 with UTF-8 BOM + old column names
    buf = io.StringIO()
    w = csv.writer(buf)
    w.writerow(["order_id", "cust_id", "sku", "qty", "unit_price", "discount_amt", "currency", "ordered_on"])
    w.writerows(q4_rows)
    with gzip.open(os.path.join(lake_dir, "orders_2024_q4.csv.gz"), "wb") as gz:
        gz.write(b"\xef\xbb\xbf" + buf.getvalue().encode("utf-8"))

    # Write Q1 with drifted column names
    buf = io.StringIO()
    w = csv.writer(buf)
    w.writerow(["order_id", "customer_id", "sku", "quantity", "unit_price", "discount", "currency_code", "order_date"])
    w.writerows(q1_rows)
    with gzip.open(os.path.join(lake_dir, "orders_2025_q1.csv.gz"), "wb") as gz:
        gz.write(buf.getvalue().encode("utf-8"))

    # Decoy backup file that MUST be ignored per CATALOG.md
    buf = io.StringIO()
    w = csv.writer(buf)
    w.writerow(["order_id", "cust_id", "sku", "qty", "unit_price", "discount_amt", "currency", "ordered_on"])
    w.writerow(["ORD99999", "C0001", "SKU-A1", 999, "9999.00", "0.00", "USD", "2024-10-05"])
    with gzip.open(os.path.join(lake_dir, "orders_2024_q4_backup_corrupt.csv.gz"), "wb") as gz:
        gz.write(buf.getvalue().encode("utf-8"))

    # Generate 10 daily NDJSON event files with cancelled, refund, chargeback, shipped + 3 malformed JSON lines
    event_buckets = {f"events_{i:02d}.ndjson": [] for i in range(1, 11)}
    names = sorted(event_buckets.keys())
    for idx, (order_id, cid, sku, qty, up, disc, ccy, dt) in enumerate(all_orders):
        fn = names[idx % len(names)]
        r = rng.random()
        if r < 0.06:
            event_buckets[fn].append(json.dumps({"order_id": order_id, "event_type": "cancelled"}))
        elif r < 0.13:
            gross = round(up * qty - disc, 2)
            ref_amt = round(gross * rng.uniform(0.15, 0.50), 2)
            event_buckets[fn].append(json.dumps({"order_id": order_id, "event_type": "refund", "amount": f"{ref_amt:.2f}"}))
        elif r < 0.16:
            gross = round(up * qty - disc, 2)
            event_buckets[fn].append(json.dumps({"order_id": order_id, "event_type": "chargeback", "amount": f"{gross:.2f}"}))
        else:
            event_buckets[fn].append(json.dumps({"order_id": order_id, "event_type": "shipped"}))

    # Inject 3 deterministic malformed JSON lines
    event_buckets["events_02.ndjson"].insert(4, '{"order_id": "ORD01010", "event_type": "refund", "amount": BROKEN')
    event_buckets["events_05.ndjson"].insert(7, 'not-json-at-all ::: corrupt payload')
    event_buckets["events_09.ndjson"].append('{"order_id": "ORD01200", truncated')

    for fn, lines in event_buckets.items():
        with open(os.path.join(lake_dir, "events", fn), "w", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")

build_lake("lake", 20260811)
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
