import { hasExactKeys, isRecord } from "../shared/guards.js";

export const MAX_AIDEN_REMOTE_APPROVED_ROOTS = 32;

export interface AidenRemoteApprovedRoot {
  id: string;
  label: string;
  folderPath: string;
  device: string;
  inode: string;
  policyRevision: string;
  createdAt: number;
  botsOnly?: true;
  /** Main-only ownership receipt for compensation of an unfinished folder grant. */
  botGrantOperationId?: string;
}

export function boundedAidenRemoteString(value: unknown, maximum: number): value is string {
  if (typeof value !== "string" || value.length === 0) return false;
  let characters = 0;
  for (const _character of value) characters += 1;
  return characters <= maximum;
}

export function safeAidenRemoteTimestamp(value: unknown): value is number {
  return Number.isSafeInteger(value) && Number(value) >= 0;
}

export function parseAidenRemoteApprovedRoot(value: unknown): AidenRemoteApprovedRoot | null {
  const record = isRecord(value) ? value : null;
  if (
    !record ||
    !hasExactKeys(
      record,
      ["id", "label", "folderPath", "device", "inode", "policyRevision", "createdAt"],
      ["botsOnly", "botGrantOperationId"],
    ) ||
    !boundedAidenRemoteString(record.id, 128) ||
    !boundedAidenRemoteString(record.label, 160) ||
    !boundedAidenRemoteString(record.folderPath, 4_096) ||
    !boundedAidenRemoteString(record.device, 64) ||
    !boundedAidenRemoteString(record.inode, 64) ||
    !boundedAidenRemoteString(record.policyRevision, 128) ||
    !safeAidenRemoteTimestamp(record.createdAt) ||
    (record.botsOnly !== undefined && record.botsOnly !== true) ||
    (record.botGrantOperationId !== undefined &&
      (!boundedAidenRemoteString(record.botGrantOperationId, 256) || record.botsOnly !== true))
  ) {
    return null;
  }
  return record as unknown as AidenRemoteApprovedRoot;
}
