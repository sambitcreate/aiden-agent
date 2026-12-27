import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  NO_WORKSPACE_MOVE_TARGET,
  parseAttachToWorkspaceRequest,
} from "../../renderer/shared/chat-attach-workspace.js";
import { parseChatFirstMessage } from "../handlers/chat-first-message-params.js";
import { createChatStore } from "./chat-store-core.js";
import { createChatApplicationService } from "./chat-application-service.js";
import {
  copyScratchFilesToWorkspace,
  copyScratchFilesToWorkspaceWithRollback,
  inspectScratchFolderFiles,
} from "./chat-attach-workspace.js";
import {
  projectVisibleHistoryWithoutSkills,
  recordPiWorkspaceAttachedBoundary,
} from "./pi-compaction-session-store.js";
import type { PiSessionEntry, PiSessionPort } from "./pi-session-port.js";
import type { AgentMessage } from "@earendil-works/pi-agent-core";
import type { Api, Model } from "@earendil-works/pi-ai";
import { AidenRemoteWorkspaceService } from "./aiden-remote-workspaces.js";
import { filterRemoteVisibleWorkspaces } from "./visible-chat-projection.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";
import { createDesignCanvasCarry } from "./design-canvas/carry.js";
import { createDesignChatCleanup } from "./design-canvas/cleanup.js";
import { createDesignCanvasLoader } from "./design-canvas/lazy-main.js";
import { DesignCanvasStore } from "./design-canvas/store.js";
import { DesignCanvasViews } from "./design-canvas/views.js";
import type { Workspace } from "./types.js";
import type { DesignCanvas } from "../../renderer/shared/design-canvas/schema.js";

async function withTempDir(fn: (dir: string) => Promise<void>): Promise<void> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-attach-ws-"));
  try {
    await fn(dir);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
}

test("parseAttachToWorkspaceRequest accepts valid inputs and rejects malformed fields", () => {
  assert.deepEqual(
    parseAttachToWorkspaceRequest({
      chatId: "chat-1",
      targetWorkspaceId: "ws-1",
      fileAction: "copy",
    }),
    { chatId: "chat-1", targetWorkspaceId: "ws-1", fileAction: "copy" },
  );
  assert.deepEqual(parseAttachToWorkspaceRequest({ chatId: "chat-1", targetWorkspaceId: "ws-1" }), {
    chatId: "chat-1",
    targetWorkspaceId: "ws-1",
  });
  assert.throws(() => parseAttachToWorkspaceRequest({ chatId: "", targetWorkspaceId: "ws-1" }));
  assert.throws(() =>
    parseAttachToWorkspaceRequest({
      chatId: "chat-1",
      targetWorkspaceId: "ws-1",
      fileAction: "delete",
    }),
  );
  assert.throws(() =>
    parseAttachToWorkspaceRequest({ chatId: "chat-1", targetWorkspaceId: "ws-1", extra: true }),
  );
  assert.deepEqual(parseAttachToWorkspaceRequest({ chatId: "chat-1", toNoWorkspace: true }), {
    chatId: "chat-1",
    toNoWorkspace: true,
  });
  // A fresh No workspace folder has nowhere to copy files from, and one target only.
  assert.throws(() =>
    parseAttachToWorkspaceRequest({ chatId: "chat-1", toNoWorkspace: true, fileAction: "copy" }),
  );
  assert.throws(() =>
    parseAttachToWorkspaceRequest({
      chatId: "chat-1",
      toNoWorkspace: true,
      targetWorkspaceId: "ws-1",
    }),
  );
  assert.throws(() => parseAttachToWorkspaceRequest({ chatId: "chat-1", toNoWorkspace: false }));
});

test("parseChatFirstMessage parses ephemeral flag and rejects ephemeral + worktree", () => {
  const draftId = "11111111-1111-4111-8111-111111111111";
  const parsed = parseChatFirstMessage({
    draftId,
    workspaceId: "default",
    turnId: "turn-1",
    ephemeral: true,
    message: { role: "user", content: "Quick question" },
  });
  assert.equal(parsed.ephemeral, true);

  assert.throws(() =>
    parseChatFirstMessage({
      draftId,
      workspaceId: "default",
      turnId: "turn-1",
      ephemeral: true,
      worktree: {
        sourceWorkspaceId: "default",
        baseRef: "main",
        fromOrigin: false,
        idempotencyKey: draftId,
      },
      message: { role: "user", content: "Quick question" },
    }),
  );
});

test("inspectScratchFolderFiles lists regular files and skips symlinks, .git, and .aiden", async () => {
  await withTempDir(async (dir) => {
    const scratch = path.join(dir, "scratch");
    await fs.mkdir(path.join(scratch, "sub"), { recursive: true });
    await fs.mkdir(path.join(scratch, ".git"), { recursive: true });
    await fs.mkdir(path.join(scratch, ".aiden"), { recursive: true });
    await fs.writeFile(path.join(scratch, "notes.md"), "hello");
    await fs.writeFile(path.join(scratch, "sub", "data.json"), '{"ok":true}');
    await fs.writeFile(path.join(scratch, ".DS_Store"), "junk");
    await fs.writeFile(path.join(scratch, ".git", "config"), "ignored");
    await fs.writeFile(path.join(scratch, ".aiden", "hooks.json"), "ignored");
    await fs.symlink(path.join(scratch, "notes.md"), path.join(scratch, "link.md"));

    const result = await inspectScratchFolderFiles(scratch);
    assert.equal(result.hasFiles, true);
    assert.equal(result.truncated, false);
    assert.deepEqual(
      result.entries.map((entry) => entry.relativePath),
      ["notes.md", "sub/data.json"],
    );
    assert.equal(result.totalBytes, Buffer.byteLength("hello") + Buffer.byteLength('{"ok":true}'));

    const missing = await inspectScratchFolderFiles(path.join(dir, "does-not-exist"));
    assert.equal(missing.hasFiles, false);
    assert.deepEqual(missing.entries, []);
  });
});

test("copyScratchFilesToWorkspace copies cleanly and uses collision-free subfolder when files exist", async () => {
  await withTempDir(async (dir) => {
    const scratch = path.join(dir, "scratch");
    const project = path.join(dir, "project");
    await fs.mkdir(scratch, { recursive: true });
    await fs.mkdir(project, { recursive: true });
    await fs.writeFile(path.join(scratch, "notes.md"), "draft notes");

    // No collision: copied directly into project root.
    const copiedDirect = await copyScratchFilesToWorkspace(scratch, project);
    assert.deepEqual(copiedDirect, ["notes.md"]);
    assert.equal(await fs.readFile(path.join(project, "notes.md"), "utf8"), "draft notes");

    // Collision: existing notes.md must NOT be overwritten; falls back to aiden-scratch/.
    await fs.writeFile(path.join(scratch, "notes.md"), "newer scratch notes");
    const copiedSubfolder = await copyScratchFilesToWorkspace(scratch, project);
    assert.deepEqual(copiedSubfolder, ["aiden-scratch/notes.md"]);
    assert.equal(await fs.readFile(path.join(project, "notes.md"), "utf8"), "draft notes");
    assert.equal(
      await fs.readFile(path.join(project, "aiden-scratch", "notes.md"), "utf8"),
      "newer scratch notes",
    );
  });
});

