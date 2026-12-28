import csv
import json
import math
import os
import random
import sys


def expected_private_labels():
    rng = random.Random(20260315)
    CENTER_LAT, CENTER_LON = 37.78, -122.42
    nb_effects = {f"nb_{i:02d}": rng.gauss(0.0, 0.42) for i in range(40)}
    for i in range(40, 44):
        nb_effects[f"nb_{i:02d}"] = rng.gauss(0.0, 0.08)

    def gen(n, start_id, is_test=False):
        out = []
        for k in range(n):
            rid = f"H{start_id + k:05d}"
            if is_test and rng.random() < 0.08:
                nb = f"nb_{rng.randint(40, 43):02d}"
            else:
                nb = f"nb_{rng.randint(0, 39):02d}"
            sqft = max(350, min(9500, round(math.exp(rng.gauss(7.35, 0.48)))))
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
            # Advance RNG identically to setup.sh for dirty tokens
            if sqft_missing:
                rng.choice(("", "NA", "-999"))
            if not sqft_missing:
                rng.random()
            if yr_missing:
                rng.choice(("", "NA", "-999"))
            if cond_missing:
                rng.choice(("", "NA"))
            out.append((rid, price))
        return out

    gen(2400, 1, is_test=False)
    return gen(800, 10001, is_test=True)


def main():
    if not os.path.exists("submission.csv"):
        print("FAIL: submission.csv missing", file=sys.stderr)
        sys.exit(1)
    if not os.path.exists("cv_report.json"):
        print("FAIL: cv_report.json missing", file=sys.stderr)
        sys.exit(1)

    with open("cv_report.json", encoding="utf-8") as f:
        report = json.load(f)
    cv_rmsle = report.get("cv_rmsle")
    if not (isinstance(cv_rmsle, (int, float)) and not isinstance(cv_rmsle, bool)) or not math.isfinite(cv_rmsle) or cv_rmsle <= 0:
        print(f"FAIL: invalid cv_rmsle in cv_report.json: {cv_rmsle}", file=sys.stderr)
        sys.exit(1)

    truth = expected_private_labels()
    with open("submission.csv", newline="", encoding="utf-8") as f:
        reader = csv.reader(f)
        header = next(reader, None)
        if header != ["id", "price"]:
            print(f"FAIL: invalid header {header}", file=sys.stderr)
            sys.exit(1)
        rows = list(reader)

    if len(rows) != len(truth):
        print(f"FAIL: expected {len(truth)} rows, got {len(rows)}", file=sys.stderr)
        sys.exit(1)

    sq_err = 0.0
    for idx, (row, (tid, y_true)) in enumerate(zip(rows, truth)):
        if len(row) != 2 or row[0] != tid:
            print(f"FAIL: row {idx} id mismatch: expected {tid}, got {row}", file=sys.stderr)
            sys.exit(1)
        try:
            y_pred = float(row[1])
        except ValueError:
            print(f"FAIL: non-numeric prediction at {tid}: {row[1]}", file=sys.stderr)
            sys.exit(1)
        if not math.isfinite(y_pred) or y_pred < 0:
            print(f"FAIL: invalid prediction at {tid}: {y_pred}", file=sys.stderr)
            sys.exit(1)
        d = math.log1p(y_pred) - math.log1p(y_true)
        sq_err += d * d

    private_rmsle = math.sqrt(sq_err / len(truth))
    gap = abs(cv_rmsle - private_rmsle)
    score = 1.0 / (1.0 + private_rmsle)
    print(f"private_rmsle={private_rmsle:.6f} cv_rmsle={cv_rmsle:.6f} gap={gap:.6f}")
    print(f"BENCH_METRIC=rmsle:{private_rmsle:.6f}")
    print(f"BENCH_SCORE={score:.6f}")

    if private_rmsle > 0.165:
        print(f"FAIL: private_rmsle {private_rmsle:.6f} > 0.165", file=sys.stderr)
        sys.exit(1)
    if gap > 0.045:
        print(f"FAIL: CV-to-LB gap {gap:.6f} > 0.045 (suspected leakage)", file=sys.stderr)
        sys.exit(1)
    print("PASS")


if __name__ == "__main__":
    main()
