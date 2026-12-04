// Adopt's renderer side (design mode v2 Phase 5c, S336, S343, S346, S350,
// S353): the dialog's states, the tickets every gesture takes, late replies
// by kind, and the toast's Undo, which acts only on this session's own
// history entry for Adopt's step. The hook runs over a real `useDesignCanvas`
// session, so Undo goes through the real history.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import { toast, Toaster } from "../components/ui";
import type { DesignAdoptPlan, DesignAdoptResult } from "../lib/ipc";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import { clearDesignElementChips, peekDesignElementChips } from "./element-chip-store";
import {
  ADOPT_STILL_FINISHING,
  adoptMessage,
  useAppAdopt,
  type AdoptState,
  type AppAdopt,
} from "./app-adopt";
import { pageActionWrote, resetFrameFeedbackForTests } from "./app-frame-feedback";
import { TRASH_UNDO_WAIT_MS, UNSAVED } from "./app-page-actions";
import { useDesignCanvas } from "./use-design-canvas";
import { appSavedToastId } from "./use-app-save-feedback";

function app(id: string, route: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "app",
    title: id,
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 320,
    h: 236,
    createdBy: "aiden",
    appRoot: ".",
    route,
    viewport: { width: 1280, height: 800 },
    scale: 0.25,
    ...extra,
  };
}
function note(id: string, x = 0): DesignFrame {
  return {
    id,
    kind: "note",
    title: id,
    x,
    y: 0,
    w: 200,
    h: 120,
    text: id,
    pageId: "page-1",
    createdBy: "person",
  };
}
function canvas(revision: number, ...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), revision, frames };
}
const SET = [
  app("o", "/pricing"),
  app("v2", "/pricing-v2", { variantOf: "o", x: 400 }),
  app("v3", "/pricing-v3", { variantOf: "o", x: 800 }),
  app("q", "/plans", { y: 400 }),
  app("q2", "/plans-v2", { variantOf: "q", x: 400, y: 400 }),
];
const ids = (doc: DesignCanvas | undefined) => doc?.frames.map((frame) => frame.id) ?? [];

const PLAN: DesignAdoptPlan = {
  n: 2,
  original: { frameId: "o", route: "/pricing", file: "src/routes/pricing.tsx" },
  direction: { frameId: "v2", route: "/pricing-v2", file: "src/routes/pricing-v2.tsx" },
  trashed: [
    { route: "/pricing-v2", file: "src/routes/pricing-v2.tsx" },
    { route: "/pricing-v3", file: "src/routes/pricing-v3.tsx" },
  ],
  frames: 2,
  views: 0,
};
const PLANS_PLAN: DesignAdoptPlan = {
  n: 2,
  original: { frameId: "q", route: "/plans", file: "src/routes/plans.tsx" },
  direction: { frameId: "q2", route: "/plans-v2", file: "src/routes/plans-v2.tsx" },
  trashed: [{ route: "/plans-v2", file: "src/routes/plans-v2.tsx" }],
  frames: 1,
  views: 0,
};
const adopted = (revision: number): DesignAdoptResult => ({
  adopted: {
    original: "src/routes/pricing.tsx",
    trashed: ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"],
  },
  originalFrameId: "o",
  removed: ["v2", "v3"],
  revision,
  n: 2,
});
const ADOPTED_TEXT = /^Adopted v2 into src\/routes\/pricing\.tsx\. Moved 2 files to the Trash\.$/u;
const HINT_TEXT =
  /^Adopted v2 into src\/routes\/pricing\.tsx\. Moved 2 files to the Trash\. Press (⌘Z|Ctrl\+Z) to undo\.$/u;
// Round 1 (n1): the same count of files once the scope has ended, with no Undo and no ⌘Z hint.
const DEAD_TEXT = "Adopted v2 into src/routes/pricing.tsx. Moved 2 files to the Trash.";

/** A reply the test answers when it chooses. */
function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
}

let stored: DesignCanvas;
let calls: BotTestIpcCall[];
let planReplies: Array<() => unknown>;
let adoptReplies: Array<() => unknown>;
let hook: AppAdopt;
let session: ReturnType<typeof useDesignCanvas>;
let selected: string[][];
let focused: Array<{ unlessMoved?: boolean } | undefined>;
let said: string[];
let flushes: number;
let flushAnswer: () => Promise<boolean>;