test("a copy names each file's path in the scratch folder and where it landed, so frames can follow their files", async () => {
  await withTempDir(async (dir) => {
    const scratch = path.join(dir, "scratch");
    const project = path.join(dir, "project");
    await fs.mkdir(path.join(scratch, "design"), { recursive: true });
    await fs.mkdir(path.join(project, "design"), { recursive: true });
    await fs.writeFile(path.join(scratch, "design", "a.html"), "<p>a</p>");
    // The project already has a design/ folder, so the copy goes under aiden-scratch/.
    const copy = await copyScratchFilesToWorkspaceWithRollback(scratch, project);
    assert.deepEqual(copy.copied, [{ from: "design/a.html", to: "aiden-scratch/design/a.html" }]);
    assert.deepEqual(copy.copiedPaths, ["aiden-scratch/design/a.html"]);
  });
});

test("ephemeral chat stays hidden from listRegular, promotes cleanly, and attaches in-place to a workspace", async () => {
  await withTempDir(async (dir) => {
    const storeDir = path.join(dir, "chats");
    const scratchDir = path.join(dir, "chat-folders", "quick-owl");
    const projectDir = path.join(dir, "my-project");
    await fs.mkdir(scratchDir, { recursive: true });
    await fs.mkdir(projectDir, { recursive: true });
    await fs.writeFile(path.join(scratchDir, "plan.md"), "# Plan");

    const chatStore = createChatStore(
      async () => {
        await fs.mkdir(storeDir, { recursive: true });
        return storeDir;
      },
      async (id) => id,
    );

    const workspaces = new Map<string, Workspace>([
      [
        "nows-1",
        {
          id: "nows-1",
          name: "No workspace",
          folderPath: scratchDir,
          permission: "ask",
          noWorkspace: true,
          createdAt: 1,
          updatedAt: 1,
        },
      ],
      [
        "ws-project",
        {
          id: "ws-project",
          name: "My Project",
          folderPath: projectDir,
          permission: "ask",
          createdAt: 1,
          updatedAt: 1,
        },
      ],
    ]);

    let busy = false;
    const recordedBoundaries: Array<{
      chatId: string;
      targetWorkspaceId: string;
      copiedPaths?: readonly string[];
    }> = [];
    const revokedDesign: string[] = [];
    const releasedContext: string[] = [];
    const invalidatedWorkspaceContext: string[] = [];
    const resetSessions: string[] = [];
    const deletedMemory: string[] = [];
    const releasedWorkspaces: string[] = [];
    const carried: unknown[] = [];
    const workspaceOperationRegistry = new WorkspaceOperationRegistry();

    const service = createChatApplicationService({
      chatStore,
      configStore: {
        getWorkspace: async (id) => workspaces.get(id),
      },
      llmClient: {
        isChatOwnedByInactiveRenderer: () => false,
        isChatBusy: () => busy,
        waitForChatIdle: async () => true,
        requiresAppendReconciliation: () => false,
        markAppendReconciliationRequired: () => undefined,
        clearAppendReconciliationRequired: () => undefined,
        beginChatWorkspaceChange: () => (busy ? null : () => undefined),
        beginChatDeletion: () => () => undefined,
        cancelChat: async () => undefined,
        drainPostTurnSettlement: async () => undefined,
      },
      displayImageArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      generativeUiArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry,
      subagentRunStore: {
        deleteChat: async () => undefined,
        completeChatDeletion: async () => undefined,
        pendingChatDeletions: async () => [],
      },
      piRuntimeEffectStore: { deleteChat: async () => undefined },
      piCompactionSessionStore: {
        deleteChat: async () => undefined,
        recordWorkspaceAttached: async (chatId, info) => {
          recordedBoundaries.push({
            chatId,
            targetWorkspaceId: info.targetWorkspaceId,
            copiedPaths: info.copiedPaths,
          });
          return true;
        },
      },
      designGrants: { revokeChat: (id) => revokedDesign.push(id) },
      designCanvasCarry: {
        carry: async (input) => {
          // The hidden workspace (and its canvas) must still be there to read.
          carried.push({
            ...input,
            hiddenReleased: releasedWorkspaces.includes(input.fromWorkspaceId),
          });
          return "carried";
        },
      },
      releaseChatContext: (id) => releasedContext.push(id),
      invalidateChatWorkspaceContext: (id) => invalidatedWorkspaceContext.push(id),
      resetChatWorkspaceSession: async (id) => {
        resetSessions.push(id);
      },
      memoryStore: {
        deleteSourceChat: async (id) => {
          deletedMemory.push(id);
          return 1;
        },
      },
      afterChatRemoved: async (wsId) => {
        // Real releaseNoWorkspaceAfterChat calls cancelAndSettle(oldWorkspaceId).
        // Admissions MUST already be released here or this deadlocks until timeout.
        await workspaceOperationRegistry.cancelAndSettle(wsId, { timeoutMs: 500 });
        releasedWorkspaces.push(wsId);
      },
      assertManagedWorktreeAdmission: async () => undefined,
      logError: () => undefined,
    });

    const owner = {
      documentId: "doc-1",
      isDestroyed: () => false,
      onInvalidated: () => () => undefined,
    };

    const chatId = "22222222-2222-4222-8222-222222222222";
    const created = await chatStore.createWithFirstMessage({
      id: chatId,
      workspaceId: "nows-1",
      ephemeral: true,
      turnId: "turn-1",
      fingerprint: "fp-1",
      message: { id: "msg-1", content: "Draft a plan" },
      assertCurrent: () => undefined,
    });
    assert.equal(created.ephemeral, true);

    // Ephemeral chat is in raw list() (so GC keeps its journal) but hidden from listRegular().
    assert.equal(
      (await chatStore.list()).some((m) => m.id === chatId),
      true,
    );
    assert.equal(
      (await chatStore.listRegular()).some((m) => m.id === chatId),
      false,
    );

    // Busy chat refuses attach.
    busy = true;
    await assert.rejects(
      () => service.attachToWorkspace(chatId, "ws-project", { fileAction: "copy", owner }),
      /Finish or stop the current response/u,
    );
    busy = false;

    // Inspect finds scratch file.
    const inspected = await service.inspectAttachFiles(chatId);
    assert.equal(inspected.hasFiles, true);
    assert.deepEqual(
      inspected.entries.map((e) => e.relativePath),
      ["plan.md"],
    );

    // Omitting fileAction when scratch files exist must reject without mutating chat or trashing scratch files.
    await assert.rejects(
      () => service.attachToWorkspace(chatId, "ws-project", { owner }),
      /Choose whether to copy them/u,
    );
    assert.equal((await chatStore.get(chatId))?.workspaceId, "nows-1");
    assert.equal((await chatStore.get(chatId))?.ephemeral, true);
    assert.equal(await fs.readFile(path.join(scratchDir, "plan.md"), "utf8"), "# Plan");
    assert.deepEqual(releasedWorkspaces, []);

    // Attach in-place with owner + fileAction: "copy" (verifies zero self-deadlock on cancelAndSettle).
    const attached = await service.attachToWorkspace(chatId, "ws-project", {
      fileAction: "copy",
      owner,
    });
    assert.equal(attached.chat.workspaceId, "ws-project");
    assert.equal(attached.chat.ephemeral, undefined);
    assert.equal(attached.oldWorkspaceId, "nows-1");
    assert.deepEqual(attached.copiedPaths, ["plan.md"]);
    assert.equal(await fs.readFile(path.join(projectDir, "plan.md"), "utf8"), "# Plan");
    assert.notEqual(attached.chat.summaryRevision, created.summaryRevision);

    // Now visible in listRegular under ws-project, with all caches/boundaries updated
    // and destructive releaseChatContext (spending wipe) NOT called on attach.
    assert.equal(
      (await chatStore.listRegular("ws-project")).some((m) => m.id === chatId),
      true,
    );
    assert.deepEqual(recordedBoundaries, [
      { chatId, targetWorkspaceId: "ws-project", copiedPaths: ["plan.md"] },
    ]);
    assert.deepEqual(revokedDesign, [chatId]);
    assert.deepEqual(releasedContext, []);
    assert.deepEqual(invalidatedWorkspaceContext, [chatId]);
    assert.deepEqual(resetSessions, [chatId]);
    assert.deepEqual(deletedMemory, [chatId]);
    assert.deepEqual(releasedWorkspaces, ["nows-1"]);
    // The chat's canvas follows its copied files before its hidden workspace goes.
    assert.deepEqual(carried, [
      {
        chatId,
        label: attached.chat.title,
        fromWorkspaceId: "nows-1",
        toWorkspaceId: "ws-project",
        copied: [{ from: "plan.md", to: "plan.md" }],
        hiddenReleased: false,
      },
    ]);
    assert.equal(attached.canvasCarried, undefined);

    // Second ephemeral chat tests promoteEphemeral + sweepOrphanedEphemeralChats.
    const savedId = "33333333-3333-4333-8333-333333333333";
    const orphanId = "44444444-4444-4444-8444-444444444444";
    await chatStore.create({ id: savedId, workspaceId: "nows-1", ephemeral: true });
    await chatStore.create({ id: orphanId, workspaceId: "nows-1", ephemeral: true });
    const promoted = await service.promoteEphemeral(savedId);
    assert.equal(promoted.ephemeral, undefined);
    assert.equal(
      (await chatStore.listRegular()).some((m) => m.id === savedId),
      true,
    );

    const swept = await service.sweepOrphanedEphemeralChats();
    assert.equal(swept, 1);
    assert.equal(await chatStore.get(orphanId), null);
    assert.notEqual(await chatStore.get(savedId), null);
    // Deletion of orphan DID invoke releaseChatContext.
    assert.deepEqual(releasedContext, [orphanId]);
  });
});

