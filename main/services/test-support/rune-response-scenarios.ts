// Shared-host contract fixture. It does not wire the CLI daemon or native UI.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { AskUserQuestionCoordinator } from "../ask-user-question-coordinator.js";
import { ToolApprovalCoordinator } from "../tool-approval.js";
import { ToolApprovalRuleBook } from "../tool-approval-rules.js";
import { AidenRemoteStreamService } from "../aiden-remote-streams.js";
import { AidenRemoteStreamJournal } from "../aiden-remote-stream-journal.js";
import { AidenIdempotencyLedger, type AidenIdempotencySnapshot } from "../aiden-remote-operation-contract.js";
import { DataStore } from "../data-store.js";
import type { AskUserQuestionResponseV1 } from "../../../renderer/shared/ask-user-question.js";

const questions = [
  { question: "Which output?", header: "Output", multiSelect: false, options: [
    { label: "Report", description: "Write a report" }, { label: "Summary", description: "Write a summary" },
  ] },
  { question: "Which sections?", header: "Sections", multiSelect: true, options: [
    { label: "Costs", description: "Show costs" }, { label: "Risks", description: "Show risks" },
  ] },
];
const answer = { cancelled: false, answers: [
  { questionIndex: 0, kind: "option" as const, answer: "Report" },
  { questionIndex: 1, kind: "multi" as const, selected: ["Costs", "Risks"] },
] };
const access = async <T>(_chat: string, action: () => Promise<T>): Promise<T> => action();
const code = (expected: string) => (error: unknown) => (error as { code?: string }).code === expected;
function deferred<T = void>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

async function harness() {
  const root = await mkdtemp(join(process.env.AIDEN_RUNE_RESPONSE_TMP ?? tmpdir(), "rune-responses-"));
  const journal = new AidenRemoteStreamJournal("streams.json", () => root);
  const ledgerFile = new DataStore<AidenIdempotencySnapshot>("ledger.json", new AidenIdempotencyLedger().snapshot(), () => root);
  const newRuleStore = () => new DataStore("rules.json", { version: 1 as const, rules: [] as import("../../../renderer/shared/tool-approval-scope.js").ToolApprovalRuleView[] }, () => root);
  const ruleFile = newRuleStore();
  const owners = new Map<string, ReturnType<AidenRemoteStreamService["create"]>>();
  const responses: AskUserQuestionResponseV1[] = [];
  let decisions = 0, stopCalls = 0, ledgerWrites = 0, failLedgerWrite = 0;
  let service!: AidenRemoteStreamService;
  const questionnaire = new AskUserQuestionCoordinator(prompt => owners.get(prompt.streamId)!.owner.send("chat:questionnaire", prompt));
  const approvals = new ToolApprovalCoordinator(prompt => owners.get(prompt.streamId)!.owner.send("chat:approval", prompt));
  const rules = new ToolApprovalRuleBook(ruleFile, () => new Date("2026-11-06T00:00:00Z"), () => "rule-fixture");
  const persistIdempotency = async (snapshot: AidenIdempotencySnapshot) => {
    ledgerWrites++;
    if (ledgerWrites === failLedgerWrite) throw new Error("synthetic ledger write failure");
    await ledgerFile.save(snapshot);
  };
  service = new AidenRemoteStreamService({
    now: Date.now, persist: write => journal.save(write), persistIdempotency,
    cancel: (streamId, ownerId) => {
      assert.equal(owners.get(streamId)?.owner.documentId, ownerId);
      stopCalls++; questionnaire.cancelStream(streamId); approvals.cancelStream(streamId); return true;
    },
    approve: (id, decision, ownerId, scope) => {
      decisions++;
      return approvals.decide(id, decision === "allow", ownerId, scope ? { scope } : undefined);
    },
    respondQuestion: (id, response, ownerId) => {
      responses.push(response);
      return questionnaire.respondWithOutcome(id, response, ownerId) === "answered";
    },
  });
  const create = (stream: string) => {
    const owner = service.create("phone", stream, "chat", `turn-${stream}`);
    owners.set(stream, owner); return owner;
  };
  const ask = (stream: string) => {
    const owner = owners.get(stream)!;
    const result = questionnaire.request({ streamId: stream, toolCallId: `call-${stream}`, questions }, owner.owner.documentId);
    const prompt = service.pendingQuestion("phone", stream)!;
    assert.ok(prompt); return { result, prompt };
  };
  const requestApproval = (stream: string, id: string, details?: Record<string, unknown>) => approvals.request({
    streamId: stream, approvalId: id, toolCallId: `call-${id}`, toolName: "run_command", summary: "Run fixture check",
    scopes: ["once", "chat", "always"], ...(details ? { details: details as never } : {}),
  }, undefined, owners.get(stream)!.owner.documentId);
  const terminal = (stream: string) => owners.get(stream)!.owner.send("chat:done", { chat: { messages: [{ id: `reply-${stream}`, role: "assistant" }] } });
  const restore = async () => {
    await service.settlePersistence();
    return new AidenRemoteStreamService({ now: Date.now, snapshot: await new AidenRemoteStreamJournal("streams.json", () => root).load(), idempotency: new AidenIdempotencyLedger(await new DataStore<AidenIdempotencySnapshot>("ledger.json", new AidenIdempotencyLedger().snapshot(), () => root).load()),
      persistIdempotency: snapshot => ledgerFile.save(snapshot), cancel: () => { throw new Error("restart repeated Stop"); },
      approve: () => { throw new Error("restart repeated approval"); }, respondQuestion: () => { throw new Error("restart repeated question answer"); },
    });
  };
  return { root, service, questionnaire, approvals, rules, reopenRules: () => new ToolApprovalRuleBook(newRuleStore()), create, ask, requestApproval, terminal, restore, responses,
    decisions: () => decisions, stopCalls: () => stopCalls,
    failNextOutcomeWrite: () => { failLedgerWrite = ledgerWrites + 2; },
    async close() { questionnaire.shutdown(); approvals.shutdown(); await service.revokeDevice("phone"); await rm(root, { recursive: true, force: true }); },
  };
}

