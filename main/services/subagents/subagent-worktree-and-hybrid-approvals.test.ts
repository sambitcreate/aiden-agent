import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import {
  access,
  mkdtemp,
  readdir,
  readFile,
  realpath,
  rm,
  stat,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import {
  adaptSubagentRunSnapshotV2ToV1,
  parseSubagentRunSnapshotV2,
  parseSubagentWorktreeSummary,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import { parseAidenRemoteChatAgentWorktree } from "../aiden-remote-protocol.js";
import { isProtectedAgentConfigPath } from "../protected-agent-config-paths.js";
import type { Workspace } from "../types.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";
import { SubagentApprovalLedgerV2, SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS } from "./approval-v2.js";
import { createSubagentAuthorityV2, type SubagentAuthorityV2 } from "./authority-v2.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import type {
  BackgroundSubagentRunV2,
  BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import { SubagentConcurrencyGate } from "./concurrency-gate.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { createForegroundSubagentPersistenceV2 } from "./subagent-foreground-persistence-v2.js";
import {
  prepareHybridBackgroundRunGrants,
  wrapBackgroundNeedsAttentionApproval,
} from "./subagent-hybrid-approvals.js";
import { parseSubagentToolRequest } from "./contracts.js";
import type { ProductionSubagentRunStore } from "./subagent-run-store-production.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import {
  createSubagentWorkspaceWriteApprovalBrokerV2,
  subagentWorkspaceRevisionV2,
} from "./subagent-workspace-write.js";
import {
  createSubagentWorktreeManager,
  decideSubagentWorktreeIsolation,
  safeSubagentWorktreeBranch,
} from "./subagent-worktree-manager.js";

const execFileAsync = promisify(execFile);

async function runGit(cwd: string, args: string[]): Promise<string> {
  const { stdout } = await execFileAsync("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Aiden Test",
      GIT_AUTHOR_EMAIL: "test@aiden.local",
      GIT_COMMITTER_NAME: "Aiden Test",
      GIT_COMMITTER_EMAIL: "test@aiden.local",
    },
  });
  return stdout.trim();
}

async function createTempGitRepo(prefix = "aiden-subagent-wt-"): Promise<{
  root: string;
  repoDir: string;
  registryDir: string;
  worktreesRoot: string;
  workspace: Workspace;
  cleanup: () => Promise<void>;
}> {
  const root = await realpath(await mkdtemp(join(tmpdir(), prefix)));
  const repoDir = join(root, "repo");
  const registryDir = join(root, "registry");
  const worktreesRoot = join(root, "worktrees");
  await execFileAsync("mkdir", ["-p", repoDir, registryDir, worktreesRoot]);
  await runGit(repoDir, ["init", "-b", "main"]);
  await writeFile(join(repoDir, "README.md"), "hello\n", "utf8");
  await writeFile(join(repoDir, ".worktreeinclude"), "local.env\n", "utf8");
  await writeFile(join(repoDir, "local.env"), "SECRET_FIXTURE=1\n", "utf8");
  await writeFile(join(repoDir, ".gitignore"), "local.env\n", "utf8");
  await runGit(repoDir, ["add", "README.md", ".worktreeinclude", ".gitignore"]);
  await runGit(repoDir, ["commit", "-m", "initial commit"]);
  const workspace: Workspace = {
    id: "ws-wt-1",
    name: "Test Repo",
    folderPath: repoDir,
    permission: "full",
    createdAt: 1_000,
    updatedAt: 1_000,
  };
  return {
    root,
    repoDir,
    registryDir,
    worktreesRoot,
    workspace,
    cleanup: async () => {
      await rm(root, { recursive: true, force: true });
    },
  };
}

const EMPTY_CAPABILITIES: SubagentAuthorityV2["capabilities"] = {
  workspaceRead: true,
  workspaceWrite: false,
  shell: false,
  web: false,
  mcp: [],
  delegation: false,
};

function makeAuthority(
  workspace: Workspace,
  overrides: Partial<SubagentAuthorityV2> = {},
): SubagentAuthorityV2 {
  const runId = overrides.runId ?? "run-bg-wt-1";
  return createSubagentAuthorityV2({
    grantId: `grant-${runId}`,
    treeRootId: runId,
    runId,
    depth: 1,
    authorityRevision: 1,
    generationId: `gen-${runId}`,
    chatId: "chat-wt-1",
    workspaceId: workspace.id,
    workspaceRevision: subagentWorkspaceRevisionV2(workspace),
    ownerDocumentId: "doc-wt-1",
    providerFingerprint: "b".repeat(64),
    modelFingerprint: "c".repeat(64),
    contextRevision: "d".repeat(64),
    execution: "background",
    context: "fresh",
    thinkingLevel: "off",
    capabilities: {
      ...EMPTY_CAPABILITIES,
      workspaceWrite: true,
    },
    budgets: {
      deadlineMs: 60_000,
      maxTurns: 10,
      maxToolCalls: 20,
      maxOutputChars: 20_000,
      maxTokens: 10_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: 5,
    },
    expiresAt: Date.now() + 60 * 60_000,
    ...overrides,
  });
}

function makeSnapshotV2(overrides: Partial<SubagentRunSnapshotV2> = {}): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: "run-bg-wt-1",
    groupId: "group-wt-1",
    generationId: "gen-wt-1",
    childId: "child-wt-1",
    chatId: "chat-wt-1",
    workspaceId: "ws-wt-1",
    revision: 2,
    role: "implementer",
    label: "Isolated implementer",
    taskPreview: "Update README",
    state: "completed",
    startedAt: 1_000,
    updatedAt: 2_000,
    finishedAt: 2_000,
    modelId: "model-test",
    turns: 1,
    tools: 2,
    tokens: 500,
    warnings: [],
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
    ...overrides,
  };
}

class MemoryBackgroundStore implements BackgroundSubagentStoreV2 {
  readonly records = new Map<string, BackgroundSubagentRunV2>();

  async get(runId: string): Promise<BackgroundSubagentRunV2 | null> {
    return structuredClone(this.records.get(runId) ?? null);
  }

  async put(run: BackgroundSubagentRunV2, expectedRevision: number | null): Promise<boolean> {
    const current = this.records.get(run.snapshot.runId);
    if (
      expectedRevision === null
        ? current !== undefined
        : current?.snapshot.revision !== expectedRevision
    ) {
      return false;
    }
    this.records.set(run.snapshot.runId, structuredClone(run));
    return true;
  }

  async list(): Promise<BackgroundSubagentRunV2[]> {
    return structuredClone([...this.records.values()]);
  }
}

