// Profile-Side Evidence-Backed Refinement Overlay Store (Track C, Slice C2).
//
// Stores active overlay and up to 10 revision snapshots under:
//   `<profileRoot>/subagent-refinements/<scopeKey>/<agentName>/{current.md,meta.json,revisions/<rev>.md}`
// with `0o600` files, `0o700` directories, atomic writes, `O_NOFOLLOW` reads,
// and fail-closed validation via `agent-refinement-validator.ts`.
// Base `.aiden/agents/*.md` and `~/.aiden/agents/*.md` files are NEVER modified.

import { randomBytes } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import type {
  SubagentRefinementRevisionView,
  SubagentRefinementView,
} from "../../../renderer/shared/subagent-agents.js";
import { writeFileAtomic } from "../durable-fs.js";
import { addProtectedAgentConfigRoots } from "../protected-agent-config-paths.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import {
  assertNoSymlinkSegments,
  assertValidSubagentMemoryKey,
  isPathInsideDir,
} from "./agent-memory-store.js";
import {
  MAX_SUBAGENT_REFINEMENT_BYTES,
  MAX_SUBAGENT_REFINEMENT_CHARS,
  sanitizeRefinementSummary,
  validateSubagentRefinementText,
} from "./agent-refinement-validator.js";
import { subagentRefinementsEnabled } from "./feature-flag.js";

export const SUBAGENT_REFINEMENTS_DIRNAME = "subagent-refinements";
export const MAX_SUBAGENT_REFINEMENT_REVISIONS = 10;

const CURRENT_FILENAME = "current.md";
const META_FILENAME = "meta.json";
const REVISIONS_DIRNAME = "revisions";
const MAX_META_BYTES = 32 * 1024;
const REVISION_ID_PATTERN = /^[a-z0-9][a-z0-9_-]{3,63}$/u;
const strictUtf8 = new TextDecoder("utf-8", { fatal: true });

interface StoredRefinementMeta {
  readonly version: 1;
  readonly activeRevisionId: string | null;
  readonly updatedAt: number | null;
  readonly revisions: readonly SubagentRefinementRevisionView[];
}

export interface LoadedSubagentRefinement {
  readonly agentName: string;
  readonly scopeKey: string;
  readonly readable: boolean;
  readonly unreadableReason?: string;
  readonly activeText: string | null;
  readonly activeRevisionId: string | null;
  readonly updatedAt: number | null;
  readonly revisions: readonly SubagentRefinementRevisionView[];
}

export interface RefinementMutationOutcome {
  readonly loaded: LoadedSubagentRefinement;
  readonly previousText: string | null;
  readonly previousRevisionId: string | null;
}

export function isValidRefinementRevisionId(value: unknown): value is string {
  return typeof value === "string" && REVISION_ID_PATTERN.test(value);
}

export function subagentRefinementsRootDir(profileRoot: string): string {
  return path.resolve(profileRoot, SUBAGENT_REFINEMENTS_DIRNAME);
}

function resolveAgentRefinementDir(
  profileRoot: string,
  scopeKey: string,
  agentName: string,
): { readonly rootDir: string; readonly agentDir: string } {
  assertValidSubagentMemoryKey(scopeKey, agentName);
  const rootDir = subagentRefinementsRootDir(profileRoot);
  const agentDir = path.resolve(rootDir, scopeKey, agentName);
  if (!isPathInsideDir(rootDir, agentDir)) {
    throw new Error("Subagent refinement path escaped profile refinements root.");
  }
  return { rootDir, agentDir };
}

function resolveRevisionFilePath(rootDir: string, agentDir: string, revisionId: string): string {
  if (!isValidRefinementRevisionId(revisionId)) {
    throw new Error("Invalid refinement revision ID.");
  }
  const filePath = path.resolve(agentDir, REVISIONS_DIRNAME, `${revisionId}.md`);
  if (!isPathInsideDir(rootDir, filePath) || !isPathInsideDir(agentDir, filePath)) {
    throw new Error("Refinement revision path escaped containment root.");
  }
  return filePath;
}

