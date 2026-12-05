// Profile-Owned Generic Digest Trust Store & Custom Subagent Trust Store
// (Track C, Slice C1; reused directly by Slice B4 WATCHDOG.md and Slice D2 workflows).
//
// Strictly Electron-free, mirroring `HookJsonFile` + `HookTrustStore`:
// - Atomic `0o600` writes (`mkdirMode: 0o700`), serialized per file.
// - Keyed by `(scopeKey, canonicalPath, sha256Digest)` ->
//   `"approved" | "waiting-for-approval" | "changed"`.
// - Fail-closed on corrupted or unreadable JSON (never falls back to treating
//   untrusted project files as approved).

import * as fs from "node:fs/promises";
import * as path from "node:path";
import { writeJsonAtomic } from "../durable-fs.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";

const DIGEST_PATTERN = /^[0-9a-f]{64}$/u;
const MAX_SCOPE_KEYS = 256;
const MAX_RECORDS_PER_SCOPE = 256;

export type DigestTrustVerdict = "approved" | "waiting-for-approval" | "changed";

export interface DigestApprovalRecord {
  readonly canonicalPath: string;
  readonly digest: string;
  readonly approvedAt: number;
  readonly label?: string;
}

export interface DigestTrustState {
  readonly version: 1;
  readonly approvals: Record<string, DigestApprovalRecord[]>;
}

function emptyDigestTrustState(): DigestTrustState {
  return { version: 1, approvals: {} };
}

function isDigestApprovalRecord(value: unknown): value is DigestApprovalRecord {
  if (!isRecord(value)) return false;
  if (
    !hasExactKeys(value, ["canonicalPath", "digest", "approvedAt"]) &&
    !hasExactKeys(value, ["canonicalPath", "digest", "approvedAt", "label"])
  ) {
    return false;
  }
  return (
    typeof value.canonicalPath === "string" &&
    value.canonicalPath.length > 0 &&
    value.canonicalPath.length <= 1024 &&
    typeof value.digest === "string" &&
    DIGEST_PATTERN.test(value.digest) &&
    typeof value.approvedAt === "number" &&
    Number.isFinite(value.approvedAt) &&
    value.approvedAt >= 0 &&
    (value.label === undefined || (typeof value.label === "string" && value.label.length <= 128))
  );
}

function sanitizeDigestTrustState(raw: unknown): DigestTrustState {
  if (!isRecord(raw) || !hasExactKeys(raw, ["version", "approvals"]) || raw.version !== 1) {
    throw new Error("Invalid digest trust store header.");
  }
  if (!isRecord(raw.approvals)) {
    throw new Error("Digest trust store approvals must be an object.");
  }
  const entries = Object.entries(raw.approvals);
  if (entries.length > MAX_SCOPE_KEYS) {
    throw new Error("Digest trust store exceeds scope limit.");
  }
  const approvals: Record<string, DigestApprovalRecord[]> = {};
  for (const [scopeKey, list] of entries) {
    if (!scopeKey || scopeKey.length > 2048 || !Array.isArray(list)) {
      throw new Error("Invalid digest trust scope entry.");
    }
    if (list.length > MAX_RECORDS_PER_SCOPE) {
      throw new Error("Digest trust scope exceeds record limit.");
    }
    if (!list.every(isDigestApprovalRecord)) {
      throw new Error("Unreadable digest trust approval record.");
    }
    if (list.length > 0) {
      approvals[scopeKey] = list.map((item) => ({
        canonicalPath: item.canonicalPath,
        digest: item.digest,
        approvedAt: Math.floor(item.approvedAt),
        ...(item.label !== undefined ? { label: item.label } : {}),
      }));
    }
  }
  return { version: 1, approvals };
}

/**
 * Reusable profile-owned digest trust store.
 *
 * Missing files read as empty. Corrupted or unreadable files set `readFailed`
 * and fail closed on every verdict & write until repaired and reloaded.
 */