function Probe({
  chatId = "chat-1",
  workspaceId = "workspace-1",
}: {
  chatId?: string;
  workspaceId?: string;
}) {
  session = useDesignCanvas(workspaceId, chatId);
  const doc = session.doc ?? canvas(0);
  const latestDoc = React.useRef(doc);
  latestDoc.current = doc;
  hook = useAppAdopt({
    chatId,
    workspaceId,
    latestDoc,
    revision: doc.revision,
    announce: (text) => said.push(text),
    historyTop: session.historyTop,
    stepEntry: session.stepEntry,
    undoIfTop: session.undoIfTop,
    flush: () => {
      flushes += 1;
      return flushAnswer();
    },
    select: (selection) => selected.push(selection),
    focusCanvas: (options) => focused.push(options),
  });
  return null;
}

async function settle() {
  for (let index = 0; index < 8; index += 1) await act(async () => {});
}

async function mount(props: { chatId?: string; workspaceId?: string } = {}) {
  render(<Toaster />);
  const view = render(<Probe {...props} />);
  await settle();
  assert.deepEqual(ids(session.doc), ids(stored), "the canvas loaded");
  return view;
}

/** Main's Adopt step lands: the direction frames leave, as the person's step `app-adopt:<revision>`. */
async function landStep(revision: number, chatId = "chat-1") {
  stored = canvas(
    revision,
    ...stored.frames.filter((frame) => frame.id !== "v2" && frame.id !== "v3"),
  );
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId,
      revision,
      step: `app-adopt:${revision}`,
    }),
  );
  await settle();
}

const planCalls = () => calls.filter((call) => call.channel === "designCanvas:appAdoptPlan");
const adoptCalls = () => calls.filter((call) => call.channel === "designCanvas:appAdopt");
const undoButton = () => screen.queryByRole("button", { name: "Undo" });

async function openReady(frameId = "v2", plan: DesignAdoptPlan = PLAN) {
  planReplies.push(() => ({ plan }));
  act(() => hook.openAdopt(frameId, "menu"));
  await settle();
  assert.equal(hook.adoptState?.status, "ready");
}

beforeEach(() => {
  stored = canvas(4, note("n"), ...SET);
  planReplies = [];
  adoptReplies = [];
  selected = [];
  focused = [];
  said = [];
  flushes = 0;
  flushAnswer = async () => true;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
    "designCanvas:appAdoptPlan": () => (planReplies.shift() ?? (() => ({ plan: PLAN })))(),
    "designCanvas:appAdopt": () => (adoptReplies.shift() ?? (() => adopted(5)))(),
  });
});

afterEach(() => {
  cleanup();
  clearDesignElementChips("chat-1");
  resetFrameFeedbackForTests();
});

test("openAdopt flushes, shows checking, then ready with main's plan", async () => {
  await mount();
  const plan = deferred<unknown>();
  planReplies.push(() => plan.promise);
  act(() => hook.openAdopt("v2", "header"));
  assert.deepEqual(hook.adoptState, { frameId: "v2", opener: "header", status: "checking" });
  await settle();
  assert.equal(flushes, 1, "the pending save is flushed first");
  assert.deepEqual(
    planCalls().map((call) => call.args),
    [["chat-1", { frameId: "v2" }]],
  );
  await act(async () => plan.resolve({ plan: PLAN }));
  await settle();
  assert.deepEqual(hook.adoptState, {
    frameId: "v2",
    opener: "header",
    status: "ready",
    plan: PLAN,
  });
});

test("a refused plan shows its refusal, with the route or file main names", async () => {
  await mount();
  planReplies.push(() => ({ error: "relative-imports" }));
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  assert.deepEqual(hook.adoptState, {
    frameId: "v2",
    opener: "menu",
    status: "refused",
    error: "relative-imports",
  });
  act(() => hook.closeAdopt());
  planReplies.push(() => ({
    error: "not-regular",
    file: "src/routes/pricing-v2.tsx",
    extra: "ignored",
  }));
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  assert.deepEqual(hook.adoptState, {
    frameId: "v2",
    opener: "menu",
    status: "refused",
    error: "not-regular",
    at: { file: "src/routes/pricing-v2.tsx" },
  });
});

