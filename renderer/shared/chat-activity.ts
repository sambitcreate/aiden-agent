import { isDraftChatId } from "./chat-identity";
import { isSafeSubagentIdentifier } from "./subagent-runs";

export interface ChatActivitySnapshot {
  revision: number;
  activeChatIds: string[];
  /** Chats with active background subagents while the main turn may be idle. Omitted when empty. */
  backgroundSubagentChatIds?: string[];
  /** Chats with a tool approval waiting on the user. Omitted when empty. */
  approvalChatIds?: string[];
  /** Chats with an ask-user question waiting on the user. Omitted when empty. */
  inputChatIds?: string[];
}

export interface RawChatActivitySnapshot {
  revision: number;
  activeChatIds: string[];
  backgroundSubagentChatIds: string[];
  approvalChatIds: string[];
  inputChatIds: string[];
}

function isRevision(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function rawActivityIds(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  const ids = new Set<string>();
  for (const id of value) {
    if (typeof id !== "string") return null;
    if (!isSafeSubagentIdentifier(id) && !isDraftChatId(id)) return null;
    ids.add(id);
  }
  return [...ids];
}

/** Validates the structural shape of an activity snapshot while retaining draft IDs for later scoping. */
export function parseRawChatActivitySnapshot(value: unknown): RawChatActivitySnapshot | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const candidate = value as Record<string, unknown>;
  if (!isRevision(candidate.revision)) return null;
  const activeChatIds = rawActivityIds(candidate.activeChatIds);
  const backgroundSubagentChatIds =
    candidate.backgroundSubagentChatIds === undefined
      ? []
      : rawActivityIds(candidate.backgroundSubagentChatIds);
  const approvalChatIds =
    candidate.approvalChatIds === undefined ? [] : rawActivityIds(candidate.approvalChatIds);
  const inputChatIds =
    candidate.inputChatIds === undefined ? [] : rawActivityIds(candidate.inputChatIds);
  if (!activeChatIds || !backgroundSubagentChatIds || !approvalChatIds || !inputChatIds)
    return null;
  return {
    revision: candidate.revision,
    activeChatIds,
    backgroundSubagentChatIds,
    approvalChatIds,
    inputChatIds,
  };
}

/** A filtered, unlisted UUID can belong to a Bot outside the regular chat index. */
function filterActivityIds(
  values: readonly string[],
  known?: ReadonlySet<string>,
): string[] | null {
  const ids: string[] = [];
  for (const id of values) {
    if (isDraftChatId(id) && known?.has(id)) ids.push(id);
    else if (isSafeSubagentIdentifier(id)) ids.push(id);
    else if (!known || !isDraftChatId(id)) return null;
  }
  return ids;
}

export function filterChatActivitySnapshot(
  raw: RawChatActivitySnapshot,
  knownChatIds?: ReadonlySet<string>,
): ChatActivitySnapshot | null {
  const activeChatIds = filterActivityIds(raw.activeChatIds, knownChatIds);
  const backgroundSubagentChatIds = filterActivityIds(raw.backgroundSubagentChatIds, knownChatIds);
  const approvalChatIds = filterActivityIds(raw.approvalChatIds, knownChatIds);
  const inputChatIds = filterActivityIds(raw.inputChatIds, knownChatIds);
  if (!activeChatIds || !backgroundSubagentChatIds || !approvalChatIds || !inputChatIds)
    return null;
  return {
    revision: raw.revision,
    activeChatIds,
    ...(backgroundSubagentChatIds.length ? { backgroundSubagentChatIds } : {}),
    ...(approvalChatIds.length ? { approvalChatIds } : {}),
    ...(inputChatIds.length ? { inputChatIds } : {}),
  };
}

export function parseChatActivitySnapshot(
  value: unknown,
  knownChatIds?: ReadonlySet<string>,
): ChatActivitySnapshot | null {
  const raw = parseRawChatActivitySnapshot(value);
  return raw ? filterChatActivitySnapshot(raw, knownChatIds) : null;
}
