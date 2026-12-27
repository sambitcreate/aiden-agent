import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { test } from "node:test";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import {
  GenerativeUiArtifactStore,
  remappedHtmlArtifactMediaId,
} from "./generative-ui-artifact-store.js";
import type { ChatHtmlArtifactV1 } from "../../renderer/shared/chat-artifacts.js";
import { createTempDirRegistry } from "../shared/temp-dir-test-support.js";

const HTML = "<p>hello</p>";
const tempDirs = createTempDirRegistry();

async function storageRoot(): Promise<string> {
  const directory = await tempDirs.create("aiden-html-artifacts-");
  return directory;
}

function artifact(id: string, title = "Chart"): ChatHtmlArtifactV1 {
  return {
    version: 1,
    kind: "html",
    id,
    title,
    mimeType: "text/html",
    size: Buffer.byteLength(HTML, "utf8"),
    mediaId: id,
  };
}

test("staging, commit, recovery, and pending gates", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root, now: () => 42 });
  await store.initialize();
  const item = artifact("media-1");
  assert.equal(
    await store.stage({
      chatId: "chat-1",
      generationId: "gen-1",
      model: "test-model",
      artifact: item,
      html: HTML,
    }),
    "inserted",
  );
  assert.equal(await store.hasPending("chat-1"), true);
  const recovered: Array<{ chatId: string; htmlArtifacts: ChatHtmlArtifactV1[] }> = [];
  await store.recover([{ id: "chat-1", messages: [] }], async (message) => {
    recovered.push(message);
  });
  assert.equal(recovered.length, 1);
  assert.equal(recovered[0]?.htmlArtifacts[0]?.mediaId, "media-1");
  assert.equal(await store.hasPending("chat-1"), false);
  assert.equal(await store.htmlFor("chat-1", "media-1"), HTML);
});

test("chat HTML quotas refuse extra staged artifacts", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();
  for (let index = 0; index < 40; index += 1) {
    const id = `media-${index}`;
    await store.stage({
      chatId: "chat-1",
      generationId: `gen-${index}`,
      artifact: artifact(id, `Title ${index}`),
      html: HTML,
    });
  }
  await assert.rejects(
    store.stage({
      chatId: "chat-1",
      generationId: "overflow",
      artifact: artifact("overflow", "Overflow"),
      html: HTML,
    }),
    /artifact limit/iu,
  );
});

test("recovery isolates a failing chat without blocking others", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root, now: () => 42 });
  await store.initialize();
  await store.stage({
    chatId: "chat-fail",
    generationId: "gen-1",
    artifact: artifact("fail-1"),
    html: HTML,
  });
  await store.stage({
    chatId: "chat-ok",
    generationId: "gen-1",
    artifact: artifact("ok-1"),
    html: HTML,
  });
  const recovered: string[] = [];
  await assert.rejects(
    store.recover(
      [
        { id: "chat-fail", messages: [] },
        { id: "chat-ok", messages: [] },
      ],
      async (message) => {
        if (message.chatId === "chat-fail") throw new Error("append failed");
        recovered.push(message.chatId);
      },
    ),
    /append failed/u,
  );
  assert.deepEqual(recovered, ["chat-ok"]);
  assert.equal(await store.hasPending("chat-ok"), false);
  assert.equal(await store.hasPending("chat-fail"), true);
});

test("reconcilePersisted commits staged rows already on the chat", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root, now: () => 42 });
  await store.initialize();
  const item = artifact("media-1");
  await store.stage({
    chatId: "chat-1",
    generationId: "gen-1",
    artifact: item,
    html: HTML,
  });
  await store.reconcilePersisted({
    id: "chat-1",
    messages: [{ role: "assistant", htmlArtifacts: [item] }],
  });
  assert.equal(await store.hasPending("chat-1"), false);
});

