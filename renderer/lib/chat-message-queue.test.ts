import assert from "node:assert/strict";
import test from "node:test";
import {
  admitRunInputOnceStarted,
  ChatMessageQueue,
  chatMessageQueue,
  canSteerQueuedMessage,
  committedRunInputNotice,
  deliverQueuedMessage,
  steerDraftOrQueue,
  steerQueuedMessage,
  withCommittedRunInput,
  type QueuedChatMessage,
} from "./chat-message-queue";
import {
  forkSummaryHoldsSend,
  type ChatForkLineageV1,
  type ChatForkSummaryV1,
} from "../shared/chat-copy-contract";

test("committed steer shows once in the open chat, even if a reload already has it", () => {
  const chat = {
    id: "chat-1",
    messages: [{ id: "m1", role: "user" as const, content: "Start", createdAt: 1 }],
  };
  const committed = { messageId: "m2", text: "Prefer bullet points", createdAt: 2 };
  const shown = withCommittedRunInput(chat, committed);
  assert.deepEqual(
    shown.messages.map((item) => [item.id, item.role, item.content]),
    [
      ["m1", "user", "Start"],
      ["m2", "user", "Prefer bullet points"],
    ],
  );
  assert.equal(chat.messages.length, 1, "the cached chat is not mutated");
  assert.equal(withCommittedRunInput(shown, committed).messages.length, 2);
});

function message(id: string): QueuedChatMessage {
  return { id, text: `message ${id}`, attachments: [] };
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}
function delivery(queue: ChatMessageQueue) {
  const sent: string[] = [];
  const errors: unknown[] = [];
  return {
    queue,
    sent,
    errors,
    isCurrent: () => true,
    waitUntilIdle: async () => true,
    send: async (item: QueuedChatMessage) => {
      sent.push(item.id);
    },
    isUnknownAppend: () => false,
    onError: (error: unknown) => {
      errors.push(error);
    },
  };
}

test("queue snapshots retain attachments, skills and visualization independently of the composer", () => {
  const queue = new ChatMessageQueue();
  const item = {
    ...message("one"),
    attachments: [
      {
        id: "file",
        name: "notes.txt",
        kind: "text" as const,
        mimeType: "text/plain",
        size: 4,
        text: "note",
      },
    ],
    options: { visualize: true },
  };
  queue.add(item);
  item.attachments[0].text = "changed";
  assert.equal(queue.getSnapshot().messages[0].attachments[0].text, "note");
  assert.equal(queue.getSnapshot().messages[0].options?.visualize, true);
  assert.equal(chatMessageQueue("chat-one"), chatMessageQueue("chat-one"));
  assert.notEqual(chatMessageQueue("chat-one"), chatMessageQueue("chat-two"));
});

test("FIFO, priority, deleting and keyboard reorder preserve stable identities", () => {
  const queue = new ChatMessageQueue();
  ["one", "two", "three"].forEach((id) => queue.add(message(id)));
  queue.move("three", 0);
  queue.remove("two");
  assert.deepEqual(
    queue.getSnapshot().messages.map((item) => item.id),
    ["three", "one"],
  );
  assert.equal(queue.claim()?.id, "three");
  assert.equal(queue.claim(), undefined);
  queue.move("one", 0);
  queue.remove("three");
  assert.equal(queue.edit("one"), false);
  assert.equal(queue.getSnapshot().messages[0].id, "three");
  queue.settle("wrong-id", "sent");
  assert.equal(queue.getSnapshot().sendingId, "three");
  queue.settle("three", "sent");
  assert.equal(queue.claim()?.id, "one");
});

test("discarding a deleted chat clears queued work", () => {
  const queue = new ChatMessageQueue();
  queue.add(message("old"));
  queue.discard();
  assert.equal(queue.getSnapshot().messages.length, 0);
  assert.equal(queue.claim(), undefined);
});

