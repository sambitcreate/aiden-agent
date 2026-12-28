// Runs benchmark trials: fresh workdir per trial, isolated agent home, hidden
// verification after the agent exits, and normalized metrics per trial.
import { EventEmitter } from "node:events";
import { spawn } from "node:child_process";
import {
  appendFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { BENCH_DIR, harnessById } from "./harnesses.mjs";
import { priceFor } from "./pricing.mjs";

export const TASKS_DIR = join(BENCH_DIR, "tasks");
export const RESULTS_DIR = join(BENCH_DIR, "results");

export function normalizeTier(tier) {
  if (tier === undefined || tier === null || tier === "") return undefined;
  const s = String(tier).trim().toLowerCase();
  if (s === "kaggle") return "3";
  return s;
}

export function parseVerifyMetrics(output) {
  if (typeof output !== "string" || !output) return {};
  let score;
  let metric;
  for (const rawLine of output.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const scoreMatch = /^BENCH_SCORE=([-+]?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?)$/.exec(line);
    if (scoreMatch) {
      const n = Number(scoreMatch[1]);
      if (Number.isFinite(n)) score = n;
      continue;
    }
    const metricMatch =
      /^BENCH_METRIC=([A-Za-z0-9_.-]+):([-+]?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?)$/.exec(line);
    if (metricMatch) {
      const n = Number(metricMatch[2]);
      if (Number.isFinite(n)) metric = { name: metricMatch[1], value: n };
    }
  }
  if (score === undefined && metric !== undefined) score = metric.value;
  return {
    ...(score !== undefined ? { score } : {}),
    ...(metric !== undefined ? { metric } : {}),
  };
}

export function loadTasks() {
  return readdirSync(TASKS_DIR)
    .filter((id) => existsSync(join(TASKS_DIR, id, "task.json")))
    .map((id) => {
      const {
        timeoutSec: rawTimeoutSec,
        verifyTimeoutSec: rawVerifyTimeoutSec,
        ...task
      } = JSON.parse(readFileSync(join(TASKS_DIR, id, "task.json"), "utf8"));
      const timeoutSec = Number(rawTimeoutSec);
      const verifyTimeoutSec = Number(rawVerifyTimeoutSec);
      const sessions = Array.isArray(task.sessions) ? task.sessions.map(String) : undefined;
      return {
        ...task,
        ...(sessions?.length
          ? {
              sessions,
              prompt: sessions
                .map((text, i) => `--- Session ${i + 1} (new chat) ---\n${text}`)
                .join("\n\n"),
            }
          : {}),
        tier: Number(task.tier) || 1,
        ...(task.source ? { source: String(task.source) } : {}),
        ...(Number.isFinite(timeoutSec) && timeoutSec > 0 ? { timeoutSec } : {}),
        ...(Number.isFinite(verifyTimeoutSec) && verifyTimeoutSec > 0 ? { verifyTimeoutSec } : {}),
      };
    })
    .sort((a, b) => a.id.localeCompare(b.id));
}

/** Bytecode caches from local verifier runs are not part of a task. */
const skipCaches = (source) => !/(^|[\\/])(__pycache__|\.pytest_cache)([\\/]|$)/.test(source);

const GIT_ENV = {
  GIT_AUTHOR_NAME: "bench",
  GIT_AUTHOR_EMAIL: "bench@example.com",
  GIT_COMMITTER_NAME: "bench",
  GIT_COMMITTER_EMAIL: "bench@example.com",
};

function exec(command, args, { cwd, env, timeoutMs = 120_000, input } = {}) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { cwd, env, stdio: ["pipe", "pipe", "pipe"] });
    let output = "";
    child.stdout.on("data", (chunk) => (output += chunk));
    child.stderr.on("data", (chunk) => (output += chunk));
    const timer = setTimeout(() => child.kill("SIGKILL"), timeoutMs);
    child.on("close", (code, signal) => {
      clearTimeout(timer);
      resolve({ code: code ?? (signal ? 124 : 1), output });
    });
    child.stdin.end(input ?? "");
  });
}

const baseEnv = (home) => ({
  PATH: process.env.PATH,
  HOME: home,
  USER: process.env.USER,
  LANG: process.env.LANG ?? "en_US.UTF-8",
  TERM: "dumb",
  NO_COLOR: "1",
  TMPDIR: process.env.TMPDIR,
  ...GIT_ENV,
});

const SHELL_TOOLS = new Set(["bash", "shell", "run_command"]);
const isShellTool = (name) => SHELL_TOOLS.has(String(name ?? "").toLowerCase());
const isNum = (v) => typeof v === "number" && Number.isFinite(v);

const PHASE_KEYS = [
  "bootstrapMs",
  "preLlmMs",
  "firstTurnMs",
  "modelMs",
  "toolMs",
  "finalTurnMs",
  "teardownMs",
];

