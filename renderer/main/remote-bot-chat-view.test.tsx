import { emitBotTestNotification, installBotTestIpc } from "./bots/test-dom";
import { countRenders } from "./bots/test-render-probe";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { createBotTestQueryClient, mountWithBotRouter } from "./bots/test-providers";
import { hostQueryKeys } from "../lib/hosts/host-query-keys";
import { detectedKeyboardPlatform } from "../shared/keybindings";
import type { PeerHostView } from "../shared/peer-host";
import type { PeerOperation } from "../shared/peer-operation";
import { toast } from "../components/ui";
import { clearHandoffTaken } from "../components/bots/handoff-taken";
import { RemoteBotsSection } from "../components/remote-bots-section";
import { REMOTE_BOT_SEEN_KEY, resetRemoteBotSeenForTests } from "../lib/remote-bot-seen";
import {
  AIDEN_CONTENT_REGIONS_SOURCE,
  type AidenContentRegionFacts,
} from "../../main/services/gemini-live/app-control/page-action";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { RemoteBotChatView } = await import("./remote-bot-chat-view");

afterEach(() => {
  cleanup();
  clearHandoffTaken();
  delete document.documentElement.dataset.reduceMotion;
});

const HOST: PeerHostView = {
  id: "host_a",
  name: "Studio",
  enabled: true,
  state: "connected",
  features: ["bot-durable-session-v1", "bot-activity-v1"],
  capabilities: [
    "chat:read",
    "chat:write",
    "bot:read",
    "bot:write",
    "bot:activity",
    "approval:respond",
  ],
};

const SESSION = {
  botId: "bot_1",
  epoch: "e1",
  seq: 3,
  state: "idle",
  interrupted: false,
  entries: [
    { type: "message", id: "m1", role: "user", text: "What is on today?" },
    { type: "message", id: "m2", role: "assistant", text: "Two meetings and a dentist." },
  ],
  hasOlder: false,
  question: null,
  approval: null,
};

function event(seq: number, type: string, payload: unknown) {
  return {
    kind: "event",
    hostId: "host_a",
    botId: "bot_1",
    event: { protocolVersion: 1, botId: "bot_1", epoch: "e1", seq, type, payload },
  };
}

async function mount(
  host: PeerHostView = HOST,
  extra: Record<string, (...args: unknown[]) => unknown> = {},
) {
  const calls = installBotTestIpc({
    "remote:peerBotSessionSubscribe": () => ({ subscriptionId: "bot_sub_1", state: "streaming" }),
    "remote:peerBotSessionUnsubscribe": () => true,
    "remote:peerCall": (_hostId, operation) => {
      const { operation: name } = operation as PeerOperation;
      if (name === "botSession") return { ok: true, value: SESSION };
      if (name === "botSend")
        return {
          ok: true,
          value: { submissionId: "s1", deduped: false, state: "running", interrupted: false },
        };
      if (name === "respondApproval")
        return {
          ok: true,
          value: { approvalId: "w1", decision: "deny", resolvedAt: "2026-10-20T10:00:00.000Z" },
        };
      return { ok: false, error: { code: "failed", message: `unexpected ${name}` } };
    },
    ...extra,
  });
  const queryClient = createBotTestQueryClient();
  queryClient.setQueryData(hostQueryKeys.list(), [host]);
  queryClient.setQueryData(hostQueryKeys.feed("host_a"), {
    bots: [{ id: "bot_1", name: "Planner" }],
    chats: [],
    runs: [],
  });
  await mountWithBotRouter(<RemoteBotChatView hostId="host_a" botId="bot_1" />, {
    initialPath: "/bots",
    queryClient,
  });
  const peerCalls = () =>
    calls
      .filter((call) => call.channel === "remote:peerCall")
      .map((call) => call.args[1] as PeerOperation);
  return { calls, peerCalls };
}

test("a paired Mac's Bot opens its one conversation there and sends to it with a fresh key", async () => {
  const { calls, peerCalls } = await mount();
  assert.ok(await screen.findByText("Two meetings and a dentist."));
  assert.ok(screen.getByText("on Studio"));
  assert.deepEqual(calls.find((call) => call.channel === "remote:peerBotSessionSubscribe")?.args, [
    "host_a",
    "bot_1",
  ]);

  const box = await screen.findByPlaceholderText("Message Planner");
  fireEvent.change(box, { target: { value: "Move the dentist" } });
  fireEvent.click(await screen.findByRole("button", { name: "Send message" }));
  await waitFor(() =>
    assert.equal(peerCalls().filter((call) => call.operation === "botSend").length, 1),
  );
  const sent = peerCalls().find((call) => call.operation === "botSend")!;
  assert.equal(sent.resourceId, "bot_1");
  assert.deepEqual(sent.body, { text: "Move the dentist" });
  assert.ok(typeof sent.idempotencyKey === "string" && sent.idempotencyKey.length >= 16);
  // Nothing goes through the workspace chat routes.
  assert.equal(
    peerCalls().some((call) => call.operation === "createBotChat" || call.operation === "send"),
    false,
  );
});

test("a send whose acknowledgement was lost keeps the draft and retries with the same key", async () => {
  let sends = 0;
  const { peerCalls } = await mount(HOST, {
    "remote:peerCall": (_hostId, operation) => {
      const { operation: name } = operation as PeerOperation;
      if (name === "botSession") return { ok: true, value: SESSION };
      if (name === "botSend") {
        sends += 1;
        return sends === 1
          ? { ok: false, error: { code: "outcome_unknown", message: "No answer." } }
          : {
              ok: true,
              value: { submissionId: "s1", deduped: true, state: "running", interrupted: false },
            };
      }
      return { ok: false, error: { code: "failed", message: `unexpected ${name}` } };
    },
  });
  const box = (await screen.findByPlaceholderText("Message Planner")) as HTMLTextAreaElement;
  fireEvent.change(box, { target: { value: "Move the dentist" } });
  fireEvent.click(await screen.findByRole("button", { name: "Send message" }));
  await waitFor(() => assert.equal(sends, 1));
  await waitFor(() => assert.equal(box.value, "Move the dentist"));
  // The Bot starts running meanwhile, so the composer now queues the same draft.
  await act(async () => {
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(4, "state", { state: "running", interrupted: false }),
    );
  });
  fireEvent.click(await screen.findByRole("button", { name: "Queue message" }));
  await waitFor(() => assert.equal(sends, 2));
  const sent = peerCalls().filter((call) => call.operation === "botSend");
  assert.equal(sent.length, 2);
  assert.equal(
    sent[0]!.idempotencyKey,
    sent[1]!.idempotencyKey,
    "the host can tell the retry is the same message",
  );
  assert.deepEqual(sent[1]!.body, sent[0]!.body, "the retry replays the original request");
});

