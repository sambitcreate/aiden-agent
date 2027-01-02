import type { BotPlanView } from "../../../renderer/shared/bot-plans.js";
import { createBotAccessRequests } from "./bot-access-requests.js";
import { accessRequestPrompt } from "./test-support/access-request-fixtures.js";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { after, test } from "node:test";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import type { WatchEnd } from "@earendil-works/chord/watch";
import {
  fauxAssistantMessage,
  fauxText,
  fauxThinking,
  fauxToolCall,
} from "@earendil-works/pi-ai/providers/faux";
import {
  applyBotLiveEvent,
  botLastReplyAt,
  botRecentReplyTimes,
  botRetryableFailedTurn,
  botTranscriptPreview,
  type BotLiveEvent,
  type BotLiveSnapshot,
  type BotPendingQuestion,
  type BotTranscriptEntry,
} from "../../../renderer/shared/bot-live.js";
import type { BotPendingHandoff } from "../../../renderer/shared/bot-handoffs.js";
import { botTranscriptRows } from "../../../renderer/main/bots/bot-transcript-rows.js";
import {
  createBotSessionService,
  type BotSessionRuntime,
  type BotSessionServiceDeps,
} from "./bot-session-service.js";
import {
  BOT_APP_PROPOSAL_ENTRY_KIND,
  BOT_CONNECT_CARD_ENTRY_KIND,
  createBotLiveProjection,
  createBotTranscriptCheckpoint,
  createHasBotProposalRef,
  createQueuedInputClassifier,
  liveBotActivity,
  livePartialText,
  liveQueuedInputIds,
  liveQueuedMessages,
  projectBotTranscript,
  type BotLiveProjection,
  type BotLiveProjectionDeps,
} from "./live-projection.js";
import { createBotQuestions } from "./bot-questions.js";
import { createBotHandoffs } from "./bot-handoffs.js";
import { createBotIssueService, type BotIssueService } from "../bot-issues/service.js";
import { BOT_ISSUES_FILE, createBotIssueStore, type BotIssueStore } from "../bot-issues/store.js";
import { botSessionDirectory } from "../bot-routine-notes.js";
import type { BotIssue } from "../../../renderer/shared/bot-issues.js";
import {
  createBotTurnIntents,
  stopWithIntents,
  wireBotLiveTurnIntents,
} from "./bot-turn-intents.js";
import { spawnHarnessChild } from "./test-support/child.js";
import { countingTool, recordingDeps } from "./test-support/fixtures.js";
import {
  optionAnswer,
  QUESTION_ARGS,
  QUESTION_TOOL_NAME,
  questionEntries,
} from "./test-support/question-fixtures.js";
import {
  HANDOFF_ARGS,
  HANDOFF_TOOL_NAME,
  handoffEntries,
} from "./test-support/handoff-fixtures.js";
import {
  createFauxModels,
  FAUX_MODEL_REF,
  slowAnswer,
  waitFor,
  type FauxModels,
} from "./test-support/faux.js";

const ctx = BACKGROUND_CONTEXT;
const roots: string[] = [];
function tempProfile(): string {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-bot-live-"));
  roots.push(root);
  return root;
}
after(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
});

interface Harness {
  service: BotSessionRuntime;
  projection: BotLiveProjection;
  close(): Promise<void>;
}

async function start(
  fauxModels: FauxModels,
  options: {
    service?: Partial<BotSessionServiceDeps>;
    projection?: Partial<BotLiveProjectionDeps>;
  } = {},
): Promise<Harness> {
  const projectionRef: { current?: BotLiveProjection } = {};
  const service = await createBotSessionService({
    profileDir: tempProfile(),
    models: fauxModels.models,
    extension: recordingDeps(),
    resolveModel: async () => FAUX_MODEL_REF,
    knownBotIds: async () => new Set(["bot:a"]),
    onStateChange: (botId, state) => projectionRef.current?.notifyState(botId, state),
    ...options.service,
  });
  const projection = createBotLiveProjection({
    conversation: (botId) => service.conversation(botId),
    state: (botId) => service.state(botId),
    quietInputs: (botId, ids) => service.quietInputs(botId, ids),
    ...options.projection,
  });
  projectionRef.current = projection;
  return {
    service,
    projection,
    async close() {
      await projection.close();
      await service.shutdown();
    },
  };
}

/** A renderer stand-in: applies events like `BotLiveStore` and records what arrived. */
function recorder() {
  const events: BotLiveEvent[] = [];
  let view: BotLiveSnapshot | null = null;
  let gaps = 0;
  return {
    events,
    sink: {
      send(event: BotLiveEvent) {
        events.push(event);
        if (!view) return;
        const next = applyBotLiveEvent(view, event);
        if (next === null) gaps += 1;
        else view = next;
      },
    },
    start(snapshot: BotLiveSnapshot) {
      view = snapshot;
    },
    get view() {
      return view;
    },
    get gaps() {
      return gaps;
    },
  };
}

/** Wait, outside the projection, until the reply has streamed some text into `pi.live`. */
async function waitForStreamedText(service: BotSessionRuntime, botId: string): Promise<void> {
  const watch = await (await service.conversation(botId)).watch(ctx);
  const hasText = () => {
    const live = watch.value.docs["pi.live"] as
      | { generation?: { message?: { content?: Array<{ text?: string }> } } }
      | undefined;
    return (live?.generation?.message?.content ?? []).some((part) => (part.text ?? "").length > 0);
  };
  watch.start(async () => undefined);
  try {
    await waitFor(hasText, { what: "streamed text" });
  } finally {
    await watch.stop();
  }
}

function observedPhases(events: readonly BotLiveEvent[]): Array<string | null> {
  const phases: Array<string | null> = [];
  for (const event of events) {
    const activity =
      event.type === "activity"
        ? event.activity
        : event.type === "snapshot"
          ? event.snapshot.activity
          : undefined;
    if (activity === undefined) continue;
    const phase = activity?.phase ?? null;
    if (phases[phases.length - 1] !== phase) phases.push(phase);
  }
  return phases;
}

/** Every phase seen appears in `allowed`, in that order (frames may coalesce, so some can be skipped). */
function inOrder(phases: ReadonlyArray<string | null>, allowed: readonly string[]): boolean {
  let at = 0;
  for (const phase of phases) {
    if (phase === null) continue;
    const found = allowed.indexOf(phase, at);
    if (found === -1) return false;
    at = found;
  }
  return true;
}

const visibleText = (snapshot: BotLiveSnapshot | null) =>
  (snapshot?.entries ?? []).map((entry) =>
    entry.type === "user" || entry.type === "assistant"
      ? `${entry.type}:${entry.text}`
      : entry.type === "routine"
        ? `routine:${entry.label}`
        : entry.type,
  );

test("subscribing mid-stream returns a snapshot that already has the partial reply", async () => {
  const fauxModels = createFauxModels([slowAnswer()], { tokensPerSecond: 40 });
  const live = await start(fauxModels);
  try {
    await live.service.send("bot:a", { text: "tell me a story", requestId: "desk-1" });
    await waitForStreamedText(live.service, "bot:a");

    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    try {
      assert.equal(snapshot.state.kind, "running");
      assert.match(snapshot.partial ?? "", /^word word/u);
      assert.equal(snapshot.activity?.phase, "writing");
      assert.deepEqual(visibleText(snapshot), ["user:tell me a story"]);
    } finally {
      unsubscribe();
    }
  } finally {
    await live.close();
  }
});

test("events extend the snapshot, and a fresh subscription after a drop starts further along", async () => {
  const fauxModels = createFauxModels([
    fauxAssistantMessage("first answer"),
    fauxAssistantMessage("second answer"),
  ]);
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    const sent = await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    await waitFor(
      () =>
        visibleText(tape.view).includes("assistant:first answer") &&
        tape.view?.state.kind === "idle",
      {
        what: "the reply to reach the subscriber",
      },
    );
    assert.equal(tape.gaps, 0);
    assert.deepEqual(visibleText(tape.view), ["user:one", "assistant:first answer"]);
    assert.equal(tape.view?.partial, null);

    // The renderer reloads: its subscription is gone while another turn runs.
    first.unsubscribe();
    const again = await live.service.send("bot:a", { text: "two", requestId: "desk-2" });
    await live.service.awaitReply("bot:a", again.submissionId, new AbortController().signal);

    const reloaded = recorder();
    const second = await live.projection.subscribe("bot:a", reloaded.sink);
    try {
      assert.ok(
        second.snapshot.seq > tape.view!.seq,
        "a fresh snapshot is numbered after everything already seen",
      );
      assert.deepEqual(visibleText(second.snapshot), [
        "user:one",
        "assistant:first answer",
        "user:two",
        "assistant:second answer",
      ]);
    } finally {
      second.unsubscribe();
    }
  } finally {
    await live.close();
  }
});

test("reopening the Bot's session starts a new epoch and re-sends a snapshot", async () => {
  const fauxModels = createFauxModels([
    fauxAssistantMessage("before close"),
    fauxAssistantMessage("after reopen"),
  ]);
  const live = await start(fauxModels, { service: { idleCloseMs: 80 } });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    // A watch of our own on the same session: it closes when the harness does.
    const sessionWatch = await (await live.service.conversation("bot:a")).watch(ctx);
    sessionWatch.start(async () => undefined);
    let watchEnd: string | undefined;
    void sessionWatch.closed.then((end) => (watchEnd = end.kind));
    const first = await live.service.send("bot:a", { text: "hi", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", first.submissionId, new AbortController().signal);
    // Idle close ends the watch; the next send reopens the harness. (Polled: the idle timer is unref'd.)
    await waitFor(() => watchEnd !== undefined, { what: "the idle close" });
    assert.equal(watchEnd, "ended");
    const second = await live.service.send("bot:a", { text: "again", requestId: "desk-2" });
    await live.service.awaitReply("bot:a", second.submissionId, new AbortController().signal);
    await waitFor(() => visibleText(tape.view).includes("assistant:after reopen"), {
      what: "the reopened feed",
    });
    try {
      assert.notEqual(tape.view?.epoch, snapshot.epoch);
      assert.ok(
        tape.events.some((event) => event.type === "snapshot" && event.epoch !== snapshot.epoch),
      );
      assert.deepEqual(visibleText(tape.view), [
        "user:hi",
        "assistant:before close",
        "user:again",
        "assistant:after reopen",
      ]);
    } finally {
      unsubscribe();
    }
  } finally {
    await live.close();
  }
});

test("more than 100 undelivered events collapse into one snapshot", async () => {
  const fauxModels = createFauxModels([]);
  const flushes: Array<() => void> = [];
  const live = await start(fauxModels, {
    projection: { schedule: (flush) => flushes.push(flush) },
  });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    const conversation = await live.service.conversation("bot:a");
    for (let index = 0; index < 120; index += 1) {
      await conversation.submit(
        {
          type: "write",
          entry: {
            kind: BOT_CONNECT_CARD_ENTRY_KIND,
            data: {
              type: "connect_card",
              pluginId: "notion",
              reason: `card ${index}`,
              status: "pending",
            },
          },
        },
        ctx,
      );
    }
    await live.projection.refresh("bot:a");
    for (const flush of flushes.splice(0)) flush();
    try {
      assert.equal(tape.events.length, 1);
      assert.equal(tape.events[0]!.type, "snapshot");
      assert.equal(tape.view?.entries.filter((entry) => entry.type === "connect_card").length, 120);
    } finally {
      unsubscribe();
    }
  } finally {
    await live.close();
  }
});

test("a routine turn shows as its label, and a [SILENT] answer hides the whole turn", async () => {
  const fauxModels = createFauxModels([
    fauxAssistantMessage("Here is your meal plan."),
    fauxAssistantMessage("[SILENT]"),
  ]);
  const live = await start(fauxModels);
  try {
    const shown = await live.service.send("bot:a", {
      text: "Plan this week's meals.",
      requestId: "routine:t1:1",
      label: "Weekly meal plan",
    });
    await live.service.awaitReply("bot:a", shown.submissionId, new AbortController().signal);
    const quiet = await live.service.send("bot:a", {
      text: "Anything new?",
      requestId: "routine:t2:1",
      label: "Inbox check",
    });
    await live.service.awaitReply("bot:a", quiet.submissionId, new AbortController().signal);
    await live.service.markSilent("bot:a", quiet.submissionId);

    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    unsubscribe();
    assert.deepEqual(visibleText(snapshot), [
      "routine:Weekly meal plan",
      "assistant:Here is your meal plan.",
    ]);
    const summary = await live.projection.summary("bot:a");
    assert.equal(summary.preview, "Here is your meal plan.");
  } finally {
    await live.close();
  }
});

test("markSilent targets its own submissionId/entryId and never hides a newer person turn", async () => {
  const fauxModels = createFauxModels([
    fauxAssistantMessage("No new mail."),
    fauxAssistantMessage("Sure, here is your agenda."),
  ]);
  const live = await start(fauxModels);
  try {
    const quiet = await live.service.send("bot:a", {
      text: "Anything new?",
      requestId: "routine:t2:1",
      label: "Inbox check",
    });
    await live.service.awaitReply("bot:a", quiet.submissionId, new AbortController().signal);
    const person = await live.service.send("bot:a", {
      text: "What is on my agenda?",
      requestId: "desk-after-routine",
    });
    await live.service.awaitReply("bot:a", person.submissionId, new AbortController().signal);
    // Late markSilent for the earlier routine submission arrives AFTER the person turn.
    await live.service.markSilent("bot:a", quiet.submissionId);

    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    unsubscribe();
    assert.deepEqual(visibleText(snapshot), [
      "user:What is on my agenda?",
      "assistant:Sure, here is your agenda.",
    ]);
  } finally {
    await live.close();
  }
});

test("a run that ends while its feed is still opening is reported settled, and never reads running again", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("Done already.")]);
  let release: (() => void) | undefined;
  let held = true;
  const opened = new Promise<void>((resolve) => (release = resolve));
  const settled: Array<{ botId: string; kind: string }> = [];
  const serviceRef: { current?: BotSessionRuntime } = {};
  const live = await start(fauxModels, {
    projection: {
      // Opening the feed waits until the turn is over.
      conversation: async (botId) => {
        if (held) await opened;
        return serviceRef.current!.conversation(botId);
      },
      onRunSettled: (botId, state) => settled.push({ botId, kind: state.kind }),
    },
  });
  serviceRef.current = live.service;
  try {
    const sent = await live.service.send("bot:a", { text: "Quick one", requestId: "desk-1" });
    const outcome = await live.service.awaitReply(
      "bot:a",
      sent.submissionId,
      new AbortController().signal,
    );
    assert.equal(outcome.kind, "completed");
    assert.deepEqual(settled, [], "nothing is reported before the feed opens");
    held = false;
    release!();
    await waitFor(() => settled.length > 0, { what: "the settled run to be reported" });
    assert.deepEqual(settled, [{ botId: "bot:a", kind: "idle" }]);
    const view = await live.projection.subscribe("bot:a", recorder().sink);
    view.unsubscribe();
    assert.equal(view.snapshot.state.kind, "idle", "the stale running notice was not applied");
    assert.deepEqual(visibleText(view.snapshot).slice(-1), ["assistant:Done already."]);
  } finally {
    await live.close();
  }
});

test("a run that ends after its opening feed read the state is reported settled once", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("Done already.")]);
  let release: (() => void) | undefined;
  let held = true;
  const planRead = new Promise<void>((resolve) => (release = resolve));
  let reachedPlan: (() => void) | undefined;
  const atPlan = new Promise<void>((resolve) => (reachedPlan = resolve));
  const settled: string[] = [];
  const live = await start(fauxModels, {
    projection: {
      // The plan is read after the state and the transcript, so the run's last frame is still to come.
      plan: async () => {
        if (held) {
          reachedPlan!();
          await planRead;
        }
        return null;
      },
      onRunSettled: (_botId, state) => settled.push(state.kind),
    },
  });
  try {
    const sent = await live.service.send("bot:a", { text: "Quick one", requestId: "desk-1" });
    await atPlan;
    const outcome = await live.service.awaitReply(
      "bot:a",
      sent.submissionId,
      new AbortController().signal,
    );
    assert.equal(outcome.kind, "completed");
    held = false;
    release!();
    await waitFor(() => settled.length > 0, { what: "the settled run to be reported" });
    // Give a second report, if any, time to arrive.
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.deepEqual(settled, ["idle"], "one run, one report");
  } finally {
    await live.close();
  }
});

test("a Bot paused while its feed is still opening reads paused, not running", async () => {
  const fauxModels = createFauxModels([slowAnswer()], { tokensPerSecond: 20 });
  let release: (() => void) | undefined;
  let held = true;
  const opened = new Promise<void>((resolve) => (release = resolve));
  const settled: string[] = [];
  const serviceRef: { current?: BotSessionRuntime } = {};
  const live = await start(fauxModels, {
    projection: {
      conversation: async (botId) => {
        if (held) await opened;
        return serviceRef.current!.conversation(botId);
      },
      onRunSettled: (_botId, state) => settled.push(state.kind),
    },
  });
  serviceRef.current = live.service;
  try {
    await live.service.send("bot:a", { text: "Take your time", requestId: "desk-1" });
    assert.equal((await live.service.pause("bot:a", "mac")).kind, "paused");
    held = false;
    release!();
    await waitFor(() => settled.length > 0, { what: "the paused run to be reported" });
    assert.deepEqual(settled, ["paused"]);
    const view = await live.projection.subscribe("bot:a", recorder().sink);
    view.unsubscribe();
    assert.equal(view.snapshot.state.kind, "paused", "the earlier running notice was not applied");
  } finally {
    await live.close();
  }
});

test("a Bot paused after its opening feed read the state is still reported paused", async () => {
  const fauxModels = createFauxModels([slowAnswer()], { tokensPerSecond: 20 });
  let release: (() => void) | undefined;
  let held = true;
  const planRead = new Promise<void>((resolve) => (release = resolve));
  let reachedPlan: (() => void) | undefined;
  const atPlan = new Promise<void>((resolve) => (reachedPlan = resolve));
  const settled: string[] = [];
  const live = await start(fauxModels, {
    projection: {
      // The plan is read after the state, so holding it holds the feed open past its state read.
      plan: async () => {
        if (held) {
          reachedPlan!();
          await planRead;
        }
        return null;
      },
      onRunSettled: (_botId, state) => settled.push(state.kind),
    },
  });
  try {
    await live.service.send("bot:a", { text: "Take your time", requestId: "desk-1" });
    await atPlan;
    // A second running notice (a follow-up accepted mid-run) joins the same opening.
    live.projection.notifyState("bot:a", await live.service.state("bot:a"));
    assert.equal((await live.service.pause("bot:a", "mac")).kind, "paused");
    held = false;
    release!();
    await waitFor(() => settled.length > 0, { what: "the paused run to be reported" });
    // Give a second report, if any, time to arrive.
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.deepEqual(settled, ["paused"], "one opening, one report");
    const view = await live.projection.subscribe("bot:a", recorder().sink);
    view.unsubscribe();
    assert.equal(
      view.snapshot.state.kind,
      "paused",
      "the feed shows the pause, not the running state read before it",
    );
  } finally {
    await live.close();
  }
});

test("a running notice that joins a failed opening behind a notice that wasn't running still reports its run settled", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("unused")]);
  let endFirstWatch: (() => void) | undefined;
  const firstWatchEnded = new Promise<WatchEnd>(
    (resolve) => (endFirstWatch = () => resolve({ kind: "ended" })),
  );
  let failing = false;
  let failedOpens = 0;
  let failOpening: (() => void) | undefined;
  const openingFailed = new Promise<void>((resolve) => (failOpening = resolve));
  const failure = new Error("the conversation closed while the feed opened");
  const settled: string[] = [];
  let reports = 0;
  const serviceRef: { current?: BotSessionRuntime } = {};
  const live = await start(fauxModels, {
    // The test sends every state notice itself.
    service: { onStateChange: () => undefined },
    projection: {
      conversation: async (botId) => {
        if (failing) {
          failedOpens += 1;
          await openingFailed;
          throw failure;
        }
        // The first feed follows the real conversation until the test ends its watch.
        const real = await serviceRef.current!.conversation(botId);
        return new Proxy(real, {
          get(target, property) {
            if (property === "watch") {
              return async (context: Parameters<typeof real.watch>[0]) => {
                const watch = await target.watch(context);
                return new Proxy(watch, {
                  get(inner, key) {
                    if (key === "closed") return Promise.race([inner.closed, firstWatchEnded]);
                    const value = Reflect.get(inner, key, inner) as unknown;
                    return typeof value === "function" ? value.bind(inner) : value;
                  },
                });
              };
            }
            const value = Reflect.get(target, property, target) as unknown;
            return typeof value === "function" ? value.bind(target) : value;
          },
        });
      },
      onRunSettled: (_botId, state) => settled.push(state.kind),
      onError: () => {
        reports += 1;
      },
    },
  });
  serviceRef.current = live.service;
  try {
    // A window keeps watching the Bot while its feed ends underneath it.
    const watching = await live.projection.subscribe("bot:a", recorder().sink);
    endFirstWatch!();
    await new Promise((resolve) => setTimeout(resolve, 20));
    // An idle notice reopens the feed for that window; a running notice joins the same opening.
    failing = true;
    live.projection.notifyState("bot:a", { kind: "idle" });
    live.projection.notifyState("bot:a", { kind: "running", submissionId: "sub-joined" });
    assert.equal(failedOpens, 1, "both notices share one opening");
    failOpening!();
    await waitFor(() => settled.length > 0, {
      what: "the joined running notice's run to be reported",
    });
    // Give a second report, if any, time to arrive.
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.deepEqual(
      settled,
      ["idle"],
      "the run the running notice named is reported settled, once",
    );
    assert.equal(reports, 1, "the failed opening is reported once");
    watching.unsubscribe();
  } finally {
    await live.close();
  }
});