test("copyScratchFilesToWorkspaceWithRollback removes created files and dirs on rollback", async () => {
  await withTempDir(async (dir) => {
    const scratch = path.join(dir, "scratch");
    const project = path.join(dir, "project");
    await fs.mkdir(path.join(scratch, "nested"), { recursive: true });
    await fs.mkdir(project, { recursive: true });
    await fs.writeFile(path.join(scratch, "nested", "draft.txt"), "hello");

    const tx = await copyScratchFilesToWorkspaceWithRollback(scratch, project);
    assert.deepEqual(tx.copiedPaths, ["nested/draft.txt"]);
    assert.equal(await fs.readFile(path.join(project, "nested", "draft.txt"), "utf8"), "hello");

    await tx.rollback();
    await assert.rejects(() => fs.lstat(path.join(project, "nested", "draft.txt")));
    await assert.rejects(() => fs.lstat(path.join(project, "nested")));
  });
});

test("recordPiWorkspaceAttachedBoundary survives both normal context and skill-free projection", async () => {
  const entries: PiSessionEntry[] = [];
  let seq = 0;
  const session: PiSessionPort = {
    async appendMessage(message: AgentMessage) {
      const id = `entry-${++seq}`;
      const parentId = entries.length > 0 ? entries[entries.length - 1]!.id : null;
      entries.push({ type: "message", id, parentId, seq, timestamp: Date.now(), message });
      return id;
    },
    async appendCustomEntry(customType: string, data?: unknown) {
      const id = `entry-${++seq}`;
      const parentId = entries.length > 0 ? entries[entries.length - 1]!.id : null;
      entries.push({ type: "custom", id, parentId, seq, timestamp: Date.now(), customType, data });
      return id;
    },
    async appendCompaction() {
      throw new Error("unused");
    },
    async appendBranchSummary() {
      throw new Error("unused");
    },
    async importBranch() {
      throw new Error("unused");
    },
    async getBranch() {
      return [...entries];
    },
    async getEntries() {
      return [...entries];
    },
    async buildContext(given) {
      const branch = given ?? entries;
      const messages = branch.filter((e) => e.type === "message").map((e) => e.message);
      return { messages, thinkingLevel: "off", model: null, activeToolNames: null };
    },
    async getLeafId() {
      return entries.length > 0 ? entries[entries.length - 1]!.id : null;
    },
    async getMetadata() {
      return { id: "chat-1", createdAt: 1 };
    },
    async moveTo() {
      return undefined;
    },
    withEntryProjectors() {
      return session;
    },
  };

  // Chronological placement: attach after u1, then add u2 and u3 -> skill-free keeps note after u1 (NOT after u3).
  await session.appendCustomEntry("aiden.chat-message.v1", { chatMessageId: "u1" });
  await recordPiWorkspaceAttachedBoundary(session, {
    targetWorkspaceId: "ws-proj",
    targetWorkspaceName: "My Repo",
    targetFolderPath: "/tmp/my-repo",
    copiedPaths: ["notes.md"],
  });
  await session.appendCustomEntry("aiden.chat-message.v1", { chatMessageId: "u2" });
  await session.appendCustomEntry("aiden.chat-message.v1", { chatMessageId: "u3" });

  const normalContext = await session.buildContext();
  assert.equal(normalContext.messages.length, 1);
  const normalText = JSON.stringify(normalContext.messages[0]);
  assert.match(normalText, /My Repo/);
  assert.match(normalText, /notes\.md/);

  const dummyModel = {
    id: "m",
    api: "openai-completions",
    provider: "openai",
  } as unknown as Model<Api>;
  const projected = await projectVisibleHistoryWithoutSkills(
    session,
    [
      { id: "u1", role: "user", content: "first turn", createdAt: 1 },
      { id: "u2", role: "user", content: "second turn", createdAt: 2 },
      { id: "u3", role: "user", content: "third turn", createdAt: 3 },
    ],
    dummyModel,
  );
  const skillFreeContext = await projected.buildContext();
  assert.equal(skillFreeContext.messages.length, 4);
  assert.match(JSON.stringify(skillFreeContext.messages[0]), /first turn/);
  const boundaryText = JSON.stringify(skillFreeContext.messages[1]);
  assert.match(boundaryText, /My Repo/);
  assert.match(boundaryText, /notes\.md/);
  assert.match(JSON.stringify(skillFreeContext.messages[2]), /second turn/);
  assert.match(JSON.stringify(skillFreeContext.messages[3]), /third turn/);

  // A replaced folder and a move to a private folder each name the new place,
  // and survive the skill-free projection the same way.
  await recordPiWorkspaceAttachedBoundary(session, {
    targetWorkspaceId: "ws-proj",
    targetWorkspaceName: "My Repo",
    targetFolderPath: "/tmp/my-repo-restored",
    from: "folder-changed",
  });
  await recordPiWorkspaceAttachedBoundary(session, {
    targetWorkspaceId: "nows-9",
    targetWorkspaceName: "No workspace",
    targetFolderPath: "/tmp/chat-folders/calm-moon",
    from: "workspace",
    toPrivateFolder: true,
  });
  const laterProjected = await projectVisibleHistoryWithoutSkills(
    session,
    [
      { id: "u1", role: "user", content: "first turn", createdAt: 1 },
      { id: "u2", role: "user", content: "second turn", createdAt: 2 },
      { id: "u3", role: "user", content: "third turn", createdAt: 3 },
    ],
    dummyModel,
  );
  const laterTexts = (await laterProjected.buildContext()).messages.map((message) =>
    JSON.stringify(message),
  );
  const restored = laterTexts.filter((text) => text.includes("/tmp/my-repo-restored"));
  const privateFolder = laterTexts.filter((text) => text.includes("/tmp/chat-folders/calm-moon"));
  assert.equal(restored.length, 1);
  assert.equal(privateFolder.length, 1);
  // Neither later boundary claims to come from a temporary private folder.
  assert.doesNotMatch(restored[0]!, /temporary private folder/);
  assert.doesNotMatch(privateFolder[0]!, /temporary private folder/);
});

