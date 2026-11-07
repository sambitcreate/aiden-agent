import assert from "node:assert/strict";
import test from "node:test";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { request } from "node:https";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { observeQuestionTls } from "./question-tls-observer.mjs";

if (!process.env.AIDEN_TEST_SETUP_HOME || homedir() !== process.env.AIDEN_TEST_SETUP_HOME) throw new Error("An owned setup HOME is required.");
const entry = fileURLToPath(new URL("../../dist/app/embedded-host.js", import.meta.url));

test("private setup persists across auth cancellation and EOF, then reaches a real Pi prompt", { timeout: 60_000 }, async t => {
  const root = homedir(), agent = join(root, "agent"), config = join(root, "config"), project = join(root, "project");
  for (const path of [agent, config, project]) mkdirSync(path, { mode: 0o700 });
  const children = [], requests = [], profileName = "AsterProfileSentinelNine", agentGuidance = "AgentGuidanceSentinelSeven", projectGuidance = "ProjectGuidanceSentinelEight", configGuidance = "ConfigGuidanceSentinelSix";
  writeFileSync(join(agent, "aiden.json"), JSON.stringify({ memoryEnabled: false }), { mode: 0o600 });
  writeFileSync(join(agent, "AGENTS.md"), agentGuidance, { mode: 0o600 });
  writeFileSync(join(config, "AGENTS.md"), configGuidance, { mode: 0o600 });
  writeFileSync(join(project, "AGENTS.md"), projectGuidance, { mode: 0o600 });
  const provider = createServer(async (req, res) => {
    let body = ""; for await (const chunk of req) body += chunk;
    requests.push({ path: req.url, body: JSON.parse(body) });
    res.writeHead(200, { "content-type": "text/event-stream" });
    for (const [delta, finish] of [[{ role: "assistant", content: "Setup prompt observed" }, null], [{}, "stop"]]) {
      res.write(`data: ${JSON.stringify({ id: "setup", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`);
    }
    res.end("data: [DONE]\n\n");
  });
  await new Promise(resolve => provider.listen(0, "127.0.0.1", resolve));
  t.after(async () => {
    for (const host of children) if (!host.exited) {
      host.child.stdin.end(); const fallback = setTimeout(() => host.child.kill("SIGKILL"), 5_000);
      await host.done; clearTimeout(fallback);
    }
    provider.closeAllConnections(); await new Promise(resolve => provider.close(resolve));
  });
  writeFileSync(join(agent, "models.json"), JSON.stringify({ providers: { "setup-fixture": { api: "openai-completions", baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, apiKey: "synthetic-only",
    models: [{ id: "fixture", name: "Fixture", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } }), { mode: 0o600 });

  async function launch() {
    const child = spawn(process.execPath, [entry], { cwd: root, env: { HOME: root, PATH: process.env.PATH, TMPDIR: process.env.TMPDIR,
      AIDEN_CONFIG_DIR: config, AIDEN_CODING_AGENT_DIR: agent, AIDEN_ANALYTICS: "0", DO_NOT_TRACK: "1" }, stdio: ["pipe", "pipe", "pipe"] });
    const host = { child, exited: false }, frames = [], listeners = new Set(); let buffer = "", failed = false;
    const notify = () => { for (const listener of [...listeners]) listener(); };
    host.done = new Promise(resolve => { child.once("error", () => { failed = true; host.exited = true; notify(); resolve(null); }); child.once("close", code => { host.exited = true; notify(); resolve(code); }); });
    children.push(host); child.stderr.on("data", () => {}); child.stdin.on("error", () => {});
    child.stdout.setEncoding("utf8").on("data", chunk => {
      buffer += chunk; if (buffer.length > 1_048_576) { failed = true; buffer = ""; notify(); return; }
      let end;
      while ((end = buffer.indexOf("\n")) >= 0) { try { frames.push(JSON.parse(buffer.slice(0, end))); } catch { failed = true; } buffer = buffer.slice(end + 1); }
      notify();
    });
    host.next = async predicate => {
      const deadline = setTimeout(() => { failed = true; notify(); }, 15_000);
      try {
        for (;;) {
          const index = frames.findIndex(predicate);
          if (index >= 0) return frames.splice(index, 1)[0];
          assert.ok(!failed && !host.exited, "Private setup channel became unavailable.");
          let listener; try { await new Promise(resolve => { listener = resolve; listeners.add(listener); }); } finally { listeners.delete(listener); }
        }
      } finally { clearTimeout(deadline); }
    };
    host.rpc = async (method, params = {}) => {
      const id = randomUUID(); child.stdin.write(JSON.stringify({ id, method, params }) + "\n");
      return host.next(frame => frame.type === "response" && frame.id === id);
    };
    host.ready = await host.next(frame => frame.type === "ready");
    return host;
  }
  async function json(host, suffix, body) {
    const encoded = host.ready.connection.trust.caCertificateDerBase64;
    const ca = `-----BEGIN CERTIFICATE-----\n${encoded.match(/.{1,64}/g).join("\n")}\n-----END CERTIFICATE-----\n`;
    return new Promise((resolve, reject) => {
      const req = request(host.ready.connection.endpoint + suffix, { ca, signal: AbortSignal.timeout(15_000), method: body ? "POST" : "GET",
        headers: { Authorization: `Bearer ${host.ready.credential}`, "aiden-protocol-version": "1", ...(body ? { "content-type": "application/json", "idempotency-key": randomUUID() } : {}) } }, res => {
        let value = ""; res.setEncoding("utf8").on("data", chunk => { value += chunk; });
        res.on("end", () => { try { resolve({ status: res.statusCode, body: suffix.includes("/events?") ? value : JSON.parse(value) }); } catch { reject(new Error("Invalid setup fixture response")); } });
      }); observeQuestionTls(req, ca); req.on("error", reject); req.end(body ? JSON.stringify(body) : undefined);
    });
  }
  let host = await launch(), state = (await host.rpc("onboarding.get")).result;
  assert.equal(state.profile, null); assert.equal(state.onboarding.outcome, "incomplete");
  state = (await host.rpc("onboarding.saveProfile", { revision: state.revision, name: profileName })).result;
  assert.equal(state.profile.name, profileName); assert.equal(state.onboarding.providerReady, false);
  assert.equal((await host.rpc("onboarding.finish", { revision: state.revision, outcome: "completed" })).error.code, "request_failed");
  state = (await host.rpc("onboarding.setStep", { revision: state.revision, step: "provider", selectedProviderId: "setup-fixture" })).result;
  state = (await host.rpc("onboarding.finish", { revision: state.revision, outcome: "completed" })).result;
  assert.equal(state.onboarding.outcome, "completed"); assert.equal(state.onboarding.lastSatisfiedStep, "tour");
  const persisted = readFileSync(join(agent, "aiden.json"), "utf8"), firstRevision = state.revision;
  const auth = { providerId: "openai", authType: "api_key", flowId: randomUUID() };
  await host.rpc("auth.start", auth);
  const prompt = await host.next(frame => frame.type === "auth" && frame.channel === "providers:auth:prompt" && frame.value.flowId === auth.flowId);
  assert.equal(prompt.value.type, "secret");
  assert.equal((await host.rpc("auth.cancel", auth)).result.cancelled, true);
  await host.next(frame => frame.type === "auth" && frame.channel === "providers:auth:done" && frame.value.flowId === auth.flowId);
  assert.equal((await host.rpc("auth.respond", { ...auth, promptId: prompt.value.promptId, value: "never-committed-synthetic" })).error.code, "request_failed");
  assert.equal(readFileSync(join(agent, "aiden.json"), "utf8"), persisted);
  assert.equal(requests.length, 0, "setup and cancelled auth must not generate inference");
  const pending = { ...auth, flowId: randomUUID() }; await host.rpc("auth.start", pending);
  await host.next(frame => frame.type === "auth" && frame.channel === "providers:auth:prompt" && frame.value.flowId === pending.flowId);
  host.child.stdin.end(); assert.equal(await host.done, 0);
  host = await launch();
  state = (await host.rpc("onboarding.get")).result;
  assert.equal(state.onboarding.outcome, "completed"); assert.equal(state.profile.name, profileName);
  assert.equal((await host.rpc("onboarding.finish", { revision: firstRevision, outcome: "deferred" })).error.code, "request_failed");
  const status = (await host.rpc("status")).result;
  assert.equal(status.providers.find(provider => provider.id === "openai").configured, false);
  const workspace = (await host.rpc("workspace.add", { path: project })).result;
  assert.equal(workspace.permission, "ask");
  assert.equal(requests.length, 0);
  const chat = await json(host, "/chats", { workspaceId: workspace.id, providerId: "setup-fixture", modelId: "fixture" });
  assert.equal(chat.status, 201);
  const turn = await json(host, `/chats/${chat.body.id}/turns`, { text: "Report the setup prompt", providerId: "setup-fixture", modelId: "fixture" });
  assert.equal(turn.status, 202);
  const events = await json(host, `/streams/${turn.body.streamId}/events?after=0`);
  assert.match(events.body, /event: done/u); assert.equal(requests.length, 1);
  const messages = JSON.stringify(requests[0].body.messages);
  assert.ok(messages.includes(agentGuidance)); assert.ok(messages.includes(projectGuidance));
  assert.equal(messages.includes(profileName), false, "display profile persistence must not invent prompt-name injection");
  // This is an inventory measurement, not an assertion that missing guidance is correct.
  process.stdout.write(`Setup prompt inventory: ${JSON.stringify({ profileNameInjected: messages.includes(profileName), agentGuidance: messages.includes(agentGuidance), workspaceGuidance: messages.includes(projectGuidance), portableConfigGuidance: messages.includes(configGuidance) })}\n`);
  const history = await json(host, `/chats/${chat.body.id}`);
  assert.equal(history.body.messages.at(-1).text, "Setup prompt observed");
  host.child.stdin.end(); assert.equal(await host.done, 0);
});
