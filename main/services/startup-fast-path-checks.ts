import * as fs from "node:fs/promises";
import * as path from "node:path";
import { isRecord } from "../shared/guards.js";
import { isDataStoreRecoveryFile } from "./data-store.js";
import { isEmptyChatMigrationState } from "./empty-chat-migration.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import {
  SCHEDULE_TASKS_MAX_BYTES,
  SCHEDULE_TASKS_SCHEMA_VERSION,
} from "./schedule-store-envelope.js";

const EMPTY_CHAT_MIGRATION_FILE = "empty-workspace-chats-migration-v1.json";
const EMPTY_CHAT_MIGRATION_MAX_BYTES = 4 * 1024 * 1024;
const WORKTREE_REMOVAL_JOURNAL_PREFIX = ".aiden-removing-";
const MAX_WORKTREE_SCAN_ENTRIES = 4_096;
const PENDING_MCP_CREDENTIAL_CLEANUP_FILE = "pending-mcp-credential-cleanup.json";
const PI_COMPACTION_SESSIONS_DIR = "pi-compaction-sessions";
const BOT_BUBBLES_FILE = "bot-bubbles.json";
const SCHEDULES_FILE = "schedules.json";
const SCHEDULE_RUNS_DB_FILE = "schedule-runs-v1.sqlite";
const LEGACY_SCHEDULE_RUNS_JSON_FILE = "schedule-runs.json";
const SCHEDULED_TASK_TRIGGERS_FILE = "scheduled-task-triggers.json";
const SCHEDULED_TASK_CHECK_STATE_DIR = "scheduled-task-check-state";

/**
 * Fail-closed check for whether `filePath` exists or is in an unreadable state.
 * Returns `false` only on confirmed `ENOENT`.
 */
async function pathExistsFailClosed(filePath: string): Promise<boolean> {
  try {
    await fs.lstat(filePath);
    return true;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code !== "ENOENT";
  }
}

/**
 * Fail-closed check for whether `directory` contains any entry or unreadable state.
 * Returns `false` only when the directory is missing (`ENOENT`) or verified empty.
 */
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

/**
 * Fail-closed check for whether a directory contains any `.aiden-removing-*`
 * deletion journal/quarantine entry. Returns `false` only on `ENOENT` or clean scan.
 */
async function directoryHasWorktreeRemovalEntryFailClosed(directory: string): Promise<boolean> {
  try {
    const stat = await fs.lstat(directory);
    if (stat.isSymbolicLink() || !stat.isDirectory()) return true;
    const entries = await fs.readdir(directory, { withFileTypes: true });
    if (entries.length > MAX_WORKTREE_SCAN_ENTRIES) return true;
    for (const entry of entries) {
      if (entry.name.startsWith(WORKTREE_REMOVAL_JOURNAL_PREFIX)) return true;
    }
    return false;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code !== "ENOENT";
  }
}

/**
 * Return `true` if any persisted subagent store or worktree metadata directory
 * exists with entries or in an unexpected/unreadable state (fail-closed).
 */
export async function hasSubagentStartupState(userDataPath: string): Promise<boolean> {
  const dirs = [
    path.join(userDataPath, "subagent-runs"),
    path.join(userDataPath, "subagent-runs-v2"),
    path.join(userDataPath, "subagent-worktrees-meta"),
  ];
  const results = await Promise.all(dirs.map((dir) => directoryHasAnyEntryFailClosed(dir)));
  return results.some(Boolean);
}

/**
 * Fail-closed check for whether `pending-mcp-credential-cleanup.json` exists or
 * cannot be verified absent. Returns `false` only on confirmed `ENOENT`.
 */
export async function hasPendingMcpCredentialCleanupFile(userDataPath: string): Promise<boolean> {
  return pathExistsFailClosed(path.join(userDataPath, PENDING_MCP_CREDENTIAL_CLEANUP_FILE));
}

/**
 * Fail-closed check for whether `pi-compaction-sessions` contains any entry or
 * unreadable state. Returns `false` only when missing (`ENOENT`) or verified empty.
 */
export async function hasPiCompactionSessionState(userDataPath: string): Promise<boolean> {
  return directoryHasAnyEntryFailClosed(path.join(userDataPath, PI_COMPACTION_SESSIONS_DIR));
}

/**
 * Fail-closed check for whether `bot-bubbles.json` exists or cannot be verified
 * absent. Returns `false` only on confirmed `ENOENT`.
 */
export async function hasPersistedBotBubblesFile(userDataPath: string): Promise<boolean> {
  return pathExistsFailClosed(path.join(userDataPath, BOT_BUBBLES_FILE));
}

/**
 * Fail-closed check for whether any persisted scheduled task, trigger bookkeeping,
 * check state, or schedule-runs ledger exists under `userDataPath`.
 * Returns `false` only when no run ledger, trigger store, recovery files, or
 * check-state entries exist and `schedules.json` is either absent (`ENOENT`) or
 * a regular non-symlink file with an empty task list.
 */