type ReadFileOutcome =
  | { readonly kind: "missing" }
  | { readonly kind: "ok"; readonly content: string; readonly mtimeMs: number }
  | { readonly kind: "unreadable"; readonly reason: string };

async function readBoundedFileNoFollow(
  rootDir: string,
  filePath: string,
  maxBytes: number,
): Promise<ReadFileOutcome> {
  try {
    await assertNoSymlinkSegments(rootDir, filePath);
  } catch (error) {
    return {
      kind: "unreadable",
      reason: error instanceof Error ? error.message : "Symlink detected in refinement storage.",
    };
  }
  const flags =
    fsConstants.O_RDONLY |
    (typeof fsConstants.O_NOFOLLOW === "number" ? fsConstants.O_NOFOLLOW : 0);
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(filePath, flags);
    const stat = await handle.stat();
    if (!stat.isFile()) {
      return { kind: "unreadable", reason: "Refinement file is not a regular file." };
    }
    if (stat.size > maxBytes) {
      return { kind: "unreadable", reason: `Refinement file exceeds ${maxBytes} bytes.` };
    }
    const chunks: Buffer[] = [];
    let totalBytes = 0;
    const chunkBuf = Buffer.allocUnsafe(Math.min(4096, maxBytes + 1));
    for (;;) {
      const remaining = maxBytes + 1 - totalBytes;
      if (remaining <= 0) break;
      const toRead = Math.min(chunkBuf.length, remaining);
      const { bytesRead } = await handle.read(chunkBuf, 0, toRead, null);
      if (bytesRead <= 0) break;
      totalBytes += bytesRead;
      if (totalBytes > maxBytes) {
        return { kind: "unreadable", reason: `Refinement file exceeds ${maxBytes} bytes.` };
      }
      chunks.push(Buffer.from(chunkBuf.subarray(0, bytesRead)));
    }
    try {
      return {
        kind: "ok",
        content: strictUtf8.decode(Buffer.concat(chunks, totalBytes)),
        mtimeMs: stat.mtimeMs,
      };
    } catch {
      return { kind: "unreadable", reason: "Refinement file is not valid UTF-8." };
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return { kind: "missing" };
    return {
      kind: "unreadable",
      reason: error instanceof Error ? error.message : "Refinement file could not be read.",
    };
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

function parseMetaJson(rawText: string): StoredRefinementMeta | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    return undefined;
  }
  if (
    !isRecord(parsed) ||
    !hasExactKeys(parsed, ["version", "activeRevisionId", "updatedAt", "revisions"])
  ) {
    return undefined;
  }
  if (parsed.version !== 1) return undefined;
  if (parsed.activeRevisionId !== null && !isValidRefinementRevisionId(parsed.activeRevisionId)) {
    return undefined;
  }
  if (
    parsed.updatedAt !== null &&
    (typeof parsed.updatedAt !== "number" || !Number.isFinite(parsed.updatedAt))
  ) {
    return undefined;
  }
  if (
    !Array.isArray(parsed.revisions) ||
    parsed.revisions.length > MAX_SUBAGENT_REFINEMENT_REVISIONS
  ) {
    return undefined;
  }
  const revisions: SubagentRefinementRevisionView[] = [];
  for (const item of parsed.revisions) {
    if (
      !isRecord(item) ||
      !hasExactKeys(item, ["revisionId", "createdAt", "summary", "charCount"]) ||
      !isValidRefinementRevisionId(item.revisionId) ||
      typeof item.createdAt !== "number" ||
      !Number.isFinite(item.createdAt) ||
      typeof item.summary !== "string" ||
      typeof item.charCount !== "number" ||
      !Number.isFinite(item.charCount)
    ) {
      return undefined;
    }
    revisions.push({
      revisionId: item.revisionId,
      createdAt: Math.floor(item.createdAt),
      summary: sanitizeRefinementSummary(item.summary),
      charCount: Math.max(0, Math.floor(item.charCount)),
    });
  }
  return {
    version: 1,
    activeRevisionId: parsed.activeRevisionId,
    updatedAt: parsed.updatedAt === null ? null : Math.floor(parsed.updatedAt),
    revisions,
  };
}

