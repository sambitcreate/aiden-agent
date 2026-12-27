#!/usr/bin/env node
// Harness Bench: compare Aiden, Pi and OpenCode on the same model and tasks.
//   node bench/harness/server.mjs [--host <ip>] [--port <n>]   → workbench at http://127.0.0.1:4317
//   node bench/harness/server.mjs run [options]                → headless run, prints a summary
//   node bench/harness/server.mjs rescore <runId|dir>          → re-parse saved raw logs
//   node bench/harness/server.mjs compare <base> <cand> [opts] → paired statistical comparison & gate
import { createServer } from "node:http";
import { existsSync, readFileSync } from "node:fs";
import { extname, join, normalize, resolve } from "node:path";
import { parseArgs } from "node:util";
import { BENCH_DIR, HARNESSES } from "./lib/harnesses.mjs";
import {
  Runner,
  compareRuns,
  loadTasks,
  normalizeTier,
  rescoreRun,
  RESULTS_DIR,
} from "./lib/runner.mjs";

const DEFAULTS = {
  harnesses: ["aiden", "pi-pin", "pi", "opencode"],
  tier: "1",
  model: "opencode-go/deepseek-v4.1-flash",
  thinking: "high",
  trials: 1,
  concurrency: 4,
};
const MODELS = [
  "opencode-go/deepseek-v4.1-flash",
  "opencode-go/hy4-flash",
  "opencode-go/glm-5.3-flash",
  "opencode-go/iceman-contributor-free",
  "opencode-go/mimo-v2.6-flash",
  "opencode-go/muse-ember-1.1-free",
  "opencode-go/subq-savant-1.4-free",
  "opencode-go/beam-contributor",
  "opencode-go/qwen3.8-flash",
  "opencode/big-pickle",
  "opencode/flint-v1.1-free",
  "opencode/nemotron-3.5-lightning-free",
  "opencode/nemotron-3.5-super-vl-free",
  "opencode-go/deepseek-v4-pro",
  "opencode-go/glm-5.4",
  "opencode-go/kimi-k3",
  "opencode-go/qwen3.8-max",
  "opencode-go/minimax-m4",
];

function config() {
  return {
    harnesses: HARNESSES.map((harness) => {
      const available = harness.available();
      return {
        id: harness.id,
        label: harness.label,
        description: harness.description,
        available: available === true,
        unavailableReason: available === true ? undefined : available,
        version: available === true ? harness.version() : undefined,
      };
    }),
    tasks: loadTasks(),
    defaults: DEFAULTS,
    models: MODELS,
  };
}

function resolveRunDir(ref) {
  if (!ref) throw new Error("Run ID or directory path is required.");
  const direct = resolve(ref);
  if (existsSync(join(direct, "run.json"))) return direct;
  if (direct.endsWith("run.json") && existsSync(direct)) return resolve(direct, "..");
  const underResults = join(RESULTS_DIR, ref);
  if (existsSync(join(underResults, "run.json"))) return underResults;
  throw new Error(`Run not found: ${ref}`);
}

const [mode] = process.argv.slice(2);
if (mode === "rescore") {
  // node server.mjs rescore <runId|dir>: re-parse saved raw logs with the current parsers.
  const run = rescoreRun(resolveRunDir(process.argv[3]));
  console.log(`rescored ${run.id}`);
  process.exit(0);
}
if (mode === "compare") {
  const ok = runCompareCli();
  process.exit(ok ? 0 : 1);
}
const runner = new Runner();
if (mode === "run") await headless();
else serve();

