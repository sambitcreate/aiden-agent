import type { McpServer } from "./types.js";
import { mcpServerExposure, type McpExposure } from "../../renderer/shared/mcp-exposure.js";
import { mcpFieldSecretReferencesChanged } from "./mcp-field-secrets-core.js";
import { createHash } from "node:crypto";

export interface McpCredentialConnectionSnapshot {
  id: string;
  transport: McpServer["transport"];
  url?: string;
  command?: string;
  args?: string[];
  envHash?: string;
  headersHash?: string;
  oauth?: boolean;
  authServerMetadataUrl?: string;
  oauthClientId?: string;
  /** Hash of the client secret's marker (it changes with the value), like the env/header hashes. */
  oauthClientSecretHash?: string;
  authProvider?: string;
  presetId?: string;
}

/** Every field that can affect runtime admission or the resulting tool surface. */
export interface McpRuntimeConnectionSnapshot extends McpCredentialConnectionSnapshot {
  name: string;
  description?: string;
  enabled: boolean;
  /**
   * Model exposure. Present only when non-default, so servers that never
   * changed exposure keep the snapshot (and fingerprints) they had before.
   * Deliberately absent from the credential and authority snapshots: hiding a
   * tool fences live leases and child scopes without touching sign-in or
   * long-lived Bot and schedule approvals.
   */
  exposure?: McpExposure;
  hiddenTools?: string[];
}

export interface PendingMcpCredentialCleanupV1 {
  version: 1;
  kind: "remove" | "disable-oauth" | "replace";
  serverId: string;
  previous: McpCredentialConnectionSnapshot | null;
  target: McpCredentialConnectionSnapshot | null;
}

function secretMapHash(value: Record<string, string>): string {
  const canonical = JSON.stringify(
    Object.fromEntries(Object.entries(value).sort(([left], [right]) => left.localeCompare(right))),
  );
  return createHash("sha256").update(canonical).digest("hex");
}

function parseSnapshot(value: unknown): McpCredentialConnectionSnapshot | null {
  if (value === null) return null;
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Invalid pending MCP credential cleanup.");
  }
  const record = value as Record<string, unknown>;
  const allowed = new Set([
    "id",
    "transport",
    "url",
    "command",
    "args",
    "envHash",
    "headersHash",
    "oauth",
    "authServerMetadataUrl",
    "oauthClientId",
    "oauthClientSecretHash",
    // Retired custom client-name override; journals written before it was removed still parse.
    "oauthClientName",
    "authProvider",
    "presetId",
  ]);
  if (
    Object.keys(record).some((key) => !allowed.has(key)) ||
    typeof record.id !== "string" ||
    // "sse" names a retired transport; a cleanup queued for such a server
    // must still run so its stored credentials are removed.
    !["stdio", "http", "sse"].includes(String(record.transport)) ||
    (record.url !== undefined && typeof record.url !== "string") ||
    (record.command !== undefined && typeof record.command !== "string") ||
    (record.args !== undefined &&
      (!Array.isArray(record.args) || !record.args.every((entry) => typeof entry === "string"))) ||
    (record.envHash !== undefined &&
      (typeof record.envHash !== "string" || !/^[a-f0-9]{64}$/u.test(record.envHash))) ||
    (record.headersHash !== undefined &&
      (typeof record.headersHash !== "string" || !/^[a-f0-9]{64}$/u.test(record.headersHash))) ||
    (record.oauth !== undefined && typeof record.oauth !== "boolean") ||
    (record.authServerMetadataUrl !== undefined &&
      typeof record.authServerMetadataUrl !== "string") ||
    (record.oauthClientId !== undefined && typeof record.oauthClientId !== "string") ||
    (record.oauthClientName !== undefined && typeof record.oauthClientName !== "string") ||
    (record.oauthClientSecretHash !== undefined &&
      (typeof record.oauthClientSecretHash !== "string" ||
        !/^[a-f0-9]{64}$/u.test(record.oauthClientSecretHash))) ||
    (record.authProvider !== undefined && typeof record.authProvider !== "string") ||
    (record.presetId !== undefined && typeof record.presetId !== "string")
  ) {
    throw new Error("Invalid pending MCP credential cleanup.");
  }
  // Journals written before credentials stopped being bound to env/header
  // values still carry their hashes; compare them as the canonical identity.
  const {
    envHash: _env,
    headersHash: _headers,
    oauthClientSecretHash: _secret,
    oauthClientName: _name,
    ...identity
  } = structuredClone(record);
  return identity as unknown as McpCredentialConnectionSnapshot;
}

