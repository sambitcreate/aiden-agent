// Core host-owned App Proposal engine (Electron-free, fully unit-testable).
//
// Proposals are created by agent tools, persisted (WITHOUT secrets), pinned by
// SHA-256 canonical JSON digest, and committed ONLY when an authenticated owner
// approves the matching digest. Secrets submitted from a card flow directly
// into the commit handler in memory and are scrubbed from any error/outcome.

import { createHash, randomUUID } from "node:crypto";
import {
  APP_PROPOSAL_WIRE_BOUNDS,
  canonicalProposalJson,
  isSafeProposalExternalUrl,
  isWireSafeProposalSecretKey,
  scrubSecretValues,
  type AppProposalDecisionInput,
  type AppProposalDetailRow,
  type AppProposalExternalLink,
  type AppProposalKind,
  type AppProposalRef,
  type AppProposalScopeOption,
  type AppProposalSecretField,
  type AppProposalStatus,
  type AppProposalView,
  type AppProposalWorkspaceHandoff,
} from "../../../renderer/shared/app-proposals.js";
import { persistedChatWorkspaceId } from "../../../renderer/shared/chat-workspace.js";

const RETENTION_MS = 30 * 24 * 60 * 60 * 1000;
const MAX_STORED_PROPOSALS = 500;
const MAX_PROPOSAL_PAYLOAD_BYTES = 256 * 1024;
const MAX_STORE_JSON_BYTES = 1800 * 1024;
/** Phones reject a whole card whose outcome is longer than this. */
const MAX_OUTCOME_CHARS = 1000;
const MAX_EXTERNAL_LINK_LABEL_CHARS = 120;
const MAX_HANDOFF_LABEL_CHARS = 120;
const MAX_HANDOFF_TEXT_CHARS = 8_000;
const MAX_HANDOFF_WORKSPACE_ID_CHARS = 128;

export interface StoredAppProposal {
  version: 1;
  id: string;
  chatId: string;
  workspaceId?: string;
  kind: AppProposalKind;
  status: AppProposalStatus;
  title: string;
  summary: string;
  details: AppProposalDetailRow[];
  warnings?: string[];
  digest: string;
  scopeOptions?: Array<AppProposalScopeOption & { payload: unknown }>;
  defaultScopeId?: string;
  secretFields?: AppProposalSecretField[];
  oauthServerId?: string;
  externalLink?: AppProposalExternalLink;
  workspaceHandoff?: AppProposalWorkspaceHandoff;
  approveLabel?: string;
  payload: unknown;
  createdAt: number;
  settledAt?: number;
  outcomeMessage?: string;
  remoteSupported?: boolean;
}

export interface CreateAppProposalInput {
  chatId: string;
  workspaceId?: string;
  kind: AppProposalKind;
  title: string;
  summary: string;
  details: AppProposalDetailRow[];
  warnings?: string[];
  payload: unknown;
  scopeOptions?: Array<{ id: string; label: string; description?: string; payload: unknown }>;
  defaultScopeId?: string;
  secretFields?: AppProposalSecretField[];
  oauthServerId?: string;
  approveLabel?: string;
  remoteSupported?: boolean;
}

export interface AppProposalCommitContext {
  proposal: StoredAppProposal;
  payload: unknown;
  scopeId?: string;
  secrets: Record<string, string>;
  isCurrent: () => boolean;
  remote: boolean;
}

export interface AppProposalCommitResult {
  outcomeMessage: string;
  oauthServerId?: string;
  externalLink?: AppProposalExternalLink;
  workspaceHandoff?: AppProposalWorkspaceHandoff;
}

export type AppProposalCommitHandler = (
  context: AppProposalCommitContext,
) => Promise<AppProposalCommitResult>;

export interface AppProposalServiceDependencies {
  load(): Promise<StoredAppProposal[]>;
  save(items: StoredAppProposal[]): Promise<void>;
  onChanged(event: { chatId: string; proposalId: string; status: AppProposalStatus }): void;
  /** The receipt of an applied proposal could not be written to disk. */
  onSaveFailed?(error: unknown): void;
  now?: () => number;
}

const REMOTELY_ELIGIBLE_PROPOSAL_KINDS = new Set<AppProposalKind>([
  "provider.settings",
  "system.spending",
  "system.web_search",
]);

/**
 * Authoritative payload-derived check for whether a proposal may ever be approved
 * from a paired remote device. Never trusts the mutable persisted `remoteSupported`
 * bit alone: custom Web Search endpoints are always host-only so a tampered pending
 * card cannot approve loopback/private endpoints remotely.
 */
