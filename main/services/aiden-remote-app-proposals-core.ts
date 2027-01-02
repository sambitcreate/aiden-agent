// Electron-free core for Remote API rev 75 host-owned 1-click App Proposals.

import {
  APP_PROPOSAL_WIRE_BOUNDS,
  REMOTE_APP_PROPOSAL_KINDS,
  inspectUrlForCredentials,
  isWireSafeProposalSecretKey,
  looksLikeSecretValue,
  parseAppProposalRefs,
  scrubSecretValues,
  type AppProposalDecisionInput,
  type AppProposalDetailRow,
  type AppProposalKind,
  type AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";

export interface RemoteAppProposalAuthority {
  deviceId: string;
  current(): boolean;
  capabilities: ReadonlySet<AidenRemoteCapability>;
  authorize(access?: "read" | "write"): Promise<void>;
}

const DIGEST_PATTERN = /^[a-f0-9]{64}$/u;
const SCOPE_ID_PATTERN = /^[A-Za-z0-9_-]{1,64}$/u;
const ALLOWED_DECISION_KEYS = new Set(["decision", "digest", "scopeId", "secrets"]);
const MAX_SECRET_KEYS = APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields;
const MAX_SECRET_VALUE_CHARS = APP_PROPOSAL_WIRE_BOUNDS.maxSecretValueChars;
const MAX_TOTAL_SECRET_CHARS = APP_PROPOSAL_WIRE_BOUNDS.maxTotalSecretChars;

/**
 * Server-side allowlist of proposal kinds permitted to be approved from a paired device,
 * paired with the explicit base capabilities required for each kind.
 *
 * High-privilege or host-local mutations (workspace add/remove/worktree, MCP add/enable/remove,
 * custom provider arbitrary baseUrl/key save/remove, workspace MCP/skill re-enable, hooks, skills,
 * custom agents, bots, shortcuts, app restarts) are NEVER approvable remotely, regardless of
 * any `remoteSupported` flag stored in `app-proposals.json`.
 */
export const REMOTE_APPROVAL_REQUIRED_CAPABILITIES: Readonly<
  Partial<Record<AppProposalKind, readonly AidenRemoteCapability[]>>
> = {
  "provider.settings": ["chat:write", "workspace:manage", "app-controls:respond"],
  "system.spending": ["chat:write", "workspace:manage", "app-controls:respond"],
  "system.web_search": ["chat:write", "workspace:manage", "app-controls:respond"],
};

const SENSITIVE_REMOTE_DETAIL_LABELS = new Set([
  "folder",
  "path",
  "command",
  "content",
  "file",
  "target",
  "env",
  "headers",
  "instructions",
  "scripts covered",
  "url",
  "endpoint",
]);

const ABSOLUTE_HOST_PATH_PATTERN =
  /(?:^|[\s"'=(])(?:\/(?:Users|home|var|private|etc|opt|Volumes|tmp|root|System|Library|Applications)\/|~\/|[A-Za-z]:\\)/u;

function sanitizeDetailValueForRemote(value: string): string {
  let out = value;
  if (/https?:\/\//iu.test(out)) {
    out = out.replace(/https?:\/\/[^\s"'<>]+/giu, (url) => inspectUrlForCredentials(url).maskedUrl);
  }
  if (looksLikeSecretValue(out)) {
    return "[redacted on paired device]";
  }
  if (ABSOLUTE_HOST_PATH_PATTERN.test(out)) {
    return "[hidden host path — view on computer]";
  }
  return out;
}

function hasWebSearchEndpointDetail(view: Pick<AppProposalView, "kind" | "details">): boolean {
  return (
    view.kind === "system.web_search" &&
    view.details.some((row) => row.label.trim().toLowerCase() === "endpoint")
  );
}

/**
 * Strips raw host filesystem paths, commands, file contents, and unmasked secrets from
 * proposal views before returning them over the Remote API. Host-only proposals
 * (`remoteSupported !== true`) never expose sensitive detail rows or secret inputs.
 */
export function sanitizeProposalViewForRemote(view: AppProposalView): AppProposalView {
  const remotelyApprovable =
    view.remoteSupported === true &&
    Object.prototype.hasOwnProperty.call(REMOTE_APPROVAL_REQUIRED_CAPABILITIES, view.kind) &&
    !hasWebSearchEndpointDetail(view);

  const sanitizedDetails: AppProposalDetailRow[] = [];
  for (const row of view.details) {
    const labelKey = row.label.trim().toLowerCase();
    if (SENSITIVE_REMOTE_DETAIL_LABELS.has(labelKey)) {
      if (!remotelyApprovable) continue;
      if (
        labelKey === "folder" ||
        labelKey === "path" ||
        labelKey === "command" ||
        labelKey === "content"
      ) {
        continue;
      }
    }
    if (!remotelyApprovable && row.multiline) {
      continue;
    }
    const cleanValue = sanitizeDetailValueForRemote(row.value);
    if (!remotelyApprovable && cleanValue.startsWith("[")) continue;
    const { collapsible: _collapsible, ...wireRow } = row;
    sanitizedDetails.push({
      ...wireRow,
      value: cleanValue,
    });
  }

  const { externalLink: _externalLink, workspaceHandoff: _workspaceHandoff, ...wireView } = view;

  return {
    ...wireView,
    details: sanitizedDetails,
    remoteSupported: remotelyApprovable,
    ...(remotelyApprovable ? {} : { secretFields: undefined }),
  };
}

export function parseRemoteAppProposalDecision(
  proposalId: string,
  raw: unknown,
): AppProposalDecisionInput {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new AidenRemoteServiceError("invalid_request", "Invalid proposal decision.", 400);
  }
  const input = raw as Record<string, unknown>;
  for (const key of Object.keys(input)) {
    if (!ALLOWED_DECISION_KEYS.has(key)) {
      throw new AidenRemoteServiceError("invalid_request", "Unsupported decision field.", 400);
    }
  }
  if (input.decision !== "approve" && input.decision !== "decline") {
    throw new AidenRemoteServiceError("invalid_request", "Invalid proposal decision.", 400);
  }
  if (typeof input.digest !== "string" || !DIGEST_PATTERN.test(input.digest)) {
    throw new AidenRemoteServiceError("invalid_request", "Invalid proposal digest.", 400);
  }
  let scopeId: string | undefined;
  if (input.scopeId !== undefined) {
    if (typeof input.scopeId !== "string" || !SCOPE_ID_PATTERN.test(input.scopeId)) {
      throw new AidenRemoteServiceError("invalid_request", "Invalid proposal scope.", 400);
    }
    scopeId = input.scopeId;
  }
  let secrets: Record<string, string> | undefined;
  if (input.secrets !== undefined) {
    if (!input.secrets || typeof input.secrets !== "object" || Array.isArray(input.secrets)) {
      throw new AidenRemoteServiceError("invalid_request", "Invalid secrets payload.", 400);
    }
    const entries = Object.entries(input.secrets as Record<string, unknown>);
    if (entries.length > MAX_SECRET_KEYS) {
      throw new AidenRemoteServiceError("invalid_request", "Too many secret fields.", 400);
    }
    let totalChars = 0;
    const bag = Object.create(null) as Record<string, string>;
    for (const [k, v] of entries) {
      if (
        !isWireSafeProposalSecretKey(k) ||
        typeof v !== "string" ||
        v.length > MAX_SECRET_VALUE_CHARS
      ) {
        throw new AidenRemoteServiceError("invalid_request", "Invalid secret field value.", 400);
      }
      totalChars += v.length;
      if (totalChars > MAX_TOTAL_SECRET_CHARS) {
        throw new AidenRemoteServiceError("invalid_request", "Secret payload is too large.", 400);
      }
      bag[k] = v;
    }
    if (entries.length > 0) secrets = bag;
  }
  return {
    proposalId,
    decision: input.decision,
    digest: input.digest,
    ...(scopeId ? { scopeId } : {}),
    ...(secrets ? { secrets } : {}),
  };
}

export interface RemoteAppProposalsDeps {
  isRemoteControlsEnabled(): Promise<boolean>;
  isAppControlPolicyEnabled?(): Promise<boolean>;
  getChat(chatId: string): Promise<
    | {
        id: string;
        botId?: string;
        workspaceId?: string;
        messages: ReadonlyArray<{ role?: string; appProposals?: unknown }>;
      }
    | null
    | undefined
  >;
  getProposal(proposalId: string): Promise<AppProposalView | null>;
  /** Optional live-settings eligibility check (e.g. rejects existing custom Web Search endpoints remotely). */
  isProposalRemotelyEligible?(proposalId: string): Promise<boolean>;
  respondProposal(
    input: AppProposalDecisionInput,
    options: {
      remote: boolean;
      isCurrent: () => boolean;
      expectedChatId: string;
      expectedWorkspaceId?: string;
    },
  ): Promise<AppProposalView>;
}

export function createRemoteAppProposals(deps: RemoteAppProposalsDeps) {
  async function assertRemotePoliciesEnabled(authority: RemoteAppProposalAuthority): Promise<void> {
    if (!authority.current() || !(await deps.isRemoteControlsEnabled())) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        `Allow paired-device chat controls in Aiden Agent on your computer first, in ${settingsPathLabel("appControls")}.`,
        403,
      );
    }
    if (deps.isAppControlPolicyEnabled && !(await deps.isAppControlPolicyEnabled())) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        "App control is turned off on your computer.",
        403,
      );
    }
  }

  async function loadTarget(
    authority: RemoteAppProposalAuthority,
    chatId: string,
    proposalId: string,
  ) {
    if (
      !authority.capabilities.has("app-controls:read") ||
      !authority.capabilities.has("app-proposals:read")
    ) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        "This device does not have permission to read proposals.",
        403,
      );
    }
    await authority.authorize("read");
    await assertRemotePoliciesEnabled(authority);
    // Check O(1) in-memory proposal cache BEFORE loading full chat transcript from disk.
    const view = await deps.getProposal(proposalId);
    if (
      !view ||
      view.chatId !== chatId ||
      !REMOTE_APP_PROPOSAL_KINDS.has(view.kind) ||
      !authority.current()
    ) {
      throw new AidenRemoteServiceError("not_found", "This proposal is unavailable.", 404);
    }
    const chat = await deps.getChat(chatId);
    if (!chat || chat.botId || !authority.current()) {
      throw new AidenRemoteServiceError("not_found", "This proposal is unavailable.", 404);
    }
    // Strict normalized workspace equality (never skip when one side is undefined).
    if (persistedChatWorkspaceId(view.workspaceId) !== persistedChatWorkspaceId(chat.workspaceId)) {
      throw new AidenRemoteServiceError("not_found", "This proposal is unavailable.", 404);
    }
    // Reverse scan: proposals are typically on the newest assistant messages.
    let refExists = false;
    for (let i = chat.messages.length - 1; i >= 0; i -= 1) {
      const message = chat.messages[i]!;
      if (message.role !== "assistant" || message.appProposals === undefined) continue;
      const refs = parseAppProposalRefs(message.appProposals, {
        allowedKinds: REMOTE_APP_PROPOSAL_KINDS,
      });
      if (refs?.some((ref) => ref.id === proposalId)) {
        refExists = true;
        break;
      }
    }
    if (!refExists) {
      throw new AidenRemoteServiceError("not_found", "This proposal is unavailable.", 404);
    }
    return { chat, view };
  }

  return {
    async get(
      authority: RemoteAppProposalAuthority,
      chatId: string,
      proposalId: string,
    ): Promise<AppProposalView> {
      const { view } = await loadTarget(authority, chatId, proposalId);
      const liveEligible =
        view.status === "pending" && deps.isProposalRemotelyEligible
          ? await deps.isProposalRemotelyEligible(proposalId)
          : true;
      return sanitizeProposalViewForRemote(
        liveEligible ? view : { ...view, remoteSupported: false },
      );
    },

    async respond(
      authority: RemoteAppProposalAuthority,
      chatId: string,
      proposalId: string,
      rawBody: unknown,
    ): Promise<AppProposalView> {
      if (!authority.capabilities.has("app-controls:respond")) {
        throw new AidenRemoteServiceError(
          "capability_denied",
          "This device does not have permission to respond to proposals.",
          403,
        );
      }
      // Verify auth, enabled state, and proposal ownership BEFORE validating request body.
      const { chat, view } = await loadTarget(authority, chatId, proposalId);
      const decision = parseRemoteAppProposalDecision(proposalId, rawBody);
      if (decision.decision === "approve") {
        const requiredCapabilities = REMOTE_APPROVAL_REQUIRED_CAPABILITIES[view.kind];
        if (!requiredCapabilities) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Finish this approval on your computer.",
            403,
          );
        }
        for (const required of requiredCapabilities) {
          if (!authority.capabilities.has(required)) {
            throw new AidenRemoteServiceError(
              "capability_denied",
              `This device requires "${required}" permission to approve this proposal.`,
              403,
            );
          }
        }
        // Only enforce live pending-approval eligibility while pending so duplicate
        // retries after settlement still return the durable receipt idempotently.
        if (view.status === "pending") {
          if (view.remoteSupported !== true || hasWebSearchEndpointDetail(view)) {
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Finish this approval on your computer.",
              403,
            );
          }
          const liveEligible = deps.isProposalRemotelyEligible
            ? await deps.isProposalRemotelyEligible(proposalId)
            : true;
          if (!liveEligible) {
            // Re-read status in case another approver settled the card concurrently.
            const latest = await deps.getProposal(proposalId);
            if (latest && latest.status !== "pending") {
              return sanitizeProposalViewForRemote(latest);
            }
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Finish this approval on your computer.",
              403,
            );
          }
          // Pre-mutation re-authorization with write access immediately before commit.
          await authority.authorize("write");
        }
      }
      // Re-check paired controls and app control policy right before entering commit to close TOCTOU window.
      await assertRemotePoliciesEnabled(authority);
      try {
        const settled = await deps.respondProposal(decision, {
          remote: true,
          isCurrent: authority.current,
          expectedChatId: chatId,
          expectedWorkspaceId: chat.workspaceId,
        });
        return sanitizeProposalViewForRemote(settled);
      } catch (error) {
        const rawMsg = scrubSecretValues(
          error instanceof Error ? error.message : "Could not apply proposal.",
          decision.secrets,
        );
        if (/not found/iu.test(rawMsg)) {
          throw new AidenRemoteServiceError("not_found", "This proposal is unavailable.", 404);
        }
        if (
          /must be confirmed on your desktop|only be approved on|not authorized|permission|disabled|owner is no longer active/iu.test(
            rawMsg,
          )
        ) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "This proposal cannot be applied from a paired device right now.",
            403,
          );
        }
        if (/digest|already|changed|workspace no longer|in progress/iu.test(rawMsg)) {
          throw new AidenRemoteServiceError(
            "revision_conflict",
            "This proposal changed or was already settled. Refresh to see its latest status.",
            409,
          );
        }
        // Avoid leaking raw host filesystem paths in unexpected handler errors.
        const safeMsg = rawMsg.replace(/(?:\/[A-Za-z0-9._-]+){2,}/gu, "[path]");
        throw new AidenRemoteServiceError("invalid_request", safeMsg, 400);
      }
    },
  };
}