test("inspectScratchFolderFiles skips protected agent-config files identically to copy", async () => {
  await withTempDir(async (dir) => {
    const scratch = path.join(dir, "scratch");
    await fs.mkdir(path.join(scratch, ".claude"), { recursive: true });
    await fs.mkdir(path.join(scratch, ".codex"), { recursive: true });
    await fs.writeFile(path.join(scratch, ".claude", "settings.json"), "{}");
    await fs.writeFile(path.join(scratch, ".codex", "config.toml"), "");
    await fs.writeFile(path.join(scratch, "visible.md"), "ok");

    const inspected = await inspectScratchFolderFiles(scratch);
    assert.deepEqual(
      inspected.entries.map((e) => e.relativePath),
      ["visible.md"],
    );
  });
});

test("legacy shared No-workspace folder refuses copying sibling chats' files and attaches cleanly without copying", async () => {
  await withTempDir(async (dir) => {
    const storeDir = path.join(dir, "chats");
    const legacyScratchDir = path.join(dir, "legacy-nows");
    const projectDir = path.join(dir, "project");
    await fs.mkdir(storeDir, { recursive: true });
    await fs.mkdir(legacyScratchDir, { recursive: true });
    await fs.mkdir(projectDir, { recursive: true });
    await fs.writeFile(path.join(legacyScratchDir, "other-chat.txt"), "belongs to sibling");

    const chatStore = createChatStore(async () => storeDir);
    const carried: unknown[] = [];
    const canvases = new DesignCanvasStore({ root: () => path.join(dir, "canvases") });
    const workspaces: Record<string, Workspace> = {
      "nows-legacy": {
        id: "nows-legacy",
        name: "No workspace",
        folderPath: legacyScratchDir,
        permission: "ask",
        noWorkspace: true,
        createdAt: 1,
        updatedAt: 1,
      },
      "ws-project": {
        id: "ws-project",
        name: "Project",
        folderPath: projectDir,
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      },
    };
    const service = createChatApplicationService({
      chatStore,
      configStore: { getWorkspace: async (id) => workspaces[id] ?? null },
      llmClient: {
        isChatOwnedByInactiveRenderer: () => false,
        isChatBusy: () => false,
        waitForChatIdle: async () => true,
        requiresAppendReconciliation: () => false,
        markAppendReconciliationRequired: () => undefined,
        clearAppendReconciliationRequired: () => undefined,
        beginChatWorkspaceChange: () => () => undefined,
        beginChatDeletion: () => () => undefined,
        cancelChat: async () => undefined,
        drainPostTurnSettlement: async () => undefined,
      },
      displayImageArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      generativeUiArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      subagentRunStore: {
        deleteChat: async () => undefined,
        completeChatDeletion: async () => undefined,
        pendingChatDeletions: async () => [],
      },
      piRuntimeEffectStore: { deleteChat: async () => undefined },
      piCompactionSessionStore: { deleteChat: async () => undefined },
      designCanvasCarry: {
        carry: async (input) => {
          carried.push(input);
          return "carried";
        },
      },
      designCanvasCleanup: createDesignChatCleanup({
        store: canvases,
        views: new DesignCanvasViews(),
      }),
      assertManagedWorktreeAdmission: async () => undefined,
      logError: () => undefined,
    });

    const chatA = "55555555-5555-4555-8555-555555555555";
    const chatB = "66666666-6666-4666-8666-666666666666";
    await chatStore.create({ id: chatA, workspaceId: "nows-legacy" });
    await chatStore.create({ id: chatB, workspaceId: "nows-legacy" });
    // The shared canvas: chat A's own empty page and its artifact, chat B on Page 1.
    await canvases.update(
      "nows-legacy",
      (current): DesignCanvas => ({
        ...current,
        pages: [...current.pages, { id: "page-a", name: "A", namedFor: chatA }],
        chatPages: { [chatA]: "page-a", [chatB]: "page-1" },
        frames: [
          {
            id: "art-a",
            kind: "artifact",
            mediaId: "m",
            chatId: chatA,
            title: "art",
            x: 0,
            y: 0,
            w: 100,
            h: 100,
            pageId: "page-1",
            createdBy: "aiden",
          },
        ],
      }),
    );

    // Must not list sibling chats' files for carry-over or trash.
    const inspected = await service.inspectAttachFiles(chatA);
    assert.equal(inspected.hasFiles, false);
    assert.deepEqual(inspected.entries, []);

    // Explicitly requesting copy on a shared legacy folder is refused.
    await assert.rejects(
      () => service.attachToWorkspace(chatA, "ws-project", { fileAction: "copy" }),
      /shares a legacy No workspace folder/u,
    );

    // Attaching with omitted fileAction moves only chatA and leaves sibling files untouched.
    const attached = await service.attachToWorkspace(chatA, "ws-project");
    assert.equal(attached.chat.workspaceId, "ws-project");
    assert.deepEqual(attached.copiedPaths, []);
    await assert.rejects(() => fs.lstat(path.join(projectDir, "other-chat.txt")));
    assert.equal(
      await fs.readFile(path.join(legacyScratchDir, "other-chat.txt"), "utf8"),
      "belongs to sibling",
    );
    // A legacy folder shared with other chats keeps its canvas for them, without chat A on it.
    assert.deepEqual(carried, []);
    const shared = await canvases.get("nows-legacy");
    assert.deepEqual(shared.chatPages, { [chatB]: "page-1" });
    assert.deepEqual(
      shared.pages.map((page) => page.id),
      ["page-1"],
      "chat A's empty page goes",
    );
    assert.deepEqual(shared.frames, []);
  });
});