test("a plan that lands after a chat switch, a workspace change or a same-mount round trip is dropped", async () => {
  const view = await mount();
  for (const props of [{ chatId: "chat-2" }, { workspaceId: "workspace-2" }]) {
    view.rerender(<Probe />);
    await settle();
    const plan = deferred<unknown>();
    planReplies.push(() => plan.promise);
    act(() => hook.openAdopt("v2", "menu"));
    await settle();
    view.rerender(<Probe {...props} />);
    await settle();
    assert.equal(hook.adoptState, null, "the switch clears the dialog");
    await act(async () => plan.resolve({ plan: PLAN }));
    await settle();
    assert.equal(hook.adoptState, null, `the late plan is dropped (${JSON.stringify(props)})`);
  }
  // chat-1 → chat-2 → chat-1: the chat matches again, but the ticket is from an older scope.
  view.rerender(<Probe />);
  await settle();
  const plan = deferred<unknown>();
  planReplies.push(() => plan.promise);
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  view.rerender(<Probe />);
  await settle();
  await act(async () => plan.resolve({ plan: PLAN }));
  await settle();
  assert.equal(hook.adoptState, null);
});

test("a plan for a frame that was retargeted meanwhile is dropped", async () => {
  await mount();
  const plan = deferred<unknown>();
  planReplies.push(() => plan.promise);
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  // Another writer points the frame at another route while main plans.
  stored = canvas(
    5,
    ...stored.frames.map((frame) => (frame.id === "v2" ? { ...frame, route: "/about" } : frame)),
  );
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-b",
      revision: 5,
      aidenTurn: "reply-b",
    }),
  );
  await settle();
  await act(async () => plan.resolve({ plan: PLAN }));
  await settle();
  assert.equal(hook.adoptState, null);
});

test("a plan that lands after Esc, or after Adopt was opened on another direction, is dropped (openSeq)", async () => {
  await mount();
  const first = deferred<unknown>();
  planReplies.push(() => first.promise);
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  act(() => hook.closeAdopt());
  await act(async () => first.resolve({ plan: PLAN }));
  await settle();
  assert.equal(hook.adoptState, null, "Esc: dropped");

  const pricing = deferred<unknown>();
  const plans = deferred<unknown>();
  planReplies.push(
    () => pricing.promise,
    () => plans.promise,
  );
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  act(() => hook.openAdopt("q2", "header"));
  await settle();
  await act(async () => pricing.resolve({ plan: PLAN }));
  await settle();
  assert.deepEqual(
    hook.adoptState,
    { frameId: "q2", opener: "header", status: "checking" },
    "the other dialog is left alone",
  );
  await act(async () => plans.resolve({ plan: PLANS_PLAN }));
  await settle();
  const state = hook.adoptState as AdoptState;
  assert.equal(state?.status === "ready" && state.plan, PLANS_PLAN);
});

test("a flush that fails while checking closes the dialog with the unsaved toast and asks for no plan", async () => {
  await mount();
  flushAnswer = async () => false;
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  assert.equal(hook.adoptState, null);
  assert.ok(await screen.findByText(UNSAVED));
  assert.equal(planCalls().length, 0);
  // A flush that throws does the same.
  flushAnswer = async () => {
    throw new Error("boom");
  };
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  assert.equal(hook.adoptState, null);
  assert.equal(planCalls().length, 0);
});

test("confirmAdopt sends main's plan files as expect, dims the direction frames, and undims on reply", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  assert.equal(hook.adoptState?.status, "adopting");
  assert.deepEqual(
    [...hook.dimming].sort(),
    ["v2", "v3"],
    "every direction frame of the set dims at once",
  );
  await settle();
  assert.deepEqual(
    adoptCalls().map((call) => call.args),
    [
      [
        "chat-1",
        {
          frameId: "v2",
          workspaceId: "workspace-1",
          expect: {
            original: "src/routes/pricing.tsx",
            trashed: ["src/routes/pricing-v2.tsx", "src/routes/pricing-v3.tsx"],
          },
        },
      ],
    ],
  );
  assert.equal(flushes, 2, "the confirm flushes again");
  await act(async () => reply.resolve({ error: "io" }));
  await settle();
  assert.equal(hook.dimming.size, 0);
});

