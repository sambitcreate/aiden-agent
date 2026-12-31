// Pure, Electron-free persisted MCP tool catalog cache: SHA-256 config +
// credential + OAuth-grant fingerprinting, bounded tool sanitization, 30-day
// TTL pruning, DataStore persistence wrapper, and in-memory retained catalog
// fallback across unexpected closes and idle expiry.

import { createHash } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import { copyBoundedJson, utf8Size } from "./bounded-json.js";
import { DataStore } from "./data-store.js";
import { mcpCredentialConnectionSnapshot } from "./mcp-credential-cleanup-core.js";
import { mcpOAuthGrantIdentity, type McpOAuthSession } from "./mcp-oauth-session.js";
import { MCP_INSTRUCTION_LIMITS } from "./mcp-server-instructions.js";
import { MCP_TOOL_INVENTORY_MAX_TOOLS, mcpToolInputSchemaProblem } from "./mcp-tool-inventory.js";
import type { McpServer } from "./types.js";
import { isRecord } from "../shared/guards.js";

export const MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION = 1 as const;
export const MCP_TOOL_CATALOG_CACHE_FILENAME = "mcp-tool-catalog-cache.json";
export const MCP_TOOL_CATALOG_TTL_MS = 30 * 24 * 60 * 60 * 1000;
export const MCP_TOOL_CATALOG_REFRESH_MS = 24 * 60 * 60 * 1000;
export const MCP_TOOL_CATALOG_MAX_ENTRIES = 128;
export const MCP_TOOL_CATALOG_MAX_ENTRY_BYTES = 2 * 1024 * 1024;
export const MCP_TOOL_CATALOG_MAX_FILE_BYTES = 16 * 1024 * 1024;

const MAX_SERVER_ID_CHARS = 256;
const MAX_TOOL_NAME_CHARS = 512;
const MAX_TOOL_TITLE_CHARS = 2_048;
const MAX_TOOL_DESCRIPTION_CHARS = 16_384;
const MAX_TOOL_JSON_FIELD_BYTES = 256 * 1024;
const FINGERPRINT_HEX = /^[a-f0-9]{64}$/u;

export interface McpCatalogToolInfo {
  name: string;
  title?: string;
  description?: string;
  inputSchema?: unknown;
  outputSchema?: unknown;
  annotations?: unknown;
  execution?: unknown;
  _meta?: unknown;
}

export interface McpToolCatalogEntry {
  fingerprint: string;
  updatedAt: number;
  tools: McpCatalogToolInfo[];
  resources: boolean;
  instructions?: string;
}

export interface McpToolCatalogCacheDocument {
  schemaVersion: typeof MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION;
  entries: Record<string, McpToolCatalogEntry>;
}

export function emptyMcpToolCatalogCacheDocument(): McpToolCatalogCacheDocument {
  return {
    schemaVersion: MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION,
    entries: {},
  };
}

/** Provider-authenticated servers are never cached on disk or retained in memory. */
export function isMcpServerCatalogCacheable(server: Pick<McpServer, "authProvider">): boolean {
  return !server.authProvider;
}

/**
 * Derive a non-secret OAuth session identity marker for catalog fingerprinting.
 * Returns undefined when no authorized OAuth grant is present, so signed-out
 * or revoked sessions never match a persisted catalog.
 */
export function mcpToolCatalogOAuthMarker(
  session: McpOAuthSession | undefined,
): string | undefined {
  if (!session) return undefined;
  const grant = mcpOAuthGrantIdentity(session);
  if (!grant || !grant.authorized) return undefined;
  return JSON.stringify(grant);
}

/**
 * Compute the SHA-256 fingerprint for a server's persisted or retained tool
 * catalog. Incorporates `mcpCredentialConnectionSnapshot(server)`, normalized
 * `hiddenTools`, and the non-secret OAuth grant identity marker when
 * `server.oauth` is enabled. Never includes raw secrets or tokens.
 */