test("a canvas that cannot come along does not stop the attach, and the result says it stayed behind", async () => {
  await withTempDir(async (dir) => {
    const storeDir = path.join(dir, "chats");
    const projectDir = path.join(dir, "project");
    await fs.mkdir(projectDir, { recursive: true });
    const workspaces: Record<string, Workspace> = {
      "ws-project": {
        id: "ws-project",
        name: "Project",
        folderPath: projectDir,
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      },
    };
    for (const hidden of ["nows-large", "nows-broken", "nows-trash"]) {
      const folderPath = path.join(dir, hidden);
      await fs.mkdir(folderPath, { recursive: true });
      await fs.writeFile(path.join(folderPath, `${hidden}.md`), "draft");
      workspaces[hidden] = {
        id: hidden,
        name: "No workspace",
        folderPath,
        permission: "ask",
        noWorkspace: true,
        createdAt: 1,
        updatedAt: 1,
      };
    }
    const chatStore = createChatStore(async () => {
      await fs.mkdir(storeDir, { recursive: true });
      return storeDir;
    });
    const logged: string[] = [];
    const carriedFrom: Array<{
      from: string;
      copied: ReadonlyArray<{ from: string; to: string }>;
    }> = [];
    const service = createChatApplicationService({
      chatStore,
      configStore: { getWorkspace: async (id) => workspaces[id] ?? null },
      llmClient: {
        isChatOwnedByInactiveRenderer: () => false,
        isChatBusy: () => false,
        waitForChatIdle: async () => true,
        requiresAppendReconciliation: () => false,
        markAppendReconciliationRequired: () => undefined,
        clearAppendReconciliationRequired: () => undefined,
        beginChatWorkspaceChange: () => () => undefined,
        beginChatDeletion: () => () => undefined,
        cancelChat: async () => undefined,
        drainPostTurnSettlement: async () => undefined,
      },
      displayImageArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      generativeUiArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      subagentRunStore: {
        deleteChat: async () => undefined,
        completeChatDeletion: async () => undefined,
        pendingChatDeletions: async () => [],
      },
      piRuntimeEffectStore: { deleteChat: async () => undefined },
      piCompactionSessionStore: { deleteChat: async () => undefined },
      designCanvasCarry: {
        carry: async (input) => {
          carriedFrom.push({ from: input.fromWorkspaceId, copied: input.copied });
          if (input.fromWorkspaceId === "nows-broken") throw new Error("disk full");
          if (input.fromWorkspaceId === "nows-trash") return "carried";
          return "too-large";
        },
      },
      assertManagedWorktreeAdmission: async () => undefined,
      logError: (_scope, message) => logged.push(message),
    });

    const large = "77777777-7777-4777-8777-777777777777";
    const broken = "88888888-8888-4888-8888-888888888888";
    await chatStore.create({ id: large, workspaceId: "nows-large" });
    await chatStore.create({ id: broken, workspaceId: "nows-broken" });

    const tooLarge = await service.attachToWorkspace(large, "ws-project", { fileAction: "copy" });
    assert.equal(tooLarge.chat.workspaceId, "ws-project");
    assert.equal(tooLarge.canvasCarried, false);
    assert.deepEqual(logged, []);

    const failed = await service.attachToWorkspace(broken, "ws-project", { fileAction: "copy" });
    assert.equal(failed.chat.workspaceId, "ws-project");
    assert.deepEqual(failed.copiedPaths, ["nows-broken.md"], "the copied files stay");
    assert.equal(failed.canvasCarried, false);
    assert.equal(logged.length, 1);

    // Files sent to the Trash still bring the canvas: notes, visuals and comments
    // come along, with no copied files for page frames to follow.
    const trashed = "99999999-9999-4999-8999-999999999999";
    await chatStore.create({ id: trashed, workspaceId: "nows-trash" });
    const viaTrash = await service.attachToWorkspace(trashed, "ws-project", {
      fileAction: "trash",
    });
    assert.equal(viaTrash.chat.workspaceId, "ws-project");
    assert.deepEqual(carriedFrom[carriedFrom.length - 1], { from: "nows-trash", copied: [] });
    assert.equal(viaTrash.canvasCarried, undefined);
  });
});

