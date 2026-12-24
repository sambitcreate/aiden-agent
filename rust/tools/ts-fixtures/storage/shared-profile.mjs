// A profile folder written by the Electron app's own stores, for the files both apps write:
// schedules and their run history, retained tool outputs, inline visuals, shown images, the
// tool-effect journal and verification evidence (master plan 4.7 and the D11 amendment).
//
// Usage, from the repository root:
//   node --import tsx rust/tools/ts-fixtures/storage/shared-profile.mjs
//       Writes rust/parity/fixtures/storage/shared-profile.json: every file (UTF-8 text, or base64
//       for SQLite and pictures) and `expected`, what the Electron stores read back from it.
//   node --import tsx rust/tools/ts-fixtures/storage/shared-profile.mjs read <folder>
//       Prints that same summary for a profile the Rust app wrote (the #[ignore]d
//       `electron_reads_a_profile_rust_wrote` test in aiden-chat-orchestration compares it).
//
// The stores come from AIDEN_TS_ROOT, or from this repository when that is unset. They need the
// versions with `schedule-run-ledger.ts` (Electron 0.74); an older checkout generates nothing.

import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { cp, mkdir, mkdtemp, readFile, readdir, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { preflight, repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

const tsRoot = resolve(process.env.AIDEN_TS_ROOT ?? repoRoot);
if (!existsSync(join(tsRoot, "main/services/schedule-run-ledger.ts"))) {
  console.log("shared-profile.mjs: these TS sources predate the shared stores; set AIDEN_TS_ROOT. Nothing written.");
  process.exit(process.argv[2] === "read" ? 1 : 0);
}
preflight([]);

const service = (name) => import(pathToFileURL(join(tsRoot, "main/services", `${name}.ts`)).href);
const { DataStore } = await service("data-store");
const schedules = await service("schedule-store-core");
const envelope = await service("schedule-store-envelope");
const { SqliteScheduleRunLedger } = await service("schedule-run-ledger");
const { ToolOutputStore, toolOutputScope } = await service("tool-output-store");
const { GenerativeUiArtifactStore } = await service("generative-ui-artifact-store");
const { DisplayImageArtifactStore } = await service("display-image-artifact-store");
const { PiRuntimeEffectStore } = await service("pi-runtime-effect-store");

/** Every store runs at this time, so ages and recovery times are the same in both apps. */
const NOW = 1_766_400_000_000;
const CHAT = "chat-shared";
const SCOPE = toolOutputScope("shared-scope");
const OUTPUT_TOOLS = new Set(["bash"]);
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/** The production wiring of `schedule-store.ts`, over a folder instead of `app.getPath`. */
function openSchedules(root, now) {
  const tasks = new DataStore("schedules.json", envelope.defaultScheduleTasksEnvelope(), () => root, {
    compact: true,
    fileMode: 0o600,
    maxBytes: envelope.SCHEDULE_TASKS_MAX_BYTES,
    preserveCorruptFile: true,
    normalize: envelope.normalizeScheduleTasksEnvelope,
    isSafe: envelope.isSafeScheduleTasksPayload,
    rejectCorruptWrite: true,
    rejectUnsafeWrite: true,
    lastGoodBackup: true,
    schemaVersion: envelope.SCHEDULE_TASKS_SCHEMA_VERSION,
    getSchemaVersion: envelope.extractScheduleTasksVersion,
  });
  const ledger = new SqliteScheduleRunLedger({
    root: async () => root,
    normalizeRun: schedules.normalizeStoredRun,
    runsPerTask: schedules.RUNS_PER_TASK,
    now,
  });
  const store = schedules.createScheduleStore(envelope.createScheduleTasksPersistenceAdapter(tasks), ledger, now);
  return { store, ledger };
}

const htmlArtifact = (id, title, html) => ({
  version: 1,
  kind: "html",
  id,
  title,
  mimeType: "text/html",
  size: Buffer.byteLength(html, "utf8"),
  mediaId: createHash("sha256").update(`${CHAT}:${id}`).digest("hex"),
});

async function writeProfile(root) {
  const now = () => NOW;
  const { store, ledger } = openSchedules(root, now);
  const daily = await store.save({
    name: "Morning summary",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    workspaceId: "workspace-1",
    prompt: "Summarize é 🌍 news",
    permission: "read-only",
    enabled: true,
  });
  await store.save({
    name: "Only until spring",
    mode: "llm",
    cron: "0 8 * * 1",
    timezone: "UTC",
    workspaceId: "workspace-1",
    prompt: "Weekly check",
    permission: "read-only",
    enabled: true,
    expiresAt: NOW + 86_400_000 * 90,
  });
  await store.recordRun({
    id: "run-ok",
    taskId: daily.id,
    startedAt: NOW - 60_000,
    finishedAt: NOW - 30_000,
    result: "success",
    output: "Two items",
    chatId: CHAT,
  });
  await store.recordRun({
    id: "run-failed",
    taskId: daily.id,
    startedAt: NOW - 20_000,
    finishedAt: NOW - 10_000,
    result: "error",
    output: "",
    error: "The provider timed out.",
    fingerprint: "f".repeat(64),
  });
  ledger.close();

  const outputs = new ToolOutputStore(() => root, now);
  await outputs.put(CHAT, SCOPE, "bash", "line one\nline é 🌍\n".repeat(3), () => true);

  const visuals = new GenerativeUiArtifactStore({ root: () => root, now });
  await visuals.initialize();
  const kept = "<!doctype html><title>Kept</title><p>Chart é</p>";
  const staged = "<!doctype html><title>Staged</title><p>Draft</p>";
  const keptArtifact = htmlArtifact("visual-kept", "Kept chart", kept);
  const stagedArtifact = htmlArtifact("visual-staged", "Staged chart", staged);
  await visuals.stage({ chatId: CHAT, generationId: "generation-1", model: "m", artifact: keptArtifact, html: kept });
  await visuals.commit(CHAT, [keptArtifact.mediaId]);
  await visuals.stage({ chatId: CHAT, generationId: "generation-2", artifact: stagedArtifact, html: staged });
  await visuals.rememberHeight(CHAT, keptArtifact.mediaId, 320);

  const images = new DisplayImageArtifactStore({ root: () => root, now });
  await images.initialize();
  await images.stage({
    chatId: CHAT,
    generationId: "generation-2",
    artifact: {
      version: 1,
      kind: "image",
      attachment: {
        id: "image-1",
        kind: "image",
        name: "dot.png",
        mimeType: "image/png",
        size: Buffer.from(PNG, "base64").length,
        data: PNG,
      },
    },
    pixels: 1,
  });

  // One finished turn, then one cut off with a write running and a read about to start.
  const effects = new PiRuntimeEffectStore({ root: () => root, now });
  await effects.initialize();
  const operation = (operationId) => ({
    operationId,
    runId: `run-${operationId}`,
    sessionId: `session-${CHAT}`,
    chatId: CHAT,
    lane: "foreground",
    contributionRevision: 3,
  });
  const prepare = async (owner, effectId, toolName, args, replay) => {
    await effects.prepareEffect({
      ...owner,
      effectId,
      turnId: `turn-${effectId}`,
      toolCallId: `call-${effectId}`,
      toolName,
      ...(replay ? { replay } : {}),
      arguments: args,
    });
    return { effectId, operationId: owner.operationId, runId: owner.runId, chatId: owner.chatId };
  };
  const done = operation("done");
  await effects.startOperation(done);
  const doneEffect = await prepare(done, "effect-done", "write_file", { path: "/w/a.txt", content: "é" });
  await effects.markEffectDispatchStarted(doneEffect);
  await effects.finishEffect({ ...doneEffect, state: "completed", terminalDigest: "a".repeat(64) });
  await effects.finishOperation(done.operationId, "completed");
  await effects.settleVerificationReceipts();
  const cutOff = operation("cut-off");
  await effects.startOperation(cutOff);
  await effects.markEffectDispatchStarted(await prepare(cutOff, "effect-running", "bash", { command: "make release" }));
  await prepare(cutOff, "effect-waiting", "read", { path: "/w/a.txt" }, "safe");
  effects.close();
}

/** What the Electron stores read from `root`. Opening the effect journal settles interrupted work. */
async function summarize(root) {
  const now = () => NOW;
  const { store, ledger } = openSchedules(root, now);
  const tasks = [];
  const runs = {};
  for (const task of (await store.list()).sort((a, b) => a.name.localeCompare(b.name))) {
    const { name, mode, cron, timezone, workspaceId, prompt, permission } = task;
    tasks.push({ name, mode, cron, timezone, workspaceId, prompt, permission });
    runs[name] = await store.runs(task.id);
  }
  ledger.close();

  const outputs = new ToolOutputStore(() => root, now);
  const listed = JSON.parse(await readFile(join(root, "tool-output-spills-v2.json"), "utf8"));
  const toolOutputs = [];
  for (const { handle } of listed) {
    toolOutputs.push(await outputs.read(CHAT, SCOPE, OUTPUT_TOOLS, handle, 0, 8_000));
  }

  const visuals = new GenerativeUiArtifactStore({ root: () => root, now });
  await visuals.initialize();
  const keptId = createHash("sha256").update(`${CHAT}:visual-kept`).digest("hex");
  const pendingVisuals = (await visuals.pending()).map(({ artifact, html }) => ({ title: artifact.title, html }));

  const images = new DisplayImageArtifactStore({ root: () => root, now });
  await images.initialize();
  const pendingImages = (await images.pending()).map(({ artifact, generationId, pixels }) => ({
    generationId,
    pixels,
    name: artifact.attachment.name,
    data: artifact.attachment.data,
  }));

  const effects = new PiRuntimeEffectStore({ root: () => root, now });
  await effects.initialize();
  await effects.settleVerificationReceipts();
  const byId = (key) => (a, b) => a[key].localeCompare(b[key]);
  const summary = {
    available: { visuals: visuals.availability().available, images: images.availability().available },
    tasks,
    runs,
    toolOutputs,
    visuals: { kept: await visuals.htmlFor(CHAT, keptId), pending: pendingVisuals },
    images: pendingImages,
    operations: (await effects.listOperationsByChat(CHAT)).sort(byId("operationId")),
    effects: (await effects.listEffectsByChat(CHAT)).sort(byId("effectId")),
    needsRecoveryNote: (await effects.listEffectsNeedingRecoveryByChat(CHAT)).map(({ effectId }) => effectId).sort(),
  };
  effects.close();
  return summary;
}

async function filesUnder(root, folder = root) {
  const files = [];
  for (const entry of (await readdir(folder, { withFileTypes: true })).sort((a, b) => (a.name < b.name ? -1 : 1))) {
    const path = join(folder, entry.name);
    if (entry.isDirectory()) files.push(...(await filesUnder(root, path)));
    else files.push(path);
  }
  return files;
}

/** `{ path, text }`, or `{ path, base64 }` when the bytes are not UTF-8 text. */
async function asFixture(root, path) {
  const bytes = await readFile(path);
  const text = bytes.toString("utf8");
  const isText = !path.includes(".sqlite") && Buffer.from(text, "utf8").equals(bytes);
  return { path: relative(root, path), ...(isText ? { text } : { base64: bytes.toString("base64") }) };
}

if (process.argv[2] === "read") {
  console.log(JSON.stringify(await summarize(await realpath(resolve(process.argv[3])))));
} else {
  const temporary = await realpath(await mkdtemp(join(tmpdir(), "aiden-shared-profile-")));
  try {
    const written = join(temporary, "written");
    const reopened = join(temporary, "reopened");
    await mkdir(written, { mode: 0o700 });
    await writeProfile(written);
    await cp(written, reopened, { recursive: true, preserveTimestamps: true });
    const files = await Promise.all((await filesUnder(written)).map((path) => asFixture(written, path)));
    const { version } = JSON.parse(await readFile(join(tsRoot, "package.json"), "utf8"));
    const body = { electron: version, now: NOW, chatId: CHAT, scope: SCOPE, files, expected: await summarize(reopened) };
    console.log(writeFixture("storage", "shared-profile.json", fileURLToPath(import.meta.url), body));
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
}