test("a chat's queue survives remounts and keeps queued work, but an empty one is not retained after its view leaves", async () => {
  const nextTask = () => new Promise((resolve) => setTimeout(resolve, 1));
  const queue = chatMessageQueue("chat-retention");
  let heard = 0;
  // A remount unsubscribes and resubscribes at once; the view must keep
  // hearing commands issued for this chat.
  queue.subscribe(() => undefined)();
  const unsubscribe = queue.subscribe(() => {
    heard += 1;
  });
  await nextTask();
  chatMessageQueue("chat-retention").pause();
  assert.equal(heard, 1);
  chatMessageQueue("chat-retention").resume();
  unsubscribe();
  await nextTask();
  assert.notEqual(chatMessageQueue("chat-retention"), queue);

  const held = chatMessageQueue("chat-retention-held");
  held.subscribe(() => undefined)();
  held.add(message("q1"));
  const leave = held.subscribe(() => undefined);
  leave();
  await nextTask();
  assert.deepEqual(
    chatMessageQueue("chat-retention-held")
      .getSnapshot()
      .messages.map((item) => item.id),
    ["q1"],
  );
});

test("a send or compaction hold that settles after its view left releases the emptied queue", async () => {
  const nextTask = () => new Promise((resolve) => setTimeout(resolve, 1));
  const sending = chatMessageQueue("chat-release-after-send");
  const leave = sending.subscribe(() => undefined);
  sending.add(message("q1"));
  const claimed = sending.claim();
  leave();
  await nextTask();
  // The send is still in flight, so the chat keeps its queue.
  assert.equal(chatMessageQueue("chat-release-after-send"), sending);
  sending.settle(claimed!.id, "sent");
  await nextTask();
  assert.notEqual(chatMessageQueue("chat-release-after-send"), sending);

  const compacting = chatMessageQueue("chat-release-after-compaction");
  compacting.holdForCompaction();
  compacting.subscribe(() => undefined)();
  await nextTask();
  assert.equal(chatMessageQueue("chat-release-after-compaction"), compacting);
  compacting.releaseCompactionHold({ compacted: true });
  await nextTask();
  assert.notEqual(chatMessageQueue("chat-release-after-compaction"), compacting);
});

test("editing pauses dispatch; cancel preserves the original and save preserves queue position", () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  queue.add(message("two"));
  assert.equal(queue.edit("two"), true);
  assert.equal(queue.claim(), undefined);
  queue.closeEditor();
  assert.equal(queue.getSnapshot().messages[1].text, "message two");
  queue.edit("two");
  queue.update({ ...message("two"), text: "edited" });
  assert.equal(queue.getSnapshot().messages[1].text, "edited");
  assert.equal(queue.claim()?.id, "one");
});

test("a queued message the person edits is no longer marked By voice", () => {
  const queue = new ChatMessageQueue();
  queue.add({ ...message("one"), options: { inputSource: "voice" } });
  queue.add({ ...message("two"), options: { inputSource: "voice", visualize: true } });
  queue.edit("one");
  queue.update({ ...queue.getSnapshot().messages[0]!, text: "my words now" });
  queue.edit("two");
  queue.update({ ...queue.getSnapshot().messages[1]! });
  assert.equal(queue.getSnapshot().messages[0]!.options, undefined);
  assert.deepEqual(queue.getSnapshot().messages[1]!.options, { visualize: true });
});

test("blank and oversized edits leave the editor and original message intact", () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  queue.edit("one");
  assert.throws(() => queue.update({ ...message("one"), text: " " }), /Add a message/u);
  assert.throws(
    () => queue.update({ ...message("one"), text: "x".repeat(1024 * 1024 + 1) }),
    /1 MB/u,
  );
  assert.equal(queue.getSnapshot().editingId, "one");
  assert.equal(queue.getSnapshot().messages[0].text, "message one");
});

test("queue capacity failures never consume another draft", () => {
  const queue = new ChatMessageQueue();
  for (let index = 0; index < 20; index++) queue.add(message(String(index)));
  assert.throws(() => queue.add(message("overflow")), /queue is full/u);
  queue.add(message("0"));
  assert.equal(queue.getSnapshot().messages.length, 20);
});

const ATTACHMENT_BUDGET = 32 * 1024 * 1024;

/** A queued image whose serialized queue, with `others`, is exactly `total` characters long. */
function imageFilling(
  id: string,
  others: readonly QueuedChatMessage[],
  total: number,
): QueuedChatMessage {
  const shell: QueuedChatMessage = {
    id,
    text: `image ${id}`,
    attachments: [
      { id: `${id}-a`, name: "photo.png", kind: "image", mimeType: "image/png", size: 1, data: "" },
    ],
  };
  const padding = total - JSON.stringify([...others, shell]).length;
  assert.ok(padding >= 0);
  const filled = {
    ...shell,
    attachments: [{ ...shell.attachments[0]!, data: "A".repeat(padding) }],
  };
  assert.equal(JSON.stringify([...others, filled]).length, total);
  return filled;
}

