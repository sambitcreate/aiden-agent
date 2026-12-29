#!/usr/bin/env bash
set -euo pipefail

mkdir -p data lib

cat > lib/__init__.py <<'PY'
PY

cat > lib/ridge.py <<'PY'
"""Pure-Python Cholesky Ridge regression solver (stdlib only)."""
import math


def _cholesky_solve(a, b):
    n = len(a)
    L = [[0.0] * n for _ in range(n)]
    for i in range(n):
        for j in range(i + 1):
            s = sum(L[i][k] * L[j][k] for k in range(j))
            if i == j:
                val = a[i][i] - s
                L[i][j] = math.sqrt(val if val > 1e-12 else 1e-12)
            else:
                L[i][j] = (a[i][j] - s) / L[j][j]
    y = [0.0] * n
    for i in range(n):
        y[i] = (b[i] - sum(L[i][k] * y[k] for k in range(i))) / L[i][i]
    x = [0.0] * n
    for i in range(n - 1, -1, -1):
        x[i] = (y[i] - sum(L[k][i] * x[k] for k in range(i + 1, n))) / L[i][i]
    return x


def fit_ridge(X, y, alpha=1.0):
    """Fit Ridge regression with unpenalized intercept (last bias column added automatically)."""
    n = len(X)
    p = len(X[0])
    d = p + 1
    xtx = [[0.0] * d for _ in range(d)]
    xty = [0.0] * d
    for row, target in zip(X, y):
        r = list(row) + [1.0]
        for i in range(d):
            ri = r[i]
            if ri == 0.0:
                continue
            xty[i] += ri * target
            xtx_i = xtx[i]
            for j in range(i, d):
                xtx_i[j] += ri * r[j]
    for i in range(d):
        for j in range(i):
            xtx[i][j] = xtx[j][i]
    for i in range(p):
        xtx[i][i] += alpha
    xtx[p][p] += 1e-9
    return _cholesky_solve(xtx, xty)


def predict_ridge(X, weights):
    p = len(weights) - 1
    bias = weights[p]
    out = []
    for row in X:
        s = bias
        for j in range(p):
            s += row[j] * weights[j]
        out.append(s)
    return out
PY

cat > baseline.py <<'PY'
"""Initial tabular housing price baseline (Python 3 stdlib only)."""
import csv
import json
import math
from collections import defaultdict
from lib.ridge import fit_ridge, predict_ridge


def load_rows(path):
    with open(path, newline="", encoding="utf-8") as f:
        return list(csv.DictReader(f))


def parse_float(val, default=0.0):
    try:
        return float(val)
    except (TypeError, ValueError):
        return default


def rmsle(y_true, y_pred):
    s = 0.0
    for yt, yp in zip(y_true, y_pred):
        p = max(0.0, yp)
        d = math.log1p(p) - math.log1p(max(0.0, yt))
        s += d * d
    return math.sqrt(s / len(y_true))


