import { existsSync, mkdirSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { runWorktreeSetupHooksWithResult } from "../../../main/services/agent-surface-hooks.js";
import { GitService } from "../../../main/services/git.js";
import {
  finalizeManagedWorktreeRemovalManifest,
  removeManagedWorktreeDirectory,
} from "../../../main/services/managed-worktree-remover.js";
import type {
  AgentNoticeOutcome,
  AgentNoticePost,
} from "../../../main/services/follow-through/notice-delivery.js";
import type { SubagentAuthorityV2 } from "../../../main/services/subagents/authority-v2.js";
import { BackgroundSubagentNotices } from "../../../main/services/subagents/background-subagent-notices.js";
import { createBackgroundSubagentRuntimeV2 } from "../../../main/services/subagents/background-subagent-runtime-core.js";
import type { BackgroundSubagentRunV2 } from "../../../main/services/subagents/background-lifecycle-v2.js";
import { buildSubagentCapabilityTools } from "../../../main/services/subagents/capability-tools.js";
import type { RunSubagentChildInput } from "../../../main/services/subagents/subagent-child-runner.js";
import type { SubagentTaskResult } from "../../../main/services/subagents/contracts.js";
import {
  createNativeSubagentRunStoreStorage,
  type SubagentRunStoreStorage,
} from "../../../main/services/subagents/subagent-run-store-io.js";
import {
  createProductionSubagentRunStore,
  SUBAGENT_RUNS_V2_DIRECTORY,
} from "../../../main/services/subagents/subagent-run-store-production.js";
import {
  createSubagentTranscriptFactory,
  createSubagentTranscriptStore,
} from "../../../main/services/subagents/subagent-transcript-store.js";
import {
  createSubagentWorktreeManager,
  type SubagentWorktreeManager,
} from "../../../main/services/subagents/subagent-worktree-manager.js";
import { SubagentEscalationRegistryV2 } from "../../../main/services/subagents/subagent-escalation-v2.js";
import type {
  SubagentEscalationAnswerResult,
  SubagentPendingEscalationView,
} from "../../../renderer/shared/subagent-escalations.js";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import type { SubagentAcceptanceReviewerRunner } from "../../../main/services/subagents/subagent-acceptance-gate.js";
import {
  cloneSubagentContextMessages,
  createFreshSubagentContext,
} from "../../../main/services/subagents/forked-context.js";
import {
  deleteChatForkOverflows,
  registerProtectedSubagentForksRoot,
  SUBAGENT_FORKS_DIRECTORY,
} from "../../../main/services/subagents/forked-context-pruned.js";
import {
  createSubagentAgentsService,
  type SubagentAgentsWorkspaceRef,
} from "../../../main/services/subagents/subagent-agents-service.js";
import {
  createSubagentMemoryRefinementsService,
  resolveSubagentAgentProfileRuntimeContext,
} from "../../../main/services/subagents/agent-refinement-service.js";
import {
  createSubagentWatchdogService,
  WATCHDOG_GUIDANCE_TRUST_FILENAME,
} from "../../../main/services/subagents/watchdog/subagent-watchdog-trust.js";
import { subagentMemoryRootDir } from "../../../main/services/subagents/agent-memory-store.js";
import { subagentRefinementsRootDir } from "../../../main/services/subagents/agent-refinement-store.js";
import { SUBAGENT_AGENTS_TRUST_FILENAME } from "../../../main/services/subagents/agent-trust-store.js";
import { addProtectedAgentConfigRoots } from "../../../main/services/protected-agent-config-paths.js";
import {
  executeWorkflowLanes,
  type WorkflowLanesExecutorInput,
} from "../../../main/services/subagents/workflow-lanes-executor.js";
import {
  registerProtectedWorkflowTrustRoot,
  WorkflowResourceTrustStore,
} from "../../../main/services/subagents/workflow-resources.js";
import {
  executeWorkflowScript,
  validateWorkflowScriptRequest,
  type ExecuteWorkflowScriptInput,
  type WorkflowScriptRequest,
} from "../../../main/services/subagents/workflow-script-orchestrator.js";
import { resolveWorkflowScriptHostBundlePath } from "../../../main/services/subagents/workflow-script-process.js";
import {
  createWorkflowProcessRegistry,
  prepareWorkflowResumeV2,
  type PrepareWorkflowResumeInput,
} from "../../../main/services/subagents/workflow-resume-service.js";
import type { WorkflowRunRecordV2 } from "../../../main/services/subagents/workflow-reuse-core.js";
import { runCliSubagent } from "./subagent-process.ts";

export interface CliBackgroundSubagentsOptions {
  environment?: Readonly<Record<string, string | undefined>>;
  storageFactory?: (directory: string) => SubagentRunStoreStorage;
  worktreeManager?: SubagentWorktreeManager;
  runChild?: (input: RunSubagentChildInput) => Promise<SubagentTaskResult>;
  isEnabled?: () => boolean;
  now?: () => number;
  onTerminal?: (run: BackgroundSubagentRunV2) => void | Promise<void>;
  onNeedsAttention?: (run: BackgroundSubagentRunV2) => void | Promise<void>;
  onSnapshot?: (snapshot: SubagentRunSnapshotV2) => void;
  onEscalationRaised?: (view: SubagentPendingEscalationView) => void;
  onEscalationSettled?: (view: SubagentPendingEscalationView) => void;
  onEscalationChanged?: (chatId: string, pending: readonly SubagentPendingEscalationView[]) => void;
  postNotice?: (post: AgentNoticePost) => Promise<AgentNoticeOutcome>;
  retryBackgroundRun?: Parameters<
    typeof createBackgroundSubagentRuntimeV2
  >[0]["retryBackgroundRun"];
  resumeBackgroundRun?: Parameters<
    typeof createBackgroundSubagentRuntimeV2
  >[0]["resumeBackgroundRun"];
  runAcceptanceReviewer?: SubagentAcceptanceReviewerRunner;
  homeDir?: () => string;
  listWorkspaces?: () => Promise<readonly SubagentAgentsWorkspaceRef[]>;
}

function resolveCliNativeBinary(binaryName: string): string | undefined {
  const here = dirname(fileURLToPath(import.meta.url));
  const entry = process.env.AIDEN_CLI_ENTRY?.trim();
  const candidates = [
    ...(entry ? [join(dirname(entry), "native", binaryName)] : []),
    join(here, "native", binaryName),
    resolve(here, "../native", binaryName),
    join(here, "app", "native", binaryName),
    resolve(here, "../../../build/native", binaryName),
  ];
  return candidates.find((candidate) => existsSync(candidate));
}

function createCliSubagentGitService(): GitService {
  const binary = resolveCliNativeBinary("aiden-worktree-remover");
  return new GitService(
    binary
      ? {
          worktreeDirectoryRemover: (identity) => removeManagedWorktreeDirectory(identity, binary),
          worktreeRemovalManifestFinalizer: (manifestPath, digest) =>
            finalizeManagedWorktreeRemovalManifest(manifestPath, digest, binary),
        }
      : {},
  );
}

export function assertCliBackgroundToolAuthority(
  authority: SubagentAuthorityV2,
  current: SubagentAuthorityV2 | undefined,
  now: () => number,
  signal?: AbortSignal,
): void {
  if (signal?.aborted) throw new Error("Subagent cancelled.");
  const timestamp = now();
  if (
    !current ||
    current.runId !== authority.runId ||
    current.grantId !== authority.grantId ||
    current.authorityRevision !== authority.authorityRevision ||
    current.chatId !== authority.chatId ||
    current.workspaceId !== authority.workspaceId ||
    current.execution !== "background" ||
    !Number.isFinite(timestamp) ||
    current.expiresAt <= timestamp
  ) {
    throw new Error("Background subagent authority expired or was revoked.");
  }
}

function defaultCliBackgroundChildRunner(agentDir: string, now: () => number) {
  return async (input: RunSubagentChildInput): Promise<SubagentTaskResult> => {
    const authority = input.v2Authority;
    if (
      !authority ||
      authority.execution !== "background" ||
      authority.depth !== 1 ||
      authority.parentRunId !== undefined ||
      authority.capabilities.workspaceWrite ||
      authority.capabilities.shell ||
      authority.capabilities.web ||
      authority.capabilities.delegation ||
      authority.capabilities.mcp.length !== 0
    ) {
      throw new Error(
        "Background subagent execution in aiden serve is restricted to read-only depth-1 runs.",
      );
    }
    assertCliBackgroundToolAuthority(authority, input.currentV2Authority?.(), now, input.signal);
    const readTools = buildSubagentCapabilityTools({
      workspaceRoot: input.workspaceRoot,
      permission: authority.capabilities.workspaceRead ? input.permission : "none",
      capabilityProfile: {
        kind: "subagent",
        role: input.request.role,
        inheritedCeiling: input.inheritedCeiling,
      },
    }).tools;
    let deadlineController: { pause(): void; resume(): void } | undefined;
    const contactSupervisorTool = input.contactSupervisor?.({
      isReportingTurn: () => false,
      pauseDeadline: () => deadlineController?.pause(),
      resumeDeadline: () => deadlineController?.resume(),
      withoutInferenceLease: (op) => op(),
    });
    const childTools = contactSupervisorTool ? [...readTools, contactSupervisorTool] : readTools;
    return runCliSubagent(
      agentDir,
      input,
      childTools,
      async () => {
        assertCliBackgroundToolAuthority(
          authority,
          input.currentV2Authority?.(),
          now,
          input.signal,
        );
      },
      (error) => {
        process.stderr.write(`aiden: background subagent diagnostic: ${error.message}\n`);
      },
      {
        onController: (controller) => {
          deadlineController = controller;
        },
      },
    );
  };
}

/**
 * Electron-free background subagent lifecycle seam for workspace chats hosted
 * by `aiden serve`. Bot subagents remain strictly foreground read-only in
 * `packages/cli/src/bot-subagents.ts`.
 */
/** The profile's agent trust and memory files, which no agent file tool may change. */
export function protectProfileAgentFiles(agentDir: string): void {
  registerProtectedSubagentForksRoot(agentDir);
  registerProtectedWorkflowTrustRoot(agentDir);
  addProtectedAgentConfigRoots([
    join(agentDir, SUBAGENT_AGENTS_TRUST_FILENAME),
    join(agentDir, WATCHDOG_GUIDANCE_TRUST_FILENAME),
    subagentMemoryRootDir(agentDir),
    subagentRefinementsRootDir(agentDir),
  ]);
}

export function createCliBackgroundSubagents(
  agentDir: string,
  options: CliBackgroundSubagentsOptions = {},
) {
  const storageFactory =
    options.storageFactory ??
    ((directory: string) =>
      createNativeSubagentRunStoreStorage(
        directory,
        resolveCliNativeBinary("aiden-subagent-run-store"),
      ));
  const transcriptStore = createSubagentTranscriptStore(async () =>
    join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY),
  );
  registerProtectedSubagentForksRoot(agentDir);
  registerProtectedWorkflowTrustRoot(agentDir);
  const store = createProductionSubagentRunStore({
    environment: options.environment,
    resolveUserDataDirectory: async () => {
      mkdirSync(agentDir, { recursive: true, mode: 0o700 });
      return agentDir;
    },
    storageFactory,
    now: options.now,
    deleteChatTranscripts: (chatId) => transcriptStore.deleteChat(chatId),
    deleteChatForkOverflows: (chatId) => deleteChatForkOverflows(agentDir, chatId),
  });
  const now = options.now ?? Date.now;
  const agentsService = createSubagentAgentsService({
    profileRoot: () => agentDir,
    homeDir: options.homeDir ?? homedir,
    listWorkspaces: options.listWorkspaces,
    now,
  });
  const watchdogService = createSubagentWatchdogService({
    profileRoot: () => agentDir,
    listWorkspaces: options.listWorkspaces,
    now,
  });
  const workflowTrustStore = new WorkflowResourceTrustStore(() => agentDir, now);
  const memoryRefinementsService = createSubagentMemoryRefinementsService({
    profileRoot: () => agentDir,
    listWorkspaces: options.listWorkspaces,
    now,
  });
  const git = createCliSubagentGitService();
  const worktreeManager =
    options.worktreeManager ??
    createSubagentWorktreeManager({
      resolveWorktreeRoot: async () => join(agentDir, "subagent-worktrees"),
      resolveRegistryDirectory: async () => join(agentDir, "subagent-worktrees-meta"),
      now,
      repositoryPaths: (folderPath) => git.repositoryPaths(folderPath),
      checkoutBytes: (folderPath, commit) => git.managedWorktreeCheckoutBytes(folderPath, commit),
      createWorktree: (folderPath, root, branch, signal, opts) =>
        git.createWorktree(folderPath, root, branch, signal, opts),
      rollbackWorktree: (folderPath, created, opts) =>
        git.rollbackWorktree(folderPath, created, opts),
      deleteManagedWorktree: async (managed, opts) => {
        await git.deleteManagedWorktree(
          managed.repositoryPath,
          managed.worktreePath,
          managed.branch,
          managed.createdFromHead,
          opts.signal ?? new AbortController().signal,
          managed.worktreeGitDir,
          managed.ownershipToken,
          managed.worktreeDevice,
          managed.worktreeInode,
          true,
          {
            force: opts.force,
            ...(opts.provisionedIgnored?.length
              ? { provisionedIgnored: opts.provisionedIgnored }
              : {}),
          },
        );
      },
      finalizeManagedWorktreeDeletion: async (managed) => {
        if (managed.worktreeGitDir && managed.ownershipToken) {
          await git.finalizeManagedWorktreeDeletion(
            managed.worktreePath,
            managed.worktreeGitDir,
            managed.ownershipToken,
          );
        }
      },
      verifyAdmission: (...args) => git.managedWorktreeUsable(...args),
      deletionPending: (...args) => git.managedWorktreeDeletionPending(...args),
      runWorktreeSetupHooks: async (event) => {
        const { notices, ranHooks } = await runWorktreeSetupHooksWithResult({
          sourceFolderPath: event.sourceFolderPath,
          sourceRoot: event.sourceRoot,
          worktreePath: event.worktreePath,
          workspacePath: event.workspacePath,
          workspaceId: event.workspace.id,
          branch: event.branch,
        });
        if (ranHooks.length > 0) {
          await git.invalidateWorktreeDisplayCache(event.worktreePath);
        }
        for (const notice of notices) {
          process.stderr.write(`aiden: hooks: ${notice}\n`);
        }
      },
    });
  const noticesRef: { current?: BackgroundSubagentNotices } = {};
  const escalationChangedListeners = new Set<
    (chatId: string, pending: readonly SubagentPendingEscalationView[]) => void
  >();
  if (options.onEscalationChanged) {
    escalationChangedListeners.add(options.onEscalationChanged);
  }
  const notifyEscalationChanged = (chatId: string) => {
    const pending = escalationRegistry.listPendingForChatId(chatId);
    for (const listener of escalationChangedListeners) {
      try {
        listener(chatId, pending);
      } catch {
        // Subscriber failures must never disrupt escalation delivery.
      }
    }
  };
  const escalationRegistry = new SubagentEscalationRegistryV2({
    now,
    onPendingOpened: (view) => {
      options.onEscalationRaised?.(view);
      notifyEscalationChanged(view.chatId);
    },
    onPendingSettled: (view) => {
      options.onEscalationSettled?.(view);
      notifyEscalationChanged(view.chatId);
    },
  });
  const runtime = createBackgroundSubagentRuntimeV2({
    store,
    worktreeManager,
    escalationRegistry,
    onPostEscalationNotice: async (input) => {
      await noticesRef.current?.postEscalationNotice(input);
    },
    runChild: options.runChild ?? defaultCliBackgroundChildRunner(agentDir, now),
    ...(options.runAcceptanceReviewer
      ? { runAcceptanceReviewer: options.runAcceptanceReviewer }
      : options.runChild
        ? {}
        : {
            runAcceptanceReviewer: async (reviewInput) => {
              const fresh = createFreshSubagentContext({
                chatId: reviewInput.authority.chatId,
                generationId: reviewInput.authority.generationId,
              });
              const readTools = buildSubagentCapabilityTools({
                workspaceRoot: reviewInput.workspaceRoot,
                permission: "full",
                capabilityProfile: {
                  kind: "subagent",
                  role: "reviewer",
                  inheritedCeiling: reviewInput.inheritedCeiling,
                },
              }).tools;
              return runCliSubagent(
                agentDir,
                {
                  authority: {
                    generationId: reviewInput.authority.generationId,
                    chatId: reviewInput.authority.chatId,
                    workspaceId: reviewInput.authority.workspaceId,
                  },
                  execution: "foreground",
                  runId: reviewInput.reviewerRunId,
                  childId: `child-${reviewInput.reviewerRunId}`,
                  groupId: `accept-review-${reviewInput.reviewerRunId}`,
                  runtime: reviewInput.runtime,
                  thinkingLevel: reviewInput.thinkingLevel,
                  workspaceRoot: reviewInput.workspaceRoot,
                  permission: "ask",
                  inheritedCeiling: reviewInput.inheritedCeiling,
                  v2Authority: reviewInput.authority,
                  currentV2Authority: () =>
                    reviewInput.signal.aborted ? undefined : reviewInput.authority,
                  context: {
                    mode: fresh.mode,
                    revisionHash: fresh.revisionHash,
                    messages: cloneSubagentContextMessages(fresh, reviewInput.runtime),
                  },
                  request: reviewInput.request,
                  signal: reviewInput.signal,
                },
                readTools,
                async () => {
                  if (reviewInput.signal.aborted) throw new Error("Acceptance reviewer cancelled.");
                },
                (error) => {
                  process.stderr.write(`aiden: acceptance reviewer diagnostic: ${error.message}\n`);
                },
              );
            },
          }),
    recordAcceptance: async (record) => {
      await store.upsertAcceptanceRecord(record);
    },
    createTranscript: createSubagentTranscriptFactory(transcriptStore, {
      onError: () => {
        process.stderr.write("aiden: Could not save a background helper conversation.\n");
      },
    }),
    isEnabled: options.isEnabled,
    now: options.now,
    onTerminal: options.onTerminal,
    onNeedsAttention: options.onNeedsAttention,
    onSnapshot: options.onSnapshot,
    onStoppedByCaller: (scope, runId) => noticesRef.current?.markStoppedByCaller(scope, runId),
    retryBackgroundRun: options.retryBackgroundRun,
    resumeBackgroundRun: options.resumeBackgroundRun,
  });

  const notices = options.postNotice
    ? new BackgroundSubagentNotices({
        listRuns: () => runtime.listAllRuns(),
        listRunsForChat: (chatId) => runtime.listRunsForChat(chatId),
        getRun: (runId) => runtime.getRun(runId),
        markNoticeDelivered: async (run) => {
          const res = await runtime.markNoticeDelivered(run.snapshot.runId, {
            chatId: run.snapshot.chatId,
            workspaceId: run.snapshot.workspaceId,
          });
          return res.changed;
        },
        post: options.postNotice,
        setTimer: (fn, ms) => {
          const timer = setTimeout(fn, ms);
          timer.unref?.();
          return timer;
        },
        clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
        onError: () => {
          process.stderr.write("aiden: Could not deliver a background helper completion notice.\n");
        },
      })
    : undefined;
  noticesRef.current = notices;
  if (notices) {
    runtime.onTerminal((run) => notices.onTerminal(run));
  }

  let initialized = false;
  let initializing: Promise<void> | undefined;

  async function ensureInitialized(): Promise<void> {
    if (initialized) return;
    if (!initializing) {
      initializing = (async () => {
        await store.initialize();
        await runtime.reconcileStartup();
        await notices?.recoverUndelivered();
        initialized = true;
      })().finally(() => {
        initializing = undefined;
      });
    }
    await initializing;
  }

  return {
    get activeCount(): number {
      return runtime.activeCount;
    },

    get selection() {
      return store.selection;
    },

    isAvailable(): boolean {
      return runtime.isAvailable();
    },

    async initialize(): Promise<void> {
      await ensureInitialized();
    },

    onTerminal: runtime.onTerminal,
    onNeedsAttention: runtime.onNeedsAttention,
    onSnapshot: runtime.onSnapshot,
    escalationRegistry,

    onEscalationChanged(
      listener: (chatId: string, pending: readonly SubagentPendingEscalationView[]) => void,
    ): () => void {
      escalationChangedListeners.add(listener);
      return () => escalationChangedListeners.delete(listener);
    },

    listPendingEscalations(chatId: string): SubagentPendingEscalationView[] {
      return escalationRegistry.listPendingForChatId(chatId);
    },

    answerEscalation(input: {
      chatId: string;
      workspaceId: string;
      runId: string;
      escalationId: string;
      reply: string;
    }): SubagentEscalationAnswerResult {
      return { answered: escalationRegistry.answerByHuman(input).resolved };
    },

    async launch(input: Parameters<typeof runtime.launch>[0]) {
      await ensureInitialized();
      return runtime.launch(input);
    },

    async manageForChat(
      scope: { chatId: string; workspaceId: string },
      request: Parameters<typeof runtime.manageForChat>[1],
    ) {
      await ensureInitialized();
      return runtime.manageForChat(scope, request);
    },

    async stopForChat(scope: { chatId: string; workspaceId: string }, runId: string) {
      if (!initialized && !existsSync(join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY))) {
        return undefined;
      }
      await ensureInitialized();
      return runtime.stopForChat(scope, runId);
    },

    async getRun(runId: string) {
      if (!initialized && !existsSync(join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY))) {
        return null;
      }
      await ensureInitialized();
      return runtime.getRun(runId);
    },

    async listRunsForChat(chatId: string) {
      if (!initialized && !existsSync(join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY))) {
        return [];
      }
      await ensureInitialized();
      return runtime.listRunsForChat(chatId);
    },

    async listByChat(chatId: string) {
      if (!initialized && !existsSync(join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY))) {
        return [];
      }
      await ensureInitialized();
      return store.listByChat(chatId);
    },

    trackedRun: runtime.trackedRun,
    worktreeManager,
    notices,
    discardWorktree: runtime.discardWorktree,

    quietChat(chatId: string): void {
      notices?.quietChat(chatId);
    },

    resumeChat(chatId: string): void {
      notices?.resumeChat(chatId);
    },

    hasActiveRunsForChat(chatId: string): boolean {
      return runtime.hasActiveRunsForChat(chatId);
    },

    async cancelChat(chatId: string): Promise<number> {
      notices?.chatDeleted(chatId);
      if (!initialized) return 0;
      return runtime.chatDeleted(chatId);
    },

    getOutputSchemaForRun: runtime.getOutputSchemaForRun,
    getAcceptanceSpecForRun: runtime.getAcceptanceSpecForRun,

    async getAcceptanceRecord(runId: string) {
      await ensureInitialized();
      return store.getAcceptanceRecord(runId);
    },

    async listAcceptanceRecordsByChat(chatId: string) {
      await ensureInitialized();
      return store.listAcceptanceRecordsByChat(chatId);
    },

    async markNoticeDelivered(runId: string, scope: { chatId: string; workspaceId: string }) {
      await ensureInitialized();
      return runtime.markNoticeDelivered(runId, scope);
    },

    async workspaceRevoked(workspaceId: string): Promise<number> {
      if (!initialized) return 0;
      return runtime.workspaceRevoked(workspaceId);
    },

    async deleteChat(chatId: string): Promise<void> {
      if (
        !initialized &&
        !existsSync(join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY)) &&
        !existsSync(join(agentDir, "subagent-runs")) &&
        !existsSync(join(agentDir, "subagent-worktrees-meta")) &&
        !existsSync(join(agentDir, SUBAGENT_FORKS_DIRECTORY))
      ) {
        return;
      }
      await ensureInitialized();
      notices?.chatDeleted(chatId);
      await runtime.chatDeleted(chatId);
      await store.deleteChat(chatId);
      await store.completeChatDeletion(chatId);
    },

    async shutdown(graceMs = 3_000): Promise<boolean> {
      notices?.dispose();
      await agentsService.flush().catch(() => undefined);
      await watchdogService.flush().catch(() => undefined);
      if (!initialized) return true;
      const settled = await runtime.shutdown(graceMs);
      await store.flush().catch(() => undefined);
      await store.close().catch(() => undefined);
      return settled;
    },
    agentsService,
    watchdogService,
    memoryRefinementsService,
    workflowTrustStore,
    workflowProcessRegistry: createWorkflowProcessRegistry(),
    async postWorkflowNotice(post: AgentNoticePost): Promise<AgentNoticeOutcome | undefined> {
      return options.postNotice?.(post);
    },
    async upsertWorkflowRun(record: WorkflowRunRecordV2): Promise<WorkflowRunRecordV2 | null> {
      await ensureInitialized();
      return store.upsertWorkflowRun(record);
    },
    async getWorkflowRun(workflowId: string): Promise<WorkflowRunRecordV2 | null> {
      await ensureInitialized();
      return store.getWorkflowRun(workflowId);
    },
    async listWorkflowRunsByChat(chatId: string): Promise<WorkflowRunRecordV2[]> {
      await ensureInitialized();
      return store.listWorkflowRunsByChat(chatId);
    },
    async listInterruptedWorkflowRuns(limit?: number): Promise<WorkflowRunRecordV2[]> {
      await ensureInitialized();
      return store.listInterruptedWorkflowRuns(limit);
    },
    async prepareWorkflowResume<TAuthority = unknown>(
      input: Omit<PrepareWorkflowResumeInput<TAuthority>, "store">,
    ) {
      await ensureInitialized();
      return prepareWorkflowResumeV2({
        ...input,
        store,
      });
    },
    runWorkflowPipeline: (
      input: Omit<WorkflowLanesExecutorInput, "worktreeManager"> & {
        readonly worktreeManager?: WorkflowLanesExecutorInput["worktreeManager"];
      },
    ) =>
      executeWorkflowLanes({
        ...input,
        worktreeManager: input.worktreeManager ?? worktreeManager,
      }),
    validateWorkflowScript: (input: {
      readonly request: WorkflowScriptRequest;
      readonly workspaceRoot?: string;
      readonly hostShellAvailable?: boolean;
    }) =>
      validateWorkflowScriptRequest({
        ...input,
        trustStore: workflowTrustStore,
      }),
    runWorkflowScript: (
      input: Omit<ExecuteWorkflowScriptInput, "trustStore"> & {
        readonly trustStore?: ExecuteWorkflowScriptInput["trustStore"];
      },
    ) =>
      executeWorkflowScript({
        ...input,
        trustStore: input.trustStore ?? workflowTrustStore,
        bundlePath: input.bundlePath ?? resolveWorkflowScriptHostBundlePath(),
      }),
    resolveAgentProfileContext: (params: {
      readonly chatId: string;
      readonly canonicalWorkspaceRoot?: string;
      readonly agentName: string;
      readonly source: "builtin" | "user" | "project";
      readonly customAgentMemoryEnabled: boolean;
      readonly workspaceWriteAuthorized: boolean;
      readonly depth: number;
    }) =>
      resolveSubagentAgentProfileRuntimeContext({
        service: memoryRefinementsService,
        profileRoot: agentDir,
        chatId: params.chatId,
        canonicalWorkspaceRoot: params.canonicalWorkspaceRoot,
        agentName: params.agentName,
        source: params.source,
        customAgentMemoryEnabled: params.customAgentMemoryEnabled,
        workspaceWriteAuthorized: params.workspaceWriteAuthorized,
        depth: params.depth,
      }),
  };
}