test("the attachment budget admits a queue at exactly 32 MB serialized and rejects one character more", () => {
  const first = { ...message("text"), text: "keep me" };
  const exact = new ChatMessageQueue();
  exact.add(first);
  exact.add(imageFilling("fits", [first], ATTACHMENT_BUDGET));
  assert.equal(exact.getSnapshot().messages.length, 2);

  const over = new ChatMessageQueue();
  over.add(first);
  assert.throws(
    () => over.add(imageFilling("over", [first], ATTACHMENT_BUDGET + 1)),
    /Send or remove attachments/u,
  );
  assert.deepEqual(
    over.getSnapshot().messages.map((item) => item.id),
    ["text"],
  );
});

test("the attachment budget counts an edit's new size, not its old one, and frees space on removal and send", async () => {
  const queue = new ChatMessageQueue();
  const big = imageFilling("big", [], ATTACHMENT_BUDGET / 2);
  queue.add(big);
  const second = imageFilling("second", [big], ATTACHMENT_BUDGET);
  queue.add(second);
  assert.throws(() => queue.add(message("third")), /Send or remove attachments/u);

  // Shrinking the first message's text by one character makes room for exactly that much.
  queue.edit("big");
  queue.update({ ...big, text: big.text.slice(1) });
  assert.equal(queue.getSnapshot().editingId, undefined);
  queue.edit("big");
  assert.throws(
    () => queue.update({ ...big, text: `${big.text}xx` }),
    /Send or remove attachments/u,
  );
  queue.update({ ...big, text: big.text });
  assert.equal(queue.getSnapshot().messages[0]!.text, big.text);

  queue.remove("second");
  queue.add(message("third"));
  assert.deepEqual(
    queue.getSnapshot().messages.map((item) => item.id),
    ["big", "third"],
  );

  const input = delivery(queue);
  await deliverQueuedMessage({ ...input, waitUntilIdle: async () => true });
  queue.add(imageFilling("refill", [queue.getSnapshot().messages[0]!], ATTACHMENT_BUDGET));
  assert.deepEqual(
    queue.getSnapshot().messages.map((item) => item.id),
    ["third", "refill"],
  );
});

test("main persistence barrier and synchronous claim prevent early or duplicate sends", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const idle = deferred<boolean>();
  const input = { ...delivery(queue), waitUntilIdle: () => idle.promise };
  const first = deliverQueuedMessage(input);
  await deliverQueuedMessage(input);
  assert.deepEqual(input.sent, []);
  idle.resolve(true);
  await first;
  assert.deepEqual(input.sent, ["one"]);
  assert.equal(queue.getSnapshot().messages.length, 0);
});

test("route/readiness changes defer unsent messages without sending to the next chat", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const input = { ...delivery(queue), isCurrent: () => false };
  await deliverQueuedMessage(input);
  assert.deepEqual(input.sent, []);
  assert.equal(queue.getSnapshot().messages.length, 1);
  assert.equal(queue.getSnapshot().sendingId, undefined);
});

test("stop during the saving barrier pauses delivery and explicit resume continues once", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const idle = deferred<boolean>();
  const input = { ...delivery(queue), waitUntilIdle: () => idle.promise };
  const pending = deliverQueuedMessage(input);
  queue.pause();
  idle.resolve(true);
  await pending;
  await deliverQueuedMessage(input);
  assert.deepEqual(input.sent, []);
  queue.resume();
  await deliverQueuedMessage(input);
  assert.deepEqual(input.sent, ["one"]);
});

test("definite failures preserve the message and pause all later messages", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  queue.add(message("two"));
  const input = {
    ...delivery(queue),
    send: async () => {
      throw new Error("save failed");
    },
  };
  await deliverQueuedMessage(input);
  assert.equal(input.errors.length, 1);
  assert.equal(queue.getSnapshot().paused, true);
  assert.equal(queue.getSnapshot().messages.length, 2);
  assert.equal(queue.claim(), undefined);
});