test("D4 auto-isolation policy matrix enforces Git isolation, single foreground checkout, non-Git warnings, and fail-closed flag gating", () => {
  assert.deepEqual(
    decideSubagentWorktreeIsolation({
      execution: "background",
      role: "implementer",
      capabilities: { workspaceWrite: true, shell: false },
      batchConcurrentWriters: 1,
      isGitRepo: true,
      worktreeEnabled: true,
    }),
    { mode: "isolated" },
  );

  assert.deepEqual(
    decideSubagentWorktreeIsolation({
      execution: "background",
      role: "scout",
      capabilities: { workspaceWrite: false, shell: true },
      batchConcurrentWriters: 1,
      isGitRepo: true,
      worktreeEnabled: true,
    }),
    { mode: "isolated" },
  );

  assert.deepEqual(
    decideSubagentWorktreeIsolation({
      execution: "foreground",
      role: "implementer",
      capabilities: { workspaceWrite: true },
      batchConcurrentWriters: 2,
      isGitRepo: true,
      worktreeEnabled: true,
    }),
    { mode: "isolated" },
  );

  assert.deepEqual(
    decideSubagentWorktreeIsolation({
      execution: "foreground",
      role: "implementer",
      capabilities: { workspaceWrite: true },
      batchConcurrentWriters: 1,
      isGitRepo: true,
      worktreeEnabled: true,
    }),
    { mode: "shared" },
  );

  assert.deepEqual(
    decideSubagentWorktreeIsolation({
      execution: "foreground",
      role: "implementer",
      capabilities: { workspaceWrite: true },
      batchConcurrentWriters: 1,
      isGitRepo: true,
      worktreeEnabled: true,
      requestedMode: "isolated",
    }),
    { mode: "isolated" },
  );

  const explicitNoneConcurrent = decideSubagentWorktreeIsolation({
    execution: "background",
    role: "implementer",
    capabilities: { workspaceWrite: true },
    batchConcurrentWriters: 2,
    isGitRepo: true,
    worktreeEnabled: true,
    requestedMode: "none",
  });
  assert.equal(explicitNoneConcurrent.mode, "shared");
  assert.ok(explicitNoneConcurrent.warning && explicitNoneConcurrent.warning.length > 0);

  const nonGitBg = decideSubagentWorktreeIsolation({
    execution: "background",
    role: "implementer",
    capabilities: { workspaceWrite: true },
    batchConcurrentWriters: 1,
    isGitRepo: false,
    worktreeEnabled: true,
  });
  assert.equal(nonGitBg.mode, "shared");
  assert.ok(nonGitBg.warning && /not a Git repository/i.test(nonGitBg.warning));

  assert.throws(
    () =>
      decideSubagentWorktreeIsolation({
        execution: "foreground",
        role: "implementer",
        capabilities: { workspaceWrite: true },
        batchConcurrentWriters: 1,
        isGitRepo: true,
        worktreeEnabled: false,
        requestedMode: "isolated",
      }),
    /disabled/i,
  );

  assert.deepEqual(
    decideSubagentWorktreeIsolation({
      execution: "background",
      role: "scout",
      capabilities: { workspaceWrite: false, shell: false },
      batchConcurrentWriters: 0,
      isGitRepo: true,
      worktreeEnabled: true,
    }),
    { mode: "shared" },
  );

  // Branch slug is always flag-safe and never starts with '-' or contains '..'
  const branch = safeSubagentWorktreeBranch("run_safe-123");
  assert.ok(branch.startsWith("aiden/subagent-"));
  assert.equal(branch.startsWith("-"), false);
  assert.equal(branch.includes(".."), false);
  assert.equal(branch.includes("@{"), false);
});

test("parseSubagentToolRequest validates optional worktree mode strictly", () => {
  const valid = parseSubagentToolRequest({
    tasks: [
      {
        role: "implementer",
        label: "Refactor",
        task: "Refactor helper",
        worktree: { mode: "isolated" },
      },
    ],
  });
  assert.deepEqual(valid.tasks[0]?.worktree, { mode: "isolated" });

  assert.throws(
    () =>
      parseSubagentToolRequest({
        tasks: [
          {
            role: "implementer",
            label: "Refactor",
            task: "Refactor helper",
            worktree: { mode: "unsafe" },
          },
        ],
      }),
    /worktree/i,
  );

  assert.throws(
    () =>
      parseSubagentToolRequest({
        tasks: [
          {
            role: "implementer",
            label: "Refactor",
            task: "Refactor helper",
            worktree: { mode: "auto", path: "/tmp/escape" },
          },
        ],
      }),
    /worktree/i,
  );
});

test("protected agent config paths block leaf .git worktree pointer writes while keeping .gitignore writable", async () => {
  assert.equal(isProtectedAgentConfigPath(".git"), true);
  assert.equal(isProtectedAgentConfigPath("sub/.git"), true);
  assert.equal(isProtectedAgentConfigPath(".git/config"), true);
  assert.equal(isProtectedAgentConfigPath(".gitignore"), false);
  assert.equal(isProtectedAgentConfigPath(".gitattributes"), false);

  const env = await createTempGitRepo();
  try {
    const ledger = new SubagentApprovalLedgerV2();
    const auth = makeAuthority(env.workspace, { execution: "background" });
    const broker = createSubagentWorkspaceWriteApprovalBrokerV2({
      ledger,
      authority: auth,
      currentAuthority: () => auth,
      workspace: env.workspace,
      currentWorkspace: async () => env.workspace,
      validateWorkspace: async () => {},
      workspaceRoot: env.repoDir,
      childId: "child-git-1",
      childLabel: "Implementer",
      bindings: [{ toolName: "write_file", operation: "write" }],
      requestApproval: async () => {
        throw new Error("should not prompt for protected .git pointer");
      },
    });
    const decision = await broker.beforeToolCall({
      toolCall: {
        type: "toolCall",
        id: "tc-git-1",
        name: "write_file",
        arguments: { path: ".git", content: "gitdir: /tmp/evil\n" },
      },
      args: { path: ".git", content: "gitdir: /tmp/evil\n" },
      assistantMessage: {} as never,
      context: {} as never,
    });
    assert.equal(decision?.block, true);
    assert.match(decision?.reason ?? "", /protected|cannot|not allowed|refused|configuration/i);
  } finally {
    await env.cleanup();
  }
});