test("round 1 (M1), round 2 (mi1): from the click, the app's saves are Adopt's own until its save window after any reply; a confirm that sent nothing forgets it at once", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  const at = () => pageActionWrote("workspace-1", ".", performance.now());
  assert.equal(at(), false, "nothing before the click");
  act(() => hook.confirmAdopt());
  assert.equal(at(), true, "noted at the click, before main answers");
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.equal(at(), true, "still Adopt's after the reply, for the saves it caused");
  assert.equal(
    pageActionWrote("workspace-1", ".", performance.now() + 60_000),
    false,
    "the reply set the end: its own time plus 4b's window",
  );

  // Round 2 (mi1): main wrote, failed and rolled back; the rollback's saves land after the reply and mustn't toast over the error.
  resetFrameFeedbackForTests();
  await openReady("q2", PLANS_PLAN);
  adoptReplies.push(() => ({ error: "io", unrestored: ["src/routes/pricing-v2.tsx"] }));
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(at(), true, "an error reply keeps the window for the rollback's saves");
  assert.equal(
    pageActionWrote("workspace-1", ".", performance.now() + 60_000),
    false,
    "and ends it a save window after the reply",
  );

  // A flush that fails sends nothing, so the app's next saves are the person's own again.
  resetFrameFeedbackForTests();
  await openReady();
  flushAnswer = async () => false;
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(at(), false, "nothing was sent: forgotten at once");
  assert.equal(adoptCalls().length, 2);
});

test("confirm moves to adopting; a changed reply returns to ready with the new plan, not a toast; success closes", async () => {
  await mount();
  await openReady();
  const fresh: DesignAdoptPlan = { ...PLAN, trashed: PLAN.trashed.slice(0, 1), frames: 1 };
  adoptReplies.push(() => ({ error: "changed", plan: fresh }));
  act(() => hook.confirmAdopt());
  assert.equal(hook.adoptState?.status, "adopting");
  await settle();
  assert.deepEqual(hook.adoptState, {
    frameId: "v2",
    opener: "menu",
    status: "ready",
    plan: fresh,
    changed: true,
  });
  assert.equal(screen.queryByText(adoptMessage("changed")) === null, true, "no toast");
  // The second confirm sends the new plan.
  act(() => hook.confirmAdopt());
  await settle();
  assert.deepEqual((adoptCalls()[1]!.args[1] as { expect: unknown }).expect, {
    original: "src/routes/pricing.tsx",
    trashed: ["src/routes/pricing-v2.tsx"],
  });
  assert.equal(hook.adoptState, null, "success closes the dialog");
});

test("round 1 (n4): a changed reply for a frame that's gone says so, not Check again", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  // Another writer's step takes the direction frames off before main's answer.
  await landStep(5);
  await act(async () => reply.resolve({ error: "changed", plan: PLAN }));
  await settle();
  assert.equal(hook.adoptState, null);
  assert.ok(await screen.findByText(adoptMessage("not-found")));
  assert.equal(screen.queryByText(adoptMessage("changed")) === null, true);
});

test("a second confirm while one runs does nothing", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(adoptCalls().length, 1);
  await act(async () => reply.resolve(adopted(5)));
  await settle();
});

test("Esc while the confirm's flush is still saving sends nothing", async () => {
  await mount();
  await openReady();
  const saving = deferred<boolean>();
  flushAnswer = () => saving.promise;
  act(() => hook.confirmAdopt());
  act(() => hook.closeAdopt());
  await act(async () => saving.resolve(true));
  await settle();
  assert.equal(adoptCalls().length, 0);
  assert.equal(hook.dimming.size, 0, "and undims");
});

test("a current success selects originalFrameId and focuses the canvas", async () => {
  await mount();
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  assert.deepEqual(selected, [["o"]]);
  assert.deepEqual(focused, [{ unlessMoved: true }]);
});

test("onConfirmed runs only on a dialog-current success, not on changed, an error or a dead reply", async () => {
  const view = await mount();
  const confirmed: string[] = [];
  await openReady();
  adoptReplies.push(() => ({ error: "changed", plan: PLAN }));
  act(() => hook.confirmAdopt(() => confirmed.push("changed")));
  await settle();
  adoptReplies.push(() => ({ error: "locked" }));
  act(() => hook.confirmAdopt(() => confirmed.push("error")));
  await settle();
  assert.equal(hook.adoptState, null, "an error closes the dialog");
  assert.ok(await screen.findByText(adoptMessage("locked")));

  await openReady();
  const dead = deferred<unknown>();
  adoptReplies.push(() => dead.promise);
  act(() => hook.confirmAdopt(() => confirmed.push("dead")));
  await settle();
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  await act(async () => dead.resolve(adopted(5)));
  await settle();
  assert.deepEqual([...confirmed], []);

  view.rerender(<Probe />);
  await settle();
  await openReady();
  act(() => hook.confirmAdopt(() => confirmed.push("current")));
  await settle();
  assert.deepEqual(confirmed, ["current"]);
});