test("a failed reply is a typed failed turn, and Retry as a new submission answers after it", async () => {
  const failure = fauxAssistantMessage("", {
    stopReason: "error",
    errorMessage: "provider is down",
  });
  const fauxModels = createFauxModels([failure, fauxAssistantMessage("Here it is.")]);
  const live = await start(fauxModels);
  try {
    const first = await live.service.send("bot:a", { text: "Plan dinner", requestId: "desk-1" });
    await live.service
      .awaitReply("bot:a", first.submissionId, new AbortController().signal)
      .catch(() => undefined);
    const tape = recorder();
    const failed = await live.projection.subscribe("bot:a", tape.sink);
    failed.unsubscribe();
    const last = failed.snapshot.entries[failed.snapshot.entries.length - 1];
    assert.equal(last?.type, "failed_turn");
    assert.equal(last?.type === "failed_turn" && last.retryText, "Plan dinner");
    assert.equal(last?.type === "failed_turn" && last.errorMessage, "provider is down");
    assert.equal(botRetryableFailedTurn(failed.snapshot.entries), last);
    // The sidebar row learns the turn failed, though the session itself is idle again.
    const failedSummary = await live.projection.summary("bot:a");
    assert.equal(failedSummary.state.kind, "idle");
    assert.equal(failedSummary.lastTurnEnd, "failed");

    // Retry: the same text, a new request id.
    const retry = await live.service.send("bot:a", {
      text: last.type === "failed_turn" ? last.retryText! : "",
      requestId: "desk-2",
    });
    assert.equal(retry.deduped, false);
    await live.service.awaitReply("bot:a", retry.submissionId, new AbortController().signal);
    const after = await live.projection.subscribe("bot:a", recorder().sink);
    after.unsubscribe();
    assert.deepEqual(visibleText(after.snapshot).slice(-2), [
      "user:Plan dinner",
      "assistant:Here it is.",
    ]);
    assert.equal(botRetryableFailedTurn(after.snapshot.entries), null);
    assert.equal((await live.projection.summary("bot:a")).lastTurnEnd, undefined);
  } finally {
    await live.close();
  }
});

test("files the Bot wrote in its folder and images it shared become chips; failed or elsewhere writes do not", () => {
  const call = (id: string, name: string, args: Record<string, unknown>) => ({
    type: "toolCall",
    id,
    name,
    arguments: args,
  });
  const result = (
    id: number,
    toolCallId: string,
    toolName: string,
    details: unknown,
    isError = false,
  ) => ({
    id,
    kind: "pi.tool-result",
    model: [
      { role: "toolResult", toolCallId, toolName, isError, details, content: [], timestamp: 5 },
    ],
  });
  const entries = projectBotTranscript([
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Write my list" }], timestamp: 1 }],
    },
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "toolUse",
          timestamp: 2,
          content: [
            call("c1", "write_file", { path: "lists/groceries.md", content: "eggs" }),
            call("c2", "edit_file", { path: "notes.md", old: "a", new: "b" }),
            call("c3", "write_file", { path: "Desktop/x.md", content: "x", location: "full-mac" }),
            call("c4", "write_file", { path: "broken.md", content: "x" }),
          ],
        },
      ],
    },
    result(3, "c1", "write_file", {
      producedFile: { relativePath: "lists/groceries.md", operation: "written", bytes: 4 },
    }),
    result(4, "c2", "edit_file", {
      producedFile: { relativePath: "notes.md", operation: "edited", bytes: 9 },
    }),
    result(5, "c3", "write_file", {
      producedFile: { relativePath: "Desktop/x.md", operation: "written", bytes: 1 },
    }),
    result(
      6,
      "c4",
      "write_file",
      { producedFile: { relativePath: "broken.md", operation: "written", bytes: 1 } },
      true,
    ),
    {
      id: 7,
      kind: "aiden.bot-shared-image",
      data: { id: "img-1", name: "chart.png", mimeType: "image/png", size: 3, data: "AAAA" },
    },
  ] as never);
  assert.deepEqual(
    entries.filter((entry) => entry.type === "file" || entry.type === "shared_image"),
    [
      { id: "3:file", type: "file", path: "lists/groceries.md", operation: "written", at: 5 },
      { id: "4:file", type: "file", path: "notes.md", operation: "edited", at: 5 },
      {
        id: "7",
        type: "shared_image",
        name: "chart.png",
        mimeType: "image/png",
        size: 3,
        data: "AAAA",
      },
    ],
  );
});

test("tool calls carry a kind, a past-tense label and a short safe detail; results say ok, failed or blocked", () => {
  const result = (
    id: number,
    toolCallId: string,
    toolName: string,
    timestamp: number,
    code?: string,
  ) => ({
    id,
    kind: "pi.tool-result",
    data: { diagnostics: code ? [{ severity: "error", code, message: code }] : [] },
    model: [
      {
        role: "toolResult",
        toolCallId,
        toolName,
        isError: code !== undefined,
        content: [],
        timestamp,
      },
    ],
  });
  const entries = projectBotTranscript([
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Plan dinners" }], timestamp: 900 }],
    },
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "toolUse",
          timestamp: 1_000,
          content: [
            {
              type: "toolCall",
              id: "c1",
              name: "read_file",
              arguments: { path: "/Users/sam/lists/grocery-list.md" },
            },
            {
              type: "toolCall",
              id: "c2",
              name: "run_command",
              arguments: { command: "cat /Users/sam/.ssh/id_rsa" },
            },
            {
              type: "toolCall",
              id: "c3",
              name: "web_search",
              arguments: { query: "lisbon trains" },
            },
            { type: "toolCall", id: "c4", name: "web_search", arguments: { query: "slow thing" } },
            { type: "toolCall", id: "c5", name: "read_file", arguments: { path: "restart.md" } },
          ],
        },
      ],
    },
    result(3, "c1", "read_file", 1_400),
    result(4, "c2", "run_command", 1_050, "blocked"),
    result(5, "c3", "web_search", 2_000, "tool_error"),
    result(6, "c4", "web_search", 2_500, "aborted"),
    result(7, "c5", "read_file", 2_600, "interrupted"),
  ] as never);
  const assistant = entries.find((entry) => entry.type === "assistant");
  assert.ok(assistant?.type === "assistant");
  assert.deepEqual(assistant.toolCalls[0], {
    id: "c1",
    name: "read_file",
    kind: "reading",
    label: "Read 1 file",
    detail: "grocery-list.md",
  });
  // A command with no description shows no detail: the command itself never reaches the chat.
  assert.deepEqual(assistant.toolCalls[1], {
    id: "c2",
    name: "run_command",
    kind: "command",
    label: "Ran a command",
  });
  assert.deepEqual(assistant.toolCalls[2], {
    id: "c3",
    name: "web_search",
    kind: "searching",
    label: "Searched the web",
    detail: "lisbon trains",
  });
  const results = entries.flatMap((entry) =>
    entry.type === "tool_result"
      ? [[entry.toolCallId, entry.status, entry.durationMs, entry.at]]
      : [],
  );
  assert.deepEqual(results, [
    ["c1", "ok", 400, 1_400],
    ["c2", "blocked", 50, 1_050],
    ["c3", "failed", 1_000, 2_000],
    ["c4", "stopped", 1_500, 2_500],
    ["c5", "stopped", 1_600, 2_600],
  ]);
});

test("a tool the Bot's access or the person refused is blocked, a tool that broke is failed, and neither looks like the other", async () => {
  const shell = countingTool("run_command");
  const gated = countingTool("send_email");
  const search = countingTool("web_search", async () => {
    throw new Error("The search service is down.");
  });
  const fauxModels = createFauxModels([
    fauxAssistantMessage(
      [
        fauxToolCall("run_command", { text: "ls" }),
        fauxToolCall("web_search", { text: "trains" }),
        fauxToolCall("send_email", { text: "hi" }),
      ],
      {
        stopReason: "toolUse",
      },
    ),
    fauxAssistantMessage("I couldn't do that one."),
  ]);
  const live = await start(fauxModels, {
    service: {
      extension: recordingDeps({
        tools: [
          { tool: shell, replay: "unsafe" },
          { tool: search, replay: "unsafe" },
          { tool: gated, replay: "unsafe" },
        ],
        policy: (name) =>
          name === "run_command"
            ? { allowed: false, reason: "The shell is off for this Bot." }
            : name === "send_email"
              ? { allowed: true, approval: { summary: "Send an email" } }
              : { allowed: true },
        approve: async () => "deny",
      }),
    },
  });
  try {
    const sent = await live.service.send("bot:a", { text: "go", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    const view = await (await live.service.conversation("bot:a")).context(ctx);
    const statuses = new Map(
      projectBotTranscript(view.entries).flatMap((entry) =>
        entry.type === "tool_result" ? [[entry.toolName, entry] as const] : [],
      ),
    );
    assert.equal(statuses.get("run_command")?.status, "blocked");
    assert.equal(statuses.get("web_search")?.status, "failed");
    assert.equal(
      statuses.get("send_email")?.status,
      "blocked",
      "a declined approval is blocked, not failed",
    );
    assert.deepEqual(shell.executions, [], "a refused tool never runs");
    assert.deepEqual(gated.executions, [], "a declined tool never runs");
    for (const entry of statuses.values()) {
      assert.ok(typeof entry.durationMs === "number" && entry.durationMs >= 0);
    }
  } finally {
    await live.close();
  }
});

test("memory saves show one quiet line each: in-turn saves that changed something and reviews that added", () => {
  const result = (id: number, toolCallId: string, details: unknown, isError = false) => ({
    id,
    kind: "pi.tool-result",
    model: [
      {
        role: "toolResult",
        toolCallId,
        toolName: "bot_memory",
        isError,
        details,
        content: [],
        timestamp: 5,
      },
    ],
  });
  const entries = projectBotTranscript([
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "I have a dog" }], timestamp: 1 }],
    },
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "toolUse",
          timestamp: 2,
          content: [
            {
              type: "toolCall",
              id: "m1",
              name: "bot_memory",
              arguments: {
                operations: [
                  { action: "add", target: "user", content: "  Has a dog named Rex.  " },
                  { action: "remove", target: "user", match: "Has no pets." },
                  {
                    action: "replace",
                    target: "memory",
                    match: "Walks at noon",
                    content: "Walks the dog at 7 AM.",
                  },
                ],
              },
            },
            {
              type: "toolCall",
              id: "m4",
              name: "bot_memory",
              arguments: {
                operations: [{ action: "add", target: "memory", content: "x".repeat(600) }],
              },
            },
            {
              type: "toolCall",
              id: "m5",
              name: "bot_memory",
              arguments: { operations: [{ action: "remove", target: "user", match: "Rex" }] },
            },
          ],
        },
      ],
    },
    result(3, "m1", { changed: 1, targets: ["user"] }),
    result(10, "m4", { changed: 1, targets: ["memory"] }),
    result(11, "m5", { changed: 1, targets: ["user"] }),
    result(4, "m2", { changed: 0, targets: [] }),
    result(5, "m3", { changed: 0, targets: [] }, true),
    {
      id: 6,
      kind: "aiden.memory-review",
      data: { source: "review", added: 2, targets: ["user", "memory"] },
    },
    { id: 7, kind: "aiden.memory-review", data: { source: "review", added: 0, targets: [] } },
    {
      id: 8,
      kind: "aiden.memory-review",
      data: { source: "review", added: 0, targets: [], failed: true },
    },
    {
      id: 9,
      kind: "aiden.memory-review",
      data: { source: "compaction", added: 1, targets: ["memory"] },
    },
  ] as never);
  assert.deepEqual(
    entries.filter((entry) => entry.type === "memory_update"),
    [
      // What an in-turn save wrote rides along: its additions and replacements, never what it removed.
      {
        id: "3:memory",
        type: "memory_update",
        targets: ["user"],
        source: "turn",
        text: "Has a dog named Rex.\nWalks the dog at 7 AM.",
        at: 5,
      },
      // Capped at one entry's length; a call that only removed something carries no text.
      {
        id: "10:memory",
        type: "memory_update",
        targets: ["memory"],
        source: "turn",
        text: "x".repeat(500),
        at: 5,
      },
      { id: "11:memory", type: "memory_update", targets: ["user"], source: "turn", at: 5 },
      { id: "6", type: "memory_update", targets: ["user", "memory"], source: "review" },
      { id: "9", type: "memory_update", targets: ["memory"], source: "compaction" },
    ],
  );
});

test("a routine proposal is one card that shows its newest decision", () => {
  const proposal = (id: number, proposalId: string, name: string) => ({
    id,
    kind: "aiden.routine-proposal",
    data: {
      proposalId,
      name,
      prompt: "Plan this week's meals.",
      schedule: { kind: "weekly", time: "09:00", days: [0] },
      timezone: "Asia/Kolkata",
      label: "Every Sunday at 9:00 AM",
    },
  });
  const entries = projectBotTranscript([
    proposal(1, "p-1", "Weekly meal plan"),
    proposal(2, "p-2", "Daily check-in"),
    {
      id: 3,
      kind: "aiden.routine-proposal-status",
      data: { proposalId: "p-1", status: "dismissed" },
    },
    {
      id: 4,
      kind: "aiden.routine-proposal-status",
      data: { proposalId: "p-1", status: "accepted", routineId: "task-9" },
    },
    {
      id: 5,
      kind: "aiden.routine-proposal-status",
      data: { proposalId: "unknown", status: "accepted" },
    },
  ] as never);
  assert.deepEqual(
    entries.map((entry) =>
      entry.type === "routine_proposal"
        ? [entry.id, entry.proposal.name, entry.status, entry.routineId]
        : entry.type,
    ),
    [
      ["1", "Weekly meal plan", "accepted", "task-9"],
      ["2", "Daily check-in", "pending", undefined],
    ],
  );
});

test("a settings change from chat is one row that shows its newest answer; a malformed one never shows", () => {
  const entries = projectBotTranscript([
    {
      id: 1,
      kind: "aiden.bot-settings-change",
      data: {
        changeId: "c-1",
        mode: "applied",
        fields: ["name"],
        lines: ["Name: Chief → Planner"],
      },
    },
    {
      id: 2,
      kind: "aiden.bot-settings-change",
      data: {
        changeId: "c-2",
        mode: "held",
        fields: ["instructions"],
        lines: ["Instructions"],
        instructions: "Be terse.",
      },
    },
    {
      id: 3,
      kind: "aiden.bot-settings-change",
      data: { changeId: "c-3", mode: "held", fields: ["access"], lines: [] },
    },
    {
      id: 4,
      kind: "aiden.bot-settings-change-status",
      data: { changeId: "c-1", status: "restored" },
    },
    { id: 5, kind: "aiden.bot-settings-change-status", data: { changeId: "c-2", status: "bogus" } },
  ] as never);
  assert.deepEqual(
    entries.map((entry) =>
      entry.type === "settings_change" ? [entry.id, entry.change.mode, entry.status] : entry.type,
    ),
    [
      ["1", "applied", "restored"],
      ["2", "held", "pending"],
    ],
  );
});

test("a host-raised issue is one card that settles by its newest status", () => {
  const issue = (id: string, extra: Record<string, unknown> = {}) => ({
    id,
    botId: "bot:a",
    kind: "routine_failed",
    dedupeKey: "routine:r1:failed",
    title: "Couldn’t finish the morning briefing",
    body: "The model was unavailable.",
    routineId: "r1",
    actions: [{ kind: "resume_routine", routineId: "r1" }],
    createdAt: 1_000,
    ...extra,
  });
  const entries = projectBotTranscript([
    { id: 1, kind: "aiden.bot-issue", data: issue("i-1") },
    {
      id: 2,
      kind: "aiden.bot-issue-status",
      data: { issueId: "i-1", resolution: "superseded", resolvedAt: 2_000 },
    },
    {
      id: 3,
      kind: "aiden.bot-issue-status",
      data: { issueId: "i-1", resolution: "fixed", resolvedAt: 3_000 },
    },
    {
      id: 4,
      kind: "aiden.bot-issue",
      data: issue("i-2", { dedupeKey: "routine:r2:failed", routineId: "r2" }),
    },
    { id: 5, kind: "aiden.bot-issue", data: issue("i-3", { title: "x".repeat(81) }) },
  ] as never);
  assert.deepEqual(
    entries.map((entry) =>
      entry.type === "issue" ? [entry.id, entry.issue.id, entry.status, entry.at] : entry.type,
    ),
    [
      ["1", "i-1", "fixed", 1_000],
      ["4", "i-2", "open", 1_000],
    ],
    "the newest settlement wins and a malformed issue is left out",
  );
});

test("an open issue marks the Bot as needing the person; resolving it clears that", async () => {
  let rows: BotIssue[] = [];
  const store: BotIssueStore = {
    async read() {
      return rows;
    },
    async change(_botId, apply) {
      const { issues, result } = apply(rows);
      rows = [...issues];
      return result;
    },
    async forgetBot() {
      rows = [];
    },
  };
  const issues: BotIssueService = createBotIssueService({
    store,
    appendEntry: async () => undefined,
    funnel: { deliver: async () => "sent" },
    actions: {
      resumeRoutine: async () => "resumed",
      stopRun: async () => undefined,
      snoozeStall: () => undefined,
      openSettings: () => undefined,
    },
    now: () => 1_000,
  });
  const live = await start(createFauxModels([fauxAssistantMessage("Hello.")]), {
    projection: {
      issuePending: async (botId) => (await issues.list(botId, { open: true })).length > 0,
    },
  });
  try {
    assert.equal((await live.projection.summary("bot:a")).needsYou, false);
    await issues.raise({
      botId: "bot:a",
      kind: "routine_failed",
      dedupeKey: "routine:r1:failed",
      title: "Couldn’t finish the morning briefing",
      body: "The model was unavailable.",
      routineId: "r1",
      actions: [{ kind: "resume_routine", routineId: "r1" }],
    });
    assert.equal(
      (await live.projection.summary("bot:a")).needsYou,
      true,
      "the sidebar says Needs you",
    );
    await issues.resolve("bot:a", "routine:r1:failed", "fixed");
    assert.equal(
      (await live.projection.summary("bot:a")).needsYou,
      false,
      "settled, the row clears",
    );
  } finally {
    await live.close();
  }
});

test("a malformed or another Bot's issue row never breaks the Bot’s Needs you state", async () => {
  const profile = tempProfile();
  const directory = botSessionDirectory(profile, "bot:a");
  const file = path.join(directory, BOT_ISSUES_FILE);
  mkdirSync(directory, { recursive: true });
  writeFileSync(
    file,
    JSON.stringify([
      { id: "not-an-issue" },
      {
        id: "i-other",
        botId: "bot:b",
        kind: "routine_failed",
        dedupeKey: "routine:r9:failed",
        title: "Another Bot’s problem",
        body: "",
        actions: [],
        createdAt: 1,
      },
      {
        id: "i-long-title",
        botId: "bot:a",
        kind: "routine_failed",
        dedupeKey: "routine:r8:failed",
        title: "x".repeat(400),
        body: "",
        actions: [],
        createdAt: 2,
      },
    ]),
  );

  const issues: BotIssueService = createBotIssueService({
    store: createBotIssueStore({ profileDir: () => profile }),
    appendEntry: async () => undefined,
    funnel: { deliver: async () => "sent" },
    actions: {
      resumeRoutine: async () => "resumed",
      stopRun: async () => undefined,
      snoozeStall: () => undefined,
      openSettings: () => undefined,
    },
    now: () => 1_000,
  });
  const live = await start(createFauxModels([fauxAssistantMessage("Hello.")]), {
    projection: {
      issuePending: async (botId) => (await issues.list(botId, { open: true })).length > 0,
    },
  });
  try {
    assert.equal(
      (await live.projection.summary("bot:a")).needsYou,
      false,
      "unreadable rows never reach the sidebar",
    );
    assert.deepEqual(await issues.list("bot:a"), [], "and listing reads past them");

    const raised = await issues.raise({
      botId: "bot:a",
      kind: "routine_failed",
      dedupeKey: "routine:r1:failed",
      title: "Couldn’t finish the morning briefing",
      body: "The model was unavailable.",
      routineId: "r1",
      actions: [{ kind: "resume_routine", routineId: "r1" }],
    });
    assert.equal(
      (await live.projection.summary("bot:a")).needsYou,
      true,
      "a usable raise still needs the person",
    );
    assert.deepEqual(
      (JSON.parse(readFileSync(file, "utf8")) as Array<{ id: string }>).map((row) => row.id),
      [raised.id],
      "the next write drops the rows no reader can use",
    );
  } finally {
    await live.close();
  }
});

test("a hidden prompt never shows, but its reply does", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("Hi! I'm your Meal Planner.")]);
  const live = await start(fauxModels);
  try {
    const intro = await live.service.send("bot:a", {
      text: "Introduce yourself.",
      requestId: "intro:bot:a",
      hidden: true,
    });
    await live.service.awaitReply("bot:a", intro.submissionId, new AbortController().signal);
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    unsubscribe();
    assert.deepEqual(visibleText(snapshot), ["assistant:Hi! I'm your Meal Planner."]);
  } finally {
    await live.close();
  }
});

