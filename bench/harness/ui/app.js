// Harness Bench UI. Plain ES module, no build step, no dependencies.

const TOOL_CATEGORIES = {
  read: ["read", "read_file", "list_dir", "ls", "list"],
  search: ["grep", "glob", "find"],
  edit: ["edit", "edit_file", "write", "write_file", "apply_patch"],
  shell: ["bash", "shell", "run_command"],
  meta: ["execute", "todo", "load_tools", "codemode"],
};
const CATEGORY_ORDER = ["read", "search", "edit", "shell", "meta", "other"];
const TOOL_TO_CATEGORY = new Map(
  Object.entries(TOOL_CATEGORIES).flatMap(([cat, names]) => names.map((n) => [n, cat])),
);
const toolCategory = (name) => TOOL_TO_CATEGORY.get(String(name).toLowerCase()) ?? "other";

const TERMINAL = new Set(["passed", "failed", "error", "cancelled"]);
const STATUS_LABEL = {
  queued: "Queued",
  running: "Running",
  verifying: "Verifying",
  passed: "Pass",
  failed: "Fail",
  error: "Error",
  cancelled: "Cancelled",
  done: "Done",
};
const STATUS_ICON = {
  queued: "queued",
  running: "spinner",
  verifying: "spinner",
  passed: "check",
  done: "check",
  failed: "x",
  error: "alert",
  cancelled: "slash",
};
const FEED_MAX = 200;
const FEED_DOM_MAX = 120;

const state = {
  config: null,
  runs: [],
  runId: null,
  run: null,
  trialsById: new Map(),
  trialMeta: new Map(), // trialId -> {runId, harness, task, trial}, across runs, for the feed
  liveActivity: new Map(), // trialId -> latest Event
  feed: [],
  feedOpen: false,
  lastForm: null,
  formTier: "1",
  drawer: {
    trialId: null,
    events: [],
    keys: new Set(),
    loading: false,
    buffer: [],
    stick: true,
    opener: null,
    ctx: null,
    phases: null,
    promptBreakdown: null,
  },
};

// ---------- helpers ----------

const $ = (sel, root = document) => root.querySelector(sel);
const ESC = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ESC[c]);

async function api(path, opts) {
  const res = await fetch(path, opts);
  if (!res.ok) {
    let msg = `${res.status} ${res.statusText}`;
    try {
      const body = await res.json();
      if (body?.error) msg = body.error;
    } catch {}
    throw new Error(msg);
  }
  return res.json();
}

const isNum = (v) => typeof v === "number" && Number.isFinite(v);

function fmtCost(v) {
  if (!isNum(v)) return "—";
  if (v === 0) return "$0.00";
  const a = Math.abs(v);
  if (a >= 1000) return `$${Math.round(v).toLocaleString()}`;
  if (a >= 1) return `$${v.toFixed(2)}`;
  let s = String(Number(v.toPrecision(4)));
  if (s.includes("e")) s = v.toFixed(8).replace(/0+$/, "");
  const dec = s.split(".")[1] ?? "";
  if (dec.length < 2) s = v.toFixed(2);
  return `$${s}`;
}

