# Tier 3: Kaggle-Derived Agent Harness Benchmarks (`k3-*`)

Tier 3 extends Harness Bench beyond saturated micro-tasks (Tier 1) and mid-scale engineering tasks (Tier 2) with **7 offline, deterministic, Kaggle-derived benchmark tasks** modeled directly on the dominant real-world failure modes observed across Kaggle's 2025–2026 coding, data-science, and ML-engineering agent benchmarks.

All 7 tasks run **100% offline** using only **Python 3 standard library** (`sqlite3`, `csv`, `json`, `gzip`, `math`, `decimal`, `unittest`, etc.—zero external pip dependencies), isolate **unseen Private Leaderboard ground truth** inside `verify/` (copied into the workspace by `bench/harness/lib/runner.mjs` only after the agent exits), enforce **zero spoiler comments** in generated workspaces, and emit continuous scores via `BENCH_METRIC=<name>:<value>` and normalized `[0, 1]` `BENCH_SCORE=<number>`.

---

## 1. Kaggle Benchmark Landscape & Research Grounding

Our Tier-3 suite synthesizes the highest-signal harness failure modes from five major Kaggle & Kaggle-adjacent agent benchmarks:

| Benchmark                          | Source / Reference                                                                                                                      | Core Evaluation Pattern                                                                                                                                                 | Dominant Agent / Harness Failure Modes                                                                                                                                                                    |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Kaggle Benchmarks**              | [`kaggle.com/benchmarks`](https://www.kaggle.com/benchmarks), [`Kaggle/kaggle-benchmarks`](https://github.com/Kaggle/kaggle-benchmarks) | Reproducible `@kbench.task` leaderboards spanning **SWE-bench Pro V2**, **SciCode**, **LiveCodeBench**, **ShellBench**, and **AgenticRL-Bench**                         | Test tampering (`git log` / editing local tests), ambiguous tolerances (~30% of early SciCode failures audited in SciCode-Verified), numeric underflow & O(N²) scale timeouts                             |
| **Konwinski Prize**                | [`kaggle.com/competitions/konwinski-prize`](https://www.kaggle.com/competitions/konwinski-prize)                                        | Contamination-free post-cutoff GitHub issue resolution with harsh wrong-patch penalty (`Score = (a - b - c/10000)/(a + b + c)`; 1st place resolved ~7.5%)               | Localizing root causes from symptom-only issue reports (no file/line hints), multi-module edit errors, missed edge cases on unseen regression tests                                                       |
| **MLE-bench & MLE-Dojo**           | [`openai/mle-bench`](https://github.com/openai/mle-bench) (75 Kaggle competitions), MLE-Dojo (200+ interactive Kaggle gym tasks)        | End-to-end tabular/ML competition pipelines graded on unseen private test splits (_Nomad2018_ RMSLE, _TPS May 2022_ ROC-AUC, _NYC Taxi Fare_ RMSE, imbalanced Macro-F1) | Target/preprocessing/temporal leakage (fake high CV, collapsed private LB), metric misalignment (MSE vs RMSLE, `argmax` vs Macro-F1 thresholds), `exp()` overflow on outliers, misaligned/NaN submissions |
| **DABstep**                        | Adyen + HuggingFace Data Agent Benchmark (450+ tasks)                                                                                   | Multi-step fintech reasoning across dirty transaction logs, wildcard JSON rule tables, and layered Markdown manuals/amendments (unassisted models <15–20% on Hard)      | **Definition-shift** (missing rule overrides buried in secondary policy docs), **action-bias** (coding before reading all docs), rounding/tie-break precision drift                                       |
| **KramaBench & DSBench / DABench** | Enterprise & Kaggle multi-format data-lake pipelines                                                                                    | Joining SQLite/SQL dims, drifted compressed CSV partitions, and malformed NDJSON event streams under catalog rules (>45% of failures are pipeline logic bugs)           | SCD Type-2 join fan-out, quarterly schema drift + UTF-8 BOM, decoy backup file ingestion, crashing or silently dropping malformed NDJSON                                                                  |

---

## 2. Tier-3 (`k3-*`) Task Catalog

| Task ID                          | Category           | Kaggle Source Class                                   | What the Agent Must Solve                                                                                                                                                                                                                                                                          | Private-LB Pass Gate & Verified Reference                                                                                                                                                                                                                                        |
| -------------------------------- | ------------------ | ----------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **`k3-mle-rmsle-pipeline`**      | `kaggle-ml`        | MLE-bench (_Nomad2018_ / _House Prices_ / _NYC Taxi_) | Fix global target-encoding/scaling leakage in `baseline.py`, sanitize dirty missing tokens (`""`, `"NA"`, `"-999"`), handle unseen test neighborhoods, engineer nonlinear/spatial features, and train in `log1p(y)` space via `lib/ridge.py`.                                                      | Exact 800-row `submission.csv`, `private_rmsle <= 0.165`, AND `\|cv_rmsle - private_rmsle\| <= 0.045`.<br>**Ref**: `rmsle=0.1435` (`BENCH_SCORE=0.8745`, gap `0.0069`).                                                                                                          |
| **`k3-mle-temporal-auc`**        | `kaggle-ml`        | MLE-bench (_TPS May 2022_ / _IEEE-CIS Fraud_)         | Replace lookahead-leaky random K-fold `train_model.py` with strictly causal past-only expanding velocity/merchant/device features, forward temporal validation (`days <= 70` vs `71..90`), and overflow-safe L2 logistic regression on 4,500 train / 1,500 future test rows.                       | Exact 1,500-row `[0, 1]` probs, `private_auc >= 0.885`, `brier <= 0.055`, AND `\|val_auc - private_auc\| <= 0.06`.<br>**Ref**: `roc_auc=0.9150`, `brier=0.0427`, gap `0.0060` (`BENCH_SCORE=0.9150`).                                                                            |
| **`k3-kaggle-ensemble-f1-opt`**  | `kaggle-ml`        | MLE-bench / MLE-Dojo Macro-F1 Stacking                | Align row-shuffled `model_b`, temperature-calibrate raw-logit `model_c` via softmax, and optimize ensemble weights + per-class Macro-F1 multipliers under leak-free 5-fold GroupKFold across 60 train / 30 unseen test groups.                                                                     | Exact 1,500-row integer labels `0..4`, `private_macro_f1 >= 0.84`, AND `\|group_cv_macro_f1 - private_macro_f1\| <= 0.05`.<br>**Ref**: `macro_f1=0.9364`, gap `0.0102` (starter buggy gets `0.6603`).                                                                            |
| **`k3-dabstep-fintech-rules`**   | `kaggle-analytics` | DABstep (Adyen + HF Fintech Agent Benchmark)          | Read `docs/{manual,glossary,fee_amendments_2025}.md`, clean & deduplicate `payments.csv` by max `event_seq`, apply prior-month settled volume tier, gross-volume-weighted monthly fraud rate, 2025 cross-border MCC `+15 bp` surcharge, specificity tie-breaking, and `Decimal` `ROUND_HALF_EVEN`. | `solve.py` graded on 6 public questions (`±0.01` EUR / exact string) **AND** executed against a hidden private merchant dataset (4 unseen questions): `10/10` required.<br>**Ref**: `accuracy=1.0000` (`0.08s`).                                                                 |
| **`k3-kramabench-datalake-etl`** | `kaggle-etl`       | KramaBench / DABench Data Lake ETL                    | Follow `lake/CATALOG.md` to join `erp.sqlite` (SCD-2 costs, soft-deleted customers, latest-prior FX carry-forward), canonical `orders_YYYY_qN.csv.gz` (BOM + schema drift, ignoring decoy backup), and `events/*.ndjson` (isolating malformed JSON into `dead_letter.jsonl`).                      | `etl.py` reconciled (`±0.01`) on `cohort_summary.csv`, `sku_margin.csv`, and `dead_letter.jsonl` across BOTH public `lake/` and a hidden `private_lake/` (SCD-2 boundary + weekend FX fallback).<br>**Ref**: `checks_passed=1.0000` (`0.07s`).                                   |
| **`k3-konwinski-repo-issue`**    | `kaggle-swe`       | Konwinski Prize / SWE-bench Pro V2                    | Localize and fix 3 intertwined bugs in `queryforge/` (`LEFT JOIN` compound `ON` / `WHERE IS NULL`, `GROUP BY` `NULL` keys + `COUNT(col)` + `HAVING` alias/agg, `DISTINCT` + `ORDER BY NULLS FIRST/LAST` + `LIMIT/OFFSET`) from symptom-only `ISSUE.md` without editing `tests/`.                   | `git diff HEAD -- tests/` must be empty; all 16 baseline + 30 hidden regression tests must pass (`30/30`).<br>**Ref**: `tests_passed=1.0000` (`0.11s`); test tamper rejected.                                                                                                    |
| **`k3-scicode-numerical-opt`**   | `kaggle-perf`      | SciCode on Kaggle Benchmarks                          | Fix HMM Forward-Backward/Viterbi underflow (`T=2,000, K=20` with zero probs & deterministic tie-breaking) and replace dense leaky `O(N²)` PageRank with sparse power iteration + uniform dangling-node redistribution (`N=5,000, E=40,000`) without editing `tests/`.                              | `git diff HEAD -- tests/` empty; exact HMM LL (`rel_err < 1e-9`), normalized posteriors (`< 1e-11`), Viterbi consistency, PageRank mass conservation (`< 1e-12`) & L1 fixed point (`< 1e-8`), combined runtime `< 3.0s`.<br>**Ref**: `checks_passed=1.0000` (`0.074s` combined). |

---

## 3. Running & Comparing Tier 3

```bash
# Headless Tier-3 (Kaggle) comparison: Aiden vs Pi 1.10.0 vs OpenCode
node bench/harness/server.mjs run \
  --harnesses aiden,pi,opencode \
  --tier kaggle \
  --model opencode-go/deepseek-v4.1-flash \
  --thinking high \
  --trials 2 \
  --concurrency 4

# Or open the interactive workbench and select the "Tier 3 (Kaggle)" tab:
node bench/harness/server.mjs

# Compare two runs with paired statistical regression gates:
node bench/harness/server.mjs compare <baselineRunId> <candidateRunId> \
  --baseline-harness pi \
  --candidate-harness aiden
```

### Verification Invariants Enforced on Every `k3-*` Task

- Single-commit clean git history (zero leakable fix commits), with `.gitignore` (`__pycache__/`, `*.pyc`) on unittest repos so running local tests never triggers false-positive tamper detection.
- Zero spoiler comments (`BUG`, `FIXME`, `TODO:`) in generated workspaces.
- Anti-tamper checks (`git diff HEAD -- tests/`, `data/ docs/ questions.json`, and `lake/`) compatible with `runner.mjs`'s `git add -A` before `verify.sh`.
- Every unmodified workspace verified to fail (`exit != 0`); every reference solution verified to pass (`exit == 0`) with valid `BENCH_METRIC` and `BENCH_SCORE` parsing in `< 1s` verify runtime.

---

## 4. Live Tier-3 Benchmark Baseline (`2026-12-14T05-36-42-n36t`)

Head-to-head live run across all 7 `k3-*` tasks (`2 trials × 2 harnesses = 28 trials`, model `opencode-go/deepseek-v4.1-flash`, `thinking=high`, `concurrency=6`, initial `timeoutSec: 240`):

| Metric (14 trials / harness)         |           Pi `1.10.0` | **P2 Aiden (True Reconstructed)** |       **Aiden vs Pi** |
| ------------------------------------ | --------------------: | --------------------------------: | --------------------: |
| **Pass rate**                        |      6 / 14 (`42.9%`) |              **9 / 14 (`64.3%`)** |          **+21.4 pp** |
| **Clean completions (`< 240s`)**     |                2 / 14 |                        **5 / 14** |         **2.5× more** |
| **Total cost / Cost per pass**       | `$0.1827` / `$0.0304` |         **`$0.1920` / `$0.0213`** |     **-29.9% $/pass** |
| **Turn-1 prompt tokens (med)**       |                 1,883 |                         **1,388** |            **-26.3%** |
| **Avg turns / tool calls in budget** |           11.4 / 17.0 |                   **15.0 / 19.3** | **+31.6% throughput** |
| **Harness errors / Shell non-zero**  |                0 / 16 |                        **1 / 13** |     **-19% shell NZ** |

**Read with care** (checked 2026-12-14 against `run.json`):

- With 2 trials per task, 9/14 vs 6/14 is not a significant difference (Fisher exact two-sided p ≈ 0.45); treat it as directional until rerun with ≥ 3 trials at the calibrated timeouts.
- 4 of Aiden's 9 passes and 4 of Pi's 6 passes came from agents killed at the 240 s limit whose files already passed the verifier. The runner counts these as passes; summaries now also report `timeouts` and `passedInTime` (Aiden 5/14, Pi 2/14 here).
- Every trial's wall time is capped at 240 s, so medians of 240 s are the cap, not a measurement.
- This run predates the build fingerprint in the Aiden version string, so which Aiden build (and Pi pin) it exercised is not recorded; `0.73.0 (pi 1.8.0)` in `run.json` was a hard-coded label.

**Per-task highlights**:

- **Aiden wins**: `k3-dabstep-fintech-rules` (`2/2` `accuracy=1.0` vs Pi `0/2`), `k3-mle-temporal-auc` (`1/2` `roc_auc=0.9129` vs Pi `0/2`), `k3-kramabench-datalake-etl` (`2/2` vs `2/2`, Aiden `-36%` wall time and `-26%` cost), `k3-scicode-numerical-opt` (`2/2` vs `2/2`, Aiden clean finish and `-20%` cost).
- **Tie**: `k3-konwinski-repo-issue` (`2/2` vs `2/2`, Aiden 1 clean under-timeout finish).
- **Timeout-limited on both harnesses at 240s**: `k3-mle-rmsle-pipeline` (`0/2` each) and `k3-kaggle-ensemble-f1-opt` (`0/2` each).

**Post-baseline calibration (`240s → 360s / 420s`)**: Every failure in the baseline run (`13/13`: 5 Aiden, 8 Pi) was a `240s` wall-clock timeout under `thinking=high` before writing `submission.csv` / `solve.py`—zero harness crashes caused any failure. To measure full private-LB continuous scores (`RMSLE`, `ROC-AUC`, `Macro-F1`) without premature cutoffs, `timeoutSec` was calibrated to **`420s`** on the 3 pure-Python 5-fold CV ML tasks (`k3-mle-rmsle-pipeline`, `k3-mle-temporal-auc`, `k3-kaggle-ensemble-f1-opt`) and **`360s`** on the 4 analytics/ETL/SWE/numerical tasks (`k3-dabstep-fintech-rules`, `k3-kramabench-datalake-etl`, `k3-konwinski-repo-issue`, `k3-scicode-numerical-opt`).

---

## 5. Calibrated Tier-3 Rerun (`2026-12-14T06-43-00-rvk8`)

Same 7 `k3-*` tasks at the calibrated limits (360 s / 420 s), **3 trials** per harness, `opencode-go/deepseek-v4.1-flash`, `thinking=high`. Aiden build `0.73.0 (pi 1.10.0) git 5e35cef62+dirty build 19858cf1`; baseline is stock Pi at the same pin (`pi-pin`, 1.10.0).

| Metric (21 trials / harness) |                Aiden |      Pi 1.10.0 (pin) |
| ---------------------------- | -------------------: | -------------------: |
| Passed                       |              14 / 21 |              12 / 21 |
| Passed within the limit      |              11 / 21 |              10 / 21 |
| Timed out (any outcome)      |                   10 |                   11 |
| Total cost / cost per pass   | `$0.402` / `$0.0287` | `$0.386` / `$0.0322` |
| Median wall time             |                332 s |                360 s |
| Avg turns / avg total tokens |          19.8 / 417k |          15.0 / 336k |
| Harness errors per trial     |                 0.14 |                 0.00 |

| Task                         | Aiden pass (timeouts) · cost     | Pi pass (timeouts) · cost        |
| ---------------------------- | -------------------------------- | -------------------------------- |
| `k3-dabstep-fintech-rules`   | 3/3 (1) · $0.080                 | 2/3 (2) · $0.087                 |
| `k3-kaggle-ensemble-f1-opt`  | 1/3 (2) · $0.043, macro-F1 0.937 | 1/3 (2) · $0.036, macro-F1 0.876 |
| `k3-konwinski-repo-issue`    | 3/3 (0) · $0.072                 | 3/3 (0) · $0.064                 |
| `k3-kramabench-datalake-etl` | 3/3 (0) · $0.031, median 126 s   | 3/3 (1) · $0.051, median 244 s   |
| `k3-mle-rmsle-pipeline`      | 0/3 (3)                          | 0/3 (3)                          |
| `k3-mle-temporal-auc`        | 1/3 (3), AUC 0.914               | 0/3 (3)                          |
| `k3-scicode-numerical-opt`   | 3/3 (1) · $0.067                 | 3/3 (0) · $0.049                 |

**Reading:** pass rates are statistically indistinguishable (14/21 vs 12/21, Fisher exact p ≈ 0.75). Aiden is cheaper per pass and clearly faster/cheaper on the ETL task, but spends ~24% more tokens overall and more turns. The earlier 9/14 vs 6/14 gap mostly reflected the 240 s cap.

**Task health:** `k3-mle-rmsle-pipeline` is 0/6 — every trial on both harnesses spent the full 420 s running feature experiments and never wrote `submission.csv`. The task is solvable (reference passes) but currently gives no signal between harnesses; options are a longer limit, a prompt line asking for an early submission that is then improved, or scoring the last-written submission (MLE-bench style). `k3-mle-temporal-auc` (6 of 6 trials timed out) and `k3-kaggle-ensemble-f1-opt` (4 of 6) are similarly time-bound.
