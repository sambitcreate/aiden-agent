// Tests for the Telegram service core (telegram-service-core.ts).
//
// The service core is a DI factory that orchestrates: inbound long-polling,
// owner pairing, queue dispatch, and outbound reply delivery. These tests
// exercise the lifecycle and message-handling contract entirely through mock
// dependencies — no network, no real LLM client, no real chat store.
//
// The poll loop (runPollLoop) is an detached async loop. To keep tests
// deterministic, the mock getUpdates serves configured "batches" of updates
// in order; once batches are exhausted it either (a) self-terminates the loop
// via stop() or (b) parks on a never-resolving promise so the loop idles
// without spinning. The mock sleep resolves instantly and just counts calls.

import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import {
  createTelegramServiceCore,
  telegramBotBindingKey,
  telegramCompactionCallback,
} from "./telegram-service-core.js";
import { createTelegramBotBindingStore } from "./telegram-bot-binding-store.js";
import { createTelegramButtonStore } from "./telegram-outbound.js";
import { telegramChatId } from "./telegram-turn.js";
import { TelegramApiError } from "./telegram-bot-api.js";
import { BotSessionError, createBotSessionService } from "../bot-runtime/bot-session-service.js";
import { createBotTurnIntents, stopWithIntents } from "../bot-runtime/bot-turn-intents.js";
import { recordingDeps } from "../bot-runtime/test-support/fixtures.js";
import { createFauxModels, FAUX_MODEL_REF } from "../bot-runtime/test-support/faux.js";
import { fauxAssistantMessage } from "@earendil-works/pi-ai/providers/faux";
import {
  createTelegramBotIngress,
  telegramBotRequestId,
  type TelegramBotReply,
} from "./bot-reply-outbox.js";
import { mkdirSync, rmSync } from "node:fs";
import type {
  TelegramBotApi,
  TelegramMessage,
  TelegramUpdate,
  TelegramUser,
} from "./telegram-bot-api.js";
import type { TelegramConfig } from "./telegram-config.js";
import type { TelegramTurnDeps } from "./telegram-turn.js";
import type { AppSettings } from "../types.js";
import { createTelegramLifecycleAdapter } from "../context-lifecycle-adapters.js";
import type {
  ContextLifecycleAudience,
  ContextLifecycleService,
} from "../context-lifecycle-service.js";

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const BOT: TelegramUser = {
  id: 1,
  is_bot: true,
  first_name: "Aiden",
  username: "aiden_bot",
};

/** A human (non-bot) Telegram user. */
function person(id: number, username?: string): TelegramUser {
  return { id, is_bot: false, first_name: "Owner", username };
}

function makeMessage(
  messageId: number,
  from: TelegramUser,
  text: string,
  chatId = 100,
): TelegramMessage {
  return {
    message_id: messageId,
    from,
    chat: { id: chatId, type: "private" },
    date: 0,
    text,
  };
}

function makeUpdate(updateId: number, message: TelegramMessage): TelegramUpdate {
  return { update_id: updateId, message };
}

// ---------------------------------------------------------------------------
// Mock TelegramBotApi
// ---------------------------------------------------------------------------

interface MockApiOptions {
  me?: TelegramUser;
  batches?: TelegramUpdate[][];
  autoStop?: boolean;
  /** Invoked to break the poll loop (wired to service.stop()). */
  stop: () => void;
  delayAfterFirstBatch?: boolean;
}

interface SentMessage {
  chatId: number;
  threadId?: number;
  text: string;
  parseMode?: "HTML" | "MarkdownV2";
  disablePreview?: boolean;
  replyMarkup?: import("./telegram-bot-api.js").TelegramInlineKeyboardMarkup;
}

function createMockApi(opts: MockApiOptions) {
  const pending = [...(opts.batches ?? [])];
  const sentMessages: SentMessage[] = [];
  const richMessages: Array<{ chatId: number; threadId?: number; markdown: string }> = [];
  const voiceMessages: Array<{ chatId: number; threadId?: number; bytes: Uint8Array }> = [];
  const editedMessages: Array<Parameters<TelegramBotApi["editMessageText"]>[0]> = [];
  const editedReplyMarkups: Array<Parameters<TelegramBotApi["editMessageReplyMarkup"]>[0]> = [];
  const callbackAnswers: Array<{ id: string; text?: string }> = [];
  const calls: string[] = [];
  const commandRegistrations: Array<readonly { command: string; description: string }[]> = [];
  let getMeCalls = 0;
  let getUpdatesCalls = 0;
  let sendChatActionCalls = 0;
  let answerCallbackQueryCalls = 0;
  let downloadFileCalls = 0;

  const api = {
    sentMessages,
    editedMessages,
    editedReplyMarkups,
    callbackAnswers,
    commandRegistrations,
    async setMyCommands(commands: readonly { command: string; description: string }[]) {
      commandRegistrations.push(commands);
    },
    richMessages,
    voiceMessages,
    calls,
    getMeCalls: () => getMeCalls,
    getUpdatesCalls: () => getUpdatesCalls,
    sendChatActionCalls: () => sendChatActionCalls,
    answerCallbackQueryCalls: () => answerCallbackQueryCalls,
    downloadFileCalls: () => downloadFileCalls,
    async getMe(_signal?: AbortSignal): Promise<TelegramUser> {
      getMeCalls += 1;
      calls.push("getMe");
      return opts.me ?? BOT;
    },
    async getUpdates(
      _offset?: number,
      _timeoutSeconds?: number,
      _signal?: AbortSignal,
    ): Promise<TelegramUpdate[]> {
      getUpdatesCalls += 1;
      calls.push("getUpdates");
      if (opts.delayAfterFirstBatch && getUpdatesCalls > 1) {
        await new Promise<void>((resolve) => setImmediate(resolve));
      }
      if (pending.length > 0) return pending.shift() as TelegramUpdate[];
      if (opts.autoStop ?? true) {
        opts.stop();
        return [];
      }
      // Park the loop without busy-spinning; stopping the service releases it.
      if (!_signal) return [];
      await once(_signal, "abort");
      return [];
    },
    async sendMessage(p: {
      chatId: number;
      threadId?: number;
      text: string;
      parseMode?: "HTML" | "MarkdownV2";
      disablePreview?: boolean;
      replyMarkup?: import("./telegram-bot-api.js").TelegramInlineKeyboardMarkup;
    }): Promise<TelegramMessage> {
      sentMessages.push({
        chatId: p.chatId,
        threadId: p.threadId,
        text: p.text,
        parseMode: p.parseMode,
        disablePreview: p.disablePreview,
        ...(p.replyMarkup ? { replyMarkup: p.replyMarkup } : {}),
      });
      return {
        message_id: sentMessages.length,
        chat: { id: p.chatId, type: "private" },
        date: 0,
        text: p.text,
      };
    },
    async sendRichMessage(p: {
      chatId: number;
      threadId?: number;
      markdown: string;
    }): Promise<TelegramMessage> {
      richMessages.push(p);
      return {
        message_id: richMessages.length,
        chat: { id: p.chatId, type: "private" },
        date: 0,
        text: p.markdown,
      };
    },
    async sendVoice(p: {
      chatId: number;
      threadId?: number;
      bytes: Uint8Array;
    }): Promise<TelegramMessage> {
      voiceMessages.push(p);
      return { message_id: voiceMessages.length, chat: { id: p.chatId, type: "private" }, date: 0 };
    },
    async sendChatAction(_chatId: number, _action: string): Promise<void> {
      sendChatActionCalls += 1;
    },
    async downloadFile(fileId: string) {
      downloadFileCalls += 1;
      return {
        file: { file_id: fileId, file_unique_id: `unique-${fileId}` },
        bytes: new Uint8Array([1, 2, 3, fileId.charCodeAt(fileId.length - 1) ?? 0]),
      };
    },
    async editMessageText(params: Parameters<TelegramBotApi["editMessageText"]>[0]): Promise<void> {
      editedMessages.push(params);
    },
    async editMessageReplyMarkup(
      params: Parameters<TelegramBotApi["editMessageReplyMarkup"]>[0],
    ): Promise<void> {
      editedReplyMarkups.push(params);
    },
    async answerCallbackQuery(id: string, text?: string): Promise<void> {
      answerCallbackQueryCalls += 1;
      callbackAnswers.push({ id, ...(text !== undefined ? { text } : {}) });
    },
  };
  return api;
}

// ---------------------------------------------------------------------------
// Mock TelegramConfig
// ---------------------------------------------------------------------------

interface MockConfigState {
  enabled: boolean;
  hasToken: boolean;
  allowedUserId?: number;
  telegramWorkspaceId?: string;
  telegramDraftPreviews?: boolean;
  telegramRendering?: "rich" | "html";
  telegramVoiceMode?: "hidden" | "mirror" | "always";
  telegramThreadedMode?: boolean;
}

function createMockConfig(state: MockConfigState) {
  const setSettingsCalls: Array<Partial<AppSettings>> = [];
  let clearOffsetCalls = 0;
  let persistOffsetCalls = 0;

  const baseSettings = (): AppSettings => ({
    lastProviderId: "openai",
    lastModel: "gpt-4",
    telegramEnabled: state.enabled,
    telegramAllowedUserId: state.allowedUserId,
    telegramWorkspaceId: state.telegramWorkspaceId,
    // Preserve the legacy delivery assertions in this compatibility fixture.
    // Native rich delivery has dedicated coverage below.
    telegramRendering: state.telegramRendering ?? "html",
    telegramDraftPreviews: state.telegramDraftPreviews,
    telegramVoiceMode: state.telegramVoiceMode,
    telegramThreadedMode: state.telegramThreadedMode,
  });

  const config = {
    state,
    setSettingsCalls,
    clearOffsetCalls: () => clearOffsetCalls,
    persistOffsetCalls: () => persistOffsetCalls,
    async snapshot() {
      return {
        enabled: state.enabled,
        hasToken: state.hasToken,
        allowedUserId: state.allowedUserId,
        lastUpdateId: undefined,
      };
    },
    async getOffset(): Promise<number | undefined> {
      return undefined;
    },
    async persistOffset(updateId: number): Promise<void> {
      persistOffsetCalls += 1;
      void updateId;
    },
    async clearOffset(): Promise<void> {
      clearOffsetCalls += 1;
    },
    async getSettings(): Promise<AppSettings> {
      return baseSettings();
    },
    async setSettings(patch: Partial<AppSettings>): Promise<AppSettings> {
      setSettingsCalls.push(patch);
      if ("telegramAllowedUserId" in patch) {
        state.allowedUserId = patch.telegramAllowedUserId;
      }
      if (patch.telegramEnabled !== undefined) {
        state.enabled = patch.telegramEnabled;
      }
      if ("telegramWorkspaceId" in patch) {
        state.telegramWorkspaceId = patch.telegramWorkspaceId;
      }
      if (patch.telegramRendering !== undefined) state.telegramRendering = patch.telegramRendering;
      if (patch.telegramVoiceMode !== undefined) state.telegramVoiceMode = patch.telegramVoiceMode;
      return { ...baseSettings(), ...patch };
    },
    async hasToken(): Promise<boolean> {
      return state.hasToken;
    },
  };
  return config;
}

// ---------------------------------------------------------------------------
// Mock TelegramTurnDeps
// ---------------------------------------------------------------------------

interface MockTurnOptions {
  draft?: string;
  reply?: string;
  /** Never resolve llmClient.start so the turn stays "active". */
  pending?: boolean;
  /** beginChatTurn returns null, simulating an already-busy chat. */
  busy?: boolean;
  /** Resolve the turn as a chat:error with this message. */
  failMessage?: string;
  workspace?: { kind: "assistant" } | { kind: "project"; workspaceId: string } | { kind: "stale" };
  workspaceResolver?: (
    workspaceId?: string,
  ) => { kind: "assistant" } | { kind: "project"; workspaceId: string } | { kind: "stale" };
  existingChats?: Array<{
    id: string;
    workspaceId: string;
    botId: string;
    providerId?: string;
    model?: string;
  }>;
}

/** Minimal owner surface the turn shim drives back through send(). */
interface TurnOwner {
  documentId: string;
  send(channel: string, payload: unknown): void;
}

function createMockTurn(opts: MockTurnOptions = {}) {
  let startCalls = 0;
  let appendCalls = 0;
  let createCalls = 0;
  let releasedLeases = 0;
  let settledLeases = 0;

  const pendingStart = new EventEmitter();
  let pendingOwner: TurnOwner | undefined;
  const createdChats: Array<{ id: string; workspaceId?: string; botId?: string }> = [];
  const startedParams: Array<{
    chatId: string;
    workspaceId?: string;
    mode?: string;
    content?: string;
  }> = [];
  const startedStreams: Array<{ streamId: string; ownerDocumentId: string }> = [];
  const llmClient = {
    beginChatTurn() {
      if (opts.busy) return null;
      return {
        release: () => {
          releasedLeases += 1;
        },
        settleAsyncWork: () => {
          settledLeases += 1;
        },
      };
    },
    async start(
      streamId: string,
      _params: {
        chatId: string;
        workspaceId?: string;
        mode?: string;
        messages?: Array<{ content: string }>;
      },
      owner: TurnOwner,
      _options: unknown,
    ): Promise<boolean> {
      startedParams.push({ ..._params, content: _params.messages?.[0]?.content });
      startedStreams.push({ streamId, ownerDocumentId: owner.documentId });
      startCalls += 1;
      if (opts.pending) {
        pendingOwner = owner;
        await once(pendingStart, "complete");
        return true;
      }
      if (opts.failMessage) {
        owner.send("chat:error", { streamId, message: opts.failMessage });
        return true;
      }
      if (opts.draft) owner.send("chat:delta", { streamId, delta: opts.draft });
      owner.send("chat:done", { streamId, content: opts.reply ?? "Mock reply" });
      return true;
    },
    isChatBusy() {
      return false;
    },
    async waitForChatIdle(): Promise<boolean> {
      return true;
    },
  };

  const chatStore = {
    async create(input: { id: string; title: string; workspaceId?: string; botId?: string }) {
      createCalls += 1;
      createdChats.push({
        id: input.id,
        ...(input.workspaceId !== undefined ? { workspaceId: input.workspaceId } : {}),
        ...(input.botId !== undefined ? { botId: input.botId } : {}),
      });
      return {
        id: input.id,
        title: input.title,
        updatedAt: 0,
        workspaceId: input.workspaceId,
      };
    },
    async get(id: string) {
      const chat = opts.existingChats?.find((candidate) => candidate.id === id);
      return chat
        ? {
            providerId: "openai",
            model: "gpt-4",
            ...chat,
            title: "Telegram bot",
            updatedAt: 0,
          }
        : null;
    },
    async appendMessage(id: string, _message: unknown) {
      appendCalls += 1;
      return { id, title: "Telegram", updatedAt: 0 };
    },
  };

  const turn = {
    llmClient,
    chatStore,
    async resolveProvider() {
      return {
        providerId: "openai",
        model: "gpt-4",
        provider: {
          id: "openai",
          kind: "openai" as const,
          label: "OpenAI",
          baseUrl: "https://api.openai.com/v1",
          needsKey: true,
        },
      };
    },
    async resolveWorkspace(workspaceId?: string) {
      return (
        opts.workspaceResolver?.(workspaceId) ?? opts.workspace ?? { kind: "assistant" as const }
      );
    },
    async preflightBotTurnAuthority() {},
    broadcastMetadata(_chat: unknown) {},
  };

  return {
    turn,
    startCalls: () => startCalls,
    appendCalls: () => appendCalls,
    createCalls: () => createCalls,
    createdChats: () => createdChats,
    startedParams: () => startedParams,
    startedStreams: () => startedStreams,
    releasedLeases: () => releasedLeases,
    completePendingTurn: () => {
      pendingOwner?.send("chat:done", { streamId: "pending-turn", content: "Mock reply" });
      pendingStart.emit("complete");
    },
    settledLeases: () => settledLeases,
  };
}

// ---------------------------------------------------------------------------
// Mock sleep + log capture
// ---------------------------------------------------------------------------

function createMockSleep() {
  let calls = 0;
  const lastArgs: number[] = [];
  const sleep = async (ms: number, _signal?: AbortSignal): Promise<void> => {
    calls += 1;
    lastArgs.push(ms);
    // Yield to the event loop so concurrent loops (typing indicator) don't starve macrotasks.
    await new Promise<void>((resolve) => setImmediate(resolve));
  };
  return { sleep, calls: () => calls, lastArgs: () => lastArgs };
}

