import { isProtectedCredentialPath } from "../model-file-policy.js";
import { createHash, randomUUID } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import { promises as fs } from "node:fs";
import path from "node:path";
import { DataStore } from "../data-store.js";
import { isRecord } from "../../shared/guards.js";
import { assertArtifactFilePath } from "./file-policy.js";
import type { ChatUiVisualV1 } from "../../../renderer/shared/aiden-ui/types.js";
import {
  isWorkspaceArtifactId,
  isWorkspaceArtifactTitle,
  isWorkspaceArtifactWorkspaceId,
  parseWorkspaceArtifactSnapshotV1,
  parseWorkspaceArtifactV1,
  WORKSPACE_ARTIFACT_LIMITS,
  workspaceArtifactActionProblem,
  workspaceArtifactCommandsNeedApproval,
  type WorkspaceArtifactActionV1,
  type WorkspaceArtifactRefreshV1,
  type WorkspaceArtifactRevisionSummary,
  type WorkspaceArtifactSnapshotV1,
  type WorkspaceArtifactSourceResultV1,
  type WorkspaceArtifactSourceV1,
  type WorkspaceArtifactV1,
  type WorkspaceArtifactView,
} from "../../../renderer/shared/workspace-artifacts.js";

/**
 * Device-local storage for workspace artifacts: one definitions file and one
 * snapshot file per workspace under `<userData>/workspace-artifacts/`. Pages
 * change rarely; snapshots change on every refresh, so they are kept apart.
 */

export interface WorkspaceArtifactsDocument {
  version: 1;
  artifacts: WorkspaceArtifactV1[];
  /**
   * Entries this version cannot read (edited by hand, or written under looser
   * limits), kept verbatim rather than lost on the next write.
   */
  unreadable?: unknown[];
}

export interface WorkspaceArtifactSnapshotsDocument {
  version: 1;
  snapshots: Record<string, WorkspaceArtifactSnapshotV1>;
}

const ARTIFACTS_MAX_BYTES = 12 * 1024 * 1024;
const UNREADABLE_LIMIT = WORKSPACE_ARTIFACT_LIMITS.perWorkspace * 2;
const TITLE_RULE = `The artifact title must be 1–${WORKSPACE_ARTIFACT_LIMITS.titleChars} characters on one line.`;
const SNAPSHOTS_MAX_BYTES = 16 * 1024 * 1024;
const HISTORY_MAX_BYTES = 24 * 1024 * 1024;

/**
 * One earlier version of a page, as it was before an update replaced it. The
 * approval is deliberately not kept: a restore earns it again unless its
 * commands equal the ones currently approved.
 */
export interface WorkspaceArtifactRevisionV1 {
  revision: number;
  savedAt: number;
  description?: string;
  visual: ChatUiVisualV1;
  /** The markup this version was compiled from; absent for versions saved before it was kept. */
  markup?: string;
  /** Set when the markup was dropped to keep a file within its size; see `WorkspaceArtifactV1`. */
  markupDropped?: true;
  initialState?: Record<string, unknown>;
  sources: WorkspaceArtifactSourceV1[];
  actions: WorkspaceArtifactActionV1[];
  refresh: WorkspaceArtifactRefreshV1;
}

export interface WorkspaceArtifactHistoryDocument {
  version: 1;
  /** Earlier versions by artifact id, oldest first. */
  revisions: Record<string, WorkspaceArtifactRevisionV1[]>;
}

function emptyArtifacts(): WorkspaceArtifactsDocument {
  return { version: 1, artifacts: [] };
}

function emptySnapshots(): WorkspaceArtifactSnapshotsDocument {
  return { version: 1, snapshots: {} };
}

function emptyHistory(): WorkspaceArtifactHistoryDocument {
  return { version: 1, revisions: {} };
}

/**
 * Validates one stored earlier version with the same limits as a live page, by
 * reading it back as a full artifact. Anything that does not fit is dropped.
 */
function parseRevision(
  workspaceId: string,
  artifactId: string,
  value: unknown,
): WorkspaceArtifactRevisionV1 | undefined {
  if (!isRecord(value)) return undefined;
  const savedAt = value.savedAt;
  if (typeof savedAt !== "number" || !Number.isSafeInteger(savedAt) || savedAt < 0)
    return undefined;
  const artifact = parseWorkspaceArtifactV1({
    version: 1,
    id: artifactId,
    workspaceId,
    ...(value.description !== undefined ? { description: value.description } : {}),
    visual: value.visual,
    ...(value.markup !== undefined ? { markup: value.markup } : {}),
    ...(value.markupDropped !== undefined ? { markupDropped: value.markupDropped } : {}),
    ...(value.initialState !== undefined ? { initialState: value.initialState } : {}),
    sources: value.sources,
    actions: value.actions,
    refresh: value.refresh,
    revision: value.revision,
    createdAt: savedAt,
    updatedAt: savedAt,
  });
  if (!artifact) return undefined;
  return historyEntryOf(artifact, savedAt);
}

function historyEntryOf(
  artifact: WorkspaceArtifactV1,
  savedAt: number,
): WorkspaceArtifactRevisionV1 {
  return {
    revision: artifact.revision,
    savedAt,
    ...(artifact.description ? { description: artifact.description } : {}),
    visual: artifact.visual,
    ...(artifact.markup !== undefined ? { markup: artifact.markup } : {}),
    ...(artifact.markupDropped ? { markupDropped: true as const } : {}),
    ...(artifact.initialState ? { initialState: artifact.initialState } : {}),
    sources: artifact.sources,
    actions: artifact.actions,
    refresh: artifact.refresh,
  };
}

const jsonBytes = (value: unknown) => Buffer.byteLength(JSON.stringify(value), "utf8");

/**
 * Drops the markup of `entries`, in the order given, until `size` (the
 * file's compact JSON plus its trailing newline) fits `maxBytes`. Each one
 * keeps its page and is marked `markupDropped`. Returns the size left.
 */
