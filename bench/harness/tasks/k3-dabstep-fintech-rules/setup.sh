#!/usr/bin/env bash
set -euo pipefail

mkdir -p data docs

cat > docs/manual.md <<'MD'
# Payment Fee Calculation Manual (v2.4)

## 1. Payment Log Cleaning & Deduplication
`payments.csv` may contain leading/trailing whitespace, mixed casing on `card_scheme` / `account_type` / `country` / `status`, and duplicate `psp_reference` rows from webhook retries.
- Normalize string fields by stripping whitespace; compare `card_scheme`, `account_type`, `country`, and `status` case-insensitively (canonical uppercase for `country`/`account_type`, lowercase for `status`, title/upper-normalized scheme).
- Deduplicate by `psp_reference` using `event_seq` (integer): keep the record with the **highest `event_seq`** for each `psp_reference`.
- Only transactions whose final deduplicated `status` is `settled` incur processing fees or count toward monthly settled volume. Rows whose final status is `reversed` or `failed` are excluded from fee billing and settled volume.

## 2. Fee Formula
For each settled transaction of amount `A` (in EUR, parsed as `Decimal`):
`fee = fixed_amount + (rate * A) / Decimal("10000")`
where `rate` is expressed in basis points (1 bp = 0.01% = 1/10000).
Do NOT round intermediate per-transaction fees; sum exact `Decimal` values across all matching transactions and apply `ROUND_HALF_EVEN` to 2 decimal places (`0.01`) only at the final aggregated answer (unless a question asks for a specific per-transaction average, which also rounds at the final step).

## 3. Matching Fee Rules (`fees.json`)
A rule in `fees.json` applies to a transaction `(tx, merchant, month_context)` when EVERY non-null / non-empty field on the rule matches:
- `card_scheme`: exact case-insensitive match (or `null` = wildcard).
- `account_type`: `tx.account_type` in rule's list (or empty/null = wildcard).
- `merchant_category_code`: `merchant.mcc` in rule's list (or empty/null = wildcard).
- `aci`: `tx.aci` in rule's list (or empty/null = wildcard).
- `is_credit`: exact boolean match (or `null` = wildcard).
- `intracountry`: boolean match against `(tx.issuing_country == merchant.acquirer_country)` (or `null` = wildcard).
- `monthly_volume`: bracket string (`"<100k"`, `"100k-500k"`, `">500k"`, or `null` = wildcard) evaluated against the merchant's **monthly volume** (see Section 4 & Glossary).
- `monthly_fraud_level`: bracket string (`"<1%"`, `"1%-3%"`, `">3%"`, or `null` = wildcard) evaluated against the merchant's **monthly fraud rate** (see Section 4 & Glossary).

### Rule Tie-Breaking
If multiple rules match a single transaction, select the single rule with:
1. Highest **specificity** = count of non-null/non-empty constraint fields matched among the 8 constraint fields above.
2. If tied on specificity, lowest integer `id`.

## 4. Monthly Volume & Fraud Level Brackets
- Volume brackets (EUR):
  - `<100k`: `volume < 100000`
  - `100k-500k`: `100000 <= volume <= 500000`
  - `>500k`: `volume > 500000`
- Fraud level brackets (percentage of monthly volume):
  - `<1%`: `fraud_pct < 1.0`
  - `1%-3%`: `1.0 <= fraud_pct <= 3.0`
  - `>3%`: `fraud_pct > 3.0`
- See `docs/glossary.md` and `docs/fee_amendments_2025.md` for exact definitions and 2025 effective amendments.
MD

cat > docs/glossary.md <<'MD'
# Glossary & Metric Definitions

