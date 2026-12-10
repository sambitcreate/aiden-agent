import { randomUUID } from "node:crypto";
import {
  ASK_USER_QUESTION_VERSION,
  parseAskUserQuestionResponse,
  type AskUserQuestionAnswerStatus,
  type AskUserQuestionPromptV1,
  type AskUserQuestionResponseV1,
  type AskUserQuestionV1,
} from "../../renderer/shared/ask-user-question.js";

interface PendingQuestionnaire {
  prompt: AskUserQuestionPromptV1;
  ownerDocumentId: string;
  deadline?: number;
  settle(response: AskUserQuestionResponseV1, by?: AskUserQuestionSettledBy): void;
}

/**
 * Who settled a prompt: its owner answered or closed it, or the host ended it
 * (deadline, Stop, a closed window, quit).
 */
export type AskUserQuestionSettledBy = "owner" | "host";

/**
 * Prompts that stopped waiting at their deadline. Kept briefly so an owner's
 * late answer is reported as expired (and can become a follow-up message)
 * instead of looking like an ownership failure.
 */
const MAX_EXPIRED_PROMPTS = 64;

export type AskUserQuestionRespondOutcome = AskUserQuestionAnswerStatus | "rejected";

/**
 * One prompt's lifetime. `publishing` is separate from `published` because a
 * publish callback can settle its own prompt before it returns, or even before
 * it throws. That prompt may have been shown, so it is withdrawn once the
 * callback ends.
 */
type QuestionPromptPhase = "admitted" | "publishing" | "published" | "settled";

export class AskUserQuestionCoordinator {
  private readonly pending = new Map<string, PendingQuestionnaire>();
  private readonly expired = new Map<string, string>();
  private readonly detachedStreams = new Set<string>();
  private stopped = false;

  constructor(
    private readonly publish: (prompt: AskUserQuestionPromptV1) => void,
    /** Called once when a published prompt settles for any reason. */
    private readonly withdraw?: (
      promptId: string,
      response: AskUserQuestionResponseV1,
      settledBy: AskUserQuestionSettledBy,
    ) => void,
    /**
     * Called when a prompt is refused unpublished because its stream was
     * detached first: nobody saw it, and the agent is told it was cancelled.
     */
    private readonly onShortCircuited?: (prompt: AskUserQuestionPromptV1) => void,
  ) {}

  private shortCircuited(prompt: AskUserQuestionPromptV1): void {
    try {
      this.onShortCircuited?.(prompt);
    } catch {
      // Advisory bookkeeping; the request still settles.
    }
  }

  request(
    descriptor: {
      streamId: string;
      toolCallId: string;
      questions: AskUserQuestionV1[];
      /** Stop waiting after this long and tell the agent no answer arrived. */
      timeoutMs?: number;
    },
    ownerDocumentId: string,
    signal?: AbortSignal,
  ): Promise<AskUserQuestionResponseV1> {
    const { timeoutMs, ...fields } = descriptor;
    const deadline =
      timeoutMs !== undefined && Number.isFinite(timeoutMs) && timeoutMs > 0
        ? Date.now() + timeoutMs
        : undefined;
    const prompt: AskUserQuestionPromptV1 = {
      version: ASK_USER_QUESTION_VERSION,
      promptId: `q-${randomUUID()}`,
      ...fields,
      ...(deadline !== undefined ? { expiresAt: new Date(deadline).toISOString() } : {}),
    };
    const cancelled = (): AskUserQuestionResponseV1 => ({
      version: ASK_USER_QUESTION_VERSION,
      promptId: prompt.promptId,
      cancelled: true,
      answers: [],
    });
    if (this.stopped || signal?.aborted) return Promise.resolve(cancelled());
    if (this.detachedStreams.has(prompt.streamId)) {
      this.shortCircuited(prompt);
      return Promise.resolve(cancelled());
    }
    return new Promise<AskUserQuestionResponseV1>((resolve) => {
      let phase: QuestionPromptPhase = "admitted";
      let settledWhilePublishing:
        | { response: AskUserQuestionResponseV1; by: AskUserQuestionSettledBy }
        | undefined;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const aborted = () => finish(cancelled());
      const withdrawPrompt = (
        response: AskUserQuestionResponseV1,
        by: AskUserQuestionSettledBy,
      ) => {
        try {
          this.withdraw?.(prompt.promptId, response, by);
        } catch {
          // Withdrawal is advisory row-state bookkeeping; the prompt still settles.
        }
      };
      const entryRef: { current?: PendingQuestionnaire } = {};
      const finish = (
        response: AskUserQuestionResponseV1,
        by: AskUserQuestionSettledBy = "host",
      ) => {
        if (phase === "settled") return;
        const priorPhase = phase;
        phase = "settled";
        if (timer) clearTimeout(timer);
        this.pending.delete(prompt.promptId);
        signal?.removeEventListener("abort", aborted);
        if (response.timedOut) {
          this.rememberExpired(
            prompt.promptId,
            entryRef.current?.ownerDocumentId ?? ownerDocumentId,
          );
        }
        if (priorPhase === "published") withdrawPrompt(response, by);
        if (priorPhase === "publishing") settledWhilePublishing = { response, by };
        resolve(response);
      };
      const entry: PendingQuestionnaire = {
        prompt,
        ownerDocumentId,
        ...(deadline !== undefined ? { deadline } : {}),
        settle: finish,
      };
      entryRef.current = entry;
      this.pending.set(prompt.promptId, entry);
      signal?.addEventListener("abort", aborted, { once: true });
      if (signal?.aborted) {
        aborted();
        return;
      }
      if (this.detachedStreams.has(prompt.streamId)) {
        this.shortCircuited(prompt);
        aborted();
        return;
      }
      if (deadline !== undefined) {
        timer = setTimeout(() => finish(timedOut(prompt.promptId)), deadline - Date.now());
        timer.unref?.();
      }
      phase = "publishing";
      try {
        this.publish(prompt);
      } catch {
        if (!settledWhilePublishing) {
          // Nothing settled it, so treat it as never shown: no withdrawal.
          phase = "admitted";
          finish(cancelled());
          return;
        }
      }
      if (settledWhilePublishing) {
        withdrawPrompt(settledWhilePublishing.response, settledWhilePublishing.by);
      } else {
        phase = "published";
      }
    });
  }