function fmtMs(ms) {
  if (!isNum(ms)) return "—";
  if (ms < 0) ms = 0;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)}s`;
  let total = Math.round(s);
  const h = Math.floor(total / 3600);
  total -= h * 3600;
  const m = Math.floor(total / 60);
  const sec = total - m * 60;
  if (h) return `${h}h ${String(m).padStart(2, "0")}m`;
  return `${m}m ${String(sec).padStart(2, "0")}s`;
}

function fmtTok(n) {
  if (!isNum(n)) return "—";
  const a = Math.abs(n);
  if (a < 1000) return String(Math.round(n));
  if (a < 1e6) return `${(n / 1e3).toFixed(1)}k`;
  return `${(n / 1e6).toFixed(2)}M`;
}

const fmtNum = (n, d = 1) => (isNum(n) ? n.toFixed(d) : "—");
const fmtPct = (r) => (isNum(r) ? `${Math.round(r * 100)}%` : "—");
const fmtClock = (t) =>
  new Date(t).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  });
const fmtDate = (iso) => {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso ?? "");
  return `${d.toLocaleDateString([], { month: "short", day: "numeric" })}, ${d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false })}`;
};

const ICONS = {
  queued: '<circle cx="8" cy="8" r="5.5" stroke-dasharray="2.2 2.2"/>',
  spinner: '<path d="M8 2.5a5.5 5.5 0 1 1-5.5 5.5"/>',
  check: '<circle cx="8" cy="8" r="6"/><path d="M5.5 8.2l1.8 1.8 3.2-3.6"/>',
  x: '<circle cx="8" cy="8" r="6"/><path d="M6.2 6.2l3.6 3.6M9.8 6.2l-3.6 3.6"/>',
  alert: '<path d="M8 2.5l6 10.5H2z"/><path d="M8 6.8v2.8M8 11.4v.1"/>',
  slash: '<circle cx="8" cy="8" r="6"/><path d="M3.8 12.2l8.4-8.4"/>',
  tool: '<path d="M3 4.5L6.5 8 3 11.5M8.5 12H13"/>',
  text: '<path d="M3 3.5h10v7H7.2L4.5 13v-2.5H3z"/>',
  thinking: '<path d="M5.5 10.5a4 4 0 1 1 5 0V12h-5z"/><path d="M6.5 14h3"/>',
  usage: '<path d="M3.5 12.5v-3M6.5 12.5v-6M9.5 12.5v-4M12.5 12.5v-8"/>',
  start: '<path d="M5 3.5l7 4.5-7 4.5z"/>',
  end: '<rect x="4" y="4" width="8" height="8" rx="1.5"/>',
};
function icon(name, cls = "") {
  const spin = name === "spinner" ? " spin" : "";
  return `<svg class="ico${spin}${cls ? ` ${cls}` : ""}" viewBox="0 0 16 16" aria-hidden="true">${ICONS[name] ?? ""}</svg>`;
}

function statusPill(status) {
  return `<span class="pill s-${esc(status)}">${icon(STATUS_ICON[status] ?? "queued")}${esc(STATUS_LABEL[status] ?? status)}</span>`;
}

function harnessInfo(id) {
  return state.config?.harnesses?.find((h) => h.id === id);
}
const harnessLabel = (id) => harnessInfo(id)?.label ?? id;
function harnessColor(id) {
  let i = state.config?.harnesses?.findIndex((h) => h.id === id) ?? -1;
  if (i < 0)
    i =
      (state.config?.harnesses?.length ?? 0) +
      Math.max(0, state.run?.config?.harnesses?.indexOf(id) ?? 0);
  return `var(--series-${(Math.max(0, i) % 8) + 1})`;
}
const taskInfo = (id) => state.config?.tasks?.find((t) => t.id === id);
const taskTitle = (id) => taskInfo(id)?.title ?? id;
const taskTier = (id) => Number(taskInfo(id)?.tier ?? 1);
const taskSource = (id) => taskInfo(id)?.source;
function tierTagText(tier) {
  if (tier == null || tier === "") return null;
  const s = String(tier).trim().toLowerCase();
  if (s === "3" || s === "kaggle") return "K3";
  if (s === "all") return "All";
  if (s === "custom") return "Custom";
  return `T${String(tier).trim()}`;
}
function tierBadge(tier, source) {
  const n = Number(tier ?? 1);
  if (n === 3 || source === "kaggle") return '<span class="tier-tag tier-tag-k3">K3</span>';
  if (n > 1) return `<span class="tier-tag">T${esc(n)}</span>`;
  return "";
}
function fmtScore(n) {
  if (!isNum(n)) return "—";
  if (Math.abs(n) >= 100) return n.toFixed(1);
  if (Math.abs(n) >= 10) return n.toFixed(2);
  return Number(n.toPrecision(4)).toString();
}
function formatResultScore(r) {
  if (!r) return null;
  if (r.metric && typeof r.metric.name === "string" && isNum(r.metric.value)) {
    return `${r.metric.name} ${fmtScore(r.metric.value)}`;
  }
  if (isNum(r.score)) return `score ${fmtScore(r.score)}`;
  return null;
}
const fmtChars = (n) =>
  isNum(n) ? (n < 1000 ? `${Math.round(n)}c` : `${(n / 1000).toFixed(1)}kc`) : "—";

function withFocus(container, fn) {
  const active = document.activeElement;
  const key = active && container.contains(active) ? active.dataset.focusKey : null;
  fn();
  if (key) container.querySelector(`[data-focus-key="${CSS.escape(key)}"]`)?.focus();
}

// ---------- summary fallback (used only when the server sends none) ----------

function computeSummary(run) {
  const median = (xs) => {
    if (!xs.length) return null;
    const s = [...xs].sort((a, b) => a - b);
    const m = s.length >> 1;
    return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
  };
  return (run.config?.harnesses ?? []).map((harness) => {
    const ts = (run.trials ?? []).filter((t) => t.harness === harness);
    const done = ts.filter((t) => t.result);
    const passed = done.filter((t) => t.result.pass).length;
    const sum = (f) => done.reduce((a, t) => a + (f(t.result) ?? 0), 0);
    const avg = (f) => (done.length ? sum(f) / done.length : null);
    const costTotal = sum((r) => r.costUsd);
    const toolsByName = {};
    for (const t of done)
      for (const [k, v] of Object.entries(t.result.toolsByName ?? {}))
        toolsByName[k] = (toolsByName[k] ?? 0) + v;
    const hasHarnessErr = done.some((t) => isNum(t.result.harnessErrors));
    const hasShellNonZero = done.some((t) => isNum(t.result.shellNonZero));
    const costSources = new Set(done.map((t) => t.result.costSource).filter(Boolean));
    const costSource =
      costSources.size === 1 ? [...costSources][0] : costSources.size > 1 ? "mixed" : undefined;
    const t1Vals = done.map((t) => t.result.turn1PromptTokens).filter(isNum);
    const cacheRates = done.map((t) => t.result.cacheHitRate).filter(isNum);
    const scoreVals = done.map((t) => t.result.score).filter(isNum);
    return {
      harness,
      trials: ts.length,
      finished: done.length,
      passed,
      passRate: done.length ? passed / done.length : null,
      costTotal,
      costPerPass: passed ? costTotal / passed : null,
      costSource,
      wallMedianMs: median(done.map((t) => t.result.wallMs)),
      turnsAvg: avg((r) => r.turns),
      toolCallsAvg: avg((r) => r.toolCalls),
      innerToolCallsAvg: avg((r) => r.innerToolCalls ?? r.toolCalls),
      toolErrorsAvg: avg((r) => r.toolErrors),
      harnessErrorsAvg: hasHarnessErr ? avg((r) => r.harnessErrors) : undefined,
      shellNonZeroAvg: hasShellNonZero ? avg((r) => r.shellNonZero) : undefined,
      turn1PromptTokensAvg: t1Vals.length
        ? t1Vals.reduce((a, b) => a + b, 0) / t1Vals.length
        : undefined,
      turn1PromptTokensMed: t1Vals.length ? median(t1Vals) : undefined,
      cacheHitRate: cacheRates.length
        ? cacheRates.reduce((a, b) => a + b, 0) / cacheRates.length
        : undefined,
      ...(scoreVals.length
        ? { scoreAvg: scoreVals.reduce((a, b) => a + b, 0) / scoreVals.length }
        : {}),
      tokensAvg: {
        input: avg((r) => r.tokens?.input),
        output: avg((r) => r.tokens?.output),
        cacheRead: avg((r) => r.tokens?.cacheRead),
        cacheWrite: avg((r) => r.tokens?.cacheWrite),
        reasoning: avg((r) => r.tokens?.reasoning),
        total: avg((r) => r.tokens?.total),
      },
      toolsByName,
    };
  });
}

function summaries() {
  const run = state.run;
  if (!run) return [];
  const list = Array.isArray(run.summary) && run.summary.length ? run.summary : computeSummary(run);
  const byId = new Map(list.map((s) => [s.harness, s]));
  return (run.config?.harnesses ?? list.map((s) => s.harness)).map(
    (h) =>
      byId.get(h) ?? {
        harness: h,
        trials: 0,
        finished: 0,
        passed: 0,
        toolsByName: {},
        tokensAvg: {},
      },
  );
}

// ---------- header ----------

function renderPicker() {
  const sel = $("#run-select");
  if (!state.runs.length) {
    sel.innerHTML = "<option>No runs yet</option>";
    sel.disabled = true;
    return;
  }
  sel.disabled = false;
  sel.innerHTML = state.runs
    .map((r) => {
      const c = r.config ?? {};
      const tierTag = tierTagText(r.tier ?? c.tier);
      const parts = [
        fmtDate(r.createdAt),
        tierTag,
        c.model,
        c.harnesses ? `${c.harnesses.length} harnesses` : null,
        c.tasks ? `${c.tasks.length} tasks` : null,
        STATUS_LABEL[r.status] ?? r.status,
      ].filter(Boolean);
      return `<option value="${esc(r.id)}"${r.id === state.runId ? " selected" : ""}>${esc(parts.join(" · "))}</option>`;
    })
    .join("");
}

function renderHeader() {
  const run = state.run;
  const pill = $("#run-status");
  const meta = $("#run-meta");
  const cancel = $("#cancel-run");
  if (!run) {
    pill.hidden = true;
    meta.textContent = "";
    cancel.hidden = true;
    return;
  }
  pill.hidden = false;
  pill.className = `pill s-${run.status}`;
  pill.innerHTML = `${icon(STATUS_ICON[run.status] ?? "queued")}${esc(STATUS_LABEL[run.status] ?? run.status)}`;
  const c = run.config ?? {};
  meta.textContent = [
    c.model,
    c.thinking ? `thinking ${c.thinking}` : null,
    c.tier
      ? c.tier === "all"
        ? "all tiers"
        : c.tier === "custom"
          ? "custom tasks"
          : c.tier === "3" || c.tier === "kaggle"
            ? "tier 3 (Kaggle)"
            : `tier ${c.tier}`
      : null,
    c.trials ? `${c.trials} trial${c.trials === 1 ? "" : "s"} per task` : null,
    c.concurrency ? `concurrency ${c.concurrency}` : null,
  ]
    .filter(Boolean)
    .join(" · ");
  cancel.hidden = run.status !== "running";
  if (run.status !== "running") {
    cancel.disabled = false;
    cancel.textContent = "Cancel run";
  }
}

// ---------- scoreboard + charts ----------

const BEST_METRICS = [
  { key: "passRate", get: (s) => s.passRate, dir: "max" },
  { key: "costTotal", get: (s) => s.costTotal, dir: "min", sameFinished: true },
  { key: "costPerPass", get: (s) => s.costPerPass, dir: "min" },
  { key: "wallMedianMs", get: (s) => s.macroMedianWallMs ?? s.wallMedianMs, dir: "min" },
  { key: "turnsAvg", get: (s) => s.turnsAvg, dir: "min" },
  { key: "toolCallsAvg", get: (s) => s.toolCallsAvg, dir: "min" },
  { key: "tokensTotal", get: (s) => s.tokensAvg?.total, dir: "min" },
  { key: "toolErrorsAvg", get: (s) => s.harnessErrorsAvg ?? s.toolErrorsAvg, dir: "min" },
];

function computeBest(list) {
  const best = new Map(); // key -> Set(harness)
  for (const m of BEST_METRICS) {
    const rows = list.filter((s) => s.finished > 0 && isNum(m.get(s)));
    if (rows.length < 2) continue;
    if (m.sameFinished && new Set(rows.map((s) => s.finished)).size > 1) continue;
    const vals = rows.map((s) => m.get(s));
    const target = m.dir === "max" ? Math.max(...vals) : Math.min(...vals);
    const winners = rows.filter((s) => Math.abs(m.get(s) - target) < 1e-12);
    if (winners.length === rows.length) continue; // all tied: no best
    best.set(m.key, new Set(winners.map((s) => s.harness)));
  }
  return best;
}

function renderBoard() {
  const list = summaries();
  const best = computeBest(list);
  const isBest = (key, h) => best.get(key)?.has(h);
  const tag = '<span class="best-tag">best</span>';

  $("#legend").innerHTML = list
    .map(
      (s) =>
        `<span class="legend-item"><span class="swatch" style="--c:${harnessColor(s.harness)}"></span>${esc(harnessLabel(s.harness))}</span>`,
    )
    .join("");

  $("#scoreboard").innerHTML = list
    .map((s) => {
      const info = harnessInfo(s.harness);
      const rowHtml = (key, label, valueHtml, extraPrefix = "") =>
        `<dt>${label}</dt><dd class="${isBest(key, s.harness) ? "best" : ""}">${extraPrefix}${isBest(key, s.harness) ? tag : ""}${valueHtml}</dd>`;
      const row = (key, label, value, extraPrefix = "") =>
        rowHtml(key, label, esc(value), extraPrefix);
      const progress = s.trials ? s.finished / s.trials : 0;
      const pending = (s.trials ?? 0) - (s.finished ?? 0);
      const costWarn =
        s.costSource && s.costSource !== "price-table"
          ? `<span class="warn-tag" title="Pricing source: ${esc(s.costSource)} (not unified price-table)">${esc(s.costSource === "mixed" ? "mixed $" : "reported $")}</span>`
          : "";
      const wallVal = s.macroMedianWallMs ?? s.wallMedianMs;
      const wallLabel = isNum(s.macroMedianWallMs) ? "Macro-med wall" : "Median wall time";
      const showInner =
        isNum(s.innerToolCallsAvg) &&
        isNum(s.toolCallsAvg) &&
        Math.abs(s.innerToolCallsAvg - s.toolCallsAvg) > 0.05;
      const callsHtml = showInner
        ? `${esc(fmtNum(s.toolCallsAvg))}<span class="metric-sub">(${esc(fmtNum(s.innerToolCallsAvg))} inner)</span>`
        : esc(fmtNum(s.toolCallsAvg));
      const hasSplitErrors = isNum(s.harnessErrorsAvg);
      const errLabel = hasSplitErrors ? "Harness errors" : "Avg tool errors";
      const errVal = hasSplitErrors ? s.harnessErrorsAvg : s.toolErrorsAvg;
      const errHtml =
        hasSplitErrors && isNum(s.shellNonZeroAvg) && s.shellNonZeroAvg > 0
          ? `${esc(fmtNum(errVal, 2))}<span class="metric-sub">(${esc(fmtNum(s.shellNonZeroAvg, 2))} exit≠0)</span>`
          : esc(fmtNum(errVal, hasSplitErrors ? 2 : 1));
      const detailRows = [];
      if (isNum(s.macroMedianTokens))
        detailRows.push(["Macro-med tokens", fmtTok(s.macroMedianTokens)]);
      if (isNum(s.trimmedMeanTokens))
        detailRows.push(["Trimmed mean tok", fmtTok(s.trimmedMeanTokens)]);
      if (isNum(s.turn1PromptTokensMed) || isNum(s.turn1PromptTokensAvg))
        detailRows.push([
          "Turn-1 prompt",
          fmtTok(s.turn1PromptTokensMed ?? s.turn1PromptTokensAvg),
        ]);
      if (isNum(s.cacheHitRate)) detailRows.push(["Cache hit (T2+)", fmtPct(s.cacheHitRate)]);
      if (isNum(s.scoreAvg)) detailRows.push(["Avg score", fmtScore(s.scoreAvg)]);
      if (isNum(s.tokensAvg?.output)) {
        const reas =
          isNum(s.tokensAvg?.reasoning) && s.tokensAvg.reasoning > 0
            ? ` (${fmtTok(s.tokensAvg.reasoning)} reas.)`
            : "";
        detailRows.push(["Avg output", `${fmtTok(s.tokensAvg.output)}${reas}`]);
      }
      if (isNum(s.tokensAvg?.cacheWrite) && s.tokensAvg.cacheWrite > 0)
        detailRows.push(["Avg cache write", fmtTok(s.tokensAvg.cacheWrite)]);
      if (isNum(s.shellNonZeroAvg))
        detailRows.push(["Shell non-zero", fmtNum(s.shellNonZeroAvg, 2)]);
      if (isNum(s.phases?.bootstrapMs) || isNum(s.phases?.preLlmMs))
        detailRows.push([
          "Boot / Pre-LLM",
          `${fmtMs(s.phases?.bootstrapMs)} / ${fmtMs(s.phases?.preLlmMs)}`,
        ]);
      const detailsBlock = detailRows.length
        ? `<details class="score-more"><summary>Details</summary><dl class="metrics">${detailRows
            .map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`)
            .join("")}</dl></details>`
        : "";
      return `<article class="card score" style="--c:${harnessColor(s.harness)}" aria-label="${esc(harnessLabel(s.harness))}">
        <div class="score-head"><span class="swatch"></span>${esc(harnessLabel(s.harness))}${info?.version ? `<span class="ver">${esc(info.version)}</span>` : ""}</div>
        <div class="score-hero">
          <span class="score-rate${isBest("passRate", s.harness) ? " best" : ""}">${fmtPct(s.passRate)}</span>
          ${isBest("passRate", s.harness) ? tag : ""}
          <span class="score-passed num">${s.passed ?? 0} / ${s.finished ?? 0} passed${s.timeouts ? ` · ${s.timeouts} timed out (${s.passedInTime ?? 0} passed in time)` : ""}${pending > 0 ? ` · ${pending} to go` : ""}</span>
        </div>
        <div class="progress" role="progressbar" aria-label="Trials finished" aria-valuemin="0" aria-valuemax="${s.trials ?? 0}" aria-valuenow="${s.finished ?? 0}"><span style="transform:scaleX(${progress})"></span></div>
        <dl class="metrics">
          ${row("costTotal", "Total cost", fmtCost(s.costTotal), costWarn)}
          ${row("costPerPass", "Cost per pass", fmtCost(s.costPerPass))}
          ${row("wallMedianMs", wallLabel, fmtMs(wallVal))}
          ${row("turnsAvg", "Avg turns", fmtNum(s.turnsAvg))}
          ${rowHtml("toolCallsAvg", "Avg tool calls", callsHtml)}
          ${row("tokensTotal", "Avg total tokens", fmtTok(s.tokensAvg?.total))}
          ${rowHtml("toolErrorsAvg", errLabel, errHtml)}
        </dl>
        ${detailsBlock}
      </article>`;
    })
    .join("");

  const hasScore = list.some((s) => isNum(s.scoreAvg));
  const hasMacroWall = list.some((s) => isNum(s.macroMedianWallMs));
  const hasT1Prompt = list.some((s) => isNum(s.turn1PromptTokensMed ?? s.turn1PromptTokensAvg));
  const hasCacheRate = list.some((s) => isNum(s.cacheHitRate));
  const charts = [
    {
      id: "pass",
      title: "Pass rate",
      sub: "Share of finished trials that passed",
      get: (s) => s.passRate,
      fmt: fmtPct,
      max: 1,
      tip: (s) => `${s.passed ?? 0} of ${s.finished ?? 0} passed`,
    },
    ...(hasScore
      ? [
          {
            id: "score",
            title: "Avg score",
            sub: "Mean over scored trials",
            get: (s) => s.scoreAvg,
            fmt: fmtScore,
            max: 1,
            tip: (s) => {
              const scored = (state.run?.trials ?? []).filter(
                (t) => t.harness === s.harness && isNum(t.result?.score),
              ).length;
              return scored ? `${scored} of ${s.finished ?? 0} scored` : undefined;
            },
          },
        ]
      : []),
    {
      id: "cost",
      title: "Total cost",
      sub: "All finished trials",
      get: (s) => s.costTotal,
      fmt: fmtCost,
    },
    {
      id: "wall",
      title: hasMacroWall ? "Macro-median wall time" : "Median wall time",
      sub: "Per trial",
      get: (s) => s.macroMedianWallMs ?? s.wallMedianMs,
      fmt: fmtMs,
    },
    {
      id: "input",
      title: "Avg input tokens",
      sub: "Per trial (uncached)",
      get: (s) => s.tokensAvg?.input,
      fmt: fmtTok,
    },
    {
      id: "calls",
      title: "Avg tool calls",
      sub: "Outer model calls per trial",
      get: (s) => s.toolCallsAvg,
      fmt: (v) => fmtNum(v),
      tip: (s) =>
        isNum(s.innerToolCallsAvg) && Math.abs(s.innerToolCallsAvg - s.toolCallsAvg) > 0.05
          ? `${fmtNum(s.innerToolCallsAvg)} inner calls/trial`
          : undefined,
    },
    ...(hasT1Prompt
      ? [
          {
            id: "t1",
            title: "Turn-1 prompt tokens",
            sub: "Median static + user prefix",
            get: (s) => s.turn1PromptTokensMed ?? s.turn1PromptTokensAvg,
            fmt: fmtTok,
          },
        ]
      : []),
    ...(hasCacheRate
      ? [
          {
            id: "cache",
            title: "Cache hit rate",
            sub: "Turn 2+ prompt cache share",
            get: (s) => s.cacheHitRate,
            fmt: fmtPct,
            max: 1,
          },
        ]
      : []),
  ];
  withFocus($("#charts"), () => {
    $("#charts").innerHTML = charts
      .map(
        (c) => `<figure class="card chart" style="margin:0">
          <h3>${esc(c.title)}</h3><div class="sub">${esc(c.sub)}</div>
          <div class="bars" role="list">${barRows(
            list.map((s) => ({
              key: `${c.id}:${s.harness}`,
              harness: s.harness,
              value: s.finished ? c.get(s) : null,
              tip: c.tip?.(s),
            })),
            c.fmt,
            c.max,
          )}</div>
        </figure>`,
      )
      .join("");
  });

  renderTools(list);
}

