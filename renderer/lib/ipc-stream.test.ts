import assert from "node:assert/strict";
import test from "node:test";
import {
  attachGenerationStream,
  claimChatHandoff,
  createGenerationStreamBuffer,
  detachHandoffStream,
  startGeneration,
  stopDetachedGeneration,
  pullRequestsApi,
  type StreamCallbacks,
} from "./ipc.js";
import { subagentsApi } from "./ipc-subagents.js";
import { onNotification } from "./ipc-bridge.js";
import {
  detachedLifecycleChatProjection,
  isDetachedLifecycleChatDraining,
  subscribeDetachedTerminalChats,
} from "./chat-terminal-sync.js";
import {
  loadComposerDraft,
  subscribeGuidanceRestore,
  subscribeLateReturnedGuidance,
} from "./composer-draft-store.js";

interface FakeBridge {
  listeners: Map<string, Set<(payload: unknown) => void>>;
  invokes: Array<{ channel: string; args: unknown[] }>;
}

function installFakeBridge(
  options: {
    rejectStart?: boolean;
    startResponse?: { accepted: boolean; started: boolean; error?: string };
    cancelResponse?: boolean;
  } = {},
): {
  bridge: FakeBridge;
  restore: () => void;
} {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "window");
  const bridge: FakeBridge = {
    listeners: new Map(),
    invokes: [],
  };
  const fakeWindow = {
    aidenAPI: {
      ipc: {
        invoke: async (channel: string, ...args: unknown[]) => {
          bridge.invokes.push({ channel, args });
          if (channel === "chat:start" && options.rejectStart) {
            throw new Error("Generation start rejected.");
          }
          if (channel === "chat:cancel") return options.cancelResponse;
          return channel === "chat:start"
            ? {
                streamId: args[0],
                accepted: true,
                started: true,
                ...options.startResponse,
              }
            : undefined;
        },
        onNotification: (channel: string, handler: (payload: unknown) => void) => {
          const handlers = bridge.listeners.get(channel) ?? new Set();
          handlers.add(handler);
          bridge.listeners.set(channel, handlers);
          return () => handlers.delete(handler);
        },
      },
    },
  };
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    writable: true,
    value: fakeWindow,
  });
  return {
    bridge,
    restore: () => {
      if (descriptor) Object.defineProperty(globalThis, "window", descriptor);
      else Reflect.deleteProperty(globalThis, "window");
    },
  };
}

test("revisited Stop targets the exact retained stream and reports main's cancellation result", async () => {
  const { bridge, restore } = installFakeBridge({ cancelResponse: true });
  try {
    assert.equal(await stopDetachedGeneration("stream-revisited"), true);
    assert.deepEqual(bridge.invokes, [
      { channel: "chat:cancel", args: ["stream-revisited", "user_stop"] },
    ]);
  } finally {
    restore();
  }
});

function callbacks(): StreamCallbacks {
  return {
    onDelta: () => undefined,
    onDone: () => undefined,
    onError: () => undefined,
  };
}

function listenerCount(bridge: FakeBridge): number {
  return [...bridge.listeners.values()].reduce((total, listeners) => total + listeners.size, 0);
}