test("unrestored names each file in the error toast", async () => {
  await mount();
  await openReady();
  adoptReplies.push(() => ({
    error: "io",
    unrestored: ["src/routes/pricing-v3.tsx", "src/routes/pricing.tsx"],
  }));
  act(() => hook.confirmAdopt());
  await settle();
  assert.ok(
    await screen.findByText(
      `${adoptMessage("io")} Adopt couldn't finish. src/routes/pricing-v3.tsx is in the Trash. src/routes/pricing.tsx couldn't be put back as it was.`,
    ),
  );
});

test("the Undo button appears only once stepEntry('app-adopt:<rev>') exists, and pressing it undoes that step", async () => {
  await mount();
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(
    screen.queryByText(ADOPTED_TEXT) === null,
    true,
    "no toast before the canvas holds the step",
  );
  await landStep(5);
  assert.ok(await screen.findByText(ADOPTED_TEXT));
  const undo = await screen.findByRole("button", { name: "Undo" });
  act(() => undo.click());
  await settle();
  assert.deepEqual(
    ids(session.doc).sort(),
    ids(canvas(4, note("n"), ...SET)).sort(),
    "the Adopt step is undone",
  );
});

test("a success whose step already removed the frame from latestDoc still gets Undo, selection and focus", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  // Main broadcasts the step before the invoke answers.
  await landStep(5);
  assert.equal(hook.adoptState?.status, "adopting", "an adopting dialog waits for its reply");
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.equal(hook.adoptState, null);
  assert.deepEqual(selected, [["o"]]);
  assert.deepEqual(focused, [{ unlessMoved: true }]);
  assert.ok(await screen.findByRole("button", { name: "Undo" }));
});

test("a dialog-current success toast has Undo only once its step's entry is the history's top; any other success toast has no Undo button", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  await landStep(5);
  // The person moves a note before the reply: the history's top is that edit now.
  await act(async () =>
    session.change((doc) => ({
      ...doc,
      frames: doc.frames.map((frame) => (frame.id === "n" ? { ...frame, x: 50 } : frame)),
    })),
  );
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.ok(await screen.findByText(HINT_TEXT));
  assert.equal(undoButton() === null, true, "no Undo button");
});

test("a success whose step never reaches the canvas toasts without Undo after the wait", async (t) => {
  await mount();
  await openReady();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  act(() => hook.confirmAdopt());
  await settle();
  t.mock.timers.tick(TRASH_UNDO_WAIT_MS - 1);
  await settle();
  assert.equal(screen.queryByText(HINT_TEXT) === null, true);
  t.mock.timers.tick(1);
  await settle();
  t.mock.timers.reset();
  assert.ok(await screen.findByText(HINT_TEXT));
  assert.equal(undoButton() === null, true, "no Undo button");
});

test("a local edit after Adopt's step makes the toast's Undo answer 'Undo isn't available here' and undo nothing", async () => {
  await mount();
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  await landStep(5);
  const undo = await screen.findByRole("button", { name: "Undo" });
  // A recorded edit, still in its save debounce: the revision hasn't moved.
  await act(async () =>
    session.change((doc) => ({
      ...doc,
      frames: doc.frames.map((frame) => (frame.id === "n" ? { ...frame, x: 50 } : frame)),
    })),
  );
  assert.equal(session.doc?.revision, 5);
  act(() => undo.click());
  await settle();
  assert.ok(
    await screen.findByText(
      /^Undo isn't available here\. Press (⌘Z|Ctrl\+Z) to undo the Adopt step\.$/u,
    ),
  );
  assert.deepEqual(ids(session.doc), ["n", "o", "q", "q2"], "nothing was undone");
  assert.equal(
    session.doc?.frames.find((frame) => frame.id === "n")?.x,
    50,
    "the person's edit stays",
  );
});

