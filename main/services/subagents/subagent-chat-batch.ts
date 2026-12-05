import type { AgentContext, AgentOptions } from "@earendil-works/pi-agent-core";

interface DeferredReport {
  readonly toolCallId: string;
  result?: string;
  delivered: boolean;
}

/**
 * Ordinarily the tool returns the settled batch directly. When the person
 * steers, let Pi deliver their input while the same generation owns the work.
 */
export class SubagentChatBatch {
  private wake?: () => void;
  private active?: Promise<string>;
  private readonly reports: DeferredReport[] = [];
  private readonly controller = new AbortController();
  private followUpCredit = false;
  hasQueuedInput?: () => boolean;

  userInput(): void {
    this.followUpCredit = true;
    this.wake?.();
  }

  private async wait(work: Promise<string>, signal?: AbortSignal): Promise<string | undefined> {
    signal?.throwIfAborted();
    if (this.hasQueuedInput?.()) return undefined;
    let release!: () => void;
    const input = new Promise<undefined>((resolve) => {
      release = () => resolve(undefined);
    });
    this.wake = release;
    signal?.addEventListener("abort", release, { once: true });
    try {
      return await Promise.race([work, input]);
    } finally {
      signal?.removeEventListener("abort", release);
      if (this.wake === release) this.wake = undefined;
    }
  }

  async run(
    toolCallId: string,
    followUp: boolean,
    execute: (signal: AbortSignal, renewed: boolean) => Promise<string>,
    signal?: AbortSignal,
  ): Promise<string> {
    if (this.hasQueuedInput?.()) {
      return "New guidance arrived before this helper call could start. Read it before dispatching helpers.";
    }
    const renewed = followUp && this.followUpCredit;
    if (this.active && !renewed) {
      // Only a single follow-up the person asked for queues behind the batch;
      // anything else, a mixed follow-up batch included, starts nothing.
      return "Nothing was started: the current helpers are still working, and only their reports will arrive automatically. Call again with these tasks after they finish.";
    }
    if (renewed) this.followUpCredit = false;
    const prior = this.active;
    const scope = signal
      ? AbortSignal.any([signal, this.controller.signal])
      : this.controller.signal;
    scope.throwIfAborted();
    const work = (async () => {
      // One batch owns the generation ledger at a time. A follow-up may arrive
      // while a sibling is still finishing. Its history is loaded at dispatch.
      if (prior) await prior;
      scope.throwIfAborted();
      return execute(scope, renewed);
    })();
    this.active = work;
    try {
      const result = await this.wait(work, scope);
      scope.throwIfAborted();
      if (result !== undefined) return result;
      const report: DeferredReport = { toolCallId, delivered: false };
      this.reports.push(report);
      const settled = work
        .then(
          (result) => result,
          () => "The helper batch ended before it could return its findings.",
        )
        .then((result) => {
          report.result = result;
          if (this.active === settled) this.active = undefined;
          return result;
        });
      this.active = settled;
      return "The helpers are still working. Respond to the new chat message. Their findings will arrive automatically for one combined answer.";
    } finally {
      if (this.active === work) this.active = undefined;
    }
  }

  readonly finishTurn: NonNullable<AgentOptions["finishTurn"]> = async (turn, signal) => {
    if (turn.toolResults.length || !this.reports.some((report) => !report.delivered)) return;
    if (turn.message.stopReason === "error" || turn.message.stopReason === "aborted") return;
    if (this.active) await this.wait(this.active, signal);
    if (!signal?.aborted) return { action: "continue" };
  };

  context(context: AgentContext): AgentContext {
    const ready = this.reports.filter((report) => report.result !== undefined);
    if (!ready.length) return context;
    const messages = context.messages.map((message) => {
      if (message.role !== "toolResult" || message.toolName !== "subagent") return message;
      const report = ready.find((item) => item.toolCallId === message.toolCallId);
      if (!report) return message;
      report.delivered = true;
      return { ...message, content: [{ type: "text" as const, text: report.result! }] };
    });
    // A compacted turn can lack the original receipt. Supply the report as
    // tool output, with a matching call, even in that case.
    for (const report of ready) {
      if (report.delivered) continue;
      const assistant = [...messages].reverse().find((item) => item.role === "assistant");
      if (!assistant || assistant.role !== "assistant") continue;
      const timestamp = Date.now();
      const id = report.toolCallId + "_report";
      messages.push(
        {
          ...assistant,
          content: [{ type: "toolCall", id, name: "subagent", arguments: {} }],
          stopReason: "toolUse",
          timestamp,
        },
        {
          role: "toolResult",
          toolName: "subagent",
          toolCallId: id,
          isError: false,
          content: [{ type: "text", text: report.result! }],
          timestamp,
        },
      );
      report.delivered = true;
    }
    return { ...context, messages };
  }

  async close(): Promise<void> {
    this.controller.abort();
    this.wake?.();
    await this.active?.catch(() => {});
  }
}