export type CliBackgroundSubagents = ReturnType<typeof createCliBackgroundSubagents>;

/**
 * Fail-closed Remote Rev 74 (`agents:questions-v1`) question-answer guard for
 * `aiden serve`: verifies chat ownership (non-Bot, non-ephemeral, non-owned)
 * AND live workspace permission (`!== "none"`) before settling an escalation.
 */
export async function answerCliRemoteAgentQuestion(input: {
  chatId: string;
  runId: string;
  escalationId: string;
  reply: string;
  getChat: (chatId: string) => Promise<
    | {
        id: string;
        workspaceId?: string | null;
        botId?: string | null;
        ephemeral?: boolean;
        owner?: unknown;
      }
    | undefined
    | null
  >;
  getWorkspace: (workspaceId: string) => Promise<{ permission: string } | undefined | null>;
  resolveWorkspaceId: (workspaceId?: string | null) => string;
  answerEscalation: CliBackgroundSubagents["answerEscalation"];
}): Promise<boolean> {
  const chat = await input.getChat(input.chatId);
  if (!chat || chat.id !== input.chatId || chat.botId || chat.ephemeral || chat.owner) {
    return false;
  }
  const workspaceId = input.resolveWorkspaceId(chat.workspaceId);
  const workspace = await input.getWorkspace(workspaceId);
  if (!workspace || workspace.permission === "none") return false;
  return input.answerEscalation({
    chatId: input.chatId,
    workspaceId,
    runId: input.runId,
    escalationId: input.escalationId,
    reply: input.reply,
  }).answered;
}