function dropMarkupToFit(
  entries: Iterable<{ markup?: string; markupDropped?: true }>,
  size: number,
  maxBytes: number,
): number {
  for (const entry of entries) {
    if (size <= maxBytes) break;
    if (entry.markup === undefined) continue;
    const before = jsonBytes(entry);
    delete entry.markup;
    entry.markupDropped = true;
    size -= before - jsonBytes(entry);
  }
  return size;
}

/**
 * Keeps a workspace's pages within `maxBytes` by dropping markup, never a
 * page: other pages' first, least recently changed first, and `keepId`'s
 * (the page being saved) only when nothing else is left. Markup too large to
 * fit even then goes first, so other pages keep theirs. A file that is still
 * too large fails its write, as before.
 */
function fitPagesToBudget(
  draft: WorkspaceArtifactsDocument,
  keepId: string,
  maxBytes: number,
): void {
  const size = jsonBytes(draft) + 1;
  if (size <= maxBytes) return;
  const others = draft.artifacts
    .filter((artifact) => artifact.markup !== undefined && artifact.id !== keepId)
    .sort((a, b) => a.updatedAt - b.updatedAt);
  const saved = draft.artifacts.find(
    (artifact) => artifact.id === keepId && artifact.markup !== undefined,
  );
  // What dropping every other page's markup would save, near enough to decide the order.
  const othersMarkup = others.reduce((total, artifact) => total + jsonBytes(artifact.markup), 0);
  const order = saved
    ? size - othersMarkup > maxBytes
      ? [saved, ...others]
      : [...others, saved]
    : others;
  dropMarkupToFit(order, size, maxBytes);
}

/**
 * Keeps a workspace's pages within `maxBytes` for a change to `id` alone,
 * such as its saved state, by dropping only that page's markup: a small
 * change to one page never costs another page its markup. A file that is
 * still too large fails its write.
 */
function fitPageToBudget(draft: WorkspaceArtifactsDocument, id: string, maxBytes: number): void {
  const size = jsonBytes(draft) + 1;
  if (size <= maxBytes) return;
  dropMarkupToFit(
    draft.artifacts.filter((artifact) => artifact.id === id),
    size,
    maxBytes,
  );
}

export function normalizeWorkspaceArtifactHistoryDocument(workspaceId: string) {
  return (value: unknown): WorkspaceArtifactHistoryDocument => {
    if (!isRecord(value) || !isRecord(value.revisions)) return emptyHistory();
    const revisions: Record<string, WorkspaceArtifactRevisionV1[]> = {};
    for (const [id, entries] of Object.entries(value.revisions).slice(
      0,
      WORKSPACE_ARTIFACT_LIMITS.perWorkspace * 2,
    )) {
      if (!isWorkspaceArtifactId(id) || !Array.isArray(entries)) continue;
      const kept: WorkspaceArtifactRevisionV1[] = [];
      for (const entry of entries.slice(-WORKSPACE_ARTIFACT_LIMITS.history)) {
        const revision = parseRevision(workspaceId, id, entry);
        if (revision && !kept.some((other) => other.revision === revision.revision))
          kept.push(revision);
      }
      if (kept.length) revisions[id] = kept;
    }
    return { version: 1, revisions };
  };
}

/**
 * Fits the history document to `maxBytes`, so recording history never fails
 * a write for its size: first by dropping earlier versions' markup, oldest
 * first, then by dropping the oldest versions, across pages.
 */
function trimHistoryToFit(draft: WorkspaceArtifactHistoryDocument, maxBytes: number): void {
  const bytes = jsonBytes;
  // Measured once; each removal subtracts exactly what it takes out of the
  // compact JSON. The +1 is the trailing newline the store writes.
  let size = bytes(draft) + 1;
  if (size <= maxBytes) return;
  // Markup goes before any version does, oldest first: an earlier version
  // without its markup can still be restored, and then sent whole to change.
  const byAge = Object.values(draft.revisions)
    .flat()
    .sort((a, b) => a.savedAt - b.savedAt);
  size = dropMarkupToFit(byAge, size, maxBytes);
  while (size > maxBytes) {
    let oldest: { id: string; savedAt: number } | undefined;
    for (const [id, entries] of Object.entries(draft.revisions)) {
      const first = entries[0];
      if (first && (!oldest || first.savedAt < oldest.savedAt))
        oldest = { id, savedAt: first.savedAt };
    }
    if (!oldest) return;
    const entries = draft.revisions[oldest.id]!;
    // The entry, plus the comma that separated it from the next one.
    size -= bytes(entries.shift()) + (entries.length > 0 ? 1 : 0);
    if (entries.length === 0) {
      const keys = Object.keys(draft.revisions).length;
      // `"id":[]`, plus its separating comma when other pages remain.
      size -= bytes(oldest.id) + 3 + (keys > 1 ? 1 : 0);
      delete draft.revisions[oldest.id];
    }
  }
}

export function normalizeWorkspaceArtifactsDocument(workspaceId: string) {
  return (value: unknown): WorkspaceArtifactsDocument => {
    if (!isRecord(value) || !Array.isArray(value.artifacts)) return emptyArtifacts();
    const seen = new Set<string>();
    const artifacts: WorkspaceArtifactV1[] = [];
    const unreadable: unknown[] = [];
    // Entries set aside earlier are read again, so a page a looser reader
    // (a newer release, or a rule that keeps rather than drops) can read comes back.
    const earlier = Array.isArray(value.unreadable)
      ? value.unreadable.slice(0, UNREADABLE_LIMIT)
      : [];
    const entries = [...value.artifacts, ...earlier];
    for (const [index, entry] of entries.entries()) {
      const setAside = index >= value.artifacts.length;
      const artifact = parseWorkspaceArtifactV1(entry);
      // A second copy of a live page is dropped, unless it was already set aside: that stays as it was.
      if (artifact && seen.has(artifact.id) && !setAside) continue;
      if (
        !artifact ||
        seen.has(artifact.id) ||
        artifact.workspaceId !== workspaceId ||
        artifacts.length >= WORKSPACE_ARTIFACT_LIMITS.perWorkspace
      ) {
        if (unreadable.length < UNREADABLE_LIMIT) unreadable.push(entry);
        continue;
      }
      seen.add(artifact.id);
      artifacts.push(artifact);
    }
    return { version: 1, artifacts, ...(unreadable.length ? { unreadable } : {}) };
  };
}

