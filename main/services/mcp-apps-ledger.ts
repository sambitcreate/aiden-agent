// Hands an MCP tool call that declared an app from the MCP tool (which knows
// the server and can read its resource) to the chat's MCP Apps extension
// (which knows the chat, generation and public tool-call id).
//
// The tool returns a random capture token in its result's `details`, and the
// extension takes the capture only by that token, from the result of the call
// it is finishing. Provider tool-call ids are not unique across chats, Bots or
// processes, so they never key a capture. An entry nobody takes (a Bot, a
// routine, a codemode script) expires unread.
import { randomBytes } from "node:crypto";
import type { McpAppToolInfo } from "../../renderer/shared/mcp-apps.js";

const CAPTURE_TTL_MS = 2 * 60_000;
const MAX_CAPTURES = 64;
const TOKEN_PATTERN = /^[0-9a-f]{64}$/u;

/** The `details` key of an MCP tool result that declared an app. */
export const MCP_APP_CAPTURE_DETAIL = "mcpAppCapture";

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
  for (const [token, entry] of captures) if (entry.expiresAt <= now) captures.delete(token);
}

/** Keep a capture; the returned token goes into the tool result's details. */
export function recordMcpAppCall(capture: McpAppCallCapture, now: number = Date.now()): string {
  prune(now);
  while (captures.size >= MAX_CAPTURES) {
    const oldest = captures.keys().next().value;
    if (oldest === undefined) break;
    captures.delete(oldest);
  }
  const token = randomBytes(32).toString("hex");
  captures.set(token, { capture, expiresAt: now + CAPTURE_TTL_MS });
  return token;
}

/** The capture token a finished tool result carries, if any. */
export function mcpAppCaptureToken(details: unknown): string | undefined {
  if (details === null || typeof details !== "object" || Array.isArray(details)) return undefined;
  const token = (details as Record<string, unknown>)[MCP_APP_CAPTURE_DETAIL];
  return typeof token === "string" && TOKEN_PATTERN.test(token) ? token : undefined;
}

/** Take a capture by its token, once. */
export function takeMcpAppCall(
  token: string,
  now: number = Date.now(),
): McpAppCallCapture | undefined {
  prune(now);
  const entry = captures.get(token);
  captures.delete(token);
  return entry?.capture;
}
