import assert from "node:assert/strict";
import test from "node:test";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import * as api from "../dist/parity-test-api.js";

const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const question = { question: "Which report should I prepare?", header: "Report", options: [{ label: "Summary", description: "A short report" }, { label: "Details", description: "The full report" }], multiSelect: false };
function fixture(t, { publish, raised, waiting } = {}) {
  const prompts = [], resolutions = [], attention = new Set();
  const questions = api.createDaemonQuestions({ raised(prompt) { attention.add(prompt.promptId); raised?.(prompt); },
    resolved(id, outcome) { attention.delete(id); resolutions.push({ id, outcome }); } });
  t.after(() => questions.shutdown());
  const bind = (streamId = "stream-fixture", deviceId = "device-fixture", abort = new AbortController()) => {
    const controller = api.createRemoteChatGenerationOwner({ deviceId, streamId, publish() {} });
    const binding = questions.bind({ streamId, owner: controller.owner, signal: abort.signal, waiting, publish(prompt) { prompts.push(prompt); publish?.(prompt, controller.owner); } });
    const tools = []; binding.extension.factory({ registerTool: tool => tools.push(tool) });
    return { ...controller, abort, binding, tool: tools.find(tool => tool.name === "ask_user_question") };
  };
  return { questions, prompts, resolutions, attention, bind };
}

test("daemon questions preserve the shared single, multi, custom, skipped and cancelled results", async (t) => {
  const f = fixture(t), owner = f.bind();
  const variants = [
    { input: question, answer: { questionIndex: 0, kind: "option", answer: "Details" }, kind: "option", answers: ["Details"], text: /Details/u },
    { input: { ...question, options: [question.options[0], { label: "Details 🧭 (Recommended)", description: "Keep the raw label" }] }, answer: { questionIndex: 0, kind: "option", answer: "Details 🧭 (Recommended)" }, kind: "option", answers: ["Details 🧭"], text: /Details 🧭 \(Recommended\)/u },
    { input: { ...question, multiSelect: true }, answer: { questionIndex: 0, kind: "multi", selected: ["Summary", "Details"] }, kind: "multi", answers: ["Summary", "Details"], text: /Summary.*Details/u },
    { input: question, answer: { questionIndex: 0, kind: "custom", answer: "  Focus on costs  " }, kind: "custom", answers: ["Focus on costs"], text: /Focus on costs/u },
    { input: question, kind: "skipped", answers: [], text: /[Ss]kipped/u },
    { input: question, cancelled: true, kind: "skipped", answers: [], text: /closed the questionnaire/u },
  ];
  for (const [index, variant] of variants.entries()) {
    const pending = owner.tool.execute(`tool-${index}`, { questions: [variant.input] });
    const prompt = f.prompts.at(-1);
    assert.equal(f.questions.answer(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [] }, "foreign-owner"), false);
    assert.equal(f.questions.answer(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Invented" }] }, owner.owner.documentId), false);
    if (variant.answer?.answer === "Details 🧭 (Recommended)") assert.equal(f.questions.answer(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Details 🧭" }] }, owner.owner.documentId), false, "presentation labels cannot replace raw option identity");
    const response = { version: 1, promptId: prompt.promptId, cancelled: variant.cancelled === true, answers: variant.answer ? [variant.answer] : [] };
    assert.equal(f.questions.answer(prompt.promptId, response, owner.owner.documentId), true);
    assert.equal(f.questions.answer(prompt.promptId, response, owner.owner.documentId), false, "settlement is one-shot");
    const result = await pending;
    assert.match(result.content[0].text, variant.text);
    assert.equal(result.details.outcome, variant.cancelled ? "dismissed" : "answered");
    assert.equal(result.details.items[0].kind, variant.kind);
    assert.deepEqual(result.details.items[0].answers, variant.answers);
    assert.equal(f.attention.size, 0);
  }
  assert.equal(f.resolutions.length, 6);
  owner.binding.release();
});

test("daemon question deadlines use the shared Remote minimum and default cap", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 1_700_000_000_000 });
  const f = fixture(t), short = f.bind("short"), normal = f.bind("normal");
  const requested = short.tool.execute("short-call", { questions: [question], timeoutSeconds: 1 });
  const defaulted = normal.tool.execute("default-call", { questions: [question] });
  assert.equal(Date.parse(f.prompts[0].expiresAt), 1_700_000_030_000);
  assert.equal(Date.parse(f.prompts[1].expiresAt), 1_700_000_300_000);
  t.mock.timers.tick(30_000);
  const result = await requested;
  assert.match(result.content[0].text, /No answer was received before the question expired/u);
  assert.equal(result.details.outcome, "expired");
  assert.equal(f.attention.size, 1);
  assert.equal(f.questions.answer(f.prompts[0].promptId, { version: 1, promptId: f.prompts[0].promptId, cancelled: false, answers: [] }, short.owner.documentId), true, "the original owner gets the shared expired outcome");
  t.mock.timers.tick(270_000);
  assert.equal((await defaulted).details.outcome, "expired");
  assert.deepEqual(f.resolutions.map(result => result.outcome), ["expired", "expired"]);
  short.binding.release(); normal.binding.release();
});