test("real Git worktree lifecycle: clean auto-remove, dirty/committed preservation across restart, confirmed discard, rollback, and chat-deletion tombstones", async () => {
  const env = await createTempGitRepo();
  try {
    const makeManager = () =>
      createSubagentWorktreeManager({
        resolveRegistryDirectory: async () => env.registryDir,
        resolveWorktreeRoot: async () => env.worktreesRoot,
      });
    const manager = makeManager();

    // 1. Clean run: allocated -> .worktreeinclude provisioned -> 0o600 metadata -> auto-removed with force:false
    const clean = await manager.allocateForRun({
      runId: "run-clean-1",
      chatId: "chat-1",
      workspace: env.workspace,
    });
    if (process.platform === "darwin") {
      assert.equal(
        await readFile(join(clean.worktreeRoot, "local.env"), "utf8"),
        "SECRET_FIXTURE=1\n",
      );
    } else {
      // `.worktreeinclude` provisioning needs the macOS file-transfer helper; elsewhere
      // the worktree is still allocated, just without the ignored file.
      await assert.rejects(readFile(join(clean.worktreeRoot, "local.env"), "utf8"), {
        code: "ENOENT",
      });
    }
    const metaStat = await stat(join(env.registryDir, "subagent-worktrees.json"));
    assert.equal(metaStat.mode & 0o777, 0o600);

    const cleanSummary = await manager.finalizeWorktree("run-clean-1");
    assert.equal(cleanSummary?.disposition, "cleaned");
    assert.equal(cleanSummary?.changedFileCount, 0);
    assert.equal(cleanSummary?.aheadCommitCount, 0);
    await assert.rejects(access(clean.worktreeRoot));

    // 2. Dirty run: preserved across finalize AND across restart reconcileStartup()
    const dirty = await manager.allocateForRun({
      runId: "run-dirty-1",
      chatId: "chat-1",
      workspace: env.workspace,
    });
    await writeFile(join(dirty.worktreeRoot, "README.md"), "modified\n", "utf8");
    await writeFile(join(dirty.worktreeRoot, "new-file.txt"), "brand new\n", "utf8");
    const dirtySummary = await manager.finalizeWorktree("run-dirty-1");
    assert.equal(dirtySummary?.disposition, "retained_dirty");
    assert.equal(dirtySummary?.changedFileCount, 2);
    assert.deepEqual([...(dirtySummary?.changedFiles ?? [])].sort(), ["README.md", "new-file.txt"]);
    // Main checkout remains untouched
    assert.equal(await readFile(join(env.repoDir, "README.md"), "utf8"), "hello\n");
    // Restart recovery preserves retained live-chat dirty worktree
    await makeManager().reconcileStartup();
    assert.equal(await readFile(join(dirty.worktreeRoot, "README.md"), "utf8"), "modified\n");

    // 3. Committed run: clean working tree with 1 ahead commit is retained as retained_commits
    const committed = await manager.allocateForRun({
      runId: "run-commit-1",
      chatId: "chat-2",
      workspace: env.workspace,
    });
    await writeFile(join(committed.worktreeRoot, "committed.txt"), "in commit\n", "utf8");
    await runGit(committed.worktreeRoot, ["add", "committed.txt"]);
    await runGit(committed.worktreeRoot, ["commit", "-m", "subagent commit"]);
    const commitSummary = await manager.finalizeWorktree("run-commit-1");
    assert.equal(commitSummary?.disposition, "retained_commits");
    assert.equal(commitSummary?.changedFileCount, 0);
    assert.equal(commitSummary?.aheadCommitCount, 1);
    await makeManager().reconcileStartup();
    assert.equal(
      await readFile(join(committed.worktreeRoot, "committed.txt"), "utf8"),
      "in commit\n",
    );

    // 4. Explicit Discard requires confirmed: true and matching (chatId, workspaceId)
    await assert.rejects(
      manager.discardWorktree({
        runId: "run-dirty-1",
        chatId: "chat-1",
        workspaceId: env.workspace.id,
        confirmed: false,
      }),
      /confirmation/i,
    );
    await assert.rejects(
      manager.discardWorktree({
        runId: "run-dirty-1",
        chatId: "chat-wrong",
        workspaceId: env.workspace.id,
        confirmed: true,
      }),
      /ownership/i,
    );
    await assert.rejects(
      manager.discardWorktree({
        runId: "run-dirty-1",
        chatId: "chat-1",
        workspaceId: "ws-wrong",
        confirmed: true,
      }),
      /ownership/i,
    );
    // Worktree still exists after rejected discards
    await access(dirty.worktreeRoot);

    const discarded = await manager.discardWorktree({
      runId: "run-dirty-1",
      chatId: "chat-1",
      workspaceId: env.workspace.id,
      confirmed: true,
    });
    assert.equal(discarded.disposition, "discarded");
    await assert.rejects(access(dirty.worktreeRoot));

    // 5. Pre-launch rollback cleans up immediately
    const preLaunch = await manager.allocateForRun({
      runId: "run-prelaunch-1",
      chatId: "chat-1",
      workspace: env.workspace,
    });
    await access(preLaunch.worktreeRoot);
    await manager.rollbackPreLaunch("run-prelaunch-1");
    await assert.rejects(access(preLaunch.worktreeRoot));

    // 6. Chat deletion tombstones & sweeps only that chat's retained worktrees
    const chat2Dirty = await manager.allocateForRun({
      runId: "run-chat2-dirty",
      chatId: "chat-2",
      workspace: env.workspace,
    });
    await writeFile(join(chat2Dirty.worktreeRoot, "README.md"), "chat2 edit\n", "utf8");
    await manager.finalizeWorktree("run-chat2-dirty");

    const chat3Keep = await manager.allocateForRun({
      runId: "run-chat3-keep",
      chatId: "chat-3",
      workspace: env.workspace,
    });
    await writeFile(join(chat3Keep.worktreeRoot, "README.md"), "chat3 edit\n", "utf8");
    await manager.finalizeWorktree("run-chat3-keep");

    await manager.tombstoneChatWorktrees("chat-2");
    await assert.rejects(access(committed.worktreeRoot));
    await assert.rejects(access(chat2Dirty.worktreeRoot));
    // Unrelated chat-3 worktree remains intact
    assert.equal(await readFile(join(chat3Keep.worktreeRoot, "README.md"), "utf8"), "chat3 edit\n");

    // 7. Simulated crash after tombstone write: reconcileStartup removes ONLY tombstoned record
    const metaPath = join(env.registryDir, "subagent-worktrees.json");
    const persisted = JSON.parse(await readFile(metaPath, "utf8")) as {
      version: 1;
      records: Array<Record<string, unknown>>;
    };
    const chat3Record = persisted.records.find((r) => r.runId === "run-chat3-keep");
    assert.ok(chat3Record);
    chat3Record.deletionTombstone = true;
    await writeFile(metaPath, `${JSON.stringify(persisted, null, 2)}\n`, { mode: 0o600 });

    await makeManager().reconcileStartup();
    await assert.rejects(access(chat3Keep.worktreeRoot));
  } finally {
    await env.cleanup();
  }
});