export async function hasPersistedScheduleState(userDataPath: string): Promise<boolean> {
  let entries: string[];
  try {
    entries = await fs.readdir(userDataPath);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code !== "ENOENT";
  }

  let hasSchedulesFile = false;
  for (const entry of entries) {
    if (entry === SCHEDULES_FILE) {
      hasSchedulesFile = true;
      continue;
    }
    if (
      entry === `${SCHEDULES_FILE}.last-good` ||
      entry.startsWith(`${SCHEDULES_FILE}.v`) ||
      isDataStoreRecoveryFile(entry, SCHEDULES_FILE) ||
      entry === SCHEDULE_RUNS_DB_FILE ||
      entry === `${SCHEDULE_RUNS_DB_FILE}-wal` ||
      entry === `${SCHEDULE_RUNS_DB_FILE}-shm` ||
      entry === LEGACY_SCHEDULE_RUNS_JSON_FILE ||
      entry === SCHEDULED_TASK_TRIGGERS_FILE ||
      entry === `${SCHEDULED_TASK_TRIGGERS_FILE}.last-good` ||
      entry.startsWith(`${SCHEDULED_TASK_TRIGGERS_FILE}.v`) ||
      isDataStoreRecoveryFile(entry, SCHEDULED_TASK_TRIGGERS_FILE)
    ) {
      return true;
    }
  }

  if (
    await directoryHasAnyEntryFailClosed(path.join(userDataPath, SCHEDULED_TASK_CHECK_STATE_DIR))
  ) {
    return true;
  }

  if (!hasSchedulesFile) {
    return false;
  }

  try {
    const bytes = await readRegularFile(
      path.join(userDataPath, SCHEDULES_FILE),
      SCHEDULE_TASKS_MAX_BYTES,
    );
    const parsed: unknown = JSON.parse(decodeUtf8(bytes));
    if (Array.isArray(parsed)) return parsed.length > 0;
    if (
      isRecord(parsed) &&
      parsed.version === SCHEDULE_TASKS_SCHEMA_VERSION &&
      Array.isArray(parsed.tasks)
    ) {
      return parsed.tasks.length > 0;
    }
    return true;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code !== "ENOENT";
  }
}

/**
 * Bounded fail-closed check for whether `empty-workspace-chats-migration-v1.json`
 * is present as a regular non-symlink file with no DataStore recovery artifacts and
 * `complete === true`. Returns `false` on ENOENT, unsafe files, corrupt JSON, or errors.
 */
export async function isEmptyChatMigrationCompleted(userDataPath: string): Promise<boolean> {
  try {
    const entries = await fs.readdir(userDataPath);
    for (const entry of entries) {
      if (isDataStoreRecoveryFile(entry, EMPTY_CHAT_MIGRATION_FILE)) {
        return false;
      }
    }
    const markerPath = path.join(userDataPath, EMPTY_CHAT_MIGRATION_FILE);
    const bytes = await readRegularFile(markerPath, EMPTY_CHAT_MIGRATION_MAX_BYTES);
    const parsed: unknown = JSON.parse(decodeUtf8(bytes));
    return isEmptyChatMigrationState(parsed) && parsed.complete === true;
  } catch {
    return false;
  }
}

export interface StartupWorktreeCheckWorkspace {
  managedWorktree?: {
    worktreePath: string;
    worktreeGitDir?: string;
    ownershipToken?: string;
  };
}

/**
 * Fail-closed check for whether any pending or orphaned `.aiden-removing-*`
 * managed-worktree deletion journal exists across `userData/worktrees` or configured
 * managed workspaces. Returns `true` on any ambiguity or non-ENOENT filesystem error.
 */
export async function hasPendingWorktreeDeletionJournals(
  userDataPath: string,
  workspaces: readonly StartupWorktreeCheckWorkspace[],
): Promise<boolean> {
  const checkedDirectories = new Set<string>();
  const checkDirectoryOnce = async (dir: string): Promise<boolean> => {
    if (checkedDirectories.has(dir)) return false;
    checkedDirectories.add(dir);
    return directoryHasWorktreeRemovalEntryFailClosed(dir);
  };

  const worktreesRoot = path.join(userDataPath, "worktrees");
  try {
    const rootStat = await fs.lstat(worktreesRoot);
    if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) return true;
    const repoEntries = await fs.readdir(worktreesRoot, { withFileTypes: true });
    if (repoEntries.length > MAX_WORKTREE_SCAN_ENTRIES) return true;
    for (const repoEntry of repoEntries) {
      if (repoEntry.name.startsWith(WORKTREE_REMOVAL_JOURNAL_PREFIX)) return true;
      if (repoEntry.isSymbolicLink()) return true;
      if (!repoEntry.isDirectory()) continue;
      if (await checkDirectoryOnce(path.join(worktreesRoot, repoEntry.name))) {
        return true;
      }
    }
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    if (code !== "ENOENT") return true;
  }

  for (const workspace of workspaces) {
    const managed = workspace.managedWorktree;
    if (!managed?.worktreeGitDir || !managed.ownershipToken) continue;
    if (await checkDirectoryOnce(path.dirname(managed.worktreePath))) return true;
    if (await checkDirectoryOnce(path.dirname(managed.worktreeGitDir))) return true;
  }

  return false;
}