test("lifecycle detachment releases subscriptions and notifies main exactly once", async () => {
  const { bridge, restore } = installFakeBridge();
  try {
    const handle = startGeneration(
      {
        chatId: "chat-1",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-1",
    );
    assert.equal(listenerCount(bridge), 11);
    assert.equal(bridge.listeners.has("chat:subagents"), false);
    for (const listener of bridge.listeners.get("chat:delta") ?? []) {
      listener({
        streamId: handle.streamId,
        delta: "Visible before navigation",
      });
    }

    handle.cancel("lifecycle");
    handle.cancel("lifecycle");
    assert.equal(listenerCount(bridge), 0);
    assert.equal(
      detachedLifecycleChatProjection("chat-1", "workspace-1")?.content,
      "Visible before navigation",
    );
    assert.equal(
      typeof detachedLifecycleChatProjection("chat-1", "workspace-1")?.lastTextDeltaAt,
      "number",
    );
    await Promise.resolve();
    assert.equal(
      bridge.invokes.filter(
        ({ channel, args }) =>
          channel === "chat:cancel" && args[0] === handle.streamId && args[1] === "lifecycle",
      ).length,
      1,
    );
  } finally {
    restore();
  }
});

test("lifecycle detachment carries reasoning, timeline, artifacts and subagents into the detached chat", () => {
  const { bridge, restore } = installFakeBridge();
  try {
    const handle = startGeneration(
      {
        chatId: "chat-projection",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onArtifactEvent: () => undefined, onSubagents: () => undefined },
      "turn-projection",
    );
    const streamId = handle.streamId;
    const emit = (channel: string, payload: unknown) => {
      for (const listener of bridge.listeners.get(channel) ?? []) listener(payload);
    };
    emit("chat:reasoning-delta", { streamId, delta: "Weighing two layouts" });
    emit("chat:timeline", {
      streamId,
      timeline: { version: 3, generationId: streamId, status: "running", startedAt: 1, steps: [] },
    });
    emit("chat:artifact", {
      streamId,
      event: {
        version: 1,
        operation: "present",
        artifact: {
          version: 1,
          kind: "image",
          attachment: {
            id: "att-1",
            name: "preview.png",
            mimeType: "image/png",
            kind: "image",
            size: 1,
            data: "AA==",
          },
        },
      },
    });
    emit("chat:subagents", {
      streamId,
      snapshot: {
        version: 1,
        runId: "run-1",
        groupId: "group-1",
        generationId: streamId,
        childId: "child-1",
        chatId: "chat-projection",
        workspaceId: "workspace-1",
        revision: 1,
        role: "reviewer",
        label: "Review",
        taskPreview: "Review the layout.",
        state: "running",
        activity: "Reading workspace files",
        startedAt: 1_000,
        updatedAt: 2_000,
        modelId: "test-model",
        turns: 1,
        tools: 0,
        tokens: 10,
        warnings: [],
      },
    });

    handle.cancel("lifecycle");
    const projection = detachedLifecycleChatProjection("chat-projection", "workspace-1");
    assert.equal(projection?.reasoning, "Weighing two layouts");
    assert.equal(projection?.timeline?.generationId, streamId);
    assert.deepEqual(
      projection?.artifacts.map((artifact) => artifact.kind),
      ["image"],
    );
    assert.deepEqual(
      projection?.subagents.map((snapshot) => snapshot.runId),
      ["run-1"],
    );
  } finally {
    restore();
  }
});

test("generation exposes a non-rejecting authoritative start result", async () => {
  const accepted = installFakeBridge();
  try {
    const handle = startGeneration(
      {
        chatId: "chat-accepted",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-accepted",
    );
    assert.deepEqual(await handle.started, { ok: true });
    handle.cancel("lifecycle");
  } finally {
    accepted.restore();
  }

  const rejected = installFakeBridge({ rejectStart: true });
  try {
    const handle = startGeneration(
      {
        chatId: "chat-rejected-result",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-rejected-result",
    );
    const result = await handle.started;
    assert.equal(result.ok, false);
    if (!result.ok) assert.match(result.error.message, /start rejected/iu);
  } finally {
    rejected.restore();
  }

  const unaccepted = installFakeBridge({ startResponse: { accepted: false, started: false } });
  const errors: string[] = [];
  try {
    const handle = startGeneration(
      {
        chatId: "chat-unaccepted",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onError: (message) => errors.push(message) },
      "turn-unaccepted",
    );
    const result = await handle.started;
    assert.equal(result.ok, false);
    // Nothing will stream for a turn main never took, so no listeners stay attached.
    assert.equal(listenerCount(unaccepted.bridge), 0);
    assert.deepEqual(errors, []);
  } finally {
    unaccepted.restore();
  }
});

test("a post-handoff setup failure reports the error but keeps the committed send accepted", async () => {
  const failure = installFakeBridge({
    startResponse: {
      accepted: true,
      started: false,
      error: "Provider setup failed.",
    },
  });
  const errors: string[] = [];
  try {
    const handle = startGeneration(
      {
        chatId: "chat-accepted-failure",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onError: (message) => errors.push(message) },
      "turn-accepted-failure",
    );
    assert.deepEqual(await handle.started, { ok: true });
    assert.deepEqual(errors, ["Provider setup failed."]);
    assert.equal(listenerCount(failure.bridge), 0);
  } finally {
    failure.restore();
  }
});

test("subagent management sends no renderer-constructed authority tuple", async () => {
  const { bridge, restore } = installFakeBridge();
  try {
    await assert.rejects(
      subagentsApi.stop("chat-1", "run-1"),
      /invalid subagent control response/u,
    );
    const request = bridge.invokes.find(({ channel }) => channel === "subagents:manage");
    assert.deepEqual(request, {
      channel: "subagents:manage",
      args: ["chat-1", { version: 2, action: "stop", runId: "run-1" }],
    });
    assert.doesNotMatch(JSON.stringify(request), /authorityRevision|ownerDocumentId|workspaceId/u);
  } finally {
    restore();
  }
});

test("user Stop retains terminal delivery before releasing subscriptions", () => {
  const { bridge, restore } = installFakeBridge();
  try {
    const handle = startGeneration(
      {
        chatId: "chat-1",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-2",
    );

    handle.cancel("user_stop");
    assert.equal(listenerCount(bridge), 11);
    assert.equal(bridge.listeners.has("chat:subagents"), false);
    for (const handler of bridge.listeners.get("chat:error") ?? []) {
      handler({ streamId: handle.streamId, message: "Stopped" });
    }
    assert.equal(listenerCount(bridge), 0);
  } finally {
    restore();
  }
});

test("overflow retry reset is routed separately from text deltas", () => {
  const { bridge, restore } = installFakeBridge();
  const deltas: string[] = [];
  let resets = 0;
  try {
    const handle = startGeneration(
      {
        chatId: "chat-reset",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      {
        ...callbacks(),
        onDelta: (delta) => deltas.push(delta),
        onReset: () => {
          resets += 1;
        },
      },
      "turn-reset",
    );

    for (const handler of bridge.listeners.get("chat:delta") ?? []) {
      handler({ streamId: "other", delta: "ignored" });
      handler({ streamId: handle.streamId, delta: "failed-attempt" });
      handler({ streamId: handle.streamId, delta: "", reset: true });
      handler({ streamId: handle.streamId, delta: "retry" });
    }

    assert.deepEqual(deltas, ["failed-attempt", "retry"]);
    assert.equal(resets, 1);
    handle.cancel("lifecycle");
  } finally {
    restore();
  }
});

test("live subagent notifications are subscribed only for enabled callbacks", () => {
  const { bridge, restore } = installFakeBridge();
  try {
    const disabled = startGeneration(
      {
        chatId: "chat-disabled",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-disabled",
    );
    assert.equal(bridge.listeners.has("chat:subagents"), false);
    disabled.cancel("lifecycle");

    const enabled = startGeneration(
      {
        chatId: "chat-enabled",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      {
        ...callbacks(),
        onSubagents: () => undefined,
      },
      "turn-enabled",
    );
    assert.equal(bridge.listeners.get("chat:subagents")?.size, 1);
    enabled.cancel("lifecycle");
    assert.equal(bridge.listeners.get("chat:subagents")?.size, 0);
  } finally {
    restore();
  }
});

test("todo notifications are validated and scoped to their owning stream and chat", () => {
  const { bridge, restore } = installFakeBridge();
  const received: unknown[] = [];
  try {
    const disabled = startGeneration(
      {
        chatId: "chat-todo-disabled",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-todo-disabled",
    );
    assert.equal(bridge.listeners.has("chat:todo"), false);
    disabled.cancel("lifecycle");

    const enabled = startGeneration(
      {
        chatId: "chat-todo-enabled",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onTodo: (snapshot) => received.push(snapshot) },
      "turn-todo-enabled",
    );
    const snapshot = {
      version: 1,
      chatId: "chat-todo-enabled",
      availability: "ready",
      tasks: [{ id: 1, subject: "Verify IPC", status: "in_progress" }],
    };
    for (const handler of bridge.listeners.get("chat:todo") ?? []) {
      handler({ streamId: "other-stream", snapshot });
      handler({
        streamId: enabled.streamId,
        snapshot: { ...snapshot, version: 2 },
      });
      handler({
        streamId: enabled.streamId,
        snapshot: { ...snapshot, chatId: "another-chat" },
      });
      handler({ streamId: enabled.streamId, snapshot });
    }
    assert.deepEqual(received, [snapshot]);
    enabled.cancel("lifecycle");
    assert.equal(bridge.listeners.get("chat:todo")?.size, 0);
  } finally {
    restore();
  }
});

test("GUI artifact notifications are validated and scoped to their owning stream", () => {
  const { bridge, restore } = installFakeBridge();
  const received: unknown[] = [];
  try {
    const disabled = startGeneration(
      {
        chatId: "chat-artifact-disabled",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-artifact-disabled",
    );
    assert.equal(bridge.listeners.has("chat:artifact"), false);
    disabled.cancel("lifecycle");

    const enabled = startGeneration(
      {
        chatId: "chat-artifact-enabled",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onArtifactEvent: (event) => received.push(event) },
      "turn-artifact-enabled",
    );
    const artifact = {
      version: 1,
      kind: "image",
      attachment: {
        id: "att-1",
        name: "preview.png",
        mimeType: "image/png",
        kind: "image",
        size: 1,
        data: "AA==",
      },
    };
    const present = { version: 1, operation: "present", artifact };
    const reset = { version: 1, operation: "reset" };
    for (const handler of bridge.listeners.get("chat:artifact") ?? []) {
      handler({ streamId: "other-stream", event: present });
      handler({
        streamId: enabled.streamId,
        event: { ...present, version: 2 },
      });
      handler({ streamId: enabled.streamId, event: present });
      handler({ streamId: enabled.streamId, event: reset });
    }
    assert.deepEqual(received, [present, reset]);
    enabled.cancel("lifecycle");
    assert.equal(bridge.listeners.get("chat:artifact")?.size, 0);
  } finally {
    restore();
  }
});

test("HTML GUI artifact present events are accepted without inline HTML bytes", () => {
  const { bridge, restore } = installFakeBridge();
  const received: unknown[] = [];
  try {
    const enabled = startGeneration(
      {
        chatId: "chat-html-artifact",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onArtifactEvent: (event) => received.push(event) },
      "turn-html-artifact",
    );
    const artifact = {
      version: 1,
      kind: "html",
      id: "html-1",
      title: "Dependencies",
      mimeType: "text/html",
      size: 12,
      mediaId: "media-1",
    };
    const present = { version: 1, operation: "present", artifact };
    const rejected = {
      version: 1,
      operation: "present",
      artifact: {
        ...artifact,
        html: "<script>fetch('https://evil.test')</script>",
      },
    };
    for (const handler of bridge.listeners.get("chat:artifact") ?? []) {
      handler({ streamId: enabled.streamId, event: rejected });
      handler({ streamId: enabled.streamId, event: present });
    }
    assert.deepEqual(received, [present]);
    enabled.cancel("lifecycle");
  } finally {
    restore();
  }
});

test("approval details are forwarded only to their owning stream", () => {
  const { bridge, restore } = installFakeBridge();
  const received: unknown[] = [];
  try {
    const handle = startGeneration(
      {
        chatId: "chat-approval",
        workspaceId: "assistant",
        providerId: "provider-1",
        model: "model-1",
        mode: "assistant",
      },
      {
        ...callbacks(),
        onApproval: (prompt) => received.push(prompt),
      },
      "turn-approval",
    );
    const payload = {
      streamId: handle.streamId,
      approvalId: "approval-1",
      toolCallId: "tool-1",
      toolName: "schedule_task",
      summary: "Create Morning brief",
      details: {
        kind: "assistant-automation",
        action: "create",
        name: "Morning brief",
        prompt: "Summarize updates.",
        cron: "0 9 * * *",
        timezone: "UTC",
        nextRunAt: 1_800_000_000_000,
        notify: true,
        mode: "llm",
        permission: "read-only",
        workspaceId: null,
        workspaceName: null,
        mcpServerIds: [],
        mcpServerNames: [],
        providerId: "local-provider",
        providerName: "Local Provider",
        model: "local-model",
        modelName: "Local Model",
        schedulerEnabled: true,
      },
    };
    for (const handler of bridge.listeners.get("chat:approval") ?? []) {
      handler({ ...payload, streamId: "another-stream" });
      handler(payload);
    }
    assert.deepEqual(received, [
      {
        approvalId: payload.approvalId,
        toolCallId: payload.toolCallId,
        toolName: payload.toolName,
        summary: payload.summary,
        details: payload.details,
      },
    ]);
    handle.cancel("lifecycle");
  } finally {
    restore();
  }
});

for (const [label, options] of [
  ["rejection", { rejectStart: true }],
  ["unaccepted result", { startResponse: { accepted: false, started: false } }],
] as const)
  test(`a lifecycle-detached start ${label} clears through authoritative fallback`, async () => {
    const { bridge, restore } = installFakeBridge(options);
    const fallbacks: string[] = [];
    const unsubscribe = subscribeDetachedTerminalChats(
      (channel, handler) => {
        const handlers = bridge.listeners.get(channel) ?? new Set();
        handlers.add(handler);
        bridge.listeners.set(channel, handlers);
        return () => handlers.delete(handler);
      },
      () => undefined,
      (owner) => {
        fallbacks.push(owner.streamId);
      },
    );
    let visibleErrors = 0;
    try {
      const handle = startGeneration(
        {
          chatId: "chat-rejected",
          workspaceId: "workspace-1",
          providerId: "provider-1",
          model: "model-1",
        },
        {
          ...callbacks(),
          onError: () => {
            visibleErrors += 1;
          },
        },
        "turn-rejected",
      );
      handle.cancel("lifecycle");
      assert.equal(isDetachedLifecycleChatDraining("chat-rejected", "workspace-1"), true);

      await Promise.resolve();
      await Promise.resolve();
      assert.deepEqual(fallbacks, [handle.streamId]);
      assert.equal(isDetachedLifecycleChatDraining("chat-rejected", "workspace-1"), false);
      assert.equal(visibleErrors, 0);
    } finally {
      unsubscribe();
      restore();
    }
  });

test("Stop returns accepted but unread Steer guidance to the mounted composer", () => {
  const { bridge, restore } = installFakeBridge();
  const restored: string[][] = [];
  const unsubscribe = subscribeGuidanceRestore("chat-guidance", (guidance) => {
    restored.push([...guidance]);
  });
  try {
    const handle = startGeneration(
      {
        chatId: "chat-guidance",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-guidance",
    );
    handle.cancel("user_stop");
    for (const handler of bridge.listeners.get("chat:done") ?? []) {
      handler({ streamId: "another-stream", content: "", undeliveredGuidance: ["not mine"] });
      handler({
        streamId: handle.streamId,
        content: "",
        undeliveredGuidance: ["Use the staging database", 42, " "],
      });
    }
    assert.deepEqual(restored, [["Use the staging database"]]);
  } finally {
    unsubscribe();
    restore();
  }
});

test("a detached stream's unread Steer guidance is saved to the chat's draft", async () => {
  const { bridge, restore } = installFakeBridge();
  const values = new Map<string, string>();
  const priorStorage = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      values.set(key, value);
    },
    removeItem: (key: string) => {
      values.delete(key);
    },
  } as Storage;
  const unsubscribe = subscribeDetachedTerminalChats(
    (channel, handler) => {
      const handlers = bridge.listeners.get(channel) ?? new Set();
      handlers.add(handler);
      bridge.listeners.set(channel, handlers);
      return () => handlers.delete(handler);
    },
    () => undefined,
    () => undefined,
  );
  try {
    const handle = startGeneration(
      {
        chatId: "chat-detached-guidance",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      callbacks(),
      "turn-detached-guidance",
    );
    handle.cancel("lifecycle");
    for (const handler of bridge.listeners.get("chat:done") ?? []) {
      handler({
        streamId: handle.streamId,
        content: "",
        undeliveredGuidance: ["Prefer the smaller patch"],
      });
    }
    assert.equal(loadComposerDraft("chat-detached-guidance").text, "Prefer the smaller patch");
  } finally {
    unsubscribe();
    globalThis.localStorage = priorStorage;
    restore();
  }
});

test("guidance returned after the terminal reaches the open composer or the stored draft", () => {
  const values = new Map<string, string>();
  const priorStorage = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      values.set(key, value);
    },
    removeItem: (key: string) => {
      values.delete(key);
    },
  } as Storage;
  const handlers = new Set<(payload: unknown) => void>();
  const unsubscribe = subscribeLateReturnedGuidance((channel, handler) => {
    assert.equal(channel, "chat:guidance-returned");
    handlers.add(handler);
    return () => handlers.delete(handler);
  });
  const restored: string[][] = [];
  const unsubscribeComposer = subscribeGuidanceRestore("chat-open", (guidance) => {
    restored.push([...guidance]);
  });
  try {
    const emit = (payload: unknown) => {
      for (const handler of handlers) handler(payload);
    };
    emit({ chatId: "chat-open", streamId: "s1", undeliveredGuidance: ["Late guidance"] });
    emit({ chatId: "chat-closed", streamId: "s2", undeliveredGuidance: ["Saved for later"] });
    emit({ streamId: "s3", undeliveredGuidance: ["No chat"] });
    assert.deepEqual(restored, [["Late guidance"]]);
    assert.equal(loadComposerDraft("chat-closed").text, "Saved for later");
    assert.equal(loadComposerDraft("chat-open").text, "");
  } finally {
    unsubscribeComposer();
    unsubscribe();
    globalThis.localStorage = priorStorage;
  }
});

test("PR linking sends source in the handler input object", async () => {
  const { bridge, restore } = installFakeBridge();
  try {
    await pullRequestsApi.linkRef(
      "chat-1",
      { host: "github.com", repository: "owner/repo", number: 12 },
      "branch-discovered",
    );
    assert.deepEqual(bridge.invokes, [
      {
        channel: "pullRequests:linkRef",
        args: [
          "chat-1",
          {
            host: "github.com",
            repository: "owner/repo",
            number: 12,
            source: "branch-discovered",
          },
        ],
      },
    ]);
  } finally {
    restore();
  }
});

test("IPC failures reach callers without Electron's remote-method wrapper", async () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "window");
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      aidenAPI: {
        ipc: {
          invoke: async (channel: string) => {
            throw new Error(
              `Error invoking remote method '${channel}': Error: Pull request is no longer linked.`,
            );
          },
          onNotification: () => () => undefined,
        },
      },
    },
  });
  try {
    await assert.rejects(pullRequestsApi.list("chat-1"), (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.equal(error.message, "Pull request is no longer linked.");
      return true;
    });
  } finally {
    if (descriptor) Object.defineProperty(globalThis, "window", descriptor);
    else Reflect.deleteProperty(globalThis, "window");
  }
});

test("approval prompts keep the allow scopes main offered, and drop unknown ones", () => {
  const { bridge, restore } = installFakeBridge();
  const received: unknown[] = [];
  try {
    const generation = startGeneration(
      {
        chatId: "chat-approval",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      { ...callbacks(), onApproval: (prompt) => received.push(prompt) },
      "turn-approval",
    );
    for (const handler of bridge.listeners.get("chat:approval") ?? []) {
      handler({
        streamId: generation.streamId,
        approvalId: "a-1",
        toolCallId: "call-1",
        toolName: "run_command",
        summary: "npm test",
        scopes: ["once", "chat", "forever"],
      });
      handler({
        streamId: generation.streamId,
        approvalId: "a-2",
        toolCallId: "call-2",
        toolName: "edit_file",
        summary: "Edit",
      });
    }
    assert.deepEqual(received, [
      {
        approvalId: "a-1",
        toolCallId: "call-1",
        toolName: "run_command",
        summary: "npm test",
        details: undefined,
        scopes: ["once", "chat"],
      },
      {
        approvalId: "a-2",
        toolCallId: "call-2",
        toolName: "edit_file",
        summary: "Edit",
        details: undefined,
      },
    ]);
    generation.cancel("lifecycle");
  } finally {
    restore();
  }
});

test("createGenerationStreamBuffer + attachGenerationStream replays gap events and preserves projection", async () => {
  const { bridge, restore } = installFakeBridge();
  const deltas: string[] = [];
  const approvals: string[] = [];
  try {
    const buffer = createGenerationStreamBuffer();
    // Simulate main emitting a delta + approval in the IPC gap before attachGenerationStream runs.
    for (const handler of bridge.listeners.get("chat:delta") ?? []) {
      handler({ streamId: "stream-handoff", delta: " gap" });
    }
    for (const handler of bridge.listeners.get("chat:approval") ?? []) {
      handler({
        streamId: "stream-handoff",
        approvalId: "a-gap",
        toolCallId: "tc-gap",
        toolName: "run_command",
        summary: "ls",
      });
    }
    const handle = attachGenerationStream(
      "stream-handoff",
      { chatId: "chat-handoff", workspaceId: "ws-project" },
      { content: "Hello" },
      {
        ...callbacks(),
        onDelta: (delta) => deltas.push(delta),
        onApproval: (prompt) => approvals.push(prompt.approvalId),
      },
      buffer.drain(),
    );
    // Live delta after attach also arrives without duplication.
    for (const handler of bridge.listeners.get("chat:delta") ?? []) {
      handler({ streamId: "stream-handoff", delta: "!" });
    }
    assert.deepEqual(deltas, [" gap", "!"]);
    assert.deepEqual(approvals, ["a-gap"]);

    handle.cancel("lifecycle");
    const detached = detachedLifecycleChatProjection("chat-handoff", "ws-project");
    assert.equal(detached?.content, "Hello gap!");
    assert.deepEqual(bridge.invokes, [
      { channel: "chat:cancel", args: ["stream-handoff", "lifecycle"] },
    ]);
  } finally {
    restore();
  }
});

test("detachHandoffStream and claimChatHandoff forward the expected IPC payloads", async () => {
  const { bridge, restore } = installFakeBridge();
  try {
    await claimChatHandoff({ chatId: "chat-claim-1" });
    detachHandoffStream(
      "stream-unmounted",
      { chatId: "chat-unmounted", workspaceId: "ws-2" },
      { content: "partial" },
    );
    assert.deepEqual(bridge.invokes, [
      { channel: "chat:claimHandoff", args: [{ chatId: "chat-claim-1" }] },
      { channel: "chat:cancel", args: ["stream-unmounted", "lifecycle"] },
    ]);
    assert.equal(detachedLifecycleChatProjection("chat-unmounted", "ws-2")?.content, "partial");
  } finally {
    restore();
  }
});

test("onNotification multiplexes concurrent subscribers per channel onto a single preload listener", () => {
  const { bridge, restore } = installFakeBridge();
  try {
    const receivedA: string[] = [];
    const receivedB: string[] = [];
    const stopA = onNotification<{ text: string }>("subagent:delta", (payload) =>
      receivedA.push(payload.text),
    );
    const stopB = onNotification<{ text: string }>("subagent:delta", (payload) =>
      receivedB.push(payload.text),
    );

    assert.equal(bridge.listeners.get("subagent:delta")?.size, 1);
    for (const handler of bridge.listeners.get("subagent:delta") ?? []) {
      handler({ text: "one" });
    }
    assert.deepEqual(receivedA, ["one"]);
    assert.deepEqual(receivedB, ["one"]);

    stopA();
    stopA();
    assert.equal(bridge.listeners.get("subagent:delta")?.size, 1);
    for (const handler of bridge.listeners.get("subagent:delta") ?? []) {
      handler({ text: "two" });
    }
    assert.deepEqual(receivedA, ["one"]);
    assert.deepEqual(receivedB, ["one", "two"]);

    stopB();
    assert.equal(bridge.listeners.get("subagent:delta")?.size, 0);
  } finally {
    restore();
  }
});

test("chat:done forwards cancelled, cancellationOrigin, and emptyOutput to StreamCallbacks.onDone", async () => {
  const { bridge, restore } = installFakeBridge();
  const received: Array<{ content: string; meta: unknown }> = [];
  try {
    const generation = startGeneration(
      {
        chatId: "chat-early-stop",
        workspaceId: "workspace-1",
        providerId: "openai",
        model: "gpt-5",
      },
      {
        onDelta: () => {},
        onDone: (content, _timeline, _chat, _reasoning, _settlement, meta) => {
          received.push({ content, meta });
        },
        onError: (message) => {
          assert.fail(`unexpected error: ${message}`);
        },
      },
      "turn-early-stop",
    );
    await generation.started;
    for (const handler of bridge.listeners.get("chat:done") ?? []) {
      handler({
        streamId: generation.streamId,
        content: "",
        cancelled: true,
        cancellationOrigin: "user_stop",
        emptyOutput: true,
      });
    }
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.deepEqual(received, [
      {
        content: "",
        meta: {
          cancelled: true,
          cancellationOrigin: "user_stop",
          emptyOutput: true,
        },
      },
    ]);
  } finally {
    restore();
  }
});

test("GenerationHandle.cancel forwards takeBackOnEmpty only when opted in on user_stop", async () => {
  const { bridge, restore } = installFakeBridge();
  try {
    const callbacks = {
      onDelta: () => {},
      onDone: () => {},
      onError: () => {},
    };
    const optedIn = startGeneration(
      { chatId: "chat-opt-in", workspaceId: "ws-1", providerId: "openai", model: "gpt-5" },
      callbacks,
      "turn-opt-in",
    );
    await optedIn.started;
    optedIn.cancel("user_stop", { takeBackOnEmpty: true });

    const plainStop = startGeneration(
      { chatId: "chat-plain", workspaceId: "ws-1", providerId: "openai", model: "gpt-5" },
      callbacks,
      "turn-plain",
    );
    await plainStop.started;
    plainStop.cancel("user_stop");

    const cancelCalls = bridge.invokes.filter((call) => call.channel === "chat:cancel");
    assert.deepEqual(cancelCalls, [
      { channel: "chat:cancel", args: ["turn-opt-in", "user_stop", { takeBackOnEmpty: true }] },
      { channel: "chat:cancel", args: ["turn-plain", "user_stop"] },
    ]);
  } finally {
    restore();
  }
});

test("chat:timeline-step patches projected timeline in place and falls back to snapshot on revision gap", async () => {
  const { bridge, restore } = installFakeBridge();
  const baseTimeline = {
    version: 3 as const,
    generationId: "turn-delta-1",
    status: "running" as const,
    startedAt: 1_000,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool" as const,
        toolCallId: "call-1",
        toolName: "run_command",
        label: "Run command",
        status: "pending" as const,
        startedAt: 1_000,
        updatedAt: 1_000,
      },
    ],
  };
  const recoveredTimeline = {
    ...baseTimeline,
    steps: [
      {
        ...baseTimeline.steps[0]!,
        status: "completed" as const,
        updatedAt: 1_050,
        finishedAt: 1_050,
      },
    ],
  };
  const originalInvoke = (
    globalThis as unknown as {
      window: { aidenAPI: { ipc: { invoke: (c: string, ...a: unknown[]) => Promise<unknown> } } };
    }
  ).window.aidenAPI.ipc.invoke;
  (
    globalThis as unknown as {
      window: { aidenAPI: { ipc: { invoke: (c: string, ...a: unknown[]) => Promise<unknown> } } };
    }
  ).window.aidenAPI.ipc.invoke = async (channel: string, ...args: unknown[]) => {
    if (channel === "chat:timeline:snapshot") {
      bridge.invokes.push({ channel, args });
      return { timeline: recoveredTimeline, revision: 5 };
    }
    return originalInvoke(channel, ...args);
  };

  try {
    const receivedTimelines: Array<typeof baseTimeline> = [];
    const handle = startGeneration(
      {
        chatId: "chat-delta",
        workspaceId: "ws-1",
        providerId: "p1",
        model: "m1",
      },
      {
        ...callbacks(),
        onTimeline: (t) => receivedTimelines.push(t as typeof baseTimeline),
      },
      "turn-delta-1",
    );

    for (const listener of bridge.listeners.get("chat:timeline") ?? []) {
      listener({ streamId: handle.streamId, revision: 1, timeline: baseTimeline });
    }
    assert.equal(receivedTimelines.length, 1);

    // Consecutive revision (2) patches the step without requesting a snapshot.
    for (const listener of bridge.listeners.get("chat:timeline-step") ?? []) {
      listener({
        streamId: handle.streamId,
        revision: 2,
        step: { ...baseTimeline.steps[0]!, status: "running", updatedAt: 1_020 },
      });
    }
    assert.equal(receivedTimelines.length, 2);
    assert.equal(receivedTimelines[1]!.steps[0]!.status, "running");
    assert.equal(
      bridge.invokes.filter((entry) => entry.channel === "chat:timeline:snapshot").length,
      0,
    );

    // Revision gap (2 -> 5) triggers a full chat:timeline:snapshot fallback.
    for (const listener of bridge.listeners.get("chat:timeline-step") ?? []) {
      listener({
        streamId: handle.streamId,
        revision: 5,
        step: {
          ...baseTimeline.steps[0]!,
          status: "completed",
          updatedAt: 1_050,
          finishedAt: 1_050,
        },
      });
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(
      bridge.invokes.filter((entry) => entry.channel === "chat:timeline:snapshot").length,
      1,
    );
    assert.equal(receivedTimelines.length, 3);
    assert.equal(receivedTimelines[2]!.steps[0]!.status, "completed");

    handle.cancel("lifecycle");
  } finally {
    restore();
  }
});

test("chat:done and chat:error forward constant-size settlement payloads to callbacks", async () => {
  const doneFixture = installFakeBridge();
  try {
    let receivedDoneSettlement: unknown;
    const handle = startGeneration(
      {
        chatId: "chat-settlement-done",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      {
        ...callbacks(),
        onDone: (_full, _timeline, _chat, _reasoning, settlement) => {
          receivedDoneSettlement = settlement;
        },
      },
      "turn-settlement-done",
    );
    await handle.started;
    const streamId = handle.streamId;
    const settlement = {
      chatId: "chat-settlement-done",
      message: { id: "assistant-1", role: "assistant" as const, content: "Hello", createdAt: 100 },
      meta: { id: "chat-settlement-done", title: "T", createdAt: 1, updatedAt: 100 },
      summaryRevision: "rev-2",
      previousSummaryRevision: "rev-1",
      messageCount: 2,
    };
    for (const listener of doneFixture.bridge.listeners.get("chat:done") ?? []) {
      listener({ streamId, fullContent: "Hello", settlement });
    }
    assert.deepEqual(receivedDoneSettlement, settlement);
  } finally {
    doneFixture.restore();
  }

  const errorFixture = installFakeBridge();
  try {
    let receivedErrorSettlement: unknown;
    const handle = startGeneration(
      {
        chatId: "chat-settlement-error",
        workspaceId: "workspace-1",
        providerId: "provider-1",
        model: "model-1",
      },
      {
        ...callbacks(),
        onError: (_message, _partial, _timeline, _chat, _reasoning, settlement) => {
          receivedErrorSettlement = settlement;
        },
      },
      "turn-settlement-error",
    );
    await handle.started;
    const streamId = handle.streamId;
    const settlement = {
      chatId: "chat-settlement-error",
      message: { id: "assistant-err", role: "assistant" as const, content: "", createdAt: 200 },
      meta: { id: "chat-settlement-error", title: "T", createdAt: 1, updatedAt: 200 },
      summaryRevision: "rev-err",
      previousSummaryRevision: "rev-1",
      messageCount: 2,
    };
    for (const listener of errorFixture.bridge.listeners.get("chat:error") ?? []) {
      listener({
        streamId,
        message: "Provider failed",
        partialContent: "",
        settlement,
      });
    }
    assert.deepEqual(receivedErrorSettlement, settlement);
  } finally {
    errorFixture.restore();
  }
});