function createLogs() {
  const info: string[] = [];
  const warn: string[] = [];
  const errors: Array<{ message: string; cause?: unknown }> = [];
  return {
    info,
    warn,
    errors,
    infoFn: (m: string) => {
      info.push(m);
    },
    warnFn: (m: string) => {
      warn.push(m);
    },
    errorFn: (m: string, cause?: unknown) => {
      errors.push({ message: m, cause });
    },
  };
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

interface HarnessOptions {
  listPromptCommands?: import("./telegram-service-core.js").TelegramServiceDeps["listPromptCommands"];
  validateSkillInvocation?: import("./telegram-service-core.js").TelegramServiceDeps["validateSkillInvocation"];
  enabled?: boolean;
  hasToken?: boolean;
  allowedUserId?: number;
  me?: TelegramUser;
  batches?: TelegramUpdate[][];
  autoStop?: boolean;
  draft?: string;
  reply?: string;
  pendingTurn?: boolean;
  busyTurn?: boolean;
  failMessage?: string;
  workspace?: { kind: "assistant" } | { kind: "project"; workspaceId: string } | { kind: "stale" };
  workspaces?: Array<{ id: string; name: string; folderPath: string }>;
  telegramWorkspaceId?: string;
  workspaceResolver?: MockTurnOptions["workspaceResolver"];
  telegramDraftPreviews?: boolean;
  telegramRendering?: "rich" | "html";
  telegramVoiceMode?: "hidden" | "mirror" | "always";
  telegramThreadedMode?: boolean;
  profile?: string;
  resolveBotBinding?: import("./telegram-service-core.js").TelegramServiceDeps["resolveBotBinding"];
  validateBotBinding?: import("./telegram-service-core.js").TelegramServiceDeps["validateBotBinding"];
  assertBotBindingStoreHealthy?: import("./telegram-service-core.js").TelegramServiceDeps["assertBotBindingStoreHealthy"];
  resolveThreadWorkspace?: (threadId: number) => Promise<string | undefined>;
  clearThreadTargets?: () => Promise<void>;
  listModels?: () => Promise<readonly import("./telegram-controls.js").TelegramModelChoice[]>;
  applyModelSelection?: (
    choice: import("./telegram-controls.js").TelegramModelChoice,
  ) => Promise<void>;
  compactChat?: import("./telegram-service-core.js").TelegramServiceDeps["compactChat"];
  abortChat?: (chatId: string) => Promise<void>;
  acquireOwnership?: import("./telegram-service-core.js").TelegramServiceDeps["acquireOwnership"];
  admitRunInput?: import("./telegram-service-core.js").TelegramServiceDeps["admitRunInput"];
  mediaGroupDebounceMs?: number;
  handleExtensionUpdate?: import("./telegram-service-core.js").TelegramServiceDeps["handleExtensionUpdate"];
  synthesizeVoice?: import("./telegram-service-core.js").TelegramServiceDeps["synthesizeVoice"];
  delayAfterFirstBatch?: boolean;
  existingChats?: MockTurnOptions["existingChats"];
  storeInboundFile?: import("./telegram-service-core.js").TelegramServiceDeps["storeInboundFile"];
  botIngress?: import("./telegram-service-core.js").TelegramServiceDeps["botIngress"];
  botSession?: import("./telegram-service-core.js").TelegramServiceDeps["botSession"];
  buttonStore?: import("./telegram-service-core.js").TelegramServiceDeps["buttonStore"];
  scheduleTimer?: import("./telegram-service-core.js").TelegramServiceDeps["scheduleTimer"];
  sleep?: import("./telegram-service-core.js").TelegramServiceDeps["sleep"];
}

function harness(o: HarnessOptions = {}) {
  const config = createMockConfig({
    enabled: o.enabled ?? false,
    hasToken: o.hasToken ?? true,
    allowedUserId: o.allowedUserId,
    telegramWorkspaceId: o.telegramWorkspaceId,
    telegramRendering: o.telegramRendering,
    telegramDraftPreviews: o.telegramDraftPreviews,
    telegramVoiceMode: o.telegramVoiceMode,
    telegramThreadedMode: o.telegramThreadedMode,
  });
  const turnMock = createMockTurn({
    draft: o.draft,
    reply: o.reply,
    pending: o.pendingTurn,
    busy: o.busyTurn,
    failMessage: o.failMessage,
    workspace: o.workspace,
    workspaceResolver:
      o.workspaceResolver ??
      ((workspaceId) => {
        if (workspaceId) {
          return o.workspaces?.some((workspace) => workspace.id === workspaceId)
            ? { kind: "project" as const, workspaceId }
            : { kind: "stale" as const };
        }
        return o.workspace ?? { kind: "assistant" as const };
      }),
    existingChats: o.existingChats,
  });
  const sleepMock = createMockSleep();
  const logs = createLogs();

  // The api's termination hook calls stop(); wire it after the service exists.
  let stopFn: () => void = () => undefined;

  const api = createMockApi({
    me: o.me,
    batches: o.batches,
    autoStop: o.autoStop,
    stop: () => stopFn(),
    delayAfterFirstBatch: o.delayAfterFirstBatch,
  });

  const service = createTelegramServiceCore({
    api: api as unknown as TelegramBotApi,
    config: config as unknown as TelegramConfig,
    turn: turnMock.turn as unknown as TelegramTurnDeps,
    profile: o.profile,
    resolveBotBinding: o.resolveBotBinding,
    validateBotBinding: o.validateBotBinding,
    assertBotBindingStoreHealthy: o.assertBotBindingStoreHealthy,
    listWorkspaces: async () => o.workspaces ?? [],
    listModels: o.listModels,
    listPromptCommands: o.listPromptCommands,
    validateSkillInvocation: o.validateSkillInvocation,
    applyModelSelection: o.applyModelSelection,
    compactChat: o.compactChat,
    abortChat: o.abortChat,
    acquireOwnership: o.acquireOwnership,
    admitRunInput: o.admitRunInput,
    resolveThreadWorkspace: o.resolveThreadWorkspace,
    clearThreadTargets: o.clearThreadTargets,
    mediaGroupDebounceMs: o.mediaGroupDebounceMs,
    handleExtensionUpdate: o.handleExtensionUpdate,
    synthesizeVoice: o.synthesizeVoice,
    storeInboundFile: o.storeInboundFile,
    botIngress: o.botIngress,
    botSession: o.botSession,
    buttonStore: o.buttonStore,
    scheduleTimer: o.scheduleTimer,
    getToken: () => Promise.resolve("mock-token"),
    now: () => 0,
    sleep: o.sleep ?? sleepMock.sleep,
    info: logs.infoFn,
    warn: logs.warnFn,
    error: logs.errorFn,
  });
  stopFn = () => service.stop();

  return { service, api, config, turnMock, sleepMock, logs };
}

/** Spin the event loop until predicate holds (or time out). */
async function waitFor(predicate: () => boolean, timeoutMs = 2000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) {
      throw new Error(`waitFor timed out after ${timeoutMs}ms`);
    }
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

test("Connect fails and stays saved as off when another process owns polling", async () => {
  const h = harness({
    enabled: false,
    acquireOwnership: () => ({ acquired: false, recovered: false, ownerPid: 4242 }),
  });

  await assert.rejects(h.service.setEnabled(true), /already owned by process 4242/u);

  assert.equal(h.config.state.enabled, false);
  assert.equal(h.api.getMeCalls(), 0);
});

test("Connect stops polling again when the on setting cannot be saved", async () => {
  const h = harness({ enabled: false, autoStop: false, delayAfterFirstBatch: true });
  h.config.setSettings = async () => {
    throw new Error("disk full");
  };

  await assert.rejects(h.service.setEnabled(true), /disk full/u);

  assert.equal(h.service.getStatus().status, "disabled");
});

test("Connect starts polling and saves the bridge as on", async () => {
  const h = harness({ enabled: false, autoStop: false, delayAfterFirstBatch: true });

  await h.service.setEnabled(true);

  assert.equal(h.config.state.enabled, true);
  assert.equal(h.service.getStatus().status, "polling");
  h.service.stop();
});

test("Disconnect fails when the running Telegram turn cannot be stopped, with polling off", async () => {
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [[makeUpdate(1, makeMessage(1, person(42), "long job"))]],
    abortChat: async () => {
      throw new Error("The running turn did not stop in time.");
    },
  });
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 1);

  await assert.rejects(h.service.setEnabled(false), /did not stop in time/u);

  assert.equal(h.config.state.enabled, false);
  assert.equal(h.service.getStatus().status, "disabled");
  h.turnMock.completePendingTurn();
});

test("Disconnect ends the running Telegram turn and succeeds", async () => {
  const stopped: string[] = [];
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [[makeUpdate(1, makeMessage(1, person(42), "long job"))]],
    abortChat: async (chatId) => {
      stopped.push(chatId);
      h.turnMock.completePendingTurn();
    },
  });
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 1);

  await h.service.setEnabled(false);

  assert.equal(stopped.length, 1);
  assert.equal(h.config.state.enabled, false);
});

test("start() is a no-op when the bridge is not enabled (status stays disabled)", async () => {
  const { service, api } = harness({ enabled: false, hasToken: true });

  await service.start();

  assert.equal(api.getMeCalls(), 0, "getMe not called");
  assert.equal(api.getUpdatesCalls(), 0, "getUpdates not called");
  assert.equal(service.getStatus().status, "disabled");
});

test("start() begins polling when enabled with a token (getMe then getUpdates)", async () => {
  const { service, api } = harness({
    enabled: true,
    hasToken: true,
    batches: [],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => api.getMeCalls() >= 1 && api.getUpdatesCalls() >= 1);

  assert.ok(api.getMeCalls() >= 1, "getMe was called");
  assert.ok(api.getUpdatesCalls() >= 1, "getUpdates was called");
  assert.ok(
    api.calls.indexOf("getMe") < api.calls.indexOf("getUpdates"),
    "getMe precedes getUpdates",
  );
  assert.equal(service.getStatus().botUsername, "aiden_bot");
});

test("stop() halts polling and clears the queue", async () => {
  const owner = person(42, "owner");
  const { service, api } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "first")),
        makeUpdate(2, makeMessage(11, owner, "second")),
      ],
    ],
    autoStop: false,
    pendingTurn: true,
  });

  await service.start();
  // First message dispatches and hangs (pending turn); second is gated behind it.
  await waitFor(() => service.isActive && service.queueSize >= 1);

  assert.ok(api.getMeCalls() >= 1, "polling had begun");
  assert.ok(api.getUpdatesCalls() >= 1, "polling had begun");
  assert.ok(service.queueSize >= 1, "queue held the gated turn");

  service.stop();

  assert.equal(service.queueSize, 0, "queue cleared");
  // activeTurn stays true while the in-flight turn is running — stop() must
  // not reset it, or a concurrent dispatch on the same chat would be allowed.
  assert.equal(service.isActive, true, "in-flight turn still tracked as active");
  assert.equal(service.getStatus().status, "disabled");
});

test("stop() clears a failed start, so an off bridge no longer reads as failed", async () => {
  const { service, api } = harness({ enabled: true, hasToken: true, autoStop: false });
  api.getMe = async () => {
    throw new Error("401: Unauthorized");
  };

  await service.start();
  await waitFor(() => service.getStatus().lastError === "401: Unauthorized");

  service.stop();

  assert.equal(service.getStatus().lastError, undefined);
});

test("a bot check that fails after stop() leaves the stopped bridge clean", async () => {
  const { service, api } = harness({ enabled: true, hasToken: true, autoStop: false });
  let signal: AbortSignal | undefined;
  let fail: (cause: Error) => void = () => undefined;
  api.getMe = (requestSignal) => {
    signal = requestSignal;
    return new Promise((_resolve, reject) => {
      fail = reject;
    });
  };

  await service.start();
  service.stop();
  assert.equal(signal?.aborted, true, "stop() cancels the request in flight");
  fail(new Error("401: Unauthorized"));
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(service.getStatus().lastError, undefined);
  assert.equal(service.getStatus().status, "disabled");
});

test("a stale bot check cannot end the session that replaced it", async () => {
  const { service, api } = harness({ enabled: true, hasToken: true, autoStop: false });
  const realGetMe = api.getMe;
  let fail: (cause: Error) => void = () => undefined;
  api.getMe = () =>
    new Promise((_resolve, reject) => {
      fail = reject;
    });

  await service.connect();
  service.stop();
  api.getMe = realGetMe;
  await service.connect();
  await waitFor(() => service.getStatus().botUsername === BOT.username);
  fail(new Error("401: Unauthorized"));
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(service.getStatus().status, "polling");
  assert.equal(service.getStatus().lastError, undefined);
  service.stop();
});

test("a reconnect forgets the bot that answered last time until the new check passes", async () => {
  const { service, api } = harness({ enabled: true, hasToken: true, autoStop: false });
  await service.start();
  await waitFor(() => service.getStatus().botUsername === BOT.username);
  service.stop();

  api.getMe = async () => {
    throw new Error("401: Unauthorized");
  };
  await service.start();
  await waitFor(() => service.getStatus().lastError === "401: Unauthorized");

  assert.equal(service.getStatus().botUsername, undefined);
  service.stop();
});

test("connect() throws when no bot token is configured", async () => {
  const { service, api } = harness({ enabled: true, hasToken: false });

  await assert.rejects(service.connect(), /Cannot connect without a bot token/);

  assert.equal(api.getMeCalls(), 0, "no polling attempted");
  assert.equal(api.getUpdatesCalls(), 0, "no polling attempted");
  assert.equal(service.getStatus().status, "disabled");
});

test("disconnect() clears polling and resets the persisted offset", async () => {
  const { service, api, config } = harness({
    enabled: true,
    hasToken: true,
    batches: [],
    autoStop: false,
  });

  await service.start();
  await waitFor(() => api.getMeCalls() >= 1);
  assert.equal(service.getStatus().botUsername, "aiden_bot", "polling had begun");

  await service.disconnect();

  assert.equal(config.clearOffsetCalls(), 1, "offset cleared on disconnect");
  assert.equal(service.getStatus().status, "disabled");
});

// ---------------------------------------------------------------------------
// Authorization / pairing
// ---------------------------------------------------------------------------