export function mcpToolCatalogFingerprint(
  server: McpServer,
  oauthSessionMarker?: string,
): string | undefined {
  if (!isMcpServerCatalogCacheable(server)) return undefined;
  if (server.oauth && !oauthSessionMarker) return undefined;
  const hiddenTools = [...new Set(server.hiddenTools ?? [])].sort();
  const payload = JSON.stringify({
    connection: mcpCredentialConnectionSnapshot(server),
    ...(hiddenTools.length > 0 ? { hiddenTools } : {}),
    ...(server.oauth ? { oauth: oauthSessionMarker } : {}),
  });
  return createHash("sha256").update(payload).digest("hex");
}

function copyBoundedToolField(value: unknown): unknown {
  return copyBoundedJson(value, {
    maxNodes: 10_000,
    maxDepth: 24,
    maxSize: MAX_TOOL_JSON_FIELD_BYTES,
    measure: utf8Size,
    ordinaryObjects: true,
  });
}

function sanitizeMcpCatalogTool(value: unknown): McpCatalogToolInfo | undefined {
  if (!isRecord(value)) return undefined;
  if (
    typeof value.name !== "string" ||
    value.name.length === 0 ||
    value.name.length > MAX_TOOL_NAME_CHARS
  ) {
    return undefined;
  }
  if (mcpToolInputSchemaProblem(value.inputSchema) !== undefined) {
    return undefined;
  }
  const inputSchema = copyBoundedToolField(value.inputSchema);
  if (inputSchema === undefined || mcpToolInputSchemaProblem(inputSchema) !== undefined) {
    return undefined;
  }

  const sanitized: McpCatalogToolInfo = {
    name: value.name,
    inputSchema,
  };

  if (value.title !== undefined) {
    if (typeof value.title !== "string" || value.title.length > MAX_TOOL_TITLE_CHARS) {
      return undefined;
    }
    sanitized.title = value.title;
  }
  if (value.description !== undefined) {
    if (
      typeof value.description !== "string" ||
      value.description.length > MAX_TOOL_DESCRIPTION_CHARS
    ) {
      return undefined;
    }
    sanitized.description = value.description;
  }
  if (value.outputSchema !== undefined) {
    if (!isRecord(value.outputSchema)) return undefined;
    const outputSchema = copyBoundedToolField(value.outputSchema);
    if (outputSchema === undefined || !isRecord(outputSchema)) return undefined;
    sanitized.outputSchema = outputSchema;
  }
  if (value.annotations !== undefined) {
    const annotations = copyBoundedToolField(value.annotations);
    if (annotations === undefined) return undefined;
    sanitized.annotations = annotations;
  }
  if (value.execution !== undefined) {
    const execution = copyBoundedToolField(value.execution);
    if (execution === undefined) return undefined;
    sanitized.execution = execution;
  }
  if (value._meta !== undefined) {
    const meta = copyBoundedToolField(value._meta);
    if (meta === undefined) return undefined;
    sanitized._meta = meta;
  }
  return sanitized;
}

/**
 * Sanitize and bound a list of MCP tools for catalog retention or persistence.
 * Enforces `MCP_TOOL_INVENTORY_MAX_TOOLS` and fails closed (returns undefined)
 * if any tool is malformed, duplicated, exceeds field bounds, or has an unusable
 * `inputSchema` root, so a dropped subset is never presented as a complete catalog.
 */
export function sanitizeMcpToolCatalogTools(
  tools: readonly unknown[],
): McpCatalogToolInfo[] | undefined {
  if (!Array.isArray(tools) || tools.length > MCP_TOOL_INVENTORY_MAX_TOOLS) return undefined;
  const result: McpCatalogToolInfo[] = [];
  const seen = new Set<string>();
  for (const raw of tools) {
    const tool = sanitizeMcpCatalogTool(raw);
    if (!tool || seen.has(tool.name)) return undefined;
    seen.add(tool.name);
    result.push(tool);
  }
  return result;
}

export function sanitizeMcpToolCatalogInstructions(value: unknown): string | undefined {
  if (typeof value !== "string" || !value.trim()) return undefined;
  if (Buffer.byteLength(value, "utf8") > MCP_INSTRUCTION_LIMITS.instructionBytes) {
    return undefined;
  }
  return value;
}

function validServerId(serverId: string): boolean {
  return (
    typeof serverId === "string" &&
    serverId.length > 0 &&
    serverId.length <= MAX_SERVER_ID_CHARS &&
    !serverId.includes("\0")
  );
}

