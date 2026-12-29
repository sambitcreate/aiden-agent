/**
 * MCP Apps (the MCP UI extension, SEP-1865, spec revision 2026-01-26): the
 * pure contract shared by main and the renderer. A tool's `_meta.ui` names a
 * `ui://` resource; the host renders that HTML in a sandboxed frame and talks
 * to it with JSON-RPC over postMessage. Everything the app sends is untrusted
 * and passes through the parsers here before anything acts on it.
 */
import { isRecord } from "../../main/shared/guards.js";
import { GENERATIVE_UI_PROTOCOL_SCHEME } from "./generative-ui.js";

export const MCP_APP_PROTOCOL_VERSION = "2026-01-26" as const;
export const MCP_APP_MIME_TYPE = "text/html;profile=mcp-app" as const;
export const MCP_APP_EXTENSION_ID = "io.modelcontextprotocol/ui" as const;
export const MCP_APP_RESOURCE_SCHEME = "ui://" as const;
/** App documents are served from `aiden-genui://mcp-app/<token>`, an opaque sandboxed origin. */
export const MCP_APP_DOCUMENT_HOST = "mcp-app" as const;
/** Scripts only: no same-origin, popups, forms, top navigation or downloads. */
export const MCP_APP_IFRAME_SANDBOX = "allow-scripts" as const;

export const MCP_APP_DEFAULT_HEIGHT = 320;
export const MCP_APP_MIN_HEIGHT = 80;
export const MCP_APP_MAX_HEIGHT = 1600;

export const MCP_APP_LIMITS = Object.freeze({
  /** One app document. */
  htmlBytes: 2 * 1024 * 1024,
  /** All app documents and tool data kept for one chat. */
  chatBytes: 16 * 1024 * 1024,
  appsPerChat: 64,
  /** Tool arguments or result handed to the app. */
  toolDataBytes: 256 * 1024,
  /** One `ui/update-model-context` after normalization. */
  modelContextBytes: 16 * 1024,
  /** Everything apps add to one turn's note. */
  modelContextTurnBytes: 32 * 1024,
  /** One message from the frame. */
  messageBytes: 256 * 1024,
  /** One `ui/download-file` message (base64 of `downloadBytes` plus envelope). */
  downloadMessageBytes: Math.ceil((10 * 1024 * 1024 * 4) / 3) + 64 * 1024,
  messageChars: 4000,
  domains: 16,
  domainChars: 256,
  resourceUriChars: 2048,
  downloadBytes: 10 * 1024 * 1024,
  downloadFiles: 4,
  pendingRequests: 16,
  /** Tool arguments an approval card shows; larger calls are refused, never cut. */
  approvalArgumentChars: 4000,
  /** `tools/call` requests one app may make in `toolCallWindowMs`. */
  toolCalls: 20,
  toolCallWindowMs: 10_000,
});

type JsonRpcId = string | number;

// ---------------------------------------------------------------------------
// Tool metadata

export type McpAppVisibility = "model" | "app";

export interface McpAppToolUi {
  resourceUri: string;
}

function uiMeta(meta: unknown): Record<string, unknown> | undefined {
  return isRecord(meta) && isRecord(meta.ui) ? meta.ui : undefined;
}

function boundedText(value: unknown, limit: number): string | undefined {
  if (typeof value !== "string" || value.length === 0 || value.length > limit) return undefined;
  // eslint-disable-next-line no-control-regex -- reject control characters in MCP app metadata
  return /[\u0000-\u001f\u007f]/u.test(value) ? undefined : value;
}

/** The `ui://` resource a tool renders its results with, from `_meta.ui.resourceUri` (or the deprecated flat key). */
export function mcpAppToolUi(meta: unknown): McpAppToolUi | undefined {
  const nested = uiMeta(meta)?.resourceUri;
  const flat = isRecord(meta) ? meta["ui/resourceUri"] : undefined;
  const uri = boundedText(nested ?? flat, MCP_APP_LIMITS.resourceUriChars);
  if (!uri || !uri.startsWith(MCP_APP_RESOURCE_SCHEME) || uri.length <= 5) return undefined;
  return { resourceUri: uri };
}