export function isProposalRemotelyEligible(kind: AppProposalKind, payload: unknown): boolean {
  if (!REMOTELY_ELIGIBLE_PROPOSAL_KINDS.has(kind)) return false;
  if (kind === "system.web_search") {
    if (!payload || typeof payload !== "object" || Array.isArray(payload)) return false;
    const data = payload as { endpoint?: unknown; providerId?: unknown };
    if (Object.prototype.hasOwnProperty.call(payload, "endpoint") && data.endpoint !== undefined) {
      return false;
    }
    if (data.providerId === "searxng") {
      return false;
    }
  }
  return true;
}

export function computeProposalDigest(kind: AppProposalKind, payload: unknown): string {
  return createHash("sha256").update(canonicalProposalJson({ kind, payload })).digest("hex");
}

function sanitizeCommitExternalLink(
  link: AppProposalExternalLink | undefined,
  kind: AppProposalKind,
  secrets: Record<string, string>,
): AppProposalExternalLink | undefined {
  if (!link) return undefined;
  const url = link.url?.trim() ?? "";
  if (!isSafeProposalExternalUrl(url, kind)) return undefined;
  const scrubbedUrl = scrubSecretValues(url, secrets);
  if (!isSafeProposalExternalUrl(scrubbedUrl, kind)) return undefined;
  const label = scrubSecretValues(link.label ?? "", secrets)
    .replace(/\s+/gu, " ")
    .trim()
    .slice(0, MAX_EXTERNAL_LINK_LABEL_CHARS);
  if (!label) return undefined;
  return { label, url: scrubbedUrl };
}

function sanitizeCommitWorkspaceHandoff(
  handoff: AppProposalWorkspaceHandoff | undefined,
  secrets: Record<string, string>,
): AppProposalWorkspaceHandoff | undefined {
  if (!handoff) return undefined;
  const label = scrubSecretValues(handoff.label ?? "", secrets)
    .replace(/\s+/gu, " ")
    .trim()
    .slice(0, MAX_HANDOFF_LABEL_CHARS);
  const initialText = scrubSecretValues(handoff.initialText ?? "", secrets)
    .trim()
    .slice(0, MAX_HANDOFF_TEXT_CHARS);
  if (!label || !initialText) return undefined;
  const workspaceId =
    typeof handoff.workspaceId === "string" &&
    handoff.workspaceId.trim().length > 0 &&
    handoff.workspaceId.trim().length <= MAX_HANDOFF_WORKSPACE_ID_CHARS
      ? handoff.workspaceId.trim()
      : undefined;
  return {
    label,
    initialText,
    ...(workspaceId ? { workspaceId } : {}),
  };
}

function toView(item: StoredAppProposal): AppProposalView {
  const effectiveRemoteSupported =
    item.remoteSupported === undefined
      ? undefined
      : item.remoteSupported === true && isProposalRemotelyEligible(item.kind, item.payload);
  const externalLink =
    item.externalLink && isSafeProposalExternalUrl(item.externalLink.url, item.kind)
      ? item.externalLink
      : undefined;
  return {
    version: 1,
    id: item.id,
    chatId: item.chatId,
    ...(item.workspaceId ? { workspaceId: item.workspaceId } : {}),
    kind: item.kind,
    status: item.status,
    title: item.title,
    summary: item.summary,
    details: item.details,
    ...(item.warnings?.length ? { warnings: item.warnings } : {}),
    digest: item.digest,
    ...(item.scopeOptions?.length
      ? {
          scopeOptions: item.scopeOptions.map(({ id, label, description, digest }) => ({
            id,
            label,
            ...(description ? { description } : {}),
            digest,
          })),
        }
      : {}),
    ...(item.defaultScopeId ? { defaultScopeId: item.defaultScopeId } : {}),
    ...(item.secretFields?.length ? { secretFields: item.secretFields } : {}),
    ...(item.oauthServerId ? { oauthServerId: item.oauthServerId } : {}),
    ...(externalLink ? { externalLink } : {}),
    ...(item.workspaceHandoff ? { workspaceHandoff: item.workspaceHandoff } : {}),
    ...(item.approveLabel ? { approveLabel: item.approveLabel } : {}),
    createdAt: item.createdAt,
    ...(item.settledAt !== undefined ? { settledAt: item.settledAt } : {}),
    ...(item.outcomeMessage ? { outcomeMessage: item.outcomeMessage } : {}),
    ...(effectiveRemoteSupported !== undefined
      ? { remoteSupported: effectiveRemoteSupported }
      : {}),
  };
}

