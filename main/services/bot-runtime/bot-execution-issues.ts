import type { AssistantMessage } from "@earendil-works/pi-ai";
import { BOT_ISSUE_LIMITS, type BotIssueAction } from "../../../renderer/shared/bot-issues.js";
import type { BotIssueService } from "../bot-issues/service.js";
import type { SpendingService } from "../spending-service.js";
import type { BotExecutionClaim } from "../bot-routine-models.js";
import {
  classifyBotProviderError,
  formatBotProviderError,
  type BotProviderErrorSettingsSection,
} from "./bot-error-summary.js";
import { botExecutionSpendingOwner } from "./bot-execution-spending.js";

/**
 * Quiet tries before a blocked run asks the person. A model or sign-in that
 * isn't ready yet (often just after Aiden opens) usually is a few seconds
 * later, so the run is resumed on its own three times over about two minutes.
 * Only then does "Review this run before resuming" appear.
 */
export const BOT_EXECUTION_RETRY_DELAYS_MS = [20_000, 40_000, 60_000] as const;

/** What one quiet try found. */
export type BotExecutionRetryResult =
  /** Resume went through; if the run blocks again, that counts as the next try. */
  | "resumed"
  /** The run is no longer waiting on this block (resumed, dismissed, paused, gone): stop trying. */
  | "moot"
  /** Resume was refused: the block still stands. */
  | "failed";

export interface BotExecutionBlockedDetails {
  settingsSection?: BotProviderErrorSettingsSection;
}

export interface BotExecutionIssueOptions {
  /** Resume the Bot's interrupted run once, as the person's Resume would. */
  retry?(
    botId: string,
    claim: BotExecutionClaim,
    attempt: number,
  ): Promise<BotExecutionRetryResult>;
  setTimer?(fn: () => void, ms: number): { cancel(): void };
  /** Deliver a non-blocking notification when a chat turn fails with a provider error. */
  deliverError?(input: {
    botId: string;
    dedupeKey: string;
    title: string;
    body: string;
  }): Promise<void>;
  /** The Bot's display name for failure notifications. */
  botName?(botId: string): Promise<string | undefined>;
  onError?(botId: string, error: unknown): void;
}

const PROVIDER_ERROR_ISSUE_KEYS = ["execution-error:providers", "execution-error:model"] as const;