test("Retry on a failed reply from another computer resends the person's words there, not the failed turn's id", async () => {
  const { peerCalls } = await mount(HOST, {
    "remote:peerCall": (_hostId, operation) => {
      const { operation: name } = operation as PeerOperation;
      if (name === "botSession") {
        return {
          ok: true,
          value: {
            ...SESSION,
            entries: [
              { type: "message", id: "m1", role: "user", text: "Move the dentist" },
              { type: "failed_turn", id: "a1:failed", retryText: "Move the dentist" },
            ],
          },
        };
      }
      if (name === "botSend")
        return {
          ok: true,
          value: { submissionId: "s2", deduped: false, state: "running", interrupted: false },
        };
      return { ok: false, error: { code: "failed", message: `unexpected ${name}` } };
    },
  });
  fireEvent.click(await screen.findByRole("button", { name: "Retry" }));
  await waitFor(() =>
    assert.equal(peerCalls().filter((call) => call.operation === "botSend").length, 1),
  );
  const sent = peerCalls().find((call) => call.operation === "botSend")!;
  assert.deepEqual(sent.body, { text: "Move the dentist" });
});

test("Aiden Live finds a Bot's transcript as one chat region it may only count, with the composer outside it", async () => {
  await mount();
  const reply = await screen.findByText("Two meetings and a dentist.");
  const box = await screen.findByPlaceholderText("Message Planner");
  // Main runs this on the live page to find what it must not read.
  const regions = new Function(`return ${AIDEN_CONTENT_REGIONS_SOURCE}`)() as Element[] & {
    facts: AidenContentRegionFacts[];
  };
  assert.deepEqual(
    regions.facts.map((fact) => [fact.kind, fact.count]),
    [["chat", 2]],
    "one chat region holding the two messages",
  );
  assert.ok(regions[0]!.contains(reply), "the Bot's words are inside the region");
  assert.equal(regions[0]!.contains(box), false, "the composer is not");
});

test("live frames from the host stream into the chat, and a deny-only approval answers by wait id from the keyboard", async () => {
  // The streaming reveal holds an unfinished line for a second, as long as findByText waits; Reduce Motion shows it at once.
  document.documentElement.dataset.reduceMotion = "true";
  const { peerCalls } = await mount();
  await screen.findByText("Two meetings and a dentist.");
  await act(async () => {
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(4, "state", { state: "running", interrupted: false }),
    );
    // Finish the paragraph so this transport test does not race the unfinished-text reveal deadline.
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(5, "partial", { text: "Looking at your calendar\n\n" }),
    );
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(6, "approval", {
        approval: {
          waitId: "w1",
          toolCallId: "t1",
          toolName: "computer_use",
          summary: "Open Calendar",
          canAllow: false,
        },
      }),
    );
  });
  assert.ok(await screen.findByText("Looking at your calendar"));
  assert.ok(screen.getByText("Allow it on Studio."));
  assert.equal(screen.queryByRole("button", { name: "Allow" }), null);
  // ⌘↩ cannot allow from a device that may only deny; ⌘⌫ still denies (Ctrl off a Mac).
  const mac = detectedKeyboardPlatform() === "darwin";
  const allowKey = fireEvent.keyDown(document.body, { key: "Enter", metaKey: mac, ctrlKey: !mac });
  assert.equal(allowKey, true, "the allow key is left alone");
  fireEvent.keyDown(document.body, { key: "Backspace", metaKey: mac, ctrlKey: !mac });
  await waitFor(() => {
    const answer = peerCalls().find((call) => call.operation === "respondApproval");
    assert.equal(answer?.resourceId, "w1");
    assert.deepEqual(answer?.body, { decision: "deny" });
  });
});

const COLOUR_QUESTION = {
  question: "Which colour should the banner use?",
  header: "Colour",
  multiSelect: false,
  options: [
    { label: "Blue", description: "Calm and cool." },
    { label: "Red", description: "Loud and warm." },
  ],
};