export async function questionResponseScenario() {
  const h = await harness();
  try {
    h.create("question"); const q = h.ask("question"), key = "question-receipt-fixture-0001";
    assert.equal(h.questionnaire.respondWithOutcome(q.prompt.promptId, { version: 1, promptId: q.prompt.promptId, ...answer }, "foreign-document"), "rejected");
    await assert.rejects(h.service.respondQuestion("foreign-device", q.prompt.promptId, answer, "question-foreign-fixture-0001", access), code("question_expired"));
    await assert.rejects(h.service.respondQuestion("phone", q.prompt.promptId, { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Invented" }] }, "question-invalid-fixture-0001", access), code("invalid_request"));
    assert.equal(h.responses.length, 0); assert.equal(h.questionnaire.pendingCount, 1);
    const [first, concurrent] = await Promise.all([
      h.service.respondQuestion("phone", q.prompt.promptId, answer, key, access),
      h.service.respondQuestion("phone", q.prompt.promptId, answer, key, access),
    ]);
    assert.deepEqual(concurrent, first);
    assert.deepEqual(await q.result, { version: 1, promptId: q.prompt.promptId, ...answer });
    assert.equal(h.responses.length, 1); assert.equal(h.questionnaire.pendingCount, 0);
    assert.equal(h.service.pendingQuestion("phone", "question"), null);
    await assert.rejects(h.service.respondQuestion("phone", q.prompt.promptId, { cancelled: true, answers: [] }, key, access), code("idempotency_conflict"));
    await assert.rejects(h.service.respondQuestion("phone", q.prompt.promptId, answer, "question-stale-fixture-0001", access), code("question_expired"));
    h.terminal("question"); const restored = await h.restore();
    assert.equal(restored.status("phone", "question").state, "done");
    assert.deepEqual(await restored.respondQuestion("phone", q.prompt.promptId, answer, key, access), first);
    assert.equal(h.responses.length, 1);
    return { answered: 1, duplicateEffects: 0, restoredReceipt: true, selected: ["Report", "Costs", "Risks"] };
  } finally { await h.close(); }
}

export async function staleQuestionScenario() {
  const h = await harness();
  try {
    const old = h.create("old-question"), q = h.ask("old-question");
    const entered = deferred(), resume = deferred();
    const delayed = h.service.respondQuestion("phone", q.prompt.promptId, answer, "question-delayed-fixture-0001", async (_chat, action) => {
      entered.resolve(); await resume.promise; return action();
    });
    const rejected = assert.rejects(delayed, code("question_already_resolved"));
    await entered.promise;
    await h.service.cancel("phone", "old-question", "question-stop-fixture-0001");
    assert.deepEqual(await q.result, { version: 1, promptId: q.prompt.promptId, cancelled: true, answers: [] });
    h.create("new-question"); const replacement = h.ask("new-question");
    resume.resolve(); await rejected;
    assert.equal(h.responses.length, 1); assert.equal(h.responses[0]!.cancelled, true); assert.equal(h.stopCalls(), 1);
    assert.equal(h.service.pendingQuestion("phone", "new-question")?.promptId, replacement.prompt.promptId);
    old.owner.send("chat:done", { chat: { messages: [{ id: "late-old", role: "assistant" }] } });
    assert.equal(h.service.status("phone", "old-question").state, "cancelled");
    assert.equal(h.service.status("phone", "new-question").state, "waiting_for_approval");
    await h.service.cancel("phone", "new-question", "question-cleanup-fixture-01"); await replacement.result;
    return { oldAnswerRejected: true, oldState: "cancelled", replacementUnaffected: true };
  } finally { await h.close(); }
}

export async function scopedApprovalScenario() {
  const h = await harness();
  try {
    h.create("scoped"); const pending = h.requestApproval("scoped", "approval-scoped");
    assert.equal(h.approvals.decide("approval-scoped", true, "foreign-owner", { scope: "always" }), false);
    const first = await h.service.respondApproval("phone", "approval-scoped", "allow", "approval-allow-fixture-0001", access, "always");
    assert.equal(await pending, "allowed"); assert.equal(first.scope, "always"); assert.equal(h.decisions(), 1);
    const payload = h.approvals.takeDecisionPayload("scoped", "call-approval-scoped"); assert.equal(payload?.scope, "always");
    assert.equal(h.approvals.takeDecisionPayload("scoped", "call-approval-scoped"), undefined);
    // Fixture tool-consumer seam: only an actually allowed, consumed scope can grant a rule.
    const target = { toolName: "run_command" as const, pattern: "printf fixture", workspaceId: "project" };
    await h.rules.grant("always", "chat", target);
    assert.deepEqual(await h.service.respondApproval("phone", "approval-scoped", "allow", "approval-allow-fixture-0001", access, "always"), first);
    await assert.rejects(h.service.respondApproval("phone", "approval-scoped", "allow", "approval-allow-fixture-0001", access, "chat"), code("idempotency_conflict"));
    assert.equal(h.decisions(), 1);
    const freshRules = h.reopenRules();
    assert.equal(await freshRules.match("other-chat", target), "always");
    assert.equal(await freshRules.match("chat", { ...target, pattern: "printf other" }), undefined);
    assert.equal(await freshRules.match("chat", { ...target, workspaceId: "other-project" }), undefined);
    const list = await freshRules.list(); assert.equal(list.length, 1);
    assert.equal(await freshRules.revoke(list[0]!.id), true);
    assert.equal(await h.reopenRules().match("chat", target), undefined);
    h.terminal("scoped"); const restored = await h.restore();
    assert.deepEqual(await restored.respondApproval("phone", "approval-scoped", "allow", "approval-allow-fixture-0001", access, "always"), first);
    return { allowed: 1, scope: "always", ruleSurvivedRestart: true, exactTargetOnly: true, revokedDurably: true };
  } finally { await h.close(); }
}

export async function staleApprovalScenario() {
  const h = await harness();
  try {
    const old = h.create("old-approval"); const pending = h.requestApproval("old-approval", "approval-old");
    const entered = deferred(), resume = deferred();
    const delayed = h.service.respondApproval("phone", "approval-old", "allow", "approval-delayed-fixture-01", async (_chat, action) => {
      entered.resolve(); await resume.promise; return action();
    }, "always");
    const rejected = assert.rejects(delayed, code("approval_already_resolved"));
    await entered.promise; await h.service.cancel("phone", "old-approval", "approval-stop-fixture-0001");
    assert.equal(await pending, "denied");
    h.create("new-approval"); const replacement = h.requestApproval("new-approval", "approval-new");
    resume.resolve(); await rejected;
    assert.equal(h.decisions(), 1); assert.equal(h.approvals.takeDecisionPayload("old-approval", "call-approval-old"), undefined);
    assert.equal(h.service.pendingApproval("phone", "new-approval")?.approvalId, "approval-new");
    assert.equal(h.approvals.decide("approval-old", true, old.owner.documentId, { scope: "always" }), false);
    await h.service.respondApproval("phone", "approval-new", "deny", "approval-deny-fixture-0001", access);
    assert.equal(await replacement, "denied"); assert.deepEqual(await h.rules.list(), []);
    return { oldAllowRejected: true, replacementUnaffected: true, grantedRules: 0 };
  } finally { await h.close(); }
}

export async function uncertainApprovalScenario(expectedReplay: "resolved" | "unknown") {
  const h = await harness();
  try {
    h.create("uncertain"); const pending = h.requestApproval("uncertain", "approval-uncertain");
    h.failNextOutcomeWrite();
    const act = () => h.service.respondApproval("phone", "approval-uncertain", "allow", "approval-unknown-fixture-01", access);
    await assert.rejects(act(), code("idempotency_in_flight"));
    assert.equal(await pending, "allowed"); assert.equal(h.decisions(), 1);
    // Capture durable state before any same-process replay can publish another ledger write.
    const restarted = await h.restore();
    await assert.rejects(restarted.respondApproval("phone", "approval-uncertain", "allow", "approval-unknown-fixture-01", access), code("idempotency_in_flight"));
    if (expectedReplay === "resolved") assert.equal((await act()).decision, "allow");
    else await assert.rejects(act(), code("idempotency_in_flight"));
    assert.equal(h.decisions(), 1);
    return { outcomeWriteLost: true, restartedReplay: "unknown", sameProcessReplay: expectedReplay, allowedEffects: 1 };
  } finally { await h.close(); }
}

export async function hostOnlyApprovalScenario() {
  const h = await harness();
  try {
    h.create("host-only");
    const details = {
      kind: "subagent-shell", childLabel: "Fixture checks", command: "printf fixture", initialCwd: "/fixture/project",
      shell: "/bin/zsh -f -c", argumentDigestPrefix: "aaaaaaaaaaaa", rootDigestPrefix: "bbbbbbbbbbbb", effectDigestPrefix: "cccccccccccc",
      timeoutMs: 120000, stdoutLimitBytes: 524288, stderrLimitBytes: 524288, workspaceLabel: "Fixture project",
      isManagedWorktree: false, worktreeLabel: null, environmentProfile: "minimal-private-0700-v1", osSandboxed: false,
      rollbackAvailable: false, outputSentToModel: true, arbitraryNetworkAvailable: true, detachedProcessesMaySurvive: true,
    };
    const pending = h.requestApproval("host-only", "approval-host-only", details);
    const deviceCard = h.service.pendingApproval("phone", "host-only");
    assert.equal(deviceCard?.canAllow, false); assert.equal(deviceCard?.details, undefined); assert.equal(deviceCard?.scopes, undefined);
    assert.deepEqual(h.service.pendingApprovalForChat("chat")?.details, details);
    await assert.rejects(h.service.respondApproval("phone", "approval-host-only", "allow", "approval-host-allow-fixture", access, "always"), code("capability_denied"));
    assert.equal(h.decisions(), 0); assert.equal(h.approvals.pendingCount, 1);
    await h.service.respondApproval("phone", "approval-host-only", "deny", "approval-host-deny-fixture", access);
    assert.equal(await pending, "denied"); assert.equal(h.decisions(), 1);
    assert.equal(h.approvals.takeDecisionPayload("host-only", "call-approval-host-only"), undefined);
    h.terminal("host-only");
    return { mobileAllow: "capability_denied", hostDetailsPreserved: true, denied: 1, scopeGranted: false };
  } finally { await h.close(); }
}