test("Stop ends the running reply, keeps what was written, and the Bot is idle again", async () => {
  const fauxModels = createFauxModels([slowAnswer()], { tokensPerSecond: 40 });
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "go", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, { what: "a partial reply" });
    live.projection.notifyStopping("bot:a");
    const state = await live.service.stop("bot:a");
    assert.equal(state.kind, "idle");
    await waitFor(() => tape.view?.partial === null && tape.view.state.kind === "idle", {
      what: "the stop to land",
    });
    const phases = observedPhases(tape.events);
    assert.ok(phases.includes("stopping"), phases.join(" → "));
    assert.equal(phases[phases.length - 1], null);
    const last = tape.view!.entries[tape.view!.entries.length - 1];
    assert.equal(last?.type, "assistant");
    assert.equal(last?.type === "assistant" ? last.stopReason : null, "aborted");
    assert.match(last?.type === "assistant" ? last.text : "", /^word/u);
    assert.equal(fauxModels.calls(), 1);
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("two windows on one Bot both follow the reply, and one leaving does not stop the other", async () => {
  const fauxModels = createFauxModels([
    fauxAssistantMessage("first answer"),
    fauxAssistantMessage("second answer"),
  ]);
  const live = await start(fauxModels);
  try {
    const left = recorder();
    const right = recorder();
    const a = await live.projection.subscribe("bot:a", left.sink);
    left.start(a.snapshot);
    const b = await live.projection.subscribe("bot:a", right.sink);
    right.start(b.snapshot);
    const sent = await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    const answered = (tape: ReturnType<typeof recorder>, text: string) =>
      visibleText(tape.view).includes(`assistant:${text}`) && tape.view?.state.kind === "idle";
    await waitFor(() => answered(left, "first answer") && answered(right, "first answer"), {
      what: "both windows",
    });

    a.unsubscribe();
    const again = await live.service.send("bot:a", { text: "two", requestId: "desk-2" });
    await live.service.awaitReply("bot:a", again.submissionId, new AbortController().signal);
    await waitFor(() => answered(right, "second answer"), { what: "the remaining window" });
    assert.equal(visibleText(left.view).includes("assistant:second answer"), false);
    assert.equal(left.gaps + right.gaps, 0);
    b.unsubscribe();
  } finally {
    await live.close();
  }
});

test("a Bot deleted while its chat is open sends that chat nothing more and cannot be reopened", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("hello")]);
  const flushes: Array<() => void> = [];
  const live = await start(fauxModels, {
    projection: { schedule: (flush) => flushes.push(flush) },
  });
  try {
    const tape = recorder();
    const { snapshot } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    const sent = await live.service.send("bot:a", { text: "hi", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    // Events are waiting to be flushed when the Bot is deleted.
    await waitFor(() => flushes.length > 0, { what: "pending events" });
    await live.service.deleteBot("bot:a");
    await live.projection.close("bot:a");
    for (const flush of flushes.splice(0)) flush();
    assert.equal(tape.events.length, 0, "nothing is delivered after the delete");
    // A late state change for the deleted Bot opens nothing.
    live.projection.notifyState("bot:a", { kind: "idle" });
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(tape.events.length, 0);
    await assert.rejects(live.projection.subscribe("bot:a", recorder().sink));
  } finally {
    await live.close();
  }
});

test("connect cards carry their current status, and refresh re-sends a changed one", async () => {
  const dismissed = new Set<string>();
  const fauxModels = createFauxModels([]);
  const live = await start(fauxModels, {
    projection: {
      connectCardStatus: async (_botId, card) =>
        dismissed.has(card.pluginId) ? "dismissed" : card.status,
    },
  });
  try {
    const conversation = await live.service.conversation("bot:a");
    await conversation.submit(
      {
        type: "write",
        entry: {
          kind: BOT_CONNECT_CARD_ENTRY_KIND,
          data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
        },
      },
      ctx,
    );
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    const status = () => {
      const card = tape.view?.entries.find((entry) => entry.type === "connect_card");
      return card?.type === "connect_card" ? card.card.status : null;
    };
    assert.equal(status(), "pending");
    dismissed.add("notion");
    await live.projection.refresh("bot:a");
    await waitFor(() => status() === "dismissed", { what: "the dismissed status" });
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a pending connect card ignores unchanged streaming frames and updates via refreshConnectCards mid-reply", async () => {
  const dismissed = new Set<string>();
  let lookups = 0;
  const fauxModels = createFauxModels([slowAnswer()], { tokensPerSecond: 40 });
  const live = await start(fauxModels, {
    projection: {
      connectCardStatus: async (_botId, card) => {
        lookups += 1;
        return dismissed.has(card.pluginId) ? "dismissed" : card.status;
      },
    },
  });
  try {
    const conversation = await live.service.conversation("bot:a");
    await conversation.submit(
      {
        type: "write",
        entry: {
          kind: BOT_CONNECT_CARD_ENTRY_KIND,
          data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
        },
      },
      ctx,
    );
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    const status = () => {
      const card = tape.view?.entries.find((entry) => entry.type === "connect_card");
      return card?.type === "connect_card" ? card.card.status : null;
    };
    await live.service.send("bot:a", { text: "go", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, { what: "a partial reply" });
    assert.equal(status(), "pending");
    const entriesMidReply = tape.view!.entries.length;
    const partialBefore = tape.view!.partial!;
    const lookupsMidReply = lookups;
    // The card's status changes outside the transcript: partial-text frames with
    // unchanged entries skip card lookups, and refreshConnectCards pushes the update.
    dismissed.add("notion");
    await waitFor(() => (tape.view?.partial?.length ?? 0) > partialBefore.length, {
      what: "additional streamed reply text",
    });
    assert.equal(
      lookups,
      lookupsMidReply,
      "unchanged streaming frames do not re-check card status",
    );
    assert.equal(status(), "pending");
    await live.projection.refreshConnectCards("bot:a");
    await waitFor(() => status() === "dismissed", { what: "the dismissed status" });
    assert.equal(tape.view!.entries.length, entriesMidReply);
    assert.notEqual(tape.view!.partial, null);
    live.projection.notifyStopping("bot:a");
    await live.service.stop("bot:a");
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a durable pending connect card that resolved to connected still re-resolves on late subscribe and refreshConnectCards", async () => {
  let liveStatus: "pending" | "connected" | "needs_access" = "connected";
  const fauxModels = createFauxModels([slowAnswer()], { tokensPerSecond: 40 });
  const live = await start(fauxModels, {
    projection: {
      connectCardStatus: async (_botId, card) =>
        card.pluginId === "notion" ? liveStatus : card.status,
    },
  });
  try {
    const conversation = await live.service.conversation("bot:a");
    await conversation.submit(
      {
        type: "write",
        entry: {
          kind: BOT_CONNECT_CARD_ENTRY_KIND,
          data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
        },
      },
      ctx,
    );
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    const cardStatusOf = (entries: readonly BotTranscriptEntry[] | undefined) => {
      const card = entries?.find((entry) => entry.type === "connect_card");
      return card?.type === "connect_card" ? card.card.status : null;
    };
    assert.equal(cardStatusOf(tape.view?.entries), "connected");

    // If external state changes while idle and a second window subscribes without an explicit refresh,
    // ensureProjected re-resolves because baseEntries still holds the durable pending card.
    liveStatus = "needs_access";
    const second = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(cardStatusOf(second.snapshot.entries), "needs_access");
    await waitFor(() => cardStatusOf(tape.view?.entries) === "needs_access", {
      what: "needs_access pushed to existing subscriber",
    });
    second.unsubscribe();

    // Restore to connected via refreshConnectCards, then verify reverting back to pending mid-stream works via refreshConnectCards.
    liveStatus = "connected";
    await live.projection.refreshConnectCards("bot:a");
    await waitFor(() => cardStatusOf(tape.view?.entries) === "connected", {
      what: "connected status restored",
    });

    await live.service.send("bot:a", { text: "go", requestId: "desk-revert-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, { what: "a partial reply" });
    liveStatus = "pending";
    await live.projection.refreshConnectCards();
    await waitFor(() => cardStatusOf(tape.view?.entries) === "pending", {
      what: "reverted pending status during streaming",
    });

    live.projection.notifyStopping("bot:a");
    await live.service.stop("bot:a");
    first.unsubscribe();
  } finally {
    await live.close();
  }
});

test("a waiting question reaches subscribers and late joiners, and its answer replaces it with a reply", async () => {
  const questions = createBotQuestions();
  const fauxModels = createFauxModels([
    fauxAssistantMessage([fauxToolCall(QUESTION_TOOL_NAME, QUESTION_ARGS)], {
      stopReason: "toolUse",
    }),
    fauxAssistantMessage("Blue banner coming up."),
  ]);
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: questionEntries(questions, "bot:a") }) },
    projection: { question: (botId) => questions.pending(botId)[0] ?? null },
  });
  const stopListening = questions.onChange((botId) => void live.projection.refreshQuestion(botId));
  try {
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    assert.equal(first.snapshot.question, null);
    await live.service.send("bot:a", { text: "pick a colour", requestId: "desk-1" });
    await waitFor(() => tape.view?.question != null, { what: "the question event" });
    const waitId = tape.view!.question!.waitId;
    assert.equal(tape.view!.question!.questions[0]!.question, QUESTION_ARGS.questions[0]!.question);

    const late = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(
      late.snapshot.question?.waitId,
      waitId,
      "a window opened later sees the same card",
    );
    late.unsubscribe();

    assert.equal(questions.answer("bot:a", waitId, optionAnswer(waitId, "Blue")), "answered");
    await waitFor(
      () =>
        tape.view?.question === null &&
        visibleText(tape.view).includes("assistant:Blue banner coming up."),
      { what: "the answer and the reply" },
    );
    assert.equal(tape.gaps, 0);
    const answer = tape.view!.entries.find((entry) => entry.type === "question_answer");
    assert.equal(answer?.type === "question_answer" ? answer.text : undefined, "Blue");
    first.unsubscribe();
  } finally {
    stopListening();
    await live.close();
  }
});

test("needsYou agrees with the summary, with or without an open feed, and never reads the transcript", async () => {
  const serviceRef: { current?: BotSessionRuntime } = {};
  let transcriptReads = 0;
  let issueOpen = false;
  let unavailable = false;
  const live = await start(createFauxModels([fauxAssistantMessage("Hello.")]), {
    projection: {
      conversation: async (botId) => {
        transcriptReads += 1;
        return serviceRef.current!.conversation(botId);
      },
      state: async (botId) =>
        unavailable
          ? { kind: "unavailable", reason: "held_by_live_process" }
          : serviceRef.current!.state(botId),
      issuePending: () => issueOpen,
    },
  });
  serviceRef.current = live.service;
  const agree = async (expected: boolean, label: string) => {
    const before = transcriptReads;
    const needsYou = await live.projection.needsYou("bot:a");
    assert.equal(transcriptReads, before, `the cheap read opens no transcript (${label})`);
    assert.equal(needsYou, expected, label);
    const summary = await live.projection.summary("bot:a");
    assert.equal(summary.needsYou, expected, `the summary agrees (${label})`);
  };
  const states = [
    [false, false],
    [true, false],
    [false, true],
    [true, true],
  ] as const;
  try {
    for (const [open, gone] of states) {
      issueOpen = open;
      unavailable = gone;
      // With no open feed, an unavailable Bot never needs the person.
      await agree(open && !gone, `no feed, issue ${open}, unavailable ${gone}`);
    }

    issueOpen = false;
    unavailable = false;
    const tape = recorder();
    const watching = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(watching.snapshot);
    for (const [open, gone] of states) {
      issueOpen = open;
      unavailable = gone;
      // An open feed keeps its own state, so an open issue counts whatever the session reports.
      await agree(open, `open feed, issue ${open}, unavailable ${gone}`);
    }

    issueOpen = false;
    unavailable = false;
    await live.service.send("bot:a", { text: "hello", requestId: "feed-signals" });
    await waitFor(() => visibleText(tape.view).includes("assistant:Hello."), {
      what: "the existing live feed's reply",
    });
    const before = transcriptReads;
    assert.notEqual((await live.projection.summary("bot:a")).lastReplyAt, null);
    assert.equal(transcriptReads, before, "an open feed reuses its admitted entries");
    watching.unsubscribe();
    issueOpen = true;
    unavailable = true;
    await agree(false, "feed closed, issue open, unavailable");
  } finally {
    await live.close();
  }
});

test("a waiting hand-off reaches subscribers and late joiners, reads as waiting, and Done becomes the person's line before the reply", async () => {
  const handoffs = createBotHandoffs();
  const fauxModels = createFauxModels([
    fauxAssistantMessage([fauxToolCall(HANDOFF_TOOL_NAME, HANDOFF_ARGS)], {
      stopReason: "toolUse",
    }),
    fauxAssistantMessage("Thanks, the transfer is through."),
  ]);
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: handoffEntries(handoffs, "bot:a") }) },
    projection: { handoff: (botId) => handoffs.pending(botId)[0] ?? null },
  });
  const stopListening = handoffs.onChange((botId) => void live.projection.refreshHandoff(botId));
  try {
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    assert.equal(first.snapshot.handoff, null);
    await live.service.send("bot:a", { text: "move the savings", requestId: "desk-1" });
    await waitFor(() => tape.view?.handoff != null, { what: "the hand-off event" });
    const card = tape.view!.handoff!;
    assert.equal(card.action, "Enter the 2FA code for your bank");
    assert.equal(card.open?.url, "https://bank.example/verify");
    await waitFor(() => tape.view?.activity?.phase === "waiting", { what: "the waiting line" });
    assert.equal(
      (await live.projection.summary("bot:a")).needsYou,
      true,
      "the Bot list shows it needs the person",
    );

    const late = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(
      late.snapshot.handoff?.waitId,
      card.waitId,
      "a window opened later sees the same card",
    );
    late.unsubscribe();

    assert.equal(
      handoffs.answer("bot:a", card.waitId, { outcome: "done", note: "Code entered." }),
      "answered",
    );
    await waitFor(
      () =>
        tape.view?.handoff === null &&
        visibleText(tape.view).includes("assistant:Thanks, the transfer is through."),
      { what: "the answer and the reply" },
    );
    assert.equal(tape.gaps, 0);
    const shown = visibleText(tape.view);
    assert.ok(
      shown.indexOf("handoff_result") < shown.indexOf("assistant:Thanks, the transfer is through."),
      shown.join(" | "),
    );
    const result = tape.view!.entries.find((entry) => entry.type === "handoff_result");
    assert.deepEqual(
      result?.type === "handoff_result"
        ? [result.kind, result.outcome, result.action, result.note]
        : undefined,
      ["action", "done", "Enter the 2FA code for your bank", "Code entered."],
    );
    const rows = botTranscriptRows(tape.view!.entries, null, { running: false, level: "summary" });
    assert.ok(
      rows.some(
        (row) =>
          row.kind === "handoff_result" &&
          row.text === "You did this: Enter the 2FA code for your bank",
      ),
    );
    assert.equal((await live.projection.summary("bot:a")).needsYou, false);
    first.unsubscribe();
  } finally {
    stopListening();
    await live.close();
  }
});

test("a hand-off that opens or settles without a refresh reaching the open chat is caught up when the next window subscribes", async () => {
  const handoffs = createBotHandoffs();
  const fauxModels = createFauxModels([
    fauxAssistantMessage([fauxToolCall(HANDOFF_TOOL_NAME, HANDOFF_ARGS)], {
      stopReason: "toolUse",
    }),
    fauxAssistantMessage("Thanks, the transfer is through."),
  ]);
  // No `refreshHandoff` wiring: only a subscribe can bring the open feed up to date.
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: handoffEntries(handoffs, "bot:a") }) },
    projection: { handoff: (botId) => handoffs.pending(botId)[0] ?? null },
  });
  try {
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    await live.service.send("bot:a", { text: "move the savings", requestId: "desk-1" });
    await waitFor(() => handoffs.pending("bot:a").length === 1, { what: "the hand-off card" });
    const [card] = handoffs.pending("bot:a");
    assert.equal(tape.view?.handoff ?? null, null, "nothing told the open chat yet");

    const opened = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(
      opened.snapshot.handoff?.waitId,
      card!.waitId,
      "the new window shows the waiting card",
    );
    await waitFor(() => tape.view?.handoff?.waitId === card!.waitId, {
      what: "the catch-up event in the open chat",
    });
    opened.unsubscribe();

    assert.equal(handoffs.answer("bot:a", card!.waitId, { outcome: "done" }), "answered");
    await waitFor(
      () => visibleText(tape.view).includes("assistant:Thanks, the transfer is through."),
      { what: "the reply" },
    );
    assert.equal(
      tape.view?.handoff?.waitId,
      card!.waitId,
      "the settled card has not reached the open chat yet",
    );
    const settled = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(settled.snapshot.handoff, null, "a window opened after the answer shows no card");
    await waitFor(() => tape.view?.handoff === null, { what: "the open chat losing the card" });
    settled.unsubscribe();
    assert.equal(tape.gaps, 0);
    first.unsubscribe();
  } finally {
    await live.close();
  }
});

test("only a settled hand-off becomes the person's line; a stopped or refused one stays a tool result", () => {
  const call = (id: string, name: string) => ({
    type: "toolCall",
    id,
    name,
    arguments: { action: "Pay the invoice" },
  });
  const result = (
    id: number,
    toolCallId: string,
    toolName: string,
    isError: boolean,
    details: unknown,
  ) => ({
    id,
    kind: "pi.tool-result",
    data: {
      diagnostics: isError ? [{ severity: "error", code: "aborted", message: "stopped" }] : [],
    },
    model: [
      {
        role: "toolResult",
        toolCallId,
        toolName,
        isError,
        details,
        content: [{ type: "text", text: "…" }],
        timestamp: 2_000 + id,
      },
    ],
  });
  const entries = projectBotTranscript([
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Pay it" }], timestamp: 900 }],
    },
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "toolUse",
          timestamp: 1_000,
          content: [
            call("h1", "hand_off"),
            call("h2", "hand_off"),
            call("h3", "hand_off"),
            call("h4", "sign_in"),
          ],
        },
      ],
    },
    result(3, "h1", "hand_off", false, {
      kind: "action",
      outcome: "skipped",
      action: "Pay the invoice",
    }),
    result(4, "h2", "hand_off", true, {
      kind: "action",
      outcome: "done",
      action: "Pay the invoice",
    }),
    result(5, "h3", "hand_off", false, { answerText: "not a hand-off" }),
    result(6, "h4", "sign_in", false, {
      kind: "sign_in",
      outcome: "done",
      action: "Sign in to github.com",
      origin: "https://github.com",
    }),
  ] as never);
  const lines = entries.flatMap((entry) =>
    entry.type === "handoff_result"
      ? [`${entry.id} ${entry.outcome}`]
      : entry.type === "tool_result"
        ? [`tool ${entry.toolCallId} ${entry.status}`]
        : [],
  );
  assert.deepEqual(lines, [
    "handoff:h1 skipped",
    "tool h2 stopped",
    "tool h3 ok",
    "handoff:h4 done",
  ]);
  const signIn = entries.find((entry) => entry.id === "handoff:h4");
  assert.equal(signIn?.type === "handoff_result" ? signIn.origin : undefined, "https://github.com");
  assert.deepEqual(
    botTranscriptRows(entries, null, { running: false, level: "summary" }).flatMap((row) =>
      row.kind === "handoff_result" ? [row.text] : [],
    ),
    ["You skipped this: Pay the invoice", "You signed in to github.com"],
  );
  assert.deepEqual(
    botTranscriptPreview(entries),
    { text: "You signed in to github.com", at: 2_006 },
    "the Bot list previews the person's answer",
  );
});

test("a rule hand-off's answer reads right after the call it stopped; the last answer for a call wins and malformed ones never show", () => {
  const rule = { id: "default.purchase", label: "Make a purchase or booking" };
  const call = (id: string) => ({
    type: "toolCall",
    id,
    name: "computer_use",
    arguments: { action: "click", element: 3 },
  });
  const blocked = (id: number, toolCallId: string) => ({
    id,
    kind: "pi.tool-result",
    data: { diagnostics: [{ severity: "error", code: "blocked", message: "blocked" }] },
    model: [
      {
        role: "toolResult",
        toolCallId,
        toolName: "computer_use",
        isError: true,
        content: [{ type: "text", text: "Tool call blocked: The person did this themselves." }],
        timestamp: 2_000 + id,
      },
    ],
  });
  const answer = (id: number, data: Record<string, unknown>) => ({
    id,
    kind: "aiden.handoff-result",
    data,
  });
  const entries = projectBotTranscript([
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Order it" }], timestamp: 900 }],
    },
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "toolUse",
          timestamp: 1_000,
          content: [call("r1"), call("r2")],
        },
      ],
    },
    answer(3, { kind: "action", outcome: "skipped", action: rule.label, toolCallId: "r1", rule }),
    answer(4, {
      kind: "action",
      outcome: "done",
      action: rule.label,
      note: "Booked for two",
      toolCallId: "r1",
      rule,
    }),
    blocked(5, "r1"),
    // Not a rule entry (no rule), and one with an overlong action: neither shows.
    answer(6, { kind: "action", outcome: "done", action: rule.label, toolCallId: "r2" }),
    answer(7, { kind: "action", outcome: "done", action: "x".repeat(161), toolCallId: "r2", rule }),
    // Its blocked result never landed (a crash after recording): it reads where it was written.
    answer(8, { kind: "action", outcome: "done", action: rule.label, toolCallId: "r9", rule }),
    blocked(9, "r2"),
  ] as never);
  const lines = entries.flatMap((entry) =>
    entry.type === "handoff_result"
      ? [`${entry.id} ${entry.outcome}`]
      : entry.type === "tool_result"
        ? [`tool ${entry.toolCallId} ${entry.status}`]
        : [],
  );
  assert.deepEqual(lines, [
    "tool r1 blocked",
    "handoff:r1 done",
    "handoff:r9 done",
    "tool r2 blocked",
  ]);
  const r1 = entries.find((entry) => entry.id === "handoff:r1");
  assert.deepEqual(
    r1?.type === "handoff_result" ? { kind: r1.kind, note: r1.note, at: r1.at } : undefined,
    { kind: "action", note: "Booked for two", at: 2_005 },
  );
  const rows = botTranscriptRows(entries, null, { running: false, level: "summary" });
  assert.deepEqual(
    rows.flatMap((row) => (row.kind === "handoff_result" ? [row.text] : [])),
    ["You did this: Make a purchase or booking", "You did this: Make a purchase or booking"],
  );
});