function barRows(rows, fmt, fixedMax) {
  const vals = rows.map((r) => r.value).filter(isNum);
  const max = fixedMax ?? Math.max(0, ...vals);
  return rows
    .map((r) => {
      const label = harnessLabel(r.harness);
      const has = isNum(r.value);
      const ratio = has && max > 0 ? Math.min(1, Math.max(0, r.value / max)) : 0;
      const text = has ? fmt(r.value) : "—";
      const tip = r.tip ? ` · ${r.tip}` : "";
      return `<div class="bar-row" role="listitem" tabindex="0" data-focus-key="${esc(r.key)}"
          data-tip-value="${esc(text)}" data-tip-label="${esc(label + tip)}" data-tip-color="${harnessColor(r.harness)}"
          aria-label="${esc(`${label}: ${text}${tip}`)}">
        <span class="bar-label">${esc(label)}</span>
        <span class="bar-track">${has && ratio > 0 ? `<span class="bar" style="--c:${harnessColor(r.harness)};width:calc((100% - 72px) * ${ratio.toFixed(4)})"></span>` : ""}<span class="bar-value${has ? "" : " na"}">${esc(text)}</span></span>
      </div>`;
    })
    .join("");
}

function renderTools(list) {
  const byCat = (s) => {
    const out = Object.fromEntries(CATEGORY_ORDER.map((c) => [c, 0]));
    for (const [name, n] of Object.entries(s.toolsByName ?? {})) out[toolCategory(name)] += n;
    return out;
  };
  const cats = list.map((s) => ({ s, cats: byCat(s) }));
  const groups = CATEGORY_ORDER.map((cat) => {
    const rows = cats.map(({ s, cats }) => ({
      key: `tool:${cat}:${s.harness}`,
      harness: s.harness,
      value: s.finished ? cats[cat] / s.finished : null,
      tip: s.finished ? `${cats[cat]} calls total` : undefined,
    }));
    const any = cats.some(({ cats }) => cats[cat] > 0);
    return { cat, rows, any };
  }).filter((g) => (g.cat === "meta" || g.cat === "other" ? g.any : true));
  const max = Math.max(0, ...groups.flatMap((g) => g.rows.map((r) => r.value).filter(isNum)));

  const tables = list
    .map((s) => {
      const entries = Object.entries(s.toolsByName ?? {}).sort(
        (a, b) => b[1] - a[1] || a[0].localeCompare(b[0]),
      );
      const total = entries.reduce((a, [, n]) => a + n, 0);
      const body = entries.length
        ? entries
            .map(
              ([name, n]) =>
                `<tr><td><code>${esc(name)}</code></td><td class="k">${esc(toolCategory(name))}</td><td class="n">${n}</td></tr>`,
            )
            .join("")
        : '<tr><td class="k" colspan="3" style="padding:2px 0">No tool calls yet</td></tr>';
      return `<table class="tool-table"><caption><span class="swatch" style="--c:${harnessColor(s.harness)}"></span>${esc(harnessLabel(s.harness))} <span class="muted">${total} calls</span></caption><tbody>${body}</tbody></table>`;
    })
    .join("");

  withFocus($("#tools"), () => {
    $("#tools").innerHTML = `
      <figure class="card chart" style="margin:0">
        <h3>By kind</h3><div class="sub">Calls per finished trial</div>
        ${groups
          .map(
            (g) =>
              `<div class="cat-group"><div class="cat-name">${esc(g.cat)}</div><div class="bars" role="list">${barRows(g.rows, (v) => fmtNum(v), max)}</div></div>`,
          )
          .join("")}
      </figure>
      <div class="card tool-tables">${tables}</div>`;
  });
}