/** Who may call the tool. Omitted means both; an unreadable list counts as omitted. */
export function mcpAppToolVisibility(meta: unknown): readonly McpAppVisibility[] {
  const listed = uiMeta(meta)?.visibility;
  if (!Array.isArray(listed)) return ["model", "app"];
  return listed.filter((entry): entry is McpAppVisibility => entry === "model" || entry === "app");
}

/** The host must not offer an app-only tool to the model. */
export function mcpAppToolVisibleToModel(meta: unknown): boolean {
  return mcpAppToolVisibility(meta).includes("model");
}

/** The host must refuse an app's call to a tool that is model-only. */
export function mcpAppToolCallableByApp(meta: unknown): boolean {
  return mcpAppToolVisibility(meta).includes("app");
}

// ---------------------------------------------------------------------------
// Resource contents

export interface McpAppCsp {
  connectDomains: string[];
  resourceDomains: string[];
}

export interface McpAppResource {
  html: string;
  csp: McpAppCsp;
  prefersBorder?: boolean;
  /** Declared but never granted here; reported so the doc and logs can say so. */
  deniedPermissions: string[];
  /** Declared nested-frame or base-URI origins; Aiden opens neither. */
  ignoredDomains: string[];
}

/**
 * Scheme-qualified origins only, with at most a leading `*.` label. Anything
 * else (paths, quotes, spaces, `;`, bare `*`, `http:`) would widen or break
 * the policy, so it is dropped.
 */
const DOMAIN_PATTERN = /^(https|wss):\/\/(\*\.)?([a-z0-9-]+(?:\.[a-z0-9-]+)*)(?::(\d{1,5}))?$/u;

/**
 * Top-level names that are never a public site: this computer, the local
 * network, and reserved or private-use names (RFC 2606, 6761, 6762, 8375,
 * ICANN's `.internal`), plus common home-router suffixes.
 */
const NON_PUBLIC_TOP_LEVELS: ReadonlySet<string> = new Set([
  "localhost",
  "local",
  "internal",
  "intranet",
  "lan",
  "home",
  "corp",
  "private",
  "localdomain",
  "test",
  "example",
  "invalid",
  "arpa",
  "onion",
]);

/**
 * Second-level labels that, under a country code, form a public suffix
 * (`co.uk`, `com.au`, `ac.jp`). Without a public-suffix list this is
 * deliberately broad: such a pair is never a site, and a wildcard right above
 * one would match every site there.
 */
const SHARED_SECOND_LEVELS: ReadonlySet<string> = new Set([
  "ac",
  "co",
  "com",
  "edu",
  "gov",
  "govt",
  "gob",
  "go",
  "mil",
  "net",
  "ne",
  "or",
  "org",
  "ltd",
  "plc",
  "sch",
  "nic",
]);

/**
 * Whether a declared host names a public site: at least two labels, an
 * alphabetic top-level label (so no IPv4 literal or numeric host; IPv6
 * literals never match the pattern), nothing local or reserved, and so a
 * wildcard only below a registrable domain (`*.example.com`, never `*.com`
 * or `*.co.uk`). Names that resolve to a private address are not caught here.
 */
function publicDomain(host: string): boolean {
  const labels = host.split(".");
  if (labels.length < 2) return false;
  if (labels.some((label) => label.startsWith("-") || label.endsWith("-") || label.length > 63))
    return false;
  const top = labels[labels.length - 1]!;
  if (!/^[a-z]{2,63}$/u.test(top) && !/^xn--[a-z0-9-]+$/u.test(top)) return false;
  if (NON_PUBLIC_TOP_LEVELS.has(top) || labels.includes("localhost")) return false;
  return !(labels.length === 2 && top.length === 2 && SHARED_SECOND_LEVELS.has(labels[0]!));
}

