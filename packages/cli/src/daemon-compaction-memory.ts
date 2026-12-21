// A workspace chat's compaction summary under `aiden serve`, with the same
// memory rule the desktop keeps (main/services/pi-compaction-core.ts): a
// summary is permanent and outlives the memory facts it could quote, so no
// fact line reaches the summarizer and no stored summary states a fact the
// chat was ever told, removed ones included. The filter is the desktop's own
// code in main/services/chat-frozen-state.ts.
//
// Pi only lets an extension replace a summary before it is written, so the
// server writes it here. A threshold or manual compaction of a chat that was
// never told a fact first continues the turn's cached request, as the
// desktop's coordinator does (`summaryOnCachedPrefix`); otherwise, and when
// that continuation cannot be used, it sends Pi's own isolated `compact()`.
// Pi still decides when to compact, retries an overflow and splits a turn.
// Both go through the session's stream function, which carries the model
// runtime's credentials and the payload hooks, as Pi's default compaction
// does. Any failure cancels the compaction rather than letting Pi store an
// unfiltered summary.

import {
  buildSessionProjection,
  compact,
  convertToLlm,
  type AgentSession,
  type SessionBeforeCompactEvent,
  type SessionBeforeCompactResult,
  type SettingsManager,
} from "@earendil-works/pi-coding-agent";
import type { AgentMessage } from "@earendil-works/pi-agent-core";
import type { Api, Model, TranscriptContext } from "@earendil-works/pi-ai";
import {
  memoryFactLinesInBranch,
  withoutMemoryFacts,
  withoutStatedMemoryFacts,
} from "../../../main/services/chat-frozen-state.js";
import {
  boundPreparationRetainedTail,
  compactMessagesForLlmSummary,
  feasibleCompactionBudgets,
  prefixContinuesContext,
  summaryOnCachedPrefix,
} from "../../../main/services/pi-compaction-core.js";
import type { SideCallPrefix } from "../../../main/services/side-call-prefix.js";

export interface DaemonCompactionMemory {
  session: AgentSession;
  settings: SettingsManager;
  model: Model<Api> | undefined;
  /** Every fact line the always-on prompt told this chat, kept across its turns. */
  toldFacts: ReadonlySet<string>;
  /** The fact lines the chat may be told now; none when memory is off. */
  approvedFactLines?: () => Promise<string[]>;
  /** The chat's last completed session request, while its cache is live. */
  cachedPrefix?: () => Promise<SideCallPrefix | undefined>;
  /** Revalidates session authority and pinned workspace identity before compaction requests. */
  assertAuthority?: (signal?: AbortSignal) => Promise<void>;
}

/** Pi's virtual models route each request; a summary goes to the physical model the route picks. */
const VIRTUAL_MODEL_API = "pi-virtual";

function boundCliPreparation(
  event: SessionBeforeCompactEvent,
  model: Model<Api>,
): {
  preparation: SessionBeforeCompactEvent["preparation"];
  emptyRetainedTail: boolean;
} {
  const { preparation } = event;
  const projection = buildSessionProjection(event.branchEntries);
  const firstKeptIndex = projection.entries.findIndex(
    (entry) => entry.sourceEntry.id === preparation.firstKeptEntryId,
  );
  if (firstKeptIndex < 0) {
    return { preparation, emptyRetainedTail: false };
  }
  const tailItems: Array<{ entryId: string; message: AgentMessage }> = [];
  for (let index = firstKeptIndex; index < projection.entries.length; index += 1) {
    const entry = projection.entries[index]!;
    if (entry.sourceEntry.type === "compaction") continue;
    for (const message of entry.messages) {
      if (message.role === "system") continue;
      tailItems.push({ entryId: entry.sourceEntry.id, message });
    }
  }
  if (tailItems.length === 0) {
    return { preparation, emptyRetainedTail: false };
  }
  const bounded = boundPreparationRetainedTail(
    {
      ...preparation,
      retainedTail: tailItems.map((item) => item.message),
      // Pi hands over its raw budgets, which may not fit a small window.
      settings: feasibleCompactionBudgets(preparation.settings, model.contextWindow),
    },
    model,
  );
  if (bounded.retainedTail.length === tailItems.length) {
    return { preparation, emptyRetainedTail: false };
  }
  const keptCount = bounded.retainedTail.length;
  const cutIndex = tailItems.length - keptCount;
  const emptyRetainedTail = keptCount === 0;
  return {
    preparation: {
      ...preparation,
      firstKeptEntryId: emptyRetainedTail
        ? preparation.firstKeptEntryId
        : tailItems[cutIndex]!.entryId,
      messagesToSummarize: bounded.messagesToSummarize,
      turnPrefixMessages: bounded.turnPrefixMessages,
      isSplitTurn: bounded.isSplitTurn,
      fileOps: bounded.fileOps,
    },
    emptyRetainedTail,
  };
}

