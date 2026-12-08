// Hands an MCP tool call that declared an app from the MCP tool (which knows
// the server and can read its resource) to the chat's MCP Apps extension
// (which knows the chat, generation and public tool-call id). Keyed by the
// provider's raw tool-call id; an entry nobody takes (a Bot, a routine, a
// codemode script) expires unread.
import type { McpAppToolInfo } from "../../renderer/shared/mcp-apps.js";

const CAPTURE_TTL_MS = 2 * 60_000;
const MAX_CAPTURES = 64;

export interface McpAppCallCapture {
  serverId: string;
  serverName: string;
  resourceUri: string;
  tool: McpAppToolInfo;
  args: Record<string, unknown>;
  /** The raw `tools/call` result, before Aiden shapes it for the model. */
  result: unknown;
  /** `resources/read` on the same connection the call used. */
  readResource(signal: AbortSignal): Promise<unknown>;
}

const captures = new Map<string, { capture: McpAppCallCapture; expiresAt: number }>();

function prune(now: number): void {
  for (const [id, entry] of captures) if (entry.expiresAt <= now) captures.delete(id);
}

export function recordMcpAppCall(
  rawToolCallId: string,
  capture: McpAppCallCapture,
  now: number = Date.now(),
): void {
  if (!rawToolCallId) return;
  prune(now);
  captures.delete(rawToolCallId);
  while (captures.size >= MAX_CAPTURES) {
    const oldest = captures.keys().next().value;
    if (oldest === undefined) break;
    captures.delete(oldest);
  }
  captures.set(rawToolCallId, { capture, expiresAt: now + CAPTURE_TTL_MS });
}

export function takeMcpAppCall(
  rawToolCallId: string,
  now: number = Date.now(),
): McpAppCallCapture | undefined {
  prune(now);
  const entry = captures.get(rawToolCallId);
  captures.delete(rawToolCallId);
  return entry?.capture;
}
