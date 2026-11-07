import assert from "node:assert/strict";
import test from "node:test";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync, statSync, readdirSync } from "node:fs";
import { tmpdir, homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "node:http";
import { request as httpsRequest } from "node:https";
import * as api from "../../dist/parity-test-api.js";
const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const fixtureHome = process.env.AIDEN_TEST_BOT_HOME;
if (!fixtureHome || homedir() !== fixtureHome) throw new Error("Run this fixture through parity.test.mjs with its owned HOME.");

test("CLI home skills remain live and revoke edited or deleted instructions", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-home-skills-")), daemon = api.createDaemonChats(dir);
  const host = await api.createCliBots(dir, daemon);
  t.after(async () => { await host.stop(); await daemon.stop(); rmSync(dir, { recursive: true, force: true }); });
  const model = { id: "test", name: "Test", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } };
  api.atomicJson(join(dir, "models.json"), { providers: { "skill-fixture": { api: "openai-completions", baseUrl: "http://127.0.0.1:9", apiKey: "synthetic", models: [model] } } });
  const catalog = () => host.application.capabilityCatalog("cli:local");
  assert.deepEqual((await catalog()).skills, [], "the owned empty HOME must not import developer skills");
  const skillDirectory = join(fixtureHome, ".agents/skills/fixture-home-skill"), file = join(skillDirectory, "SKILL.md");
  mkdirSync(skillDirectory, { recursive: true });
  const save = (text) => writeFileSync(file, `---\nname: fixture-home-skill\ndescription: A synthetic global skill\n---\n${text}\n`);
  save("Original fixture instructions");
  assert.deepEqual((await catalog()).skills.map(s => s.label), ["fixture-home-skill"], "default production home discovery must remain enabled");
  const notice = await host.application.noticeStatus("cli:local");
  await host.application.acknowledgeNotice("cli:local", { version: notice.version, decision: "customize_first", confirmedForeground: true });
  const admit = async (name) => {
    const current = await catalog(), provider = current.providers.find(p => p.label === "skill-fixture"), skill = current.skills.find(s => s.label === "fixture-home-skill");
    const bot = await host.application.createBot({ audienceId: "cli:local", bot: { name, instructions: "Stay scoped", avatar: { version: 1, shape: "wisp", color: "lilac" } }, access: { accessMode: "custom", catalogRevision: current.revision, custom: { providerId: provider.id, modelId: provider.models[0].id, fileScopeIds: [], shellEnabled: false, connectionIds: [], skillIds: [skill.id], otherCapabilityIds: [] } } });
    const chat = await host.application.createChat({ audienceId: "cli:local", botId: bot.id, providerId: "skill-fixture", model: "test" });
    return host.authority.admit({ audienceId: "cli:local", botId: bot.id, chatId: chat.id });
  };
  const original = await admit("Original skill");
  try {
    const tool = (await host.tools(original)).find(candidate => candidate.label === "fixture-home-skill");
    assert.ok(tool);
    const result = await tool.execute("fixture-call", {});
    assert.match(result.content[0].text, /Original fixture instructions/u);
    save("Changed fixture instructions");
    await assert.rejects(original.revalidateBeforeEffect(), "editing selected global skill instructions revokes admission");
    await assert.rejects(tool.execute("stale-fixture-call", {}), "a previously returned tool cannot execute edited instructions");
  } finally { original.release(); }
  const updated = await admit("Updated skill");
  try {
    const tool = (await host.tools(updated)).find(candidate => candidate.label === "fixture-home-skill");
    assert.match((await tool.execute("updated-fixture-call", {})).content[0].text, /Changed fixture instructions/u);
    rmSync(skillDirectory, { recursive: true });
    assert.deepEqual((await catalog()).skills, []);
    await assert.rejects(updated.revalidateBeforeEffect(), "deleting selected global instructions revokes admission");
    await assert.rejects(tool.execute("deleted-fixture-call", {}));
  } finally { updated.release(); }
});