test("uncertain append outcomes are removed from the queue and never replayed", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  queue.add(message("two"));
  const input = {
    ...delivery(queue),
    isUnknownAppend: () => true,
    send: async () => {
      throw new Error("unknown save outcome");
    },
  };
  await deliverQueuedMessage(input);
  assert.deepEqual(
    queue.getSnapshot().messages.map((item) => item.id),
    ["two"],
  );
  assert.equal(queue.getSnapshot().paused, true);
});

test("a persistence timeout pauses without appending or dropping the queued message", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const input = { ...delivery(queue), waitUntilIdle: async () => false };
  await deliverQueuedMessage(input);
  assert.deepEqual(input.sent, []);
  assert.equal(input.errors.length, 1);
  assert.equal(queue.getSnapshot().messages.length, 1);
  assert.equal(queue.getSnapshot().paused, true);
});

test("deleting a chat while waiting for persistence invalidates its claimed message", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const idle = deferred<boolean>();
  const input = { ...delivery(queue), waitUntilIdle: () => idle.promise };
  const pending = deliverQueuedMessage(input);
  queue.discard();
  idle.resolve(true);
  await pending;
  assert.deepEqual(input.sent, []);
  assert.deepEqual(queue.getSnapshot().messages, []);
});

async function drain(queue: ChatMessageQueue) {
  const input = delivery(queue);
  for (let index = 0; index < 5; index++) await deliverQueuedMessage(input);
  return input;
}

test("messages queued during compaction deliver in order only after it completes", async () => {
  const queue = new ChatMessageQueue();
  queue.holdForCompaction();
  ["one", "two", "three"].forEach((id) => queue.add(message(id)));
  const held = await drain(queue);
  assert.deepEqual(held.sent, [], "nothing is sent while compaction runs");
  assert.equal(queue.getSnapshot().messages.length, 3);

  assert.equal(queue.releaseCompactionHold({ compacted: true }), false);
  const released = await drain(queue);
  assert.deepEqual(released.sent, ["one", "two", "three"]);
  assert.equal(queue.getSnapshot().paused, false);
});

test("a compaction that was unnecessary or never admitted releases the queue unpaused", async () => {
  for (const reason of ["already_compact", "busy"]) {
    const queue = new ChatMessageQueue();
    queue.holdForCompaction();
    queue.add(message("one"));
    assert.equal(queue.releaseCompactionHold({ compacted: false, reason }), false);
    assert.deepEqual((await drain(queue)).sent, ["one"], reason);
  }
});

test("failed, cancelled or errored compaction keeps queued messages paused until resumed", async () => {
  for (const outcome of [
    { compacted: false as const, reason: "compaction_failed" },
    { compacted: false as const, reason: "cancelled" },
    { compacted: false as const, reason: "provider_unavailable" },
    undefined,
  ]) {
    const queue = new ChatMessageQueue();
    queue.holdForCompaction();
    queue.add(message("one"));
    queue.add(message("two"));
    assert.equal(queue.releaseCompactionHold(outcome), true);
    assert.deepEqual((await drain(queue)).sent, [], "paused queue does not replay");
    assert.deepEqual(
      queue.getSnapshot().messages.map((item) => item.id),
      ["one", "two"],
    );
    queue.resume();
    assert.deepEqual((await drain(queue)).sent, ["one", "two"]);
  }
});

test("releasing a failed compaction with an empty queue does not pause later sends", () => {
  const queue = new ChatMessageQueue();
  queue.holdForCompaction();
  assert.equal(
    queue.releaseCompactionHold({ compacted: false, reason: "compaction_failed" }),
    false,
  );
  queue.add(message("later"));
  assert.equal(queue.claim()?.id, "later");
});

test("a delivery waiting for idle defers when compaction takes the chat", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const idle = deferred<boolean>();
  const input = { ...delivery(queue), waitUntilIdle: () => idle.promise };
  const pending = deliverQueuedMessage(input);
  queue.holdForCompaction();
  idle.resolve(true);
  await pending;
  assert.deepEqual(input.sent, []);
  assert.equal(queue.getSnapshot().sendingId, undefined);
  assert.equal(queue.getSnapshot().paused, false);
  queue.releaseCompactionHold({ compacted: true });
  assert.deepEqual((await drain(queue)).sent, ["one"]);
});