// ---------- matrix ----------

function cellInner(t) {
  const showN = (state.run?.config?.trials ?? 1) > 1;
  const head = `<span class="cell-status">${icon(STATUS_ICON[t.status] ?? "queued")}${esc(STATUS_LABEL[t.status] ?? t.status)}${showN ? `<span class="tn">#${t.trial}</span>` : ""}</span>`;
  const r = t.result;
  if (r) {
    const scoreText = formatResultScore(r);
    const line2 = scoreText
      ? `${r.toolCalls ?? 0} calls · ${scoreText}`
      : `${r.toolCalls ?? 0} tool calls`;
    return `${head}<span class="cell-line split"><span>${esc(fmtCost(r.costUsd))}</span><span>${esc(fmtMs(r.wallMs))}</span></span><span class="cell-line"${scoreText ? ` title="${esc(line2)}"` : ""}>${esc(line2)}</span>`;
  }
  if (t.status === "running" || t.status === "verifying") {
    const since = t.startedAt ? new Date(t.startedAt).getTime() : null;
    const live = state.liveActivity.get(t.id);
    const what =
      t.status === "verifying" ? "running checks" : live ? describeEvent(live) : "starting";
    return `${head}<span class="cell-line"${since ? ` data-since="${since}"` : ""}>${since ? esc(fmtMs(Date.now() - since)) : ""}</span><span class="cell-line live">${esc(what)}</span>`;
  }
  if (t.status === "queued") return `${head}<span class="cell-line">waiting</span>`;
  return head;
}

function cellLabel(t) {
  const r = t.result;
  const bits = [
    `${harnessLabel(t.harness)}, ${taskTitle(t.task)}, trial ${t.trial}: ${STATUS_LABEL[t.status] ?? t.status}`,
  ];
  if (r) {
    const scoreText = formatResultScore(r);
    bits.push(
      `${fmtCost(r.costUsd)}, ${fmtMs(r.wallMs)}, ${r.toolCalls ?? 0} tool calls${scoreText ? `, ${scoreText}` : ""}`,
    );
  }
  return bits.join(". ");
}

function renderMatrix() {
  const run = state.run;
  const table = $("#matrix");
  if (!run) {
    table.innerHTML = "";
    return;
  }
  const harnesses = run.config?.harnesses ?? [];
  const tasks = run.config?.tasks ?? [...new Set(run.trials.map((t) => t.task))];
  const cellsFor = new Map();
  for (const t of run.trials) {
    const k = `${t.task}\u0000${t.harness}`;
    if (!cellsFor.has(k)) cellsFor.set(k, []);
    cellsFor.get(k).push(t);
  }
  const byCategory = new Map();
  for (const id of tasks) {
    const cat = taskInfo(id)?.category ?? "other";
    if (!byCategory.has(cat)) byCategory.set(cat, []);
    byCategory.get(cat).push(id);
  }
  const head = `<thead><tr><th scope="col">Task</th>${harnesses
    .map(
      (h) =>
        `<th scope="col"><span class="swatch" style="--c:${harnessColor(h)};margin-right:6px"></span>${esc(harnessLabel(h))}</th>`,
    )
    .join("")}</tr></thead>`;
  const body = [...byCategory.entries()]
    .map(
      ([cat, ids]) =>
        `<tr class="cat-row"><th colspan="${harnesses.length + 1}" scope="rowgroup">${esc(cat)}</th></tr>` +
        ids
          .map(
            (id) =>
              `<tr><th scope="row">${esc(taskTitle(id))}${tierBadge(taskTier(id), taskSource(id))}<span class="task-id">${esc(id)}</span></th>${harnesses
                .map((h) => {
                  const ts = (cellsFor.get(`${id}\u0000${h}`) ?? []).sort(
                    (a, b) => a.trial - b.trial,
                  );
                  return `<td><div class="cells">${ts
                    .map(
                      (t) =>
                        `<button type="button" class="cell s-${esc(t.status)}${state.drawer.trialId === t.id ? " selected" : ""}" data-trial-id="${esc(t.id)}" data-focus-key="cell:${esc(t.id)}" aria-label="${esc(cellLabel(t))}">${cellInner(t)}</button>`,
                    )
                    .join("")}</div></td>`;
                })
                .join("")}</tr>`,
          )
          .join(""),
    )
    .join("");
  withFocus(table, () => {
    table.innerHTML = head + `<tbody>${body}</tbody>`;
  });
  renderMatrixNote();
}

function updateCell(t) {
  const el = document.querySelector(`.cell[data-trial-id="${CSS.escape(t.id)}"]`);
  if (!el) return false;
  el.className = `cell s-${t.status}${state.drawer.trialId === t.id ? " selected" : ""}`;
  el.innerHTML = cellInner(t);
  el.setAttribute("aria-label", cellLabel(t));
  return true;
}

function renderMatrixNote() {
  const ts = state.run?.trials ?? [];
  const finished = ts.filter((t) => TERMINAL.has(t.status)).length;
  const running = ts.filter((t) => t.status === "running" || t.status === "verifying").length;
  $("#matrix-note").textContent =
    `${finished} of ${ts.length} finished${running ? ` · ${running} running` : ""} · select a trial to see its trace`;
}

// ---------- run selection ----------

function showEmpty(title, body, actionLabel, action) {
  const box = $("#empty");
  box.querySelector("h2").textContent = title;
  box.querySelector("p").textContent = body;
  const btn = box.querySelector("button");
  btn.textContent = actionLabel;
  btn.dataset.action = action;
  box.hidden = false;
  $("#run-view").hidden = true;
}

async function selectRun(id) {
  if (state.drawer.trialId) closeDrawer(false);
  state.runId = id ?? null;
  if (!id) {
    state.run = null;
    renderPicker();
    renderHeader();
    showEmpty(
      "No runs yet",
      "Pick harnesses and tasks, then start a run. Every harness gets the same model and prompt, and results stream in here as trials finish.",
      "Start your first run",
      "new-run",
    );
    return;
  }
  history.replaceState(null, "", `#${encodeURIComponent(id)}`);
  renderPicker();
  $("#empty").hidden = true;
  $("#run-view").hidden = false;
  $("#run-view").style.opacity = state.run ? "0.5" : "";
  try {
    const run = await api(`/api/runs/${encodeURIComponent(id)}`);
    if (state.runId !== id) return;
    setRun(run);
  } catch (err) {
    if (state.runId !== id) return;
    showEmpty("Couldn't load this run", String(err.message || err), "Try again", "reload-run");
  } finally {
    $("#run-view").style.opacity = "";
  }
}

function setRun(run) {
  run.trials ??= [];
  state.run = run;
  state.trialsById = new Map(run.trials.map((t) => [t.id, t]));
  for (const t of run.trials)
    state.trialMeta.set(t.id, { runId: run.id, harness: t.harness, task: t.task, trial: t.trial });
  renderHeader();
  renderBoard();
  renderMatrix();
}

let refetchTimer = 0;
function scheduleRefetch() {
  clearTimeout(refetchTimer);
  const id = state.runId;
  refetchTimer = setTimeout(async () => {
    if (!id || state.runId !== id) return;
    try {
      const fresh = await api(`/api/runs/${encodeURIComponent(id)}`);
      if (state.runId !== id || !state.run) return;
      state.run.status = fresh.status;
      state.run.summary = fresh.summary;
      for (const t of fresh.trials ?? []) {
        const cur = state.trialsById.get(t.id);
        if (!cur) {
          state.run.trials.push(t);
          state.trialsById.set(t.id, t);
        } else if (!TERMINAL.has(cur.status) && TERMINAL.has(t.status)) {
          Object.assign(cur, t);
          updateCell(cur);
        }
      }
      renderHeader();
      renderBoard();
    } catch {}
  }, 700);
}

// ---------- stream ----------

function connectStream() {
  const es = new EventSource("/api/stream");
  let dropped = false;
  es.addEventListener("open", () => {
    $("#conn").textContent = "";
    if (dropped) {
      dropped = false;
      resync();
    }
  });
  es.addEventListener("error", () => {
    dropped = true;
    $("#conn").textContent = "Reconnecting to the bench server…";
  });
  const on = (name, fn) =>
    es.addEventListener(name, (e) => {
      let data;
      try {
        data = JSON.parse(e.data);
      } catch {
        return;
      }
      fn(data);
    });
  on("run", onRun);
  on("trial", onTrial);
  on("event", onEvent);
}

async function resync() {
  try {
    state.runs = sortRuns(await api("/api/runs"));
    renderPicker();
    if (state.runId) {
      const run = await api(`/api/runs/${encodeURIComponent(state.runId)}`);
      setRun(run);
      if (state.drawer.trialId)
        openDrawer(state.drawer.trialId, state.drawer.opener, { keepFocus: true });
    }
  } catch {}
}

