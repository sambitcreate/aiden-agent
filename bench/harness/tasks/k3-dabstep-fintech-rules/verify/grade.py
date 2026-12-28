import csv
import json
import os
import random
import subprocess
import sys
import tempfile
from collections import defaultdict
from decimal import Decimal, ROUND_HALF_EVEN

SURCHARGE_MCCS = {5812, 5999, 7995}


def parse_bool(v):
    return str(v).strip().lower() == "true"


def prev_month(ym):
    y, m = map(int, ym.split("-"))
    if m == 1:
        return f"{y - 1:04d}-12"
    return f"{y:04d}-{m - 1:02d}"


def vol_bracket(vol):
    if vol < Decimal("100000"):
        return "<100k"
    if vol <= Decimal("500000"):
        return "100k-500k"
    return ">500k"


def fraud_bracket(pct):
    if pct < Decimal("1"):
        return "<1%"
    if pct <= Decimal("3"):
        return "1%-3%"
    return ">3%"


def rule_specificity(rule):
    fields = [
        "card_scheme", "account_type", "merchant_category_code", "aci",
        "is_credit", "intracountry", "monthly_volume", "monthly_fraud_level",
    ]
    c = 0
    for f in fields:
        v = rule.get(f)
        if v is not None and v != []:
            c += 1
    return c


def rule_matches(rule, tx, merchant, vol_b, fraud_b):
    if rule.get("card_scheme") is not None:
        if rule["card_scheme"].strip().lower() != tx["card_scheme"]:
            return False
    if rule.get("account_type"):
        if tx["account_type"] not in [x.strip().upper() for x in rule["account_type"]]:
            return False
    if rule.get("merchant_category_code"):
        if merchant["mcc"] not in rule["merchant_category_code"]:
            return False
    if rule.get("aci"):
        if tx["aci"] not in [x.strip().upper() for x in rule["aci"]]:
            return False
    if rule.get("is_credit") is not None:
        if rule["is_credit"] != tx["is_credit"]:
            return False
    intra = tx["issuing_country"] == merchant["acquirer_country"].strip().upper()
    if rule.get("intracountry") is not None:
        if rule["intracountry"] != intra:
            return False
    if rule.get("monthly_volume") is not None:
        if rule["monthly_volume"] != vol_b:
            return False
    if rule.get("monthly_fraud_level") is not None:
        if rule["monthly_fraud_level"] != fraud_b:
            return False
    return True


