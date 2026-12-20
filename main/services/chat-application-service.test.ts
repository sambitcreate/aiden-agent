import assert from "node:assert/strict";
import test from "node:test";
import { ASSISTANT_WORKSPACE_ID } from "../../renderer/shared/assistant.js";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../../renderer/shared/design-canvas/schema.js";
import { DesignGrantRegistry } from "./design-canvas/grants.js";
import { DesignModeConsent } from "./design-canvas/design-mode-tool.js";
import type { ChatGenerationOwner } from "./chat-generation-owner.js";
import { DesignCanvasStore, DesignChatCanvases } from "./design-canvas/store.js";
import { DesignCanvasViews } from "./design-canvas/views.js";
import { createDesignRefusedWorkspaces } from "./design-canvas/refused-workspaces.js";
import { registerDesignCanvasHandlers } from "../handlers/design-canvas.js";
import { createDesignChatCleanup, recoverDeletedChatCanvas } from "./design-canvas/cleanup.js";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import type { Chat, Workspace } from "./types.js";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import {
  createChatApplicationService,
  forgetChatInboxState,
  type ChatApplicationDependencies,
  type ChatApplicationOwner,
} from "./chat-application-service.js";
import { reconcilePendingChatDeletions } from "./chat-deletion-reconciliation.js";
import { createChatImageStore } from "./chat-image-store.js";
import { ChatReadMarkerStore } from "./chat-read-markers.js";
import { createChatStore } from "./chat-store-core.js";
import { ChatTriageStore } from "./chat-triage.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";
import { PiCacheWarmer, adoptChatCacheWarmer } from "./pi-cache-warming.js";
import { createLazyLlmLifecycleClient } from "./llm-turn-gates.js";
import { createPostTurnSettlementQueue } from "./post-turn-settlement-queue.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

function chat(id = "chat-1", workspaceId = "workspace-1"): Chat {
  return {
    id,
    title: "Chat",
    workspaceId,
    createdAt: 1,
    updatedAt: 1,
    messages: [],
  };
}

function owner(): ChatApplicationOwner & { invalidate(): void } {
  let destroyed = false;
  const listeners = new Set<() => void>();
  return {
    documentId: "renderer:document-1",
    isDestroyed: () => destroyed,
    onInvalidated: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    invalidate: () => {
      destroyed = true;
      for (const listener of [...listeners]) listener();
    },
  };
}

function fixture(overrides: Partial<ChatApplicationDependencies> = {}) {
  const workspace: Workspace = {
    id: "workspace-1",
    name: "Workspace",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  let assertCreateCurrent: (() => void) | undefined;
  let finishDeletionCalls = 0;
  const deps = {
    chatStore: {
      listRegular: async () => [],
      list: async () => [chat()],
      get: async (id: string) => chat(id),
      create: async (input: { assertCurrent?: () => void; workspaceId?: string }) => {
        assertCreateCurrent = input.assertCurrent;
        input.assertCurrent?.();
        return chat("created", input.workspaceId);
      },
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async () => chat(),
      moveEmptyChatToWorkspace: async (id: string, workspaceId: string) => chat(id, workspaceId),
      remove: async () => undefined,
    },
    configStore: { getWorkspace: async (id: string) => (id === workspace.id ? workspace : null) },
    llmClient: {
      isChatOwnedByInactiveRenderer: () => false,
      isChatBusy: () => false,
      waitForChatIdle: async () => true,
      requiresAppendReconciliation: () => false,
      markAppendReconciliationRequired: () => undefined,
      clearAppendReconciliationRequired: () => undefined,
      beginChatWorkspaceChange: () => () => undefined,
      beginChatDeletion: () => () => {
        finishDeletionCalls += 1;
      },
      cancelChat: async () => undefined,
      drainPostTurnSettlement: async () => undefined,
    },
    displayImageArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => false,
      deleteChat: async () => undefined,
    },
    generativeUiArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => false,
      deleteChat: async () => undefined,
    },
    workspaceMutationGate: {
      admit: () => ({ signal: new AbortController().signal, release: () => undefined }),
    },
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    subagentRunStore: {
      deleteChat: async () => undefined,
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => [],
    },
    piRuntimeEffectStore: { deleteChat: async () => undefined },
    piCompactionSessionStore: { deleteChat: async () => undefined },
    logError: () => undefined,
    ...overrides,
  } as unknown as ChatApplicationDependencies;
  return {
    service: createChatApplicationService(deps),
    assertCreateCurrent: () => assertCreateCurrent?.(),
    finishDeletionCalls: () => finishDeletionCalls,
  };
}

test("shared chat creation preserves workspace and renderer-owner commit gates", async () => {
  const application = fixture();
  const requestOwner = owner();
  const created = await application.service.create(
    { workspaceId: "workspace-1", title: "Chat" },
    requestOwner,
  );
  assert.equal(created?.id, "created");
  requestOwner.invalidate();
  assert.throws(application.assertCreateCurrent, /renderer document is no longer active/u);

  await assert.rejects(
    application.service.create({ workspaceId: "missing", title: "Chat" }, owner()),
    /selected workspace is no longer available/u,
  );
});

test("public chat creation cannot mint a chat in the reserved Assistant workspace", async () => {
  let creates = 0;
  const application = fixture({
    chatStore: {
      create: async () => {
        creates += 1;
        return chat("created", ASSISTANT_WORKSPACE_ID);
      },
    },
  } as never);
  await assert.rejects(
    application.service.create({ workspaceId: ASSISTANT_WORKSPACE_ID, title: "Chat" }, owner()),
    /cannot create Aiden Assistant chats/u,
  );
  assert.equal(creates, 0);
});

test("public chat creation in flight across a workspace mutation is refused and drained first", async () => {
  const mutationGate = new WorkspaceMutationGate();
  const operations = new WorkspaceOperationRegistry();
  let storeEntered = () => {};
  const entered = new Promise<void>((resolve) => {
    storeEntered = resolve;
  });
  let resumeStore = () => {};
  const resumed = new Promise<void>((resolve) => {
    resumeStore = resolve;
  });
  const committed: string[] = [];
  const application = fixture({
    workspaceMutationGate: mutationGate,
    workspaceOperationRegistry: operations,
    chatStore: {
      create: async (input: {
        assertCurrent?: () => void;
        workspaceId: string;
        title?: string;
      }) => {
        storeEntered();
        await resumed;
        input.assertCurrent?.();
        committed.push(input.title ?? "");
        return chat("created", input.workspaceId);
      },
    },
  } as unknown as Partial<ChatApplicationDependencies>);

  const inFlight = application.service.create(
    { workspaceId: "workspace-1", title: "Before" },
    owner(),
  );
  await entered;
  const finishMutation = mutationGate.begin("workspace-1");
  let drained = false;
  const draining = operations.cancelAndSettle("workspace-1").then(() => {
    drained = true;
  });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(drained, false, "the mutation waits for the in-flight create to settle");

  resumeStore();
  await assert.rejects(inFlight, /workspace changed before the chat was created/u);
  await draining;
  assert.equal(drained, true);
  await assert.rejects(
    application.service.create({ workspaceId: "workspace-1", title: "During" }, owner()),
    /workspace is changing/u,
  );

  finishMutation();
  const after = await application.service.create(
    { workspaceId: "workspace-1", title: "After" },
    owner(),
  );
  assert.equal(after?.id, "created");
  assert.deepEqual(committed, ["After"]);
});

test("shared chat reads retain inactive-renderer reconciliation semantics", async () => {
  let checks = 0;
  const application = fixture({
    llmClient: {
      isChatOwnedByInactiveRenderer: () => ++checks <= 2,
      isChatBusy: () => false,
      waitForChatIdle: async () => false,
      requiresAppendReconciliation: () => false,
      markAppendReconciliationRequired: () => undefined,
      clearAppendReconciliationRequired: () => undefined,
      beginChatWorkspaceChange: () => () => undefined,
      beginChatDeletion: () => () => undefined,
      cancelChat: async () => undefined,
      drainPostTurnSettlement: async () => undefined,
    } as ChatApplicationDependencies["llmClient"],
  });
  assert.deepEqual((await application.service.get("chat-1")).reconciliation, {
    chatId: "chat-1",
    workspaceId: "workspace-1",
  });
});

test("shared chat reads expose stable staged-image recovery gates", async () => {
  let pendingChecks = 0;
  const pending = fixture({
    displayImageArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => {
        pendingChecks += 1;
        return true;
      },
      deleteChat: async () => undefined,
    },
  });
  const pendingRead = await pending.service.get("chat-1");
  assert.equal(pendingRead.imageArtifactRecoveryPending, true);
  assert.equal(pendingRead.imageArtifactRecoveryUnavailable, false);
  assert.equal(pendingChecks, 2);

  const unavailable = fixture({
    displayImageArtifactStore: {
      availability: () => ({ available: false, reason: "store unavailable" }),
      hasPending: async () => {
        throw new Error("must not inspect an unavailable store");
      },
      deleteChat: async () => undefined,
    },
  });
  const unavailableRead = await unavailable.service.get("chat-1");
  assert.equal(unavailableRead.imageArtifactRecoveryPending, false);
  assert.equal(unavailableRead.imageArtifactRecoveryUnavailable, true);
});