test("a question or approval answered here shows again when the host asks it again under the same wait id", async () => {
  const { peerCalls } = await mount(HOST, {
    "remote:peerCall": (_hostId, raw) => {
      const operation = raw as PeerOperation;
      if (operation.operation === "botSession")
        return { ok: true, value: { ...SESSION, state: "running" } };
      if (operation.operation === "botAnswerQuestion")
        return { ok: true, value: { waitId: operation.itemId } };
      if (operation.operation === "respondApproval") {
        return {
          ok: true,
          value: {
            approvalId: operation.resourceId,
            decision: "deny",
            resolvedAt: "2026-10-20T10:00:00.000Z",
          },
        };
      }
      return { ok: false, error: { code: "failed", message: `unexpected ${operation.operation}` } };
    },
  });
  await screen.findByText("Two meetings and a dentist.");
  const asked = () => document.body.textContent?.includes(COLOUR_QUESTION.question) === true;
  const question = {
    waitId: "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c",
    toolCallId: "call_q1",
    questions: [COLOUR_QUESTION],
  };
  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", event(4, "question", { question }));
  });
  assert.ok(await screen.findByRole("heading", { name: COLOUR_QUESTION.question }));
  fireEvent.click(screen.getByRole("button", { name: /Blue/u }));
  fireEvent.click(screen.getByRole("button", { name: "Submit" }));
  await waitFor(() =>
    assert.equal(peerCalls().filter((call) => call.operation === "botAnswerQuestion").length, 1),
  );
  await waitFor(() => assert.equal(asked(), false));
  // The host quit before its Bot kept the answer; Resume asks the same question under the same wait id.
  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", event(5, "question", { question: null }));
    // Each frame crosses IPC as a fresh copy.
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(6, "question", { question: structuredClone(question) }),
    );
  });
  await waitFor(() => assert.equal(asked(), true, "the question asked again can be answered here"));
  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", event(7, "question", { question: null }));
  });

  const approval = {
    waitId: "w1",
    toolCallId: "t1",
    toolName: "computer_use",
    summary: "Open Calendar",
    canAllow: false,
  };
  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", event(8, "approval", { approval }));
  });
  fireEvent.click(await screen.findByRole("button", { name: "Deny" }));
  await waitFor(() =>
    assert.equal(peerCalls().filter((call) => call.operation === "respondApproval").length, 1),
  );
  await waitFor(() => assert.equal(screen.queryByRole("button", { name: "Deny" }), null));
  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", event(9, "approval", { approval: null }));
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(10, "approval", { approval: structuredClone(approval) }),
    );
  });
  assert.ok(
    await screen.findByRole("button", { name: "Deny" }),
    "the approval asked again can be answered here",
  );
});

test("a host too old to share its Bots' conversation says so instead of opening a split chat", async () => {
  const { peerCalls } = await mount({ ...HOST, features: [] });
  assert.ok(await screen.findByText("This Bot's chat isn't shared"));
  assert.ok(screen.getByText(/Update Aiden on/));
  assert.equal(peerCalls().length, 0);
});

test("an aiden serve host without durable Bot sessions points to its switch, not to an update", async () => {
  const { peerCalls } = await mount({ ...HOST, features: ["bot-delete-v1"] });
  assert.ok(await screen.findByText("This Bot's chat isn't shared"));
  assert.ok(screen.getByText(/aiden bots enable-durable/));
  assert.equal(screen.queryByText(/Update Aiden/), null);
  assert.equal(peerCalls().length, 0);
});

const HANDOFF_HOST: PeerHostView = {
  ...HOST,
  capabilities: [...HOST.capabilities, "bot:handoffs"],
};

const BANK_HANDOFF = {
  waitId: "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f",
  kind: "action",
  action: "Enter the 2FA code your bank sent you",
  why: "The bank asks for a code only you can see.",
  open: { url: "https://bank.example.com/verify" },
};

/** A host that serves hand-offs; `answer` decides each hand-off answer's outcome. */
async function mountHandoff(
  session: Record<string, unknown>,
  answer: (operation: PeerOperation, attempt: number) => unknown = (operation) => ({
    ok: true,
    value: { waitId: operation.itemId },
  }),
  extra: Record<string, (...args: unknown[]) => unknown> = {},
) {
  let answers = 0;
  const mounted = await mount(HANDOFF_HOST, {
    "remote:peerCall": (_hostId, raw) => {
      const operation = raw as PeerOperation;
      switch (operation.operation) {
        case "botSession":
          return { ok: true, value: session };
        case "botAnswerHandoff":
          return answer(operation, answers++);
        case "botHandoffOpenOnMac":
          return { ok: true, value: { waitId: operation.itemId, opened: true } };
        case "botPause":
          return { ok: true, value: { state: "paused", interrupted: false } };
        case "botUnpause":
          return { ok: true, value: { state: "idle", interrupted: false } };
        default:
          return {
            ok: false,
            error: { code: "failed", message: `unexpected ${operation.operation}` },
          };
      }
    },
    ...extra,
  });
  return {
    ...mounted,
    handoffAnswers: () =>
      mounted.peerCalls().filter((call) => call.operation === "botAnswerHandoff"),
  };
}

const RUNNING_WITH_HANDOFF = { ...SESSION, state: "running", handoff: BANK_HANDOFF };

/** Take control first: only then does the card offer I'm done and Skip. */
async function takeControl(name = "Take control at bank.example.com") {
  fireEvent.click(await screen.findByRole("button", { name }));
}

test("a hand-off from a Bot on another computer shows its card here, and Done answers it there by wait id", async () => {
  const { handoffAnswers } = await mountHandoff(RUNNING_WITH_HANDOFF);
  const card = await screen.findByRole("group", { name: "Planner needs you" });
  assert.ok(screen.getByText("Needs you: Enter the 2FA code your bank sent you"));
  assert.deepEqual(
    [...card.querySelectorAll("button")].map(
      (button) => button.getAttribute("aria-label") ?? button.textContent,
    ),
    ["Take control at bank.example.com"],
  );
  await takeControl();
  assert.deepEqual(
    [...card.querySelectorAll("button")].map(
      (button) => button.getAttribute("aria-label") ?? button.textContent,
    ),
    ["Open again: Take control at bank.example.com", "Skip", "I’m done"],
  );
  fireEvent.click(screen.getByRole("button", { name: "I’m done" }));
  await waitFor(() => assert.equal(handoffAnswers().length, 1));
  const sent = handoffAnswers()[0]!;
  assert.equal(sent.resourceId, "bot_1");
  assert.equal(sent.itemId, BANK_HANDOFF.waitId);
  assert.deepEqual(sent.body, { outcome: "done" });
  assert.ok(typeof sent.idempotencyKey === "string" && sent.idempotencyKey.length >= 16);
  await waitFor(() =>
    assert.equal(screen.queryByRole("group", { name: "Planner needs you" }), null),
  );
});

