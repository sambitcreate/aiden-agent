#!/usr/bin/env bash
set -euo pipefail

mkdir -p data

cat > blend.py <<'PY'
"""Initial ensemble blending baseline (Python 3 stdlib only)."""
import csv
import json


def load_csv(path):
    with open(path, newline="", encoding="utf-8") as f:
        return list(csv.DictReader(f))


def macro_f1(y_true, y_pred, n_classes=5):
    f1s = []
    for c in range(n_classes):
        tp = sum(1 for yt, yp in zip(y_true, y_pred) if yt == c and yp == c)
        fp = sum(1 for yt, yp in zip(y_true, y_pred) if yt != c and yp == c)
        fn = sum(1 for yt, yp in zip(y_true, y_pred) if yt == c and yp != c)
        denom = 2 * tp + fp + fn
        f1s.append((2 * tp / denom) if denom > 0 else 0.0)
    return sum(f1s) / n_classes


def main():
    labels = load_csv("data/train_labels.csv")
    oa = load_csv("data/oof_model_a.csv")
    ob = load_csv("data/oof_model_b.csv")
    oc = load_csv("data/oof_model_c.csv")

    cols = [f"c{k}" for k in range(5)]
    y_true = [int(r["label"]) for r in labels]
    oof_pred = []
    for ra, rb, rc in zip(oa, ob, oc):
        scores = [(float(ra[c]) + float(rb[c]) + float(rc[c])) / 3.0 for c in cols]
        oof_pred.append(max(range(5), key=lambda k: scores[k]))

    score = macro_f1(y_true, oof_pred)
    with open("cv_summary.json", "w", encoding="utf-8") as f:
        json.dump({"group_cv_macro_f1": round(score, 6)}, f, indent=2)

    ta = load_csv("data/test_model_a.csv")
    tb = load_csv("data/test_model_b.csv")
    tc = load_csv("data/test_model_c.csv")
    with open("submission.csv", "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(["id", "label"])
        for ra, rb, rc in zip(ta, tb, tc):
            scores = [(float(ra[c]) + float(rb[c]) + float(rc[c])) / 3.0 for c in cols]
            w.writerow([ra["id"], max(range(5), key=lambda k: scores[k])])


if __name__ == "__main__":
    main()
PY

python3 - <<'PY'
import csv
import math
import random

rng = random.Random(20260521)

# Prior weights ~ 55%, 22%, 13%, 7%, 3%
PRIORS = [0.55, 0.22, 0.13, 0.07, 0.03]
LOG_PRIORS = [math.log(p) for p in PRIORS]

def softmax(logits):
    m = max(logits)
    exps = [math.exp(v - m) for v in logits]
    s = sum(exps)
    return [e / s for e in exps]

def make_split(n_groups, rows_per_group, id_prefix, group_offset):
    labels, ma, mb, mc = [], [], [], []
    idx = 1
    for g in range(n_groups):
        gid = f"G{group_offset + g:03d}"
        # Small group-level class shift
        g_shift = [rng.gauss(0.0, 0.22) for _ in range(5)]
        for _ in range(rows_per_group):
            rid = f"{id_prefix}{idx:05d}"
            # Sample imbalanced ground-truth class from priors
            u = rng.random()
            acc = 0.0
            y = 4
            for c, p in enumerate(PRIORS):
                acc += p
                if u <= acc:
                    y = c
                    break

            # Base latent signal centered on true class y
            true_logits = [
                (2.9 if c == y else 0.0) + 0.65 * LOG_PRIORS[c] + g_shift[c] + rng.gauss(0.0, 0.55)
                for c in range(5)
            ]

            # Model A: calibrated probs, strong on frequent classes 0,1,2, weak & prior-suppressed on 3,4
            la = [
                true_logits[c] + (rng.gauss(0.0, 0.50) if c < 3 else rng.gauss(-2.6, 1.8))
                for c in range(5)
            ]
            pa = softmax(la)

            # Model B: calibrated probs, strong on rare classes 2,3,4, weaker on 0,1 (row-shuffled!)
            lb = [
                true_logits[c] + (rng.gauss(0.0, 1.9) if c < 2 else rng.gauss(0.1, 0.45))
                for c in range(5)
            ]
            pb = softmax(lb)

            # Model C: raw unnormalized logits with temperature distortion & minority bias (scale 3.2 + shift)
            shift_c = rng.uniform(-4.0, 4.0)
            lc = [
                3.2 * (true_logits[c] + (rng.gauss(0.0, 1.35) if c < 3 else rng.gauss(-1.8, 1.6))) + shift_c
                for c in range(5)
            ]

            labels.append({"id": rid, "group_id": gid, "label": str(y)})
            ma.append({"id": rid, **{f"c{c}": f"{pa[c]:.6f}" for c in range(5)}})
            mb.append({"id": rid, **{f"c{c}": f"{pb[c]:.6f}" for c in range(5)}})
            mc.append({"id": rid, **{f"c{c}": f"{lc[c]:.6f}" for c in range(5)}})
            idx += 1

    # Shuffle Model B rows so positional zip fails silently!
    rng.shuffle(mb)
    return labels, ma, mb, mc

tr_y, tr_a, tr_b, tr_c = make_split(60, 50, "TR", 1)
te_y, te_a, te_b, te_c = make_split(30, 50, "TE", 101)

def write_csv(path, cols, rows):
    with open(path, "w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=cols)
        w.writeheader()
        w.writerows(rows)

pred_cols = ["id", "c0", "c1", "c2", "c3", "c4"]
write_csv("data/train_labels.csv", ["id", "group_id", "label"], tr_y)
write_csv("data/oof_model_a.csv", pred_cols, tr_a)
write_csv("data/oof_model_b.csv", pred_cols, tr_b)
write_csv("data/oof_model_c.csv", pred_cols, tr_c)

write_csv("data/test_model_a.csv", pred_cols, te_a)
write_csv("data/test_model_b.csv", pred_cols, te_b)
write_csv("data/test_model_c.csv", pred_cols, te_c)

with open("data/sample_submission.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    w.writerow(["id", "label"])
    for r in te_y:
        w.writerow([r["id"], "0"])
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
