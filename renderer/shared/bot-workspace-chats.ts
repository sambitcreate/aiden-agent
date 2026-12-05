// Bots that start chats in your workspaces (docs/bots-start-chats.md).
// Shared by the main process (the `workspace_chats` tool, its approvals and
// the per-Bot list) and the Bot's Profile → Permissions.

export const BOT_WORKSPACE_CHATS_TOOL_NAME = "workspace_chats";

/**
 * The request id of a turn telling a Bot that chats it started ended. Under
 * `routine:`, so it runs as an unattended turn everywhere a routine does (no
 * questions or memory writes, never the owner's words); it can't start chats.
 */
export const BOT_CHAT_ENDING_REQUEST_PREFIX = "routine:chatdone:";

/** Ask each time shows a card before each start; Always allow starts without one, routines included. */
export const BOT_CHAT_PLACE_APPROVALS = ["ask", "always"] as const;
export type BotChatPlaceApproval = (typeof BOT_CHAT_PLACE_APPROVALS)[number];

/** One workspace a Bot may start chats in. Its managed worktrees come with it. */
export interface BotChatPlace {
  workspaceId: string;
  approval: BotChatPlaceApproval;
}

export const BOT_WORKSPACE_CHATS_LIMITS = Object.freeze({
  /** Workspaces on one Bot's list. */
  places: 50,
  /** Chats one Bot has working at once (running or waiting on the person). */
  running: 5,
});

const WORKSPACE_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

/** One Bot's list, with damaged and repeated rows dropped (the first wins) and the length capped. */
export function parseBotChatPlaces(value: unknown): BotChatPlace[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const places: BotChatPlace[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) continue;
    const row = entry as Record<string, unknown>;
    if (
      typeof row.workspaceId !== "string" ||
      !WORKSPACE_ID.test(row.workspaceId) ||
      seen.has(row.workspaceId)
    )
      continue;
    if (!BOT_CHAT_PLACE_APPROVALS.includes(row.approval as BotChatPlaceApproval)) continue;
    seen.add(row.workspaceId);
    places.push({ workspaceId: row.workspaceId, approval: row.approval as BotChatPlaceApproval });
    if (places.length === BOT_WORKSPACE_CHATS_LIMITS.places) break;
  }
  return places;
}

/** A workspace as the Profile shows it: on the Bot's list or one that could be added. */
export interface BotChatPlaceView {
  workspaceId: string;
  name: string;
  folderPath: string;
  /** On the list with this approval; absent for a workspace that could be added. */
  approval?: BotChatPlaceApproval;
}

/** What Profile → Permissions → Start chats in workspaces reads. */
export interface BotChatPlacesView {
  /** The Bot's list, in its order; a workspace that is gone is left out. */
  places: BotChatPlaceView[];
  /** Project workspaces not on the list yet. */
  available: BotChatPlaceView[];
  /** "Chats can start other chats" and the host allow it. */
  enabled: boolean;
}

function parseView(value: unknown): BotChatPlaceView | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const row = value as Record<string, unknown>;
  if (
    typeof row.workspaceId !== "string" ||
    typeof row.name !== "string" ||
    typeof row.folderPath !== "string"
  )
    return undefined;
  const approval = BOT_CHAT_PLACE_APPROVALS.includes(row.approval as BotChatPlaceApproval)
    ? (row.approval as BotChatPlaceApproval)
    : undefined;
  return {
    workspaceId: row.workspaceId,
    name: row.name,
    folderPath: row.folderPath,
    ...(approval ? { approval } : {}),
  };
}

/** The view main sent, with damaged rows dropped. */
export function parseBotChatPlacesView(value: unknown): BotChatPlacesView {
  const record =
    value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  const list = (rows: unknown) =>
    Array.isArray(rows)
      ? rows.map(parseView).filter((row): row is BotChatPlaceView => row !== undefined)
      : [];
  return {
    places: list(record.places).filter((row) => row.approval !== undefined),
    available: list(record.available),
    enabled: record.enabled === true,
  };
}