test("D3 Hybrid background approvals: Full mints zero-prompt per-lane grants, Ask separates write and shell lanes without fallback", async () => {
  const workspace: Workspace = {
    id: "ws-grant-1",
    name: "Grant Workspace",
    folderPath: "/tmp/ws-grant-1",
    permission: "ask",
    createdAt: 1_000,
    updatedAt: 1_000,
  };
  const authority = makeAuthority(workspace, {
    capabilities: {
      ...EMPTY_CAPABILITIES,
      workspaceWrite: true,
      shell: true,
    },
  });

  // Full mode: pre-grants both write and shell with zero prompts
  let fullPromptCount = 0;
  const fullGrants = await prepareHybridBackgroundRunGrants({
    effectivePermission: "full",
    authority,
    workspace: { ...workspace, permission: "full" },
    childLabel: "Implementer",
    requestApproval: async () => {
      fullPromptCount += 1;
      return true;
    },
  });
  assert.equal(fullPromptCount, 0);
  assert.equal(fullGrants.writeGranted, true);
  assert.equal(fullGrants.shellGranted, true);
  assert.equal(fullGrants.writeRunGrant?.valid(authority, "full"), true);
  assert.equal(fullGrants.shellRunGrant?.valid(authority, "full"), true);

  // Ask mode: separate prompts per lane; denying shell leaves write granted and shell terminally denied
  const requestedLanes: string[] = [];
  const askGrants = await prepareHybridBackgroundRunGrants({
    effectivePermission: "ask",
    authority,
    workspace,
    childLabel: "Implementer",
    requestApproval: async (descriptor) => {
      const details = descriptor.details as { kind?: string; lane?: string } | undefined;
      assert.equal(details?.kind, "subagent-run-grant");
      requestedLanes.push(String(details?.lane));
      return details?.lane === "write";
    },
  });
  assert.deepEqual(requestedLanes, ["write", "shell"]);
  assert.equal(askGrants.writeGranted, true);
  assert.equal(askGrants.shellGranted, false);
  assert.equal(askGrants.writeRunGrant?.valid(authority, "ask"), true);
  assert.equal(askGrants.shellRunGrant?.valid(authority, "ask"), false);

  // Denied shell lane stays terminally denied even if a later request would return true
  const reAskShell = await askGrants.shellRunGrant!.ensure(authority, "ask", async () => true);
  assert.equal(reAskShell, false);

  // None mode: grants nothing and never prompts
  let nonePrompts = 0;
  const noneGrants = await prepareHybridBackgroundRunGrants({
    effectivePermission: "none",
    authority,
    workspace: { ...workspace, permission: "none" },
    childLabel: "Implementer",
    requestApproval: async () => {
      nonePrompts += 1;
      return true;
    },
  });
  assert.equal(nonePrompts, 0);
  assert.equal(noneGrants.writeGranted, false);
  assert.equal(noneGrants.shellGranted, false);
  assert.equal(noneGrants.writeRunGrant, undefined);
  assert.equal(noneGrants.shellRunGrant, undefined);
});

test("D3 mid-run needs_attention pauses child deadline, yields local inference slot via withoutInferenceLease, honors 30m window, and aborts immediately on signal", async () => {
  assert.equal(SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS, 30 * 60_000);

  const gate = new SubagentConcurrencyGate({ hosted: 2, local: 1, backgroundHosted: 2 });
  const events: string[] = [];
  let resolvePrompt!: (value: boolean) => void;
  const promptPromise = new Promise<boolean>((resolve) => {
    resolvePrompt = resolve;
  });

  // Acquire the single local inference slot for our background child
  let releaseBgLease: (() => void) | undefined = await gate.acquire(
    "local",
    undefined,
    "background",
  );
  const withoutInferenceLease = async <T>(operation: () => Promise<T>): Promise<T> => {
    releaseBgLease?.();
    releaseBgLease = undefined;
    try {
      return await operation();
    } finally {
      releaseBgLease = await gate.acquire("local", undefined, "background");
    }
  };
  try {
    const wrapped = wrapBackgroundNeedsAttentionApproval({
      onNeedsAttention: async (activity) => {
        events.push(`enter:${activity}`);
      },
      onResumed: async () => {
        events.push("exit");
      },
      pauseDeadline: () => events.push("pause"),
      resumeDeadline: () => events.push("resume"),
      withoutInferenceLease,
      requestApproval: async () => promptPromise,
      timeoutMs: 5_000,
    });

    const approvalPromise = wrapped(
      {
        streamId: "gen-1",
        toolCallId: "tc-web-1",
        toolName: "web_search",
        summary: "Approve web search for docs.example.com",
      },
      undefined,
      "doc-1",
    );

    // Wait briefly so withoutInferenceLease has released the local slot
    await new Promise((resolve) => setTimeout(resolve, 15));

    // A concurrent foreground local child MUST acquire the local slot without deadlock!
    const releaseFgLease = await gate.acquire("local", undefined, "foreground");
    events.push("fg_acquired_local");
    releaseFgLease();

    // Now answer the approval and confirm resume + state restoration
    resolvePrompt(true);
    const result = await approvalPromise;
    assert.equal(result, true);
    assert.deepEqual(events, [
      "enter:Waiting for approval: Approve web search for docs.example.com",
      "pause",
      "fg_acquired_local",
      "resume",
      "exit",
    ]);
  } finally {
    releaseBgLease?.();
  }

  // Immediate abort on Stop/chatDeleted/shutdown signal
  const controller = new AbortController();
  const abortEvents: string[] = [];
  const wrappedAbort = wrapBackgroundNeedsAttentionApproval({
    onNeedsAttention: async () => {
      abortEvents.push("enter");
    },
    onResumed: async () => {
      abortEvents.push("exit");
    },
    pauseDeadline: () => abortEvents.push("pause"),
    resumeDeadline: () => abortEvents.push("resume"),
    timeoutMs: 60_000,
    requestApproval: async (_descriptor, signal) =>
      new Promise<boolean>((resolve) => {
        signal?.addEventListener("abort", () => resolve(false), { once: true });
      }),
  });
  const abortedPromise = wrappedAbort(
    {
      streamId: "gen-1",
      toolCallId: "tc-mcp-1",
      toolName: "srv__mutate",
      summary: "Approve MCP mutation",
    },
    controller.signal,
    "doc-1",
  );
  await new Promise((resolve) => setTimeout(resolve, 15));
  controller.abort();
  const abortedResult = await abortedPromise;
  assert.equal(abortedResult, false);
  // Aborted wait resumes deadline cleanup without flashing state back to running
  assert.deepEqual(abortEvents, ["enter", "pause", "resume"]);
});

