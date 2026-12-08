// Durable storage for MCP Apps rendered in a chat. One owner-only JSON file
// per chat holds each app's placement (generation and public tool call),
// its server and tool, the data the app was handed, its last model context,
// and the app documents themselves (deduplicated by content hash), so an app
// renders again after a reload without asking its server.
//
// The file is read strictly: an unknown version or shape makes the chat's
// apps unavailable and is never overwritten, so a newer build's file survives.
import { createHash, randomBytes } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { isPlainObject } from "../shared/guards.js";
import { writeFileAtomic } from "./durable-fs.js";
import {
  MCP_APP_LIMITS,
  fitsMcpAppData,
  parseMcpAppDomains,
  type McpAppCsp,
  type McpAppIndexEntryV1,
  type McpAppToolInfo,
  type McpAppViewV1,
  mcpAppBotIdOf,
} from "../../renderer/shared/mcp-apps.js";

const FILE_VERSION = 1;
const ID_PATTERN = /^[0-9a-f]{32}$/u;
const SHA_PATTERN = /^[0-9a-f]{64}$/u;
const MAX_FIELD_CHARS = 512;

export interface McpAppModelContext {
  text: string;
  revision: number;
}

export interface McpAppRecordV1 extends McpAppViewV1 {
  serverId: string;
  resourceUri: string;
  /** Absent while the app's document waits to be read on its first open (`unattended`). */
  documentSha?: string;
  createdAt: number;
  modelContext?: McpAppModelContext;
  /** The model-context revision the model was last told about. */
  deliveredRevision?: number;
}

interface ChatFileV1 {
  version: typeof FILE_VERSION;
  chatId: string;
  documents: Record<string, string>;
  apps: McpAppRecordV1[];
}

export interface McpAppAddInput {
  generationId: string;
  toolCallId: string;
  serverId: string;
  serverName: string;
  resourceUri: string;
  tool: McpAppToolInfo;
  toolInput: Record<string, unknown>;
  toolResult: Record<string, unknown>;
  csp: McpAppCsp;
  prefersBorder?: boolean;
  /**
   * The app's document. Absent for an app taken while nobody watched: its
   * server is asked for it only when the person opens it (`resolveDocument`).
   */
  html?: string;
  /** Taken during a turn the person did not start here; it never mounts on its own. */
  unattended?: boolean;
}

export interface McpAppStoreOptions {
  /** A Bot's conversation dropped its oldest apps to keep a new one. */
  onEvict?(chatId: string, count: number): void;
}

export interface McpAppContextUpdate {
  serverName: string;
  title: string;
  /** Undefined: the app cleared what it had told the model. */
  text?: string;
}

function field(value: unknown, limit = MAX_FIELD_CHARS): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= limit;
}

function optionalString(value: unknown, limit: number): boolean {
  return value === undefined || (typeof value === "string" && value.length <= limit);
}

function parseCsp(value: unknown): McpAppCsp | undefined {
  if (!isPlainObject(value)) return undefined;
  const connectDomains = parseMcpAppDomains(value.connectDomains);
  const resourceDomains = parseMcpAppDomains(value.resourceDomains);
  // A stored list must already be canonical: nothing may be dropped on read.
  if (
    !Array.isArray(value.connectDomains) ||
    !Array.isArray(value.resourceDomains) ||
    connectDomains.length !== value.connectDomains.length ||
    resourceDomains.length !== value.resourceDomains.length
  )
    return undefined;
  return { connectDomains, resourceDomains };
}

function parseTool(value: unknown): McpAppToolInfo | undefined {
  if (!isPlainObject(value) || !field(value.name, 256)) return undefined;
  if (!optionalString(value.title, 1024) || !optionalString(value.description, 4096))
    return undefined;
  if (value.inputSchema !== undefined && !isPlainObject(value.inputSchema)) return undefined;
  return {
    name: value.name,
    ...(typeof value.title === "string" ? { title: value.title } : {}),
    ...(typeof value.description === "string" ? { description: value.description } : {}),
    ...(value.inputSchema ? { inputSchema: value.inputSchema as Record<string, unknown> } : {}),
  };
}

function nonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function parseRecord(value: unknown, documents: Record<string, string>): McpAppRecordV1 | null {
  if (!isPlainObject(value)) return null;
  const tool = parseTool(value.tool);
  const csp = parseCsp(value.csp);
  if (
    !field(value.id) ||
    !ID_PATTERN.test(value.id) ||
    !field(value.generationId) ||
    !field(value.toolCallId, 128) ||
    !field(value.serverId) ||
    !field(value.serverName, 256) ||
    !field(value.title, 256) ||
    !field(value.resourceUri, MCP_APP_LIMITS.resourceUriChars) ||
    !value.resourceUri.startsWith("ui://") ||
    (value.documentSha === undefined
      ? value.unattended !== true
      : !field(value.documentSha, 64) ||
        !SHA_PATTERN.test(value.documentSha) ||
        documents[value.documentSha] === undefined) ||
    (value.unattended !== undefined && value.unattended !== true) ||
    !tool ||
    !csp ||
    !isPlainObject(value.toolInput) ||
    !isPlainObject(value.toolResult) ||
    !nonNegativeInteger(value.createdAt) ||
    (value.prefersBorder !== undefined && typeof value.prefersBorder !== "boolean") ||
    (value.deliveredRevision !== undefined && !nonNegativeInteger(value.deliveredRevision))
  )
    return null;
  let modelContext: McpAppModelContext | undefined;
  if (value.modelContext !== undefined) {
    const context = value.modelContext;
    if (
      !isPlainObject(context) ||
      typeof context.text !== "string" ||
      Buffer.byteLength(context.text, "utf8") > MCP_APP_LIMITS.modelContextBytes ||
      !nonNegativeInteger(context.revision)
    )
      return null;
    modelContext = { text: context.text, revision: context.revision };
  }
  return {
    id: value.id,
    generationId: value.generationId,
    toolCallId: value.toolCallId,
    serverId: value.serverId,
    serverName: value.serverName,
    title: value.title,
    resourceUri: value.resourceUri,
    ...(typeof value.documentSha === "string" ? { documentSha: value.documentSha } : {}),
    tool,
    toolInput: value.toolInput,
    toolResult: value.toolResult,
    csp,
    createdAt: value.createdAt,
    ...(value.prefersBorder === undefined ? {} : { prefersBorder: value.prefersBorder }),
    ...(value.unattended === true ? { unattended: true as const } : {}),
    ...(modelContext ? { modelContext } : {}),
    ...(value.deliveredRevision === undefined
      ? {}
      : { deliveredRevision: value.deliveredRevision as number }),
  };
}

/** The whole file, or null when its version or any part of its shape is not this build's. */
export function parseMcpAppChatFile(value: unknown, chatId: string): ChatFileV1 | null {
  if (!isPlainObject(value) || value.version !== FILE_VERSION || value.chatId !== chatId)
    return null;
  if (!isPlainObject(value.documents) || !Array.isArray(value.apps)) return null;
  const documents: Record<string, string> = {};
  for (const [sha, html] of Object.entries(value.documents)) {
    if (!SHA_PATTERN.test(sha) || typeof html !== "string") return null;
    if (sha256(html) !== sha) return null;
    documents[sha] = html;
  }
  if (value.apps.length > MCP_APP_LIMITS.appsPerChat) return null;
  const apps: McpAppRecordV1[] = [];
  for (const entry of value.apps) {
    const record = parseRecord(entry, documents);
    if (!record) return null;
    apps.push(record);
  }
  return { version: FILE_VERSION, chatId, documents, apps };
}