test("first message from a non-bot user pairs the owner (sets telegramAllowedUserId)", async () => {
  const newcomer = person(777, "newcomer");
  const { service, api, config } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: undefined,
    batches: [[makeUpdate(1, makeMessage(10, newcomer, "hi"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => config.setSettingsCalls.length >= 1);

  assert.deepEqual(config.setSettingsCalls[0], { telegramAllowedUserId: 777 });
  assert.equal(config.state.allowedUserId, 777, "pairing reflected in snapshot state");

  await waitFor(() => api.sentMessages.some((m) => m.text.includes("paired")));
  assert.ok(
    api.sentMessages.some((m) => m.text.includes("paired")),
    "pairing acknowledgement sent",
  );
});

test("unhealthy binding authority blocks both pairing and ordinary Telegram fallback", async (t) => {
  for (const allowedUserId of [undefined, 42]) {
    await t.test(allowedUserId === undefined ? "unpaired" : "paired", async () => {
      const sender = person(allowedUserId ?? 42, "owner");
      const { service, api, config, turnMock } = harness({
        enabled: true,
        hasToken: true,
        allowedUserId,
        assertBotBindingStoreHealthy: async () => {
          throw new Error(
            "Telegram routing data is unavailable. Open Aiden on your computer to repair it.",
          );
        },
        batches: [[makeUpdate(1, makeMessage(10, sender, "must not fall back"))]],
        autoStop: true,
      });

      await service.start();
      await waitFor(() =>
        api.sentMessages.some(({ text }) => text.includes("Telegram routing data is unavailable")),
      );

      assert.equal(turnMock.startCalls(), 0);
      assert.equal(service.queueSize, 0);
      assert.equal(config.state.allowedUserId, allowedUserId);
      assert.deepEqual(config.setSettingsCalls, []);
    });
  }
});

test("messages from a user other than the paired owner are ignored", async () => {
  const intruder = person(999, "intruder");
  const { service, api, turnMock, logs } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    batches: [[makeUpdate(1, makeMessage(10, intruder, "let me in"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => logs.warn.length >= 1);

  assert.ok(
    logs.warn.some((m) => m.includes("999")),
    "unauthorized user id logged",
  );
  assert.equal(turnMock.startCalls(), 0, "no LLM turn started");
  assert.equal(service.queueSize, 0, "nothing enqueued");
  assert.equal(api.sentMessages.length, 0, "no reply sent");
});

// ---------------------------------------------------------------------------
// Control commands
// ---------------------------------------------------------------------------

test("/start opens the operator menu and starts no LLM turn", async () => {
  const owner = person(42, "owner");
  const { service, api, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    batches: [[makeUpdate(1, makeMessage(10, owner, "/start"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => api.sentMessages.some((m) => m.text.includes("Aiden Telegram Agent")));

  assert.equal(turnMock.startCalls(), 0, "no LLM turn for /start");
  assert.equal(service.queueSize, 0, "command not enqueued");

  const menu = api.sentMessages.find((m) => m.text.includes("Aiden Telegram Agent"));
  assert.ok(menu, "operator menu present");
  assert.equal(menu?.parseMode, "HTML", "operator menu uses Telegram HTML");
  assert.match(menu.text, /Queue:/);
});

test("/workspace lists configured folders without creating a turn", async () => {
  const owner = person(42, "owner");
  const { service, api, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    workspaces: [
      { id: "aiden", name: "Aiden", folderPath: "/tmp/aiden" },
      { id: "notes", name: "Notes", folderPath: "/tmp/notes" },
    ],
    batches: [[makeUpdate(1, makeMessage(10, owner, "/workspace"))]],

    autoStop: true,
  });

  await service.start();
  await waitFor(() => api.sentMessages.some((message) => message.text.includes("Aiden")));

  const reply = api.sentMessages.find((message) => message.text.includes("Aiden"));
  assert.ok(reply, "workspace list sent");
  assert.match(reply.text, /1\. Aiden/);
  assert.match(reply.text, /2\. Notes/);
  assert.match(reply.text, /\/workspace &lt;number&gt;/);
  assert.equal(turnMock.startCalls(), 0, "workspace command is never an LLM prompt");
});
test("/workspace identifies the currently selected workspace", async () => {
  const owner = person(42, "owner");
  const { service, api } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    telegramWorkspaceId: "notes",
    workspaces: [{ id: "notes", name: "Notes", folderPath: "/tmp/notes" }],
    batches: [[makeUpdate(1, makeMessage(10, owner, "/workspace"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => api.sentMessages.some((message) => message.text.includes("Current: Notes")));
});

test("/workspace number persists the selected configured workspace", async () => {
  const owner = person(42, "owner");
  const { service, api, config, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    workspaces: [
      { id: "aiden", name: "Aiden", folderPath: "/tmp/aiden" },
      { id: "notes", name: "Notes", folderPath: "/tmp/notes" },
    ],
    batches: [[makeUpdate(1, makeMessage(10, owner, "/workspace 2"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => config.setSettingsCalls.some((patch) => "telegramWorkspaceId" in patch));

  assert.deepEqual(config.setSettingsCalls, [{ telegramWorkspaceId: "notes" }]);
  assert.equal(config.state.telegramWorkspaceId, "notes");
  assert.equal(turnMock.startCalls(), 0, "workspace command is never an LLM prompt");
  assert.ok(
    api.sentMessages.some((message) => message.text.includes("Notes")),
    "selection acknowledgement sent",
  );
});

test("/workspace selection scopes the following Telegram prompt", async () => {
  const owner = person(42, "owner");
  const { service, api, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    workspaces: [{ id: "notes", name: "Notes", folderPath: "/tmp/notes" }],
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "/workspace notes")),
        makeUpdate(2, makeMessage(11, owner, "list files")),
      ],
    ],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => turnMock.startCalls() === 1);

  assert.deepEqual(turnMock.createdChats(), [{ id: "telegram-42-notes", workspaceId: "notes" }]);
  const [started] = turnMock.startedParams();
  assert.equal(started?.chatId, "telegram-42-notes");
  assert.equal(started?.workspaceId, "notes");
  assert.equal(started?.mode, "assistant-automation");
  assert.ok(
    api.sentMessages.some((message) => message.text.includes("Mock reply")),
    "scoped reply delivered",
  );
});

test("/workspace preserves consecutive spaces in an exact workspace name", async () => {
  const owner = person(42, "owner");
  const { service, api, config, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    workspaces: [{ id: "team-notes", name: "Team  Notes", folderPath: "/tmp/team-notes" }],
    batches: [[makeUpdate(1, makeMessage(10, owner, "/workspace Team  Notes"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => config.setSettingsCalls.length === 1);

  assert.deepEqual(config.setSettingsCalls, [{ telegramWorkspaceId: "team-notes" }]);
  assert.equal(turnMock.startCalls(), 0, "workspace command is never an LLM prompt");
  assert.ok(
    api.sentMessages.some((message) =>
      message.text.includes("Telegram workspace set to Team  Notes."),
    ),
    "exact workspace name is acknowledged",
  );
});

test("/workspace rejects a case-mismatched workspace name", async () => {
  const owner = person(42, "owner");
  const { service, api, config, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    workspaces: [{ id: "workspace-notes", name: "Notes", folderPath: "/tmp/notes" }],
    batches: [[makeUpdate(1, makeMessage(10, owner, "/workspace notes"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() =>
    api.sentMessages.some((message) => message.text.includes('Workspace "notes" was not found.')),
  );

  assert.deepEqual(config.setSettingsCalls, []);
  assert.equal(turnMock.startCalls(), 0, "workspace command is never an LLM prompt");
});

test("queued prompts retain the workspace selection present at receipt", async () => {
  const owner = person(42, "owner");
  const { service, config, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    pendingTurn: true,
    workspaces: [{ id: "notes", name: "Notes", folderPath: "/tmp/notes" }],
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "first prompt")),
        makeUpdate(2, makeMessage(11, owner, "queued prompt")),
      ],
    ],
    autoStop: false,
  });

  await service.start();
  await waitFor(() => turnMock.startCalls() === 1);
  await config.setSettings({ telegramWorkspaceId: "notes" });
  turnMock.completePendingTurn();
  await waitFor(() => turnMock.startCalls() === 2);

  assert.deepEqual(
    turnMock.startedParams().map(({ workspaceId, mode }) => ({ workspaceId, mode })),
    [
      { workspaceId: undefined, mode: "assistant-unattended" },
      { workspaceId: undefined, mode: "assistant-unattended" },
    ],
  );
  service.stop();
});

test("/workspace off restores assistant-only mode", async () => {
  const owner = person(42, "owner");
  const { service, api, config, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    telegramWorkspaceId: "notes",
    batches: [[makeUpdate(1, makeMessage(10, owner, "/workspace off"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => config.setSettingsCalls.some((patch) => "telegramWorkspaceId" in patch));

  assert.deepEqual(config.setSettingsCalls, [{ telegramWorkspaceId: undefined }]);
  assert.equal(config.state.telegramWorkspaceId, undefined);
  assert.equal(turnMock.startCalls(), 0, "workspace command is never an LLM prompt");
  assert.ok(
    api.sentMessages.some((message) => message.text.includes("assistant-only mode")),
    "assistant-only acknowledgement sent",
  );
});

test("/status replies with bridge status info", async () => {
  const owner = person(42, "owner");
  const { service, api } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    batches: [[makeUpdate(1, makeMessage(10, owner, "/status"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => api.sentMessages.some((m) => m.text.includes("<b>Bot:</b>")));

  const status = api.sentMessages.find((m) => m.text.includes("<b>Bot:</b>"));
  assert.ok(status, "status message sent");
  assert.match(status?.text ?? "", /<b>Bot:<\/b> @aiden_bot/);
  assert.match(status?.text ?? "", /<b>Paired owner:<\/b> <code>42<\/code>/);
  assert.match(status?.text ?? "", /<b>Queue:<\/b>/);
});

// ---------------------------------------------------------------------------
// Turn dispatch
// ---------------------------------------------------------------------------

test("a text message from the owner is dispatched as a headless turn and replied", async () => {
  const owner = person(42, "owner");
  const { service, api, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    batches: [[makeUpdate(1, makeMessage(10, owner, "hello there"))]],
    autoStop: true,
    reply: "Hi from Aiden",
  });

  await service.start();
  await waitFor(() => turnMock.startCalls() >= 1);
  await waitFor(() => api.sentMessages.some((m) => m.text.includes("Hi from Aiden")));

  assert.equal(turnMock.startCalls(), 1, "exactly one turn dispatched");
  assert.equal(service.queueSize, 0, "queue drained after dispatch");
  assert.equal(service.isActive, false, "turn settled");

  const reply = api.sentMessages.find((m) => m.text.includes("Hi from Aiden"));
  assert.ok(reply, "reply delivered");
  assert.equal(reply?.parseMode, "HTML", "reply delivered as Telegram HTML");
  assert.equal(reply?.disablePreview, true, "link preview disabled");
});

test("always voice mode intercepts automatic text and falls back only when synthesis fails", async () => {
  const owner = person(42);
  const voiced = harness({
    enabled: true,
    allowedUserId: 42,
    telegramRendering: "rich",
    telegramVoiceMode: "always",
    batches: [[makeUpdate(1, makeMessage(10, owner, "Speak"))]],
    synthesizeVoice: async () => ({
      bytes: new Uint8Array([1]),
      name: "voice.ogg",
      mimeType: "audio/ogg",
    }),
  });
  await voiced.service.start();
  await waitFor(() => voiced.api.voiceMessages.length === 1);
  assert.equal(voiced.api.richMessages.length, 0);

  const fallback = harness({
    enabled: true,
    allowedUserId: 42,
    telegramRendering: "rich",
    telegramVoiceMode: "always",
    batches: [[makeUpdate(1, makeMessage(10, owner, "Speak"))]],
    synthesizeVoice: async () => undefined,
  });
  await fallback.service.start();
  await waitFor(() => fallback.api.richMessages.length === 1);
  assert.equal(fallback.api.voiceMessages.length, 0);
});

test("a scoped Telegram prompt uses an isolated project chat", async () => {
  const owner = person(42, "owner");
  const { service, api, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    workspace: { kind: "project", workspaceId: "workspace-a" },
    batches: [[makeUpdate(1, makeMessage(10, owner, "list files"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => turnMock.startCalls() === 1);
  await waitFor(() => api.sentMessages.some((message) => message.text.includes("Mock reply")));

  assert.deepEqual(turnMock.createdChats(), [
    { id: "telegram-42-workspace-a", workspaceId: "workspace-a" },
  ]);
  const [started] = turnMock.startedParams();
  assert.equal(started?.chatId, "telegram-42-workspace-a");
  assert.equal(started?.workspaceId, "workspace-a");
  assert.equal(started?.mode, "assistant-automation");
});

test("bot-bound Telegram turns use the profile/bot backing chat and normal Pi mode", async () => {
  const owner = person(42, "owner");
  const binding = {
    botId: "bot-a",
    profile: "work",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "work",
    backingWorkspaceId: "bot-home-a",
    backingChatId: "telegram-work-bot-a",
  } as const;
  const { service, api, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async (input) => (input.profile === "work" ? binding : undefined),
    workspaces: [{ id: "work", name: "Work", folderPath: "/work" }],
    existingChats: [{ id: binding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" }],
    batches: [[makeUpdate(1, makeMessage(10, owner, "bot prompt"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(
    () =>
      turnMock.startCalls() === 1 &&
      api.sentMessages.some(({ text }) => text.includes("Mock reply")),
  );

  assert.deepEqual(turnMock.createdChats(), []);
  assert.equal(turnMock.startedParams()[0]?.chatId, "telegram-work-bot-a");
  assert.equal(turnMock.startedParams()[0]?.workspaceId, "bot-home-a");
  assert.equal(turnMock.startedParams()[0]?.mode, undefined);
});

const durableBinding = {
  botId: "bot-a",
  profile: "work",
  chatId: 100,
  ownerUserId: 42,
  workspaceId: "work",
  backingWorkspaceId: "bot-home-a",
  backingChatId: "telegram-work-bot-a",
} as const;

test("a Bot-bound message is admitted to the durable Bot session before the offset advances", async () => {
  const owner = person(42, "owner");
  const admitted: import("./bot-reply-outbox.js").TelegramBotMessage[] = [];
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  const { service, config, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [[makeUpdate(7, makeMessage(10, owner, "plan dinner"))]],
    autoStop: true,
    botIngress: {
      admit: async (message) => {
        admitted.push(message);
        await gate;
        return { requestId: "tg:bot-a:10:0:1", deduped: false };
      },
    },
  });

  await service.start();
  await waitFor(() => admitted.length === 1);
  assert.equal(config.persistOffsetCalls(), 0, "the offset waits for durable admission");
  release();
  await waitFor(() => config.persistOffsetCalls() === 1);
  assert.equal(admitted[0]?.botId, "bot-a");
  assert.equal(admitted[0]?.text, "plan dinner");
  assert.equal(turnMock.startCalls(), 0, "the legacy turn path is not used");
});

test("a Bot message whose admission fails keeps the offset so Telegram redelivers it", async () => {
  const owner = person(42, "owner");
  let attempts = 0;
  const { service, config, logs } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [[makeUpdate(7, makeMessage(10, owner, "plan dinner"))]],
    autoStop: true,
    botIngress: {
      admit: async () => {
        attempts += 1;
        throw new Error("Bots are open in another Aiden window.");
      },
    },
  });

  await service.start();
  await waitFor(() => attempts === 1 && logs.errors.length > 0);
  assert.equal(config.persistOffsetCalls(), 0);
});

test("a Bot message that keeps failing is retried with a growing pause, not in a hot loop", async () => {
  const owner = person(42, "owner");
  const update = makeUpdate(7, makeMessage(10, owner, "plan dinner"));
  let attempts = 0;
  const { service, api, config, sleepMock } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    // Telegram redelivers the same update on every poll while it stays unacknowledged.
    batches: [[update], [update], [update]],
    autoStop: false,
    botIngress: {
      admit: async () => {
        attempts += 1;
        throw new Error("Bots are open in another Aiden window.");
      },
    },
  });

  await service.start();
  await waitFor(() => api.getUpdatesCalls() === 4);
  service.stop();

  assert.equal(attempts, 3, "each redelivery is retried once");
  assert.equal(sleepMock.calls(), 3, "every failed attempt waits before the next poll");
  const pauses = sleepMock.lastArgs();
  assert.ok(
    pauses.every((ms, index) => ms > 0 && (index === 0 || ms >= pauses[index - 1]!)),
    `pauses grow: ${pauses.join(", ")}`,
  );
  assert.equal(config.persistOffsetCalls(), 0, "the offset is kept so Telegram redelivers");
  assert.equal(
    api.sentMessages.length,
    0,
    "no error is sent while the failure may still be transient",
  );
});

test("a Bot message that fails the same way on every redelivery is reported to the chat and skipped", async () => {
  const owner = person(42, "owner");
  const poison = makeUpdate(7, makeMessage(10, owner, "plan dinner"));
  const next = makeUpdate(8, makeMessage(11, owner, "plan lunch"));
  let attempts = 0;
  const admitted: string[] = [];
  const { service, api, config } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [[poison], [poison], [poison], [poison], [poison], [poison, next]],
    autoStop: true,
    botIngress: {
      admit: async (message) => {
        if (message.text === "plan dinner") {
          attempts += 1;
          throw new Error("The Bot's storage is unreadable.");
        }
        admitted.push(message.text);
        return { requestId: "r", deduped: false };
      },
    },
  });

  await service.start();
  await waitFor(() => admitted.length === 1);

  assert.equal(attempts, 5, "the poison update is given a bounded number of attempts");
  assert.deepEqual(
    api.sentMessages
      .filter(({ chatId }) => chatId === durableBinding.chatId)
      .map(({ text }) => text),
    ["⚠️ Error: The Bot's storage is unreadable."],
  );
  assert.ok(
    config.persistOffsetCalls() >= 2,
    "the offset moves past the poison update and the one after it",
  );
  assert.deepEqual(admitted, ["plan lunch"], "later updates on the profile are no longer blocked");
});

test("a Bot turn accepted before its reply row could be written is never skipped at the retry cutoff", async () => {
  const owner = person(42, "owner");
  const accepted = makeUpdate(7, makeMessage(10, owner, "plan dinner"));
  let attempts = 0;
  const { service, api, config } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [[accepted], [accepted], [accepted], [accepted], [accepted], [accepted], [accepted]],
    autoStop: true,
    botIngress: {
      admit: async () => {
        attempts += 1;
        if (attempts <= 6) {
          const error = new Error("ENOSPC: no space left on device");
          error.name = "BotReplyAdmittedUnrecordedError";
          throw error;
        }
        return { requestId: "r", deduped: true };
      },
    },
  });

  await service.start();
  await waitFor(() => attempts === 7 && config.persistOffsetCalls() >= 1);

  assert.equal(
    api.sentMessages.filter(({ chatId }) => chatId === durableBinding.chatId).length,
    0,
    "no error is sent for a turn the Bot already accepted",
  );
});

test("an accepted Bot turn stays unskippable when later redeliveries fail on the outbox read instead", async () => {
  const owner = person(42, "owner");
  const accepted = makeUpdate(7, makeMessage(10, owner, "plan dinner"));
  const dir = await mkdtemp(join(tmpdir(), "aiden-tg-accepted-"));
  const outbox = join(dir, "outbox.json");
  const delivered: TelegramBotReply[] = [];
  let sends = 0;
  const ingress = createTelegramBotIngress({
    file: outbox,
    session: {
      send: async () => {
        // The session accepts the turn, then the outbox path breaks and stays broken.
        sends += 1;
        if (sends === 1) mkdirSync(outbox);
        return { submissionId: "77", deduped: sends > 1 };
      },
      awaitReply: async () => ({ kind: "completed", text: "Pasta." }),
    },
    deliver: async (reply) => void delivered.push(reply),
  });
  let attempts = 0;
  const { service, api } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: Array.from({ length: 8 }, () => [accepted]),
    autoStop: true,
    botIngress: {
      admit: async (message) => {
        attempts += 1;
        // Storage recovers only after the retry cutoff has passed.
        if (attempts === 8) rmSync(outbox, { recursive: true, force: true });
        return ingress.admit(message);
      },
    },
  });
  try {
    await service.start();
    await waitFor(() => delivered.length === 1, 5_000);
    assert.equal(attempts, 8, "the update is redelivered past the cutoff until its row is written");
    assert.equal(
      api.sentMessages.filter(({ text }) => text.startsWith("⚠️")).length,
      0,
      "no error is sent for a turn the Bot accepted",
    );
    assert.equal(delivered[0]!.text, "Pasta.");
  } finally {
    service.stop();
    ingress.stop();
    // Delivery confirms with an atomic outbox write after the reply lands; let
    // it finish so removing the folder does not race its temp file.
    await ingress.idle();
    await rm(dir, { recursive: true, force: true });
  }
});

test("a Bot that cannot take messages at all is told once and the update is not redelivered", async () => {
  const owner = person(42, "owner");
  let attempts = 0;
  const { service, api, config } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [[makeUpdate(7, makeMessage(10, owner, "plan dinner"))]],
    autoStop: true,
    botIngress: {
      admit: async () => {
        attempts += 1;
        throw new BotSessionError("needs_model");
      },
    },
  });

  await service.start();
  await waitFor(() => config.persistOffsetCalls() === 1);

  assert.equal(attempts, 1, "a Bot without a model is not retried");
  assert.deepEqual(
    api.sentMessages
      .filter(({ chatId }) => chatId === durableBinding.chatId)
      .map(({ text }) => text),
    ["⚠️ Error: This Bot needs an AI model."],
  );
});

test("a message to a paused Bot is answered with its one line, consumed once, and shows no typing", async () => {
  const owner = person(42, "owner");
  const dir = await mkdtemp(join(tmpdir(), "aiden-tg-paused-"));
  const delivered: TelegramBotReply[] = [];
  let sends = 0;
  const ingress = createTelegramBotIngress({
    file: join(dir, "outbox.json"),
    session: {
      send: async () => {
        sends += 1;
        throw Object.assign(new Error("This Bot is paused. Resume it to continue."), {
          name: "BotSessionError",
          reason: "paused_by_person",
        });
      },
      awaitReply: async () => assert.fail("a paused Bot has no reply to wait for"),
    },
    deliver: async (reply) => void delivered.push(reply),
    botName: async () => "Ada",
  });
  const { service, api, config } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [[makeUpdate(7, makeMessage(10, owner, "plan dinner"))]],
    autoStop: true,
    botIngress: ingress,
  });
  try {
    await service.start();
    await waitFor(() => config.persistOffsetCalls() === 1);
    assert.equal(sends, 1, "the update is not redelivered");
    assert.deepEqual(
      delivered.map(({ text }) => text),
      ["Ada is paused. Resume it in Aiden to continue."],
    );
    assert.equal(
      api.sentMessages.filter(({ text }) => text.startsWith("⚠️")).length,
      0,
      "a pause is not an error",
    );
    assert.equal(api.sendChatActionCalls(), 0, "a paused Bot is not typing");
    assert.deepEqual(await ingress.rows(), []);
  } finally {
    service.stop();
    ingress.stop();
    // Delivery confirms with an atomic outbox write after the reply lands; let
    // it finish so removing the folder does not race its temp file.
    await ingress.idle();
    await rm(dir, { recursive: true, force: true });
  }
});

test("an ordinary unbound route never enters Bot validation or changes fallback routing", async () => {
  const owner = person(42, "owner");
  let validationCalls = 0;
  const { service, api, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => undefined,
    validateBotBinding: async () => {
      validationCalls += 1;
      return "Bot validation must not run for an unbound route.";
    },
    batches: [[makeUpdate(1, makeMessage(10, owner, "ordinary prompt"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(
    () =>
      turnMock.startCalls() === 1 &&
      api.sentMessages.some(({ text }) => text.includes("Mock reply")),
  );

  assert.equal(validationCalls, 0);
  assert.equal(turnMock.startedParams()[0]?.chatId, "telegram-work-42");
  assert.equal(turnMock.startedParams()[0]?.mode, "assistant-unattended");
});

test("a persisted Bot binding dispatches in its managed home while retaining its external route", async () => {
  const root = await mkdtemp(join(tmpdir(), "aiden-telegram-binding-dispatch-"));
  try {
    const bindings = createTelegramBotBindingStore({
      root: () => root,
      now: () => 100,
      createBackingChatId: () => "telegram-bot-11111111-1111-4111-8111-111111111111",
    });
    const binding = await bindings.bind({
      botId: "bot-a",
      profile: "work",
      chatId: 100,
      ownerUserId: 42,
      workspaceId: "external-work",
      backingWorkspaceId: "managed-bot-home",
    });
    const owner = person(42, "owner");
    const { service, api, turnMock } = harness({
      enabled: true,
      allowedUserId: 42,
      profile: "work",
      resolveBotBinding: (input) => bindings.resolve(input.profile, input.chatId, input.threadId),
      existingChats: [
        {
          id: binding.backingChatId,
          workspaceId: binding.backingWorkspaceId,
          botId: binding.botId,
        },
      ],
      batches: [[makeUpdate(1, makeMessage(10, owner, "managed prompt"))]],
      autoStop: true,
    });

    await service.start();
    await waitFor(
      () =>
        turnMock.startCalls() === 1 &&
        api.sentMessages.some(({ text }) => text.includes("Mock reply")),
    );

    assert.equal(binding.workspaceId, "external-work");
    assert.equal(turnMock.startedParams()[0]?.workspaceId, "managed-bot-home");
    assert.equal(turnMock.startedParams()[0]?.chatId, binding.backingChatId);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("Bot-bound Telegram files carry exact Bot identity into managed-home storage", async () => {
  const owner = person(42, "owner");
  const stored: Array<{
    workspaceId?: string;
    botId?: string;
    name: string;
  }> = [];
  const inbound: TelegramMessage = {
    ...makeMessage(10, owner, "inspect this file"),
    document: {
      file_id: "file-1",
      file_unique_id: "unique-file-1",
      file_name: "report.pdf",
      mime_type: "application/pdf",
      file_size: 3,
    },
  };
  const { service, api, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => ({
      botId: "bot-a",
      profile: "work",
      chatId: 100,
      ownerUserId: 42,
      workspaceId: "external-work",
      backingWorkspaceId: "managed-bot-home",
      backingChatId: "telegram-work-bot-a",
      enabled: true,
      revision: "binding-revision",
      createdAt: 1,
      updatedAt: 1,
    }),
    existingChats: [
      {
        id: "telegram-work-bot-a",
        workspaceId: "managed-bot-home",
        botId: "bot-a",
      },
    ],
    storeInboundFile: async (input) => {
      stored.push({
        workspaceId: input.workspaceId,
        botId: input.botId,
        name: input.name,
      });
      return "/private/bot-home/.aiden/telegram-inbox/work/report.pdf";
    },
    batches: [[makeUpdate(1, inbound)]],
    autoStop: true,
  });

  await service.start();
  await waitFor(
    () =>
      turnMock.startCalls() === 1 &&
      api.sentMessages.some(({ text }) => text.includes("Mock reply")),
  );

  assert.deepEqual(stored, [
    {
      workspaceId: "managed-bot-home",
      botId: "bot-a",
      name: "report.pdf",
    },
  ]);
});

test("bot binding validation rejects archived or missing bot identities before queue admission", async () => {
  const owner = person(42, "owner");
  const binding = {
    botId: "archived-bot",
    profile: "default",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "work",
    backingWorkspaceId: "bot-home-archived",
    backingChatId: "telegram-default-archived-bot",
  } as const;
  const { service, api, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    resolveBotBinding: async () => binding,
    validateBotBinding: async () => false,
    batches: [[makeUpdate(1, makeMessage(10, owner, "should not run"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() =>
    api.sentMessages.some(({ text }) => text.includes("unavailable or archived")),
  );

  assert.equal(turnMock.startCalls(), 0);
  assert.equal(service.queueSize, 0);
});

test("a binding resolver is never called for group chats or unauthorized users", async () => {
  let calls = 0;
  const resolver = async () => {
    calls += 1;
    return undefined;
  };
  const intruder = person(99, "intruder");
  const group = makeMessage(10, person(42, "owner"), "group prompt", -100);
  group.chat.type = "group";
  const { service } = harness({
    enabled: true,
    allowedUserId: 42,
    resolveBotBinding: resolver,
    batches: [[makeUpdate(1, group), makeUpdate(2, makeMessage(11, intruder, "private intruder"))]],
    autoStop: true,
  });

  await service.start();
  await waitFor(() => service.getStatus().status === "disabled");
  assert.equal(calls, 0);
});

test("queued turns retain their captured backing chat when a source is rebound", async () => {
  const owner = person(42, "owner");
  const first = {
    botId: "bot-a",
    profile: "default",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "work",
    backingWorkspaceId: "bot-home-a",
    backingChatId: "telegram-bot-a",
  } as const;
  const second = {
    botId: "bot-b",
    profile: "default",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "work",
    backingWorkspaceId: "bot-home-b",
    backingChatId: "telegram-bot-b",
  } as const;
  let resolveCalls = 0;
  const { service, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    pendingTurn: true,
    resolveBotBinding: async () => (resolveCalls++ === 0 ? first : second),
    workspaces: [{ id: "work", name: "Work", folderPath: "/work" }],
    existingChats: [
      { id: first.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
      { id: second.backingChatId, workspaceId: "bot-home-b", botId: "bot-b" },
    ],
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "first")),
        makeUpdate(2, makeMessage(11, owner, "second")),
      ],
    ],
    autoStop: false,
  });

  await service.start();
  await waitFor(() => turnMock.startCalls() === 1 && service.queueSize === 1);
  turnMock.completePendingTurn();
  await waitFor(() => turnMock.startCalls() === 2);

  assert.deepEqual(turnMock.createdChats(), []);
  service.stop();
});

test("dispatch gate blocks a second turn while one is already active", async () => {
  const owner = person(42, "owner");
  const { service, turnMock } = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "first")),
        makeUpdate(2, makeMessage(11, owner, "second")),
      ],
    ],
    autoStop: false,
    pendingTurn: true,
  });

  await service.start();
  await waitFor(() => service.isActive);
  await waitFor(() => service.queueSize >= 1);

  assert.equal(turnMock.startCalls(), 1, "only the first turn was dispatched");
  assert.equal(service.isActive, true, "a turn is active");
  assert.ok(service.queueSize >= 1, "second turn held behind the active turn");

  service.stop();
});

test("thumbs-down reaction removes the matching queued prompt", async () => {
  const owner = person(42, "owner");
  const reaction: TelegramUpdate = {
    update_id: 3,
    message_reaction: {
      chat: { id: 100, type: "private" },
      message_id: 11,
      user: owner,
      old_reaction: [],
      new_reaction: [{ type: "emoji", emoji: "👎" }],
      date: 0,
    },
  };
  const { service, api, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "active")),
        makeUpdate(2, makeMessage(11, owner, "queued")),
      ],
      [reaction],
    ],
    autoStop: false,
  });
  await service.start();
  await waitFor(
    () =>
      turnMock.startCalls() === 1 &&
      api.sentMessages.some(({ text }) => text.includes("Queued prompt removed")),
  );
  assert.equal(service.queueSize, 0);
  turnMock.completePendingTurn();
  service.stop();
});

test("reaction shortcut variants normalize variation selectors and promote queued prompts", async () => {
  const owner = person(42);
  const result = harness({
    enabled: true,
    allowedUserId: 42,
    pendingTurn: true,
    autoStop: false,
    delayAfterFirstBatch: true,
    batches: [
      [
        makeUpdate(1, makeMessage(10, owner, "active")),
        makeUpdate(2, makeMessage(11, owner, "waiting")),
      ],
      [
        {
          update_id: 3,
          message_reaction: {
            chat: { id: 100, type: "private" },
            message_id: 11,
            user: owner,
            old_reaction: [],
            new_reaction: [{ type: "emoji", emoji: "❤️" }],
            date: 0,
          },
        },
      ],
    ],
  });
  await result.service.start();
  await waitFor(() => result.api.sentMessages.some(({ text }) => text.includes("promoted")));
  result.service.stop();
});

test("thread provisioning reports the BotFather capability prerequisite", async () => {
  const result = harness({
    enabled: true,
    telegramThreadedMode: true,
    me: { ...BOT, has_topics_enabled: false },
    batches: [],
  });
  await result.service.start();
  await assert.rejects(result.service.ensureThreads(), /BotFather/u);
  assert.ok(
    result.service
      .getStatus()
      .recentDiagnostics.some(({ message }) => message.includes("BotFather")),
  );
});

test("reaction updates are offered to registered extension routing first", async () => {
  const owner = person(42);
  let extensionCalls = 0;
  const { service } = harness({
    enabled: true,
    allowedUserId: 42,
    batches: [
      [
        {
          update_id: 1,
          message_reaction: {
            chat: { id: 100, type: "private" },
            message_id: 10,
            user: owner,
            old_reaction: [],
            new_reaction: [{ type: "emoji", emoji: "👍" }],
            date: 0,
          },
        },
      ],
    ],
    handleExtensionUpdate: async () => {
      extensionCalls += 1;
      return true;
    },
  });
  await service.start();
  await waitFor(() => extensionCalls === 1);
});

test("thread messages capture their durable workspace and replies stay in the thread", async () => {
  const owner = person(42);
  const message = makeMessage(10, owner, "inspect");
  message.message_thread_id = 77;
  const { service, api, turnMock } = harness({
    enabled: true,
    allowedUserId: 42,
    telegramRendering: "rich",
    workspaces: [{ id: "project", name: "Project", folderPath: "/tmp/project" }],
    resolveThreadWorkspace: async (threadId) => (threadId === 77 ? "project" : undefined),
    batches: [[makeUpdate(1, message)]],
  });
  await service.start();
  await waitFor(() => api.richMessages.length === 1);
  assert.equal(turnMock.startedParams()[0]?.workspaceId, "project");
  assert.equal(api.richMessages[0]?.threadId, 77);
});

test("pairing reset clears queued work and durable thread bindings", async () => {
  let cleared = 0;
  const { service, config } = harness({
    enabled: true,
    allowedUserId: 42,
    clearThreadTargets: async () => {
      cleared += 1;
    },
    batches: [],
    autoStop: false,
  });
  await service.start();
  await service.resetPairing();
  assert.equal(cleared, 1);
  assert.equal(config.state.allowedUserId, undefined);
  service.stop();
});

test("offset persistence failure is diagnostic and polling remains live", async () => {
  const owner = person(42);
  const { service, api, config } = harness({
    enabled: true,
    allowedUserId: 42,
    batches: [
      [makeUpdate(1, makeMessage(10, owner, "/help"))],
      [makeUpdate(2, makeMessage(11, owner, "/help"))],
    ],
  });
  const originalPersist = config.persistOffset;
  let failed = false;
  config.persistOffset = async (offset: number) => {
    if (!failed) {
      failed = true;
      throw new Error("disk unavailable");
    }
    await originalPersist(offset);
  };
  await service.start();
  await waitFor(
    () => api.sentMessages.filter(({ text }) => text.includes("Aiden Telegram Agent")).length === 2,
  );
  assert.ok(
    service
      .getStatus()
      .recentDiagnostics.some(({ message }) => message.includes("disk unavailable")),
  );
});

test("active-run model switching persists first, aborts safely, and queues a continuation", async () => {
  const owner = person(42);
  const controlMessage = makeMessage(20, BOT, "model menu");
  const choice = {
    providerId: "next-provider",
    providerLabel: "Next",
    model: "next-model",
    reasoning: true,
  };
  const applied: unknown[] = [];
  let aborts = 0;
  let finishActive: () => void = () => undefined;
  const result = harness({
    enabled: true,
    allowedUserId: 42,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    autoStop: false,
    batches: [
      [makeUpdate(1, makeMessage(10, owner, "long task"))],
      [
        {
          update_id: 2,
          callback_query: {
            id: "model",
            from: owner,
            message: controlMessage,
            data: "model:set:0",
          },
        },
      ],
    ],
    listModels: async () => [choice],
    applyModelSelection: async (selected) => {
      applied.push(selected);
    },
    abortChat: async () => {
      aborts += 1;
      finishActive();
    },
  });
  finishActive = result.turnMock.completePendingTurn;
  await result.service.start();
  await waitFor(() => applied.length === 1 && aborts === 1 && result.turnMock.startCalls() === 2);
  assert.deepEqual(applied, [choice]);
  assert.match(
    result.turnMock.startedParams()[1]?.content ?? "",
    /Continue the interrupted task using Next\/next-model/,
  );
  result.service.stop();
});

test("a stale model callback cannot select a model omitted by the current visible catalog", async () => {
  const owner = person(42);
  const applied: unknown[] = [];
  const result = harness({
    enabled: true,
    allowedUserId: 42,
    batches: [
      [
        {
          update_id: 1,
          callback_query: {
            id: "hidden-model",
            from: owner,
            message: makeMessage(20, BOT, "model menu"),
            data: "model:set:0",
          },
        },
      ],
    ],
    listModels: async () => [],
    applyModelSelection: async (selected) => {
      applied.push(selected);
    },
  });
  await result.service.start();
  await waitFor(() => result.api.answerCallbackQueryCalls() > 0);
  assert.deepEqual(applied, []);
  result.service.stop();
});

test("bound Bot compaction callback targets the immutable canonical backing chat", async () => {
  const owner = person(42);
  const binding = {
    botId: "bot-1",
    profile: "default",
    chatId: 100,
    ownerUserId: owner.id,
    workspaceId: "bot-workspace",
    backingWorkspaceId: "bot-workspace",
    backingChatId: "canonical-bot-chat",
    enabled: true,
  } as const;
  const compactedChatIds: string[] = [];
  const lifecycle = createTelegramLifecycleAdapter(
    {
      compactChat: async (chatId: string, audience: ContextLifecycleAudience) => {
        compactedChatIds.push(chatId);
        assert.deepEqual(audience, {
          kind: "telegram",
          profile: "default",
          ownerId: "telegram:default",
        });
        return { compacted: true, tokensBefore: 123_456 };
      },
      cancelChat: () => false,
    } as unknown as ContextLifecycleService,
    "default",
  );
  const result = harness({
    enabled: true,
    allowedUserId: owner.id,
    batches: [
      [
        {
          update_id: 1,
          callback_query: {
            id: "compact-bound-bot",
            from: owner,
            message: makeMessage(20, BOT, "session menu"),
            data: telegramCompactionCallback(binding),
          },
        },
      ],
    ],
    resolveBotBinding: async () => binding,
    validateBotBinding: async () => true,
    compactChat: lifecycle.compactChat,
  });

  await result.service.start();
  await waitFor(() => compactedChatIds.length === 1);

  assert.deepEqual(compactedChatIds, [binding.backingChatId]);
  assert.ok(
    result.api.sentMessages.some(({ text }) =>
      text.includes("Session compacted from about 123,456 tokens"),
    ),
  );
  result.service.stop();
});

test("manual Telegram compaction preserves the shared busy admission result", async () => {
  const owner = person(42);
  const compactedChatIds: string[] = [];
  const result = harness({
    enabled: true,
    allowedUserId: owner.id,
    telegramWorkspaceId: "workspace-a",
    profile: "work",
    batches: [
      [
        {
          update_id: 1,
          callback_query: {
            id: "compact-busy",
            from: owner,
            message: makeMessage(20, BOT, "session menu"),
            data: "compact:yes",
          },
        },
      ],
    ],
    compactChat: async (chatId) => {
      compactedChatIds.push(chatId);
      return { compacted: false, error: "Wait for the active turn to finish or abort it first." };
    },
  });

  await result.service.start();
  await waitFor(() => compactedChatIds.length === 1);

  assert.deepEqual(compactedChatIds, [telegramChatId(owner.id, "workspace-a", "work")]);
  assert.ok(
    result.api.sentMessages.some(({ text }) =>
      text.includes("Wait for the active turn to finish or abort it first"),
    ),
  );
  assert.equal(result.turnMock.startCalls(), 0);
  result.service.stop();
});

test("a skill queued before global disable is rejected at dispatch and command registration refreshes", async () => {
  let skillsEnabled = true;
  let validations = 0;
  const h = harness({
    enabled: true,
    hasToken: true,
    allowedUserId: 42,
    pendingTurn: true,
    autoStop: false,
    telegramWorkspaceId: "project",
    workspaces: [{ id: "project", name: "Project", folderPath: "/tmp/project" }],
    batches: [
      [
        makeUpdate(1, makeMessage(10, person(42), "ordinary work")),
        makeUpdate(2, makeMessage(11, person(42), "/review inspect the patch")),
      ],
    ],
    listPromptCommands: async () =>
      skillsEnabled
        ? [
            {
              command: "review",
              description: "Review code",
              skillInvocation: { workspaceId: "project", invocationId: "opaque-skill" },
            },
          ]
        : [],
    validateSkillInvocation: async () => {
      validations += 1;
      if (!skillsEnabled) throw new Error("Skills are disabled");
    },
  });
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 1 && h.service.queueSize === 1);
  assert(
    h.api.commandRegistrations[h.api.commandRegistrations.length - 1]?.some(
      ({ command }) => command === "review",
    ),
  );
  skillsEnabled = false;
  await h.service.refreshCommands();
  assert(
    !h.api.commandRegistrations[h.api.commandRegistrations.length - 1]?.some(
      ({ command }) => command === "review",
    ),
  );
  h.turnMock.completePendingTurn();
  await waitFor(() => h.api.sentMessages.some(({ text }) => text.includes("Skills are disabled")));
  assert.equal(validations, 1);
  assert.equal(h.turnMock.startCalls(), 1, "disabled queued skill never starts inference");
  assert.equal(
    h.turnMock.appendCalls(),
    1,
    "expanded or disabled skill text never enters visible history",
  );
  skillsEnabled = true;
  await h.service.refreshCommands();
  assert(
    h.api.commandRegistrations[h.api.commandRegistrations.length - 1]?.some(
      ({ command }) => command === "review",
    ),
  );
  h.service.stop();
});

test("unchanged final HTML draft still delivers remaining chunks and voice actions once", async () => {
  const reply = "a".repeat(5_000);
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    telegramDraftPreviews: true,
    draft: reply,
    reply: `${reply}\n<!-- telegram_voice {"text":"Done"} -->`,
    batches: [[makeUpdate(1, makeMessage(10, person(42), "hello"))]],
    synthesizeVoice: async () => ({
      bytes: new Uint8Array([1]),
      name: "voice.ogg",
      mimeType: "audio/ogg",
    }),
  });
  h.api.editMessageText = async (params) => {
    h.api.editedMessages.push(params);
    assert.equal(
      params.text,
      h.api.sentMessages[0]?.text,
      "final edit matches the persisted preview",
    );
    throw new TelegramApiError(
      "Bad Request: message is not modified: specified new message content is exactly the same",
      400,
    );
  };
  try {
    await h.service.start();
    await waitFor(() => h.turnMock.startCalls() === 1 && !h.service.isActive);
    assert.deepEqual(h.logs.errors, []);
    assert.equal(h.api.editedMessages.length, 1);
    assert.equal(
      h.api.sentMessages.length,
      2,
      "preview and remaining chunk without a duplicate first chunk",
    );
    assert.equal(h.api.sentMessages.map(({ text }) => text).join(""), reply);
    assert.equal(h.api.voiceMessages.length, 1, "final delivery continues to outbound actions");
  } finally {
    h.service.stop();
  }
});

for (const description of ["message to edit not found", "message can't be edited"]) {
  test(`final HTML reply replaces an unavailable preview: ${description}`, async () => {
    const inbound = { ...makeMessage(10, person(42), "hello", 123), message_thread_id: 17 };
    const h = harness({
      enabled: true,
      allowedUserId: 42,
      telegramDraftPreviews: true,
      draft: "Final answer",
      reply: 'Final answer\n<!-- telegram_button {"label":"Next","prompt":"Continue"} -->',
      batches: [[makeUpdate(1, inbound)]],
    });
    h.api.editMessageText = async (params) => {
      h.api.editedMessages.push(params);
      throw new TelegramApiError(`Bad Request: ${description}`, 400);
    };
    try {
      await h.service.start();
      await waitFor(() => h.turnMock.startCalls() === 1 && !h.service.isActive);
      assert.deepEqual(h.logs.errors, []);
      assert.equal(h.api.editedMessages.length, 1);
      assert.equal(h.api.sentMessages.length, 2, "one replacement for the unavailable preview");
      const replacement = h.api.sentMessages[1]!;
      assert.equal(replacement.text, "Final answer");
      assert.equal(replacement.chatId, 123);
      assert.equal(replacement.threadId, 17);
      assert.equal(replacement.parseMode, "HTML");
      assert.equal(replacement.disablePreview, true);
      assert.deepEqual(replacement.replyMarkup, h.api.editedMessages[0]?.replyMarkup);
      assert.equal(replacement.replyMarkup?.inline_keyboard[0]?.[0]?.text, "Next");
    } finally {
      h.service.stop();
    }
  });
}

for (const failure of [
  new TelegramApiError("Too Many Requests: retry after 10", 429, 10),
  new TelegramApiError("Bad Request: can't parse entities", 400),
  new TelegramApiError("Internal Server Error", 500),
  new TelegramApiError("message is not modified", 403),
  new Error("message to edit not found"),
]) {
  test(`final HTML edit does not mask or resend on ${failure.message} (${failure instanceof TelegramApiError ? failure.code : "transport"})`, async () => {
    const h = harness({
      enabled: true,
      allowedUserId: 42,
      telegramDraftPreviews: true,
      draft: "Final answer",
      reply: "Final answer",
      batches: [[makeUpdate(1, makeMessage(10, person(42), "hello"))]],
    });
    h.api.editMessageText = async () => {
      throw failure;
    };
    try {
      await h.service.start();
      await waitFor(() => h.turnMock.startCalls() === 1 && !h.service.isActive);
      assert.equal(h.logs.errors.length, 1);
      assert.equal(h.logs.errors[0]?.cause, failure);
      assert.equal(
        h.api.sentMessages.filter(({ text }) => text === "Final answer").length,
        1,
        "no speculative resend after uncertain edit failure",
      );
    } finally {
      h.service.stop();
    }
  });
}

test("duplicate Telegram updates admit one prompt", async () => {
  const update = makeUpdate(1, makeMessage(1, person(42), "one prompt"));
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    batches: [[update, update]],
    autoStop: false,
  });
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 1);
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(h.turnMock.appendCalls(), 1);
  h.service.stop();
});

test("Stop cancels a prompt still resolving its workspace", async () => {
  let release!: (value: { kind: "assistant" }) => void;
  const waiting = new Promise<{ kind: "assistant" }>((resolve) => {
    release = resolve;
  });
  const owner = person(42);
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, owner, "work"))],
      [makeUpdate(2, makeMessage(2, owner, "/stop"))],
    ],
  });
  h.turnMock.turn.resolveWorkspace = async () => waiting;
  await h.service.start();
  await waitFor(() =>
    h.api.sentMessages.some(({ text }) => text.includes("active turn was aborted")),
  );
  release({ kind: "assistant" });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(h.turnMock.startCalls(), 0);
  assert.equal(h.turnMock.appendCalls(), 0);
  h.service.stop();
});

test("Bot /new offers compaction without creating or replacing a chat", async () => {
  const binding = {
    botId: "bot",
    profile: "default",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "home",
    backingWorkspaceId: "home",
    backingChatId: "forever",
  };
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    resolveBotBinding: async () => binding,
    validateBotBinding: () => true,
    batches: [[makeUpdate(1, makeMessage(1, person(42), "/new"))]],
  });
  await h.service.start();
  await waitFor(() =>
    h.api.sentMessages.some(({ text }) => text.includes("one permanent conversation")),
  );
  assert.equal(h.turnMock.createCalls(), 0);
  assert.equal(h.turnMock.startCalls(), 0);
  h.service.stop();
});