const sortRuns = (runs) =>
  [...runs].sort((a, b) => String(b.createdAt).localeCompare(String(a.createdAt)));

function onRun(run) {
  if (!run?.id) return;
  const i = state.runs.findIndex((r) => r.id === run.id);
  if (i >= 0) state.runs[i] = { ...state.runs[i], ...run };
  else state.runs.push(run);
  state.runs = sortRuns(state.runs);
  renderPicker();
  if (!state.runId) {
    selectRun(run.id);
    return;
  }
  if (run.id !== state.runId || !state.run) return;
  const { trials, ...head } = run;
  Object.assign(state.run, head);
  if (Array.isArray(run.summary)) clearTimeout(refetchTimer);
  else scheduleRefetch();
  renderHeader();
  renderBoard();
  if (state.drawer.trialId) renderDrawerResult();
}

function onTrial({ runId, trial }) {
  if (!trial?.id) return;
  state.trialMeta.set(trial.id, {
    runId,
    harness: trial.harness,
    task: trial.task,
    trial: trial.trial,
  });
  if (runId !== state.runId || !state.run) return;
  let cur = state.trialsById.get(trial.id);
  if (cur) {
    // replace fields wholesale so a cleared field (e.g. result) does not linger
    for (const k of Object.keys(cur)) if (!(k in trial)) delete cur[k];
    Object.assign(cur, trial);
  } else {
    cur = { ...trial };
    state.run.trials.push(cur);
    state.trialsById.set(cur.id, cur);
  }
  if (TERMINAL.has(cur.status)) state.liveActivity.delete(cur.id);
  if (!updateCell(cur)) renderMatrix();
  renderMatrixNote();
  if (TERMINAL.has(cur.status)) scheduleRefetch();
  if (state.drawer.trialId === cur.id) {
    renderDrawerHeader();
    renderDrawerDiagnostics();
    renderDrawerResult();
    const body = $("#drawer-body");
    if (state.drawer.stick && !state.drawer.loading) body.scrollTop = body.scrollHeight;
  }
}

function onEvent({ runId, trialId, event }) {
  if (!event) return;
  pushFeed({ runId, trialId, event });
  if (runId === state.runId) {
    state.liveActivity.set(trialId, event);
    const t = state.trialsById.get(trialId);
    if (t && !TERMINAL.has(t.status)) {
      const line = document.querySelector(
        `.cell[data-trial-id="${CSS.escape(trialId)}"] .cell-line.live`,
      );
      if (line) line.textContent = describeEvent(event);
    }
  }
  const d = state.drawer;
  if (d.trialId === trialId) {
    if (d.loading) d.buffer.push(event);
    else appendDrawerEvent(event);
  }
}

// ---------- event descriptions ----------

function firstLine(s, n = 140) {
  const line =
    String(s ?? "")
      .split("\n")
      .find((l) => l.trim()) ?? "";
  return line.length > n ? `${line.slice(0, n - 1)}…` : line;
}

function tokenBits(tok, cost) {
  if (!tok && !isNum(cost)) return "";
  const bits = [];
  if (tok) {
    if (isNum(tok.input)) bits.push(`in ${fmtTok(tok.input)}`);
    if (isNum(tok.output)) bits.push(`out ${fmtTok(tok.output)}`);
    if (tok.cacheRead) bits.push(`cache ${fmtTok(tok.cacheRead)}`);
    if (tok.reasoning) bits.push(`reasoning ${fmtTok(tok.reasoning)}`);
  }
  if (isNum(cost)) bits.push(fmtCost(cost));
  return bits.join(" · ");
}

function describeEvent(ev) {
  switch (ev.kind) {
    case "tool_call":
      return `${ev.tool ?? "tool"} ${firstLine(ev.args, 80)}`.trim();
    case "tool_result": {
      const isShellNonZero =
        ev.errorKind !== "harness" && (ev.shellNonZero === true || ev.errorKind === "shell");
      return `${ev.tool ?? "tool"} → ${isShellNonZero ? "exit≠0" : ev.ok === false ? "error" : "ok"}`;
    }
    case "phases":
      return "phase timings";
    case "prompt_breakdown":
      return "prompt breakdown";
    case "text":
      return firstLine(ev.text) || "text";
    case "thinking":
      return "thinking…";
    case "turn":
    case "turn_live":
      return "new turn";
    case "usage":
      return `usage ${tokenBits(ev.tokens, ev.costUsd)}`;
    case "error":
      return `error: ${firstLine(ev.text)}`;
    case "start":
      return "started";
    case "end":
      return "agent finished";
    case "verify":
      return firstLine(ev.text) || "verifying";
    default:
      return ev.kind ?? "event";
  }
}

// ---------- live feed ----------

function feedLabel(item) {
  const meta = state.trialMeta.get(item.trialId) ?? state.trialsById.get(item.trialId);
  return {
    harness: meta?.harness ?? "?",
    task: meta?.task ?? item.trialId,
    trial: meta?.trial,
  };
}

function feedRow(item, fresh) {
  const { harness, task } = feedLabel(item);
  const li = document.createElement("li");
  li.innerHTML = `<button type="button" class="feed-row${fresh ? " fresh" : ""}" data-run-id="${esc(item.runId)}" data-trial-id="${esc(item.trialId)}">
    <span class="t">${esc(fmtClock(item.event.t ?? Date.now()))}</span>
    <span class="h"><span class="swatch" style="--c:${harnessColor(harness)}"></span>${esc(harnessLabel(harness))}</span>
    <span class="task">${esc(task)}</span>
    <span class="what">${esc(describeEvent(item.event))}</span>
  </button>`;
  return li;
}

function pushFeed(item) {
  state.feed.unshift(item);
  if (state.feed.length > FEED_MAX) state.feed.length = FEED_MAX;
  const { harness, task } = feedLabel(item);
  $("#feed-latest").textContent =
    `${fmtClock(item.event.t ?? Date.now())}  ${harnessLabel(harness)} · ${task} · ${describeEvent(item.event)}`;
  if (!state.feedOpen) return;
  const list = $("#feed-list");
  list.prepend(feedRow(item, true));
  while (list.children.length > FEED_DOM_MAX) list.lastElementChild.remove();
}

function toggleFeed() {
  state.feedOpen = !state.feedOpen;
  $("#feed-toggle").setAttribute("aria-expanded", String(state.feedOpen));
  const list = $("#feed-list");
  list.hidden = !state.feedOpen;
  if (state.feedOpen) {
    list.replaceChildren(...state.feed.slice(0, FEED_DOM_MAX).map((it) => feedRow(it, false)));
    if (!state.feed.length)
      list.innerHTML =
        '<li class="muted" style="padding:4px 8px">No activity yet. Events from running trials show up here.</li>';
  }
}

// ---------- drawer ----------

const eventKey = (ev, index) => {
  if (isNum(ev.seq)) return `seq:${ev.seq}`;
  const base = `${ev.t ?? ""}|${ev.kind ?? ""}|${ev.tool ?? ""}|${ev.id ?? ""}|${ev.ok ?? ""}|${String(ev.text ?? ev.args ?? "").length}`;
  return index != null ? `${base}|i:${index}` : base;
};

async function openDrawer(trialId, opener, { keepFocus = false } = {}) {
  const t = state.trialsById.get(trialId);
  if (!t) return;
  const prev = state.drawer.trialId;
  Object.assign(state.drawer, {
    trialId,
    events: [],
    keys: new Set(),
    loading: true,
    buffer: [],
    stick: true,
    opener: opener ?? state.drawer.opener,
    phases: t.result?.phases ?? null,
    promptBreakdown: t.result?.promptBreakdown ?? null,
  });
  if (prev && prev !== trialId) {
    const p = state.trialsById.get(prev);
    if (p) updateCell(p);
  }
  updateCell(t);
  $("#drawer").hidden = false;
  document.body.classList.add("drawer-open");
  $("#jump-latest").hidden = true;
  renderDrawerHeader();
  $("#drawer-prompt-text").textContent = taskInfo(t.task)?.prompt ?? "(prompt not in config)";
  renderDrawerDiagnostics();
  $("#timeline").innerHTML = '<li class="muted" style="padding:4px 0">Loading events…</li>';
  renderDrawerResult();
  if (!keepFocus) $("#drawer-close").focus();
  try {
    const evs = await api(
      `/api/runs/${encodeURIComponent(state.runId)}/trials/${encodeURIComponent(trialId)}/events`,
    );
    if (state.drawer.trialId !== trialId) return;
    state.drawer.loading = false;
    resetTimeline();
    const initial = Array.isArray(evs) ? evs : [];
    state.drawer.ctx.hasAuthTurn = initial.some((e) => e.kind === "turn");
    for (let i = 0; i < initial.length; i++)
      appendDrawerEvent(initial[i], { quiet: true, index: i });
    for (const ev of state.drawer.buffer) appendDrawerEvent(ev, { quiet: true });
    state.drawer.buffer = [];
    renderDrawerHeader();
    renderDrawerDiagnostics();
    renderDrawerResult();
    const body = $("#drawer-body");
    if (TERMINAL.has(state.trialsById.get(trialId)?.status)) body.scrollTop = 0;
    else body.scrollTop = body.scrollHeight;
  } catch (err) {
    if (state.drawer.trialId !== trialId) return;
    state.drawer.loading = false;
    $("#timeline").innerHTML =
      `<li class="result-error">Couldn't load events: ${esc(err.message || err)}</li>`;
  }
}

