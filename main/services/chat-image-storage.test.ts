import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import test from "node:test";
import {
  createChatAttachmentRequestHandler,
  parseChatImageUrl,
} from "./chat-attachment-request-handler.js";
import { CHAT_IMAGES_DIRECTORY, createChatImageStore, imageSha256 } from "./chat-image-store.js";
import { createChatStore } from "./chat-store-core.js";
import type { Attachment } from "./types.js";
import { parseAttachments, withReadableImages } from "./attachment-contract.js";
import { projectAidenChatExport } from "./chat-export.js";
import { chatForRenderer } from "./visible-chat-projection.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const PNG_BYTES = Buffer.from(PNG, "base64");
const DAY = 24 * 60 * 60 * 1000;

async function tempDir(t: test.TestContext): Promise<string> {
  const directory = await temporaryDirectory(t, "aiden-chat-images-");
  return directory;
}

function image(id: string, data = PNG): Attachment {
  return {
    id,
    name: `${id}.png`,
    mimeType: "image/png",
    kind: "image",
    size: Buffer.from(data, "base64").length,
    data,
  };
}

async function imageFiles(directory: string): Promise<string[]> {
  const root = path.join(directory, CHAT_IMAGES_DIRECTORY);
  const names: string[] = [];
  for (const shard of (await fs.readdir(root).catch(() => [])).filter((name) =>
    /^[0-9a-f]{2}$/u.test(name),
  )) {
    for (const name of await fs.readdir(path.join(root, shard))) names.push(name);
  }
  return names.sort();
}

async function ageImageFiles(directory: string, ms: number): Promise<void> {
  const root = path.join(directory, CHAT_IMAGES_DIRECTORY);
  const then = new Date(Date.now() - ms);
  for (const shard of (await fs.readdir(root)).filter((name) => /^[0-9a-f]{2}$/u.test(name))) {
    for (const name of await fs.readdir(path.join(root, shard))) {
      await fs.utimes(path.join(root, shard, name), then, then);
    }
  }
}

async function chatWithImage(directory: string) {
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Look",
    attachments: [image("photo")],
  });
  return { store, chatId: chat.id };
}

test("an image is stored once by its hash and read back only at its recorded size", async (t) => {
  const directory = await tempDir(t);
  const images = createChatImageStore(async () => directory);
  const sha = await images.put(PNG_BYTES);
  assert.equal(sha, imageSha256(PNG_BYTES));
  assert.equal(await images.put(PNG_BYTES), sha);
  assert.deepEqual(await imageFiles(directory), [sha]);
  assert.deepEqual(await images.read(sha, PNG_BYTES.length), PNG_BYTES);
  assert.equal(await images.read(sha, PNG_BYTES.length + 1), undefined);
  assert.equal(await images.read("0".repeat(64), 10), undefined);
  await assert.rejects(images.read("../escape", 10), /Invalid image hash/);

  // A damaged file under the hash is replaced by the next put of the real bytes.
  await fs.writeFile(await images.path(sha), "torn");
  assert.equal(await images.read(sha, PNG_BYTES.length), undefined);
  await images.put(PNG_BYTES);
  assert.deepEqual(await images.read(sha, PNG_BYTES.length), PNG_BYTES);
});

test("sweeping keeps referenced, recent and protected images and removes the rest", async (t) => {
  const directory = await tempDir(t);
  const images = createChatImageStore(async () => directory);
  const kept = await images.put(Buffer.from("kept"));
  const unused = await images.put(Buffer.from("unused"));
  const guarded = await images.put(Buffer.from("guarded"));
  await ageImageFiles(directory, 2 * DAY);
  const recent = await images.put(Buffer.from("recent"));
  const staging = path.join(
    directory,
    CHAT_IMAGES_DIRECTORY,
    unused.slice(0, 2),
    `.${unused}.00000000-0000-4000-8000-000000000000.tmp`,
  );
  await fs.writeFile(staging, "partial");
  const old = new Date(Date.now() - 2 * DAY);
  await fs.utimes(staging, old, old);

  const result = await images.sweep(async () => new Set([kept]), {
    graceMs: DAY,
    isProtected: (sha) => sha === guarded,
  });

  assert.equal(result.removed, 1);
  assert.deepEqual(await imageFiles(directory), [kept, guarded, recent].sort());
});

test("a saved chat keeps image references on disk and still returns the bytes to the app", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  const sha = imageSha256(PNG_BYTES);

  const onDisk = await fs.readFile(path.join(directory, `${chatId}.json`), "utf8");
  assert.ok(!onDisk.includes(PNG), "the chat file carries no image bytes");
  assert.deepEqual(await imageFiles(directory), [sha]);

  // The app gets the image exactly as a new message carries it, so every
  // exact-shape check (model turns, exports, the CLI server) still accepts it.
  const loaded = (await store.get(chatId))!.messages[0]!.attachments!;
  assert.deepEqual(loaded, [image("photo")]);
  assert.deepEqual(parseAttachments(loaded), [image("photo")]);

  const reference = (await store.getWithImageReferences(chatId))!.messages[0]!.attachments![0]!;
  assert.equal(reference.data, undefined);
  assert.equal(reference.sha256, sha);
  assert.deepEqual([reference.width, reference.height], [1, 1]);

  // A chat read with its bytes still reaches the window as a link.
  const projected = chatForRenderer((await store.get(chatId))!)!.messages[0]!.attachments![0]!;
  assert.equal(projected.data, undefined);
  assert.equal(projected.url, `aiden-attachment://image/${encodeURIComponent(chatId)}/${sha}`);
  assert.deepEqual([projected.width, projected.height], [1, 1]);
});