test("a project chat moves with its history to another workspace or a fresh No workspace, and its files stay", async () => {
  await withTempDir(async (dir) => {
    const storeDir = path.join(dir, "chats");
    const oldProjectDir = path.join(dir, "old-project");
    const otherProjectDir = path.join(dir, "other-project");
    await fs.mkdir(oldProjectDir, { recursive: true });
    await fs.mkdir(otherProjectDir, { recursive: true });
    await fs.writeFile(path.join(oldProjectDir, "notes.md"), "stays here");

    const chatStore = createChatStore(async () => {
      await fs.mkdir(storeDir, { recursive: true });
      return storeDir;
    });
    const workspaces = new Map<string, Workspace>([
      [
        "ws-old",
        {
          id: "ws-old",
          name: "Old",
          folderPath: oldProjectDir,
          permission: "ask",
          createdAt: 1,
          updatedAt: 1,
        },
      ],
      [
        "ws-other",
        {
          id: "ws-other",
          name: "Other",
          folderPath: otherProjectDir,
          permission: "ask",
          createdAt: 1,
          updatedAt: 1,
        },
      ],
    ]);
    let noWorkspaceCount = 0;
    let failSave = false;
    const boundaries: Array<{
      chatId: string;
      targetWorkspaceId: string;
      from?: string;
      toPrivateFolder?: boolean;
    }> = [];
    const unboundTasks: string[] = [];
    const released: string[] = [];
    const memory: string[] = [];
    const reserved = new Set<string>();
    const service = createChatApplicationService({
      chatStore: {
        ...chatStore,
        attachChatToWorkspace: async (
          ...args: Parameters<typeof chatStore.attachChatToWorkspace>
        ) => {
          if (failSave) throw new Error("disk full");
          return chatStore.attachChatToWorkspace(...args);
        },
      },
      configStore: { getWorkspace: async (id) => workspaces.get(id) },
      llmClient: {
        isChatOwnedByInactiveRenderer: () => false,
        isChatBusy: () => false,
        waitForChatIdle: async () => true,
        requiresAppendReconciliation: () => false,
        markAppendReconciliationRequired: () => undefined,
        clearAppendReconciliationRequired: () => undefined,
        beginChatWorkspaceChange: () => () => undefined,
        beginChatDeletion: () => () => undefined,
        cancelChat: async () => undefined,
        drainPostTurnSettlement: async () => undefined,
      },
      displayImageArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      generativeUiArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      subagentRunStore: {
        deleteChat: async () => undefined,
        completeChatDeletion: async () => undefined,
        pendingChatDeletions: async () => [],
      },
      piRuntimeEffectStore: { deleteChat: async () => undefined },
      piCompactionSessionStore: {
        deleteChat: async () => undefined,
        recordWorkspaceAttached: async (chatId, info) => {
          boundaries.push({
            chatId,
            targetWorkspaceId: info.targetWorkspaceId,
            ...(info.from ? { from: info.from } : {}),
            ...(info.toPrivateFolder ? { toPrivateFolder: true } : {}),
          });
          return true;
        },
      },
      reserveNoWorkspace: async () => {
        noWorkspaceCount += 1;
        const folderPath = path.join(dir, "chat-folders", `private-${noWorkspaceCount}`);
        await fs.mkdir(folderPath, { recursive: true });
        const created: Workspace = {
          id: `nows-${noWorkspaceCount}`,
          name: "No workspace",
          folderPath,
          permission: "ask",
          noWorkspace: true,
          createdAt: 1,
          updatedAt: 1,
        };
        workspaces.set(created.id, created);
        reserved.add(created.id);
        return { workspace: created, release: () => reserved.delete(created.id) };
      },
      afterChatRemoved: async (workspaceId) => {
        // Cleanup must still hold the reservation, or a paired device's new
        // chat could claim the folder while it is being removed.
        released.push(reserved.has(workspaceId) ? `${workspaceId} (still reserved)` : workspaceId);
      },
      memoryStore: {
        deleteSourceChat: async (id, scope) => {
          memory.push(
            `facts-and-index:${id}@${scope ? `${scope.kind}/${scope.id}` : "every scope"}`,
          );
          return 0;
        },
        deleteSourceChatDocuments: async (id) => {
          memory.push(`index-only:${id}`);
        },
      },
      scheduledTasks: {
        releaseOriginChat: async () => {
          throw new Error("a move is not a deletion");
        },
        releaseMovedChat: async (chatId) => {
          unboundTasks.push(chatId);
        },
      },
      // The old folder may be gone: leaving a missing folder is the point.
      workspaceFolderMissing: async (workspace) => workspace.id === "ws-old",
      assertManagedWorktreeAdmission: async () => undefined,
      logError: () => undefined,
    });

    const chatId = "77777777-7777-4777-8777-777777777777";
    await chatStore.createWithFirstMessage({
      id: chatId,
      workspaceId: "ws-old",
      turnId: "turn-1",
      fingerprint: "fp-1",
      message: { id: "msg-1", content: "Refactor the parser" },
      assertCurrent: () => undefined,
    });

    // Scratch-file choices belong to No workspace chats only.
    await assert.rejects(
      () => service.attachToWorkspace(chatId, "ws-other", { fileAction: "copy" }),
      /carry files/u,
    );

    // Project to project: the conversation moves, the files do not.
    const moved = await service.attachToWorkspace(chatId, "ws-other");
    assert.equal(moved.chat.workspaceId, "ws-other");
    assert.deepEqual(
      moved.chat.messages.map((message) => message.content),
      ["Refactor the parser"],
    );
    assert.deepEqual(moved.copiedPaths, []);
    assert.equal(await fs.readFile(path.join(oldProjectDir, "notes.md"), "utf8"), "stays here");
    await assert.rejects(() => fs.lstat(path.join(otherProjectDir, "notes.md")));
    // A project workspace is never released with a chat that leaves it.
    assert.deepEqual(released, []);

    // A failed move to No workspace lets go of the folder it made.
    failSave = true;
    await assert.rejects(
      () => service.attachToWorkspace(chatId, NO_WORKSPACE_MOVE_TARGET),
      /disk full/u,
    );
    failSave = false;
    assert.deepEqual(released, ["nows-1 (still reserved)"]);
    assert.equal(reserved.has("nows-1"), false);
    assert.equal((await chatStore.get(chatId))?.workspaceId, "ws-other");

    // Project to a fresh No workspace folder of its own.
    const private2 = await service.attachToWorkspace(chatId, NO_WORKSPACE_MOVE_TARGET);
    assert.equal(private2.chat.workspaceId, "nows-2");
    assert.deepEqual(released, ["nows-1 (still reserved)"]);
    await assert.rejects(
      () => service.attachToWorkspace(chatId, NO_WORKSPACE_MOVE_TARGET),
      /already in No workspace/u,
    );

    // Back to a project: only the facts it saved in the shared No workspace
    // memory go, never the ones it saved in ws-old or ws-other.
    const back = await service.attachToWorkspace(chatId, "ws-other");
    assert.equal(back.chat.workspaceId, "ws-other");
    assert.deepEqual(released, ["nows-1 (still reserved)", "nows-2"]);

    // Each committed move told the model where it is now and unbound chat-posting tasks.
    assert.deepEqual(boundaries, [
      { chatId, targetWorkspaceId: "ws-other", from: "workspace" },
      { chatId, targetWorkspaceId: "nows-2", from: "workspace", toPrivateFolder: true },
      { chatId, targetWorkspaceId: "ws-other", from: "private-folder" },
    ]);
    assert.deepEqual(unboundTasks, [chatId, chatId, chatId]);
    // Facts the chat saved in its projects stay there; only its transcript index leaves.
    assert.deepEqual(memory, [
      `index-only:${chatId}`,
      `index-only:${chatId}`,
      `facts-and-index:${chatId}@workspace/default`,
    ]);

    // A missing target folder is refused.
    await assert.rejects(() => service.attachToWorkspace(chatId, "ws-old"), /missing/u);
  });
});

