import * as fs from "node:fs/promises";
import * as path from "node:path";
import { markTrustedSubagentRunSnapshotList } from "../../../renderer/shared/subagent-runs.js";
import { createSubagentRunStore } from "./subagent-run-store-core.js";
import {
  createSubagentRunStoreDispatcher,
  type SubagentRunStoreDispatcher,
  type SubagentRunStoreSelection,
} from "./subagent-run-store-dispatcher.js";
import { createSubagentRunStoreV2, type SubagentRunStoreV2 } from "./subagent-run-store-v2-core.js";
import {
  migrateSubagentRunStoreV2WithState,
  readSubagentRunStoreV1CheckpointV2,
} from "./subagent-run-store-v2-migration.js";
import {
  createNativeSubagentRunStoreStorage,
  type SubagentRunStoreStorage,
} from "./subagent-run-store-io.js";
import { subagentV2Enabled } from "./feature-flag.js";

const V1_DIRECTORY = "subagent-runs";
export const SUBAGENT_RUNS_V2_DIRECTORY = "subagent-runs-v2";
const V2_DIRECTORY = SUBAGENT_RUNS_V2_DIRECTORY;

async function directoryHasAnyEntryFailClosed(directory: string): Promise<boolean> {
  try {
    const stat = await fs.lstat(directory);
    if (stat.isSymbolicLink() || !stat.isDirectory()) return true;
    const entries = await fs.readdir(directory);
    return entries.length > 0;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code !== "ENOENT";
  }
}

export interface ProductionSubagentRunStoreOptions {
  environment?: Readonly<Record<string, string | undefined>>;
  resolveUserDataDirectory: () => Promise<string>;
  storageFactory?: (directory: string) => SubagentRunStoreStorage;
  /**
   * Enable lstat/readdir fast paths for empty profiles and missing V1 dirs.
   * Defaults to true when using real native storage (`storageFactory === undefined`).
   */
  useFilesystemFastPaths?: boolean;
  /**
   * Allow data calls before explicit `initialize()` (for the production singleton
   * when startup skips pre-admission loading on profiles with no subagent dirs).
   */
  autoInitializeOnDemand?: boolean;
  now?: () => number;
  /** Removes a deleted chat's saved helper conversations. */
  deleteChatTranscripts?: (chatId: string) => Promise<void>;
  /** Removes a deleted chat's pruned-fork overflow sidecars. */
  deleteChatForkOverflows?: (chatId: string) => Promise<void>;
}

export function productionSubagentRunStoreSelection(
  environment: Readonly<Record<string, string | undefined>> = process.env,
): SubagentRunStoreSelection {
  return subagentV2Enabled(environment) ? "v2" : "v1";
}

/**
 * One production-effective lifecycle selector. V2 migration and canonical
 * reads share the exact same directories used by startup, projector writes,
 * history reads, deletion recovery, and shutdown flushing.
 */