test("typing while a hand-off waits answers it as done with a note, and Open opens the page on this Mac", async () => {
  const { calls, handoffAnswers } = await mountHandoff(RUNNING_WITH_HANDOFF);
  fireEvent.click(await screen.findByRole("button", { name: "Take control at bank.example.com" }));
  await waitFor(() =>
    assert.deepEqual(calls.find((call) => call.channel === "browser:open-external")?.args, [
      BANK_HANDOFF.open.url,
    ]),
  );
  const box = await screen.findByPlaceholderText("Add a note and send to mark it done");
  fireEvent.change(box, { target: { value: "  The code was from 9:01.  " } });
  fireEvent.click(await screen.findByRole("button", { name: "Send message" }));
  await waitFor(() => assert.equal(handoffAnswers().length, 1));
  assert.deepEqual(handoffAnswers()[0]!.body, { outcome: "done", note: "The code was from 9:01." });
  // The note answered the card: nothing went to the Bot as a message.
  assert.equal(
    calls.some(
      (call) =>
        call.channel === "remote:peerCall" &&
        (call.args[1] as PeerOperation).operation === "botSend",
    ),
    false,
  );
});

test("a card already settled on the other computer goes away quietly", async () => {
  const expired = await mountHandoff(RUNNING_WITH_HANDOFF, () => ({
    ok: false,
    error: {
      code: "request_failed",
      status: 409,
      remoteCode: "handoff_expired",
      message: "The other device could not complete this request.",
    },
  }));
  await takeControl();
  fireEvent.click(await screen.findByRole("button", { name: "Skip" }));
  await waitFor(() => assert.equal(expired.handoffAnswers().length, 1));
  assert.deepEqual(expired.handoffAnswers()[0]!.body, { outcome: "skipped" });
  await waitFor(() =>
    assert.equal(screen.queryByRole("group", { name: "Planner needs you" }), null),
  );

  // A pause withdrew it; once the turn resumes, the host asks again under the same wait id.
  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", event(4, "handoff", { handoff: null }));
    // Each frame crosses IPC as a fresh copy.
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(5, "handoff", { handoff: structuredClone(BANK_HANDOFF) }),
    );
  });
  assert.ok(
    await screen.findByRole("group", { name: "Planner needs you" }),
    "the card asked again can be answered here",
  );
});

test("a lost hand-off answer is resent under its key", async () => {
  const lost = await mountHandoff(RUNNING_WITH_HANDOFF, (operation, attempt) =>
    attempt === 0
      ? { ok: false, error: { code: "outcome_unknown", message: "No answer." } }
      : { ok: true, value: { waitId: operation.itemId } },
  );
  await takeControl();
  fireEvent.click(await screen.findByRole("button", { name: "I’m done" }));
  await waitFor(() => assert.equal(lost.handoffAnswers().length, 1));
  // The card stays so the person can try again; the retry is the same request to the host.
  const done = await screen.findByRole("button", { name: "I’m done" });
  await waitFor(() => assert.equal((done as HTMLButtonElement).disabled, false));
  fireEvent.click(done);
  await waitFor(() => assert.equal(lost.handoffAnswers().length, 2));
  const [first, second] = lost.handoffAnswers();
  assert.equal(first!.idempotencyKey, second!.idempotencyKey);
  await waitFor(() =>
    assert.equal(screen.queryByRole("group", { name: "Planner needs you" }), null),
  );
});