test("SubagentWorktreeSummary parser rejects unsafe host paths and V1 rollback adapter drops worktreeSummary cleanly", () => {
  const valid = parseSubagentWorktreeSummary({
    branch: "aiden/subagent-123",
    disposition: "retained_dirty",
    changedFileCount: 2,
    aheadCommitCount: 1,
    changedFiles: ["docs/a.md", "docs/b.md"],
    statLine: "2 files changed, 10 insertions(+)",
  });
  assert.ok(valid);
  assert.equal(valid.branch, "aiden/subagent-123");

  // Reject unsafe inputs
  assert.equal(parseSubagentWorktreeSummary({ ...valid, branch: "-flag" }), undefined);
  assert.equal(
    parseSubagentWorktreeSummary({ ...valid, changedFiles: ["/etc/passwd"] }),
    undefined,
  );
  assert.equal(
    parseSubagentWorktreeSummary({ ...valid, changedFiles: ["../secret.txt"] }),
    undefined,
  );
  assert.equal(
    parseSubagentWorktreeSummary({ ...valid, changedFiles: ["C:\\temp\\a.txt"] }),
    undefined,
  );
  assert.equal(
    parseSubagentWorktreeSummary({ ...valid, worktreePath: "/Users/alice/repo" }),
    undefined,
  );

  // V2 snapshot round-trips worktreeSummary; V1 rollback drops it cleanly
  const snapV2 = makeSnapshotV2({ worktreeSummary: valid });
  const parsedV2 = parseSubagentRunSnapshotV2(snapV2);
  assert.ok(parsedV2);
  assert.deepEqual(parsedV2.worktreeSummary, valid);

  const v1 = adaptSubagentRunSnapshotV2ToV1(parsedV2);
  assert.ok(v1);
  assert.equal("worktreeSummary" in v1, false);
});

test("background runtime integrates worktree isolation end-to-end: isolates child root, records worktreeSummary, and tombstones on chatDeleted", async () => {
  const env = await createTempGitRepo();
  try {
    let clock = 1_000;
    const backgroundStore = new MemoryBackgroundStore();
    const store = {
      selection: "v2" as const,
      background: backgroundStore,
    };

    const worktreeManager = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
    });

    const allocated = await worktreeManager.allocateForRun({
      runId: "run-bg-e2e-1",
      chatId: "chat-e2e-1",
      workspace: env.workspace,
    });

    let childObservedRoot = "";
    let resolveTerminal!: () => void;
    const terminalDone = new Promise<void>((resolve) => {
      resolveTerminal = resolve;
    });
    const runtime = createBackgroundSubagentRuntimeV2({
      store,
      worktreeManager,
      isEnabled: () => true,
      now: () => ++clock,
      onTerminal: () => {
        resolveTerminal();
      },
      runChild: async (input) => {
        childObservedRoot = input.workspaceRoot;
        await writeFile(join(input.workspaceRoot, "README.md"), "isolated edit\n", "utf8");
        return {
          status: "completed",
          role: "implementer",
          label: "Isolated README edit",
          summary: "Edited README in isolated worktree.",
          usage: {
            inputTokens: 100,
            outputTokens: 20,
            cacheReadTokens: 0,
            cacheWriteTokens: 0,
            turns: 1,
          },
          warnings: [],
        };
      },
    });

    const authority = makeAuthority(allocated.effectiveWorkspace, {
      runId: "run-bg-e2e-1",
      treeRootId: "run-bg-e2e-1",
      chatId: "chat-e2e-1",
      workspaceId: env.workspace.id,
    });

    await runtime.reconcileStartup();

    const launch = await runtime.launch({
      prepared: {
        authority,
        snapshot: makeSnapshotV2({
          runId: authority.runId,
          generationId: authority.generationId,
          chatId: authority.chatId,
          workspaceId: authority.workspaceId,
          state: "queued",
          activity: "Queued",
          revision: 1,
          startedAt: 1_000,
          updatedAt: 1_000,
          turns: 0,
          tools: 0,
          tokens: 0,
          finishedAt: undefined,
          worktreeSummary: allocated.summary,
        }),
        task: "Edit README",
      },
      execution: {
        runtime: {
          provider: { id: "test", label: "Test", deployment: "hosted" },
          model: { id: "test-model", provider: "test" },
          apiKey: "test-key",
        } as never,
        thinkingLevel: "off",
        workspaceRoot: allocated.worktreeRoot,
        permission: "full",
        inheritedCeiling: ["read_file", "list_dir", "glob", "grep"],
        request: {
          role: "implementer",
          task: "Edit README",
          label: "Isolated README edit",
          worktree: { mode: "auto" },
        },
        hasAllocatedWorktree: true,
      },
    });
    assert.equal(launch.accepted, true);

    await terminalDone;
    // Child ran inside isolated worktree, NOT main repo checkout
    assert.equal(childObservedRoot, allocated.worktreeRoot);
    assert.notEqual(childObservedRoot, env.repoDir);
    assert.equal(await readFile(join(env.repoDir, "README.md"), "utf8"), "hello\n");
    assert.equal(await readFile(join(childObservedRoot, "README.md"), "utf8"), "isolated edit\n");

    const finalRun = await runtime.getRun(authority.runId);
    assert.equal(finalRun?.snapshot.state, "completed");
    assert.equal(finalRun?.snapshot.worktreeSummary?.disposition, "retained_dirty");
    assert.equal(finalRun?.snapshot.worktreeSummary?.changedFileCount, 1);
    assert.deepEqual(finalRun?.snapshot.worktreeSummary?.changedFiles, ["README.md"]);

    // Chat deletion tombstones & removes the isolated worktree
    await runtime.chatDeleted(authority.chatId);
    await assert.rejects(access(childObservedRoot));
  } finally {
    await env.cleanup();
  }
});

test("worktree inspection retains dirty worktrees with unsanitizable tilde-prefixed files and keeps summary contract parity", async () => {
  const env = await createTempGitRepo();
  try {
    const manager = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
    });
    const allocated = await manager.allocateForRun({
      runId: "run-tilde-dirty-1",
      chatId: "chat-tilde-1",
      workspace: env.workspace,
    });
    // A `~`-prefixed filename is rejected from display lists to prevent shell/tilde expansion,
    // yet must still count as dirty so the worktree is never silently treated as clean and deleted.
    await writeFile(join(allocated.worktreeRoot, "~backup.txt"), "unsaved edit\n", "utf8");
    const summary = await manager.finalizeWorktree("run-tilde-dirty-1");
    assert.ok(summary);
    assert.equal(summary.disposition, "retained_dirty");
    assert.equal(summary.changedFileCount, 1);
    assert.deepEqual(summary.changedFiles, []);
    assert.equal(summary.truncated, true);
    // Worktree directory MUST still exist on disk (not auto-removed).
    assert.equal(
      await readFile(join(allocated.worktreeRoot, "~backup.txt"), "utf8"),
      "unsaved edit\n",
    );
    // Summary must satisfy both desktop parser and Remote Rev 71 parser.
    assert.deepEqual(parseSubagentWorktreeSummary(summary), summary);
    assert.deepEqual(parseAidenRemoteChatAgentWorktree(summary), summary);

    // Strict desktop parser rejects unsafe branch tokens, tilde paths, duplicates, and inconsistent counts/truncation.
    assert.equal(parseSubagentWorktreeSummary({ ...summary, branch: "feat@{1}" }), undefined);
    assert.equal(parseSubagentWorktreeSummary({ ...summary, branch: "feat bad" }), undefined);
    assert.equal(
      parseSubagentWorktreeSummary({
        ...summary,
        changedFiles: ["~backup.txt"],
        changedFileCount: 1,
        truncated: false,
      }),
      undefined,
    );
    assert.equal(
      parseSubagentWorktreeSummary({
        ...summary,
        changedFiles: ["a.md", "a.md"],
        changedFileCount: 2,
        truncated: false,
      }),
      undefined,
    );
    assert.equal(
      parseSubagentWorktreeSummary({
        ...summary,
        changedFiles: ["a.md", "b.md"],
        changedFileCount: 1,
        truncated: false,
      }),
      undefined,
    );
    assert.equal(
      parseSubagentWorktreeSummary({
        ...summary,
        changedFiles: ["a.md"],
        changedFileCount: 3,
        truncated: false,
      }),
      undefined,
    );
  } finally {
    await env.cleanup();
  }
});