test("filterRemoteVisibleWorkspaces performs at most one chat-store scan across many No-workspace entries", async () => {
  const workspaces: Workspace[] = [
    {
      id: "default",
      name: "No workspace",
      folderPath: "/tmp/d",
      permission: "ask",
      noWorkspace: true,
      createdAt: 1,
      updatedAt: 1,
    },
    {
      id: "ws-real",
      name: "Real",
      folderPath: "/tmp/r",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    },
  ];
  const chats: Array<{ workspaceId: string; ephemeral?: true }> = [];
  for (let i = 0; i < 40; i += 1) {
    const id = `nows-ephem-${i}`;
    workspaces.push({
      id,
      name: "No workspace",
      folderPath: `/tmp/${id}`,
      permission: "ask",
      noWorkspace: true,
      createdAt: 1,
      updatedAt: 1,
    });
    chats.push({ workspaceId: id, ephemeral: true });
  }
  for (let i = 0; i < 10; i += 1) {
    const id = `nows-saved-${i}`;
    workspaces.push({
      id,
      name: "No workspace",
      folderPath: `/tmp/${id}`,
      permission: "ask",
      noWorkspace: true,
      createdAt: 1,
      updatedAt: 1,
    });
    chats.push({ workspaceId: id });
  }

  let listCalls = 0;
  const visible = await filterRemoteVisibleWorkspaces(workspaces, async () => {
    listCalls += 1;
    return chats;
  });
  assert.equal(listCalls, 1, "must scan chatStore at most once regardless of No-workspace count");
  assert.equal(visible.length, 12); // default + ws-real + 10 saved
  assert.equal(
    visible.some((w) => w.id.startsWith("nows-ephem-")),
    false,
  );

  // Zero scans when only regular/default workspaces exist.
  let zeroCalls = 0;
  const realOnly = await filterRemoteVisibleWorkspaces(workspaces.slice(0, 2), async () => {
    zeroCalls += 1;
    return [];
  });
  assert.equal(zeroCalls, 0);
  assert.equal(realOnly.length, 2);
});

test("AidenRemoteWorkspaceService hides ephemeral-only hidden workspaces from list, get, update, and remove", async () => {
  const list: Workspace[] = [
    {
      id: "ws-1",
      name: "App",
      folderPath: "/tmp/app",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    },
    {
      id: "nows-ephemeral",
      name: "No workspace",
      folderPath: "/tmp/nows-e",
      permission: "ask",
      noWorkspace: true,
      createdAt: 1,
      updatedAt: 1,
    },
  ];
  const remote = new AidenRemoteWorkspaceService({
    application: {
      list: async () => list,
      get: async (id) => list.find((w) => w.id === id) ?? null,
      create: async () => {
        throw new Error("unused");
      },
      createScratch: async () => {
        throw new Error("unused");
      },
      createFromFolder: async () => {
        throw new Error("unused");
      },
      update: async () => {
        throw new Error("unused");
      },
      remove: async () => undefined,
    },
    browser: {
      consumeSelection: () => {
        throw new Error("unused");
      },
      revalidateConsumedSelection: async () => {
        throw new Error("unused");
      },
    },
    isWorkspaceHidden: (workspace) => workspace.id === "nows-ephemeral",
  });

  const listed = await remote.list();
  assert.deepEqual(
    listed.workspaces.map((w) => w.id),
    ["ws-1"],
  );
  await assert.rejects(() => remote.get("nows-ephemeral"), /no longer exists/u);
  await assert.rejects(
    () => remote.update("nows-ephemeral", "rev_1", { name: "X" }),
    /no longer exists/u,
  );
  await assert.rejects(() => remote.remove("nows-ephemeral", "rev_1"), /no longer exists/u);
  assert.equal((await remote.get("ws-1")).id, "ws-1");
});

