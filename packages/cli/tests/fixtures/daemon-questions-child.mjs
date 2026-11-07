import assert from "node:assert/strict";
import test from "node:test";
import { createServer } from "node:http";
import { request as httpsRequest } from "node:https";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { homedir, tmpdir } from "node:os";
import { randomUUID } from "node:crypto";
import * as api from "../../dist/parity-test-api.js";
import { observeQuestionTls as observeTls } from "./question-tls-observer.mjs";

const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
if (!process.env.AIDEN_TEST_QUESTION_HOME || homedir() !== process.env.AIDEN_TEST_QUESTION_HOME) throw new Error("Run the question fixture through daemon-questions.test.mjs with its owned HOME.");
const question = { question: "Choose a report.", header: "Report", options: [{ label: "Summary", description: "A short report" }, { label: "Details", description: "The full report" }], multiSelect: false };
const key = () => randomUUID();
async function until(read, accept, label) {
  const deadline = Date.now() + 15_000;
  let last;
  do { last = await read(); if (accept(last)) return last; await new Promise(resolveWait => setTimeout(resolveWait, 50)); } while (Date.now() < deadline);
  assert.fail(`Timed out waiting for ${label}: ${JSON.stringify(last)}`);
}
function client(dir, port, credential) {
  const options = (path, method = "GET", body, idempotencyKey) => ({ hostname: "127.0.0.1", port, ca: readFileSync(join(dir, "remote-tls/ca-certificate.pem")), path: `/api/aiden/v1${path}`, method,
    headers: { authorization: `Bearer ${credential}`, "aiden-protocol-version": "1", ...(body ? { "content-type": "application/json" } : {}), ...(idempotencyKey ? { "idempotency-key": idempotencyKey } : {}) } });
  return {
    request(path, method = "GET", body, idempotencyKey, forgetResponse = false) {
      const input = options(path, method, body, idempotencyKey);
      return new Promise((resolveRequest, reject) => {
        const request = httpsRequest(input, response => {
          if (forgetResponse) { response.destroy(); resolveRequest({ forgotten: true }); return; }
          let text = ""; response.on("data", chunk => { text += chunk; });
          response.on("end", () => resolveRequest({ status: response.statusCode, data: text ? JSON.parse(text) : null }));
        });
        observeTls(request, input.ca);
        request.setTimeout(15_000, () => request.destroy(new Error(`Question fixture request timed out: ${method} ${path}`)));
        request.on("error", reject);
        request.end(body ? JSON.stringify(body) : undefined);
      });
    },
    events(path) {
      const input = options(path), frames = [], waiters = new Set();
      let buffer = "", response, closing = false, failure;
      const request = httpsRequest(input, value => {
        response = value;
        value.setEncoding("utf8").on("data", chunk => {
          buffer += chunk;
          let boundary;
          while ((boundary = buffer.indexOf("\n\n")) >= 0) {
            const block = buffer.slice(0, boundary); buffer = buffer.slice(boundary + 2);
            const data = block.split("\n").filter(line => line.startsWith("data:")).map(line => line.slice(5).trimStart()).join("\n");
            if (!data) continue;
            frames.push(JSON.parse(data));
            for (const notify of [...waiters]) notify();
          }
        });
      });
      observeTls(request, input.ca);
      request.on("error", error => { if (!closing) { failure = error; for (const notify of [...waiters]) notify(); } });
      const closed = new Promise(resolveClose => request.once("close", resolveClose));
      request.end();
      return {
        next(type) {
          return new Promise((resolveFrame, reject) => {
            const check = () => { const frame = frames.find(value => value.type === type); if (frame || failure) { clearTimeout(timer); waiters.delete(check); failure ? reject(failure) : resolveFrame(frame); } };
            const timer = setTimeout(() => { waiters.delete(check); reject(new Error(`Missing ${type} event`)); }, 15_000);
            waiters.add(check); check();
          });
        },
        async close() { closing = true; response?.destroy(); request.destroy(); await closed; },
      };
    },
  };
}