export async function compactWithoutMemoryFacts(
  event: SessionBeforeCompactEvent,
  memory: DaemonCompactionMemory,
): Promise<SessionBeforeCompactResult> {
  try {
    const selected = memory.model;
    if (!selected) return { cancel: true };
    const { signal } = event;
    await memory.assertAuthority?.(signal);
    const approved = (await memory.approvedFactLines?.().catch(() => [])) ?? [];
    const facts = [
      ...memoryFactLinesInBranch(event.branchEntries),
      ...memory.toldFacts,
      ...approved,
    ];
    await memory.assertAuthority?.(signal);
    const { model, thinkingLevel } =
      selected.api === VIRTUAL_MODEL_API
        ? await memory.session.modelRuntime.resolveModel(
            selected,
            convertToLlm(memory.session.messages),
            { reason: "direct", thinkingLevel: memory.session.thinkingLevel, signal },
          )
        : { model: selected, thinkingLevel: memory.session.thinkingLevel };
    const { preparation: boundedPreparation, emptyRetainedTail } = boundCliPreparation(
      event,
      model,
    );
    const summaryPreparation = {
      ...boundedPreparation,
      messagesToSummarize: compactMessagesForLlmSummary(
        withoutMemoryFacts(boundedPreparation.messagesToSummarize),
      ),
      turnPrefixMessages: compactMessagesForLlmSummary(
        withoutMemoryFacts(boundedPreparation.turnPrefixMessages),
      ),
    };
    const { agent } = memory.session;
    const cached =
      facts.length === 0 && event.reason !== "overflow"
        ? await cachedCompaction(event, boundedPreparation, memory, model)
        : undefined;
    if (!cached) await memory.assertAuthority?.(signal);
    const result =
      cached ??
      (await compact(
        summaryPreparation,
        model,
        undefined,
        undefined,
        event.customInstructions,
        signal,
        thinkingLevel,
        agent.streamFunction,
        undefined,
        memory.settings.getRetrySettings(),
      ));
    // Whichever lines the summarizer wrote, none that states a fact is kept;
    // a fact split across kept lines fails the compaction.
    const kept = withoutStatedMemoryFacts(result.summary, facts);
    if (kept.restated || signal.aborted) return { cancel: true };
    return {
      compaction: {
        ...result,
        summary: kept.text,
        // SessionManager.appendCompaction turns null into the compaction entry's
        // own id so zero prior entries are retained when the entire tail moved.
        ...(emptyRetainedTail ? { firstKeptEntryId: null as unknown as string } : {}),
      },
    };
  } catch {
    return { cancel: true };
  }
}

/**
 * The summary as a continuation of the turn's request, or undefined for Pi's
 * isolated request. It is the turn's request bytes, through the session's
 * stream function and payload hook, with the instruction after the reply.
 * Only called once no fact was ever told the chat.
 */
async function cachedCompaction(
  event: SessionBeforeCompactEvent,
  preparation: SessionBeforeCompactEvent["preparation"],
  memory: DaemonCompactionMemory,
  model: Model<Api>,
) {
  let prefix: SideCallPrefix | undefined;
  try {
    prefix = await memory.cachedPrefix?.();
  } catch {
    return undefined;
  }
  if (!prefix || !prefixContinuesContext(prefix, model, memory.session.messages)) return undefined;
  const { agent } = memory.session;
  const summary = await summaryOnCachedPrefix({
    prefix,
    model,
    fileOps: preparation.fileOps,
    reserveTokens: preparation.settings.reserveTokens,
    signal: event.signal,
    customInstructions: event.customInstructions,
    tailShortened: preparation !== event.preparation,
    approvedMemoryFacts: async () => (await memory.approvedFactLines?.()) ?? [],
    complete: async (requestModel, context, options) =>
      // The continuation is the turn's own transcript context, replayed with the instruction appended.
      (
        await agent.streamFunction(requestModel, context as TranscriptContext, {
          ...options,
          onPayload: agent.onPayload,
        })
      ).result(),
  });
  return (
    summary && {
      summary: summary.summary,
      firstKeptEntryId: preparation.firstKeptEntryId,
      tokensBefore: preparation.tokensBefore,
      ...(summary.usage ? { usage: summary.usage } : {}),
      details: { readFiles: summary.readFiles, modifiedFiles: summary.modifiedFiles },
    }
  );
}