test("prepared chat copies recover to committed artifacts after chat installation", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root, now: () => 42 });
  await store.initialize();
  const item = artifact("media-1");
  await store.stage({
    chatId: "source-chat",
    generationId: "generation-1",
    artifact: item,
    html: HTML,
  });
  await store.commit("source-chat", [item.mediaId]);

  const [copy] = await store.prepareSelectedCopy("source-chat", "target-chat", [item.mediaId]);
  assert.ok(copy);
  assert.equal(await store.hasPending("target-chat"), true);

  const restarted = new GenerativeUiArtifactStore({ root: () => root });
  await restarted.initialize();
  await restarted.recover(
    [{ id: "target-chat", messages: [{ role: "assistant", htmlArtifacts: [copy] }] }],
    async () =>
      assert.fail("A prepared copy already referenced by chat must not append a message."),
  );

  assert.equal(await restarted.hasPending("target-chat"), false);
  assert.equal(await restarted.htmlFor("target-chat", copy.mediaId), HTML);
});

test("prepared chat copies are discarded when chat installation never happened", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root, now: () => 42 });
  await store.initialize();
  const item = artifact("media-1");
  await store.stage({
    chatId: "source-chat",
    generationId: "generation-1",
    artifact: item,
    html: HTML,
  });
  await store.commit("source-chat", [item.mediaId]);
  const [copy] = await store.prepareSelectedCopy("source-chat", "target-chat", [item.mediaId]);
  assert.ok(copy);

  const restarted = new GenerativeUiArtifactStore({ root: () => root });
  await restarted.initialize();
  await restarted.recover([], async () => assert.fail("An orphaned copy must not be recovered."));

  assert.equal(await restarted.hasPending("target-chat"), false);
  assert.equal(await restarted.htmlFor("target-chat", copy.mediaId), undefined);
  assert.equal(await restarted.htmlFor("source-chat", item.mediaId), HTML);
});

test("preparing a copy fails atomically when any source artifact is missing", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();
  const item = artifact("media-1");
  await store.stage({
    chatId: "source-chat",
    generationId: "generation-1",
    artifact: item,
    html: HTML,
  });
  await store.commit("source-chat", [item.mediaId]);

  await assert.rejects(
    store.prepareSelectedCopy("source-chat", "target-chat", [item.mediaId, "missing"]),
    /could not be copied/iu,
  );
  assert.equal(await store.hasPending("target-chat"), false);
});

test("unreadable durable HTML storage remains in place and blocks mutations", async () => {
  const root = await storageRoot();
  const file = path.join(root, "generative-ui-artifacts.json");
  await fs.writeFile(file, "{", "utf8");
  const store = new GenerativeUiArtifactStore({ root: () => root });

  await store.initialize();

  assert.deepEqual(store.availability(), {
    available: false,
    reason: "Generative UI artifact staging is unreadable.",
  });
  assert.equal(await fs.readFile(file, "utf8"), "{");
  assert.equal(await store.hasPending("chat-1"), true);
  await assert.rejects(
    store.stage({
      chatId: "chat-1",
      generationId: "generation-1",
      artifact: artifact("media-1"),
      html: HTML,
    }),
    /unreadable/iu,
  );
  assert.equal(await fs.readFile(file, "utf8"), "{");
});

test("unsupported durable HTML storage is never replaced with an empty database", async () => {
  const root = await storageRoot();
  const file = path.join(root, "generative-ui-artifacts.json");
  const unsupported = JSON.stringify({ version: 99, revision: 0, records: [] });
  await fs.writeFile(file, unsupported, "utf8");
  const store = new GenerativeUiArtifactStore({ root: () => root });

  await store.initialize();

  assert.deepEqual(store.availability(), {
    available: false,
    reason: "Generative UI artifact staging has an unsupported shape.",
  });
  assert.equal(await fs.readFile(file, "utf8"), unsupported);
  await assert.rejects(store.htmlFor("chat-1", "media-1"), /unsupported shape/iu);
});

async function storeWithVisual(
  root: string,
  chatId = "chat-1",
  mediaId = "media-1",
  now: () => number = Date.now,
) {
  const store = new GenerativeUiArtifactStore({ root: () => root, now });
  await store.initialize();
  await store.stage({ chatId, generationId: "gen-1", artifact: artifact(mediaId), html: HTML });
  await store.commit(chatId, [mediaId]);
  return store;
}