test("busy admission acknowledges once and bounds a flood without blocking Stop", async () => {
  const owner = person(42);
  const h: ReturnType<typeof harness> = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, owner, "active"))],
      Array.from({ length: 21 }, (_, i) =>
        makeUpdate(i + 2, makeMessage(i + 2, owner, `queued-${i}`)),
      ),
      [makeUpdate(30, makeMessage(30, owner, "/stop"))],
    ],
    abortChat: async () => h.turnMock.completePendingTurn(),
  });
  await h.service.start();
  await waitFor(() => h.api.sentMessages.some(({ text }) => text.includes("Cleared 20 queued")));
  assert.equal(h.api.sentMessages.filter(({ text }) => text.includes("queue is full")).length, 1);
  assert.equal(h.turnMock.startCalls(), 1);
  assert.equal(h.service.queueSize, 0);
  h.service.stop();
});

test("Interrupt runs an accepted replacement after the active turn settles", async () => {
  const owner = person(42);
  const h: ReturnType<typeof harness> = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, owner, "active"))],
      [makeUpdate(2, makeMessage(2, owner, "/interrupt replacement"))],
    ],
    abortChat: async () => h.turnMock.completePendingTurn(),
  });
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 2);
  assert.deepEqual(
    h.turnMock.startedParams().map(({ content }) => content),
    ["active", "replacement"],
  );
  h.turnMock.completePendingTurn();
  h.service.stop();
});

