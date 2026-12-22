// Trusted Workspace `WATCHDOG.md` Discovery, TOCTOU Digest Pinning & Trust Store
// (Track B, Slice B4).
//
// Strictly Electron-free (shared by Desktop main + `aiden serve`):
// - Reuses Slice C1's `DigestTrustStore` (`<profileRoot>/watchdog-guidance-trust.json`, `0o600`).
// - Additively registers `<profileRoot>/watchdog-guidance-trust.json` via
//   `addProtectedAgentConfigRoots(...)` so agent file tools can never edit the trust store.
// - Reads `<workspaceRoot>/.aiden/WATCHDOG.md` (precedence) or `<workspaceRoot>/WATCHDOG.md`
//   with pinned parent `realpath` containment, `lstat` no-symlink directory checks,
//   `O_RDONLY | O_NOFOLLOW`, regular-file verification, bounded chunked read (`<= 16 KiB`),
//   strict UTF-8 decoding, and control/bidi/envelope-tag rejection.
// - Re-reads & re-hashes on BOTH approval (`expectedDigest` match) and runtime injection:
//   unapproved, changed, symlinked, oversized, or invalid files are never injected.

import { createHash } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import type {
  SubagentWatchdogApproveRequest,
  SubagentWatchdogGuidanceItem,
  SubagentWatchdogGuidanceListResponse,
  SubagentWatchdogRelativePath,
  SubagentWatchdogRevokeRequest,
} from "../../../../renderer/shared/subagent-watchdog.js";
import { addProtectedAgentConfigRoots } from "../../protected-agent-config-paths.js";
import { DigestTrustStore, type DigestTrustVerdict } from "../agent-trust-store.js";
import { subagentWatchdogEnabled } from "../feature-flag.js";

export const WATCHDOG_GUIDANCE_TRUST_FILENAME = "watchdog-guidance-trust.json";
export const MAX_WATCHDOG_GUIDANCE_BYTES = 16 * 1024;
export const WATCHDOG_GUIDANCE_CANDIDATE_PATHS: readonly SubagentWatchdogRelativePath[] = [
  ".aiden/WATCHDOG.md",
  "WATCHDOG.md",
] as const;

// Reject NUL, C0/C1 control chars (except \t, \n, \r), and bidi overrides.
/* eslint-disable no-control-regex -- reject control and bidi characters in watchdog trust inputs */
const DISALLOWED_WATCHDOG_CHARS =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;
/* eslint-enable no-control-regex */
const ENVELOPE_BREAKOUT_PATTERN =
  /<\/?(?:aiden_|trusted_watchdog_guidance|child_task|changed_files|lsp_diagnostics|recent_work)\b/iu;

const utf8Decoder = new TextDecoder("utf-8", { fatal: true });

export function isWatchdogRelativePath(value: unknown): value is SubagentWatchdogRelativePath {
  return value === ".aiden/WATCHDOG.md" || value === "WATCHDOG.md";
}

export function watchdogGuidanceScopeKey(canonicalWorkspaceRoot: string): string {
  return `watchdog:${canonicalWorkspaceRoot}`;
}

export function computeWatchdogGuidanceDigest(content: string): string {
  return createHash("sha256").update(content, "utf8").digest("hex");
}

function isPathInsideDir(rootDir: string, candidatePath: string): boolean {
  const normalizedRoot = rootDir.endsWith(path.sep) ? rootDir : `${rootDir}${path.sep}`;
  return candidatePath.startsWith(normalizedRoot);
}

export type ReadContainedWatchdogFileResult =
  | { readonly kind: "missing" }
  | {
      readonly kind: "ok";
      readonly canonicalWorkspaceRoot: string;
      readonly relativePath: SubagentWatchdogRelativePath;
      readonly content: string;
      readonly digest: string;
    }
  | {
      readonly kind: "invalid";
      readonly canonicalWorkspaceRoot: string;
      readonly relativePath: SubagentWatchdogRelativePath;
      readonly error: string;
    };

/**
 * Safely read `.aiden/WATCHDOG.md` or `WATCHDOG.md` inside `workspaceRoot`.
 * Enforces `realpath` root pinning, no-symlink intermediate directory checks,
 * `O_RDONLY | O_NOFOLLOW`, regular-file check, `<= 16 KiB` bounded chunked read,
 * strict UTF-8 decoding, and control/bidi/envelope-tag rejection.
 */
