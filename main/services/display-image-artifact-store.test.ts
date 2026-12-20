import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { test } from "node:test";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import {
  DisplayImageArtifactStore,
  type RecoveredDisplayImageMessage,
} from "./display-image-artifact-store.js";
import {
  createDisplayImageExtensionRuntime,
  MAX_DISPLAY_IMAGES_PER_CHAT,
  MAX_DISPLAY_IMAGE_PIXELS,
  MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT,
} from "./display-image-extension.js";
import type { ChatImageArtifactV1 } from "../../renderer/shared/chat-artifacts.js";
import { createTempDirRegistry } from "../shared/temp-dir-test-support.js";

const ONE_PIXEL_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
  "base64",
);
const tempDirs = createTempDirRegistry();

async function storageRoot(): Promise<string> {
  const directory = await tempDirs.create("aiden-image-artifacts-");
  return directory;
}

function artifact(id: string, bytes = ONE_PIXEL_PNG): ChatImageArtifactV1 {
  return {
    version: 1,
    kind: "image",
    attachment: {
      id,
      name: `${id}.png`,
      mimeType: "image/png",
      kind: "image",
      size: bytes.length,
      data: bytes.toString("base64"),
    },
  };
}

test("staged image payloads survive restart and recover into ChatStore input", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({
    root: () => root,
    now: () => 42,
  });
  await store.initialize();
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-1",
    model: "test-model",
    artifact: artifact("image-1"),
    pixels: 1,
  });

  const restarted = new DisplayImageArtifactStore({
    root: () => root,
    now: () => 99,
  });
  await restarted.initialize();
  const recovered: RecoveredDisplayImageMessage[] = [];
  await restarted.recover(
    [
      {
        id: "chat-1",
        messages: [{ role: "assistant", attachments: undefined }],
      },
    ],
    async (message) => {
      recovered.push(message);
    },
  );

  assert.equal(recovered.length, 1);
  assert.equal(recovered[0]?.chatId, "chat-1");
  assert.equal(recovered[0]?.createdAt, 42);
  assert.equal(recovered[0]?.model, "test-model");
  assert.deepEqual(recovered[0]?.attachments, [artifact("image-1").attachment]);
  assert.deepEqual(await restarted.pending(), []);
});

test("staging is idempotent and pending usage remains chat-scoped", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  const input = {
    chatId: "chat-1",
    generationId: "generation-1",
    artifact: artifact("image-1"),
    pixels: 1,
  };

  assert.equal(await store.stage(input), "inserted");
  assert.equal(await store.stage(input), "existing");
  assert.deepEqual(await store.usageByChat("chat-1"), {
    bytes: ONE_PIXEL_PNG.length,
    count: 1,
    pixels: 1,
  });
  assert.deepEqual(await store.usageByChat("chat-2"), {
    bytes: 0,
    count: 0,
    pixels: 0,
  });
});

test("pending usage projections do not clone staged image payloads", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-1",
    artifact: artifact("image-1"),
    pixels: 1,
  });
  const structuredCloneDescriptor = Object.getOwnPropertyDescriptor(globalThis, "structuredClone");
  Object.defineProperty(globalThis, "structuredClone", {
    configurable: true,
    writable: true,
    value: () => {
      throw new Error("usage queries must not clone payloads");
    },
  });
  try {
    assert.deepEqual(await store.usageByChat("chat-1"), {
      bytes: ONE_PIXEL_PNG.length,
      count: 1,
      pixels: 1,
    });
    assert.equal(await store.hasPending("chat-1"), true);
  } finally {
    if (structuredCloneDescriptor) {
      Object.defineProperty(globalThis, "structuredClone", structuredCloneDescriptor);
    }
  }
});

test("unreadable staging is quarantined without blocking unrelated chats", async () => {
  const root = await storageRoot();
  const file = path.join(root, "display-image-artifacts.json");
  await fs.writeFile(file, "{", "utf8");
  const store = new DisplayImageArtifactStore({ root: () => root });

  await store.initialize();

  assert.deepEqual(store.availability(), { available: true });
  assert.equal(await store.hasPending("chat-1"), false);
  const preserved = store.quarantinedPath();
  assert.ok(preserved);
  assert.ok(preserved.startsWith(`${file}.invalid-`));
  assert.equal(await fs.readFile(preserved, "utf8"), "{");
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-1",
    artifact: artifact("image-1"),
    pixels: 1,
  });
  assert.equal(await store.hasPending("chat-1"), true);
  await assert.rejects(fs.stat(file), { code: "ENOENT" });
  assert.doesNotMatch(
    await fs.readFile(path.join(root, "display-image-artifacts-v2.json"), "utf8"),
    /^\{$/u,
  );
});

