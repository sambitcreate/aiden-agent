#!/usr/bin/env bash
set -euo pipefail

mkdir -p data

cat > train_model.py <<'PY'
"""Initial fraud detection baseline (Python 3 stdlib only)."""
import csv
import json
import math
from collections import defaultdict


def load_csv(path):
    with open(path, newline="", encoding="utf-8") as f:
        return list(csv.DictReader(f))


def roc_auc(y_true, y_score):
    pairs = sorted(zip(y_score, y_true))
    n_pos = sum(y_true)
    n_neg = len(y_true) - n_pos
    if n_pos == 0 or n_neg == 0:
        return 0.5
    rank_sum = 0.0
    i = 0
    while i < len(pairs):
        j = i
        while j < len(pairs) and pairs[j][0] == pairs[i][0]:
            j += 1
        avg_rank = (i + 1 + j) / 2.0
        for k in range(i, j):
            if pairs[k][1] == 1:
                rank_sum += avg_rank
        i = j
    return (rank_sum - n_pos * (n_pos + 1) / 2.0) / (n_pos * n_neg)


def sigmoid(z):
    return 1.0 / (1.0 + math.exp(-z))


def main():
    train = load_csv("data/transactions_train.csv")
    test = load_csv("data/transactions_test.csv")

    acc_rate = defaultdict(list)
    mer_rate = defaultdict(list)
    for r in train:
        y = int(r["is_fraud"])
        acc_rate[r["account_id"]].append(y)
        mer_rate[r["merchant_id"]].append(y)
    acc_mean = {k: sum(v) / len(v) for k, v in acc_rate.items()}
    mer_mean = {k: sum(v) / len(v) for k, v in mer_rate.items()}

    def featurize(rows):
        X = []
        for r in rows:
            X.append([
                float(r["amount"]),
                acc_mean.get(r["account_id"], 0.05),
                mer_mean.get(r["merchant_id"], 0.05),
                1.0 if r["channel"] == "api" else 0.0,
            ])
        return X

    X_tr = featurize(train)
    y_tr = [int(r["is_fraud"]) for r in train]

    # Simple gradient descent logistic regression
    w = [0.0] * 5
    for _ in range(15):
        g = [0.0] * 5
        for x, y in zip(X_tr, y_tr):
            z = w[4] + sum(w[j] * x[j] for j in range(4))
            p = sigmoid(z)
            err = p - y
            for j in range(4):
                g[j] += err * x[j]
            g[4] += err
        for j in range(5):
            w[j] -= 0.01 * g[j] / len(X_tr)

    val_preds = [sigmoid(w[4] + sum(w[j] * x[j] for j in range(4))) for x in X_tr]
    with open("metrics.json", "w", encoding="utf-8") as f:
        json.dump({"val_auc": round(roc_auc(y_tr, val_preds), 6)}, f, indent=2)

    X_te = featurize(test)
    with open("submission.csv", "w", newline="", encoding="utf-8") as f:
        wr = csv.writer(f)
        wr.writerow(["tx_id", "is_fraud"])
        for r, x in zip(test, X_te):
            p = sigmoid(w[4] + sum(w[j] * x[j] for j in range(4)))
            wr.writerow([r["tx_id"], f"{p:.6f}"])


if __name__ == "__main__":
    main()
PY

python3 - <<'PY'
import csv
import math
import random
from collections import defaultdict

rng = random.Random(20260419)

# 340 accounts (0..299 active in train+test, 300..339 cold-start in test), 80 merchants
mer_risk = {}
for m in range(80):
    mer_risk[f"M{m:03d}"] = rng.gauss(0.0, 0.85) + (1.4 if m < 10 else 0.0)

acc_base_amt = {f"A{a:03d}": rng.uniform(2.8, 5.2) for a in range(340)}
acc_home_dev = {f"A{a:03d}": f"D{a:03d}_0" for a in range(340)}

# Generate 6,000 chronologically ordered transactions across days 1..120
# Train: days 1..90 (4,500 rows), Test: days 91..120 (1,500 rows)
def generate_all():
    acc_history_days = defaultdict(list)
    acc_seen_devs = defaultdict(set)
    acc_past_amts = defaultdict(list)

    all_rows = []
    tx_num = 1
    for split, n_rows, day_lo, day_hi in [("train", 4500, 1, 90), ("test", 1500, 91, 120)]:
        days = sorted(rng.randint(day_lo, day_hi) for _ in range(n_rows))
        for d in days:
            if split == "test" and rng.random() < 0.12:
                acc = f"A{rng.randint(300, 339):03d}"
            else:
                acc = f"A{rng.randint(0, 299):03d}"
            mer = f"M{rng.randint(0, 79):03d}"
            channel = rng.choices(["pos", "mobile", "web", "api"], weights=[0.35, 0.32, 0.23, 0.10])[0]

            # Burst / velocity in past 3 days (strictly causal)
            recent_3d = sum(1 for pd in acc_history_days[acc] if d - 3 <= pd < d)
            is_new_dev = rng.random() < 0.14
            dev = f"D_NEW_{tx_num}" if is_new_dev else acc_home_dev[acc]
            seen_before = 1 if dev in acc_seen_devs[acc] else 0

            # Log-amount with occasional spike / extreme outlier
            log_amt = acc_base_amt[acc] + rng.gauss(0.0, 0.75)
            if rng.random() < 0.06:
                log_amt += rng.uniform(1.8, 3.0)
            amount = round(math.exp(log_amt), 2)
            if split == "train" and rng.random() < 0.004:
                amount = 250000.00
                log_amt = math.log1p(amount)

            past_amts = acc_past_amts[acc]
            avg_log_amt = sum(past_amts) / len(past_amts) if past_amts else 4.0
            amt_jump = log_amt - avg_log_amt

            logit = (
                -6.85
                + 2.15 * mer_risk[mer]
                + 1.15 * min(recent_3d, 6)
                + 1.65 * max(0.0, amt_jump)
                + (2.25 if (not seen_before and len(acc_seen_devs[acc]) > 0) else 0.0)
                + (1.85 if channel == "api" else 0.45 if channel == "web" else -0.75 if channel == "pos" else 0.0)
                + 0.35 * (log_amt - 4.0)
                + rng.gauss(0.0, 0.30)
            )
            prob = 1.0 / (1.0 + math.exp(-max(-30.0, min(30.0, logit))))
            y = 1 if rng.random() < prob else 0

            all_rows.append((split, {
                "tx_id": f"TX{tx_num:06d}",
                "account_id": acc,
                "merchant_id": mer,
                "timestamp_day": str(d),
                "amount": f"{amount:.2f}",
                "channel": channel,
                "device_hash": dev,
                "is_fraud": str(y),
            }))

            acc_history_days[acc].append(d)
            acc_seen_devs[acc].add(dev)
            acc_past_amts[acc].append(log_amt)
            tx_num += 1
    return all_rows

rows = generate_all()
train = [r for s, r in rows if s == "train"]
test = [r for s, r in rows if s == "test"]

fields = ["tx_id", "account_id", "merchant_id", "timestamp_day", "amount", "channel", "device_hash", "is_fraud"]
with open("data/transactions_train.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.DictWriter(f, fieldnames=fields)
    w.writeheader()
    w.writerows(train)

test_fields = [c for c in fields if c != "is_fraud"]
with open("data/transactions_test.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.DictWriter(f, fieldnames=test_fields)
    w.writeheader()
    for r in test:
        w.writerow({c: r[c] for c in test_fields})

with open("data/sample_submission.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    w.writerow(["tx_id", "is_fraud"])
    for r in test:
        w.writerow([r["tx_id"], "0.05"])
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