function derivePhasesFromEvents(events, { startedAt, wallMs, bootstrapTs, harness } = {}) {
  const startEv = events.find((e) => e.kind === "start");
  const t0 = isNum(startedAt) ? startedAt : isNum(startEv?.t) ? startEv.t : undefined;
  const tEnd = isNum(t0) && isNum(wallMs) ? t0 + wallMs : undefined;
  const hasAuthoritativeTurns = events.some((e) => e.kind === "turn");
  const turnKind = hasAuthoritativeTurns ? "turn" : "turn_live";
  const turnTimes = events
    .filter((e) => e.kind === turnKind && isNum(e.t) && (!isNum(t0) || e.t > t0))
    .map((e) => e.t);

  // Pair tool_call -> tool_result durations when timestamps differ.
  const openById = new Map();
  const openFifo = [];
  let toolMs = 0;
  let hasToolTiming = false;
  for (const e of events) {
    if (!isNum(e.t)) continue;
    if (e.kind === "tool_call") {
      if (e.id) openById.set(e.id, e.t);
      else openFifo.push(e.t);
    } else if (e.kind === "tool_result") {
      let s;
      if (e.id && openById.has(e.id)) {
        s = openById.get(e.id);
        openById.delete(e.id);
      } else if (openFifo.length) {
        s = openFifo.shift();
      }
      if (isNum(s) && e.t >= s) {
        toolMs += e.t - s;
        if (e.t > s) hasToolTiming = true;
      }
    }
  }

  const phases = {};
  if (isNum(bootstrapTs) && isNum(t0) && bootstrapTs >= t0) {
    phases.bootstrapMs = bootstrapTs - t0;
  }
  const endStampedTurns = String(harness ?? "").startsWith("opencode");
  if (isNum(t0) && turnTimes.length) {
    const firstTurn = turnTimes[0];
    const lastTurn = turnTimes.at(-1);
    if (endStampedTurns) {
      const refStart = isNum(bootstrapTs) && bootstrapTs >= t0 ? bootstrapTs : t0;
      if (firstTurn >= refStart) phases.firstTurnMs = firstTurn - refStart;
      if (turnTimes.length >= 2) {
        const prev = turnTimes.at(-2);
        if (lastTurn >= prev) phases.finalTurnMs = lastTurn - prev;
      } else if (isNum(phases.firstTurnMs)) {
        phases.finalTurnMs = phases.firstTurnMs;
      }
      if (isNum(tEnd) && tEnd >= lastTurn) phases.teardownMs = tEnd - lastTurn;
      if (hasToolTiming) phases.toolMs = toolMs;
      if (isNum(wallMs)) {
        const used = (phases.bootstrapMs ?? 0) + (phases.teardownMs ?? 0) + (phases.toolMs ?? 0);
        phases.modelMs = Math.max(0, wallMs - used);
      }
    } else {
      // Pi & Aiden assistant message.timestamp marks the start of each turn.
      const bootEnd = isNum(bootstrapTs) && bootstrapTs >= t0 ? bootstrapTs : t0;
      if (firstTurn >= bootEnd) phases.preLlmMs = firstTurn - bootEnd;
      if (turnTimes.length >= 2 && turnTimes[1] >= firstTurn) {
        phases.firstTurnMs = turnTimes[1] - firstTurn;
      } else if (isNum(tEnd) && tEnd >= firstTurn) {
        phases.firstTurnMs = tEnd - firstTurn;
      }
      if (isNum(tEnd) && tEnd >= lastTurn) phases.finalTurnMs = tEnd - lastTurn;
      if (hasToolTiming) phases.toolMs = toolMs;
      if (isNum(tEnd) && tEnd >= firstTurn) {
        phases.modelMs = Math.max(0, tEnd - firstTurn - (phases.toolMs ?? 0));
      }
    }
  } else if (hasToolTiming) {
    phases.toolMs = toolMs;
  }
  return Object.keys(phases).length ? phases : undefined;
}

/** Aggregates normalized events into the per-trial metrics. */
export function metricsFrom(events, model, timing = {}) {
  const toolsByName = {};
  const tokens = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0, total: 0 };
  let turns = 0,
    toolCalls = 0,
    innerToolCalls = 0,
    toolErrors = 0,
    harnessErrors = 0,
    shellNonZero = 0,
    reported = 0,
    finalText = "",
    turn1PromptTokens = null,
    t2pInput = 0,
    t2pCacheRead = 0,
    explicitPhases,
    promptBreakdown;

  const hasAuthoritativeTurns = events.some((e) => e.kind === "turn");
  const turnKind = hasAuthoritativeTurns ? "turn" : "turn_live";

  for (const event of events) {
    if (event.kind === "tool_call") {
      toolCalls += 1;
      // A code-mode call counts once as a model action; its inner tools feed the breakdown.
      const names = event.inner?.length ? event.inner : [event.tool];
      innerToolCalls += names.length;
      for (const name of names) toolsByName[name] = (toolsByName[name] ?? 0) + 1;
    } else if (event.kind === "tool_result") {
      if (event.ok === false) {
        toolErrors += 1;
        const kind = event.errorKind ?? (isShellTool(event.tool) ? "shell" : "harness");
        if (kind === "shell") shellNonZero += 1;
        else harnessErrors += 1;
      } else if (event.shellNonZero) {
        shellNonZero += 1;
      }
    } else if (event.kind === turnKind) {
      turns += 1;
      const inp = event.tokens?.input ?? 0;
      const cr = event.tokens?.cacheRead ?? 0;
      const cw = event.tokens?.cacheWrite ?? 0;
      for (const key of ["input", "output", "cacheRead", "cacheWrite", "reasoning"])
        tokens[key] += event.tokens?.[key] ?? 0;
      if (turns === 1) turn1PromptTokens = inp + cr + cw;
      else {
        t2pInput += inp;
        t2pCacheRead += cr;
      }
      reported += event.reportedCostUsd ?? 0;
    } else if (event.kind === "text") {
      finalText = event.text;
    } else if (event.kind === "phases" && event.phases) {
      explicitPhases = event.phases;
    } else if (event.kind === "prompt_breakdown" && event.promptBreakdown) {
      promptBreakdown = event.promptBreakdown;
    }
  }
  tokens.total = tokens.input + tokens.output + tokens.cacheRead + tokens.cacheWrite;
  const cacheHitRate =
    turns >= 2 && t2pInput + t2pCacheRead > 0 ? t2pCacheRead / (t2pInput + t2pCacheRead) : null;
  const price = priceFor(model);
  const costUsd = price
    ? (tokens.input * price.input +
        tokens.output * price.output +
        tokens.cacheRead * price.cacheRead +
        tokens.cacheWrite * price.cacheWrite) /
      1_000_000
    : reported;
  const phases = explicitPhases ?? derivePhasesFromEvents(events, timing);
  return {
    turns,
    toolCalls,
    innerToolCalls,
    toolErrors,
    harnessErrors,
    shellNonZero,
    toolsByName,
    tokens,
    turn1PromptTokens,
    cacheHitRate,
    costUsd,
    reportedCostUsd: reported,
    costSource: price ? "price-table" : "harness-reported",
    finalText,
    ...(phases ? { phases } : {}),
    ...(promptBreakdown ? { promptBreakdown } : {}),
  };
}

