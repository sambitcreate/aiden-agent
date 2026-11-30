import { existsSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { SubagentAuthorityV2 } from "../../../main/services/subagents/authority-v2.js";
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
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { runCliSubagent } from "./subagent-process.ts";

export interface CliBackgroundSubagentsOptions {
  environment?: Readonly<Record<string, string | undefined>>;
  storageFactory?: (directory: string) => SubagentRunStoreStorage;
  runChild?: (input: RunSubagentChildInput) => Promise<SubagentTaskResult>;
  isEnabled?: () => boolean;
  now?: () => number;
  onTerminal?: (run: BackgroundSubagentRunV2) => void | Promise<void>;
  onNeedsAttention?: (run: BackgroundSubagentRunV2) => void | Promise<void>;
  onSnapshot?: (snapshot: SubagentRunSnapshotV2) => void;
}

function resolveCliRunStoreBinary(): string | undefined {
  const here = dirname(fileURLToPath(import.meta.url));
  const entry = process.env.AIDEN_CLI_ENTRY?.trim();
  const candidates = [
    ...(entry ? [join(dirname(entry), "native", "aiden-subagent-run-store")] : []),
    join(here, "native", "aiden-subagent-run-store"),
    resolve(here, "../native/aiden-subagent-run-store"),
    join(here, "app", "native", "aiden-subagent-run-store"),
    resolve(here, "../../../build/native/aiden-subagent-run-store"),
  ];
  return candidates.find((candidate) => existsSync(candidate));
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
    return runCliSubagent(
      agentDir,
      input,
      readTools,
      async () => {
        assertCliBackgroundToolAuthority(authority, input.currentV2Authority?.(), now, input.signal);
      },
      (error) => {
        process.stderr.write(`aiden: background subagent diagnostic: ${error.message}\n`);
      },
    );
  };
}

/**
 * Electron-free background subagent lifecycle seam for workspace chats hosted
 * by `aiden serve`. Bot subagents remain strictly foreground read-only in
 * `packages/cli/src/bot-subagents.ts`.
 */
export function createCliBackgroundSubagents(
  agentDir: string,
  options: CliBackgroundSubagentsOptions = {},
) {
  const storageFactory =
    options.storageFactory ??
    ((directory: string) =>
      createNativeSubagentRunStoreStorage(directory, resolveCliRunStoreBinary()));
  const transcriptStore = createSubagentTranscriptStore(async () =>
    join(agentDir, SUBAGENT_RUNS_V2_DIRECTORY),
  );
  const store = createProductionSubagentRunStore({
    environment: options.environment,
    resolveUserDataDirectory: async () => {
      mkdirSync(agentDir, { recursive: true, mode: 0o700 });
      return agentDir;
    },
    storageFactory,
    now: options.now,
    deleteChatTranscripts: (chatId) => transcriptStore.deleteChat(chatId),
  });
  const now = options.now ?? Date.now;
  const runtime = createBackgroundSubagentRuntimeV2({
    store,
    runChild: options.runChild ?? defaultCliBackgroundChildRunner(agentDir, now),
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
  });

  let initialized = false;
  let initializing: Promise<void> | undefined;

  async function ensureInitialized(): Promise<void> {
    if (initialized) return;
    if (!initializing) {
      initializing = (async () => {
        await store.initialize();
        await runtime.reconcileStartup();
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

    hasActiveRunsForChat(chatId: string): boolean {
      return runtime.hasActiveRunsForChat(chatId);
    },

    async cancelChat(chatId: string): Promise<number> {
      if (!initialized) return 0;
      return runtime.chatDeleted(chatId);
    },

    async markNoticeDelivered(
      runId: string,
      scope: { chatId: string; workspaceId: string },
    ) {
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
        !existsSync(join(agentDir, "subagent-runs"))
      ) {
        return;
      }
      await ensureInitialized();
      await runtime.chatDeleted(chatId);
      await store.deleteChat(chatId);
      await store.completeChatDeletion(chatId);
    },

    async shutdown(graceMs = 3_000): Promise<boolean> {
      if (!initialized) return true;
      const settled = await runtime.shutdown(graceMs);
      await store.flush().catch(() => undefined);
      await store.close().catch(() => undefined);
      return settled;
    },
  };
}

export type CliBackgroundSubagents = ReturnType<typeof createCliBackgroundSubagents>;