type SteerAdmission = Parameters<NonNullable<HarnessOptions["admitRunInput"]>>[0];

test("/steer admits guidance into this route's running turn without stopping or queueing it", async () => {
  const owner = person(42);
  const admissions: SteerAdmission[] = [];
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, owner, "active"))],
      [makeUpdate(2, makeMessage(2, owner, "/steer  keep it short"))],
    ],
    abortChat: async () => assert.fail("/steer must never abort the active turn"),
    admitRunInput: async (input) => {
      admissions.push(input);
      return { admitted: true, queue: "steer", committed: true, messageId: "m-1" };
    },
  });
  await h.service.start();
  await waitFor(() => h.api.sentMessages.some(({ text }) => text.includes("Guidance accepted")));
  const [started] = h.turnMock.startedStreams();
  assert.deepEqual(admissions, [
    {
      streamId: started.streamId,
      chatId: h.turnMock.startedParams()[0].chatId,
      mode: "steer",
      text: "keep it short",
      ownerDocumentId: started.ownerDocumentId,
    },
  ]);
  assert.equal(h.service.queueSize, 0);
  assert.equal(h.turnMock.startCalls(), 1);
  h.turnMock.completePendingTurn();
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(h.turnMock.startCalls(), 1, "steered guidance is never replayed as its own turn");
  h.service.stop();
});

const steerReceipts: Array<{
  name: string;
  receipt?: Awaited<ReturnType<NonNullable<HarnessOptions["admitRunInput"]>>>;
  reply: RegExp;
}> = [
  {
    name: "a committed receipt after the run ended",
    receipt: { admitted: false, reason: "run_not_active", committed: true, messageId: "m" },
    reply: /saved to the conversation/u,
  },
  {
    name: "a capacity rejection",
    receipt: { admitted: false, reason: "capacity", committed: false },
    reply: /maximum pending guidance\. Use \/queue/u,
  },
  {
    name: "a cancelled rejection",
    receipt: { admitted: false, reason: "cancelled", committed: false },
    reply: /stopping, so it can't take guidance/u,
  },
  { name: "an unknown outcome", reply: /couldn't confirm the guidance/u },
];
for (const { name, receipt, reply } of steerReceipts) {
  test(`/steer reports ${name} once and never queues or retries it`, async () => {
    const owner = person(42);
    let calls = 0;
    const h = harness({
      enabled: true,
      allowedUserId: 42,
      autoStop: false,
      pendingTurn: true,
      delayAfterFirstBatch: true,
      batches: [
        [makeUpdate(1, makeMessage(1, owner, "active"))],
        [makeUpdate(2, makeMessage(2, owner, "/steer use tables"))],
      ],
      admitRunInput: async () => {
        calls++;
        if (!receipt) throw new Error("operation outcome requires reconciliation");
        return receipt;
      },
    });
    await h.service.start();
    await waitFor(() => h.api.sentMessages.some(({ text }) => reply.test(text)));
    assert.equal(calls, 1);
    assert.equal(h.api.sentMessages.filter(({ text }) => reply.test(text)).length, 1);
    assert.equal(h.service.queueSize, 0);
    h.turnMock.completePendingTurn();
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(h.turnMock.startCalls(), 1);
    h.service.stop();
  });
}

test("/steer without a running turn on this route never reaches admission", async () => {
  const owner = person(42);
  const topic = (id: number, thread: number, text: string) =>
    makeUpdate(id, { ...makeMessage(id, owner, text), message_thread_id: thread });
  let calls = 0;
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, owner, "/steer nothing is running"))],
      [topic(2, 10, "active")],
      [topic(3, 20, "/steer other topic"), topic(4, 10, "/steer")],
    ],
    admitRunInput: async () => {
      calls++;
      return { admitted: true, committed: true };
    },
  });
  await h.service.start();
  await waitFor(() => h.config.persistOffsetCalls() === 4);
  assert.equal(calls, 0);
  assert.equal(
    h.api.sentMessages.filter(({ text }) =>
      text.startsWith("No response here is accepting guidance"),
    ).length,
    2,
  );
  assert.equal(
    h.api.sentMessages.filter(
      ({ text }) => text === "Use /steer followed by guidance for the running response.",
    ).length,
    1,
  );
  assert.equal(h.service.queueSize, 0);
  h.service.stop();
  h.turnMock.completePendingTurn();
});

test("an edited /steer is never sent as guidance", async () => {
  const owner = person(42);
  let calls = 0;
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, owner, "active"))],
      [{ update_id: 2, edited_message: makeMessage(1, owner, "/steer edited") }],
    ],
    admitRunInput: async () => {
      calls++;
      return { admitted: true, committed: true };
    },
  });
  await h.service.start();
  await waitFor(() =>
    h.api.sentMessages.some(({ text }) => text.startsWith("Edited /steer commands are not sent")),
  );
  assert.equal(calls, 0);
  assert.equal(h.service.queueSize, 0);
  h.service.stop();
  h.turnMock.completePendingTurn();
});

test("unbound topic Stop cannot clear or abort another topic", async () => {
  const owner = person(42);
  const topic = (id: number, thread: number, text: string) =>
    makeUpdate(id, { ...makeMessage(id, owner, text), message_thread_id: thread });
  let aborts = 0;
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [[topic(1, 10, "active"), topic(2, 10, "pending")], [topic(3, 20, "/stop")]],
    abortChat: async () => {
      aborts++;
    },
  });
  await h.service.start();
  await waitFor(() =>
    h.api.sentMessages.some(({ text }) => text.includes("No messages were queued")),
  );
  assert.equal(aborts, 0);
  assert.equal(h.service.queueSize, 1);
  h.service.stop();
  h.turnMock.completePendingTurn();
});