export function mcpCredentialConnectionSnapshot(
  server: McpServer,
): McpCredentialConnectionSnapshot {
  return {
    id: server.id,
    transport: server.transport,
    ...(server.url !== undefined ? { url: server.url } : {}),
    ...(server.command !== undefined ? { command: server.command } : {}),
    ...(server.args !== undefined ? { args: structuredClone(server.args) } : {}),
    ...(server.env !== undefined ? { envHash: secretMapHash(server.env) } : {}),
    ...(server.headers !== undefined ? { headersHash: secretMapHash(server.headers) } : {}),
    ...(server.oauth !== undefined ? { oauth: server.oauth } : {}),
    ...(server.authServerMetadataUrl !== undefined
      ? { authServerMetadataUrl: server.authServerMetadataUrl }
      : {}),
    ...(server.oauthClientId !== undefined ? { oauthClientId: server.oauthClientId } : {}),
    ...(server.oauthClientSecret !== undefined
      ? {
          oauthClientSecretHash: createHash("sha256")
            .update(server.oauthClientSecret)
            .digest("hex"),
        }
      : {}),
    ...(server.authProvider !== undefined ? { authProvider: server.authProvider } : {}),
    ...(server.presetId !== undefined ? { presetId: server.presetId } : {}),
  };
}

/**
 * The connection identity stored credentials are bound to: OAuth sessions,
 * provider grants, preset API keys and the cleanup journal. It leaves out the
 * env and header values. None of those credentials is bound to them, and how
 * those values are stored (plain text in config.json or a keychain marker) must
 * not decide whether credentials survive. Changing a value still changes the
 * full credential snapshot, which Bot grants, schedule bindings and connection
 * leases use.
 */
export function mcpCredentialCleanupSnapshot(server: McpServer): McpCredentialConnectionSnapshot {
  const {
    envHash: _env,
    headersHash: _headers,
    oauthClientSecretHash: _secret,
    ...identity
  } = mcpCredentialConnectionSnapshot(server);
  return identity;
}

/** The binding a preset's API key is saved and read against. */
export function mcpPresetKeyBinding(server: McpServer): string {
  return JSON.stringify(mcpCredentialCleanupSnapshot(server));
}

export function sameMcpCredentialConnection(
  left: McpCredentialConnectionSnapshot | null,
  right: McpCredentialConnectionSnapshot | null,
): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

/**
 * Connection identity for approvals that outlive a session (Bot grants and
 * schedule bindings). Unlike the runtime snapshot it leaves out the display
 * name, description, and enabled flag, so renaming or re-describing a server
 * keeps its approvals. Every caller checks enablement separately.
 */
export function mcpAuthorityConnectionSnapshot(server: McpServer): McpCredentialConnectionSnapshot {
  return mcpCredentialConnectionSnapshot(server);
}

export function mcpRuntimeConnectionSnapshot(server: McpServer): McpRuntimeConnectionSnapshot {
  return {
    ...mcpCredentialConnectionSnapshot(server),
    name: server.name,
    ...(server.description !== undefined ? { description: server.description } : {}),
    enabled: server.enabled,
    ...mcpRuntimeExposureFields(server),
  };
}

