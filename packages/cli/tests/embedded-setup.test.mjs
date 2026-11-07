import assert from "node:assert/strict";
import test from "node:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { PassThrough } from "node:stream";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import * as api from "../dist/parity-test-api.js";

const readyProvider = () => ({ id: "fixture", kind: "openai", label: "Fixture", baseUrl: "http://127.0.0.1:1/v1",
  models: ["model-a"], needsKey: true, hasKey: true });
const emptyState = { version: 2, outcome: "incomplete", lastSatisfiedStep: "none", profileReady: false, providerReady: false };
class Store extends api.JsonStore {
  hook;
  update(mutation, isCurrent, replace) {
    return super.update(async draft => { const value = await mutation(draft); await this.hook?.(); return value; }, isCurrent, replace);
  }
}
function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), "aiden-setup-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const store = new Store(join(dir, "aiden.json"), { memoryEnabled: false });
  let active = true, providers = [readyProvider()];
  const options = { agentDir: dir, store, isCurrent: () => active, listProviders: async () => providers };
  return { dir, store, options, setup: api.createEmbeddedSetup(options),
    cancel() { active = false; }, providers(value) { providers = value; } };
}

function authFixture(f) {
  let provider, release, started, done, destroyed = false, commits = 0, refreshes = 0;
  const listeners = new Set(), frames = [];
  const entered = new Promise(resolve => { started = resolve; });
  const completed = new Promise(resolve => { done = resolve; });
  provider = { id: "fixture", name: "Fixture", auth: { oauth: { login: async () => {
    await new Promise(resolve => { release = resolve; started(); });
    return { type: "oauth", access: "synthetic-access", refresh: "synthetic-refresh", expires: Date.now() + 60_000 };
  } } } };
  const runtime = { getProvider: () => provider, listCredentials: async () => [], registerNativeProvider: next => { provider = next; },
    async login(_id, _type, interaction) { await provider.auth.oauth.login(interaction); commits++; f.providers([readyProvider()]); },
    async refresh(options) { assert.equal(options.allowNetwork, true); refreshes++; return {}; }, logout: async () => {} };
  const auth = api.createCliAuthCoordinator(runtime, async () => {});
  const owner = { id: 1, documentId: randomUUID(), isDestroyed: () => destroyed,
    onInvalidated(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    send(channel, value) { frames.push({ channel, value }); if (channel === "providers:auth:done") done(value); } };
  return { auth, owner, entered, completed, frames, release: () => release(),
    invalidate() { destroyed = true; for (const listener of [...listeners]) listener(); },
    counts: () => ({ commits, refreshes }) };
}

function privateSetupPipe(t, setup) {
  const input = new PassThrough(), output = new PassThrough(), replies = new Map(); let stopped = 0, notify;
  output.setEncoding("utf8").on("data", value => { const frame = JSON.parse(value); replies.set(frame.id, frame); notify?.(); });
  const channel = api.createEmbeddedChannel(input, output, ({ method, params }) => {
    if (method === "onboarding.get") return setup.get(params);
    if (method === "onboarding.saveProfile") return setup.saveProfile(params);
    if (method === "onboarding.setStep") return setup.setStep(params);
    if (method === "onboarding.finish") return setup.finish(params);
    throw new Error("Unexpected method");
  }, () => { stopped++; });
  t.after(() => channel.dispose());
  return { stopped: () => stopped, async request(method, params) {
    const id = randomUUID(); input.write(JSON.stringify({ id, method, params }) + "\n");
    while (!replies.has(id)) await new Promise(resolve => { notify = resolve; });
    return replies.get(id);
  } };
}

test("managed setup reuses desktop durable profile/progress/completion policies", async t => {
  const f = fixture(t), desktopStore = new api.JsonStore(join(f.dir, "desktop.json"), {});
  const settings = { getSettings: () => desktopStore.load(), setSettings: (patch, isCurrent) => desktopStore.update(draft => { Object.assign(draft, patch); return structuredClone(draft); }, isCurrent) };
  const original = api.createOnboardingStateService({ settings, listProviders: async () => [readyProvider()] });
  const profile = api.createProfileService({ ...settings, systemDisplayName: async () => "Unused default" });
  let state = await f.setup.get();
  assert.deepEqual(state.onboarding, emptyState);
  assert.deepEqual(state.onboarding, await original.getOnboardingSnapshot());
  assert.equal(state.profile, null);
  assert.deepEqual(state.availableProviders, [{ id: "fixture", modelCount: 1 }]);
  assert.equal((await f.store.load()).profileName, undefined, "a setup read cannot seed an OS profile name");
  state = await f.setup.saveProfile({ revision: state.revision, name: "  Ada\nLovelace  " });
  await profile.setName("  Ada\nLovelace  "); await original.setOnboardingProgress("profile");
  assert.deepEqual(state.profile, { name: "Ada Lovelace" });
  assert.deepEqual(state.onboarding, await original.getOnboardingSnapshot());
  assert.equal(state.onboarding.providerReady, false, "ambient or stored credentials alone are not progress evidence");
  state = await f.setup.setStep({ revision: state.revision, step: "provider", selectedProviderId: "fixture" });
  await original.setOnboardingProgress("provider", "fixture");
  assert.deepEqual(state.onboarding, await original.getOnboardingSnapshot());
  state = await f.setup.finish({ revision: state.revision, outcome: "completed", selectedProviderId: "fixture" });
  await original.setOnboardingOutcome("completed", "fixture");
  assert.deepEqual(state.onboarding, { version: 2, outcome: "completed", lastSatisfiedStep: "tour", selectedProviderId: "fixture", profileReady: true, providerReady: true });
  assert.deepEqual(state.onboarding, await original.getOnboardingSnapshot());
  const saved = await f.store.load();
  assert.deepEqual({ profileName: saved.profileName, onboarding: saved.onboarding }, await desktopStore.load());
  assert.equal(saved.memoryEnabled, false);
  assert.equal(saved.revision, undefined, "ephemeral authority must not enter the original durable format");
  const reopened = api.createEmbeddedSetup(f.options), restored = await reopened.get();
  assert.deepEqual(restored.onboarding, state.onboarding);
  assert.deepEqual(restored.profile, { name: "Ada Lovelace" });
  await assert.rejects(reopened.finish({ revision: state.revision, outcome: "completed" }), /Setup changed/u);
});

test("explicit provider skip survives restart without becoming completed or ready", async t => {
  const f = fixture(t);
  let state = await f.setup.get();
  await assert.rejects(f.setup.finish({ revision: state.revision, outcome: "deferred" }), /Choose a profile name/u);
  state = await f.setup.saveProfile({ revision: state.revision, name: "Grace" });
  await assert.rejects(f.setup.finish({ revision: state.revision, outcome: "completed" }), /Finish your profile/u);
  state = await f.setup.finish({ revision: state.revision, outcome: "deferred" });
  assert.deepEqual(state.onboarding, { version: 2, outcome: "deferred", lastSatisfiedStep: "profile", profileReady: true, providerReady: false });
  assert.deepEqual((await api.createEmbeddedSetup(f.options).get()).onboarding, state.onboarding);
});

test("live provider loss reopens completed setup and rejects unavailable selection", async t => {
  const f = fixture(t);
  let state = await f.setup.get();
  state = await f.setup.saveProfile({ revision: state.revision, name: "Katherine" });
  f.providers([{ ...readyProvider(), hasKey: false }]);
  await assert.rejects(f.setup.setStep({ revision: state.revision, step: "provider", selectedProviderId: "fixture" }), /not ready/u);
  f.providers([readyProvider()]);
  state = await f.setup.setStep({ revision: state.revision, step: "provider", selectedProviderId: "fixture" });
  state = await f.setup.finish({ revision: state.revision, outcome: "completed" });
  f.providers([{ ...readyProvider(), models: [] }]);
  state = await f.setup.get();
  assert.equal(state.onboarding.outcome, "incomplete"); assert.equal(state.onboarding.providerReady, false);
  assert.deepEqual(state.availableProviders, []);
});

test("setup revisions serialize concurrent changes and reject invented readiness", async t => {
  const f = fixture(t), state = await f.setup.get();
  const outcomes = await Promise.allSettled([
    f.setup.saveProfile({ revision: state.revision, name: "First" }),
    f.setup.saveProfile({ revision: state.revision, name: "Second" }),
  ]);
  assert.equal(outcomes[0].status, "fulfilled"); assert.equal(outcomes[1].status, "rejected");
  assert.equal((await f.store.load()).profileName, "First");
  assert.throws(() => f.setup.setStep({ revision: outcomes[0].value.revision, step: "provider", selectedProviderId: "fixture", providerReady: true }), /Unexpected setup parameter/u);
  assert.throws(() => f.setup.setStep({ revision: outcomes[0].value.revision, step: "bots", selectedProviderId: "fixture" }), /unavailable/u);
  await assert.rejects(f.setup.saveProfile({ revision: outcomes[0].value.revision, name: "\n\t" }), /Enter the name/u);
  assert.equal((await f.store.load()).profileName, "First");
});

test("owner invalidation at the real store commit fence prevents a durable setup effect", async t => {
  const f = fixture(t), state = await f.setup.get(), before = readFileSync(f.store.file, "utf8");
  f.store.hook = () => f.cancel();
  await assert.rejects(f.setup.saveProfile({ revision: state.revision, name: "Too late" }), /cancelled/u);
  assert.equal(readFileSync(f.store.file, "utf8"), before);
  await assert.rejects(f.setup.get(), /no longer active/u);
});

test("partial profile persistence keeps original state and invalidates the old revision", async t => {
  const f = fixture(t), state = await f.setup.get(); let commits = 0;
  f.store.hook = () => { if (++commits === 2) throw new Error("Injected progress persistence failure"); };
  await assert.rejects(f.setup.saveProfile({ revision: state.revision, name: "Saved name" }), /Injected progress/u);
  assert.equal((await f.store.load()).profileName, "Saved name");
  assert.equal((await f.store.load()).onboarding.lastSatisfiedStep, "none");
  await assert.rejects(f.setup.saveProfile({ revision: state.revision, name: "Stale replacement" }), /Setup changed/u);
  f.store.hook = undefined;
  const restored = await f.setup.get();
  assert.equal(restored.profile.name, "Saved name"); assert.equal(restored.onboarding.profileReady, false);
  const finished = await f.setup.saveProfile({ revision: restored.revision, name: "Saved name" });
  assert.equal(finished.onboarding.profileReady, true);
});

test("post-rename directory fsync failure invalidates the original setup revision", async t => {
  const f = fixture(t), state = await f.setup.get(), directory = fs.statSync(f.dir);
  const original = fs.fsyncSync; let injected = false;
  fs.fsyncSync = descriptor => {
    const target = fs.fstatSync(descriptor);
    if (!injected && target.isDirectory() && target.ino === directory.ino && target.dev === directory.dev) {
      injected = true; throw new Error("Injected post-rename directory fsync failure");
    }
    return original(descriptor);
  };
  syncBuiltinESMExports();
  try { await assert.rejects(f.setup.saveProfile({ revision: state.revision, name: "Written before acknowledgement" }), /post-rename/u); }
  finally { fs.fsyncSync = original; syncBuiltinESMExports(); }
  assert.equal(injected, true);
  assert.equal((await f.store.load()).profileName, "Written before acknowledgement");
  const persisted = readFileSync(f.store.file, "utf8");
  await assert.rejects(f.setup.saveProfile({ revision: state.revision, name: "Must not overwrite" }), /Setup changed/u);
  assert.equal(readFileSync(f.store.file, "utf8"), persisted);
  const recovered = await f.setup.get();
  assert.equal(recovered.profile.name, "Written before acknowledgement");
});

test("corrupt durable setup fails closed without replacing the original file", async t => {
  const f = fixture(t), broken = '{"profileName":"Partial';
  writeFileSync(f.store.file, broken, { mode: 0o600 });
  await assert.rejects(f.setup.get(), /Cannot read/u);
  assert.equal(readFileSync(f.store.file, "utf8"), broken);
});

test("twenty thousand usable models remain a small complete provider count on the private pipe", { timeout: 10_000 }, async t => {
  const f = fixture(t); f.providers([{ ...readyProvider(), models: Array.from({ length: 20_000 }, (_, index) => `model-${index}-${"x".repeat(80)}`) }]);
  const pipe = privateSetupPipe(t, f.setup), reply = await pipe.request("onboarding.get", {});
  assert.deepEqual(reply.result.availableProviders, [{ id: "fixture", modelCount: 20_000 }]);
  assert.ok(JSON.stringify(reply).length < 2048);
  assert.equal(pipe.stopped(), 0);
});

test("oversized provider inventories reject every setup response without closing the host channel", { timeout: 10_000 }, async t => {
  const f = fixture(t); let state = await f.setup.get();
  state = await f.setup.saveProfile({ revision: state.revision, name: "Original" });
  const before = readFileSync(f.store.file, "utf8"), pipe = privateSetupPipe(t, f.setup);
  f.providers(Array.from({ length: 2000 }, (_, index) => ({ ...readyProvider(), id: `provider-${index}-${"x".repeat(64)}` })));
  for (const [method, params] of [
    ["onboarding.get", {}],
    ["onboarding.saveProfile", { revision: state.revision, name: "Must not save" }],
    ["onboarding.setStep", { revision: state.revision, step: "provider", selectedProviderId: "fixture" }],
    ["onboarding.finish", { revision: state.revision, outcome: "deferred" }],
  ]) {
    assert.equal((await pipe.request(method, params)).error.code, "request_failed");
    assert.equal(pipe.stopped(), 0);
    assert.equal(readFileSync(f.store.file, "utf8"), before);
  }
  f.providers([readyProvider()]);
  const recovered = await pipe.request("onboarding.get", {});
  assert.equal(recovered.result.profile.name, "Original"); assert.equal(recovered.result.onboarding.outcome, "incomplete");
  assert.equal(pipe.stopped(), 0);
});

test("near-limit inventory cannot admit a valid profile that makes setup unreadable", { timeout: 10_000 }, async t => {
  const f = fixture(t); await f.setup.get(); const before = readFileSync(f.store.file, "utf8");
  f.providers(Array.from({ length: 426 }, (_, index) => ({ ...readyProvider(), id: `provider-${index}-`.padEnd(128, "x") })));
  const pipe = privateSetupPipe(t, f.setup), opened = await pipe.request("onboarding.get", {});
  if (opened.result) {
    const saved = await pipe.request("onboarding.saveProfile", { revision: opened.result.revision, name: "🧭".repeat(80) });
    assert.equal(saved.error, undefined, "an admitted inventory must support a maximum valid profile without losing access");
    assert.equal((await pipe.request("onboarding.get", {})).error, undefined);
  } else {
    assert.equal(opened.error.code, "request_failed");
    assert.equal(readFileSync(f.store.file, "utf8"), before, "bounded rejection happens before writes");
  }
  assert.equal(pipe.stopped(), 0);
  f.providers([readyProvider()]);
  const recovered = (await pipe.request("onboarding.get", {})).result;
  assert.ok(recovered);
  const name = "🧭".repeat(80);
  const saved = await pipe.request("onboarding.saveProfile", { revision: recovered.revision, name });
  assert.equal(saved.result.profile.name, name);
  assert.equal((await pipe.request("onboarding.get", {})).result.onboarding.profileReady, true);
});

for (const mode of ["cancel", "owner loss"]) test(`explicit auth ${mode} cannot commit late credentials or provider setup`, { timeout: 10_000 }, async t => {
  const f = fixture(t); f.providers([]);
  let state = await f.setup.get();
  state = await f.setup.saveProfile({ revision: state.revision, name: "Owner" });
  const before = readFileSync(f.store.file, "utf8"), a = authFixture(f);
  const request = { providerId: "fixture", authType: "oauth", flowId: randomUUID() };
  a.auth.start(a.owner, request); await a.entered;
  assert.deepEqual(a.counts(), { commits: 0, refreshes: 0 });
  if (mode === "cancel") a.auth.cancel(a.owner, request); else a.invalidate();
  a.release(); await a.auth.shutdown();
  assert.deepEqual(a.counts(), { commits: 0, refreshes: 0 });
  assert.equal(readFileSync(f.store.file, "utf8"), before);
  assert.equal(a.frames.some(frame => frame.channel === "providers:auth:done" && frame.value.cancelled === false), false);
  const resumed = await api.createEmbeddedSetup(f.options).get();
  assert.equal(resumed.onboarding.outcome, "incomplete"); assert.equal(resumed.onboarding.providerReady, false);
});

test("foreground auth success enables explicit provider selection without auto-completing setup", { timeout: 10_000 }, async t => {
  const f = fixture(t); f.providers([]);
  let state = await f.setup.get(); state = await f.setup.saveProfile({ revision: state.revision, name: "Owner" });
  const a = authFixture(f), request = { providerId: "fixture", authType: "oauth", flowId: randomUUID() };
  try {
    a.auth.start(a.owner, request); await a.entered; a.release();
    assert.equal((await a.completed).cancelled, false);
    assert.deepEqual(a.counts(), { commits: 1, refreshes: 1 });
    state = await f.setup.get();
    assert.equal(state.onboarding.lastSatisfiedStep, "profile"); assert.equal(state.onboarding.providerReady, false);
    assert.deepEqual(state.availableProviders, [{ id: "fixture", modelCount: 1 }]);
    state = await f.setup.setStep({ revision: state.revision, step: "provider", selectedProviderId: "fixture" });
    assert.equal(state.onboarding.providerReady, true); assert.equal(state.onboarding.outcome, "incomplete");
  } finally { await a.auth.shutdown(); }
});

test("built private setup channel survives auth cancellation, EOF and restart with persisted prompt evidence", { timeout: 60_000 }, async t => {
  const home = mkdtempSync(join(tmpdir(), "aiden-setup-home-")); let child;
  t.after(async () => {
    if (child && child.exitCode === null && child.signalCode === null) {
      const exited = new Promise(resolve => child.once("close", resolve)); child.kill("SIGTERM");
      const fallback = setTimeout(() => child.kill("SIGKILL"), 5_000); await exited; clearTimeout(fallback);
    }
    rmSync(home, { recursive: true, force: true });
  });
  child = spawn(process.execPath, ["--test", fileURLToPath(new URL("./fixtures/embedded-setup-child.mjs", import.meta.url))], {
    env: { HOME: home, PATH: process.env.PATH, TMPDIR: process.env.TMPDIR, AIDEN_TEST_SETUP_HOME: home, AIDEN_ANALYTICS: "0", DO_NOT_TRACK: "1" }, stdio: ["ignore", "pipe", "pipe"],
  });
  let output = ""; for (const stream of [child.stdout, child.stderr]) stream.setEncoding("utf8").on("data", chunk => { output += chunk; });
  const code = await new Promise((resolve, reject) => { child.once("error", reject); child.once("close", resolve); });
  assert.equal(code, 0, output);
  const inventory = output.split("\n").find(line => line.includes("Setup prompt inventory:"));
  assert.ok(inventory, "the child reports the observed production prompt sources");
  t.diagnostic(inventory);
});