/** One actionable cost obligation can block later work without creating duplicate cards. */
export function createBotExecutionIssues(
  issues: Pick<BotIssueService, "raise" | "resolve">,
  spending: Pick<SpendingService, "pendingDispatch">,
  options: BotExecutionIssueOptions = {},
) {
  /** Per claim: quiet tries already scheduled, and the one waiting to run. */
  const retries = new Map<string, { attempts: number; timer?: { cancel(): void } }>();

  function forget(claimId: string): void {
    retries.get(claimId)?.timer?.cancel();
    retries.delete(claimId);
  }

  async function raise(
    botId: string,
    claim: BotExecutionClaim,
    message: string,
    dispatchId?: string,
    details?: BotExecutionBlockedDetails,
  ): Promise<void> {
    // A cost decision and a blocked routine wait on the person. A chat run's
    // block is a heads-up: its "Interrupted" card with Resume is already there.
    const quiet = dispatchId === undefined && claim.routineId === undefined;
    const actions: BotIssueAction[] = details?.settingsSection
      ? dispatchId
        ? [{ kind: "open_chat" }, { kind: "open_settings", section: details.settingsSection }]
        : [{ kind: "open_settings", section: details.settingsSection }]
      : [{ kind: "open_chat" }];
    await issues.raise({
      botId,
      kind: "preflight_failed",
      dedupeKey: dispatchId ? `execution-cost:${dispatchId}` : `execution:${claim.id}`,
      title: "Review this run before resuming",
      body: message,
      ...(claim.routineId ? { routineId: claim.routineId } : {}),
      actions,
      ...(quiet ? { quiet: true } : {}),
    });
  }

  async function blocked(
    botId: string,
    claim: BotExecutionClaim,
    message: string,
    kind: "spending_unknown" | "unavailable",
    details?: BotExecutionBlockedDetails,
  ): Promise<void> {
    const pending =
      kind === "spending_unknown"
        ? await spending.pendingDispatch(botExecutionSpendingOwner(claim))
        : undefined;
    // An uncertain provider cost is the person's decision: it is never retried.
    if (pending || !options.retry || !options.setTimer) {
      forget(claim.id);
      await raise(botId, claim, message, pending?.dispatchId, details);
      return;
    }
    const state = retries.get(claim.id) ?? { attempts: 0 };
    state.timer?.cancel();
    const attempt = state.attempts;
    if (attempt >= BOT_EXECUTION_RETRY_DELAYS_MS.length) {
      forget(claim.id);
      await raise(botId, claim, message, undefined, details);
      return;
    }
    state.attempts = attempt + 1;
    retries.set(claim.id, state);
    state.timer = options.setTimer(() => {
      if (retries.get(claim.id) !== state) return;
      delete state.timer;
      // A resume that blocks again re-enters `blocked()` on its own and so
      // counts as the next try there; it must not be counted twice here.
      const untouched = () =>
        retries.get(claim.id) === state &&
        state.attempts === attempt + 1 &&
        state.timer === undefined;
      void options.retry!(botId, claim, attempt + 1)
        .then((result) => {
          if (retries.get(claim.id) !== state) return;
          if (result === "moot") forget(claim.id);
          // Refused outright: the block still stands, so it counts as the next try.
          else if (result === "failed" && untouched())
            return blocked(botId, claim, message, kind, details);
          return undefined;
        })
        .catch((error: unknown) => {
          options.onError?.(botId, error);
          if (untouched()) return blocked(botId, claim, message, kind, details);
          return undefined;
        })
        .catch((error: unknown) => options.onError?.(botId, error));
    }, BOT_EXECUTION_RETRY_DELAYS_MS[attempt]!);
  }

  /**
   * Surface a settled provider error to the person: actionable provider/model
   * failures become a Needs-you issue with direct settings navigation and a
   * notification; other chat-turn failures notify with the exact error summary.
   */
  async function providerError(
    botId: string,
    claim: BotExecutionClaim,
    message: AssistantMessage,
  ): Promise<void> {
    // Routines already raise and deliver their own recovery issues.
    if (claim.routineId !== undefined) return;
    const raw = message.errorMessage;
    if (typeof raw !== "string" || !raw.trim()) return;
    const formatted = formatBotProviderError(raw, { maxChars: BOT_ISSUE_LIMITS.bodyChars });
    if (!formatted) return;
    const classified = classifyBotProviderError(message);
    if (classified.settingsSection) {
      await issues.raise({
        botId,
        kind: "preflight_failed",
        dedupeKey: `execution-error:${classified.settingsSection}`,
        title: classified.issueTitle,
        body: formatted,
        actions: [{ kind: "open_settings", section: classified.settingsSection }],
      });
      return;
    }
    if (!options.deliverError) return;
    const name = (await options.botName?.(botId))?.trim();
    const title = name ? `${name}: ${classified.issueTitle}` : classified.issueTitle;
    await options.deliverError({
      botId,
      dedupeKey: `provider-error:${claim.requestId}`,
      title,
      body: formatted,
    });
  }

  return {
    blocked,
    providerError,
    async settled(botId: string, claim: BotExecutionClaim) {
      forget(claim.id);
      await issues.resolve(botId, `execution:${claim.id}`, "fixed");
      for (const key of PROVIDER_ERROR_ISSUE_KEYS) await issues.resolve(botId, key, "fixed");
    },
    async dismissed(botId: string, claim: BotExecutionClaim) {
      forget(claim.id);
      await issues.resolve(botId, `execution:${claim.id}`, "dismissed");
    },
    async acknowledged(botId: string, dispatchId: string) {
      await issues.resolve(botId, `execution-cost:${dispatchId}`, "fixed");
    },
  };
}