test("shared chat deletion removes staged artifacts after the durable tombstone", async () => {
  const events: string[] = [];
  const application = fixture({
    toolOutputStore: {
      deleteByChat: async () => {
        events.push("spills");
      },
    },
    // Agent scratch state is removed only after the chat is durably gone, and a
    // cleanup that never finishes does not hold up the delete.
    forgetDeletedChat: (chatId) => {
      events.push(`scratch:${chatId}`);
      return new Promise<void>(() => undefined);
    },
    // Queued snapshots of the chat's visuals stop before anything is removed.
    visualSnapshots: {
      cancelChat: (chatId) => {
        events.push(`snapshots:${chatId}`);
      },
    },
    subagentRunStore: {
      deleteChat: async () => {
        events.push("tombstone");
      },
      completeChatDeletion: async () => {
        events.push("complete");
      },
      pendingChatDeletions: async () => [],
    },
    displayImageArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => false,
      deleteChat: async () => {
        events.push("artifacts");
      },
    },
    generativeUiArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => false,
      deleteChat: async () => {
        events.push("html-artifacts");
      },
    },
    // MCP Apps the chat showed, and the context they gave the model, go with it.
    mcpApps: {
      deleteChat: async (chatId) => {
        events.push(`mcp-apps:${chatId}`);
      },
    },
    piRuntimeEffectStore: {
      deleteChat: async () => {
        events.push("effects");
      },
    },
    piCompactionSessionStore: {
      deleteChat: async () => {
        events.push("compaction");
      },
    },
    chatStore: {
      listRegular: async () => [],
      list: async () => [],
      get: async () => chat(),
      create: async () => chat(),
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async () => chat(),
      moveEmptyChatToWorkspace: async () => chat(),
      remove: async () => {
        events.push("chat");
      },
    },
  });
  await application.service.remove("chat-1");
  assert.deepEqual(events, [
    "snapshots:chat-1",
    "tombstone",
    "spills",
    "artifacts",
    "html-artifacts",
    "mcp-apps:chat-1",
    "effects",
    "compaction",
    "chat",
    "complete",
    "scratch:chat-1",
  ]);
});

test("deleting a chat from any surface stops its idle cache warmer, and a failed delete leaves it running", async () => {
  // A warmer with no reply to replay; it only needs to be adoptable and disposable.
  const idleWarmer = () =>
    new PiCacheWarmer({ signal: new AbortController().signal } as ConstructorParameters<
      typeof PiCacheWarmer
    >[0]);
  const kept = idleWarmer();
  adoptChatCacheWarmer("chat-1", kept);
  const failing = fixture({
    chatStore: {
      listRegular: async () => [],
      list: async () => [],
      get: async () => chat(),
      create: async () => chat(),
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async () => chat(),
      moveEmptyChatToWorkspace: async () => chat(),
      remove: async () => {
        throw new Error("disk failed");
      },
    } as ChatApplicationDependencies["chatStore"],
  });
  await assert.rejects(failing.service.remove("chat-1"), /disk failed/u);
  assert.equal(kept.isDisposed, false, "the chat still exists, so its warmer keeps running");

  // A phone or `aiden serve` deletion never sends the window's leave-chat call.
  await fixture().service.remove("chat-1");
  assert.equal(kept.isDisposed, true);

  const other = idleWarmer();
  adoptChatCacheWarmer("chat-2", other);
  assert.equal(other.isDisposed, false, "another chat's warmer is untouched");
  other.dispose();
});

test("shared chat deletion keeps admission closed while a durable delete is pending", async () => {
  const events: string[] = [];
  const application = fixture({
    chatStore: {
      listRegular: async () => [],
      list: async () => [],
      get: async () => chat(),
      create: async () => chat(),
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async () => chat(),
      moveEmptyChatToWorkspace: async () => chat(),
      remove: async () => {
        throw new Error("disk failed");
      },
    } as ChatApplicationDependencies["chatStore"],
    subagentRunStore: {
      deleteChat: async () => {
        events.push("private-delete");
      },
      completeChatDeletion: async () => {
        events.push("complete");
      },
      pendingChatDeletions: async () => ["chat-1"],
    } as ChatApplicationDependencies["subagentRunStore"],
    piRuntimeEffectStore: {
      deleteChat: async () => {
        events.push("effects-delete");
      },
    },
    piCompactionSessionStore: {
      deleteChat: async () => {
        events.push("compaction-delete");
      },
    },
    forgetDeletedChat: async () => {
      events.push("scratch");
    },
  });

  await assert.rejects(application.service.remove("chat-1"), /disk failed/u);
  assert.deepEqual(events, ["private-delete", "effects-delete", "compaction-delete"]);
  assert.equal(application.finishDeletionCalls(), 0);
});

test("a chat deletion keeps its fences closed until the deletion is durably complete", async () => {
  let attachmentFenceOpened = 0;
  const closedDuringCompletion: [number, number][] = [];
  const application = fixture({
    attachments: {
      beginChatDeletion: () => () => {
        attachmentFenceOpened += 1;
      },
      revokeChat: () => undefined,
    } as unknown as ChatApplicationDependencies["attachments"],
    subagentRunStore: {
      deleteChat: async () => undefined,
      completeChatDeletion: async () => {
        closedDuringCompletion.push([application.finishDeletionCalls(), attachmentFenceOpened]);
      },
      pendingChatDeletions: async () => [],
    } as ChatApplicationDependencies["subagentRunStore"],
  });

  await application.service.remove("chat-1");

  assert.deepEqual(closedDuringCompletion, [[0, 0]]);
  assert.equal(application.finishDeletionCalls(), 1);
  assert.equal(attachmentFenceOpened, 1);
});

test("a chat deletion whose tombstone status cannot be read stays fenced for startup", async () => {
  const restored: string[] = [];
  const events: string[] = [];
  const application = fixture({
    subagentRunStore: {
      deleteChat: async () => {
        throw new Error("V2 tombstone failed");
      },
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => {
        throw new Error("status unreadable");
      },
    } as ChatApplicationDependencies["subagentRunStore"],
    followThrough: {
      deleteChat: async () => undefined,
      restoreChat: (chatId: string) => {
        restored.push(chatId);
      },
    } as ChatApplicationDependencies["followThrough"],
  });

  await assert.rejects(
    application.service.remove("chat-1", {
      onDeletionRollForward: () => {
        events.push("roll-forward");
      },
    }),
    /subagent history/u,
  );
  assert.deepEqual(events, ["roll-forward"]);
  assert.deepEqual(restored, []);
  assert.equal(application.finishDeletionCalls(), 0);
});

test("shared chat deletion publishes its roll-forward boundary before later cleanup can fail", async () => {
  const events: string[] = [];
  const application = fixture({
    subagentRunStore: {
      deleteChat: async () => {
        events.push("tombstone");
      },
      completeChatDeletion: async () => {
        events.push("complete");
      },
      pendingChatDeletions: async () => ["chat-1"],
    } as ChatApplicationDependencies["subagentRunStore"],
    piRuntimeEffectStore: {
      deleteChat: async () => {
        events.push("effects");
        throw new Error("effects disk failed");
      },
    },
  });

  await assert.rejects(
    application.service.remove("chat-1", {
      onDeletionRollForward: () => {
        events.push("roll-forward");
      },
    }),
    /tool-effect history/u,
  );
  assert.deepEqual(events, ["tombstone", "roll-forward", "effects"]);
  assert.equal(application.finishDeletionCalls(), 0);
});

test("a partial subagent tombstone failure still publishes the roll-forward boundary", async () => {
  const events: string[] = [];
  const application = fixture({
    subagentRunStore: {
      deleteChat: async () => {
        events.push("v1-tombstone");
        throw new Error("V2 tombstone failed");
      },
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => ["chat-1"],
    } as ChatApplicationDependencies["subagentRunStore"],
  });

  await assert.rejects(
    application.service.remove("chat-1", {
      onDeletionRollForward: () => {
        events.push("roll-forward");
      },
    }),
    /subagent history/u,
  );
  assert.deepEqual(events, ["v1-tombstone", "roll-forward"]);
  assert.equal(application.finishDeletionCalls(), 0);
});

test("a chat deletion that fails before its durable tombstone hands the chat back to follow-through", async () => {
  const events: string[] = [];
  const followThrough = {
    deleteChat: async (chatId: string) => {
      events.push(`suppress:${chatId}`);
    },
    restoreChat: (chatId: string) => {
      events.push(`restore:${chatId}`);
    },
  };
  const failed = fixture({
    followThrough,
    releaseChatContext: (chatId: string) => {
      events.push(`release:${chatId}`);
    },
    subagentRunStore: {
      deleteChat: async () => {
        throw new Error("disk failed");
      },
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => [],
    } as ChatApplicationDependencies["subagentRunStore"],
  });
  await assert.rejects(failed.service.remove("chat-1"), /subagent history/u);
  assert.deepEqual(
    events,
    ["suppress:chat-1", "restore:chat-1"],
    "the retained chat keeps its context",
  );
  assert.equal(failed.finishDeletionCalls(), 1, "admission reopens for the retained chat");

  events.length = 0;
  const pending = fixture({
    followThrough,
    releaseChatContext: (chatId: string) => {
      events.push(`release:${chatId}`);
    },
    subagentRunStore: {
      deleteChat: async () => {
        throw new Error("V2 tombstone failed");
      },
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => ["chat-1"],
    } as ChatApplicationDependencies["subagentRunStore"],
  });
  await assert.rejects(pending.service.remove("chat-1"), /subagent history/u);
  assert.deepEqual(
    events,
    ["suppress:chat-1", "release:chat-1"],
    "a pending durable delete keeps the chat's runs ignored and drops its context",
  );

  events.length = 0;
  await fixture({
    followThrough,
    releaseChatContext: (chatId: string) => {
      events.push(`release:${chatId}`);
    },
  }).service.remove("chat-1");
  assert.deepEqual(
    events,
    ["suppress:chat-1", "release:chat-1"],
    "a completed delete keeps the chat's runs ignored",
  );
});

