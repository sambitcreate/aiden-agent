// Shared contracts for inspecting scratch files and moving a chat in place:
// a No workspace or temporary chat attaching to a project workspace, or any
// chat moving to another workspace or to a fresh No workspace folder.

export interface AttachScratchFileEntry {
  /** POSIX-style path relative to the chat's private scratch folder. */
  relativePath: string;
  sizeBytes: number;
  isDirectory: boolean;
}

export interface InspectAttachFilesResult {
  hasFiles: boolean;
  totalBytes: number;
  truncated: boolean;
  entries: AttachScratchFileEntry[];
}

export type AttachFileAction = "trash" | "copy";

/** Main's target for a move to a fresh No workspace folder of the chat's own. */
export const NO_WORKSPACE_MOVE_TARGET = Symbol("no-workspace-move-target");

export type AttachToWorkspaceRequest = {
  chatId: string;
  fileAction?: AttachFileAction;
} & (
  | { targetWorkspaceId: string; toNoWorkspace?: never }
  | { toNoWorkspace: true; targetWorkspaceId?: never }
);

export interface AttachToWorkspaceResult<ChatRecord = unknown> {
  chat: ChatRecord;
  copiedPaths: string[];
  oldWorkspaceId: string;
  /**
   * False when the chat's design canvas was too large to bring along with its
   * copied files, so its pages stayed behind. Absent otherwise.
   */
  canvasCarried?: boolean;
}

const ATTACH_KEYS = new Set(["chatId", "targetWorkspaceId", "toNoWorkspace", "fileAction"]);

export function parseAttachToWorkspaceRequest(input: unknown): AttachToWorkspaceRequest {
  if (!input || typeof input !== "object" || Array.isArray(input)) {
    throw new Error("Invalid workspace attach request.");
  }
  const record = input as Record<string, unknown>;
  for (const key in record) {
    if (!Object.prototype.hasOwnProperty.call(record, key)) continue;
    if (!ATTACH_KEYS.has(key)) throw new Error("Invalid workspace attach fields.");
  }
  if (typeof record.chatId !== "string" || !record.chatId.trim()) {
    throw new Error('Expected a non-empty string for "chatId".');
  }
  let fileAction: AttachFileAction | undefined;
  if (record.fileAction !== undefined) {
    if (record.fileAction !== "trash" && record.fileAction !== "copy") {
      throw new Error('Expected "trash" or "copy" for "fileAction".');
    }
    fileAction = record.fileAction;
  }
  if (record.toNoWorkspace !== undefined) {
    // A fresh No workspace folder is empty: there is nowhere to copy files to.
    if (record.toNoWorkspace !== true || record.targetWorkspaceId !== undefined || fileAction) {
      throw new Error("Invalid move to No workspace.");
    }
    return { chatId: record.chatId, toNoWorkspace: true };
  }
  if (typeof record.targetWorkspaceId !== "string" || !record.targetWorkspaceId.trim()) {
    throw new Error('Expected a non-empty string for "targetWorkspaceId".');
  }
  return {
    chatId: record.chatId,
    targetWorkspaceId: record.targetWorkspaceId,
    ...(fileAction ? { fileAction } : {}),
  };
}
