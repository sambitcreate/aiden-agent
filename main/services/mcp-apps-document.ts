// One-time `aiden-genui://mcp-app/<token>` documents for MCP Apps. The frame
// is sandboxed without `allow-same-origin`, so its origin is opaque; the
// per-app policy travels as a response header the document cannot remove.
// Kept free of Electron so the protocol response can be tested directly.
import { randomBytes } from "node:crypto";
import {
  mcpAppContentSecurityPolicy,
  mcpAppDocumentTokenFromUrl,
  mcpAppDocumentUrl,
  type McpAppCsp,
} from "../../renderer/shared/mcp-apps.js";

/** A token nobody loaded is dropped after this long. */
const DOCUMENT_TTL_MS = 60_000;
const MAX_PENDING_DOCUMENTS = 32;

interface PendingDocument {
  html: string;
  csp: string;
  expiresAt: number;
}

const pending = new Map<string, PendingDocument>();

function prune(now: number): void {
  for (const [token, entry] of pending) if (entry.expiresAt <= now) pending.delete(token);
}

/** Register an app document for one load and return its URL. */
export function registerMcpAppDocument(
  html: string,
  csp: McpAppCsp,
  now: number = Date.now(),
): string {
  prune(now);
  // The oldest unopened documents go first when frames are mounted in bulk.
  while (pending.size >= MAX_PENDING_DOCUMENTS) {
    const oldest = pending.keys().next().value;
    if (oldest === undefined) break;
    pending.delete(oldest);
  }
  const token = randomBytes(32).toString("hex");
  pending.set(token, {
    html,
    csp: mcpAppContentSecurityPolicy(csp),
    expiresAt: now + DOCUMENT_TTL_MS,
  });
  return mcpAppDocumentUrl(token);
}

/** The document for an `aiden-genui://mcp-app/` request, served once; undefined for anything else. */
export function mcpAppDocumentResponse(
  url: string,
  now: number = Date.now(),
): Response | undefined {
  const token = mcpAppDocumentTokenFromUrl(url);
  if (!token) return undefined;
  prune(now);
  const entry = pending.get(token);
  if (!entry) return new Response("Not found", { status: 404 });
  pending.delete(token);
  return new Response(Buffer.from(entry.html, "utf8"), {
    status: 200,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "x-content-type-options": "nosniff",
      "referrer-policy": "no-referrer",
      "content-security-policy": entry.csp,
      "permissions-policy":
        "camera=(), microphone=(), geolocation=(), clipboard-read=(), display-capture=(), usb=(), serial=(), hid=(), bluetooth=(), payment=()",
    },
  });
}