test("a fork's follow-ups wait through a pending or failed summary and send in order once it settles", async () => {
  const lineage = (summary?: ChatForkSummaryV1): ChatForkLineageV1 => ({
    chatId: "source",
    messageId: "a1",
    position: "after",
    at: 1,
    ...(summary ? { summary } : {}),
  });
  const queue = new ChatMessageQueue();
  queue.holdForForkSummary(
    forkSummaryHoldsSend(lineage({ state: "pending", afterMessageId: "f-a1" })),
  );
  ["one", "two"].forEach((id) => queue.add(message(id)));
  assert.deepEqual((await drain(queue)).sent, [], "nothing sends while the summary runs");

  // A failed summary still holds: main refuses the send until Retry or Continue.
  queue.holdForForkSummary(
    forkSummaryHoldsSend(
      lineage({ state: "failed", afterMessageId: "f-a1", error: "Summary cancelled." }),
    ),
  );
  // An unrelated compaction settling does not release the fork's hold.
  queue.holdForCompaction();
  queue.releaseCompactionHold({ compacted: true });
  assert.deepEqual((await drain(queue)).sent, []);
  assert.deepEqual(ids(queue), ["one", "two"]);
  assert.equal(queue.getSnapshot().paused, false, "held messages are kept, not failed");

  // Continue without summary drops the summary; the queue proceeds in order.
  queue.holdForForkSummary(forkSummaryHoldsSend(lineage()));
  assert.deepEqual((await drain(queue)).sent, ["one", "two"]);
});

test("a delivery waiting for idle defers when a fork summary starts holding sends", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const idle = deferred<boolean>();
  const input = { ...delivery(queue), waitUntilIdle: () => idle.promise };
  const pending = deliverQueuedMessage(input);
  queue.holdForForkSummary(true);
  idle.resolve(true);
  await pending;
  assert.deepEqual(input.sent, []);
  queue.holdForForkSummary(false);
  assert.deepEqual((await drain(queue)).sent, ["one"]);
});

function ids(queue: ChatMessageQueue) {
  return queue.getSnapshot().messages.map((item) => item.id);
}

test("steering a later queued message sends only its text and leaves the rest in order", async () => {
  const queue = new ChatMessageQueue();
  ["one", "two", "three"].forEach((id) => queue.add(message(id)));
  const admitted: string[] = [];
  const outcome = await steerQueuedMessage({
    queue,
    id: "two",
    admit: async (text) => {
      admitted.push(text);
      // The row is held while admission is in flight, so auto-delivery waits.
      assert.equal(queue.claim(), undefined);
      return { admitted: true, queue: "steer", committed: true, messageId: "m-1" };
    },
  });
  assert.deepEqual(outcome, { kind: "admitted" });
  assert.deepEqual(admitted, ["message two"]);
  assert.deepEqual(ids(queue), ["one", "three"]);
  assert.equal(queue.getSnapshot().paused, false);
  assert.equal(queue.claim()?.id, "one");
});

test("an explicit steer works while the queue is paused and keeps it paused", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  queue.pause();
  const outcome = await steerQueuedMessage({
    queue,
    id: "one",
    admit: async () => ({ admitted: true, queue: "steer", committed: true, messageId: "m" }),
  });
  assert.equal(outcome.kind, "admitted");
  assert.deepEqual(ids(queue), []);
  assert.equal(queue.getSnapshot().paused, true);
});

test("a steer committed as history after the run ended is removed, never resent as a turn", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const outcome = await steerQueuedMessage({
    queue,
    id: "one",
    admit: async () => ({
      admitted: false,
      reason: "run_not_active",
      committed: true,
      messageId: "m",
    }),
  });
  assert.deepEqual(outcome, { kind: "committed", reason: "run_not_active" });
  assert.deepEqual(ids(queue), []);
  assert.deepEqual((await drain(queue)).sent, []);
});

test("input saved as history but not taken by the run reads the same as on the phones", () => {
  // Mirrors AidenRunInputPresentation.receipt on iOS and Android for committed
  // rejections, so a Stop that strands saved input is described identically.
  assert.equal(
    committedRunInputNotice("cancelled"),
    "Saved to the chat — the run was cancelled before it could use it",
  );
  assert.equal(committedRunInputNotice("capacity"), "Saved to the chat — the run queue was full");
  assert.equal(committedRunInputNotice("invalid"), "Saved to the chat — it wasn't sent to the run");
  for (const reason of ["run_not_active", undefined] as const) {
    assert.equal(
      committedRunInputNotice(reason),
      "Saved to the chat — the run ended before it could use it",
    );
  }
});