export function parseMcpAppDomains(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const domains: string[] = [];
  for (const entry of value) {
    if (typeof entry !== "string" || entry.length > MCP_APP_LIMITS.domainChars) continue;
    const domain = entry.toLowerCase();
    const match = DOMAIN_PATTERN.exec(domain);
    if (!match || domains.includes(domain)) continue;
    const port = match[4] === undefined ? undefined : Number(match[4]);
    if (port !== undefined && (port < 1 || port > 65535)) continue;
    if (!publicDomain(match[3]!)) continue;
    domains.push(domain);
    if (domains.length >= MCP_APP_LIMITS.domains) break;
  }
  return domains;
}

/** A spec MIME type with optional whitespace around `;` and any letter case. */
export function isMcpAppMimeType(value: unknown): boolean {
  return (
    typeof value === "string" &&
    value.replace(/\s+/gu, "").toLowerCase() === MCP_APP_MIME_TYPE.toLowerCase()
  );
}

function decodeBase64Utf8(value: string): string | undefined {
  if (!/^[A-Za-z0-9+/]*={0,2}$/u.test(value) || value.length % 4 === 1) return undefined;
  try {
    const binary = atob(value);
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return undefined;
  }
}

function utf8Bytes(text: string): number {
  return new TextEncoder().encode(text).byteLength;
}

/**
 * Validate a `resources/read` result for an app's `ui://` resource: exactly
 * the requested URI, the MCP Apps MIME type, UTF-8 HTML within the size cap.
 * Throws a short, data-free reason otherwise.
 */
export function parseMcpAppResource(result: unknown, resourceUri: string): McpAppResource {
  if (!isRecord(result) || !Array.isArray(result.contents))
    throw new Error("The app's resource read returned no contents.");
  const entry = result.contents.find(
    (content): content is Record<string, unknown> =>
      isRecord(content) && content.uri === resourceUri,
  );
  if (!entry) throw new Error("The app's resource read did not return the requested resource.");
  if (!isMcpAppMimeType(entry.mimeType))
    throw new Error(`The app's resource is not ${MCP_APP_MIME_TYPE}.`);
  let html: string | undefined;
  if (typeof entry.text === "string") html = entry.text;
  else if (typeof entry.blob === "string") {
    if (entry.blob.length > Math.ceil((MCP_APP_LIMITS.htmlBytes * 4) / 3) + 4)
      throw new Error("The app's document is too large.");
    html = decodeBase64Utf8(entry.blob);
    if (html === undefined) throw new Error("The app's document is not valid UTF-8 base64.");
  }
  if (html === undefined || html.trim() === "") throw new Error("The app's document is empty.");
  if (utf8Bytes(html) > MCP_APP_LIMITS.htmlBytes)
    throw new Error("The app's document is too large.");
  const meta = isRecord(entry._meta) && isRecord(entry._meta.ui) ? entry._meta.ui : {};
  const declared = isRecord(meta.csp) ? meta.csp : {};
  const permissions = isRecord(meta.permissions) ? meta.permissions : {};
  return {
    html,
    csp: {
      connectDomains: parseMcpAppDomains(declared.connectDomains),
      resourceDomains: parseMcpAppDomains(declared.resourceDomains),
    },
    ...(typeof meta.prefersBorder === "boolean" ? { prefersBorder: meta.prefersBorder } : {}),
    deniedPermissions: ["camera", "microphone", "geolocation", "clipboardWrite"].filter((key) =>
      isRecord(permissions[key]),
    ),
    ignoredDomains: [
      ...parseMcpAppDomains(declared.frameDomains),
      ...parseMcpAppDomains(declared.baseUriDomains),
    ],
  };
}

/**
 * The app document's policy: nothing by default, inline script and style, the
 * server's declared resource origins for scripts, styles, images, fonts and
 * media, and its declared connect origins for fetch and WebSockets. Never
 * `'self'` (the scheme serving the document), nested frames, `<base>`,
 * forms, workers or plugins.
 */
