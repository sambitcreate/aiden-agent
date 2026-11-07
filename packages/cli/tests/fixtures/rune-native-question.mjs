// Manual composition gate. Requires the matching native driver and built CLI.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { constants, accessSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { request } from "node:https";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
if (args.length !== 2 || args[0] !== "--binary" || !isAbsolute(args[1])) {
  process.stderr.write("Usage: node rune-native-question.mjs --binary /absolute/native-binary\n");
  process.exit(1);
}
const binary = args[1];
try { accessSync(binary, constants.X_OK); assert.ok(statSync(binary).isFile()); }
catch { process.stderr.write("Native question binary is not an executable file.\n"); process.exit(1); }

const questions = [{ question: "Choose a route.", header: "Route", multiSelect: false, options: [
  { label: "Safe (Recommended)", description: "Use the safe route" },
  { label: "Fast", description: "Use the fast route" },
] }];
const root = mkdtempSync(join(tmpdir(), "rune-native-question-"));
const home = join(root, "home"), agent = join(root, "agent"), config = join(root, "config");
const paths = [home, agent, config, join(root, "cache"), join(root, "data"), join(root, "state"), join(root, "tmp")];
for (const path of paths) mkdirSync(path, { mode: 0o700 });
const env = { PATH: process.env.PATH, HOME: home, TMPDIR: join(root, "tmp"), LANG: "en_US.UTF-8",
  XDG_CONFIG_HOME: config, XDG_CACHE_HOME: join(root, "cache"), XDG_DATA_HOME: join(root, "data"), XDG_STATE_HOME: join(root, "state"),
  AIDEN_CODING_AGENT_DIR: agent, AIDEN_CONFIG_DIR: config, AIDEN_ANALYTICS: "0", DO_NOT_TRACK: "1" };
const abort = new AbortController(), outer = setTimeout(() => abort.abort(), 60_000);
let stage = "provider setup", host, native, provider, passed = false;
const requests = [];

function wait(promise) {
  let cancel;
  const stopped = new Promise((_, reject) => {
    cancel = () => reject(new Error("Composition deadline reached."));
    if (abort.signal.aborted) cancel(); else abort.signal.addEventListener("abort", cancel, { once: true });
  });
  return Promise.race([promise, stopped]).finally(() => abort.signal.removeEventListener("abort", cancel));
}
function childProcess(executable, argv) {
  const child = spawn(executable, argv, { cwd: root, env, stdio: ["pipe", "pipe", "pipe"] });
  const state = { child, exited: false };
  state.done = new Promise(resolve => {
    child.once("error", () => { state.exited = true; resolve({ code: null, signal: null, spawnError: true }); });
    child.once("close", (code, signal) => { state.exited = true; resolve({ code, signal }); });
  });
  // Native/host diagnostics can contain the private credential. Never forward them.
  child.stderr.on("data", () => {});
  child.stdin.on("error", () => {});
  return state;
}
function hostChannel(state) {
  let buffer = "", failed = false;
  const frames = [], listeners = new Set();
  const notify = () => { for (const listener of [...listeners]) listener(); };
  state.child.stdout.setEncoding("utf8").on("data", chunk => {
    buffer += chunk;
    if (buffer.length > 1_048_576) { failed = true; buffer = ""; notify(); return; }
    let end;
    while ((end = buffer.indexOf("\n")) >= 0) {
      try { frames.push(JSON.parse(buffer.slice(0, end))); }
      catch { failed = true; }
      buffer = buffer.slice(end + 1);
    }
    notify();
  });
  state.done.then(notify);
  return async () => {
    while (!frames.length) {
      assert.ok(!failed && !state.exited, "Private host channel became unavailable.");
      let listener;
      try { await wait(new Promise(resolve => { listener = resolve; listeners.add(listener); })); }
      finally { listeners.delete(listener); }
    }
    assert.equal(failed, false);
    return frames.shift();
  };
}
function get(ready, suffix) {
  const encoded = ready.connection.trust.caCertificateDerBase64;
  const pem = `-----BEGIN CERTIFICATE-----\n${encoded.match(/.{1,64}/g).join("\n")}\n-----END CERTIFICATE-----\n`;
  return wait(new Promise((resolve, reject) => {
    const req = request(ready.connection.endpoint + suffix, { ca: pem, signal: abort.signal,
      headers: { Authorization: `Bearer ${ready.credential}`, "aiden-protocol-version": "1" } }, response => {
      let body = "";
      response.setEncoding("utf8").on("data", chunk => { body += chunk; if (body.length > 1_048_576) req.destroy(new Error("Host response exceeded fixture bound.")); });
      response.on("error", reject);
      response.on("end", () => { try { resolve({ status: response.statusCode, body: JSON.parse(body) }); } catch { reject(new Error("Invalid host response.")); } });
    });
    req.setTimeout(15_000, () => req.destroy(new Error("Host request deadline reached.")));
    req.on("error", reject); req.end();
  }));
}