test("an exported chat carries its images inline and leaves out one whose file is gone", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  await store.appendMessage(chatId, {
    role: "user",
    content: "Second",
    attachments: [image("lost", Buffer.from("lost").toString("base64"))],
  });
  await fs.rm(
    path.join(directory, CHAT_IMAGES_DIRECTORY, imageSha256(Buffer.from("lost")).slice(0, 2)),
    { recursive: true },
  );

  const exported = projectAidenChatExport((await store.get(chatId))!);
  assert.deepEqual(
    exported.chat.messages.map((message) => message.attachments),
    [[image("photo")], undefined],
  );
});

test("an older chat with inline images moves them out the next time it is saved", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  const file = path.join(directory, `${chatId}.json`);
  // Rewrite the chat the way earlier versions stored it: bytes inline, no hash.
  const legacy = JSON.parse(await fs.readFile(file, "utf8"));
  legacy.messages[0].attachments = [image("photo")];
  await fs.writeFile(file, JSON.stringify(legacy));
  await fs.rm(path.join(directory, CHAT_IMAGES_DIRECTORY), { recursive: true });

  const reopened = createChatStore(async () => directory);
  assert.equal((await reopened.get(chatId))!.messages[0]!.attachments![0]!.data, PNG);
  assert.ok(
    (await fs.readFile(file, "utf8")).includes(PNG),
    "reading alone does not rewrite the chat",
  );

  await reopened.rename(chatId, "Renamed");
  assert.ok(!(await fs.readFile(file, "utf8")).includes(PNG));
  assert.deepEqual(await imageFiles(directory), [imageSha256(PNG_BYTES)]);
  assert.equal((await store.get(chatId))!.messages[0]!.attachments![0]!.data, PNG);
});

test("a copied chat shares its source's image file", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  await store.appendMessage(chatId, { role: "assistant", content: "Nice." });
  const copy = await store.copyVisibleHistory({ sourceChatId: chatId });

  assert.deepEqual(await imageFiles(directory), [imageSha256(PNG_BYTES)]);
  assert.equal(copy.messages[0]!.attachments![0]!.data, undefined);
  assert.equal(copy.messages[0]!.attachments![0]!.sha256, imageSha256(PNG_BYTES));
  assert.deepEqual(
    [copy.messages[0]!.attachments![0]!.width, copy.messages[0]!.attachments![0]!.height],
    [1, 1],
  );
  assert.equal((await store.get(copy.id))!.messages[0]!.attachments![0]!.data, PNG);
});

test("a chat whose image file is missing still loads, with that image's bytes absent", async (t) => {
  const directory = await tempDir(t);
  const { chatId } = await chatWithImage(directory);
  await fs.rm(path.join(directory, CHAT_IMAGES_DIRECTORY), { recursive: true });

  let reports = 0;
  const reopened = createChatStore(async () => directory, undefined, {
    onImageUnavailable: () => {
      reports += 1;
    },
  });
  const message = (await reopened.get(chatId))!.messages[0]!;
  assert.equal(message.content, "Look");
  assert.equal(message.attachments?.length, 1);
  assert.equal(message.attachments![0]!.data, undefined);
  // Exact-shape consumers skip the unreadable image instead of refusing the message.
  assert.deepEqual(withReadableImages(message.attachments), []);
  await reopened.get(chatId);
  assert.equal(reports, 1, "reported once per missing file");
});

test("images of a deleted chat are swept while images another chat still uses stay", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  const other = await store.create({});
  const otherBytes = Buffer.from(PNG_BYTES);
  otherBytes[otherBytes.length - 1] ^= 1; // a different file, still the right size for the record
  await store.appendMessage(other.id, {
    role: "user",
    content: "Keep",
    attachments: [image("photo"), image("second", otherBytes.toString("base64"))],
  });
  await store.appendMessage(chatId, {
    role: "user",
    content: "Only here",
    attachments: [image("third", Buffer.from("only-here").toString("base64"))],
  });
  await store.remove(other.id);
  await ageImageFiles(directory, 2 * DAY);

  // This process wrote those images within the day, so they are kept.
  assert.equal((await store.sweepUnusedImages()).removed, 0);

  // After a restart, the sweep the deletion asked for removes only the image
  // no remaining chat names.
  const restarted = createChatStore(async () => directory);
  assert.equal((await restarted.sweepUnusedImages({ onlyWhenNeeded: true })).removed, 1);
  assert.deepEqual(
    await imageFiles(directory),
    [imageSha256(PNG_BYTES), imageSha256(Buffer.from("only-here"))].sort(),
  );
  const messages = (await restarted.get(chatId))!.messages;
  assert.equal(
    messages[messages.length - 1]!.attachments![0]!.data,
    Buffer.from("only-here").toString("base64"),
  );

  // Nothing was deleted since, so the next start reads no chats at all.
  await store.appendMessage(chatId, {
    role: "user",
    content: "Orphan",
    attachments: [image("orphan", Buffer.from("orphan").toString("base64"))],
  });
  await store.clearMessages(chatId);
  await ageImageFiles(directory, 2 * DAY);
  const quiet = createChatStore(async () => directory);
  assert.equal((await quiet.sweepUnusedImages({ onlyWhenNeeded: true })).removed, 3);
  assert.equal((await quiet.sweepUnusedImages({ onlyWhenNeeded: true })).removed, 0);
});

test("a delete that fails after the chat file is gone still leaves its images to a later sweep", async (t) => {
  const directory = await tempDir(t);
  let failDirectorySync = false;
  const store = createChatStore(async () => directory, undefined, {
    syncDirectory: async () => {
      if (failDirectorySync) throw Object.assign(new Error("No space left"), { code: "ENOSPC" });
    },
  });
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Look",
    attachments: [image("photo")],
  });

  failDirectorySync = true;
  await assert.rejects(store.remove(chat.id), /No space left/);
  failDirectorySync = false;
  await assert.rejects(fs.access(path.join(directory, `${chat.id}.json`)), { code: "ENOENT" });

  await ageImageFiles(directory, 2 * DAY);
  const restarted = createChatStore(async () => directory);
  assert.equal((await restarted.sweepUnusedImages({ onlyWhenNeeded: true })).removed, 1);
  assert.deepEqual(await imageFiles(directory), []);
});