test("durable CLI Bots can message each other", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-messaging-")), daemon = api.createDaemonChats(dir), requests = [];
  let preparingReply = false, unrelatedAvailabilityReads = 0;
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => { if (original === undefined) delete process.env.AIDEN_CLI_ENTRY; else process.env.AIDEN_CLI_ENTRY = original; });
  const server = createServer(async (request, response) => {
    let body = ""; for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body); requests.push(parsed);
    const last = parsed.messages.at(-1), content = JSON.stringify(last.content);
    const call = last.role === "user" && content.includes("Ask Beta for Ping")
      ? { id: "message-beta", name: "message_bot", arguments: { bot: "Beta", message: "Ping" } } : undefined;
    const text = content.includes("<bot_message") ? "Pong" : content.includes("<bot_reply") ? "Beta says Pong" : "Sent";
    if (content.includes("<bot_message")) preparingReply = true;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(`data: ${JSON.stringify({ id: "messaging", object: "chat.completion.chunk", choices: [{ index: 0, delta: call ? { role: "assistant", tool_calls: [{ index: 0, id: call.id, type: "function", function: { name: call.name, arguments: JSON.stringify(call.arguments) } }] } : { role: "assistant", content: text }, finish_reason: null }] })}\n\n`);
    response.write(`data: ${JSON.stringify({ id: "messaging", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: call ? "tool_calls" : "stop" }] })}\n\n`);
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  api.atomicJson(join(dir, "models.json"), { providers: { "cli-test": { api: "openai-completions", baseUrl: `http://127.0.0.1:${server.address().port}/v1`, apiKey: "test-only", models: [{ id: "test", name: "Test", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } });
  let host = await api.createCliBots(dir, daemon);
  t.after(async () => { await host.stop(); await daemon.stop(); });
  daemon.setBots(host);
  const audienceId = "cli:local", notice = await host.application.noticeStatus(audienceId);
  await host.application.acknowledgeNotice(audienceId, { version: notice.version, decision: "customize_first", confirmedForeground: true });
  const bots = [];
  for (const name of ["Alpha", "Beta", "Gamma"]) {
    const catalog = await host.application.capabilityCatalog(audienceId), provider = catalog.providers.find((item) => item.label === "cli-test");
    bots.push(await host.application.createBot({ audienceId, bot: { name, instructions: "Reply briefly", avatar: { version: 1, shape: "wisp", color: "lilac" } }, access: { accessMode: "custom", catalogRevision: catalog.revision, custom: { providerId: provider.id, modelId: provider.models[0].id, fileScopeIds: [], shellEnabled: false, connectionIds: [], skillIds: [], otherCapabilityIds: [] } } }));
  }
  await host.command(["enable-durable"]); await host.stop();
  host = await api.createCliBots(dir, daemon); daemon.setBots(host);
  const readModelAuthority = host.capabilities.getBotModelAuthority.bind(host.capabilities);
  host.capabilities.getBotModelAuthority = async (botId) => {
    if (preparingReply && botId === bots[2].id) unrelatedAvailabilityReads++;
    return readModelAuthority(botId);
  };
  const sent = await host.durable.runtime.send(bots[0].id, { text: "Ask Beta for Ping", requestId: "ask-beta" });
  assert.equal((await host.durable.runtime.awaitReply(bots[0].id, sent.submissionId, AbortSignal.timeout(20_000))).kind, "completed");
  const entries = async (id) => api.projectBotTranscript((await (await host.durable.runtime.conversation(id)).context(api.BACKGROUND_CONTEXT)).entries);
  const deadline = Date.now() + 10_000;
  while (!(await entries(bots[0].id)).some((entry) => entry.type === "assistant" && entry.text === "Beta says Pong")) {
    if (Date.now() > deadline) assert.fail(`Bot reply did not arrive: ${JSON.stringify({entries: await entries(bots[0].id), state: await host.durable.runtime.state(bots[0].id), requests: requests.map((request) => request.messages.at(-1)), ledger: JSON.parse(readFileSync(join(dir, "bots/bot-messages.json")))})}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  preparingReply = false;
  assert.equal(unrelatedAvailabilityReads, 0, "reply preparation must not inspect an unrelated Bot's availability");
  const incoming = (await entries(bots[1].id)).find((entry) => entry.type === "bot_message");
  assert.equal(incoming.text, "Ping");
  assert.equal(incoming.botId, bots[0].id);
  const reply = (await entries(bots[0].id)).find((entry) => entry.type === "bot_message" && entry.kind === "reply");
  assert.equal(reply.text, "Pong");
  assert.ok(requests[0].tools.some((tool) => tool.function.name === "message_bot"));
  assert.ok(requests.find((request) => JSON.stringify(request.messages.at(-1).content).includes("<bot_reply")).tools.every((tool) => tool.function.name !== "message_bot"));
  const offeredNames = new Set(requests.flatMap((request) => request.tools.map((tool) => tool.function.name)));
  assert.equal(offeredNames.has("ask_user_question"), false, "durable CLI Bots have no ordinary-chat questionnaire authority");
  assert.equal(offeredNames.has("request_access"), false, "CLI has no temporary-access cards");
  assert.equal(offeredNames.has("propose_plan"), false, "CLI does not host plan approvals");
  assert.equal(offeredNames.has("plan_step"), false, "CLI does not install plan tools");
  assert.equal(statSync(join(dir, "bots/bot-messages.json")).mode & 0o777, 0o600);

  // Once accepted, an absent identity must fail before opening its session.
  // Keep list() unchanged so the full posting roster still sees both Bots.
  const absentId = "10000000-0000-4000-8000-000000000008";
  const accepted = await host.durable.messages.post({ fromBotId: bots[0].id, target: bots[1].id,
    message: "Ping", deliveryId: absentId, runRequestIds: [undefined] });
  assert.equal(accepted.status, "sent");
  const getBot = host.botStore.get;
  const state = host.durable.runtime.state;
  const beforeAbsent = requests.length;
  let absentSessionReads = 0;
  host.botStore.get = async id => id === bots[1].id ? null : getBot(id);
  host.durable.runtime.state = async id => {
    if (id === bots[1].id) absentSessionReads++;
    return state(id);
  };
  try {
    const missingDeadline = Date.now() + 10_000;
    const missingRow = () => JSON.parse(readFileSync(join(dir, "bots/bot-messages.json"))).rows.find(row => row.id === absentId);
    while (missingRow()?.status !== "failed") {
      if (Date.now() > missingDeadline) assert.fail("Missing Bot identity did not settle its accepted delivery");
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    assert.equal(absentSessionReads, 0, "the real CLI existence port refuses an absent Bot before session inspection");
    assert.equal(requests.length, beforeAbsent, "no model call starts for the absent identity");
  } finally {
    host.botStore.get = getBot;
    host.durable.runtime.state = state;
  }

  // Exercise the actual CLI HTTPS adapter, including an older paired device.
  const scheduler = api.createCliScheduler(dir);
  const remote = await api.createCliRemote(dir, daemon, scheduler, { bots: host, discovery: { async start() {}, stop() {} } });
  t.after(async () => { await remote.stop(); await scheduler.service.stopAndSettle(); rmSync(dir, { recursive: true, force: true }); });
  await remote.start();
  const { lanPort } = await remote.service.status(), ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  const modern = await remote.state.issueDevice({ name: "Messaging phone", type: "iphone", clientVersion: "test", capabilities: ["server:read", "chat:read", "bot:read", "bot:write", "bot:messaging"], acceptsBotCapabilities: true });
  const older = await remote.state.issueDevice({ name: "Older phone", type: "iphone", clientVersion: "test", capabilities: ["server:read", "chat:read", "bot:read", "bot:write"], acceptsBotCapabilities: true });
  const request = (device, path, method = "GET", body, headers = {}) => new Promise((resolve, reject) => {
    const req = httpsRequest({ hostname: "127.0.0.1", port: lanPort, ca, path: `/api/aiden/v1${path}`, method,
      headers: { authorization: `Bearer ${device.credential}`, "aiden-protocol-version": "1", ...(body ? { "content-type": "application/json" } : {}), ...headers } }, (response) => {
      let data = ""; response.on("data", (chunk) => { data += chunk; }); response.on("end", () => resolve({ status: response.statusCode, data: JSON.parse(data) }));
    });
    req.setTimeout(15_000, () => req.destroy(new Error(`Messaging request timed out: ${path}`)));
    req.on("error", reject); req.end(body ? JSON.stringify(body) : undefined);
  });
  const capabilities = await request(modern, "/server");
  assert.equal(capabilities.status, 200);
  assert.equal(capabilities.data.serverCapabilities.includes("bot:allowed"), false, "CLI never advertises desktop remembered approvals");
  assert.equal((await request(modern, `/bots/${bots[0].id}/allowed`)).status, 404, "CLI supplies no remembered-approval endpoint");
  const list = await request(modern, "/bots");
  assert.equal(list.status, 200); assert.deepEqual(list.data.messaging, { enabled: true });
  assert.equal((await request(older, "/bots")).data.messaging, undefined);
  const detail = await request(modern, `/bots/${bots[0].id}`);
  assert.deepEqual(detail.data.botMessaging, { receive: true, send: true });
  assert.equal((await request(older, `/bots/${bots[0].id}`)).data.botMessaging, undefined);
  assert.equal((await request(older, "/bots/messaging", "PUT", { enabled: false })).status, 403);
  assert.equal((await request(modern, "/bots/messaging", "PUT", { enabled: "false" })).status, 400);
  assert.deepEqual((await request(modern, "/bots/messaging", "PUT", { enabled: false })).data, { enabled: false });
  assert.equal(JSON.parse(readFileSync(join(dir, "aiden.json"))).botMessaging, false);
  const post = (deliveryId) => host.durable.messages.post({ fromBotId: bots[0].id, target: bots[1].id, message: "Ping", deliveryId, runRequestIds: [undefined] });
  assert.equal((await post("10000000-0000-4000-8000-000000000001")).code, "switched_off");
  assert.deepEqual((await request(modern, "/bots/messaging", "PUT", { enabled: true })).data, { enabled: true });
  assert.equal(Object.hasOwn(JSON.parse(readFileSync(join(dir, "aiden.json"))), "botMessaging"), false);
  const patched = await request(modern, `/bots/${bots[0].id}`, "PATCH", { botMessaging: { send: false } }, { "if-match": detail.data.revision });
  assert.equal(patched.status, 200, JSON.stringify(patched));
  assert.deepEqual(patched.data.botMessaging, { receive: true, send: false });
  assert.equal((await post("10000000-0000-4000-8000-000000000002")).code, "switched_off");
  const restored = await request(modern, `/bots/${bots[0].id}`, "PATCH", { botMessaging: { send: true } }, { "if-match": patched.data.revision });
  assert.equal(restored.status, 200, JSON.stringify(restored));
  assert.equal((await host.botStore.get(bots[0].id)).messagesOtherBots, undefined, "on is represented by absence");

  const receiveDetail = await request(modern, `/bots/${bots[1].id}`);
  const receiveOff = await request(modern, `/bots/${bots[1].id}`, "PATCH", { botMessaging: { receive: false } }, { "if-match": receiveDetail.data.revision });
  assert.equal(receiveOff.status, 200, JSON.stringify(receiveOff));
  assert.deepEqual(receiveOff.data.botMessaging, { receive: false, send: true });
  assert.equal((await post("10000000-0000-4000-8000-000000000003")).code, "switched_off");
  const receiveOn = await request(modern, `/bots/${bots[1].id}`, "PATCH", { botMessaging: { receive: true } }, { "if-match": receiveOff.data.revision });
  assert.equal(receiveOn.status, 200, JSON.stringify(receiveOn));
  const beforeChecks = requests.length;
  await host.command(["pause", bots[1].id]);
  assert.equal((await post("10000000-0000-4000-8000-000000000004")).code, "bot_paused");
  await host.command(["unpause", bots[1].id]);
  api.atomicJson(join(dir, "aiden.json"), { spendingLimits: { botMonthUsd: 1 } });
  const spending = api.createCliBotSpending(dir);
  spending.register(bots[1].id, { local: false, provider: { id: "cli-test" }, models: { checkAuth: async () => ({ type: "api_key" }) } });
  await spending.record(bots[1].id, [undefined], { usage: { cost: { total: 1.25 } } });
  assert.equal((await post("10000000-0000-4000-8000-000000000005")).code, "spending_limit");
  writeFileSync(join(dir, "spending.json"), "broken");
  assert.equal((await post("10000000-0000-4000-8000-000000000006")).code, "unavailable");
  assert.equal(readFileSync(join(dir, "spending.json"), "utf8"), "broken");
  rmSync(join(dir, "spending.json"));
  assert.equal(requests.length, beforeChecks, "switches, availability and spending checks never invoke a provider");

  // Public CLI approval output must omit the host's private run and input provenance.
  const pending = host.durable.approvals.requestOutcome({ botId: bots[0].id, waitId: "private-approval", toolCallId: "private-tool", toolName: "test", summary: "Allow test?", signal: undefined,
    owner: { runId: "private-run", inputs: [{ submissionId: "private-submission", requestId: "private-input" }] } });
  assert.deepEqual(await host.command(["approvals", bots[0].id]), [{ botId: bots[0].id, waitId: "private-approval", toolCallId: "private-tool", toolName: "test", summary: "Allow test?" }]);
  host.durable.approvals.decide("private-approval", "deny"); await pending;

  await host.durable.runtime.deleteBot(bots[1].id);
  assert.equal(await host.botStore.get(bots[1].id), null);
  assert.ok(readdirSync(join(dir, "bots/.bot-messages.json.pending-purges")).length > 0);
  assert.equal((await post("10000000-0000-4000-8000-000000000007")).code, "unknown_bot");
});