const median = (values) => {
  const nums = values.filter(isNum);
  if (!nums.length) return 0;
  const sorted = [...nums].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};
const medianOrNull = (values) => {
  const nums = values.filter(isNum);
  return nums.length ? median(nums) : null;
};
const avg = (values) => {
  const nums = values.filter(isNum);
  return nums.length ? nums.reduce((a, b) => a + b, 0) / nums.length : 0;
};
const avgOrNull = (values) => {
  const nums = values.filter(isNum);
  return nums.length ? nums.reduce((a, b) => a + b, 0) / nums.length : null;
};
const trimmedMean = (values, fraction = 0.1) => {
  const nums = values.filter(isNum);
  if (!nums.length) return null;
  const sorted = [...nums].sort((a, b) => a - b);
  const drop = Math.floor(sorted.length * fraction);
  const slice =
    drop > 0 && sorted.length - 2 * drop >= 1 ? sorted.slice(drop, sorted.length - drop) : sorted;
  return slice.reduce((a, b) => a + b, 0) / slice.length;
};

export function summarize(run) {
  const defaultCostSource = priceFor(run.config?.model) ? "price-table" : "harness-reported";
  return run.config.harnesses.map((harness) => {
    const trials = run.trials.filter((trial) => trial.harness === harness);
    const done = trials.filter((trial) => trial.result);
    const results = done.map((trial) => trial.result);
    const passed = results.filter((result) => result.pass).length;
    const costTotal = results.reduce((sum, result) => sum + (result.costUsd ?? 0), 0);
    const toolsByName = {};
    for (const result of results)
      for (const [name, count] of Object.entries(result.toolsByName ?? {}))
        toolsByName[name] = (toolsByName[name] ?? 0) + count;

    // Group finished trials by task for macro-medians (equal weight per task).
    const byTask = new Map();
    for (const trial of done) {
      if (!byTask.has(trial.task)) byTask.set(trial.task, []);
      byTask.get(trial.task).push(trial.result);
    }
    const taskMedTokens = [];
    const taskMedWalls = [];
    for (const taskResults of byTask.values()) {
      const mTok = medianOrNull(taskResults.map((r) => r.tokens?.total));
      const mWall = medianOrNull(taskResults.map((r) => r.wallMs));
      if (isNum(mTok)) taskMedTokens.push(mTok);
      if (isNum(mWall)) taskMedWalls.push(mWall);
    }

    const harnessErrList = results.map((r) =>
      isNum(r.harnessErrors) ? r.harnessErrors : (r.toolErrors ?? 0),
    );
    const shellNzList = results.map((r) => (isNum(r.shellNonZero) ? r.shellNonZero : 0));
    const harnessErrors = harnessErrList.reduce((a, b) => a + b, 0);
    const shellNonZero = shellNzList.reduce((a, b) => a + b, 0);

    const t1List = results.map((r) => r.turn1PromptTokens).filter(isNum);
    const hitList = results.map((r) => r.cacheHitRate).filter(isNum);
    const scoreList = results.map((r) => r.score).filter(isNum);

    const phases = {};
    for (const key of PHASE_KEYS) {
      const vals = results.map((r) => r.phases?.[key]).filter(isNum);
      if (vals.length) phases[key] = median(vals);
    }

    const sources = new Set(results.map((r) => r.costSource).filter(Boolean));
    const costSource =
      sources.size === 0 ? defaultCostSource : sources.size === 1 ? [...sources][0] : "mixed";

    return {
      harness,
      trials: trials.length,
      finished: done.length,
      passed,
      passRate: done.length ? passed / done.length : 0,
      // A timed-out agent may still leave passing files; count those apart so a
      // harness that runs out the clock is distinguishable from one that finished.
      timeouts: results.filter((result) => result.timedOut).length,
      passedInTime: results.filter((result) => result.pass && !result.timedOut).length,
      costTotal,
      costPerPass: passed ? costTotal / passed : null,
      costSource,
      wallMedianMs: median(results.map((result) => result.wallMs)),
      macroMedianWallMs: medianOrNull(taskMedWalls),
      turnsAvg: avg(results.map((result) => result.turns)),
      toolCallsAvg: avg(results.map((result) => result.toolCalls)),
      innerToolCallsAvg: avg(results.map((result) => result.innerToolCalls ?? result.toolCalls)),
      toolErrorsAvg: avg(results.map((result) => result.toolErrors)),
      harnessErrors,
      harnessErrorsAvg: done.length ? harnessErrors / done.length : 0,
      shellNonZero,
      shellNonZeroAvg: done.length ? shellNonZero / done.length : 0,
      turn1PromptTokensAvg: avgOrNull(t1List),
      turn1PromptTokensMed: medianOrNull(t1List),
      cacheHitRate: avgOrNull(hitList),
      macroMedianTokens: medianOrNull(taskMedTokens),
      trimmedMeanTokens: trimmedMean(results.map((result) => result.tokens?.total)),
      ...(scoreList.length ? { scoreAvg: avg(scoreList) } : {}),
      tokensAvg: {
        input: avg(results.map((result) => result.tokens?.input)),
        output: avg(results.map((result) => result.tokens?.output)),
        cacheRead: avg(results.map((result) => result.tokens?.cacheRead)),
        cacheWrite: avg(results.map((result) => result.tokens?.cacheWrite)),
        reasoning: avg(results.map((result) => result.tokens?.reasoning)),
        total: avg(results.map((result) => result.tokens?.total)),
      },
      ...(Object.keys(phases).length ? { phases } : {}),
      toolsByName,
    };
  });
}

export class Runner extends EventEmitter {
  constructor() {
    super();
    this.runs = new Map();
    this.loadExisting();
  }

  loadExisting() {
    if (!existsSync(RESULTS_DIR)) return;
    for (const id of readdirSync(RESULTS_DIR)) {
      const file = join(RESULTS_DIR, id, "run.json");
      if (!existsSync(file)) continue;
      try {
        const run = JSON.parse(readFileSync(file, "utf8"));
        // A run still marked running belongs to another process (a headless
        // `run`, or a server that died); follow its files until it settles.
        if (run.status === "running") run.external = true;
        this.runs.set(run.id, run);
      } catch {}
    }
  }