test("shutdown waits for an admitted attach paused before canvas carry and persists its carried view", async () => {
  await withTempDir(async (dir) => {
    const storeDir = path.join(dir, "chats");
    const projectDir = path.join(dir, "project");
    const scratchDir = path.join(dir, "nows-attach");
    const canvasesDir = path.join(dir, "canvases");
    const viewsDir = path.join(dir, "views");
    await fs.mkdir(projectDir, { recursive: true });
    await fs.mkdir(scratchDir, { recursive: true });
    await fs.writeFile(path.join(scratchDir, "draft.md"), "hello");

    const seedStore = new DesignCanvasStore({ root: () => canvasesDir });
    await seedStore.update("nows-attach", (doc) => ({
      ...doc,
      frames: [
        {
          id: "f1",
          kind: "note",
          title: "Draft note",
          text: "Keep me",
          pageId: doc.pages[0]!.id,
          x: 0,
          y: 0,
          w: 240,
          h: 160,
          createdBy: "person",
        },
      ],
    }));

    const workspaces: Record<string, Workspace> = {
      "ws-project": {
        id: "ws-project",
        name: "Project",
        folderPath: projectDir,
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      },
      "nows-attach": {
        id: "nows-attach",
        name: "No workspace",
        folderPath: scratchDir,
        permission: "ask",
        noWorkspace: true,
        createdAt: 1,
        updatedAt: 1,
      },
    };

    let enteredPreDesignStep!: () => void;
    const reachedPreDesignStep = new Promise<void>((resolve) => {
      enteredPreDesignStep = resolve;
    });
    let releasePreDesignStep!: () => void;
    const preDesignGate = new Promise<void>((resolve) => {
      releasePreDesignStep = resolve;
    });

    let loadCalls = 0;
    const loader = createDesignCanvasLoader({
      loadModule: async () => {
        loadCalls += 1;
        const store = new DesignCanvasStore({ root: () => canvasesDir });
        const views = new DesignCanvasViews({ root: () => viewsDir, writeDelayMs: 60_000 });
        const carry = createDesignCanvasCarry({
          store,
          views,
          newId: (() => {
            let id = 0;
            return () => `carried-${++id}`;
          })(),
        });
        return { designCanvasViews: views, designCanvasCarry: carry };
      },
    });

    const chatStore = createChatStore(async () => {
      await fs.mkdir(storeDir, { recursive: true });
      return storeDir;
    });
    const service = createChatApplicationService({
      chatStore,
      configStore: { getWorkspace: async (id) => workspaces[id] ?? null },
      llmClient: {
        isChatOwnedByInactiveRenderer: () => false,
        isChatBusy: () => false,
        waitForChatIdle: async () => true,
        requiresAppendReconciliation: () => false,
        markAppendReconciliationRequired: () => undefined,
        clearAppendReconciliationRequired: () => undefined,
        beginChatWorkspaceChange: () => () => undefined,
        beginChatDeletion: () => () => undefined,
        cancelChat: async () => undefined,
        drainPostTurnSettlement: async () => undefined,
      },
      displayImageArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      generativeUiArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      subagentRunStore: {
        deleteChat: async () => undefined,
        completeChatDeletion: async () => undefined,
        pendingChatDeletions: async () => [],
      },
      piRuntimeEffectStore: { deleteChat: async () => undefined },
      piCompactionSessionStore: { deleteChat: async () => undefined },
      resetChatWorkspaceSession: async () => {
        enteredPreDesignStep();
        await preDesignGate;
      },
      trackDesignOperation: (work) => loader.track(work),
      designCanvasCarry: {
        carry: (input) => loader.run(({ designCanvasCarry }) => designCanvasCarry.carry(input)),
      },
      assertManagedWorktreeAdmission: async () => undefined,
      logError: () => undefined,
    });

    const chatId = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    await chatStore.create({ id: chatId, workspaceId: "nows-attach" });

    // Start attachToWorkspace and verify tracking begins synchronously on admission (before any await).
    const attachPromise = service.attachToWorkspace(chatId, "ws-project", { fileAction: "copy" });
    assert.equal(
      loader.hasPendingOrLoaded(),
      true,
      "attachToWorkspace must start tracking synchronously before its first await",
    );
    await reachedPreDesignStep;
    assert.equal(loadCalls, 0, "design-canvas module has not started loading yet");

    // Shutdown begins while the admitted attach is still ahead of loader.run().
    assert.equal(
      loader.beginShutdown(),
      true,
      "beginShutdown must observe the admitted service operation",
    );
    let shutdownDone = false;
    const shutdownPromise = loader.flushForShutdown({ drainBudgetMs: 1_000 }).then((flushed) => {
      shutdownDone = true;
      return flushed;
    });
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(
      shutdownDone,
      false,
      "shutdown must not finish before the admitted attach completes",
    );

    // Releasing the pre-Design step lets attach reach carry -> loader.run(), load views, and persist them.
    releasePreDesignStep();
    const attached = await attachPromise;
    assert.equal(attached.chat.workspaceId, "ws-project");
    assert.equal(attached.canvasCarried, undefined);
    assert.equal(await shutdownPromise, true);
    assert.equal(loadCalls, 1);

    const reloaded = new DesignCanvasViews({ root: () => viewsDir });
    const kept = await reloaded.kept(chatId, "ws-project");
    assert.ok(kept, "carried view must be persisted on disk when shutdown finishes");
    assert.equal(kept.pageId, "carried-1");
    assert.equal(kept.focusId, 1);
  });
});

test("attachToWorkspace registers tracking synchronously so beginShutdown observes it in the same turn", async () => {
  await withTempDir(async (dir) => {
    const storeDir = path.join(dir, "chats");
    const projectDir = path.join(dir, "project");
    const scratchDir = path.join(dir, "nows-sync");
    await fs.mkdir(projectDir, { recursive: true });
    await fs.mkdir(scratchDir, { recursive: true });

    const workspaces: Record<string, Workspace> = {
      "ws-project": {
        id: "ws-project",
        name: "Project",
        folderPath: projectDir,
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      },
      "nows-sync": {
        id: "nows-sync",
        name: "No workspace",
        folderPath: scratchDir,
        permission: "ask",
        noWorkspace: true,
        createdAt: 1,
        updatedAt: 1,
      },
    };

    let loadCalls = 0;
    const loader = createDesignCanvasLoader({
      loadModule: async () => {
        loadCalls += 1;
        return { designCanvasViews: new DesignCanvasViews() };
      },
    });
    const chatStore = createChatStore(async () => {
      await fs.mkdir(storeDir, { recursive: true });
      return storeDir;
    });
    const service = createChatApplicationService({
      chatStore,
      configStore: { getWorkspace: async (id) => workspaces[id] ?? null },
      llmClient: {
        isChatOwnedByInactiveRenderer: () => false,
        isChatBusy: () => false,
        waitForChatIdle: async () => true,
        requiresAppendReconciliation: () => false,
        markAppendReconciliationRequired: () => undefined,
        clearAppendReconciliationRequired: () => undefined,
        beginChatWorkspaceChange: () => () => undefined,
        beginChatDeletion: () => () => undefined,
        cancelChat: async () => undefined,
        drainPostTurnSettlement: async () => undefined,
      },
      displayImageArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      generativeUiArtifactStore: {
        availability: () => ({ available: false, reason: "test" }),
        hasPending: async () => false,
        deleteChat: async () => undefined,
      },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      subagentRunStore: {
        deleteChat: async () => undefined,
        completeChatDeletion: async () => undefined,
        pendingChatDeletions: async () => [],
      },
      piRuntimeEffectStore: { deleteChat: async () => undefined },
      piCompactionSessionStore: { deleteChat: async () => undefined },
      trackDesignOperation: (work) => loader.track(work),
      assertManagedWorktreeAdmission: async () => undefined,
      logError: () => undefined,
    });

    const chatId = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    await chatStore.create({ id: chatId, workspaceId: "nows-sync" });

    // Call attachToWorkspace without awaiting it and assert beginShutdown() in the same synchronous turn.
    const attachPromise = service.attachToWorkspace(chatId, "ws-project", { fileAction: "copy" });
    assert.equal(
      loader.beginShutdown(),
      true,
      "attachToWorkspace must register tracking synchronously on entry",
    );
    await attachPromise;
    assert.equal(await loader.flushForShutdown({ drainBudgetMs: 1_000 }), false);
    assert.equal(loadCalls, 0);
  });
});
