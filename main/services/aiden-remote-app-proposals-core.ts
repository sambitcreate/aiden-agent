// Electron-free core for Remote API rev 75 host-owned 1-click App Proposals.

import {
  parseAppProposalRefs,
  scrubSecretValues,
  type AppProposalDecisionInput,
  type AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";

export interface RemoteAppProposalAuthority {
  deviceId: string;
  current(): boolean;
  capabilities: ReadonlySet<AidenRemoteCapability>;
  authorize(): Promise<void>;
}

const DIGEST_PATTERN = /^[a-f0-9]{64}$/u;
const SCOPE_ID_PATTERN = /^[A-Za-z0-9_-]{1,64}$/u;
const SECRET_KEY_PATTERN = /^[A-Za-z0-9._:-]{1,64}$/u;
const FORBIDDEN_SECRET_KEYS = new Set(["__proto__", "constructor", "prototype"]);
const ALLOWED_DECISION_KEYS = new Set(["decision", "digest", "scopeId", "secrets"]);
const MAX_SECRET_KEYS = 8;
const MAX_SECRET_VALUE_CHARS = 16_384;
const MAX_TOTAL_SECRET_CHARS = 24_576;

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
        FORBIDDEN_SECRET_KEYS.has(k) ||
        !SECRET_KEY_PATTERN.test(k) ||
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
  async function loadTarget(
    authority: RemoteAppProposalAuthority,
    chatId: string,
    proposalId: string,
  ) {
    if (!authority.capabilities.has("app-controls:read")) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        "This device does not have permission to read proposals.",
        403,
      );
    }
    await authority.authorize();
    if (!authority.current() || !(await deps.isRemoteControlsEnabled())) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        "Allow paired-device chat controls in Aiden Agent on your computer first, in Settings → Approvals → Controls in chat.",
        403,
      );
    }
    // Check O(1) in-memory proposal cache BEFORE loading full chat transcript from disk.
    const view = await deps.getProposal(proposalId);
    if (!view || view.chatId !== chatId || !authority.current()) {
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
      const refs = parseAppProposalRefs(message.appProposals);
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
      return view;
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
      if (decision.decision === "approve" && view.remoteSupported !== true) {
        throw new AidenRemoteServiceError(
          "capability_denied",
          "Finish this approval on your computer.",
          403,
        );
      }
      // Re-check paired controls right before entering commit to close TOCTOU window.
      if (!authority.current() || !(await deps.isRemoteControlsEnabled())) {
        throw new AidenRemoteServiceError(
          "capability_denied",
          "Paired-device chat controls were turned off on your computer.",
          403,
        );
      }
      try {
        return await deps.respondProposal(decision, {
          remote: true,
          isCurrent: authority.current,
          expectedChatId: chatId,
          expectedWorkspaceId: chat.workspaceId,
        });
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