export function toProposalRef(view: AppProposalView): AppProposalRef {
  return {
    version: 1,
    id: view.id,
    kind: view.kind,
    title: view.title.slice(0, 200),
    summary: view.summary.slice(0, 600),
    fallback: `${view.title} — ${view.summary}`.slice(0, 600),
  };
}

export class AppProposalService {
  private tail: Promise<unknown> = Promise.resolve();
  private readonly handlers = new Map<AppProposalKind, AppProposalCommitHandler>();
  private readonly inFlightIds = new Set<string>();
  private readonly now: () => number;
  private cache: StoredAppProposal[] | null = null;
  private loading: Promise<StoredAppProposal[]> | null = null;
  private cacheById: Map<string, StoredAppProposal> | null = null;

  constructor(private readonly deps: AppProposalServiceDependencies) {
    this.now = deps.now ?? Date.now;
  }

  registerHandler(kind: AppProposalKind, handler: AppProposalCommitHandler): void {
    this.handlers.set(kind, handler);
  }

  private serialize<T>(work: () => Promise<T>): Promise<T> {
    const run = this.tail.then(work, work);
    this.tail = run.catch(() => undefined);
    return run;
  }

  private async ensureCache(): Promise<StoredAppProposal[]> {
    if (this.cache !== null) return this.cache;
    // Reads are not serialized, so a slow first load must never replace a list
    // that a proposal created meanwhile already belongs to.
    this.loading ??= this.deps.load().finally(() => {
      this.loading = null;
    });
    const loaded = await this.loading;
    if (this.cache === null) this.setCache(loaded);
    return this.cache ?? loaded;
  }

  private setCache(items: StoredAppProposal[]): void {
    this.cache = items;
    this.cacheById = new Map(items.map((item) => [item.id, item]));
  }

  private prune(items: StoredAppProposal[]): StoredAppProposal[] {
    const cutoff = this.now() - RETENTION_MS;
    // Expire both settled AND orphaned pending items past RETENTION_MS so abandoned turns don't leak forever.
    let kept = items.filter((item) => item.createdAt > cutoff);

    // Evict oldest settled proposals ahead of pending ones when exceeding MAX_STORED_PROPOSALS.
    if (kept.length > MAX_STORED_PROPOSALS) {
      const excess = kept.length - MAX_STORED_PROPOSALS;
      let removed = 0;
      const dropIds = new Set<string>();
      for (const item of kept) {
        if (removed >= excess) break;
        if (item.status !== "pending") {
          dropIds.add(item.id);
          removed += 1;
        }
      }
      if (removed < excess) {
        for (const item of kept) {
          if (removed >= excess) break;
          if (!dropIds.has(item.id)) {
            dropIds.add(item.id);
            removed += 1;
          }
        }
      }
      kept = kept.filter((item) => !dropIds.has(item.id));
    }

    // Keep total serialized store safely under DataStore's 2 MiB limit by trimming oldest settled records.
    const sizes = new Map(
      kept.map((item) => [item.id, Buffer.byteLength(JSON.stringify(item), "utf8") + 1]),
    );
    let total = 1;
    for (const size of sizes.values()) total += size;
    if (total <= MAX_STORE_JSON_BYTES) return kept;
    // The newest item is the one being written, so it is never dropped.
    const newest = kept[kept.length - 1];
    const dropped = new Set<string>();
    for (const settledPass of [true, false]) {
      for (const item of kept) {
        if (total <= MAX_STORE_JSON_BYTES) break;
        if (item === newest || (item.status !== "pending") !== settledPass) continue;
        dropped.add(item.id);
        total -= sizes.get(item.id) ?? 0;
      }
    }
    return kept.filter((item) => !dropped.has(item.id));
  }