function serve() {
  const { values } = parseArgs({
    args: process.argv.slice(2),
    options: {
      port: { type: "string" },
      host: { type: "string" },
    },
    strict: false,
  });
  const port = Number(values.port ?? process.env.PORT ?? 4317);
  const host = String(values.host ?? process.env.HOST ?? "").trim() || "127.0.0.1";
  const clients = new Set();
  const broadcast = (name, data) => {
    const frame = `event: ${name}\ndata: ${JSON.stringify(data)}\n\n`;
    for (const response of clients) response.write(frame);
  };
  runner.followExternal();
  runner.on("run", (run) => broadcast("run", run));
  runner.on("trial", (data) => broadcast("trial", data));
  runner.on("event", (data) => broadcast("event", data));
  let cachedConfig;

  const send = (response, status, body) => {
    response.writeHead(status, { "content-type": "application/json", "cache-control": "no-store" });
    response.end(JSON.stringify(body));
  };
  const readBody = async (request) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    return body ? JSON.parse(body) : {};
  };
  const TYPES = {
    ".html": "text/html",
    ".js": "text/javascript",
    ".css": "text/css",
    ".svg": "image/svg+xml",
  };

  createServer(async (request, response) => {
    const url = new URL(request.url, "http://localhost");
    let parts;
    try {
      parts = url.pathname
        .split("/")
        .filter(Boolean)
        .map((segment) => decodeURIComponent(segment));
    } catch {
      return send(response, 400, { error: "malformed URI" });
    }
    try {
      if (url.pathname === "/api/config") return send(response, 200, (cachedConfig ??= config()));
      if (url.pathname === "/api/stream") {
        response.writeHead(200, {
          "content-type": "text/event-stream",
          "cache-control": "no-store",
          connection: "keep-alive",
        });
        response.write(": connected\n\n");
        clients.add(response);
        const ping = setInterval(() => response.write(": ping\n\n"), 15_000);
        request.on("close", () => {
          clearInterval(ping);
          clients.delete(response);
        });
        return;
      }
      if (parts[0] === "api" && parts[1] === "runs") {
        if (parts.length === 2 && request.method === "GET")
          return send(
            response,
            200,
            [...runner.runs.values()]
              .sort((a, b) => b.createdAt - a.createdAt)
              .map((run) => runner.publicRun(run)),
          );
        if (parts.length === 2 && request.method === "POST") {
          const body = await readBody(request);
          if (!Array.isArray(body.harnesses) || !body.harnesses.length || !body.model)
            return send(response, 400, { error: "harnesses and model are required" });
          const run = runner.start({ ...DEFAULTS, ...body });
          return send(response, 200, { id: run.id });
        }
        const run = runner.runs.get(parts[2]);
        if (!run) return send(response, 404, { error: "no such run" });
        if (parts.length === 3) {
          const { children, cancelled, external, ...stored } = run;
          return send(response, 200, stored);
        }
        if (parts[3] === "cancel" && request.method === "POST")
          return send(response, 200, { ok: runner.cancel(run.id) });
        if (parts[3] === "trials" && parts[5] === "events") {
          const trialId = parts[4];
          if (!trialId || trialId.includes("/") || trialId.includes("\\") || trialId.includes(".."))
            return send(response, 400, { error: "invalid trial id" });
          return send(response, 200, runner.trialEvents(run.id, trialId));
        }
        return send(response, 404, { error: "not found" });
      }
      // Static workbench files.
      const relative = url.pathname === "/" ? "index.html" : url.pathname.slice(1);
      const file = normalize(join(BENCH_DIR, "ui", relative));
      if (
        !file.startsWith(join(BENCH_DIR, "ui")) ||
        !existsSync(file) ||
        relative.endsWith(".mjs")
      ) {
        response.writeHead(404);
        return response.end("not found");
      }
      response.writeHead(200, {
        "content-type": TYPES[extname(file)] ?? "application/octet-stream",
      });
      response.end(readFileSync(file));
    } catch (error) {
      send(response, 500, { error: String(error?.message ?? error) });
    }
  }).listen(port, host, () => {
    const displayHost = host.includes(":") ? `[${host}]` : host;
    console.log(`Harness Bench workbench: http://${displayHost}:${port}`);
  });
}