export function mcpAppContentSecurityPolicy(csp: McpAppCsp): string {
  const resources = parseMcpAppDomains(csp.resourceDomains);
  const connect = parseMcpAppDomains(csp.connectDomains);
  const withResources = (base: string) => [base, ...resources].join(" ");
  return [
    "default-src 'none'",
    withResources("script-src 'unsafe-inline'"),
    withResources("style-src 'unsafe-inline'"),
    withResources("img-src data: blob:"),
    withResources("font-src data:"),
    withResources("media-src data: blob:"),
    connect.length ? `connect-src ${connect.join(" ")}` : "connect-src 'none'",
    "frame-src 'none'",
    "child-src 'none'",
    "worker-src 'none'",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
    "webrtc 'block'",
  ].join("; ");
}

export function mcpAppDocumentUrl(token: string): string {
  return `${GENERATIVE_UI_PROTOCOL_SCHEME}://${MCP_APP_DOCUMENT_HOST}/${token}`;
}

export function mcpAppDocumentTokenFromUrl(urlString: string): string | undefined {
  let url: URL;
  try {
    url = new URL(urlString);
  } catch {
    return undefined;
  }
  if (url.protocol !== `${GENERATIVE_UI_PROTOCOL_SCHEME}:`) return undefined;
  if (url.hostname !== MCP_APP_DOCUMENT_HOST || url.search !== "" || url.hash !== "")
    return undefined;
  const token = url.pathname.replace(/^\//u, "");
  return /^[0-9a-f]{64}$/u.test(token) ? token : undefined;
}

/**
 * An app frame showing its document may not navigate anywhere else: a page it
 * went to would run without the app's policy. Loading its document is fine.
 */
export function mcpAppFrameLeavesDocument(targetUrl: string, currentUrl: string | undefined) {
  if (!currentUrl || mcpAppDocumentTokenFromUrl(currentUrl) === undefined) return false;
  return targetUrl !== currentUrl;
}

export function clampMcpAppHeight(height: unknown): number {
  if (typeof height !== "number" || !Number.isFinite(height)) return MCP_APP_DEFAULT_HEIGHT;
  return Math.round(Math.min(MCP_APP_MAX_HEIGHT, Math.max(MCP_APP_MIN_HEIGHT, height)));
}

// ---------------------------------------------------------------------------
// Persisted view (main → renderer)

export interface McpAppToolInfo {
  name: string;
  title?: string;
  description?: string;
  inputSchema?: Record<string, unknown>;
}

// ---------------------------------------------------------------------------
// Bot conversations
//
// A Bot's conversation is one durable conversation per Bot, not a chat in the
// chat store, so its apps are kept under `bot:<botId>`. Its tool-call ids are
// the provider's raw ids, which some providers reuse, so a Bot app's
// generation id records when it was taken and in what order
// (`bot-turn-<ms>-<n>`, unique per capture): the Bot view gives each call the
// first app taken after the call was made and before the same id was made
// again.

const BOT_CHAT_PREFIX = "bot:";
const BOT_GENERATION_PREFIX = "bot-turn-";

/** The app store's key for a Bot's conversation. */
export function mcpAppBotChatId(botId: string): string {
  return `${BOT_CHAT_PREFIX}${botId}`;
}

/** The Bot whose conversation `chatId` keys, if it keys one. */
export function mcpAppBotIdOf(chatId: string): string | undefined {
  return chatId.startsWith(BOT_CHAT_PREFIX) && chatId.length > BOT_CHAT_PREFIX.length
    ? chatId.slice(BOT_CHAT_PREFIX.length)
    : undefined;
}

export function mcpAppBotGenerationId(takenAt: number, sequence: number): string {
  return `${BOT_GENERATION_PREFIX}${Math.max(0, Math.floor(takenAt))}-${Math.max(0, Math.floor(sequence))}`;
}

const BOT_GENERATION_PATTERN = /^bot-turn-(\d{1,16})(?:-(\d{1,16}))?$/u;

/** When a Bot app was taken (and its order then), from its generation id; undefined for a chat's app. */
export function mcpAppBotTakenAt(generationId: string): number | undefined {
  return botTaken(generationId)?.at;
}

function botTaken(generationId: string): { at: number; sequence: number } | undefined {
  const match = BOT_GENERATION_PATTERN.exec(generationId);
  if (!match) return undefined;
  const at = Number(match[1]);
  const sequence = match[2] === undefined ? 0 : Number(match[2]);
  return Number.isSafeInteger(at) && Number.isSafeInteger(sequence) ? { at, sequence } : undefined;
}

/** One finished Bot tool call: its id, when it was made, and when the same id was next made. */
export interface McpBotAppCall {
  id: string;
  since?: number;
  until?: number;
}

/** The apps of a Bot turn's calls, in call order: each call's first app taken in its window. */
export function mcpBotCallApps<
  Entry extends Pick<McpAppIndexEntryV1, "generationId" | "toolCallId">,
>(index: readonly Entry[], calls: readonly McpBotAppCall[]): Entry[] {
  const apps: Entry[] = [];
  for (const call of calls) {
    let best: { entry: Entry; at: number; sequence: number } | undefined;
    for (const entry of index) {
      if (entry.toolCallId !== call.id) continue;
      const taken = botTaken(entry.generationId);
      if (!taken) continue;
      if (call.since !== undefined && taken.at < call.since) continue;
      if (call.until !== undefined && taken.at >= call.until) continue;
      if (!best || taken.at < best.at || (taken.at === best.at && taken.sequence < best.sequence))
        best = { entry, ...taken };
    }
    if (best && !apps.includes(best.entry)) apps.push(best.entry);
  }
  return apps;
}

/** One rendered app in a chat, placed after the tool row that produced it. */
/**
 * All an app learns when Aiden's rules refuse one of its tool calls: never
 * the rule's or hook's words, which show only in Aiden's own UI.
 */
export const MCP_APP_REFUSED_TEXT = "Refused by your rules.";

export interface McpAppIndexEntryV1 {
  id: string;
  generationId: string;
  toolCallId: string;
  serverName: string;
  title: string;
  /** Taken during a turn nobody here started (a Bot's routine, a peer): never mounts on its own. */
  unattended?: true;
}

export interface McpAppViewV1 extends McpAppIndexEntryV1 {
  tool: McpAppToolInfo;
  toolInput: Record<string, unknown>;
  toolResult: Record<string, unknown>;
  csp: McpAppCsp;
  prefersBorder?: boolean;
}

// ---------------------------------------------------------------------------
// Bridge messages (frame → host)

export type McpAppInbound =
  | { kind: "request"; id: JsonRpcId; method: string; params: Record<string, unknown> }
  | { kind: "notification"; method: string; params: Record<string, unknown> }
  | { kind: "response"; id: JsonRpcId };

function isJsonRpcId(value: unknown): value is JsonRpcId {
  return (
    (typeof value === "string" && value.length > 0 && value.length <= 128) ||
    (typeof value === "number" && Number.isSafeInteger(value))
  );
}

/** Serialized size in UTF-16 units; unserializable data counts as too large. */
function jsonSize(value: unknown): number {
  try {
    return JSON.stringify(value)?.length ?? Number.POSITIVE_INFINITY;
  } catch {
    return Number.POSITIVE_INFINITY;
  }
}

/** One JSON-RPC 2.0 message from the frame, or undefined for anything else. */
export function parseMcpAppMessage(data: unknown): McpAppInbound | undefined {
  if (!isRecord(data) || data.jsonrpc !== "2.0") return undefined;
  const limit =
    data.method === "ui/download-file"
      ? MCP_APP_LIMITS.downloadMessageBytes
      : MCP_APP_LIMITS.messageBytes;
  if (jsonSize(data) > limit) return undefined;
  if (data.params !== undefined && !isRecord(data.params)) return undefined;
  const params = (data.params as Record<string, unknown> | undefined) ?? {};
  if (typeof data.method === "string") {
    if (data.method.length === 0 || data.method.length > 128) return undefined;
    if (data.id === undefined) return { kind: "notification", method: data.method, params };
    return isJsonRpcId(data.id)
      ? { kind: "request", id: data.id, method: data.method, params }
      : undefined;
  }
  if (data.method === undefined && isJsonRpcId(data.id) && ("result" in data || "error" in data))
    return { kind: "response", id: data.id };
  return undefined;
}

export function parseMcpAppToolCall(
  params: Record<string, unknown>,
): { name: string; arguments: Record<string, unknown> } | undefined {
  const name = boundedText(params.name, 256);
  const args = params.arguments ?? {};
  if (!name || !isRecord(args) || Array.isArray(args)) return undefined;
  return { name, arguments: args };
}

export function parseMcpAppResourceRead(params: Record<string, unknown>): string | undefined {
  return boundedText(params.uri, MCP_APP_LIMITS.resourceUriChars);
}

/** Text of a `ui/message` from the user role; other roles and non-text blocks are refused. */
export function parseMcpAppUserMessage(params: Record<string, unknown>): string | undefined {
  if (params.role !== "user") return undefined;
  // The SDK sends an array of blocks; the spec's prose shows a single block.
  const blocks = Array.isArray(params.content) ? params.content : [params.content];
  if (blocks.length === 0 || blocks.length > 16) return undefined;
  const texts: string[] = [];
  for (const block of blocks) {
    if (!isRecord(block) || block.type !== "text" || typeof block.text !== "string")
      return undefined;
    texts.push(block.text);
  }
  const text = texts.join("\n").trim();
  return text && text.length <= MCP_APP_LIMITS.messageChars ? text : undefined;
}

/** Only https links leave the app, through Aiden's own link prompt. */
export function parseMcpAppOpenLink(params: Record<string, unknown>): string | undefined {
  const raw = boundedText(params.url, 4096);
  if (!raw) return undefined;
  try {
    const url = new URL(raw);
    return url.protocol === "https:" && url.username === "" && url.password === ""
      ? url.href
      : undefined;
  } catch {
    return undefined;
  }
}

export type McpAppDisplayMode = "inline" | "fullscreen";
export const MCP_APP_HOST_DISPLAY_MODES: readonly McpAppDisplayMode[] = ["inline", "fullscreen"];

export function parseMcpAppDisplayMode(params: Record<string, unknown>): string | undefined {
  return typeof params.mode === "string" && params.mode.length <= 32 ? params.mode : undefined;
}

/**
 * `ui/update-model-context` as plain text for the model: text blocks joined,
 * then any structured content as JSON. Images and other blocks are dropped.
 * `null` clears the app's context; undefined means the update is refused.
 */
export function normalizeMcpAppModelContext(
  params: Record<string, unknown>,
): { text: string } | null | undefined {
  const content = params.content;
  const structured = params.structuredContent;
  if (content !== undefined && !Array.isArray(content)) return undefined;
  if (structured !== undefined && (!isRecord(structured) || Array.isArray(structured)))
    return undefined;
  const parts: string[] = [];
  for (const block of (content as unknown[] | undefined) ?? []) {
    if (isRecord(block) && block.type === "text" && typeof block.text === "string") {
      const text = block.text.trim();
      if (text) parts.push(text);
    }
  }
  if (structured !== undefined) {
    let json: string | undefined;
    try {
      json = JSON.stringify(structured);
    } catch {
      return undefined;
    }
    if (json && json !== "{}") parts.push(json);
  }
  if (parts.length === 0) return null;
  const text = parts.join("\n\n");
  return utf8Bytes(text) <= MCP_APP_LIMITS.modelContextBytes ? { text } : undefined;
}

export interface McpAppDownloadFile {
  name: string;
  mimeType: string;
  /** Base64 of the file's bytes. */
  base64: string;
  bytes: number;
}

/**
 * Characters that change how text reads without showing themselves: format
 * characters (bidi overrides and isolates, zero-width marks) and line or
 * paragraph separators.
 */
const INVISIBLE_CHARACTERS = /[\p{Cf}\p{Zl}\p{Zp}]/gu;

/**
 * JSON for the person to review: the same value, with every invisible
 * character written as a `\uXXXX` escape so `U+202E` can't reorder what they read.
 */
export function mcpAppReviewJson(value: unknown): string {
  const text = JSON.stringify(value, null, 2) ?? "{}";
  return text.replace(INVISIBLE_CHARACTERS, (char) =>
    Array.from(
      { length: char.length },
      (_, index) => `\\u${char.charCodeAt(index).toString(16).padStart(4, "0")}`,
    ).join(""),
  );
}

/**
 * Extensions that run or open something when double-clicked on macOS,
 * Windows or Linux. A saved file with one gets `.txt` added, so it opens as
 * text; the person can still rename it.
 */
const ACTIVE_EXTENSIONS: ReadonlySet<string> = new Set([
  "app",
  "action",
  "applescript",
  "bash",
  "bat",
  "bundle",
  "cmd",
  "com",
  "command",
  "configprofile",
  "cpl",
  "crx",
  "csh",
  "deb",
  "desktop",
  "dmg",
  "dylib",
  "exe",
  "fileloc",
  "hta",
  "inetloc",
  "jar",
  "js",
  "jse",
  "kext",
  "ksh",
  "lnk",
  "mobileconfig",
  "mpkg",
  "msi",
  "osax",
  "pkg",
  "pl",
  "plugin",
  "prefpane",
  "ps1",
  "py",
  "rb",
  "reg",
  "rpm",
  "saver",
  "scpt",
  "scptd",
  "scr",
  "sh",
  "shortcut",
  "terminal",
  "tool",
  "url",
  "vbs",
  "webloc",
  "workflow",
  "wsf",
  "xpi",
  "zsh",
  "appimage",
]);

function downloadName(name: unknown, uri: unknown): string {
  const raw =
    typeof name === "string" && name.trim()
      ? name
      : typeof uri === "string"
        ? (uri.split(/[/?#]/u).filter(Boolean).pop() ?? "download")
        : "download";
  const safe = Array.from(raw.replace(INVISIBLE_CHARACTERS, ""), (char) =>
    /[\\/:*?"<>|]/u.test(char) || char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127
      ? "-"
      : char,
  )
    .join("")
    .replace(/^\.+/u, "")
    .replace(/[.\s]+$/u, "")
    .trim()
    .slice(0, 120);
  if (!safe) return "download";
  const extension = /\.([^.]+)$/u.exec(safe)?.[1]?.toLowerCase();
  return extension && ACTIVE_EXTENSIONS.has(extension) ? `${safe}.txt` : safe;
}

function base64ByteLength(value: string): number | undefined {
  if (!/^[A-Za-z0-9+/]*={0,2}$/u.test(value) || value.length % 4 !== 0) return undefined;
  const padding = value.endsWith("==") ? 2 : value.endsWith("=") ? 1 : 0;
  return (value.length / 4) * 3 - padding;
}

function textToBase64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (let index = 0; index < bytes.length; index += 0x8000)
    binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
  return btoa(binary);
}

/**
 * Embedded files of a `ui/download-file` request. Linked resources (which
 * the host would have to fetch) are refused, as is anything over the caps.
 */
export function parseMcpAppDownload(
  params: Record<string, unknown>,
): McpAppDownloadFile[] | undefined {
  const contents = params.contents;
  if (!Array.isArray(contents) || contents.length === 0) return undefined;
  if (contents.length > MCP_APP_LIMITS.downloadFiles) return undefined;
  const files: McpAppDownloadFile[] = [];
  let total = 0;
  for (const entry of contents) {
    if (!isRecord(entry) || entry.type !== "resource" || !isRecord(entry.resource))
      return undefined;
    const resource = entry.resource;
    let base64: string;
    if (typeof resource.blob === "string") base64 = resource.blob;
    else if (typeof resource.text === "string") {
      if (resource.text.length > MCP_APP_LIMITS.downloadBytes) return undefined;
      base64 = textToBase64(resource.text);
    } else return undefined;
    const bytes = base64ByteLength(base64);
    if (bytes === undefined) return undefined;
    total += bytes;
    if (total > MCP_APP_LIMITS.downloadBytes) return undefined;
    const mimeType =
      typeof resource.mimeType === "string" && /^[\w.+-]+\/[\w.+-]+$/u.test(resource.mimeType)
        ? resource.mimeType
        : "application/octet-stream";
    files.push({ name: downloadName(resource.name, resource.uri), mimeType, base64, bytes });
  }
  return files;
}

// ---------------------------------------------------------------------------
// Host context (host → frame)

/** Aiden's sanitized semantic tokens mapped onto the spec's standard variables. */
const STYLE_VARIABLES: ReadonlyArray<readonly [string, string]> = [
  ["--color-background-primary", "--surface-background"],
  ["--color-background-secondary", "--surface-popover"],
  ["--color-background-tertiary", "--surface-well"],
  ["--color-background-inverse", "--text-primary"],
  ["--color-background-info", "--status-accent-surface"],
  ["--color-background-danger", "--status-red-surface"],
  ["--color-background-success", "--status-green-surface"],
  ["--color-background-warning", "--status-warning-surface"],
  ["--color-text-primary", "--text-primary"],
  ["--color-text-secondary", "--text-secondary"],
  ["--color-text-tertiary", "--text-tertiary"],
  ["--color-text-inverse", "--surface-background"],
  ["--color-text-info", "--status-accent"],
  ["--color-text-danger", "--status-red"],
  ["--color-text-success", "--status-green"],
  ["--color-text-warning", "--status-warning"],
  ["--color-text-disabled", "--text-quaternary"],
  ["--color-border-primary", "--border-separator"],
  ["--color-border-secondary", "--border-field"],
  ["--color-ring-primary", "--focus-ring"],
  ["--font-sans", "--font-ui-family"],
  ["--font-mono", "--font-code-family"],
  ["--border-radius-sm", "--radius-control"],
  ["--border-radius-md", "--radius-card"],
  ["--border-radius-full", "--radius-pill"],
];

export function mcpAppStyleVariables(
  vars: Readonly<Record<string, string>>,
): Record<string, string> {
  const variables: Record<string, string> = {};
  for (const [name, source] of STYLE_VARIABLES) {
    const value = vars[source];
    if (typeof value === "string" && value.trim() !== "") variables[name] = value;
  }
  return variables;
}

export interface McpAppHostContextInput {
  theme: "light" | "dark";
  vars: Readonly<Record<string, string>>;
  displayMode: McpAppDisplayMode;
  width: number;
  tool: McpAppToolInfo;
  locale?: string;
  timeZone?: string;
}

export function mcpAppHostContext(input: McpAppHostContextInput): Record<string, unknown> {
  return {
    toolInfo: { tool: { inputSchema: { type: "object" }, ...input.tool } },
    theme: input.theme,
    styles: { variables: mcpAppStyleVariables(input.vars) },
    displayMode: input.displayMode,
    availableDisplayModes: [...MCP_APP_HOST_DISPLAY_MODES],
    containerDimensions: {
      width: Math.max(0, Math.round(input.width)),
      maxHeight: MCP_APP_MAX_HEIGHT,
    },
    ...(input.locale ? { locale: input.locale } : {}),
    ...(input.timeZone ? { timeZone: input.timeZone } : {}),
    userAgent: "aiden-agent",
    platform: "desktop",
    deviceCapabilities: { touch: false, hover: true },
  };
}

/** Tool results the frame receives: only the fields the spec defines, nulls dropped. */
export function normalizeMcpAppToolResult(result: unknown): Record<string, unknown> {
  const record = isRecord(result) ? result : {};
  return {
    content: Array.isArray(record.content) ? record.content : [],
    ...(isRecord(record.structuredContent) ? { structuredContent: record.structuredContent } : {}),
    ...(record.isError === true ? { isError: true } : {}),
    ...(isRecord(record._meta) ? { _meta: record._meta } : {}),
  };
}

/** Whether `value` serializes to at most `limit` UTF-16 units. */
export function fitsMcpAppData(value: unknown, limit: number = MCP_APP_LIMITS.toolDataBytes) {
  return jsonSize(value) <= limit;
}
