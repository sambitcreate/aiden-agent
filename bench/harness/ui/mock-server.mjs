// Throwaway mock of the Harness Bench API for developing the UI.
// Usage: node bench/harness/ui/mock-server.mjs [port]
//   MOCK_EMPTY=1  start with no runs (empty state)
//   MOCK_LIVE=1   start a live run at boot
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { join, normalize, extname, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const UI_DIR = dirname(fileURLToPath(import.meta.url));
const PORT = Number(process.argv[2] || process.env.PORT || 4399);

const harnesses = [
  {
    id: "aiden",
    label: "Aiden",
    description:
      "Aiden CLI daemon turn engine (Pi 1.10.0 core + Aiden tools, prompt and extensions)",
    version: "0.73.0 (pi 1.10.0)",
    available: true,
  },
  {
    id: "pi",
    label: "Pi (latest main)",
    description: "Stock pi built from earendil-works/pi main",
    version: "1.10.0",
    available: true,
  },
  {
    id: "opencode",
    label: "OpenCode (latest dev)",
    description: "Stock OpenCode run from anomalyco/opencode dev via bun",
    version: "2.5.1 @ f3c7736940",
    available: true,
  },
  {
    id: "claude-code",
    label: "Claude Code",
    description: "Anthropic CLI",
    version: "",
    available: false,
    unavailableReason: "`claude` not found on PATH",
  },
];

const tasks = [
  // Tier 1
  ["data-log-summary", "Summarize an access log into JSON", "data", 1],
  ["explore-config-answer", "Answer a question by exploring code", "exploration", 1],
  ["git-find-regression", "Find and revert a regression via git history", "git", 1],
  ["js-async-race", "Fix an async ordering bug", "bugfix", 1],
  ["js-multi-file-bug", "Fix a cart total bug across modules", "bugfix", 1],
  ["js-rename-api", "Rename an API across a codebase", "refactor", 1],
  ["py-duration-parser", "Implement a duration parser", "feature", 1],
  ["py-lru-ttl-cache", "Implement an LRU cache with TTL", "feature", 1],
  ["py-off-by-one", "Fix a pagination off-by-one", "bugfix", 1],
  ["py-perf-dedupe", "Make a slow function fast", "performance", 1],
  ["py-todo-cli", "Build a small todo CLI with persistence", "feature", 1],
  ["sh-batch-rename", "Write a batch-rename script", "scripting", 1],
  // Tier 2
  ["t2-repo-large-search-fix", "Fix cross-module bugs in 245-file repo", "search", 2],
  ["t2-long-file-surgical-edit", "Surgical CRLF edits in 1k-line module", "edit", 2],
  ["t2-multi-file-refactor", "Refactor 10 ESM modules with budget guard", "refactor", 2],
  ["t2-large-output-triage", "Triage 150 KB log burst and fix parser", "debugging", 2],
  // Tier 3 (Kaggle)
  [
    "k3-mle-rmsle-pipeline",
    "Leak-free RMSLE tabular pipeline",
    "kaggle-ml",
    3,
    "kaggle",
    420,
    "rmsle",
  ],
  ["k3-mle-temporal-auc", "Temporal ROC-AUC fraud model", "kaggle-ml", 3, "kaggle", 420, "roc_auc"],
  [
    "k3-dabstep-fintech-rules",
    "DABstep multi-doc fintech fee rules",
    "kaggle-analytics",
    3,
    "kaggle",
    360,
    "accuracy",
  ],
  [
    "k3-kramabench-datalake-etl",
    "KramaBench SCD-2 multi-format ETL",
    "kaggle-etl",
    3,
    "kaggle",
    360,
    "checks_passed",
  ],
  [
    "k3-konwinski-repo-issue",
    "Konwinski Prize multi-module SQL issue",
    "kaggle-swe",
    3,
    "kaggle",
    360,
    "tests_passed",
  ],
  [
    "k3-scicode-numerical-opt",
    "SciCode log-space HMM & sparse PageRank",
    "kaggle-perf",
    3,
    "kaggle",
    360,
    "checks_passed",
  ],
].map(([id, title, category, tier, source, timeoutSec, metricName]) => ({
  id,
  title,
  category,
  tier,
  ...(source ? { source } : {}),
  ...(timeoutSec ? { timeoutSec, verifyTimeoutSec: 60 } : {}),
  ...(metricName ? { _metricName: metricName } : {}),
  prompt: `${title}.\nRunning the project's tests should pass. <b>HTML must be escaped</b> & so must "quotes".`,
}));

const taskById = new Map(tasks.map((t) => [t.id, t]));

const config = {
  harnesses,
  tasks: tasks.map(({ _metricName, ...rest }) => rest),
  defaults: {
    harnesses: ["aiden", "pi", "opencode"],
    tier: "1",
    model: "opencode-go/deepseek-v4.1-flash",
    thinking: "high",
    trials: 1,
    concurrency: 4,
  },
  models: [
    "opencode-go/deepseek-v4.1-flash",
    "opencode-go/deepseek-v4-pro",
    "opencode-go/glm-5.4",
    "opencode-go/kimi-k3",
    "opencode-go/qwen3.8-max",
    "opencode-go/minimax-m4",
  ],
};

const TOOLS = {
  aiden: [
    ["read_file", "src/cart.js"],
    ["edit_file", "pager.py (2 edits)"],
    ["write_file", "summary.json"],
    ["run_command", "python3 -m unittest"],
  ],
  pi: [
    ["read", "pager.py"],
    ["bash", "node --test 2>&1 | tail -20"],
    ["edit", "src/fetchAll.js"],
    ["write", "rename.sh"],
  ],
  opencode: [
    [
      "execute",
      "const r = await tools.read({ path: 'durations.py' }); await tools.shell({ command: 'pytest' });",
      ["read", "shell"],
    ],
    ["execute", "await tools.edit({ path: 'cache.py', old: 'a', new: 'b' });", ["edit"]],
    ["execute", "await tools.shell({ command: 'git log --oneline -n 20' });", ["shell"]],
  ],
};

const SHELL_TOOLS = new Set(["bash", "shell", "run_command"]);
const PASS_P = { aiden: 0.9, pi: 0.78, opencode: 0.72 };
const T1_PROMPT = { aiden: 1170, pi: 1695, opencode: 6320 };
const PRICE = { input: 0.15e-6, output: 0.6e-6, cacheRead: 0.003e-6 };

const runs = new Map(); // id -> run (with trials)
const events = new Map(); // trialId -> Event[]
const clients = new Set();
let runSeq = 1;

const isNum = (v) => typeof v === "number" && Number.isFinite(v);
const rand = (a, b) => a + Math.random() * (b - a);
const randi = (a, b) => Math.floor(rand(a, b + 1));
const pick = (arr) => arr[Math.floor(Math.random() * arr.length)];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function normalizeTier(tier) {
  if (tier === undefined || tier === null || tier === "") return undefined;
  const s = String(tier).trim().toLowerCase();
  return s === "kaggle" ? "3" : s;
}

function broadcast(event, data) {
  const msg = `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
  for (const res of clients) res.write(msg);
}

function median(values) {
  const nums = values.filter(isNum);
  if (!nums.length) return null;
  const s = [...nums].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

function trimmedMean(values, frac = 0.1) {
  const nums = values.filter(isNum);
  if (!nums.length) return null;
  const s = [...nums].sort((a, b) => a - b);
  const drop = Math.floor(s.length * frac);
  const slice = drop > 0 && s.length - 2 * drop >= 1 ? s.slice(drop, s.length - drop) : s;
  return slice.reduce((a, b) => a + b, 0) / slice.length;
}

function summarize(run) {
  return run.config.harnesses.map((h) => {
    const ts = run.trials.filter((t) => t.harness === h);
    const done = ts.filter((t) => t.result);
    const results = done.map((t) => t.result);
    const passed = results.filter((r) => r.pass).length;
    const sum = (f) => results.reduce((a, r) => a + (f(r) ?? 0), 0);
    const avg = (f) => (results.length ? sum(f) / results.length : null);
    const costTotal = sum((r) => r.costUsd);
    const toolsByName = {};
    for (const r of results)
      for (const [k, v] of Object.entries(r.toolsByName ?? {}))
        toolsByName[k] = (toolsByName[k] || 0) + v;

    const byTask = new Map();
    for (const t of done) {
      if (!byTask.has(t.task)) byTask.set(t.task, []);
      byTask.get(t.task).push(t.result);
    }
    const taskMedTok = [...byTask.values()].map((rs) => median(rs.map((r) => r.tokens?.total)));
    const taskMedWall = [...byTask.values()].map((rs) => median(rs.map((r) => r.wallMs)));
    const t1List = results.map((r) => r.turn1PromptTokens).filter(isNum);
    const hitList = results.map((r) => r.cacheHitRate).filter(isNum);
    const scoreList = results.map((r) => r.score).filter(isNum);
    const harnessErrors = sum((r) => r.harnessErrors);
    const shellNonZero = sum((r) => r.shellNonZero);

    const phases = {};
    for (const k of [
      "bootstrapMs",
      "preLlmMs",
      "firstTurnMs",
      "modelMs",
      "toolMs",
      "finalTurnMs",
      "teardownMs",
    ]) {
      const m = median(results.map((r) => r.phases?.[k]));
      if (isNum(m)) phases[k] = m;
    }

    return {
      harness: h,
      trials: ts.length,
      finished: done.length,
      passed,
      passRate: done.length ? passed / done.length : null,
      costTotal,
      costPerPass: passed ? costTotal / passed : null,
      costSource: "price-table",
      wallMedianMs: median(results.map((r) => r.wallMs)),
      macroMedianWallMs: median(taskMedWall),
      turnsAvg: avg((r) => r.turns),
      toolCallsAvg: avg((r) => r.toolCalls),
      innerToolCallsAvg: avg((r) => r.innerToolCalls ?? r.toolCalls),
      toolErrorsAvg: avg((r) => r.toolErrors),
      harnessErrors,
      harnessErrorsAvg: done.length ? harnessErrors / done.length : 0,
      shellNonZero,
      shellNonZeroAvg: done.length ? shellNonZero / done.length : 0,
      turn1PromptTokensAvg: t1List.length
        ? t1List.reduce((a, b) => a + b, 0) / t1List.length
        : null,
      turn1PromptTokensMed: median(t1List),
      cacheHitRate: hitList.length ? hitList.reduce((a, b) => a + b, 0) / hitList.length : null,
      macroMedianTokens: median(taskMedTok),
      trimmedMeanTokens: trimmedMean(results.map((r) => r.tokens?.total)),
      ...(scoreList.length
        ? { scoreAvg: scoreList.reduce((a, b) => a + b, 0) / scoreList.length }
        : {}),
      tokensAvg: {
        input: avg((r) => r.tokens?.input),
        output: avg((r) => r.tokens?.output),
        cacheRead: avg((r) => r.tokens?.cacheRead),
        cacheWrite: avg((r) => r.tokens?.cacheWrite),
        reasoning: avg((r) => r.tokens?.reasoning),
        total: avg((r) => r.tokens?.total),
      },
      ...(Object.keys(phases).length ? { phases } : {}),
      toolsByName,
    };
  });
}

const runHead = (run) => {
  const { trials, ...rest } = run;
  return { ...rest, summary: summarize(run) };
};

function mockPromptBreakdown(harness) {
  if (harness === "aiden") {
    return {
      systemChars: 1043,
      toolCount: 5,
      toolsChars: 2066,
      totalChars: 3109,
      sections: [
        { name: "preamble", chars: 36 },
        { name: "<tools>", chars: 241 },
        { name: "<rules>", chars: 543 },
        { name: "<model>", chars: 120 },
        { name: "<cwd>", chars: 95 },
      ],
      tools: [
        { name: "read_file", chars: 387 },
        { name: "edit_file", chars: 573 },
        { name: "write_file", chars: 262 },
        { name: "run_command", chars: 226 },
        { name: "load_tools", chars: 618 },
      ],
    };
  }
  return undefined;
}

async function simulateTrial(run, trial, live) {
  const wait = live ? (a, b) => sleep(rand(a, b)) : async () => {};
  const list = [];
  events.set(`${run.id}/${trial.id}`, list);
  let evSeq = 0;
  let clock = live ? Date.now() : new Date(run.createdAt).getTime() + randi(0, 600000);
  const emit = (ev) => {
    clock = live ? Date.now() : clock + randi(200, 3500);
    evSeq += 1;
    const event = { seq: evSeq, t: clock, ...ev };
    list.push(event);
    if (live) broadcast("event", { runId: run.id, trialId: trial.id, event });
  };
  const pushTrial = () => live && broadcast("trial", { runId: run.id, trial });

  const taskMeta = taskById.get(trial.task);
  const isKaggle = taskMeta?.tier === 3 || taskMeta?.source === "kaggle";

  trial.status = "running";
  trial.startedAt = live ? Date.now() : clock;
  pushTrial();
  emit({ kind: "start", text: `${trial.harness} on ${run.config.model}` });

  const pb = mockPromptBreakdown(trial.harness);
  if (pb) emit({ kind: "prompt_breakdown", promptBreakdown: pb });

  const tok = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0 };
  let cost = 0;
  let toolCalls = 0;
  let innerToolCalls = 0;
  let toolErrors = 0;
  let harnessErrors = 0;
  let shellNonZero = 0;
  const toolsByName = {};
  const turns = isKaggle ? randi(6, 11) : randi(4, 7);
  const t1Prompt = (T1_PROMPT[trial.harness] ?? 1700) + randi(-25, 45);
  let t2pInput = 0;
  let t2pCacheRead = 0;
  let callCounter = 0;

  for (let turn = 1; turn <= turns; turn++) {
    if (run.cancelled) break;
    await wait(150, 450);
    if (run.config.thinking !== "off" && Math.random() < 0.7) {
      emit({
        kind: "thinking",
        text: "Checking the edge cases and verifying the module boundaries before editing.",
      });
      await wait(150, 350);
    }
    const numCalls = turn === turns ? 0 : randi(1, 2);
    for (let c = 0; c < numCalls; c++) {
      if (run.cancelled) break;
      callCounter += 1;
      const callId = `call_${callCounter}`;
      const [tool, args, inner] = pick(TOOLS[trial.harness] || TOOLS.pi);
      emit({ kind: "tool_call", tool, id: callId, args, ...(inner ? { inner } : {}) });
      toolCalls += 1;
      const names = inner?.length ? inner : [tool];
      innerToolCalls += names.length;
      for (const name of names) toolsByName[name] = (toolsByName[name] || 0) + 1;
      await wait(200, 700);
      const isShell = SHELL_TOOLS.has(tool) || (inner ?? []).some((n) => SHELL_TOOLS.has(n));
      const harnessFail = trial.harness === "opencode" && Math.random() < 0.08;
      const shellFail = !harnessFail && isShell && Math.random() < 0.06;
      const ok = !harnessFail && !shellFail;
      if (!ok) {
        toolErrors += 1;
        if (harnessFail) harnessErrors += 1;
        else shellNonZero += 1;
      }
      emit({
        kind: "tool_result",
        tool,
        id: callId,
        ok,
        ...(!ok ? { errorKind: harnessFail ? "harness" : "shell" } : {}),
        ...(shellFail ? { shellNonZero: true } : {}),
      });
    }
    const turnIn = turn === 1 ? t1Prompt : randi(300, 900);
    const turnCr = turn === 1 ? (trial.harness === "pi" ? 256 : 0) : t1Prompt + (turn - 2) * 512;
    const turnOut = turn === turns ? randi(90, 220) : randi(150, 650);
    const turnReas = run.config.thinking === "off" ? 0 : Math.floor(turnOut * 0.4);
    const u = {
      input: turnIn,
      output: turnOut,
      cacheRead: turnCr,
      cacheWrite: 0,
      reasoning: turnReas,
    };
    if (turn >= 2) {
      t2pInput += turnIn;
      t2pCacheRead += turnCr;
    }
    const c = u.input * PRICE.input + u.output * PRICE.output + u.cacheRead * PRICE.cacheRead;
    for (const k of Object.keys(tok)) tok[k] += u[k];
    cost += c;
    emit({ kind: "turn", tokens: u, reportedCostUsd: c });
  }

  const finalText = "Updated implementation and verified all checks pass.";
  if (!run.cancelled) emit({ kind: "text", text: finalText });
  const wallMs = (live ? Date.now() : clock) - trial.startedAt;
  const phases = {
    bootstrapMs:
      trial.harness === "opencode"
        ? randi(4800, 5800)
        : trial.harness === "aiden"
          ? randi(390, 470)
          : randi(290, 360),
    preLlmMs: trial.harness === "aiden" ? randi(70, 95) : randi(50, 75),
    firstTurnMs: randi(1400, 2200),
    modelMs: Math.max(500, wallMs - randi(600, 1200)),
    toolMs: trial.harness === "opencode" ? randi(3500, 6500) : randi(120, 320),
    finalTurnMs: trial.harness === "aiden" ? randi(1700, 2300) : randi(2200, 3000),
    teardownMs: randi(1, 15),
  };
  emit({ kind: "phases", phases });

  if (run.cancelled) {
    trial.status = "cancelled";
    trial.endedAt = Date.now();
    pushTrial();
    return;
  }

  trial.status = "verifying";
  pushTrial();
  await wait(300, 900);
  const pass = Math.random() < (PASS_P[trial.harness] ?? 0.7);
  let score;
  let metric;
  let metricLine = "";
  if (isKaggle && pass) {
    const mName = taskMeta?._metricName ?? "score";
    if (mName === "rmsle") {
      const val = Number(rand(0.138, 0.158).toFixed(4));
      score = Number((1 / (1 + val)).toFixed(4));
      metric = { name: mName, value: val };
      metricLine = `BENCH_METRIC=${mName}:${val}\nBENCH_SCORE=${score}\n`;
    } else if (mName === "roc_auc") {
      const val = Number(rand(0.895, 0.925).toFixed(4));
      score = val;
      metric = { name: mName, value: val };
      metricLine = `BENCH_METRIC=${mName}:${val}\nBENCH_SCORE=${score}\n`;
    } else {
      score = 1.0;
      metric = { name: mName, value: 1.0 };
      metricLine = `BENCH_METRIC=${mName}:1.0000\nBENCH_SCORE=1.0000\n`;
    }
  }
  const verifyLog = pass
    ? `${metricLine}OK: all hidden checks passed`
    : "FAIL: assertion failed on hidden test case";
  emit({
    kind: "verify",
    ok: pass,
    text: verifyLog,
    ...(score !== undefined ? { score } : {}),
    ...(metric ? { metric } : {}),
  });
  emit({ kind: "end", ok: pass, text: pass ? "passed" : "failed" });

  const cacheHitRate =
    t2pInput + t2pCacheRead > 0 ? t2pCacheRead / (t2pInput + t2pCacheRead) : null;
  trial.status = pass ? "passed" : "failed";
  trial.endedAt = live ? Date.now() : clock;
  trial.result = {
    pass,
    exitCode: 0,
    timedOut: false,
    wallMs,
    turns,
    toolCalls,
    innerToolCalls,
    toolErrors,
    harnessErrors,
    shellNonZero,
    toolsByName,
    tokens: { ...tok, total: tok.input + tok.output + tok.cacheRead + tok.cacheWrite },
    turn1PromptTokens: t1Prompt,
    cacheHitRate,
    costUsd: cost,
    reportedCostUsd: cost,
    costSource: "price-table",
    phases,
    ...(pb ? { promptBreakdown: pb } : {}),
    ...(score !== undefined ? { score } : {}),
    ...(metric ? { metric } : {}),
    finalText,
    verifyLog,
  };
  pushTrial();
}

async function startRun(body, live = true, createdAt = Date.now()) {
  const id = `run-${String(runSeq++).padStart(3, "0")}`;
  const tierOpt = normalizeTier(body.tier) ?? (body.tasks?.length ? "custom" : "1");
  const taskIds = body.tasks?.length
    ? body.tasks
    : tierOpt === "all"
      ? tasks.map((t) => t.id)
      : tasks.filter((t) => t.tier === Number(tierOpt)).map((t) => t.id);
  const cfg = {
    harnesses: body.harnesses,
    tasks: taskIds,
    tier: String(tierOpt),
    model: body.model ?? config.defaults.model,
    thinking: body.thinking ?? config.defaults.thinking,
    trials: Number(body.trials) || 1,
    concurrency: Number(body.concurrency) || 3,
  };
  const run = {
    id,
    createdAt,
    status: "running",
    config: cfg,
    harnessVersions: Object.fromEntries(
      cfg.harnesses.map((hid) => [hid, harnesses.find((h) => h.id === hid)?.version]),
    ),
    trials: [],
  };
  for (let n = 1; n <= cfg.trials; n++)
    for (const task of cfg.tasks)
      for (const harness of cfg.harnesses)
        run.trials.push({
          id: `${harness}__${task}__${n}`,
          harness,
          task,
          trial: n,
          status: "queued",
        });
  runs.set(id, run);
  if (live) broadcast("run", runHead(run));

  const queue = [...run.trials];
  const worker = async () => {
    while (queue.length) {
      const trial = queue.shift();
      if (run.cancelled) break;
      await simulateTrial(run, trial, live);
      if (live) broadcast("run", runHead(run));
    }
  };
  const done = Promise.all(Array.from({ length: cfg.concurrency }, worker)).then(() => {
    if (run.cancelled) {
      for (const t of run.trials)
        if (t.status === "queued") {
          t.status = "cancelled";
          if (live) broadcast("trial", { runId: id, trial: t });
        }
      run.status = "cancelled";
    } else run.status = "done";
    if (live) broadcast("run", runHead(run));
  });
  if (!live) await done;
  return id;
}

function send(res, status, data) {
  res.writeHead(status, { "content-type": "application/json", "cache-control": "no-store" });
  res.end(JSON.stringify(data));
}

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
};

const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://localhost");
  let parts;
  try {
    parts = url.pathname
      .split("/")
      .filter(Boolean)
      .map((s) => decodeURIComponent(s));
  } catch {
    return send(res, 400, { error: "malformed URI" });
  }
  const p = url.pathname;
  try {
    if (p === "/api/config") return send(res, 200, config);
    if (p === "/api/runs" && req.method === "GET")
      return send(
        res,
        200,
        [...runs.values()].map(runHead).sort((a, b) => b.createdAt - a.createdAt),
      );
    if (p === "/api/runs" && req.method === "POST") {
      let raw = "";
      for await (const chunk of req) raw += chunk;
      const body = JSON.parse(raw || "{}");
      if (!body.harnesses?.length || (!body.tasks?.length && !body.tier))
        return send(res, 400, { error: "Pick at least one harness and one task" });
      const id = await startRun(body, true);
      return send(res, 200, { id });
    }
    if (p === "/api/stream") {
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-store",
        connection: "keep-alive",
      });
      res.write(": hello\n\n");
      clients.add(res);
      const ping = setInterval(() => res.write(": ping\n\n"), 15000);
      req.on("close", () => {
        clearInterval(ping);
        clients.delete(res);
      });
      return;
    }
    if (parts[0] === "api" && parts[1] === "runs" && parts.length >= 3) {
      const run = runs.get(parts[2]);
      if (!run) return send(res, 404, { error: "not found" });
      if (parts.length === 3) return send(res, 200, { ...run, summary: summarize(run) });
      if (parts[3] === "cancel" && req.method === "POST") {
        run.cancelled = true;
        return send(res, 200, { ok: true });
      }
      if (parts[3] === "trials" && parts[5] === "events") {
        const trialId = parts[4];
        if (!trialId || trialId.includes("/") || trialId.includes("\\") || trialId.includes(".."))
          return send(res, 400, { error: "invalid trial id" });
        return send(res, 200, events.get(`${run.id}/${trialId}`) || []);
      }
      return send(res, 404, { error: "not found" });
    }

    const rel = normalize(p === "/" ? "index.html" : p.slice(1));
    if (rel.startsWith("..") || rel.includes("mock-server"))
      return send(res, 404, { error: "not found" });
    const file = join(UI_DIR, rel);
    const data = await readFile(file);
    res.writeHead(200, {
      "content-type": TYPES[extname(file)] || "application/octet-stream",
      "cache-control": "no-store",
    });
    res.end(data);
  } catch (err) {
    send(res, err.code === "ENOENT" ? 404 : 500, { error: String(err.message || err) });
  }
});

if (!process.env.MOCK_EMPTY) {
  const earlier = Date.now() - 86400000;
  await startRun(
    {
      harnesses: ["aiden", "pi", "opencode"],
      tier: "1",
      model: "opencode-go/deepseek-v4.1-flash",
      thinking: "high",
      trials: 2,
      concurrency: 4,
    },
    false,
    earlier,
  );
  const recent = Date.now() - 3600000;
  await startRun(
    {
      harnesses: ["aiden", "pi"],
      tier: "3",
      model: "opencode-go/deepseek-v4.1-flash",
      thinking: "high",
      trials: 2,
      concurrency: 4,
    },
    false,
    recent,
  );
}
if (process.env.MOCK_LIVE)
  startRun({
    harnesses: ["aiden", "pi"],
    tier: "2",
    model: "opencode-go/deepseek-v4.1-flash",
    thinking: "high",
    trials: 1,
    concurrency: 4,
  });

server.listen(PORT, "127.0.0.1", () =>
  console.log(`Harness Bench mock on http://127.0.0.1:${PORT}`),
);
