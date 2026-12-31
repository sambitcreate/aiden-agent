// Per-routine pre-approved read-only connector action scope.
//
// Unattended Bot routines run with nobody present to click an approval card.
// Connector tools without `readOnlyHint: true` (or multi-action routers) are
// normally classified as mutating and refused on unattended turns. A routine
// may bind an explicit, bounded list of strictly read-only action slugs (e.g.
// `gmail_fetch_emails`, `googlecalendar_list_events`, or server-scoped
// `imcp:mail_search`) so scheduled briefings can read email and calendar
// safely without enabling global Never ask.

export const BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX = 20;
const ACTION_SLUG_PATTERN = /^[a-z0-9][a-z0-9._:-]{1,119}$/u;

const READ_TOKENS = new Set([
  "get",
  "list",
  "read",
  "fetch",
  "search",
  "find",
  "query",
  "lookup",
  "inspect",
  "view",
  "show",
  "status",
  "summary",
  "summarize",
  "describe",
  "count",
  "discover",
]);

const FORBIDDEN_TOKENS = new Set([
  "send",
  "reply",
  "forward",
  "delete",
  "remove",
  "destroy",
  "purge",
  "erase",
  "create",
  "add",
  "insert",
  "upsert",
  "update",
  "post",
  "put",
  "patch",
  "write",
  "edit",
  "modify",
  "replace",
  "rename",
  "set",
  "reset",
  "clear",
  "publish",
  "submit",
  "approve",
  "reject",
  "accept",
  "decline",
  "merge",
  "commit",
  "push",
  "deploy",
  "restart",
  "kill",
  "assign",
  "close",
  "complete",
  "resolve",
  "enable",
  "disable",
  "toggle",
  "trigger",
  "invoke",
  "mark",
  "pay",
  "charge",
  "refund",
  "transfer",
  "withdraw",
  "deposit",
  "purchase",
  "buy",
  "sell",
  "order",
  "book",
  "subscribe",
  "unsubscribe",
  "cancel",
  "trash",
  "archive",
  "move",
  "grant",
  "revoke",
  "invite",
  "share",
  "upload",
  "execute",
  "run",
  "eval",
  "exec",
  "shell",
  "password",
  "passwords",
  "secret",
  "secrets",
  "token",
  "tokens",
  "apikey",
  "private",
  "credential",
  "credentials",
  "oauth",
  "auth",
  "login",
  "sign",
  "signin",
  "cookie",
  "cookies",
  "card",
  "cards",
  "billing",
  "draft",
  "drafts",
]);

function slugTokens(slug: string): string[] {
  return slug
    .replace(/([a-z0-9])([A-Z])/gu, "$1_$2")
    .replace(/([A-Z]+)([A-Z][a-z])/gu, "$1_$2")
    .toLowerCase()
    .split(/[^a-z0-9]+/u)
    .filter(Boolean);
}

/** True only when `slug` explicitly names a read-only action and contains no mutating/sensitive verbs. */
export function isSafeReadOnlyActionSlug(slug: string): boolean {
  const trimmed = slug.trim();
  const normalized = trimmed.toLowerCase();
  if (!ACTION_SLUG_PATTERN.test(normalized)) return false;
  if (normalized.startsWith("composio_")) return false;
  const tokens = slugTokens(trimmed);
  if (tokens.length === 0) return false;
  if (tokens.some((token) => FORBIDDEN_TOKENS.has(token))) return false;
  return tokens.some((token) => READ_TOKENS.has(token));
}