test("a sweep that overlaps a delete does not use up the deleted chat's cleanup", async (t) => {
  const directory = await tempDir(t);
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Look",
    attachments: [image("photo")],
  });
  await ageImageFiles(directory, 2 * DAY);

  // The sweep runs while the delete has started but the chat still names its image.
  let overlapping: Promise<unknown> | undefined;
  await store.remove(chat.id, async () => {
    overlapping = createChatStore(async () => directory).sweepUnusedImages({
      onlyWhenNeeded: true,
    });
    assert.equal(((await overlapping) as { removed: number }).removed, 0);
  });
  assert.deepEqual(await imageFiles(directory), [imageSha256(PNG_BYTES)]);

  const restarted = createChatStore(async () => directory);
  assert.equal((await restarted.sweepUnusedImages({ onlyWhenNeeded: true })).removed, 1);
  assert.deepEqual(await imageFiles(directory), []);
});

test("a staging file left by an interrupted write is cleaned up once it is old enough", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  const sha = imageSha256(PNG_BYTES);
  await store.clearMessages(chatId);
  await ageImageFiles(directory, 2 * DAY);
  const staging = path.join(
    directory,
    CHAT_IMAGES_DIRECTORY,
    sha.slice(0, 2),
    `.${sha}.${randomUUID()}.tmp`,
  );
  await fs.writeFile(staging, PNG_BYTES);

  // The unused image goes; the staging file is too young, so the cleanup
  // request stays for a later pass.
  const restarted = createChatStore(async () => directory);
  assert.equal((await restarted.sweepUnusedImages({ onlyWhenNeeded: true })).removed, 1);
  assert.deepEqual(await imageFiles(directory), [path.basename(staging)]);

  await ageImageFiles(directory, 2 * DAY);
  await createChatStore(async () => directory).sweepUnusedImages({ onlyWhenNeeded: true });
  assert.deepEqual(await imageFiles(directory), []);
});

test("storing bytes that are already on disk renews them, so a sweep keeps them", async (t) => {
  const directory = await tempDir(t);
  const images = createChatImageStore(async () => directory);
  const sha = await images.put(PNG_BYTES);
  await ageImageFiles(directory, 2 * DAY);
  await images.put(PNG_BYTES);
  const { removed, deferred, nextDueInMs } = await images.sweep(async () => new Set(), {
    graceMs: DAY,
  });
  assert.deepEqual({ removed, deferred }, { removed: 0, deferred: 1 });
  assert.ok(nextDueInMs! > DAY - 60_000 && nextDueInMs! <= DAY, "due again about a day from now");
  assert.deepEqual(await imageFiles(directory), [sha]);
});

test("a put of bytes another put is still syncing waits until the file is durable", async (t) => {
  const directory = await tempDir(t);
  const shard = imageSha256(PNG_BYTES).slice(0, 2);
  let reachedShardSync!: () => void;
  const reached = new Promise<void>((resolve) => (reachedShardSync = resolve));
  let releaseShardSync!: () => void;
  const released = new Promise<void>((resolve) => (releaseShardSync = resolve));
  let shardSyncs = 0;
  const images = createChatImageStore(async () => directory, {
    syncFile: async () => undefined,
    syncDirectory: async (target) => {
      if (path.basename(target) !== shard) return;
      shardSyncs += 1;
      if (shardSyncs === 1) {
        reachedShardSync();
        await released;
      }
    },
  });

  const first = images.put(PNG_BYTES);
  await reached; // the file is visible, its directory entry not yet durable
  let secondDone = false;
  const second = images.put(PNG_BYTES).then(() => (secondDone = true));
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(secondDone, false, "the second put waits for the first one's sync");
  releaseShardSync();
  await Promise.all([first, second]);
});

test("a put after a failed sync syncs the existing file again before it succeeds", async (t) => {
  const directory = await tempDir(t);
  const sha = imageSha256(PNG_BYTES);
  const synced: string[] = [];
  let failShard = true;
  const images = createChatImageStore(async () => directory, {
    syncFile: async (target) => {
      synced.push(`file ${path.basename(target)}`);
    },
    syncDirectory: async (target) => {
      if (path.basename(target) !== sha.slice(0, 2)) return;
      if (failShard) {
        failShard = false;
        throw Object.assign(new Error("I/O error"), { code: "EIO" });
      }
      synced.push("shard");
    },
  });

  await assert.rejects(images.put(PNG_BYTES), /I\/O error/);
  assert.deepEqual(
    await imageFiles(directory),
    [sha],
    "the file was published before the sync failed",
  );
  synced.length = 0;
  assert.equal(await images.put(PNG_BYTES), sha);
  assert.deepEqual(synced, [`file ${sha}`, "shard"]);

  // Once durable, reusing the bytes in this process syncs nothing more.
  synced.length = 0;
  await images.put(PNG_BYTES);
  assert.deepEqual(synced, []);

  // A swept image written again starts over: its new file is synced again
  // after another failed sync, not trusted from before.
  await images.sweep(async () => new Set(), { graceMs: 0 });
  assert.deepEqual(await imageFiles(directory), []);
  failShard = true;
  await assert.rejects(images.put(PNG_BYTES), /I\/O error/);
  synced.length = 0;
  assert.equal(await images.put(PNG_BYTES), sha);
  assert.deepEqual(synced, [`file ${sha}`, "shard"]);
});