- **Monthly Fraud Rate (`fraud_pct`)**: Defined as `(sum of EUR amounts of settled transactions with has_fraudulent_dispute == true in that calendar month) / (sum of EUR amounts of ALL settled transactions in that calendar month) * 100`. Note this is **gross-volume-weighted**, NOT transaction-count-weighted.
- **Monthly Volume Tier Lookup**: As of the Billing Clarity Policy, a merchant's `monthly_volume` bracket for calendar month `M` is determined by their **prior calendar month's (`M - 1`) settled EUR volume** (or `merchant_data.json`'s `prior_month_volume_eur` if month `M - 1` has no rows in `payments.csv`). By contrast, `monthly_fraud_level` is always computed on the **same calendar month `M`**.
- **Intracountry**: `True` when `issuing_country == acquirer_country` (case-insensitive), `False` otherwise.
MD

cat > docs/fee_amendments_2025.md <<'MD'
# 2025 Fee Schedule Amendments (Effective 2025-01-01)

1. **Cross-Border High-Risk MCC Surcharge**:
   For any settled transaction dated on or after `2025-01-01` where `intracountry == False` AND the merchant's `mcc` is in `[5812, 5999, 7995]`, add an additional **15 basis points (`+15`)** to the matched rule's `rate` (i.e. `effective_rate = rule.rate + 15`) before computing `(effective_rate * A) / 10000`.
2. **Rounding**:
   All final EUR totals must be rounded to 2 decimal places using `Decimal.quantize(Decimal("0.01"), rounding=ROUND_HALF_EVEN)` and returned as a string formatted with 2 decimals (e.g. `"1234.50"`). Final basis-point or percentage answers also round `ROUND_HALF_EVEN` to 2 decimals as strings (e.g. `"2.45"`).
MD

python3 - <<'PY'
import csv
import json
import random
from decimal import Decimal

rng = random.Random(20260701)

merchants = {
    "NordicBrew": {"mcc": 5812, "acquirer_country": "NL", "prior_month_volume_eur": 125000.0},
    "PixelVault": {"mcc": 5999, "acquirer_country": "DE", "prior_month_volume_eur": 620000.0},
    "MetroTransit": {"mcc": 4111, "acquirer_country": "FR", "prior_month_volume_eur": 85000.0},
    "AlpineGear": {"mcc": 5941, "acquirer_country": "NL", "prior_month_volume_eur": 310000.0},
    "ArcadeCloud": {"mcc": 7995, "acquirer_country": "ES", "prior_month_volume_eur": 45000.0},
}

fees = [
    # Fallback rules (specificity 1)
    {"id": 1, "card_scheme": "Visa", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.12, "rate": 45},
    {"id": 2, "card_scheme": "Mastercard", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.14, "rate": 48},
    {"id": 3, "card_scheme": "Amex", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.20, "rate": 85},
    # Intracountry discounts (specificity 2)
    {"id": 10, "card_scheme": "Visa", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": True, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.08, "rate": 25},
    {"id": 11, "card_scheme": "Mastercard", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": True, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.09, "rate": 28},
    # Credit vs Debit + Intracountry (specificity 3)
    {"id": 20, "card_scheme": "Visa", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": True, "intracountry": False, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.15, "rate": 72},
    {"id": 21, "card_scheme": "Visa", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": False, "intracountry": False, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.11, "rate": 38},
    {"id": 22, "card_scheme": "Mastercard", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": True, "intracountry": False, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.16, "rate": 75},
    # Volume tiers (specificity 3 & 4)
    {"id": 30, "card_scheme": "Visa", "account_type": ["D", "F"], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": ">500k", "monthly_fraud_level": None, "fixed_amount": 0.05, "rate": 18},
    {"id": 31, "card_scheme": "Mastercard", "account_type": ["D", "F"], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": "100k-500k", "monthly_fraud_level": None, "fixed_amount": 0.07, "rate": 32},
    {"id": 32, "card_scheme": "Visa", "account_type": ["H"], "merchant_category_code": [5812, 5999], "aci": ["A", "B"], "is_credit": True, "intracountry": None, "monthly_volume": "100k-500k", "monthly_fraud_level": None, "fixed_amount": 0.10, "rate": 52},
    # Fraud penalty rules (specificity 2, 3, 4)
    {"id": 40, "card_scheme": "Visa", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": None, "monthly_fraud_level": ">3%", "fixed_amount": 0.30, "rate": 130},
    {"id": 41, "card_scheme": "Mastercard", "account_type": [], "merchant_category_code": [], "aci": [], "is_credit": None, "intracountry": None, "monthly_volume": None, "monthly_fraud_level": ">3%", "fixed_amount": 0.32, "rate": 135},
    {"id": 42, "card_scheme": "Visa", "account_type": ["F", "H"], "merchant_category_code": [5999, 7995], "aci": [], "is_credit": True, "intracountry": False, "monthly_volume": None, "monthly_fraud_level": "1%-3%", "fixed_amount": 0.22, "rate": 98},
    {"id": 43, "card_scheme": "Amex", "account_type": ["H"], "merchant_category_code": [7995], "aci": ["C"], "is_credit": True, "intracountry": None, "monthly_volume": "<100k", "monthly_fraud_level": ">3%", "fixed_amount": 0.45, "rate": 165},
    # Transit low-value MCC rule (specificity 3)
    {"id": 50, "card_scheme": "Visa", "account_type": [], "merchant_category_code": [4111], "aci": ["A"], "is_credit": None, "intracountry": True, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.03, "rate": 12},
    {"id": 51, "card_scheme": "Mastercard", "account_type": [], "merchant_category_code": [4111], "aci": ["A"], "is_credit": None, "intracountry": True, "monthly_volume": None, "monthly_fraud_level": None, "fixed_amount": 0.04, "rate": 15},
]

with open("data/merchant_data.json", "w", encoding="utf-8") as f:
    json.dump(merchants, f, indent=2)
with open("data/fees.json", "w", encoding="utf-8") as f:
    json.dump(fees, f, indent=2)

# Generate ~1,600 payments across 2024-12, 2025-01, 2025-02 with retries, reversals, whitespace, mixed case
rows = []
psp_id = 100001
months = [("2024-12", 31), ("2025-01", 31), ("2025-02", 28)]
schemes = ["Visa", "Mastercard", "Amex"]
countries = ["NL", "DE", "FR", "ES", "US", "GB"]
acc_types = ["D", "F", "H"]
acis = ["A", "B", "C"]

for ym, max_d in months:
    for m_name, m_info in merchants.items():
        n_tx = 110 if m_name != "PixelVault" else 140
        for _ in range(n_tx):
            day = rng.randint(1, max_d)
            dt = f"{ym}-{day:02d}"
            scheme = rng.choices(schemes, weights=[0.55, 0.35, 0.10])[0]
            acc_t = rng.choice(acc_types)
            aci = rng.choice(acis)
            is_cred = rng.random() < 0.58
            iss_c = m_info["acquirer_country"] if rng.random() < 0.45 else rng.choice(countries)

            # Tailor volumes & fraud rates so different merchants hit different brackets cleanly
            if m_name == "PixelVault":
                amt = round(rng.uniform(1800.0, 6200.0), 2)
                fraud_p = 0.022
            elif m_name == "ArcadeCloud":
                amt = round(rng.uniform(80.0, 750.0), 2)
                fraud_p = 0.055 if ym == "2025-02" else 0.015
            elif m_name == "NordicBrew":
                amt = round(rng.uniform(450.0, 2600.0), 2)
                fraud_p = 0.018
            elif m_name == "AlpineGear":
                amt = round(rng.uniform(600.0, 3400.0), 2)
                fraud_p = 0.008
            else:
                amt = round(rng.uniform(120.0, 950.0), 2)
                fraud_p = 0.005

            fraud = rng.random() < fraud_p
            if fraud:
                amt = round(amt * 1.4, 2)  # higher-value fraud so volume-weighted differs from count-weighted!

            ref = f"PSP{psp_id}"
            psp_id += 1

            # Dirty formatting on some rows
            s_out = f" {scheme.lower()} " if rng.random() < 0.15 else scheme
            c_out = f" {iss_c.lower()}" if rng.random() < 0.12 else iss_c
            a_out = f"{acc_t.lower()} " if rng.random() < 0.12 else acc_t

            # 8% have retry duplicates; 4% are later reversed
            if rng.random() < 0.08:
                rows.append({
                    "psp_reference": ref, "event_seq": "1", "merchant": m_name, "tx_date": dt,
                    "eur_amount": f"{amt:.2f}", "card_scheme": s_out, "account_type": a_out,
                    "aci": aci, "is_credit": str(is_cred), "issuing_country": c_out,
                    "has_fraudulent_dispute": str(fraud), "status": "settled",
                })
                final_status = "reversed" if rng.random() < 0.45 else " SETTLED "
                rows.append({
                    "psp_reference": ref, "event_seq": "2", "merchant": m_name, "tx_date": dt,
                    "eur_amount": f"{amt:.2f}", "card_scheme": scheme, "account_type": acc_t,
                    "aci": aci, "is_credit": str(is_cred), "issuing_country": iss_c,
                    "has_fraudulent_dispute": str(fraud), "status": final_status,
                })
            else:
                st = "failed" if rng.random() < 0.03 else ("Settled" if rng.random() < 0.2 else "settled")
                rows.append({
                    "psp_reference": ref, "event_seq": "1", "merchant": m_name, "tx_date": dt,
                    "eur_amount": f"{amt:.2f}", "card_scheme": s_out, "account_type": a_out,
                    "aci": aci, "is_credit": str(is_cred), "issuing_country": c_out,
                    "has_fraudulent_dispute": str(fraud), "status": st,
                })

rng.shuffle(rows)
cols = [
    "psp_reference", "event_seq", "merchant", "tx_date", "eur_amount",
    "card_scheme", "account_type", "aci", "is_credit", "issuing_country",
    "has_fraudulent_dispute", "status",
]
with open("data/payments.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.DictWriter(f, fieldnames=cols)
    w.writeheader()
    w.writerows(rows)

questions = [
    {"id": "q1", "type": "total_fee", "merchant": "NordicBrew", "month": "2024-12", "description": "Total processing fees (EUR, 2dp string) for NordicBrew in 2024-12."},
    {"id": "q2", "type": "total_fee", "merchant": "NordicBrew", "month": "2025-01", "description": "Total processing fees (EUR, 2dp string) for NordicBrew in 2025-01 (note 2025 amendments and prior-month volume tier)."},
    {"id": "q3", "type": "total_fee", "merchant": "PixelVault", "month": "2025-01", "description": "Total processing fees (EUR, 2dp string) for PixelVault in 2025-01."},
    {"id": "q4", "type": "fraud_rate_pct", "merchant": "ArcadeCloud", "month": "2025-02", "description": "Monthly gross-volume-weighted fraud rate percentage (2dp string, without '%') for ArcadeCloud in 2025-02."},
    {"id": "q5", "type": "total_fee", "merchant": "ArcadeCloud", "month": "2025-02", "description": "Total processing fees (EUR, 2dp string) for ArcadeCloud in 2025-02."},
    {"id": "q6", "type": "top_fee_merchant", "month": "2025-02", "description": "Name of the merchant with the highest total processing fees in 2025-02 (exact merchant name string)."},
]
with open("questions.json", "w", encoding="utf-8") as f:
    json.dump(questions, f, indent=2)
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