test("worktree registry fails closed on corrupted records and rejects duplicate runId allocations", async () => {
  const env = await createTempGitRepo();
  try {
    const manager = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
    });
    await manager.allocateForRun({
      runId: "run-dup-1",
      chatId: "chat-dup-1",
      workspace: env.workspace,
    });
    await assert.rejects(
      () =>
        manager.allocateForRun({
          runId: "run-dup-1",
          chatId: "chat-dup-1",
          workspace: env.workspace,
        }),
      /already registered/i,
    );

    // Corrupting the persisted registry must fail closed rather than silently skipping records.
    await writeFile(
      join(env.registryDir, "subagent-worktrees.json"),
      JSON.stringify({
        version: 1,
        records: [{ runId: "bad-record", chatId: 123 }],
        tombstonedChatIds: [],
      }),
      "utf8",
    );
    const reloaded = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
    });
    await assert.rejects(() => reloaded.reconcileStartup(), /malformed|invalid|corrupt/i);
  } finally {
    await env.cleanup();
  }
});

test("wrapBackgroundNeedsAttentionApproval settles immediately when callerSignal aborts a hanging requestApproval", async () => {
  const caller = new AbortController();
  const transitions: string[] = [];
  const wrapped = wrapBackgroundNeedsAttentionApproval({
    timeoutMs: 60_000,
    requestApproval: () => new Promise<boolean>(() => {}),
    onNeedsAttention: async () => {
      transitions.push("waiting");
    },
    onResumed: async () => {
      transitions.push("resumed");
    },
  });

  const startedAt = Date.now();
  const pending = wrapped(
    { kind: "write", summary: "Edit README.md" } as never,
    caller.signal,
    "doc-1",
  );
  // Let onWaiting settle, then abort callerSignal while requestApproval remains hung.
  await new Promise((resolve) => setTimeout(resolve, 25));
  caller.abort(new Error("user stopped run"));
  const allowed = await pending;
  const elapsedMs = Date.now() - startedAt;

  assert.equal(allowed, false);
  assert.ok(elapsedMs < 2_000, `expected immediate abort settlement, took ${elapsedMs}ms`);
  assert.deepEqual(transitions, ["waiting"]);
});

test("background runtime rolls back pre-allocated worktree on launch error and preserves worktreeSummary when runChild throws", async () => {
  const env = await createTempGitRepo();
  try {
    let clock = 2_000;
    const worktreeManager = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
    });

    // 1. Launch failure rolls back the pre-allocated worktree on disk immediately.
    const failingStore: BackgroundSubagentStoreV2 = {
      async get() {
        return null;
      },
      async put() {
        throw new Error("simulated store failure");
      },
      async list() {
        return [];
      },
    };
    const failingRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: failingStore },
      worktreeManager,
      isEnabled: () => true,
      now: () => ++clock,
      runChild: async () => {
        throw new Error("should not run");
      },
    });
    const preLaunchAlloc = await worktreeManager.allocateForRun({
      runId: "run-launch-fail-1",
      chatId: "chat-fail-1",
      workspace: env.workspace,
    });
    const failAuthority = makeAuthority(preLaunchAlloc.effectiveWorkspace, {
      runId: "run-launch-fail-1",
      treeRootId: "run-launch-fail-1",
      chatId: "chat-fail-1",
      workspaceId: env.workspace.id,
    });
    await assert.rejects(
      () =>
        failingRuntime.launch({
          prepared: {
            authority: failAuthority,
            snapshot: makeSnapshotV2({
              runId: failAuthority.runId,
              generationId: failAuthority.generationId,
              chatId: failAuthority.chatId,
              workspaceId: failAuthority.workspaceId,
              state: "queued",
              activity: "Queued",
              revision: 1,
              startedAt: 2_000,
              updatedAt: 2_000,
              turns: 0,
              tools: 0,
              tokens: 0,
              finishedAt: undefined,
              worktreeSummary: preLaunchAlloc.summary,
            }),
            task: "Should fail launch",
          },
          execution: {
            runtime: {
              provider: { id: "test", label: "Test", deployment: "hosted" },
              model: { id: "test-model", provider: "test" },
              apiKey: "test-key",
            } as never,
            thinkingLevel: "off",
            workspaceRoot: preLaunchAlloc.worktreeRoot,
            permission: "full",
            inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
            request: { role: "implementer", label: "Fail launch", task: "Should fail launch" },
            hasAllocatedWorktree: true,
          },
        }),
      /simulated store failure/i,
    );
    await assert.rejects(access(preLaunchAlloc.worktreeRoot));

    // 2. Throwing runChild still records finalized worktreeSummary on the failed terminal snapshot.
    const backgroundStore = new MemoryBackgroundStore();
    let resolveTerminal!: () => void;
    const terminalDone = new Promise<void>((resolve) => {
      resolveTerminal = resolve;
    });
    const throwingRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: backgroundStore },
      worktreeManager,
      isEnabled: () => true,
      now: () => ++clock,
      onTerminal: () => {
        resolveTerminal();
      },
      runChild: async (input) => {
        await writeFile(
          join(input.workspaceRoot, "README.md"),
          "partial work before crash\n",
          "utf8",
        );
        throw new Error("provider boom");
      },
    });
    const crashAlloc = await worktreeManager.allocateForRun({
      runId: "run-throw-wt-1",
      chatId: "chat-throw-1",
      workspace: env.workspace,
    });
    const crashAuthority = makeAuthority(crashAlloc.effectiveWorkspace, {
      runId: "run-throw-wt-1",
      treeRootId: "run-throw-wt-1",
      chatId: "chat-throw-1",
      workspaceId: env.workspace.id,
    });
    await throwingRuntime.reconcileStartup();
    const launched = await throwingRuntime.launch({
      prepared: {
        authority: crashAuthority,
        snapshot: makeSnapshotV2({
          runId: crashAuthority.runId,
          generationId: crashAuthority.generationId,
          chatId: crashAuthority.chatId,
          workspaceId: crashAuthority.workspaceId,
          state: "queued",
          activity: "Queued",
          revision: 1,
          startedAt: 2_000,
          updatedAt: 2_000,
          turns: 0,
          tools: 0,
          tokens: 0,
          finishedAt: undefined,
          worktreeSummary: crashAlloc.summary,
        }),
        task: "Write then crash",
      },
      execution: {
        runtime: {
          provider: { id: "test", label: "Test", deployment: "hosted" },
          model: { id: "test-model", provider: "test" },
          apiKey: "test-key",
        } as never,
        thinkingLevel: "off",
        workspaceRoot: crashAlloc.worktreeRoot,
        permission: "full",
        inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
        request: { role: "implementer", label: "Crash child", task: "Write then crash" },
        hasAllocatedWorktree: true,
      },
    });
    assert.equal(launched.accepted, true);
    await terminalDone;

    const terminal = await throwingRuntime.getRun(crashAuthority.runId);
    assert.equal(terminal?.snapshot.state, "failed");
    assert.equal(terminal?.snapshot.worktreeSummary?.disposition, "retained_dirty");
    assert.equal(terminal?.snapshot.worktreeSummary?.changedFileCount, 1);
    assert.deepEqual(terminal?.snapshot.worktreeSummary?.changedFiles, ["README.md"]);
  } finally {
    await env.cleanup();
  }
});