export class DigestTrustStore {
  private state: DigestTrustState = emptyDigestTrustState();
  private writes: Promise<void> = Promise.resolve();
  private readFailed = false;
  private loaded = false;

  constructor(
    private readonly filePath: () => string,
    private readonly now: () => number = Date.now,
  ) {}

  get hasReadError(): boolean {
    return this.readFailed;
  }

  get isLoaded(): boolean {
    return this.loaded;
  }

  async load(): Promise<void> {
    const file = this.filePath();
    let text: string;
    try {
      text = await fs.readFile(file, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        this.readFailed = false;
        this.loaded = true;
        this.state = emptyDigestTrustState();
        return;
      }
      this.readFailed = true;
      this.loaded = false;
      this.state = emptyDigestTrustState();
      throw new Error(`Digest trust store could not be read (${(error as Error).message}).`);
    }
    let raw: unknown;
    try {
      raw = JSON.parse(text);
    } catch (error) {
      this.readFailed = true;
      this.loaded = false;
      this.state = emptyDigestTrustState();
      throw new Error(`Digest trust store is not valid JSON (${(error as Error).message}).`);
    }
    try {
      this.state = sanitizeDigestTrustState(raw);
      this.readFailed = false;
      this.loaded = true;
    } catch (error) {
      this.readFailed = true;
      this.loaded = false;
      this.state = emptyDigestTrustState();
      throw new Error(`Digest trust store is corrupted (${(error as Error).message}).`);
    }
  }

  flush(): Promise<void> {
    return this.writes;
  }

  private save(): Promise<void> {
    if (this.readFailed) {
      return Promise.reject(
        new Error("Digest trust store could not be loaded, so it was not modified."),
      );
    }
    const snapshot = JSON.parse(JSON.stringify(this.state)) as DigestTrustState;
    const next = this.writes.then(() =>
      writeJsonAtomic(this.filePath(), snapshot, {
        space: 2,
        trailingNewline: true,
        mode: 0o600,
        mkdirMode: 0o700,
      }),
    );
    this.writes = next.catch(() => undefined);
    return next;
  }

  /**
   * Evaluate trust for `(scopeKey, canonicalPath, digest)`.
   * Fail-closed (`"waiting-for-approval"`) if the store had a read error or invalid digest.
   */
  verdict(scopeKey: string, canonicalPath: string, digest: string): DigestTrustVerdict {
    if (this.readFailed || !DIGEST_PATTERN.test(digest)) {
      return "waiting-for-approval";
    }
    const records = this.state.approvals[scopeKey] ?? [];
    const byPath = records.find((record) => record.canonicalPath === canonicalPath);
    if (!byPath) return "waiting-for-approval";
    return byPath.digest === digest ? "approved" : "changed";
  }

  async approve(input: {
    readonly scopeKey: string;
    readonly canonicalPath: string;
    readonly digest: string;
    readonly label?: string;
  }): Promise<void> {
    if (this.readFailed) {
      throw new Error("Digest trust store could not be loaded, so approval cannot be saved.");
    }
    if (!input.scopeKey || !input.canonicalPath || !DIGEST_PATTERN.test(input.digest)) {
      throw new Error("Invalid digest trust approval request.");
    }
    const existing = this.state.approvals[input.scopeKey] ?? [];
    const remaining = existing.filter((record) => record.canonicalPath !== input.canonicalPath);
    if (remaining.length >= MAX_RECORDS_PER_SCOPE) {
      throw new Error("Digest trust scope reached its approval limit.");
    }
    const nextRecord: DigestApprovalRecord = {
      canonicalPath: input.canonicalPath,
      digest: input.digest,
      approvedAt: Math.floor(this.now()),
      ...(input.label ? { label: input.label.slice(0, 128) } : {}),
    };
    this.state = {
      version: 1,
      approvals: {
        ...this.state.approvals,
        [input.scopeKey]: [...remaining, nextRecord],
      },
    };
    await this.save();
  }

