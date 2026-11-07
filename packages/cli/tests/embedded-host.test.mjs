import assert from "node:assert/strict";
import test from "node:test";
import { PassThrough } from "node:stream";
import { once } from "node:events";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { request } from "node:https";
import { createServer } from "node:http";
import { createServer as createNetServer } from "node:net";
import { observeQuestionTls } from "./fixtures/question-tls-observer.mjs";
import { createEmbeddedChannel, createCliAuthCoordinator, createCliRemote, createDaemonChats, createCliScheduler } from "../dist/parity-test-api.js";

const turn = () => new Promise((resolve) => setImmediate(resolve));
test("private parent channel bounds frames and redacts command errors", async () => {
  const input = new PassThrough(), output = new PassThrough(); let wire = "", stopped = 0;
  output.on("data", (chunk) => { wire += chunk; });
  const channel = createEmbeddedChannel(input, output, async () => { throw new Error("secret-api-key"); }, () => { stopped++; });
  input.write(JSON.stringify({ id: "one", method: "status", params: {} }) + "\n");
  await turn();
  const reply = JSON.parse(wire.trim());
  assert.equal(reply.error.code, "request_failed"); assert.equal(wire.includes("secret-api-key"), false);
  input.write("x".repeat(65_537));
  assert.equal(stopped, 1); channel.dispose();
});
test("parent EOF invalidates an active command and suppresses later replies", async () => {
  const input = new PassThrough(), output = new PassThrough(); let stopped = 0, written = "", finish;
  output.on("data", (chunk) => { written += chunk; });
  const channel = createEmbeddedChannel(input, output, () => new Promise((resolve) => { finish = resolve; }), () => { stopped++; });
  input.write('{"id":"one","method":"status","params":{}}\n'); input.end(); await turn();
  assert.equal(stopped, 1); finish({ credential: "too-late" }); await turn(); assert.equal(written, ""); channel.dispose();
});
function fetchJson(ready, suffix, credential = ready.credential, options = {}) {
  const ca = Buffer.from(ready.connection.trust.caCertificateDerBase64, "base64");
  const pem = `-----BEGIN CERTIFICATE-----\n${ca.toString("base64").match(/.{1,64}/g).join("\n")}\n-----END CERTIFICATE-----\n`;
  return new Promise((resolve, reject) => { const req = request(ready.connection.endpoint + suffix, { ca: pem, signal: AbortSignal.timeout(20_000), method: options.body ? "POST" : "GET", headers: { ...(options.body ? { "content-type": "application/json", "idempotency-key": options.key ?? crypto.randomUUID() } : {}), Authorization: `Bearer ${credential}`, "aiden-protocol-version": "1" } }, (res) => { let data = ""; res.setEncoding("utf8"); res.on("data", (chunk) => { data += chunk; if (options.until && data.includes(options.until)) { resolve({ status: res.statusCode, data }); req.destroy(); } }); res.on("end", () => resolve({ status: res.statusCode, data })); }); observeQuestionTls(req, pem); req.on("error", reject); req.end(options.body ? JSON.stringify(options.body) : undefined); });
}
async function launchHost(t, agent, config) {
    const child = spawn(process.execPath, [new URL("../dist/app/embedded-host.js", import.meta.url).pathname], { env: { HOME: process.env.HOME, PATH: process.env.PATH, TMPDIR: process.env.TMPDIR, AIDEN_CODING_AGENT_DIR: agent, AIDEN_CONFIG_DIR: config }, stdio: ["pipe", "pipe", "pipe"] });
    t.after(() => child.kill("SIGKILL"));
    let buffer = "", stderr = ""; const frames = []; let waiter;
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.stdout.on("data", (chunk) => { buffer += chunk; for (;;) { const end = buffer.indexOf("\n"); if (end < 0) break; const frame = JSON.parse(buffer.slice(0, end)); buffer = buffer.slice(end + 1); frames.push(frame); waiter?.(); } });
    const next = async () => { while (!frames.length) await Promise.race([new Promise((resolve) => { waiter = resolve; }), once(child, "exit").then(() => { throw new Error(`Host exited: ${stderr}`); })]); return frames.shift(); };
    return { child, next, ready: await next(), stderr: () => stderr };
}
test("embedded host serves trusted private HTTPS, fresh profile, and revokes on EOF/relaunch", { timeout: 60_000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rune-host-")), agent = join(dir, "agent"), config = join(dir, "config");
  mkdirSync(agent, { mode: 0o700 }); mkdirSync(config, { mode: 0o700 });
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const launch = () => launchHost(t, agent, config);
  const first = await launch();
  assert.equal(first.ready.type, "ready"); assert.equal(first.ready.protocolVersion, 1);
  assert.equal(new URL(first.ready.connection.endpoint).hostname, "127.0.0.1");
  assert.equal(first.ready.connection.trust.mode, "private-ca");
  const cleanup = spawnSync(process.execPath, [new URL("../dist/app/embedded-host.js", import.meta.url).pathname, "--cleanup-owned-mcp", String(first.child.pid)], { env: { HOME: process.env.HOME, PATH: process.env.PATH, AIDEN_CODING_AGENT_DIR: agent, AIDEN_CONFIG_DIR: config }, encoding: "utf8", timeout: 3_000 });
  assert.equal(cleanup.status, 0); assert.equal(cleanup.stdout, ""); assert.equal(cleanup.stderr, "");
  const health = await fetchJson(first.ready, "/health"); assert.equal(health.status, 200);
  assert.equal((await fetchJson(first.ready, "/server")).status, 200);
  assert.equal((await fetchJson(first.ready, "/speech")).status, 404, "embedded host does not advertise omitted native voice support");
  first.child.stdin.write('{"id":"status","method":"status","params":{}}\n');
  const status = await first.next(); assert.equal(status.id, "status"); assert.deepEqual(status.result.workspaces, []);
  assert.ok(status.result.providers.length > 0); assert.ok(status.result.providers.every((provider) => !provider.configured));
  assert.equal(existsSync(join(agent, "serve.sock")), false);
  const exit = once(first.child, "exit"); first.child.stdin.end(); assert.equal((await exit)[0], 0);
  const after = JSON.parse(readFileSync(join(agent, "remote.json"), "utf8"));
  assert.ok(after.devices.find((device) => device.id === first.ready.connection.deviceId).revokedAt);
  const second = await launch(); assert.notEqual(second.ready.credential, first.ready.credential);
  const revoked = await fetchJson(second.ready, "/workspaces", first.ready.credential);
  assert.equal(revoked.status, 403); assert.equal(JSON.parse(revoked.data).error.code, "credential_revoked");
  const killed = once(second.child, "exit"); second.child.kill("SIGKILL"); await killed;
  const third = await launch();
  const stale = await fetchJson(third.ready, "/server", second.ready.credential);
  assert.equal(stale.status, 403); assert.equal(JSON.parse(stale.data).error.code, "credential_revoked");
  const thirdExit = once(third.child, "exit"); third.child.stdin.write('{"id":"bye","method":"shutdown","params":{}}\n');
  assert.equal((await third.next()).result.stopping, true); assert.equal((await thirdExit)[0], 0);
  assert.equal(first.stderr().includes(first.ready.credential), false);
});


