import * as path from "node:path";
import { app, logger } from "../platform.js";
import { DataStore } from "./data-store.js";
import { readRegularFile, decodeUtf8 } from "./regular-file-read.js";
import { readScheduledRunChatIdsFromSqlite } from "./schedule-run-ledger.js";
import {
  extractScheduledChatIdsFromJson,
  extractScheduledTaskRefsFromJson,
} from "./schedule-store-envelope.js";
import { chatStore } from "./chat-store.js";
import { chatApplicationService } from "./chat-application-service-main.js";
import { configStore } from "./config-store.js";
import { subagentRunStore } from "./subagents/subagent-run-store.js";
import { piCompactionSessionStore } from "./pi-compaction-session-store.js";
import { piRuntimeEffectStore } from "./pi-runtime-effect-store.js";
import { displayImageArtifactStore } from "./display-image-artifact-store.js";
import { generativeUiArtifactStore } from "./generative-ui-artifact-store.js";
import {
  isEmptyChatMigrationState,
  isLegacyEmptyWorkspaceChat,
  migrateEmptyWorkspaceChats,
  type EmptyChatMigrationState,
} from "./empty-chat-migration.js";

const migration = new DataStore<EmptyChatMigrationState>(
  "empty-workspace-chats-migration-v1.json",
  { version: 1, pending: null, complete: false },
  undefined,
  {
    fileMode: 0o600,
    maxBytes: 4 * 1024 * 1024,
    isSafe: isEmptyChatMigrationState,
    rejectCorruptWrite: true,
    rejectUnsafeWrite: true,
  },
);

/** Protect even disabled tasks and retained historical runs of live tasks, without normalizing away invalid records. */
async function scheduledChatIds(): Promise<Set<string>> {
  const ids = new Set<string>();
  const activeTaskIds = new Set<string>();
  const userData = app.getPath("userData");
  try {
    const taskBytes = await readRegularFile(
      path.join(userData, "schedules.json"),
      16 * 1024 * 1024,
    );
    const parsedTasks: unknown = JSON.parse(decodeUtf8(taskBytes));
    const refs = extractScheduledTaskRefsFromJson(parsedTasks);
    for (const taskId of refs.taskIds) activeTaskIds.add(taskId);
    for (const chatId of refs.chatIds) ids.add(chatId);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  try {
    const legacyRunBytes = await readRegularFile(
      path.join(userData, "schedule-runs.json"),
      16 * 1024 * 1024,
    );
    const parsedRuns: unknown = JSON.parse(decodeUtf8(legacyRunBytes));
    for (const chatId of extractScheduledChatIdsFromJson(parsedRuns, "runs", activeTaskIds)) {
      ids.add(chatId);
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  for (const chatId of readScheduledRunChatIdsFromSqlite(userData, activeTaskIds)) {
    ids.add(chatId);
  }
  return ids;
}

export async function migrateLegacyEmptyWorkspaceChats(): Promise<number> {
  const state = await migration.load();
  if ((await migration.loadedFromCorruptFile()) || (await migration.loadedFromUnsafeFile())) {
    throw new Error("Empty-chat migration receipt could not be read safely.");
  }
  if (state.complete) return 0;
  // Defer unrelated stores until after the immutable candidate boundary is
  // saved. If they are unreadable, preserve affected candidates and finish.
  let context: Promise<{ workspaceIds: Set<string>; reservedChatIds: Set<string> }> | undefined;
  const eligibilityContext = () =>
    (context ??= (async () => {
      if (
        !displayImageArtifactStore.availability().available ||
        !generativeUiArtifactStore.availability().available
      ) {
        throw new Error("Empty-chat cleanup requires readable artifact recovery stores.");
      }
      return {
        workspaceIds: new Set(
          (await configStore.listWorkspaces()).map((workspace) => workspace.id),
        ),
        reservedChatIds: await scheduledChatIds(),
      };
    })());
  let reportedPreservation = false;
  return migrateEmptyWorkspaceChats({
    load: async () => state,
    save: async (next) => {
      await migration.update((current) => Object.assign(current, next));
    },
    list: () => chatStore.list(),
    get: (id) => chatStore.get(id),
    onPreserved: (error) => {
      if (reportedPreservation) return;
      reportedPreservation = true;
      logger.warn(
        "chat",
        "Empty-chat cleanup preserved records whose private history or ownership could not be read safely.",
        error,
      );
    },
    eligible: async (chat) => {
      const { workspaceIds, reservedChatIds } = await eligibilityContext();
      return (
        isLegacyEmptyWorkspaceChat(chat, workspaceIds, reservedChatIds) &&
        !(await displayImageArtifactStore.hasPending(chat.id)) &&
        !(await generativeUiArtifactStore.hasPending(chat.id)) &&
        (await subagentRunStore.listByChat(chat.id)).length === 0 &&
        (await piRuntimeEffectStore.listOperationsByChat(chat.id)).length === 0 &&
        (await piRuntimeEffectStore.listEffectsByChat(chat.id)).length === 0 &&
        !(await piCompactionSessionStore.hasChatHistory(chat.id))
      );
    },
    remove: (id, assertCurrent) => chatApplicationService.remove(id, { assertCurrent }),
  });
}