test("unused images still inside their grace are swept once it runs out, without another delete", async (t) => {
  const directory = await tempDir(t);
  const store = createChatStore(async () => directory, undefined, {
    imageSweepDelayMs: 20,
    imageSweepGraceMs: 300,
  });
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Look",
    attachments: [image("photo")],
  });
  await store.remove(chat.id);
  assert.deepEqual(await imageFiles(directory), [imageSha256(PNG_BYTES)]);

  // The sweep removes the file first and its marker after, so wait for both.
  const marker = path.join(directory, CHAT_IMAGES_DIRECTORY, ".sweep-needed");
  const markerGone = async () =>
    fs.access(marker).then(
      () => false,
      () => true,
    );
  const deadline = Date.now() + 5_000;
  while (
    ((await imageFiles(directory)).length > 0 || !(await markerGone())) &&
    Date.now() < deadline
  ) {
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  assert.deepEqual(await imageFiles(directory), []);
  await assert.rejects(fs.access(marker), { code: "ENOENT" });
});

test("a sweep that cannot finish is tried again later, without another delete", async (t) => {
  const directory = await tempDir(t);
  let failNextResolve = false;
  const resolveDirectory = async () => {
    if (failNextResolve) {
      failNextResolve = false;
      throw new Error("chats folder briefly unavailable");
    }
    return directory;
  };
  const store = createChatStore(resolveDirectory, undefined, {
    imageSweepDelayMs: 20,
    imageSweepGraceMs: 0,
  });
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Look",
    attachments: [image("photo")],
  });
  await store.remove(chat.id);
  // The sweep the delete scheduled fails before it can look at any file.
  failNextResolve = true;

  const marker = path.join(directory, CHAT_IMAGES_DIRECTORY, ".sweep-needed");
  const markerGone = async () =>
    fs.access(marker).then(
      () => false,
      () => true,
    );
  const deadline = Date.now() + 5_000;
  while (
    ((await imageFiles(directory)).length > 0 || !(await markerGone())) &&
    Date.now() < deadline
  ) {
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  assert.equal(failNextResolve, false, "the first sweep ran and failed");
  assert.deepEqual(await imageFiles(directory), []);
  await assert.rejects(fs.access(marker), { code: "ENOENT" });
});

test("the window's image link serves the stored bytes and revalidates by hash", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  const handler = createChatAttachmentRequestHandler(store);

  const projected = chatForRenderer((await store.getWithImageReferences(chatId))!)!;
  const attachment = projected.messages[0]!.attachments![0]!;
  assert.equal(attachment.data, undefined, "the window receives a link instead of the bytes");
  const url = attachment.url!;
  assert.deepEqual(parseChatImageUrl(url), { chatId, sha256: imageSha256(PNG_BYTES) });

  const response = await handler(new Request(url));
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("content-type"), "image/png");
  assert.equal(response.headers.get("etag"), `"${imageSha256(PNG_BYTES)}"`);
  assert.deepEqual(Buffer.from(await response.arrayBuffer()), PNG_BYTES);

  const revalidated = await handler(
    new Request(url, { headers: { "if-none-match": response.headers.get("etag")! } }),
  );
  assert.equal(revalidated.status, 304);
  assert.equal((await revalidated.arrayBuffer()).byteLength, 0);

  const head = await handler(new Request(url, { method: "HEAD" }));
  assert.equal(head.status, 200);
  assert.equal(head.headers.get("content-length"), String(PNG_BYTES.length));
});

test("an image link only works for an image the chat still lists", async (t) => {
  const directory = await tempDir(t);
  const { store, chatId } = await chatWithImage(directory);
  const other = await store.create({});
  const handler = createChatAttachmentRequestHandler(store);
  const sha = imageSha256(PNG_BYTES);
  const base = "aiden-attachment://image";

  const statuses = await Promise.all(
    [
      `${base}/${other.id}/${sha}`,
      `${base}/${chatId}/${"0".repeat(64)}`,
      `${base}/missing-chat/${sha}`,
      `${base}/${chatId}/${sha}?x=1`,
      `${base}/${chatId}/..%2F${sha}`,
      `aiden-attachment://other/${chatId}/${sha}`,
    ].map(async (url) => (await handler(new Request(url))).status),
  );
  assert.deepEqual(statuses, [404, 404, 404, 404, 404, 404]);
  assert.equal(
    (await handler(new Request(`${base}/${chatId}/${sha}`, { method: "POST" }))).status,
    405,
  );
});

