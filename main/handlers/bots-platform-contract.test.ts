import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { hasPersistedBotState, startBotApplication } from "../services/bot-startup-core.js";
import {
  BOT_BUBBLE_CHANNELS,
  BOT_CHANNELS,
  BOT_COMPUTER_CHANNELS,
  BOT_READ_CHANNELS,
  BOT_ROUTINE_CHANNELS,
  registerBotSurfaceLazyGroups,
} from "./bot-lazy-groups.js";
import {
  createIpcCaptureScope,
  createLazyIpcGroup,
  type IpcInvokeHandler,
} from "./lazy-ipc-core.js";

test("Bot IPC registration is narrowed by the main-owned host policy", () => {
  const collectRegisteredChannels = (capabilities: {
    bots: boolean;
    botComputers: boolean;
  }): string[] => {
    const registered: string[] = [];
    const scope = createIpcCaptureScope<IpcInvokeHandler>();
    registerBotSurfaceLazyGroups({
      capabilities,
      registerGroup: (descriptor, loadRegistrar) =>
        createLazyIpcGroup(
          {
            handle: (channel, listener) =>
              scope.handle(channel, listener, (targetChannel) => {
                registered.push(targetChannel);
              }),
            capture: (run) => scope.capture(run),
            beforeLoad: () => undefined,
          },
          descriptor,
          loadRegistrar,
        ),
      botRoutines: async () => () => undefined,
      botRead: async () => () => undefined,
      bots: async () => () => undefined,
      botBubbles: async () => () => undefined,
      botComputers: async () => () => undefined,
    });
    return registered;
  };

  assert.deepEqual(collectRegisteredChannels(hostPlatformCapabilities("win32", "x64")), []);
  assert.deepEqual(collectRegisteredChannels(hostPlatformCapabilities("linux", "x64")), [
    ...BOT_ROUTINE_CHANNELS,
    ...BOT_READ_CHANNELS,
    ...BOT_CHANNELS,
    ...BOT_BUBBLE_CHANNELS,
  ]);
  assert.deepEqual(collectRegisteredChannels(hostPlatformCapabilities("darwin", "arm64")), [
    ...BOT_ROUTINE_CHANNELS,
    ...BOT_READ_CHANNELS,
    ...BOT_CHANNELS,
    ...BOT_BUBBLE_CHANNELS,
    ...BOT_COMPUTER_CHANNELS,
  ]);
});

test("ordinary chat paths cannot activate Bot services on unsupported hosts", () => {
  const chatHandlers = readFileSync(new URL("./chats.ts", import.meta.url), "utf8");
  const llmClient = readFileSync(new URL("../services/llm-client.ts", import.meta.url), "utf8");
  assert.match(
    chatHandlers,
    /copyBotChat: async \(source\) => \{\s+if \(!hostPlatformCapabilities\(\)\.bots\)/u,
  );
  const rendererChatMutations = readFileSync(
    new URL("./chat-renderer-mutations.ts", import.meta.url),
    "utf8",
  );
  assert.match(
    rendererChatMutations,
    /const result =\s+chat\?\.botId && hostPlatformCapabilities\(\)\.bots\s+\? await botApplicationService\.deleteChat\(\{ botId: chat\.botId, chatId \}\)\s+: await chatApplicationService\.remove\(chatId\b/u,
  );
  assert.match(
    llmClient,
    /if \(chat\.botId && !hostPlatformCapabilities\(\)\.bots\) \{\s+throw new Error\("Bot chats are not available on this platform\."\)/u,
  );
});

test("Bot keyring initialization failure leaves ordinary application startup available", async () => {
  const logged: string[] = [];
  let focusTracked = false;
  const outcome = await startBotApplication({
    supported: true,
    initialize: async () => {
      throw new Error("keyring locked");
    },
    trackConnectionSetupFocus: () => {
      focusTracked = true;
    },
    logError: (message) => logged.push(message),
  });
  assert.equal(outcome, "failed");
  assert.deepEqual(logged, [
    "Bot storage could not be restored safely; the rest of Aiden will remain available for repair.",
  ]);
  assert.equal(focusTracked, true);

  const started = await startBotApplication({
    supported: true,
    initialize: async () => {},
    trackConnectionSetupFocus: () => {},
    logError: (message) => logged.push(message),
  });
  assert.equal(started, "started");
  assert.equal(logged.length, 1);

  // Launch goes through that never-throwing path, gated by the host policy.
  const launch = readFileSync(new URL("../index.ts", import.meta.url), "utf8");
  assert.match(
    launch,
    /await startBotApplication\(\{\s+supported: hostPlatformCapabilities\(\)\.bots,/u,
  );
});

test("hosts without Bots never initialize Bot storage at startup", async () => {
  let touched = false;
  const outcome = await startBotApplication({
    supported: false,
    initialize: async () => {
      touched = true;
    },
    trackConnectionSetupFocus: () => {
      touched = true;
    },
    logError: () => {
      touched = true;
    },
  });
  assert.equal(outcome, "unsupported");
  assert.equal(touched, false);
});

test("hasPersistedBotState skips empty profiles and fails closed on persisted state or non-ENOENT errors", async () => {
  const userData = await mkdtemp(path.join(tmpdir(), "aiden-bot-state-check-"));
  try {
    assert.equal(await hasPersistedBotState(userData), false);

    const botsFile = path.join(userData, "bots.json");
    await writeFile(botsFile, "[]");
    assert.equal(await hasPersistedBotState(userData), true);
    await rm(botsFile);
    assert.equal(await hasPersistedBotState(userData), false);

    const fileAsUserData = path.join(userData, "not-a-dir");
    await writeFile(fileAsUserData, "x");
    assert.equal(
      await hasPersistedBotState(fileAsUserData),
      true,
      "ENOTDIR and other non-ENOENT errors fail closed to true",
    );
  } finally {
    await rm(userData, { recursive: true, force: true });
  }
});