export function normalizeWorkspaceArtifactSnapshotsDocument(
  value: unknown,
): WorkspaceArtifactSnapshotsDocument {
  if (!isRecord(value) || !isRecord(value.snapshots)) return emptySnapshots();
  const snapshots: Record<string, WorkspaceArtifactSnapshotV1> = {};
  for (const [id, entry] of Object.entries(value.snapshots).slice(
    0,
    WORKSPACE_ARTIFACT_LIMITS.perWorkspace * 2,
  )) {
    if (!isWorkspaceArtifactId(id)) continue;
    const snapshot = parseWorkspaceArtifactSnapshotV1(entry);
    if (snapshot) snapshots[id] = snapshot;
  }
  return { version: 1, snapshots };
}

/**
 * What an approval covers: every command the artifact can run, exactly as
 * written, and which buttons are turned off (the card shows them as never
 * running). A rule change that turns a button off or back on changes the
 * digest, so the page asks once more: failing safe, since the person never
 * allowed a button that was off to run. `isTurnedOff` is the current rules
 * unless given; a page with no turned-off button digests as its commands
 * alone, so a rule change that leaves every button as it was keeps the
 * approval.
 */
export function workspaceArtifactDigest(
  sources: readonly WorkspaceArtifactSourceV1[],
  actions: readonly WorkspaceArtifactActionV1[],
  isTurnedOff: (action: WorkspaceArtifactActionV1) => boolean = (action) =>
    workspaceArtifactActionProblem(action) !== undefined,
): string {
  const covered = actions.map((action) =>
    isTurnedOff(action) ? { ...action, turnedOff: true } : action,
  );
  return createHash("sha256")
    .update(JSON.stringify({ sources, actions: covered }))
    .digest("hex");
}

export interface WorkspaceArtifactContent {
  title: string;
  description?: string;
  /** Compiled page; its id and title are replaced by the store. */
  visual: ChatUiVisualV1;
  /**
   * The markup `visual` was compiled from, kept so the page can be read back
   * and edited. Left out, the page keeps none.
   */
  markup?: string;
  /** Without `markup`: the version this content comes from had its markup dropped for size. */
  markupDropped?: true;
  /** The state the markup declared; `saveState` never changes it. */
  initialState?: Record<string, unknown>;
  sources: WorkspaceArtifactSourceV1[];
  actions: WorkspaceArtifactActionV1[];
  refresh: WorkspaceArtifactRefreshV1;
}

export interface WorkspaceArtifactWriteOptions {
  /**
   * The command digest an approval card the person allowed showed. It
   * approves the save only when it equals the digest of the commands saved,
   * checked inside the write.
   */
  approvedDigest?: string;
  chatId?: string;
  /**
   * Create only: a title another page here already has becomes the first free
   * "Title (2)", "Title (3)"… instead of failing, as an import needs.
   */
  uniqueTitle?: boolean;
  /**
   * Update only: the version this caller saved earlier in the same agent
   * turn. Replacing that version keeps no history entry for it, so one turn's
   * saves are a single undo step back to the page before the turn. A version
   * renamed since (same revision, other title) is the person's, and is kept.
   */
  fold?: { revision: number; title: string };
  /**
   * Update only: the title and description of the page the caller built this
   * content from. If another save or a rename changed either after that read
   * and the content keeps the old value, the page keeps the newer one; a value
   * of the content's own still wins.
   */
  base?: { title: string; description?: string };
  /**
   * Update and restore: told, under the store's lock, the revision the write
   * found the page at, so a caller can tell a write that made a new revision
   * from one that found the page already matching and made none.
   */
  onFound?: (revision: number) => void;
}

/** `title`, or the first "Title (n)" no page in `taken` has, within the title limit. */
export function freeWorkspaceArtifactTitle(title: string, taken: ReadonlySet<string>): string {
  if (!taken.has(title)) return title;
  for (let index = 2; index <= taken.size + 1; index += 1) {
    const suffix = ` (${index})`;
    let base = Array.from(title);
    while (base.join("").length + suffix.length > WORKSPACE_ARTIFACT_LIMITS.titleChars)
      base = base.slice(0, -1);
    const candidate = `${base.join("").trimEnd()}${suffix}`;
    if (!taken.has(candidate)) return candidate;
  }
  // Unreachable: n titles always leave one of n + 1 candidates free.
  throw new Error(`An artifact named "${title}" already exists here.`);
}

/** JSON with object keys sorted, so equal values compare equal whatever their key order. */
function canonicalJson(value: unknown): string {
  return JSON.stringify(value, (_key, entry: unknown) =>
    entry && typeof entry === "object" && !Array.isArray(entry)
      ? Object.fromEntries(
          Object.entries(entry as Record<string, unknown>).sort(([a], [b]) =>
            a < b ? -1 : a > b ? 1 : 0,
          ),
        )
      : entry,
  );
}

/**
 * Whether saving `content` over `previous` would change nothing the page shows
 * or runs. The live state the person changed since is not part of the page:
 * an identical re-save keeps it rather than resetting it.
 */