test("a visual's settled height is kept beside it and survives a restart", async () => {
  const root = await storageRoot();
  let clock = 1_000;
  const store = await storeWithVisual(root, "chat-1", "media-1", () => clock);
  assert.equal(await store.heightFor("chat-1", "media-1"), undefined);
  assert.equal(await store.rememberHeight("chat-1", "media-1", 640), true);
  clock += 60_000;
  assert.equal(await store.rememberHeight("chat-1", "media-1", 512), true);

  const reopened = new GenerativeUiArtifactStore({ root: () => root });
  await reopened.initialize();
  assert.equal(await reopened.heightFor("chat-1", "media-1"), 512);
  // The artifact v2 index keeps its own shape without height keys, and legacy v1 stays untouched.
  const records = JSON.parse(
    await fs.readFile(path.join(root, "generative-ui-artifacts-v2.json"), "utf8"),
  ).records as Record<string, unknown>[];
  assert.deepEqual(Object.keys(records[0]!).sort(), [
    "artifact",
    "chatId",
    "committed",
    "generationId",
    "htmlHash",
    "stagedAt",
    "version",
  ]);
  await assert.rejects(fs.stat(path.join(root, "generative-ui-artifacts.json")), {
    code: "ENOENT",
  });
});

test("only a height the frame could measure, for a visual the chat holds, is kept", async () => {
  const root = await storageRoot();
  const store = await storeWithVisual(root);
  for (const height of [63, 1601, 12.5, Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.equal(await store.rememberHeight("chat-1", "media-1", height), false, String(height));
  }
  assert.equal(await store.rememberHeight("chat-2", "media-1", 300), false);
  assert.equal(await store.rememberHeight("chat-1", "missing", 300), false);
  assert.equal(await store.heightFor("chat-1", "media-1"), undefined);
  assert.equal(await store.heightFor("chat-2", "media-1"), undefined);
});

test("heights from before this release, an unreadable file or a newer shape never block visuals", async () => {
  const root = await storageRoot();
  // A store written before heights existed opens with none.
  const store = await storeWithVisual(root);
  assert.equal(await store.heightFor("chat-1", "media-1"), undefined);

  const heights = path.join(root, "generative-ui-artifact-heights.json");
  await fs.writeFile(heights, "{", "utf8");
  const torn = new GenerativeUiArtifactStore({ root: () => root });
  await torn.initialize();
  assert.deepEqual(torn.availability(), { available: true });
  assert.equal(await torn.heightFor("chat-1", "media-1"), undefined);
  assert.equal(await torn.rememberHeight("chat-1", "media-1", 360), true);
  assert.equal(await torn.heightFor("chat-1", "media-1"), 360);

  // Entries this build does not understand are skipped one by one.
  await fs.writeFile(
    heights,
    JSON.stringify({
      version: 2,
      heights: [
        { chatId: "chat-1", mediaId: "media-1", height: 480, extra: true },
        { chatId: "chat-1", mediaId: "media-2", height: "tall" },
        "junk",
      ],
    }),
    "utf8",
  );
  const newer = new GenerativeUiArtifactStore({ root: () => root });
  await newer.initialize();
  assert.equal(await newer.heightFor("chat-1", "media-1"), 480);
  assert.equal(await newer.heightFor("chat-1", "media-2"), undefined);
});

test("a visual whose height keeps changing rewrites the file at most once every 5 s", async () => {
  const root = await storageRoot();
  let clock = 0;
  const store = await storeWithVisual(root, "chat-1", "media-1", () => clock);
  await store.rememberHeight("chat-1", "media-1", 300);
  const file = path.join(root, "generative-ui-artifact-heights.json");
  const written = await fs.stat(file);
  clock += 1_000;
  assert.equal(await store.rememberHeight("chat-1", "media-1", 310), false);
  clock += 1_000;
  assert.equal(await store.rememberHeight("chat-1", "media-1", 320), false);
  assert.equal(await store.heightFor("chat-1", "media-1"), 300);
  assert.equal((await fs.stat(file)).mtimeMs, written.mtimeMs);
  clock += 5_000;
  assert.equal(await store.rememberHeight("chat-1", "media-1", 330), true);
  assert.equal(await store.heightFor("chat-1", "media-1"), 330);
});

test("a height written as its chat is deleted never outlives the chat", async () => {
  const root = await storageRoot();
  const store = await storeWithVisual(root);
  // The frame's unmount write races the delete; whichever runs first, none is left.
  const [written] = await Promise.all([
    store.rememberHeight("chat-1", "media-1", 420),
    store.deleteChat("chat-1"),
  ]);
  assert.equal(written, true);
  assert.equal(await store.heightFor("chat-1", "media-1"), undefined);
  await store.stage({
    chatId: "chat-1",
    generationId: "gen-2",
    artifact: artifact("media-1"),
    html: HTML,
  });
  const [, late] = await Promise.all([
    store.deleteChat("chat-1"),
    store.rememberHeight("chat-1", "media-1", 420),
  ]);
  assert.equal(late, false, "the visual is gone by the time the write runs");
  assert.equal(await store.heightFor("chat-1", "media-1"), undefined);
  const reopened = new GenerativeUiArtifactStore({ root: () => root });
  await reopened.initialize();
  assert.equal(await reopened.heightFor("chat-1", "media-1"), undefined);
});

test("heights go with their chat and follow a copied visual", async () => {
  const root = await storageRoot();
  const store = await storeWithVisual(root);
  await store.rememberHeight("chat-1", "media-1", 700);
  const [copy] = await store.duplicateChat("chat-1", "chat-2");
  assert.ok(copy);
  assert.equal(await store.heightFor("chat-2", copy.mediaId), 700);

  await store.deleteChat("chat-1");
  assert.equal(await store.heightFor("chat-1", "media-1"), undefined);
  assert.equal(await store.heightFor("chat-2", copy.mediaId), 700);
});

test("HTML payloads live in content-addressed blobs shared across copies, cleaned on delete, with legacy inline compatibility", async () => {
  const root = await storageRoot();
  const largeHtml = `<!doctype html><html><body>${"<div>visual</div>".repeat(4_000)}</body></html>`;
  const largeArtifact = {
    ...artifact("media-large"),
    size: Buffer.byteLength(largeHtml, "utf8"),
  };

  // Seed a legacy inline HTML record first to verify backward compatibility.
  const legacyArtifact = artifact("media-legacy");
  await fs.writeFile(
    path.join(root, "generative-ui-artifacts.json"),
    JSON.stringify({
      version: 1,
      revision: 1,
      records: [
        {
          version: 1,
          chatId: "chat-legacy",
          generationId: "gen-legacy",
          artifact: legacyArtifact,
          html: HTML,
          committed: true,
          stagedAt: 1,
        },
      ],
    }),
    { mode: 0o600 },
  );

  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();
  assert.equal(await store.htmlFor("chat-legacy", "media-legacy"), HTML);

  await store.stage({
    chatId: "chat-1",
    generationId: "gen-1",
    artifact: largeArtifact,
    html: largeHtml,
  });
  await store.commit("chat-1", ["media-large"]);

  // The v2 JSON index stays tiny because the 68 KB HTML body lives in a blob file,
  // and legacy generative-ui-artifacts.json stays strictly valid v1 (no htmlHash keys) for downgrades.
  const indexSize = (await fs.stat(path.join(root, "generative-ui-artifacts-v2.json"))).size;
  assert.ok(indexSize < 4_000, `expected compact metadata index, got ${indexSize} bytes`);
  const legacyDisk = JSON.parse(
    await fs.readFile(path.join(root, "generative-ui-artifacts.json"), "utf8"),
  ) as { version: number; records: Array<{ html?: string; htmlHash?: string }> };
  assert.equal(legacyDisk.version, 1);
  assert.equal(legacyDisk.records.length, 1);
  assert.equal(legacyDisk.records[0]?.html, HTML);
  assert.equal(legacyDisk.records[0]?.htmlHash, undefined);
  const blobsDir = path.join(root, "generative-ui-artifacts-blobs");
  assert.equal((await fs.readdir(blobsDir)).length, 1);

  // Copying a legacy visual externalizes the copy into v2 without rewriting the legacy v1 file.
  const [copiedLegacy] = await store.duplicateChat("chat-legacy", "chat-legacy-copy");
  assert.ok(copiedLegacy);
  assert.equal(await store.htmlFor("chat-legacy-copy", copiedLegacy.mediaId), HTML);
  assert.equal(
    JSON.parse(await fs.readFile(path.join(root, "generative-ui-artifacts.json"), "utf8")).records
      .length,
    1,
    "legacy v1 index must stay untouched when copying into v2",
  );
  await store.deleteChat("chat-legacy-copy");
  assert.equal((await fs.readdir(blobsDir)).length, 1);

  // Duplicating to chat-2 reuses the exact same content-addressed blob.
  const [copied] = await store.duplicateChat("chat-1", "chat-2");
  assert.ok(copied);
  assert.equal((await fs.readdir(blobsDir)).length, 1);
  assert.equal(await store.htmlFor("chat-2", copied.mediaId), largeHtml);

  // Deleting chat-1 keeps the shared blob alive for chat-2; deleting chat-2 removes it.
  await store.deleteChat("chat-1");
  assert.equal((await fs.readdir(blobsDir)).length, 1);
  assert.equal(await store.htmlFor("chat-2", copied.mediaId), largeHtml);

  await store.deleteChat("chat-2");
  assert.equal((await fs.readdir(blobsDir)).length, 0);
});

test("concurrent deleteChat and stage with identical HTML content never deletes the newly committed blob, and missing blobs fail recovery cleanly", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();

  await store.stage({
    chatId: "chat-a",
    generationId: "gen-a",
    artifact: artifact("media-a"),
    html: HTML,
  });
  await store.commit("chat-a", ["media-a"]);

  const blobsDir = path.join(root, "generative-ui-artifacts-blobs");
  const [blobName] = await fs.readdir(blobsDir);
  assert.ok(blobName);
  assert.equal((await fs.stat(path.join(blobsDir, blobName))).mode & 0o777, 0o600);

  // Interleave deleting chat-a with staging identical content for chat-b.
  await Promise.all([
    store.deleteChat("chat-a"),
    store.stage({
      chatId: "chat-b",
      generationId: "gen-b",
      artifact: artifact("media-b"),
      html: HTML,
    }),
  ]);
  assert.equal(await store.htmlFor("chat-b", "media-b"), HTML);

  // Missing blob fails recovery explicitly while still reporting pendingChatIds.
  await fs.rm(path.join(blobsDir, blobName), { force: true });
  assert.deepEqual(await store.pendingChatIds(), ["chat-b"]);
  await assert.rejects(
    store.recover([{ id: "chat-b", messages: [] }], async () => undefined),
    /missing or unreadable/u,
  );
});