test("pressing an Adopt toast's Undo after a chat switch, or after a refetch carried the history over, undoes nothing in either canvas", async () => {
  const view = await mount();
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  await landStep(5);
  const undo = await screen.findByRole("button", { name: "Undo" });
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  act(() => undo.click());
  await settle();
  assert.ok(await screen.findByText(/^Undo isn't available here\./u));
  assert.deepEqual(ids(session.doc), ["n", "o", "q", "q2"], "chat-2's canvas is unchanged");

  // Back in chat-1, a second Adopt whose history another chat's change carries over.
  cleanup();
  stored = canvas(6, note("n"), ...SET);
  await mount();
  await openReady();
  adoptReplies.push(() => adopted(7));
  act(() => hook.confirmAdopt());
  await settle();
  await landStep(7);
  const second = await screen.findByRole("button", { name: "Undo" });
  stored = canvas(8, ...stored.frames, note("b", 900));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-b",
      revision: 8,
      aidenTurn: "reply-b",
    }),
  );
  await settle();
  act(() => second.click());
  await settle();
  assert.ok((await screen.findAllByText(/^Undo isn't available here\./u)).length > 0);
  assert.deepEqual(ids(session.doc), ["n", "o", "q", "q2", "b"]);
});

test("an Adopt reply after a chat switch toasts without Undo and selects nothing", async () => {
  const view = await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.ok(await screen.findByText(DEAD_TEXT));
  assert.equal(undoButton() === null, true, "no Undo button");
  assert.deepEqual(selected, []);
  assert.deepEqual(focused, []);
});

test("a success that lands after chat-1 → chat-2 → chat-1 on one mount is dead: toast without Undo, no selection", async () => {
  const view = await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  view.rerender(<Probe />);
  await settle();
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  await landStep(5);
  assert.ok(await screen.findByText(DEAD_TEXT));
  assert.equal(undoButton() === null, true, "no Undo button");
  assert.deepEqual(selected, []);
});

test("the scope reset runs before the pending watch: switching to a chat at the same revision shows the old toast without Undo", async () => {
  const view = await mount();
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  // The success waits for its step; the person switches to a chat at revision 5 meanwhile.
  stored = canvas(5, note("n"), ...SET);
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  assert.ok(await screen.findByText(DEAD_TEXT), "the wait is drained at once");
  assert.equal(undoButton() === null, true, "no Undo button");
});

test("a reply queued in pendingAdopt doesn't offer Undo after a switch to another chat at the same revision", async () => {
  const view = await mount();
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  // The switch drained the wait into its toast at once.
  assert.ok(await screen.findByText(DEAD_TEXT));
  // chat-2's own canvas then takes in a step named like the old one; the pending watch runs on that commit.
  await landStep(5, "chat-2");
  assert.equal(screen.getAllByText(/^Adopted v2/u).length, 1, "one toast");
  assert.equal(undoButton() === null, true, "no Undo button");
});

test("Esc while adopting closes the dialog; the late success shows only its toast", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(adoptCalls().length, 1, "sent before Esc");
  act(() => hook.closeAdopt());
  assert.equal(hook.adoptState, null);
  await landStep(5);
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.ok(await screen.findByText(HINT_TEXT));
  assert.equal(undoButton() === null, true, "no Undo button");
  assert.deepEqual(selected, []);
  assert.deepEqual(focused, []);
});

test("Esc on set A while adopting, then opening set B: A's success leaves B's dialog open, selects nothing, and its toast has no Undo button", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  act(() => hook.closeAdopt());
  await openReady("q2", PLANS_PLAN);
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.equal(hook.adoptState?.frameId, "q2");
  assert.equal(hook.adoptState?.status, "ready");
  assert.ok(await screen.findByText(HINT_TEXT));
  assert.equal(undoButton() === null, true, "no Undo button");
  assert.deepEqual(selected, []);
});

test("openAdopt on a set whose Adopt is still running opens nothing, and focuses that set's open dialog if there is one", async () => {
  await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  const before = hook.adoptState;
  let opened: boolean | undefined;
  act(() => {
    opened = hook.openAdopt("v3", "header");
  });
  await settle();
  assert.equal(opened, true, "it answers that a dialog took focus");
  assert.equal(hook.adoptState?.frameId, "v2", "the running dialog stays");
  assert.equal(hook.adoptState?.status, "adopting");
  assert.notEqual(hook.adoptState?.focus, before?.focus, "and is asked to take focus");
  act(() => hook.closeAdopt());
  act(() => {
    opened = hook.openAdopt("v2", "menu");
  });
  await settle();
  assert.equal(opened, false, "round 1 (m1): nothing opened");
  assert.ok(await screen.findByText(ADOPT_STILL_FINISHING), "and a toast says why");
  assert.equal(hook.adoptState, null, "no dialog whose confirm can't work");
  assert.equal(planCalls().length, 1);
  // Another set still opens.
  await openReady("q2", PLANS_PLAN);
  await act(async () => reply.resolve(adopted(5)));
  await settle();
});