test("writes, metadata mutations and reference reads read zero stored image files while get and export still inline bytes", async (t) => {
  const directory = await tempDir(t);
  const rawImages = createChatImageStore(async () => directory);
  let imageReads = 0;
  const store = createChatStore(async () => directory, undefined, {
    images: {
      ...rawImages,
      read: async (sha256, size) => {
        imageReads += 1;
        return rawImages.read(sha256, size);
      },
    },
  });

  const firstSha = imageSha256(PNG_BYTES);
  const secondBytes = Buffer.from(PNG_BYTES);
  secondBytes[secondBytes.length - 1] ^= 1;
  const secondBase64 = secondBytes.toString("base64");
  const secondSha = imageSha256(secondBytes);

  const created = await store.createWithFirstMessage({
    id: "chat-img-ref-1",
    workspaceId: "workspace-1",
    title: "New agent",
    turnId: "turn-1",
    fingerprint: "fp-1",
    assertCurrent: () => undefined,
    message: {
      id: "msg-first-1",
      content: "Inspect this screenshot",
      attachments: [image("first")],
    },
  });
  assert.equal(imageReads, 0);
  const createdAttachment = created.messages[0]!.attachments![0]!;
  assert.equal(createdAttachment.data, undefined);
  assert.equal(createdAttachment.sha256, firstSha);
  assert.deepEqual([createdAttachment.width, createdAttachment.height], [1, 1]);

  const appended = await store.appendMessage(created.id, {
    role: "user",
    content: "Here is another screenshot",
    attachments: [image("grab-thumb_1", secondBase64)],
  });
  assert.equal(imageReads, 0);
  assert.deepEqual(
    appended.messages.map((m) => m.attachments?.[0]?.sha256),
    [firstSha, secondSha],
  );
  assert.ok(appended.messages.every((m) => m.attachments?.[0]?.data === undefined));

  const replied = await store.appendMessage(created.id, {
    role: "assistant",
    content: "Checked both screenshots.",
  });
  const modelUpdated = await store.setChatModelSelection(
    created.id,
    "anthropic",
    "claude-sonnet-4-5",
    () => undefined,
    "high",
  );
  const autoTitled = await store.replaceAutoTitle(created.id, "New agent", "Screenshot check");
  const renamedIfUnchanged = await store.replaceTitleIfUnchanged(
    created.id,
    "Screenshot check",
    "Updated screenshot check",
  );
  const renamed = await store.rename(created.id, "Final title");
  const cuAllowed = await store.setComputerUseAllowed(created.id, true);
  const cuPending = await store.setComputerUsePendingContinue(created.id, true);
  const copied = await store.copyVisibleHistory({ sourceChatId: created.id });
  const referenced = await store.getWithImageReferences(created.id);

  assert.equal(imageReads, 0, "no write, mutation or reference read touches stored image files");

  for (const snapshot of [
    replied,
    modelUpdated,
    autoTitled,
    renamedIfUnchanged,
    renamed,
    cuAllowed,
    cuPending,
    copied,
    referenced,
  ]) {
    assert.ok(snapshot);
    const first = snapshot.messages[0]!.attachments![0]!;
    assert.equal(first.data, undefined);
    assert.equal(first.sha256, firstSha);
    assert.deepEqual([first.width, first.height], [1, 1]);
    const projected = chatForRenderer(snapshot)!.messages[0]!.attachments![0]!;
    assert.equal(projected.data, undefined);
    assert.equal(
      projected.url,
      `aiden-attachment://image/${encodeURIComponent(snapshot.id)}/${firstSha}`,
    );
    assert.deepEqual([projected.width, projected.height], [1, 1]);
  }

  // Legacy unsaved inline attachments keep their inline bytes, while hydrated and reference reads project identical renderer links and dimensions.
  const legacyProjected = chatForRenderer({
    ...created,
    messages: [
      {
        id: "m-legacy",
        role: "user",
        content: "Legacy",
        createdAt: 1,
        attachments: [image("first")],
      },
    ],
  })!.messages[0]!.attachments![0]!;
  assert.equal(legacyProjected.data, PNG);
  assert.equal(legacyProjected.url, undefined);

  // Hydrated reads for exports and model turns still load inline base64 bytes.
  const hydrated = await store.get(created.id);
  assert.equal(imageReads, 2);
  assert.equal(hydrated!.messages[0]!.attachments![0]!.data, PNG);
  assert.equal(hydrated!.messages[1]!.attachments![0]!.data, secondBase64);
  assert.deepEqual(
    chatForRenderer(hydrated!)!.messages[0]!.attachments![0],
    chatForRenderer(referenced!)!.messages[0]!.attachments![0],
  );
  const exported = projectAidenChatExport(hydrated!);
  assert.equal(exported.chat.messages[0]!.attachments![0]!.data, PNG);
});

test("lazy image sweep skips resolving referenced hashes when no image is past grace", async (t) => {
  const directory = await tempDir(t);
  const images = createChatImageStore(async () => directory);
  let scans = 0;
  const resolveEmpty = async () => {
    scans += 1;
    return new Set<string>();
  };

  // Missing images directory: skips scan cleanly.
  assert.deepEqual(await images.sweep(resolveEmpty, { graceMs: DAY }), {
    removed: 0,
    deferred: 0,
  });
  assert.equal(scans, 0);

  // Empty images directory: skips scan cleanly.
  await fs.mkdir(path.join(directory, CHAT_IMAGES_DIRECTORY), { recursive: true });
  assert.deepEqual(await images.sweep(resolveEmpty, { graceMs: DAY }), {
    removed: 0,
    deferred: 0,
  });
  assert.equal(scans, 0);

  // Only a young image (< 24h): skips scan and defers for remaining grace.
  const young = await images.put(Buffer.from("young-image"));
  const youngResult = await images.sweep(resolveEmpty, { graceMs: DAY });
  assert.equal(scans, 0);
  assert.equal(youngResult.removed, 0);
  assert.equal(youngResult.deferred, 1);
  assert.ok(
    youngResult.nextDueInMs! > DAY - 60_000 && youngResult.nextDueInMs! <= DAY,
    "defers until young image leaves its grace window",
  );
  assert.deepEqual(await imageFiles(directory), [young]);

  // Protected old image: still skips scan and defers for graceMs.
  await ageImageFiles(directory, 2 * DAY);
  const protectedResult = await images.sweep(resolveEmpty, {
    graceMs: DAY,
    isProtected: (sha) => sha === young,
  });
  assert.equal(scans, 0);
  assert.equal(protectedResult.removed, 0);
  assert.equal(protectedResult.deferred, 1);
  assert.equal(protectedResult.nextDueInMs, DAY);

  // Only an old staging file and no old images: cleans staging file without scanning.
  await fs.rm(await images.path(young), { force: true });
  const staging = path.join(
    directory,
    CHAT_IMAGES_DIRECTORY,
    young.slice(0, 2),
    `.${young}.${randomUUID()}.tmp`,
  );
  await fs.writeFile(staging, "partial");
  const oldTime = new Date(Date.now() - 2 * DAY);
  await fs.utimes(staging, oldTime, oldTime);
  assert.deepEqual(await images.sweep(resolveEmpty, { graceMs: DAY }), {
    removed: 0,
    deferred: 0,
  });
  assert.equal(scans, 0);
  assert.deepEqual(await imageFiles(directory), []);

  // Old image + referenced young image: scans once, deletes old image, does not defer referenced young image.
  await images.put(Buffer.from("old-unused"));
  const oldKept = await images.put(Buffer.from("old-kept"));
  await ageImageFiles(directory, 2 * DAY);
  const youngKept = await images.put(Buffer.from("young-kept"));
  const mixedResult = await images.sweep(
    async () => {
      scans += 1;
      return new Set([oldKept, youngKept]);
    },
    { graceMs: DAY },
  );
  assert.equal(scans, 1);
  assert.deepEqual(mixedResult, { removed: 1, deferred: 0 });
  assert.deepEqual(await imageFiles(directory), [oldKept, youngKept].sort());

  // Lazy resolver failure (undefined): fails closed and deletes nothing.
  const oldStaging = path.join(
    directory,
    CHAT_IMAGES_DIRECTORY,
    oldKept.slice(0, 2),
    `.${oldKept}.${randomUUID()}.tmp`,
  );
  await fs.writeFile(oldStaging, "partial");
  await fs.utimes(oldStaging, oldTime, oldTime);
  const failedResult = await images.sweep(
    async () => {
      scans += 1;
      return undefined;
    },
    { graceMs: DAY },
  );
  assert.equal(scans, 2);
  assert.deepEqual(failedResult, { removed: 0, deferred: 0, incomplete: true });
  assert.deepEqual(
    await imageFiles(directory),
    [oldKept, youngKept, path.basename(oldStaging)].sort(),
  );
});