test("stale Bot compaction confirmation cannot target a replacement binding", async () => {
  const binding = {
    botId: "old",
    profile: "default",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "home",
    backingWorkspaceId: "home",
    backingChatId: "old-chat",
  };
  let compactions = 0;
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    resolveBotBinding: async () => ({ ...binding, botId: "new", backingChatId: "new-chat" }),
    validateBotBinding: () => true,
    compactChat: async () => {
      compactions++;
      return { compacted: true };
    },
    batches: [
      [
        {
          update_id: 1,
          callback_query: {
            id: "stale",
            from: person(42),
            message: makeMessage(1, BOT, "confirm"),
            data: telegramCompactionCallback(binding),
          },
        },
      ],
    ],
  });
  await h.service.start();
  await waitFor(() => h.api.answerCallbackQueryCalls() > 0);
  assert.equal(compactions, 0);
  h.service.stop();
});

test("dispatch waits for durable polling offset before executing admitted work", async () => {
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    batches: [[makeUpdate(1, makeMessage(1, person(42), "work"))]],
  });
  let release!: () => void;
  const persisted = new Promise<void>((resolve) => {
    release = resolve;
  });
  let persisting = false;
  h.config.persistOffset = async () => {
    persisting = true;
    await persisted;
  };
  await h.service.start();
  await waitFor(() => persisting);
  assert.equal(h.turnMock.startCalls(), 0);
  release();
  await waitFor(() => h.turnMock.startCalls() === 1);
  h.service.stop();
});

test("a failed update is retried before later updates advance the offset", async () => {
  const first = makeUpdate(1, makeMessage(1, person(42), "one"));
  const second = makeUpdate(2, makeMessage(2, person(42), "two"));
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    batches: [
      [first, second],
      [first, second],
    ],
  });
  const settings = h.config.getSettings;
  let failed = false;
  h.config.getSettings = async () => {
    if (h.api.getUpdatesCalls() > 0 && !failed) {
      failed = true;
      throw new Error("temporary read failure");
    }
    return settings();
  };
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 2);
  assert.deepEqual(
    h.turnMock.startedParams().map(({ content }) => content),
    ["one", "two"],
  );
  h.service.stop();
});

test("pairing reset aborts an already running bound Bot turn", async () => {
  const binding = {
    botId: "bot",
    profile: "default",
    chatId: 100,
    ownerUserId: 42,
    workspaceId: "home",
    backingWorkspaceId: "home",
    backingChatId: "forever",
  };
  const aborted: string[] = [];
  const h: ReturnType<typeof harness> = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    resolveBotBinding: async () => binding,
    validateBotBinding: () => true,
    existingChats: [{ id: "forever", workspaceId: "home", botId: "bot" }],
    batches: [[makeUpdate(1, makeMessage(1, person(42), "work"))]],
    abortChat: async (chatId) => {
      aborted.push(chatId);
      h.turnMock.completePendingTurn();
    },
  });
  await h.service.start();
  await waitFor(() => h.turnMock.startCalls() === 1);
  await h.service.resetPairing();
  assert.deepEqual(aborted, ["forever"]);
  h.service.stop();
});

test("offset storage failure stops active work before polling waits for recovery", async () => {
  let aborts = 0;
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    pendingTurn: true,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, person(42), "active"))],
      [makeUpdate(2, makeMessage(2, person(42), "queued"))],
    ],
    abortChat: async () => {
      aborts++;
      h.turnMock.completePendingTurn();
    },
  });
  const persist = h.config.persistOffset;
  let failed = false;
  h.config.persistOffset = async (offset) => {
    if (offset === 3 && !failed) {
      failed = true;
      throw new Error("storage unavailable");
    }
    await persist(offset);
  };
  await h.service.start();
  await waitFor(() => aborts === 1 && h.turnMock.startCalls() === 2);
  h.turnMock.completePendingTurn();
  h.service.stop();
});

test("a cancelled dispatch rejection does not send a late error reply", async () => {
  let reject!: (cause: Error) => void;
  const waiting = new Promise<{ kind: "assistant" }>((_resolve, fail) => {
    reject = fail;
  });
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    autoStop: false,
    delayAfterFirstBatch: true,
    batches: [
      [makeUpdate(1, makeMessage(1, person(42), "work"))],
      [makeUpdate(2, makeMessage(2, person(42), "/stop"))],
    ],
  });
  h.turnMock.turn.resolveWorkspace = async () => waiting;
  await h.service.start();
  await waitFor(() =>
    h.api.sentMessages.some(({ text }) => text.includes("active turn was aborted")),
  );
  reject(new Error("late preparation failure"));
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(
    h.api.sentMessages.some(({ text }) => text.includes("late preparation failure")),
    false,
  );
  assert.equal(h.turnMock.startCalls(), 0);
  h.service.stop();
});

for (const command of ["/queue follow-up", "/continue follow-up"]) {
  for (const preparing of [false, true]) {
    test(`${command} sends one confirmation while ${preparing ? "preparing" : "running"}`, async () => {
      let release!: () => void;
      const preparation = new Promise<{ kind: "assistant" }>((resolve) => {
        release = () => resolve({ kind: "assistant" });
      });
      const h = harness({
        enabled: true,
        allowedUserId: 42,
        autoStop: false,
        pendingTurn: true,
        delayAfterFirstBatch: true,
        batches: [
          [makeUpdate(1, makeMessage(1, person(42), "active"))],
          [makeUpdate(2, makeMessage(2, person(42), command))],
        ],
      });
      if (preparing) h.turnMock.turn.resolveWorkspace = async () => preparation;
      await h.service.start();
      await waitFor(() => h.config.persistOffsetCalls() === 2);
      const confirmations = h.api.sentMessages.filter(({ text }) =>
        /Queued for the next turn|Follow-up accepted|Continuation queued/u.test(text),
      );
      assert.equal(confirmations.length, 1);
      assert.equal(h.service.queueSize, 1);
      h.service.stop();
      release();
      h.turnMock.completePendingTurn();
    });
  }

  test(`${command} acknowledgment failure cannot replay admission`, async () => {
    const update = makeUpdate(2, makeMessage(2, person(42), command));
    const h = harness({
      enabled: true,
      allowedUserId: 42,
      autoStop: false,
      pendingTurn: true,
      delayAfterFirstBatch: true,
      batches: [[makeUpdate(1, makeMessage(1, person(42), "active"))], [update], [update]],
    });
    const send = h.api.sendMessage;
    let confirmations = 0;
    h.api.sendMessage = async (params) => {
      if (/Follow-up accepted|Continuation queued/u.test(params.text)) {
        confirmations++;
        throw new Error("Telegram acknowledgment outcome unknown");
      }
      return send(params);
    };
    await h.service.start();
    await waitFor(() => h.api.getUpdatesCalls() >= 3);
    assert.equal(confirmations, 1);
    assert.equal(
      h.config.persistOffsetCalls(),
      2,
      "accepted command advances offset despite acknowledgment failure",
    );
    assert.equal(h.service.queueSize, 1);
    h.turnMock.completePendingTurn();
    await waitFor(() => h.turnMock.startCalls() === 2);
    assert.deepEqual(
      h.turnMock.startedParams().map(({ content }) => content),
      ["active", "follow-up"],
    );
    h.service.stop();
    h.turnMock.completePendingTurn();
  });
}

for (const command of ["/queue", "/continue"]) {
  test(`editing queued ${command} reports unchanged text without contradictory success`, async () => {
    const h = harness({
      enabled: true,
      allowedUserId: 42,
      autoStop: false,
      pendingTurn: true,
      delayAfterFirstBatch: true,
      batches: [
        [makeUpdate(1, makeMessage(1, person(42), "active"))],
        [
          makeUpdate(2, makeMessage(2, person(42), `${command} original`)),
          { update_id: 3, edited_message: makeMessage(2, person(42), `${command} edited`) },
        ],
      ],
    });
    await h.service.start();
    await waitFor(() => h.config.persistOffsetCalls() === 3);
    assert.equal(h.service.queueSize, 1);
    assert.equal(
      h.api.sentMessages.filter(({ text }) => /Follow-up accepted|Continuation queued/u.test(text))
        .length,
      1,
    );
    assert.equal(
      h.api.sentMessages.filter(
        ({ text }) =>
          text ===
          "This message is already queued; its saved text is unchanged. Use /queue to manage it.",
      ).length,
      1,
    );
    h.turnMock.completePendingTurn();
    await waitFor(() => h.turnMock.startCalls() === 2);
    assert.deepEqual(
      h.turnMock.startedParams().map(({ content }) => content),
      ["active", "original"],
    );
    h.service.stop();
    h.turnMock.completePendingTurn();
  });
}

for (const command of ["/queue", "/continue", "/interrupt"]) {
  test(`editing dequeued ${command} cannot start or interrupt another turn`, async () => {
    const h = harness({
      enabled: true,
      allowedUserId: 42,
      autoStop: false,
      pendingTurn: true,
      delayAfterFirstBatch: true,
      batches: [
        [makeUpdate(1, makeMessage(1, person(42), `${command} original`))],
        [{ update_id: 2, edited_message: makeMessage(1, person(42), `${command} edited`) }],
      ],
      abortChat: async () => assert.fail("a command edit must not abort the active turn"),
    });
    await h.service.start();
    await waitFor(() => h.config.persistOffsetCalls() === 2);
    assert.equal(h.turnMock.startCalls(), 1);
    assert.equal(h.service.queueSize, 0);
    assert.equal(
      h.api.sentMessages.filter(
        ({ text }) =>
          text === "This command edit was not sent because the original message is not queued.",
      ).length,
      1,
    );
    assert.deepEqual(
      h.turnMock.startedParams().map(({ content }) => content),
      ["original"],
    );
    h.service.stop();
    h.turnMock.completePendingTurn();
  });
}

// Bot UX Phase 6: approvals are answered in Aiden (the Mac or a paired phone),
// never from Telegram. A reply that reads like an answer is just a message to
// the Bot, and an approval-shaped button press does nothing.
test("Telegram never answers an approval: 'Allow' is a message and an approval button does nothing", async () => {
  const owner = person(42, "owner");
  const admitted: import("./bot-reply-outbox.js").TelegramBotMessage[] = [];
  const h = harness({
    enabled: true,
    allowedUserId: 42,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    batches: [
      [
        makeUpdate(7, makeMessage(10, owner, "Allow")),
        {
          update_id: 8,
          callback_query: {
            id: "approval-press",
            from: owner,
            message: makeMessage(11, BOT, "Send the note?"),
            data: "approval:wait-61:allow",
          },
        },
      ],
    ],
    autoStop: false,
    botIngress: {
      admit: async (message) => {
        admitted.push(message);
        return { requestId: `tg:bot-a:${message.messageId}:0:1`, deduped: false };
      },
    },
  });
  try {
    await h.service.start();
    await waitFor(() => h.api.answerCallbackQueryCalls() > 0 && admitted.length === 1);
    assert.deepEqual(
      admitted.map((message) => message.text),
      ["Allow"],
      "the reply reaches the Bot as its own words, and the button press admits nothing",
    );
    assert.equal(h.turnMock.startCalls(), 0);
  } finally {
    h.service.stop();
  }
});

// ---------------------------------------------------------------------------
// Issue #534: Durable Bot session routing for commands, callbacks & controls
// ---------------------------------------------------------------------------

test("Bot-bound /queue, /continue, expanded prompt templates, and tgbtn: callbacks admit through botIngress and never start a legacy turn", async () => {
  const owner = person(42, "owner");
  const buttonStore = createTelegramButtonStore(() => 0);
  const scope = {
    profile: "work",
    chatId: durableBinding.chatId,
    ownerUserId: owner.id,
    bindingKey: telegramBotBindingKey(durableBinding),
  };
  const buttonA = buttonStore.register(
    { label: "Approve", prompt: "Approve the plan", selectedStyle: "success" },
    scope,
  );
  const buttonB = buttonStore.register(
    { label: "Revise", prompt: "Revise the plan", selectedStyle: "primary" },
    scope,
  );
  buttonStore.bindMessage([buttonA, buttonB], 50);

  const admitted: import("./bot-reply-outbox.js").TelegramBotMessage[] = [];
  let extensionDirectCalls = 0;
  const replyMessage: TelegramMessage = {
    ...makeMessage(50, BOT, "Choose next step:", durableBinding.chatId),
    reply_markup: {
      inline_keyboard: [
        [{ text: "Approve", callback_data: buttonA }],
        [{ text: "Revise", callback_data: buttonB }],
      ],
    },
  };

  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    buttonStore,
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    listPromptCommands: async () => [
      {
        command: "summarize",
        description: "Summarize topic",
        expand: (arg) => `Summarize concisely: ${arg}`,
      },
      {
        command: "pingext",
        description: "Direct extension command",
        handle: async (arg) => {
          extensionDirectCalls += 1;
          return `pong:${arg}`;
        },
      },
    ],
    batches: [
      [
        makeUpdate(1, makeMessage(11, owner, "/queue remember Y")),
        makeUpdate(2, makeMessage(12, owner, "/continue")),
        makeUpdate(3, makeMessage(13, owner, "/continue check step 2")),
        makeUpdate(4, makeMessage(14, owner, "/summarize Q4 notes")),
        makeUpdate(5, makeMessage(15, owner, "/pingext ok")),
        {
          update_id: 6,
          callback_query: { id: "cb-approve", from: owner, message: replyMessage, data: buttonA },
        },
        {
          update_id: 7,
          callback_query: { id: "cb-revise", from: owner, message: replyMessage, data: buttonB },
        },
      ],
    ],
    autoStop: true,
    botIngress: {
      admit: async (message) => {
        admitted.push(message);
        return { requestId: telegramBotRequestId(message), deduped: false };
      },
    },
  });

  await h.service.start();
  await waitFor(() => h.config.persistOffsetCalls() === 7);

  assert.equal(h.turnMock.startCalls(), 0, "legacy dispatchTurn never runs");
  assert.equal(h.turnMock.appendCalls(), 0, "legacy transcript never receives messages");
  assert.equal(h.service.queueSize, 0, "legacy queue stays empty");
  assert.equal(extensionDirectCalls, 1, "direct extension handlers remain direct");
  assert.ok(h.api.sentMessages.some(({ text }) => text === "pong:ok"));

  assert.deepEqual(
    admitted.map((item) => ({
      botId: item.botId,
      text: item.text,
      whenBusy: item.whenBusy,
      requestId: telegramBotRequestId(item),
    })),
    [
      { botId: "bot-a", text: "remember Y", whenBusy: "followUp", requestId: "tg:bot-a:100:0:11" },
      { botId: "bot-a", text: "Continue.", whenBusy: "followUp", requestId: "tg:bot-a:100:0:12" },
      {
        botId: "bot-a",
        text: "check step 2",
        whenBusy: "followUp",
        requestId: "tg:bot-a:100:0:13",
      },
      {
        botId: "bot-a",
        text: "Summarize concisely: Q4 notes",
        whenBusy: "followUp",
        requestId: "tg:bot-a:100:0:14",
      },
      {
        botId: "bot-a",
        text: "Approve the plan",
        whenBusy: "followUp",
        requestId: "tg:bot-a:100:0:cbq:cb-approve",
      },
      {
        botId: "bot-a",
        text: "Revise the plan",
        whenBusy: "followUp",
        requestId: "tg:bot-a:100:0:cbq:cb-revise",
      },
    ],
  );
  assert.equal(h.api.editedReplyMarkups.length, 2, "tapped buttons mark selected styles");
});

test("Bot-bound command admission waits before offset persistence and ignores failed acknowledgments or command edits", async () => {
  const owner = person(42, "owner");
  const admitted: string[] = [];
  let releaseGate!: () => void;
  const gate = new Promise<void>((resolve) => {
    releaseGate = resolve;
  });
  const queueUpdate = makeUpdate(1, makeMessage(21, owner, "/queue follow-up once"));

  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    listPromptCommands: async () => [
      { command: "summarize", description: "Summarize", expand: (arg) => `Summary: ${arg}` },
    ],
    batches: [
      [queueUpdate],
      [
        queueUpdate,
        { update_id: 2, edited_message: makeMessage(21, owner, "/queue edited follow-up") },
        { update_id: 3, edited_message: makeMessage(22, owner, "/summarize edited template") },
      ],
    ],
    autoStop: false,
    delayAfterFirstBatch: true,
    botIngress: {
      admit: async (message) => {
        const deduped = admitted.length > 0;
        admitted.push(telegramBotRequestId(message));
        if (!deduped) await gate;
        return { requestId: telegramBotRequestId(message), deduped };
      },
    },
  });

  const realSend = h.api.sendMessage;
  h.api.sendMessage = async (params) => {
    if (params.text === "Follow-up accepted.") {
      throw new Error("acknowledgment transport dropped");
    }
    return realSend(params);
  };

  try {
    await h.service.start();
    await waitFor(() => admitted.length === 1);
    assert.equal(h.config.persistOffsetCalls(), 0, "offset waits until /queue is durably admitted");
    releaseGate();
    await waitFor(() => h.config.persistOffsetCalls() === 3);

    assert.deepEqual(
      admitted,
      ["tg:bot-a:100:0:21"],
      "failed acknowledgment and edited commands never re-admit",
    );
    assert.equal(
      h.api.sentMessages.filter(({ text }) =>
        text.startsWith("Edited commands are not sent to this Bot."),
      ).length,
      2,
    );
    assert.equal(h.turnMock.startCalls(), 0);
  } finally {
    releaseGate();
    h.service.stop();
  }
});