  async create(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }> {
    return this.serialize(async () => {
      if (input.secretFields?.length) {
        if (input.secretFields.length > APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields) {
          throw new Error(
            `A proposal may define at most ${APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields} secret fields.`,
          );
        }
        const seenKeys = new Set<string>();
        for (const field of input.secretFields) {
          if (!isWireSafeProposalSecretKey(field.key) || seenKeys.has(field.key)) {
            throw new Error(`Invalid or duplicate proposal secret field key "${field.key}".`);
          }
          seenKeys.add(field.key);
        }
      }
      const scopeOptions = input.scopeOptions?.map((opt) => ({
        id: opt.id,
        label: opt.label,
        ...(opt.description ? { description: opt.description } : {}),
        payload: opt.payload,
        digest: computeProposalDigest(input.kind, opt.payload),
      }));
      const defaultScope =
        scopeOptions?.find((o) => o.id === input.defaultScopeId) ?? scopeOptions?.[0];
      const digest = defaultScope
        ? defaultScope.digest
        : computeProposalDigest(input.kind, input.payload);

      const targetPayload = defaultScope ? defaultScope.payload : input.payload;
      const stored: StoredAppProposal = {
        version: 1,
        id: `prop_${randomUUID().replace(/-/g, "").slice(0, 20)}`,
        chatId: input.chatId,
        ...(input.workspaceId ? { workspaceId: input.workspaceId } : {}),
        kind: input.kind,
        status: "pending",
        title: input.title.slice(0, 200),
        summary: input.summary.slice(0, 600),
        details: input.details,
        ...(input.warnings?.length ? { warnings: input.warnings } : {}),
        digest,
        ...(scopeOptions?.length ? { scopeOptions } : {}),
        ...(defaultScope ? { defaultScopeId: defaultScope.id } : {}),
        ...(input.secretFields?.length ? { secretFields: input.secretFields } : {}),
        ...(input.oauthServerId ? { oauthServerId: input.oauthServerId } : {}),
        ...(input.approveLabel ? { approveLabel: input.approveLabel } : {}),
        payload: targetPayload,
        createdAt: this.now(),
        remoteSupported:
          input.remoteSupported === true && isProposalRemotelyEligible(input.kind, targetPayload),
      };
      if (Buffer.byteLength(JSON.stringify(stored), "utf8") > MAX_PROPOSAL_PAYLOAD_BYTES) {
        throw new Error("Proposal payload exceeds the maximum allowed size.");
      }

      const current = [...(await this.ensureCache()), stored];
      const pruned = this.prune(current);
      await this.deps.save(pruned);
      this.setCache(pruned);
      this.deps.onChanged({ chatId: stored.chatId, proposalId: stored.id, status: stored.status });
      const view = toView(stored);
      return { view, ref: toProposalRef(view) };
    });
  }

  async get(proposalId: string): Promise<AppProposalView | null> {
    await this.ensureCache();
    const found = this.cacheById?.get(proposalId);
    return found ? toView(found) : null;
  }

  /** Internal main-process lookup for deriving live policy eligibility from the persisted payload. */
  async getPayload(
    proposalId: string,
  ): Promise<{ kind: AppProposalKind; payload: unknown } | null> {
    await this.ensureCache();
    const found = this.cacheById?.get(proposalId);
    return found ? { kind: found.kind, payload: found.payload } : null;
  }

  async list(filter?: { chatId?: string; status?: AppProposalStatus }): Promise<AppProposalView[]> {
    const items = await this.ensureCache();
    return items
      .filter(
        (item) =>
          (!filter?.chatId || item.chatId === filter.chatId) &&
          (!filter?.status || item.status === filter.status),
      )
      .map(toView);
  }