export function createProductionSubagentRunStore(options: ProductionSubagentRunStoreOptions) {
  const selection = productionSubagentRunStoreSelection(options.environment);
  const storageFactory = options.storageFactory ?? createNativeSubagentRunStoreStorage;
  let directoriesPromise: Promise<{ userData: string; v1: string; v2: string }> | undefined;

  async function directories() {
    directoriesPromise ??= options.resolveUserDataDirectory().then((userData) => {
      if (!path.isAbsolute(userData)) {
        throw new Error("Subagent production storage requires an absolute userData directory.");
      }
      return {
        userData,
        v1: path.join(userData, V1_DIRECTORY),
        v2: path.join(userData, V2_DIRECTORY),
      };
    });
    return directoriesPromise;
  }

  const v1 = createSubagentRunStore(async () => (await directories()).v1, {
    storageFactory,
    now: options.now,
  });
  const v2: SubagentRunStoreV2 = createSubagentRunStoreV2(async () => (await directories()).v2, {
    storageFactory,
    now: options.now,
  });

  const useFilesystemFastPaths =
    options.useFilesystemFastPaths ?? options.storageFactory === undefined;

  async function withV1Store<T>(
    operation: (v1Storage: SubagentRunStoreStorage) => Promise<T>,
  ): Promise<T> {
    const resolved = await directories();
    const v1Storage = storageFactory(resolved.v1);
    try {
      return await operation(v1Storage);
    } finally {
      await v1Storage.close();
    }
  }

  function createLazyStorageProxy(getStorage: () => SubagentRunStoreStorage): {
    storage: SubagentRunStoreStorage;
    hasOpened: () => boolean;
  } {
    let opened: SubagentRunStoreStorage | undefined;
    const ensure = () => {
      opened ??= getStorage();
      return opened;
    };
    return {
      hasOpened: () => opened !== undefined,
      storage: {
        cleanup: () => ensure().cleanup(),
        read: () => ensure().read(),
        write: (expectedGeneration, serialized) => ensure().write(expectedGeneration, serialized),
        syncDirectory: () => ensure().syncDirectory(),
        stat: () => {
          const inner = ensure();
          if (!inner.stat) {
            return Promise.reject(new Error("Subagent storage does not support stat()."));
          }
          return inner.stat();
        },
        close: () => (opened ? opened.close() : Promise.resolve()),
      },
    };
  }

  const dispatcher = createSubagentRunStoreDispatcher({
    selection,
    // V2 snapshots are already a bounded renderer-safe projection. Native
    // reads preserve explicit context/control metadata; rollback still returns
    // exact V1 because that is the selected store.
    projection: "native",
    v1,
    v2,
    ...(options.deleteChatTranscripts
      ? { deleteChatTranscripts: options.deleteChatTranscripts }
      : {}),
    ...(options.deleteChatForkOverflows
      ? { deleteChatForkOverflows: options.deleteChatForkOverflows }
      : {}),
    ...(selection === "v2"
      ? {
          prepareV2: () =>
            v2.prepareWithStorage(async (v2Storage) => {
              const resolved = await directories();
              const lazyV1 = createLazyStorageProxy(() => storageFactory(resolved.v1));
              try {
                const migration = await migrateSubagentRunStoreV2WithState(
                  lazyV1.storage,
                  v2Storage,
                  {
                    now: options.now,
                    isV1Missing: useFilesystemFastPaths
                      ? async () => !(await directoryHasAnyEntryFailClosed(resolved.v1))
                      : undefined,
                  },
                );
                return {
                  database: migration.database,
                  generation: migration.generation,
                  rawBytes: migration.rawBytes,
                };
              } finally {
                if (lazyV1.hasOpened()) {
                  await lazyV1.storage.close();
                }
              }
            }),
          checkpointV1Mutation: () =>
            withV1Store(async (v1Storage) => {
              const checkpoint = await readSubagentRunStoreV1CheckpointV2(v1Storage);
              await v2.updateV1Checkpoint(checkpoint);
            }),
        }
      : {}),
  });

  let initializeCalled = false;
  let deferredEmptyInit = false;
  let materialized = false;
  let initPromise: Promise<void> | undefined;
  let materializePromise: Promise<void> | undefined;

  async function hasPersistedStoreEntries(): Promise<boolean> {
    if (!useFilesystemFastPaths) return true;
    const resolved = await directories();
    return (
      (await directoryHasAnyEntryFailClosed(resolved.v1)) ||
      (await directoryHasAnyEntryFailClosed(resolved.v2))
    );
  }

  async function materialize(): Promise<void> {
    if (materialized) return;
    if (!materializePromise) {
      materializePromise = (async () => {
        await dispatcher.initialize();
        materialized = true;
        deferredEmptyInit = false;
      })().catch((error) => {
        materializePromise = undefined;
        throw error;
      });
    }
    await materializePromise;
  }

  async function runInitialize(): Promise<void> {
    initializeCalled = true;
    if (materialized) return;
    if (materializePromise) {
      await materializePromise;
      return;
    }
    if (!initPromise) {
      initPromise = (async () => {
        if (useFilesystemFastPaths && !(await hasPersistedStoreEntries())) {
          deferredEmptyInit = true;
          return;
        }
        await materialize();
      })().catch((error) => {
        initPromise = undefined;
        throw error;
      });
    }
    await initPromise;
  }

  async function prepareForWrite(): Promise<void> {
    if (!initializeCalled) {
      if (!options.autoInitializeOnDemand) return;
      await runInitialize();
    }
    if (!materialized) {
      await materialize();
    }
  }

  async function runRead<T>(emptyValue: () => T, operation: () => Promise<T>): Promise<T> {
    if (!initializeCalled) {
      if (!options.autoInitializeOnDemand) return operation();
      await runInitialize();
    }
    if (materialized) return operation();
    if (materializePromise) {
      await materializePromise;
      return operation();
    }
    if (deferredEmptyInit && !(await hasPersistedStoreEntries())) {
      if (materialized) return operation();
      if (materializePromise) {
        await materializePromise;
        return operation();
      }
      return emptyValue();
    }
    await materialize();
    return operation();
  }

  const dispatcherBackground = dispatcher.background;
  const store: SubagentRunStoreDispatcher = {
    get selection() {
      return dispatcher.selection;
    },

    background: dispatcherBackground
      ? {
          get: (runId) =>
            runRead(
              () => null,
              () => dispatcherBackground.get(runId),
            ),
          put: async (run, expectedRevision) => {
            await prepareForWrite();
            return dispatcherBackground.put(run, expectedRevision);
          },
          list: () =>
            runRead(
              () => [],
              () => dispatcherBackground.list(),
            ),
        }
      : undefined,

    async reserveRun(runId) {
      await prepareForWrite();
      return dispatcher.reserveRun(runId);
    },

    releaseRunReservation(runId) {
      dispatcher.releaseRunReservation(runId);
    },

    initialize: () => runInitialize(),

    async upsert(value, manifest) {
      await prepareForWrite();
      return dispatcher.upsert(value, manifest);
    },

    get: (runId) =>
      runRead(
        () => null,
        () => dispatcher.get(runId),
      ),

    listByChat: (chatId) =>
      runRead(
        () => markTrustedSubagentRunSnapshotList([]),
        () => dispatcher.listByChat(chatId),
      ),

    getWithEffectActivity: (runId, chatId) =>
      runRead(
        () => null,
        () => dispatcher.getWithEffectActivity(runId, chatId),
      ),

    async prepareEffect(value) {
      await prepareForWrite();
      return dispatcher.prepareEffect(value);
    },

    async authorizeEffect(value) {
      await prepareForWrite();
      return dispatcher.authorizeEffect(value);
    },

    async markEffectDispatchStarted(value) {
      await prepareForWrite();
      return dispatcher.markEffectDispatchStarted(value);
    },

    async cancelEffectBeforeDispatch(value, unsent) {
      await prepareForWrite();
      return dispatcher.cancelEffectBeforeDispatch(value, unsent);
    },

    async finishEffect(value) {
      await prepareForWrite();
      return dispatcher.finishEffect(value);
    },

    async getEffect(value) {
      await prepareForWrite();
      return dispatcher.getEffect(value);
    },

    listEffectsByChat: (chatId) =>
      runRead(
        () => [],
        () => dispatcher.listEffectsByChat(chatId),
      ),

    listEffectActivityForRun: (runId, chatId) =>
      runRead(
        () => [],
        () => dispatcher.listEffectActivityForRun(runId, chatId),
      ),

    async deleteChat(chatId) {
      await prepareForWrite();
      return dispatcher.deleteChat(chatId);
    },

    pendingChatDeletions: () =>
      runRead(
        () => [],
        () => dispatcher.pendingChatDeletions(),
      ),

    async completeChatDeletion(chatId) {
      await prepareForWrite();
      return dispatcher.completeChatDeletion(chatId);
    },

    async upsertAcceptanceRecord(value) {
      await prepareForWrite();
      return dispatcher.upsertAcceptanceRecord(value);
    },

    getAcceptanceRecord: (runId) =>
      runRead(
        () => null,
        () => dispatcher.getAcceptanceRecord(runId),
      ),

    listAcceptanceRecordsByChat: (chatId) =>
      runRead(
        () => [],
        () => dispatcher.listAcceptanceRecordsByChat(chatId),
      ),

    async upsertWorkflowRun(record) {
      await prepareForWrite();
      return dispatcher.upsertWorkflowRun(record);
    },

    getWorkflowRun: (workflowId) =>
      runRead(
        () => null,
        () => dispatcher.getWorkflowRun(workflowId),
      ),

    listWorkflowRunsByChat: (chatId) =>
      runRead(
        () => [],
        () => dispatcher.listWorkflowRunsByChat(chatId),
      ),

    listInterruptedWorkflowRuns: (limit) =>
      runRead(
        () => [],
        () => dispatcher.listInterruptedWorkflowRuns(limit),
      ),

    async claimWorkflowResume(input) {
      await prepareForWrite();
      return dispatcher.claimWorkflowResume(input);
    },

    async releaseWorkflowResumeClaim(workflowId, claimId) {
      await prepareForWrite();
      return dispatcher.releaseWorkflowResumeClaim(workflowId, claimId);
    },

    async flush() {
      if (initPromise) {
        await initPromise.catch(() => undefined);
      }
      if (materializePromise) {
        await materializePromise;
      }
      if (materialized) {
        return dispatcher.flush();
      }
      if (deferredEmptyInit || (!initializeCalled && options.autoInitializeOnDemand)) {
        return;
      }
      return dispatcher.flush();
    },

    async close() {
      if (initPromise) {
        await initPromise.catch(() => undefined);
      }
      if (materializePromise) {
        await materializePromise.catch(() => undefined);
      }
      if (materialized) {
        return dispatcher.close();
      }
    },
  };

  return store;
}

export type ProductionSubagentRunStore = ReturnType<typeof createProductionSubagentRunStore>;
