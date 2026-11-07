// Manual composition gate: the native verifier owns Host::start and its private pipe.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { X509Certificate } from "node:crypto";
import { constants, accessSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";
import { assertSetupPrompt, assertStoppedSetupLaunches } from "./native-setup-oracles.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || args[0] !== "--binary" || !isAbsolute(args[1])) {
  process.stderr.write("Usage: node rune-native-setup.mjs --binary /absolute/native-binary\n"); process.exit(1);
}
const binary = args[1];
try { accessSync(binary, constants.X_OK); assert.ok(lstatSync(binary).isFile()); }
catch { process.stderr.write("Native setup binary is not an executable file.\n"); process.exit(1); }
if (process.versions.node !== "22.23.4") { process.stderr.write("Native setup fixture requires pinned Node 22.23.4.\n"); process.exit(1); }

const root = mkdtempSync(join(tmpdir(), "rune-native-setup-")), home = join(root, "home");
// Exact native paths matter: the trimmed sibling is a different real folder.
const project = join(home, "chosen", "project "), trimmedSibling = join(home, "chosen", "project");
const existingProject = join(home, "existing", "project");
const managed = join(home, "Library/Application Support/Aiden Rune/host"), agent = join(managed, "agent"), config = join(managed, "config");
for (const path of [home, project, trimmedSibling, existingProject, agent, config, join(root, "tmp")]) mkdirSync(path, { recursive: true, mode: 0o700 });
writeFileSync(join(agent, "workspaces.json"), JSON.stringify([{ id: "workspace_existing", name: "project", folderPath: realpathSync(existingProject), access: "ask", createdAt: 1, updatedAt: 1 }]), { mode: 0o600, flag: "wx" });
const homeMarker = join(home, ".aiden-rune-setup-fixture"), projectMarker = join(project, ".aiden-rune-setup-project");
writeFileSync(homeMarker, "managed-setup-fixture-v1\n", { mode: 0o600, flag: "wx" });
writeFileSync(projectMarker, "owned-setup-project-v1\n", { mode: 0o600, flag: "wx" });
const abort = new AbortController(), outer = setTimeout(() => abort.abort(), 60_000);
const requests = [], logs = new Map();
let stage = "synthetic provider setup", provider, native, outcome, nativeTimedOut = false, passed = false;
function capture(name, chunk) {
  const log = logs.get(name) ?? { chunks: [], kept: 0, total: 0 }, bytes = Buffer.from(chunk);
  log.total += bytes.length;
  const kept = bytes.subarray(0, Math.max(0, 65_536 - log.kept));
  if (kept.length) { log.chunks.push(Buffer.from(kept)); log.kept += kept.length; }
  logs.set(name, log);
}
function wait(promise) {
  let cancel;
  const stopped = new Promise((_, reject) => {
    cancel = () => reject(new Error("Setup composition deadline reached."));
    if (abort.signal.aborted) cancel(); else abort.signal.addEventListener("abort", cancel, { once: true });
  });
  return Promise.race([promise, stopped]).finally(() => abort.signal.removeEventListener("abort", cancel));
}
const leaseReleased = () => !existsSync(join(agent, "serve.lock")) && !existsSync(join(agent, "serve.sock"));
async function waitForLeaseCleanup() {
  const deadline = Date.now() + 5_000;
  while (!leaseReleased() && Date.now() < deadline) await new Promise(resolve => setTimeout(resolve, 25));
}