test("foreground SubagentSupervisor auto-isolates 2+ concurrent writers, keeps single writer shared, warns on non-Git, and rolls back pre-launch failures", async () => {
  const env = await createTempGitRepo();
  const nonGitDir = await realpath(await mkdtemp(join(tmpdir(), "aiden-subagent-nongit-")));
  try {
    const worktreeManager = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
    });
    const fakeRuntime = {
      provider: { id: "test", label: "Test", deployment: "hosted" },
      model: { id: "test-model", provider: "test", contextWindow: 128_000 },
      apiKey: "test-key",
    } as never;

    // 1. Two concurrent foreground implementers in a Git repo auto-isolate into distinct managed worktrees.
    const persistedByRun = new Map<string, SubagentRunSnapshotV2>();
    const store = {
      selection: "v2",
      async reserveRun() {},
      releaseRunReservation() {},
      async upsert(snapshot: SubagentRunSnapshotV2) {
        persistedByRun.set(snapshot.runId, snapshot);
        return snapshot;
      },
    } as unknown as ProductionSubagentRunStore;
    const persistence = createForegroundSubagentPersistenceV2({
      store,
      generationId: "gen-fg-wt-1",
      chatId: "chat-fg-wt-1",
      workspace: env.workspace,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      ownerDocumentId: "1:1:doc-fg",
      permission: "full",
      writeEnabled: true,
      shellEnabled: true,
      shellBinary: "/bin/sh",
      requestApproval: async () => true,
      currentWorkspace: async () => env.workspace,
      validateWorkspace: async () => {},
      worktreeManager,
      worktreeEnabled: true,
    });
    const projector = new SubagentEventProjector({
      generationId: "gen-fg-wt-1",
      chatId: "chat-fg-wt-1",
      workspaceId: env.workspace.id,
      modelId: "test-model",
      prepareSnapshot: (snapshot) => persistence.prepare(snapshot),
      onSnapshot: (snapshot) => persistence.upsert(snapshot),
    });
    const observedRoots = new Map<string, string>();
    const supervisor = new SubagentSupervisor({
      generationId: "gen-fg-wt-1",
      chatId: "chat-fg-wt-1",
      workspaceId: env.workspace.id,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      workspaceRoot: env.repoDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      projector,
      prepareRun: (input) => persistence.prepareRun(input),
      runChild: async (child) => {
        observedRoots.set(child.request.label, child.workspaceRoot);
        await writeFile(
          join(
            child.workspaceRoot,
            `${child.request.label.toLowerCase().replace(/\s+/g, "-")}.txt`,
          ),
          `written by ${child.request.label}\n`,
          "utf8",
        );
        return {
          role: child.request.role,
          label: child.request.label,
          status: "completed",
          summary: `Completed ${child.request.label}\nACCEPTANCE: passed`,
        };
      },
    });
    await supervisor.execute({
      tasks: [
        { role: "implementer", label: "Writer A", task: "Edit file A" },
        { role: "implementer", label: "Writer B", task: "Edit file B" },
      ],
    });
    await projector.flush();
    const rootA = observedRoots.get("Writer A");
    const rootB = observedRoots.get("Writer B");
    assert.ok(rootA && rootB);
    assert.notEqual(rootA, env.repoDir);
    assert.notEqual(rootB, env.repoDir);
    assert.notEqual(rootA, rootB);
    // Main checkout remains completely untouched.
    await assert.rejects(access(join(env.repoDir, "writer-a.txt")));
    await assert.rejects(access(join(env.repoDir, "writer-b.txt")));
    const finalSnapshots = [...persistedByRun.values()];
    assert.equal(finalSnapshots.length, 2);
    for (const snap of finalSnapshots) {
      assert.equal(snap.state, "completed");
      assert.equal(snap.worktreeSummary?.disposition, "retained_dirty");
      assert.equal(snap.worktreeSummary?.changedFileCount, 1);
    }

    // 2. Single foreground implementer defaults to shared checkout, while explicit isolated isolates & auto-cleans when clean.
    observedRoots.clear();
    await supervisor.execute({
      tasks: [{ role: "implementer", label: "Single Shared", task: "Inspect in shared checkout" }],
    });
    assert.equal(observedRoots.get("Single Shared"), env.repoDir);

    let isolatedCleanRoot = "";
    const explicitSupervisor = new SubagentSupervisor({
      generationId: "gen-fg-wt-2",
      chatId: "chat-fg-wt-1",
      workspaceId: env.workspace.id,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      workspaceRoot: env.repoDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      prepareRun: (input) => persistence.prepareRun(input),
      runChild: async (child) => {
        isolatedCleanRoot = child.workspaceRoot;
        return {
          role: child.request.role,
          label: child.request.label,
          status: "completed",
          summary: "No edits made\nACCEPTANCE: passed",
        };
      },
    });
    await explicitSupervisor.execute({
      tasks: [
        {
          role: "implementer",
          label: "Explicit Isolated",
          task: "Check cleanly",
          worktree: { mode: "isolated" },
        },
      ],
    });
    assert.ok(isolatedCleanRoot && isolatedCleanRoot !== env.repoDir);
    await assert.rejects(access(isolatedCleanRoot));

    // 3. Non-Git folder with 2 concurrent foreground writers runs in shared checkout and surfaces collision warning.
    const nonGitWorkspace: Workspace = {
      ...env.workspace,
      id: "ws-nongit-1",
      folderPath: nonGitDir,
    };
    const nonGitPersistence = createForegroundSubagentPersistenceV2({
      store,
      generationId: "gen-fg-nongit-1",
      chatId: "chat-fg-nongit-1",
      workspace: nonGitWorkspace,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      ownerDocumentId: "1:1:doc-nongit",
      permission: "full",
      writeEnabled: true,
      shellEnabled: true,
      shellBinary: "/bin/sh",
      requestApproval: async () => true,
      currentWorkspace: async () => nonGitWorkspace,
      validateWorkspace: async () => {},
      worktreeManager,
      worktreeEnabled: true,
    });
    const nonGitRoots: string[] = [];
    const nonGitSupervisor = new SubagentSupervisor({
      generationId: "gen-fg-nongit-1",
      chatId: "chat-fg-nongit-1",
      workspaceId: nonGitWorkspace.id,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      workspaceRoot: nonGitDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      prepareRun: (input) => nonGitPersistence.prepareRun(input),
      runChild: async (child) => {
        nonGitRoots.push(child.workspaceRoot);
        return {
          role: child.request.role,
          label: child.request.label,
          status: "completed",
          summary: "Done in non-git\nACCEPTANCE: passed",
        };
      },
    });
    const nonGitFormatted = await nonGitSupervisor.execute({
      tasks: [
        { role: "implementer", label: "NonGit A", task: "Edit A" },
        { role: "implementer", label: "NonGit B", task: "Edit B" },
      ],
    });
    assert.deepEqual(nonGitRoots, [nonGitDir, nonGitDir]);
    assert.match(nonGitFormatted, /not a Git repository|shared workspace/i);

    // 4. Pre-launch preparation failure rolls back the sibling's already-allocated worktree cleanly.
    const beforeRollbackDirs = new Set(await readdir(env.worktreesRoot));
    let reserveCalls = 0;
    const flakyStore = {
      selection: "v2",
      async reserveRun() {
        reserveCalls += 1;
        if (reserveCalls === 2) throw new Error("simulated second-sibling reservation failure");
      },
      releaseRunReservation() {},
      async upsert(snapshot: SubagentRunSnapshotV2) {
        return snapshot;
      },
    } as unknown as ProductionSubagentRunStore;
    const rollbackPersistence = createForegroundSubagentPersistenceV2({
      store: flakyStore,
      generationId: "gen-fg-rollback-1",
      chatId: "chat-fg-rollback-1",
      workspace: env.workspace,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      ownerDocumentId: "1:1:doc-rb",
      permission: "full",
      writeEnabled: true,
      shellEnabled: true,
      shellBinary: "/bin/sh",
      requestApproval: async () => true,
      currentWorkspace: async () => env.workspace,
      validateWorkspace: async () => {},
      worktreeManager,
      worktreeEnabled: true,
    });
    const rollbackSupervisor = new SubagentSupervisor({
      generationId: "gen-fg-rollback-1",
      chatId: "chat-fg-rollback-1",
      workspaceId: env.workspace.id,
      runtime: fakeRuntime,
      thinkingLevel: "off",
      workspaceRoot: env.repoDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      prepareRun: (input) => rollbackPersistence.prepareRun(input),
      runChild: async () => {
        throw new Error("should not execute");
      },
    });
    await assert.rejects(
      () =>
        rollbackSupervisor.execute({
          tasks: [
            { role: "implementer", label: "Rollback A", task: "Edit A" },
            { role: "implementer", label: "Rollback B", task: "Edit B" },
          ],
        }),
      /simulated second-sibling reservation failure/i,
    );
    const afterRollbackDirs = new Set(await readdir(env.worktreesRoot));
    assert.deepEqual([...afterRollbackDirs].sort(), [...beforeRollbackDirs].sort());
  } finally {
    await env.cleanup();
    await rm(nonGitDir, { recursive: true, force: true });
  }
});