function createKeyedLock() {
  const tails = new Map<string, Promise<unknown>>();
  return <T>(key: string, fn: () => Promise<T>): Promise<T> => {
    const next = (tails.get(key) ?? Promise.resolve()).catch(() => undefined).then(fn);
    const tail = next.catch(() => undefined);
    tails.set(key, tail);
    void tail.then(() => {
      if (tails.get(key) === tail) tails.delete(key);
    });
    return next;
  };
}

export function subagentRefinementView(
  loaded: LoadedSubagentRefinement,
  options: { readonly enabled: boolean; readonly recentRunCount: number },
): SubagentRefinementView {
  return {
    enabled: options.enabled,
    agentName: loaded.agentName,
    scopeKey: loaded.scopeKey,
    readable: loaded.readable,
    ...(loaded.unreadableReason ? { unreadableReason: loaded.unreadableReason } : {}),
    activeText: loaded.readable ? loaded.activeText : null,
    activeRevisionId: loaded.readable ? loaded.activeRevisionId : null,
    updatedAt: loaded.updatedAt,
    revisions: loaded.revisions,
    recentRunCount: options.recentRunCount,
    maxChars: MAX_SUBAGENT_REFINEMENT_CHARS,
  };
}

export interface SubagentRefinementStoreOptions {
  readonly profileRoot: () => string;
  readonly isEnabled?: () => boolean;
  readonly now?: () => number;
}

export interface SubagentRefinementStore {
  registerProtectedRoot(): void;
  load(scopeKey: string, agentName: string): Promise<LoadedSubagentRefinement>;
  apply(
    scopeKey: string,
    agentName: string,
    text: string,
    summary?: string,
  ): Promise<RefinementMutationOutcome>;
  rollback(
    scopeKey: string,
    agentName: string,
    revisionId: string,
  ): Promise<RefinementMutationOutcome>;
  clear(scopeKey: string, agentName: string): Promise<RefinementMutationOutcome>;
}