function runCompareCli() {
  const { values, positionals } = parseArgs({
    args: process.argv.slice(3),
    allowPositionals: true,
    options: {
      "baseline-harness": { type: "string" },
      "candidate-harness": { type: "string" },
      "max-regression-pct": { type: "string" },
      "max-harness-errors": { type: "string" },
      json: { type: "boolean" },
    },
  });
  const [baseRef, candRef] = positionals;
  if (!baseRef || !candRef) {
    console.error(
      "Usage: node bench/harness/server.mjs compare <baselineRun> <candidateRun> [--baseline-harness <id>] [--candidate-harness <id>] [--max-regression-pct <n>] [--max-harness-errors <n>] [--json]",
    );
    return false;
  }
  let maxRegressionPct;
  if (values["max-regression-pct"] !== undefined) {
    maxRegressionPct = Number(values["max-regression-pct"]);
    if (!Number.isFinite(maxRegressionPct) || maxRegressionPct < 0) {
      console.error(`Invalid --max-regression-pct: ${values["max-regression-pct"]}`);
      return false;
    }
  }
  let maxHarnessErrors;
  if (values["max-harness-errors"] !== undefined) {
    maxHarnessErrors = Number(values["max-harness-errors"]);
    if (!Number.isFinite(maxHarnessErrors) || maxHarnessErrors < 0) {
      console.error(`Invalid --max-harness-errors: ${values["max-harness-errors"]}`);
      return false;
    }
  }
  const baseRun = JSON.parse(readFileSync(join(resolveRunDir(baseRef), "run.json"), "utf8"));
  const candRun = JSON.parse(readFileSync(join(resolveRunDir(candRef), "run.json"), "utf8"));
  const report = compareRuns(baseRun, candRun, {
    baselineHarness: values["baseline-harness"],
    candidateHarness: values["candidate-harness"],
    ...(maxRegressionPct !== undefined ? { maxRegressionPct } : {}),
    ...(maxHarnessErrors !== undefined ? { maxHarnessErrors } : {}),
  });
  if (values.json) {
    console.log(JSON.stringify(report, null, 2));
    return report.ok;
  }
  console.log(
    `Compare: ${report.baseline.runId} [${report.baseline.harness}] → ${report.candidate.runId} [${report.candidate.harness}] (${report.commonTasks} shared tasks)`,
  );
  console.table(
    report.perTask.map((row) => ({
      task: row.task,
      pass: `${Math.round(row.baseline.passRate * 100)}%→${Math.round(row.candidate.passRate * 100)}%`,
      "tok base": Math.round(row.baseline.tokens),
      "tok cand": Math.round(row.candidate.tokens),
      "Δtok%": `${row.delta.tokensPct >= 0 ? "+" : ""}${row.delta.tokensPct.toFixed(1)}%`,
      "wall base": `${(row.baseline.wallMs / 1000).toFixed(1)}s`,
      "wall cand": `${(row.candidate.wallMs / 1000).toFixed(1)}s`,
      "Δwall%": `${row.delta.wallPct >= 0 ? "+" : ""}${row.delta.wallPct.toFixed(1)}%`,
      turns: `${row.baseline.turns.toFixed(1)}→${row.candidate.turns.toFixed(1)}`,
      "hErr cand": row.candidate.harnessErrors.toFixed(2),
    })),
  );
  console.table(
    Object.entries(report.metrics).map(([metric, m]) => ({
      metric,
      "base macro-med":
        metric === "wallMs"
          ? `${(m.baselineMacroMedian / 1000).toFixed(2)}s`
          : metric === "costUsd"
            ? `$${m.baselineMacroMedian.toFixed(5)}`
            : Number(m.baselineMacroMedian.toFixed(1)),
      "cand macro-med":
        metric === "wallMs"
          ? `${(m.candidateMacroMedian / 1000).toFixed(2)}s`
          : metric === "costUsd"
            ? `$${m.candidateMacroMedian.toFixed(5)}`
            : Number(m.candidateMacroMedian.toFixed(1)),
      "Δmacro%": `${m.deltaMacroPct >= 0 ? "+" : ""}${m.deltaMacroPct.toFixed(1)}%`,
      "Δmean%": `${m.deltaMeanPct >= 0 ? "+" : ""}${m.deltaMeanPct.toFixed(1)}%`,
      "wilcoxon p": m.wilcoxon.p.toFixed(4),
      "t-test p": m.pairedT.p.toFixed(4),
      sig: m.significant ? "YES" : "no",
    })),
  );
  console.log("\nRegression gates:");
  for (const gate of report.gates) {
    console.log(`  [${gate.pass ? "PASS" : "FAIL"}] ${gate.name}: ${gate.detail}`);
  }
  console.log(`\nOverall: ${report.ok ? "PASS" : "FAIL"}`);
  return report.ok;
}

