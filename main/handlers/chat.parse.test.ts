import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import test from "node:test";
import * as analyticsFeatureReports from "../services/analytics/analytics-feature-reports.js";
import * as analyticsIds from "../services/analytics/analytics-ids.js";
import { analyticsSettled, captureAnalyticsEvents } from "../services/analytics/test-support.js";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { parseParams } from "./chat-params.js";
import { parseChatCreate } from "./chat-create-params.js";
import { parseChatAppend } from "./chat-append-params.js";
import { parseChatFirstMessage } from "./chat-first-message-params.js";
import {
  GRABBED_ELEMENT_SCHEMA_VERSION,
  grabbedElementThumbnailId,
  grabbedElementsRepresentationBytes,
  type GrabbedElementContextV1,
} from "../../renderer/shared/browser-element-grab.js";
import { materializeGrabbedElementDraft } from "../../renderer/lib/browser-element-grab-delivery.js";
import { parseChatCancelOptions, parseChatCancelOrigin } from "../services/chat-cancel.js";
import { ChatTurnAdmission } from "../services/chat-turn-admission.js";
import { subagentsAllowedForGeneration } from "../services/subagents/eligibility.js";
import { createTrustedIpcRegistrar } from "../trusted-ipc-core.js";
import type { llmClient } from "../services/llm-client.js";
import {
  MAX_CHAT_ID_CHARS,
  MAX_MODEL_ID_CHARS,
  MAX_PROVIDER_ID_CHARS,
  MAX_WORKSPACE_ID_CHARS,
} from "../../renderer/shared/chat-message-contract.js";

const base = { chatId: "c1", providerId: "p", model: "m" };

test("registered chat:start forwards foreground delegation and the appended turn to generation", async (t) => {
  const sent = captureAnalyticsEvents(t);
  type Handler = (event: unknown, ...args: unknown[]) => Promise<unknown>;
  const handlers = new Map<string, Handler>();
  const admission = new ChatTurnAdmission();
  const owner = {
    id: 7,
    documentId: "renderer-document-1",
    isDestroyed: () => false,
    send() {},
    onInvalidated: () => () => {},
  };
  const event = { sender: "owning-renderer" };
  const lease = admission.tryBegin("c1", "appended-turn-1", owner.documentId, false);
  assert.ok(lease);
  lease.settleAsyncWork();
  let starts = 0;
  let titles = 0;
  const startedSlider = {
    version: 1,
    stops: [
      { id: "stop_00000001", label: "Other", providerId: "p", model: "other" },
      { id: "stop_00000002", label: "This one", providerId: "p", model: "m" },
      { id: "stop_00000003", label: "Empty" },
    ],
    homeStopId: "stop_00000002",
  };
  const start: typeof llmClient.start = async (streamId, params, generationOwner, options) => {
    starts++;
    assert.equal(streamId, "stream-1");
    assert.equal(generationOwner, owner);
    assert.ok(options, "chat:start must pass main-owned execution options");
    assert.equal(
      subagentsAllowedForGeneration({
        assistantMode: false,
        allowSubagents: options.allowSubagents,
        usageSource: options.usageSource,
        workspaceId: params.workspaceId,
        folderPath: "/workspace",
        permission: "ask",
      }),
      true,
    );
    assert.equal(
      admission.handoff(params.chatId, options.turnId!, generationOwner.documentId, () => {}),
      true,
    );
    assert.ok(options.onTurnAccepted, "accepted turn must be acknowledged to the renderer");
    options.onTurnAccepted();
    // The turn started on the slider's second stop (the same model, no level).
    options.onTurnSettings?.({ agentSlider: startedSlider });
    return true;
  };
  const mocks: Record<string, unknown> = {
    "../platform.js": {
      createTrustedIpc: () =>
        createTrustedIpcRegistrar(
          (name, handler) => {
            handlers.set(name, handler as Handler);
          },
          {
            assertMainWindow: (received) => {
              assert.equal(received, event);
            },
          },
        ),
      ipcMain: { handle: (name: string, handler: Handler) => handlers.set(name, handler) },
    },
    "../services/llm-client.js": { llmClient: { start } },
    "../services/chat-generation-owner.js": {
      chatGenerationOwner: (received: unknown) => {
        assert.equal(received, event);
        return owner;
      },
    },
    "../services/chat-title.js": {
      chatTitleService: {
        startForFirstTurn: () => {
          titles++;
        },
      },
    },
    "../services/config-store.js": {
      configStore: {
        setSettings: async () => {},
        getWorkspace: async () => ({}),
        // Settings were edited after the turn started: the model moved to the
        // first of four stops. The count must still describe the started turn.
        getSettings: async () => ({
          agentSlider: {
            version: 1,
            stops: [
              { id: "stop_00000002", label: "This one", providerId: "p", model: "m" },
              { id: "stop_00000001", label: "Other", providerId: "p", model: "other" },
              { id: "stop_00000003", label: "Empty" },
              { id: "stop_00000004", label: "New" },
            ],
            homeStopId: "stop_00000002",
          },
        }),
      },
    },
    "../services/tool-approval-rules-main.js": { toolApprovalRules: {} },
    "../services/analytics/analytics-feature-reports.js": analyticsFeatureReports,
    "../services/analytics/analytics-ids.js": analyticsIds,
    "../windows/quick-chat-window.js": { assertQuickChatConversationAccess: () => undefined },
  };
  // Bundle the real handler and pure helpers; replace only Electron/service ports.
  // No source rewriting, network, profile reads, or model calls are involved.
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL("./chat.ts", import.meta.url))],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    external: Object.keys(mocks),
  });
  const module = { exports: {} as typeof import("./chat.js") };
  const require = createRequire(import.meta.url);
  new Function("require", "module", "exports", bundle.outputFiles[0]!.text)(
    (name: string) => {
      if (name.startsWith("node:")) return require(name);
      assert.ok(name in mocks, `Unexpected dependency: ${name}`);
      return mocks[name];
    },
    module,
    module.exports,
  );
  module.exports.registerChatGenerationHandlers();
  const handler = handlers.get("chat:start");
  assert.ok(handler);
  try {
    assert.deepEqual(
      await handler(event, "stream-1", { ...base, workspaceId: "workspace-1" }, "appended-turn-1"),
      {
        streamId: "stream-1",
        accepted: true,
        started: true,
      },
    );
    assert.equal(admission.isAdmitted("c1"), false);
    assert.equal(starts, 1);
    assert.equal(titles, 1);
    await assert.rejects(
      handler(event, "stream-1", base, undefined),
      /Invalid chat message turn identifier/u,
    );
    assert.equal(starts, 1);
    await analyticsSettled();
    assert.deepEqual(sent, [
      {
        event: "chat_message_sent",
        props: {
          provider_id: "custom",
          model_id: "custom",
          in_workspace: true,
          thinking: "other",
          origin: "desktop",
          slider_stop: "2",
          slider_stop_count: 3,
        },
      },
    ]);
  } finally {
    lease.release();
  }
});