export function sanitizeMcpToolCatalogEntry(value: unknown): McpToolCatalogEntry | undefined {
  if (!isRecord(value)) return undefined;
  if (typeof value.fingerprint !== "string" || !FINGERPRINT_HEX.test(value.fingerprint)) {
    return undefined;
  }
  if (
    typeof value.updatedAt !== "number" ||
    !Number.isFinite(value.updatedAt) ||
    value.updatedAt < 0
  ) {
    return undefined;
  }
  if (typeof value.resources !== "boolean") return undefined;
  if (value.instructions !== undefined && typeof value.instructions !== "string") return undefined;
  if (!Array.isArray(value.tools)) return undefined;
  const tools = sanitizeMcpToolCatalogTools(value.tools);
  if (!tools) return undefined;
  const instructions = sanitizeMcpToolCatalogInstructions(value.instructions);
  const entry: McpToolCatalogEntry = {
    fingerprint: value.fingerprint,
    updatedAt: Math.floor(value.updatedAt),
    tools,
    resources: value.resources,
    ...(instructions !== undefined ? { instructions } : {}),
  };
  if (Buffer.byteLength(JSON.stringify(entry), "utf8") > MCP_TOOL_CATALOG_MAX_ENTRY_BYTES) {
    return undefined;
  }
  return entry;
}

export function sameMcpToolCatalogContent(
  left: Pick<McpToolCatalogEntry, "fingerprint" | "tools" | "resources" | "instructions">,
  right: Pick<McpToolCatalogEntry, "fingerprint" | "tools" | "resources" | "instructions">,
): boolean {
  return (
    left.fingerprint === right.fingerprint &&
    left.resources === right.resources &&
    left.instructions === right.instructions &&
    isDeepStrictEqual(left.tools, right.tools)
  );
}

export function isMcpToolCatalogEntryExpired(
  entry: Pick<McpToolCatalogEntry, "updatedAt">,
  nowMs: number = Date.now(),
  ttlMs: number = MCP_TOOL_CATALOG_TTL_MS,
): boolean {
  return nowMs - entry.updatedAt > ttlMs;
}

function serializedDocumentBytes(document: McpToolCatalogCacheDocument): number {
  return Buffer.byteLength(`${JSON.stringify(document)}\n`, "utf8");
}

export function pruneMcpToolCatalogDocument(
  document: McpToolCatalogCacheDocument,
  nowMs: number = Date.now(),
  ttlMs: number = MCP_TOOL_CATALOG_TTL_MS,
  maxEntries: number = MCP_TOOL_CATALOG_MAX_ENTRIES,
  maxBytes: number = MCP_TOOL_CATALOG_MAX_FILE_BYTES,
  preferServerId?: string,
): { document: McpToolCatalogCacheDocument; changed: boolean } {
  const fresh: Array<[string, McpToolCatalogEntry]> = [];
  let changed = false;
  for (const [serverId, entry] of Object.entries(document.entries)) {
    if (!validServerId(serverId) || isMcpToolCatalogEntryExpired(entry, nowMs, ttlMs)) {
      changed = true;
      continue;
    }
    fresh.push([serverId, entry]);
  }
  const sortNewestFirst = () => {
    fresh.sort(([leftId, left], [rightId, right]) => {
      if (preferServerId !== undefined) {
        if (leftId === preferServerId && rightId !== preferServerId) return -1;
        if (rightId === preferServerId && leftId !== preferServerId) return 1;
      }
      return right.updatedAt - left.updatedAt;
    });
  };
  let sorted = false;
  if (fresh.length > maxEntries) {
    sortNewestFirst();
    sorted = true;
    fresh.length = maxEntries;
    changed = true;
  }
  let result: McpToolCatalogCacheDocument = {
    schemaVersion: MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION,
    entries: Object.fromEntries(fresh),
  };
  if (serializedDocumentBytes(result) > maxBytes) {
    if (!sorted) {
      sortNewestFirst();
    }
    const baseBytes = serializedDocumentBytes(emptyMcpToolCatalogCacheDocument());
    const entrySizes = fresh.map(
      ([serverId, entry]) =>
        Buffer.byteLength(JSON.stringify(serverId), "utf8") +
        Buffer.byteLength(JSON.stringify(entry), "utf8") +
        2,
    );
    let totalBytes = baseBytes + entrySizes.reduce((sum, size) => sum + size, 0);
    while (fresh.length > 0 && totalBytes > maxBytes) {
      fresh.pop();
      totalBytes -= entrySizes.pop()!;
      changed = true;
    }
    result = {
      schemaVersion: MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION,
      entries: Object.fromEntries(fresh),
    };
    while (fresh.length > 0 && serializedDocumentBytes(result) > maxBytes) {
      fresh.pop();
      changed = true;
      result = {
        schemaVersion: MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION,
        entries: Object.fromEntries(fresh),
      };
    }
  }
  return {
    document: result,
    changed,
  };
}