function closeDrawer(returnFocus = true) {
  const id = state.drawer.trialId;
  if (!id) return;
  const opener = state.drawer.opener;
  state.drawer.trialId = null;
  $("#drawer").hidden = true;
  document.body.classList.remove("drawer-open");
  const t = state.trialsById.get(id);
  if (t) updateCell(t);
  if (returnFocus) {
    const cell = document.querySelector(`.cell[data-trial-id="${CSS.escape(id)}"]`);
    (cell ?? (opener?.isConnected ? opener : null) ?? $("#main")).focus();
  }
}

function liveMetrics(events) {
  const m = {
    turns: 0,
    toolCalls: 0,
    toolErrors: 0,
    cost: 0,
    input: 0,
    output: 0,
    cacheRead: 0,
    any: false,
  };
  const turnKind = events.some((ev) => ev.kind === "turn") ? "turn" : "turn_live";
  for (const ev of events) {
    if (ev.kind === turnKind) m.turns++;
    if (ev.kind === "tool_call") m.toolCalls++;
    if (ev.kind === "tool_result" && ev.ok === false) m.toolErrors++;
    if (ev.kind === "turn_live" && turnKind !== "turn_live") continue;
    if (ev.tokens) {
      m.input += ev.tokens.input ?? 0;
      m.output += ev.tokens.output ?? 0;
      m.cacheRead += ev.tokens.cacheRead ?? 0;
      m.any = true;
    }
    const c = isNum(ev.costUsd) ? ev.costUsd : ev.reportedCostUsd;
    if (isNum(c)) m.cost += c;
  }
  return m;
}

function renderDrawerHeader() {
  const t = state.trialsById.get(state.drawer.trialId);
  if (!t) return;
  $("#drawer-title").textContent = `${harnessLabel(t.harness)} · ${taskTitle(t.task)}`;
  const trials = state.run?.config?.trials ?? 1;
  $("#drawer-sub").innerHTML =
    `${statusPill(t.status)}<span class="swatch" style="--c:${harnessColor(t.harness)}"></span><span>${esc(harnessLabel(t.harness))}</span><code>${esc(t.task)}</code>${trials > 1 ? `<span>trial ${t.trial} of ${trials}</span>` : ""}`;
  const r = t.result;
  const start = t.startedAt ? new Date(t.startedAt).getTime() : null;
  const running = !TERMINAL.has(t.status) && start;
  let stats;
  if (r) {
    const callVal =
      isNum(r.innerToolCalls) && r.innerToolCalls !== r.toolCalls
        ? `${r.toolCalls} (${r.innerToolCalls})`
        : (r.toolCalls ?? "—");
    const errStat = isNum(r.harnessErrors)
      ? [
          "Harness err",
          isNum(r.shellNonZero) && r.shellNonZero > 0
            ? `${r.harnessErrors} (${r.shellNonZero} ≠0)`
            : r.harnessErrors,
        ]
      : ["Tool errors", r.toolErrors ?? "—"];
    stats = [
      ["Wall", fmtMs(r.wallMs)],
      ["Cost", fmtCost(r.costUsd)],
      ["Turns", r.turns ?? "—"],
      ["Tool calls", callVal],
      errStat,
      ["Input", fmtTok(r.tokens?.input)],
      ["Output", fmtTok(r.tokens?.output)],
      ["Cache read", fmtTok(r.tokens?.cacheRead)],
    ];
    if (isNum(r.turn1PromptTokens)) stats.push(["Turn-1 tok", fmtTok(r.turn1PromptTokens)]);
    if (isNum(r.cacheHitRate)) stats.push(["Cache hit", fmtPct(r.cacheHitRate)]);
    if (r.metric && typeof r.metric.name === "string" && isNum(r.metric.value)) {
      stats.push([r.metric.name, fmtScore(r.metric.value)]);
      if (isNum(r.score) && Math.abs(r.score - r.metric.value) > 1e-9) {
        stats.push(["Score", fmtScore(r.score)]);
      }
    } else if (isNum(r.score)) {
      stats.push(["Score", fmtScore(r.score)]);
    }
  } else {
    const m = liveMetrics(state.drawer.events);
    stats = [
      ["Wall", running ? fmtMs(Date.now() - start) : "—", running ? start : null],
      ["Cost", m.cost ? fmtCost(m.cost) : "—"],
      ["Turns", m.turns || "—"],
      ["Tool calls", m.toolCalls || "—"],
      ["Tool errors", m.toolCalls ? m.toolErrors : "—"],
      ["Input", m.any ? fmtTok(m.input) : "—"],
      ["Output", m.any ? fmtTok(m.output) : "—"],
      ["Cache read", m.any ? fmtTok(m.cacheRead) : "—"],
    ];
  }
  $("#drawer-metrics").innerHTML = stats
    .map(
      ([k, v, since]) =>
        `<div class="stat"><span class="k">${esc(k)}</span><span class="v"${since ? ` data-since="${since}"` : ""}>${esc(v)}</span></div>`,
    )
    .join("");
}

function renderDrawerDiagnostics() {
  const box = $("#drawer-diagnostics");
  const body = $("#drawer-diagnostics-body");
  if (!box || !body) return;
  const t = state.trialsById.get(state.drawer.trialId);
  const r = t?.result;
  const phases = r?.phases ?? state.drawer.phases;
  const pb = r?.promptBreakdown ?? state.drawer.promptBreakdown;
  const hasSummaryMeta = isNum(r?.turn1PromptTokens) || isNum(r?.cacheHitRate);
  if (!phases && !pb && !hasSummaryMeta) {
    box.hidden = true;
    body.innerHTML = "";
    return;
  }
  const parts = [];
  if (phases && typeof phases === "object") {
    const phaseEntries = [
      ["Bootstrap", phases.bootstrapMs],
      ["Pre-LLM", phases.preLlmMs],
      ["Turn 1", phases.firstTurnMs],
      ["Model", phases.modelMs],
      ["Tools", phases.toolMs],
      ["Final turn", phases.finalTurnMs],
      ["Teardown", phases.teardownMs],
    ].filter(([, v]) => isNum(v));
    if (phaseEntries.length) {
      parts.push(
        `<div class="diag-section"><h4>Phase timing</h4><div class="diag-grid">${phaseEntries
          .map(
            ([k, v]) =>
              `<div class="stat"><span class="k">${esc(k)}</span><span class="v">${esc(fmtMs(v))}</span></div>`,
          )
          .join("")}</div></div>`,
      );
    }
  }
  if (pb && typeof pb === "object") {
    const overview = [
      ["System", fmtChars(pb.systemChars)],
      ["Tools", `${pb.toolCount ?? "—"} · ${fmtChars(pb.toolsChars)}`],
      ["Total", fmtChars(pb.totalChars)],
      ...(isNum(r?.turn1PromptTokens) ? [["Turn-1 tok", fmtTok(r.turn1PromptTokens)]] : []),
      ...(isNum(r?.cacheHitRate) ? [["Cache hit (T2+)", fmtPct(r.cacheHitRate)]] : []),
    ];
    let html = `<div class="diag-section"><h4>Turn-1 prefix &amp; schemas</h4><div class="diag-grid">${overview
      .map(
        ([k, v]) =>
          `<div class="stat"><span class="k">${esc(k)}</span><span class="v">${esc(v)}</span></div>`,
      )
      .join("")}</div>`;
    if (Array.isArray(pb.sections) && pb.sections.length) {
      html += `<table class="diag-table" style="margin-top:6px"><tbody>${pb.sections
        .map(
          (s) =>
            `<tr><td><code>${esc(s.name)}</code></td><td class="n">${esc(fmtChars(s.chars))}</td></tr>`,
        )
        .join("")}</tbody></table>`;
    }
    if (Array.isArray(pb.tools) && pb.tools.length) {
      html += `<table class="diag-table" style="margin-top:6px"><tbody>${pb.tools
        .map(
          (x) =>
            `<tr><td><code>${esc(x.name)}</code></td><td class="n">${esc(fmtChars(x.chars))}</td></tr>`,
        )
        .join("")}</tbody></table>`;
    }
    html += "</div>";
    parts.push(html);
  } else if (hasSummaryMeta) {
    const meta = [
      ...(isNum(r?.turn1PromptTokens) ? [["Turn-1 prompt", fmtTok(r.turn1PromptTokens)]] : []),
      ...(isNum(r?.cacheHitRate) ? [["Cache hit (T2+)", fmtPct(r.cacheHitRate)]] : []),
    ];
    parts.push(
      `<div class="diag-section"><h4>Prompt &amp; cache</h4><div class="diag-grid">${meta
        .map(
          ([k, v]) =>
            `<div class="stat"><span class="k">${esc(k)}</span><span class="v">${esc(v)}</span></div>`,
        )
        .join("")}</div></div>`,
    );
  }
  box.hidden = parts.length === 0;
  body.innerHTML = parts.join("");
}