test("a provider that reuses a call id in every turn still gives each hand-off answer its own row, in its own turn", () => {
  const rule = { id: "default.purchase", label: "Make a purchase or booking" };
  const ask = (id: number, text: string) => ({
    id,
    kind: "pi.user",
    model: [{ role: "user", content: [{ type: "text", text }], timestamp: 1_000 * id }],
  });
  const calling = (id: number, name: string) => ({
    id,
    kind: "pi.assistant",
    model: [
      {
        role: "assistant",
        stopReason: "toolUse",
        timestamp: 1_000 * id,
        content: [{ type: "toolCall", id: "call_0", name, arguments: { action: "Pay" } }],
      },
    ],
  });
  const settled = (id: number, toolName: string, isError: boolean, details?: unknown) => ({
    id,
    kind: "pi.tool-result",
    data: {
      diagnostics: isError ? [{ severity: "error", code: "blocked", message: "blocked" }] : [],
    },
    model: [
      {
        role: "toolResult",
        toolCallId: "call_0",
        toolName,
        isError,
        details,
        content: [{ type: "text", text: "…" }],
        timestamp: 1_000 * id,
      },
    ],
  });
  const ruleAnswer = (id: number, outcome: string, note: string) => ({
    id,
    kind: "aiden.handoff-result",
    data: { kind: "action", outcome, action: rule.label, note, toolCallId: "call_0", rule },
  });
  const entries = projectBotTranscript([
    ask(1, "Pay the invoice"),
    calling(2, "hand_off"),
    settled(3, "hand_off", false, {
      kind: "action",
      outcome: "done",
      action: "Pay the invoice",
      note: "Invoice paid",
    }),
    ask(4, "Pay the rent"),
    calling(5, "hand_off"),
    settled(6, "hand_off", false, {
      kind: "action",
      outcome: "skipped",
      action: "Pay the rent",
      note: "Rent later",
    }),
    ask(7, "Book the table"),
    calling(8, "computer_use"),
    ruleAnswer(9, "done", "Table booked"),
    settled(10, "computer_use", true),
    ask(11, "Book the flight"),
    calling(12, "computer_use"),
    ruleAnswer(13, "skipped", "Flight later"),
    settled(14, "computer_use", true),
  ] as never);
  const handoffRows = entries.filter((entry) => entry.type === "handoff_result");
  assert.deepEqual(
    handoffRows.map((entry) =>
      entry.type === "handoff_result" ? `${entry.outcome} (${entry.note})` : "",
    ),
    [
      "done (Invoice paid)",
      "skipped (Rent later)",
      "done (Table booked)",
      "skipped (Flight later)",
    ],
    "every turn shows its own answer, once",
  );
  assert.equal(new Set(handoffRows.map((entry) => entry.id)).size, 4, "no two rows share an id");
  assert.equal(
    handoffRows[0]!.id,
    "handoff:call_0",
    "the first answer keeps the id every client already has",
  );
  // Each answer sits in its own turn: right after the person's ask (or the call it stopped) of that turn.
  const order = entries.flatMap((entry) =>
    entry.type === "user"
      ? [entry.text]
      : entry.type === "handoff_result"
        ? [entry.note ?? ""]
        : [],
  );
  assert.deepEqual(order, [
    "Pay the invoice",
    "Invoice paid",
    "Pay the rent",
    "Rent later",
    "Book the table",
    "Table booked",
    "Book the flight",
    "Flight later",
  ]);
});

test("Stop pressed while a slow tool runs ends the chat with the person's stopped line", async () => {
  const reader = countingTool(
    "read_file",
    (_params, signal) =>
      new Promise<string>((_resolve, reject) => {
        signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
      }),
  );
  const fauxModels = createFauxModels(
    [
      fauxAssistantMessage([fauxToolCall("read_file", { text: "groceries" })], {
        stopReason: "toolUse",
      }),
      fauxAssistantMessage("word ".repeat(40)),
    ],
    { tokensPerSecond: 40 },
  );
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: [{ tool: reader, replay: "safe" }] }) },
  });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "What's on my list?", requestId: "desk-1" });
    await waitFor(() => tape.view?.activity?.phase === "reading", { what: "the tool to run" });
    live.projection.notifyStopping("bot:a");
    const state = await live.service.stop("bot:a");
    assert.equal(state.kind, "idle");
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the stop to land",
    });
    const entries = tape.view!.entries;
    const results = entries.filter((entry) => entry.type === "tool_result");
    assert.deepEqual(
      results.map((entry) => (entry.type === "tool_result" ? entry.status : null)),
      ["stopped"],
    );
    for (const level of ["quiet", "summary"] as const) {
      const rows = botTranscriptRows(entries, tape.view!.partial, { running: false, level });
      assert.equal(
        rows[rows.length - 1]?.kind,
        "stopped",
        `${level}: ${rows.map((row) => row.kind).join(", ")}`,
      );
      const recap = rows.find((row) => row.kind === "recap");
      if (recap?.kind === "recap")
        assert.deepEqual(
          recap.steps.map((step) => step.status),
          ["stopped"],
        );
    }
    assert.equal(fauxModels.calls(), 1, "the second reply never ran");
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a reply's activity follows the work: getting ready, reading while a file tool runs, writing, then nothing", async () => {
  let release!: () => void;
  const released = new Promise<void>((resolve) => (release = resolve));
  const reader = countingTool("read_file", async () => {
    await released;
    return "eggs, milk";
  });
  const fauxModels = createFauxModels(
    [
      fauxAssistantMessage([fauxToolCall("read_file", { text: "groceries" })], {
        stopReason: "toolUse",
      }),
      fauxAssistantMessage("word ".repeat(60)),
    ],
    { tokensPerSecond: 40 },
  );
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: [{ tool: reader, replay: "safe" }] }) },
  });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    assert.equal(snapshot.activity, null);
    const sent = await live.service.send("bot:a", {
      text: "What's on my list?",
      requestId: "desk-1",
    });
    await waitFor(() => tape.view?.activity?.phase === "reading", { what: "the reading phase" });
    assert.deepEqual(tape.view?.activity?.step, { kind: "reading", label: "Reading" });
    assert.ok((tape.view?.activity?.startedAt ?? 0) > 0);
    release();
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the line to clear",
    });
    const phases = observedPhases(tape.events);
    assert.ok(
      inOrder(phases, ["preparing", "thinking", "reading", "thinking", "writing"]),
      phases.join(" → "),
    );
    assert.ok(phases.includes("writing"), phases.join(" → "));
    assert.equal(phases[phases.length - 1], null);
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("thinking text is never projected, in the transcript or the live activity", () => {
  const entries = [
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Hi" }], timestamp: 1 }],
    },
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "stop",
          timestamp: 2,
          content: [fauxThinking("SECRET-PLAN"), fauxText("Done.")],
        },
      ],
    },
  ];
  assert.doesNotMatch(JSON.stringify(projectBotTranscript(entries as never)), /SECRET-PLAN/u);
  const activity = liveBotActivity({
    entries: entries as never,
    docs: {
      "pi.live": {
        run: { taskId: 1, inputs: [1] },
        generation: { attempt: 1, message: { content: [fauxThinking("SECRET-PLAN")] } },
      },
    },
    waiting: false,
    stopping: false,
    resuming: false,
    startedAt: 5,
  });
  assert.deepEqual(activity, { phase: "thinking", startedAt: 5 });
});

test("the live phase reads stop, a waiting card, compaction, the newest running tool, and resume, in that order", () => {
  const user = { id: 1, kind: "pi.user", model: [{ role: "user", content: "go", timestamp: 1 }] };
  const calling = {
    id: 2,
    kind: "pi.assistant",
    model: [
      {
        role: "assistant",
        stopReason: "toolUse",
        timestamp: 2,
        content: [
          { type: "toolCall", id: "c1", name: "read_file", arguments: { path: "lists/a.md" } },
          { type: "toolCall", id: "c2", name: "web_search", arguments: { query: "tofu bowls" } },
        ],
      },
    ],
  };
  const tools = [
    { callId: "c1", name: "read_file", status: "running" },
    { callId: "c2", name: "web_search", status: "running" },
  ];
  const base = {
    entries: [user, calling] as never,
    waiting: false,
    stopping: false,
    resuming: false,
    startedAt: 9,
  };
  const docs = (live: Record<string, unknown>) => ({
    "pi.live": { run: { taskId: 1, inputs: [1] }, ...live },
  });
  assert.equal(liveBotActivity({ ...base, docs: {} }), null, "no run, no line");
  assert.deepEqual(liveBotActivity({ ...base, docs: docs({ tools }) }), {
    phase: "searching",
    startedAt: 9,
    step: { kind: "searching", label: "Searching the web", detail: "tofu bowls" },
  });
  assert.equal(
    liveBotActivity({ ...base, docs: docs({ compactions: [{ blocking: true }], tools }) })?.phase,
    "tidying",
  );
  assert.equal(
    liveBotActivity({ ...base, waiting: true, docs: docs({ tools }) })?.phase,
    "waiting",
  );
  assert.equal(
    liveBotActivity({ ...base, waiting: true, stopping: true, docs: docs({ tools }) })?.phase,
    "stopping",
  );
  assert.equal(
    liveBotActivity({ ...base, entries: [user] as never, docs: docs({}) })?.phase,
    "preparing",
  );
  assert.equal(liveBotActivity({ ...base, docs: docs({}) })?.phase, "thinking");
  assert.equal(liveBotActivity({ ...base, resuming: true, docs: docs({}) })?.phase, "resuming");
  // A paused run's text and tool, still in `pi.live` when the Resume began, are not the resumed run's work.
  const paused = docs({
    tools,
    generation: { attempt: 1, message: { content: [{ type: "text", text: "Half a" }] } },
  });
  const resumed = { ...base, resuming: true, resumedFrom: JSON.stringify(paused["pi.live"]) };
  assert.equal(liveBotActivity({ ...resumed, docs: paused })?.phase, "resuming");
  assert.equal(liveBotActivity({ ...resumed, stopping: true, docs: paused })?.phase, "stopping");
  assert.equal(
    liveBotActivity({ ...resumed, docs: docs({ generation: { attempt: 1 } }) })?.phase,
    "resuming",
  );
  assert.equal(
    liveBotActivity({
      ...resumed,
      docs: docs({
        generation: { attempt: 1, message: { content: [{ type: "text", text: "Half a" }] } },
      }),
    })?.phase,
    "writing",
    "once anything live happened, text is the resumed run's",
  );
  assert.equal(
    liveBotActivity({
      ...base,
      docs: docs({
        generation: { attempt: 1, message: { content: [{ type: "text", text: "Here" }] } },
      }),
    })?.phase,
    "writing",
  );
});

test("Stop pressed while nothing runs is ignored, so the next reply never starts at Stopping", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("word ".repeat(40))], {
    tokensPerSecond: 40,
  });
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    live.projection.notifyStopping("bot:a");
    const sent = await live.service.send("bot:a", { text: "hi", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the reply to land",
    });
    assert.equal(observedPhases(tape.events).includes("stopping"), false);
    unsubscribe();
  } finally {
    await live.close();
  }
});

/** A reply that waits for `open()` before the model answers: the run holds its "before any output" line. */
function gatedAnswer(text: string) {
  let open!: () => void;
  const opened = new Promise<void>((resolve) => (open = resolve));
  return {
    open: () => open(),
    step: async () => {
      await opened;
      return fauxAssistantMessage(text);
    },
  };
}

test("each Stop and Resume intent reaches the desktop projection as its own call, until unwired", async () => {
  const reported: string[] = [];
  const intents = createBotTurnIntents({
    onError: (botId, intent, error) =>
      void reported.push(`${intent} ${botId}: ${(error as Error).message}`),
  });
  const calls: string[] = [];
  const projection = {
    notifyStopping: (botId: string) => void calls.push(`stopping ${botId}`),
    cancelStopping: (botId: string) => void calls.push(`cancel ${botId}`),
    notifyResuming: (botId: string) => void calls.push(`resuming ${botId}`),
  };
  // A listener that throws never keeps the next one from hearing the intent.
  intents.onIntent(() => {
    throw new Error("a broken surface");
  });
  const unwire = wireBotLiveTurnIntents({ intents, projection: () => projection });

  assert.equal(await stopWithIntents(intents, "bot:a", async () => "stopped"), "stopped");
  assert.deepEqual(calls, ["stopping bot:a"], "a Stop that took is never taken back");
  assert.deepEqual(
    reported,
    ["stopping bot:a: a broken surface"],
    "the surface that missed it is reported",
  );

  calls.length = 0;
  const refused = new Error("The Bot is held by another Aiden.");
  await assert.rejects(
    stopWithIntents(intents, "bot:b", async () => Promise.reject(refused)),
    (error) => error === refused,
  );
  assert.deepEqual(
    calls,
    ["stopping bot:b", "cancel bot:b"],
    "a Stop that failed takes Stopping back",
  );

  calls.length = 0;
  intents.announce("bot:c", "resuming");
  assert.deepEqual(calls, ["resuming bot:c"]);

  calls.length = 0;
  unwire();
  intents.announce("bot:a", "stopping");
  assert.deepEqual(calls, []);
  // The broken listener is still registered: each intent it missed is reported once.
  assert.deepEqual(reported, [
    "stopping bot:a: a broken surface",
    "stopping bot:b: a broken surface",
    "stopCancelled bot:b: a broken surface",
    "resuming bot:c: a broken surface",
    "stopping bot:a: a broken surface",
  ]);
});

test("a Stop for one Bot leaves another Bot's running reply on its work, never Stopping", async () => {
  const live = await start(
    createFauxModels([slowAnswer(), slowAnswer()], { tokensPerSecond: 40 }),
    {
      service: { knownBotIds: async () => new Set(["bot:a", "bot:b"]) },
    },
  );
  const intents = createBotTurnIntents();
  const unwire = wireBotLiveTurnIntents({ intents, projection: () => live.projection });
  try {
    const tapeA = recorder();
    const tapeB = recorder();
    const a = await live.projection.subscribe("bot:a", tapeA.sink);
    tapeA.start(a.snapshot);
    const b = await live.projection.subscribe("bot:b", tapeB.sink);
    tapeB.start(b.snapshot);
    await live.service.send("bot:a", { text: "tell me a story", requestId: "desk-a" });
    await live.service.send("bot:b", { text: "tell me another", requestId: "desk-b" });
    await waitFor(
      () => tapeA.view?.activity?.phase === "writing" && tapeB.view?.activity?.phase === "writing",
      {
        what: "both replies to stream",
      },
    );

    await stopWithIntents(intents, "bot:a", () => live.service.stop("bot:a"));
    await waitFor(() => tapeA.view?.activity === null && tapeA.view.state.kind === "idle", {
      what: "Bot A to stop",
    });
    assert.ok(
      observedPhases(tapeA.events).includes("stopping"),
      observedPhases(tapeA.events).join(" → "),
    );
    // Bot B's feed has handled every intent by now: a refresh runs after it on the same queue.
    await live.projection.refreshActivity("bot:b");
    assert.equal(tapeB.view?.state.kind, "running");
    assert.equal(tapeB.view?.activity?.phase, "writing");
    assert.equal(
      observedPhases(tapeB.events).includes("stopping"),
      false,
      observedPhases(tapeB.events).join(" → "),
    );
    a.unsubscribe();
    b.unsubscribe();
  } finally {
    unwire();
    await live.close();
  }
});

test("a Stop announced while nothing runs changes nothing, and the next reply starts at Getting ready", async () => {
  const answer = gatedAnswer("word ".repeat(20));
  const live = await start(createFauxModels([answer.step], { tokensPerSecond: 40 }));
  const intents = createBotTurnIntents();
  const unwire = wireBotLiveTurnIntents({ intents, projection: () => live.projection });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    // A double-tap on Stop after the last reply landed, from the Mac or a phone.
    await stopWithIntents(intents, "bot:a", () => live.service.stop("bot:a"));
    const sent = await live.service.send("bot:a", { text: "hi", requestId: "desk-1" });
    await waitFor(() => tape.view?.activity != null, { what: "the next reply's line" });
    assert.equal(tape.view?.activity?.phase, "preparing");
    answer.open();
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the reply to land",
    });
    assert.equal(
      observedPhases(tape.events).includes("stopping"),
      false,
      observedPhases(tape.events).join(" → "),
    );
    unsubscribe();
  } finally {
    answer.open();
    unwire();
    await live.close();
  }
});

test("a Stop that fails stops reading Stopping and the reply goes on; the Stop after it ends the reply", async () => {
  const live = await start(createFauxModels([slowAnswer()], { tokensPerSecond: 40 }));
  const intents = createBotTurnIntents();
  const unwire = wireBotLiveTurnIntents({ intents, projection: () => live.projection });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "tell me a story", requestId: "desk-1" });
    await waitFor(() => tape.view?.activity?.phase === "writing", { what: "the reply to stream" });
    const pressed = tape.events.length;
    await assert.rejects(
      stopWithIntents(intents, "bot:a", async () => {
        throw new Error("The Bot is held by another Aiden.");
      }),
    );
    const sincePressed = () => observedPhases(tape.events.slice(pressed));
    await waitFor(() => sincePressed()[sincePressed().length - 1] === "writing", {
      what: "the line to return to the work",
    });
    assert.deepEqual(observedPhases(tape.events.slice(pressed)), ["stopping", "writing"]);
    assert.equal(tape.view?.state.kind, "running", "the reply goes on");

    assert.equal(
      (await stopWithIntents(intents, "bot:a", () => live.service.stop("bot:a"))).kind,
      "idle",
    );
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the stop to land",
    });
    assert.ok(observedPhases(tape.events.slice(pressed)).lastIndexOf("stopping") > 0);
    unsubscribe();
  } finally {
    unwire();
    await live.close();
  }
});

test("Resume is announced only for a Resume the session carried out, and before the resumed run is published", async () => {
  const profileDir = tempProfile();
  const child = spawnHarnessChild("stream", [profileDir, "bot:killed", "req-killed"]);
  await child.waitFor("STREAMING");
  await child.kill();
  const intents = createBotTurnIntents();
  const heard: string[] = [];
  intents.onIntent((botId, intent) => void heard.push(`${intent} ${botId}`));
  const projectionRef: { current?: BotLiveProjection } = {};
  const live = await start(createFauxModels([fauxAssistantMessage("resumed answer")]), {
    service: {
      profileDir,
      knownBotIds: async () => new Set(["bot:a", "bot:killed"]),
      // The desktop wiring (`bot-session-main.ts`): the session announces a Resume it carried out.
      onResumed: (botId) => intents.announce(botId, "resuming"),
      onStateChange: (botId, state) => {
        heard.push(`${state.kind} ${botId}`);
        projectionRef.current?.notifyState(botId, state);
      },
    },
  });
  projectionRef.current = live.projection;
  const unwire = wireBotLiveTurnIntents({ intents, projection: () => live.projection });
  try {
    await live.service.initialize();
    heard.length = 0;
    // Nothing to pick up: an idle Bot's Resume announces nothing.
    assert.equal((await live.service.resume("bot:a", "desk-1")).kind, "idle");
    assert.equal((await live.service.resume("bot:a", "desk-1")).kind, "idle");
    assert.equal(heard.length, 0, heard.join(", "));

    await live.service.resume("bot:killed", "desk-2");
    await live.service.resume("bot:killed", "desk-2");
    // Heard before the running state, so the projection marks the run it starts.
    assert.deepEqual(heard.slice(0, 2), ["resuming bot:killed", "running bot:killed"]);
    await waitFor(async () => (await live.service.state("bot:killed")).kind === "idle", {
      what: "the resumed turn to finish",
    });
    assert.equal(heard.filter((line) => line.startsWith("resuming")).length, 1, heard.join(", "));
    heard.length = 0;
    assert.equal((await live.service.resume("bot:killed", "desk-2")).kind, "idle");
    assert.equal(heard.length, 0, "an observed Resume receipt publishes no new transition");
  } finally {
    unwire();
    await live.close();
  }
});

test("a Resume after a crash mid-reply picks up where it left off; the killed run's text is not new writing", async () => {
  const profileDir = tempProfile();
  const child = spawnHarnessChild("stream", [profileDir, "bot:killed", "req-killed"]);
  await child.waitFor("STREAMING");
  await child.kill();
  const answer = gatedAnswer("resumed answer");
  const intents = createBotTurnIntents();
  const projectionRef: { current?: BotLiveProjection } = {};
  const live = await start(createFauxModels([answer.step]), {
    service: {
      profileDir,
      knownBotIds: async () => new Set(["bot:killed"]),
      // The desktop wiring (`bot-session-main.ts`).
      onResumed: (botId) => intents.announce(botId, "resuming"),
      onStateChange: (botId, state) => projectionRef.current?.notifyState(botId, state),
    },
  });
  projectionRef.current = live.projection;
  const unwire = wireBotLiveTurnIntents({ intents, projection: () => live.projection });
  try {
    await live.service.initialize();
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:killed", tape.sink);
    tape.start(snapshot);
    assert.equal(snapshot.state.kind, "interrupted");
    assert.ok(snapshot.partial?.includes("word"), "the killed run's text is still on screen");

    await live.service.resume("bot:killed", "desk-1");
    // The model has not answered yet: the line holds through the resumed run's first live events.
    await waitFor(() => tape.view?.activity != null, { what: "the resumed run's line" });
    await live.projection.refreshActivity("bot:killed");
    assert.equal(tape.view?.activity?.phase, "resuming", observedPhases(tape.events).join(" → "));
    answer.open();
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the resumed turn to land",
    });
    const phases = observedPhases(tape.events).filter((phase) => phase !== null);
    assert.equal(phases[0], "resuming", phases.join(" → "));
    assert.ok(inOrder(phases, ["resuming", "writing"]), phases.join(" → "));
    unsubscribe();
  } finally {
    answer.open();
    unwire();
    await live.close();
  }
});