function mcpRuntimeExposureFields(
  server: McpServer,
): Pick<McpRuntimeConnectionSnapshot, "exposure" | "hiddenTools"> {
  const exposure = mcpServerExposure(server);
  const hiddenTools = [...new Set(server.hiddenTools ?? [])].sort();
  return {
    ...(exposure !== "auto" ? { exposure } : {}),
    ...(hiddenTools.length ? { hiddenTools } : {}),
  };
}

export function sameMcpRuntimeConnection(
  left: McpRuntimeConnectionSnapshot | null,
  right: McpRuntimeConnectionSnapshot | null,
): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

export async function replaceMcpCredentialAfterDisconnect<R>(
  disconnect: () => Promise<void>,
  replace: () => Promise<R>,
): Promise<R> {
  await disconnect();
  return replace();
}

export function pendingMcpCredentialCleanupForSave(
  current: McpServer | undefined,
  targetServer: McpServer,
): PendingMcpCredentialCleanupV1 | null {
  if (!current) return null;
  const previous = mcpCredentialCleanupSnapshot(current);
  const target = mcpCredentialCleanupSnapshot(targetServer);
  if (sameMcpCredentialConnection(previous, target)) return null;
  return {
    version: 1,
    kind: current.oauth && !targetServer.oauth ? "disable-oauth" : "replace",
    serverId: targetServer.id,
    previous,
    target,
  };
}

export function pendingMcpCredentialCleanupForRemove(
  current: McpServer | undefined,
  serverId: string,
): PendingMcpCredentialCleanupV1 | null {
  if (!current) return null;
  return {
    version: 1,
    kind: "remove",
    serverId,
    previous: mcpCredentialCleanupSnapshot(current),
    target: null,
  };
}

export function parsePendingMcpCredentialCleanup(value: unknown): PendingMcpCredentialCleanupV1 {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Invalid pending MCP credential cleanup.");
  }
  const record = value as Record<string, unknown>;
  if (
    record.version !== 1 ||
    (record.kind !== "remove" && record.kind !== "disable-oauth" && record.kind !== "replace") ||
    typeof record.serverId !== "string" ||
    record.serverId.length === 0 ||
    record.serverId.length > 256
  ) {
    throw new Error("Invalid pending MCP credential cleanup.");
  }
  const previous = parseSnapshot(record.previous);
  const target = parseSnapshot(record.target);
  if (previous?.id !== record.serverId || (target !== null && target.id !== record.serverId)) {
    throw new Error("Invalid pending MCP credential cleanup.");
  }
  return {
    version: 1,
    kind: record.kind,
    serverId: record.serverId,
    previous,
    target,
  };
}

export type McpCredentialCleanupResolution =
  | { resolved: false; clearOAuth: false; clearPresetKey: false }
  | { resolved: true; clearOAuth: boolean; clearPresetKey: boolean };

export function mcpCredentialCleanupAfterConfig(
  pending: PendingMcpCredentialCleanupV1,
  current: McpServer | undefined,
): McpCredentialCleanupResolution {
  const snapshot = current ? mcpCredentialCleanupSnapshot(current) : null;
  if (sameMcpCredentialConnection(snapshot, pending.previous)) {
    return { resolved: true, clearOAuth: false, clearPresetKey: false };
  }
  const reachedIntendedTarget = sameMcpCredentialConnection(snapshot, pending.target);
  return {
    resolved: true,
    clearOAuth: true,
    // Disabling OAuth alone preserves an API-key preset only at the exact
    // intended target. If the file advanced again while the journal was
    // pending, fail closed and clear every credential from the old identity.
    clearPresetKey: pending.kind !== "disable-oauth" || !reachedIntendedTarget,
  };
}

/**
 * The cleanup an observed config transition needs (as the portable-config
 * listener sees it), or null when no stored credential's identity changed.
 * Moving env/header values into the keychain is never a credential change.
 */
export function externalMcpCredentialCleanupKind(
  before: McpServer,
  after: McpServer | undefined,
): PendingMcpCredentialCleanupV1["kind"] | null {
  const previous = mcpCredentialCleanupSnapshot(before);
  const target = after ? mcpCredentialCleanupSnapshot(after) : null;
  if (sameMcpCredentialConnection(previous, target)) return null;
  return !after ? "remove" : before.oauth && !after.oauth ? "disable-oauth" : "replace";
}

