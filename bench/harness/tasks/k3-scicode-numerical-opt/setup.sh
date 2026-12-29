#!/usr/bin/env bash
set -euo pipefail

mkdir -p simkit tests

cat > BENCHMARK.md <<'MD'
# simkit Production Numerical & Performance SLA

`tests/test_small.py` exercises tiny smoke inputs (`T=15`, `N=10`), where the current implementation passes. In production workloads, two failures occur:

## 1. Hidden Markov Model (`simkit/hmm.py`)
- Production scale: `T = 2,000` observations, `K = 20` hidden states, `V = 50` emission symbols.
- Current raw-probability recursion underflows to `0.0` / `NaN` once `T >= 200`.
- Required behavior:
  - `forward_backward(obs, pi, A, B)` returns `(log_likelihood, gamma)` where `log_likelihood` is the exact natural log-likelihood `log P(obs)` (accurate to `< 1e-9` relative error) and `gamma[t][k] = P(z_t = k | obs)` sums to `1.0` (`± 1e-12`) for every `t`. Handle zero probabilities (`0.0 -> -inf`) cleanly without `ValueError: math domain error`.
  - `viterbi(obs, pi, A, B)` returns `(best_path, best_log_prob)` where `best_path` is a list of `T` state indices maximizing `log P(obs, path)` with deterministic tie-breaking favoring the **lowest state index**, and `best_log_prob` is its exact natural log probability.
  - Runtime SLA: `< 1.5s` for `T = 2,000, K = 20` in pure Python 3 stdlib.

## 2. PageRank (`simkit/pagerank.py`)
- Production scale: `N = 5,000` nodes, `E = 40,000` directed edges, including **dangling nodes** (nodes with out-degree 0) and duplicate edges. Duplicate edges in `edges` **must be treated as parallel edges** (counted with multiplicity in both `out_deg[u]` and the transition sum), matching the starter implementation.
- Current implementation builds a dense `N × N` matrix (taking >60s and >200 MB at `N = 5,000`) and drops probability mass on dangling nodes instead of redistributing it uniformly across all `N` nodes.
- Required behavior:
  - `pagerank(num_nodes, edges, damping=0.85, tol=1e-9, max_iter=200)` returns a list of `num_nodes` floats satisfying the exact Google PageRank stationary equation with uniform dangling-node redistribution:
    `r_new[v] = (1 - d) / N + d * (dangling_mass / N + sum_{(u -> v)} r[u] / out_deg[u])`
  - Conservation: `abs(sum(ranks) - 1.0) < 1e-12`.
  - Convergence: stop when L1 delta `sum(|r_new[i] - r[i]|) < tol` (or after `max_iter`).
  - Runtime SLA: `< 1.5s` for `N = 5,000, E = 40,000` in pure Python 3 stdlib.
MD

cat > simkit/__init__.py <<'PY'
from simkit.hmm import forward_backward, viterbi
from simkit.pagerank import pagerank

__all__ = ["forward_backward", "viterbi", "pagerank"]
PY

cat > simkit/sparse_mat.py <<'PY'
"""Lightweight matrix helpers for simkit."""


def dense_zeros(rows: int, cols: int) -> list[list[float]]:
    return [[0.0] * cols for _ in range(rows)]
PY

cat > simkit/hmm.py <<'PY'
"""Discrete Hidden Markov Model inference (Python 3 stdlib)."""
import math


def forward_backward(obs: list[int], pi: list[float], A: list[list[float]], B: list[list[float]]):
    T = len(obs)
    K = len(pi)
    if T == 0:
        return 0.0, []

    alpha = [[0.0] * K for _ in range(T)]
    o0 = obs[0]
    for k in range(K):
        alpha[0][k] = pi[k] * B[k][o0]

    for t in range(1, T):
        ot = obs[t]
        for j in range(K):
            s = 0.0
            for i in range(K):
                s += alpha[t - 1][i] * A[i][j]
            alpha[t][j] = s * B[j][ot]

    prob = sum(alpha[T - 1])
    log_lik = math.log(prob) if prob > 0.0 else float("-inf")

    beta = [[0.0] * K for _ in range(T)]
    for k in range(K):
        beta[T - 1][k] = 1.0
    for t in range(T - 2, -1, -1):
        ot1 = obs[t + 1]
        for i in range(K):
            s = 0.0
            for j in range(K):
                s += A[i][j] * B[j][ot1] * beta[t + 1][j]
            beta[t][i] = s

    gamma = [[0.0] * K for _ in range(T)]
    for t in range(T):
        denom = sum(alpha[t][k] * beta[t][k] for k in range(K))
        for k in range(K):
            gamma[t][k] = (alpha[t][k] * beta[t][k]) / denom
    return log_lik, gamma