export function parseMcpToolCatalogCacheDocument(value: unknown): McpToolCatalogCacheDocument {
  if (!isRecord(value)) {
    throw new Error("MCP tool catalog cache must be a JSON object.");
  }
  if (value.schemaVersion !== MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION) {
    throw new Error("MCP tool catalog cache schema version is invalid.");
  }
  if (!isRecord(value.entries)) {
    throw new Error("MCP tool catalog cache entries must be an object.");
  }
  const entries: Record<string, McpToolCatalogEntry> = {};
  let count = 0;
  for (const [serverId, rawEntry] of Object.entries(value.entries)) {
    if (!validServerId(serverId)) continue;
    const entry = sanitizeMcpToolCatalogEntry(rawEntry);
    if (!entry) continue;
    entries[serverId] = entry;
    count += 1;
    if (count >= MCP_TOOL_CATALOG_MAX_ENTRIES) break;
  }
  return {
    schemaVersion: MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION,
    entries,
  };
}

export interface McpToolCatalogCacheErrorContext {
  operation: "load" | "get" | "set" | "evict" | "evictAll";
  serverId?: string;
  error: unknown;
}

export interface McpToolCatalogCacheStoreOptions {
  rootResolver?: () => string;
  filename?: string;
  now?: () => number;
  ttlMs?: number;
  refreshIntervalMs?: number;
  maxBytes?: number;
  maxEntries?: number;
  onError?: (context: McpToolCatalogCacheErrorContext) => void;
}

/**
 * Persisted regenerable DataStore wrapper for fingerprinted MCP tool catalogs.
 * Uses per-server monotonic epochs so an eviction synchronously blocks any
 * older in-flight write from resurrecting an evicted entry on disk.
 */
export class McpToolCatalogCacheStore {
  private readonly store: DataStore<McpToolCatalogCacheDocument>;
  private readonly now: () => number;
  private readonly ttlMs: number;
  private readonly refreshIntervalMs: number;
  private readonly maxBytes: number;
  private readonly maxEntries: number;
  private readonly onError?: (context: McpToolCatalogCacheErrorContext) => void;
  private readonly serverEpochs = new Map<string, number>();
  private globalEpoch = 0;

  constructor(options: McpToolCatalogCacheStoreOptions = {}) {
    this.now = options.now ?? Date.now;
    this.ttlMs = options.ttlMs ?? MCP_TOOL_CATALOG_TTL_MS;
    this.refreshIntervalMs = options.refreshIntervalMs ?? MCP_TOOL_CATALOG_REFRESH_MS;
    this.maxBytes = options.maxBytes ?? MCP_TOOL_CATALOG_MAX_FILE_BYTES;
    this.maxEntries = options.maxEntries ?? MCP_TOOL_CATALOG_MAX_ENTRIES;
    this.onError = options.onError;
    this.store = new DataStore<McpToolCatalogCacheDocument>(
      options.filename ?? MCP_TOOL_CATALOG_CACHE_FILENAME,
      emptyMcpToolCatalogCacheDocument(),
      options.rootResolver,
      {
        maxBytes: this.maxBytes,
        fileMode: 0o600,
        compact: true,
        normalize: parseMcpToolCatalogCacheDocument,
        // Pure regenerable cache: never leave rescue copies on disk.
        preserveCorruptFile: false,
      },
    );
  }

  private epochFor(serverId: string): number {
    return this.serverEpochs.get(serverId) ?? 0;
  }