  /** Mirrors runs owned by other processes: trial updates from run.json, events from the files. */
  followExternal(intervalMs = 1500) {
    const offsets = new Map();
    const tick = () => {
      for (const run of this.runs.values()) {
        if (!run.external) continue;
        let stored;
        try {
          stored = JSON.parse(readFileSync(join(this.runDir(run.id), "run.json"), "utf8"));
        } catch {
          continue;
        }
        for (const trial of stored.trials) {
          const previous = run.trials.find((entry) => entry.id === trial.id);
          if (trial.status !== "queued") this.tailEvents(run, trial, offsets);
          if (!previous || previous.status !== trial.status || (!previous.result && trial.result))
            this.emit("trial", { runId: run.id, trial });
        }
        const changed = stored.status !== run.status;
        Object.assign(run, stored, { external: stored.status === "running" });
        if (changed) this.emit("run", this.publicRun(run));
        else if (run.external) this.emit("run", this.publicRun(run));
      }
    };
    setInterval(tick, intervalMs).unref();
  }

  tailEvents(run, trial, offsets) {
    const file = join(this.runDir(run.id), "trials", trial.id, "events.jsonl");
    if (!existsSync(file)) return;
    const key = `${run.id}/${trial.id}`;
    const text = readFileSync(file, "utf8");
    const start = offsets.get(key) ?? text.length; // only new events once following starts
    if (!offsets.has(key) && trial.status !== "running" && trial.status !== "verifying") {
      offsets.set(key, text.length);
      return;
    }
    const end = text.lastIndexOf("\n") + 1;
    if (end <= start) {
      offsets.set(key, start);
      return;
    }
    for (const line of text.slice(start, end).split("\n").filter(Boolean))
      this.emit("event", { runId: run.id, trialId: trial.id, event: JSON.parse(line) });
    offsets.set(key, end);
  }

  runDir(id) {
    return join(RESULTS_DIR, id);
  }

  persist(run) {
    mkdirSync(this.runDir(run.id), { recursive: true });
    run.summary = summarize(run);
    const { children, cancelled, external, ...stored } = run;
    writeFileSync(join(this.runDir(run.id), "run.json"), JSON.stringify(stored, null, 2));
  }

  publicRun(run) {
    const { trials, children, cancelled, external, ...rest } = run;
    return rest;
  }

  trialEvents(runId, trialId) {
    const file = join(this.runDir(runId), "trials", trialId, "events.jsonl");
    if (!existsSync(file)) return [];
    return readFileSync(file, "utf8")
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
  }

  start(config) {
    const tasks = loadTasks();
    const tierOpt = normalizeTier(config.tier) ?? (config.tasks?.length ? "custom" : "1");
    const taskIds = config.tasks?.length
      ? config.tasks
      : tierOpt === "all"
        ? tasks.map((task) => task.id)
        : tasks.filter((task) => task.tier === Number(tierOpt)).map((task) => task.id);
    if (!taskIds.length) {
      throw new Error(`No tasks matched selection (tier=${tierOpt})`);
    }
    // An explicit task list is labelled by its tasks' tier, not a default.
    const selectedTiers = new Set(
      taskIds.map((id) => tasks.find((task) => task.id === id)?.tier ?? 1),
    );
    const runTier = config.tasks?.length
      ? selectedTiers.size === 1
        ? String([...selectedTiers][0])
        : "custom"
      : String(tierOpt);
    const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
    const run = {
      id: `${stamp}-${Math.random().toString(36).slice(2, 6)}`,
      createdAt: Date.now(),
      status: "running",
      config: {
        harnesses: config.harnesses,
        tasks: taskIds,
        tier: runTier,
        model: config.model,
        thinking: config.thinking || undefined,
        trials: Math.max(1, Number(config.trials) || 1),
        concurrency: Math.max(1, Number(config.concurrency) || 3),
        ...(config.aidenFlags ? { aidenFlags: config.aidenFlags } : {}),
        ...(config.aidenDist ? { aidenDist: config.aidenDist } : {}),
      },
      harnessVersions: Object.fromEntries(
        config.harnesses.map((id) => [id, harnessById(id)?.version?.()]),
      ),
      trials: [],
    };
    // Interleaved randomized harness order within each (task, trial) block to avoid ordering bias.
    for (let k = 1; k <= run.config.trials; k++)
      for (const task of taskIds) {
        const order = [...run.config.harnesses];
        for (let i = order.length - 1; i > 0; i--) {
          const j = Math.floor(Math.random() * (i + 1));
          [order[i], order[j]] = [order[j], order[i]];
        }
        for (const harness of order)
          run.trials.push({
            id: `${harness}__${task}__${k}`,
            harness,
            task,
            trial: k,
            status: "queued",
          });
      }
    this.runs.set(run.id, run);
    this.persist(run);
    this.emit("run", this.publicRun(run));
    for (const trial of run.trials) this.emit("trial", { runId: run.id, trial });
    run.cancelled = false;
    this.execute(run, tasks).catch((error) => {
      run.status = "error";
      run.error = String(error?.stack ?? error);
      this.persist(run);
      this.emit("run", this.publicRun(run));
    });
    return run;
  }

  cancel(id) {
    const run = this.runs.get(id);
    if (!run || run.status !== "running") return false;
    run.cancelled = true;
    for (const child of run.children ?? []) child.kill("SIGTERM");
    return true;
  }

  async execute(run, tasks) {
    const byId = Object.fromEntries(tasks.map((task) => [task.id, task]));
    const queue = [...run.trials];
    run.children = new Set();
    const worker = async () => {
      while (queue.length && !run.cancelled) {
        const trial = queue.shift();
        await this.runTrial(run, trial, byId[trial.task]).catch((error) => {
          trial.status = "error";
          trial.result = { ...emptyResult(), error: String(error?.stack ?? error) };
          this.updateTrial(run, trial);
        });
      }
    };
    await Promise.all(Array.from({ length: run.config.concurrency }, worker));
    for (const trial of run.trials)
      if (trial.status === "queued") {
        trial.status = "cancelled";
        this.updateTrial(run, trial);
      }
    run.status = run.cancelled ? "cancelled" : "done";
    delete run.children;
    this.persist(run);
    this.emit("run", this.publicRun(run));
  }