test("chat cancellation accepts only explicit lifecycle detach or user Stop origins", () => {
  assert.equal(parseChatCancelOrigin("lifecycle"), "lifecycle");
  assert.equal(parseChatCancelOrigin("user_stop"), "user_stop");
  for (const value of [undefined, null, "", "navigation", "renderer_user_stop", 1]) {
    assert.equal(parseChatCancelOrigin(value), null);
  }
  assert.deepEqual(parseChatCancelOptions(undefined), {});
  assert.deepEqual(parseChatCancelOptions({}), {});
  assert.deepEqual(parseChatCancelOptions({ takeBackOnEmpty: false }), {});
  assert.deepEqual(parseChatCancelOptions({ takeBackOnEmpty: true }), { takeBackOnEmpty: true });
  for (const invalid of [null, "yes", 1, [], { takeBackOnEmpty: "true" }, { extra: true }]) {
    assert.equal(parseChatCancelOptions(invalid), null);
  }
});

test("chat lifecycle handling detaches the renderer instead of aborting inference", () => {
  const handler = readFileSync(new URL("./chat.ts", import.meta.url), "utf8");
  const lifecycleStart = handler.indexOf('if (parsedOrigin === "lifecycle")');
  const lifecycleBranch = handler.slice(
    lifecycleStart,
    handler.indexOf("llmClient.cancel", lifecycleStart),
  );
  assert.match(lifecycleBranch, /llmClient\.detachRenderer/u);
  assert.doesNotMatch(lifecycleBranch, /llmClient\.cancel/u);

  const runtime = readFileSync(new URL("../services/llm-client.ts", import.meta.url), "utf8");
  const invalidationStart = runtime.indexOf(
    "initialization.removeOwnerInvalidation = owner.onInvalidated",
  );
  const invalidation = runtime.slice(
    invalidationStart,
    runtime.indexOf("let setup:", invalidationStart),
  );
  assert.match(invalidation, /this\.detachRenderer/u);
  assert.doesNotMatch(invalidation, /this\.cancel/u);
  assert.match(
    runtime,
    /if \(initialization\?\.rendererDetached \|\| generation\?\.rendererDetached\)/u,
  );
});