export async function readContainedWatchdogFile(
  workspaceRoot: string,
  relativePath: SubagentWatchdogRelativePath,
): Promise<ReadContainedWatchdogFileResult> {
  if (!isWatchdogRelativePath(relativePath) || !workspaceRoot) {
    return { kind: "missing" };
  }
  let realWorkspaceRoot: string;
  try {
    realWorkspaceRoot = await fs.realpath(workspaceRoot);
  } catch {
    return { kind: "missing" };
  }

  const segments = relativePath.split("/");
  if (segments.length === 2) {
    const parentDir = path.join(realWorkspaceRoot, segments[0]!);
    try {
      const parentStat = await fs.lstat(parentDir);
      if (parentStat.isSymbolicLink() || !parentStat.isDirectory()) {
        return {
          kind: "invalid",
          canonicalWorkspaceRoot: realWorkspaceRoot,
          relativePath,
          error: "Symlinked .aiden directory is not allowed for WATCHDOG.md.",
        };
      }
      const realParent = await fs.realpath(parentDir);
      if (!isPathInsideDir(realWorkspaceRoot, realParent)) {
        return {
          kind: "invalid",
          canonicalWorkspaceRoot: realWorkspaceRoot,
          relativePath,
          error: ".aiden directory escapes workspace root.",
        };
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return { kind: "missing" };
      }
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "Could not verify .aiden directory for WATCHDOG.md.",
      };
    }
  }

  const targetPath = path.join(realWorkspaceRoot, ...segments);
  const realParentDir = await fs.realpath(path.dirname(targetPath)).catch(() => undefined);
  if (
    !realParentDir ||
    (realParentDir !== realWorkspaceRoot && !isPathInsideDir(realWorkspaceRoot, realParentDir))
  ) {
    return {
      kind: "invalid",
      canonicalWorkspaceRoot: realWorkspaceRoot,
      relativePath,
      error: "WATCHDOG.md parent escapes workspace root.",
    };
  }
  const containedPath = path.join(realParentDir, path.basename(targetPath));

  const openFlags = fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0);
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(containedPath, openFlags);
    const stat = await handle.stat();
    if (!stat.isFile()) {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "WATCHDOG.md must be a regular file.",
      };
    }
    if (stat.size > MAX_WATCHDOG_GUIDANCE_BYTES) {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: `WATCHDOG.md exceeds the ${MAX_WATCHDOG_GUIDANCE_BYTES} byte limit.`,
      };
    }

    const chunks: Buffer[] = [];
    let totalBytes = 0;
    const scratch = Buffer.allocUnsafe(Math.min(8 * 1024, MAX_WATCHDOG_GUIDANCE_BYTES + 1));
    while (true) {
      const remaining = MAX_WATCHDOG_GUIDANCE_BYTES + 1 - totalBytes;
      if (remaining <= 0) break;
      const { bytesRead } = await handle.read(
        scratch,
        0,
        Math.min(scratch.length, remaining),
        null,
      );
      if (bytesRead === 0) break;
      totalBytes += bytesRead;
      if (totalBytes > MAX_WATCHDOG_GUIDANCE_BYTES) {
        return {
          kind: "invalid",
          canonicalWorkspaceRoot: realWorkspaceRoot,
          relativePath,
          error: `WATCHDOG.md exceeds the ${MAX_WATCHDOG_GUIDANCE_BYTES} byte limit.`,
        };
      }
      chunks.push(Buffer.from(scratch.subarray(0, bytesRead)));
    }

    const buffer = Buffer.concat(chunks, totalBytes);
    let content: string;
    try {
      content = utf8Decoder.decode(buffer);
    } catch {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "WATCHDOG.md must be valid UTF-8 text.",
      };
    }
    if (DISALLOWED_WATCHDOG_CHARS.test(content)) {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "WATCHDOG.md contains disallowed control or bidi characters.",
      };
    }
    if (ENVELOPE_BREAKOUT_PATTERN.test(content)) {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "WATCHDOG.md contains reserved XML envelope tags.",
      };
    }
    if (!content.trim()) {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "WATCHDOG.md is empty.",
      };
    }
    return {
      kind: "ok",
      canonicalWorkspaceRoot: realWorkspaceRoot,
      relativePath,
      content,
      digest: computeWatchdogGuidanceDigest(content),
    };
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT") return { kind: "missing" };
    if (code === "ELOOP") {
      return {
        kind: "invalid",
        canonicalWorkspaceRoot: realWorkspaceRoot,
        relativePath,
        error: "WATCHDOG.md cannot be a symbolic link.",
      };
    }
    return {
      kind: "invalid",
      canonicalWorkspaceRoot: realWorkspaceRoot,
      relativePath,
      error: "WATCHDOG.md could not be read.",
    };
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

export class SubagentWatchdogTrustStore {
  private readonly store: DigestTrustStore;