test("an uncommitted steer rejection keeps the message queued for the normal follow-up", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const outcome = await steerQueuedMessage({
    queue,
    id: "one",
    admit: async () => ({ admitted: false, reason: "capacity", committed: false }),
  });
  assert.deepEqual(outcome, { kind: "rejected", reason: "capacity" });
  assert.equal(queue.getSnapshot().paused, false);
  assert.deepEqual((await drain(queue)).sent, ["one"]);
});

test("an unknown steer outcome keeps the message but stops auto-delivery", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const error = new Error("outcome requires reconciliation");
  const outcome = await steerQueuedMessage({
    queue,
    id: "one",
    admit: async () => {
      throw error;
    },
  });
  assert.deepEqual(outcome, { kind: "unknown", error });
  assert.deepEqual(ids(queue), ["one"]);
  assert.equal(queue.getSnapshot().paused, true);
  assert.deepEqual((await drain(queue)).sent, []);
});

const unsavedNotActive = { admitted: false, reason: "run_not_active" as const, committed: false };

function lateSteer(id: string): QueuedChatMessage {
  return { id, text: `guidance ${id}`, attachments: [] };
}

test("a steer that misses a run finishing up is queued and sent once as the next turn", async () => {
  // After agent_end the run stays open briefly (Stop hooks, saving), so the
  // pane still offers Steer, but main refuses the guidance unsaved.
  const queue = new ChatMessageQueue();
  queue.add(message("earlier"));
  let runOpen = true;
  let attempts = 0;
  const outcome = await steerDraftOrQueue({
    queue,
    message: lateSteer("late"),
    streamId: "stream-1",
    stopping: () => false,
    admit: (_streamId, _text) =>
      admitRunInputOnceStarted({
        admit: async () => (attempts++, unsavedNotActive),
        live: () => runOpen,
        // The run settles while admission waits.
        delay: async () => {
          runOpen = false;
        },
      }),
  });
  assert.deepEqual(outcome, { kind: "queued", paused: false });
  assert.equal(attempts, 1);
  assert.deepEqual(ids(queue), ["earlier", "late"], "it waits behind earlier follow-ups");

  // Two delivery passes race once the run settles; each message goes out once.
  const input = delivery(queue);
  await Promise.all([deliverQueuedMessage(input), deliverQueuedMessage(input)]);
  for (let index = 0; index < 4; index++) await deliverQueuedMessage(input);
  assert.deepEqual(input.sent, ["earlier", "late"]);
  assert.deepEqual(ids(queue), []);
});

test("a steer after the run already ended is queued without asking the run", async () => {
  const queue = new ChatMessageQueue();
  let admissions = 0;
  const outcome = await steerDraftOrQueue({
    queue,
    message: lateSteer("late"),
    streamId: undefined,
    stopping: () => false,
    admit: async () => (admissions++, unsavedNotActive),
  });
  assert.deepEqual(outcome, { kind: "queued", paused: false });
  assert.equal(admissions, 0);
  assert.deepEqual((await drain(queue)).sent, ["late"]);
});

test("a late steer into a paused queue waits for Resume", async () => {
  const queue = new ChatMessageQueue();
  queue.pause();
  const outcome = await steerDraftOrQueue({
    queue,
    message: lateSteer("late"),
    streamId: "stream-1",
    stopping: () => false,
    admit: async () => unsavedNotActive,
  });
  assert.deepEqual(outcome, { kind: "queued", paused: true });
  assert.deepEqual((await drain(queue)).sent, []);
  queue.resume();
  assert.deepEqual((await drain(queue)).sent, ["late"]);
});