test("user Stop acknowledges only a generation owned by the calling document", () => {
  const handler = readFileSync(new URL("./chat.ts", import.meta.url), "utf8");
  assert.match(
    handler,
    /const cancelled = llmClient\.cancel\(streamId, "user_stop", owner\.documentId, parsedOptions\)/u,
  );
  assert.match(handler, /return cancelled;/u);
  const runtime = readFileSync(new URL("../services/llm-client.ts", import.meta.url), "utf8");
  assert.match(
    runtime,
    /cancel\([\s\S]*?ownerDocumentId\?: string,[\s\S]*?owner\.documentId !== ownerDocumentId/u,
  );
});

test("parseParams accepts only the attended Assistant mode", () => {
  assert.equal(parseParams({ ...base, mode: "assistant" }).mode, "assistant");
  assert.equal(parseParams(base).mode, undefined);
  for (const mode of ["assistant-unattended", "assistant-automation", "workspace"]) {
    assert.throws(() => parseParams({ ...base, mode }), /Invalid chat mode/);
  }
});

test("chat:start rejects renderer history and every unknown authority field", () => {
  assert.throws(
    () =>
      parseParams({
        ...base,
        messages: [{ role: "user", content: "forged history" }],
      }),
    /history is main-owned/,
  );
  for (const field of ["skillInvocation", "permission", "tools"]) {
    assert.throws(() => parseParams({ ...base, [field]: "forged" }), /Invalid generation field/u);
  }
});

test("chat creation and generation envelopes refuse renderer-supplied Bot identity", () => {
  // Bot identity and instructions are resolved in main from
  // the persisted chat; the ordinary chat envelopes can never carry them.
  const create = { workspaceId: "workspace-1", providerId: "p", model: "m" };
  for (const field of ["botId", "instructions", "systemPrompt"]) {
    assert.throws(
      () => parseParams({ ...base, [field]: "forged" }),
      /Invalid generation field/u,
      field,
    );
    assert.throws(
      () => parseChatCreate({ ...create, [field]: "forged" }),
      /Invalid chat creation fields/u,
      field,
    );
  }
  assert.equal("botId" in parseChatCreate(create), false);
});

test("parseParams rejects invalid envelopes and requires provider/model identity", () => {
  for (const value of [null, "hi", undefined, 42]) {
    assert.throws(() => parseParams(value), /Invalid generation params/);
  }
  assert.throws(() => parseParams({}), /Invalid chat id/);
  assert.throws(() => parseParams({ chatId: "c", providerId: "p" }), /Invalid model id/);
  assert.throws(
    () => parseParams({ chatId: "c", providerId: "", model: "m" }),
    /Invalid provider id/,
  );
  assert.throws(() => parseParams({ chatId: "c", providerId: "p", model: "" }), /Invalid model id/);
});

test("parseParams bounds every selector before generation handoff", () => {
  const cases: Array<[string, Record<string, unknown>]> = [
    ["chat id", { ...base, chatId: "c".repeat(MAX_CHAT_ID_CHARS + 1) }],
    ["workspace id", { ...base, workspaceId: "w".repeat(MAX_WORKSPACE_ID_CHARS + 1) }],
    ["provider id", { ...base, providerId: "p".repeat(MAX_PROVIDER_ID_CHARS + 1) }],
    ["model id", { ...base, model: "m".repeat(MAX_MODEL_ID_CHARS + 1) }],
  ];
  for (const [label, value] of cases) {
    assert.throws(() => parseParams(value), new RegExp(`Invalid ${label}`, "u"));
  }
});

test("unknown start fields produce a constant-size error", () => {
  const hugeKey = "x".repeat(2 * 1024 * 1024);
  assert.throws(
    () => parseParams({ ...base, [hugeKey]: true }),
    (error: unknown) => error instanceof Error && error.message.length < 100,
  );
});

test("start envelope rejects many extra properties without materializing an Object.keys array", () => {
  const manyFields: Record<string, unknown> = {
    chatId: "chat-1",
    providerId: "provider-1",
    model: "model-1",
  };
  for (let index = 0; index < 10_000; index += 1) manyFields[`extra-${index}`] = index;
  assert.throws(
    () => parseParams(manyFields),
    (error: unknown) => error instanceof Error && error.message === "Invalid generation fields.",
  );
  const parserSource = readFileSync(new URL("./chat-params.ts", import.meta.url), "utf8");
  assert.doesNotMatch(parserSource, /Object\.keys/u);
  assert.match(parserSource, /keyCount > ALLOWED_CHAT_START_KEYS\.size/u);
});

test("parseParams accepts only Aiden's bounded generation thinking enum", () => {
  for (const thinkingLevel of ["off", "low", "medium", "high", "xhigh", "max"] as const) {
    assert.equal(parseParams({ ...base, thinkingLevel }).thinkingLevel, thinkingLevel);
  }
  assert.equal(parseParams(base).thinkingLevel, undefined);
  for (const thinkingLevel of ["minimal", "dynamic", "", 1, null]) {
    assert.throws(() => parseParams({ ...base, thinkingLevel }), /Invalid thinking level/u);
  }
});

test("parseParams keeps bounded generation selectors and creates empty authoritative history", () => {
  assert.deepEqual(
    parseParams({
      chatId: "c-1",
      workspaceId: "w-1",
      providerId: "openai",
      model: "gpt-4",
      thinkingLevel: "high",
    }),
    {
      chatId: "c-1",
      workspaceId: "w-1",
      providerId: "openai",
      model: "gpt-4",
      thinkingLevel: "high",
      messages: [],
    },
  );
  assert.deepEqual(parseParams({ ...base, visualize: true }).visualize, true);
  assert.throws(() => parseParams({ ...base, visualize: false }), /Invalid generation fields/);
  for (const inlineVisuals of ["automatic", "on_request", "off"] as const) {
    assert.equal(parseParams({ ...base, inlineVisuals }).inlineVisuals, inlineVisuals);
  }
  assert.equal(parseParams(base).inlineVisuals, undefined);
  assert.throws(
    () => parseParams({ ...base, inlineVisuals: "sometimes" }),
    /Invalid generation fields/,
  );
  assert.throws(() => parseParams({ ...base, inlineVisuals: 1 }), /Invalid generation fields/);
  assert.deepEqual(
    parseParams({ ...base, designView: { selection: ["f1"], viewSize: { w: 900, h: 600 } } })
      .designView,
    {
      selection: ["f1"],
      viewSize: { w: 900, h: 600 },
    },
  );
  assert.equal(parseParams(base).designView, undefined);
  // A canvas view that does not parse is dropped; the message itself still goes.
  for (const designView of [
    { selection: [42] },
    { selection: [], viewSize: { w: -1, h: 600 } },
    "canvas",
    null,
  ]) {
    const parsed = parseParams({ ...base, designView });
    assert.equal(parsed.designView, undefined);
    assert.equal(parsed.chatId, base.chatId);
  }
});

const TINY_PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const TINY_PNG_BYTES = Buffer.byteLength(TINY_PNG_BASE64, "base64");

function validGrabbedElement(
  overrides: Partial<GrabbedElementContextV1> = {},
): GrabbedElementContextV1 {
  const id = overrides.id ?? "grab_1";
  const base: GrabbedElementContextV1 = {
    version: GRABBED_ELEMENT_SCHEMA_VERSION,
    id,
    label: "<HeroBanner />",
    framework: "react",
    componentName: "HeroBanner",
    tagName: "section",
    selector: "main > section.hero",
    htmlSnippet: '<section class="hero"></section>',
    boundingBox: { x: 0, y: 0, width: 320, height: 120 },
    pageUrl: "http://localhost:3000/",
    thumbnailAttachmentId: grabbedElementThumbnailId(id),
    capturedAt: 1_700_000_000_000,
    ...overrides,
  };
  if (base.thumbnailAttachmentId === undefined) delete base.thumbnailAttachmentId;
  return base;
}

test("parseChatAppend validates grabbedElements strictly, clears dangling thumbnails, and counts retained bytes", () => {
  const element = validGrabbedElement();
  const thumbAttachment = {
    id: grabbedElementThumbnailId(element.id),
    name: "HeroBanner.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: TINY_PNG_BYTES,
    data: TINY_PNG_BASE64,
  };

  const withThumb = parseChatAppend(
    "chat-1",
    { role: "user", content: "", attachments: [thumbAttachment], grabbedElements: [element] },
    { turnId: "turn-1" },
  );
  assert.deepEqual(withThumb.grabbedElements, [element]);

  const withoutGrab = parseChatAppend(
    "chat-1",
    { role: "user", content: "", attachments: [thumbAttachment] },
    { turnId: "turn-1" },
  );
  assert.equal(
    withThumb.retainedBytes - withoutGrab.retainedBytes,
    grabbedElementsRepresentationBytes([element]),
  );

  // Dangling thumbnailAttachmentId (no matching image attachment) is cleared cleanly.
  const dangling = parseChatAppend(
    "chat-1",
    { role: "user", content: "Explain this", grabbedElements: [element] },
    { turnId: "turn-2" },
  );
  assert.equal(dangling.grabbedElements?.length, 1);
  assert.equal(dangling.grabbedElements?.[0]?.thumbnailAttachmentId, undefined);

  // Strict append mode rejects extra keys, wrong thumbnail id, duplicates, and >10 items.
  assert.throws(
    () =>
      parseChatAppend(
        "chat-1",
        { role: "user", content: "hi", grabbedElements: [{ ...element, extraKey: true }] },
        { turnId: "turn-3" },
      ),
    /Invalid grabbed element field/u,
  );
  assert.throws(
    () =>
      parseChatAppend(
        "chat-1",
        {
          role: "user",
          content: "hi",
          grabbedElements: [{ ...element, thumbnailAttachmentId: "grab-thumb_other" }],
        },
        { turnId: "turn-4" },
      ),
    /thumbnailAttachmentId/u,
  );
  assert.throws(
    () =>
      parseChatAppend(
        "chat-1",
        { role: "user", content: "hi", grabbedElements: [element, element] },
        { turnId: "turn-5" },
      ),
    /Duplicate grabbed element id/u,
  );
  assert.throws(
    () =>
      parseChatAppend(
        "chat-1",
        {
          role: "user",
          content: "hi",
          grabbedElements: Array.from({ length: 11 }, (_, i) =>
            validGrabbedElement({ id: `el_${i}`, thumbnailAttachmentId: undefined }),
          ),
        },
        { turnId: "turn-6" },
      ),
    /Too many grabbed elements/u,
  );
});

test("parseChatFirstMessage allows empty content when grabbedElements are attached", () => {
  const element = validGrabbedElement({ thumbnailAttachmentId: undefined });
  const parsed = parseChatFirstMessage({
    draftId: "11111111-1111-4111-8111-111111111111",
    workspaceId: "workspace-1",
    turnId: "turn-grab-1",
    message: { role: "user", content: "   ", grabbedElements: [element] },
  });
  assert.deepEqual(parsed.grabbedElements, [element]);

  assert.throws(
    () =>
      parseChatFirstMessage({
        draftId: "11111111-1111-4111-8111-111111111111",
        workspaceId: "workspace-1",
        turnId: "turn-grab-2",
        message: { role: "user", content: "   ", grabbedElements: [] },
      }),
    /Add a message or attachment/u,
  );
});

test("materializeGrabbedElementDraft output passes strict parseChatAppend and parseChatFirstMessage validation", () => {
  const element = validGrabbedElement({ id: "el_draft_wire", thumbnailAttachmentId: undefined });
  const draft = materializeGrabbedElementDraft(
    {
      element,
      thumbnail: { data: TINY_PNG_BASE64, mimeType: "image/png", width: 1, height: 1 },
    },
    [],
    [],
  );
  assert.equal(draft.accepted, true);
  assert.equal(draft.attachments.length, 1);

  const appended = parseChatAppend(
    "chat-1",
    {
      role: "user",
      content: "Tighten padding",
      attachments: draft.attachments,
      grabbedElements: draft.elements,
    },
    { turnId: "turn-draft-wire" },
  );
  assert.equal(appended.attachments?.length, 1);
  assert.equal(appended.grabbedElements?.length, 1);
  assert.equal(
    appended.grabbedElements?.[0]?.thumbnailAttachmentId,
    grabbedElementThumbnailId("el_draft_wire"),
  );

  const first = parseChatFirstMessage({
    draftId: "22222222-2222-4222-8222-222222222222",
    workspaceId: "workspace-1",
    turnId: "turn-draft-first",
    message: {
      role: "user",
      content: "",
      attachments: draft.attachments,
      grabbedElements: draft.elements,
    },
  });
  assert.equal(first.attachments?.length, 1);
  assert.equal(first.grabbedElements?.length, 1);
});