test("chat deletion checks a remote revision before cancellation or private-history changes", async () => {
  const effects: string[] = [];
  const application = fixture({
    llmClient: {
      isChatOwnedByInactiveRenderer: () => false,
      isChatBusy: () => false,
      waitForChatIdle: async () => true,
      requiresAppendReconciliation: () => false,
      markAppendReconciliationRequired: () => undefined,
      clearAppendReconciliationRequired: () => undefined,
      beginChatWorkspaceChange: () => () => undefined,
      beginChatDeletion: () => () => undefined,
      cancelChat: async () => {
        effects.push("cancel");
      },
      drainPostTurnSettlement: async () => undefined,
    } as ChatApplicationDependencies["llmClient"],
    subagentRunStore: {
      deleteChat: async () => {
        effects.push("subagents");
      },
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => [],
    },
  });
  await assert.rejects(
    application.service.remove("chat-1", {
      assertCurrent: () => {
        throw new Error("stale revision");
      },
    }),
    /stale revision/u,
  );
  assert.deepEqual(effects, []);
});

test("all chat deletion paths fence uploads and clear them only at durable roll-forward", async () => {
  const { AidenRemoteAttachmentStore } = await import("./aiden-remote-attachments.js");
  for (const failure of ["none", "preflight", "after-tombstone"] as const) {
    const attachments = new AidenRemoteAttachmentStore();
    const input = { kind: "text", name: "private.txt", mimeType: "text/plain", text: "private" };
    const record = attachments.upload("device-1", "chat-1", input);
    const upload = attachments.beginUpload("device-1", "chat-1");
    let tombstoned = false;
    const app = fixture({
      attachments,
      subagentRunStore: {
        deleteChat: async () => {
          tombstoned = true;
        },
        completeChatDeletion: async () => {
          tombstoned = false;
        },
        pendingChatDeletions: async () => (tombstoned ? ["chat-1"] : []),
      },
      ...(failure === "after-tombstone"
        ? {
            displayImageArtifactStore: {
              availability: () => ({ available: true }),
              hasPending: async () => false,
              deleteChat: async () => {
                throw new Error("disk failed");
              },
            },
          }
        : {}),
    });
    const removal = app.service.remove("chat-1", {
      assertCurrent: () => {
        assert.throws(() => attachments.beginUpload("device-2", "chat-1"));
        if (failure === "preflight") throw new Error("revision changed");
      },
    });
    assert.throws(() => upload.assertCurrent());
    upload.release();
    if (failure === "none") await removal;
    else await assert.rejects(removal);
    if (failure === "preflight") {
      assert.equal(attachments.consume("device-1", "chat-1", [record.id])?.[0]?.text, "private");
    } else {
      assert.throws(() => attachments.consume("device-1", "chat-1", [record.id]));
    }
    if (failure === "after-tombstone") {
      assert.throws(() => attachments.beginUpload("device-1", "chat-1"));
    } else {
      attachments.beginUpload("device-1", "chat-1").release();
    }
  }
});

test("renderer rename and delete refuse feature-owned chats when asked to", async () => {
  const designChat: Chat = {
    ...chat("design-chat"),
    owner: { kind: "design-project", projectId: "project-1" },
  } as Chat;
  const events: string[] = [];
  const application = fixture({
    chatStore: {
      get: async () => designChat,
      rename: async (_id: string, _title: string, assertCurrent: (chat: Chat) => Promise<void>) => {
        await assertCurrent(designChat);
        events.push("renamed");
        return designChat;
      },
      remove: async (_id: string, assertCurrent: (chat: Chat) => Promise<void>) => {
        await assertCurrent(designChat);
        events.push("removed");
      },
    } as unknown as ChatApplicationDependencies["chatStore"],
    llmClient: {
      isChatOwnedByInactiveRenderer: () => false,
      isChatBusy: () => false,
      waitForChatIdle: async () => true,
      requiresAppendReconciliation: () => false,
      markAppendReconciliationRequired: () => undefined,
      clearAppendReconciliationRequired: () => undefined,
      beginChatWorkspaceChange: () => () => undefined,
      beginChatDeletion: (id: string) => {
        events.push(`deleting:${id}`);
        return () => undefined;
      },
      cancelChat: async (id: string) => {
        events.push(`cancelled:${id}`);
      },
      drainPostTurnSettlement: async () => undefined,
    } as unknown as ChatApplicationDependencies["llmClient"],
  });

  await assert.rejects(
    application.service.rename("design-chat", "Renamed", { rejectFeatureOwned: true }),
    /belongs to another Aiden feature/u,
  );
  await assert.rejects(
    application.service.remove("design-chat", { rejectFeatureOwned: true }),
    /belongs to another Aiden feature/u,
  );
  // A refused delete never marks the chat as deleting, cancels the owning run or reaches the store.
  assert.deepEqual(events, []);

  // Without the option the shared service keeps its existing behavior.
  await application.service.rename("design-chat", "Renamed");
  assert.deepEqual(events, ["renamed"]);
});

test("a committed deletion offers the chat's workspace for release, and a failed release keeps the deletion", async () => {
  const released: string[] = [];
  const application = fixture({
    afterChatRemoved: async (workspaceId: string) => {
      released.push(workspaceId);
      throw new Error("trash unavailable");
    },
  });
  await application.service.remove("chat-1");
  assert.deepEqual(released, ["workspace-1"]);
  assert.equal(application.finishDeletionCalls(), 1);

  const uncommitted = fixture({
    afterChatRemoved: async (workspaceId: string) => {
      released.push(`late:${workspaceId}`);
    },
    chatStore: {
      listRegular: async () => [],
      list: async () => [],
      get: async () => chat(),
      create: async () => chat(),
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async () => chat(),
      moveEmptyChatToWorkspace: async () => chat(),
      remove: async () => {
        throw new Error("disk failed");
      },
    } as ChatApplicationDependencies["chatStore"],
  });
  await assert.rejects(uncommitted.service.remove("chat-1"), /disk failed/u);
  assert.deepEqual(
    released,
    ["workspace-1"],
    "nothing is released for a deletion that did not commit",
  );
});

/** A workspace canvas with one comment from each of two chats. */
function sharedCanvasWithComments() {
  const at = "2026-11-23T10:00:00.000Z";
  return {
    ...emptyDesignCanvas(),
    comments: (["chat-1", "chat-2"] as const).map((chatId) => ({
      id: `from-${chatId}`,
      chatId,
      pageId: "page-1",
      x: 0,
      y: 0,
      note: `from ${chatId}`,
      state: "open" as const,
      anchorState: "anchored" as const,
      createdAt: at,
    })),
  };
}