  constructor(profileRoot: () => string, now: () => number = Date.now) {
    this.store = new DigestTrustStore(
      () => path.join(profileRoot(), WATCHDOG_GUIDANCE_TRUST_FILENAME),
      now,
    );
  }

  get hasReadError(): boolean {
    return this.store.hasReadError;
  }

  load(): Promise<void> {
    return this.store.load();
  }

  flush(): Promise<void> {
    return this.store.flush();
  }

  verdict(input: {
    readonly canonicalWorkspaceRoot: string;
    readonly relativePath: SubagentWatchdogRelativePath;
    readonly digest: string;
  }): DigestTrustVerdict {
    if (this.store.hasReadError) return "waiting-for-approval";
    return this.store.verdict(
      watchdogGuidanceScopeKey(input.canonicalWorkspaceRoot),
      input.relativePath,
      input.digest,
    );
  }

  approve(input: {
    readonly canonicalWorkspaceRoot: string;
    readonly relativePath: SubagentWatchdogRelativePath;
    readonly digest: string;
  }): Promise<void> {
    return this.store.approve({
      scopeKey: watchdogGuidanceScopeKey(input.canonicalWorkspaceRoot),
      canonicalPath: input.relativePath,
      digest: input.digest,
      label: input.relativePath,
    });
  }

  revoke(input: {
    readonly canonicalWorkspaceRoot: string;
    readonly relativePath: SubagentWatchdogRelativePath;
    readonly digest?: string;
  }): Promise<void> {
    return this.store.revoke({
      scopeKey: watchdogGuidanceScopeKey(input.canonicalWorkspaceRoot),
      canonicalPath: input.relativePath,
      digest: input.digest,
    });
  }
}

export interface SubagentWatchdogWorkspaceRef {
  readonly id: string;
  readonly name: string;
  readonly folderPath: string;
}

export interface CreateSubagentWatchdogServiceInput {
  readonly profileRoot: () => string;
  readonly listWorkspaces?: () => Promise<readonly SubagentWatchdogWorkspaceRef[]>;
  readonly isEnabled?: () => boolean;
  readonly now?: () => number;
}

export interface ApprovedWatchdogGuidance {
  readonly relativePath: SubagentWatchdogRelativePath;
  readonly digest: string;
  readonly content: string;
}

export interface SubagentWatchdogService {
  readonly trustStore: SubagentWatchdogTrustStore;
  load(): Promise<void>;
  flush(): Promise<void>;
  list(): Promise<SubagentWatchdogGuidanceListResponse>;
  approve(request: SubagentWatchdogApproveRequest): Promise<SubagentWatchdogGuidanceListResponse>;
  revoke(request: SubagentWatchdogRevokeRequest): Promise<SubagentWatchdogGuidanceListResponse>;
  loadApprovedGuidanceForWorkspace(
    workspaceRoot: string,
  ): Promise<ApprovedWatchdogGuidance | undefined>;
}