  updateTrial(run, trial) {
    this.persist(run);
    this.emit("trial", { runId: run.id, trial });
  }

  async runTrial(run, trial, task) {
    const harness = harnessById(trial.harness);
    if (!harness) throw new Error(`Unknown harness: ${trial.harness}`);
    const trialDir = join(this.runDir(run.id), "trials", trial.id);
    mkdirSync(trialDir, { recursive: true });
    const scratch = mkdtempSync(join(tmpdir(), "harness-bench-"));
    const work = join(scratch, "work"),
      home = join(scratch, "home");
    mkdirSync(home, { recursive: true });
    const events = [];
    let seq = 0;
    const record = (event) => {
      seq += 1;
      const stamped = { seq, t: Date.now(), ...event };
      events.push(stamped);
      appendFileSync(join(trialDir, "events.jsonl"), `${JSON.stringify(stamped)}\n`);
      this.emit("event", { runId: run.id, trialId: trial.id, event: stamped });
    };
    try {
      // Workspace: task files committed to a fresh git repo (or the task's own history).
      const taskDir = join(TASKS_DIR, task.id);
      mkdirSync(work, { recursive: true });
      if (existsSync(join(taskDir, "repo")))
        cpSync(join(taskDir, "repo"), work, { recursive: true, filter: skipCaches });
      const env = baseEnv(home);
      if (existsSync(join(taskDir, "setup.sh"))) {
        const setup = await exec("bash", [join(taskDir, "setup.sh")], { cwd: work, env });
        if (setup.code !== 0) throw new Error(`setup failed: ${setup.output}`);
      } else {
        await exec("git", ["init", "-q", "-b", "main"], { cwd: work, env });
        await exec("git", ["add", "-A"], { cwd: work, env });
        await exec("git", ["commit", "-qm", "task start"], { cwd: work, env });
      }

      trial.status = "running";
      trial.startedAt = Date.now();
      this.updateTrial(run, trial);
      // A task is one prompt, or `sessions`: several prompts, each a fresh agent
      // invocation (new chat, no history) sharing the workspace and agent home, so
      // anything carried between them went through files or the harness's memory.
      const sessions =
        Array.isArray(task.sessions) && task.sessions.length ? task.sessions : [task.prompt];
      const timeoutSec =
        Number.isFinite(Number(task.timeoutSec)) && Number(task.timeoutSec) > 0
          ? Number(task.timeoutSec)
          : 600;
      const started = Date.now();
      const deadline = started + timeoutSec * 1000;
      let timedOut = false,
        exitCode = 0,
        bootstrapTs;
      for (let index = 0; index < sessions.length && !timedOut && !run.cancelled; index += 1) {
        const prompt = sessions[index];
        const promptFile = join(scratch, `prompt-${index + 1}.md`);
        writeFileSync(promptFile, prompt);
        const plan = harness.prepare({
          home,
          cwd: work,
          model: run.config.model,
          thinking: run.config.thinking,
          prompt,
          promptFile,
          aidenFlags: run.config.aidenFlags,
          aidenDist: run.config.aidenDist,
        });
        const label = sessions.length > 1 ? `session ${index + 1}/${sessions.length}: ` : "";
        record({
          kind: "start",
          session: index + 1,
          text: `${label}${plan.command} ${plan.args.map((a) => (a.length > 60 ? "…" : a)).join(" ")}`,
        });
        const child = spawn(plan.command, plan.args, {
          cwd: work,
          env: { ...env, ...plan.env },
          stdio: ["ignore", "pipe", "pipe"],
          detached: true,
        });
        run.children?.add(child);
        const kill = (signal) => {
          try {
            process.kill(-child.pid, signal);
          } catch {}
        };
        child.kill = (signal) => kill(signal);
        const timer = setTimeout(
          () => {
            timedOut = true;
            kill("SIGTERM");
            setTimeout(() => kill("SIGKILL"), 5000);
          },
          Math.max(0, deadline - Date.now()),
        );
        child.stderr.on("data", (chunk) => appendFileSync(join(trialDir, "stderr.log"), chunk));
        const lines = createInterface({ input: child.stdout });
        const linesClosed = new Promise((resolveLines) => lines.on("close", resolveLines));
        lines.on("line", (line) => {
          appendFileSync(join(trialDir, "raw.jsonl"), `${line}\n`);
          let json;
          try {
            json = JSON.parse(line);
          } catch {
            return;
          }
          if (
            bootstrapTs === undefined &&
            (json.type === "session" || json.type === "aiden_start" || json.type === "step_start")
          ) {
            bootstrapTs = rawTimestamp(json) ?? Date.now();
          }
          for (const event of harness.parse(json))
            record({ ...event, ...(sessions.length > 1 ? { session: index + 1 } : {}) });
        });
        const code = await new Promise((resolve) => child.on("close", (c) => resolve(c ?? 1)));
        await linesClosed;
        clearTimeout(timer);
        run.children?.delete(child);
        // Timeouts report 124 for every harness (pi exits 143 on SIGTERM, Aiden 1).
        exitCode = timedOut ? 124 : code;
        if (code !== 0 && !timedOut) break;
      }
      const wallMs = Date.now() - started;

      // Capture what the agent changed before hidden tests land in the tree.
      await exec("git", ["add", "-A"], { cwd: work, env });
      const diff = await exec("git", ["diff", "--cached", "HEAD", "--stat", "--patch"], {
        cwd: work,
        env,
      });
      writeFileSync(join(trialDir, "diff.patch"), diff.output);

      let verifyLog = "",
        verifyMetrics = {},
        pass = false;
      if (!run.cancelled) {
        trial.status = "verifying";
        this.updateTrial(run, trial);
        cpSync(join(taskDir, "verify"), work, { recursive: true, filter: skipCaches });
        const verifyTimeoutMs =
          Number.isFinite(Number(task.verifyTimeoutSec)) && Number(task.verifyTimeoutSec) > 0
            ? Number(task.verifyTimeoutSec) * 1000
            : 180_000;
        const verify = await exec("bash", ["verify.sh"], {
          cwd: work,
          env,
          timeoutMs: verifyTimeoutMs,
        });
        verifyMetrics = parseVerifyMetrics(verify.output);
        verifyLog = verify.output.slice(-8000);
        pass = verify.code === 0;
        record({
          kind: "verify",
          ok: pass,
          text: verifyLog.slice(-2000),
          ...verifyMetrics,
        });
      }
      const metrics = metricsFrom(events, run.config.model, {
        startedAt: started,
        wallMs,
        bootstrapTs,
        harness: trial.harness,
      });
      trial.result = {
        pass,
        exitCode,
        timedOut,
        wallMs,
        ...metrics,
        ...verifyMetrics,
        verifyLog,
        error: timedOut ? `timed out after ${timeoutSec}s` : undefined,
      };
      trial.status = run.cancelled ? "cancelled" : pass ? "passed" : "failed";
      trial.endedAt = Date.now();
      record({ kind: "end", ok: pass, text: trial.status });
      this.updateTrial(run, trial);
    } finally {
      // The isolated home holds a copied credential: never keep it.
      rmSync(scratch, { recursive: true, force: true });
    }
  }
}