test("a steer into a run the person is stopping keeps the draft and sends nothing", async () => {
  // Stop pressed before Steer: nothing reaches main.
  const before = new ChatMessageQueue();
  let admissions = 0;
  assert.deepEqual(
    await steerDraftOrQueue({
      queue: before,
      message: lateSteer("late"),
      streamId: "stream-1",
      stopping: () => true,
      admit: async () => (admissions++, unsavedNotActive),
    }),
    { kind: "rejected", reason: "cancelled" },
  );
  assert.equal(admissions, 0);
  assert.deepEqual((await drain(before)).sent, []);

  // Stop pressed while admission waits for the run.
  const during = new ChatMessageQueue();
  let stopping = false;
  assert.deepEqual(
    await steerDraftOrQueue({
      queue: during,
      message: lateSteer("late"),
      streamId: "stream-1",
      stopping: () => stopping,
      admit: async () => {
        stopping = true;
        return unsavedNotActive;
      },
    }),
    { kind: "rejected", reason: "cancelled" },
  );
  assert.deepEqual(ids(during), []);
  assert.deepEqual((await drain(during)).sent, []);

  // Stop pressed with no stream left to steer.
  const ended = new ChatMessageQueue();
  assert.equal(
    (
      await steerDraftOrQueue({
        queue: ended,
        message: lateSteer("late"),
        streamId: undefined,
        stopping: () => true,
        admit: async () => unsavedNotActive,
      })
    ).kind,
    "rejected",
  );
  assert.deepEqual(ids(ended), []);
});

test("a late steer main already saved, or refused for another reason, is never queued", async () => {
  const cases = [
    {
      receipt: {
        admitted: false,
        reason: "run_not_active" as const,
        committed: true,
        messageId: "m",
      },
      expected: { kind: "committed", reason: "run_not_active" },
    },
    {
      receipt: { admitted: false, reason: "capacity" as const, committed: false },
      expected: { kind: "rejected", reason: "capacity" },
    },
    {
      receipt: { admitted: false, reason: "cancelled" as const, committed: false },
      expected: { kind: "rejected", reason: "cancelled" },
    },
  ];
  for (const { receipt, expected } of cases) {
    const queue = new ChatMessageQueue();
    const outcome = await steerDraftOrQueue({
      queue,
      message: lateSteer("late"),
      streamId: "stream-1",
      stopping: () => false,
      admit: async () => receipt,
    });
    assert.deepEqual(outcome, expected);
    assert.deepEqual((await drain(queue)).sent, [], `${receipt.reason} is not sent as a turn`);
  }
  const queue = new ChatMessageQueue();
  const error = new Error("outcome requires reconciliation");
  assert.deepEqual(
    await steerDraftOrQueue({
      queue,
      message: lateSteer("late"),
      streamId: "stream-1",
      stopping: () => false,
      admit: async () => {
        throw error;
      },
    }),
    { kind: "unknown", error },
  );
  assert.deepEqual(ids(queue), []);
});

test("a queued row whose steer misses the run stays queued and sends once as the next turn", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  const outcome = await steerQueuedMessage({
    queue,
    id: "one",
    admit: async () => unsavedNotActive,
  });
  assert.deepEqual(outcome, { kind: "rejected", reason: "run_not_active" });
  assert.equal(queue.getSnapshot().paused, false);
  assert.deepEqual((await drain(queue)).sent, ["one"]);
});

test("a queued row steered while the person presses Stop reports the stop, not a run that ended", async () => {
  const queue = new ChatMessageQueue();
  queue.add(message("one"));
  let stopping = false;
  const outcome = await steerQueuedMessage({
    queue,
    id: "one",
    stopping: () => stopping,
    admit: async () => {
      stopping = true;
      return unsavedNotActive;
    },
  });
  assert.deepEqual(outcome, { kind: "rejected", reason: "cancelled" });
  assert.deepEqual(ids(queue), ["one"], "the row stays queued for the person to resend or remove");
});