try {
  provider = createServer(async (req, res) => {
    // Count every arrival, including startup GETs and malformed request bodies.
    const received = { path: req.url, method: req.method, body: null };
    requests.push(received);
    try {
      let text = "";
      for await (const chunk of req) { text += chunk; if (text.length > 1_048_576) throw new Error(); }
      const body = JSON.parse(text); received.body = body;
      const asking = body.messages.at(-1).role === "user";
      const delta = asking ? { role: "assistant", tool_calls: [{ index: 0, id: "native-question", type: "function",
        function: { name: "ask_user_question", arguments: JSON.stringify({ questions }) } }] } : { role: "assistant", content: "Question complete" };
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const [content, finish] of [[delta, null], [{}, asking ? "tool_calls" : "stop"]]) {
        res.write(`data: ${JSON.stringify({ id: "native-question", object: "chat.completion.chunk", choices: [{ index: 0, delta: content, finish_reason: finish }] })}\n\n`);
      }
      res.end("data: [DONE]\n\n");
    } catch { res.writeHead(500); res.end(); }
  });
  await wait(new Promise((resolve, reject) => { provider.once("error", reject); provider.listen(0, "127.0.0.1", resolve); }));
  writeFileSync(join(agent, "models.json"), JSON.stringify({ providers: { "question-process": {
    api: "openai-completions", baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, apiKey: "synthetic-only",
    models: [{ id: "fixture", name: "Fixture", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }],
  } } }), { mode: 0o600 });

  stage = "embedded host startup";
  const entry = fileURLToPath(new URL("../../dist/app/embedded-host.js", import.meta.url));
  host = childProcess(process.execPath, [entry]);
  const next = hostChannel(host), ready = await next();
  assert.equal(ready.type, "ready"); assert.equal(ready.protocolVersion, 1);
  assert.equal(new URL(ready.connection.endpoint).hostname, "127.0.0.1");
  assert.equal(ready.connection.trust.mode, "private-ca");
  assert.equal(typeof ready.credential, "string"); assert.ok(ready.credential.length > 0);
  assert.equal(requests.length, 0, "Startup must not call the provider.");
  const server = await get(ready, "/server"); assert.equal(server.status, 200);
  assert.ok(server.body.features.includes("chat-question-prompts-v1"));
  const models = await get(ready, "/models"); assert.equal(models.status, 200);
  assert.ok(models.body.providers.find(p => p.id === "question-process")?.models.some(m => m.id === "fixture"));
  host.child.stdin.write('{"id":"scratch","method":"workspace.scratch","params":{}}\n');
  const scratch = await next(); assert.equal(scratch.id, "scratch"); assert.ok(scratch.result?.id);
  const workspaces = await get(ready, "/workspaces");
  assert.equal(workspaces.status, 200); assert.equal(workspaces.body.workspaces.length, 1);
  assert.equal(workspaces.body.workspaces[0].id, scratch.result.id);
  assert.equal(workspaces.body.workspaces[0].noWorkspace, true);
  const empty = await get(ready, `/chats?workspaceId=${encodeURIComponent(scratch.result.id)}`);
  assert.equal(empty.status, 200); assert.deepEqual(empty.body.chats, []);
  assert.equal(requests.length, 0, "Profile, catalog and scratch setup must not call the provider.");

  stage = "native Runtime and Controller question journey";
  const channel = join(root, "private-connection.json");
  writeFileSync(channel, JSON.stringify({ connection: ready.connection, credential: ready.credential }), { mode: 0o600, flag: "wx" });
  assert.equal(statSync(channel).mode & 0o777, 0o600);
  native = childProcess(binary, ["--verify-managed-question", channel]);
  native.child.stdin.end(); native.child.stdout.on("data", () => {});
  let nativeTimedOut = false;
  const nativeDeadline = setTimeout(() => { nativeTimedOut = true; native.child.kill("SIGKILL"); }, 15_000);
  let outcome;
  try { outcome = await wait(native.done); }
  finally { clearTimeout(nativeDeadline); }
  assert.equal(nativeTimedOut, false, "Native journey exceeded its existing deadline.");
  assert.equal(outcome.code, 0, "Native Runtime/Controller assertions failed.");
  assert.equal(outcome.signal, null);

  stage = "provider and authoritative host outcomes";
  assert.equal(requests.length, 2, "Exactly one question and one continuation are required.");
  assert.ok(requests.every(r => r.method === "POST" && r.path === "/v1/chat/completions" && r.body?.model === "fixture"));
  assert.ok(requests[0].body.tools.some(tool => tool.function.name === "ask_user_question"));
  assert.equal(requests[1].body.messages.at(-1).role, "tool");
  assert.equal(requests[1].body.messages.at(-1).content, "1. Choose a route.\nAnswer: Safe (Recommended)");
  const listed = await get(ready, `/chats?workspaceId=${encodeURIComponent(scratch.result.id)}`);
  assert.equal(listed.status, 200); assert.equal(listed.body.chats.length, 1);
  const history = await get(ready, `/chats/${encodeURIComponent(listed.body.chats[0].id)}`);
  assert.equal(history.status, 200);
  const reply = history.body.messages.at(-1); assert.equal(reply.role, "assistant"); assert.equal(reply.content, "Question complete");
  const recaps = history.body.messages.flatMap(message => message.timeline?.steps ?? []).filter(step => step.toolName === "ask_user_question").map(step => step.questionnaire);
  assert.deepEqual(recaps, [{ version: 1, outcome: "answered", items: [{ question: "Choose a route.", header: "Route", kind: "option", answers: ["Safe"] }] }]);

  stage = "owned host EOF shutdown";
  host.child.stdin.end();
  const stopped = await wait(host.done); assert.equal(stopped.code, 0); assert.equal(stopped.signal, null);
  const remote = JSON.parse(readFileSync(join(agent, "remote.json"), "utf8"));
  assert.ok(remote.devices.find(device => device.id === ready.connection.deviceId)?.revokedAt);
  assert.equal(requests.length, 2);
  passed = true;
} catch {
  // Never print exceptions, private-channel frames, HTTP bodies or child output.
  process.stderr.write(`Native question composition failed during ${stage}.\n`);
  process.exitCode = 1;
} finally {
  clearTimeout(outer);
  for (const state of [native, host]) if (state && !state.exited) { state.child.kill("SIGKILL"); await state.done; }
  if (provider?.listening) { provider.closeAllConnections(); await new Promise(resolve => provider.close(resolve)); }
  rmSync(root, { recursive: true, force: true });
}
if (passed) process.stdout.write('Native question composition passed: startup calls 0, provider requests 2, raw answer and authoritative recap verified, owned host shutdown clean.\n');