  private bumpEpoch(serverId: string): void {
    this.serverEpochs.set(serverId, this.epochFor(serverId) + 1);
  }

  private reportError(
    operation: McpToolCatalogCacheErrorContext["operation"],
    error: unknown,
    serverId?: string,
  ): void {
    try {
      this.onError?.({ operation, error, ...(serverId !== undefined ? { serverId } : {}) });
    } catch {
      // Diagnostic listeners must never break cache operations.
    }
  }

  async path(): Promise<string> {
    return this.store.path();
  }

  /**
   * Load the persisted catalog on startup and prune entries older than the TTL.
   * Falls back to an empty catalog if the file is missing, corrupt, or oversized.
   */
  async loadAndPrune(): Promise<McpToolCatalogCacheDocument> {
    try {
      const loaded = await this.store.load();
      const { document, changed } = pruneMcpToolCatalogDocument(
        loaded,
        this.now(),
        this.ttlMs,
        this.maxEntries,
        this.maxBytes,
      );
      if (changed) {
        await this.store
          .update((draft) => {
            const pruned = pruneMcpToolCatalogDocument(
              draft,
              this.now(),
              this.ttlMs,
              this.maxEntries,
              this.maxBytes,
            );
            draft.schemaVersion = pruned.document.schemaVersion;
            draft.entries = pruned.document.entries;
          })
          .catch((error: unknown) => {
            this.reportError("load", error);
          });
      }
      return document;
    } catch (error) {
      this.reportError("load", error);
      return emptyMcpToolCatalogCacheDocument();
    }
  }

  /** Read a matching, non-expired catalog entry for `server`. */
  async get(
    server: McpServer,
    oauthSessionMarker?: string,
  ): Promise<McpToolCatalogEntry | undefined> {
    const fingerprint = mcpToolCatalogFingerprint(server, oauthSessionMarker);
    if (!fingerprint) return undefined;
    try {
      const document = await this.store.load();
      const entry = Object.prototype.hasOwnProperty.call(document.entries, server.id)
        ? document.entries[server.id]
        : undefined;
      if (!entry) return undefined;
      if (entry.fingerprint !== fingerprint) return undefined;
      if (isMcpToolCatalogEntryExpired(entry, this.now(), this.ttlMs)) return undefined;
      return structuredClone(entry);
    } catch (error) {
      this.reportError("get", error, server.id);
      return undefined;
    }
  }

  /**
   * Sanitize, bound, prune expired or oldest entries to stay under `maxBytes`,
   * and persist one server's catalog. Unchanged entries within `refreshIntervalMs`
   * are skipped without rewriting disk.
   */
  async set(
    serverId: string,
    input: {
      fingerprint: string;
      tools: readonly McpCatalogToolInfo[];
      resources: boolean;
      instructions?: string;
      updatedAt?: number;
    },
  ): Promise<boolean> {
    if (!validServerId(serverId)) return false;
    const entry = sanitizeMcpToolCatalogEntry({
      fingerprint: input.fingerprint,
      updatedAt: input.updatedAt ?? this.now(),
      tools: input.tools,
      resources: input.resources,
      ...(input.instructions !== undefined ? { instructions: input.instructions } : {}),
    });
    if (!entry) {
      this.reportError(
        "set",
        new Error("MCP tool catalog entry exceeded size or validation bounds."),
        serverId,
      );
      return false;
    }
    const singleEntryDoc: McpToolCatalogCacheDocument = {
      schemaVersion: MCP_TOOL_CATALOG_CACHE_SCHEMA_VERSION,
      entries: { [serverId]: entry },
    };
    if (serializedDocumentBytes(singleEntryDoc) > this.maxBytes) {
      this.reportError(
        "set",
        new Error("MCP tool catalog entry exceeds the cache file byte limit."),
        serverId,
      );
      return false;
    }
    const capturedGlobal = this.globalEpoch;
    const capturedServer = this.epochFor(serverId);
    try {
      const current = await this.store.load();
      if (this.globalEpoch !== capturedGlobal || this.epochFor(serverId) !== capturedServer) {
        return false;
      }
      const existing = Object.prototype.hasOwnProperty.call(current.entries, serverId)
        ? current.entries[serverId]
        : undefined;
      if (
        existing &&
        sameMcpToolCatalogContent(existing, entry) &&
        !isMcpToolCatalogEntryExpired(existing, this.now(), this.ttlMs) &&
        entry.updatedAt - existing.updatedAt < this.refreshIntervalMs
      ) {
        return true;
      }
      let written = false;
      await this.store.update((draft) => {
        if (this.globalEpoch !== capturedGlobal || this.epochFor(serverId) !== capturedServer) {
          return;
        }
        draft.entries[serverId] = entry;
        const pruned = pruneMcpToolCatalogDocument(
          draft,
          this.now(),
          this.ttlMs,
          this.maxEntries,
          this.maxBytes,
          serverId,
        );
        if (!Object.prototype.hasOwnProperty.call(pruned.document.entries, serverId)) {
          throw new Error("MCP tool catalog entry exceeds the cache file byte limit.");
        }
        draft.schemaVersion = pruned.document.schemaVersion;
        draft.entries = pruned.document.entries;
        written = true;
      });
      return written;
    } catch (error) {
      this.reportError("set", error, serverId);
      return false;
    }
  }