test("parent EOF cancels provider authentication before any credential commit", async () => {
  const input = new PassThrough(), output = new PassThrough();
  let invalidated = false, commits = 0, signal, release;
  const listeners = new Set();
  let provider = { id: "test", name: "Test", auth: { oauth: { login: async (interaction) => {
    signal = interaction.signal;
    await new Promise((resolve) => { release = resolve; });
    return { type: "oauth", access: "never-commit", refresh: "never-commit", expires: Date.now() + 3600000 };
  } } } };
  const runtime = { getProvider: () => provider, listCredentials: async () => [], registerNativeProvider: (next) => { provider = next; }, login: async () => { commits++; }, refresh: async () => ({}), logout: async () => {} };
  const auth = createCliAuthCoordinator(runtime, async () => {});
  const owner = { id: 1, documentId: "private-parent-test", isDestroyed: () => invalidated, send() {}, onInvalidated(listener) { listeners.add(listener); return () => listeners.delete(listener); } };
  const channel = createEmbeddedChannel(input, output, async () => ({}), () => { invalidated = true; for (const listener of listeners) listener(); });
  try {
    auth.start(owner, { providerId: "test", authType: "oauth", flowId: crypto.randomUUID() });
    while (!release) await turn();
    input.end(); await turn(); assert.equal(signal.aborted, true);
    release(); await auth.shutdown(); assert.equal(commits, 0);
  } finally { release?.(); await auth.shutdown(); channel.dispose(); }
});