test("sweepUnusedImages skips scanning chats when no images are past grace and fails closed when old images meet an unreadable chat", async (t) => {
  const directory = await tempDir(t);
  const imagesDir = path.join(directory, CHAT_IMAGES_DIRECTORY);
  await fs.mkdir(imagesDir, { recursive: true });
  const marker = path.join(imagesDir, ".sweep-needed");

  // An unreadable chat file proves whether referencedImageHashes() scanned chats/.
  const unreadable = path.join(directory, "unreadable-chat.json");
  await fs.writeFile(unreadable, JSON.stringify({ id: "unreadable-chat", messages: [] }));
  await fs.chmod(unreadable, 0o000);
  t.after(async () => {
    await fs.chmod(unreadable, 0o600).catch(() => undefined);
  });

  // Skip permission-based assertions only when running as root where mode 000 is still readable.
  const enforcesPermissions = await fs
    .readFile(unreadable)
    .then(() => false)
    .catch(() => true);

  const store = createChatStore(async () => directory);

  // 1. Zero images: does not scan chats, clears .sweep-needed cleanly.
  await fs.writeFile(marker, "mark-empty");
  const emptyRes = await store.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.deepEqual(emptyRes, { removed: 0 });
  await assert.rejects(fs.access(marker), { code: "ENOENT" });

  // 2. Only young (<24h) image: does not scan chats, keeps .sweep-needed, returns nextDueInMs.
  const rawImages = createChatImageStore(async () => directory);
  const youngSha = await rawImages.put(Buffer.from("fresh-screenshot"));
  await fs.writeFile(marker, "mark-young");
  const youngRes = await store.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.equal(youngRes.removed, 0);
  assert.equal(youngRes.incomplete, undefined);
  assert.ok(youngRes.nextDueInMs! > DAY - 60_000 && youngRes.nextDueInMs! <= DAY);
  await fs.access(marker);
  assert.deepEqual(await imageFiles(directory), [youngSha]);

  // 3. Once the image is older than 24h, scanning chats hits the unreadable file and fails closed.
  await ageImageFiles(directory, 2 * DAY);
  if (enforcesPermissions) {
    const blockedRes = await store.sweepUnusedImages({ onlyWhenNeeded: true });
    assert.deepEqual(blockedRes, { removed: 0, incomplete: true });
    await fs.access(marker);
    assert.deepEqual(await imageFiles(directory), [youngSha]);

    // Restoring read permission lets the next sweep succeed and clear the marker.
    await fs.chmod(unreadable, 0o600);
    const recoveredRes = await store.sweepUnusedImages({ onlyWhenNeeded: true });
    assert.deepEqual(recoveredRes, { removed: 1 });
    await assert.rejects(fs.access(marker), { code: "ENOENT" });
    assert.deepEqual(await imageFiles(directory), []);
  }
});