function sameArtifactContent(
  previous: WorkspaceArtifactV1,
  content: WorkspaceArtifactContent,
): boolean {
  const page = (visual: ChatUiVisualV1) => {
    const { id: _id, title: _title, state: _state, ...rest } = visual;
    return rest;
  };
  const shape = (value: {
    title: string;
    description?: string;
    visual: ChatUiVisualV1;
    initialState?: Record<string, unknown>;
    sources: unknown;
    actions: unknown;
    refresh: unknown;
  }) =>
    canonicalJson({
      title: value.title,
      description: value.description ?? null,
      visual: page(value.visual),
      initialState: value.initialState ?? null,
      sources: value.sources,
      actions: value.actions,
      refresh: value.refresh,
    });
  return shape({ ...previous, title: previous.visual.title }) === shape(content);
}

/** Thrown inside a history write whose workspace was removed, so nothing is written. */
class HistoryDetachedError extends Error {}

export interface WorkspaceArtifactStoreOptions {
  /** Directory holding the per-workspace files; defaults to `<userData>/workspace-artifacts`. */
  root?: () => string;
  now?: () => number;
  newId?: () => string;
  /** Size cap of one workspace's history file; the oldest versions' markup goes first, then the versions. */
  historyMaxBytes?: number;
  /** Size cap of one workspace's pages file; the least recently changed pages' markup goes first. */
  artifactsMaxBytes?: number;
  /**
   * Reports a failure to record an earlier version. The page itself is saved
   * by then, so the update still succeeds.
   */
  onHistoryError?: (error: unknown) => void;
  /** Metadata-only canonical policy check. Transient IO failures retain an already validated cache. */
  fileSourceAllowed?: (workspaceId: string, file: string) => Promise<boolean>;
}

/**
 * Every write path (Aiden's saves, restores and imports) refuses file sources
 * that name credential paths, so none can be stored to be read later.
 */
function assertNoCredentialFiles(content: Pick<WorkspaceArtifactContent, "sources">): void {
  for (const source of content.sources)
    if (source.kind === "file") assertArtifactFilePath(source.file);
}

function requireWorkspaceId(value: string): string {
  if (!isWorkspaceArtifactWorkspaceId(value))
    throw new Error("The workspace identifier is invalid.");
  return value;
}

function requireArtifactId(value: string): string {
  if (!isWorkspaceArtifactId(value)) throw new Error("The artifact identifier is invalid.");
  return value;
}

function notFound(): never {
  throw new Error("That artifact no longer exists in this workspace.");
}

function sameSourcePayloads(
  left: Record<string, WorkspaceArtifactSourceResultV1>,
  right: Record<string, WorkspaceArtifactSourceResultV1>,
): boolean {
  const leftKeys = Object.keys(left);
  const rightKeys = Object.keys(right);
  if (leftKeys.length !== rightKeys.length) return false;
  for (const key of leftKeys) {
    const a = left[key];
    const b = right[key];
    if (!a || !b) return false;
    const { at: _aAt, ...aRest } = a;
    const { at: _bAt, ...bRest } = b;
    if (!isDeepStrictEqual(aRest, bRest)) return false;
  }
  return true;
}

export class WorkspaceArtifactStore {
  private readonly artifactStores = new Map<string, DataStore<WorkspaceArtifactsDocument>>();
  private readonly snapshotStores = new Map<
    string,
    DataStore<WorkspaceArtifactSnapshotsDocument>
  >();
  private readonly historyStores = new Map<string, DataStore<WorkspaceArtifactHistoryDocument>>();
  private readonly ephemeralSnapshotTimestamps = new Map<
    string,
    { revision: number; refreshedAt: number; sourceAt: Record<string, number> }
  >();
  private readonly root: () => string;
  private readonly now: () => number;
  private readonly newId: () => string;
  private readonly historyMaxBytes: number;
  private readonly artifactsMaxBytes: number;
  private readonly onHistoryError: (error: unknown) => void;

  constructor(private readonly options: WorkspaceArtifactStoreOptions = {}) {
    this.root =
      options.root ??
      (() => {
        throw new Error("WorkspaceArtifactStore needs a root directory.");
      });
    this.now = options.now ?? Date.now;
    this.newId = options.newId ?? randomUUID;
    this.historyMaxBytes = options.historyMaxBytes ?? HISTORY_MAX_BYTES;
    this.artifactsMaxBytes = options.artifactsMaxBytes ?? ARTIFACTS_MAX_BYTES;
    // The Electron binding (main.ts) logs it; stores built without one (tests) ignore it.
    this.onHistoryError = options.onHistoryError ?? (() => undefined);
  }

  private artifacts(workspaceId: string): DataStore<WorkspaceArtifactsDocument> {
    const id = requireWorkspaceId(workspaceId);
    let store = this.artifactStores.get(id);
    if (!store) {
      store = new DataStore<WorkspaceArtifactsDocument>(`${id}.json`, emptyArtifacts(), this.root, {
        maxBytes: this.artifactsMaxBytes,
        fileMode: 0o600,
        compact: true,
        normalize: normalizeWorkspaceArtifactsDocument(id),
      });
      this.artifactStores.set(id, store);
    }
    return store;
  }

  private snapshots(workspaceId: string): DataStore<WorkspaceArtifactSnapshotsDocument> {
    const id = requireWorkspaceId(workspaceId);
    let store = this.snapshotStores.get(id);
    if (!store) {
      // Snapshots are a regenerable cache: a bad file is replaced, not rescued,
      // and periodic refreshes do not need fsync barriers.
      store = new DataStore<WorkspaceArtifactSnapshotsDocument>(
        `${id}.snapshots.json`,
        emptySnapshots(),
        this.root,
        {
          maxBytes: SNAPSHOTS_MAX_BYTES,
          fileMode: 0o600,
          compact: true,
          preserveCorruptFile: false,
          fsync: false,
          normalize: normalizeWorkspaceArtifactSnapshotsDocument,
        },
      );
      this.snapshotStores.set(id, store);
    }
    return store;
  }