test("Bot-bound unsupported operations (/interrupt, /next, /steer, explicit skills, queue item edits) reply explicitly and never fall back to backingChatId", async () => {
  const owner = person(42, "owner");
  const admitted: unknown[] = [];
  let legacyAborts = 0;
  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    existingChats: [
      { id: durableBinding.backingChatId, workspaceId: "bot-home-a", botId: "bot-a" },
    ],
    abortChat: async () => {
      legacyAborts += 1;
    },
    listPromptCommands: async () => [
      {
        command: "review",
        description: "Review patch",
        skillInvocation: { workspaceId: "bot-home-a", invocationId: "skill:review" },
      },
    ],
    batches: [
      [
        makeUpdate(1, makeMessage(31, owner, "/interrupt urgent replacement")),
        makeUpdate(2, makeMessage(32, owner, "/next")),
        makeUpdate(3, makeMessage(33, owner, "/steer shorter please")),
        makeUpdate(4, makeMessage(34, owner, "/review src/index.ts")),
        {
          update_id: 5,
          callback_query: {
            id: "cb-next",
            from: owner,
            message: makeMessage(35, BOT, "menu"),
            data: "turn:next",
          },
        },
        {
          update_id: 6,
          callback_query: {
            id: "cb-q-clear",
            from: owner,
            message: makeMessage(36, BOT, "queue"),
            data: "queue:clear:yes",
          },
        },
      ],
    ],
    autoStop: true,
    botIngress: {
      admit: async (message) => {
        admitted.push(message);
        return { requestId: telegramBotRequestId(message), deduped: false };
      },
    },
  });

  await h.service.start();
  await waitFor(() => h.config.persistOffsetCalls() === 6);

  assert.deepEqual(admitted, [], "unsupported commands are not misrouted as plain prompts");
  assert.equal(h.turnMock.startCalls(), 0, "legacy turn never started");
  assert.equal(h.turnMock.appendCalls(), 0, "legacy backingChatId never touched");
  assert.equal(legacyAborts, 0, "legacy abortChat never called");

  const texts = h.api.sentMessages.map(({ text }) => text);
  assert.ok(
    texts.some((text) => text.includes("Interrupt is unavailable on Bot-bound Telegram chats")),
  );
  assert.ok(
    texts.some((text) => text.includes("/next is unavailable on Bot-bound Telegram chats")),
  );
  assert.ok(
    texts.some((text) => text.includes("Steering is unavailable on Bot-bound Telegram chats")),
  );
  assert.ok(
    texts.some((text) => text.includes("/review is unavailable on Bot-bound Telegram chats")),
  );
  assert.ok(texts.some((text) => text.includes("Next is unavailable on Bot-bound Telegram chats")));
  assert.ok(
    h.api.callbackAnswers.some(
      ({ id, text }) => id === "cb-q-clear" && text?.includes("unavailable"),
    ),
  );
});

test("Bot-bound tgbtn: callback retries transient failures without losing the button, recovers across restart, and fails closed on stale or rebound routes", async () => {
  const dir = await mkdtemp(join(tmpdir(), "aiden-tg-btn-durable-"));
  const buttonsFile = join(dir, "buttons.json");
  const outboxFile = join(dir, "outbox.json");
  const owner = person(42, "owner");

  try {
    // Part 1: Transient admission failure retries via poll loop without consuming the button,
    // and post-acceptance UI errors do not fail or replay.
    const transientStore = createTelegramButtonStore(() => 100);
    const scope = {
      profile: "work",
      chatId: durableBinding.chatId,
      ownerUserId: owner.id,
      bindingKey: telegramBotBindingKey(durableBinding),
    };
    const transientBtn = transientStore.register(
      { label: "Deploy", prompt: "Deploy build" },
      scope,
    );
    transientStore.bindMessage([transientBtn], 60);
    const otherThreadBtn = transientStore.register(
      { label: "WrongThread", prompt: "Must not run" },
      {
        ...scope,
        threadId: 99,
      },
    );
    transientStore.bindMessage([otherThreadBtn], 60);

    const callbackMsg: TelegramMessage = {
      ...makeMessage(60, BOT, "Ready?", durableBinding.chatId),
      reply_markup: { inline_keyboard: [[{ text: "Deploy", callback_data: transientBtn }]] },
    };
    const tapUpdate: TelegramUpdate = {
      update_id: 10,
      callback_query: { id: "cb-deploy-1", from: owner, message: callbackMsg, data: transientBtn },
    };
    const secondTapUpdate: TelegramUpdate = {
      update_id: 11,
      callback_query: { id: "cb-deploy-2", from: owner, message: callbackMsg, data: transientBtn },
    };
    const wrongScopeUpdate: TelegramUpdate = {
      update_id: 12,
      callback_query: {
        id: "cb-wrong-thread",
        from: owner,
        message: callbackMsg,
        data: otherThreadBtn,
      },
    };
    const unknownBtnUpdate: TelegramUpdate = {
      update_id: 13,
      callback_query: {
        id: "cb-unknown",
        from: owner,
        message: callbackMsg,
        data: "tgbtn:unknown",
      },
    };

    let attempts = 0;
    const h1 = harness({
      enabled: true,
      allowedUserId: owner.id,
      profile: "work",
      buttonStore: transientStore,
      resolveBotBinding: async () => durableBinding,
      batches: [[tapUpdate], [tapUpdate, secondTapUpdate, wrongScopeUpdate, unknownBtnUpdate]],
      autoStop: true,
      botIngress: {
        admit: async (message) => {
          attempts += 1;
          if (attempts === 1) throw new Error("Bots are open in another Aiden window.");
          return { requestId: telegramBotRequestId(message), deduped: false };
        },
      },
    });
    h1.api.editMessageReplyMarkup = async () => {
      throw new Error("Telegram markup edit failed after acceptance");
    };

    await h1.service.start();
    await waitFor(() => h1.config.persistOffsetCalls() === 4);

    assert.equal(
      attempts,
      2,
      "transient failure retried once and succeeded; consumed/invalid buttons never reached admit",
    );
    assert.deepEqual(h1.sleepMock.lastArgs(), [3_000]);
    assert.equal(h1.turnMock.startCalls(), 0);
    assert.deepEqual(
      h1.api.callbackAnswers
        .filter(({ text }) => text === "This action has expired.")
        .map(({ id }) => id),
      ["cb-deploy-2", "cb-wrong-thread", "cb-unknown"],
    );

    // Part 2: Crash/restart after session.send accepted the callback prompt but before outbox row persisted.
    let sessionSends = 0;
    const deliveredReplies: TelegramBotReply[] = [];
    const sessionStub = {
      send: async () => {
        sessionSends += 1;
        if (sessionSends === 1) mkdirSync(outboxFile);
        return { submissionId: "501", deduped: sessionSends > 1 };
      },
      awaitReply: async () => ({ kind: "completed" as const, text: "Deployed cleanly." }),
    };

    const storeBeforeCrash = createTelegramButtonStore(() => 200, { file: buttonsFile });
    const durableToken = storeBeforeCrash.register(
      { label: "Ship", prompt: "Ship release" },
      scope,
    );
    storeBeforeCrash.bindMessage([durableToken], 70);
    await storeBeforeCrash.flush();

    const crashMsg = makeMessage(70, BOT, "Ship?", durableBinding.chatId);
    const crashTap: TelegramUpdate = {
      update_id: 20,
      callback_query: {
        id: "cb-crash-recover",
        from: owner,
        message: crashMsg,
        data: durableToken,
      },
    };

    const ingress1 = createTelegramBotIngress({
      file: outboxFile,
      session: sessionStub,
      deliver: async (reply) => void deliveredReplies.push(reply),
    });
    const run1 = harness({
      enabled: true,
      allowedUserId: owner.id,
      profile: "work",
      buttonStore: storeBeforeCrash,
      resolveBotBinding: async () => durableBinding,
      batches: [[crashTap]],
      autoStop: false,
      botIngress: ingress1,
    });
    await run1.service.start();
    await waitFor(() => sessionSends === 1 && run1.logs.errors.length === 1);
    assert.equal(
      run1.config.persistOffsetCalls(),
      0,
      "unrecorded outbox failure holds offset before crash",
    );
    run1.service.stop();
    ingress1.stop();

    // Recover outbox storage and restart with a brand-new buttonStore reading buttons.json.
    rmSync(outboxFile, { recursive: true, force: true });
    const storeAfterRestart = createTelegramButtonStore(() => 205, { file: buttonsFile });
    const ingress2 = createTelegramBotIngress({
      file: outboxFile,
      session: sessionStub,
      deliver: async (reply) => void deliveredReplies.push(reply),
    });
    const run2 = harness({
      enabled: true,
      allowedUserId: owner.id,
      profile: "work",
      buttonStore: storeAfterRestart,
      resolveBotBinding: async () => durableBinding,
      batches: [[crashTap]],
      autoStop: true,
      botIngress: ingress2,
    });
    await run2.service.start();
    await waitFor(() => deliveredReplies.length === 1 && run2.config.persistOffsetCalls() === 1);
    await ingress2.idle();
    ingress2.stop();

    assert.equal(
      sessionSends,
      2,
      "replayed callback deduplicated in session and wrote missing outbox row",
    );
    assert.deepEqual(deliveredReplies, [
      { chatId: durableBinding.chatId, ownerUserId: owner.id, text: "Deployed cleanly." },
    ]);

    // Rebinding the route rejects any remaining button registered for the previous Bot.
    const storeRebound = createTelegramButtonStore(() => 300, { file: buttonsFile });
    const oldBotToken = storeRebound.register({ label: "OldBot", prompt: "Old prompt" }, scope);
    storeRebound.bindMessage([oldBotToken], 80);
    await storeRebound.flush();
    let reboundAdmissions = 0;
    const run3 = harness({
      enabled: true,
      allowedUserId: owner.id,
      profile: "work",
      buttonStore: storeRebound,
      resolveBotBinding: async () => ({
        ...durableBinding,
        botId: "bot-b",
        backingChatId: "telegram-work-bot-b",
      }),
      batches: [
        [
          {
            update_id: 30,
            callback_query: {
              id: "cb-rebound",
              from: owner,
              message: makeMessage(80, BOT, "Old?", durableBinding.chatId),
              data: oldBotToken,
            },
          },
        ],
      ],
      autoStop: true,
      botIngress: {
        admit: async () => {
          reboundAdmissions += 1;
          return { requestId: "never", deduped: false };
        },
      },
    });
    await run3.service.start();
    await waitFor(() => run3.config.persistOffsetCalls() === 1);
    assert.equal(reboundAdmissions, 0, "button scoped to bot-a never fires against rebound bot-b");
    assert.ok(
      run3.api.callbackAnswers.some(
        ({ id, text }) => id === "cb-rebound" && text === "This action has expired.",
      ),
    );
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("Bot-bound /stop, /abort, /cancel, /status, /queue and /help reflect durable session state and fence Stop against successor turns", async () => {
  const owner = person(42, "owner");
  let currentState: import("../bot-runtime/bot-session-service.js").BotSessionState = {
    kind: "running",
    submissionId: "101",
  };
  const stopCalls: Array<{ botId: string; expectedSubmissionId?: string }> = [];
  const intentLog: string[] = [];
  const intents = createBotTurnIntents();
  intents.onIntent((botId, intent) => intentLog.push(`${botId}:${intent}`));

  let legacyAbortCalls = 0;
  const stopUpdate = makeUpdate(2, makeMessage(202, owner, "/stop"));
  const buttonStore = createTelegramButtonStore(() => 0);
  let firstStop = true;

  const hClean = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    buttonStore,
    resolveBotBinding: async () => durableBinding,
    workspaces: [{ id: "work", name: "Work", folderPath: "/work" }],
    abortChat: async () => {
      legacyAbortCalls += 1;
    },
    botIngress: {
      admit: async (message) => ({ requestId: telegramBotRequestId(message), deduped: false }),
    },
    botSession: {
      state: async () => currentState,
      stop: async (botId, options) =>
        stopWithIntents(intents, botId, async () => {
          stopCalls.push({
            botId,
            ...(options?.expectedSubmissionId
              ? { expectedSubmissionId: options.expectedSubmissionId }
              : {}),
          });
          if (firstStop) {
            firstStop = false;
            // Submission 101 finishes/stops, successor 102 starts, and this call throws transiently so Telegram redelivers stopUpdate!
            currentState = { kind: "running", submissionId: "102" };
            throw new Error("transient IPC timeout after 101 ended");
          }
          if (
            currentState.kind === "running" &&
            (!options?.expectedSubmissionId ||
              currentState.submissionId === options.expectedSubmissionId)
          ) {
            currentState = { kind: "idle" };
          }
          return currentState;
        }),
    },
    batches: [
      [makeUpdate(1, makeMessage(201, owner, "/status"))],
      [stopUpdate],
      [stopUpdate],
      [
        {
          update_id: 3,
          callback_query: {
            id: "cb-stale-stop",
            from: owner,
            message: makeMessage(203, BOT, "status"),
            data: "turn:stop:101",
          },
        },
        makeUpdate(4, makeMessage(204, owner, "/abort")),
        makeUpdate(5, makeMessage(205, owner, "/queue")),
        makeUpdate(6, makeMessage(206, owner, "/help")),
      ],
    ],
    autoStop: true,
    delayAfterFirstBatch: true,
  });

  await hClean.service.start();
  await waitFor(() => hClean.config.persistOffsetCalls() === 6);

  assert.equal(legacyAbortCalls, 0, "legacy abortChat(backingChatId) is never called");
  assert.deepEqual(
    stopCalls,
    [
      { botId: "bot-a", expectedSubmissionId: "101" },
      { botId: "bot-a", expectedSubmissionId: "102" },
    ],
    "replayed /stop for 101 and stale turn:stop:101 button both spared successor 102; only fresh /abort stopped 102",
  );
  assert.deepEqual(intentLog, ["bot-a:stopping", "bot-a:stopCancelled", "bot-a:stopping"]);
  assert.equal(currentState.kind, "idle");

  const statusMsg = hClean.api.sentMessages.find(({ text }) =>
    text.includes("<b>Status:</b> working"),
  );
  assert.ok(statusMsg, "bound /status reflects live durable running state");
  assert.match(statusMsg.text, /<b>Queue:<\/b> managed in Bot session/u);
  const statusCallbacks =
    statusMsg.replyMarkup?.inline_keyboard.flat().map((b) => b.callback_data) ?? [];
  assert.ok(statusCallbacks.includes("turn:stop:101"));

  assert.ok(
    hClean.api.sentMessages.some(({ text }) => text === "That Bot reply already finished."),
    "replayed /stop and stale button report that the targeted reply already finished",
  );
  assert.ok(
    hClean.api.sentMessages.some(
      ({ text }) =>
        text === "🛑 Stopped the Bot's active reply and withdrew any queued follow-ups.",
    ),
    "/abort reports truthful durable Stop behavior (withdraws queued follow-ups)",
  );
  assert.ok(
    hClean.api.sentMessages.some(({ text }) => text.includes("<b>⏳ Bot follow-ups</b>")),
    "bound /queue explains durable follow-ups instead of showing an empty legacy queue",
  );
  assert.ok(
    hClean.api.sentMessages.some(({ text }) =>
      text.includes("Unavailable on durable Bot chats: /interrupt, /next"),
    ),
    "bound /help documents durable Bot commands and unavailable commands accurately",
  );
});

test("Bot-bound /queue and tgbtn: share the Bot's real durable conversation history with earlier plain messages", async () => {
  const dir = await mkdtemp(join(tmpdir(), "aiden-tg-real-history-"));
  const owner = person(42, "owner");
  const seenPrompts: string[][] = [];
  const faux = createFauxModels([
    (context) => {
      seenPrompts.push(
        context.messages.filter((m) => m.role === "user").map((m) => JSON.stringify(m.content)),
      );
      return fauxAssistantMessage("Noted: marigold.");
    },
    (context) => {
      seenPrompts.push(
        context.messages.filter((m) => m.role === "user").map((m) => JSON.stringify(m.content)),
      );
      return fauxAssistantMessage("The code word is marigold.");
    },
    (context) => {
      seenPrompts.push(
        context.messages.filter((m) => m.role === "user").map((m) => JSON.stringify(m.content)),
      );
      return fauxAssistantMessage("Confirmed marigold from button.");
    },
  ]);

  const ingressRef: { current?: ReturnType<typeof createTelegramBotIngress> } = {};
  const session = await createBotSessionService({
    profileDir: dir,
    models: faux.models,
    extension: recordingDeps(),
    resolveModel: async () => FAUX_MODEL_REF,
    knownBotIds: async () => new Set(["bot-a"]),
    onStateChange: (botId, state) => ingressRef.current?.botStateChanged(botId, state),
  });
  const outboxDelivered: string[] = [];
  const ingress = createTelegramBotIngress({
    file: join(dir, "outbox.json"),
    session,
    deliver: async (reply) => void outboxDelivered.push(reply.text),
  });
  ingressRef.current = ingress;
  const buttonStore = createTelegramButtonStore(() => 10);
  const confirmBtn = buttonStore.register(
    { label: "Confirm", prompt: "Confirm the code word again" },
    {
      profile: "work",
      chatId: durableBinding.chatId,
      ownerUserId: owner.id,
      bindingKey: telegramBotBindingKey(durableBinding),
    },
  );
  buttonStore.bindMessage([confirmBtn], 99);

  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    buttonStore,
    resolveBotBinding: async () => durableBinding,
    botIngress: ingress,
    botSession: session,
    batches: [
      [makeUpdate(1, makeMessage(10, owner, "Remember the code word is marigold."))],
      [makeUpdate(2, makeMessage(11, owner, "/queue What was the code word?"))],
      [
        {
          update_id: 3,
          callback_query: {
            id: "cb-history-1",
            from: owner,
            message: makeMessage(99, BOT, "Confirm?", durableBinding.chatId),
            data: confirmBtn,
          },
        },
      ],
    ],
    autoStop: true,
    delayAfterFirstBatch: true,
  });

  try {
    await h.service.start();
    await waitFor(() => outboxDelivered.length === 3, 5_000);
    await ingress.idle();

    assert.equal(h.turnMock.startCalls(), 0, "zero legacy backing-chat turns");
    assert.equal(h.turnMock.appendCalls(), 0, "zero legacy backing-chat messages");
    assert.deepEqual(outboxDelivered, [
      "Noted: marigold.",
      "The code word is marigold.",
      "Confirmed marigold from button.",
    ]);
    assert.equal(seenPrompts.length, 3);
    assert.ok(
      seenPrompts[1]!.some((entry) => entry.includes("marigold")),
      "/queue turn sees earlier plain Bot message",
    );
    assert.ok(
      seenPrompts[2]!.some((entry) => entry.includes("What was the code word?")),
      "tgbtn: turn sees earlier /queue turn",
    );
  } finally {
    h.service.stop();
    ingress.stop();
    await session.shutdown();
    await rm(dir, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// Issue #535: Bot-bound Telegram media-group / album retry & recovery
// ---------------------------------------------------------------------------

function makePhotoAlbumMessage(
  messageId: number,
  from: TelegramUser,
  mediaGroupId: string,
  fileId: string,
  caption?: string,
  chatId = 100,
  threadId?: number,
): TelegramMessage {
  return {
    message_id: messageId,
    from,
    chat: { id: chatId, type: "private" },
    ...(threadId !== undefined ? { message_thread_id: threadId } : {}),
    media_group_id: mediaGroupId,
    photo: [
      { file_id: fileId, file_unique_id: `u-${fileId}`, width: 640, height: 480, file_size: 4 },
    ],
    date: 0,
    ...(caption !== undefined ? { caption } : {}),
  };
}

function createManualTimers() {
  const timers: Array<{ callback: () => void; ms: number; cancelled: boolean }> = [];
  return {
    scheduleTimer(callback: () => void, ms: number) {
      const entry = { callback, ms, cancelled: false };
      timers.push(entry);
      return {
        cancel() {
          entry.cancelled = true;
        },
      };
    },
    pendingCount: () => timers.filter((t) => !t.cancelled).length,
    flushNext() {
      const next = timers.find((t) => !t.cancelled);
      if (!next) return false;
      next.cancelled = true;
      next.callback();
      return true;
    },
  };
}

test("Bot-bound two-photo album retries transient admission failure without re-downloading, preserving both images, caption and identity", async () => {
  const owner = person(42, "owner");
  const manualTimers = createManualTimers();
  const threadBinding = { ...durableBinding, threadId: 7 };
  const attempts: import("./bot-reply-outbox.js").TelegramBotMessage[] = [];

  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => threadBinding,
    scheduleTimer: manualTimers.scheduleTimer,
    batches: [
      [
        // Caption on the second item verifies no "Please review the attached file." prefix leaks in.
        makeUpdate(
          1,
          makePhotoAlbumMessage(501, owner, "album-trip", "photo-a", undefined, 100, 7),
        ),
        makeUpdate(
          2,
          makePhotoAlbumMessage(502, owner, "album-trip", "photo-b", "Trip receipts", 100, 7),
        ),
      ],
    ],
    autoStop: false,
    botIngress: {
      admit: async (message) => {
        attempts.push(message);
        if (attempts.length === 1) {
          throw new Error("Bot runtime is still starting.");
        }
        return { requestId: telegramBotRequestId(message), deduped: false };
      },
    },
  });

  try {
    await h.service.start();
    await waitFor(() => h.config.persistOffsetCalls() === 2);
    assert.equal(
      manualTimers.pendingCount(),
      1,
      "one debounced timer remains after coalescing two album photos",
    );
    assert.equal(h.api.downloadFileCalls(), 2, "each photo downloaded once while buffering");

    assert.equal(manualTimers.flushNext(), true);
    await waitFor(() => attempts.length === 2 && h.api.sendChatActionCalls() === 1);

    assert.equal(
      h.api.downloadFileCalls(),
      2,
      "retries reuse frozen attachments without re-downloading",
    );
    assert.deepEqual(h.sleepMock.lastArgs(), [3_000], "first retry backs off 3s");
    assert.equal(h.turnMock.startCalls(), 0, "no legacy dispatch");
    assert.equal(
      h.api.sentMessages.length,
      0,
      "no user-facing error sent on recovered transient failure",
    );

    const finalMsg = attempts[1]!;
    assert.equal(finalMsg.botId, "bot-a");
    assert.equal(finalMsg.chatId, 100);
    assert.equal(finalMsg.threadId, 7);
    assert.equal(
      finalMsg.messageId,
      501,
      "original first album message ID is retained for deduplication",
    );
    assert.equal(finalMsg.text, "Trip receipts");
    assert.equal(finalMsg.attachments?.length, 2);
    assert.notEqual(finalMsg.attachments?.[0]?.data, finalMsg.attachments?.[1]?.data);
  } finally {
    h.service.stop();
  }
});

test("Bot-bound album retry exhaustion reports one error after five attempts, accounts for capacity while pending, and keeps polling", async () => {
  const owner = person(42, "owner");
  const manualTimers = createManualTimers();
  let albumAttempts = 0;
  const plainAdmitted: string[] = [];

  const sleepGates: Array<() => void> = [];
  const recordedSleeps: number[] = [];
  let releaseSecondBatch!: () => void;
  const secondBatchReady = new Promise<void>((resolve) => {
    releaseSecondBatch = resolve;
  });

  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    scheduleTimer: manualTimers.scheduleTimer,
    sleep: async (ms, signal) => {
      recordedSleeps.push(ms);
      await new Promise<void>((resolve, reject) => {
        sleepGates.push(resolve);
        signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
      });
    },
    batches: [
      [
        makeUpdate(1, makePhotoAlbumMessage(601, owner, "album-fail", "photo-1", "Failing album")),
        makeUpdate(2, makePhotoAlbumMessage(602, owner, "album-fail", "photo-2")),
      ],
      Array.from({ length: 20 }, (_, i) =>
        makeUpdate(10 + i, makePhotoAlbumMessage(700 + i, owner, `fill-${i}`, `p-${i}`)),
      ),
      [makeUpdate(40, makeMessage(800, owner, "After exhaustion"))],
    ],
    autoStop: false,
    botIngress: {
      admit: async (message) => {
        if (message.messageId === 601) {
          albumAttempts += 1;
          throw new Error("Temporary disk failure.");
        }
        if (message.messageId === 800) {
          plainAdmitted.push(message.text);
        }
        return { requestId: telegramBotRequestId(message), deduped: false };
      },
    },
  });

  const realGetUpdates = h.api.getUpdates;
  let pollCall = 0;
  h.api.getUpdates = async (offset, timeout, signal) => {
    pollCall += 1;
    if (pollCall === 2) await secondBatchReady;
    return realGetUpdates(offset, timeout, signal);
  };

  try {
    await h.service.start();
    await waitFor(() => h.config.persistOffsetCalls() === 2);
    // Flush album-fail out of mediaGroups and into retryingMediaGroups BEFORE batch 2 arrives!
    assert.equal(manualTimers.flushNext(), true);
    await waitFor(() => albumAttempts === 1 && sleepGates.length === 1);
    assert.equal(
      manualTimers.pendingCount(),
      0,
      "album-fail left mediaGroups and is now in retryingMediaGroups",
    );

    releaseSecondBatch();
    await waitFor(() => h.config.persistOffsetCalls() >= 22);
    assert.equal(
      h.api.sentMessages.filter(({ text }) => text.includes("queue is full")).length,
      1,
      "retryingMediaGroups held slot 1 of 20 so the 20th new buffered album exceeded capacity",
    );

    // Advance remaining 4 attempts until exhaustion.
    while (albumAttempts < 5) {
      if (sleepGates.length > 0) sleepGates.shift()!();
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    await waitFor(
      () =>
        h.api.sentMessages.some(({ text }) => text === "⚠️ Error: Temporary disk failure.") &&
        plainAdmitted.length === 1,
    );

    assert.equal(albumAttempts, 5, "five total attempts before giving up");
    assert.deepEqual(recordedSleeps.slice(0, 4), [3_000, 6_000, 12_000, 24_000]);
    assert.deepEqual(
      h.api.sentMessages.filter(({ text }) => text.startsWith("⚠️ Error:")).map(({ text }) => text),
      ["⚠️ Error: Temporary disk failure."],
      "exactly one error message sent upon exhaustion",
    );
    assert.deepEqual(
      plainAdmitted,
      ["After exhaustion"],
      "polling continues normally after album exhaustion",
    );
  } finally {
    releaseSecondBatch();
    h.service.stop();
  }
});

