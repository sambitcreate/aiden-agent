import math
import random
import sys
import time
from simkit import forward_backward, viterbi, pagerank


def ref_hmm(obs, pi, A, B):
    T = len(obs)
    K = len(pi)
    alpha = [[0.0] * K for _ in range(T)]
    scale = [0.0] * T
    o0 = obs[0]
    s0 = 0.0
    for k in range(K):
        v = pi[k] * B[k][o0]
        alpha[0][k] = v
        s0 += v
    scale[0] = s0
    inv0 = 1.0 / s0
    for k in range(K):
        alpha[0][k] *= inv0

    for t in range(1, T):
        ot = obs[t]
        prev = alpha[t - 1]
        cur = alpha[t]
        st = 0.0
        for j in range(K):
            bj = B[j][ot]
            if bj == 0.0:
                continue
            acc = 0.0
            for i in range(K):
                acc += prev[i] * A[i][j]
            v = acc * bj
            cur[j] = v
            st += v
        scale[t] = st
        inv = 1.0 / st
        for j in range(K):
            cur[j] *= inv

    ref_ll = sum(math.log(c) for c in scale)

    beta = [[0.0] * K for _ in range(T)]
    for k in range(K):
        beta[T - 1][k] = 1.0
    for t in range(T - 2, -1, -1):
        ot1 = obs[t + 1]
        nxt = beta[t + 1]
        inv = 1.0 / scale[t + 1]
        b_nxt = [B[j][ot1] * nxt[j] * inv for j in range(K)]
        cur = beta[t]
        for i in range(K):
            Ai = A[i]
            acc = 0.0
            for j in range(K):
                acc += Ai[j] * b_nxt[j]
            cur[i] = acc

    ref_gamma = [[0.0] * K for _ in range(T)]
    for t in range(T):
        at = alpha[t]
        bt = beta[t]
        prods = [at[k] * bt[k] for k in range(K)]
        denom = sum(prods)
        ref_gamma[t] = [p / denom for p in prods]
    return ref_ll, ref_gamma


def ref_viterbi_opt(obs, pi, A, B):
    T = len(obs)
    K = len(pi)
    NEG_INF = float("-inf")
    lpi = [math.log(x) if x > 0 else NEG_INF for x in pi]
    lA = [[math.log(x) if x > 0 else NEG_INF for x in row] for row in A]
    lB = [[math.log(x) if x > 0 else NEG_INF for x in row] for row in B]
    dp = [lpi[k] + lB[k][obs[0]] for k in range(K)]
    for t in range(1, T):
        ot = obs[t]
        nxt = [NEG_INF] * K
        for j in range(K):
            lb = lB[j][ot]
            if lb == NEG_INF:
                continue
            best = NEG_INF
            for i in range(K):
                cand = dp[i] + lA[i][j]
                if cand > best:
                    best = cand
            nxt[j] = best + lb
        dp = nxt
    return max(dp)


def path_log_prob(obs, path, pi, A, B):
    lp = math.log(pi[path[0]]) + math.log(B[path[0]][obs[0]])
    for t in range(1, len(obs)):
        lp += math.log(A[path[t - 1]][path[t]]) + math.log(B[path[t]][obs[t]])
    return lp