test("unsupported staging is quarantined before a clean store is opened", async () => {
  const root = await storageRoot();
  const file = path.join(root, "display-image-artifacts.json");
  const unsupported = JSON.stringify({ version: 99, records: [] });
  await fs.writeFile(file, unsupported, "utf8");
  const store = new DisplayImageArtifactStore({ root: () => root });

  await store.initialize();

  assert.deepEqual(store.availability(), { available: true });
  assert.equal(await store.hasPending("chat-1"), false);
  const preserved = store.quarantinedPath();
  assert.ok(preserved);
  assert.equal(await fs.readFile(preserved, "utf8"), unsupported);
});

test("startup recovery retains the only durable copy when chat storage is unresolved", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  await store.stage({
    chatId: "chat-unresolved",
    generationId: "generation-1",
    artifact: artifact("image-unresolved"),
    pixels: 1,
  });
  let appended = false;

  await store.recover([], async () => {
    appended = true;
  });

  assert.equal(appended, false);
  assert.equal((await store.pending()).length, 1);
});

test("startup recovery keeps interrupted generations as separate messages", async () => {
  const root = await storageRoot();
  let now = 10;
  const store = new DisplayImageArtifactStore({
    root: () => root,
    now: () => now,
  });
  await store.initialize();
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-1",
    artifact: artifact("image-1"),
    pixels: 1,
  });
  now = 20;
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-2",
    artifact: artifact("image-2"),
    pixels: 1,
  });
  const recovered: RecoveredDisplayImageMessage[] = [];

  await store.recover([{ id: "chat-1", messages: [] }], async (message) => {
    recovered.push(message);
  });

  assert.equal(recovered.length, 2);
  assert.deepEqual(
    recovered.map((message) => message.attachments.map((attachment) => attachment.id)),
    [["image-1"], ["image-2"]],
  );
});

test("startup recovery accounts for persisted images before appending a stage", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-1",
    artifact: artifact("pending-image"),
    pixels: 1,
  });
  const persisted = Array.from(
    { length: MAX_DISPLAY_IMAGES_PER_CHAT },
    (_, index) => artifact(`persisted-${index}`).attachment,
  );

  await assert.rejects(
    store.recover(
      [
        {
          id: "chat-1",
          messages: [{ role: "assistant", attachments: persisted }],
        },
      ],
      async () => {},
    ),
    /would exceed chat/iu,
  );
  assert.equal((await store.pending()).length, 1);
});

test("startup recovery deduplicates a payload already committed to chat history", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  const staged = artifact("committed-image");
  await store.stage({
    chatId: "chat-1",
    generationId: "generation-1",
    artifact: staged,
    pixels: 1,
  });
  let appended = false;
  await store.recover(
    [
      {
        id: "chat-1",
        messages: [{ role: "assistant", attachments: [staged.attachment] }],
      },
    ],
    async () => {
      appended = true;
    },
  );
  assert.equal(appended, false);
  assert.deepEqual(await store.pending(), []);
});

test("durable staging enforces a process-wide decoded-pixel budget", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  const width = 5_000;
  const height = MAX_DISPLAY_IMAGE_PIXELS / width;
  const large = Buffer.from(ONE_PIXEL_PNG);
  large.writeUInt32BE(width, 16);
  large.writeUInt32BE(height, 20);
  const accepted = Math.floor(MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT / MAX_DISPLAY_IMAGE_PIXELS);
  for (let index = 0; index < accepted; index += 1) {
    await store.stage({
      chatId: `chat-${index}`,
      generationId: `generation-${index}`,
      artifact: artifact(`image-${index}`, large),
      pixels: MAX_DISPLAY_IMAGE_PIXELS,
    });
  }
  await assert.rejects(
    store.stage({
      chatId: "chat-overflow",
      generationId: "generation-overflow",
      artifact: artifact("image-overflow", large),
      pixels: MAX_DISPLAY_IMAGE_PIXELS,
    }),
    /process-wide limit/iu,
  );
});

test("generation stages an artifact before announcing or retaining it in memory", async () => {
  const source = await fs.readFile(
    path.join(path.dirname(fileURLToPath(import.meta.url)), "llm-client.ts"),
    "utf8",
  );
  const stage = source.indexOf("await displayImageArtifactStore.stage(");
  const retain = source.indexOf("displayedImages.push(artifact.attachment)", stage);
  const announce = source.indexOf('sendGeneration(streamId, "chat:artifact"', stage);
  assert.ok(stage >= 0 && stage < retain);
  assert.ok(retain < announce);
});