function rawTimestamp(json) {
  if (typeof json.ts === "number") return json.ts;
  if (typeof json.timestamp === "number") return json.timestamp;
  if (typeof json.timestamp === "string") {
    const parsed = Date.parse(json.timestamp);
    if (Number.isFinite(parsed)) return parsed;
  }
  if (typeof json.message?.timestamp === "number") return json.message.timestamp;
  if (typeof json.entry?.message?.timestamp === "number") return json.entry.message.timestamp;
  if (typeof json.part?.state?.time?.end === "number") return json.part.state.time.end;
  if (typeof json.part?.state?.time?.start === "number") return json.part.state.time.start;
  return undefined;
}

/** Re-parses each finished trial's raw.jsonl with the current parsers; preserves timestamps and pass/verify. */
export function rescoreRun(runDir) {
  const file = join(runDir, "run.json");
  const run = JSON.parse(readFileSync(file, "utf8"));
  for (const trial of run.trials) {
    const dir = join(runDir, "trials", trial.id);
    const raw = join(dir, "raw.jsonl");
    if (!trial.result || !existsSync(raw)) continue;
    const harness = harnessById(trial.harness);
    if (!harness) continue;
    const old = existsSync(join(dir, "events.jsonl"))
      ? readFileSync(join(dir, "events.jsonl"), "utf8")
          .split("\n")
          .filter(Boolean)
          .map((line) => JSON.parse(line))
      : [];
    const keep = old.filter((event) => ["start", "verify", "end"].includes(event.kind));
    const startEvent = keep.find((e) => e.kind === "start");
    const t0 = startEvent?.t ?? trial.startedAt;
    let prevT = t0;
    const events = [];
    let bootstrapTs;
    for (const line of readFileSync(raw, "utf8").split("\n").filter(Boolean)) {
      let json;
      try {
        json = JSON.parse(line);
      } catch {
        continue;
      }
      const rawT = rawTimestamp(json);
      if (rawT !== undefined) {
        if (
          bootstrapTs === undefined &&
          (json.type === "session" || json.type === "aiden_start" || json.type === "step_start")
        ) {
          bootstrapTs = rawT;
        }
        if (prevT === undefined || rawT > prevT) prevT = rawT;
      }
      for (const event of harness.parse(json)) {
        const t = typeof event.t === "number" ? event.t : (rawT ?? prevT);
        if (typeof t === "number" && (prevT === undefined || t > prevT)) prevT = t;
        events.push({ ...event, t });
      }
    }
    const all = [
      ...keep.filter((e) => e.kind === "start"),
      ...events,
      ...keep.filter((e) => e.kind !== "start"),
    ].map((event, idx) => ({ ...event, seq: idx + 1 }));
    writeFileSync(
      join(dir, "events.jsonl"),
      all.map((event) => JSON.stringify(event)).join("\n") + "\n",
    );
    const { pass, exitCode, timedOut, wallMs, verifyLog, error, score, metric } = trial.result;
    const parsedVerify =
      score === undefined && metric === undefined ? parseVerifyMetrics(verifyLog) : {};
    const metrics = metricsFrom(events, run.config.model, {
      startedAt: t0,
      wallMs,
      bootstrapTs,
      harness: trial.harness,
    });
    if (
      isNum(bootstrapTs) &&
      isNum(t0) &&
      bootstrapTs >= t0 &&
      !isNum(metrics.phases?.bootstrapMs)
    ) {
      metrics.phases = { bootstrapMs: bootstrapTs - t0, ...(metrics.phases ?? {}) };
    }
    trial.result = {
      pass,
      exitCode,
      timedOut,
      wallMs,
      ...metrics,
      ...(isNum(score)
        ? { score }
        : isNum(parsedVerify.score)
          ? { score: parsedVerify.score }
          : {}),
      ...(metric ? { metric } : parsedVerify.metric ? { metric: parsedVerify.metric } : {}),
      verifyLog,
      error,
    };
  }
  run.summary = summarize(run);
  writeFileSync(file, JSON.stringify(run, null, 2));
  return run;
}

// ---------- statistical comparison & regression gates ----------

function logGamma(z) {
  // Lanczos approximation (g=7), accurate to ~1e-12 for z > 0.
  const c = [
    0.99999999999980993, 676.5203681218851, -1259.1392167224028, 771.32342877765313,
    -176.61502916214059, 12.507343278686905, -0.13857109526572012, 9.9843695780195716e-6,
    1.5056327351493116e-7,
  ];
  if (z < 0.5) return Math.log(Math.PI / Math.sin(Math.PI * z)) - logGamma(1 - z);
  z -= 1;
  let x = c[0];
  for (let i = 1; i < c.length; i++) x += c[i] / (z + i);
  const t = z + 7.5;
  return 0.5 * Math.log(2 * Math.PI) + (z + 0.5) * Math.log(t) - t + Math.log(x);
}