/**
 * Whether an external portable-config transition added, removed, or changed
 * any MCP server's runtime-visible configuration (including enablement and
 * tool exposure, which alter Bot connect-card readiness even without a live
 * client or stored credential change).
 */
export function externalMcpRuntimeConfigChanged(
  previous: readonly McpServer[],
  current: readonly McpServer[],
): boolean {
  const previousById = new Map(previous.map((server) => [server.id, server]));
  const currentById = new Map(current.map((server) => [server.id, server]));
  if (previousById.size !== currentById.size) return true;
  for (const [id, before] of previousById) {
    const after = currentById.get(id);
    if (!after) return true;
    if (
      !sameMcpRuntimeConnection(
        mcpRuntimeConnectionSnapshot(before),
        mcpRuntimeConnectionSnapshot(after),
      )
    ) {
      return true;
    }
  }
  return false;
}

export interface ReconcileExternalMcpTransitionDeps {
  reconcilePending(notifyConnectCards?: boolean): Promise<void>;
  invalidateLease(serverId: string): void;
  suspendOAuth(serverId: string): () => void;
  disconnect(serverId: string): Promise<void>;
  writePending(pending: PendingMcpCredentialCleanupV1): Promise<void>;
  pruneFieldSecrets(serverId: string, after: McpServer | undefined): Promise<void>;
  refreshConnectCards(): void;
}

export async function reconcileExternalMcpTransition(
  previous: readonly McpServer[],
  current: readonly McpServer[],
  deps: ReconcileExternalMcpTransitionDeps,
): Promise<void> {
  // External reconciliation is bound to the snapshot selected by the
  // watcher's authoritative reload. Do not consume a newer disk edit while
  // applying or committing this transition.
  await deps.reconcilePending(true);
  let mutated = false;
  let notified = false;
  try {
    for (const before of previous) {
      const after = current.find((server) => server.id === before.id);
      const previousRuntime = mcpRuntimeConnectionSnapshot(before);
      const targetRuntime = after ? mcpRuntimeConnectionSnapshot(after) : null;
      if (sameMcpRuntimeConnection(previousRuntime, targetRuntime)) continue;
      const previousSnapshot = mcpCredentialCleanupSnapshot(before);
      const targetSnapshot = after ? mcpCredentialCleanupSnapshot(after) : null;
      // Aiden's own move of unchanged values into the keychain is no credential change.
      const cleanupKind = externalMcpCredentialCleanupKind(before, after);
      // The DataStore cache-publication hook invalidates before the new
      // snapshot becomes visible. Repeat at reconciliation admission so a
      // lease acquired during the publication/reconciliation gap is fenced.
      deps.invalidateLease(before.id);
      const release = deps.suspendOAuth(before.id);
      try {
        await deps.disconnect(before.id);
        if (cleanupKind) {
          await deps.writePending({
            version: 1,
            kind: cleanupKind,
            serverId: before.id,
            previous: previousSnapshot,
            target: targetSnapshot,
          });
          await deps.reconcilePending(false);
          mutated = true;
        }
        // Independently of sign-in cleanup: an edit that drops or renames a
        // stored env/header field (or removes the server) prunes its values
        // against this authoritative config, so restoring the old marker later
        // finds nothing. A failed prune rejects reconciliation, which keeps this
        // transition pending so the next reload retries it.
        if (mcpFieldSecretReferencesChanged(before, after)) {
          await deps.pruneFieldSecrets(before.id, after);
          mutated = true;
        }
      } finally {
        release();
      }
    }
    if (externalMcpRuntimeConfigChanged(previous, current)) {
      notified = true;
      deps.refreshConnectCards();
    }
  } finally {
    if (mutated && !notified) deps.refreshConnectCards();
  }
}
