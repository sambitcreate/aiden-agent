import type { InlineExtension } from "@earendil-works/pi-coding-agent";
import { AskUserQuestionCoordinator, type AskUserQuestionRespondOutcome } from "../../../main/services/ask-user-question-coordinator.js";
import { createAskUserQuestionExtension, resolveAskUserQuestionTimeoutMs } from "../../../main/services/ask-user-question-extension.js";
import type { ChatGenerationOwner } from "../../../main/services/chat-generation-owner.js";
import type { AskUserQuestionPromptV1, AskUserQuestionResponseV1 } from "../../../renderer/shared/ask-user-question.js";

type Outcome = "answered" | "cancelled" | "expired";
interface PublishedQuestion { raised: boolean; reported: boolean; releaseWait(): void; }
interface OwnerBinding {
  owner: ChatGenerationOwner;
  signal: AbortSignal;
  publish(prompt: AskUserQuestionPromptV1): void;
  waiting?(): () => void;
  invalidate(): void;
  removeOwnerListener(): void;
}

/** Shared questionnaire semantics with the daemon's generation/attention boundary. */
export function createDaemonQuestions(options: {
  raised(prompt: AskUserQuestionPromptV1): void;
  resolved(promptId: string, outcome: Outcome): void;
}) {
  const owners = new Map<string, OwnerBinding>();
  const published = new Map<string, PublishedQuestion>();
  let closed = false;
  const report = (id: string, response: AskUserQuestionResponseV1) => {
    const question = published.get(id);
    if (!question?.raised || question.reported) return;
    question.reported = true;
    try { question.releaseWait(); }
    finally { options.resolved(id, response.timedOut ? "expired" : response.cancelled ? "cancelled" : "answered"); }
  };
  const coordinator = new AskUserQuestionCoordinator((prompt) => {
    const binding = owners.get(prompt.streamId);
    if (!binding || binding.signal.aborted || binding.owner.isDestroyed()) throw new Error("The question's generation owner is no longer active.");
    const releaseWait = binding.waiting?.() ?? (() => {});
    if (binding.signal.aborted || binding.owner.isDestroyed()) { releaseWait(); throw new Error("The question's generation owner is no longer active."); }
    const question = { raised: true, reported: false, releaseWait };
    published.set(prompt.promptId, question);
    // Mark before callbacks: a callback may change attention and then throw,
    // or answer synchronously before the coordinator records publication.
    options.raised(prompt);
    if (owners.get(prompt.streamId) !== binding || binding.signal.aborted || binding.owner.isDestroyed()) throw new Error("The question's generation owner is no longer active.");
    binding.publish(prompt);
  }, report);

  return {
    bind(input: { streamId: string; owner: ChatGenerationOwner; signal: AbortSignal; publish(prompt: AskUserQuestionPromptV1): void; waiting?(): () => void }) {
      if (closed || owners.has(input.streamId) || input.signal.aborted || input.owner.isDestroyed()) throw new Error("The question's generation owner is unavailable.");
      const invalidated = new AbortController();
      const binding: OwnerBinding = { owner: input.owner, signal: AbortSignal.any([input.signal, invalidated.signal]), publish: input.publish, waiting: input.waiting,
        invalidate: () => invalidated.abort(), removeOwnerListener: () => {} };
      owners.set(input.streamId, binding);
      binding.removeOwnerListener = input.owner.onInvalidated(() => {
        if (owners.get(input.streamId) !== binding) return;
        invalidated.abort();
        coordinator.detachStream(input.streamId);
      });
      const extension = createAskUserQuestionExtension({
        request: async (toolCallId, questions, signal, timeoutSeconds) => {
          if (owners.get(input.streamId) !== binding || binding.owner.isDestroyed()) throw new Error("The question's generation owner is no longer active.");
          const response = await coordinator.request({ streamId: input.streamId, toolCallId, questions,
            timeoutMs: resolveAskUserQuestionTimeoutMs(timeoutSeconds, { unattended: input.owner.kind === "remote" }) },
          input.owner.documentId, signal ? AbortSignal.any([binding.signal, signal]) : binding.signal);
          try {
            // A failed or re-entrant publish can settle before withdraw runs.
            report(response.promptId, response);
            return response;
          } finally { published.delete(response.promptId); }
        },
      });
      const inline: InlineExtension = { name: extension.id, factory(pi) {
        for (const tool of extension.tools ?? []) pi.registerTool({ ...tool, label: tool.label ?? tool.name,
          execute: (id, params, signal, update) => tool.execute(id, params, signal ? AbortSignal.any([binding.signal, signal]) : binding.signal, update) });
      } };
      return {
        extension: inline,
        release() {
          if (owners.get(input.streamId) !== binding) return;
          binding.invalidate();
          coordinator.releaseStream(input.streamId);
          binding.removeOwnerListener();
          owners.delete(input.streamId);
        },
      };
    },
    answer: (promptId: string, response: unknown, ownerId: string) => coordinator.respond(promptId, response, ownerId),
    /** Called only by an already authenticated runs:control adapter. */
    answerAsHost: (promptId: string, response: unknown): AskUserQuestionRespondOutcome => coordinator.respondAsHost(promptId, response),
    detachStream(streamId: string) { if (owners.has(streamId)) coordinator.detachStream(streamId); },
    shutdown() {
      closed = true;
      for (const binding of owners.values()) { binding.invalidate(); binding.removeOwnerListener(); }
      coordinator.shutdown();
      owners.clear();
    },
  };
}
