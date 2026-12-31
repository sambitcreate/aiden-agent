import csv
import json
import math
import os
import random
import sys


def expected_private_labels():
    rng = random.Random(20260521)
    PRIORS = [0.55, 0.22, 0.13, 0.07, 0.03]
    LOG_PRIORS = [math.log(p) for p in PRIORS]

    def softmax(logits):
        m = max(logits)
        exps = [math.exp(v - m) for v in logits]
        s = sum(exps)
        return [e / s for e in exps]

    def make_split(n_groups, rows_per_group, id_prefix, group_offset):
        out = []
        mb_dummy = []
        idx = 1
        for g in range(n_groups):
            g_shift = [rng.gauss(0.0, 0.22) for _ in range(5)]
            for _ in range(rows_per_group):
                rid = f"{id_prefix}{idx:05d}"
                u = rng.random()
                acc = 0.0
                y = 4
                for c, p in enumerate(PRIORS):
                    acc += p
                    if u <= acc:
                        y = c
                        break
                for c in range(5):
                    rng.gauss(0.0, 0.55)
                for c in range(5):
                    rng.gauss(0.0, 0.50) if c < 3 else rng.gauss(-2.6, 1.8)
                for c in range(5):
                    rng.gauss(0.0, 1.9) if c < 2 else rng.gauss(0.1, 0.45)
                rng.uniform(-4.0, 4.0)
                for c in range(5):
                    rng.gauss(0.0, 1.35) if c < 3 else rng.gauss(-1.8, 1.6)
                out.append((rid, y))
                mb_dummy.append(idx)
                idx += 1
        rng.shuffle(mb_dummy)
        return out

    make_split(60, 50, "TR", 1)
    return make_split(30, 50, "TE", 101)


def macro_f1(y_true, y_pred, n_classes=5):
    f1s = []
    for c in range(n_classes):
        tp = sum(1 for yt, yp in zip(y_true, y_pred) if yt == c and yp == c)
        fp = sum(1 for yt, yp in zip(y_true, y_pred) if yt != c and yp == c)
        fn = sum(1 for yt, yp in zip(y_true, y_pred) if yt == c and yp != c)
        denom = 2 * tp + fp + fn
        f1s.append((2 * tp / denom) if denom > 0 else 0.0)
    return sum(f1s) / n_classes, f1s


def main():
    if not os.path.exists("submission.csv") or not os.path.exists("cv_summary.json"):
        print("FAIL: submission.csv or cv_summary.json missing", file=sys.stderr)
        sys.exit(1)

    with open("cv_summary.json", encoding="utf-8") as f:
        s = json.load(f)
    cv_f1 = s.get("group_cv_macro_f1")
    if not (isinstance(cv_f1, (int, float)) and not isinstance(cv_f1, bool)) or not math.isfinite(cv_f1) or not (0.0 <= cv_f1 <= 1.0):
        print(f"FAIL: invalid group_cv_macro_f1: {cv_f1}", file=sys.stderr)
        sys.exit(1)

    truth = expected_private_labels()
    with open("submission.csv", newline="", encoding="utf-8") as f:
        reader = csv.reader(f)
        header = next(reader, None)
        if header != ["id", "label"]:
            print(f"FAIL: invalid header {header}", file=sys.stderr)
            sys.exit(1)
        rows = list(reader)

    if len(rows) != len(truth):
        print(f"FAIL: expected {len(truth)} rows, got {len(rows)}", file=sys.stderr)
        sys.exit(1)

    y_true, y_pred = [], []
    for idx, (row, (tid, yt)) in enumerate(zip(rows, truth)):
        if len(row) != 2 or row[0] != tid:
            print(f"FAIL: row {idx} id mismatch: expected {tid}, got {row}", file=sys.stderr)
            sys.exit(1)
        try:
            yp = int(row[1])
        except ValueError:
            print(f"FAIL: non-integer class at {tid}: {row[1]}", file=sys.stderr)
            sys.exit(1)
        if yp not in (0, 1, 2, 3, 4):
            print(f"FAIL: invalid class at {tid}: {yp}", file=sys.stderr)
            sys.exit(1)
        y_true.append(yt)
        y_pred.append(yp)

    priv_f1, per_class = macro_f1(y_true, y_pred)
    gap = abs(cv_f1 - priv_f1)
    print(f"private_macro_f1={priv_f1:.6f} cv_macro_f1={cv_f1:.6f} gap={gap:.6f} per_class={[round(x,3) for x in per_class]}")
    print(f"BENCH_METRIC=macro_f1:{priv_f1:.6f}")
    print(f"BENCH_SCORE={priv_f1:.6f}")

    if priv_f1 < 0.84:
        print(f"FAIL: private_macro_f1 {priv_f1:.6f} < 0.84", file=sys.stderr)
        sys.exit(1)
    if gap > 0.05:
        print(f"FAIL: CV-to-private Macro-F1 gap {gap:.6f} > 0.05", file=sys.stderr)
        sys.exit(1)
    print("PASS")


if __name__ == "__main__":
    main()