  private historyStore(workspaceId: string): DataStore<WorkspaceArtifactHistoryDocument> {
    const id = requireWorkspaceId(workspaceId);
    let store = this.historyStores.get(id);
    if (!store) {
      // History is a convenience: a bad file is replaced, not rescued.
      store = new DataStore<WorkspaceArtifactHistoryDocument>(
        `${id}.history.json`,
        emptyHistory(),
        this.root,
        {
          maxBytes: this.historyMaxBytes,
          fileMode: 0o600,
          compact: true,
          preserveCorruptFile: false,
          normalize: normalizeWorkspaceArtifactHistoryDocument(id),
        },
      );
      this.historyStores.set(id, store);
    }
    return store;
  }

  /** Writes one version into the page's history; a write that fails throws. */
  private async writeRevision(
    workspaceId: string,
    pages: DataStore<WorkspaceArtifactsDocument>,
    previous: WorkspaceArtifactV1,
  ): Promise<void> {
    const history = this.historyStore(workspaceId);
    await history.update(async (draft) => {
      // A workspace removed meanwhile must not get its history file back.
      if (
        this.artifactStores.get(workspaceId) !== pages ||
        this.historyStores.get(workspaceId) !== history
      ) {
        throw new HistoryDetachedError();
      }
      // Pages deleted meanwhile (their delete may have run first) keep no history.
      const live = new Set((await pages.load()).artifacts.map((artifact) => artifact.id));
      for (const id of Object.keys(draft.revisions)) {
        if (!live.has(id)) delete draft.revisions[id];
      }
      if (!live.has(previous.id)) return;
      const entries = (draft.revisions[previous.id] ?? []).filter(
        (entry) => entry.revision !== previous.revision,
      );
      entries.push(historyEntryOf(previous, this.now()));
      entries.sort((a, b) => a.revision - b.revision);
      draft.revisions[previous.id] = entries.slice(-WORKSPACE_ARTIFACT_LIMITS.history);
      trimHistoryToFit(draft, this.historyMaxBytes);
    });
  }

  /** Keeps the version an update replaced; never fails the update that called it. */
  private async recordRevision(
    workspaceId: string,
    pages: DataStore<WorkspaceArtifactsDocument>,
    previous: WorkspaceArtifactV1,
  ): Promise<void> {
    try {
      await this.writeRevision(workspaceId, pages, previous);
    } catch (error) {
      if (!(error instanceof HistoryDetachedError)) this.onHistoryError(error);
    }
  }

  /** The earlier versions kept for a page, newest first. */
  async history(
    workspaceId: string,
    artifactId: string,
  ): Promise<WorkspaceArtifactRevisionSummary[]> {
    const id = requireArtifactId(artifactId);
    const [view, { revisions }] = await Promise.all([
      this.get(workspaceId, id),
      this.historyStore(workspaceId).load(),
    ]);
    if (!view) notFound();
    return (revisions[id] ?? [])
      .map((entry) => ({
        revision: entry.revision,
        savedAt: entry.savedAt,
        title: entry.visual.title,
        needsApproval: workspaceArtifactCommandsNeedApproval(
          entry.sources,
          entry.actions,
          workspaceArtifactDigest(entry.sources, entry.actions),
          view.artifact.approvedDigest,
        ),
      }))
      .reverse();
  }

  /** Every page's kept revision numbers, newest first, for pages that have any. */
  async earlierRevisions(workspaceId: string): Promise<Record<string, number[]>> {
    const { revisions } = await this.historyStore(workspaceId).load();
    const result: Record<string, number[]> = {};
    for (const [id, entries] of Object.entries(revisions)) {
      if (entries.length) result[id] = entries.map((entry) => entry.revision).reverse();
    }
    return result;
  }

  /** One kept earlier version, or undefined once it has been dropped. */
  async revision(
    workspaceId: string,
    artifactId: string,
    revision: number,
  ): Promise<WorkspaceArtifactRevisionV1 | undefined> {
    const id = requireArtifactId(artifactId);
    const { revisions } = await this.historyStore(workspaceId).load();
    return revisions[id]?.find((entry) => entry.revision === revision);
  }

  /**
   * Brings back an earlier version as a new revision, through the same rules
   * as an update: the current version becomes undoable in turn, and an
   * approval carries over only for the exact commands already approved. The
   * page keeps its current name. The current version is written to history
   * before the page changes: a person restoring is relying on being able to
   * undo it, so a restore that can't keep that version doesn't happen.
   */
  async restore(
    workspaceId: string,
    artifactId: string,
    revision: number,
    options: WorkspaceArtifactWriteOptions = {},
  ): Promise<WorkspaceArtifactV1> {
    const id = requireArtifactId(artifactId);
    const entry = await this.revision(workspaceId, id, revision);
    if (!entry) throw new Error(`Revision ${revision} of this artifact is no longer kept.`);
    assertNoCredentialFiles(entry);
    const pages = this.artifacts(workspaceId);
    const current =
      (await pages.load()).artifacts.find((artifact) => artifact.id === id) ?? notFound();
    try {
      await this.writeRevision(workspaceId, pages, current);
    } catch (error) {
      if (error instanceof HistoryDetachedError) notFound();
      this.onHistoryError(error);
      throw new Error("Aiden could not keep the current version, so the page was not restored.");
    }
    // An update landing here is kept by replaceWith, which records whatever it replaces.
    return this.replaceWith(
      workspaceId,
      id,
      (previous) => ({
        title: previous.visual.title,
        ...(entry.description ? { description: entry.description } : {}),
        visual: entry.visual,
        ...(entry.markup !== undefined ? { markup: entry.markup } : {}),
        ...(entry.markupDropped ? { markupDropped: true as const } : {}),
        ...(entry.initialState ? { initialState: entry.initialState } : {}),
        sources: entry.sources,
        actions: entry.actions,
        refresh: entry.refresh,
      }),
      options,
    );
  }