test("main blocks new sends and copies until staged artifacts are recovered", async () => {
  const [handlers, applicationService, chatRead, recovery] = await Promise.all([
    fs.readFile(
      path.join(path.dirname(fileURLToPath(import.meta.url)), "../handlers/chats.ts"),
      "utf8",
    ),
    fs.readFile(
      path.join(path.dirname(fileURLToPath(import.meta.url)), "chat-application-service.ts"),
      "utf8",
    ),
    fs.readFile(path.join(path.dirname(fileURLToPath(import.meta.url)), "chat-read.ts"), "utf8"),
    fs.readFile(
      path.join(path.dirname(fileURLToPath(import.meta.url)), "gui-artifact-recovery.ts"),
      "utf8",
    ),
  ]);
  assert.match(applicationService, /return readChatForRenderer\(deps, chatId\)/u);
  assert.match(chatRead, /deps\.displayImageArtifactStore\.hasPending\(chatId\)/u);
  assert.match(chatRead, /deps\.generativeUiArtifactStore\.hasPending\(chatId\)/u);
  assert.match(recovery, /Delete this chat to discard it/iu);
  assert.match(recovery, /settingsPathLabel\("about",\s*"Diagnostics"\)\} and choose Reveal/iu);
  const exportHandler = handlers.slice(handlers.indexOf('ipcMain.handle("chats:export"'));
  assert.match(exportHandler, /unresolvedGuiArtifactMessage\(chatId\)/u);
  assert.ok(
    chatRead.indexOf("deps.displayImageArtifactStore.hasPending(chatId)") <
      chatRead.indexOf("deps.llmClient.isChatBusy(chatId)"),
  );
});

test("generated images use the existing staged-artifact recovery and dedup lifecycle", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root, now: () => 42 });
  await store.initialize();
  const presented = new Set<string>();
  const runtime = createDisplayImageExtensionRuntime({
    workspaceRoot: root,
    artifactNamespace: "generated-turn",
    onArtifact: async (artifact, dimensions) => {
      if (presented.has(artifact.attachment.id)) return false;
      await store.stage({
        chatId: "chat-generated",
        generationId: "generated-turn",
        model: "conversation-model",
        artifact,
        pixels: dimensions.width * dimensions.height,
      });
      presented.add(artifact.attachment.id);
      return true;
    },
  });
  const image = {
    type: "image" as const,
    mimeType: "image/png",
    data: ONE_PIXEL_PNG.toString("base64"),
  };
  await runtime.presentGeneratedImage("paid-call", image);
  await runtime.presentGeneratedImage("paid-call", image);
  assert.equal((await store.pending()).length, 1);
  const recovered: RecoveredDisplayImageMessage[] = [];
  const restarted = new DisplayImageArtifactStore({ root: () => root });
  await restarted.initialize();
  await restarted.recover([{ id: "chat-generated", messages: [] }], async (message) => {
    recovered.push(message);
  });
  assert.equal(recovered.length, 1);
  assert.equal(recovered[0]!.attachments.length, 1);
  assert.equal(recovered[0]!.attachments[0]!.data, image.data);
  assert.equal(recovered[0]!.attachments[0]!.name, "Generated image.png");
  assert.deepEqual(await restarted.pending(), []);
});

test("staged image payloads live in external blobs, clean up on remove, and remain compatible with legacy inline records", async () => {
  const root = await storageRoot();
  const legacyArt = artifact("image-legacy");
  await fs.writeFile(
    path.join(root, "display-image-artifacts.json"),
    JSON.stringify({
      version: 1,
      revision: 1,
      records: [
        {
          version: 1,
          chatId: "chat-legacy",
          generationId: "gen-legacy",
          artifact: legacyArt,
          pixels: 1,
          stagedAt: 1,
        },
      ],
    }),
    { mode: 0o600 },
  );

  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  assert.equal((await store.pending())[0]?.artifact.attachment.data, legacyArt.attachment.data);

  const freshArt = artifact("image-external");
  await store.stage({
    chatId: "chat-fresh",
    generationId: "gen-fresh",
    artifact: freshArt,
    pixels: 1,
  });
  // New externalized records live in the v2 sidecar index so legacy display-image-artifacts.json
  // stays strictly valid v1 for downgrade compatibility.
  const legacyRaw = await fs.readFile(path.join(root, "display-image-artifacts.json"), "utf8");
  const legacyParsed = JSON.parse(legacyRaw) as {
    version: number;
    records: Array<{ dataHash?: string; artifact: { attachment: { data?: string } } }>;
  };
  assert.equal(legacyParsed.version, 1);
  assert.equal(legacyParsed.records.length, 1);
  assert.equal(legacyParsed.records[0]?.dataHash, undefined);
  assert.equal(legacyParsed.records[0]?.artifact.attachment.data, legacyArt.attachment.data);

  const indexRaw = await fs.readFile(path.join(root, "display-image-artifacts-v2.json"), "utf8");
  const parsed = JSON.parse(indexRaw) as {
    version: number;
    records: Array<{ dataHash?: string; artifact: { attachment: { data?: string } } }>;
  };
  assert.equal(parsed.version, 2);
  const externalRow = parsed.records.find((r) => r.dataHash !== undefined);
  assert.ok(externalRow, "new record must store dataHash");
  assert.equal(externalRow.artifact.attachment.data, undefined, "new record omits inline base64");

  const blobsDir = path.join(root, "display-image-artifacts-blobs");
  assert.equal((await fs.readdir(blobsDir)).length, 1);

  // Reopen and verify full hydration across restart.
  const reopened = new DisplayImageArtifactStore({ root: () => root });
  await reopened.initialize();
  const pending = await reopened.pending();
  const hydrated = pending.find((r) => r.artifact.attachment.id === "image-external");
  assert.equal(hydrated?.artifact.attachment.data, freshArt.attachment.data);

  await reopened.remove("chat-fresh", ["image-external"]);
  assert.equal((await fs.readdir(blobsDir)).length, 0, "removed staged blob must be swept");
});