function renderDrawerResult() {
  const t = state.trialsById.get(state.drawer.trialId);
  const box = $("#drawer-result");
  if (!t) return;
  if (!TERMINAL.has(t.status)) {
    const label =
      t.status === "queued"
        ? "Waiting for a free slot"
        : t.status === "verifying"
          ? "Running checks"
          : "Working";
    box.innerHTML = `<div class="live-tail">${icon(t.status === "queued" ? "queued" : "spinner")}${esc(label)}</div>`;
    return;
  }
  const r = t.result;
  if (!r) {
    box.innerHTML =
      t.status === "cancelled"
        ? '<div class="result-block muted">Cancelled before it finished.</div>'
        : "";
    return;
  }
  const parts = [];
  if (r.error)
    parts.push(
      `<div class="result-block"><h3>Error</h3><div class="result-error">${esc(r.error)}</div></div>`,
    );
  parts.push(
    `<div class="result-block"><h3>Verify output ${r.pass ? statusPill("passed") : statusPill("failed")}</h3>${r.verifyLog ? `<pre>${esc(r.verifyLog)}</pre>` : '<div class="muted">No verify output.</div>'}</div>`,
  );
  parts.push(
    `<div class="result-block"><h3>Final answer</h3>${r.finalText ? `<pre class="answer">${esc(r.finalText)}</pre>` : '<div class="muted">No final answer.</div>'}</div>`,
  );
  if (isNum(r.exitCode))
    parts.push(`<div class="result-block muted">Exit code ${esc(r.exitCode)}</div>`);
  box.innerHTML = parts.join("");
}

function resetTimeline() {
  $("#timeline").innerHTML = "";
  const t = state.trialsById.get(state.drawer.trialId);
  state.drawer.ctx = {
    t0: t?.startedAt ? new Date(t.startedAt).getTime() : null,
    turn: 0,
    openCalls: [],
    hasAuthTurn: false,
    liveTurnNodes: [],
  };
}

function appendDrawerEvent(ev, { quiet = false, index = null } = {}) {
  const d = state.drawer;
  if (ev.kind === "phases" && ev.phases) {
    d.phases = ev.phases;
    if (!quiet) renderDrawerDiagnostics();
    return;
  }
  if (ev.kind === "prompt_breakdown" && ev.promptBreakdown) {
    d.promptBreakdown = ev.promptBreakdown;
    if (!quiet) renderDrawerDiagnostics();
    return;
  }
  const key = eventKey(ev, index);
  if (d.keys.has(key)) return;
  d.keys.add(key);
  d.events.push(ev);
  if (!d.ctx) resetTimeline();
  const ctx = d.ctx;
  if (ctx.t0 == null && isNum(ev.t)) ctx.t0 = ev.t;
  const list = $("#timeline");
  const offset = isNum(ev.t) && ctx.t0 != null ? `+${fmtMs(ev.t - ctx.t0)}` : "";
  const row = (cls, ico, body) => {
    const li = document.createElement("li");
    li.className = `ev ${cls}`;
    li.innerHTML = `<span class="t">${esc(offset)}</span>${ico}<div class="ev-body">${body}</div>`;
    return li;
  };

  let li = null;
  switch (ev.kind) {
    case "tool_call": {
      li = row(
        "ev-kind-tool",
        icon("tool"),
        `<div class="ev-tool"><span class="tool-name">${esc(ev.tool ?? "tool")}</span><span class="tool-args" title="${esc(ev.args ?? "")}">${esc(ev.args ?? "")}</span><span class="res res-pending">…</span></div>`,
      );
      li.dataset.tool = ev.tool ?? "";
      if (ev.id != null) li.dataset.callId = String(ev.id);
      ctx.openCalls.push(li);
      break;
    }
    case "tool_result": {
      const callId = ev.id != null ? String(ev.id) : null;
      let idx = callId ? ctx.openCalls.findLastIndex((el) => el.dataset.callId === callId) : -1;
      if (idx < 0)
        idx = ctx.openCalls.findLastIndex((el) => !ev.tool || el.dataset.tool === ev.tool);
      const isShellNonZero =
        ev.errorKind !== "harness" && (ev.shellNonZero === true || ev.errorKind === "shell");
      const ok = ev.ok !== false && !isShellNonZero;
      const badge = isShellNonZero
        ? `<span class="res res-warn">${icon("alert")}exit ≠ 0</span>`
        : `<span class="res ${ok ? "res-ok" : "res-err"}">${icon(ok ? "check" : "x")}${ok ? "ok" : "error"}</span>`;
      const text = ev.text
        ? `<div class="res-text${ok ? "" : " err"}">${esc(String(ev.text).slice(0, 600))}</div>`
        : "";
      if (idx >= 0) {
        const call = ctx.openCalls.splice(idx, 1)[0];
        call.querySelector(".res").outerHTML = badge;
        if (text) call.querySelector(".ev-body").insertAdjacentHTML("beforeend", text);
      } else {
        li = row(
          "ev-kind-tool",
          icon("tool"),
          `<div class="ev-tool"><span class="tool-name">${esc(ev.tool ?? "tool")}</span><span class="tool-args">result</span>${badge}</div>${text}`,
        );
      }
      break;
    }
    case "text":
      li = row("ev-kind-text", icon("text"), `<div class="ev-text">${esc(ev.text)}</div>`);
      break;
    case "thinking":
      li = row(
        "ev-kind-thinking",
        icon("thinking"),
        `<details class="thinking"><summary>Thinking · ${esc(firstLine(ev.text, 90))}</summary><pre>${esc(ev.text)}</pre></details>`,
      );
      break;
    case "turn_live": {
      if (ctx.hasAuthTurn) break;
      ctx.turn++;
      li = document.createElement("li");
      li.className = "ev-turn";
      const bits = tokenBits(ev.tokens, ev.costUsd ?? ev.reportedCostUsd);
      li.innerHTML = `<span class="lbl">Turn ${ctx.turn}</span><span>${esc(offset)}</span>${bits ? `<span>${esc(bits)}</span>` : ""}`;
      ctx.liveTurnNodes.push(li);
      break;
    }
    case "turn": {
      if (!ctx.hasAuthTurn) {
        ctx.hasAuthTurn = true;
        if (ctx.liveTurnNodes.length) {
          for (const node of ctx.liveTurnNodes) node.remove();
          ctx.liveTurnNodes = [];
          ctx.turn = 0;
        }
      }
      ctx.turn++;
      li = document.createElement("li");
      li.className = "ev-turn";
      const bits = tokenBits(ev.tokens, ev.costUsd ?? ev.reportedCostUsd);
      li.innerHTML = `<span class="lbl">Turn ${ctx.turn}</span><span>${esc(offset)}</span>${bits ? `<span>${esc(bits)}</span>` : ""}`;
      break;
    }
    case "usage":
      li = row("ev-usage", icon("usage"), esc(tokenBits(ev.tokens, ev.costUsd) || "usage"));
      break;
    case "error":
      li = row("ev-error", icon("alert"), `<div class="ev-text">${esc(ev.text || "Error")}</div>`);
      break;
    case "start":
      li = row("ev-marker", icon("start"), `Started${ev.text ? ` · ${esc(ev.text)}` : ""}`);
      break;
    case "end":
      li = row("ev-marker", icon("end"), `Agent finished${ev.text ? ` · ${esc(ev.text)}` : ""}`);
      break;
    case "verify":
      li = row(
        `ev-verify ev-marker ${ev.ok === false ? "bad" : ev.ok === true ? "ok" : ""}`,
        icon(ev.ok === false ? "x" : ev.ok === true ? "check" : "spinner"),
        esc(ev.text || "Verifying"),
      );
      break;
    default:
      li = row(
        "ev-marker",
        icon("text"),
        esc(`${ev.kind ?? "event"}${ev.text ? ` · ${ev.text}` : ""}`),
      );
  }
  if (li) list.append(li);
  if (quiet) return;
  const t = state.trialsById.get(d.trialId);
  if (t && !t.result) renderDrawerHeader();
  const body = $("#drawer-body");
  if (d.stick) body.scrollTop = body.scrollHeight;
  else $("#jump-latest").hidden = false;
}

// ---------- new run dialog ----------

function openDialog() {
  if (!state.config) return;
  const cfg = state.config;
  const rawTier = state.lastForm?.tier ?? state.formTier ?? "1";
  const defaultTier = String(rawTier).toLowerCase() === "kaggle" ? "3" : String(rawTier);
  const defaultTasks = cfg.tasks
    .filter((t) => defaultTier === "all" || String(t.tier ?? 1) === String(defaultTier))
    .map((t) => t.id);
  const f = state.lastForm ?? { ...cfg.defaults, tier: defaultTier, tasks: defaultTasks };
  state.formTier = String(f.tier ?? "1");
  const harnessSel = new Set(f.harnesses ?? []);
  const taskSel = new Set(f.tasks ?? defaultTasks);

  $("#form-harnesses").innerHTML = cfg.harnesses
    .map((h) => {
      const dis = !h.available;
      return `<label class="check${dis ? " disabled" : ""}">
        <input type="checkbox" name="harness" value="${esc(h.id)}"${!dis && harnessSel.has(h.id) ? " checked" : ""}${dis ? " disabled" : ""} />
        <span class="swatch" style="--c:${harnessColor(h.id)};margin-top:5px"></span>
        <span class="check-main">
          <span class="check-title">${esc(h.label)}${h.version ? `<span class="ver">${esc(h.version)}</span>` : ""}</span>
          ${dis ? `<span class="check-desc reason">${esc(h.unavailableReason || "Unavailable")}</span>` : h.description ? `<span class="check-desc">${esc(h.description)}</span>` : ""}
        </span>
      </label>`;
    })
    .join("");

  const groups = new Map();
  for (const t of cfg.tasks) {
    const c = t.category || "other";
    if (!groups.has(c)) groups.set(c, []);
    groups.get(c).push(t);
  }
  $("#form-tasks").innerHTML = [...groups.entries()]
    .map(
      ([cat, ts]) => `<div class="task-cat" role="group" aria-label="${esc(cat)} tasks">
        <label class="task-cat-head check"><input type="checkbox" data-cat-toggle="${esc(cat)}" />${esc(cat)} <span>${ts.length}</span></label>
        ${ts
          .map(
            (t) =>
              `<label class="check" title="${esc(t.prompt)}"><input type="checkbox" name="task" value="${esc(t.id)}" data-cat="${esc(cat)}" data-tier="${esc(t.tier ?? 1)}"${taskSel.has(t.id) ? " checked" : ""} /><span class="check-main"><span class="check-title">${esc(t.title)}${tierBadge(t.tier, t.source)}</span></span></label>`,
          )
          .join("")}
      </div>`,
    )
    .join("");

  $("#model-list").innerHTML = (cfg.models ?? [])
    .map((m) => `<option value="${esc(m)}"></option>`)
    .join("");
  $("#f-model").value = f.model ?? "";
  $("#f-thinking").value = f.thinking ?? "medium";
  $("#f-trials").value = f.trials ?? 1;
  $("#f-concurrency").value = f.concurrency ?? 3;
  $("#form-error").textContent = "";
  $("#form-start").disabled = false;
  $("#form-start").textContent = "Start run";
  syncForm();
  $("#dialog").showModal();
}