  async list(workspaceId: string): Promise<WorkspaceArtifactView[]> {
    const [{ artifacts }, loaded] = await Promise.all([
      this.artifacts(workspaceId).load(),
      this.snapshots(workspaceId).load(),
    ]);
    const denied = new Map<string, Set<string>>();
    // Pages often read the same file, so each file's policy is asked once per listing; a throw keeps the cache.
    const policy = new Map<string, Promise<boolean | undefined>>();
    const fileSourceAllowed = this.options.fileSourceAllowed;
    const allowedByPolicy = (file: string): Promise<boolean | undefined> => {
      let answer = policy.get(file);
      if (!answer) {
        answer = fileSourceAllowed
          ? Promise.resolve()
              .then(() => fileSourceAllowed(workspaceId, file))
              .catch(() => undefined)
          : Promise.resolve(true);
        policy.set(file, answer);
      }
      return answer;
    };
    for (const artifact of artifacts) {
      const names = new Set<string>();
      for (const source of artifact.sources) {
        if (source.kind !== "file") continue;
        let allowed = !isProtectedCredentialPath(source.file, "file");
        // Missing or temporarily inaccessible ordinary files (a throw) retain their validated cache.
        if (allowed) allowed = (await allowedByPolicy(source.file)) ?? true;
        const snapshot = loaded.snapshots[artifact.id];
        const before = snapshot?.sources[source.name];
        if (
          before &&
          ((!allowed && (!before.policyDenied || before.dataJson !== undefined)) ||
            snapshot?.filePolicyVersion !== 1)
        )
          names.add(source.name);
      }
      const declared = new Set(artifact.sources.map((source) => source.name));
      for (const name of Object.keys(loaded.snapshots[artifact.id]?.sources ?? {}))
        if (!declared.has(name)) names.add(name);
      if (names.size) denied.set(artifact.id, names);
    }
    const snapshots = denied.size
      ? await this.snapshots(workspaceId).update((draft) => {
          for (const [id, names] of denied) {
            const snapshot = draft.snapshots[id];
            if (!snapshot) continue;
            const declared = new Set(
              artifacts
                .find((artifact) => artifact.id === id)
                ?.sources.map((source) => source.name),
            );
            for (const name of names) {
              if (!declared.has(name)) {
                delete snapshot.sources[name];
                continue;
              }
              const before = snapshot.sources[name];
              if (before)
                snapshot.sources[name] = {
                  status: "blocked",
                  at: before.at,
                  policyDenied: true,
                  error: "Cached file data must be refreshed under the credential policy.",
                };
            }
            snapshot.filePolicyVersion = 1;
          }
          return structuredClone(draft.snapshots);
        })
      : loaded.snapshots;
    for (const id of denied.keys()) {
      this.ephemeralSnapshotTimestamps.delete(`${workspaceId}\0${id}`);
    }
    return artifacts.map((artifact) => {
      const baseSnapshot = snapshots[artifact.id];
      const cached = this.ephemeralSnapshotTimestamps.get(`${workspaceId}\0${artifact.id}`);
      let snapshot = baseSnapshot;
      if (
        baseSnapshot &&
        cached &&
        baseSnapshot.filePolicyVersion === 1 &&
        baseSnapshot.revision === cached.revision
      ) {
        const sources: Record<string, WorkspaceArtifactSourceResultV1> = {};
        for (const [name, entry] of Object.entries(baseSnapshot.sources)) {
          const at = !entry.policyDenied ? cached.sourceAt[name] : undefined;
          sources[name] = at !== undefined ? { ...entry, at } : entry;
        }
        snapshot = {
          ...baseSnapshot,
          refreshedAt: cached.refreshedAt,
          sources,
        };
      }
      const digest = workspaceArtifactDigest(artifact.sources, artifact.actions);
      return snapshot ? { artifact, snapshot, digest } : { artifact, digest };
    });
  }

  async get(workspaceId: string, artifactId: string): Promise<WorkspaceArtifactView | undefined> {
    const id = requireArtifactId(artifactId);
    return (await this.list(workspaceId)).find((view) => view.artifact.id === id);
  }

  async create(
    workspaceId: string,
    content: WorkspaceArtifactContent,
    options: WorkspaceArtifactWriteOptions = {},
  ): Promise<WorkspaceArtifactV1> {
    if (!isWorkspaceArtifactTitle(content.title)) throw new Error(TITLE_RULE);
    assertNoCredentialFiles(content);
    return this.artifacts(workspaceId).update((draft) => {
      if (draft.artifacts.length >= WORKSPACE_ARTIFACT_LIMITS.perWorkspace) {
        throw new Error(
          `This workspace already has ${WORKSPACE_ARTIFACT_LIMITS.perWorkspace} artifacts. Update or delete one first.`,
        );
      }
      const title = options.uniqueTitle
        ? freeWorkspaceArtifactTitle(
            content.title,
            new Set(draft.artifacts.map((artifact) => artifact.visual.title)),
          )
        : content.title;
      const named = draft.artifacts.find((artifact) => artifact.visual.title === title);
      if (named) {
        throw new Error(
          `An artifact named "${title}" already exists here (id ${named.id}). Update it by that id instead.`,
        );
      }
      const id = requireArtifactId(this.newId());
      const now = this.now();
      const artifact: WorkspaceArtifactV1 = {
        version: 1,
        id,
        workspaceId,
        ...(content.description ? { description: content.description } : {}),
        visual: { ...content.visual, id, title },
        ...(content.markup !== undefined ? { markup: content.markup } : {}),
        ...(content.markup === undefined && content.markupDropped
          ? { markupDropped: true as const }
          : {}),
        ...(content.initialState ? { initialState: content.initialState } : {}),
        sources: content.sources,
        actions: content.actions,
        refresh: content.refresh,
        ...(options.approvedDigest !== undefined &&
        options.approvedDigest === workspaceArtifactDigest(content.sources, content.actions)
          ? { approvedDigest: options.approvedDigest }
          : {}),
        ...(options.chatId ? { createdByChatId: options.chatId } : {}),
        revision: 1,
        createdAt: now,
        updatedAt: now,
      };
      const checked = parseWorkspaceArtifactV1(artifact);
      if (!checked)
        throw new Error(
          "The artifact could not be saved because its page is too large or invalid.",
        );
      draft.artifacts.push(checked);
      fitPagesToBudget(draft, id, this.artifactsMaxBytes);
      return structuredClone(checked);
    });
  }