test("while the card's answer is on its way, Pause finishing first keeps the card waiting and the composer sends no second answer", async () => {
  let release!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const { peerCalls, handoffAnswers } = await mountHandoff(
    RUNNING_WITH_HANDOFF,
    async (operation) => {
      await held;
      return { ok: true, value: { waitId: operation.itemId } };
    },
  );
  await takeControl();
  fireEvent.click(await screen.findByRole("button", { name: "I’m done" }));
  await waitFor(() => assert.equal(handoffAnswers().length, 1));
  fireEvent.keyDown(screen.getByRole("button", { name: "More for Planner" }), { key: "Enter" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Pause Bot" }));
  await waitFor(() =>
    assert.equal(peerCalls().filter((call) => call.operation === "botPause").length, 1),
  );
  await act(async () => undefined);
  assert.equal(
    (screen.getByRole("button", { name: "I’m done" }) as HTMLButtonElement).disabled,
    true,
    "the card still waits for its own answer",
  );

  const box = (await screen.findByPlaceholderText(
    "Add a note and send to mark it done",
  )) as HTMLTextAreaElement;
  fireEvent.change(box, { target: { value: "Finished on the website." } });
  fireEvent.click(screen.getByRole("button", { name: "Send message" }));
  await act(async () => undefined);
  assert.equal(handoffAnswers().length, 1, "one card, one answer");
  await waitFor(() =>
    assert.equal(box.value, "Finished on the website.", "the note stays in the composer"),
  );

  await act(async () => {
    release();
  });
  await waitFor(() =>
    assert.equal(screen.queryByRole("group", { name: "Planner needs you" }), null),
  );
  assert.equal(handoffAnswers().length, 1);
});

test("a sign-in is finished on the Bot's own Mac: the card offers Finish there, then Skip, never Done", async () => {
  const { peerCalls, handoffAnswers } = await mountHandoff({
    ...RUNNING_WITH_HANDOFF,
    handoff: {
      waitId: "wait-sign-in",
      kind: "sign_in",
      action: "Sign in to github.com",
      open: { url: "https://github.com" },
    },
  });
  const card = await screen.findByRole("group", { name: "Planner needs you" });
  assert.deepEqual(
    [...card.querySelectorAll("button")].map((button) => button.textContent),
    ["Finish on Studio"],
  );
  assert.ok(
    screen.getByText("Finish signing in on Studio, or skip it.", { selector: "[role=status]" }),
    "the composer says why it can't send",
  );
  fireEvent.click(screen.getByRole("button", { name: "Finish on Studio" }));
  await waitFor(() => {
    const finish = peerCalls().find((call) => call.operation === "botHandoffOpenOnMac");
    assert.equal(finish?.itemId, "wait-sign-in");
    assert.ok(typeof finish?.idempotencyKey === "string");
  });
  assert.deepEqual(
    [...card.querySelectorAll("button")].map((button) => button.textContent),
    ["Finish on Studio", "Skip"],
  );
  assert.equal(handoffAnswers().length, 0);
});

test("a password-or-code card from another computer takes no note: no note box, and Done answers it bare", async () => {
  const { calls, handoffAnswers } = await mountHandoff({
    ...RUNNING_WITH_HANDOFF,
    handoff: { ...BANK_HANDOFF, takesNote: false },
  });
  await screen.findByRole("group", { name: "Planner needs you" });
  assert.equal(screen.queryByPlaceholderText("Add a note and send to mark it done"), null);
  assert.equal(screen.queryByText(/Planner reads any note you send/u), null);
  assert.ok(
    screen.getByText(/This card takes no note, so a password or code never reaches Planner\./u, {
      selector: "[role=status]",
    }),
    "the composer says why it can't send",
  );
  await takeControl();
  fireEvent.click(screen.getByRole("button", { name: "I’m done" }));
  await waitFor(() => assert.equal(handoffAnswers().length, 1));
  assert.deepEqual(handoffAnswers()[0]!.body, { outcome: "done" });
  assert.equal(
    calls.some(
      (call) =>
        call.channel === "remote:peerCall" &&
        (call.args[1] as PeerOperation).operation === "botSend",
    ),
    false,
  );
});

test("a paused Bot on another computer says so, blocks the composer, and Resume lifts the pause there", async () => {
  const { peerCalls } = await mountHandoff(SESSION);
  await screen.findByText("Two meetings and a dentist.");
  fireEvent.keyDown(screen.getByRole("button", { name: "More for Planner" }), { key: "Enter" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Pause Bot" }));
  await waitFor(() =>
    assert.equal(peerCalls().filter((call) => call.operation === "botPause").length, 1),
  );
  await act(async () => {
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(4, "state", { state: "paused", interrupted: false }),
    );
  });
  assert.ok(await screen.findByRole("group", { name: "Planner is paused." }));
  assert.ok(
    screen.getByText("Planner is paused.", { selector: "[role=status]" }),
    "the composer says why it can't send",
  );
  fireEvent.click(screen.getByRole("button", { name: "Resume" }));
  await waitFor(() => {
    const lift = peerCalls().find((call) => call.operation === "botUnpause");
    assert.equal(lift?.resourceId, "bot_1");
    assert.ok(typeof lift?.idempotencyKey === "string");
  });
  await act(async () => {
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(5, "state", { state: "interrupted", interrupted: true }),
    );
  });
  await waitFor(() =>
    assert.equal(screen.queryByRole("group", { name: "Planner is paused." }), null),
  );
  assert.ok(
    await screen.findByRole("button", { name: "Resume" }),
    "the turn the pause cut short offers its own Resume",
  );
});

test("a host that does not serve hand-offs to this Mac offers no Pause here", async () => {
  await mount();
  await screen.findByText("Two meetings and a dentist.");
  assert.equal(screen.queryByRole("button", { name: "More for Planner" }), null);
});

test("without the host's activity frames a busy Bot is not offered Queue, so a queued message never goes missing", async () => {
  const { peerCalls } = await mount({
    ...HOST,
    capabilities: HOST.capabilities.filter((grant) => grant !== "bot:activity"),
  });
  await screen.findByText("Two meetings and a dentist.");
  await act(async () => {
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(4, "state", { state: "running", interrupted: false }),
    );
  });
  const box = await screen.findByPlaceholderText("Message Planner");
  fireEvent.change(box, { target: { value: "and Friday?" } });
  assert.equal(screen.queryByRole("button", { name: "Queue message" }), null);
  fireEvent.keyDown(box, { key: "Enter" });
  await act(async () => undefined);
  assert.equal(
    peerCalls().some((call) => call.operation === "botSend"),
    false,
    "nothing is sent that this Mac could not show",
  );
});

test("a host that was unpaired while its Bot was open says so, instead of blaming the Bot", async () => {
  installBotTestIpc({
    "remote:peerBotSessionSubscribe": () => ({ subscriptionId: "bot_sub_1", state: "streaming" }),
    "remote:peerBotSessionUnsubscribe": () => true,
    "remote:peerCall": () => ({
      ok: false,
      error: { code: "unavailable", message: "Not paired." },
    }),
  });
  const queryClient = createBotTestQueryClient();
  queryClient.setQueryData(hostQueryKeys.list(), []);
  await mountWithBotRouter(<RemoteBotChatView hostId="host_a" botId="bot_1" />, {
    initialPath: "/bots",
    queryClient,
  });
  assert.ok(await screen.findByText("This device isn't paired anymore"));
  assert.equal(screen.queryByText("Bot not found"), null);
});

const PIXEL = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
  "base64",
);

/** A host that sends this Mac its Bot's shared images (revision 45); `image` answers each byte read. */
function sharedImageSession(image: (operation: PeerOperation) => unknown) {
  return {
    "remote:peerCall": (_hostId: unknown, operation: unknown) => {
      const call = operation as PeerOperation;
      if (call.operation === "botSession")
        return {
          ok: true,
          value: {
            ...SESSION,
            entries: [
              ...SESSION.entries,
              {
                type: "shared_image",
                id: "img_1",
                name: "dentist-map.png",
                mimeType: "image/png",
                size: PIXEL.byteLength,
              },
            ],
          },
        };
      if (call.operation === "botSessionImage") return image(call);
      return { ok: false, error: { code: "failed", message: `unexpected ${call.operation}` } };
    },
  };
}

test("an image a Bot on another computer shared draws here once its bytes are read from that computer", async () => {
  const { peerCalls } = await mount(
    { ...HOST, capabilities: [...HOST.capabilities, "bot:images"] },
    sharedImageSession(() => ({
      ok: true,
      value: { mimeType: "image/png", bytes: new Uint8Array(PIXEL) },
    })),
  );
  const image = (await screen.findByRole("img", { name: "dentist-map.png" })) as HTMLImageElement;
  assert.equal(image.getAttribute("src"), `data:image/png;base64,${PIXEL.toString("base64")}`);
  assert.deepEqual(
    peerCalls()
      .filter((call) => call.operation === "botSessionImage")
      .map((call) => [call.resourceId, call.itemId]),
    [["bot_1", "img_1"]],
  );
});