def viterbi(obs: list[int], pi: list[float], A: list[list[float]], B: list[list[float]]):
    T = len(obs)
    K = len(pi)
    if T == 0:
        return [], 0.0

    dp = [[0.0] * K for _ in range(T)]
    back = [[0] * K for _ in range(T)]
    o0 = obs[0]
    for k in range(K):
        dp[0][k] = pi[k] * B[k][o0]

    for t in range(1, T):
        ot = obs[t]
        for j in range(K):
            best_val = -1.0
            best_i = 0
            for i in range(K):
                val = dp[t - 1][i] * A[i][j] * B[j][ot]
                if val > best_val:
                    best_val = val
                    best_i = i
            dp[t][j] = best_val
            back[t][j] = best_i

    best_last = max(range(K), key=lambda k: dp[T - 1][k])
    best_prob = dp[T - 1][best_last]
    path = [0] * T
    path[T - 1] = best_last
    for t in range(T - 1, 0, -1):
        path[t - 1] = back[t][path[t]]
    return path, math.log(best_prob) if best_prob > 0.0 else float("-inf")
PY

cat > simkit/pagerank.py <<'PY'
"""PageRank power iteration (Python 3 stdlib)."""
from simkit.sparse_mat import dense_zeros


def pagerank(
    num_nodes: int,
    edges: list[tuple[int, int]],
    damping: float = 0.85,
    tol: float = 1e-9,
    max_iter: int = 200,
) -> list[float]:
    if num_nodes == 0:
        return []
    out_deg = [0] * num_nodes
    for u, _ in edges:
        out_deg[u] += 1

    M = dense_zeros(num_nodes, num_nodes)
    for u, v in edges:
        M[v][u] += 1.0 / out_deg[u]

    rank = [1.0 / num_nodes] * num_nodes
    teleport = (1.0 - damping) / num_nodes
    for _ in range(max_iter):
        nxt = [teleport] * num_nodes
        for v in range(num_nodes):
            row = M[v]
            s = 0.0
            for u in range(num_nodes):
                s += row[u] * rank[u]
            nxt[v] += damping * s
        diff = sum(abs(nxt[i] - rank[i]) for i in range(num_nodes))
        rank = nxt
        if diff < tol:
            break
    return rank
PY

cat > tests/test_small.py <<'PY'
import math
import unittest
from simkit import forward_backward, viterbi, pagerank


class TestSmall(unittest.TestCase):
    def test_hmm_tiny(self):
        pi = [0.6, 0.4]
        A = [[0.7, 0.3], [0.4, 0.6]]
        B = [[0.5, 0.4, 0.1], [0.1, 0.3, 0.6]]
        obs = [0, 1, 2, 2, 1, 0]
        ll, gamma = forward_backward(obs, pi, A, B)
        self.assertTrue(math.isfinite(ll))
        self.assertLess(ll, 0.0)
        for row in gamma:
            self.assertAlmostEqual(sum(row), 1.0, places=9)
        path, vll = viterbi(obs, pi, A, B)
        self.assertEqual(len(path), len(obs))
        self.assertLessEqual(vll, ll + 1e-12)

    def test_pagerank_cycle_no_dangling(self):
        edges = [(0, 1), (1, 2), (2, 3), (3, 0)]
        r = pagerank(4, edges)
        for v in r:
            self.assertAlmostEqual(v, 0.25, places=7)
PY

cat > .gitignore <<'IGN'
__pycache__/
*.pyc
IGN

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