test("messages a run cannot take as guidance are never offered to admission", async () => {
  const queue = new ChatMessageQueue();
  const attachment = {
    id: "file",
    name: "notes.txt",
    kind: "text" as const,
    mimeType: "text/plain",
    size: 4,
    text: "note",
  };
  const unsteerable: QueuedChatMessage[] = [
    { id: "file", text: "see file", attachments: [attachment] },
    { id: "visual", text: "draw it", attachments: [], options: { visualize: true } },
    {
      id: "skill",
      text: "run it",
      attachments: [],
      skillInvocation: { name: "s" } as unknown as QueuedChatMessage["skillInvocation"],
    },
    { id: "blank", text: "   ", attachments: [attachment] },
    { id: "huge", text: "x".repeat(200_001), attachments: [] },
  ];
  unsteerable.forEach((item) => queue.add(item));
  queue.add(message("editing"));
  queue.edit("editing");
  let calls = 0;
  for (const id of [...unsteerable.map((item) => item.id), "editing", "missing"]) {
    const outcome = await steerQueuedMessage({
      queue,
      id,
      admit: async () => {
        calls++;
        return { admitted: true, committed: true };
      },
    });
    assert.deepEqual(outcome, { kind: "unavailable" }, id);
  }
  assert.equal(calls, 0);
  assert.equal(queue.getSnapshot().messages.length, unsteerable.length + 1);
  assert.equal(canSteerQueuedMessage(message("plain")), true);
});

test("guidance sent while this window's run is still starting waits for the run to take input", async () => {
  // Main answers run_not_active until Pi begins the first turn, although Stop
  // and the Steer pill are live as soon as the send starts.
  const answers = [
    { admitted: false, reason: "run_not_active" as const, committed: false },
    { admitted: false, reason: "run_not_active" as const, committed: false },
    { admitted: true, queue: "steer" as const, committed: true, messageId: "m1" },
  ];
  const waits: number[] = [];
  const receipt = await admitRunInputOnceStarted({
    admit: async () => answers.shift()!,
    live: () => true,
    delay: async (ms) => {
      waits.push(ms);
    },
  });
  assert.deepEqual(receipt, { admitted: true, queue: "steer", committed: true, messageId: "m1" });
  assert.equal(waits.length, 2);
  assert.equal(answers.length, 0);
});

test("guidance for a run that ended, was stopped or never starts still reports it ended", async () => {
  const notActive = { admitted: false, reason: "run_not_active" as const, committed: false };
  let attempts = 0;
  // The window's run settled: no retry.
  assert.deepEqual(
    await admitRunInputOnceStarted({
      admit: async () => (attempts++, notActive),
      live: () => false,
      delay: async () => {},
    }),
    notActive,
  );
  assert.equal(attempts, 1);

  // The run ends (or Stop is pressed) while waiting.
  attempts = 0;
  let live = true;
  assert.deepEqual(
    await admitRunInputOnceStarted({
      admit: async () => (attempts++, notActive),
      live: () => live,
      delay: async () => {
        live = false;
      },
    }),
    notActive,
  );
  assert.equal(attempts, 1);

  // Waiting is bounded.
  attempts = 0;
  assert.deepEqual(
    await admitRunInputOnceStarted({
      admit: async () => (attempts++, notActive),
      live: () => true,
      delay: async () => {},
      retryMs: [1, 1, 1],
    }),
    notActive,
  );
  assert.equal(attempts, 4);
});

test("only a run that has not started yet is waited for", async () => {
  for (const receipt of [
    { admitted: false, reason: "capacity" as const, committed: false },
    { admitted: false, reason: "cancelled" as const, committed: false },
    { admitted: false, reason: "run_not_active" as const, committed: true, messageId: "m" },
  ]) {
    let attempts = 0;
    assert.deepEqual(
      await admitRunInputOnceStarted({
        admit: async () => (attempts++, receipt),
        live: () => true,
        delay: async () => {},
      }),
      receipt,
    );
    assert.equal(attempts, 1);
  }
});

test("queued messages with grabbed browser elements allow empty text and cannot be steered", () => {
  const queue = new ChatMessageQueue();
  const element = {
    version: 1 as const,
    id: "el-q1",
    label: "<NavBar />",
    framework: "react" as const,
    tagName: "nav",
    selector: "header > nav",
    htmlSnippet: "<nav></nav>",
    boundingBox: { x: 0, y: 0, width: 400, height: 48 },
    pageUrl: "http://localhost:3000/",
    capturedAt: 1,
  };
  const item: QueuedChatMessage = {
    id: "q-grab",
    text: "",
    attachments: [],
    grabbedElements: [element],
  };
  queue.add(item);
  assert.equal(queue.getSnapshot().messages.length, 1);
  assert.equal(queue.getSnapshot().messages[0]?.grabbedElements?.[0]?.id, "el-q1");
  assert.equal(canSteerQueuedMessage({ ...item, text: "Update nav" }), false);
});