export function createSubagentWatchdogService(
  input: CreateSubagentWatchdogServiceInput,
): SubagentWatchdogService {
  const trustStore = new SubagentWatchdogTrustStore(input.profileRoot, input.now);
  const isEnabled = input.isEnabled ?? subagentWatchdogEnabled;
  let lastLoadError: string | undefined;

  const registerProtectedRoots = (): void => {
    const profileDir = input.profileRoot();
    addProtectedAgentConfigRoots([path.join(profileDir, WATCHDOG_GUIDANCE_TRUST_FILENAME)]);
  };
  registerProtectedRoots();

  const ensureLoaded = async (): Promise<void> => {
    registerProtectedRoots();
    await trustStore.flush();
    try {
      await trustStore.load();
      lastLoadError = undefined;
    } catch (error) {
      lastLoadError = error instanceof Error ? error.message : String(error);
    }
  };

  const resolveWorkspaceById = async (
    workspaceId: string,
  ): Promise<SubagentWatchdogWorkspaceRef | undefined> => {
    if (!workspaceId || !input.listWorkspaces) return undefined;
    const workspaces = await input.listWorkspaces();
    return workspaces.find((ws) => ws.id === workspaceId);
  };

  const list = async (): Promise<SubagentWatchdogGuidanceListResponse> => {
    await ensureLoaded();
    const enabled = isEnabled();
    const workspaces = input.listWorkspaces ? await input.listWorkspaces() : [];
    const items: SubagentWatchdogGuidanceItem[] = [];

    for (const ws of workspaces) {
      if (!ws.folderPath) continue;
      for (const relativePath of WATCHDOG_GUIDANCE_CANDIDATE_PATHS) {
        const readResult = await readContainedWatchdogFile(ws.folderPath, relativePath);
        if (readResult.kind === "missing") continue;
        if (readResult.kind === "invalid") {
          items.push({
            id: `${ws.id}:${relativePath}`,
            workspaceId: ws.id,
            workspaceName: ws.name,
            workspaceRoot: readResult.canonicalWorkspaceRoot,
            relativePath,
            status: "invalid",
            error: readResult.error,
          });
          continue;
        }
        const status = trustStore.verdict({
          canonicalWorkspaceRoot: readResult.canonicalWorkspaceRoot,
          relativePath,
          digest: readResult.digest,
        });
        items.push({
          id: `${ws.id}:${relativePath}`,
          workspaceId: ws.id,
          workspaceName: ws.name,
          workspaceRoot: readResult.canonicalWorkspaceRoot,
          relativePath,
          status,
          digest: readResult.digest,
          preview: readResult.content,
        });
      }
    }

    return {
      enabled,
      ...(lastLoadError ? { trustStoreError: lastLoadError } : {}),
      items,
    };
  };

  return {
    trustStore,

    async load(): Promise<void> {
      registerProtectedRoots();
      try {
        await trustStore.load();
        lastLoadError = undefined;
      } catch (error) {
        lastLoadError = error instanceof Error ? error.message : String(error);
        throw error;
      }
    },

    flush(): Promise<void> {
      return trustStore.flush();
    },

    list,

    async approve(
      request: SubagentWatchdogApproveRequest,
    ): Promise<SubagentWatchdogGuidanceListResponse> {
      await ensureLoaded();
      if (trustStore.hasReadError) {
        throw new Error(
          lastLoadError ??
            "Watchdog guidance trust store could not be loaded; repair it before approving.",
        );
      }
      const ws = await resolveWorkspaceById(request.workspaceId);
      if (!ws?.folderPath) {
        throw new Error("WATCHDOG.md approval requires a valid configured workspace.");
      }
      const readResult = await readContainedWatchdogFile(ws.folderPath, request.relativePath);
      if (readResult.kind === "missing") {
        throw new Error(`${request.relativePath} does not exist in this workspace.`);
      }
      if (readResult.kind === "invalid") {
        throw new Error(readResult.error);
      }
      // TOCTOU digest match: the exact file on disk MUST match the SHA-256 the user inspected.
      if (readResult.digest !== request.expectedDigest) {
        throw new Error(
          `${request.relativePath} changed on disk before approval. Refresh and review the updated digest.`,
        );
      }
      await trustStore.approve({
        canonicalWorkspaceRoot: readResult.canonicalWorkspaceRoot,
        relativePath: readResult.relativePath,
        digest: readResult.digest,
      });
      return list();
    },

    async revoke(
      request: SubagentWatchdogRevokeRequest,
    ): Promise<SubagentWatchdogGuidanceListResponse> {
      await ensureLoaded();
      if (trustStore.hasReadError) {
        throw new Error(
          lastLoadError ??
            "Watchdog guidance trust store could not be loaded; repair it before revoking.",
        );
      }
      const ws = await resolveWorkspaceById(request.workspaceId);
      if (!ws?.folderPath) {
        throw new Error("WATCHDOG.md revocation requires a valid configured workspace.");
      }
      const canonicalRoot = await fs
        .realpath(ws.folderPath)
        .catch(() => path.resolve(ws.folderPath));
      await trustStore.revoke({
        canonicalWorkspaceRoot: canonicalRoot,
        relativePath: request.relativePath,
        digest: request.digest,
      });
      return list();
    },

    async loadApprovedGuidanceForWorkspace(
      workspaceRoot: string,
    ): Promise<ApprovedWatchdogGuidance | undefined> {
      if (!isEnabled() || !workspaceRoot) return undefined;
      await ensureLoaded();
      if (trustStore.hasReadError) return undefined;
      for (const relativePath of WATCHDOG_GUIDANCE_CANDIDATE_PATHS) {
        const readResult = await readContainedWatchdogFile(workspaceRoot, relativePath);
        if (readResult.kind === "missing") continue;
        if (readResult.kind !== "ok") return undefined;
        const verdict = trustStore.verdict({
          canonicalWorkspaceRoot: readResult.canonicalWorkspaceRoot,
          relativePath,
          digest: readResult.digest,
        });
        if (verdict === "approved") {
          return {
            relativePath,
            digest: readResult.digest,
            content: readResult.content,
          };
        }
        // Fail closed: if `.aiden/WATCHDOG.md` exists but is unapproved/changed,
        // do NOT silently fall through to a less-trusted root `WATCHDOG.md`.
        return undefined;
      }
      return undefined;
    },
  };
}
