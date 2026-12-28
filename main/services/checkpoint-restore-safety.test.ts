import assert from "node:assert/strict";
import test from "node:test";
import { evaluateCheckpointRestoreSafety } from "./checkpoint-restore-safety.js";

test("allows rollback in an isolated managed worktree with no active generation or conflicting sessions", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: false,
    isManagedWorktree: true,
    targetResolvedPath: "/worktrees/aiden-wt-1",
    otherChats: [
      {
        id: "chat-other-wt",
        workspaceId: "ws-2",
        resolvedPath: "/worktrees/aiden-wt-2",
        isActive: true,
        isChildChat: false,
        hasEdits: true,
      },
    ],
    subagents: [
      {
        runId: "run-other",
        chatId: "chat-other-wt",
        workspaceId: "ws-2",
        resolvedPath: "/worktrees/aiden-wt-2",
        isRunning: true,
      },
    ],
  });

  assert.equal(result.allowed, true);
});

test("blocks rollback when target chat has an active generation", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: true,
    isManagedWorktree: true,
    targetResolvedPath: "/worktrees/aiden-wt-1",
    otherChats: [],
    subagents: [],
  });

  assert.equal(result.allowed, false);
  assert.equal(result.reason, "active_generation");
  assert.deepEqual(result.alternatives, ["view_diff", "copy_reverse_patch"]);
});

test("blocks rollback when target workspace is not a managed worktree", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: false,
    isManagedWorktree: false,
    targetResolvedPath: "/repos/shared-checkout",
    otherChats: [],
    subagents: [],
  });

  assert.equal(result.allowed, false);
  assert.equal(result.reason, "not_managed_worktree");
  assert.match(result.message ?? "", /managed worktree/u);
});

test("fails closed when target checkout path cannot be verified", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: false,
    isManagedWorktree: true,
    targetResolvedPath: null,
    otherChats: [],
    subagents: [],
  });

  assert.equal(result.allowed, false);
  assert.equal(result.reason, "unverifiable_isolation");
});

test("blocks rollback when another active chat shares the same worktree path", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: false,
    isManagedWorktree: true,
    targetResolvedPath: "/worktrees/aiden-wt-1",
    otherChats: [
      {
        id: "chat-2",
        workspaceId: "ws-1",
        resolvedPath: "/worktrees/aiden-wt-1",
        isActive: true,
        isChildChat: false,
        hasEdits: false,
      },
    ],
    subagents: [],
  });

  assert.equal(result.allowed, false);
  assert.equal(result.reason, "shared_active_chat");
  assert.deepEqual(result.conflictingChatIds, ["chat-2"]);
});

test("blocks rollback when a child chat with edits shares the same worktree path", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: false,
    isManagedWorktree: true,
    targetResolvedPath: "/worktrees/aiden-wt-1",
    otherChats: [
      {
        id: "child-1",
        workspaceId: "ws-1",
        resolvedPath: "/worktrees/aiden-wt-1/packages/app",
        isActive: false,
        isChildChat: true,
        hasEdits: true,
      },
    ],
    subagents: [],
  });

  assert.equal(result.allowed, false);
  assert.equal(result.reason, "child_chat_with_edits");
  assert.deepEqual(result.conflictingChatIds, ["child-1"]);
});

test("blocks rollback when a running subagent shares the same worktree path", () => {
  const result = evaluateCheckpointRestoreSafety({
    targetChatId: "chat-1",
    targetChatBusy: false,
    isManagedWorktree: true,
    targetResolvedPath: "/worktrees/aiden-wt-1",
    otherChats: [],
    subagents: [
      {
        runId: "sub-run-1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        resolvedPath: "/worktrees/aiden-wt-1",
        isRunning: true,
      },
    ],
  });

  assert.equal(result.allowed, false);
  assert.equal(result.reason, "running_subagent");
  assert.deepEqual(result.conflictingSubagentRunIds, ["sub-run-1"]);
});