def compute_answers(data_dir, questions):
    with open(os.path.join(data_dir, "merchant_data.json"), encoding="utf-8") as f:
        merchants = json.load(f)
    with open(os.path.join(data_dir, "fees.json"), encoding="utf-8") as f:
        fees = json.load(f)

    latest = {}
    with open(os.path.join(data_dir, "payments.csv"), newline="", encoding="utf-8") as f:
        for r in csv.DictReader(f):
            ref = r["psp_reference"].strip()
            seq = int(r["event_seq"].strip())
            if ref not in latest or seq > latest[ref][0]:
                latest[ref] = (seq, r)

    settled = []
    for _, r in latest.values():
        if r["status"].strip().lower() != "settled":
            continue
        settled.append({
            "merchant": r["merchant"].strip(),
            "tx_date": r["tx_date"].strip(),
            "month": r["tx_date"].strip()[:7],
            "amount": Decimal(r["eur_amount"].strip()),
            "card_scheme": r["card_scheme"].strip().lower(),
            "account_type": r["account_type"].strip().upper(),
            "aci": r["aci"].strip().upper(),
            "is_credit": parse_bool(r["is_credit"]),
            "issuing_country": r["issuing_country"].strip().upper(),
            "fraud": parse_bool(r["has_fraudulent_dispute"]),
        })

    vol_by_mm = defaultdict(Decimal)
    fraud_by_mm = defaultdict(Decimal)
    tx_by_mm = defaultdict(list)
    for tx in settled:
        k = (tx["merchant"], tx["month"])
        vol_by_mm[k] += tx["amount"]
        if tx["fraud"]:
            fraud_by_mm[k] += tx["amount"]
        tx_by_mm[k].append(tx)

    def month_fraud_pct(m, ym):
        tot = vol_by_mm[(m, ym)]
        if tot == 0:
            return Decimal("0")
        return (fraud_by_mm[(m, ym)] / tot) * Decimal("100")

    def month_fee_total(m, ym):
        pm = prev_month(ym)
        prior_v = vol_by_mm[(m, pm)] if (m, pm) in vol_by_mm else Decimal(str(merchants[m]["prior_month_volume_eur"]))
        vb = vol_bracket(prior_v)
        fb = fraud_bracket(month_fraud_pct(m, ym))
        merch = merchants[m]
        total = Decimal("0")
        for tx in tx_by_mm[(m, ym)]:
            matched = [rl for rl in fees if rule_matches(rl, tx, merch, vb, fb)]
            matched.sort(key=lambda rl: (-rule_specificity(rl), rl["id"]))
            rl = matched[0]
            rate = Decimal(str(rl["rate"]))
            intra = tx["issuing_country"] == merch["acquirer_country"].strip().upper()
            if tx["tx_date"] >= "2025-01-01" and (not intra) and (merch["mcc"] in SURCHARGE_MCCS):
                rate += Decimal("15")
            fee = Decimal(str(rl["fixed_amount"])) + (rate * tx["amount"]) / Decimal("10000")
            total += fee
        return total

    def fmt2(d):
        return str(d.quantize(Decimal("0.01"), rounding=ROUND_HALF_EVEN))

    out = {}
    for q in questions:
        qt = q["type"]
        if qt == "total_fee":
            out[q["id"]] = fmt2(month_fee_total(q["merchant"], q["month"]))
        elif qt == "fraud_rate_pct":
            out[q["id"]] = fmt2(month_fraud_pct(q["merchant"], q["month"]))
        elif qt == "top_fee_merchant":
            best_m = max(merchants.keys(), key=lambda m: month_fee_total(m, q["month"]))
            out[q["id"]] = best_m
    return out