test("round 1 (n6): opening the frame whose dialog is open only asks it to take focus, with no new flush or plan", async () => {
  await mount();
  await openReady();
  const before = hook.adoptState;
  let opened: boolean | undefined;
  act(() => {
    opened = hook.openAdopt("v2", "header");
  });
  await settle();
  assert.equal(opened, true);
  assert.equal(hook.adoptState?.status, "ready", "the plan stays");
  assert.notEqual(hook.adoptState?.focus, before?.focus);
  assert.equal(planCalls().length, 1);
  assert.equal(flushes, 1);
});

test("busy and dimming from before a switch don't block or dim anything after it", async () => {
  const view = await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(hook.dimming.size, 2);
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  assert.equal(hook.dimming.size, 0, "the switch undims");
  await openReady();
  const second = deferred<unknown>();
  adoptReplies.push(() => second.promise);
  act(() => hook.confirmAdopt());
  await settle();
  assert.equal(adoptCalls().length, 2, "the new scope's Adopt isn't blocked by the old one");
  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.deepEqual(
    [...hook.dimming].sort(),
    ["v2", "v3"],
    "the old reply doesn't undim the new Adopt's frames",
  );
  await act(async () => second.resolve({ error: "io" }));
  await settle();
  assert.equal(hook.dimming.size, 0);
});

test("a dialog whose frame another writer removed closes; ⌘Z bringing the frame back doesn't reopen it", async () => {
  await mount();
  await openReady();
  stored = canvas(5, ...stored.frames.filter((frame) => frame.id !== "v2"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-b",
      revision: 5,
      aidenTurn: "reply-b",
    }),
  );
  await settle();
  assert.equal(hook.adoptState, null);

  // The person's own removal, then ⌘Z: the frame is back, the dialog isn't.
  await openReady("v3");
  await act(async () =>
    session.change((doc) => ({ ...doc, frames: doc.frames.filter((frame) => frame.id !== "v3") })),
  );
  await settle();
  assert.equal(hook.adoptState, null);
  await act(async () => session.undo());
  await settle();
  assert.ok(session.doc?.frames.some((frame) => frame.id === "v3"));
  assert.equal(hook.adoptState, null);
});

test("askAidenToAdopt adds an adopt chip with the refusal's reason and focuses the composer", async (t) => {
  const composer = document.createElement("div");
  composer.setAttribute("data-focus-region", "composer");
  const message = document.createElement("textarea");
  composer.append(message);
  document.body.append(composer);
  t.after(() => composer.remove());
  await mount();
  planReplies.push(() => ({ error: "relative-imports" }));
  act(() => hook.openAdopt("v2", "menu"));
  await settle();
  act(() => hook.askAidenToAdopt());
  const chips = peekDesignElementChips("chat-1")?.chips ?? [];
  assert.equal(chips.length, 1);
  const chip = chips[0]!;
  assert.equal(chip.kind, "adopt");
  assert.deepEqual(
    chip.kind === "adopt" ? [chip.reason, chip.original.frameId, chip.direction.n] : null,
    ["relative-imports", "o", 2],
  );
  assert.ok(document.activeElement === message, "focus is in the composer");
  assert.equal(hook.adoptState, null);
  assert.ok(said.some((text) => text.startsWith("Added")));
});