test("reconcilePersisted and recover refuse to commit a pending record whose external blob is missing or tampered", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();

  const staged = artifact("media-persisted-missing-blob");
  await store.stage({
    chatId: "chat-reconcile",
    generationId: "gen-reconcile",
    artifact: staged,
    html: HTML,
  });

  const blobsDir = path.join(root, "generative-ui-artifacts-blobs");
  const [blobName] = await fs.readdir(blobsDir);
  assert.ok(blobName);
  await fs.rm(path.join(blobsDir, blobName), { force: true });

  const persistedChat = {
    id: "chat-reconcile",
    messages: [{ role: "assistant", htmlArtifacts: [staged] }],
  };

  await assert.rejects(store.reconcilePersisted(persistedChat), /missing or unreadable/u);
  assert.equal(await store.hasPending("chat-reconcile"), true);

  await assert.rejects(
    store.recover([persistedChat], async () => undefined),
    /missing or unreadable/u,
  );
  assert.equal(
    await store.hasPending("chat-reconcile"),
    true,
    "failed reconciliation must leave the broken record pending instead of committed",
  );
});

test("initialize migrates intermediate mixed v1 HTML index rows into v2 idempotently", async () => {
  const root = await storageRoot();
  const blobsDir = path.join(root, "generative-ui-artifacts-blobs");
  await fs.mkdir(blobsDir, { recursive: true, mode: 0o700 });
  const externalHtml = "<main>migrated external visual</main>";
  const externalHash = createHash("sha256").update(externalHtml, "utf8").digest("hex");
  await fs.writeFile(path.join(blobsDir, `${externalHash}.html`), externalHtml, { mode: 0o600 });

  const inlineArt = artifact("media-inline-v1");
  const externalArt = { ...artifact("media-external-v1"), size: Buffer.byteLength(externalHtml) };
  await fs.writeFile(
    path.join(root, "generative-ui-artifacts.json"),
    JSON.stringify({
      version: 1,
      revision: 4,
      records: [
        {
          version: 1,
          chatId: "chat-inline",
          generationId: "gen-inline",
          artifact: inlineArt,
          html: HTML,
          committed: true,
          stagedAt: 100,
        },
        {
          version: 1,
          chatId: "chat-external",
          generationId: "gen-external",
          artifact: externalArt,
          htmlHash: externalHash,
          committed: true,
          stagedAt: 200,
        },
      ],
    }),
    { mode: 0o600 },
  );

  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();
  assert.deepEqual(store.availability(), { available: true });
  assert.equal(await store.htmlFor("chat-inline", inlineArt.mediaId), HTML);
  assert.equal(await store.htmlFor("chat-external", externalArt.mediaId), externalHtml);

  // Legacy index now holds only inline v1 records; v2 holds the migrated external record.
  const legacyAfter = JSON.parse(
    await fs.readFile(path.join(root, "generative-ui-artifacts.json"), "utf8"),
  ) as { version: number; records: Array<{ artifact: { mediaId: string }; html?: string }> };
  assert.equal(legacyAfter.version, 1);
  assert.deepEqual(
    legacyAfter.records.map((record) => record.artifact.mediaId),
    [inlineArt.mediaId],
  );
  assert.equal(legacyAfter.records[0]?.html, HTML);

  const v2After = JSON.parse(
    await fs.readFile(path.join(root, "generative-ui-artifacts-v2.json"), "utf8"),
  ) as { version: number; records: Array<{ artifact: { mediaId: string }; htmlHash: string }> };
  assert.equal(v2After.version, 2);
  assert.deepEqual(
    v2After.records.map((record) => record.artifact.mediaId),
    [externalArt.mediaId],
  );
  assert.equal(v2After.records[0]?.htmlHash, externalHash);

  // Reopen confirms clean availability and readable visuals across restart.
  const reopened = new GenerativeUiArtifactStore({ root: () => root });
  await reopened.initialize();
  assert.deepEqual(reopened.availability(), { available: true });
  assert.equal(await reopened.htmlFor("chat-inline", inlineArt.mediaId), HTML);
  assert.equal(await reopened.htmlFor("chat-external", externalArt.mediaId), externalHtml);
});