test("referencedImageHashes cache invalidates on chat edits, protects staged and quarantined refs, and fails closed if a cached chat becomes unreadable", async (t) => {
  const directory = await tempDir(t);
  const writer = createChatStore(async () => directory);
  const chatA = await writer.create({});
  const chatB = await writer.create({});
  const img1Bytes = Buffer.from("img-one");
  const img2Bytes = Buffer.from("img-two");
  const img3Bytes = Buffer.from("img-three");
  const img4Bytes = Buffer.from("img-four");
  const orphan1Bytes = Buffer.from("orphan-one");
  const orphan2Bytes = Buffer.from("orphan-two");
  const orphan3Bytes = Buffer.from("orphan-three");

  await writer.appendMessage(chatA.id, {
    role: "user",
    content: "First",
    attachments: [image("one", img1Bytes.toString("base64"))],
  });
  await writer.appendMessage(chatB.id, {
    role: "user",
    content: "Plain text only",
  });

  const rawImages = createChatImageStore(async () => directory);
  const img1 = imageSha256(img1Bytes);
  const img2 = await rawImages.put(img2Bytes);
  const img3 = await rawImages.put(img3Bytes);
  const img4 = await rawImages.put(img4Bytes);
  await rawImages.put(orphan1Bytes);

  // Quarantined corrupt file and staged write file referencing img3 and img4.
  const quarantined = path.join(directory, `.broken.json.${randomUUID()}.corrupt`);
  await fs.writeFile(quarantined, `{"corrupt": true, "sha256": "${img3}"`);
  const staged = path.join(directory, `.staged.json.${randomUUID()}.chat-write.tmp`);
  await fs.writeFile(staged, `{"sha256":"${img4}"}`);

  await ageImageFiles(directory, 2 * DAY);

  // Sweep 1 (cold): populates the per-file hash cache on this store instance.
  const sweeper = createChatStore(async () => directory);
  const firstSweep = await sweeper.sweepUnusedImages();
  // img2 and orphan1 are unreferenced right now; img1, img3, img4 are referenced.
  assert.equal(firstSweep.removed, 2);
  assert.deepEqual(await imageFiles(directory), [img1, img3, img4].sort());

  // Now mutate Chat A (drop img1), mutate Chat B on disk (reference img2 with whitespace around ':'),
  // and place img2 + orphan2 on disk aged > 24h.
  await writer.clearMessages(chatA.id);
  const chatBPath = path.join(directory, `${chatB.id}.json`);
  const chatBJson = JSON.parse(await fs.readFile(chatBPath, "utf-8"));
  chatBJson.messages.push({
    id: "m-ref",
    role: "user",
    content: "Reference",
    createdAt: Date.now(),
    attachments: [
      { id: "two", name: "two.png", mimeType: "image/png", kind: "image", size: img2Bytes.length },
    ],
  });
  const rewrittenB = JSON.stringify(chatBJson).replace(
    '"kind":"image"',
    `"kind":"image","sha256" : "${img2}"`,
  );
  await fs.writeFile(chatBPath, rewrittenB);
  await rawImages.put(img2Bytes);
  await rawImages.put(orphan2Bytes);
  await ageImageFiles(directory, 2 * DAY);

  // Sweep 2 (warm cache on same sweeper): must invalidate Chat A (removing img1) and Chat B (keeping img2).
  const secondSweep = await sweeper.sweepUnusedImages();
  assert.equal(secondSweep.removed, 2, "removes now-unreferenced img1 and orphan2");
  assert.deepEqual(await imageFiles(directory), [img2, img3, img4].sort());

  // Make an already-cached chat unreadable: Sweep 3 must invalidate via mode/ctimeNs and fail closed.
  await rawImages.put(orphan3Bytes);
  await ageImageFiles(directory, 2 * DAY);
  const marker = path.join(directory, CHAT_IMAGES_DIRECTORY, ".sweep-needed");
  await fs.writeFile(marker, "mark-cached-unreadable");
  await fs.chmod(chatBPath, 0o000);
  t.after(async () => {
    await fs.chmod(chatBPath, 0o600).catch(() => undefined);
  });
  const enforcesPermissions = await fs
    .readFile(chatBPath)
    .then(() => false)
    .catch(() => true);
  if (enforcesPermissions) {
    const thirdSweep = await sweeper.sweepUnusedImages({ onlyWhenNeeded: true });
    assert.deepEqual(thirdSweep, { removed: 0, incomplete: true });
    await fs.access(marker);
    assert.deepEqual(
      await imageFiles(directory),
      [img2, img3, img4, imageSha256(orphan3Bytes)].sort(),
    );
  }
});

test("sweep handles many text-only chats across cold and warm passes accurately", async (t) => {
  const directory = await tempDir(t);
  const textPayload = JSON.stringify({
    id: "bulk",
    title: "Bulk chat",
    createdAt: 1700000000000,
    updatedAt: 1700000000000,
    messages: [
      { id: "m1", role: "assistant", content: "x".repeat(4_000), createdAt: 1700000000000 },
    ],
  });
  await Promise.all(
    Array.from({ length: 120 }, (_, i) =>
      fs.writeFile(path.join(directory, `bulk-${String(i).padStart(3, "0")}.json`), textPayload),
    ),
  );
  const rawImages = createChatImageStore(async () => directory);
  const kept = await rawImages.put(Buffer.from("kept-bulk"));
  await fs.writeFile(
    path.join(directory, "with-image.json"),
    JSON.stringify({ id: "with-image", messages: [{ attachments: [{ sha256: kept }] }] }),
  );
  await Promise.all(
    Array.from({ length: 5 }, (_, i) => rawImages.put(Buffer.from(`orphan-bulk-${i}`))),
  );
  await ageImageFiles(directory, 2 * DAY);

  const sweeper = createChatStore(async () => directory);
  // Cold sweep with 5 old orphans + 1 kept old image across 121 chats.
  assert.deepEqual(await sweeper.sweepUnusedImages(), { removed: 5 });
  assert.deepEqual(await imageFiles(directory), [kept]);

  // Recreate orphans and run warm sweep on the same store instance.
  await Promise.all(
    Array.from({ length: 5 }, (_, i) => rawImages.put(Buffer.from(`orphan-bulk-${i}`))),
  );
  await ageImageFiles(directory, 2 * DAY);
  assert.deepEqual(await sweeper.sweepUnusedImages(), { removed: 5 });
  assert.deepEqual(await imageFiles(directory), [kept]);
});