try {
  provider = createServer(async (req, res) => {
    const received = { method: req.method, path: req.url, body: null }; requests.push(received);
    try {
      let text = "";
      for await (const chunk of req) { text += chunk; if (text.length > 1_048_576) throw new Error(); }
      received.body = JSON.parse(text);
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const [delta, finish] of [[{ role: "assistant", content: "Setup complete" }, null], [{}, "stop"]]) {
        res.write(`data: ${JSON.stringify({ id: "managed-setup", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`);
      }
      res.end("data: [DONE]\n\n");
    } catch { if (!res.destroyed) { if (!res.headersSent) res.writeHead(400); res.end(); } }
  });
  await wait(new Promise((resolve, reject) => { provider.once("error", reject); provider.listen(0, "127.0.0.1", resolve); }));
  writeFileSync(join(agent, "models.json"), JSON.stringify({ providers: { "setup-process": {
    api: "openai-completions", baseUrl: `http://127.0.0.1:${provider.address().port}/v1`, apiKey: "synthetic-only",
    models: [{ id: "fixture", name: "Fixture", reasoning: false, input: ["text"], contextWindow: 32000, maxTokens: 4096,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }],
  } } }), { mode: 0o600, flag: "wx" });
  writeFileSync(join(agent, "aiden.json"), JSON.stringify({ memoryEnabled: false }), { mode: 0o600, flag: "wx" });
  const privateInput = join(home, "setup-fixture.json");
  writeFileSync(privateInput, JSON.stringify({ profileName: "Rune setup fixture", providerId: "setup-process", workspacePath: realpathSync(project) }), { mode: 0o600, flag: "wx" });
  assert.equal(lstatSync(privateInput).mode & 0o777, 0o600);
  const entry = fileURLToPath(new URL("../../dist/app/embedded-host.js", import.meta.url));
  stage = "native-owned setup, auth cancellation, chat and two host starts";
  const child = spawn(binary, ["--verify-managed-setup", realpathSync(privateInput)], { cwd: root,
    env: { HOME: realpathSync(home), PATH: process.env.PATH, TMPDIR: join(root, "tmp"), USER: "setup-fixture", LANG: "en_US.UTF-8",
      AIDEN_RUNE_NODE: process.execPath, AIDEN_RUNE_HOST_ENTRY: entry, AIDEN_ANALYTICS: "0", DO_NOT_TRACK: "1" }, stdio: ["ignore", "pipe", "pipe"] });
  native = { child, exited: false };
  native.done = new Promise(resolve => {
    child.once("error", () => { native.exited = true; outcome = { code: null, signal: null, spawnError: true }; resolve(outcome); });
    child.once("close", (code, signal) => { native.exited = true; outcome = { code, signal }; resolve(outcome); });
  });
  child.stdout.on("data", chunk => capture("native-stdout.log", chunk));
  child.stderr.on("data", chunk => capture("native-stderr.log", chunk));
  const deadline = setTimeout(() => { nativeTimedOut = true; child.kill("SIGTERM"); }, 30_000);
  try { outcome = await wait(native.done); }
  finally { clearTimeout(deadline); }
  assert.equal(nativeTimedOut, false); assert.equal(outcome.code, 0); assert.equal(outcome.signal, null);

  stage = "independent provider and durable setup outcomes";
  assert.equal(requests.length, 1, "Only the one explicit foreground chat may contact the provider.");
  assert.equal(requests[0].method, "POST"); assert.equal(requests[0].path, "/v1/chat/completions");
  assert.equal(requests[0].body.model, "fixture");
  assertSetupPrompt(requests[0].body.messages);
  assert.equal(JSON.stringify(requests[0].body.messages).includes("Rune setup fixture"), false, "a display profile must not be injected into the prompt");
  const settings = JSON.parse(readFileSync(join(agent, "aiden.json"), "utf8"));
  assert.equal(settings.profileName, "Rune setup fixture");
  assert.deepEqual(settings.onboarding, { version: 2, outcome: "completed", lastSatisfiedStep: "tour", selectedProviderId: "setup-process" });
  const workspaces = JSON.parse(readFileSync(join(agent, "workspaces.json"), "utf8"));
  assert.equal(workspaces.length, 2);
  assert.equal(workspaces.find(workspace => workspace.id === "workspace_existing")?.folderPath, realpathSync(existingProject));
  const selectedWorkspace = workspaces.find(workspace => workspace.folderPath === realpathSync(project));
  assert.ok(selectedWorkspace, "Native selection must preserve the exact chosen folder.");
  assert.equal(selectedWorkspace.access, "ask");
  assert.equal(workspaces.some(workspace => workspace.folderPath === realpathSync(trimmedSibling)), false, "A trimmed sibling must not be registered.");
  const chatsRoot = join(agent, "daemon-chats"), index = JSON.parse(readFileSync(join(chatsRoot, "index.json"), "utf8"));
  assert.equal(index.length, 1); assert.match(index[0].id, /^[A-Za-z0-9_-]+$/u);
  const chat = JSON.parse(readFileSync(join(chatsRoot, `${index[0].id}.json`), "utf8"));
  assert.equal(chat.workspaceId, selectedWorkspace.id);
  assert.equal(chat.messages.filter(message => message.role === "user").length, 1);
  assert.equal(chat.messages.find(message => message.role === "user").content, "Verify managed setup");
  assert.equal(chat.messages.at(-1).role, "assistant"); assert.equal(chat.messages.at(-1).content, "Setup complete");
  const remote = JSON.parse(readFileSync(join(agent, "remote.json"), "utf8"));
  assertStoppedSetupLaunches(remote.devices);
  assert.equal(leaseReleased(), true, "Native Stop must release its managed host lease and socket.");
  assert.equal(readFileSync(homeMarker, "utf8"), "managed-setup-fixture-v1\n");
  assert.equal(readFileSync(projectMarker, "utf8"), "owned-setup-project-v1\n");
  passed = true;
} catch (error) {
  capture("fixture-error.log", error instanceof Error ? error.stack ?? error.message : "Unknown setup fixture failure.");
  process.exitCode = 1;
} finally {
  clearTimeout(outer);
  if (native && !native.exited) {
    native.child.kill("SIGTERM"); let grace;
    await Promise.race([native.done, new Promise(resolve => { grace = setTimeout(resolve, 5_000); })]); clearTimeout(grace);
    if (!native.exited) { native.child.kill("SIGKILL"); await native.done; }
  }
  await waitForLeaseCleanup();
  if (provider?.listening) { provider.closeAllConnections(); await new Promise(resolve => provider.close(resolve)); }
  if (passed) rmSync(root, { recursive: true, force: true });
  else {
    const diagnostics = join(root, "diagnostics");
    try {
      mkdirSync(diagnostics, { mode: 0o700 });
      const keep = (name, bytes) => writeFileSync(join(diagnostics, name), bytes, { mode: 0o600, flag: "wx" });
      for (const [name, log] of logs) keep(name, Buffer.concat(log.chunks));
      for (const name of ["ca-certificate.pem", "server-certificate.pem"]) {
        try {
          const path = join(agent, "remote-tls", name), stat = lstatSync(path);
          if (stat.isFile() && stat.nlink === 1 && stat.size <= 65_536) keep(`owned-${name}`, new X509Certificate(readFileSync(path)).toString());
        } catch { /* Early failure may precede identity creation; no private keys copied. */ }
      }
      const released = leaseReleased(); let ownedHostPid;
      try { const value = JSON.parse(readFileSync(join(agent, "serve.lock/owner.json"), "utf8")); if (Number.isSafeInteger(value.pid)) ownedHostPid = value.pid; } catch { /* A released lease has no owner metadata. */ }
      for (const name of readdirSync(root)) if (name !== "diagnostics") rmSync(join(root, name), { recursive: true, force: true });
      keep("metadata.json", JSON.stringify({ stage, node: process.version, native: outcome ?? null, nativeTimedOut,
        outerAborted: abort.signal.aborted, providerRequests: requests.length, managedLeaseReleased: released, ownedHostPid,
        profileRemoved: true, certificates: "Owned public identity only, not captured native peer bytes.",
        logs: Object.fromEntries([...logs].map(([name, log]) => [name, { keptBytes: log.kept, totalBytes: log.total, truncated: log.total > log.kept }])) }, null, 2));
      process.stderr.write(`Native setup diagnostics retained: ${diagnostics}\n`);
    } catch { rmSync(root, { recursive: true, force: true }); process.stderr.write("Native setup composition failed; private diagnostic retention unavailable.\n"); }
  }
}
if (passed) process.stdout.write("Native setup composition passed: one foreground completion, durable profile/setup/chat, two stopped host starts and isolated markers verified.\n");