test("duplicateSelected and prepareSelectedCopy reject missing or tampered v2 source blobs atomically", async () => {
  const root = await storageRoot();
  const store = new GenerativeUiArtifactStore({ root: () => root });
  await store.initialize();

  const healthyHtml = "<section>healthy visual</section>";
  const brokenHtml = "<section>broken visual</section>";
  const healthyArt = { ...artifact("media-healthy"), size: Buffer.byteLength(healthyHtml) };
  const brokenArt = { ...artifact("media-broken"), size: Buffer.byteLength(brokenHtml) };

  await store.stage({
    chatId: "chat-src",
    generationId: "gen-1",
    artifact: healthyArt,
    html: healthyHtml,
  });
  await store.stage({
    chatId: "chat-src",
    generationId: "gen-1",
    artifact: brokenArt,
    html: brokenHtml,
  });
  await store.commit("chat-src", [healthyArt.mediaId, brokenArt.mediaId]);

  // Tamper with brokenArt's blob so its SHA-256 no longer matches.
  const brokenHash = createHash("sha256").update(brokenHtml, "utf8").digest("hex");
  const brokenBlobPath = path.join(root, "generative-ui-artifacts-blobs", `${brokenHash}.html`);
  await fs.writeFile(brokenBlobPath, "<section>tamper visual</section>", { mode: 0o600 });

  await assert.rejects(
    store.duplicateSelected("chat-src", "chat-dup-target", [healthyArt.mediaId, brokenArt.mediaId]),
    /could not be copied/u,
  );
  assert.equal(
    await store.artifactFor(
      "chat-dup-target",
      remappedHtmlArtifactMediaId("chat-dup-target", healthyArt.mediaId),
    ),
    undefined,
    "failed duplicateSelected must not publish partial target records",
  );

  // Also test missing blob via prepareSelectedCopy.
  await fs.rm(brokenBlobPath, { force: true });
  await assert.rejects(
    store.prepareSelectedCopy("chat-src", "chat-prep-target", [
      healthyArt.mediaId,
      brokenArt.mediaId,
    ]),
    /could not be copied/u,
  );
  assert.equal(await store.hasPending("chat-prep-target"), false);
});