test("concurrent remove and same-hash stage, 512-char names, and already-persisted missing-blob deduplication work cleanly", async () => {
  const root = await storageRoot();
  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();

  // Attachment names up to 512 chars remain valid after externalization.
  const longName = `${"a".repeat(508)}.png`;
  const longArt = {
    ...artifact("image-long"),
    attachment: { ...artifact("image-long").attachment, name: longName },
  };
  await store.stage({ chatId: "chat-1", generationId: "gen-1", artifact: longArt, pixels: 1 });
  const blobsDir = path.join(root, "display-image-artifacts-blobs");
  const [blobName] = await fs.readdir(blobsDir);
  assert.ok(blobName);
  assert.equal((await fs.stat(path.join(blobsDir, blobName))).mode & 0o777, 0o600);

  // Interleave removing image-long with staging identical bytes for chat-2.
  await Promise.all([
    store.remove("chat-1", ["image-long"]),
    store.stage({
      chatId: "chat-2",
      generationId: "gen-2",
      artifact: artifact("image-2"),
      pixels: 1,
    }),
  ]);
  const hydrated = (await store.pending()).find((r) => r.artifact.attachment.id === "image-2");
  assert.equal(hydrated?.artifact.attachment.data, ONE_PIXEL_PNG.toString("base64"));

  // If a staged image was already persisted to chat history before its temp blob vanished,
  // recover() still deduplicates and removes it instead of wedging the chat.
  await fs.rm(path.join(blobsDir, blobName), { force: true });
  assert.deepEqual(await store.pendingChatIds(), ["chat-2"]);
  let appended = 0;
  await store.recover(
    [
      {
        id: "chat-2",
        messages: [{ role: "assistant", attachments: [artifact("image-2").attachment] }],
      },
    ],
    async () => {
      appended += 1;
    },
  );
  assert.equal(appended, 0);
  assert.equal(await store.hasPending("chat-2"), false);
});

test("initialize migrates intermediate mixed v1 image index rows into v2 without quarantining", async () => {
  const root = await storageRoot();
  const blobsDir = path.join(root, "display-image-artifacts-blobs");
  await fs.mkdir(blobsDir, { recursive: true, mode: 0o700 });
  const hash = createHash("sha256").update(ONE_PIXEL_PNG).digest("hex");
  await fs.writeFile(path.join(blobsDir, `${hash}.bin`), ONE_PIXEL_PNG, { mode: 0o600 });

  const inlineArt = artifact("image-inline-v1");
  const externalArt = artifact("image-external-v1");
  await fs.writeFile(
    path.join(root, "display-image-artifacts.json"),
    JSON.stringify({
      version: 1,
      revision: 2,
      records: [
        {
          version: 1,
          chatId: "chat-inline",
          generationId: "gen-inline",
          artifact: inlineArt,
          pixels: 1,
          stagedAt: 10,
        },
        {
          version: 1,
          chatId: "chat-external",
          generationId: "gen-external",
          artifact: {
            version: 1,
            kind: "image",
            attachment: {
              id: externalArt.attachment.id,
              name: externalArt.attachment.name,
              mimeType: externalArt.attachment.mimeType,
              kind: "image",
              size: ONE_PIXEL_PNG.length,
            },
          },
          dataHash: hash,
          pixels: 1,
          stagedAt: 20,
        },
      ],
    }),
    { mode: 0o600 },
  );

  const store = new DisplayImageArtifactStore({ root: () => root });
  await store.initialize();
  assert.deepEqual(store.availability(), { available: true });
  assert.equal(store.quarantinedPath(), null);
  const pending = await store.pending();
  assert.deepEqual(pending.map((item) => item.artifact.attachment.id).sort(), [
    "image-external-v1",
    "image-inline-v1",
  ]);
  assert.equal(
    pending.find((item) => item.artifact.attachment.id === "image-external-v1")?.artifact.attachment
      .data,
    ONE_PIXEL_PNG.toString("base64"),
  );
});