/** Two-tailed p-value for Student's t-distribution via Simpson numerical integration of PDF. */
function studentTTwoTailedP(tAbs, df) {
  if (!Number.isFinite(tAbs) || df <= 0) return 1;
  if (tAbs === 0) return 1;
  const coef = Math.exp(logGamma((df + 1) / 2) - logGamma(df / 2)) / Math.sqrt(df * Math.PI);
  const pdf = (x) => coef * Math.pow(1 + (x * x) / df, -(df + 1) / 2);
  // Integrate from 0 to tAbs with adaptive Simpson steps; for large t, integrate tail via u = 1/x.
  const n = 400;
  let cdfHalf;
  if (tAbs <= 20) {
    const h = tAbs / n;
    let sum = pdf(0) + pdf(tAbs);
    for (let i = 1; i < n; i++) sum += (i % 2 ? 4 : 2) * pdf(i * h);
    cdfHalf = (h / 3) * sum;
    return Math.max(0, Math.min(1, 1 - 2 * cdfHalf));
  }
  const uMax = 1 / tAbs;
  const h = uMax / n;
  const tailFn = (u) => (u === 0 ? 0 : pdf(1 / u) / (u * u));
  let sum = tailFn(0) + tailFn(uMax);
  for (let i = 1; i < n; i++) sum += (i % 2 ? 4 : 2) * tailFn(i * h);
  return Math.max(0, Math.min(1, 2 * (h / 3) * sum));
}

function pairedTTest(diffs) {
  const n = diffs.length;
  if (n < 2) return { t: 0, p: 1, mean: diffs[0] ?? 0 };
  const mean = diffs.reduce((a, b) => a + b, 0) / n;
  const variance = diffs.reduce((s, d) => s + (d - mean) ** 2, 0) / (n - 1);
  if (variance === 0)
    return { t: mean === 0 ? 0 : Math.sign(mean) * Infinity, p: mean === 0 ? 1 : 0, mean };
  const t = mean / Math.sqrt(variance / n);
  return { t, p: studentTTwoTailedP(Math.abs(t), n - 1), mean };
}

function erfApprox(x) {
  const sign = x < 0 ? -1 : 1;
  const a = Math.abs(x);
  const t = 1 / (1 + 0.3275911 * a);
  const y =
    1 -
    ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) *
      t *
      Math.exp(-a * a);
  return sign * y;
}

/** Two-tailed Wilcoxon signed-rank test (exact enumeration for n <= 20, normal approx for n > 20). */
function wilcoxonSignedRank(diffs) {
  const nz = diffs.filter((d) => Math.abs(d) > 1e-12);
  const n = nz.length;
  if (n === 0) return { w: 0, p: 1 };
  const indexed = nz.map((d) => ({ abs: Math.abs(d), sign: d > 0 ? 1 : -1 }));
  indexed.sort((a, b) => a.abs - b.abs);
  // Assign average ranks for ties.
  const ranks = new Array(n);
  for (let i = 0; i < n; ) {
    let j = i;
    while (j + 1 < n && Math.abs(indexed[j + 1].abs - indexed[i].abs) <= 1e-12) j++;
    const avgRank = (i + j) / 2 + 1;
    for (let k = i; k <= j; k++) ranks[k] = avgRank;
    i = j + 1;
  }
  let wPos = 0,
    wNeg = 0;
  for (let i = 0; i < n; i++) {
    if (indexed[i].sign > 0) wPos += ranks[i];
    else wNeg += ranks[i];
  }
  const wObs = Math.min(wPos, wNeg);
  if (n <= 20) {
    const total = 1 << n;
    let extreme = 0;
    for (let mask = 0; mask < total; mask++) {
      let sPos = 0,
        sNeg = 0;
      for (let i = 0; i < n; i++) {
        if ((mask >> i) & 1) sPos += ranks[i];
        else sNeg += ranks[i];
      }
      if (Math.min(sPos, sNeg) <= wObs + 1e-12) extreme++;
    }
    return { w: wObs, p: Math.min(1, extreme / total) };
  }
  const meanW = (n * (n + 1)) / 4;
  const sdW = Math.sqrt((n * (n + 1) * (2 * n + 1)) / 24);
  const z = (Math.abs(wObs - meanW) - 0.5) / sdW;
  return { w: wObs, p: Math.max(0, Math.min(1, 1 - erfApprox(z / Math.SQRT2))) };
}

/**
 * Compares baseline vs candidate harness performance on shared tasks and evaluates regression gates.
 * Returns `{ ok, baseline, candidate, metrics, perTask, gates }`.
 */