/** Strict parser for persisted or user-supplied routine `approvedReadActions`. */
export function parseBotRoutineApprovedReadActions(value: unknown): string[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || value.length > BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX) {
    throw new Error(
      `approvedReadActions must be an array of at most ${BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX} read-only action slugs.`,
    );
  }
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of value) {
    if (typeof item !== "string") {
      throw new Error("Each approvedReadActions entry must be a string.");
    }
    if (!isSafeReadOnlyActionSlug(item)) {
      throw new Error(`Action "${item}" is not an eligible read-only action slug.`);
    }
    const trimmed = item.trim();
    const dedupeKey = trimmed.toLowerCase();
    // Preserve camelCase boundaries (e.g. `imcp:listEvents`) so re-validating
    // persisted slugs with `isSafeReadOnlyActionSlug` still recognizes their
    // read verb tokens, while normalizing non-camelCase slugs (like
    // `GMAIL_FETCH_EMAILS`) to lowercase.
    const stored = /[a-z0-9][A-Z]/u.test(trimmed) ? trimmed : dedupeKey;
    if (!seen.has(dedupeKey)) {
      seen.add(dedupeKey);
      out.push(stored);
    }
  }
  return out.length > 0 ? out : undefined;
}

export interface RoutineApprovedReadContext {
  /** True only when the live MCP descriptor is the Composio service gateway tool. */
  isComposioService: boolean;
  /** Verified MCP server ID from the Bot's live connection grant. */
  serverId?: string;
  /** Verified raw remote MCP tool name from the Bot's live grant. */
  remoteName?: string;
  /** Live MCP annotation `destructiveHint === true`. */
  destructive?: boolean;
}

/**
 * Checks whether an unattended routine MCP tool call stays strictly within the
 * routine's pre-approved read-only connector action list.
 *
 * - For the verified Composio service gateway tool, inspects the exact
 *   `{ action: "call", tool: "COMPOSIO_MULTI_EXECUTE_TOOL", arguments: { tools: [...] } }`
 *   envelope and requires EVERY `tool_slug` to be approved and read-only.
 * - For all other MCP servers, NEVER inspects `args` (preventing smuggling via
 *   extra arguments) and requires a server-scoped match (`<serverId>:<remoteName>`
 *   or `<serverId>__<remoteName>`) with `destructive !== true`.
 */
export function routineApprovedReadCallAllowed(
  approvedReadActions: readonly string[] | undefined,
  args: unknown,
  context: RoutineApprovedReadContext,
): boolean {
  if (!approvedReadActions || approvedReadActions.length === 0) return false;
  const allowed = new Set(
    approvedReadActions.filter(isSafeReadOnlyActionSlug).map((entry) => entry.trim().toLowerCase()),
  );
  if (allowed.size === 0) return false;

  if (context.isComposioService) {
    if (!args || typeof args !== "object" || Array.isArray(args)) return false;
    const record = args as Record<string, unknown>;
    const topKeys = Object.keys(record);
    if (topKeys.some((key) => key !== "action" && key !== "tool" && key !== "arguments")) {
      return false;
    }
    if (record.action !== "call" || record.tool !== "COMPOSIO_MULTI_EXECUTE_TOOL") return false;
    const inner = record.arguments;
    if (!inner || typeof inner !== "object" || Array.isArray(inner)) return false;
    const tools = (inner as Record<string, unknown>).tools;
    if (
      !Array.isArray(tools) ||
      tools.length === 0 ||
      tools.length > BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX
    ) {
      return false;
    }
    for (const item of tools) {
      if (!item || typeof item !== "object" || Array.isArray(item)) return false;
      const slug = (item as Record<string, unknown>).tool_slug;
      if (typeof slug !== "string") return false;
      if (!isSafeReadOnlyActionSlug(slug)) return false;
      if (!allowed.has(slug.trim().toLowerCase())) return false;
    }
    return true;
  }

  // Non-Composio MCP tool: require verified serverId + remoteName and non-destructive; never trust args.
  if (context.destructive === true) return false;
  if (!context.serverId || !context.remoteName) return false;
  if (!isSafeReadOnlyActionSlug(context.remoteName)) return false;
  const server = context.serverId.trim().toLowerCase();
  const remote = context.remoteName.trim().toLowerCase();
  return allowed.has(`${server}:${remote}`) || allowed.has(`${server}__${remote}`);
}