test("Bot-bound album terminal BotSessionError reports immediately without retries, and stop() during backoff cancels old tasks across restart", async () => {
  const owner = person(42, "owner");
  const terminalTimers = createManualTimers();
  let terminalAttempts = 0;

  const hTerminal = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    scheduleTimer: terminalTimers.scheduleTimer,
    batches: [
      [
        makeUpdate(1, makePhotoAlbumMessage(901, owner, "album-term", "p1", "Needs model")),
        makeUpdate(2, makePhotoAlbumMessage(902, owner, "album-term", "p2")),
      ],
    ],
    autoStop: false,
    botIngress: {
      admit: async () => {
        terminalAttempts += 1;
        throw new BotSessionError("needs_model");
      },
    },
  });

  try {
    await hTerminal.service.start();
    await waitFor(() => hTerminal.config.persistOffsetCalls() === 2);
    terminalTimers.flushNext();
    await waitFor(() => hTerminal.api.sentMessages.length === 1);
    assert.equal(terminalAttempts, 1, "terminal BotSessionError does not retry");
    assert.equal(hTerminal.sleepMock.calls(), 0);
    assert.equal(hTerminal.api.sentMessages[0]?.text, "⚠️ Error: This Bot needs an AI model.");
  } finally {
    hTerminal.service.stop();
  }

  // Stop during backoff, then restart: old retry task must abort cleanly and never admit or send error after restart.
  const cancelTimers = createManualTimers();
  let stopAttempts = 0;
  let abortedSignals = 0;
  let releaseSleep!: () => void;

  const hCancel = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    scheduleTimer: cancelTimers.scheduleTimer,
    sleep: async (_ms, signal) => {
      await new Promise<void>((resolve, reject) => {
        releaseSleep = resolve;
        signal?.addEventListener(
          "abort",
          () => {
            abortedSignals += 1;
            reject(new Error("aborted"));
          },
          { once: true },
        );
      });
    },
    batches: [
      [makeUpdate(1, makePhotoAlbumMessage(910, owner, "album-stop", "p1", "Cancel me"))],
      [],
    ],
    autoStop: false,
    botIngress: {
      admit: async () => {
        stopAttempts += 1;
        throw new Error("Transient lock");
      },
    },
  });

  try {
    await hCancel.service.start();
    await waitFor(() => hCancel.config.persistOffsetCalls() === 1);
    cancelTimers.flushNext();
    await waitFor(() => stopAttempts === 1);

    hCancel.service.stop();
    assert.equal(abortedSignals, 1, "stop() aborts in-flight album backoff immediately");
    releaseSleep?.();

    // Restart service; old task must not wake up or send another attempt/error.
    await hCancel.service.start();
    await waitFor(() => hCancel.api.getMeCalls() === 2);
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(stopAttempts, 1, "cancelled album task never retries after restart");
    assert.equal(hCancel.api.sentMessages.length, 0, "cancelled album task sends no error");
  } finally {
    hCancel.service.stop();
  }
});

test("Bot-bound album with BotReplyAdmittedUnrecordedError keeps retrying past five attempts across generic outbox errors until durable, while unbound albums stay unchanged", async () => {
  const dir = await mkdtemp(join(tmpdir(), "aiden-tg-album-unrecorded-"));
  const outboxFile = join(dir, "outbox.json");
  const owner = person(42, "owner");
  const manualTimers = createManualTimers();
  const delivered: TelegramBotReply[] = [];
  const sessionCalls: Array<{ requestId: string; imageCount: number }> = [];

  const ingress = createTelegramBotIngress({
    file: outboxFile,
    session: {
      send: async (_botId, input) => {
        sessionCalls.push({
          requestId: input.requestId,
          imageCount: input.attachments?.length ?? 0,
        });
        if (sessionCalls.length === 1) mkdirSync(outboxFile);
        return { submissionId: "88", deduped: sessionCalls.length > 1 };
      },
      awaitReply: async () => ({ kind: "completed", text: "Reviewed both receipts." }),
    },
    deliver: async (reply) => void delivered.push(reply),
  });

  let admitAttempts = 0;
  let revalidations = 0;
  const h = harness({
    enabled: true,
    allowedUserId: owner.id,
    profile: "work",
    resolveBotBinding: async () => durableBinding,
    validateBotBinding: async (captured) => {
      revalidations += 1;
      assert.equal(captured.botId, "bot-a");
      return true;
    },
    scheduleTimer: manualTimers.scheduleTimer,
    batches: [
      [
        makeUpdate(1, makePhotoAlbumMessage(950, owner, "album-sticky", "img-1", "Receipts")),
        makeUpdate(2, makePhotoAlbumMessage(951, owner, "album-sticky", "img-2")),
      ],
    ],
    autoStop: false,
    botIngress: {
      admit: async (message) => {
        admitAttempts += 1;
        // Attempts 2..7 fail with a generic read error (EISDIR on outbox read) past the 5-attempt cutoff;
        // attempt 8 clears the broken directory so the reply row can finally persist!
        if (admitAttempts === 8) rmSync(outboxFile, { recursive: true, force: true });
        return ingress.admit(message);
      },
    },
  });

  try {
    await h.service.start();
    await waitFor(() => h.config.persistOffsetCalls() === 2);
    manualTimers.flushNext();
    await waitFor(() => delivered.length === 1, 5_000);
    await ingress.idle();

    assert.equal(
      admitAttempts,
      8,
      "sticky admitted state retries past the 5-attempt cutoff until outbox row is written",
    );
    assert.equal(
      revalidations,
      10,
      "2 inbound updates + 8 admission attempts each revalidate the captured binding",
    );
    assert.deepEqual(
      h.sleepMock.lastArgs(),
      [3_000, 6_000, 12_000, 24_000, 48_000, 60_000, 60_000],
      "exponential backoff caps at 60s",
    );
    assert.equal(h.api.sentMessages.length, 0, "no error sent for an already-accepted album");
    assert.equal(
      sessionCalls.length,
      2,
      "attempt 1 admitted; attempts 2..7 failed reading outbox; attempt 8 deduplicated via tg:bot-a:100:0:950",
    );
    assert.deepEqual(sessionCalls[0], { requestId: "tg:bot-a:100:0:950", imageCount: 2 });
    assert.deepEqual(sessionCalls[1], { requestId: "tg:bot-a:100:0:950", imageCount: 2 });
    assert.deepEqual(delivered, [
      { chatId: 100, ownerUserId: 42, text: "Reviewed both receipts." },
    ]);
  } finally {
    h.service.stop();
    ingress.stop();
    await rm(dir, { recursive: true, force: true });
  }

  // Unbound album queueing remains unchanged.
  const unboundTimers = createManualTimers();
  const hUnbound = harness({
    enabled: true,
    allowedUserId: owner.id,
    scheduleTimer: unboundTimers.scheduleTimer,
    batches: [
      [
        makeUpdate(1, makePhotoAlbumMessage(960, owner, "album-unbound", "u1", "Unbound album")),
        makeUpdate(2, makePhotoAlbumMessage(961, owner, "album-unbound", "u2")),
      ],
    ],
    autoStop: false,
    reply: "Unbound album reply",
  });
  try {
    await hUnbound.service.start();
    await waitFor(() => hUnbound.config.persistOffsetCalls() === 2);
    unboundTimers.flushNext();
    await waitFor(
      () =>
        hUnbound.turnMock.startCalls() === 1 &&
        hUnbound.api.sentMessages.some(({ text }) => text.includes("Unbound album reply")),
    );
    assert.equal(hUnbound.turnMock.startedParams()[0]?.content, "Unbound album");
  } finally {
    hUnbound.service.stop();
  }
});