test("embedded host runs a selected model through the real agent and retains its streamed reply after restart", { timeout: 60_000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rune-inference-")), agent = join(dir, "agent"), config = join(dir, "config");
  mkdirSync(agent, { mode: 0o700 }); mkdirSync(config, { mode: 0o700 });
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const requests = [], answer = "Aster comet fixture reply", prompt = "Reply with the fixture greeting";
  const fixture = createServer(async (req, res) => {
    let body = ""; for await (const chunk of req) body += chunk;
    requests.push({ url: req.url, body: JSON.parse(body) });
    res.writeHead(200, { "content-type": "text/event-stream" });
    for (const content of ["Aster comet ", "fixture reply"]) res.write(`data: ${JSON.stringify({ id: "rune-fixture", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content }, finish_reason: null }] })}\n\n`);
    res.write(`data: ${JSON.stringify({ id: "rune-fixture", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: { prompt_tokens: 8, completion_tokens: 6, total_tokens: 14 } })}\n\n`);
    res.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => fixture.listen(0, "127.0.0.1", resolve));
  t.after(() => { fixture.closeAllConnections(); fixture.close(); });
  // Disposable profile fixture only: no production profile, catalog refresh or real credential.
  writeFileSync(join(agent, "models.json"), JSON.stringify({ providers: { "rune-fixture": { api: "openai-completions", baseUrl: `http://127.0.0.1:${fixture.address().port}/v1`, apiKey: "fixture-only", models: [{ id: "fixture-model", name: "Fixture", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } }), { mode: 0o600 });
  // Seed an unused pair outside the ordinary shared test candidate ranges.
  let initialPort;
  for (let candidate = 56_000; candidate < 60_000; candidate += 2) {
    const probe = createNetServer();
    const free = await new Promise(resolve => { probe.once("error", () => resolve(false)); probe.listen(candidate, "127.0.0.1", () => probe.close(() => resolve(true))); });
    if (free) { initialPort = candidate; break; }
  }
  assert.ok(initialPort);
  const seedDaemon = createDaemonChats(agent), seedScheduler = createCliScheduler(agent);
  const originalEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = new URL("../dist/app/cli.js", import.meta.url).pathname;
  try {
    const seedRemote = await createCliRemote(agent, seedDaemon, seedScheduler, { loopbackOnly: true, port: initialPort, discovery: { async start() {}, stop() {} } });
    await seedRemote.state.setDisplayName("Managed relocation fixture");
    await seedRemote.stop(); await seedScheduler.service.stopAndSettle();
  } finally {
    if (originalEntry === undefined) delete process.env.AIDEN_CLI_ENTRY; else process.env.AIDEN_CLI_ENTRY = originalEntry;
  }
  const savedModels = readFileSync(join(agent, "models.json"), "utf8");
  const first = await launchHost(t, agent, config);
  assert.equal(requests.length, 0, "startup must not contact the inference provider");
  const catalog = await fetchJson(first.ready, "/models"); assert.equal(catalog.status, 200);
  assert.equal(JSON.parse(catalog.data).providers.find((provider) => provider.id === "rune-fixture").models[0].id, "fixture-model");
  first.child.stdin.write('{"id":"scratch","method":"workspace.scratch","params":{}}\n');
  const workspace = await first.next(); assert.equal(workspace.result.permission, "ask");
  const created = await fetchJson(first.ready, "/chats", first.ready.credential, { body: { workspaceId: workspace.result.id, providerId: "rune-fixture", modelId: "fixture-model" } });
  assert.equal(created.status, 201, created.data); const chat = JSON.parse(created.data);
  const turn = await fetchJson(first.ready, `/chats/${chat.id}/turns`, first.ready.credential, { body: { text: prompt, providerId: "rune-fixture", modelId: "fixture-model" } });
  assert.equal(turn.status, 202, turn.data); const { streamId } = JSON.parse(turn.data);
  const events = await fetchJson(first.ready, `/streams/${streamId}/events?after=0`);
  assert.equal(events.status, 200); assert.match(events.data, /event: done/u); assert.match(events.data, /fixture reply/u);
  assert.equal(requests.length, 1); assert.equal(requests[0].url, "/v1/chat/completions"); assert.equal(requests[0].body.model, "fixture-model");
  assert.ok(JSON.stringify(requests[0].body.messages).includes(prompt));
  const history = await fetchJson(first.ready, `/chats/${chat.id}`); assert.equal(history.status, 200);
  assert.ok(history.data.includes(answer)); assert.ok(history.data.includes(prompt));
  const exit = once(first.child, "exit"); first.child.stdin.end(); assert.equal((await exit)[0], 0);
  const committedPort = Number(new URL(first.ready.connection.endpoint).port);
  assert.equal(committedPort, initialPort);
  const unrelated = createServer((_request, response) => response.end("unrelated listener"));
  await new Promise(resolve => unrelated.listen(committedPort, "127.0.0.1", resolve));
  t.after(() => { unrelated.closeAllConnections(); unrelated.close(); });
  const second = await launchHost(t, agent, config);
  assert.equal(second.ready.type, "ready", "private relaunch must recover its owned profile endpoint before publishing ready");
  assert.notEqual(new URL(second.ready.connection.endpoint).port, String(committedPort));
  assert.notEqual(second.ready.credential, first.ready.credential);
  assert.equal(second.ready.connection.instanceId, first.ready.connection.instanceId);
  assert.equal(second.ready.connection.serverSpkiSha256, first.ready.connection.serverSpkiSha256);
  const revoked = await fetchJson(second.ready, "/server", first.ready.credential);
  assert.equal(revoked.status, 403); assert.equal(JSON.parse(revoked.data).error.code, "credential_revoked");
  assert.equal(readFileSync(join(agent, "models.json"), "utf8"), savedModels);
  const restored = await fetchJson(second.ready, `/chats/${chat.id}`); assert.equal(restored.status, 200);
  assert.ok(restored.data.includes(answer)); assert.ok(restored.data.includes(prompt)); assert.equal(requests.length, 1);
  const end = once(second.child, "exit"); second.child.stdin.end(); assert.equal((await end)[0], 0);
  const stoppedState = JSON.parse(readFileSync(join(agent, "remote.json"), "utf8"));
  assert.equal(typeof stoppedState.devices.find(device => device.id === second.ready.connection.deviceId)?.revokedAt, "number");
  assert.equal(existsSync(join(agent, "serve.lock")), false);
  assert.equal(unrelated.listening, true);
  assert.equal(await (await fetch(`http://127.0.0.1:${committedPort}`, { signal: AbortSignal.timeout(15_000) })).text(), "unrelated listener");
});

test("built embedded process publishes and answers an ordinary scratch-chat question over private HTTPS", { timeout: 60_000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rune-question-process-")), agent = join(dir, "agent"), config = join(dir, "config");
  mkdirSync(agent, { mode: 0o700 }); mkdirSync(config, { mode: 0o700 });
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const requests = [], questions = [{ question: "Choose a route.", header: "Route", multiSelect: false, options: [{ label: "Safe (Recommended)", description: "Use the safe route" }, { label: "Fast", description: "Use the fast route" }] }];
  const provider = createServer(async (req, res) => {
    let text = ""; for await (const chunk of req) text += chunk;
    const body = JSON.parse(text); requests.push(body);
    const asking = body.messages.at(-1).role === "user";
    const delta = asking ? { role: "assistant", tool_calls: [{ index: 0, id: "embedded-question", type: "function", function: { name: "ask_user_question", arguments: JSON.stringify({ questions }) } }] } : { role: "assistant", content: "Question complete" };
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(`data: ${JSON.stringify({ id: "embedded-question", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`);
    res.write(`data: ${JSON.stringify({ id: "embedded-question", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: asking ? "tool_calls" : "stop" }] })}\n\n`);
    res.end("data: [DONE]\n\n");
  });
  await new Promise(resolveListen => provider.listen(0, "127.0.0.1", resolveListen));
  t.after(() => { provider.closeAllConnections(); provider.close(); });
  writeFileSync(join(agent, "models.json"), JSON.stringify({ providers: { "question-process": { api: "openai-completions", baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, apiKey: "synthetic-only", models: [{ id: "fixture", name: "Fixture", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } }), { mode: 0o600 });
  const host = await launchHost(t, agent, config);
  assert.equal(requests.length, 0, "startup must not contact the inference provider");
  const server = await fetchJson(host.ready, "/server");
  assert.ok(JSON.parse(server.data).features.includes("chat-question-prompts-v1"));
  host.child.stdin.write('{"id":"question-scratch","method":"workspace.scratch","params":{}}\n');
  const workspace = (await host.next()).result;
  const created = await fetchJson(host.ready, "/chats", host.ready.credential, { body: { workspaceId: workspace.id, providerId: "question-process", modelId: "fixture" } });
  assert.equal(created.status, 201, created.data); const chat = JSON.parse(created.data);
  const turn = await fetchJson(host.ready, `/chats/${chat.id}/turns`, host.ready.credential, { body: { text: "Ask for a route" } });
  assert.equal(turn.status, 202, turn.data); const streamId = JSON.parse(turn.data).streamId;
  const published = await fetchJson(host.ready, `/streams/${streamId}/events?after=0`, host.ready.credential, { until: "event: question_required" });
  assert.match(published.data, /event: question_required/u);
  const snapshot = await fetchJson(host.ready, `/streams/${streamId}/question`), prompt = JSON.parse(snapshot.data).question;
  assert.equal(prompt.questions[0].options[0].label, "Safe (Recommended)");
  const responseKey = crypto.randomUUID(), body = { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "Safe (Recommended)" }] };
  const answered = await fetchJson(host.ready, `/questions/${prompt.promptId}/respond`, host.ready.credential, { body, key: responseKey });
  assert.equal(answered.status, 200, answered.data);
  const events = await fetchJson(host.ready, `/streams/${streamId}/events?after=0`);
  assert.match(events.data, /event: done/u);
  assert.equal(requests.length, 2);
  assert.ok(requests[0].tools.some(tool => tool.function.name === "ask_user_question"));
  assert.equal(requests[1].messages.at(-1).content, "1. Choose a route.\nAnswer: Safe (Recommended)");
  assert.deepEqual(await fetchJson(host.ready, `/questions/${prompt.promptId}/respond`, host.ready.credential, { body, key: responseKey }), answered);
  const history = await fetchJson(host.ready, `/chats/${chat.id}`);
  assert.match(history.data, /Question complete/u);
  const recap = JSON.parse(history.data).messages.flatMap(message => message.timeline?.steps ?? []).find(step => step.toolName === "ask_user_question")?.questionnaire;
  assert.deepEqual(recap, { version: 1, outcome: "answered", items: [{ question: "Choose a route.", header: "Route", kind: "option", answers: ["Safe"] }] });
  const exit = once(host.child, "exit"); host.child.stdin.end(); assert.equal((await exit)[0], 0);
});

test("emergency cleanup kills only verified embedded-host MCP groups while its owner remains alive", { timeout: 20_000 }, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rune-mcp-cleanup-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const entry = join(dir, "embedded-host.mjs"), apiPath = new URL("../dist/parity-test-api.js", import.meta.url).pathname;
  writeFileSync(entry, `import { spawn } from "node:child_process";
import * as api from ${JSON.stringify(apiPath)};
process.env.AIDEN_CLI_ENTRY = ${JSON.stringify(new URL("../dist/app/cli.js", import.meta.url).pathname)};
const release = api.acquireLease(${JSON.stringify(join(dir, "serve"))});
api.recordServeMcpGroups(${JSON.stringify(dir)});
const helper = spawn(process.execPath, ["-e", "setInterval(() => {}, 1e9)"], { stdio: "ignore" });
const transport = api.createMcpStdioTransport({ command: process.execPath, args: ["-e", "process.stdin.resume(); process.stdin.on('end', () => {}); process.on('SIGTERM', () => {}); setInterval(() => {}, 1e9);"], stderr: "pipe" });
await transport.start();
process.send({ helper: helper.pid, mcp: transport.pid });
process.on("message", (message) => { if (message === "release") { release(); process.send({ released: true }); } });
setInterval(() => {}, 1e9);`);
  const parent = spawn(process.execPath, [entry], { stdio: ["ignore", "ignore", "ignore", "ipc"], detached: true });
  const unrelated = spawn(process.execPath, ["-e", "setInterval(() => {}, 1e9)"], { stdio: "ignore", detached: true });
  let owned;
  t.after(() => { for (const pid of [parent.pid, unrelated.pid, owned?.helper, owned?.mcp]) { if (pid) try { process.kill(-pid, "SIGKILL"); } catch {} } });
  [owned] = await once(parent, "message");
  const { cleanupOwnedEmbeddedMcp } = await import("../dist/parity-test-api.js");
  const ownerFile = join(dir, "serve.lock", "owner.json"), groupsFile = join(dir, "serve.lock", "mcp-groups.json");
  const owner = JSON.parse(readFileSync(ownerFile, "utf8"));
  const groups = JSON.parse(readFileSync(groupsFile, "utf8"));
  writeFileSync(groupsFile, JSON.stringify({ ...groups, groups: [...groups.groups, unrelated.pid, parent.pid] }));
  assert.equal(cleanupOwnedEmbeddedMcp(dir, unrelated.pid, entry), false, "expected PID must own this profile");
  writeFileSync(ownerFile, JSON.stringify({ ...owner, argv: [process.execPath, apiPath] }));
  assert.equal(cleanupOwnedEmbeddedMcp(dir, parent.pid, entry), false, "recorded invocation must match the embedded entry");
  writeFileSync(ownerFile, JSON.stringify(owner));
  assert.equal(cleanupOwnedEmbeddedMcp(dir, parent.pid, entry), true);
  assert.doesNotThrow(() => process.kill(parent.pid, 0), "cleanup leaves the host alive for its native supervisor");
  assert.doesNotThrow(() => process.kill(owned.helper, 0), "non-MCP child sharing the host group survives");
  assert.doesNotThrow(() => process.kill(unrelated.pid, 0), "unrelated process group survives a forged journal entry");
  const stoppedBy = Date.now() + 3_000;
  while (Date.now() < stoppedBy) {
    try { process.kill(owned.mcp, 0); } catch { break; }
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.throws(() => process.kill(owned.mcp, 0), { code: "ESRCH" });
  const released = once(parent, "message"); parent.send("release"); await released;
  mkdirSync(join(dir, "serve.lock"), { mode: 0o700 });
  writeFileSync(ownerFile, JSON.stringify(owner)); writeFileSync(groupsFile, JSON.stringify(groups));
  assert.equal(cleanupOwnedEmbeddedMcp(dir, parent.pid, entry), false, "live PID metadata without a held lease is insufficient");
});


test("Rune Round 0 portable host comparison obeys consent, Stop and restart oracle", { timeout: 90_000 }, async (t) => {
  const { comparePortableHostJourney } = await import("./fixtures/rune-host-journey.mjs");
  const results = await comparePortableHostJourney(t, launchHost, fetchJson);
  assert.equal(results.length, 2);
});