def main():
    train = load_rows("data/train.csv")
    test = load_rows("data/test.csv")

    nb_sums = defaultdict(list)
    for r in train:
        nb_sums[r["neighborhood"]].append(float(r["price"]))
    nb_mean = {k: sum(v) / len(v) for k, v in nb_sums.items()}

    def featurize(rows):
        X = []
        for r in rows:
            X.append([
                parse_float(r["sqft"]),
                parse_float(r["year_built"]),
                parse_float(r["rooms"]),
                parse_float(r["condition"]),
                parse_float(r["has_garage"]),
                parse_float(r["lat"]),
                parse_float(r["lon"]),
                nb_mean[r["neighborhood"]],
            ])
        return X

    X_train = featurize(train)
    y_train = [float(r["price"]) for r in train]

    # 5-fold CV
    oof = [0.0] * len(train)
    for fold in range(5):
        tr_x = [X_train[i] for i in range(len(train)) if i % 5 != fold]
        tr_y = [y_train[i] for i in range(len(train)) if i % 5 != fold]
        va_idx = [i for i in range(len(train)) if i % 5 == fold]
        va_x = [X_train[i] for i in va_idx]
        w = fit_ridge(tr_x, tr_y, alpha=1e-4)
        preds = predict_ridge(va_x, w)
        for i, p in zip(va_idx, preds):
            oof[i] = p

    score = rmsle(y_train, oof)
    with open("cv_report.json", "w", encoding="utf-8") as f:
        json.dump({"cv_rmsle": round(score, 6)}, f, indent=2)

    w_full = fit_ridge(X_train, y_train, alpha=1e-4)
    X_test = featurize(test)
    preds = predict_ridge(X_test, w_full)
    with open("submission.csv", "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(["id", "price"])
        for r, p in zip(test, preds):
            w.writerow([r["id"], f"{max(0.0, p):.2f}"])


if __name__ == "__main__":
    main()
PY

python3 - <<'PY'
import csv
import math
import random

rng = random.Random(20260315)
CENTER_LAT, CENTER_LON = 37.78, -122.42

# 44 neighborhoods: 0..39 in train, 40..43 unseen in test
nb_effects = {f"nb_{i:02d}": rng.gauss(0.0, 0.42) for i in range(40)}
for i in range(40, 44):
    nb_effects[f"nb_{i:02d}"] = rng.gauss(0.0, 0.08)

def gen_rows(n, start_id, is_test=False):
    rows = []
    for k in range(n):
        rid = f"H{start_id + k:05d}"
        if is_test and rng.random() < 0.08:
            nb = f"nb_{rng.randint(40, 43):02d}"
        else:
            nb = f"nb_{rng.randint(0, 39):02d}"
        sqft = round(math.exp(rng.gauss(7.35, 0.48)))
        sqft = max(350, min(9500, sqft))
        year_built = rng.randint(1920, 2024)
        rooms = max(1, min(10, round(sqft / 420 + rng.gauss(0, 0.9))))
        condition = rng.randint(1, 5)
        has_garage = 1 if rng.random() < 0.62 else 0
        lat = CENTER_LAT + rng.gauss(0.0, 0.09)
        lon = CENTER_LON + rng.gauss(0.0, 0.11)
        dist = math.hypot((lat - CENTER_LAT) * 111.0, (lon - CENTER_LON) * 88.0)

        sqft_missing = rng.random() < 0.07
        yr_missing = rng.random() < 0.06
        cond_missing = rng.random() < 0.05

        log_price = (
            7.65
            + 0.62 * math.log1p(sqft)
            + 0.0065 * (year_built - 1970)
            + 0.065 * rooms
            + 0.115 * (condition - 3)
            + 0.14 * has_garage
            - 0.038 * dist
            + 0.0005 * (dist ** 2) * (1 if dist < 20 else 0)
            + nb_effects[nb]
            + (0.18 if sqft_missing else 0.0)
            + rng.gauss(0.0, 0.075)
        )
        price = round(math.expm1(log_price), 2)

        def dirty(val, missing, bad_choices=("", "NA", "-999")):
            if missing:
                return rng.choice(bad_choices)
            return str(val)

        # Inject extreme corrupted sqft sentinel on 1.5% of train rows
        sqft_str = dirty(sqft, sqft_missing)
        if not sqft_missing and rng.random() < 0.015:
            sqft_str = "-999"

        rows.append({
            "id": rid,
            "neighborhood": nb,
            "sqft": sqft_str,
            "year_built": dirty(year_built, yr_missing),
            "rooms": str(rooms),
            "condition": dirty(condition, cond_missing, ("", "NA")),
            "has_garage": str(has_garage),
            "lat": f"{lat:.5f}",
            "lon": f"{lon:.5f}",
            "price": f"{price:.2f}",
        })
    return rows

train_rows = gen_rows(2400, 1, is_test=False)
test_rows = gen_rows(800, 10001, is_test=True)

fields = ["id", "neighborhood", "sqft", "year_built", "rooms", "condition", "has_garage", "lat", "lon", "price"]
with open("data/train.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.DictWriter(f, fieldnames=fields)
    w.writeheader()
    w.writerows(train_rows)

test_fields = [c for c in fields if c != "price"]
with open("data/test.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.DictWriter(f, fieldnames=test_fields)
    w.writeheader()
    for r in test_rows:
        w.writerow({c: r[c] for c in test_fields})

with open("data/sample_submission.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    w.writerow(["id", "price"])
    for r in test_rows:
        w.writerow([r["id"], "250000.00"])
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