const clampInt = (v, lo, hi) => Math.min(hi, Math.max(lo, Math.round(Number(v) || lo)));

function readForm() {
  const form = $("#run-form");
  const tasks = [...form.querySelectorAll('input[name="task"]:checked')].map((i) => i.value);
  return {
    harnesses: [...form.querySelectorAll('input[name="harness"]:checked')].map((i) => i.value),
    tasks,
    tier: state.formTier,
    model: $("#f-model").value.trim(),
    thinking: $("#f-thinking").value,
    trials: clampInt($("#f-trials").value, 1, 5),
    concurrency: clampInt($("#f-concurrency").value, 1, 6),
  };
}

function applyTierSelection(tier) {
  state.formTier = String(tier);
  const form = $("#run-form");
  for (const b of form.querySelectorAll('input[name="task"]')) {
    b.checked = tier === "all" || b.dataset.tier === String(tier);
  }
  syncForm();
}

function syncForm() {
  const form = $("#run-form");
  const allBoxes = [...form.querySelectorAll('input[name="task"]')];
  const matchesTier = (tier) =>
    allBoxes.length > 0 &&
    allBoxes.every((b) => b.checked === (tier === "all" || b.dataset.tier === String(tier)));
  let matched = null;
  for (const btn of form.querySelectorAll(".tier-tabs [data-tier]")) {
    const t = btn.dataset.tier;
    const active = matchesTier(t);
    btn.setAttribute("aria-pressed", String(active));
    if (active) matched = t;
  }
  state.formTier = matched ?? "custom";
  for (const toggle of form.querySelectorAll("[data-cat-toggle]")) {
    const boxes = [
      ...form.querySelectorAll(`input[data-cat="${CSS.escape(toggle.dataset.catToggle)}"]`),
    ];
    const on = boxes.filter((b) => b.checked).length;
    toggle.checked = on === boxes.length;
    toggle.indeterminate = on > 0 && on < boxes.length;
  }
  const f = readForm();
  const total = f.tasks.length * f.harnesses.length * f.trials;
  $("#task-count").textContent = `${f.tasks.length} of ${state.config.tasks.length} selected`;
  $("#form-summary").textContent =
    `${f.tasks.length} tasks × ${f.harnesses.length} harnesses × ${f.trials} = ${total} trials`;
  $("#form-start").disabled = total === 0 || !f.model;
}

async function submitForm(e) {
  e.preventDefault();
  const body = readForm();
  if (!body.harnesses.length || !body.tasks.length || !body.model) {
    $("#form-error").textContent = !body.model
      ? "Enter a model."
      : "Pick at least one harness and one task.";
    return;
  }
  const btn = $("#form-start");
  btn.disabled = true;
  btn.textContent = "Starting…";
  $("#form-error").textContent = "";
  try {
    const { id } = await api("/api/runs", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    state.lastForm = body;
    $("#dialog").close();
    if (!state.runs.some((r) => r.id === id)) {
      state.runs = sortRuns([
        ...state.runs,
        { id, createdAt: new Date().toISOString(), status: "running", config: body },
      ]);
    }
    await selectRun(id);
  } catch (err) {
    $("#form-error").textContent = `Couldn't start: ${err.message || err}`;
    btn.disabled = false;
    btn.textContent = "Start run";
  }
}

// ---------- tooltip ----------

function showTip(el) {
  const tip = $("#tooltip");
  tip.replaceChildren();
  const v = document.createElement("div");
  v.className = "tv";
  v.textContent = el.dataset.tipValue;
  const l = document.createElement("div");
  l.className = "tl";
  const key = document.createElement("span");
  key.className = "key";
  key.style.setProperty("--c", el.dataset.tipColor || "var(--text-tertiary)");
  l.append(key, document.createTextNode(el.dataset.tipLabel || ""));
  tip.append(v, l);
  tip.hidden = false;
  const r = (el.querySelector(".bar") ?? el).getBoundingClientRect();
  const tr = tip.getBoundingClientRect();
  let x = r.right + 8;
  if (x + tr.width > innerWidth - 8) x = Math.max(8, r.right - tr.width);
  let y = r.top + r.height / 2 - tr.height / 2;
  if (y < 60) y = r.bottom + 6;
  tip.style.left = `${Math.round(x)}px`;
  tip.style.top = `${Math.round(y)}px`;
}
const hideTip = () => ($("#tooltip").hidden = true);

// ---------- wiring ----------

function bindStatic() {
  $("#new-run").addEventListener("click", openDialog);
  $("#run-select").addEventListener("change", (e) => selectRun(e.target.value));
  $("#cancel-run").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    if (!state.runId) return;
    btn.disabled = true;
    btn.textContent = "Cancelling…";
    try {
      await api(`/api/runs/${encodeURIComponent(state.runId)}/cancel`, { method: "POST" });
    } catch (err) {
      btn.disabled = false;
      btn.textContent = "Cancel run";
      $("#conn").textContent = `Cancel failed: ${err.message || err}`;
    }
  });
  $("#feed-toggle").addEventListener("click", toggleFeed);
  $("#drawer-close").addEventListener("click", () => closeDrawer());
  $("#jump-latest").addEventListener("click", () => {
    const body = $("#drawer-body");
    state.drawer.stick = true;
    body.scrollTop = body.scrollHeight;
    $("#jump-latest").hidden = true;
  });
  $("#drawer-body").addEventListener("scroll", (e) => {
    const b = e.currentTarget;
    state.drawer.stick = b.scrollTop + b.clientHeight >= b.scrollHeight - 24;
    if (state.drawer.stick) $("#jump-latest").hidden = true;
  });

  const form = $("#run-form");
  form.addEventListener("submit", submitForm);
  form.addEventListener("input", syncForm);
  form.addEventListener("change", (e) => {
    const cat = e.target.dataset?.catToggle;
    if (cat != null) {
      for (const b of form.querySelectorAll(`input[data-cat="${CSS.escape(cat)}"]`))
        b.checked = e.target.checked;
    }
    syncForm();
  });

  document.addEventListener("click", (e) => {
    const tierBtn = e.target.closest(".tier-tabs [data-tier]");
    if (tierBtn) {
      applyTierSelection(tierBtn.dataset.tier);
      return;
    }
    const act = e.target.closest("[data-action]")?.dataset.action;
    if (act === "new-run") openDialog();
    else if (act === "close-dialog") $("#dialog").close();
    else if (act === "reload-run") selectRun(state.runId);
    else if (act === "tasks-all" || act === "tasks-none") {
      for (const b of form.querySelectorAll('input[name="task"]')) b.checked = act === "tasks-all";
      syncForm();
    }
    const cell = e.target.closest(".cell[data-trial-id]");
    if (cell) {
      const id = cell.dataset.trialId;
      if (state.drawer.trialId === id) closeDrawer();
      else openDrawer(id, cell);
      return;
    }
    const fr = e.target.closest(".feed-row");
    if (fr) {
      const { runId, trialId } = fr.dataset;
      (async () => {
        if (runId !== state.runId) await selectRun(runId);
        openDrawer(trialId, fr);
      })();
    }
  });

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !$("#dialog").open && state.drawer.trialId) {
      e.preventDefault();
      closeDrawer();
    }
  });

  document.addEventListener("pointerover", (e) => {
    const el = e.target.closest?.("[data-tip-value]");
    if (el) showTip(el);
    else hideTip();
  });
  document.addEventListener("focusin", (e) => {
    const el = e.target.closest?.("[data-tip-value]");
    if (el) showTip(el);
    else hideTip();
  });
  document.addEventListener("focusout", hideTip);
  $("#main").addEventListener("scroll", hideTip, { passive: true });

  setInterval(() => {
    const now = Date.now();
    for (const el of document.querySelectorAll("[data-since]"))
      el.textContent = fmtMs(now - Number(el.dataset.since));
  }, 1000);
}

async function init() {
  bindStatic();
  connectStream();
  try {
    const [config, runs] = await Promise.all([api("/api/config"), api("/api/runs")]);
    state.config = config;
    state.runs = sortRuns(Array.isArray(runs) ? runs : []);
  } catch (err) {
    showEmpty("Can't reach the bench server", String(err.message || err), "Reload", "reload-page");
    $("#empty button").onclick = () => location.reload();
    return;
  }
  renderPicker();
  const fromHash = decodeURIComponent(location.hash.slice(1));
  const initial = state.runs.find((r) => r.id === fromHash)?.id ?? state.runs[0]?.id;
  await selectRun(initial);
}

init();