test("deleting a chat keeps its workspace's canvas, dropping only the chat's comments and view; a cleanup that fails keeps the chat", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-canvas-"));
  try {
    const store = new DesignCanvasStore({ root: () => path.join(root, "canvases") });
    const views = new DesignCanvasViews({ root: () => path.join(root, "views") });
    await store.save("workspace-1", sharedCanvasWithComments(), 0);
    await views.report(
      "chat-1",
      "workspace-1",
      { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
      0,
    );
    await views.report(
      "chat-2",
      "workspace-1",
      { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
      0,
    );
    const designCanvasCleanup = createDesignChatCleanup({ store, views });
    await fixture({ designCanvasCleanup }).service.remove("chat-1");
    const after = await store.get("workspace-1");
    assert.deepEqual(
      after.comments.map((comment) => comment.id),
      ["from-chat-2"],
      "the other chat's comment stays",
    );
    assert.equal(await views.get("chat-1", "workspace-1"), undefined);
    assert.notEqual(await views.get("chat-2", "workspace-1"), undefined);

    let removed = false;
    const failing = fixture({
      designCanvasCleanup: {
        forgetChat: async () => {
          throw new Error("disk failed");
        },
      },
      chatStore: {
        listRegular: async () => [],
        list: async () => [],
        get: async (id: string) => chat(id),
        create: async () => chat(),
        rename: async () => chat(),
        setChatModelSelection: async () => chat(),
        setDesignMode: async () => chat(),
        moveEmptyChatToWorkspace: async () => chat(),
        remove: async () => {
          removed = true;
        },
      } as ChatApplicationDependencies["chatStore"],
    });
    await assert.rejects(failing.service.remove("chat-2"), /design canvas/u);
    assert.equal(removed, false);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a chat's design grant ends when design mode turns off, the chat moves or the chat is deleted", async () => {
  const designGrants = new DesignGrantRegistry();
  const { service } = fixture({ designGrants });
  const issue = (chatId: string) => designGrants.issue(chatId, `/work/${chatId}`);

  const kept = issue("chat-1");
  await service.setDesignMode("chat-1", true);
  assert.notEqual(designGrants.resolve(kept), null, "turning design mode on keeps the grant");
  await service.setDesignMode("chat-1", false);
  assert.equal(designGrants.resolve(kept), null);

  const moving = issue("chat-2");
  const bystander = issue("chat-3");
  await service.moveEmptyToWorkspace("chat-2", "workspace-1");
  assert.equal(designGrants.resolve(moving), null);
  assert.notEqual(designGrants.resolve(bystander), null);

  await service.remove("chat-3");
  assert.equal(designGrants.resolve(bystander), null);
});

test("turning design mode off clears the chat's style watches", async () => {
  const cleared: string[] = [];
  const { service } = fixture({
    designStylesWatch: { clearChat: (chatId: string) => void cleared.push(chatId) },
  });
  await service.setDesignMode("chat-1", true);
  assert.deepEqual(cleared, [], "turning it on keeps them");
  await service.setDesignMode("chat-1", false);
  assert.deepEqual(cleared, ["chat-1"]);
});

test("deleting a chat and moving it to another workspace clear its style watches, and no other chat's", async () => {
  const cleared: string[] = [];
  const { service } = fixture({
    designStylesWatch: { clearChat: (chatId: string) => void cleared.push(chatId) },
  });
  await service.moveEmptyToWorkspace("chat-2", "workspace-1");
  assert.deepEqual([...new Set(cleared)], ["chat-2"]);
  cleared.length = 0;
  await service.remove("chat-3");
  assert.deepEqual([...new Set(cleared)], ["chat-3"]);
});

test("moving an empty chat clears its view and comments on the old workspace's canvas, and a failure there does not stop the move", async () => {
  const forgotten: Array<[string, string]> = [];
  const { service } = fixture({
    designCanvasCleanup: {
      forgetChat: async (chatId: string, workspaceId: string) => {
        forgotten.push([chatId, workspaceId]);
      },
    },
  });
  await service.moveEmptyToWorkspace("chat-2", "workspace-1");
  // The fixture's chats start in workspace-1; what is cleared is the workspace the chat was in.
  assert.deepEqual(forgotten, [["chat-2", "workspace-1"]]);

  const failing = fixture({
    designCanvasCleanup: {
      forgetChat: async () => {
        throw new Error("disk failed");
      },
    },
  });
  const moved = await failing.service.moveEmptyToWorkspace("chat-2", "workspace-1");
  assert.equal(moved?.id, "chat-2");
});

test("after a Not now, Aiden may ask about design mode again only once the person has opened it themselves", async () => {
  const designModeConsent = new DesignModeConsent();
  const { service } = fixture({ designModeConsent });
  const cards: string[] = [];
  const owner: ChatGenerationOwner = {
    id: 7,
    documentId: "doc-a",
    isDestroyed: () => false,
    send: (channel, payload) => {
      if (channel === "designCanvas:consent")
        cards.push((payload as { requestId: string }).requestId);
    },
    onInvalidated: () => () => undefined,
  };
  const asked = designModeConsent.request({ chatId: "chat-1", reason: "Compare.", owner });
  await designModeConsent.answer(cards[0], "decline", owner, async () => undefined);
  assert.equal(await asked, "declined");
  await service.setDesignMode("chat-1", false);
  assert.equal(
    await designModeConsent.request({ chatId: "chat-1", reason: "Again.", owner }),
    "declined",
    "turning it off is not opening it",
  );

  await service.setDesignMode("chat-1", true);
  const stop = new AbortController();
  const again = designModeConsent.request({
    chatId: "chat-1",
    reason: "Again.",
    owner,
    signal: stop.signal,
  });
  assert.equal(cards.length, 2, "a new card once the person opened design mode");
  stop.abort();
  assert.equal(await again, "unavailable");
});

test("turning design mode on hands the chat and its folder to the canvas once, and a failure there never fails the switch", async () => {
  const folderWorkspace: Workspace = {
    id: "workspace-1",
    name: "Workspace",
    folderPath: "/work/site",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const togglingStore = () => {
    let designMode = false;
    return {
      listRegular: async () => [],
      list: async () => [],
      get: async (id: string) => chat(id),
      create: async () => chat(),
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async (
        id: string,
        enabled: boolean,
        assertCurrent?: (current: Chat) => void | Promise<void>,
      ) => {
        const current: Chat = {
          ...chat(id, "workspace-1"),
          ...(designMode ? { designMode: true as const } : {}),
        };
        await assertCurrent?.(current);
        designMode = enabled;
        return { ...current, ...(enabled ? { designMode: true as const } : {}) };
      },
      moveEmptyChatToWorkspace: async () => chat(),
      remove: async () => undefined,
    } as unknown as ChatApplicationDependencies["chatStore"];
  };
  const configStore = {
    getWorkspace: async (id: string) => (id === folderWorkspace.id ? folderWorkspace : undefined),
  };
  const entries: { chatId: string; workspaceRoot: string }[] = [];
  const { service } = fixture({
    configStore,
    chatStore: togglingStore(),
    designPagesOnEntry: async (entered, workspaceRoot) => {
      entries.push({ chatId: entered.id, workspaceRoot });
    },
  });
  await service.setDesignMode("chat-1", true);
  await service.setDesignMode("chat-1", true);
  await service.setDesignMode("chat-1", false);
  assert.deepEqual(entries, [{ chatId: "chat-1", workspaceRoot: "/work/site" }]);

  const logged: string[] = [];
  let finishPlacing!: () => void;
  const placed = new Promise<void>((resolve) => {
    finishPlacing = resolve;
  });
  const failing = fixture({
    configStore,
    chatStore: togglingStore(),
    designPagesOnEntry: async () => {
      finishPlacing();
      throw new Error("disk failed");
    },
    logError: (_area, message) => logged.push(message),
  });
  const turnedOn = await failing.service.setDesignMode("chat-1", true);
  assert.equal(turnedOn?.designMode, true);
  await placed;
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(logged.length, 1);
});

test("entering design mode from Aiden's card answers only once entry has claimed the chat's page, and a failed entry is logged", async () => {
  const folderWorkspace: Workspace = {
    id: "workspace-1",
    name: "Workspace",
    folderPath: "/work/site",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  let releaseEntry!: () => void;
  const entryHeld = new Promise<void>((resolve) => (releaseEntry = resolve));
  const logged: string[] = [];
  const finished: string[] = [];
  let failEntry = false;
  const { service } = fixture({
    configStore: {
      getWorkspace: async (id: string) => (id === folderWorkspace.id ? folderWorkspace : undefined),
    },
    chatStore: {
      setDesignMode: async (
        id: string,
        enabled: boolean,
        assertCurrent?: (current: Chat) => void | Promise<void>,
      ) => {
        await assertCurrent?.(chat(id, "workspace-1"));
        return { ...chat(id, "workspace-1"), ...(enabled ? { designMode: true as const } : {}) };
      },
    } as unknown as ChatApplicationDependencies["chatStore"],
    designPagesOnEntry: async (entered) => {
      if (failEntry) throw new Error("disk failed");
      if (entered.id === "chat-1") await entryHeld;
      finished.push(entered.id);
    },
    logError: (_area, message) => logged.push(message),
  });

  let answered = false;
  const switched = service.setDesignMode("chat-1", true, { awaitEntry: true }).then((result) => {
    answered = true;
    return result;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(answered, false, "the answer waits for entry");
  releaseEntry();
  assert.equal((await switched)?.designMode, true);
  assert.deepEqual(finished, ["chat-1"], "entry had finished when the switch answered");

  // A failed entry is logged; the switch still answers.
  failEntry = true;
  assert.equal(
    (await service.setDesignMode("chat-3", true, { awaitEntry: true }))?.designMode,
    true,
  );
  assert.equal(logged.length, 1);
});

test("a canvas save or grant that lands while the chat is being deleted does not bring back its comments or outlive it", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-race-"));
  try {
    const store = new DesignCanvasStore({ root: () => root });
    const designGrants = new DesignGrantRegistry();
    let lateGrant = "";
    const { service } = fixture({
      designCanvasCleanup: createDesignChatCleanup({ store, views: new DesignCanvasViews() }),
      designGrants,
      chatStore: {
        listRegular: async () => [],
        list: async () => [],
        get: async (id: string) => chat(id),
        create: async () => chat(),
        rename: async () => chat(),
        setChatModelSelection: async () => chat(),
        setDesignMode: async () => chat(),
        moveEmptyChatToWorkspace: async () => chat(),
        // The chat still exists until remove commits, so in-flight IPC passes its checks.
        remove: async () => {
          const current = await store.get("workspace-1");
          await store.save("workspace-1", sharedCanvasWithComments(), current.revision);
          lateGrant = designGrants.issue("chat-1", "/work/site");
        },
      } as ChatApplicationDependencies["chatStore"],
    });
    await service.remove("chat-1");
    assert.deepEqual(
      (await store.get("workspace-1")).comments.map((comment) => comment.id),
      ["from-chat-2"],
    );
    assert.equal(designGrants.resolve(lateGrant), null);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("deleting a chat whose workspace has no canvas writes no canvas file", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-nocanvas-"));
  try {
    const store = new DesignCanvasStore({ root: () => root });
    await fixture({
      designCanvasCleanup: createDesignChatCleanup({ store, views: new DesignCanvasViews() }),
    }).service.remove("chat-1");
    assert.deepEqual(
      (await fs.readdir(root).catch(() => [])).filter((name) => name.endsWith(".json")),
      [],
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

function canvasFrame(
  id: string,
  pageId: string,
  extra: Partial<DesignFrame> & Pick<DesignFrame, "kind">,
): DesignFrame {
  return { id, title: id, x: 0, y: 0, w: 200, h: 120, pageId, createdBy: "aiden", ...extra };
}

/**
 * chat-1's own page "page-2" (made for it), chat-2 on "page-1", each chat's
 * artifact frame and chat-1's note: what main writes, so it goes in through
 * `update` (a save never adds claims or `namedFor`).
 */
async function seedChatOnCanvas(store: DesignCanvasStore): Promise<void> {
  await store.update(
    "workspace-1",
    (current): DesignCanvas => ({
      ...current,
      pages: [
        { id: "page-1", name: "Page 1" },
        { id: "page-2", name: "Chat", namedFor: "chat-1" },
      ],
      chatPages: { "chat-1": "page-2", "chat-2": "page-1" },
      frames: [
        canvasFrame("art-1", "page-2", { kind: "artifact", mediaId: "m-1", chatId: "chat-1" }),
        canvasFrame("art-2", "page-1", { kind: "artifact", mediaId: "m-2", chatId: "chat-2" }),
        canvasFrame("note-1", "page-2", { kind: "note", text: "warmer", chatId: "chat-1" }),
      ],
    }),
  );
}

/** What a chat delete must leave: the page, chat-1's note, chat-2's frame and claim. */
function assertChatOneForgotten(after: DesignCanvas): void {
  assert.deepEqual(after.chatPages, { "chat-2": "page-1" });
  assert.deepEqual(
    after.pages,
    [
      { id: "page-1", name: "Page 1" },
      { id: "page-2", name: "Chat" },
    ],
    "the page stays, no longer following the chat",
  );
  assert.deepEqual(
    after.frames.map((entry) => entry.id),
    ["art-2", "note-1"],
  );
}

test("deleting a chat drops its claim, its named-for mark and its artifact frames, and keeps the page, its notes and other chats' frames and claims", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-claim-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const store = new DesignCanvasStore({ root: () => root });
  await seedChatOnCanvas(store);
  await fixture({
    designCanvasCleanup: createDesignChatCleanup({ store, views: new DesignCanvasViews() }),
  }).service.remove("chat-1");
  assertChatOneForgotten(await store.get("workspace-1"));
});

test("a delete that fails after the first cleanup keeps the chat's claim and artifact frames", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-failed-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const store = new DesignCanvasStore({ root: () => root });
  await seedChatOnCanvas(store);
  const failing = fixture({
    designCanvasCleanup: createDesignChatCleanup({ store, views: new DesignCanvasViews() }),
    chatStore: {
      listRegular: async () => [],
      list: async () => [],
      get: async (id: string) => chat(id),
      create: async () => chat(),
      rename: async () => chat(),
      setChatModelSelection: async () => chat(),
      setDesignMode: async () => chat(),
      moveEmptyChatToWorkspace: async () => chat(),
      remove: async () => {
        throw new Error("disk failed");
      },
    } as ChatApplicationDependencies["chatStore"],
  });
  await assert.rejects(failing.service.remove("chat-1"), /disk failed/u);
  const after = await store.get("workspace-1");
  assert.equal(after.chatPages["chat-1"], "page-2");
  assert.equal(after.pages[1]?.namedFor, "chat-1");
  assert.ok(after.frames.some((entry) => entry.id === "art-1"));
});

test("a chat delete recovered at startup prunes the claim and artifact frames after the remove", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-recovered-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const store = new DesignCanvasStore({ root: () => root });
  await seedChatOnCanvas(store);
  const cleanup = createDesignChatCleanup({ store, views: new DesignCanvasViews() });
  let present = true;
  let atRemove: DesignCanvas | undefined;
  await recoverDeletedChatCanvas(
    {
      getMeta: async () => (present ? { workspaceId: "workspace-1" } : null),
      remove: async () => {
        atRemove = await store.get("workspace-1");
        present = false;
      },
      cleanup,
      workspaceIds: () => store.workspaceIds(),
      onError: (error) => assert.fail(String(error)),
    },
    "chat-1",
  );
  assert.equal(
    atRemove?.chatPages["chat-1"],
    "page-2",
    "only comments go before the remove commits",
  );
  assertChatOneForgotten(await store.get("workspace-1"));
});

test("a chat delete cut short after the remove committed is pruned at startup from every canvas that holds it", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-delete-recovered-late-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const store = new DesignCanvasStore({ root: () => root });
  await seedChatOnCanvas(store);
  const untouched = await store.update(
    "workspace-2",
    (current): DesignCanvas => ({ ...current, chatPages: { "chat-2": "page-1" } }),
  );
  let removed = false;
  // The remove committed before the crash, so the chat's metadata and workspace are gone.
  await recoverDeletedChatCanvas(
    {
      getMeta: async () => null,
      remove: async () => {
        removed = true;
      },
      cleanup: createDesignChatCleanup({ store, views: new DesignCanvasViews() }),
      workspaceIds: () => store.workspaceIds(),
      onError: (error) => assert.fail(String(error)),
    },
    "chat-1",
  );
  assert.equal(removed, true);
  assertChatOneForgotten(await store.get("workspace-1"));
  assert.equal(
    (await store.get("workspace-2")).revision,
    untouched.revision,
    "a canvas without the chat is not written",
  );
});

test("moving an empty chat drops its claim and deletes the empty page made for it; a page with frames stays, no longer following", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-move-claim-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const store = new DesignCanvasStore({ root: () => root });
  await store.update(
    "workspace-1",
    (current): DesignCanvas => ({
      ...current,
      pages: [
        { id: "page-1", name: "Page 1" },
        { id: "empty", name: "Chat", namedFor: "chat-2" },
        { id: "worked", name: "Chat 2", namedFor: "chat-2" },
      ],
      chatPages: { "chat-2": "empty", "chat-3": "page-1" },
      frames: [canvasFrame("kept", "worked", { kind: "note", text: "keep" })],
    }),
  );
  const { service } = fixture({
    designCanvasCleanup: createDesignChatCleanup({ store, views: new DesignCanvasViews() }),
    configStore: {
      getWorkspace: async (id: string) => ({
        id,
        name: id,
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      }),
    },
  } as Partial<ChatApplicationDependencies>);
  await service.moveEmptyToWorkspace("chat-2", "workspace-2");
  const after = await store.get("workspace-1");
  assert.deepEqual(after.chatPages, { "chat-3": "page-1" });
  assert.deepEqual(after.pages, [
    { id: "page-1", name: "Page 1" },
    { id: "worked", name: "Chat 2" },
  ]);
  assert.deepEqual(
    after.frames.map((entry) => entry.id),
    ["kept"],
  );
});

test("a delete rolled forward at startup clears the chat's Inbox state, even when one store fails", async (t) => {
  const root = await temporaryDirectory(t, "aiden-chat-app-inbox-");
  const triage = new ChatTriageStore(() => root, { now: () => 1_000 });
  t.after(() => triage.dispose());
  const readMarkers = new ChatReadMarkerStore(() => root, { now: () => 1_000 });
  await triage.set("chat-gone", { pinned: true, snoozeUntil: 60_000 });
  await triage.set("chat-kept", { pinned: true });
  await readMarkers.markRead("chat-gone", 900);

  const completed: string[] = [];
  await reconcilePendingChatDeletions(
    {
      pendingChatDeletions: async () => ["chat-gone"],
      completeChatDeletion: async (chatId) => {
        completed.push(chatId);
      },
    },
    (chatId) => forgetChatInboxState({ readMarkers, triage }, chatId, () => undefined),
  );

  assert.deepEqual(completed, ["chat-gone"]);
  assert.deepEqual(Object.keys((await triage.snapshot()).chats), ["chat-kept"]);
  assert.equal((await readMarkers.snapshot()).readThrough["chat-gone"], undefined);

  // A read-marker store that cannot write still lets the triage go, and the
  // roll-forward still completes: the failure is logged, never thrown.
  await triage.set("chat-gone-2", { done: true });
  const logged: string[] = [];
  await forgetChatInboxState(
    {
      readMarkers: { remove: async () => Promise.reject(new Error("disk full")) },
      triage,
    },
    "chat-gone-2",
    (_area, message) => logged.push(message),
  );
  assert.deepEqual(Object.keys((await triage.snapshot()).chats), ["chat-kept"]);
  assert.equal(logged.length, 1);
});

test("a created chat counts once with its workspace kind, and a refused create counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const application = fixture();
  await application.service.create({ workspaceId: "workspace-1", title: "Chat" }, owner());
  assert.deepEqual(sent, [{ event: "chat_created", props: { workspace_kind: "folder" } }]);

  // A chat an outside MCP app made is created, but not counted.
  const uncounted = await application.service.create(
    { workspaceId: "workspace-1", title: "Chat" },
    owner(),
    {
      reportAnalytics: false,
    },
  );
  assert.ok(uncounted?.id);
  assert.equal(sent.length, 1);

  const stale = owner();
  stale.invalidate();
  await assert.rejects(
    application.service.create({ workspaceId: "workspace-1", title: "Chat" }, stale),
  );
  assert.equal(sent.length, 1);
});

test("promoteEphemeral reports floating_chat_promoted only when the chat was actually ephemeral", async (t) => {
  const sent = captureAnalyticsEvents(t);
  let ephemeralFlag = true;
  const application = fixture({
    chatStore: {
      promoteEphemeralChat: async (
        chatId: string,
        assertAllowed?: (chat: Chat) => Promise<void>,
      ) => {
        const current: Chat = {
          id: chatId,
          workspaceId: "nows-1",
          ...(ephemeralFlag ? { ephemeral: true as const } : {}),
          title: "Temp",
          providerId: "anthropic",
          model: "claude-sonnet-4-5",
          messages: [],
          createdAt: 1,
          updatedAt: 1,
        };
        await assertAllowed?.(current);
        ephemeralFlag = false;
        const { ephemeral: _dropped, ...saved } = current;
        return saved;
      },
    } as unknown as ChatApplicationDependencies["chatStore"],
  });

  await application.service.promoteEphemeral("chat-ephem-1");
  assert.deepEqual(sent, [{ event: "floating_chat_promoted", props: { target: "chats" } }]);

  // A duplicate call on an already-promoted (non-ephemeral) chat must not double-count.
  await application.service.promoteEphemeral("chat-ephem-1");
  assert.equal(sent.length, 1);
});

test("application metadata, model selection and workspace lifecycle methods read zero stored image files", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-app-images-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const chatsDir = path.join(root, "chats");
  const scratchDir = path.join(root, "scratch-source");
  const workspaceDir = path.join(root, "workspace-target");
  await fs.mkdir(chatsDir, { recursive: true });
  await fs.mkdir(scratchDir, { recursive: true });
  await fs.mkdir(workspaceDir, { recursive: true });

  const rawImages = createChatImageStore(async () => chatsDir);
  let imageReads = 0;
  const chatStore = createChatStore(async () => chatsDir, undefined, {
    images: {
      ...rawImages,
      read: async (sha256, size) => {
        imageReads += 1;
        return rawImages.read(sha256, size);
      },
    },
  });

  const pngBase64 =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
  const pngBytes = Buffer.from(pngBase64, "base64");

  const emptyChat = await chatStore.create({ workspaceId: "nows-source", title: "Empty" });
  const imageChat = await chatStore.createWithFirstMessage({
    id: "image-chat-app-1",
    workspaceId: "nows-source",
    title: "Draft with screenshot",
    turnId: "turn-app-1",
    fingerprint: "fp-app-1",
    assertCurrent: () => undefined,
    message: {
      id: "msg-app-1",
      content: "Move this project chat into the workspace",
      attachments: [
        {
          id: "shot-1",
          name: "shot-1.png",
          mimeType: "image/png",
          kind: "image",
          size: pngBytes.length,
          data: pngBase64,
        },
      ],
    },
  });

  const targetWorkspace: Workspace = {
    id: "workspace-target",
    name: "Target",
    folderPath: workspaceDir,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const noWorkspaceSource: Workspace = {
    id: "nows-source",
    name: "No workspace",
    folderPath: scratchDir,
    noWorkspace: true,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };

  const application = fixture({
    chatStore,
    configStore: {
      getWorkspace: async (id: string) =>
        id === targetWorkspace.id
          ? targetWorkspace
          : id === noWorkspaceSource.id
            ? noWorkspaceSource
            : null,
    } as ChatApplicationDependencies["configStore"],
    workspaceMutationGate: new WorkspaceMutationGate(),
  });

  await application.service.moveEmptyToWorkspace(emptyChat.id, targetWorkspace.id);
  const loaded = await application.service.get(imageChat.id);
  assert.ok(loaded.chat?.messages[0]?.attachments?.[0]?.url);
  assert.equal(loaded.chat?.messages[0]?.attachments?.[0]?.data, undefined);

  const modelUpdated = await application.service.setModelSelection(
    imageChat.id,
    "anthropic",
    "claude-sonnet-4-5",
    {},
    "high",
  );
  assert.ok(modelUpdated?.messages[0]?.attachments?.[0]?.url);
  assert.equal(modelUpdated?.messages[0]?.attachments?.[0]?.data, undefined);

  const inspection = await application.service.inspectAttachFiles(imageChat.id);
  assert.deepEqual(inspection, { hasFiles: false, totalBytes: 0, truncated: false, entries: [] });

  const attached = await application.service.attachToWorkspace(imageChat.id, targetWorkspace.id);
  assert.equal(attached.chat.workspaceId, targetWorkspace.id);
  assert.equal(attached.chat.messages[0]?.attachments?.[0]?.data, undefined);

  await application.service.remove(imageChat.id);
  assert.equal(
    imageReads,
    0,
    "no application metadata or workspace lifecycle call reads stored image bytes",
  );
});

test("workspaceFolderChanged revokes design grants and clears styles watches for every chat in the workspace", async () => {
  const revoked: string[] = [];
  const clearedStyles: string[] = [];
  const application = fixture({
    chatStore: {
      list: async (workspaceId?: string) =>
        workspaceId === "workspace-1"
          ? [
              { id: "chat-a", workspaceId: "workspace-1", title: "A", createdAt: 1, updatedAt: 1 },
              { id: "chat-b", workspaceId: "workspace-1", title: "B", createdAt: 1, updatedAt: 1 },
            ]
          : [],
    } as unknown as ChatApplicationDependencies["chatStore"],
    designGrants: { revokeChat: (chatId: string) => void revoked.push(chatId) },
    designStylesWatch: { clearChat: (chatId: string) => void clearedStyles.push(chatId) },
  });
  await application.service.workspaceFolderChanged({
    id: "workspace-1",
    name: "Project",
    folderPath: "/tmp/new-folder",
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  });
  assert.deepEqual(revoked, ["chat-a", "chat-b"]);
  assert.deepEqual(clearedStyles, ["chat-a", "chat-b"]);
});

test("moving a chat between two project workspaces forgets the old canvas claim without carrying the shared canvas", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-move-ws-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const dirA = path.join(root, "a");
  const dirB = path.join(root, "b");
  await fs.mkdir(dirA, { recursive: true });
  await fs.mkdir(dirB, { recursive: true });
  const forgotten: Array<[string, string, string]> = [];
  let carried = 0;
  const wsA: Workspace = {
    id: "workspace-a",
    name: "A",
    folderPath: dirA,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const wsB: Workspace = {
    id: "workspace-b",
    name: "B",
    folderPath: dirB,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const chat: Chat = {
    id: "chat-move-ws",
    workspaceId: wsA.id,
    title: "Move me",
    providerId: "anthropic",
    model: "claude-sonnet-4-5",
    messages: [{ id: "m1", role: "user", content: "hi", createdAt: 1 }],
    createdAt: 1,
    updatedAt: 1,
  };
  const application = fixture({
    chatStore: {
      get: async (id: string) => (id === chat.id ? chat : null),
      getMeta: async (id: string) =>
        id === chat.id
          ? {
              id: chat.id,
              workspaceId: chat.workspaceId,
              title: chat.title,
              createdAt: 1,
              updatedAt: 1,
            }
          : null,
      list: async () => [],
      attachChatToWorkspace: async (
        _id: string,
        targetWorkspaceId: string,
        assertAllowed?: (current: Chat) => Promise<void>,
      ) => {
        await assertAllowed?.(chat);
        return { ...chat, workspaceId: targetWorkspaceId };
      },
    } as unknown as ChatApplicationDependencies["chatStore"],
    configStore: {
      getWorkspace: async (id: string) => (id === wsA.id ? wsA : id === wsB.id ? wsB : null),
    } as ChatApplicationDependencies["configStore"],
    designCanvasCarry: {
      carry: async () => {
        carried += 1;
        return "carried";
      },
    },
    designCanvasCleanup: {
      forgetChat: async (chatId: string, workspaceId: string, scope: string) => {
        forgotten.push([chatId, workspaceId, scope]);
      },
    },
  });
  await application.service.attachToWorkspace(chat.id, wsB.id);
  assert.equal(carried, 0);
  assert.deepEqual(forgotten, [[chat.id, wsA.id, "move"]]);
});

test("cross-window authority: Quick Chat cannot attach a No-workspace chat while the main window holds refused Design edits", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-refused-xwin-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const dirNoWs = path.join(root, "nows");
  const dirProject = path.join(root, "project");
  const canvasDir = path.join(root, "canvases");
  await fs.mkdir(dirNoWs, { recursive: true });
  await fs.mkdir(dirProject, { recursive: true });

  const wsNoWs: Workspace = {
    id: "nows-1",
    name: "No workspace",
    folderPath: dirNoWs,
    permission: "ask",
    noWorkspace: true,
    createdAt: 1,
    updatedAt: 1,
  };
  const wsProject: Workspace = {
    id: "ws-project",
    name: "Project",
    folderPath: dirProject,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  let liveChat: Chat = {
    id: "chat-nows",
    workspaceId: wsNoWs.id,
    title: "Quick draft",
    providerId: "anthropic",
    model: "claude-sonnet-4-5",
    designMode: true,
    messages: [{ id: "m1", role: "user", content: "hi", createdAt: 1 }],
    createdAt: 1,
    updatedAt: 1,
  };

  const refusedWorkspaces = createDesignRefusedWorkspaces();
  const canvasStore = new DesignChatCanvases({
    store: new DesignCanvasStore({ root: () => canvasDir }),
    workspaceIdOf: async (id) => (id === liveChat.id ? (liveChat.workspaceId ?? null) : null),
  });
  const views = new DesignCanvasViews();
  const handlers = new Map<string, (event: { sender: object }, ...args: unknown[]) => unknown>();
  const senderResets = new Map<object, Map<string, () => void>>();
  registerDesignCanvasHandlers<{ sender: object }>({
    enabled: () => true,
    handle: (channel, handler) => {
      handlers.set(channel, handler);
    },
    store: canvasStore,
    broadcast: () => undefined,
    getChat: async (id) => (id === liveChat.id ? liveChat : null),
    grants: new DesignGrantRegistry(),
    views,
    senderOf: (event) => event.sender,
    whenSenderResets: (event, key, reset) => {
      let map = senderResets.get(event.sender);
      if (!map) {
        map = new Map();
        senderResets.set(event.sender, map);
      }
      map.set(key, reset);
    },
    refusedWorkspaces,
    workspaceRoot: async () => dirNoWs,
    windowFor: () => null,
    watcher: {
      set: async () => undefined,
      clear: () => undefined,
      ownWrite: () => () => undefined,
    },
    pickFile: async () => null,
    saveFile: async () => null,
    renderFrame: async () => new Uint8Array(),
    artifactPreview: async () => undefined,
    exportArtifactSource: async () => ({ saved: false, canceled: true }),
    artifactHtml: async () => undefined,
    artifactTitle: async () => undefined,
  });

  const mainWindow = { id: "main-window" };
  const quickChatWindow = { id: "quick-chat-window" };
  const invoke = (sender: object, channel: string, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    assert.ok(handler, `handler ${channel} registered`);
    return handler({ sender }, ...args);
  };

  let carried = 0;
  let removedOldWorkspace = 0;
  const application = fixture({
    chatStore: {
      get: async (id: string) => (id === liveChat.id ? liveChat : null),
      getMeta: async (id: string) =>
        id === liveChat.id
          ? {
              id: liveChat.id,
              workspaceId: liveChat.workspaceId,
              title: liveChat.title,
              createdAt: 1,
              updatedAt: 1,
            }
          : null,
      list: async () => [
        {
          id: liveChat.id,
          workspaceId: liveChat.workspaceId,
          title: liveChat.title,
          createdAt: 1,
          updatedAt: 1,
        },
      ],
      attachChatToWorkspace: async (
        _id: string,
        targetWorkspaceId: string,
        assertAllowed?: (current: Chat) => Promise<void>,
      ) => {
        await assertAllowed?.(liveChat);
        liveChat = { ...liveChat, workspaceId: targetWorkspaceId };
        return liveChat;
      },
    } as unknown as ChatApplicationDependencies["chatStore"],
    configStore: {
      getWorkspace: async (id: string) =>
        id === wsNoWs.id ? wsNoWs : id === wsProject.id ? wsProject : null,
    } as ChatApplicationDependencies["configStore"],
    designCanvasCarry: {
      carry: async () => {
        carried += 1;
        return "carried";
      },
    },
    designRefusedWorkspaces: refusedWorkspaces,
    afterChatRemoved: async () => {
      removedOldWorkspace += 1;
    },
  });

  // Main window triggers save_refused on the No-workspace canvas.
  const refused = (await invoke(mainWindow, "designCanvas:save", liveChat.id, { version: 999 }, 0, {
    workspaceId: wsNoWs.id,
  })) as { ok: boolean; reason?: string };
  assert.equal(refused.ok, false);
  assert.equal(refused.reason, "invalid");
  assert.equal(refusedWorkspaces.has(wsNoWs.id), true);

  // Quick Chat (separate window) attempts to attach the No-workspace chat to a project: main rejects it.
  await assert.rejects(
    application.service.attachToWorkspace(liveChat.id, wsProject.id),
    /Resolve or discard the unsaved Design canvas error/u,
  );
  assert.equal(liveChat.workspaceId, wsNoWs.id, "chat remains in its No workspace");
  assert.equal(carried, 0);
  assert.equal(
    removedOldWorkspace,
    0,
    "hidden No workspace is not torn down while refused edits exist",
  );

  // Quick Chat cannot clear the main window's refusal lock.
  await invoke(quickChatWindow, "designCanvas:clearRefused", wsNoWs.id);
  assert.equal(refusedWorkspaces.has(wsNoWs.id), true);
  await assert.rejects(
    application.service.attachToWorkspace(liveChat.id, wsProject.id),
    /Resolve or discard the unsaved Design canvas error/u,
  );

  // Main window reload/reset automatically releases its refusal lock; a subsequent refusal clears on explicit discard.
  for (const reset of senderResets.get(mainWindow)?.values() ?? []) reset();
  assert.equal(refusedWorkspaces.has(wsNoWs.id), false);

  // Refuse again, then verify a succeeding save clears it; refuse a third time, then clear via designCanvas:clearRefused.
  await invoke(mainWindow, "designCanvas:save", liveChat.id, { version: 999 }, 0, {
    workspaceId: wsNoWs.id,
  });
  assert.equal(refusedWorkspaces.has(wsNoWs.id), true);
  const validSave = (await invoke(
    mainWindow,
    "designCanvas:save",
    liveChat.id,
    emptyDesignCanvas(),
    0,
    {
      workspaceId: wsNoWs.id,
    },
  )) as { ok: boolean; revision?: number };
  assert.equal(validSave.ok, true);
  assert.equal(refusedWorkspaces.has(wsNoWs.id), false);

  await invoke(
    mainWindow,
    "designCanvas:save",
    liveChat.id,
    { version: 999 },
    validSave.revision ?? 1,
    {
      workspaceId: wsNoWs.id,
    },
  );
  assert.equal(refusedWorkspaces.has(wsNoWs.id), true);
  await invoke(mainWindow, "designCanvas:clearRefused", wsNoWs.id);
  assert.equal(refusedWorkspaces.has(wsNoWs.id), false);

  // Once the main window cleared its refusal, Quick Chat's attach succeeds cleanly.
  const attached = await application.service.attachToWorkspace(liveChat.id, wsProject.id);
  assert.equal(attached.chat.workspaceId, wsProject.id);
  assert.equal(carried, 1);
  assert.equal(removedOldWorkspace, 1);
});

test("deferred invalid save interleaving with attach commit barrier returns moved without leaving a stale refusal", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-refused-race-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const dirNoWs = path.join(root, "nows");
  const dirProject = path.join(root, "project");
  const canvasDir = path.join(root, "canvases");
  await fs.mkdir(dirNoWs, { recursive: true });
  await fs.mkdir(dirProject, { recursive: true });

  const wsNoWs: Workspace = {
    id: "nows-race",
    name: "No workspace",
    folderPath: dirNoWs,
    permission: "ask",
    noWorkspace: true,
    createdAt: 1,
    updatedAt: 1,
  };
  const wsProject: Workspace = {
    id: "ws-project",
    name: "Project",
    folderPath: dirProject,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  let liveChat: Chat = {
    id: "chat-race",
    workspaceId: wsNoWs.id,
    title: "Race chat",
    providerId: "anthropic",
    model: "claude-sonnet-4-5",
    designMode: true,
    messages: [{ id: "m1", role: "user", content: "hi", createdAt: 1 }],
    createdAt: 1,
    updatedAt: 1,
  };

  const refusedWorkspaces = createDesignRefusedWorkspaces();
  const baseStore = new DesignChatCanvases({
    store: new DesignCanvasStore({ root: () => canvasDir }),
    workspaceIdOf: async (id) => (id === liveChat.id ? (liveChat.workspaceId ?? null) : null),
  });
  let releaseDeferredSave: (() => void) | null = null;
  let saveEntered!: () => void;
  const saveEnteredPromise = new Promise<void>((res) => {
    saveEntered = res;
  });
  const deferredStore: Pick<DesignChatCanvases, "get" | "save" | "update"> = {
    get: baseStore.get.bind(baseStore),
    update: baseStore.update.bind(baseStore),
    save: async (...args) => {
      saveEntered();
      await new Promise<void>((res) => {
        releaseDeferredSave = res;
      });
      return baseStore.save(...args);
    },
  };

  const handlers = new Map<string, (event: { sender: object }, ...args: unknown[]) => unknown>();
  registerDesignCanvasHandlers<{ sender: object }>({
    enabled: () => true,
    handle: (channel, handler) => {
      handlers.set(channel, handler);
    },
    store: deferredStore,
    broadcast: () => undefined,
    getChat: async (id) => (id === liveChat.id ? liveChat : null),
    grants: new DesignGrantRegistry(),
    views: new DesignCanvasViews(),
    senderOf: (event) => event.sender,
    refusedWorkspaces,
    workspaceRoot: async () => dirNoWs,
    windowFor: () => null,
    watcher: {
      set: async () => undefined,
      clear: () => undefined,
      ownWrite: () => () => undefined,
    },
    pickFile: async () => null,
    saveFile: async () => null,
    renderFrame: async () => new Uint8Array(),
    artifactPreview: async () => undefined,
    exportArtifactSource: async () => ({ saved: false, canceled: true }),
    artifactHtml: async () => undefined,
    artifactTitle: async () => undefined,
  });

  let enteredPostCheckWrite!: () => void;
  const enteredPostCheckWritePromise = new Promise<void>((res) => {
    enteredPostCheckWrite = res;
  });
  let releaseStoreWrite!: () => void;
  const releaseStoreWritePromise = new Promise<void>((res) => {
    releaseStoreWrite = res;
  });

  const application = fixture({
    chatStore: {
      get: async (id: string) => (id === liveChat.id ? liveChat : null),
      getMeta: async (id: string) =>
        id === liveChat.id
          ? {
              id: liveChat.id,
              workspaceId: liveChat.workspaceId,
              title: liveChat.title,
              createdAt: 1,
              updatedAt: 1,
            }
          : null,
      list: async () => [
        {
          id: liveChat.id,
          workspaceId: liveChat.workspaceId,
          title: liveChat.title,
          createdAt: 1,
          updatedAt: 1,
        },
      ],
      attachChatToWorkspace: async (
        _id: string,
        targetWorkspaceId: string,
        assertAllowed?: (current: Chat) => Promise<void>,
      ) => {
        await assertAllowed?.(liveChat);
        // Pause right after the final check returned and BEFORE the durable workspace write commits.
        enteredPostCheckWrite();
        await releaseStoreWritePromise;
        liveChat = { ...liveChat, workspaceId: targetWorkspaceId };
        return liveChat;
      },
    } as unknown as ChatApplicationDependencies["chatStore"],
    configStore: {
      getWorkspace: async (id: string) =>
        id === wsNoWs.id ? wsNoWs : id === wsProject.id ? wsProject : null,
    } as ChatApplicationDependencies["configStore"],
    designRefusedWorkspaces: refusedWorkspaces,
  });

  const mainWindow = { id: "main" };
  const saveHandler = handlers.get("designCanvas:save")!;
  const savePromise = Promise.resolve(
    saveHandler({ sender: mainWindow }, liveChat.id, { version: 999 }, 0, {
      workspaceId: wsNoWs.id,
    }),
  );
  await saveEnteredPromise;

  const attachPromise = application.service.attachToWorkspace(liveChat.id, wsProject.id);
  await enteredPostCheckWritePromise;
  assert.equal(refusedWorkspaces.isMoveCommitting(wsNoWs.id), true);

  // Release the invalid save while attach is paused between assertAllowed and the durable write.
  releaseDeferredSave!();
  await new Promise((res) => setTimeout(res, 10));
  assert.equal(
    refusedWorkspaces.has(wsNoWs.id),
    false,
    "invalid save waits on the commit barrier instead of marking mid-commit",
  );

  // Allow the durable write to commit: attach succeeds, save resolves `moved`, and no stale refusal remains.
  releaseStoreWrite();
  const [attached, saveResult] = await Promise.all([attachPromise, savePromise]);
  assert.equal(attached.chat.workspaceId, wsProject.id);
  assert.deepEqual(saveResult, { ok: false, reason: "moved", workspaceId: wsProject.id });
  assert.equal(refusedWorkspaces.has(wsNoWs.id), false);
});

test("deferred invalid save whose sender resets or is destroyed in flight never marks a stale workspace refusal", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-refused-dead-sender-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const canvasDir = path.join(root, "canvases");

  const liveChat: Chat = {
    id: "chat-dead-sender",
    workspaceId: "nows-dead",
    title: "Dead sender",
    providerId: "anthropic",
    model: "claude-sonnet-4-5",
    designMode: true,
    messages: [{ id: "m1", role: "user", content: "hi", createdAt: 1 }],
    createdAt: 1,
    updatedAt: 1,
  };

  const refusedWorkspaces = createDesignRefusedWorkspaces();
  const baseStore = new DesignChatCanvases({
    store: new DesignCanvasStore({ root: () => canvasDir }),
    workspaceIdOf: async () => "nows-dead",
  });
  let releaseSave: (() => void) | null = null;
  let saveStarted: (() => void) | null = null;
  const deferredStore: Pick<DesignChatCanvases, "get" | "save" | "update"> = {
    get: baseStore.get.bind(baseStore),
    update: baseStore.update.bind(baseStore),
    save: async (...args) => {
      saveStarted?.();
      await new Promise<void>((res) => {
        releaseSave = res;
      });
      return baseStore.save(...args);
    },
  };

  const handlers = new Map<string, (event: { sender: object }, ...args: unknown[]) => unknown>();
  const senderResets = new Map<object, Map<string, () => void>>();
  registerDesignCanvasHandlers<{ sender: object }>({
    enabled: () => true,
    handle: (channel, handler) => {
      handlers.set(channel, handler);
    },
    store: deferredStore,
    broadcast: () => undefined,
    getChat: async (id) => (id === liveChat.id ? liveChat : null),
    grants: new DesignGrantRegistry(),
    views: new DesignCanvasViews(),
    senderOf: (event) => event.sender,
    whenSenderResets: (event, key, reset) => {
      let map = senderResets.get(event.sender);
      if (!map) {
        map = new Map();
        senderResets.set(event.sender, map);
      }
      map.set(key, reset);
    },
    refusedWorkspaces,
    workspaceRoot: async () => root,
    windowFor: () => null,
    watcher: {
      set: async () => undefined,
      clear: () => undefined,
      ownWrite: () => () => undefined,
    },
    pickFile: async () => null,
    saveFile: async () => null,
    renderFrame: async () => new Uint8Array(),
    artifactPreview: async () => undefined,
    exportArtifactSource: async () => ({ saved: false, canceled: true }),
    artifactHtml: async () => undefined,
    artifactTitle: async () => undefined,
  });

  const saveHandler = handlers.get("designCanvas:save")!;

  // Case 1: Sender reloads/resets while `store.save` is awaiting.
  const reloadedSender = { id: "reloaded", isDestroyed: () => false };
  const started1 = new Promise<void>((res) => {
    saveStarted = res;
  });
  const save1 = Promise.resolve(
    saveHandler({ sender: reloadedSender }, liveChat.id, { version: 999 }, 0, {
      workspaceId: "nows-dead",
    }),
  );
  await started1;
  // Reset fires BEFORE `store.save` resolves invalid.
  for (const reset of senderResets.get(reloadedSender)?.values() ?? []) reset();
  releaseSave!();
  const res1 = (await save1) as { ok: boolean; reason?: string };
  assert.equal(res1.ok, false);
  assert.equal(res1.reason, "invalid");
  assert.equal(
    refusedWorkspaces.has("nows-dead"),
    false,
    "reset during await prevents marking refusal",
  );

  // Case 2: Sender is destroyed while `store.save` is awaiting (even without an extra reset event).
  let destroyed = false;
  const dyingSender = { id: "dying", isDestroyed: () => destroyed };
  const started2 = new Promise<void>((res) => {
    saveStarted = res;
  });
  const save2 = Promise.resolve(
    saveHandler({ sender: dyingSender }, liveChat.id, { version: 999 }, 0, {
      workspaceId: "nows-dead",
    }),
  );
  await started2;
  destroyed = true;
  releaseSave!();
  const res2 = (await save2) as { ok: boolean; reason?: string };
  assert.equal(res2.ok, false);
  assert.equal(res2.reason, "invalid");
  assert.equal(
    refusedWorkspaces.has("nows-dead"),
    false,
    "destroyed sender never leaves a stale refusal lock",
  );
});

test("move and delete drain queued post-turn settlement via lazyLlmLifecycleClient before canvas/store mutations", async () => {
  const queue = createPostTurnSettlementQueue({ sleep: async () => undefined });
  const events: string[] = [];
  const loadedLlm = {
    isChatBusy: () => false,
    isChatOwnedByInactiveRenderer: () => false,
    waitForChatIdle: async () => true,
    cancelChat: async (id: string) => {
      events.push(`cancel:${id}`);
      await queue.drainChat(id);
    },
    drainPostTurnSettlement: async (id: string) => {
      events.push(`drain:start:${id}`);
      await queue.drainChat(id);
      events.push(`drain:done:${id}`);
    },
    cancelWorkspaceAndSettle: async () => undefined,
    forgetDeletedChat: async () => undefined,
    resetChatWorkspaceSession: async () => undefined,
    beginChatDeletion: () => () => undefined,
    beginChatWorkspaceChange: () => () => undefined,
    beginChatCopy: () => () => undefined,
    beginChatExport: () => () => undefined,
    beginChatTurn: () => null,
    abandonChatTurn: () => false,
  };
  const lifecycle = createLazyLlmLifecycleClient({
    peekLlmClient: () => loadedLlm,
    forgetScratch: async () => undefined,
  });

  // Move: queued canvas placement must finish before designCanvasCleanup.forgetChat runs.
  let releaseMoveTask!: () => void;
  const moveTaskGate = new Promise<void>((resolve) => {
    releaseMoveTask = resolve;
  });
  queue.enqueue("chat-1", "place-canvas-artifacts", async () => {
    await moveTaskGate;
    events.push("post-turn:canvas-placed");
  });

  const sourceWorkspace: Workspace = {
    id: "workspace-1",
    name: "Source",
    folderPath: "/tmp/ws-1",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const targetWorkspace: Workspace = {
    id: "workspace-2",
    name: "Target",
    folderPath: "/tmp/ws-2",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const moveApp = fixture({
    llmClient: lifecycle,
    configStore: {
      getWorkspace: async (id: string) =>
        id === sourceWorkspace.id
          ? sourceWorkspace
          : id === targetWorkspace.id
            ? targetWorkspace
            : undefined,
    },
    designCanvasCleanup: {
      forgetChat: async (_id, _wsId, scope) => {
        events.push(`forget-canvas:${scope}`);
      },
    },
  });

  const movePromise = moveApp.service.moveEmptyToWorkspace("chat-1", "workspace-2");
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.ok(!events.includes("forget-canvas:move"), "move must wait for queued post-turn task");
  releaseMoveTask();
  await movePromise;

  assert.ok(
    events.indexOf("post-turn:canvas-placed") < events.indexOf("forget-canvas:move"),
    `expected post-turn work before forget-canvas:move, got ${JSON.stringify(events)}`,
  );

  // Delete: queued post-turn artifact task must drain before store deletions run.
  events.length = 0;
  let releaseDeleteTask!: () => void;
  const deleteTaskGate = new Promise<void>((resolve) => {
    releaseDeleteTask = resolve;
  });
  queue.enqueue("chat-1", "commit-html-artifacts", async () => {
    await deleteTaskGate;
    events.push("post-turn:html-committed");
  });

  const deleteApp = fixture({
    llmClient: lifecycle,
    subagentRunStore: {
      deleteChat: async () => {
        events.push("delete:subagents");
      },
      completeChatDeletion: async () => undefined,
      pendingChatDeletions: async () => [],
    },
  });

  const deletePromise = deleteApp.service.remove("chat-1");
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.ok(!events.includes("delete:subagents"), "delete must wait for queued post-turn task");
  releaseDeleteTask();
  await deletePromise;

  assert.ok(
    events.indexOf("post-turn:html-committed") < events.indexOf("delete:subagents"),
    `expected post-turn work before delete:subagents, got ${JSON.stringify(events)}`,
  );
});

test("chat read drains queued post-turn artifact cleanup before reporting imageArtifactRecoveryPending", async () => {
  const queue = createPostTurnSettlementQueue({ sleep: async () => undefined });
  let stagedArtifactPending = true;
  let releaseCleanup!: () => void;
  const cleanupGate = new Promise<void>((resolve) => {
    releaseCleanup = resolve;
  });
  queue.enqueue("chat-1", "remove-display-images", async () => {
    await cleanupGate;
    stagedArtifactPending = false;
  });

  const lifecycle = createLazyLlmLifecycleClient({
    peekLlmClient: () => ({
      isChatBusy: () => false,
      isChatOwnedByInactiveRenderer: () => false,
      waitForChatIdle: async () => true,
      cancelChat: async () => undefined,
      drainPostTurnSettlement: async (id) => {
        await queue.drainChat(id);
      },
      cancelWorkspaceAndSettle: async () => undefined,
      forgetDeletedChat: async () => undefined,
      resetChatWorkspaceSession: async () => undefined,
      beginChatDeletion: () => () => undefined,
      beginChatWorkspaceChange: () => () => undefined,
      beginChatCopy: () => () => undefined,
      beginChatExport: () => () => undefined,
      beginChatTurn: () => null,
      abandonChatTurn: () => false,
    }),
    forgetScratch: async () => undefined,
  });

  const app = fixture({
    llmClient: lifecycle,
    displayImageArtifactStore: {
      availability: () => ({ available: true }),
      hasPending: async () => stagedArtifactPending,
      deleteChat: async () => undefined,
    },
  });

  const readPromise = app.service.get("chat-1");
  await new Promise((resolve) => setTimeout(resolve, 10));
  releaseCleanup();
  const readResult = await readPromise;
  assert.equal(
    readResult.imageArtifactRecoveryPending,
    false,
    "completed turn with queued post-turn cleanup must not surface spurious recovery banner",
  );

  // Genuine crash-left artifact with no queued cleanup still reports recovery pending.
  stagedArtifactPending = true;
  const orphanRead = await app.service.get("chat-1");
  assert.equal(orphanRead.imageArtifactRecoveryPending, true);
});