function sha256(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

function fileBytes(file: ChatFileV1): number {
  return Buffer.byteLength(JSON.stringify(file), "utf8");
}

/**
 * Drop the oldest apps (never `keepId`) and the documents only they used
 * until the file fits its app count and size. Returns how many went.
 */
function evictOldest(file: ChatFileV1, keepId: string): number {
  let evicted = 0;
  const prune = () => {
    const used = new Set(file.apps.flatMap((app) => (app.documentSha ? [app.documentSha] : [])));
    for (const sha of Object.keys(file.documents)) if (!used.has(sha)) delete file.documents[sha];
  };
  prune();
  while (
    file.apps.length > MCP_APP_LIMITS.appsPerChat ||
    (fileBytes(file) > MCP_APP_LIMITS.chatBytes && file.apps.length > 1)
  ) {
    let oldest = -1;
    for (let index = 0; index < file.apps.length; index += 1) {
      const app = file.apps[index]!;
      if (app.id === keepId) continue;
      if (oldest < 0 || app.createdAt < file.apps[oldest]!.createdAt) oldest = index;
    }
    if (oldest < 0) break;
    file.apps.splice(oldest, 1);
    evicted += 1;
    prune();
  }
  return evicted;
}

function indexEntry(record: McpAppRecordV1): McpAppIndexEntryV1 {
  return {
    id: record.id,
    generationId: record.generationId,
    toolCallId: record.toolCallId,
    serverName: record.serverName,
    title: record.title,
    ...(record.unattended ? { unattended: true as const } : {}),
  };
}

export function mcpAppView(record: McpAppRecordV1): McpAppViewV1 {
  return {
    ...indexEntry(record),
    tool: record.tool,
    toolInput: record.toolInput,
    toolResult: record.toolResult,
    csp: record.csp,
    ...(record.prefersBorder === undefined ? {} : { prefersBorder: record.prefersBorder }),
  };
}

export class McpAppStoreUnavailableError extends Error {
  constructor() {
    super(
      "This chat's MCP app storage could not be read. Delete the chat to discard it before apps can render here again.",
    );
    this.name = "McpAppStoreUnavailableError";
  }
}

export function createMcpAppStore(rootDir: () => string, options: McpAppStoreOptions = {}) {
  const queues = new Map<string, Promise<unknown>>();
  /**
   * Chats deleted in this process. A write queued behind the delete (an app
   * whose resource read finished late) must not bring the file back.
   */
  const deletedChats = new Set<string>();
  const assertLive = (chatId: string) => {
    if (deletedChats.has(chatId)) throw new Error("This chat was deleted.");
  };
  const fileFor = (chatId: string) =>
    path.join(rootDir(), `${createHash("sha256").update(chatId).digest("hex")}.json`);

  /** Serialize every operation on one chat's file. */
  const serial = <T>(chatId: string, run: () => Promise<T>): Promise<T> => {
    const previous = queues.get(chatId) ?? Promise.resolve();
    const next = previous.then(run, run);
    const settled = next.then(
      () => undefined,
      () => undefined,
    );
    queues.set(chatId, settled);
    void settled.then(() => {
      if (queues.get(chatId) === settled) queues.delete(chatId);
    });
    return next;
  };

  /** Null when the chat has no file; throws when the file is not this build's. */
  const read = async (chatId: string): Promise<ChatFileV1 | null> => {
    let text: string;
    try {
      text = await fs.readFile(fileFor(chatId), "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw error;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      throw new McpAppStoreUnavailableError();
    }
    const file = parseMcpAppChatFile(parsed, chatId);
    if (!file) throw new McpAppStoreUnavailableError();
    return file;
  };

  const write = async (file: ChatFileV1): Promise<void> => {
    // Documents no app references any more are dropped with the write.
    const used = new Set(file.apps.flatMap((app) => (app.documentSha ? [app.documentSha] : [])));
    for (const sha of Object.keys(file.documents)) if (!used.has(sha)) delete file.documents[sha];
    await writeFileAtomic(fileFor(file.chatId), JSON.stringify(file), {
      mode: 0o600,
      mkdirMode: 0o700,
    });
  };

  const deleteChat = (chatId: string): Promise<void> => {
    deletedChats.add(chatId);
    return serial(chatId, () => fs.rm(fileFor(chatId), { force: true }));
  };

  return {
    /** Store a new app, or replace the one already placed at the same tool call. */
    add(chatId: string, input: McpAppAddInput): Promise<McpAppViewV1> {
      if (!field(chatId)) return Promise.reject(new Error("Invalid chat id."));
      if (!fitsMcpAppData(input.toolInput) || !fitsMcpAppData(input.toolResult))
        return Promise.reject(new Error("The tool's data is too large for its app."));
      if (
        input.html !== undefined &&
        Buffer.byteLength(input.html, "utf8") > MCP_APP_LIMITS.htmlBytes
      )
        return Promise.reject(new Error("The app's document is too large."));
      if (input.html === undefined && input.unattended !== true)
        return Promise.reject(new Error("The app's document is missing."));
      return serial(chatId, async () => {
        assertLive(chatId);
        const file = (await read(chatId)) ?? {
          version: FILE_VERSION,
          chatId,
          documents: {},
          apps: [],
        };
        const documentSha = input.html === undefined ? undefined : sha256(input.html);
        const existing = file.apps.findIndex(
          (app) => app.generationId === input.generationId && app.toolCallId === input.toolCallId,
        );
        // A Bot's conversation never ends, so it keeps its newest apps; a chat refuses.
        const evicts = mcpAppBotIdOf(chatId) !== undefined;
        if (!evicts && existing < 0 && file.apps.length >= MCP_APP_LIMITS.appsPerChat)
          throw new Error("This chat already shows the most MCP apps it can keep.");
        const record: McpAppRecordV1 = {
          id: randomBytes(16).toString("hex"),
          generationId: input.generationId,
          toolCallId: input.toolCallId,
          serverId: input.serverId,
          serverName: input.serverName.slice(0, 256) || "MCP",
          title: (input.tool.title ?? input.tool.name).slice(0, 256) || "App",
          resourceUri: input.resourceUri,
          ...(documentSha ? { documentSha } : {}),
          tool: input.tool,
          toolInput: input.toolInput,
          toolResult: input.toolResult,
          csp: {
            connectDomains: parseMcpAppDomains(input.csp.connectDomains),
            resourceDomains: parseMcpAppDomains(input.csp.resourceDomains),
          },
          createdAt: Date.now(),
          ...(input.prefersBorder === undefined ? {} : { prefersBorder: input.prefersBorder }),
          ...(input.unattended ? { unattended: true as const } : {}),
        };
        const apps = [...file.apps];
        if (existing >= 0) apps[existing] = record;
        else apps.push(record);
        const next: ChatFileV1 = {
          ...file,
          documents:
            documentSha && input.html !== undefined
              ? { ...file.documents, [documentSha]: input.html }
              : { ...file.documents },
          apps,
        };
        if (!parseRecord(record, next.documents))
          throw new Error("The app's metadata is not valid.");
        const evicted = evicts ? evictOldest(next, record.id) : 0;
        if (next.apps.length > MCP_APP_LIMITS.appsPerChat)
          throw new Error("This chat already shows the most MCP apps it can keep.");
        if (fileBytes(next) > MCP_APP_LIMITS.chatBytes)
          throw new Error("This chat's MCP apps use all the space they can keep.");
        await write(next);
        if (evicted > 0) options.onEvict?.(chatId, evicted);
        return mcpAppView(record);
      });
    },

    async list(chatId: string): Promise<McpAppIndexEntryV1[]> {
      const file = await read(chatId);
      return file ? file.apps.map(indexEntry) : [];
    },

    /** The app and its document; `html` is undefined while the document waits for its first open. */
    async get(
      chatId: string,
      appId: string,
    ): Promise<{ record: McpAppRecordV1; html: string | undefined }> {
      const file = await read(chatId);
      const record = file?.apps.find((app) => app.id === appId);
      if (!file || !record) throw new Error("This app is no longer available.");
      return {
        record,
        html: record.documentSha ? file.documents[record.documentSha] : undefined,
      };
    },

    /** Keep the document an app taken while nobody watched read on its first open. */
    resolveDocument(
      chatId: string,
      appId: string,
      resource: { html: string; csp: McpAppCsp; prefersBorder?: boolean },
    ): Promise<{ record: McpAppRecordV1; html: string }> {
      if (Buffer.byteLength(resource.html, "utf8") > MCP_APP_LIMITS.htmlBytes)
        return Promise.reject(new Error("The app's document is too large."));
      return serial(chatId, async () => {
        assertLive(chatId);
        const file = await read(chatId);
        const index = file?.apps.findIndex((app) => app.id === appId) ?? -1;
        if (!file || index < 0) throw new Error("This app is no longer available.");
        const current = file.apps[index]!;
        if (current.documentSha) {
          const existingHtml = file.documents[current.documentSha];
          if (existingHtml !== undefined) return { record: current, html: existingHtml };
        }
        const documentSha = sha256(resource.html);
        const record: McpAppRecordV1 = {
          ...current,
          documentSha,
          csp: {
            connectDomains: parseMcpAppDomains(resource.csp.connectDomains),
            resourceDomains: parseMcpAppDomains(resource.csp.resourceDomains),
          },
          ...(resource.prefersBorder === undefined
            ? {}
            : { prefersBorder: resource.prefersBorder }),
        };
        const apps = [...file.apps];
        apps[index] = record;
        const next: ChatFileV1 = {
          ...file,
          documents: { ...file.documents, [documentSha]: resource.html },
          apps,
        };
        const evicted = mcpAppBotIdOf(chatId) !== undefined ? evictOldest(next, record.id) : 0;
        if (fileBytes(next) > MCP_APP_LIMITS.chatBytes)
          throw new Error("This chat's MCP apps use all the space they can keep.");
        await write(next);
        if (evicted > 0) options.onEvict?.(chatId, evicted);
        return { record, html: resource.html };
      });
    },

    /** Replace what one app tells the model; `null` clears it. Unchanged text is not a new revision. */
    setModelContext(chatId: string, appId: string, text: string | null): Promise<void> {
      if (text !== null && Buffer.byteLength(text, "utf8") > MCP_APP_LIMITS.modelContextBytes)
        return Promise.reject(new Error("The app's model context is too large."));
      return serial(chatId, async () => {
        assertLive(chatId);
        const file = await read(chatId);
        const index = file?.apps.findIndex((app) => app.id === appId) ?? -1;
        if (!file || index < 0) throw new Error("This app is no longer available.");
        const record = file.apps[index]!;
        const current = record.modelContext;
        // Empty text is how a cleared context is stored.
        const currentText = current?.text ? current.text : null;
        if (currentText === (text || null)) return;
        const revision = (current?.revision ?? 0) + 1;
        const apps = [...file.apps];
        apps[index] = { ...record, modelContext: { text: text ?? "", revision } };
        await write({ ...file, apps });
      });
    },

    /**
     * Context updates the model has not been told about yet, newest first and
     * within the turn budget, marked told. An update over the budget waits for
     * a later turn.
     */
    takeModelContextUpdates(
      chatId: string,
      /** Apps whose server may still reach this chat; the rest wait, untold. */
      admitted: (serverId: string) => boolean = () => true,
    ): Promise<McpAppContextUpdate[]> {
      return serial(chatId, async () => {
        let file: ChatFileV1 | null;
        try {
          file = await read(chatId);
        } catch {
          return [];
        }
        if (!file) return [];
        const pending = file.apps
          .filter(
            (app) =>
              admitted(app.serverId) &&
              app.modelContext !== undefined &&
              app.modelContext.revision > (app.deliveredRevision ?? 0),
          )
          .sort((a, b) => b.createdAt - a.createdAt);
        if (!pending.length) return [];
        const updates: McpAppContextUpdate[] = [];
        const told = new Set<string>();
        let budget = MCP_APP_LIMITS.modelContextTurnBytes;
        for (const app of pending) {
          const text = app.modelContext!.text;
          const bytes = Buffer.byteLength(text, "utf8") + 256;
          if (bytes > budget) continue;
          budget -= bytes;
          told.add(app.id);
          updates.push({
            serverName: app.serverName,
            title: app.title,
            ...(text ? { text } : {}),
          });
        }
        if (!told.size) return [];
        await write({
          ...file,
          apps: file.apps.map((app) =>
            told.has(app.id) ? { ...app, deliveredRevision: app.modelContext!.revision } : app,
          ),
        });
        return updates;
      });
    },

    deleteChat,

    /** Remove files whose chat no longer exists. Unreadable files are kept. */
    async sweep(chatExists: (chatId: string) => Promise<boolean>): Promise<number> {
      let names: string[];
      try {
        names = await fs.readdir(rootDir());
      } catch {
        return 0;
      }
      let removed = 0;
      for (const name of names) {
        if (!/^[0-9a-f]{64}\.json$/u.test(name)) continue;
        try {
          const parsed: unknown = JSON.parse(await fs.readFile(path.join(rootDir(), name), "utf8"));
          const chatId = isPlainObject(parsed) ? parsed.chatId : undefined;
          if (typeof chatId !== "string" || fileFor(chatId) !== path.join(rootDir(), name))
            continue;
          if (await chatExists(chatId)) continue;
          await deleteChat(chatId);
          removed += 1;
        } catch {
          // Leave anything unreadable for a person to inspect.
        }
      }
      return removed;
    },
  };
}

export type McpAppStore = ReturnType<typeof createMcpAppStore>;