test("actual daemon default question expires before its active generation budget is exhausted", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-question-clock-")), requests = [];
  const provider = createServer(async (request, response) => {
    let text = ""; for await (const chunk of request) text += chunk;
    const body = JSON.parse(text); requests.push(body);
    const asking = body.messages.at(-1).role === "user";
    const delta = asking ? { role: "assistant", tool_calls: [{ index: 0, id: "clock-question", type: "function", function: { name: "ask_user_question", arguments: JSON.stringify({ questions: [question] }) } }] } : { role: "assistant", content: "Continued after expiry" };
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(`data: ${JSON.stringify({ id: "clock", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`);
    response.write(`data: ${JSON.stringify({ id: "clock", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: asking ? "tool_calls" : "stop" }] })}\n\n`);
    response.end("data: [DONE]\n\n");
  });
  await new Promise(resolveListen => provider.listen(0, "127.0.0.1", resolveListen));
  api.atomicJson(join(dir, "models.json"), { providers: { clock: { api: "openai-completions", baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, apiKey: "synthetic-only", models: [{ id: "test", name: "Test", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } });
  api.atomicJson(join(dir, "workspaces.json"), [{ id: "clock-space", name: "Clock", folderPath: "", access: "none" }]);
  const daemon = api.createDaemonChats(dir), chat = await daemon.chatStore.create({ workspaceId: "clock-space", providerId: "clock", model: "test" });
  t.after(async () => { await daemon.stop(); provider.closeAllConnections(); await new Promise(resolveClose => provider.close(resolveClose)); rmSync(dir, { recursive: true, force: true }); });
  const notifications = [], streamId = "clock-stream";
  const controller = api.createRemoteChatGenerationOwner({ deviceId: "clock-device", streamId, publish(channel, payload) { notifications.push({ channel, payload, observedAt: Date.now() }); } });
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: Date.now() });
  async function pump(predicate) {
    const end = performance.now() + 5_000;
    while (!predicate() && performance.now() < end) { await new Promise(setImmediate); t.mock.timers.tick(1); }
    assert.ok(predicate(), "the real daemon reached the expected phase");
  }
  const turn = daemon.llmClient.beginChatTurn(chat.id, streamId, controller.owner.documentId); turn.settleAsyncWork();
  await daemon.llmClient.start(streamId, { chatId: chat.id, workspaceId: "clock-space", providerId: "clock", model: "test", messages: [{ role: "user", content: "Ask a question, then continue if it expires" }] }, controller.owner, { usageSource: "chat" });
  await pump(() => notifications.some(event => event.channel === "chat:questionnaire"));
  const published = notifications.find(event => event.channel === "chat:questionnaire"), prompt = published.payload;
  assert.equal(Date.parse(prompt.expiresAt) - published.observedAt, 300_000);
  t.mock.timers.tick(Date.parse(prompt.expiresAt) - Date.now());
  await pump(() => !daemon.llmClient.isChatBusy(chat.id));
  assert.equal(requests.length, 2, "expiry must continue the actual Pi session instead of aborting at the earlier run timer");
  assert.match(requests[1].messages.at(-1).content, /No answer was received before the question expired/u);
  const final = (await daemon.chatStore.get(chat.id)).messages.at(-1);
  assert.equal(final.content, "Continued after expiry");
  assert.equal(final.timeline.steps.find(step => step.toolName === "ask_user_question").questionnaire.outcome, "expired");
});