test("a shared image whose bytes cannot be read from the other computer says what it was instead", async () => {
  await mount(
    { ...HOST, capabilities: [...HOST.capabilities, "bot:images"] },
    sharedImageSession(() => ({
      ok: false,
      error: { code: "not_found", message: "This image is no longer in the Bot's chat." },
    })),
  );
  assert.ok(
    await screen.findByText(
      /I shared an image: dentist-map\.png\. Open this chat on its computer to see it\./,
    ),
  );
  assert.ok(!screen.queryByRole("img", { name: "dentist-map.png" }), "no image drawn");
});

const CARDS_HOST: PeerHostView = {
  ...HOST,
  capabilities: [...HOST.capabilities, "bot:cards", "bot:access-requests", "bot:plans"],
};

const TRIP_PLAN = {
  planId: "plan-1",
  status: "pending",
  title: "Book the Lisbon trip",
  why: "You asked for flights and a hotel.",
  steps: [
    { text: "Find flights", status: "pending" },
    { text: "Hold a hotel", status: "pending" },
  ],
  items: [{ line: "Gmail · send (up to 3)", details: ["Send email"], used: 0, max: 3 }],
};

const DOCS_ACCESS = {
  waitId: "wait-docs",
  target: "folder",
  label: "Documents",
  place: "~/Documents",
  why: "To read your passport scan.",
  choices: ["once", "always", "not_now"],
};

async function mountCards(
  session: Record<string, unknown>,
  answers: Partial<Record<string, (operation: PeerOperation) => unknown>> = {},
) {
  return mount(CARDS_HOST, {
    "remote:peerCall": (_hostId, raw) => {
      const operation = raw as PeerOperation;
      if (operation.operation === "botSession") return { ok: true, value: session };
      const answer = answers[operation.operation];
      return answer
        ? answer(operation)
        : { ok: false, error: { code: "failed", message: `unexpected ${operation.operation}` } };
    },
  });
}

test("a Bot on another computer waiting on a folder and a plan shows both cards here, and each answers there by its own id", async () => {
  const { peerCalls } = await mountCards(
    { ...SESSION, state: "running", accessRequest: DOCS_ACCESS, plan: TRIP_PLAN },
    {
      botAnswerAccessRequest: () => ({ ok: true, value: { answered: true } }),
      botRespondPlan: (operation) => ({
        ok: true,
        value: { planId: operation.itemId, status: "active" },
      }),
    },
  );
  // Two things wait, one card at a time; the composer can't skip past the plan.
  assert.ok(await screen.findByText("1 of 2"));
  assert.ok(screen.getByText("Answer the plan under Needs you, then send a message."));
  fireEvent.click(await screen.findByRole("button", { name: "Allow once" }));
  await waitFor(() => {
    const answer = peerCalls().find((call) => call.operation === "botAnswerAccessRequest");
    assert.equal(answer?.itemId, "wait-docs");
    assert.deepEqual(answer?.body, { choice: "once" });
  });
  // Answered: the plan is what's left.
  assert.ok(await screen.findByText("Approve this plan?"));
  assert.ok(screen.getByText("Book the Lisbon trip"));
  fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
  await waitFor(() => {
    const answer = peerCalls().find((call) => call.operation === "botRespondPlan");
    assert.equal(answer?.resourceId, "bot_1");
    assert.equal(answer?.itemId, "plan-1");
    assert.deepEqual(answer?.body, { decision: "approve" });
  });
  await waitFor(() => assert.equal(screen.queryByText("Approve this plan?"), null));

  // The host's next frame carries the approved plan: its checklist shows in the chat, with Stop.
  await act(async () => {
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(4, "access_request", { accessRequest: null }),
    );
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(5, "plan", { plan: { ...TRIP_PLAN, status: "active" } }),
    );
  });
  fireEvent.click(await screen.findByRole("button", { name: "Stop plan" }));
  await waitFor(() =>
    assert.deepEqual(
      peerCalls()
        .filter((call) => call.operation === "botRespondPlan")
        .map((call) => call.body),
      [{ decision: "approve" }, { decision: "stop" }],
    ),
  );
});

test("a plan already answered on the other computer says so on the card instead of failing quietly", async () => {
  await mountCards(
    { ...SESSION, plan: TRIP_PLAN },
    {
      botRespondPlan: () => ({
        ok: false,
        error: {
          code: "request_failed",
          remoteCode: "plan_expired",
          message: "This plan is no longer waiting.",
        },
      }),
    },
  );
  fireEvent.click(await screen.findByRole("button", { name: "Allow once" }));
  assert.ok(await screen.findByText("This plan is no longer waiting."));
});

test("a routine a Bot on another computer suggested is added there, and a memory line says where to open it", async () => {
  const { peerCalls } = await mountCards(
    {
      ...SESSION,
      entries: [
        ...SESSION.entries,
        { type: "memory_update", id: "mem-1" },
        {
          type: "routine_proposal",
          id: "rp-entry",
          proposalId: "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10",
          name: "Morning brief",
          prompt: "Summarize my day.",
          label: "Weekdays at 8:00 AM",
          status: "pending",
        },
      ],
    },
    {
      botRespondRoutineProposal: () => ({
        ok: true,
        value: { status: "accepted", routineId: "routine-9" },
      }),
    },
  );
  const card = await screen.findByRole("group", { name: "Routine suggestion: Morning brief" });
  assert.ok(card.textContent?.includes("Weekdays at 8:00 AM"));
  fireEvent.click(within(card).getByRole("button", { name: /^Add/u }));
  await waitFor(() => {
    const answer = peerCalls().find((call) => call.operation === "botRespondRoutineProposal");
    assert.equal(answer?.itemId, "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10");
    assert.deepEqual(answer?.body, { decision: "accept" });
  });
  assert.ok(screen.getByText("Memory updated"));
});