test("question owner invalidation, Stop, replacement and shutdown cannot retain stale authority", async (t) => {
  const f = fixture(t), old = f.bind("reused");
  assert.throws(() => f.bind("reused", "foreign-device"), /owner is unavailable/u);
  const pending = old.tool.execute("old", { questions: [question] });
  const oldPrompt = f.prompts.at(-1);
  old.invalidate();
  assert.equal((await pending).details, null, "an invalidated owner cannot produce a dismissed transcript recap");
  assert.equal(f.questions.answerAsHost(oldPrompt.promptId, { version: 1, promptId: oldPrompt.promptId, cancelled: false, answers: [] }), "rejected");
  old.binding.release();
  const current = f.bind("reused", "replacement-device");
  const replacement = current.tool.execute("new", { questions: [question] });
  const prompt = f.prompts.at(-1);
  old.binding.release();
  assert.equal(f.questions.answer(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [] }, old.owner.documentId), false);
  assert.equal(f.questions.answerAsHost(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Details" }] }), "answered");
  assert.equal((await replacement).details.items[0].answers[0], "Details");
  const stopped = current.tool.execute("stopped", { questions: [question] });
  f.questions.detachStream("reused"); current.abort.abort();
  assert.equal((await stopped).details, null);
  current.binding.release();
  const final = f.bind("shutdown");
  const shuttingDown = final.tool.execute("shutdown", { questions: [question] });
  f.questions.shutdown();
  assert.equal((await shuttingDown).details, null);
  assert.equal(f.attention.size, 0);
  assert.equal(f.resolutions.length, 4, "each published question settles once");
  assert.throws(() => f.bind("after-shutdown"), /owner is unavailable/u);
});

test("failed and re-entrant question publication withdraw attention once", async (t) => {
  const failed = fixture(t, { publish() { throw new Error("cannot deliver"); } }), owner = failed.bind();
  assert.match((await owner.tool.execute("failed", { questions: [question] })).content[0].text, /closed the questionnaire/u);
  assert.equal(failed.attention.size, 0);
  assert.deepEqual(failed.resolutions.map(result => result.outcome), ["cancelled"]);
  const partiallyRaised = fixture(t, { raised() { throw new Error("attention callback failed after raising"); } }), partialOwner = partiallyRaised.bind();
  await partialOwner.tool.execute("partially-raised", { questions: [question] });
  assert.equal(partiallyRaised.attention.size, 0);
  assert.deepEqual(partiallyRaised.resolutions.map(result => result.outcome), ["cancelled"]);
  const reentrant = fixture(t, { publish(prompt, owner) { assert.equal(reentrant.questions.answer(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Summary" }] }, owner.documentId), true); } });
  const current = reentrant.bind();
  assert.equal((await current.tool.execute("reentrant", { questions: [question] })).details.items[0].answers[0], "Summary");
  assert.equal(reentrant.attention.size, 0);
  assert.deepEqual(reentrant.resolutions.map(result => result.outcome), ["answered"]);
});

test("the daemon retains its five-minute active budget when no question waits", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 0 });
  const abort = new AbortController(); let stops = 0;
  const budget = api.createDaemonGenerationBudget(() => { stops++; abort.abort(); }, abort.signal, () => Date.now());
  t.after(() => budget.dispose());
  t.mock.timers.tick(299_999); assert.equal(stops, 0);
  t.mock.timers.tick(1); assert.equal(stops, 1); assert.equal(abort.signal.aborted, true);
  budget.wait()(); t.mock.timers.tick(600_000); assert.equal(stops, 1, "a late wait cannot revive an expired budget");
});

for (const scenario of [
  { name: "default", spent: 10_000, wait: 300_000, remaining: 290_000 },
  { name: "late requested", spent: 280_000, wait: 30_000, remaining: 20_000, timeoutSeconds: 30 },
]) test(`${scenario.name} question expires with only the remaining active budget resumed`, async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 0 });
  const abort = new AbortController(); let stops = 0;
  const budget = api.createDaemonGenerationBudget(() => { stops++; abort.abort(); }, abort.signal, () => Date.now());
  t.after(() => budget.dispose());
  t.mock.timers.tick(scenario.spent);
  const f = fixture(t, { waiting: () => budget.wait() }), owner = f.bind("budget-stream", "budget-device", abort);
  const pending = owner.tool.execute("budget-call", { questions: [question], ...(scenario.timeoutSeconds ? { timeoutSeconds: scenario.timeoutSeconds } : {}) });
  assert.equal(Date.parse(f.prompts[0].expiresAt), scenario.spent + scenario.wait);
  t.mock.timers.tick(scenario.wait);
  assert.equal((await pending).details.outcome, "expired");
  assert.equal(abort.signal.aborted, false, "question expiry leaves authority to continue the session");
  t.mock.timers.tick(scenario.remaining - 1); assert.equal(stops, 0);
  t.mock.timers.tick(1); assert.equal(stops, 1, "waiting must not reset the active budget");
});