/** Every distinct (turn start, phase) the line showed, in order. */
function observedTurns(
  events: readonly BotLiveEvent[],
): Array<{ startedAt: number; phase: string }> {
  const seen: Array<{ startedAt: number; phase: string }> = [];
  for (const event of events) {
    const activity =
      event.type === "activity"
        ? event.activity
        : event.type === "snapshot"
          ? event.snapshot.activity
          : null;
    if (!activity) continue;
    const last = seen[seen.length - 1];
    if (last?.startedAt !== activity.startedAt || last.phase !== activity.phase) {
      seen.push({ startedAt: activity.startedAt, phase: activity.phase });
    }
  }
  return seen;
}

test("a Resume marks the run it started, and the turn after it reads normally", async () => {
  const fauxModels = createFauxModels(
    [fauxAssistantMessage("word ".repeat(30)), fauxAssistantMessage("word ".repeat(30))],
    { tokensPerSecond: 40 },
  );
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    const reply = async (text: string, requestId: string) => {
      const sent = await live.service.send("bot:a", { text, requestId });
      await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
      await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
        what: "the reply to land",
      });
    };
    live.projection.notifyResuming("bot:a");
    await reply("resumed turn", "desk-1");
    assert.ok(observedPhases(tape.events).includes("resuming"));
    const after = tape.events.length;
    await reply("the next turn", "desk-2");
    assert.equal(observedPhases(tape.events.slice(after)).includes("resuming"), false);
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a tool round hands the run to a new generation but is still one turn: one start time, and Stop keeps reading Stopping", async () => {
  let release!: () => void;
  const released = new Promise<void>((resolve) => (release = resolve));
  const reader = countingTool("read_file", async () => {
    await released;
    return "eggs, milk";
  });
  const fauxModels = createFauxModels(
    [
      fauxAssistantMessage([fauxToolCall("read_file", { text: "groceries" })], {
        stopReason: "toolUse",
      }),
      fauxAssistantMessage("word ".repeat(40)),
    ],
    { tokensPerSecond: 40 },
  );
  let tick = 1_000;
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: [{ tool: reader, replay: "safe" }] }) },
    projection: { now: () => (tick += 1_000) },
  });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    const sent = await live.service.send("bot:a", { text: "list?", requestId: "desk-1" });
    await waitFor(() => tape.view?.activity?.phase === "reading", { what: "the reading phase" });
    live.projection.notifyStopping("bot:a");
    await waitFor(() => tape.view?.activity?.phase === "stopping", { what: "the stopping line" });
    const stoppedAt = tape.events.length;
    release();
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the reply to land",
    });
    const turns = observedTurns(tape.events);
    assert.equal(new Set(turns.map((turn) => turn.startedAt)).size, 1, JSON.stringify(turns));
    const after = observedPhases(tape.events.slice(stoppedAt)).filter((phase) => phase !== null);
    // The line never left Stopping after the hand-over: no other phase appears before it clears.
    assert.deepEqual(after, [], after.join(" → "));
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a follow-up turn queued behind a running one gets its own start time and a clean line", async () => {
  const fauxModels = createFauxModels([slowAnswer(), fauxAssistantMessage("word ".repeat(20))], {
    tokensPerSecond: 40,
  });
  let tick = 1_000;
  const live = await start(fauxModels, { projection: { now: () => (tick += 1_000) } });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "tell me a story", requestId: "desk-1" });
    await waitFor(() => tape.view?.activity?.phase === "writing", {
      what: "the first reply to stream",
    });
    live.projection.notifyStopping("bot:a");
    await waitFor(() => tape.view?.activity?.phase === "stopping", { what: "the stopping line" });
    const queued = await live.service.send("bot:a", { text: "and another", requestId: "desk-2" });
    await live.service.awaitReply("bot:a", queued.submissionId, new AbortController().signal);
    await waitFor(() => tape.view?.activity === null && tape.view.state.kind === "idle", {
      what: "the replies to land",
    });
    const turns = observedTurns(tape.events);
    const starts = [...new Set(turns.map((turn) => turn.startedAt))];
    assert.ok(starts.length >= 2, JSON.stringify(turns));
    assert.ok(starts[1]! > starts[0]!, JSON.stringify(turns));
    const second = turns.filter((turn) => turn.startedAt === starts[1]);
    assert.notEqual(second[0]?.phase, "stopping", JSON.stringify(turns));
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a follow-up sent while the Bot works shows as queued, and Remove withdraws it before it runs", async () => {
  const fauxModels = createFauxModels([slowAnswer(), fauxAssistantMessage("never")], {
    tokensPerSecond: 40,
  });
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    assert.deepEqual(snapshot.queued, []);
    await live.service.send("bot:a", { text: "Plan dinners", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, {
      what: "the first reply to stream",
    });
    const queued = await live.service.send("bot:a", {
      text: "Also add dessert",
      requestId: "desk-2",
      whenBusy: "followUp",
    });
    await waitFor(() => tape.view?.queued.length === 1, { what: "the queued message" });
    assert.deepEqual(tape.view?.queued, [
      {
        submissionId: queued.submissionId,
        mode: "followUp",
        text: "Also add dessert",
        imageCount: 0,
      },
    ]);
    assert.equal(await live.service.withdraw("bot:a", queued.submissionId), "withdrawn");
    await waitFor(() => tape.view?.queued.length === 0, { what: "the queued message to leave" });
    await live.service.stop("bot:a");
    await waitFor(() => tape.view?.state.kind === "idle", { what: "the stop" });
    assert.equal(fauxModels.calls(), 1, "the withdrawn follow-up never reached the model");
    assert.equal(visibleText(tape.view).includes("user:Also add dessert"), false);
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("Remove on a queued message whose turn already started withdraws nothing", async () => {
  const fauxModels = createFauxModels([fauxAssistantMessage("word ".repeat(30)), slowAnswer()], {
    tokensPerSecond: 40,
  });
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, { what: "the first reply" });
    const second = await live.service.send("bot:a", {
      text: "two",
      requestId: "desk-2",
      whenBusy: "followUp",
    });
    await waitFor(() => visibleText(tape.view).includes("user:two"), {
      what: "the follow-up to start",
    });
    assert.equal(await live.service.withdraw("bot:a", second.submissionId), "started");
    assert.equal(await live.service.withdraw("bot:a", "999999"), "gone");
    await live.service.stop("bot:a");
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("queued inputs are listed by the person's ids only; passive writes never show", () => {
  const notice = (data: unknown) => ({
    id: 1,
    mode: "write",
    entry: { kind: "aiden.bot-notice", data },
  });
  const docs = {
    "pi.inbox": {
      items: [
        notice({ notice: "routine", label: "Morning check-in", requestId: "routine:r1:1" }),
        { id: 2, mode: "followUp", content: "Check in on today" },
        { id: 4, mode: "followUp", content: "Introduce yourself" },
        {
          id: 5,
          mode: "steer",
          content: [
            { type: "text", text: "Make it vegetarian" },
            { type: "image", data: "AA", mimeType: "image/png" },
          ],
        },
      ],
    },
  };
  assert.deepEqual(liveQueuedInputIds(docs), ["2", "4", "5"]);
  // Only the ids classified as the person's own are listed; 2 and 4 are a routine's and the self-intro.
  assert.deepEqual(liveQueuedMessages(docs, new Set(["5"])), [
    { submissionId: "5", mode: "steer", text: "Make it vegetarian", imageCount: 1 },
  ]);
  // An id not classified yet (or a passive write's) never shows.
  assert.deepEqual(liveQueuedMessages(docs, new Set(["1"])), []);
  assert.deepEqual(liveQueuedMessages({}, new Set(["5"])), []);
});

/** Wait, outside the projection, until the conversation's `pi.inbox` satisfies `predicate`. */
async function waitForInbox(
  service: BotSessionRuntime,
  botId: string,
  predicate: (items: Array<{ mode?: string }>) => boolean,
): Promise<void> {
  const watch = await (await service.conversation(botId)).watch(ctx);
  const items = () =>
    (watch.value.docs["pi.inbox"] as { items?: Array<{ mode?: string }> } | undefined)?.items ?? [];
  watch.start(async () => undefined);
  try {
    await waitFor(() => predicate(items()), { what: "the inbox" });
  } finally {
    await watch.stop();
  }
}

const queuedTexts = (events: readonly BotLiveEvent[]) =>
  events.flatMap((event) => (event.type === "queued" ? event.queued.map((item) => item.text) : []));

test("a routine queued behind a reply that calls a tool is never listed, even once its notice is placed", async () => {
  let release!: () => void;
  const released = new Promise<void>((resolve) => (release = resolve));
  const reader = countingTool("read_file", async () => {
    await released;
    return "eggs, milk";
  });
  const fauxModels = createFauxModels(
    [
      fauxAssistantMessage([fauxToolCall("read_file", { text: "groceries" })], {
        stopReason: "toolUse",
      }),
      fauxAssistantMessage("word ".repeat(10)),
      fauxAssistantMessage("routine reply"),
    ],
    { tokensPerSecond: 40 },
  );
  const live = await start(fauxModels, {
    service: { extension: recordingDeps({ tools: [{ tool: reader, replay: "safe" }] }) },
  });
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "list?", requestId: "desk-1" });
    await waitFor(() => tape.view?.activity?.phase === "reading", { what: "the tool to run" });
    await live.service.send("bot:a", {
      text: "Check in on today",
      requestId: "routine:r1:1",
      label: "Morning check-in",
    });
    await waitForInbox(live.service, "bot:a", (items) =>
      items.some((item) => item.mode === "followUp"),
    );
    release();
    await waitFor(() => visibleText(tape.view).includes("assistant:routine reply"), {
      what: "the routine's reply",
    });
    await waitFor(() => tape.view?.state.kind === "idle", { what: "the Bot to settle" });
    assert.deepEqual(queuedTexts(tape.events), []);
    assert.deepEqual(tape.view?.queued, []);
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a notice left behind by Stop does not hide the person's next queued message", async () => {
  const fauxModels = createFauxModels([slowAnswer(), slowAnswer(), fauxAssistantMessage("never")], {
    tokensPerSecond: 40,
  });
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, {
      what: "the first reply to stream",
    });
    await live.service.send("bot:a", {
      text: "Check in on today",
      requestId: "routine:r1:1",
      label: "Morning check-in",
    });
    await live.service.stop("bot:a");
    await waitFor(() => tape.view?.state.kind === "idle", { what: "the stop" });
    await live.service.send("bot:a", { text: "two", requestId: "desk-2" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, {
      what: "the next reply to stream",
    });
    await live.service.send("bot:a", { text: "three", requestId: "desk-3", whenBusy: "followUp" });
    await waitFor(() => tape.view?.queued.some((item) => item.text === "three") === true, {
      what: "the queued message",
    });
    assert.equal(queuedTexts(tape.events).includes("Check in on today"), false);
    await live.service.stop("bot:a");
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("an intro prompt queued behind a running reply is not listed as the person's message", async () => {
  const fauxModels = createFauxModels([slowAnswer(), fauxAssistantMessage("hello there")], {
    tokensPerSecond: 40,
  });
  const live = await start(fauxModels);
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, {
      what: "the first reply to stream",
    });
    await live.service.send("bot:a", {
      text: "Introduce yourself",
      requestId: "intro:bot:a",
      hidden: true,
    });
    await live.service.send("bot:a", { text: "two", requestId: "desk-2" });
    await waitFor(() => tape.view?.queued.some((item) => item.text === "two") === true, {
      what: "the person's message",
    });
    assert.deepEqual(
      tape.view?.queued.map((item) => item.text),
      ["two"],
    );
    assert.equal(queuedTexts(tape.events).includes("Introduce yourself"), false);
    await live.service.stop("bot:a");
    unsubscribe();
  } finally {
    await live.close();
  }
});

/** A projection whose classification can be made to fail or come back empty, with every call and report counted. */
async function startFlaky() {
  const fauxModels = createFauxModels([slowAnswer(), fauxAssistantMessage("never")], {
    tokensPerSecond: 40,
  });
  const control = {
    mode: "ok" as "ok" | "throw" | "empty",
    calls: 0,
    reports: 0,
    callTimes: [] as number[],
  };
  const live = await start(fauxModels, {
    projection: {
      classifyRetryMs: 150,
      onError: () => {
        control.reports += 1;
      },
      quietInputs: async (botId, ids) => {
        control.calls += 1;
        control.callTimes.push(performance.now());
        if (control.mode === "throw") throw new Error("inspect failed");
        if (control.mode === "empty") return new Map();
        return live.service.quietInputs(botId, ids);
      },
    },
  });
  return { live, control };
}