test("adoptMessage words every refusal, moved and changed included", () => {
  const refusals = [
    "unavailable",
    "not-found",
    "not-direction",
    "locked",
    "convention",
    "changed",
    "io",
    "moved",
    "config-router",
    "dynamic",
    "layout",
    "no-file",
    "several-files",
    "special-files",
    "relative-imports",
    "route-literal",
    "too-many",
    "too-large",
    "not-regular",
    "truncated",
    "read-only",
  ] as const;
  const words = refusals.map((error) => adoptMessage(error));
  for (const [index, text] of words.entries())
    assert.ok(text.length > 0 && text.endsWith("."), refusals[index]);
  assert.equal(new Set(words).size, words.length, "each says something of its own");
  assert.equal(
    adoptMessage("not-direction"),
    "This frame isn't a direction of a page on this canvas.",
  );
  assert.equal(
    adoptMessage("convention"),
    "This direction and its page are made by different kinds of route files.",
  );
  assert.equal(
    adoptMessage("changed"),
    "The page's files changed since you opened this. Check again.",
  );
  assert.equal(
    adoptMessage("moved"),
    "This chat moved to another workspace, so nothing was changed.",
  );
  assert.match(adoptMessage("config-router"), /so this direction can't be adopted from here\.$/u);
  // Round 1 (m5): Adopt's own sentences, naming the route or file main found the refusal at.
  assert.equal(
    adoptMessage("not-regular"),
    "One of these page files is a link or not a regular file, so Adopt can't change it.",
  );
  assert.equal(
    adoptMessage("not-regular", { file: "src/routes/pricing-v2.tsx" }),
    "src/routes/pricing-v2.tsx is a link or not a regular file, so Adopt can't change it.",
  );
  assert.equal(
    adoptMessage("no-file", { route: "/pricing-v3" }),
    "No single file in the app makes /pricing-v3.",
  );
  assert.equal(adoptMessage("no-file"), "No single file in the app makes one of these pages.");
  assert.equal(
    adoptMessage("dynamic", { route: "/blog/$slug" }),
    "/blog/$slug comes from a dynamic route, so its file serves other pages too.",
  );
  assert.equal(
    adoptMessage("layout", { route: "/pricing" }),
    "The file that makes /pricing is also the layout of the pages under it.",
  );
  assert.equal(
    adoptMessage("several-files", { route: "/pricing-v2" }),
    "More than one file makes /pricing-v2, so it isn't clear which one to use.",
  );
  assert.equal(
    adoptMessage("too-large", { file: "src/routes/pricing.tsx" }),
    "src/routes/pricing.tsx is too large to be adopted here.",
  );
  assert.equal(
    adoptMessage("too-many"),
    "This page has more directions than Adopt can take at once.",
  );
  for (const error of [
    "layout",
    "no-file",
    "several-files",
    "dynamic",
    "not-regular",
    "too-many",
    "truncated",
  ] as const) {
    assert.doesNotMatch(adoptMessage(error), /this page's|left alone|copies/u, error);
  }
});

test("Adopt dismisses any lingering app-saved toast for the workspace before showing its Undo toast", async () => {
  await mount();
  act(() => {
    toast("2 files saved · 1 frame updated", { id: appSavedToastId("workspace-1") });
  });
  assert.ok(await screen.findByText("2 files saved · 1 frame updated"));
  await openReady();
  act(() => hook.confirmAdopt());
  await settle();
  await landStep(5);
  assert.ok(await screen.findByText(ADOPTED_TEXT));
  await new Promise((resolve) => setTimeout(resolve, 350));
  assert.equal(screen.queryByText("2 files saved · 1 frame updated"), null);
});

test("a late Adopt reply after a workspace switch dismisses only the originating workspace's app-saved toast", async () => {
  const view = await mount();
  await openReady();
  const reply = deferred<unknown>();
  adoptReplies.push(() => reply.promise);
  act(() => hook.confirmAdopt());
  await settle();

  act(() => {
    toast("ws-1 saved · 1 frame updated", { id: appSavedToastId("workspace-1") });
    toast("ws-2 saved · 1 frame updated", { id: appSavedToastId("workspace-2") });
  });
  assert.ok(await screen.findByText("ws-1 saved · 1 frame updated"));
  assert.ok(await screen.findByText("ws-2 saved · 1 frame updated"));

  // Switch to workspace-2 before workspace-1's Adopt finishes.
  view.rerender(<Probe chatId="chat-2" workspaceId="workspace-2" />);
  await settle();

  await act(async () => reply.resolve(adopted(5)));
  await settle();
  assert.ok(await screen.findByText(ADOPTED_TEXT));
  await new Promise((resolve) => setTimeout(resolve, 350));
  assert.equal(
    screen.queryByText("ws-1 saved · 1 frame updated"),
    null,
    "originating workspace's save toast is dismissed",
  );
  assert.ok(
    screen.queryByText("ws-2 saved · 1 frame updated"),
    "replacement workspace's unrelated save toast is preserved",
  );
});