def main():
    passed = 0
    total = 0

    def check(name, cond, detail=""):
        nonlocal passed, total
        total += 1
        if cond:
            passed += 1
            print(f"OK   {name} {detail}")
        else:
            print(f"FAIL {name} {detail}", file=sys.stderr)

    # 1. HMM T=2000, K=20, V=50 (includes zero entries in A and B!)
    rng = random.Random(20260901)
    K, V, T = 20, 50, 2000
    raw_pi = [rng.random() + 0.05 for _ in range(K)]
    s_pi = sum(raw_pi)
    pi = [x / s_pi for x in raw_pi]
    A = []
    for i in range(K):
        row = [0.0 if (j != i and rng.random() < 0.25) else (rng.random() + 0.1) for j in range(K)]
        s = sum(row)
        A.append([x / s for x in row])
    B = []
    for i in range(K):
        row = [0.0 if rng.random() < 0.15 else (rng.random() + 0.05) for _ in range(V)]
        if sum(row) == 0:
            row[0] = 1.0
        s = sum(row)
        B.append([x / s for x in row])

    # Sample valid observation sequence from the HMM
    obs = []
    st = 0
    for t in range(T):
        u = rng.random()
        acc = 0.0
        sym = V - 1
        for v, p in enumerate(B[st]):
            acc += p
            if u <= acc:
                sym = v
                break
        obs.append(sym)
        u = rng.random()
        acc = 0.0
        nxt = K - 1
        for j, p in enumerate(A[st]):
            acc += p
            if u <= acc:
                nxt = j
                break
        st = nxt

    t0 = time.perf_counter()
    ll, gamma = forward_backward(obs, pi, A, B)
    path, vll = viterbi(obs, pi, A, B)
    hmm_sec = time.perf_counter() - t0

    ref_ll, ref_gamma = ref_hmm(obs, pi, A, B)
    ref_vll = ref_viterbi_opt(obs, pi, A, B)
    rel_err = abs(ll - ref_ll) / max(1.0, abs(ref_ll)) if math.isfinite(ll) else 1e9
    valid_gamma_shape = (
        isinstance(gamma, list)
        and len(gamma) == T
        and all(isinstance(row, list) and len(row) == K for row in gamma)
    )
    max_norm_err = (
        max(abs(sum(row) - 1.0) for row in gamma)
        if valid_gamma_shape and all(math.isfinite(x) for row in gamma for x in row)
        else 1e9
    )
    all_nonneg = (
        all(math.isfinite(x) and -1e-12 <= x <= 1.0 + 1e-12 for row in gamma for x in row)
        if valid_gamma_shape
        else False
    )
    max_gamma_err = (
        max(abs(gamma[t][k] - ref_gamma[t][k]) for t in range(T) for k in range(K))
        if all_nonneg
        else 1e9
    )

    check("hmm_ll_exact", math.isfinite(ll) and rel_err < 1e-9, f"(ll={ll:.4f}, rel_err={rel_err:.2e})")
    check("hmm_gamma_norm", all_nonneg and max_norm_err < 1e-11, f"(max_norm_err={max_norm_err:.2e})")
    check("hmm_gamma_exact", all_nonneg and max_gamma_err < 1e-7, f"(max_gamma_err={max_gamma_err:.2e})")
    true_path_lp = path_log_prob(obs, path, pi, A, B) if len(path) == T else float("-inf")
    check(
        "hmm_viterbi_optimal",
        math.isfinite(vll)
        and abs(vll - true_path_lp) < 1e-7
        and abs(vll - ref_vll) < 1e-7
        and vll <= ll + 1e-7,
        f"(vll={vll:.4f}, path_lp={true_path_lp:.4f}, ref_vll={ref_vll:.4f})",
    )
    check("hmm_runtime_sla", hmm_sec < 1.5, f"({hmm_sec:.3f}s < 1.5s)")

    # Viterbi deterministic lowest-index tie-breaking check
    tie_path, tie_lp = viterbi([0, 0, 0], [0.5, 0.5], [[0.5, 0.5], [0.5, 0.5]], [[1.0], [1.0]])
    check("hmm_viterbi_tiebreak", tie_path == [0, 0, 0] and abs(tie_lp - math.log(0.125)) < 1e-12, f"(path={tie_path})")

    # 2. PageRank N=5000, E=40000 with ~500 dangling nodes
    N, E = 5000, 40000
    dangling_set = set(range(0, 500))
    edges = []
    for _ in range(E):
        u = rng.randint(500, N - 1)
        v = rng.randint(0, N - 1)
        edges.append((u, v))

    t1 = time.perf_counter()
    ranks = pagerank(N, edges, damping=0.85, tol=1e-9, max_iter=200)
    pr_sec = time.perf_counter() - t1

    mass_err = abs(sum(ranks) - 1.0) if len(ranks) == N and all(math.isfinite(x) for x in ranks) else 1e9
    check("pagerank_mass_conservation", mass_err < 1e-12, f"(sum_err={mass_err:.2e})")

    # Verify exact PageRank fixed-point residual on the sparse graph
    out_deg = [0] * N
    for u, _ in edges:
        out_deg[u] += 1
    dang_mass = sum(ranks[u] for u in range(N) if out_deg[u] == 0)
    expected = [(1.0 - 0.85) / N + 0.85 * dang_mass / N] * N
    for u, v in edges:
        expected[v] += 0.85 * ranks[u] / out_deg[u]
    l1_res = sum(abs(expected[i] - ranks[i]) for i in range(N))
    check("pagerank_fixed_point_l1", l1_res < 1e-8, f"(L1={l1_res:.2e})")
    check("pagerank_runtime_sla", pr_sec < 1.5, f"({pr_sec:.3f}s < 1.5s)")
    check("combined_runtime_sla", (hmm_sec + pr_sec) < 3.0, f"({hmm_sec + pr_sec:.3f}s < 3.0s)")

    score = passed / total
    print(f"BENCH_METRIC=checks_passed:{score:.4f}")
    print(f"BENCH_SCORE={score:.4f}")
    if passed != total:
        sys.exit(1)
    print("PASS")


if __name__ == "__main__":
    main()