test("while classifying fails, a cached routine stays hidden and the person's classified message stays listed; the new one waits, then appears", async () => {
  const { live, control } = await startFlaky();
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, {
      what: "the first reply to stream",
    });
    await live.service.send("bot:a", {
      text: "Check in on today",
      requestId: "routine:r1:1",
      label: "Morning check-in",
    });
    await live.service.send("bot:a", { text: "dessert", requestId: "desk-2" });
    await waitFor(() => tape.view?.queued.some((item) => item.text === "dessert") === true, {
      what: "dessert, classified",
    });
    control.mode = "throw";
    control.calls = 0;
    control.callTimes = [];
    control.reports = 0;
    await live.service.send("bot:a", { text: "drinks", requestId: "desk-3" });
    // The first failure and two retries, while the reply keeps streaming frames.
    await waitFor(() => control.calls >= 3, { what: "two classification retries" });
    assert.deepEqual(
      tape.view?.queued.map((item) => item.text),
      ["dessert"],
      "drinks waits; the routine never shows",
    );
    assert.equal(queuedTexts(tape.events).includes("Check in on today"), false);
    assert.equal(control.reports, 1, "one report per failure streak");
    // Frames arrive every ~25 ms; retries wait out the 150 ms pause instead of following them.
    const [firstCall, , thirdCall] = control.callTimes;
    assert.ok(
      thirdCall! - firstCall! >= 2 * 150 - 5,
      `retries are throttled, saw ${control.callTimes.length} calls`,
    );
    control.mode = "ok";
    await waitFor(() => tape.view?.queued.some((item) => item.text === "drinks") === true, {
      what: "drinks after the retry, with no new frame needed",
    });
    assert.deepEqual(
      tape.view?.queued.map((item) => item.text),
      ["dessert", "drinks"],
    );
    await live.service.stop("bot:a");
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("a retry timer that fires early never opens the classification pause before its time", async (t) => {
  // A busy event loop schedules timers from a stale loop time, so a timer can
  // fire before the classifier's own clock reaches the end of the pause.
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let clock = 1_000;
  const callsAt: number[] = [];
  let retries = 0;
  const classifier = createQueuedInputClassifier({
    classify: async () => {
      callsAt.push(clock);
      throw new Error("inspect failed");
    },
    now: () => clock,
    retryMs: 150,
    report: () => undefined,
    retry: () => {
      retries += 1;
    },
  });
  const docs = { "pi.inbox": { items: [{ id: "desk-3", mode: "followUp" }] } };
  try {
    assert.deepEqual([...(await classifier.personal(docs))], []);
    // The timer fires on schedule while the classifier's clock has only moved 100 ms.
    clock += 100;
    t.mock.timers.tick(150);
    assert.equal(retries, 0, "an early timer does not call for a retry");
    await classifier.personal(docs);
    assert.deepEqual(callsAt, [1_000], "no classification inside the pause");
    // Once the pause is over by the classifier's clock, the retry comes without a new frame.
    clock += 50;
    t.mock.timers.tick(50);
    assert.equal(retries, 1);
    await classifier.personal(docs);
    assert.deepEqual(callsAt, [1_000, 1_150]);
  } finally {
    classifier.close();
  }
});

test("an id the session cannot find stays hidden and is retried", async () => {
  const { live, control } = await startFlaky();
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    await live.service.send("bot:a", { text: "one", requestId: "desk-1" });
    await waitFor(() => (tape.view?.partial ?? "").length > 0, {
      what: "the first reply to stream",
    });
    control.mode = "empty";
    control.calls = 0;
    await live.service.send("bot:a", { text: "dessert", requestId: "desk-2" });
    // The first answer leaves dessert out, and so does the retry (whose outcome has landed once a third call starts).
    await waitFor(() => control.calls >= 3, { what: "two classification retries" });
    assert.deepEqual(tape.view?.queued, []);
    control.mode = "ok";
    await waitFor(() => tape.view?.queued.some((item) => item.text === "dessert") === true, {
      what: "dessert after the retry",
    });
    await live.service.stop("bot:a");
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("the last reply time ignores the person's newer messages and replies with no text", () => {
  assert.equal(botLastReplyAt([]), null);
  assert.equal(
    botLastReplyAt([
      {
        id: "a1",
        type: "assistant",
        text: "Here you go.",
        toolCalls: [],
        stopReason: "stop",
        at: 10,
      },
      { id: "a2", type: "assistant", text: "  ", toolCalls: [], stopReason: "toolUse", at: 20 },
      { id: "u2", type: "user", text: "Thanks", imageCount: 0, at: 30 },
    ]),
    10,
  );
});

test("the last reply time falls back past a reply that has no time", () => {
  assert.equal(
    botLastReplyAt([
      {
        id: "a1",
        type: "assistant",
        text: "Older reply.",
        toolCalls: [],
        stopReason: "stop",
        at: 10,
      },
      {
        id: "a2",
        type: "assistant",
        text: "Newer reply with no time.",
        toolCalls: [],
        stopReason: "stop",
      },
    ]),
    10,
  );
});

test("recent reply times list person-facing replies newest first, agreeing with the last reply time", () => {
  const entries: import("../../../renderer/shared/bot-live.js").BotTranscriptEntry[] = [
    { id: "a1", type: "assistant", text: "First.", toolCalls: [], stopReason: "stop", at: 10 },
    { id: "a2", type: "assistant", text: "  ", toolCalls: [], stopReason: "toolUse", at: 20 },
    { id: "u1", type: "user", text: "More?", imageCount: 0, at: 30 },
    { id: "a3", type: "assistant", text: "Second.", toolCalls: [], stopReason: "stop", at: 40 },
    { id: "a4", type: "assistant", text: "Third.", toolCalls: [], stopReason: "stop", at: 50 },
  ];
  assert.deepEqual(botRecentReplyTimes(entries), [50, 40, 10]);
  assert.equal(botRecentReplyTimes(entries)[0], botLastReplyAt(entries));
  assert.deepEqual(botRecentReplyTimes(entries, 2), [50, 40]);
  assert.deepEqual(botRecentReplyTimes([]), []);
});

test("a Bot held by another process is never reported as needing the person", async () => {
  const live = await start(createFauxModels([fauxAssistantMessage("Hello.")]), {
    projection: {
      state: async () => ({ kind: "unavailable", reason: "held_by_live_process" }),
      approvalPending: () => true,
    },
  });
  try {
    const summary = await live.projection.summary("bot:a");
    assert.equal(summary.needsYou, false);
    assert.equal(summary.lastReplyAt, null);
  } finally {
    await live.close();
  }
});

test("a message the person sent after the last reply does not move the last reply time", async () => {
  const live = await start(
    createFauxModels([fauxAssistantMessage("First answer."), slowAnswer()], {
      tokensPerSecond: 40,
    }),
  );
  try {
    const first = await live.service.send("bot:a", { text: "One", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", first.submissionId, new AbortController().signal);
    const answered = await live.projection.summary("bot:a");
    await live.service.send("bot:a", { text: "Two", requestId: "desk-2" });
    const waiting = await live.projection.summary("bot:a");
    assert.equal(waiting.preview, "Two", "the newest message is the person's");
    assert.equal(waiting.lastReplyAt, answered.lastReplyAt);
    assert.equal(typeof waiting.lastReplyAt, "number");
  } finally {
    await live.close();
  }
});

test("list summaries of a closed Bot read its transcript again only once it has changed", async () => {
  const live = await start(
    createFauxModels([
      fauxAssistantMessage("First answer."),
      fauxAssistantMessage("Second answer."),
    ]),
  );
  let contextReads = 0;
  const projection = createBotLiveProjection({
    conversation: async (botId) => {
      const conversation = await live.service.conversation(botId);
      return new Proxy(conversation, {
        get(target, key, receiver) {
          if (key === "context") {
            return (...args: Parameters<typeof target.context>) => {
              contextReads += 1;
              return target.context(...args);
            };
          }
          const value = Reflect.get(target, key, receiver);
          return typeof value === "function" ? value.bind(target) : value;
        },
      });
    },
    state: (botId) => live.service.state(botId),
    quietInputs: (botId, ids) => live.service.quietInputs(botId, ids),
  });
  try {
    const first = await live.service.send("bot:a", { text: "One", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", first.submissionId, new AbortController().signal);
    const answered = await projection.summary("bot:a");
    assert.equal(answered.preview, "First answer.");
    const reads = contextReads;
    for (let refresh = 0; refresh < 5; refresh += 1) {
      assert.deepEqual(
        await projection.summary("bot:a"),
        answered,
        "an unrelated refresh answers the same",
      );
    }
    assert.equal(contextReads, reads, "an unchanged transcript is not read again");

    const second = await live.service.send("bot:a", { text: "Two", requestId: "desk-2" });
    await live.service.awaitReply("bot:a", second.submissionId, new AbortController().signal);
    const next = await projection.summary("bot:a");
    assert.equal(next.preview, "Second answer.", "a new turn is read");
    assert.ok((next.lastReplyAt ?? 0) >= (answered.lastReplyAt ?? 0));
    assert.equal(contextReads, reads + 1);
  } finally {
    await projection.close();
    await live.close();
  }
});

test("a list summary says when the last reply arrived and whether the Bot is waiting on the person", async () => {
  let waiting = false;
  const live = await start(createFauxModels([fauxAssistantMessage("Here is your meal plan.")]), {
    projection: { approvalPending: () => waiting },
  });
  try {
    const before = await live.projection.summary("bot:a");
    assert.equal(before.lastReplyAt, null);
    assert.equal(before.needsYou, false);
    const sent = await live.service.send("bot:a", { text: "Plan dinners", requestId: "desk-1" });
    await live.service.awaitReply("bot:a", sent.submissionId, new AbortController().signal);
    const after = await live.projection.summary("bot:a");
    assert.equal(after.preview, "Here is your meal plan.");
    assert.equal(typeof after.lastReplyAt, "number");
    assert.equal(after.lastReplyAt, after.updatedAt, "the newest message is the reply");
    waiting = true;
    assert.equal((await live.projection.summary("bot:a")).needsYou, true);
  } finally {
    await live.close();
  }
});

test("a list summary reads a waiting question, hand-off and approval whether or not a chat is open", async () => {
  let question: BotPendingQuestion | null = null;
  let handoff: BotPendingHandoff | null = null;
  let approval = false;
  const live = await start(createFauxModels([fauxAssistantMessage("Hello.")]), {
    projection: {
      question: () => question,
      handoff: () => handoff,
      approvalPending: () => approval,
    },
  });
  try {
    const closed = async () => (await live.projection.summary("bot:a")).needsYou;
    assert.equal(await closed(), false);
    question = { botId: "bot:a", waitId: "w1", toolCallId: "t1", questions: [] };
    assert.equal(await closed(), true, "a question waits with no chat open");
    question = null;
    handoff = {
      botId: "bot:a",
      waitId: "w2",
      toolCallId: "t2",
      kind: "action",
      action: "Pay the invoice",
      source: "tool",
    };
    assert.equal(await closed(), true, "a hand-off waits with no chat open");
    handoff = null;
    approval = true;
    assert.equal(await closed(), true, "an approval waits with no chat open");
    approval = false;
    const { unsubscribe } = await live.projection.subscribe("bot:a", { send() {} });
    try {
      assert.equal(await closed(), false, "settled with a chat open");
      approval = true;
      assert.equal(await closed(), true, "an approval waits with a chat open");
    } finally {
      unsubscribe();
    }
  } finally {
    await live.close();
  }
});

test("peer intermediates stay visible while only the initiating root's sealed final creates attention", async () => {
  const { parseBotPeerTranscriptData } = await import("../../../renderer/shared/bot-peers.js");
  const entries: import("../../../renderer/shared/bot-live.js").BotTranscriptEntry[] = [
    { id: "person", type: "user", text: "Please check the calendar", imageCount: 0, at: 10 },
    {
      id: "ack",
      type: "assistant",
      text: "I will ask the calendar Bot",
      toolCalls: [],
      stopReason: "toolUse",
      at: 20,
    },
    {
      id: "sent",
      type: "peer",
      exchangeId: "exchange",
      direction: "sent",
      peerBotId: "B",
      peerName: "Calendar",
      messageKind: "request",
      at: 25,
    },
    {
      id: "waiting",
      type: "assistant",
      text: "Waiting for Calendar",
      toolCalls: [],
      stopReason: "stop",
      at: 30,
    },
    {
      id: "received",
      type: "peer",
      exchangeId: "exchange",
      direction: "received",
      peerBotId: "B",
      peerName: "Calendar",
      messageKind: "result",
      at: 40,
    },
    {
      id: "final-answer",
      type: "assistant",
      text: "Your meeting starts at 3pm",
      toolCalls: [],
      stopReason: "stop",
      at: 50,
    },
  ];
  assert.equal(botLastReplyAt(entries), null);
  assert.deepEqual(botTranscriptPreview(entries), { text: "Please check the calendar", at: 10 });
  assert.ok(
    entries.some((entry) => entry.type === "assistant" && entry.text === "Waiting for Calendar"),
  );
  entries.push({
    id: "another-person-input",
    type: "user",
    text: "An unrelated next task",
    imageCount: 0,
    at: 55,
  });
  entries.push({
    id: "sealed-root-result",
    type: "peer",
    exchangeId: "exchange",
    direction: "received",
    peerBotId: "B",
    peerName: "Calendar",
    messageKind: "result",
    final: true,
    at: 60,
  });
  assert.equal(botLastReplyAt(entries), 60);
  assert.deepEqual(botTranscriptPreview(entries), { text: "Your meeting starts at 3pm", at: 60 });
  assert.throws(() =>
    parseBotPeerTranscriptData({
      exchangeId: "exchange",
      direction: "received",
      peerBotId: "B",
      peerName: "Calendar",
      messageKind: "result",
      final: false,
    }),
  );
  assert.throws(() =>
    parseBotPeerTranscriptData({
      exchangeId: "exchange",
      direction: "received",
      peerBotId: "B",
      peerName: "Calendar",
      messageKind: "fyi",
      final: true,
    }),
  );
  const recipient = entries.slice(4, 6);
  assert.equal(botLastReplyAt(recipient), null);
  assert.equal(botTranscriptPreview(recipient), null);
});

test("Bot message projection uses clean text, preserves bounded status, and never offers Retry", () => {
  const notice = {
    id: 1,
    kind: "aiden.bot-notice",
    data: {
      notice: "bot_message",
      requestId: "bot:j:1:d",
      kind: "request",
      deliveryId: "d",
      botId: "j",
      botName: "Jester",
      text: "Clean question",
    },
  };
  const input = {
    id: 2,
    kind: "aiden.bot-message-input",
    data: {
      kind: "request",
      deliveryId: "d",
      botId: "j",
      botName: "Jester",
      text: "Clean question",
      deadline: 100,
    },
    model: [
      {
        role: "user",
        content: '<bot_message from="Jester">private frame</bot_message>',
        timestamp: 1,
      },
    ],
  };
  const status = {
    id: 3,
    kind: "aiden.bot-message-status",
    data: {
      deliveryId: "d",
      botId: "c",
      botName: "COS",
      outcome: "replied_while_paused",
      text: "x".repeat(9000),
    },
  };
  const failed = {
    id: 4,
    kind: "pi.assistant",
    model: [
      { role: "assistant", content: [], stopReason: "error", errorMessage: "failed", timestamp: 2 },
    ],
  };
  const rows = projectBotTranscript([notice, input, status, { ...status, id: 5 }, failed] as never);
  assert.deepEqual(rows[0], {
    id: "2",
    type: "bot_message",
    kind: "request",
    botId: "j",
    botName: "Jester",
    text: "Clean question",
    at: 1,
  });
  assert.equal(rows.filter((r) => r.type === "bot_message_status").length, 1);
  assert.equal(rows.find((r) => r.type === "bot_message_status")?.data.text?.length, 8000);
  assert.equal(rows.find((r) => r.type === "failed_turn")?.retryText, null);
  const silent = projectBotTranscript([
    notice,
    input,
    status,
    { id: 6, kind: "pi.assistant", model: [fauxAssistantMessage("[SILENT]")] },
  ] as never);
  assert.deepEqual(
    silent.map((r) => r.type),
    ["bot_message_status"],
  );
  const withoutNotice = projectBotTranscript([input, failed] as never);
  assert.deepEqual(
    withoutNotice[0],
    rows[0],
    "the admitted input itself retains its clean display text",
  );
  const malformed = projectBotTranscript([{ ...input, data: undefined }, failed] as never);
  assert.equal(
    malformed.some((r) => r.type === "user" || r.type === "bot_message"),
    false,
    "missing metadata must never expose the frame",
  );
  assert.equal(malformed.find((r) => r.type === "failed_turn")?.retryText, null);
});

test("stranded Bot notices preserve person messages and later inputs use their own metadata", () => {
  const stranded = {
    id: 1,
    kind: "aiden.bot-notice",
    data: {
      notice: "bot_message",
      kind: "request",
      deliveryId: "old",
      botId: "old-bot",
      botName: "Old Bot",
      text: "Stale private text",
    },
  };
  const person = {
    id: 2,
    kind: "pi.user",
    model: [{ role: "user", content: "My own message", timestamp: 1 }],
  };
  const failed = {
    id: 3,
    kind: "pi.assistant",
    model: [
      { role: "assistant", content: [], stopReason: "error", errorMessage: "failed", timestamp: 2 },
    ],
  };
  const input = {
    id: 4,
    kind: "aiden.bot-message-input",
    data: {
      kind: "reply",
      deliveryId: "new",
      botId: "cos",
      botName: "COS",
      text: "The current answer",
      deadline: 100,
    },
    model: [{ role: "user", content: "<bot_message>private frame</bot_message>", timestamp: 3 }],
  };
  const personOnly = projectBotTranscript([stranded, person, failed] as never);
  assert.equal(personOnly[0]?.type, "user");
  assert.equal(personOnly[0]?.type === "user" && personOnly[0].text, "My own message");
  assert.equal(personOnly.find((r) => r.type === "failed_turn")?.retryText, "My own message");
  const all = projectBotTranscript([stranded, person, failed, input] as never);
  assert.deepEqual(all[0], personOnly[0]);
  assert.deepEqual(
    all.find((r) => r.type === "bot_message"),
    {
      id: "4",
      type: "bot_message",
      kind: "reply",
      botId: "cos",
      botName: "COS",
      text: "The current answer",
      at: 3,
    },
  );
  assert.equal(JSON.stringify(all).includes("Stale private text"), false);
});

test("Bot statuses dedupe independently by delivery, outcome and approval wait", () => {
  const data = {
    deliveryId: "d",
    botId: "c",
    botName: "COS",
    outcome: "waiting_approval",
    waitId: "one",
    summary: "Approve",
  };
  const records = [
    data,
    data,
    { ...data, waitId: "two" },
    { ...data, deliveryId: "other" },
    { ...data, outcome: "failed" },
  ];
  assert.equal(
    projectBotTranscript(
      records.map((data, id) => ({ id, kind: "aiden.bot-message-status", data })) as never,
    ).length,
    4,
  );
});

test("a waiting access request reaches subscribers, needs-you and late joiners; a failed grant keeps it and an answer clears it", async () => {
  const requests = createBotAccessRequests();
  const live = await start(createFauxModels([]), {
    projection: { accessRequest: (botId) => requests.pending(botId)[0] ?? null },
  });
  const stop = requests.onChange((botId) => void live.projection.refreshAccessRequest(botId));
  try {
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    assert.equal(first.snapshot.accessRequest, null);
    assert.equal(await live.projection.needsYou("bot:a"), false);
    const asked = requests.request(accessRequestPrompt());
    const card = requests.pending()[0]!;
    await waitFor(() => tape.view?.accessRequest?.waitId === card.waitId, {
      what: "the public access event",
    });
    assert.equal((await live.projection.summary("bot:a")).needsYou, true);
    assert.deepEqual(
      Object.keys(tape.view!.accessRequest!).sort(),
      ["botId", "waitId", "toolCallId", "target", "label", "place", "why", "choices"].sort(),
    );
    await assert.rejects(
      requests.answer("bot:a", card.waitId, "always", async () => {
        throw new Error("Access changed");
      }),
      /Access changed/u,
    );
    await live.projection.refreshAccessRequest("bot:a");
    assert.equal(tape.view?.accessRequest?.waitId, card.waitId);
    const late = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(late.snapshot.accessRequest?.waitId, card.waitId);
    late.unsubscribe();
    await requests.answer("bot:a", card.waitId, "not_now", async () => {});
    await asked;
    await waitFor(() => tape.view?.accessRequest === null, { what: "access card removal" });
    assert.equal((await live.projection.summary("bot:a")).needsYou, false);
    assert.equal(await live.projection.needsYou("bot:a"), false);
    assert.equal(tape.gaps, 0);
    first.unsubscribe();
  } finally {
    stop();
    await live.close();
  }
});

test("access requests opened without a feed and settled without refresh are caught up on subscribe", async () => {
  const requests = createBotAccessRequests();
  const live = await start(createFauxModels([]), {
    projection: { accessRequest: (botId) => requests.pending(botId)[0] ?? null },
  });
  try {
    const asked = requests.request(accessRequestPrompt());
    const card = requests.pending()[0]!;
    assert.equal(
      await live.projection.needsYou("bot:a"),
      true,
      "no feed is required for the badge",
    );
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    assert.equal(first.snapshot.accessRequest?.waitId, card.waitId);
    await requests.answer("bot:a", card.waitId, "not_now", async () => {});
    await asked;
    const settled = await live.projection.subscribe("bot:a", recorder().sink);
    assert.equal(settled.snapshot.accessRequest, null);
    await waitFor(() => tape.view?.accessRequest === null, { what: "subscribe catch-up" });
    first.unsubscribe();
    settled.unsubscribe();
  } finally {
    await live.close();
  }
});

function planView(overrides: Partial<BotPlanView> = {}): BotPlanView {
  return {
    planId: "p1",
    botId: "bot:a",
    status: "pending",
    title: "Organize the calendar",
    why: "Make time for the work",
    steps: [{ text: "Create the events", status: "pending" }],
    items: [
      {
        id: "i1",
        line: "Calendar · create events (up to 5)",
        details: ["Create event"],
        used: 0,
        max: 5,
      },
    ],
    revision: 1,
    ...overrides,
  };
}

test("plan events update only the plan and sequence, including clear and stale/gap handling", () => {
  const snapshot: BotLiveSnapshot = {
    botId: "bot:a",
    epoch: "e1",
    seq: 10,
    entries: [{ id: "u1", type: "user", text: "Please help", imageCount: 0 }],
    partial: "Working",
    state: { kind: "idle" },
    question: null,
    activity: null,
    queued: [],
  };
  const event: BotLiveEvent = {
    botId: "bot:a",
    epoch: "e1",
    seq: 11,
    type: "plan",
    plan: planView(),
  };
  const applied = applyBotLiveEvent(snapshot, event);
  assert.deepEqual(applied, { ...snapshot, seq: 11, plan: event.plan });
  assert.equal(applied!.entries, snapshot.entries);
  assert.equal(applyBotLiveEvent(applied!, event), applied);
  assert.equal(applyBotLiveEvent(snapshot, { ...event, seq: 12 }), null);
  assert.deepEqual(applyBotLiveEvent(applied!, { ...event, seq: 12, plan: null }), {
    ...snapshot,
    seq: 12,
    plan: null,
  });
});

test("a plan change pushes one event per identity or revision and clearing removes it", async () => {
  let plan: BotPlanView | null = planView();
  const live = await start(createFauxModels([]), { projection: { plan: async () => plan } });
  try {
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    assert.deepEqual(first.snapshot.plan, plan);
    await live.projection.refreshPlan("bot:a");
    assert.equal(tape.events.filter((event) => event.type === "plan").length, 0);
    plan = planView({ revision: 2, status: "active" });
    await live.projection.refreshPlan("bot:a");
    await waitFor(() => tape.events.filter((event) => event.type === "plan").length === 1, {
      what: "revised plan event",
    });
    assert.equal(tape.view?.plan?.status, "active");
    await live.projection.refreshPlan("bot:a");
    plan = planView({ planId: "p2", revision: 2 });
    await live.projection.refreshPlan("bot:a");
    plan = null;
    await live.projection.refreshPlan("bot:a");
    await live.projection.refreshPlan("bot:a");
    await waitFor(() => tape.events.filter((event) => event.type === "plan").length === 3, {
      what: "replacement and clear",
    });
    assert.equal(tape.view?.plan, null);
    assert.equal(tape.gaps, 0);
  } finally {
    await live.close();
  }
});

test("pending plans need the person offscreen and subscribe catches unannounced changes", async () => {
  let plan: BotPlanView | null = planView();
  const live = await start(createFauxModels([]), { projection: { plan: async () => plan } });
  try {
    for (const status of ["pending", "active", "finished", "stopped", "expired"] as const) {
      plan = planView({ status });
      assert.equal(await live.projection.needsYou("bot:a"), status === "pending");
      assert.equal((await live.projection.summary("bot:a")).needsYou, status === "pending");
    }
    plan = planView();
    const tape = recorder();
    const first = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(first.snapshot);
    assert.equal(first.snapshot.plan?.status, "pending");
    plan = planView({ status: "active", revision: 2 });
    assert.equal(
      (await live.projection.summary("bot:a")).needsYou,
      false,
      "attention rereads even an open feed",
    );
    const late = await live.projection.subscribe("bot:a", { send() {} });
    assert.equal(late.snapshot.plan?.status, "active");
    await waitFor(() => tape.view?.plan?.status === "active", {
      what: "subscribe catches the plan up",
    });
  } finally {
    await live.close();
  }
});

test("a pending plan makes a running reply wait for the person until approved", async () => {
  let plan: BotPlanView | null = null;
  const live = await start(createFauxModels([slowAnswer()], { tokensPerSecond: 40 }), {
    projection: { plan: async () => plan },
  });
  try {
    const tape = recorder();
    const subscription = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(subscription.snapshot);
    await live.service.send("bot:a", { text: "Help", requestId: "desk-plan" });
    await waitFor(() => tape.view?.activity !== null, { what: "running activity" });
    plan = planView();
    await live.projection.refreshPlan("bot:a");
    await waitFor(() => tape.view?.activity?.phase === "waiting", {
      what: "plan waiting activity",
    });
    plan = planView({ status: "active", revision: 2 });
    await live.projection.refreshPlan("bot:a");
    await waitFor(() => tape.view?.activity?.phase !== "waiting", {
      what: "approved plan releases activity",
    });
  } finally {
    await live.close();
  }
});

test("checkpointed active turns skip JSON.stringify on settled prefix entries while preserving cross-turn card revisions and silent-turn retention", async (t) => {
  const PNG_SENTINEL =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
  const proposalId = "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11";
  const settledPrefix = [
    {
      id: 1,
      kind: "pi.user",
      model: [
        {
          role: "user",
          content: [{ type: "text", text: "Set up a morning brief" }],
          timestamp: 1_000,
        },
      ],
    },
    {
      id: 2,
      kind: "aiden.routine-proposal",
      data: {
        proposalId,
        name: "Morning brief",
        prompt: "Brief me",
        schedule: { kind: "daily", time: "08:00" },
        timezone: "UTC",
        label: "Every day at 8:00 AM",
      },
    },
    {
      id: 3,
      kind: "aiden.bot-shared-image",
      data: {
        id: "img-settled",
        name: "chart.png",
        mimeType: "image/png",
        size: 68,
        data: PNG_SENTINEL,
      },
    },
    {
      id: 4,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "stop",
          timestamp: 2_000,
          content: [{ type: "text", text: "Proposed." }],
        },
      ],
    },
    {
      id: 5,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Thanks" }], timestamp: 2_500 }],
    },
    {
      id: 6,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "stop",
          timestamp: 2_600,
          content: [{ type: "text", text: "Anytime." }],
        },
      ],
    },
  ];

  let listener: ((change: unknown) => Promise<void>) | undefined;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  let currentEntries: unknown[] = [...settledPrefix];
  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: { entries: currentEntries, docs: {} },
          start(next: (change: unknown) => Promise<void>) {
            listener = next;
          },
          stop: async () => {},
          closed,
        }),
        context: async () => ({ entries: currentEntries }),
      }) as never,
    state: async () => ({ kind: "running", submissionId: "sub_active" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
  });

  const tape = recorder();
  const sub = await projection.subscribe("bot:a", tape.sink);
  tape.start(sub.snapshot);
  try {
    const initialPrefixSnapshot = [...tape.view!.entries];
    assert.equal(initialPrefixSnapshot.length, 6);

    // Spy on JSON.stringify during active-turn step commits: settled prefix entries before the
    // active turn checkpoint (including the shared image) must keep object identity and never be serialized.
    const originalStringify = JSON.stringify;
    let settledImageSerializations = 0;
    t.mock.method(JSON, "stringify", ((
      value: unknown,
      replacer?: Parameters<typeof JSON.stringify>[1],
      space?: Parameters<typeof JSON.stringify>[2],
    ) => {
      const serialized = originalStringify(value, replacer as never, space);
      if (typeof serialized === "string" && serialized.includes(PNG_SENTINEL))
        settledImageSerializations += 1;
      return serialized;
    }) as typeof JSON.stringify);

    const activeSteps = [
      {
        id: 7,
        kind: "pi.user",
        model: [
          { role: "user", content: [{ type: "text", text: "Check my notes" }], timestamp: 3_000 },
        ],
      },
      {
        id: 8,
        kind: "pi.assistant",
        model: [
          {
            role: "assistant",
            stopReason: "toolUse",
            timestamp: 3_100,
            content: [
              { type: "toolCall", id: "c1", name: "read_file", arguments: { path: "notes.md" } },
            ],
          },
        ],
      },
      {
        id: 9,
        kind: "pi.tool-result",
        data: { diagnostics: [] },
        model: [
          {
            role: "toolResult",
            toolCallId: "c1",
            toolName: "read_file",
            isError: false,
            content: [{ type: "text", text: "milk" }],
            timestamp: 3_200,
          },
        ],
      },
      {
        id: 10,
        kind: "pi.assistant",
        model: [
          {
            role: "assistant",
            stopReason: "stop",
            timestamp: 3_300,
            content: [{ type: "text", text: "Your notes list milk." }],
          },
        ],
      },
    ];
    const checkpoint = createBotTranscriptCheckpoint();
    assert.deepEqual(
      projectBotTranscript(settledPrefix as never, checkpoint),
      projectBotTranscript(settledPrefix as never),
    );

    for (const step of activeSteps) {
      currentEntries = [...currentEntries, step];
      assert.deepEqual(
        projectBotTranscript(currentEntries as never, checkpoint),
        projectBotTranscript(currentEntries as never),
      );
      await listener!({ kind: "value", value: { entries: currentEntries, docs: {} }, ops: [] });
    }
    await waitFor(() => visibleText(tape.view).includes("assistant:Your notes list milk."), {
      what: "active turn steps flushed",
    });
    assert.equal(
      settledImageSerializations,
      0,
      "committing active-turn steps skips JSON.stringify on settled prefix entries",
    );
    for (let i = 0; i < 4; i += 1) {
      assert.equal(
        tape.view!.entries[i],
        initialPrefixSnapshot[i],
        `prefix entry ${i} keeps reference identity`,
      );
    }

    // Revising a settled prefix card from a later turn emits a snapshot with the updated card status.
    currentEntries = [
      ...currentEntries,
      {
        id: 11,
        kind: "aiden.routine-proposal-status",
        data: { proposalId, status: "accepted", routineId: "r_1" },
      },
    ];
    assert.deepEqual(
      projectBotTranscript(currentEntries as never, checkpoint),
      projectBotTranscript(currentEntries as never),
    );
    await listener!({ kind: "value", value: { entries: currentEntries, docs: {} }, ops: [] });
    await waitFor(
      () =>
        tape.view!.entries.some(
          (entry) => entry.type === "routine_proposal" && entry.status === "accepted",
        ),
      { what: "accepted routine proposal snapshot" },
    );
    assert.equal(tape.gaps, 0);

    // Silent routine turn hides its label and steps while retaining OUTLIVES_SILENT_TURN cards.
    currentEntries = [
      ...currentEntries,
      {
        id: 12,
        kind: "aiden.bot-notice",
        data: { notice: "routine", label: "Quiet check", requestId: "routine:q:1" },
      },
      {
        id: 13,
        kind: "pi.user",
        model: [
          { role: "user", content: [{ type: "text", text: "Check follow-ups" }], timestamp: 4_000 },
        ],
      },
      { id: 14, kind: "aiden.wake-up", data: { wakeUpId: "wake_1", fireAt: 9_000 } },
      {
        id: 15,
        kind: "pi.assistant",
        model: [
          {
            role: "assistant",
            stopReason: "stop",
            timestamp: 4_200,
            content: [{ type: "text", text: "[SILENT]" }],
          },
        ],
      },
    ];
    assert.deepEqual(
      projectBotTranscript(currentEntries as never, checkpoint),
      projectBotTranscript(currentEntries as never),
    );
    await listener!({ kind: "value", value: { entries: currentEntries, docs: {} }, ops: [] });
    await waitFor(
      () =>
        tape.view!.entries.some((entry) => entry.type === "wake_up" && entry.wakeUpId === "wake_1"),
      { what: "silent turn wake_up retention snapshot" },
    );
    assert.equal(
      tape.view!.entries.some((entry) => entry.type === "routine"),
      false,
      "silent routine label is hidden",
    );
    assert.equal(tape.gaps, 0);
  } finally {
    sub.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("a run observer that attaches while the feed is busy still sees the progress that work makes", async () => {
  let listener: ((change: unknown) => Promise<void>) | undefined;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const queuedMsg = { id: 10, mode: "followUp", content: [{ type: "text", text: "Queued" }] };
  const docs = {
    "pi.live": { run: { taskId: 1, inputs: [1] } },
    "pi.inbox": { items: [queuedMsg] },
  };
  let entries: unknown[] = [
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Start" }], timestamp: 1_000 }],
    },
  ];
  const gateRef: { current?: Promise<void> } = {};
  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: { entries, docs },
          start(next: (change: unknown) => Promise<void>) {
            listener = next;
          },
          stop: async () => {},
          closed,
        }),
        context: async () => ({ entries }),
      }) as never,
    state: async () => ({ kind: "running", submissionId: "sub_busy" }),
    quietInputs: async (_botId, ids) => {
      await gateRef.current;
      return new Map(ids.map((id) => [id, false]));
    },
  });
  const first = await projection.observeRun("bot:a", () => {});
  let release!: () => void;
  gateRef.current = new Promise<void>((resolve) => {
    release = resolve;
  });
  try {
    // A step lands and its frame waits in the feed's queue on classification.
    entries = [
      ...entries,
      {
        id: 2,
        kind: "pi.assistant",
        model: [
          {
            role: "assistant",
            stopReason: "toolUse",
            timestamp: 1_500,
            content: [{ type: "text", text: "Working" }],
          },
        ],
      },
    ];
    const frameDone = listener!({ kind: "value", value: { entries, docs }, ops: [] });
    let ticks = 0;
    const late = projection.observeRun("bot:a", () => {
      ticks += 1;
    });
    await new Promise((resolve) => setImmediate(resolve));
    release();
    await frameDone;
    const observed = await late;
    assert.ok(ticks >= 1, "the step made while the feed was busy reaches the late observer");
    observed.unsubscribe();
  } finally {
    release();
    first.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("an unwatched background run updates observeRun progress and fires onRunSettled without projecting entries, and subscribe skips reproject without pending connect cards", async () => {
  let historicalReads = 0;
  const trackedHistoryEntry = { id: 1, kind: "pi.user" };
  const historyModel = [
    { role: "user", content: [{ type: "text", text: "Earlier chat" }], timestamp: 1_000 },
  ];
  Object.defineProperty(trackedHistoryEntry, "model", {
    enumerable: true,
    get() {
      historicalReads += 1;
      return historyModel;
    },
  });

  const queuedMsg = (id: number, text: string) => ({
    id,
    mode: "followUp",
    content: [{ type: "text", text }],
  });
  let listener: ((change: unknown) => Promise<void>) | undefined;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  let currentEntries: unknown[] = [
    trackedHistoryEntry,
    {
      id: 2,
      kind: "pi.assistant",
      model: [
        {
          role: "assistant",
          stopReason: "stop",
          timestamp: 1_500,
          content: [{ type: "text", text: "Earlier answer." }],
        },
      ],
    },
  ];
  let currentState: { kind: "running"; submissionId: string } | { kind: "idle" } = {
    kind: "running",
    submissionId: "sub_bg",
  };
  let contextReads = 0;
  const settledRuns: string[] = [];

  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: {
            entries: currentEntries,
            docs: {
              "pi.live": { run: { taskId: 1, inputs: [3] } },
              "pi.inbox": { items: [queuedMsg(10, "First queued")] },
            },
          },
          start(next: (change: unknown) => Promise<void>) {
            listener = next;
          },
          stop: async () => {},
          closed,
        }),
        context: async () => {
          contextReads += 1;
          return { entries: currentEntries };
        },
      }) as never,
    state: async () => currentState,
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    onRunSettled: (botId) => settledRuns.push(botId),
  });

  const progressQueued: number[] = [];
  let progressTicks = 0;
  const observed = await projection.observeRun("bot:a", ({ queued }) => {
    progressTicks += 1;
    progressQueued.push(queued);
  });
  try {
    assert.equal(observed.queued, 1);
    assert.equal(
      historicalReads,
      0,
      "opening an unwatched run observer does not project historical entries",
    );
    contextReads = 0;

    // Background routine/turn commits steps and streams frames with zero UI subscribers.
    currentEntries = [
      ...currentEntries,
      {
        id: 3,
        kind: "pi.user",
        model: [
          {
            role: "user",
            content: [{ type: "text", text: "Run background check" }],
            timestamp: 2_000,
          },
        ],
      },
    ];
    await listener!({
      kind: "value",
      value: {
        entries: currentEntries,
        docs: {
          "pi.live": {
            run: { taskId: 1, inputs: [3] },
            generation: { attempt: 1, message: { content: [{ type: "text", text: "Working…" }] } },
          },
          "pi.inbox": { items: [queuedMsg(10, "First queued"), queuedMsg(11, "Second queued")] },
        },
      },
      ops: [],
    });
    currentEntries = [
      ...currentEntries,
      {
        id: 4,
        kind: "pi.assistant",
        model: [
          {
            role: "assistant",
            stopReason: "stop",
            timestamp: 2_500,
            content: [{ type: "text", text: "All clear." }],
          },
        ],
      },
    ];
    currentState = { kind: "idle" };
    await listener!({ kind: "value", value: { entries: currentEntries, docs: {} }, ops: [] });
    projection.notifyState("bot:a", { kind: "idle" });
    await waitFor(() => settledRuns.length === 1, { what: "onRunSettled callback" });

    assert.ok(progressTicks >= 2, "observeRun receives progress notifications across frames");
    assert.ok(progressQueued.includes(2), "observeRun tracks personal queued message counts");
    assert.deepEqual(settledRuns, ["bot:a"]);
    assert.equal(
      historicalReads,
      0,
      "background turn with zero UI subscribers calls projectBotTranscript zero times",
    );

    // When a UI subscriber attaches afterwards (with no pending connect card), it projects once and skips reproject().
    const tape = recorder();
    const ui = await projection.subscribe("bot:a", tape.sink);
    tape.start(ui.snapshot);
    assert.equal(
      historicalReads,
      1,
      "attaching a UI subscriber projects the deferred transcript once",
    );
    assert.equal(
      contextReads,
      0,
      "subscribe skips reproject(conversation.context) when no connect card is pending",
    );
    const ui2 = await projection.subscribe("bot:a", { send() {} });
    assert.equal(
      contextReads,
      0,
      "a second UI subscribe also skips reproject when no connect card is pending",
    );
    ui2.unsubscribe();
    assert.deepEqual(visibleText(ui.snapshot), [
      "user:Earlier chat",
      "assistant:Earlier answer.",
      "user:Run background check",
      "assistant:All clear.",
    ]);
    ui.unsubscribe();
  } finally {
    observed.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("streaming frames with unchanged entries invoke connectCardStatus zero times even with connect cards present", async () => {
  let listener: ((change: unknown) => Promise<void>) | null = null;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const initialEntries = [
    {
      id: 1,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
    },
    {
      id: 2,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "linear", reason: "Issues", status: "pending" },
    },
  ];
  let statusLookups = 0;

  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: {
            entries: initialEntries,
            docs: { "pi.live": { run: { taskId: 1, inputs: [3] } } },
          },
          start(next: (change: unknown) => Promise<void>) {
            listener = next;
          },
          stop: async () => {},
          closed,
        }),
        context: async () => ({ entries: initialEntries }),
      }) as never,
    state: async () => ({ kind: "running", submissionId: "sub_stream" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    connectCardStatus: async () => {
      statusLookups += 1;
      return "connected";
    },
  });

  const tape = recorder();
  const sub = await projection.subscribe("bot:a", tape.sink);
  tape.start(sub.snapshot);
  try {
    assert.equal(statusLookups, 2, "initial projection resolves each unique plugin once");
    statusLookups = 0;

    // Emit 25 partial-text streaming frames with the exact same entries array reference.
    for (let i = 1; i <= 25; i += 1) {
      await listener!({
        kind: "value",
        value: {
          entries: initialEntries,
          docs: {
            "pi.live": {
              run: { taskId: 1, inputs: [3] },
              generation: {
                attempt: 1,
                message: { content: [{ type: "text", text: `chunk-${i}` }] },
              },
            },
          },
        },
        ops: [],
      });
    }
    await waitFor(() => tape.view?.partial === "chunk-25", { what: "final streamed partial" });
    assert.equal(
      statusLookups,
      0,
      "partial-text frames with unchanged entries must invoke connectCardStatus zero times",
    );
  } finally {
    sub.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("resolveCards deduplicates lookups by pluginId and resolves distinct plugins in parallel", async () => {
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const entries = [
    {
      id: 1,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "notion", reason: "First", status: "pending" },
    },
    {
      id: 2,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "notion", reason: "Second", status: "pending" },
    },
    {
      id: 3,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "linear", reason: "Issues", status: "pending" },
    },
    {
      id: 4,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "slack", reason: "Chat", status: "pending" },
    },
  ];
  const calls: string[] = [];
  let inFlight = 0;
  let maxInFlight = 0;

  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: { entries, docs: {} },
          start() {},
          stop: async () => {},
          closed,
        }),
        context: async () => ({ entries }),
      }) as never,
    state: async () => ({ kind: "idle" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    connectCardStatus: async (_botId, card) => {
      calls.push(card.pluginId);
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((resolve) => setTimeout(resolve, 10));
      inFlight -= 1;
      return card.pluginId === "slack" ? "dismissed" : "connected";
    },
  });

  const sub = await projection.subscribe("bot:a", { send() {} });
  try {
    assert.deepEqual([...calls].sort(), ["linear", "notion", "slack"]);
    assert.equal(calls.length, 3, "duplicate pluginId cards invoke connectCardStatus only once");
    assert.equal(maxInFlight, 3, "distinct plugins resolve concurrently via Promise.all");
    const statuses = sub.snapshot.entries
      .filter((entry) => entry.type === "connect_card")
      .map((entry) => [entry.card.pluginId, entry.card.status]);
    assert.deepEqual(statuses, [
      ["notion", "connected"],
      ["notion", "connected"],
      ["linear", "connected"],
      ["slack", "dismissed"],
    ]);
  } finally {
    sub.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("refreshConnectCards updates changed feeds without disk reads, emits nothing when unchanged, and skips feeds without cards", async () => {
  const closers: Array<() => void> = [];
  const contextReads = new Map<string, number>();
  const statusByBot = new Map<string, "pending" | "connected" | "dismissed">([
    ["bot:cards", "pending"],
    ["bot:other-cards", "pending"],
  ]);
  const lookupBots: string[] = [];

  const entriesByBot = new Map<string, unknown[]>([
    [
      "bot:cards",
      [
        {
          id: 1,
          kind: BOT_CONNECT_CARD_ENTRY_KIND,
          data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
        },
      ],
    ],
    [
      "bot:other-cards",
      [
        {
          id: 1,
          kind: BOT_CONNECT_CARD_ENTRY_KIND,
          data: { type: "connect_card", pluginId: "linear", reason: "Issues", status: "pending" },
        },
      ],
    ],
    [
      "bot:plain",
      [
        {
          id: 1,
          kind: "pi.user",
          model: [{ role: "user", content: [{ type: "text", text: "Hello" }], timestamp: 1_000 }],
        },
      ],
    ],
  ]);

  const projection = createBotLiveProjection({
    conversation: async (botId) =>
      ({
        watch: async () => {
          const closed = new Promise<void>((resolve) => closers.push(resolve));
          return {
            value: { entries: entriesByBot.get(botId) ?? [], docs: {} },
            start() {},
            stop: async () => {},
            closed,
          };
        },
        context: async () => {
          contextReads.set(botId, (contextReads.get(botId) ?? 0) + 1);
          return { entries: entriesByBot.get(botId) ?? [] };
        },
      }) as never,
    state: async () => ({ kind: "idle" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    connectCardStatus: async (botId) => {
      lookupBots.push(botId);
      return statusByBot.get(botId) ?? "pending";
    },
  });

  const tapeCards = recorder();
  const tapeOther = recorder();
  const tapePlain = recorder();
  const subCards = await projection.subscribe("bot:cards", tapeCards.sink);
  const subOther = await projection.subscribe("bot:other-cards", tapeOther.sink);
  const subPlain = await projection.subscribe("bot:plain", tapePlain.sink);
  tapeCards.start(subCards.snapshot);
  tapeOther.start(subOther.snapshot);
  tapePlain.start(subPlain.snapshot);
  try {
    lookupBots.length = 0;
    contextReads.clear();
    const seqBefore = tapeCards.view!.seq;
    const otherSeqBefore = tapeOther.view!.seq;
    const plainSeqBefore = tapePlain.view!.seq;

    // Unchanged status: emits no events, reads no transcripts from disk, and skips bot:plain.
    await projection.refreshConnectCards();
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.deepEqual([...lookupBots].sort(), ["bot:cards", "bot:other-cards"]);
    assert.equal(contextReads.size, 0, "refreshConnectCards never reads conversation.context");
    assert.equal(tapeCards.view!.seq, seqBefore, "no event emitted when card status is unchanged");
    assert.equal(tapeOther.view!.seq, otherSeqBefore);
    assert.equal(tapePlain.view!.seq, plainSeqBefore);

    // Targeted refreshConnectCards("bot:cards") updates only bot:cards.
    lookupBots.length = 0;
    statusByBot.set("bot:cards", "connected");
    statusByBot.set("bot:other-cards", "dismissed");
    await projection.refreshConnectCards("bot:cards");
    await waitFor(
      () =>
        tapeCards.view?.entries[0]?.type === "connect_card" &&
        tapeCards.view.entries[0].card.status === "connected",
      { what: "targeted connect card update" },
    );
    assert.deepEqual(lookupBots, ["bot:cards"]);
    assert.equal(
      tapeOther.view?.entries[0]?.type === "connect_card"
        ? tapeOther.view.entries[0].card.status
        : null,
      "pending",
    );

    // Global refreshConnectCards() picks up bot:other-cards while skipping bot:plain.
    lookupBots.length = 0;
    await projection.refreshConnectCards();
    await waitFor(
      () =>
        tapeOther.view?.entries[0]?.type === "connect_card" &&
        tapeOther.view.entries[0].card.status === "dismissed",
      { what: "global connect card update" },
    );
    assert.deepEqual([...lookupBots].sort(), ["bot:cards", "bot:other-cards"]);
    assert.equal(contextReads.size, 0);
    assert.equal(tapePlain.view!.seq, plainSeqBefore);
  } finally {
    subCards.unsubscribe();
    subOther.unsubscribe();
    subPlain.unsubscribe();
    for (const close of closers) close();
    await projection.close();
  }
});

test("refreshConnectCards arriving while openFeed or ensureProjected is resolving cards does not lose the invalidation", async () => {
  const closers: Array<() => void> = [];
  let listenerA: ((change: unknown) => Promise<void>) | null = null;
  const entries = [
    {
      id: 1,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
    },
  ];
  let liveStatusA: "pending" | "connected" = "pending";
  let liveStatusB: "pending" | "connected" = "pending";
  let lookupsA = 0;
  let releaseFirstA!: (status: "pending" | "connected") => void;
  let firstAStarted!: () => void;
  const firstALookupStarted = new Promise<void>((resolve) => {
    firstAStarted = resolve;
  });
  let releaseFirstB!: (status: "pending" | "connected") => void;
  let firstBStarted!: () => void;
  const firstBLookupStarted = new Promise<void>((resolve) => {
    firstBStarted = resolve;
  });

  const projection = createBotLiveProjection({
    conversation: async (botId) =>
      ({
        watch: async () => {
          const closed = new Promise<void>((resolve) => closers.push(resolve));
          return {
            value: {
              entries,
              docs:
                botId === "bot:b"
                  ? { "pi.live": { run: { taskId: 1, inputs: [2] } } }
                  : { "pi.live": { run: { taskId: 1, inputs: [1] } } },
            },
            start(next: (change: unknown) => Promise<void>) {
              if (botId === "bot:a") listenerA = next;
            },
            stop: async () => {},
            closed,
          };
        },
        context: async () => ({ entries }),
      }) as never,
    state: async () => ({ kind: "running", submissionId: "sub_open" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    connectCardStatus: async (botId) => {
      if (botId === "bot:a") {
        lookupsA += 1;
        if (lookupsA === 1) {
          firstAStarted();
          return new Promise<"pending" | "connected">((resolve) => {
            releaseFirstA = resolve;
          });
        }
        return liveStatusA;
      }
      if (!releaseFirstB) {
        firstBStarted();
        return new Promise<"pending" | "connected">((resolve) => {
          releaseFirstB = resolve;
        });
      }
      return liveStatusB;
    },
  });

  const tapeA = recorder();
  const tapeB = recorder();
  // Case 1: invalidation arrives while openFeed is still awaiting initial projectFrame.
  const subAPromise = projection.subscribe("bot:a", tapeA.sink);
  await firstALookupStarted;
  liveStatusA = "connected";
  await projection.refreshConnectCards("bot:a");
  releaseFirstA("pending");
  const subA = await subAPromise;
  tapeA.start(subA.snapshot);

  // Case 2: feed already opened as deferred (observeRun), invalidation arrives while ensureProjected projects.
  const runObs = await projection.observeRun("bot:b", () => {});
  const subBPromise = projection.subscribe("bot:b", tapeB.sink);
  await firstBLookupStarted;
  liveStatusB = "connected";
  await projection.refreshConnectCards();
  releaseFirstB("pending");
  const subB = await subBPromise;
  tapeB.start(subB.snapshot);

  try {
    assert.equal(
      subA.snapshot.entries[0]?.type === "connect_card"
        ? subA.snapshot.entries[0].card.status
        : null,
      "connected",
      "openFeed re-resolves connect cards invalidated while initial projection was in flight",
    );
    assert.equal(
      subB.snapshot.entries[0]?.type === "connect_card"
        ? subB.snapshot.entries[0].card.status
        : null,
      "connected",
      "ensureProjected re-resolves connect cards invalidated while deferred projection was in flight",
    );

    // Once settled and registered, unchanged streaming frames remain memoized.
    const lookupsBeforeStream = lookupsA;
    await listenerA!({
      kind: "value",
      value: {
        entries,
        docs: {
          "pi.live": {
            run: { taskId: 1, inputs: [1] },
            generation: { attempt: 1, message: { content: [{ type: "text", text: "chunk" }] } },
          },
        },
      },
      ops: [],
    });
    await waitFor(() => tapeA.view?.partial === "chunk", { what: "streamed chunk after open" });
    assert.equal(lookupsA, lookupsBeforeStream);
  } finally {
    subA.unsubscribe();
    subB.unsubscribe();
    runObs.unsubscribe();
    for (const close of closers) close();
    await projection.close();
  }
});

test("transient connectCardStatus lookup failure is not permanently memoized and retries on subsequent frames", async () => {
  let listener: ((change: unknown) => Promise<void>) | null = null;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const entries = [
    {
      id: 1,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
    },
  ];
  let failNext = true;
  let liveStatus: "pending" | "connected" | "dismissed" = "connected";
  let lookups = 0;

  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: {
            entries,
            docs: { "pi.live": { run: { taskId: 1, inputs: [1] } } },
          },
          start(next: (change: unknown) => Promise<void>) {
            listener = next;
          },
          stop: async () => {},
          closed,
        }),
        context: async () => ({ entries }),
      }) as never,
    state: async () => ({ kind: "running", submissionId: "sub_retry" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    connectCardStatus: async () => {
      lookups += 1;
      if (failNext) {
        failNext = false;
        throw new Error("transient keychain read failure");
      }
      return liveStatus;
    },
  });

  const tape = recorder();
  const sub = await projection.subscribe("bot:a", tape.sink);
  tape.start(sub.snapshot);
  const cardStatus = () =>
    tape.view?.entries[0]?.type === "connect_card" ? tape.view.entries[0].card.status : null;
  const emitPartial = (text: string) =>
    listener!({
      kind: "value",
      value: {
        entries,
        docs: {
          "pi.live": {
            run: { taskId: 1, inputs: [1] },
            generation: { attempt: 1, message: { content: [{ type: "text", text }] } },
          },
        },
      },
      ops: [],
    });

  try {
    // Initial lookup failed: fell back to pending without locking in projectedFrom.
    assert.equal(cardStatus(), "pending");
    assert.equal(lookups, 1);

    // Next unchanged streaming frame retries lookup, recovers "connected", and memoizes it.
    await emitPartial("chunk-1");
    await waitFor(() => tape.view?.partial === "chunk-1" && cardStatus() === "connected", {
      what: "card recovered from transient lookup failure",
    });
    assert.equal(lookups, 2);

    // Subsequent unchanged frame skips connectCardStatus now that resolution succeeded.
    await emitPartial("chunk-2");
    await waitFor(() => tape.view?.partial === "chunk-2", { what: "memoized chunk" });
    assert.equal(lookups, 2);

    // Transient failure during refreshConnectCards also clears memoization so the next frame retries.
    liveStatus = "dismissed";
    failNext = true;
    await projection.refreshConnectCards("bot:a");
    assert.equal(lookups, 3);
    await emitPartial("chunk-3");
    await waitFor(() => tape.view?.partial === "chunk-3" && cardStatus() === "dismissed", {
      what: "card recovered after failed refreshConnectCards",
    });
    assert.equal(lookups, 4);

    // Once recovered again, unchanged streaming frames are memoized once more.
    await emitPartial("chunk-4");
    await waitFor(() => tape.view?.partial === "chunk-4", { what: "re-memoized chunk" });
    assert.equal(lookups, 4);
  } finally {
    sub.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("quiet-capable turns fold marker-shaped silent lookalikes while direct user turns keep them visible", () => {
  const assistantRecord = (id: number, text: string) => ({
    id,
    kind: "pi.assistant",
    model: [
      {
        role: "assistant",
        stopReason: "stop",
        timestamp: id * 100,
        content: [{ type: "text", text }],
      },
    ],
  });
  const userRecord = (id: number, text: string, kind = "pi.user", data?: unknown) => ({
    id,
    kind,
    ...(data === undefined ? {} : { data }),
    model: [{ role: "user", content: [{ type: "text", text }], timestamp: id * 100 }],
  });

  const entries = [
    // Routine turns with lookalikes are hidden.
    {
      id: 1,
      kind: "aiden.bot-notice",
      data: { notice: "routine", label: "Check 1", requestId: "routine:r1:1" },
    },
    userRecord(2, "Check inbox"),
    assistantRecord(3, "[silent]"),
    {
      id: 4,
      kind: "aiden.bot-notice",
      data: { notice: "routine", label: "Check 2", requestId: "routine:r2:1" },
    },
    userRecord(5, "Check calendar"),
    assistantRecord(6, "[[SILENT]]"),
    {
      id: 7,
      kind: "aiden.bot-notice",
      data: { notice: "routine", label: "Check 3", requestId: "routine:r3:1" },
    },
    userRecord(8, "Check PRs"),
    assistantRecord(9, "[NO_UPDATE]"),
    {
      id: 10,
      kind: "aiden.bot-notice",
      data: { notice: "routine", label: "Check 4", requestId: "routine:r4:1" },
    },
    userRecord(11, "Check logs"),
    assistantRecord(12, "(no update)"),
    {
      id: 13,
      kind: "aiden.bot-notice",
      data: { notice: "routine", label: "Check 5", requestId: "routine:r5:1" },
    },
    userRecord(14, "Check alerts"),
    assistantRecord(15, "[[]]"),
    // Hidden turn with lookalike is hidden.
    { id: 16, kind: "aiden.bot-notice", data: { notice: "hidden_input" } },
    userRecord(17, "Hidden check"),
    assistantRecord(18, "[NO_UPDATE]"),
    // Inter-Bot message turn with lookalike is hidden.
    userRecord(19, "Ping from Scout", "aiden.bot-message-input", {
      kind: "request",
      botId: "bot-scout",
      botName: "Scout",
      text: "Anything new?",
    }),
    assistantRecord(20, "(no update)"),
    // Peer turn with lookalike is hidden.
    {
      id: 21,
      kind: "aiden.bot-peer-input",
      data: {
        peer: {
          exchangeId: "ex-1",
          direction: "received",
          peerBotId: "bot-ops",
          peerName: "Ops",
          messageKind: "request",
        },
      },
      model: [{ role: "user", content: [{ type: "text", text: "Check status" }], timestamp: 2100 }],
    },
    assistantRecord(22, "[silent]"),
    // Routine turn with genuine short answer stays visible.
    {
      id: 23,
      kind: "aiden.bot-notice",
      data: { notice: "routine", label: "Visible check", requestId: "routine:r6:1" },
    },
    userRecord(24, "Any reply from Alex?"),
    assistantRecord(25, "No reply."),
    // Direct user chat turn keeps lookalike tokens visible, while exact [SILENT] still hides.
    userRecord(26, "What token did the other bot emit?"),
    assistantRecord(27, "[NO_UPDATE]"),
    userRecord(28, "Say nothing"),
    assistantRecord(29, "[SILENT]"),
  ];

  const projected = projectBotTranscript(entries as never);
  assert.deepEqual(
    projected.map((entry) =>
      entry.type === "routine"
        ? `routine:${entry.label}`
        : entry.type === "user" || entry.type === "assistant"
          ? `${entry.type}:${entry.text}`
          : entry.type,
    ),
    [
      "routine:Visible check",
      "assistant:No reply.",
      "user:What token did the other bot emit?",
      "assistant:[NO_UPDATE]",
    ],
  );
});

test("livePartialText holds marker-opener silent prefixes and releases diverging or non-marker partials", () => {
  const partialFor = (text: string) =>
    livePartialText({
      "pi.live": {
        generation: { message: { content: [{ type: "text", text }] } },
      },
    });

  // Held while starting with a marker opener and still matching an allowlisted silent phrase.
  for (const held of [
    "[",
    "[[",
    "[SIL",
    "[silent",
    "[silent]",
    "[[SILENT]]",
    "[NO_UP",
    "[NO_UPDATE]",
    "(no ",
    "(no update)",
    "[[]]",
    "<!-- ",
    "<!-- routine_no",
    "`[SIL",
  ]) {
    assert.equal(partialFor(held), null, `expected partial ${JSON.stringify(held)} to be held`);
  }

  // Released immediately once diverging from silent phrases, lacking a marker opener, or > 32 chars.
  for (const shown of [
    "[Done]",
    "[link](https://example.com)",
    "[SILENT] extra detail",
    "No reply.",
    "No updates today.",
    "Silent mode is on.",
    `[${"a".repeat(33)}]`,
  ]) {
    assert.equal(partialFor(shown), shown, `expected partial ${JSON.stringify(shown)} to show`);
  }
});

test("projectBotTranscript projects routine_report notices and setActiveRoutines emits live updates", async () => {
  const projected = projectBotTranscript([
    {
      id: 1,
      kind: "aiden.bot-notice",
      data: {
        notice: "routine_report",
        effectId: "routine-report:run-1",
        routineId: "r-1",
        routineName: "Morning brief",
        runId: "run-1",
        text: "All checks passed.",
        unverifiedTools: ["gmail_send"],
        at: 1_700_000_000_000,
      },
    },
  ] as never);
  assert.deepEqual(projected, [
    {
      id: "1",
      type: "routine_report",
      routineId: "r-1",
      routineName: "Morning brief",
      runId: "run-1",
      text: "All checks passed.",
      unverifiedTools: ["gmail_send"],
      at: 1_700_000_000_000,
    },
  ]);

  const live = await start(createFauxModels());
  try {
    const tape = recorder();
    const { snapshot, unsubscribe } = await live.projection.subscribe("bot:a", tape.sink);
    tape.start(snapshot);
    assert.equal(snapshot.activeRoutines, undefined);

    live.projection.setActiveRoutines("bot:a", [
      { routineId: "r-1", name: "Morning brief", submissionId: "sub-1", startedAt: 1_000 },
    ]);
    await waitFor(() => (tape.view?.activeRoutines?.length ?? 0) === 1, {
      what: "active_routines event to arrive",
    });
    assert.deepEqual(tape.view?.activeRoutines, [
      { routineId: "r-1", name: "Morning brief", submissionId: "sub-1", startedAt: 1_000 },
    ]);

    live.projection.setActiveRoutines("bot:a", []);
    await waitFor(() => (tape.view?.activeRoutines?.length ?? 0) === 0, {
      what: "active_routines cleared",
    });
    unsubscribe();
  } finally {
    await live.close();
  }
});

test("coalesces rapid partial and activity updates within one window with contiguous seq numbers", async () => {
  let listener: ((change: unknown) => Promise<void>) | undefined;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const baseEntries: unknown[] = [
    {
      id: 1,
      kind: "pi.user",
      model: [
        { role: "user", content: [{ type: "text", text: "Write a poem" }], timestamp: 1_000 },
      ],
    },
  ];
  const conversation = {
    id: "conv_coalesce",
    async context() {
      return { entries: baseEntries, docs: {} };
    },
    watch: async () => ({
      value: {
        entries: baseEntries,
        docs: { "pi.live": { run: { taskId: 1, inputs: [1] } } },
      },
      start(onEvent: (change: unknown) => Promise<void>) {
        listener = onEvent;
      },
      closed,
      async stop() {
        resolveClosed();
      },
    }),
  } as never;

  const projection = createBotLiveProjection({
    conversation: async () => conversation,
    state: async () => ({ kind: "running", submissionId: "sub_1" }),
    quietInputs: async () => new Map(),
    coalesceWindowMs: 40,
    schedule: (flush) => flush(),
  });

  const tape = recorder();
  const { snapshot, unsubscribe } = await projection.subscribe("bot:c", tape.sink);
  tape.start(snapshot);

  try {
    // Emit 20 rapid partial updates and activity transitions within one 40 ms window.
    for (let index = 1; index <= 20; index += 1) {
      await listener!({
        kind: "value",
        value: {
          entries: baseEntries,
          docs: {
            "pi.live": {
              run: { taskId: 1, inputs: [1] },
              generation: {
                attempt: 1,
                message: {
                  content: [
                    ...(index <= 10
                      ? [
                          {
                            type: "toolCall",
                            id: `call_${index}`,
                            name: "read_file",
                            arguments: { path: `file_${index}.ts` },
                          },
                        ]
                      : []),
                    { type: "text", text: `Chunk ${index}` },
                  ],
                },
              },
            },
          },
        },
        ops: [],
      });
    }

    // Nothing emitted yet while still inside the coalescing window.
    assert.equal(
      tape.events.length,
      0,
      "rapid partial/activity updates stay buffered during window",
    );

    // Wait for the coalescing window to flush.
    await waitFor(() => tape.view?.partial === "Chunk 20", {
      what: "coalesced partial to flush",
    });

    const partials = tape.events.filter((event) => event.type === "partial");
    const activities = tape.events.filter((event) => event.type === "activity");
    assert.equal(partials.length, 1, "20 rapid partial updates coalesce into one partial event");
    assert.equal(partials[0]!.text, "Chunk 20");
    assert.ok(activities.length <= 1, "rapid activity updates coalesce into at most one event");

    // Every emitted event was applied by applyBotLiveEvent with contiguous seq numbers (no gaps).
    assert.equal(tape.gaps, 0, "coalescing before seq assignment produces zero sequence gaps");
    const seqs = tape.events.map((event) => event.seq);
    assert.deepEqual(
      seqs,
      seqs.map((_, idx) => snapshot.seq + 1 + idx),
    );
  } finally {
    unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("flushes pending partial before lifecycle events and flushes partial clear immediately", async () => {
  let listener: ((change: unknown) => Promise<void>) | undefined;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  let currentState: { kind: "running"; submissionId: string } | { kind: "idle" } = {
    kind: "running",
    submissionId: "sub_1",
  };
  let currentEntries: unknown[] = [
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Hello" }], timestamp: 1_000 }],
    },
  ];
  const conversation = {
    id: "conv_barrier",
    async context() {
      return { entries: currentEntries, docs: {} };
    },
    watch: async () => ({
      value: {
        entries: currentEntries,
        docs: { "pi.live": { run: { taskId: 1, inputs: [1] } } },
      },
      start(onEvent: (change: unknown) => Promise<void>) {
        listener = onEvent;
      },
      closed,
      async stop() {
        resolveClosed();
      },
    }),
  } as never;

  const projection = createBotLiveProjection({
    conversation: async () => conversation,
    state: async () => currentState,
    quietInputs: async () => new Map(),
    coalesceWindowMs: 5_000, // Very long window so only barriers/clears can flush during this test.
    schedule: (flush) => flush(),
  });

  const tape = recorder();
  const { snapshot, unsubscribe } = await projection.subscribe("bot:b", tape.sink);
  tape.start(snapshot);

  try {
    // Stage a partial update inside the long coalescing window.
    await listener!({
      kind: "value",
      value: {
        entries: currentEntries,
        docs: {
          "pi.live": {
            run: { taskId: 1, inputs: [1] },
            generation: {
              attempt: 1,
              message: { content: [{ type: "text", text: "Draft reply..." }] },
            },
          },
        },
      },
      ops: [],
    });
    assert.equal(tape.events.length, 0, "partial stays buffered before lifecycle barrier");

    // Turn ends: assistant entry arrives, partial clears to null, and state transitions to idle.
    currentEntries = [
      ...currentEntries,
      {
        id: 2,
        kind: "pi.assistant",
        model: [
          {
            role: "assistant",
            stopReason: "stop",
            timestamp: 2_000,
            content: [{ type: "text", text: "Final reply." }],
          },
        ],
      },
    ];
    currentState = { kind: "idle" };
    await listener!({
      kind: "value",
      value: { entries: currentEntries, docs: {} },
      ops: [],
    });

    // Wait for the feed queue to process the frame.
    await waitFor(() => tape.view?.state.kind === "idle", { what: "idle state" });

    const types = tape.events.map((event) => event.type);
    const firstPartialIdx = types.indexOf("partial");
    const entryIdx = types.indexOf("entry");
    const clearPartialIdx = tape.events.findIndex(
      (event) => event.type === "partial" && event.text === null,
    );
    const stateIdx = types.indexOf("state");

    assert.ok(firstPartialIdx >= 0, "pending partial was flushed");
    assert.ok(entryIdx > firstPartialIdx, "pending partial flushed BEFORE entry lifecycle event");
    assert.ok(clearPartialIdx > entryIdx, "partial clear flushed immediately after entry");
    assert.ok(stateIdx > clearPartialIdx, "state lifecycle event followed partial clear");
    assert.equal(tape.view?.partial, null);
    assert.equal(tape.gaps, 0, "contiguous seq across barrier flush and partial clear");
  } finally {
    unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("slow local IPC subscriber exceeding maxPendingBytes collapses to a single fresh snapshot", async () => {
  let listener: ((change: unknown) => Promise<void>) | undefined;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const currentEntries: unknown[] = [
    {
      id: 1,
      kind: "pi.user",
      model: [{ role: "user", content: [{ type: "text", text: "Start" }], timestamp: 1_000 }],
    },
  ];
  const conversation = {
    id: "conv_budget",
    async context() {
      return { entries: currentEntries, docs: {} };
    },
    watch: async () => ({
      value: { entries: currentEntries, docs: {} },
      start(onEvent: (change: unknown) => Promise<void>) {
        listener = onEvent;
      },
      closed,
      async stop() {
        resolveClosed();
      },
    }),
  } as never;

  const flushes: Array<() => void> = [];
  const projection = createBotLiveProjection({
    conversation: async () => conversation,
    state: async () => ({ kind: "running", submissionId: "sub_1" }),
    quietInputs: async () => new Map(),
    maxPending: 100, // Item cap is high; byte cap will trigger first.
    maxPendingBytes: 1_024,
    coalesceWindowMs: 0,
    schedule: (flush) => flushes.push(flush),
  });

  const tape = recorder();
  const { snapshot, unsubscribe } = await projection.subscribe("bot:bytes", tape.sink);
  tape.start(snapshot);

  try {
    // Queue 3 large partial events (> 1 KiB total, well below 100 item cap) before flushing.
    for (let index = 1; index <= 3; index += 1) {
      await listener!({
        kind: "value",
        value: {
          entries: currentEntries,
          docs: {
            "pi.live": {
              run: { taskId: 1, inputs: [1] },
              generation: {
                attempt: 1,
                message: { content: [{ type: "text", text: `${index}:${"a".repeat(600)}` }] },
              },
            },
          },
        },
        ops: [],
      });
    }

    assert.equal(flushes.length, 1, "one flush scheduled for queued events");
    // Drain the scheduled flush: subscriber should receive a single snapshot event.
    flushes.shift()!();

    assert.equal(tape.events.length, 1, "overflowed byte budget collapses to one snapshot");
    assert.equal(tape.events[0]!.type, "snapshot");
    assert.equal(tape.view?.partial, `3:${"a".repeat(600)}`);
    assert.equal(tape.gaps, 0);

    // Subsequent small event after recovery applies contiguously.
    await listener!({
      kind: "value",
      value: {
        entries: currentEntries,
        docs: {
          "pi.live": {
            run: { taskId: 1, inputs: [1] },
            generation: {
              attempt: 1,
              message: { content: [{ type: "text", text: "Recovered" }] },
            },
          },
        },
      },
      ops: [],
    });
    while (flushes.length > 0) flushes.shift()!();

    assert.equal(tape.events.length, 2);
    assert.equal(tape.events[1]!.type, "partial");
    assert.equal(tape.view?.partial, "Recovered");
    assert.equal(tape.gaps, 0, "post-snapshot events remain contiguous");
  } finally {
    unsubscribe();
    resolveClosed();
    await projection.close();
  }
});

test("projectBotTranscript projects aiden.bot-app-proposal entries, skips malformed ones, and createHasBotProposalRef verifies durable entries fail-closed", async () => {
  const validRef = {
    version: 1 as const,
    id: "prop_bot_1",
    kind: "system.report_problem" as const,
    title: "Report broken Bot tool",
    summary: "Built-in tool threw on startup.",
    fallback: "Report broken Bot tool — review on desktop.",
  };

  const entries = [
    {
      id: 1,
      kind: BOT_APP_PROPOSAL_ENTRY_KIND,
      data: { chatId: "bot-chat-42", proposal: validRef },
    },
    {
      id: 2,
      kind: BOT_APP_PROPOSAL_ENTRY_KIND,
      data: { chatId: "", proposal: validRef },
    },
    {
      id: 3,
      kind: BOT_APP_PROPOSAL_ENTRY_KIND,
      data: { chatId: "bot-chat-42", proposal: { id: "bad" } },
    },
  ];

  const projected = projectBotTranscript(entries as never);
  assert.deepEqual(projected, [
    {
      id: "1",
      type: "app_proposal",
      chatId: "bot-chat-42",
      proposal: validRef,
    },
  ]);

  const rows = botTranscriptRows(projected, null, { running: false, level: "summary", queued: [] });
  assert.deepEqual(rows, [
    {
      kind: "app_proposal",
      id: "1",
      chatId: "bot-chat-42",
      proposal: validRef,
    },
  ]);

  // Verify paginated durable lookup & fail-closed behavior.
  const hasRef = createHasBotProposalRef(async (botId) => {
    if (botId === "bot-error") throw new Error("storage unavailable");
    return {
      entries: async (_opts: unknown, _limit: number, cursor?: string) => {
        if (!cursor) {
          return { items: [{ id: 10, kind: "aiden.other", data: {} }], next: "page-2" };
        }
        return {
          items: [
            {
              id: 1,
              kind: BOT_APP_PROPOSAL_ENTRY_KIND,
              data: { chatId: "bot-chat-42", proposal: validRef },
            },
          ],
          next: undefined,
        };
      },
    } as never;
  });

  assert.equal(await hasRef("bot-1", "prop_bot_1", "bot-chat-42"), true);
  assert.equal(await hasRef("bot-1", "prop_bot_1", "wrong-chat"), false);
  assert.equal(await hasRef("bot-1", "prop_missing", "bot-chat-42"), false);
  assert.equal(await hasRef("bot-error", "prop_bot_1", "bot-chat-42"), false);
});