  /** Synchronously invalidate in-flight writes for `serverId` and delete its persisted entry. */
  async evict(serverId: string): Promise<void> {
    if (!validServerId(serverId)) return;
    this.bumpEpoch(serverId);
    try {
      const current = await this.store.load();
      if (!Object.prototype.hasOwnProperty.call(current.entries, serverId)) {
        return;
      }
      await this.store.update((draft) => {
        if (!Object.prototype.hasOwnProperty.call(draft.entries, serverId)) {
          return;
        }
        delete draft.entries[serverId];
      });
    } catch (error) {
      this.reportError("evict", error, serverId);
    }
  }

  /** Clear all persisted entries (used by explicit reconnect-all). */
  async evictAll(): Promise<void> {
    this.globalEpoch += 1;
    try {
      await this.store.save(emptyMcpToolCatalogCacheDocument());
    } catch (error) {
      this.reportError("evictAll", error);
    }
  }
}

/**
 * In-memory retained catalog store held by `McpManager` across unexpected
 * transport closes and idle connection expiry. Entries survive
 * `toolInventories.forget(client)` and are cleared only on explicit eviction
 * (`disconnect`, `forget`, lease invalidation, credential cleanup, or shutdown).
 */
export class McpRetainedCatalogs {
  private readonly entries = new Map<string, McpToolCatalogEntry>();

  constructor(
    private readonly now: () => number = Date.now,
    private readonly ttlMs: number = MCP_TOOL_CATALOG_TTL_MS,
  ) {}

  peek(serverId: string): McpToolCatalogEntry | undefined {
    const entry = this.entries.get(serverId);
    if (!entry) return undefined;
    if (isMcpToolCatalogEntryExpired(entry, this.now(), this.ttlMs)) {
      this.entries.delete(serverId);
      return undefined;
    }
    return entry;
  }

  get(server: McpServer, oauthSessionMarker?: string): McpToolCatalogEntry | undefined {
    const fingerprint = mcpToolCatalogFingerprint(server, oauthSessionMarker);
    if (!fingerprint) return undefined;
    const entry = this.entries.get(server.id);
    if (!entry) return undefined;
    if (entry.fingerprint !== fingerprint) {
      this.entries.delete(server.id);
      return undefined;
    }
    if (isMcpToolCatalogEntryExpired(entry, this.now(), this.ttlMs)) {
      this.entries.delete(server.id);
      return undefined;
    }
    return entry;
  }

  set(serverId: string, entry: McpToolCatalogEntry): void {
    if (!validServerId(serverId)) return;
    const sanitized = sanitizeMcpToolCatalogEntry(entry);
    if (!sanitized) return;
    this.entries.set(serverId, sanitized);
  }

  /** Store an entry that was already validated by `sanitizeMcpToolCatalogEntry`. */
  setSanitized(serverId: string, entry: McpToolCatalogEntry): void {
    if (!validServerId(serverId)) return;
    this.entries.set(serverId, entry);
  }

  evict(serverId: string): void {
    this.entries.delete(serverId);
  }

  clear(): void {
    this.entries.clear();
  }
}