  async revoke(input: {
    readonly scopeKey: string;
    readonly canonicalPath: string;
    readonly digest?: string;
  }): Promise<void> {
    if (this.readFailed) {
      throw new Error("Digest trust store could not be loaded, so revocation cannot be saved.");
    }
    const existing = this.state.approvals[input.scopeKey] ?? [];
    const remaining = existing.filter(
      (record) =>
        !(
          record.canonicalPath === input.canonicalPath &&
          (!input.digest || record.digest === input.digest)
        ),
    );
    const nextApprovals = { ...this.state.approvals };
    if (remaining.length > 0) nextApprovals[input.scopeKey] = remaining;
    else delete nextApprovals[input.scopeKey];
    this.state = { version: 1, approvals: nextApprovals };
    await this.save();
  }
}

export const SUBAGENT_AGENTS_TRUST_FILENAME = "subagent-agents-trust.json";

export type CustomAgentSource = "builtin" | "user" | "project";

export function subagentAgentScopeKey(
  source: Exclude<CustomAgentSource, "builtin">,
  canonicalRoot: string,
): string {
  return source === "user" ? `user:${canonicalRoot}` : `project:${canonicalRoot}`;
}

/**
 * Profile-owned trust store for custom Markdown subagents at
 * `<profileRoot>/subagent-agents-trust.json` (`0o600`).
 *
 * Trust rules (D9):
 * - Built-in roles are always `"approved"`.
 * - Non-shadowing `user` agents (`~/.aiden/agents/*.md`) are trusted by default
 *   unless the trust store is unreadable (fail-closed) or they shadow a built-in role.
 * - `project` agents (`<workspaceRoot>/.aiden/agents/*.md`) are ALWAYS untrusted by
 *   default until their exact `(canonicalWorkspaceRoot, canonicalPath, sha256)` is approved.
 * - Any `user` or `project` agent shadowing a built-in role (`scout|planner|reviewer|implementer`)
 *   ALWAYS requires explicit digest approval.
 */
export class SubagentAgentTrustStore {
  private readonly store: DigestTrustStore;

  constructor(profileRoot: () => string, now: () => number = Date.now) {
    this.store = new DigestTrustStore(
      () => path.join(profileRoot(), SUBAGENT_AGENTS_TRUST_FILENAME),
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
    readonly source: CustomAgentSource;
    readonly canonicalRoot: string;
    readonly canonicalPath: string;
    readonly digest: string;
    readonly shadowsBuiltin: boolean;
  }): DigestTrustVerdict {
    if (input.source === "builtin") return "approved";
    if (this.store.hasReadError) return "waiting-for-approval";
    const requiresExplicitApproval = input.source === "project" || input.shadowsBuiltin;
    if (!requiresExplicitApproval) return "approved";
    return this.store.verdict(
      subagentAgentScopeKey(input.source, input.canonicalRoot),
      input.canonicalPath,
      input.digest,
    );
  }

  approve(input: {
    readonly source: Exclude<CustomAgentSource, "builtin">;
    readonly canonicalRoot: string;
    readonly canonicalPath: string;
    readonly digest: string;
    readonly agentName: string;
  }): Promise<void> {
    return this.store.approve({
      scopeKey: subagentAgentScopeKey(input.source, input.canonicalRoot),
      canonicalPath: input.canonicalPath,
      digest: input.digest,
      label: input.agentName,
    });
  }

  revoke(input: {
    readonly source: Exclude<CustomAgentSource, "builtin">;
    readonly canonicalRoot: string;
    readonly canonicalPath: string;
    readonly digest?: string;
  }): Promise<void> {
    return this.store.revoke({
      scopeKey: subagentAgentScopeKey(input.source, input.canonicalRoot),
      canonicalPath: input.canonicalPath,
      digest: input.digest,
    });
  }
}
