import type { McpToolCallNotSentError } from "./subagent-effect-v2.js";
import type { BackgroundSubagentStoreV2 } from "./background-lifecycle-v2.js";
import {
  adaptSubagentRunSnapshotV2ToV1,
  markTrustedSubagentRunSnapshotList,
  parseSubagentRunSnapshot,
  type SubagentEffectActivityV1,
  type SubagentRunSnapshot,
  type SubagentRunSnapshotV1,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import type { SubagentRunStore } from "./subagent-run-store-core.js";
import type { SubagentAcceptanceRecordV2 } from "./subagent-acceptance-core.js";
import type { WorkflowRunRecordV2 } from "./workflow-reuse-core.js";
import type {
  MutableSubagentPrivateRunManifestV2,
  SubagentRunStoreV2,
} from "./subagent-run-store-v2-core.js";

export type SubagentRunStoreSelection = "v1" | "v2";
export type SubagentRunProjection = "native" | "v1";

export interface SubagentRunStoreDispatcherOptions {
  selection: SubagentRunStoreSelection;
  projection?: SubagentRunProjection;
  /** Required for V2: runs prepare/commit or verifies an existing committed migration. */
  prepareV2?: () => Promise<void>;
  /** Required for V2: fresh-reads V1 and advances V2's source checkpoint. */
  checkpointV1Mutation?: () => Promise<void>;
  /**
   * Removes the chat's saved helper conversations. Tried once the deletion
   * tombstone is durable, and required before it is cleared, so a crash in
   * between leaves the tombstone for the startup retry.
   */
  deleteChatTranscripts?: (chatId: string) => Promise<void>;
  /**
   * Removes the chat's pruned-fork overflow sidecars (`subagent-forks/`).
   * Tried alongside `deleteChatTranscripts` and required before tombstone clear.
   */
  deleteChatForkOverflows?: (chatId: string) => Promise<void>;
  v1: Pick<
    SubagentRunStore,
    | "initialize"
    | "upsert"
    | "get"
    | "listByChat"
    | "deleteChat"
    | "pendingChatDeletions"
    | "completeChatDeletion"
    | "flush"
    | "close"
  > & {
    getWithEffectActivity?(
      runId: string,
      chatId: string,
    ): Promise<{ snapshot: SubagentRunSnapshotV1; effects: SubagentEffectActivityV1[] } | null>;
  };
  v2: Pick<
    SubagentRunStoreV2,
    | "reserveRun"
    | "releaseRunReservation"
    | "initialize"
    | "upsert"
    | "get"
    | "listByChat"
    | "prepareEffect"
    | "authorizeEffect"
    | "markEffectDispatchStarted"
    | "cancelEffectBeforeDispatch"
    | "finishEffect"
    | "getEffect"
    | "listEffectsByChat"
    | "listEffectActivityForRun"
    | "preflightChatDeletion"
    | "deleteChat"
    | "pendingChatDeletions"
    | "completeChatDeletion"
    | "flush"
    | "close"
  > & {
    background?: BackgroundSubagentStoreV2;
    upsertAcceptanceRecord?: SubagentRunStoreV2["upsertAcceptanceRecord"];
    getAcceptanceRecord?: SubagentRunStoreV2["getAcceptanceRecord"];
    listAcceptanceRecordsByChat?: SubagentRunStoreV2["listAcceptanceRecordsByChat"];
    upsertWorkflowRun?: SubagentRunStoreV2["upsertWorkflowRun"];
    getWorkflowRun?: SubagentRunStoreV2["getWorkflowRun"];
    listWorkflowRunsByChat?: SubagentRunStoreV2["listWorkflowRunsByChat"];
    listInterruptedWorkflowRuns?: SubagentRunStoreV2["listInterruptedWorkflowRuns"];
    claimWorkflowResume?: SubagentRunStoreV2["claimWorkflowResume"];
    releaseWorkflowResumeClaim?: SubagentRunStoreV2["releaseWorkflowResumeClaim"];
    getWithEffectActivity?(
      runId: string,
      chatId: string,
    ): Promise<{ snapshot: SubagentRunSnapshotV2; effects: SubagentEffectActivityV1[] } | null>;
  };
}

function projectV2(
  snapshot: SubagentRunSnapshotV2,
  projection: SubagentRunProjection,
): SubagentRunSnapshot {
  if (projection === "native") return snapshot;
  const projected = adaptSubagentRunSnapshotV2ToV1(snapshot);
  if (!projected) throw new Error("Subagent V2 history could not be projected safely.");
  return projected;
}

/**
 * Explicit persistence selection. V2 never falls back to V1 after activation,
 * and rollback selection never opens or mutates V2. The only dual-store
 * mutation is privacy deletion, where the rollback-readable V1 marker is
 * installed first and cleared last.
 */
export function createSubagentRunStoreDispatcher(options: SubagentRunStoreDispatcherOptions) {
  const projection = options.projection ?? "native";
  let initialized = false;

  function requireInitialized(): void {
    if (!initialized) throw new Error("Subagent run-store dispatcher is not initialized.");
  }

  // The durable tombstone already guarantees removal: completeChatDeletion
  // repeats this and must succeed. Removing early just frees the space now.
  async function removeTranscriptsEarly(chatId: string): Promise<void> {
    await options.deleteChatTranscripts?.(chatId).catch(() => undefined);
    await options.deleteChatForkOverflows?.(chatId).catch(() => undefined);
  }

  const background: BackgroundSubagentStoreV2 | undefined =
    options.selection === "v2" && options.v2.background
      ? {
          async get(runId) {
            requireInitialized();
            return options.v2.background!.get(runId);
          },
          async put(run, expectedRevision) {
            requireInitialized();
            return options.v2.background!.put(run, expectedRevision);
          },
          async list() {
            requireInitialized();
            return options.v2.background!.list();
          },
        }
      : undefined;

  return {
    selection: options.selection,
    background,

    async reserveRun(runId: string): Promise<void> {
      requireInitialized();
      if (options.selection === "v2") await options.v2.reserveRun(runId);
    },

    releaseRunReservation(runId: string): void {
      if (options.selection === "v2") options.v2.releaseRunReservation(runId);
    },

    async initialize(): Promise<void> {
      if (initialized) return;
      if (options.selection === "v1") {
        await options.v1.initialize();
      } else {
        if (!options.prepareV2 || !options.checkpointV1Mutation) {
          throw new Error(
            "V2 persistence requires migration preparation and V1 checkpoint coordination.",
          );
        }
        // Do not initialize V1 here: ordinary V1 startup reconciliation is a
        // write and would invalidate the migration source checkpoint.
        await options.prepareV2();
        await options.v2.initialize();
      }
      initialized = true;
    },

    async upsert(
      value: unknown,
      manifest?: MutableSubagentPrivateRunManifestV2,
    ): Promise<SubagentRunSnapshot> {
      requireInitialized();
      if (options.selection === "v1") {
        const parsed = parseSubagentRunSnapshot(value);
        if (!parsed) throw new Error("Invalid subagent snapshot.");
        const v1 = parsed.version === 1 ? parsed : adaptSubagentRunSnapshotV2ToV1(parsed);
        if (!v1)
          throw new Error("Subagent V2 snapshot cannot be represented by V1 rollback storage.");
        return options.v1.upsert(v1);
      }
      if (!manifest)
        throw new Error("V2 persistence requires an exact snapshot and private manifest.");
      return projectV2(await options.v2.upsert(value, manifest), projection);
    },

    async get(runId: string): Promise<SubagentRunSnapshot | null> {
      requireInitialized();
      if (options.selection === "v1") return options.v1.get(runId);
      const snapshot = await options.v2.get(runId);
      return snapshot ? projectV2(snapshot, projection) : null;
    },

    async listByChat(chatId: string): Promise<SubagentRunSnapshot[]> {
      requireInitialized();
      if (options.selection === "v1") return options.v1.listByChat(chatId);
      return markTrustedSubagentRunSnapshotList(
        (await options.v2.listByChat(chatId)).map((snapshot) => projectV2(snapshot, projection)),
      );
    },

    async getWithEffectActivity(
      runId: string,
      chatId: string,
    ): Promise<{ snapshot: SubagentRunSnapshot; effects: SubagentEffectActivityV1[] } | null> {
      requireInitialized();
      if (options.selection === "v1") {
        if (options.v1.getWithEffectActivity) {
          return options.v1.getWithEffectActivity(runId, chatId);
        }
        const snapshot = await options.v1.get(runId);
        return snapshot && snapshot.chatId === chatId ? { snapshot, effects: [] } : null;
      }
      if (options.v2.getWithEffectActivity) {
        const detail = await options.v2.getWithEffectActivity(runId, chatId);
        return detail
          ? { snapshot: projectV2(detail.snapshot, projection), effects: detail.effects }
          : null;
      }
      const snapshot = await options.v2.get(runId);
      if (!snapshot || snapshot.chatId !== chatId) return null;
      const effects = await options.v2.listEffectActivityForRun(runId, chatId);
      return { snapshot: projectV2(snapshot, projection), effects };
    },

    async prepareEffect(value: unknown) {
      requireInitialized();
      if (options.selection !== "v2")
        throw new Error("Durable subagent effects require V2 persistence.");
      return options.v2.prepareEffect(value);
    },

    async authorizeEffect(value: unknown) {
      requireInitialized();
      if (options.selection !== "v2")
        throw new Error("Durable subagent effects require V2 persistence.");
      return options.v2.authorizeEffect(value);
    },

    async markEffectDispatchStarted(value: unknown) {
      requireInitialized();
      if (options.selection !== "v2")
        throw new Error("Durable subagent effects require V2 persistence.");
      return options.v2.markEffectDispatchStarted(value);
    },

    async cancelEffectBeforeDispatch(value: unknown, unsent?: McpToolCallNotSentError) {
      requireInitialized();
      if (options.selection !== "v2")
        throw new Error("Durable subagent effects require V2 persistence.");
      return options.v2.cancelEffectBeforeDispatch(value, unsent);
    },

    async finishEffect(value: unknown) {
      requireInitialized();
      if (options.selection !== "v2")
        throw new Error("Durable subagent effects require V2 persistence.");
      return options.v2.finishEffect(value);
    },

    async getEffect(value: unknown) {
      requireInitialized();
      if (options.selection !== "v2") return null;
      return options.v2.getEffect(value);
    },

    async listEffectsByChat(chatId: string) {
      requireInitialized();
      if (options.selection !== "v2") return [];
      return options.v2.listEffectsByChat(chatId);
    },

    async listEffectActivityForRun(runId: string, chatId: string) {
      requireInitialized();
      if (options.selection !== "v2") return [];
      return options.v2.listEffectActivityForRun(runId, chatId);
    },

    async deleteChat(chatId: string): Promise<void> {
      requireInitialized();
      if (options.selection === "v1") {
        await options.v1.deleteChat(chatId);
        await removeTranscriptsEarly(chatId);
        return;
      }
      // A rollback process only understands V1, so its durable deletion marker
      // must win before the canonical V2 history is removed. Advance the
      // shared checkpoint only after both stores carry the tombstone: a crash
      // in either earlier window then blocks V2 activation instead of making
      // deleted canonical history visible again.
      await options.v2.preflightChatDeletion(chatId);
      await options.v1.deleteChat(chatId);
      await options.v2.deleteChat(chatId);
      await options.checkpointV1Mutation!();
      await removeTranscriptsEarly(chatId);
    },

    async pendingChatDeletions(): Promise<string[]> {
      requireInitialized();
      if (options.selection === "v1") return options.v1.pendingChatDeletions();
      const [v1, v2] = await Promise.all([
        options.v1.pendingChatDeletions(),
        options.v2.pendingChatDeletions(),
      ]);
      return [...new Set([...v1, ...v2])];
    },

    async completeChatDeletion(chatId: string): Promise<void> {
      requireInitialized();
      // Helper conversations and fork overflow sidecars go before any tombstone
      // is cleared; a failure keeps the tombstone so startup tries again.
      await options.deleteChatTranscripts?.(chatId);
      await options.deleteChatForkOverflows?.(chatId);
      if (options.selection === "v1") {
        await options.v1.completeChatDeletion(chatId);
        return;
      }
      // Clearing V1 last keeps rollback fail-closed if either acknowledgement
      // is interrupted after the chat itself has disappeared.
      await options.v2.completeChatDeletion(chatId);
      await options.v1.completeChatDeletion(chatId);
      // A crash between the V1 mutation and this update remains deliberately
      // fail-closed. A later schema phase can remove that availability gap by
      // persisting the cross-store transaction in deletionTransactions.
      await options.checkpointV1Mutation!();
    },

    async upsertAcceptanceRecord(
      record: SubagentAcceptanceRecordV2,
    ): Promise<SubagentAcceptanceRecordV2 | null> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.upsertAcceptanceRecord) return null;
      return options.v2.upsertAcceptanceRecord(record);
    },

    async getAcceptanceRecord(runId: string): Promise<SubagentAcceptanceRecordV2 | null> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.getAcceptanceRecord) return null;
      return options.v2.getAcceptanceRecord(runId);
    },

    async listAcceptanceRecordsByChat(chatId: string): Promise<SubagentAcceptanceRecordV2[]> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.listAcceptanceRecordsByChat) return [];
      return options.v2.listAcceptanceRecordsByChat(chatId);
    },

    async upsertWorkflowRun(record: WorkflowRunRecordV2): Promise<WorkflowRunRecordV2 | null> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.upsertWorkflowRun) return null;
      return options.v2.upsertWorkflowRun(record);
    },

    async getWorkflowRun(workflowId: string): Promise<WorkflowRunRecordV2 | null> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.getWorkflowRun) return null;
      return options.v2.getWorkflowRun(workflowId);
    },

    async listWorkflowRunsByChat(chatId: string): Promise<WorkflowRunRecordV2[]> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.listWorkflowRunsByChat) return [];
      return options.v2.listWorkflowRunsByChat(chatId);
    },

    async listInterruptedWorkflowRuns(limit?: number): Promise<WorkflowRunRecordV2[]> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.listInterruptedWorkflowRuns) return [];
      return options.v2.listInterruptedWorkflowRuns(limit);
    },

    async claimWorkflowResume(
      input: Parameters<SubagentRunStoreV2["claimWorkflowResume"]>[0],
    ): Promise<
      | { readonly claimed: true; readonly workflow: WorkflowRunRecordV2 }
      | { readonly claimed: false; readonly reason: "not_found" | "busy" | "deleted" }
    > {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.claimWorkflowResume) {
        return { claimed: false, reason: "not_found" };
      }
      return options.v2.claimWorkflowResume(input);
    },

    async releaseWorkflowResumeClaim(workflowId: string, claimId: string): Promise<boolean> {
      requireInitialized();
      if (options.selection !== "v2" || !options.v2.releaseWorkflowResumeClaim) return false;
      return options.v2.releaseWorkflowResumeClaim(workflowId, claimId);
    },

    async flush(): Promise<void> {
      requireInitialized();
      if (options.selection === "v1") await options.v1.flush();
      else await Promise.all([options.v1.flush(), options.v2.flush()]);
    },

    async close(): Promise<void> {
      if (options.selection === "v1") await options.v1.close();
      else await Promise.all([options.v1.close(), options.v2.close()]);
    },
  };
}

export type SubagentRunStoreDispatcher = ReturnType<typeof createSubagentRunStoreDispatcher>;

export type SubagentRunStoreDispatcherSnapshot = SubagentRunSnapshotV1 | SubagentRunSnapshotV2;