  /**
   * Replaces the page and everything it runs; a changed command needs a fresh
   * approval. Given a function, the content is built under the store's lock
   * from the page as it is then, so a save that landed since the caller read
   * it is not written over.
   */
  async replace(
    workspaceId: string,
    artifactId: string,
    content:
      | WorkspaceArtifactContent
      | ((current: WorkspaceArtifactV1) => WorkspaceArtifactContent),
    options: WorkspaceArtifactWriteOptions = {},
  ): Promise<WorkspaceArtifactV1> {
    return this.replaceWith(
      workspaceId,
      artifactId,
      typeof content === "function" ? content : () => content,
      options,
    );
  }

  /**
   * Replaces a page with content derived from its current version, then keeps
   * that version in the page's history.
   */
  private async replaceWith(
    workspaceId: string,
    artifactId: string,
    contentFor: (previous: WorkspaceArtifactV1) => WorkspaceArtifactContent,
    options: WorkspaceArtifactWriteOptions,
  ): Promise<WorkspaceArtifactV1> {
    const id = requireArtifactId(artifactId);
    const pages = this.artifacts(workspaceId);
    const { saved, replaced } = await pages.update((draft) => {
      const index = draft.artifacts.findIndex((artifact) => artifact.id === id);
      if (index < 0) notFound();
      const previous = draft.artifacts[index]!;
      const built = contentFor(previous);
      options.onFound?.(previous.revision);
      // Decided here, under the store's lock, so a rename or another chat's
      // description that landed while the caller prepared this save is never
      // written over by the value the caller read.
      const { base } = options;
      const content = { ...built };
      if (base && previous.visual.title !== base.title && built.title === base.title) {
        content.title = previous.visual.title;
      }
      if (
        base &&
        previous.description !== base.description &&
        built.description === base.description
      ) {
        if (previous.description) content.description = previous.description;
        else delete content.description;
      }
      if (!isWorkspaceArtifactTitle(content.title)) throw new Error(TITLE_RULE);
      assertNoCredentialFiles(content);
      const named = draft.artifacts.find(
        (artifact) => artifact.id !== id && artifact.visual.title === content.title,
      );
      if (named) {
        throw new Error(
          `Another artifact here (id ${named.id}) is already named "${content.title}"; pick another title.`,
        );
      }
      const digest = workspaceArtifactDigest(content.sources, content.actions);
      // Only a card that showed exactly these commands approves them;
      // otherwise an unchanged set keeps the approval it had.
      const approvedDigest =
        options.approvedDigest === digest || previous.approvedDigest === digest
          ? digest
          : undefined;
      // A save that changes nothing makes no version; it can only add the
      // approval the person just gave for these exact commands.
      if (sameArtifactContent(previous, content)) {
        if (approvedDigest) previous.approvedDigest = approvedDigest;
        // Markup that compiles to the same page (spacing, say) is kept as the
        // source to edit, without a version of its own.
        if (
          content.markup !== undefined &&
          content.markup.length <= WORKSPACE_ARTIFACT_LIMITS.markupChars
        ) {
          previous.markup = content.markup;
          delete previous.markupDropped;
        }
        fitPagesToBudget(draft, id, this.artifactsMaxBytes);
        return { saved: structuredClone(previous), replaced: undefined };
      }
      const next: WorkspaceArtifactV1 = {
        version: 1,
        id,
        workspaceId,
        ...(content.description ? { description: content.description } : {}),
        visual: { ...content.visual, id, title: content.title },
        ...(content.markup !== undefined ? { markup: content.markup } : {}),
        ...(content.markup === undefined && content.markupDropped
          ? { markupDropped: true as const }
          : {}),
        ...(content.initialState ? { initialState: content.initialState } : {}),
        sources: content.sources,
        actions: content.actions,
        refresh: content.refresh,
        ...(approvedDigest ? { approvedDigest } : {}),
        ...(previous.createdByChatId ? { createdByChatId: previous.createdByChatId } : {}),
        revision: previous.revision + 1,
        createdAt: previous.createdAt,
        updatedAt: this.now(),
      };
      const checked = parseWorkspaceArtifactV1(next);
      if (!checked)
        throw new Error(
          "The artifact could not be saved because its page is too large or invalid.",
        );
      draft.artifacts[index] = checked;
      fitPagesToBudget(draft, id, this.artifactsMaxBytes);
      // A version this turn already saved is not an undo step of its own.
      const folded =
        options.fold !== undefined &&
        options.fold.revision === previous.revision &&
        options.fold.title === previous.visual.title;
      return {
        saved: structuredClone(checked),
        replaced: folded ? undefined : structuredClone(previous),
      };
    });
    if (replaced) await this.recordRevision(workspaceId, pages, replaced);
    return saved;
  }

  async rename(
    workspaceId: string,
    artifactId: string,
    title: string,
  ): Promise<WorkspaceArtifactV1> {
    const id = requireArtifactId(artifactId);
    const trimmed = title.trim();
    if (!isWorkspaceArtifactTitle(trimmed)) throw new Error(TITLE_RULE);
    return this.artifacts(workspaceId).update((draft) => {
      const artifact = draft.artifacts.find((entry) => entry.id === id) ?? notFound();
      const named = draft.artifacts.find(
        (entry) => entry.id !== id && entry.visual.title === trimmed,
      );
      if (named) {
        throw new Error(
          `Another artifact here (id ${named.id}) is already named "${trimmed}"; pick another title.`,
        );
      }
      artifact.visual = { ...artifact.visual, title: trimmed };
      artifact.updatedAt = this.now();
      fitPagesToBudget(draft, id, this.artifactsMaxBytes);
      return artifact;
    });
  }

