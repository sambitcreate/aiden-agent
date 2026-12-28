import {
  MEMORY_FTS_INDEXER_CLOSE_DRAIN_TIMEOUT_MS,
  MemoryFtsIndexerClient,
} from "./memory-fts-indexer-client.js";
import { initializeSqliteReclamation, reclaimSqlitePages } from "./sqlite-reclamation.js";
import { randomUUID } from "node:crypto";
import { chmodSync, realpathSync } from "node:fs";
import { chmod, mkdir, open, stat } from "node:fs/promises";
import path from "node:path";
import { DatabaseSync, type StatementSync } from "node:sqlite";

/**
 * Workspace memory. Bots no longer use this store: each Bot keeps its own
 * memory files (`bot-memory/`), and legacy `scope_kind = 'bot'` rows are
 * purged whenever the database opens. The schema's CHECK constraint still
 * names 'bot' (no table rebuild before 1.0).
 */
export type MemoryScope = { kind: "workspace"; id: string };

export type MemoryProvenance =
  | { kind: "user_edit"; sourceId: string }
  | { kind: "chat_message"; chatId: string; messageId: string }
  | { kind: "model_proposal"; chatId: string; turnId: string; anchorMessageId: string };

export interface MemoryFact {
  id: string;
  scope: MemoryScope;
  text: string;
  provenance: MemoryProvenance;
  createdAt: number;
  updatedAt: number;
  confidence: number;
  expiresAt?: number;
  reviewState: "approved";
  state: "active" | "superseded";
  supersedesId?: string;
  alwaysOn: boolean;
  archivedAt?: number;
}

export interface MemorySearchResult extends MemoryFact {
  citation: string;
  rank: number;
}

export interface MemoryIndexResult {
  accepted: number;
  rejected: number;
  evicted: number;
  atCapacity: boolean;
}

export interface MemoryMetadataInput {
  id: string;
  kind: "transcript" | "artifact";
  text: string;
  chatId: string;
  sourceId: string;
  /** Source age, never the time a passive refresh happened. */
  createdAt?: number;
}

export interface MemoryRecallResult {
  kind: "fact" | "transcript" | "artifact";
  text: string;
  citation: string;
  rank: number;
}

export interface MemoryFactInput {
  id?: string;
  scope: MemoryScope;
  text: string;
  provenance: MemoryProvenance;
  confidence?: number;
  expiresAt?: number;
  supersedesId?: string;
  alwaysOn?: boolean;
}

const SAFE_ID = /^[A-Za-z0-9._:-]{1,160}$/u;
const MAX_FACT_CHARS = 512;
const MAX_ALWAYS_ON = 12;
const MAX_SCOPE_FACTS = 2_000;
const MAX_SCOPE_DOCUMENTS = 5_000;
const MAX_CHAT_DOCUMENTS = 1_000;
const MAX_PREPARED_CHAT_CACHES = 64;
const DEFAULT_BUSY_TIMEOUT_MS = 5_000;
const DEFAULT_RECALL_DRAIN_TIMEOUT_MS = 2_000;
const SECRET_LIKE =
  /(?:-----BEGIN [A-Z ]*PRIVATE KEY-----|\b(?:api[_ -]?key|secret|password)\s*[:=]|\bbearer(?:\s*[:=]\s*|\s+)[A-Za-z0-9._~+/-]{12,}|\bsk-[A-Za-z0-9_-]{16,}|\bgh[pousr]_[A-Za-z0-9]{20,}|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b|\bAIza[A-Za-z0-9_-]{20,}|\bxox[baprs]-[A-Za-z0-9-]{10,}|\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}|https?:\/\/[^\s/:@]+:[^\s@/]+@)/iu;