export function compareRuns(
  baselineRun,
  candidateRun,
  {
    baselineHarness,
    candidateHarness,
    maxRegressionPct = 5,
    alpha = 0.05,
    maxHarnessErrors = 0.05,
  } = {},
) {
  const bHarness = baselineHarness ?? baselineRun.config.harnesses[0];
  const cHarness = candidateHarness ?? candidateRun.config.harnesses[0];

  const groupByTask = (run, harness) => {
    const map = new Map();
    for (const t of run.trials) {
      if (t.harness !== harness || !t.result) continue;
      if (!map.has(t.task)) map.set(t.task, []);
      map.get(t.task).push(t.result);
    }
    return map;
  };
  const bMap = groupByTask(baselineRun, bHarness);
  const cMap = groupByTask(candidateRun, cHarness);
  const commonTasks = [...bMap.keys()].filter((task) => cMap.has(task)).sort();

  const perTask = commonTasks.map((task) => {
    const bs = bMap.get(task);
    const cs = cMap.get(task);
    const agg = (rs) => ({
      n: rs.length,
      passRate: rs.filter((r) => r.pass).length / rs.length,
      tokens: median(rs.map((r) => r.tokens?.total ?? 0)),
      input: median(rs.map((r) => r.tokens?.input ?? 0)),
      output: median(rs.map((r) => r.tokens?.output ?? 0)),
      wallMs: median(rs.map((r) => r.wallMs ?? 0)),
      turns: median(rs.map((r) => r.turns ?? 0)),
      costUsd: median(rs.map((r) => r.costUsd ?? 0)),
      harnessErrors: avg(
        rs.map((r) => (isNum(r.harnessErrors) ? r.harnessErrors : (r.toolErrors ?? 0))),
      ),
    });
    const b = agg(bs);
    const c = agg(cs);
    return {
      task,
      baseline: b,
      candidate: c,
      delta: {
        passRate: c.passRate - b.passRate,
        tokens: c.tokens - b.tokens,
        tokensPct: b.tokens ? ((c.tokens - b.tokens) / b.tokens) * 100 : 0,
        wallMs: c.wallMs - b.wallMs,
        wallPct: b.wallMs ? ((c.wallMs - b.wallMs) / b.wallMs) * 100 : 0,
        turns: c.turns - b.turns,
        costUsd: c.costUsd - b.costUsd,
        costPct: b.costUsd ? ((c.costUsd - b.costUsd) / b.costUsd) * 100 : 0,
      },
    };
  });

  const metricStats = (key) => {
    const bVals = perTask.map((row) => row.baseline[key]);
    const cVals = perTask.map((row) => row.candidate[key]);
    const diffs = perTask.map((row) => row.candidate[key] - row.baseline[key]);
    const bMacro = median(bVals);
    const cMacro = median(cVals);
    const bMean = avg(bVals);
    const cMean = avg(cVals);
    const pct = bMacro ? ((cMacro - bMacro) / bMacro) * 100 : 0;
    const meanPct = bMean ? ((cMean - bMean) / bMean) * 100 : 0;
    const ttest = pairedTTest(diffs);
    const wilcoxon = wilcoxonSignedRank(diffs);
    return {
      baselineMacroMedian: bMacro,
      candidateMacroMedian: cMacro,
      deltaMacroMedian: cMacro - bMacro,
      deltaMacroPct: pct,
      baselineTaskMean: bMean,
      candidateTaskMean: cMean,
      deltaMeanPct: meanPct,
      pairedT: ttest,
      wilcoxon,
      significant: wilcoxon.p < alpha || ttest.p < alpha,
    };
  };

  const metrics = {
    tokens: metricStats("tokens"),
    input: metricStats("input"),
    output: metricStats("output"),
    wallMs: metricStats("wallMs"),
    turns: metricStats("turns"),
    costUsd: metricStats("costUsd"),
  };

  const bSummary = summarize(baselineRun).find((s) => s.harness === bHarness);
  const cSummary = summarize(candidateRun).find((s) => s.harness === cHarness);
  const hasCandidate = Boolean(cSummary && cSummary.finished > 0);
  const commonCandidateTrials = candidateRun.trials.filter(
    (t) => t.harness === cHarness && t.result && bMap.has(t.task),
  );
  const cHarnessErrAvg = commonCandidateTrials.length
    ? avg(
        commonCandidateTrials.map((t) =>
          isNum(t.result.harnessErrors) ? t.result.harnessErrors : (t.result.toolErrors ?? 0),
        ),
      )
    : null;

  const passRegressions = perTask.filter((row) => row.delta.passRate < -1e-9);

  const gates = [
    {
      name: "pass_rate",
      pass: commonTasks.length > 0 && passRegressions.length === 0,
      detail:
        commonTasks.length === 0
          ? !bSummary || bSummary.finished === 0
            ? `baseline harness "${bHarness}" has no finished trials`
            : !hasCandidate
              ? `candidate harness "${cHarness}" has no finished trials`
              : "no overlapping tasks"
          : passRegressions.length === 0
            ? `0 task pass-rate regressions across ${commonTasks.length} tasks`
            : `pass rate dropped on: ${passRegressions.map((r) => `${r.task} (${Math.round(r.baseline.passRate * 100)}%→${Math.round(r.candidate.passRate * 100)}%)`).join(", ")}`,
    },
    {
      name: "harness_errors",
      pass: isNum(cHarnessErrAvg) && cHarnessErrAvg <= maxHarnessErrors,
      detail: isNum(cHarnessErrAvg)
        ? `candidate harnessErrorsAvg=${cHarnessErrAvg.toFixed(3)} across ${commonCandidateTrials.length} shared trials (limit <= ${maxHarnessErrors})`
        : `candidate harness "${cHarness}" has no shared finished trials`,
    },
    ...["tokens", "costUsd", "wallMs"].map((key) => {
      const m = metrics[key];
      const regressed =
        commonTasks.length > 0 &&
        m.deltaMacroMedian > 0 &&
        m.deltaMacroPct > maxRegressionPct &&
        m.significant;
      return {
        name: `${key}_regression`,
        pass: commonTasks.length > 0 && !regressed,
        detail: `${key} macro-median ${m.deltaMacroPct >= 0 ? "+" : ""}${m.deltaMacroPct.toFixed(1)}% (wilcoxon p=${m.wilcoxon.p.toFixed(4)}, t-test p=${m.pairedT.p.toFixed(4)})`,
      };
    }),
  ];

  return {
    ok: gates.every((g) => g.pass),
    commonTasks: commonTasks.length,
    baseline: { runId: baselineRun.id, harness: bHarness, summary: bSummary },
    candidate: { runId: candidateRun.id, harness: cHarness, summary: cSummary },
    metrics,
    perTask,
    gates,
  };
}

function emptyResult() {
  return {
    pass: false,
    wallMs: 0,
    turns: 0,
    toolCalls: 0,
    innerToolCalls: 0,
    toolErrors: 0,
    harnessErrors: 0,
    shellNonZero: 0,
    toolsByName: {},
    tokens: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0, total: 0 },
    turn1PromptTokens: null,
    cacheHitRate: null,
    costUsd: 0,
    finalText: "",
    verifyLog: "",
  };
}