test("readWorktreeDiff enforces managed worktree admission, rejects discarded worktrees, and clips astral Unicode without splitting surrogate pairs", async () => {
  const env = await createTempGitRepo();
  try {
    let allowAdmission = true;
    const manager = createSubagentWorktreeManager({
      resolveRegistryDirectory: async () => env.registryDir,
      resolveWorktreeRoot: async () => env.worktreesRoot,
      verifyAdmission: async () => allowAdmission,
    });
    const allocated = await manager.allocateForRun({
      runId: "run-diff-sec-1",
      chatId: "chat-diff-sec-1",
      workspace: env.workspace,
    });
    // Write a tracked diff exceeding 64,000 Unicode scalars composed of astral emoji (surrogate pairs).
    await writeFile(join(allocated.worktreeRoot, "README.md"), `${"🚀".repeat(65_000)}\n`, "utf8");
    const summary = await manager.finalizeWorktree("run-diff-sec-1");
    assert.equal(summary?.disposition, "retained_dirty");

    // 1. Valid admission reads a truncated diff with NO lone surrogate code units.
    const diffResult = await manager.readWorktreeDiff({
      runId: "run-diff-sec-1",
      chatId: "chat-diff-sec-1",
      workspaceId: env.workspace.id,
    });
    assert.equal(diffResult.truncated, true);
    assert.equal(
      /[\uD800-\uDFFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/u.test(
        diffResult.diff,
      ),
      false,
    );
    assert.equal(diffResult.diff.includes("\uFFFD"), false);

    // 2. Failing canonical admission blocks diff reads before git diff runs.
    allowAdmission = false;
    await assert.rejects(
      () =>
        manager.readWorktreeDiff({
          runId: "run-diff-sec-1",
          chatId: "chat-diff-sec-1",
          workspaceId: env.workspace.id,
        }),
      /managed worktree|unavailable|verify|admission|usable/iu,
    );

    // 3. Discarding the worktree blocks subsequent readWorktreeDiff calls.
    allowAdmission = true;
    const discarded = await manager.discardWorktree({
      runId: "run-diff-sec-1",
      chatId: "chat-diff-sec-1",
      workspaceId: env.workspace.id,
      confirmed: true,
    });
    assert.equal(discarded.disposition, "discarded");
    await assert.rejects(
      () =>
        manager.readWorktreeDiff({
          runId: "run-diff-sec-1",
          chatId: "chat-diff-sec-1",
          workspaceId: env.workspace.id,
        }),
      /unavailable/iu,
    );
  } finally {
    await env.cleanup();
  }
});