test("Not now on a routine a Bot on another computer suggested doesn't ask why, since that computer can't record a reason", async () => {
  const { peerCalls } = await mountCards(
    {
      ...SESSION,
      entries: [
        ...SESSION.entries,
        {
          type: "routine_proposal",
          id: "rp-entry",
          proposalId: "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10",
          name: "Morning brief",
          prompt: "Summarize my day.",
          label: "Weekdays at 8:00 AM",
          status: "pending",
        },
      ],
    },
    { botRespondRoutineProposal: () => ({ ok: true, value: { status: "dismissed" } }) },
  );
  const card = await screen.findByRole("group", { name: "Routine suggestion: Morning brief" });
  fireEvent.click(within(card).getByRole("button", { name: /^Not now/u }));
  assert.ok(await screen.findByText("Not added: Morning brief"));
  assert.deepEqual(
    peerCalls()
      .filter((call) => call.operation === "botRespondRoutineProposal")
      .map((call) => call.body),
    [{ decision: "dismiss" }],
  );
  assert.equal(screen.queryByRole("button", { name: /^Why not/u }), null);
  assert.equal(screen.queryByText(/Noted, thanks/u), null);
});

test("a message sent to a Bot on another computer shows at once, before that computer has it", async () => {
  let acknowledge: (value: unknown) => void = () => undefined;
  await mount(HOST, {
    "remote:peerCall": (_hostId, raw) => {
      const operation = raw as PeerOperation;
      if (operation.operation === "botSession") return { ok: true, value: SESSION };
      if (operation.operation === "botSend")
        return new Promise((resolve) => (acknowledge = resolve));
      return { ok: false, error: { code: "failed", message: `unexpected ${operation.operation}` } };
    },
  });
  const box = await screen.findByPlaceholderText("Message Planner");
  fireEvent.change(box, { target: { value: "Move the dentist to Friday" } });
  fireEvent.click(await screen.findByRole("button", { name: "Send message" }));
  assert.ok(await screen.findByText("Move the dentist to Friday"));
  // The host's entry takes its place: the words show once.
  await act(async () => {
    acknowledge({
      ok: true,
      value: { submissionId: "s1", deduped: false, state: "running", interrupted: false },
    });
    emitBotTestNotification(
      "remote:peer-bot-session",
      event(4, "entry", {
        entry: { type: "message", id: "m3", role: "user", text: "Move the dentist to Friday" },
      }),
    );
  });
  await waitFor(() => assert.equal(screen.getAllByText("Move the dentist to Friday").length, 1));
});

test("a send the other computer refuses takes its echo away and keeps the draft", async () => {
  await mount(HOST, {
    "remote:peerCall": (_hostId, raw) => {
      const operation = raw as PeerOperation;
      if (operation.operation === "botSession") return { ok: true, value: SESSION };
      return { ok: false, error: { code: "failed", message: "Studio is busy." } };
    },
  });
  const box = (await screen.findByPlaceholderText("Message Planner")) as HTMLTextAreaElement;
  fireEvent.change(box, { target: { value: "Move the dentist to Friday" } });
  fireEvent.click(await screen.findByRole("button", { name: "Send message" }));
  await waitFor(() => assert.equal(box.value, "Move the dentist to Friday"));
  await waitFor(() => assert.equal(document.querySelector("[data-bot-pending-send]"), null));
});

test("a message waiting for a Bot on another computer can be taken back from here, and an older computer says it can't", async (t) => {
  const told: unknown[] = [];
  t.mock.method(toast, "info", (message: unknown) => {
    told.push(message);
    return "toast-id";
  });
  const running = {
    ...SESSION,
    state: "running",
    activity: null,
    queued: [{ submissionId: "s9", mode: "queue", text: "and Friday?" }],
  };
  let outcome: unknown = { ok: true, value: { submissionId: "s9", outcome: "started" } };
  const { peerCalls } = await mountCards(running, { botWithdrawQueued: () => outcome });
  const remove = await screen.findByRole("button", { name: "Remove queued message: and Friday?" });
  await act(async () => {
    fireEvent.click(remove);
  });
  const withdraw = peerCalls().find((call) => call.operation === "botWithdrawQueued")!;
  assert.deepEqual([withdraw.resourceId, withdraw.itemId, withdraw.body], ["bot_1", "s9", {}]);
  assert.ok(withdraw.idempotencyKey);
  await waitFor(() => assert.deepEqual(told, ["That message already started, so it stays."]));

  outcome = {
    ok: false,
    error: {
      code: "not_found",
      message: "This Aiden Remote endpoint does not exist.",
      status: 404,
    },
  };
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Remove queued message: and Friday?" }));
  });
  await waitFor(() =>
    assert.equal(
      told[told.length - 1],
      "Update Aiden on Studio to remove a waiting message from here.",
    ),
  );
});

test("earlier messages of a Bot on another computer load a page at a time above the chat", async () => {
  const pages: Record<string, unknown> = {
    m1: {
      ok: true,
      value: {
        botId: "bot_1",
        epoch: "e1",
        entries: [{ type: "message", id: "m0", role: "assistant", text: "Morning! Coffee first?" }],
        hasOlder: false,
      },
    },
  };
  const { peerCalls } = await mountCards(
    { ...SESSION, hasOlder: true },
    { botSessionEntries: (operation) => pages[operation.before!] },
  );
  await screen.findByText("Two meetings and a dentist.");
  assert.equal(screen.queryByText("Morning! Coffee first?"), null);
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Load older messages" }));
  });
  await screen.findByText("Morning! Coffee first?");
  assert.equal(
    peerCalls().find((call) => call.operation === "botSessionEntries")?.before,
    "m1",
    "the page ends where the chat began",
  );
  assert.equal(
    screen.queryByRole("button", { name: "Load older messages" }),
    null,
    "nothing older is left",
  );
});

test("a computer too old to page back says where the older messages are", async () => {
  await mountCards(
    { ...SESSION, hasOlder: true },
    {
      botSessionEntries: () => ({
        ok: false,
        error: {
          code: "not_found",
          message: "This Aiden Remote endpoint does not exist.",
          status: 404,
        },
      }),
    },
  );
  await screen.findByText("Two meetings and a dentist.");
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Load older messages" }));
  });
  await screen.findByText("Older messages are on Studio. Update Aiden there to see them here.");
  assert.equal(screen.queryByRole("button", { name: "Load older messages" }), null);
});