def build_private_dataset(pdir):
    # Copy fees.json from public data dir
    with open("data/fees.json", encoding="utf-8") as f:
        fees = json.load(f)
    merchants = {
        "VelvetRoast": {"mcc": 5812, "acquirer_country": "DE", "prior_month_volume_eur": 520000.0},
        "SkyPort": {"mcc": 4111, "acquirer_country": "NL", "prior_month_volume_eur": 90000.0},
        "ByteCasino": {"mcc": 7995, "acquirer_country": "FR", "prior_month_volume_eur": 240000.0},
    }
    with open(os.path.join(pdir, "merchant_data.json"), "w", encoding="utf-8") as f:
        json.dump(merchants, f, indent=2)
    with open(os.path.join(pdir, "fees.json"), "w", encoding="utf-8") as f:
        json.dump(fees, f, indent=2)

    rng = random.Random(20260799)
    rows = []
    pid = 900001
    for ym, max_d in [("2024-12", 31), ("2025-01", 31)]:
        for m_name, m_info in merchants.items():
            for _ in range(95):
                dt = f"{ym}-{rng.randint(1, max_d):02d}"
                scheme = rng.choice(["Visa", "Mastercard", "Amex"])
                acc_t = rng.choice(["D", "F", "H"])
                aci = rng.choice(["A", "B", "C"])
                is_cred = rng.random() < 0.55
                iss_c = m_info["acquirer_country"] if rng.random() < 0.4 else rng.choice(["US", "GB", "ES", "DE", "NL"])
                amt = round(rng.uniform(250.0, 2900.0), 2)
                fraud = rng.random() < (0.045 if m_name == "ByteCasino" else 0.012)
                ref = f"PPRIV{pid}"
                pid += 1
                rows.append({
                    "psp_reference": ref, "event_seq": "1", "merchant": m_name, "tx_date": dt,
                    "eur_amount": f"{amt:.2f}", "card_scheme": f" {scheme.lower()} ", "account_type": acc_t.lower(),
                    "aci": aci, "is_credit": str(is_cred), "issuing_country": iss_c.lower(),
                    "has_fraudulent_dispute": str(fraud), "status": "settled",
                })
                if rng.random() < 0.10:
                    rows.append({
                        "psp_reference": ref, "event_seq": "2", "merchant": m_name, "tx_date": dt,
                        "eur_amount": f"{amt:.2f}", "card_scheme": scheme, "account_type": acc_t,
                        "aci": aci, "is_credit": str(is_cred), "issuing_country": iss_c,
                        "has_fraudulent_dispute": str(fraud), "status": "reversed",
                    })
    cols = [
        "psp_reference", "event_seq", "merchant", "tx_date", "eur_amount",
        "card_scheme", "account_type", "aci", "is_credit", "issuing_country",
        "has_fraudulent_dispute", "status",
    ]
    with open(os.path.join(pdir, "payments.csv"), "w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=cols)
        w.writeheader()
        w.writerows(rows)

    pquestions = [
        {"id": "pq1", "type": "total_fee", "merchant": "VelvetRoast", "month": "2024-12", "description": "Total fees for VelvetRoast in 2024-12."},
        {"id": "pq2", "type": "total_fee", "merchant": "VelvetRoast", "month": "2025-01", "description": "Total fees for VelvetRoast in 2025-01."},
        {"id": "pq3", "type": "fraud_rate_pct", "merchant": "ByteCasino", "month": "2025-01", "description": "Fraud rate pct for ByteCasino in 2025-01."},
        {"id": "pq4", "type": "top_fee_merchant", "month": "2025-01", "description": "Top fee merchant in 2025-01."},
    ]
    with open(os.path.join(pdir, "questions.json"), "w", encoding="utf-8") as f:
        json.dump(pquestions, f, indent=2)
    return pquestions


def check_answer(expected, actual, is_numeric):
    if actual is None:
        return False
    if is_numeric:
        try:
            return abs(Decimal(str(actual).strip()) - Decimal(str(expected))) <= Decimal("0.01")
        except Exception:
            return False
    return str(actual).strip() == str(expected).strip()


def main():
    if not os.path.exists("solve.py"):
        print("FAIL: solve.py missing", file=sys.stderr)
        sys.exit(1)
    if not os.path.exists("answers.json"):
        print("FAIL: answers.json missing", file=sys.stderr)
        sys.exit(1)

    with open("questions.json", encoding="utf-8") as f:
        pub_q = json.load(f)
    with open("answers.json", encoding="utf-8") as f:
        pub_got = json.load(f)
    pub_exp = compute_answers("data", pub_q)

    passed = 0
    total = 0
    for q in pub_q:
        total += 1
        is_num = q["type"] != "top_fee_merchant"
        ok = check_answer(pub_exp[q["id"]], pub_got.get(q["id"]), is_num)
        print(f"public {q['id']}: exp={pub_exp[q['id']]} got={pub_got.get(q['id'])} -> {'OK' if ok else 'FAIL'}")
        if ok:
            passed += 1

    with tempfile.TemporaryDirectory() as pdir:
        priv_q = build_private_dataset(pdir)
        priv_out = os.path.join(pdir, "priv_answers.json")
        res = subprocess.run(
            ["python3", "solve.py", "--data-dir", pdir, "--questions", os.path.join(pdir, "questions.json"), "--out", priv_out],
            capture_output=True, text=True, timeout=30,
        )
        if res.returncode != 0 or not os.path.exists(priv_out):
            print(f"FAIL: solve.py failed on private dataset: {res.stderr}", file=sys.stderr)
            acc = passed / (total + len(priv_q))
            print(f"BENCH_METRIC=accuracy:{acc:.4f}")
            print(f"BENCH_SCORE={acc:.4f}")
            sys.exit(1)
        with open(priv_out, encoding="utf-8") as f:
            priv_got = json.load(f)
        priv_exp = compute_answers(pdir, priv_q)
        for q in priv_q:
            total += 1
            is_num = q["type"] != "top_fee_merchant"
            ok = check_answer(priv_exp[q["id"]], priv_got.get(q["id"]), is_num)
            print(f"private {q['id']}: exp={priv_exp[q['id']]} got={priv_got.get(q['id'])} -> {'OK' if ok else 'FAIL'}")
            if ok:
                passed += 1

    acc = passed / total
    print(f"BENCH_METRIC=accuracy:{acc:.4f}")
    print(f"BENCH_SCORE={acc:.4f}")
    if passed != total:
        print(f"FAIL: {passed}/{total} passed", file=sys.stderr)
        sys.exit(1)
    print("PASS")


if __name__ == "__main__":
    main()