  /**
   * Settle a prompt from its owner. A prompt whose deadline has passed is
   * settled as timed out even if its timer has not fired yet, so the agent
   * never receives an answer the owner saw as expired.
   */
  respondWithOutcome(
    promptId: string,
    value: unknown,
    ownerDocumentId: string,
  ): AskUserQuestionRespondOutcome {
    const entry = this.pending.get(promptId);
    if (!entry) {
      return this.expired.get(promptId) === ownerDocumentId ? "expired" : "rejected";
    }
    if (entry.ownerDocumentId !== ownerDocumentId) return "rejected";
    if (entry.deadline !== undefined && Date.now() >= entry.deadline) {
      entry.settle(timedOut(promptId));
      return "expired";
    }
    const response = parseAskUserQuestionResponse(value, entry.prompt);
    if (!response) return "rejected";
    entry.settle(response, "owner");
    return "answered";
  }

  /**
   * Host-authority answer for a paired controller holding `runs:control`.
   * Skips the owner-document check; the settlement stays one-shot, so a
   * prompt already settled elsewhere reports `rejected`.
   */
  respondAsHost(promptId: string, value: unknown): AskUserQuestionRespondOutcome {
    const entry = this.pending.get(promptId);
    if (!entry) return "rejected";
    return this.respondWithOutcome(promptId, value, entry.ownerDocumentId);
  }

  /** True when the prompt is no longer waiting because of this owner's call. */
  respond(promptId: string, value: unknown, ownerDocumentId: string): boolean {
    return this.respondWithOutcome(promptId, value, ownerDocumentId) !== "rejected";
  }

  cancelStream(streamId: string): void {
    for (const entry of [...this.pending.values()]) {
      if (entry.prompt.streamId !== streamId) continue;
      entry.settle({
        version: ASK_USER_QUESTION_VERSION,
        promptId: entry.prompt.promptId,
        cancelled: true,
        answers: [],
      });
    }
  }

  detachStream(streamId: string): void {
    this.detachedStreams.add(streamId);
    this.cancelStream(streamId);
  }

  /**
   * Atomically transfer ownership of pending questions for `streamId` from one
   * desktop renderer document to another, returning the active prompts so the
   * new owner can display and answer them cleanly.
   */
  rebindStreamOwner(
    streamId: string,
    fromDocumentId: string,
    toDocumentId: string,
  ): AskUserQuestionPromptV1[] {
    if (this.stopped || this.detachedStreams.has(streamId)) return [];
    const rebound: AskUserQuestionPromptV1[] = [];
    for (const entry of this.pending.values()) {
      if (entry.prompt.streamId !== streamId || entry.ownerDocumentId !== fromDocumentId) continue;
      entry.ownerDocumentId = toDocumentId;
      rebound.push(entry.prompt);
    }
    return rebound;
  }

  releaseStream(streamId: string): void {
    this.cancelStream(streamId);
    this.detachedStreams.delete(streamId);
  }

  shutdown(): void {
    this.stopped = true;
    for (const entry of [...this.pending.values()]) this.cancelStream(entry.prompt.streamId);
    this.detachedStreams.clear();
    this.expired.clear();
  }

  get pendingCount(): number {
    return this.pending.size;
  }

  private rememberExpired(promptId: string, ownerDocumentId: string): void {
    this.expired.set(promptId, ownerDocumentId);
    while (this.expired.size > MAX_EXPIRED_PROMPTS) {
      const oldest = this.expired.keys().next().value;
      if (oldest === undefined) break;
      this.expired.delete(oldest);
    }
  }
}

function timedOut(promptId: string): AskUserQuestionResponseV1 {
  return {
    version: ASK_USER_QUESTION_VERSION,
    promptId,
    cancelled: true,
    answers: [],
    timedOut: true,
  };
}