test("owned wait tokens cannot underflow, resume a replacement, or rearm after terminal abort", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 0 });
  const oldAbort = new AbortController(); let oldStops = 0, nextStops = 0;
  const old = api.createDaemonGenerationBudget(() => oldStops++, oldAbort.signal, () => Date.now());
  t.after(() => old.dispose());
  t.mock.timers.tick(10_000);
  const releaseOld = old.wait(), releaseSecond = old.wait();
  t.mock.timers.tick(100_000); releaseOld(); releaseOld();
  t.mock.timers.tick(100_000); assert.equal(oldStops, 0, "the second wait still owns the suspension");
  oldAbort.abort();
  const nextAbort = new AbortController(), next = api.createDaemonGenerationBudget(() => nextStops++, nextAbort.signal, () => Date.now());
  t.after(() => next.dispose());
  const releaseNext = next.wait();
  releaseSecond(); releaseOld();
  t.mock.timers.tick(100_000); assert.equal(nextStops, 0, "old releases cannot resume another generation's wait");
  releaseNext(); releaseNext();
  t.mock.timers.tick(299_999); assert.equal(nextStops, 0);
  t.mock.timers.tick(1); assert.equal(nextStops, 1);
  assert.equal(oldStops, 0, "explicit abort permanently disarmed the old budget");
});

test("an overdue active budget cannot be rescued by publishing a questionnaire", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 0 });
  const abort = new AbortController(); let clock = 0, stops = 0;
  const budget = api.createDaemonGenerationBudget(() => { stops++; abort.abort(); }, abort.signal, () => clock);
  t.after(() => budget.dispose());
  // Simulate a busy event loop whose timeout callback has not run yet.
  clock = 300_001;
  const f = fixture(t, { waiting: () => budget.wait() }), owner = f.bind("overdue", "device", abort);
  const result = await owner.tool.execute("too-late", { questions: [question] });
  assert.equal(stops, 1); assert.equal(result.details, null);
  assert.equal(f.prompts.length, 0); assert.equal(f.attention.size, 0);
  t.mock.timers.tick(600_000); assert.equal(stops, 1);
});

for (const mode of ["failed", "reentrant"]) test(`${mode} publication returns its own wait token without resetting the active budget`, async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 0 });
  const abort = new AbortController(); let stops = 0;
  const budget = api.createDaemonGenerationBudget(() => { stops++; abort.abort(); }, abort.signal, () => Date.now());
  t.after(() => budget.dispose());
  t.mock.timers.tick(10_000);
  const f = fixture(t, { waiting: () => budget.wait(), publish(prompt, owner) {
    if (mode === "failed") throw new Error("failed after the wait began");
    f.questions.answer(prompt.promptId, { version: 1, promptId: prompt.promptId, cancelled: false, answers: [] }, owner.documentId);
  } });
  const owner = f.bind("publication", "device", abort);
  assert.equal((await owner.tool.execute("publication", { questions: [question] })).details.outcome, mode === "failed" ? "dismissed" : "answered");
  assert.equal(f.attention.size, 0);
  t.mock.timers.tick(289_999); assert.equal(stops, 0);
  t.mock.timers.tick(1); assert.equal(stops, 1);
});

test("re-entrant shutdown cannot publish or resume a cancelled question wait", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 0 });
  const abort = new AbortController(); let stops = 0;
  const budget = api.createDaemonGenerationBudget(() => stops++, abort.signal, () => Date.now());
  t.after(() => budget.dispose());
  const f = fixture(t, { waiting: () => budget.wait(), raised() { abort.abort(); f.questions.shutdown(); } });
  const owner = f.bind("shutdown-wait", "device", abort);
  assert.equal((await owner.tool.execute("shutdown", { questions: [question] })).details, null);
  assert.equal(f.prompts.length, 0); assert.equal(f.attention.size, 0);
  t.mock.timers.tick(900_000); assert.equal(stops, 0);
});

test("attended daemon questions compose real Pi, Remote responses and transcript recap", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "aiden-question-home-"));
  let child;
  t.after(async () => {
    if (child && child.exitCode === null && child.signalCode === null) {
      const exited = new Promise(resolveExit => child.once("close", resolveExit));
      child.kill("SIGTERM"); const fallback = setTimeout(() => child.kill("SIGKILL"), 5_000);
      await exited; clearTimeout(fallback);
    }
    rmSync(home, { recursive: true, force: true });
  });
  const env = { ...process.env, HOME: home, AIDEN_CODING_AGENT_DIR: join(home, "agent"), AIDEN_TEST_QUESTION_HOME: home,
    AIDEN_CLI_ENTRY: join(pkg, "dist/app/cli.js"), AIDEN_ANALYTICS: "0", DO_NOT_TRACK: "1" };
  delete env.NODE_TEST_CONTEXT;
  child = spawn(process.execPath, ["--test", join(pkg, "tests/fixtures/daemon-questions-child.mjs")], { env, stdio: ["ignore", "pipe", "pipe"] });
  let output = "";
  for (const stream of [child.stdout, child.stderr]) stream.setEncoding("utf8").on("data", chunk => { output += chunk; });
  const status = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
  assert.equal(status, 0, output);
});