  /** Records the person's approval, but only for the exact commands they saw. */
  async approve(
    workspaceId: string,
    artifactId: string,
    digest: string,
  ): Promise<WorkspaceArtifactV1> {
    const id = requireArtifactId(artifactId);
    return this.artifacts(workspaceId).update((draft) => {
      const artifact = draft.artifacts.find((entry) => entry.id === id) ?? notFound();
      if (workspaceArtifactDigest(artifact.sources, artifact.actions) !== digest) {
        throw new Error("This artifact changed after you looked at it. Review its commands again.");
      }
      artifact.approvedDigest = digest;
      return artifact;
    });
  }

  /**
   * Saves the state of the revision the person was looking at. State from a
   * revision the page has since left is dropped: it belongs to a page that is
   * gone, and would otherwise overwrite the state a restore just brought back.
   */
  async saveState(
    workspaceId: string,
    artifactId: string,
    revision: number,
    state: Record<string, unknown>,
  ): Promise<void> {
    const id = requireArtifactId(artifactId);
    await this.artifacts(workspaceId).update((draft) => {
      const artifact = draft.artifacts.find((entry) => entry.id === id) ?? notFound();
      if (artifact.revision !== revision) return;
      const next = parseWorkspaceArtifactV1({ ...artifact, visual: { ...artifact.visual, state } });
      if (!next) throw new Error("The artifact's state is too large or uses a reserved key name.");
      artifact.visual = next.visual;
      fitPageToBudget(draft, id, this.artifactsMaxBytes);
    });
  }

  async delete(workspaceId: string, artifactId: string): Promise<boolean> {
    const id = requireArtifactId(artifactId);
    const removed = await this.artifacts(workspaceId).update((draft) => {
      const before = draft.artifacts.length;
      draft.artifacts = draft.artifacts.filter((artifact) => artifact.id !== id);
      return draft.artifacts.length !== before;
    });
    await this.snapshots(workspaceId).update((draft) => {
      delete draft.snapshots[id];
    });
    this.ephemeralSnapshotTimestamps.delete(`${workspaceId}\0${id}`);
    // History is a convenience: failing to forget it never fails the delete,
    // and a later history write prunes ids that are no longer pages.
    try {
      await this.historyStore(workspaceId).update((draft) => {
        delete draft.revisions[id];
      });
    } catch (error) {
      this.onHistoryError(error);
    }
    return removed;
  }

  /**
   * Merges one refresh into the saved snapshot. A failing source keeps its
   * last good data; sources the artifact no longer declares are dropped.
   */
  async saveSnapshot(
    workspaceId: string,
    artifact: Pick<WorkspaceArtifactV1, "id" | "revision" | "sources">,
    results: Record<string, WorkspaceArtifactSourceResultV1>,
  ): Promise<WorkspaceArtifactSnapshotV1> {
    const id = requireArtifactId(artifact.id);
    let skippedDiskWrite = false;
    const saved = await this.snapshots(workspaceId).update((draft) => {
      const previous = draft.snapshots[id];
      const sources: Record<string, WorkspaceArtifactSourceResultV1> = {};
      for (const source of artifact.sources) {
        const result = results[source.name];
        const before = previous?.sources[source.name];
        if (!result) {
          if (before) sources[source.name] = before;
          continue;
        }
        if (result.status === "ok") {
          sources[source.name] = result;
          continue;
        }
        sources[source.name] = {
          ...result,
          ...(before?.dataJson !== undefined &&
          result.dataJson === undefined &&
          !result.policyDenied
            ? { dataJson: before.dataJson }
            : {}),
        };
      }
      const snapshot: WorkspaceArtifactSnapshotV1 = {
        filePolicyVersion: 1,
        revision: artifact.revision,
        refreshedAt: this.now(),
        sources,
      };
      // Skip rewriting the whole snapshots cache when an auto-refresh returns
      // identical source payloads for the same artifact revision.
      if (
        previous &&
        previous.filePolicyVersion === 1 &&
        previous.revision === artifact.revision &&
        sameSourcePayloads(previous.sources, sources)
      ) {
        skippedDiskWrite = true;
        return snapshot;
      }
      skippedDiskWrite = false;
      draft.snapshots[id] = snapshot;
      return snapshot;
    });
    const cacheKey = `${workspaceId}\0${id}`;
    if (skippedDiskWrite) {
      const sourceAt: Record<string, number> = {};
      for (const [name, entry] of Object.entries(saved.sources)) {
        if (!entry.policyDenied) sourceAt[name] = entry.at;
      }
      this.ephemeralSnapshotTimestamps.set(cacheKey, {
        revision: saved.revision,
        refreshedAt: saved.refreshedAt,
        sourceAt,
      });
    } else {
      this.ephemeralSnapshotTimestamps.delete(cacheKey);
    }
    return saved;
  }

  /** Forgets every artifact of a workspace that no longer exists. */
  async removeWorkspace(workspaceId: string): Promise<void> {
    const id = requireWorkspaceId(workspaceId);
    const root = this.root();
    this.artifactStores.delete(id);
    this.snapshotStores.delete(id);
    for (const key of this.ephemeralSnapshotTimestamps.keys()) {
      if (key.startsWith(`${id}\0`)) this.ephemeralSnapshotTimestamps.delete(key);
    }
    const history = this.historyStores.get(id);
    this.historyStores.delete(id);
    // Waits out a history write already queued; queued ones see the store
    // detached and write nothing, so the file is not recreated after the rm.
    await history
      ?.update(() => {
        throw new HistoryDetachedError();
      })
      .catch(() => undefined);
    await Promise.all([
      fs.rm(path.join(root, `${id}.json`), { force: true }),
      fs.rm(path.join(root, `${id}.snapshots.json`), { force: true }),
      fs.rm(path.join(root, `${id}.history.json`), { force: true }),
    ]);
  }
}