test("real CLI Pi questions preserve owner authority, grammar, recap and response receipts", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-daemon-questions-")), requests = [];
  const provider = createServer(async (request, response) => {
    let text = ""; for await (const chunk of request) text += chunk;
    const parsed = JSON.parse(text); requests.push(parsed);
    const last = parsed.messages.at(-1), offered = parsed.tools?.some(tool => tool.function.name === "ask_user_question");
    const input = JSON.stringify(last.content);
    const asking = last.role === "user" && offered;
    const args = { questions: [{ ...question, multiSelect: input.includes("multi"), ...(input.includes("raw label") ? { options: [question.options[0], { label: "Details 🧭 (Recommended)", description: "Keep the raw label" }] } : {}) }], ...(input.includes("expiry") ? { timeoutSeconds: 30 } : {}) };
    const delta = asking ? { role: "assistant", tool_calls: [{ index: 0, id: "question-call", type: "function", function: { name: "ask_user_question", arguments: JSON.stringify(args) } }] }
      : { role: "assistant", content: offered ? "Question handled" : "Question tool unavailable" };
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(`data: ${JSON.stringify({ id: "question", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`);
    response.write(`data: ${JSON.stringify({ id: "question", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: asking ? "tool_calls" : "stop" }] })}\n\n`);
    response.end("data: [DONE]\n\n");
  });
  await new Promise(resolveListen => provider.listen(0, "127.0.0.1", resolveListen));
  t.after(() => { provider.closeAllConnections(); provider.close(); });
  api.atomicJson(join(dir, "models.json"), { providers: { "question-fixture": { api: "openai-completions", baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, apiKey: "synthetic-only", models: [{ id: "test", name: "Test", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } });
  const folder = await api.workspaceCommand(dir, ["add", dir]), scratch = await api.workspaceCommand(dir, ["scratch"]);
  const daemon = api.createDaemonChats(dir), scheduler = api.createCliScheduler(dir);
  const remote = await api.createCliRemote(dir, daemon, scheduler, { port: 49378, discovery: { async start() {}, stop() {} } });
  let serverStopped = false, stopRestarted = async () => {};
  const stop = async () => { if (serverStopped) return; serverStopped = true; await remote.stop(); await scheduler.service.stopAndSettle(); };
  t.after(async () => { await stopRestarted(); await stop(); rmSync(dir, { recursive: true, force: true }); });
  await remote.start();
  const port = (await remote.service.status()).lanPort;
  const grants = [...new Set([...api.AIDEN_REMOTE_LEGACY_CAPABILITIES, ...api.AIDEN_REMOTE_HOST_CAPABILITIES, "questions:respond"])];
  const ownerDevice = await remote.state.issueDevice({ name: "Question owner", type: "mac", clientVersion: "test", acceptsProgressCapabilities: true, capabilities: grants });
  const controllerDevice = await remote.state.issueDevice({ name: "Run controller", type: "mac", clientVersion: "test", acceptsProgressCapabilities: true, capabilities: grants });
  const foreignDevice = await remote.state.issueDevice({ name: "Question observer", type: "iphone", clientVersion: "test", acceptsProgressCapabilities: true, capabilities: [...api.AIDEN_REMOTE_LEGACY_CAPABILITIES, "questions:respond"] });
  const legacyDevice = await remote.state.issueDevice({ name: "Legacy client", type: "mac", clientVersion: "test", acceptsProgressCapabilities: false, capabilities: [...api.AIDEN_REMOTE_LEGACY_CAPABILITIES] });
  const owner = client(dir, port, ownerDevice.credential), controller = client(dir, port, controllerDevice.credential), foreign = client(dir, port, foreignDevice.credential), legacy = client(dir, port, legacyDevice.credential);
  assert.ok((await owner.request("/server")).data.features.includes("chat-question-prompts-v1"));
  assert.ok((await legacy.request("/server")).data.features.includes("chat-question-prompts-v1"), "host support is distinct from this device's progress opt-in");
  async function start(label, workspace = folder, caller = owner) {
    const created = await caller.request("/chats", "POST", { workspaceId: workspace.id, providerId: "question-fixture", modelId: "test" }, key());
    assert.equal(created.status, 201, JSON.stringify(created));
    const turn = await caller.request(`/chats/${created.data.id}/turns`, "POST", { text: label }, key());
    assert.equal(turn.status, 202, JSON.stringify(turn));
    return { chatId: created.data.id, streamId: turn.data.streamId };
  }
  async function pending(turn, caller = owner) {
    return (await until(() => caller.request(`/streams/${turn.streamId}/question`), value => value.status === 200 && value.data.question, "published questionnaire")).data.question;
  }
  async function done(turn) {
    await daemon.llmClient.waitForChatIdle(turn.chatId);
    return daemon.chatStore.get(turn.chatId);
  }
  const cases = [
    { label: "single", answers: [{ questionIndex: 0, kind: "option", answer: "Details" }], kind: "option", expected: ["Details"], result: "1. Choose a report.\nAnswer: Details" },
    { label: "raw label", answers: [{ questionIndex: 0, kind: "option", answer: "Details 🧭 (Recommended)" }], kind: "option", expected: ["Details 🧭"], result: "1. Choose a report.\nAnswer: Details 🧭 (Recommended)" },
    { label: "multi", answers: [{ questionIndex: 0, kind: "multi", selected: ["Summary", "Details"] }], kind: "multi", expected: ["Summary", "Details"], result: "1. Choose a report.\nAnswer: Summary, Details" },
    { label: "custom", answers: [{ questionIndex: 0, kind: "custom", answer: "  Costs only  " }], kind: "custom", expected: ["Costs only"], result: "1. Choose a report.\nAnswer: Costs only" },
    { label: "skip", answers: [], kind: "skipped", expected: [], result: "1. Choose a report.\nAnswer: Skipped" },
    { label: "cancel", cancelled: true, answers: [], kind: "skipped", expected: [], result: /closed the questionnaire/u },
  ];
  for (const [index, variant] of cases.entries()) {
    const before = requests.length, turn = await start(variant.label, index % 2 ? scratch : folder), prompt = await pending(turn);
    assert.equal(prompt.questions[0].question, "Choose a report.");
    const route = `/questions/${prompt.promptId}/respond`, body = { cancelled: variant.cancelled === true, answers: variant.answers }, responseKey = key();
    assert.equal((await foreign.request(route, "POST", body, key())).status, 409, "a question grant is not ownership of another stream");
    assert.equal((await foreign.request(`/runs/${turn.streamId}/questions/${prompt.promptId}/respond`, "POST", body, key())).status, 403, "run answers require actual runs:control");
    assert.equal((await owner.request(route, "POST", { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Invented" }] }, key())).status, 400);
    if (variant.label === "raw label") assert.equal((await owner.request(route, "POST", { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Details 🧭" }] }, key())).status, 400, "the display label is not wire identity");
    const [first, joined] = await Promise.all([owner.request(route, "POST", body, responseKey), owner.request(route, "POST", body, responseKey)]);
    assert.equal(first.status, 200, JSON.stringify(first)); assert.deepEqual(joined, first);
    const chat = await done(turn), assistant = chat.messages.at(-1);
    assert.equal(assistant.content, "Question handled");
    const recap = assistant.timeline.steps.find(step => step.toolName === "ask_user_question").questionnaire;
    assert.equal(recap.outcome, variant.cancelled ? "dismissed" : "answered");
    assert.equal(recap.items[0].kind, variant.kind); assert.deepEqual(recap.items[0].answers, variant.expected);
    const continuation = requests.slice(before).filter(request => request.messages.at(-1).role === "tool");
    assert.equal(continuation.length, 1, "one answer causes one model continuation");
    if (typeof variant.result === "string") assert.equal(continuation[0].messages.at(-1).content, variant.result);
    else assert.match(continuation[0].messages.at(-1).content, variant.result);
    assert.deepEqual(await owner.request(route, "POST", body, responseKey), first, "same-key replay survives question settlement");
    assert.equal((await owner.request(route, "POST", { cancelled: !body.cancelled, answers: [] }, responseKey)).status, 409);
    assert.equal((await owner.request(route, "POST", body, key())).status, 409);
    assert.equal((await owner.request(`/streams/${turn.streamId}/question`)).data.question, null);
    assert.equal(daemon.runs.summary(turn.streamId).pendingQuestionIds.length, 0);
  }
  const controlled = await start("controlled", scratch), controlPrompt = await pending(controlled);
  assert.equal((await controller.request(`/questions/${controlPrompt.promptId}/respond`, "POST", { cancelled: false, answers: [] }, key())).status, 409);
  const controlledAnswer = await controller.request(`/runs/${controlled.streamId}/questions/${controlPrompt.promptId}/respond`, "POST", { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Summary" }] }, key());
  assert.equal(controlledAnswer.status, 200, JSON.stringify(controlledAnswer)); assert.equal(controlledAnswer.data.outcome, "answered");
  await done(controlled);
  assert.equal((await owner.request(`/streams/${controlled.streamId}/question`)).data.question, null, "host settlement retires the device record once");
  assert.equal((await owner.request(`/questions/${controlPrompt.promptId}/respond`, "POST", { cancelled: false, answers: [] }, key())).status, 409, "a later owner answer cannot revive a host-settled prompt");
  const transport = await start("transport reconnect"), transportPrompt = await pending(transport);
  const firstEvents = owner.events(`/streams/${transport.streamId}/events`);
  t.after(() => firstEvents.close());
  assert.equal((await firstEvents.next("question_required")).payload.promptId, transportPrompt.promptId);
  await firstEvents.close();
  assert.equal((await pending(transport)).promptId, transportPrompt.promptId, "transport disconnect preserves the same prompt and owner");
  assert.equal((await foreign.request(`/streams/${transport.streamId}/cancel`, "POST", {}, key())).status, 404);
  assert.equal((await pending(transport)).promptId, transportPrompt.promptId, "a foreign Stop cannot cancel it");
  const reconnected = owner.events(`/streams/${transport.streamId}/events`);
  t.after(() => reconnected.close());
  assert.equal((await reconnected.next("question_required")).payload.promptId, transportPrompt.promptId);
  assert.equal((await owner.request(`/questions/${transportPrompt.promptId}/respond`, "POST", { cancelled: false, answers: [] }, key())).status, 200);
  await done(transport); await reconnected.close();
  const missing = await start("legacy", folder, legacy);
  assert.equal((await done(missing)).messages.at(-1).content, "Question tool unavailable");
  const stoppedBefore = requests.length, stopped = await start("stop"), stoppedPrompt = await pending(stopped);
  const stoppedResult = await owner.request(`/streams/${stopped.streamId}/cancel`, "POST", {}, key());
  assert.equal(stoppedResult.status, 202, JSON.stringify(stoppedResult));
  await done(stopped);
  assert.equal(requests.length - stoppedBefore, 1, "Stop cannot resume inference with a synthetic dismissal");
  assert.equal((await owner.request(`/questions/${stoppedPrompt.promptId}/respond`, "POST", { cancelled: false, answers: [] }, key())).status, 409);
  const forgotten = await start("lost acknowledgement"), forgottenPrompt = await pending(forgotten), forgottenKey = key(), forgottenBody = { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Summary" }] };
  const beforeReceipt = requests.length;
  await owner.request(`/questions/${forgottenPrompt.promptId}/respond`, "POST", forgottenBody, forgottenKey, true);
  await done(forgotten);
  assert.equal((await owner.request(`/questions/${forgottenPrompt.promptId}/respond`, "POST", forgottenBody, forgottenKey)).status, 200);
  assert.equal(requests.length - beforeReceipt, 1, "retrying an unread acknowledgement cannot resume the model twice");
  const unknown = await start("unrecorded outcome", scratch, controller), unknownPrompt = await pending(unknown, controller), unknownKey = key(), unknownBody = { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Details" }] };
  const beforeUnknown = requests.length, originalSave = api.JsonStore.prototype.save;
  let outcomeWriteFailures = 0;
  api.JsonStore.prototype.save = async function (snapshot) {
    if (this.file === join(dir, "remote-operations.json") && snapshot.entries.some(entry => entry.state === "fulfilled" && entry.result?.promptId === unknownPrompt.promptId)) {
      outcomeWriteFailures++; throw new Error("Synthetic outcome write failure");
    }
    return originalSave.call(this, snapshot);
  };
  try {
    const unrecorded = await controller.request(`/questions/${unknownPrompt.promptId}/respond`, "POST", unknownBody, unknownKey);
    assert.equal(unrecorded.status, 409); assert.equal(unrecorded.data.error.code, "idempotency_in_flight");
  } finally { api.JsonStore.prototype.save = originalSave; }
  assert.ok(outcomeWriteFailures > 0);
  await done(unknown);
  const unknownReplay = await controller.request(`/questions/${unknownPrompt.promptId}/respond`, "POST", unknownBody, unknownKey);
  assert.equal(unknownReplay.status, 409); assert.equal(unknownReplay.data.error.code, "idempotency_in_flight");
  assert.equal(requests.length - beforeUnknown, 1, "an unknown outcome cannot repeat question settlement or inference");
  const expiring = await start("expiry", scratch); await pending(expiring);
  const expiredChat = await done(expiring);
  assert.equal(expiredChat.messages.at(-1).timeline.steps.find(step => step.toolName === "ask_user_question").questionnaire.outcome, "expired");
  assert.equal((await owner.request(`/streams/${expiring.streamId}/question`)).data.question, null);
  await api.workspaceCommand(dir, ["access", folder.id, "full"], remote.workspaces.application);
  for (const [source, mode] of [["telegram", undefined], ["scheduled", undefined], ["chat", "assistant"], ["chat", "assistant-unattended"], ["chat", "assistant-automation"]]) {
    const chat = await daemon.chatStore.create({ workspaceId: folder.id, providerId: "question-fixture", model: "test" });
    const streamId = `excluded-${key()}`, ownerController = api.createRemoteChatGenerationOwner({ deviceId: ownerDevice.device.id, streamId, publish() {} });
    const lease = daemon.llmClient.beginChatTurn(chat.id, streamId, ownerController.owner.documentId);
    lease.settleAsyncWork();
    await daemon.llmClient.start(streamId, { chatId: chat.id, workspaceId: folder.id, providerId: "question-fixture", model: "test", ...(mode ? { mode } : {}), messages: [{ role: "user", content: "excluded" }] }, ownerController.owner, { usageSource: source });
    await daemon.llmClient.waitForChatIdle(chat.id);
    assert.equal((await daemon.chatStore.get(chat.id)).messages.at(-1).content, "Question tool unavailable", `${source}/${mode}`);
    ownerController.invalidate();
  }
  const revoking = await start("revoke"), revokedPrompt = await pending(revoking), beforeRevoke = requests.length;
  await remote.command(["revoke", ownerDevice.device.id]);
  await done(revoking);
  assert.equal(requests.length, beforeRevoke, "device revocation cannot create a provider continuation");
  assert.equal(daemon.llmClient.answerQuestionnaireAsHost(revokedPrompt.promptId, { version: 1, promptId: revokedPrompt.promptId, cancelled: false, answers: [] }), "rejected");
  const shuttingDown = await start("shutdown", scratch, controller), shutdownPrompt = await pending(shuttingDown, controller), beforeShutdown = requests.length;
  await stop();
  assert.equal(requests.length, beforeShutdown, "shutdown cannot resume a cancelled questionnaire");
  assert.equal(daemon.llmClient.answerQuestionnaireAsHost(shutdownPrompt.promptId, { version: 1, promptId: shutdownPrompt.promptId, cancelled: false, answers: [] }), "rejected");
  const restartedDaemon = api.createDaemonChats(dir), restartedScheduler = api.createCliScheduler(dir);
  const restarted = await api.createCliRemote(dir, restartedDaemon, restartedScheduler, { port: 49378, discovery: { async start() {}, stop() {} } });
  stopRestarted = async () => { await restarted.stop(); await restartedScheduler.service.stopAndSettle(); };
  await restarted.start();
  const restored = client(dir, (await restarted.service.status()).lanPort, controllerDevice.credential);
  const restoredUnknown = await restored.request(`/questions/${unknownPrompt.promptId}/respond`, "POST", unknownBody, unknownKey);
  assert.equal(restoredUnknown.status, 409); assert.equal(restoredUnknown.data.error.code, "idempotency_in_flight");
  assert.equal(requests.length, beforeShutdown, "disk-restored unknown receipt cannot restart inference");
});