test("a paired Mac's Bot's dot clears only once its chat shows the new reply", async () => {
  const before = Date.parse("2026-11-24T08:00:00.000Z");
  const replyAt = "2026-11-24T09:00:00.000Z";
  for (const shows of [false, true]) {
    cleanup();
    localStorage.clear();
    resetRemoteBotSeenForTests();
    // This Mac first listed the host's Bots before the reply came.
    localStorage.setItem(
      REMOTE_BOT_SEEN_KEY,
      JSON.stringify({ version: 2, hostSince: { host_a: before }, seenReplyAt: {} }),
    );
    const entries = [
      {
        type: "message",
        id: "m1",
        role: "user",
        text: "What is on today?",
        createdAt: "2026-11-24T07:59:00.000Z",
      },
      {
        type: "message",
        id: "m2",
        role: "assistant",
        text: "Two meetings and a dentist.",
        createdAt: "2026-11-24T08:00:00.000Z",
      },
      ...(shows
        ? [
            {
              type: "message",
              id: "m3",
              role: "assistant",
              text: "The dentist moved to Friday.",
              createdAt: replyAt,
            },
          ]
        : []),
    ];
    installBotTestIpc({
      "remote:peerBotSessionSubscribe": () => ({ subscriptionId: "bot_sub_1", state: "streaming" }),
      "remote:peerBotSessionUnsubscribe": () => true,
      "remote:peerCall": (_hostId, operation) =>
        (operation as PeerOperation).operation === "botSession"
          ? { ok: true, value: { ...SESSION, entries } }
          : { ok: false, error: { code: "failed", message: "Not in this test." } },
    });
    const queryClient = createBotTestQueryClient();
    queryClient.setQueryData(hostQueryKeys.list(), [HOST]);
    queryClient.setQueryData(hostQueryKeys.feed("host_a"), {
      bots: [{ id: "bot_1", name: "Planner", lastReplyAt: replyAt }],
      chats: [],
      runs: [],
    });
    const groups = [
      {
        host: { id: "host_a", label: "Studio", availability: "online" as const },
        bots: [{ id: "bot_1", name: "Planner", lastReplyAt: Date.parse(replyAt) }],
      },
    ];
    await mountWithBotRouter(<RemoteBotChatView hostId="host_a" botId="bot_1" />, {
      initialPath: "/bots",
      queryClient,
      sidebar: <RemoteBotsSection groups={groups} opening={null} onOpen={() => undefined} />,
    });
    await screen.findByText("Two meetings and a dentist.");
    if (shows) {
      await screen.findByText("The dentist moved to Friday.");
      await screen.findByRole("button", { name: "Planner, on Studio" });
    } else {
      // An older snapshot of the chat: the reply it doesn't show stays unread.
      assert.ok(screen.getByRole("button", { name: "Planner, on Studio, unread" }));
    }
  }
});

test("RemoteBotChatView does not re-render when only partial text changes", async () => {
  document.documentElement.dataset.reduceMotion = "true";
  const viewRenders = countRenders(RemoteBotChatView);
  installBotTestIpc({
    "remote:peerBotSessionSubscribe": () => ({ subscriptionId: "bot_sub_1", state: "streaming" }),
    "remote:peerBotSessionUnsubscribe": () => true,
    "remote:peerCall": (_hostId, operation) =>
      (operation as PeerOperation).operation === "botSession"
        ? { ok: true, value: { ...SESSION, state: "running" } }
        : { ok: false, error: { code: "failed", message: "Not in this test." } },
  });
  const queryClient = createBotTestQueryClient();
  queryClient.setQueryData(hostQueryKeys.list(), [HOST]);
  queryClient.setQueryData(hostQueryKeys.feed("host_a"), {
    bots: [{ id: "bot_1", name: "Planner" }],
    chats: [],
    runs: [],
  });
  await mountWithBotRouter(<RemoteBotChatView hostId="host_a" botId="bot_1" />, {
    initialPath: "/bots",
    queryClient,
  });
  await screen.findByText("Two meetings and a dentist.");

  // First partial transitions null -> non-empty (SESSION.seq is 3).
  act(() =>
    emitBotTestNotification("remote:peer-bot-session", event(4, "partial", { text: "Drafting" })),
  );
  await screen.findByText("Drafting");

  const before = viewRenders();
  for (const [seq, text] of [
    [5, "Drafting the"],
    [6, "Drafting the full"],
    [7, "Drafting the full itinerary"],
  ] as const) {
    act(() => emitBotTestNotification("remote:peer-bot-session", event(seq, "partial", { text })));
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  await screen.findByText("Drafting the full itinerary");
  assert.equal(
    viewRenders(),
    before,
    "RemoteBotChatView must not re-render on repeated partial text updates",
  );
  delete document.documentElement.dataset.reduceMotion;
});

test("a newly opened Bot chat whose waiting stream fails leaves the loading skeleton and offers Try again", async () => {
  const { peerCalls } = await mount(HOST, {
    "remote:peerBotSessionSubscribe": () => ({ subscriptionId: "bot_sub_wait", state: "waiting" }),
  });
  await screen.findByRole("status", { name: "Loading chat" });
  assert.equal(
    peerCalls().filter((call) => call.operation === "botSession").length,
    0,
    "waiting stream skips eager read on mount",
  );

  await act(async () => {
    emitBotTestNotification("remote:peer-bot-session", {
      kind: "failed",
      hostId: "host_a",
      botId: "bot_1",
      message: "Pair this device again to reconnect.",
    });
  });

  await screen.findByText("This chat didn’t open");
  assert.ok(screen.getByText("Pair this device again to reconnect."));
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await screen.findByText("Two meetings and a dentist.");
  assert.equal(peerCalls().filter((call) => call.operation === "botSession").length, 1);
});