export function createSubagentRefinementStore(
  options: SubagentRefinementStoreOptions,
): SubagentRefinementStore {
  const serialize = createKeyedLock();
  const isEnabled = options.isEnabled ?? subagentRefinementsEnabled;
  const now = options.now ?? Date.now;

  const registerProtectedRoot = (): void => {
    const profileDir = options.profileRoot();
    if (profileDir && path.isAbsolute(profileDir)) {
      addProtectedAgentConfigRoots([subagentRefinementsRootDir(profileDir)]);
    }
  };
  registerProtectedRoot();

  const load = async (scopeKey: string, agentName: string): Promise<LoadedSubagentRefinement> => {
    const profileDir = options.profileRoot();
    const { rootDir, agentDir } = resolveAgentRefinementDir(profileDir, scopeKey, agentName);
    const currentPath = path.join(agentDir, CURRENT_FILENAME);
    const metaPath = path.join(agentDir, META_FILENAME);

    const [currentRaw, metaRaw] = await Promise.all([
      readBoundedFileNoFollow(rootDir, currentPath, MAX_SUBAGENT_REFINEMENT_BYTES),
      readBoundedFileNoFollow(rootDir, metaPath, MAX_META_BYTES),
    ]);

    if (currentRaw.kind === "unreadable") {
      return {
        agentName,
        scopeKey,
        readable: false,
        unreadableReason: currentRaw.reason,
        activeText: null,
        activeRevisionId: null,
        updatedAt: null,
        revisions: [],
      };
    }

    let meta: StoredRefinementMeta = {
      version: 1,
      activeRevisionId: null,
      updatedAt: null,
      revisions: [],
    };
    if (metaRaw.kind === "unreadable") {
      return {
        agentName,
        scopeKey,
        readable: false,
        unreadableReason: metaRaw.reason,
        activeText: null,
        activeRevisionId: null,
        updatedAt: null,
        revisions: [],
      };
    }
    if (metaRaw.kind === "ok") {
      const parsedMeta = parseMetaJson(metaRaw.content);
      if (!parsedMeta) {
        return {
          agentName,
          scopeKey,
          readable: false,
          unreadableReason: "Refinement metadata file is corrupted.",
          activeText: null,
          activeRevisionId: null,
          updatedAt: null,
          revisions: [],
        };
      }
      meta = parsedMeta;
    }

    if (currentRaw.kind === "missing") {
      return {
        agentName,
        scopeKey,
        readable: true,
        activeText: null,
        activeRevisionId: null,
        updatedAt: meta.updatedAt,
        revisions: meta.revisions,
      };
    }

    const validated = validateSubagentRefinementText(currentRaw.content);
    if (!validated.ok) {
      return {
        agentName,
        scopeKey,
        readable: false,
        unreadableReason: `Stored refinement failed validation: ${validated.error}`,
        activeText: null,
        activeRevisionId: null,
        updatedAt: meta.updatedAt ?? Math.floor(currentRaw.mtimeMs),
        revisions: meta.revisions,
      };
    }

    return {
      agentName,
      scopeKey,
      readable: true,
      activeText: validated.text,
      activeRevisionId: meta.activeRevisionId,
      updatedAt: meta.updatedAt ?? Math.floor(currentRaw.mtimeMs),
      revisions: meta.revisions,
    };
  };

  const apply = async (
    scopeKey: string,
    agentName: string,
    rawText: string,
    rawSummary?: string,
  ): Promise<RefinementMutationOutcome> => {
    if (!isEnabled()) {
      throw new Error("Subagent refinements are disabled.");
    }
    const validated = validateSubagentRefinementText(rawText);
    if (!validated.ok) {
      throw new Error(validated.error);
    }
    const lockKey = `${scopeKey}\0${agentName}`;
    return serialize(lockKey, async (): Promise<RefinementMutationOutcome> => {
      const profileDir = options.profileRoot();
      const { rootDir, agentDir } = resolveAgentRefinementDir(profileDir, scopeKey, agentName);
      const prior = await load(scopeKey, agentName);
      const createdAt = Math.floor(now());
      const revisionId = `rev-${createdAt.toString(36)}-${randomBytes(4).toString("hex")}`;
      const summary = sanitizeRefinementSummary(rawSummary);

      const revisionPath = resolveRevisionFilePath(rootDir, agentDir, revisionId);
      const currentPath = path.join(agentDir, CURRENT_FILENAME);
      const metaPath = path.join(agentDir, META_FILENAME);
      await assertNoSymlinkSegments(rootDir, revisionPath);
      await assertNoSymlinkSegments(rootDir, currentPath);
      await assertNoSymlinkSegments(rootDir, metaPath);

      await writeFileAtomic(revisionPath, validated.text, { mode: 0o600, mkdirMode: 0o700 });
      await writeFileAtomic(currentPath, validated.text, { mode: 0o600, mkdirMode: 0o700 });

      const existingRevisions = prior.readable ? [...prior.revisions] : [];
      const nextRevisions: SubagentRefinementRevisionView[] = [
        {
          revisionId,
          createdAt,
          summary,
          charCount: validated.text.length,
        },
        ...existingRevisions,
      ];
      const pruned = nextRevisions.slice(MAX_SUBAGENT_REFINEMENT_REVISIONS);
      const kept = nextRevisions.slice(0, MAX_SUBAGENT_REFINEMENT_REVISIONS);

      const nextMeta: StoredRefinementMeta = {
        version: 1,
        activeRevisionId: revisionId,
        updatedAt: createdAt,
        revisions: kept,
      };
      await writeFileAtomic(metaPath, JSON.stringify(nextMeta, null, 2), {
        mode: 0o600,
        mkdirMode: 0o700,
      });

      // Prune snapshots beyond the 10-revision cap.
      for (const old of pruned) {
        try {
          const oldPath = resolveRevisionFilePath(rootDir, agentDir, old.revisionId);
          await fs.unlink(oldPath);
        } catch {
          // Best-effort cleanup of pruned snapshot.
        }
      }

      const loaded = await load(scopeKey, agentName);
      return {
        loaded,
        previousText: prior.readable ? prior.activeText : null,
        previousRevisionId: prior.readable ? prior.activeRevisionId : null,
      };
    });
  };

  const rollback = async (
    scopeKey: string,
    agentName: string,
    revisionId: string,
  ): Promise<RefinementMutationOutcome> => {
    if (!isEnabled()) {
      throw new Error("Subagent refinements are disabled.");
    }
    if (!isValidRefinementRevisionId(revisionId)) {
      throw new Error("Invalid refinement revision ID.");
    }
    const lockKey = `${scopeKey}\0${agentName}`;
    return serialize(lockKey, async (): Promise<RefinementMutationOutcome> => {
      const profileDir = options.profileRoot();
      const { rootDir, agentDir } = resolveAgentRefinementDir(profileDir, scopeKey, agentName);
      const prior = await load(scopeKey, agentName);
      const revisionPath = resolveRevisionFilePath(rootDir, agentDir, revisionId);
      const revisionRaw = await readBoundedFileNoFollow(
        rootDir,
        revisionPath,
        MAX_SUBAGENT_REFINEMENT_BYTES,
      );
      if (revisionRaw.kind !== "ok") {
        throw new Error("Requested refinement revision snapshot could not be read.");
      }
      const validated = validateSubagentRefinementText(revisionRaw.content);
      if (!validated.ok) {
        throw new Error(`Refinement revision failed validation: ${validated.error}`);
      }

      const currentPath = path.join(agentDir, CURRENT_FILENAME);
      const metaPath = path.join(agentDir, META_FILENAME);
      await assertNoSymlinkSegments(rootDir, currentPath);
      await assertNoSymlinkSegments(rootDir, metaPath);

      await writeFileAtomic(currentPath, validated.text, { mode: 0o600, mkdirMode: 0o700 });
      const updatedAt = Math.floor(now());
      const nextMeta: StoredRefinementMeta = {
        version: 1,
        activeRevisionId: revisionId,
        updatedAt,
        revisions: prior.revisions,
      };
      await writeFileAtomic(metaPath, JSON.stringify(nextMeta, null, 2), {
        mode: 0o600,
        mkdirMode: 0o700,
      });

      const loaded = await load(scopeKey, agentName);
      return {
        loaded,
        previousText: prior.readable ? prior.activeText : null,
        previousRevisionId: prior.readable ? prior.activeRevisionId : null,
      };
    });
  };

  const clear = async (scopeKey: string, agentName: string): Promise<RefinementMutationOutcome> => {
    const lockKey = `${scopeKey}\0${agentName}`;
    return serialize(lockKey, async (): Promise<RefinementMutationOutcome> => {
      const profileDir = options.profileRoot();
      const { rootDir, agentDir } = resolveAgentRefinementDir(profileDir, scopeKey, agentName);
      const prior = await load(scopeKey, agentName);
      const currentPath = path.join(agentDir, CURRENT_FILENAME);
      const metaPath = path.join(agentDir, META_FILENAME);
      await assertNoSymlinkSegments(rootDir, agentDir);
      try {
        await fs.lstat(currentPath);
        await fs.unlink(currentPath);
      } catch (error) {
        if ((error as NodeJS.ErrnoException)?.code !== "ENOENT") {
          throw error;
        }
      }
      const updatedAt = Math.floor(now());
      if (!prior.readable) {
        try {
          await fs.lstat(metaPath);
          await fs.unlink(metaPath);
        } catch (error) {
          if ((error as NodeJS.ErrnoException)?.code !== "ENOENT") {
            throw error;
          }
        }
      } else if (prior.revisions.length > 0) {
        await assertNoSymlinkSegments(rootDir, metaPath);
        const nextMeta: StoredRefinementMeta = {
          version: 1,
          activeRevisionId: null,
          updatedAt,
          revisions: prior.revisions,
        };
        await writeFileAtomic(metaPath, JSON.stringify(nextMeta, null, 2), {
          mode: 0o600,
          mkdirMode: 0o700,
        });
      }
      const loaded = await load(scopeKey, agentName);
      return {
        loaded,
        previousText: prior.readable ? prior.activeText : null,
        previousRevisionId: prior.readable ? prior.activeRevisionId : null,
      };
    });
  };

  return {
    registerProtectedRoot,
    load,
    apply,
    rollback,
    clear,
  };
}