const FORBIDDEN_MEMORY_CONTENT =
  /(?:\bcompaction summary\b|<\/?(?:compaction_?summary|thinking|analysis|tool_(?:call|result))\b|(?:^|\s)##\s*(?:goal|progress|critical context|context for suffix|original request)\b|\b(?:chain[- ]of[- ]thought|internal reasoning|retained tail)\b|\b(?:toolCallId|tool_result|tool payload)\b|\b(?:system prompt|AGENTS\.md|SKILL\.md)\b|\bignore (?:all|any|the|previous) instructions\b|\byou are now\b)/iu;

function safeId(value: string, label: string): string {
  if (!SAFE_ID.test(value)) throw new Error(`The memory ${label} is invalid.`);
  return value;
}

export function normalizeMemoryText(value: string): string {
  const normalized = value.normalize("NFKC").replace(/\s+/gu, " ").trim();
  if (!normalized || Array.from(normalized).length > MAX_FACT_CHARS) {
    throw new Error(`Memory facts must contain 1-${MAX_FACT_CHARS} characters.`);
  }
  if (/[\p{Cc}\p{Cf}]/u.test(normalized) || SECRET_LIKE.test(normalized)) {
    throw new Error("Memory facts cannot contain control text or secret-like material.");
  }
  if (FORBIDDEN_MEMORY_CONTENT.test(normalized)) {
    throw new Error(
      "Memory facts cannot contain internal reasoning, tool payloads, summaries, or authority instructions.",
    );
  }
  return normalized;
}

function validateScope(scope: MemoryScope): MemoryScope {
  return { kind: scope.kind, id: safeId(scope.id, "scope") };
}

function validateProvenance(provenance: MemoryProvenance): MemoryProvenance {
  if (provenance.kind === "user_edit") {
    return { kind: provenance.kind, sourceId: safeId(provenance.sourceId, "source") };
  }
  if (provenance.kind === "chat_message") {
    return {
      kind: provenance.kind,
      chatId: safeId(provenance.chatId, "source chat"),
      messageId: safeId(provenance.messageId, "source message"),
    };
  }
  return {
    kind: provenance.kind,
    chatId: safeId(provenance.chatId, "source chat"),
    turnId: safeId(provenance.turnId, "source turn"),
    anchorMessageId: safeId(provenance.anchorMessageId, "anchor message"),
  };
}

function isSqliteBusyError(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  const errcode = (error as { errcode?: unknown }).errcode;
  if (errcode === 5 || errcode === 6) return true;
  return /database is locked|database table is locked|SQLITE_BUSY|SQLITE_LOCKED/iu.test(
    error.message,
  );
}

function ftsQuery(value: string): string | undefined {
  const terms = value
    .normalize("NFKC")
    .toLocaleLowerCase("en-US")
    .match(/[\p{L}\p{N}]{2,}/gu)
    ?.slice(0, 12);
  if (!terms?.length) return undefined;
  return [...new Set(terms)].map((term) => `"${term.replace(/"/gu, '""')}"`).join(" OR ");
}

/** Bot memory moved to per-Bot files; drop any rows the old Bot scope left behind. */
function purgeLegacyBotRows(database: DatabaseSync): void {
  database.exec(`
    DELETE FROM memory_facts WHERE scope_kind = 'bot';
    DELETE FROM memory_documents WHERE scope_kind = 'bot';
  `);
}

interface FactRow {
  id: string;
  scope_kind: "workspace";
  scope_id: string;
  normalized_text: string;
  provenance_kind: "user_edit" | "chat_message";
  source_id: string | null;
  source_chat_id: string | null;
  source_message_id: string | null;
  source_turn_id: string | null;
  created_at: number;
  updated_at: number;
  confidence: number;
  expires_at: number | null;
  review_state: "approved";
  state: "active" | "superseded";
  supersedes_id: string | null;
  always_on: number;
  archived_at: number | null;
  last_used_at: number | null;
}

function factFromRow(row: FactRow): MemoryFact {
  return {
    id: row.id,
    scope: { kind: row.scope_kind, id: row.scope_id },
    text: row.normalized_text,
    provenance:
      row.provenance_kind === "user_edit"
        ? { kind: "user_edit", sourceId: row.source_id! }
        : row.source_turn_id
          ? {
              kind: "model_proposal",
              chatId: row.source_chat_id!,
              turnId: row.source_turn_id,
              anchorMessageId: row.source_message_id!,
            }
          : {
              kind: "chat_message",
              chatId: row.source_chat_id!,
              messageId: row.source_message_id!,
            },
    createdAt: row.created_at,
    updatedAt: row.updated_at,
    confidence: row.confidence,
    ...(row.expires_at === null ? {} : { expiresAt: row.expires_at }),
    reviewState: row.review_state,
    state: row.state,
    ...(row.supersedes_id === null ? {} : { supersedesId: row.supersedes_id }),
    alwaysOn: row.always_on === 1,
    ...(row.archived_at === null ? {} : { archivedAt: row.archived_at }),
  };
}

export interface MemoryImportSource {
  /** Absolute path to a legacy `memory-v1.sqlite` to copy rows from. */
  file: string;
  /** scope_id remap applied to imported rows (legacy surface ids → shared ids). */
  scopeIds?: Readonly<Record<string, string>>;
}

export class MemoryStore {
  private database?: DatabaseSync;
  private databaseFile?: string;
  private ftsIndexer?: MemoryFtsIndexerClient;
  private readonly securedPaths = new Set<string>();
  private opening?: Promise<DatabaseSync>;
  private openGeneration = 0;
  /** Compiled queries per open handle; a closed handle takes its cache with it. */
  private readonly statements = new WeakMap<DatabaseSync, Map<string, StatementSync>>();
  /** Pure per-document validation cache keyed by chat ID and document ID. */
  private readonly preparedDocuments = new Map<
    string,
    Map<
      string,
      {
        kind: "transcript" | "artifact";
        sourceId: string;
        rawText: string;
        createdAt?: number;
        item: {
          id: string;
          kind: "transcript" | "artifact";
          text: string;
          sourceId: string;
          createdAt?: number;
        } | null;
      }
    >
  >();
  /** Stored row mirror per scoped chat, invalidated whenever memory_documents changes externally. */
  private cachedDocSeq?: number;
  private readonly chatDocumentCache = new Map<
    string,
    Map<
      string,
      {
        id: string;
        kind: "transcript" | "artifact";
        normalized_text: string;
        source_id: string;
        updated_at: number;
      }
    >
  >();

  constructor(
    private readonly options: {
      root(): string | Promise<string>;
      now?: () => number;
      /** SQLite lock wait cap in milliseconds; defaults to 5,000 ms for shared CLI stores. */
      busyTimeoutMs?: number;
      /**
       * Maximum time `recall()` waits for the background FTS5 worker to drain
       * queued document updates before querying `memory_documents_fts`.
       */
      recallDrainTimeoutMs?: number;
      /**
       * Legacy databases absorbed into this store. Each source scope is
       * copied once per (file fingerprint, source scope, destination scope)
       * — a downgraded surface that keeps writing to its old location is
       * re-absorbed on the next open, and a scope remapped later still gets
       * its canonical-scope copy.
       */
      imports?: () => Promise<readonly MemoryImportSource[]>;
      /**
       * One-time in-database scope copies (`from` rows duplicated under `to`,
       * originals retained for downgrade compatibility). Marker-keyed so a
       * fact deleted in the new scope is not resurrected on later opens.
       */
      scopeAliases?: () => Promise<readonly { from: MemoryScope; to: MemoryScope }[]>;
    },
  ) {}

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private recallDrainTimeoutMs(): number {
    const configured = this.options.recallDrainTimeoutMs;
    return configured !== undefined && Number.isSafeInteger(configured) && configured >= 0
      ? configured
      : DEFAULT_RECALL_DRAIN_TIMEOUT_MS;
  }

  private hasPendingDocumentIndex(database: DatabaseSync): boolean {
    try {
      return (
        this.statement(
          database,
          "SELECT 1 AS pending FROM memory_documents_fts_queue LIMIT 1",
        ).get() !== undefined
      );
    } catch {
      return false;
    }
  }

  private ensureFtsIndexer(): MemoryFtsIndexerClient | undefined {
    if (!this.databaseFile) return undefined;
    this.ftsIndexer ??= new MemoryFtsIndexerClient(this.databaseFile);
    return this.ftsIndexer;
  }

  private nudgeDocumentIndexer(): void {
    this.ensureFtsIndexer()?.nudge();
  }

  /**
   * Wait up to `timeoutMs` for the background FTS5 worker to drain queued
   * `memory_documents` updates into `memory_documents_fts`.
   */
  async waitForDocumentIndexDrain(timeoutMs = this.recallDrainTimeoutMs()): Promise<boolean> {
    const database = this.database;
    if (!database || !this.hasPendingDocumentIndex(database)) return true;
    const indexer = this.ensureFtsIndexer();
    if (!indexer) return false;
    return indexer.drain(timeoutMs);
  }

  private async db(): Promise<DatabaseSync> {
    // Private modes are applied once when the database file and WAL/SHM sidecars
    // are created, so steady-state commits skip per-commit chmod round trips.
    if (this.database) return this.database;
    // Concurrent cold opens would each build a handle and race the schema;
    // share a single in-flight open instead.
    this.opening ??= this.openDatabase();
    try {
      return await this.opening;
    } finally {
      this.opening = undefined;
    }
  }

  private async openDatabase(): Promise<DatabaseSync> {
    const generation = this.openGeneration;
    const root = await this.options.root();
    await mkdir(root, { recursive: true, mode: 0o700 });
    await chmod(root, 0o700);
    const file = path.join(root, "memory-v1.sqlite");
    const handle = await open(file, "a", 0o600);
    await handle.close();
    await chmod(file, 0o600);
    const database = new DatabaseSync(file);
    const configuredBusyTimeout = this.options.busyTimeoutMs;
    const busyTimeoutMs =
      configuredBusyTimeout !== undefined &&
      Number.isSafeInteger(configuredBusyTimeout) &&
      configuredBusyTimeout >= 0
        ? configuredBusyTimeout
        : DEFAULT_BUSY_TIMEOUT_MS;
    // Wait for a concurrent opener before the first write (auto_vacuum on a new file).
    database.exec(`PRAGMA busy_timeout = ${busyTimeoutMs};`);
    initializeSqliteReclamation(database);
    database.exec(`
      PRAGMA foreign_keys = ON;
      PRAGMA journal_mode = WAL;
      PRAGMA synchronous = NORMAL;
      CREATE TABLE IF NOT EXISTS memory_facts (
        id TEXT PRIMARY KEY,
        scope_kind TEXT NOT NULL CHECK (scope_kind IN ('bot', 'workspace')),
        scope_id TEXT NOT NULL,
        normalized_text TEXT NOT NULL,
        provenance_kind TEXT NOT NULL CHECK (provenance_kind IN ('user_edit', 'chat_message')),
        source_id TEXT,
        source_chat_id TEXT,
        source_message_id TEXT,
        source_turn_id TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        confidence REAL NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
        expires_at INTEGER,
        review_state TEXT NOT NULL CHECK (review_state = 'approved'),
        state TEXT NOT NULL CHECK (state IN ('active', 'superseded')),
        supersedes_id TEXT REFERENCES memory_facts(id),
        always_on INTEGER NOT NULL CHECK (always_on IN (0, 1)),
        archived_at INTEGER,
        last_used_at INTEGER,
        CHECK (
          (provenance_kind = 'user_edit' AND source_id IS NOT NULL AND source_chat_id IS NULL AND source_message_id IS NULL)
          OR
          (provenance_kind = 'chat_message' AND source_id IS NULL AND source_chat_id IS NOT NULL AND source_message_id IS NOT NULL)
        )
      );
      CREATE UNIQUE INDEX IF NOT EXISTS memory_active_text
        ON memory_facts(scope_kind, scope_id, normalized_text) WHERE state = 'active';
      CREATE INDEX IF NOT EXISTS memory_scope_state
        ON memory_facts(scope_kind, scope_id, state, always_on, updated_at);
      CREATE INDEX IF NOT EXISTS memory_facts_source_chat
        ON memory_facts(source_chat_id, provenance_kind);
      CREATE INDEX IF NOT EXISTS memory_facts_supersedes
        ON memory_facts(supersedes_id);
      CREATE VIRTUAL TABLE IF NOT EXISTS memory_facts_fts USING fts5(
        normalized_text,
        content='memory_facts',
        content_rowid='rowid',
        tokenize='unicode61 remove_diacritics 2'
      );
      CREATE TRIGGER IF NOT EXISTS memory_facts_ai AFTER INSERT ON memory_facts BEGIN
        INSERT INTO memory_facts_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
      END;
      CREATE TRIGGER IF NOT EXISTS memory_facts_ad AFTER DELETE ON memory_facts BEGIN
        INSERT INTO memory_facts_fts(memory_facts_fts, rowid, normalized_text)
          VALUES ('delete', old.rowid, old.normalized_text);
      END;
      CREATE TRIGGER IF NOT EXISTS memory_facts_au AFTER UPDATE OF normalized_text ON memory_facts BEGIN
        INSERT INTO memory_facts_fts(memory_facts_fts, rowid, normalized_text)
          VALUES ('delete', old.rowid, old.normalized_text);
        INSERT INTO memory_facts_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
      END;
      CREATE TABLE IF NOT EXISTS memory_documents (
        id TEXT PRIMARY KEY,
        scope_kind TEXT NOT NULL CHECK (scope_kind IN ('bot', 'workspace')),
        scope_id TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('transcript', 'artifact')),
        normalized_text TEXT NOT NULL,
        source_chat_id TEXT NOT NULL,
        source_id TEXT NOT NULL,
        updated_at INTEGER NOT NULL
      );
      CREATE INDEX IF NOT EXISTS memory_documents_scope
        ON memory_documents(scope_kind, scope_id, source_chat_id, updated_at);
      CREATE INDEX IF NOT EXISTS memory_documents_source_chat
        ON memory_documents(source_chat_id);
      CREATE VIRTUAL TABLE IF NOT EXISTS memory_documents_fts USING fts5(
        normalized_text,
        content='memory_documents',
        content_rowid='rowid',
        tokenize='unicode61 remove_diacritics 2'
      );
      DROP TRIGGER IF EXISTS memory_documents_ai;
      DROP TRIGGER IF EXISTS memory_documents_ad;
      CREATE TABLE IF NOT EXISTS memory_documents_fts_queue (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        op TEXT NOT NULL CHECK (op IN ('insert', 'delete')),
        doc_rowid INTEGER NOT NULL,
        normalized_text TEXT NOT NULL
      );
      CREATE TRIGGER IF NOT EXISTS memory_documents_fts_queue_ai AFTER INSERT ON memory_documents BEGIN
        INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
          VALUES ('insert', new.rowid, new.normalized_text);
      END;
      CREATE TRIGGER IF NOT EXISTS memory_documents_fts_queue_ad AFTER DELETE ON memory_documents BEGIN
        INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
          VALUES ('delete', old.rowid, old.normalized_text);
      END;
      CREATE TRIGGER IF NOT EXISTS memory_documents_fts_queue_au AFTER UPDATE OF normalized_text ON memory_documents BEGIN
        INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
          VALUES ('delete', old.rowid, old.normalized_text);
        INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
          VALUES ('insert', new.rowid, new.normalized_text);
      END;
    `);
    const factColumns = new Set(
      (
        database.prepare("PRAGMA table_info(memory_facts)").all() as Array<{
          name: string;
        }>
      ).map(({ name }) => name),
    );
    for (const [column, definition] of [
      ["source_turn_id", "TEXT"],
      ["archived_at", "INTEGER"],
      ["last_used_at", "INTEGER"],
    ] as const) {
      if (!factColumns.has(column)) {
        try {
          database.exec(`ALTER TABLE memory_facts ADD COLUMN ${column} ${definition}`);
        } catch (error) {
          // A concurrently opening surface may have just added it.
          if (!/duplicate column/iu.test(error instanceof Error ? error.message : "")) throw error;
        }
      }
    }
    this.databaseFile = file;
    this.securedPaths.clear();
    this.repairPrivateModes();
    try {
      await this.applyMigrations(database);
      purgeLegacyBotRows(database);
      reclaimSqlitePages(database);
      // Sidecar -wal and -shm files may be created during schema initialization.
      this.repairPrivateModes();
    } catch (error) {
      // Don't cache an unmigrated handle — the next db() call must retry.
      database.close();
      this.securedPaths.clear();
      this.databaseFile = undefined;
      throw error;
    }
    // A close() that ran during the open must not leave a resurrected handle.
    if (generation !== this.openGeneration) {
      database.close();
      this.securedPaths.clear();
      this.databaseFile = undefined;
      throw new Error("The memory store was closed while it was opening.");
    }
    this.database = database;
    if (this.hasPendingDocumentIndex(database)) {
      this.nudgeDocumentIndexer();
    }
    return database;
  }

  /**
   * Copies rows out of legacy databases and remaps historical scope ids into
   * the shared workspace scopes. Marker rows make every step one-time (or
   * once-per-file-fingerprint for imports, which re-run if a downgraded
   * surface writes to its old location again).
   */
  private async applyMigrations(database: DatabaseSync): Promise<void> {
    database.exec(`
      CREATE TABLE IF NOT EXISTS memory_migrations (
        key TEXT PRIMARY KEY,
        applied_at INTEGER NOT NULL
      );
    `);
    const marker = database.prepare("SELECT 1 FROM memory_migrations WHERE key = ?");
    const mark = database.prepare(
      "INSERT OR IGNORE INTO memory_migrations (key, applied_at) VALUES (?, ?)",
    );
    const imports = (await this.options.imports?.()) ?? [];
    const aliases = (await this.options.scopeAliases?.()) ?? [];
    if (imports.length === 0 && aliases.length === 0) return;
    // FK is toggled outside the transaction (it is a no-op inside one): alias
    // copies may insert a row whose supersedes_id is copied later in the pass.
    database.exec("PRAGMA foreign_keys = OFF");
    database.exec("BEGIN IMMEDIATE");
    try {
      for (const source of imports) {
        await this.importLegacyDatabase(database, source, marker, mark);
      }
      for (const { from, to } of aliases) {
        const key = `alias:${from.kind}:${from.id}->${to.id}`;
        if (marker.get(key)) continue;
        validateScope(from);
        validateScope(to);
        // A cross-kind alias is meaningless — the copy selects the source
        // row's own scope_kind, so copying workspace rows under a bot id
        // would corrupt scoping. Skip it rather than poison the store.
        if (to.kind !== from.kind) {
          mark.run(key, this.now());
          continue;
        }
        // Copied rows need derived ids — `id` is globally unique across
        // scopes, and supersedes_id is remapped to the same derived form so
        // the supersession chain stays inside the new scope. The ':'-joined
        // shape stays inside SAFE_ID and the 160-char bound so remove() keeps
        // accepting the copies.
        database
          .prepare(`
          INSERT OR IGNORE INTO memory_facts (
            id, scope_kind, scope_id, normalized_text, provenance_kind,
            source_id, source_chat_id, source_message_id, source_turn_id,
            created_at, updated_at, confidence, expires_at, review_state,
            state, supersedes_id, always_on, archived_at, last_used_at
          )
          SELECT substr(id, 1, 128) || ':' || substr(?, 1, 31), scope_kind, ?, normalized_text, provenance_kind,
            source_id, source_chat_id, source_message_id, source_turn_id,
            created_at, updated_at, confidence, expires_at, review_state,
            state,
            CASE WHEN supersedes_id IS NULL THEN NULL ELSE substr(supersedes_id, 1, 128) || ':' || substr(?, 1, 31) END,
            always_on, archived_at, last_used_at
          FROM memory_facts WHERE scope_kind = ? AND scope_id = ?
        `)
          .run(to.id, to.id, to.id, from.kind, from.id);
        database
          .prepare(`
          INSERT OR IGNORE INTO memory_documents (
            id, scope_kind, scope_id, kind, normalized_text,
            source_chat_id, source_id, updated_at
          )
          SELECT substr(id, 1, 128) || ':' || substr(?, 1, 31), scope_kind, ?, kind, normalized_text,
            source_chat_id, source_id, updated_at
          FROM memory_documents WHERE scope_kind = ? AND scope_id = ?
        `)
          .run(to.id, to.id, from.kind, from.id);
        mark.run(key, this.now());
      }
      database.exec("COMMIT");
    } catch (error) {
      database.exec("ROLLBACK");
      throw error;
    } finally {
      database.exec("PRAGMA foreign_keys = ON");
    }
  }

  /**
   * Imports one legacy database scope-by-scope. Markers are keyed by
   * (fingerprint, source scope, destination scope): a scope later remapped to
   * a new workspace (e.g. the folder is registered after first import) gets a
   * fresh import with derived ids, while already-imported rows are never
   * re-copied. Rows failing validation are skipped so one bad legacy row can
   * never poison the shared store.
   */
  private async importLegacyDatabase(
    database: DatabaseSync,
    source: MemoryImportSource,
    marker: { get(key: string): unknown },
    mark: { run(key: string, at: number): unknown },
  ): Promise<void> {
    const sourceFile = path.resolve(source.file);
    if (sourceFile === this.databaseFile) return;
    try {
      if (this.databaseFile && realpathSync(sourceFile) === realpathSync(this.databaseFile)) return;
    } catch {
      /* one side missing or unresolvable — the resolved-path check above stands */
    }
    const info = await stat(sourceFile).catch(() => undefined);
    if (!info?.isFile()) return;
    const fingerprint = `${sourceFile}:${info.size}:${Math.trunc(info.mtimeMs)}`;
    const remap = source.scopeIds ?? {};
    let legacy: DatabaseSync;
    try {
      legacy = new DatabaseSync(sourceFile);
    } catch (error) {
      // stderr (not console): this module also loads in the Electron main
      // process, which bans console, and in the CLI under strip-types.
      process.stderr.write(
        `[memory] Could not open legacy memory database ${sourceFile}: ${error instanceof Error ? error.message : error}\n`,
      );
      return;
    }
    try {
      // A downgraded surface may hold this file without a busy timeout.
      legacy.exec("PRAGMA busy_timeout = 2000");
      const tables = new Set(
        (
          legacy.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all() as Array<{
            name: string;
          }>
        ).map(({ name }) => name),
      );
      if (!tables.has("memory_facts") && !tables.has("memory_documents")) return;
      const factColumns = tables.has("memory_facts")
        ? new Set(
            (
              legacy.prepare("PRAGMA table_info(memory_facts)").all() as Array<{ name: string }>
            ).map(({ name }) => name),
          )
        : new Set<string>();
      const turnColumn = factColumns.has("source_turn_id")
        ? "source_turn_id"
        : "NULL AS source_turn_id";
      const archivedColumn = factColumns.has("archived_at") ? "archived_at" : "NULL AS archived_at";
      const lastUsedColumn = factColumns.has("last_used_at")
        ? "last_used_at"
        : "NULL AS last_used_at";
      const factRows = tables.has("memory_facts")
        ? (legacy
            .prepare(`
            SELECT id, scope_kind, scope_id, normalized_text, provenance_kind,
              source_id, source_chat_id, source_message_id, ${turnColumn},
              created_at, updated_at, confidence, expires_at, review_state,
              state, supersedes_id, always_on, ${archivedColumn}, ${lastUsedColumn}
            FROM memory_facts
          `)
            .all() as unknown as FactRow[])
        : [];
      const documentRows = tables.has("memory_documents")
        ? (legacy
            .prepare(`
            SELECT id, scope_kind, scope_id, kind, normalized_text,
              source_chat_id, source_id, updated_at
            FROM memory_documents
          `)
            .all() as unknown as Array<{
            id: string;
            scope_kind: string;
            scope_id: string;
            kind: "transcript" | "artifact";
            normalized_text: string;
            source_chat_id: string;
            source_id: string;
            updated_at: number;
          }>)
        : [];
      const sourceScopes = new Set<string>();

      for (const row of factRows) sourceScopes.add(`${row.scope_kind}:${row.scope_id}`);
      for (const row of documentRows) sourceScopes.add(`${row.scope_kind}:${row.scope_id}`);
      const insertFact = database.prepare(`
        INSERT OR IGNORE INTO memory_facts (
          id, scope_kind, scope_id, normalized_text, provenance_kind,
          source_id, source_chat_id, source_message_id, source_turn_id,
          created_at, updated_at, confidence, expires_at, review_state,
          state, supersedes_id, always_on, archived_at, last_used_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      `);
      const insertDocument = database.prepare(`
        INSERT OR IGNORE INTO memory_documents (
          id, scope_kind, scope_id, kind, normalized_text,
          source_chat_id, source_id, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
      `);
      for (const scopeKey of sourceScopes) {
        const separator = scopeKey.indexOf(":");
        const kind = scopeKey.slice(0, separator) as MemoryScope["kind"];
        const sourceId = scopeKey.slice(separator + 1);
        // Legacy Bot rows are never imported: Bot memory lives in its own files now.
        if (kind !== "workspace") continue;
        const destinationId = remap[sourceId] ?? sourceId;
        if (!SAFE_ID.test(destinationId)) continue;
        // Keyed by destination so a scope first imported unmapped can be
        // re-imported under its canonical scope once it becomes known.
        const key = `import:${fingerprint}:${kind}:${sourceId}->${destinationId}`;
        if (marker.get(key)) continue;
        const remapped = destinationId !== sourceId;
        const deriveId = (id: string): string =>
          `${id.slice(0, 128)}:${destinationId.slice(0, 31)}`;
        let skipped = 0;
        let deduped = 0;
        for (const row of factRows) {
          if (row.scope_kind !== kind || row.scope_id !== sourceId) continue;
          try {
            // Imported rows must satisfy the same invariants as put(): the id
            // stays removable and the text stays safe to inject into prompts.
            if (!SAFE_ID.test(row.id)) throw new Error("bad id");
            const text = normalizeMemoryText(row.normalized_text);
            const id = remapped ? deriveId(row.id) : row.id;
            const supersedesId =
              row.supersedes_id && remapped ? deriveId(row.supersedes_id) : row.supersedes_id;
            const outcome = insertFact.run(
              id,
              kind,
              destinationId,
              text,
              row.provenance_kind,
              row.source_id,
              row.source_chat_id,
              row.source_message_id,
              row.source_turn_id,
              row.created_at,
              row.updated_at,
              row.confidence,
              row.expires_at,
              row.review_state,
              row.state,
              supersedesId,
              row.always_on,
              row.archived_at,
              row.last_used_at,
            );
            if (outcome.changes === 0) deduped += 1;
          } catch {
            skipped += 1;
          }
        }
        for (const row of documentRows) {
          if (row.scope_kind !== kind || row.scope_id !== sourceId) continue;
          try {
            if (!SAFE_ID.test(row.id)) throw new Error("bad id");
            const text = normalizeMemoryText(row.normalized_text);
            const outcome = insertDocument.run(
              remapped ? deriveId(row.id) : row.id,
              kind,
              destinationId,
              row.kind,
              text,
              row.source_chat_id,
              row.source_id,
              row.updated_at,
            );
            if (outcome.changes === 0) deduped += 1;
          } catch {
            skipped += 1;
          }
        }
        if (skipped > 0 || deduped > 0) {
          process.stderr.write(
            `[memory] Importing ${scopeKey} from ${sourceFile}: skipped ${skipped} invalid row(s), ${deduped} already present.\n`,
          );
        }
        mark.run(key, this.now());
      }
    } catch (error) {
      // A locked (SQLITE_BUSY) or corrupt legacy file must degrade to a skipped
      // source, not abort the whole store open — it self-heals next open.
      process.stderr.write(
        `[memory] Could not import legacy memory database ${sourceFile}: ${error instanceof Error ? error.message : error}\n`,
      );
    } finally {
      legacy.close();
    }
  }

  /** Reuse one compiled statement per query text on this handle. */
  private statement(database: DatabaseSync, sql: string): StatementSync {
    let cache = this.statements.get(database);
    if (!cache) {
      cache = new Map();
      this.statements.set(database, cache);
    }
    let statement = cache.get(sql);
    if (!statement) {
      statement = database.prepare(sql);
      cache.set(sql, statement);
    }
    return statement;
  }

  private repairPrivateModes(): void {
    if (!this.databaseFile) return;
    for (const file of [
      this.databaseFile,
      `${this.databaseFile}-wal`,
      `${this.databaseFile}-shm`,
    ]) {
      if (this.securedPaths.has(file)) continue;
      try {
        chmodSync(file, 0o600);
        this.securedPaths.add(file);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    }
  }

  private countActiveUnarchivedFacts(
    database: DatabaseSync,
    scope: MemoryScope,
    now: number,
    excludeId?: string,
  ): number {
    const row = this.statement(
      database,
      `
      SELECT count(*) AS count FROM memory_facts
      WHERE scope_kind = ? AND scope_id = ? AND state = 'active'
        AND archived_at IS NULL
        AND (expires_at IS NULL OR expires_at > ?)
        AND (? IS NULL OR id <> ?)
    `,
    ).get(scope.kind, scope.id, now, excludeId ?? null, excludeId ?? null) as {
      count: number;
    };
    return Number(row.count);
  }

  private countActiveAlwaysOnFacts(
    database: DatabaseSync,
    scope: MemoryScope,
    now: number,
    excludeId?: string,
  ): number {
    const row = this.statement(
      database,
      `
      SELECT count(*) AS count FROM memory_facts
      WHERE scope_kind = ? AND scope_id = ? AND state = 'active' AND always_on = 1
        AND archived_at IS NULL
        AND (expires_at IS NULL OR expires_at > ?)
        AND (? IS NULL OR id <> ?)
    `,
    ).get(scope.kind, scope.id, now, excludeId ?? null, excludeId ?? null) as {
      count: number;
    };
    return Number(row.count);
  }

  /**
   * Archives up to `limit` least-recently-used eligible automatic facts inside
   * the caller's `BEGIN IMMEDIATE` transaction. Protected rows (`always_on = 1`
   * or `provenance_kind = 'user_edit'`) and `excludeIds` are never archived.
   */
  private archiveLeastRecentlyUsedFacts(
    database: DatabaseSync,
    scope: MemoryScope,
    now: number,
    limit: number,
    excludeIds: readonly string[] = [],
  ): number {
    if (limit <= 0) return 0;
    const exclusionClause =
      excludeIds.length > 0 ? ` AND id NOT IN (${excludeIds.map(() => "?").join(", ")})` : "";
    const candidates = this.statement(
      database,
      `
      SELECT id FROM memory_facts
      WHERE scope_kind = ? AND scope_id = ? AND state = 'active'
        AND archived_at IS NULL
        AND (expires_at IS NULL OR expires_at > ?)
        AND always_on = 0
        AND provenance_kind <> 'user_edit'${exclusionClause}
      ORDER BY COALESCE(last_used_at, updated_at) ASC, updated_at ASC, id ASC
      LIMIT ?
    `,
    ).all(scope.kind, scope.id, now, ...excludeIds, limit) as Array<{ id: string }>;
    if (candidates.length === 0) return 0;
    const archiveOne = this.statement(
      database,
      `
      UPDATE memory_facts SET archived_at = ?
      WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active' AND archived_at IS NULL
    `,
    );
    let archived = 0;
    for (const candidate of candidates) {
      archived += Number(archiveOne.run(now, candidate.id, scope.kind, scope.id).changes);
    }
    return archived;
  }

  async put(input: MemoryFactInput): Promise<MemoryFact> {
    const database = await this.db();
    const scope = validateScope(input.scope);
    const text = normalizeMemoryText(input.text);
    const provenance = validateProvenance(input.provenance);
    const confidence = input.confidence ?? 1;
    if (!Number.isFinite(confidence) || confidence < 0 || confidence > 1) {
      throw new Error("Memory confidence must be between 0 and 1.");
    }
    const supersedesId =
      input.supersedesId === undefined ? undefined : safeId(input.supersedesId, "superseded fact");
    const id = safeId(input.id ?? `memory-${randomUUID()}`, "fact ID");
    let savedId = id;
    // All conflict/capacity reads run under the write transaction so two
    // concurrent surfaces cannot both pass the gates.
    database.exec("BEGIN IMMEDIATE");
    try {
      // Lock acquisition may wait for another writer. Use the admitted time
      // consistently for expiry, capacity, retirement, and the new record.
      const now = this.now();
      if (
        input.expiresAt !== undefined &&
        (!Number.isSafeInteger(input.expiresAt) || input.expiresAt <= now)
      ) {
        throw new Error("Memory expiry must be a future millisecond timestamp.");
      }
      const prior = supersedesId
        ? (this.statement(
            database,
            `
            SELECT * FROM memory_facts WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
          `,
          ).get(supersedesId, scope.kind, scope.id) as unknown as FactRow | undefined)
        : undefined;
      if (supersedesId && !prior) {
        throw new Error("The superseded memory fact is unavailable in this scope.");
      }
      const existing = this.statement(
        database,
        `
        SELECT * FROM memory_facts
        WHERE scope_kind = ? AND scope_id = ? AND normalized_text = ? AND state = 'active'
      `,
      ).get(scope.kind, scope.id, text) as unknown as FactRow | undefined;
      const existingExpired =
        existing !== undefined && existing.expires_at !== null && existing.expires_at <= now;
      if (existing && !existingExpired && !supersedesId) {
        if (existing.archived_at === null) {
          database.exec("COMMIT");
          return factFromRow(existing);
        }
        const nextAlwaysOn = input.alwaysOn ? 1 : existing.always_on;
        if (nextAlwaysOn === 1) {
          if (this.countActiveAlwaysOnFacts(database, scope, now) >= MAX_ALWAYS_ON) {
            throw new Error("This memory scope already has the maximum always-on facts.");
          }
        }
        const activeCount = this.countActiveUnarchivedFacts(database, scope, now);
        const needed = activeCount - MAX_SCOPE_FACTS + 1;
        if (needed > 0) {
          const archived = this.archiveLeastRecentlyUsedFacts(database, scope, now, needed);
          if (archived < needed) {
            throw new Error(
              "This memory scope is full. Remove some saved facts before adding more.",
            );
          }
        }
        const nextExpiresAt = input.expiresAt !== undefined ? input.expiresAt : existing.expires_at;
        if (provenance.kind === "user_edit" && existing.provenance_kind !== "user_edit") {
          this.statement(
            database,
            `
            UPDATE memory_facts
            SET archived_at = NULL, last_used_at = ?, updated_at = ?, always_on = ?, expires_at = ?,
              provenance_kind = 'user_edit', source_id = ?, source_chat_id = NULL,
              source_message_id = NULL, source_turn_id = NULL
            WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
          `,
          ).run(
            now,
            now,
            nextAlwaysOn,
            nextExpiresAt,
            provenance.sourceId,
            existing.id,
            scope.kind,
            scope.id,
          );
        } else {
          this.statement(
            database,
            `
            UPDATE memory_facts
            SET archived_at = NULL, last_used_at = ?, updated_at = ?, always_on = ?, expires_at = ?
            WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
          `,
          ).run(now, now, nextAlwaysOn, nextExpiresAt, existing.id, scope.kind, scope.id);
        }
        savedId = existing.id;
        database.exec("COMMIT");
      } else {
        if (existing && !existingExpired && existing.id !== supersedesId) {
          throw new Error("The replacement duplicates another active fact in this scope.");
        }
        if (input.alwaysOn) {
          if (this.countActiveAlwaysOnFacts(database, scope, now, supersedesId) >= MAX_ALWAYS_ON) {
            throw new Error("This memory scope already has the maximum always-on facts.");
          }
        }
        const activeCount = this.countActiveUnarchivedFacts(database, scope, now, supersedesId);
        const needed = activeCount - MAX_SCOPE_FACTS + 1;
        if (needed > 0) {
          const archived = this.archiveLeastRecentlyUsedFacts(
            database,
            scope,
            now,
            needed,
            supersedesId ? [supersedesId] : [],
          );
          if (archived < needed) {
            throw new Error(
              "This memory scope is full. Remove some saved facts before adding more.",
            );
          }
        }
        // Expired rows still occupy the active-text unique index. Keep their
        // history, but free the text atomically with the newly approved insert.
        if (existing && existingExpired) {
          this.statement(
            database,
            `
            UPDATE memory_facts SET state = 'superseded', updated_at = ?
            WHERE id = ? AND scope_kind = ? AND scope_id = ? AND normalized_text = ?
              AND state = 'active' AND expires_at <= ?
          `,
          ).run(now, existing.id, scope.kind, scope.id, text, now);
        }
        if (supersedesId) {
          this.statement(
            database,
            "UPDATE memory_facts SET state = 'superseded', updated_at = ? WHERE id = ?",
          ).run(now, supersedesId);
        }
        this.statement(
          database,
          `
          INSERT INTO memory_facts (
            id, scope_kind, scope_id, normalized_text, provenance_kind,
            source_id, source_chat_id, source_message_id, source_turn_id, created_at, updated_at,
            confidence, expires_at, review_state, state, supersedes_id, always_on
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'approved', 'active', ?, ?)
        `,
        ).run(
          id,
          scope.kind,
          scope.id,
          text,
          provenance.kind === "user_edit" ? "user_edit" : "chat_message",
          provenance.kind === "user_edit" ? provenance.sourceId : null,
          provenance.kind === "user_edit" ? null : provenance.chatId,
          provenance.kind === "chat_message"
            ? provenance.messageId
            : provenance.kind === "model_proposal"
              ? provenance.anchorMessageId
              : null,
          provenance.kind === "model_proposal" ? provenance.turnId : null,
          now,
          now,
          confidence,
          input.expiresAt ?? null,
          supersedesId ?? null,
          input.alwaysOn ? 1 : 0,
        );
        database.exec("COMMIT");
      }
    } catch (error) {
      database.exec("ROLLBACK");
      throw error;
    }
    this.repairPrivateModes();
    return factFromRow(
      this.statement(database, "SELECT * FROM memory_facts WHERE id = ?").get(
        savedId,
      ) as unknown as FactRow,
    );
  }

  async alwaysOn(scope: MemoryScope, limit = 6): Promise<MemoryFact[]> {
    const database = await this.db();
    const valid = validateScope(scope);
    const now = this.now();
    const capped = Math.max(0, Math.min(MAX_ALWAYS_ON, Math.trunc(limit)));
    if (capped === 0) return [];
    const rows = this.statement(
      database,
      `
      SELECT * FROM memory_facts
      WHERE scope_kind = ? AND scope_id = ? AND state = 'active' AND always_on = 1
        AND archived_at IS NULL
        AND (expires_at IS NULL OR expires_at > ?)
      ORDER BY updated_at DESC, id ASC LIMIT ?
    `,
    ).all(valid.kind, valid.id, now, capped) as unknown as FactRow[];
    if (rows.length > 0) {
      let began = false;
      try {
        database.exec("BEGIN IMMEDIATE");
        began = true;
        const usedAt = this.now();
        const touch = this.statement(
          database,
          `
          UPDATE memory_facts SET last_used_at = ?
          WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
        `,
        );
        for (const row of rows) {
          touch.run(usedAt, row.id, valid.kind, valid.id);
        }
        database.exec("COMMIT");
        began = false;
        this.repairPrivateModes();
      } catch (error) {
        if (began) {
          try {
            database.exec("ROLLBACK");
          } catch {
            // Ignore rollback error if transaction already ended.
          }
        }
        // Always-on reads must stay available in WAL mode even when another
        // process holds the shared store's write lock past busyTimeoutMs.
        if (!isSqliteBusyError(error)) throw error;
      }
    }
    return rows.map(factFromRow);
  }

  async search(scope: MemoryScope, query: string, limit = 8): Promise<MemorySearchResult[]> {
    const database = await this.db();
    const valid = validateScope(scope);
    const match = ftsQuery(query);
    if (!match) return [];
    const capped = Math.max(1, Math.min(8, Math.trunc(limit)));
    const rows = this.statement(
      database,
      `
      SELECT memory_facts.*, bm25(memory_facts_fts) AS rank
      FROM memory_facts_fts
      JOIN memory_facts ON memory_facts.rowid = memory_facts_fts.rowid
      WHERE memory_facts_fts MATCH ?
        AND memory_facts.scope_kind = ? AND memory_facts.scope_id = ?
        AND memory_facts.state = 'active'
        AND (memory_facts.expires_at IS NULL OR memory_facts.expires_at > ?)
      ORDER BY rank ASC, memory_facts.updated_at DESC, memory_facts.id ASC
      LIMIT ?
    `,
    ).all(match, valid.kind, valid.id, this.now(), capped) as unknown as Array<
      FactRow & { rank: number }
    >;
    if (rows.length === 0) return [];
    const currentArchivedAt = new Map<string, number | null>();
    let began = false;
    try {
      database.exec("BEGIN IMMEDIATE");
      began = true;
      const now = this.now();
      const currentState = this.statement(
        database,
        `
        SELECT archived_at, always_on FROM memory_facts
        WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
          AND (expires_at IS NULL OR expires_at > ?)
      `,
      );
      const liveMatchedIds: string[] = [];
      const toRestore: Array<{ id: string; alwaysOn: boolean }> = [];
      for (const row of rows) {
        const live = currentState.get(row.id, valid.kind, valid.id, now) as
          | { archived_at: number | null; always_on: number }
          | undefined;
        if (!live) continue;
        liveMatchedIds.push(row.id);
        currentArchivedAt.set(row.id, live.archived_at);
        if (live.archived_at !== null) {
          toRestore.push({ id: row.id, alwaysOn: live.always_on === 1 });
        }
      }
      const restoredIds = new Set<string>();
      if (toRestore.length > 0) {
        let activeAlwaysOn = toRestore.some((item) => item.alwaysOn)
          ? this.countActiveAlwaysOnFacts(database, valid, now)
          : 0;
        const eligibleRestoreIds: string[] = [];
        for (const item of toRestore) {
          if (item.alwaysOn) {
            if (activeAlwaysOn >= MAX_ALWAYS_ON) continue;
            activeAlwaysOn += 1;
          }
          eligibleRestoreIds.push(item.id);
        }
        if (eligibleRestoreIds.length > 0) {
          const activeCount = this.countActiveUnarchivedFacts(database, valid, now);
          const excess = Math.max(0, activeCount + eligibleRestoreIds.length - MAX_SCOPE_FACTS);
          const archivedCount =
            excess > 0
              ? this.archiveLeastRecentlyUsedFacts(database, valid, now, excess, liveMatchedIds)
              : 0;
          const availableSlots = Math.max(0, MAX_SCOPE_FACTS - (activeCount - archivedCount));
          const restoreOne = this.statement(
            database,
            `
            UPDATE memory_facts SET archived_at = NULL, last_used_at = ?
            WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
          `,
          );
          for (const id of eligibleRestoreIds.slice(0, availableSlots)) {
            restoreOne.run(now, id, valid.kind, valid.id);
            restoredIds.add(id);
            currentArchivedAt.set(id, null);
          }
        }
      }
      const touch = this.statement(
        database,
        `
        UPDATE memory_facts SET last_used_at = ?
        WHERE id = ? AND scope_kind = ? AND scope_id = ? AND state = 'active'
      `,
      );
      for (const id of liveMatchedIds) {
        if (!restoredIds.has(id)) {
          touch.run(now, id, valid.kind, valid.id);
        }
      }
      database.exec("COMMIT");
      began = false;
      this.repairPrivateModes();
    } catch (error) {
      if (began) {
        try {
          database.exec("ROLLBACK");
        } catch {
          // Ignore rollback error if transaction already ended.
        }
      }
      // Recall reads must stay available in WAL mode even when another
      // process holds the shared store's write lock past busyTimeoutMs.
      if (!isSqliteBusyError(error)) throw error;
    }
    return rows.map((row) => ({
      ...factFromRow(
        currentArchivedAt.has(row.id)
          ? { ...row, archived_at: currentArchivedAt.get(row.id)! }
          : row,
      ),
      citation: `memory:${row.id}`,
      rank: row.rank,
    }));
  }

  async replaceChatMetadata(
    scope: MemoryScope,
    chatId: string,
    documents: readonly MemoryMetadataInput[],
  ): Promise<MemoryIndexResult> {
    const database = await this.db();
    const valid = validateScope(scope);
    const sourceChatId = safeId(chatId, "source chat");
    let chatPrepared = this.preparedDocuments.get(sourceChatId);
    if (chatPrepared) {
      this.preparedDocuments.delete(sourceChatId);
    } else {
      chatPrepared = new Map();
    }
    this.preparedDocuments.set(sourceChatId, chatPrepared);
    while (this.preparedDocuments.size > MAX_PREPARED_CHAT_CACHES) {
      const oldestChatId = this.preparedDocuments.keys().next().value;
      if (oldestChatId === undefined) break;
      this.preparedDocuments.delete(oldestChatId);
    }
    const prepared: Array<{
      id: string;
      kind: "transcript" | "artifact";
      text: string;
      sourceId: string;
      createdAt?: number;
    }> = [];
    const startIndex = Math.max(0, documents.length - MAX_CHAT_DOCUMENTS);
    for (let index = startIndex; index < documents.length; index += 1) {
      const document = documents[index]!;
      if (
        document.chatId !== sourceChatId ||
        (document.kind !== "transcript" && document.kind !== "artifact")
      ) {
        continue;
      }
      if (
        document.createdAt !== undefined &&
        (!Number.isSafeInteger(document.createdAt) || document.createdAt < 0)
      ) {
        continue;
      }
      const cached = chatPrepared.get(document.id);
      if (
        cached !== undefined &&
        cached.kind === document.kind &&
        cached.sourceId === document.sourceId &&
        cached.rawText === document.text
      ) {
        if (cached.item !== null) {
          if (cached.createdAt === document.createdAt) {
            prepared.push(cached.item);
          } else {
            const updatedItem = {
              id: cached.item.id,
              kind: cached.item.kind,
              text: cached.item.text,
              sourceId: cached.item.sourceId,
              createdAt: document.createdAt,
            };
            cached.createdAt = document.createdAt;
            cached.item = updatedItem;
            prepared.push(updatedItem);
          }
        }
        continue;
      }
      try {
        const id = safeId(document.id, "document ID");
        const sourceId = safeId(document.sourceId, "document source");
        const text = normalizeMemoryText(document.text);
        const item = {
          id,
          kind: document.kind,
          text,
          sourceId,
          createdAt: document.createdAt,
        };
        chatPrepared.set(id, {
          kind: document.kind,
          sourceId,
          rawText: document.text,
          createdAt: document.createdAt,
          item,
        });
        prepared.push(item);
      } catch {
        // Secret-like, internal, oversized, or malformed source material is not indexed.
        if (
          SAFE_ID.test(document.id) &&
          SAFE_ID.test(document.sourceId) &&
          document.text.length <= MAX_FACT_CHARS * 4
        ) {
          chatPrepared.set(document.id, {
            kind: document.kind,
            sourceId: document.sourceId,
            rawText: document.text,
            createdAt: document.createdAt,
            item: null,
          });
        }
      }
    }
    if (chatPrepared.size > MAX_CHAT_DOCUMENTS + 64) {
      const liveIds = new Set<string>();
      for (let index = startIndex; index < documents.length; index += 1) {
        liveIds.add(documents[index]!.id);
      }
      for (const id of chatPrepared.keys()) {
        if (!liveIds.has(id)) chatPrepared.delete(id);
      }
    }
    const cacheKey = `${valid.kind}\0${valid.id}\0${sourceChatId}`;
    database.exec("BEGIN IMMEDIATE");
    let evicted = 0;
    let atCapacity = false;
    let mutated = false;
    try {
      const now = this.now();
      const seqRow = this.statement(
        database,
        "SELECT seq FROM sqlite_sequence WHERE name = 'memory_documents_fts_queue'",
      ).get() as { seq: number } | undefined;
      const docSeq = Number(seqRow?.seq ?? 0);
      if (this.cachedDocSeq !== docSeq) {
        this.chatDocumentCache.clear();
        this.cachedDocSeq = docSeq;
      }
      let storedById = this.chatDocumentCache.get(cacheKey);
      if (!storedById) {
        const storedRows = this.statement(
          database,
          `
          SELECT id, kind, normalized_text, source_id, updated_at
          FROM memory_documents
          WHERE scope_kind = ? AND scope_id = ? AND source_chat_id = ?
        `,
        ).all(valid.kind, valid.id, sourceChatId) as Array<{
          id: string;
          kind: "transcript" | "artifact";
          normalized_text: string;
          source_id: string;
          updated_at: number;
        }>;
        storedById = new Map();
        for (let index = 0; index < storedRows.length; index += 1) {
          const row = storedRows[index]!;
          storedById.set(row.id, row);
        }
      }
      const seenIds = new Set<string>();
      let unchangedCount = 0;
      const toDeleteIds: string[] = [];
      const toInsert: Array<{
        id: string;
        kind: "transcript" | "artifact";
        text: string;
        sourceId: string;
        updatedAt: number;
      }> = [];
      for (const document of prepared) {
        const previous = storedById.get(document.id);
        const updatedAt = Math.min(now, document.createdAt ?? now, previous?.updated_at ?? now);
        if (seenIds.has(document.id)) {
          toInsert.push({
            id: document.id,
            kind: document.kind,
            text: document.text,
            sourceId: document.sourceId,
            updatedAt,
          });
          continue;
        }
        seenIds.add(document.id);
        if (
          previous !== undefined &&
          previous.kind === document.kind &&
          previous.normalized_text === document.text &&
          previous.source_id === document.sourceId &&
          previous.updated_at === updatedAt
        ) {
          unchangedCount += 1;
          continue;
        }
        if (previous !== undefined) {
          toDeleteIds.push(document.id);
        }
        toInsert.push({
          id: document.id,
          kind: document.kind,
          text: document.text,
          sourceId: document.sourceId,
          updatedAt,
        });
      }
      for (const id of storedById.keys()) {
        if (!seenIds.has(id)) {
          toDeleteIds.push(id);
        }
      }
      // Scoped delete: legacy-scope copies of this chat's documents (imported
      // for downgrade compatibility) must not be wiped by a new-scope write.
      // Modified rows are deleted and re-inserted so FTS5 insert/delete triggers run.
      if (toDeleteIds.length > 0) {
        const deleteOne = this.statement(
          database,
          "DELETE FROM memory_documents WHERE id = ? AND scope_kind = ? AND scope_id = ? AND source_chat_id = ?",
        );
        for (const id of toDeleteIds) {
          if (Number(deleteOne.run(id, valid.kind, valid.id, sourceChatId).changes) > 0) {
            mutated = true;
          }
        }
      }
      const existing = this.statement(
        database,
        `
        SELECT count(*) AS count FROM memory_documents WHERE scope_kind = ? AND scope_id = ?
      `,
      ).get(valid.kind, valid.id) as { count: number };
      const otherChatsCount = Math.max(0, Number(existing.count) - unchangedCount);
      const excess = Math.max(0, otherChatsCount + prepared.length - MAX_SCOPE_DOCUMENTS);
      if (excess > 0) {
        evicted = Number(
          this.statement(
            database,
            `
          DELETE FROM memory_documents WHERE rowid IN (
            SELECT rowid FROM memory_documents
            WHERE scope_kind = ? AND scope_id = ? AND source_chat_id <> ?
            ORDER BY updated_at ASC, source_chat_id ASC, id ASC LIMIT ?
          )
        `,
          ).run(valid.kind, valid.id, sourceChatId, excess).changes,
        );
        if (evicted > 0) mutated = true;
      }
      atCapacity = otherChatsCount - evicted + prepared.length >= MAX_SCOPE_DOCUMENTS;
      if (toInsert.length > 0) {
        const insert = this.statement(
          database,
          `
          INSERT INTO memory_documents (
            id, scope_kind, scope_id, kind, normalized_text, source_chat_id, source_id, updated_at
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        `,
        );
        for (const document of toInsert) {
          insert.run(
            document.id,
            valid.kind,
            valid.id,
            document.kind,
            document.text,
            sourceChatId,
            document.sourceId,
            document.updatedAt,
          );
          mutated = true;
        }
      }
      if (mutated) {
        const afterSeqRow = this.statement(
          database,
          "SELECT seq FROM sqlite_sequence WHERE name = 'memory_documents_fts_queue'",
        ).get() as { seq: number } | undefined;
        this.cachedDocSeq = Number(afterSeqRow?.seq ?? docSeq);
      }
      database.exec("COMMIT");
      for (let index = 0; index < toDeleteIds.length; index += 1) {
        storedById.delete(toDeleteIds[index]!);
      }
      for (let index = 0; index < toInsert.length; index += 1) {
        const document = toInsert[index]!;
        storedById.set(document.id, {
          id: document.id,
          kind: document.kind,
          normalized_text: document.text,
          source_id: document.sourceId,
          updated_at: document.updatedAt,
        });
      }
      if (evicted > 0) {
        this.chatDocumentCache.clear();
      } else {
        this.chatDocumentCache.delete(cacheKey);
      }
      this.chatDocumentCache.set(cacheKey, storedById);
      while (this.chatDocumentCache.size > MAX_PREPARED_CHAT_CACHES) {
        const oldestKey = this.chatDocumentCache.keys().next().value;
        if (oldestKey === undefined) break;
        this.chatDocumentCache.delete(oldestKey);
      }
    } catch (error) {
      database.exec("ROLLBACK");
      this.chatDocumentCache.delete(cacheKey);
      throw error;
    }
    if (mutated) {
      this.repairPrivateModes();
      this.nudgeDocumentIndexer();
    }
    return {
      accepted: prepared.length,
      rejected: documents.length - prepared.length,
      evicted,
      atCapacity,
    };
  }

  async recall(scope: MemoryScope, query: string, limit = 8): Promise<MemoryRecallResult[]> {
    const database = await this.db();
    const valid = validateScope(scope);
    const match = ftsQuery(query);
    if (!match) return [];
    const capped = Math.max(1, Math.min(8, Math.trunc(limit)));
    const facts = await this.search(valid, query, capped);
    if (facts.length >= capped) {
      return facts.map(({ text, citation, rank }) => ({ kind: "fact", text, citation, rank }));
    }
    if (this.hasPendingDocumentIndex(database)) {
      await this.waitForDocumentIndexDrain(this.recallDrainTimeoutMs());
    }
    const rows = this.statement(
      database,
      `
      SELECT memory_documents.*, bm25(memory_documents_fts) AS rank
      FROM memory_documents_fts
      JOIN memory_documents ON memory_documents.rowid = memory_documents_fts.rowid
      WHERE memory_documents_fts MATCH ?
        AND memory_documents.scope_kind = ? AND memory_documents.scope_id = ?
      ORDER BY rank ASC, memory_documents.updated_at DESC, memory_documents.id ASC
      LIMIT ?
    `,
    ).all(match, valid.kind, valid.id, capped - facts.length) as unknown as Array<{
      kind: "transcript" | "artifact";
      normalized_text: string;
      source_chat_id: string;
      source_id: string;
      rank: number;
    }>;
    return [
      ...facts.map(({ text, citation, rank }) => ({ kind: "fact" as const, text, citation, rank })),
      ...rows.map((row) => ({
        kind: row.kind,
        text: row.normalized_text,
        citation: `${row.kind}:${row.source_chat_id}/${row.source_id}`,
        rank: row.rank,
      })),
    ];
  }

  async list(scope: MemoryScope): Promise<MemoryFact[]> {
    const database = await this.db();
    const valid = validateScope(scope);
    return (
      this.statement(
        database,
        `
      SELECT * FROM memory_facts WHERE scope_kind = ? AND scope_id = ?
      ORDER BY state ASC, updated_at DESC, id ASC
    `,
      ).all(valid.kind, valid.id) as unknown as FactRow[]
    ).map(factFromRow);
  }

  async remove(scope: MemoryScope, id: string): Promise<boolean> {
    const database = await this.db();
    const valid = validateScope(scope);
    const factId = safeId(id, "fact ID");
    database.exec("BEGIN IMMEDIATE");
    let removed = false;
    try {
      this.statement(
        database,
        `
        UPDATE memory_facts SET supersedes_id = NULL
        WHERE supersedes_id IN (
          SELECT id FROM memory_facts WHERE id = ? AND scope_kind = ? AND scope_id = ?
        )
      `,
      ).run(factId, valid.kind, valid.id);
      const result = this.statement(
        database,
        "DELETE FROM memory_facts WHERE id = ? AND scope_kind = ? AND scope_id = ?",
      ).run(factId, valid.kind, valid.id);
      removed = Number(result.changes) === 1;
      database.exec("COMMIT");
    } catch (error) {
      database.exec("ROLLBACK");
      throw error;
    }
    this.repairPrivateModes();
    return removed;
  }

  /**
   * Drop a chat's transcript and artifact index but keep the facts it saved:
   * a chat moving out of a project leaves what it learned there with the
   * project, and its history is indexed again where it runs next.
   */
  async deleteSourceChatDocuments(chatId: string): Promise<void> {
    const database = await this.db();
    const sourceChatId = safeId(chatId, "source chat");
    const result = this.statement(
      database,
      "DELETE FROM memory_documents WHERE source_chat_id = ?",
    ).run(sourceChatId);
    this.preparedDocuments.delete(sourceChatId);
    this.chatDocumentCache.clear();
    this.repairPrivateModes();
    if (Number(result.changes) > 0) {
      this.nudgeDocumentIndexer();
    }
  }

  /**
   * Delete the facts and index a chat left behind. With `scope`, only that
   * scope's: a chat that has run in several workspaces keeps what it saved
   * in the others.
   */
  async deleteSourceChat(chatId: string, scope?: MemoryScope): Promise<number> {
    const database = await this.db();
    const sourceChatId = safeId(chatId, "source chat");
    const valid = scope ? validateScope(scope) : undefined;
    const inScope = valid ? " AND scope_kind = ? AND scope_id = ?" : "";
    const scopeArgs = valid ? [valid.kind, valid.id] : [];
    database.exec("BEGIN IMMEDIATE");
    let removed = 0;
    let removedDocuments = 0;
    try {
      this.statement(
        database,
        `
        UPDATE memory_facts SET supersedes_id = NULL
        WHERE supersedes_id IN (
          SELECT id FROM memory_facts WHERE provenance_kind = 'chat_message' AND source_chat_id = ?${inScope}
        )
      `,
      ).run(sourceChatId, ...scopeArgs);
      const facts = this.statement(
        database,
        `DELETE FROM memory_facts WHERE provenance_kind = 'chat_message' AND source_chat_id = ?${inScope}`,
      ).run(sourceChatId, ...scopeArgs);
      removed = Number(facts.changes);
      const docs = this.statement(
        database,
        `DELETE FROM memory_documents WHERE source_chat_id = ?${inScope}`,
      ).run(sourceChatId, ...scopeArgs);
      removedDocuments = Number(docs.changes);
      database.exec("COMMIT");
    } catch (error) {
      database.exec("ROLLBACK");
      throw error;
    }
    this.preparedDocuments.delete(sourceChatId);
    this.chatDocumentCache.clear();
    this.repairPrivateModes();
    if (removedDocuments > 0) {
      this.nudgeDocumentIndexer();
    }
    return removed;
  }

  /**
   * Move everything in one scope to another: a workspace whose missing folder
   * was replaced keeps its memory under the new folder's scope. A fact the
   * destination already holds, word for word, stays once (the destination's
   * copy). Returns the facts and documents moved.
   */
  async moveScope(
    from: MemoryScope,
    to: MemoryScope,
  ): Promise<{ facts: number; documents: number }> {
    const database = await this.db();
    const source = validateScope(from);
    const target = validateScope(to);
    if (source.kind !== target.kind)
      throw new Error("Memory can only move between scopes of one kind.");
    if (source.id === target.id) return { facts: 0, documents: 0 };
    database.exec("BEGIN IMMEDIATE");
    let moved = { facts: 0, documents: 0 };
    try {
      const now = this.now();
      // As in put(): an expired destination fact no longer counts, but it
      // still holds the active-text index. Retire it (keeping its history) so
      // the source's copy of that text moves in instead of being dropped.
      this.statement(
        database,
        `
        UPDATE memory_facts SET state = 'superseded', updated_at = ?
        WHERE scope_kind = ? AND scope_id = ? AND state = 'active'
          AND expires_at IS NOT NULL AND expires_at <= ?
          AND normalized_text IN (
            SELECT normalized_text FROM memory_facts
            WHERE scope_kind = ? AND scope_id = ? AND state = 'active'
          )
      `,
      ).run(now, target.kind, target.id, now, source.kind, source.id);
      // A text active in both scopes keeps the destination's live copy.
      const duplicates = `
        SELECT source.id FROM memory_facts AS source
        JOIN memory_facts AS target
          ON target.scope_kind = source.scope_kind AND target.scope_id = ?
          AND target.normalized_text = source.normalized_text AND target.state = 'active'
        WHERE source.scope_kind = ? AND source.scope_id = ? AND source.state = 'active'
      `;
      this.statement(
        database,
        `UPDATE memory_facts SET supersedes_id = NULL WHERE supersedes_id IN (${duplicates})`,
      ).run(target.id, source.kind, source.id);
      this.statement(database, `DELETE FROM memory_facts WHERE id IN (${duplicates})`).run(
        target.id,
        source.kind,
        source.id,
      );
      const facts = this.statement(
        database,
        "UPDATE memory_facts SET scope_id = ? WHERE scope_kind = ? AND scope_id = ?",
      ).run(target.id, source.kind, source.id);
      const documents = this.statement(
        database,
        "UPDATE memory_documents SET scope_id = ? WHERE scope_kind = ? AND scope_id = ?",
      ).run(target.id, source.kind, source.id);
      moved = { facts: Number(facts.changes), documents: Number(documents.changes) };
      database.exec("COMMIT");
    } catch (error) {
      database.exec("ROLLBACK");
      throw error;
    }
    this.preparedDocuments.clear();
    this.chatDocumentCache.clear();
    this.repairPrivateModes();
    return moved;
  }

  async close(): Promise<void> {
    this.openGeneration += 1;
    this.preparedDocuments.clear();
    this.chatDocumentCache.clear();
    this.cachedDocSeq = undefined;
    const indexer = this.ftsIndexer;
    this.ftsIndexer = undefined;
    if (indexer) {
      await indexer.close({ drainTimeoutMs: MEMORY_FTS_INDEXER_CLOSE_DRAIN_TIMEOUT_MS });
    }
    if (this.database) {
      try {
        this.database.exec("PRAGMA wal_checkpoint(PASSIVE)");
      } catch {
        // Best-effort passive checkpoint: a concurrent CLI handle must not block close.
      }
      reclaimSqlitePages(this.database);
    }
    this.database?.close();
    this.database = undefined;
    this.repairPrivateModes();
    this.securedPaths.clear();
    this.databaseFile = undefined;
  }
}