test("sweepUnusedImages fails closed when a chat file from readdir becomes a directory or symlink before lstat", async (t) => {
  const directory = await tempDir(t);
  const writer = createChatStore(async () => directory);
  const chatA = await writer.create({});
  const chatB = await writer.create({});
  const imgABytes = Buffer.from("concurrent-dir-img");
  const imgBBytes = Buffer.from("concurrent-symlink-img");
  const orphanBytes = Buffer.from("concurrent-orphan-img");

  await writer.appendMessage(chatA.id, {
    role: "user",
    content: "Chat A",
    attachments: [image("a", imgABytes.toString("base64"))],
  });
  await writer.appendMessage(chatB.id, {
    role: "user",
    content: "Chat B",
    attachments: [image("b", imgBBytes.toString("base64"))],
  });
  const rawImages = createChatImageStore(async () => directory);
  const imgA = imageSha256(imgABytes);
  const imgB = imageSha256(imgBBytes);
  const orphan = await rawImages.put(orphanBytes);
  await ageImageFiles(directory, 2 * DAY);

  const chatAPath = path.join(directory, `${chatA.id}.json`);
  const chatBPath = path.join(directory, `${chatB.id}.json`);
  const chatAContent = await fs.readFile(chatAPath, "utf-8");
  const chatBContent = await fs.readFile(chatBPath, "utf-8");
  const marker = path.join(directory, CHAT_IMAGES_DIRECTORY, ".sweep-needed");

  // 1. Concurrent replacement with a directory before lstat must fail closed without removing anything.
  let replaceChatAWithDir = true;
  const dirRaceStore = createChatStore(async () => directory, undefined, {
    lstatChatFile: async (target) => {
      if (replaceChatAWithDir && target === chatAPath) {
        replaceChatAWithDir = false;
        await fs.rm(chatAPath);
        await fs.mkdir(chatAPath);
      }
      return fs.lstat(target, { bigint: true });
    },
  });
  await fs.writeFile(marker, "mark-dir-race");
  const dirRaceResult = await dirRaceStore.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.deepEqual(dirRaceResult, { removed: 0, incomplete: true });
  await fs.access(marker);
  assert.deepEqual(await imageFiles(directory), [imgA, imgB, orphan].sort());

  // Restore Chat A as a regular file and warm the cache on a fresh store.
  await fs.rm(chatAPath, { recursive: true });
  await fs.writeFile(chatAPath, chatAContent);

  let replaceChatBWithSymlink = false;
  const symlinkTarget = path.join(directory, "..", `symlink-target-${randomUUID()}.json`);
  await fs.writeFile(symlinkTarget, JSON.stringify({ id: "external", messages: [] }));
  t.after(async () => {
    await fs.rm(symlinkTarget, { force: true }).catch(() => undefined);
  });
  const symlinkRaceStore = createChatStore(async () => directory, undefined, {
    lstatChatFile: async (target) => {
      if (replaceChatBWithSymlink && target === chatBPath) {
        replaceChatBWithSymlink = false;
        await fs.rm(chatBPath);
        await fs.symlink(symlinkTarget, chatBPath);
      }
      return fs.lstat(target, { bigint: true });
    },
  });

  // Cold sweep warms referencedImageHashCache and cleans the initial orphan.
  assert.deepEqual(await symlinkRaceStore.sweepUnusedImages(), { removed: 1 });
  assert.deepEqual(await imageFiles(directory), [imgA, imgB].sort());

  // 2. Concurrent replacement of a cached chat file with a symlink before lstat must fail closed
  //    and invalidate its cached entry.
  const orphan2 = await rawImages.put(Buffer.from("concurrent-orphan-2"));
  await ageImageFiles(directory, 2 * DAY);
  await fs.writeFile(marker, "mark-symlink-race");
  replaceChatBWithSymlink = true;
  const symlinkRaceResult = await symlinkRaceStore.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.deepEqual(symlinkRaceResult, { removed: 0, incomplete: true });
  await fs.access(marker);
  assert.deepEqual(await imageFiles(directory), [imgA, imgB, orphan2].sort());

  // Restore Chat B without its image reference: next sweep must re-read Chat B (not stale cache),
  // remove both orphan2 and imgB, keep imgA, and clear .sweep-needed.
  await fs.rm(chatBPath);
  await fs.writeFile(chatBPath, JSON.stringify({ id: chatB.id, messages: [] }));
  assert.equal(chatBContent.includes(imgB), true);
  const recoveryResult = await symlinkRaceStore.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.deepEqual(recoveryResult, { removed: 2 });
  await assert.rejects(fs.access(marker), { code: "ENOENT" });
  assert.deepEqual(await imageFiles(directory), [imgA]);
});

test("sweepUnusedImages defers recent referenced images without scanning chats and clears the marker once past grace", async (t) => {
  const directory = await tempDir(t);
  const { chatId } = await chatWithImage(directory);
  const kept = imageSha256(PNG_BYTES);
  const marker = path.join(directory, CHAT_IMAGES_DIRECTORY, ".sweep-needed");
  await fs.writeFile(marker, "mark-recent-referenced");

  let chatStats = 0;
  const sweeper = createChatStore(async () => directory, undefined, {
    lstatChatFile: async (target) => {
      chatStats += 1;
      return fs.lstat(target, { bigint: true });
    },
  });

  // While the referenced image is inside grace, chats are not scanned and the marker stays
  // with nextDueInMs scheduled for when the image leaves grace.
  const first = await sweeper.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.equal(chatStats, 0);
  assert.equal(first.removed, 0);
  assert.equal(first.incomplete, undefined);
  assert.ok(first.nextDueInMs! > DAY - 60_000 && first.nextDueInMs! <= DAY);
  await fs.access(marker);
  assert.deepEqual(await imageFiles(directory), [kept]);

  // Once the image is past grace, one follow-up sweep scans chats, sees it is still referenced,
  // deletes nothing, and clears .sweep-needed so subsequent sweeps do no work.
  await ageImageFiles(directory, 2 * DAY);
  const second = await sweeper.sweepUnusedImages({ onlyWhenNeeded: true });
  assert.deepEqual(second, { removed: 0 });
  assert.ok(chatStats > 0);
  await assert.rejects(fs.access(marker), { code: "ENOENT" });
  assert.deepEqual(await imageFiles(directory), [kept]);
  assert.ok(await sweeper.get(chatId));

  const statsAfterClear = chatStats;
  assert.deepEqual(await sweeper.sweepUnusedImages({ onlyWhenNeeded: true }), { removed: 0 });
  assert.equal(chatStats, statsAfterClear);
});