  async respond(
    input: AppProposalDecisionInput,
    options: {
      isCurrent: () => boolean;
      remote?: boolean;
      expectedChatId?: string;
      expectedWorkspaceId?: string;
    },
  ): Promise<AppProposalView> {
    const secrets = input.secrets ?? {};

    // Phase 1 (serialized): validate, check digest, and reserve in-flight lock so handler I/O never deadlocks other proposals.
    const prepared = await this.serialize(async () => {
      if (!options.isCurrent()) throw new Error("Proposal owner is no longer active.");
      const items = [...(await this.ensureCache())];
      const index = items.findIndex((item) => item.id === input.proposalId);
      if (index === -1) throw new Error("Proposal was not found.");
      const proposal = items[index]!;
      if (options.expectedChatId && proposal.chatId !== options.expectedChatId) {
        throw new Error("Proposal does not belong to this chat.");
      }
      if (
        options.expectedChatId &&
        persistedChatWorkspaceId(proposal.workspaceId) !==
          persistedChatWorkspaceId(options.expectedWorkspaceId)
      ) {
        throw new Error("Proposal workspace no longer matches this chat.");
      }
      if (proposal.status !== "pending") {
        return { settled: toView(proposal) } as const;
      }
      if (this.inFlightIds.has(proposal.id)) {
        throw new Error("This proposal is already being applied.");
      }

      if (input.decision === "decline") {
        const validDigests = new Set<string>([
          computeProposalDigest(proposal.kind, proposal.payload),
          ...(proposal.scopeOptions?.map((o) => computeProposalDigest(proposal.kind, o.payload)) ??
            []),
        ]);
        if (!validDigests.has(input.digest)) {
          throw new Error("Proposal digest mismatch. Refresh the card before declining.");
        }
        const updated: StoredAppProposal = {
          ...proposal,
          status: "declined",
          settledAt: this.now(),
          outcomeMessage: "Declined.",
        };
        items[index] = updated;
        const pruned = this.prune(items);
        await this.deps.save(pruned);
        this.setCache(pruned);
        this.deps.onChanged({
          chatId: updated.chatId,
          proposalId: updated.id,
          status: updated.status,
        });
        return { settled: toView(updated) } as const;
      }

      // Resolve scope option and strictly recompute + verify SHA-256 digest before executing commit.
      let targetPayload = proposal.payload;
      let expectedDigest = proposal.digest;
      let selectedScopeId = proposal.defaultScopeId;
      if (proposal.scopeOptions?.length) {
        const matchedScope = input.scopeId
          ? proposal.scopeOptions.find((opt) => opt.id === input.scopeId)
          : (proposal.scopeOptions.find((opt) => opt.id === proposal.defaultScopeId) ??
            proposal.scopeOptions[0]);
        if (!matchedScope) throw new Error("Unknown proposal scope option.");
        targetPayload = matchedScope.payload;
        expectedDigest = matchedScope.digest;
        selectedScopeId = matchedScope.id;
      }
      if (
        options.remote &&
        (proposal.remoteSupported !== true ||
          !isProposalRemotelyEligible(proposal.kind, targetPayload))
      ) {
        throw new Error("This proposal must be confirmed on your desktop computer.");
      }
      const recomputedDigest = computeProposalDigest(proposal.kind, targetPayload);
      if (recomputedDigest !== expectedDigest || input.digest !== recomputedDigest) {
        throw new Error("Proposal digest mismatch. Refresh the card before approving.");
      }

      // Validate required secret fields before invoking handler.
      for (const field of proposal.secretFields ?? []) {
        if (field.required && !secrets[field.key]?.trim()) {
          throw new Error(`${field.label} is required before approving.`);
        }
      }

      const handler = this.handlers.get(proposal.kind);
      if (!handler) {
        throw new Error(`No handler is registered for proposal kind "${proposal.kind}".`);
      }

      this.inFlightIds.add(proposal.id);
      return {
        settled: undefined,
        proposal,
        targetPayload,
        selectedScopeId,
        handler,
      } as const;
    });

    if (prepared.settled !== undefined) {
      return prepared.settled;
    }

    // Phase 2 (outside global lock): run handler I/O / OS dialogs without blocking unrelated proposals.
    try {
      const commitResult = await prepared.handler({
        proposal: prepared.proposal,
        payload: prepared.targetPayload,
        scopeId: prepared.selectedScopeId,
        secrets,
        isCurrent: options.isCurrent,
        remote: options.remote === true,
      });

      // Phase 3 (serialized): persist settled receipt.
      return await this.serialize(async () => {
        const items = [...(await this.ensureCache())];
        const index = items.findIndex((item) => item.id === prepared.proposal.id);
        const safeExternalLink = sanitizeCommitExternalLink(
          commitResult.externalLink,
          prepared.proposal.kind,
          secrets,
        );
        const safeWorkspaceHandoff = sanitizeCommitWorkspaceHandoff(
          commitResult.workspaceHandoff,
          secrets,
        );
        const updated: StoredAppProposal = {
          ...(index !== -1 ? items[index]! : prepared.proposal),
          status: "approved",
          settledAt: this.now(),
          outcomeMessage: scrubSecretValues(commitResult.outcomeMessage, secrets).slice(
            0,
            MAX_OUTCOME_CHARS,
          ),
          ...(commitResult.oauthServerId ? { oauthServerId: commitResult.oauthServerId } : {}),
          ...(safeExternalLink ? { externalLink: safeExternalLink } : {}),
          ...(safeWorkspaceHandoff ? { workspaceHandoff: safeWorkspaceHandoff } : {}),
        };
        if (index !== -1) items[index] = updated;
        else items.push(updated);
        const pruned = this.prune(items);
        // The change is already made. If its receipt cannot be written, still settle
        // the card for this session: a pending card would let it be applied twice.
        this.setCache(pruned);
        await this.deps.save(pruned).catch((error: unknown) => this.deps.onSaveFailed?.(error));
        this.deps.onChanged({
          chatId: updated.chatId,
          proposalId: updated.id,
          status: updated.status,
        });
        return toView(updated);
      });
    } catch (error) {
      const rawMessage = error instanceof Error ? error.message : String(error);
      const safeMessage = scrubSecretValues(rawMessage, secrets);
      throw new Error(safeMessage);
    } finally {
      this.inFlightIds.delete(prepared.proposal.id);
    }
  }
}
