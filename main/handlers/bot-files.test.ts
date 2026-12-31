import assert from "node:assert/strict";
import { mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  listWorkspaceFiles,
  readWorkspaceFile,
  readWorkspaceImage,
  resolveWorkspaceFileForReveal,
} from "../services/workspace-files.js";
import {
  BOT_FILES_LIST_CHANNEL,
  BOT_FILES_READ_CHANNEL,
  BOT_FILES_READ_IMAGE_CHANNEL,
  BOT_FILES_REVEAL_CHANNEL,
  createBotFileHandlers,
} from "./bot-files.js";
import { BOT_IPC_GROUP } from "./bot-lazy-groups.js";
import { bindTrustedIpcHandlersForTest } from "./test-support/trusted-ipc.js";

/** Real 1x1 PNG binary fixture (contains NUL and non-UTF-8 bytes). */
const ONE_PIXEL_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
  "base64",
);
const ZIP_BYTES = Buffer.from([0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0xff, 0x00, 0x08, 0x00]);

async function setup() {
  const root = await mkdtemp(join(tmpdir(), "aiden-bot-files-"));
  const home = join(root, "home");
  await mkdir(join(home, "lists"), { recursive: true });
  await mkdir(join(home, "media"), { recursive: true });
  await mkdir(join(home, "archives"), { recursive: true });
  await writeFile(join(home, "lists", "groceries.md"), "eggs\nmilk\n");
  await writeFile(join(home, "media", "shot-1.png"), ONE_PIXEL_PNG);
  await writeFile(join(home, "media", "fake.png"), "not really a png\n");
  await writeFile(join(home, "archives", "bundle.zip"), ZIP_BYTES);
  await writeFile(join(root, "secret.txt"), "outside the Bot folder");
  await writeFile(join(root, "secret.png"), ONE_PIXEL_PNG);
  await symlink(join(root, "secret.png"), join(home, "media", "escape.png"));
  const revealed: string[] = [];
  const handlers = new Map<string, (event: unknown, ...args: unknown[]) => unknown>();
  bindTrustedIpcHandlersForTest(
    BOT_IPC_GROUP,
    (channel, handler) => handlers.set(channel, handler),
    createBotFileHandlers({
      homePath: async (botId) => {
        if (botId !== "bot:1") throw new Error("This bot is no longer available.");
        return home;
      },
      list: listWorkspaceFiles,
      read: readWorkspaceFile,
      readImage: readWorkspaceImage,
      reveal: async (botRoot, relative, signal) => {
        revealed.push(await resolveWorkspaceFileForReveal(botRoot, relative, signal));
      },
    }),
  );
  const invoke = (channel: string, ...args: unknown[]) =>
    Promise.resolve(handlers.get(channel)!({}, ...args));
  return { root, home, revealed, invoke };
}

test("bots:files lists, reads text/images, and reveals files in the Bot's own folder only", async (t) => {
  const { root, home, revealed, invoke } = await setup();
  t.after(() => rm(root, { recursive: true, force: true }));

  const index = (await invoke(BOT_FILES_LIST_CHANNEL, "bot:1")) as {
    entries: Array<{ path: string; kind: string }>;
  };
  assert.ok(
    index.entries.some((entry) => entry.path === "lists/groceries.md" && entry.kind === "file"),
  );
  assert.ok(
    index.entries.some((entry) => entry.path === "media/shot-1.png" && entry.kind === "file"),
  );
  assert.equal(
    index.entries.some((entry) => entry.path.includes("secret")),
    false,
  );

  const document = (await invoke(BOT_FILES_READ_CHANNEL, "bot:1", "lists/groceries.md")) as {
    path: string;
    content: string;
  };
  assert.deepEqual([document.path, document.content], ["lists/groceries.md", "eggs\nmilk\n"]);

  // Binary PNG is rejected by the text reader, but previewed cleanly by readImage.
  await assert.rejects(invoke(BOT_FILES_READ_CHANNEL, "bot:1", "media/shot-1.png"), /is binary/u);
  const image = (await invoke(BOT_FILES_READ_IMAGE_CHANNEL, "bot:1", "media/shot-1.png")) as {
    path: string;
    mimeType: string;
    data: Uint8Array;
    size: number;
  };
  assert.equal(image.path, "media/shot-1.png");
  assert.equal(image.mimeType, "image/png");
  assert.equal(image.size, ONE_PIXEL_PNG.byteLength);
  assert.deepEqual(Buffer.from(image.data), ONE_PIXEL_PNG);

  // Non-images and symlink/traversal escapes are refused by readImage.
  await assert.rejects(
    invoke(BOT_FILES_READ_IMAGE_CHANNEL, "bot:1", "media/fake.png"),
    /not a supported image/u,
  );
  await assert.rejects(
    invoke(BOT_FILES_READ_IMAGE_CHANNEL, "bot:1", "archives/bundle.zip"),
    /not a supported image/u,
  );
  await assert.rejects(invoke(BOT_FILES_READ_IMAGE_CHANNEL, "bot:1", "../secret.png"));
  await assert.rejects(invoke(BOT_FILES_READ_IMAGE_CHANNEL, "bot:1", "media/escape.png"));

  // Reveal resolves only real files inside the Bot's own folder.
  await invoke(BOT_FILES_REVEAL_CHANNEL, "bot:1", "media/shot-1.png");
  await invoke(BOT_FILES_REVEAL_CHANNEL, "bot:1", "archives/bundle.zip");
  assert.deepEqual(revealed, [
    await realpath(join(home, "media", "shot-1.png")),
    await realpath(join(home, "archives", "bundle.zip")),
  ]);
  await assert.rejects(invoke(BOT_FILES_REVEAL_CHANNEL, "bot:1", "../secret.txt"));
  await assert.rejects(invoke(BOT_FILES_REVEAL_CHANNEL, "bot:1", "media/escape.png"));
  await assert.rejects(invoke(BOT_FILES_REVEAL_CHANNEL, "bot:1", "lists"), /not a file/u);

  await assert.rejects(invoke(BOT_FILES_READ_CHANNEL, "bot:1", "../secret.txt"));
  await assert.rejects(invoke(BOT_FILES_LIST_CHANNEL, "bot:gone"), /no longer available/u);
  await assert.rejects(invoke(BOT_FILES_LIST_CHANNEL, "../bot"), /Invalid bot id/u);
  await assert.rejects(invoke(BOT_FILES_READ_CHANNEL, "bot:1", ""), /Invalid file path/u);
});
