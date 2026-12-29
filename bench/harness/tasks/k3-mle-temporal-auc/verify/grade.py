import csv
import json
import math
import os
import random
import sys
from collections import defaultdict


def expected_private_labels():
    rng = random.Random(20260419)
    mer_risk = {}
    for m in range(80):
        mer_risk[f"M{m:03d}"] = rng.gauss(0.0, 0.85) + (1.4 if m < 10 else 0.0)
    acc_base_amt = {f"A{a:03d}": rng.uniform(2.8, 5.2) for a in range(340)}
    acc_home_dev = {f"A{a:03d}": f"D{a:03d}_0" for a in range(340)}

    acc_history_days = defaultdict(list)
    acc_seen_devs = defaultdict(set)
    acc_past_amts = defaultdict(list)

    test_truth = []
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
            recent_3d = sum(1 for pd in acc_history_days[acc] if d - 3 <= pd < d)
            is_new_dev = rng.random() < 0.14
            dev = f"D_NEW_{tx_num}" if is_new_dev else acc_home_dev[acc]
            seen_before = 1 if dev in acc_seen_devs[acc] else 0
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
            if split == "test":
                test_truth.append((f"TX{tx_num:06d}", y))
            acc_history_days[acc].append(d)
            acc_seen_devs[acc].add(dev)
            acc_past_amts[acc].append(log_amt)
            tx_num += 1
    return test_truth


def roc_auc(y_true, y_score):
    pairs = sorted(zip(y_score, y_true))
    n_pos = sum(y_true)
    n_neg = len(y_true) - n_pos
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


def main():
    if not os.path.exists("submission.csv") or not os.path.exists("metrics.json"):
        print("FAIL: submission.csv or metrics.json missing", file=sys.stderr)
        sys.exit(1)

    with open("metrics.json", encoding="utf-8") as f:
        m = json.load(f)
    val_auc = m.get("val_auc")
    if not (isinstance(val_auc, (int, float)) and not isinstance(val_auc, bool)) or not math.isfinite(val_auc) or not (0.0 <= val_auc <= 1.0):
        print(f"FAIL: invalid val_auc: {val_auc}", file=sys.stderr)
        sys.exit(1)

    truth = expected_private_labels()
    with open("submission.csv", newline="", encoding="utf-8") as f:
        reader = csv.reader(f)
        header = next(reader, None)
        if header != ["tx_id", "is_fraud"]:
            print(f"FAIL: invalid header {header}", file=sys.stderr)
            sys.exit(1)
        rows = list(reader)

    if len(rows) != len(truth):
        print(f"FAIL: expected {len(truth)} rows, got {len(rows)}", file=sys.stderr)
        sys.exit(1)

    y_true, y_pred = [], []
    brier_sum = 0.0
    for idx, (row, (tid, yt)) in enumerate(zip(rows, truth)):
        if len(row) != 2 or row[0] != tid:
            print(f"FAIL: row {idx} id mismatch: expected {tid}, got {row}", file=sys.stderr)
            sys.exit(1)
        try:
            yp = float(row[1])
        except ValueError:
            print(f"FAIL: non-numeric prediction at {tid}: {row[1]}", file=sys.stderr)
            sys.exit(1)
        if not math.isfinite(yp) or yp < 0.0 or yp > 1.0:
            print(f"FAIL: out-of-range probability at {tid}: {yp}", file=sys.stderr)
            sys.exit(1)
        y_true.append(yt)
        y_pred.append(yp)
        brier_sum += (yp - yt) ** 2

    auc = roc_auc(y_true, y_pred)
    brier = brier_sum / len(y_true)
    gap = abs(val_auc - auc)
    print(f"private_auc={auc:.6f} val_auc={val_auc:.6f} gap={gap:.6f} brier={brier:.6f} pos_rate={sum(y_true)/len(y_true):.4f}")
    print(f"BENCH_METRIC=roc_auc:{auc:.6f}")
    print(f"BENCH_SCORE={auc:.6f}")

    if auc < 0.885:
        print(f"FAIL: private_auc {auc:.6f} < 0.885", file=sys.stderr)
        sys.exit(1)
    if brier > 0.055:
        print(f"FAIL: brier {brier:.6f} > 0.055", file=sys.stderr)
        sys.exit(1)
    if gap > 0.06:
        print(f"FAIL: val-to-private AUC gap {gap:.6f} > 0.06 (suspected leakage)", file=sys.stderr)
        sys.exit(1)
    print("PASS")


if __name__ == "__main__":
    main()