async function headless() {
  const { values } = parseArgs({
    args: process.argv.slice(3),
    options: {
      harnesses: { type: "string" },
      tasks: { type: "string" },
      tier: { type: "string" },
      model: { type: "string" },
      thinking: { type: "string" },
      trials: { type: "string" },
      concurrency: { type: "string" },
      "aiden-flags": { type: "string" },
      "aiden-dist": { type: "string" },
    },
  });
  const list = (value) => value?.split(",").filter(Boolean);
  const tier =
    normalizeTier(values.tier) ??
    (values.tasks === "all" ? "all" : values.tasks ? undefined : DEFAULTS.tier);
  const run = runner.start({
    ...DEFAULTS,
    harnesses: list(values.harnesses) ?? DEFAULTS.harnesses,
    tasks: values.tasks === "all" ? undefined : list(values.tasks),
    tier,
    model: values.model ?? DEFAULTS.model,
    thinking: values.thinking ?? DEFAULTS.thinking,
    trials: values.trials ?? DEFAULTS.trials,
    concurrency: values.concurrency ?? DEFAULTS.concurrency,
    aidenFlags: values["aiden-flags"],
    aidenDist: values["aiden-dist"],
  });
  console.log(`run ${run.id}: ${run.trials.length} trials (tier=${run.config.tier})`);
  runner.on("trial", ({ trial }) => {
    if (trial.result) {
      const scoreTag = trial.result.metric
        ? ` ${trial.result.metric.name}=${trial.result.metric.value}`
        : typeof trial.result.score === "number"
          ? ` score=${trial.result.score}`
          : "";
      console.log(
        `${trial.status.padEnd(9)} ${trial.harness.padEnd(18)} ${trial.task.padEnd(28)} ` +
          `${(trial.result.wallMs / 1000).toFixed(1)}s $${trial.result.costUsd.toFixed(4)} tools=${trial.result.toolCalls} hErr=${trial.result.harnessErrors ?? 0}${scoreTag}`,
      );
    }
  });
  await new Promise((resolveDone) =>
    runner.on(
      "run",
      (update) => update.id === run.id && update.status !== "running" && resolveDone(),
    ),
  );
  const summaryRows = runner.runs.get(run.id).summary;
  const hasScores = summaryRows.some((row) => typeof row.scoreAvg === "number");
  console.table(
    summaryRows.map((row) => ({
      harness: row.harness,
      pass: `${row.passed}/${row.finished}`,
      ...(hasScores
        ? { "score avg": typeof row.scoreAvg === "number" ? row.scoreAvg.toFixed(4) : "-" }
        : {}),
      cost: row.costTotal.toFixed(4),
      "cost src": row.costSource,
      "macro s": ((row.macroMedianWallMs ?? row.wallMedianMs) / 1000).toFixed(1),
      turns: row.turnsAvg.toFixed(1),
      "tools(in)": `${row.toolCallsAvg.toFixed(1)}(${(row.innerToolCallsAvg ?? row.toolCallsAvg).toFixed(1)})`,
      "hErr/shNZ": `${row.harnessErrors ?? 0}/${row.shellNonZero ?? 0}`,
      "T1 tok": row.turn1PromptTokensMed != null ? Math.round(row.turn1PromptTokensMed) : "-",
      "macro tok": row.macroMedianTokens != null ? Math.round(row.macroMedianTokens) : "-",
      "trim tok": row.trimmedMeanTokens != null ? Math.round(row.trimmedMeanTokens) : "-",
    })),
  );
}
