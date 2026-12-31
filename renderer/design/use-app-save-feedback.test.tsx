// A save in a running app, as the canvas tells the person (design mode v2
// Phase 4b, S153, S154, S170, S176): which frames count as updated, the one
// toast, and what Show does. Stand-in pages answer expect-update through the
// frame probe; signals carry their own times on a fake clock.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { Toaster } from "../components/ui";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import type { AppBridgeCommand } from "../shared/design-canvas/app-bridge-messages";
import {
  DESIGN_APP_SAVE_WATCH_OFF_CHANNEL,
  DESIGN_APP_SAVED_CHANNEL,
  type DesignAppSaved,
} from "../shared/design-canvas/app-saved";
import type { DesignFrame } from "../shared/design-canvas/schema";
import {
  frameFeedback,
  noteFrameSignal,
  notePageActionWrite,
  notePageError,
  resetFrameFeedbackForTests,
} from "./app-frame-feedback";
import { deliverFrameReply, registerFrameProbe } from "./frame-probe";
import type { DesignAppStatus, DesignAppsSnapshot } from "../shared/design-app";
import { resetDesignAppChipForTests } from "./design-app-chip";
import {
  resetSaveWatchNoticesForTests,
  useAppSaveFeedback,
  useForgetRemovedFrames,
} from "./use-app-save-feedback";

let clock = 10_000;
const offs: Array<() => void> = [];

beforeEach(() => {
  installBotTestIpc();
  clock = 10_000;
});

afterEach(() => {
  cleanup();
  for (const off of offs.splice(0)) off();
  resetFrameFeedbackForTests();
  resetSaveWatchNoticesForTests();
  resetDesignAppChipForTests();
});

function frame(id: string, overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "app",
    title: id,
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    appRoot: ".",
    route: "/",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "aiden",
    ...overrides,
  } as DesignFrame;
}

/** A page on screen that answers expect-update with `changed` (null: never answers). */
function stand(frameId: string, changed: boolean | null = false): AppBridgeCommand[] {
  const posted: AppBridgeCommand[] = [];
  offs.push(
    registerFrameProbe({
      frameId,
      kind: "app",
      pageKey: `${frameId}#1`,
      post: (command) => {
        posted.push(command as AppBridgeCommand);
        if (command.type === "expect-update" && changed !== null) {
          const { requestId } = command;
          setTimeout(
            () =>
              deliverFrameReply(frameId, `${frameId}#1`, { type: "settled", requestId, changed }),
            20,
          );
        }
      },
      pagePoint: () => null,
      screenRect: () => null,
    }),
  );
  return posted;
}

function Feedback({
  frames,
  live,
  fit,
  workspaceId = "ws-1",
}: {
  frames: DesignFrame[];
  live: string[];
  fit(ids: readonly string[]): void;
  workspaceId?: string;
}) {
  useAppSaveFeedback({
    chatId: "chat-1",
    workspaceId,
    pageFrames: frames,
    live: new Set(live),
    fit,
    now: () => clock,
  });
  return null;
}

function mount(frames: DesignFrame[], options: { live?: string[]; designLive?: boolean } = {}) {
  const fits: string[][] = [];
  render(
    <AppCapabilitiesProvider
      capabilities={{
        ...DISABLED_APP_CAPABILITIES,
        designMode: true,
        designLive: options.designLive ?? true,
      }}
    >
      <Feedback
        frames={frames}
        live={options.live ?? frames.map((entry) => entry.id)}
        fit={(ids) => fits.push([...ids])}
      />
      <Toaster />
    </AppCapabilitiesProvider>,
  );
  return fits;
}

function save(saved: Partial<DesignAppSaved> = {}) {
  act(() =>
    emitBotTestNotification(DESIGN_APP_SAVED_CHANNEL, {
      workspaceId: "ws-1",
      appRoot: ".",
      elapsedMs: 300,
      ...saved,
    }),
  );
}

const toastText = () =>
  Array.from(document.querySelectorAll("[data-sonner-toast]")).map(
    (toast) => toast.textContent ?? "",
  );
const pause = (ms: number) => act(() => new Promise((resolve) => setTimeout(resolve, ms)));

test("an appSaved with own Header.tsx and two frames that HMR shows one toast 600 ms later reading Header.tsx saved · 2 frames updated", async () => {
  stand("f1");
  stand("f2");
  mount([frame("f1"), frame("f2")]);
  save({ own: { name: "Header.tsx", count: 1 } });
  act(() => {
    clock += 40;
    noteFrameSignal("f1", "hmr", clock);
    noteFrameSignal("f2", "hmr", clock);
  });
  await pause(300);
  assert.deepEqual(toastText(), [], "not before 600 ms");
  await waitFor(() => assert.equal(toastText().length, 1));
  assert.match(toastText()[0]!, /Header\.tsx saved · 2 frames updated/u);
  assert.equal(
    document.querySelector("[data-sonner-toast] code")?.textContent,
    "Header.tsx",
    "the name is monospace",
  );
  assert.equal(frameFeedback("f1").updated, true);
  assert.equal(frameFeedback("f2").updated, true);
});

test("an hmr 250 ms before the broadcast counts when elapsedMs is 300", async () => {
  const posted = stand("f1");
  mount([frame("f1")]);
  noteFrameSignal("f1", "hmr", clock - 250);
  save({ elapsedMs: 300 });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  assert.equal(posted.length, 0, "a counted frame isn't asked");
});

test("an hmr 3 s before the broadcast doesn't count", async () => {
  const posted = stand("f1", false);
  mount([frame("f1")]);
  noteFrameSignal("f1", "hmr", clock - 3000);
  save({ elapsedMs: 2300 });
  assert.deepEqual(
    posted.map((command) => command.type === "expect-update" && command.sinceMs),
    [2500],
    "asked, with the look-back capped at 2 500 ms",
  );
  await pause(900);
  assert.deepEqual(toastText(), []);
  assert.equal(frameFeedback("f1").updated, false);
});

test("a frame's first ready 1 s before a save doesn't count; a reload does", async () => {
  stand("f1", false);
  mount([frame("f1")]);
  noteFrameSignal("f1", "ready", clock - 100, { counts: false });
  save();
  await pause(900);
  assert.deepEqual(toastText(), []);
  clock += 6000;
  noteFrameSignal("f1", "ready", clock - 100);
  save();
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
});

test("two saves 1 s apart with one hmr after the first count that frame once", async () => {
  stand("f1", false);
  stand("f2", false);
  mount([frame("f1"), frame("f2")]);
  save();
  act(() => {
    clock += 50;
    noteFrameSignal("f1", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  clock += 1000;
  save({ elapsedMs: 2300 });
  await pause(900);
  assert.equal(toastText().length, 1, "the second save counted nothing and replaced nothing");
  assert.match(toastText()[0]!, /Updated 1 frame/u);
});

test("a save that ends in an overlay error counts no frame and shows no toast, and the error card stays", async () => {
  stand("f1", false);
  stand("f2", false);
  mount([frame("f1"), frame("f2")]);
  save();
  act(() => {
    clock += 30;
    noteFrameSignal("f1", "hmr", clock);
    notePageError(
      "f1",
      { origin: "page", kind: "overlay", message: "Unexpected token", more: 0 },
      clock + 10,
    );
  });
  notePageError(
    "f2",
    { origin: "page", kind: "overlay", message: "Unexpected token", more: 0 },
    clock + 20,
  );
  await pause(1000);
  assert.deepEqual(toastText(), []);
  assert.equal(frameFeedback("f1").updated, false);
  assert.equal(frameFeedback("f1").error?.message, "Unexpected token");
});

test("a frame with no Vite answers settled changed and counts; one that answers changed false doesn't", async () => {
  stand("f1", true);
  stand("f2", false);
  mount([frame("f1"), frame("f2")]);
  save();
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  assert.equal(frameFeedback("f1").updated, true);
  assert.equal(frameFeedback("f2").updated, false);
});

test("a page whose DOM never went quiet answers at the bridge's 5 s deadline, a little after the window, and still counts", async () => {
  const posted = stand("f1", null);
  mount([frame("f1")]);
  save();
  const asked = posted.find((command) => command.type === "expect-update");
  assert.ok(asked && asked.type === "expect-update");
  // The bridge answers at its own 5 s; the reply crosses back 50 ms later.
  clock += 5050;
  act(() =>
    deliverFrameReply("f1", "f1#1", { type: "settled", requestId: asked.requestId, changed: true }),
  );
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  assert.equal(frameFeedback("f1").updated, true);
});

test("a frame of another app root, a frame not in the live set, and a frame not on the page are never asked", async () => {
  const other = stand("f-other", true);
  const idle = stand("f-idle", true);
  const away = stand("f-away", true);
  const posted = stand("f1", false);
  mount([frame("f1"), frame("f-other", { appRoot: "web" }), frame("f-idle")], {
    live: ["f1", "f-other"],
  });
  save();
  await pause(100);
  assert.equal(posted.length, 1);
  assert.deepEqual([other.length, idle.length, away.length], [0, 0, 0]);
  // A file frame, or an app frame showing no page (no probe), isn't asked either.
  assert.equal(frameFeedback("f-other").updated, false);
});

test("a frame counted after the toast showed gets a dot but the toast keeps its text", async () => {
  stand("f1", false);
  stand("f2", null);
  mount([frame("f1"), frame("f2")]);
  save();
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  act(() => {
    clock += 1500;
    noteFrameSignal("f2", "hmr", clock);
  });
  assert.equal(frameFeedback("f2").updated, true);
  await pause(700);
  assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u);
});

test("a second save replaces the toast by id", async () => {
  stand("f1", null);
  mount([frame("f1")]);
  save();
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  clock += 6000;
  save({ own: { name: "App.tsx", count: 1 } });
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /App\.tsx saved · 1 frame updated/u));
  assert.equal(toastText().length, 1);
});

test("5c round 1 (M1): a save inside a page action's write window marks its frame but shows no toast; a save after the window toasts", async () => {
  stand("f1", null);
  stand("f2", null);
  // A second workspace's canvas, whose toast has its own id: its save, counted just after, shows when the first one's would have.
  render(
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive: true }}
    >
      <Feedback frames={[frame("f1")]} live={["f1"]} fit={() => undefined} />
      <Feedback workspaceId="ws-2" frames={[frame("f2")]} live={["f2"]} fit={() => undefined} />
      <Toaster />
    </AppCapabilitiesProvider>,
  );
  // Adopt notes its write window at the click, on the same clock as the saves.
  notePageActionWrite("ws-1", ".", clock - 100, clock + 1000);
  save({ own: { name: "pricing.tsx", count: 1 } });
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
  });
  save({ workspaceId: "ws-2" });
  act(() => {
    clock += 10;
    noteFrameSignal("f2", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  assert.equal(toastText().length, 1, "only the other workspace's save toasts");
  assert.equal(
    frameFeedback("f1").updated,
    true,
    "the page action's frame counts and gets its dot",
  );

  // The window has ended: the next save of the app is told as before.
  clock += 6000;
  save({ own: { name: "App.tsx", count: 1 } });
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
  });
  await waitFor(() =>
    assert.ok(toastText().some((text) => /App\.tsx saved · 1 frame updated/u.test(text))),
  );
});

test("an earlier save window that picks up a page action's HMR marks the frame but stays quiet instead of stacking over Adopt's toast", async () => {
  stand("f1", null);
  stand("f2", null);
  render(
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive: true }}
    >
      <Feedback frames={[frame("f1")]} live={["f1"]} fit={() => undefined} />
      <Feedback workspaceId="ws-2" frames={[frame("f2")]} live={["f2"]} fit={() => undefined} />
      <Toaster />
    </AppCapabilitiesProvider>,
  );
  // Prior 2-file save (e.g. writing directions) lands before Adopt and has not updated /pricing yet.
  save({ own: { name: "pricing-v2.tsx", count: 2 } });
  // Within the prior save's 5 s window, Adopt starts and triggers HMR on /pricing.
  clock += 1000;
  notePageActionWrite("ws-1", ".", clock, clock + 5000);
  act(() => {
    clock += 50;
    noteFrameSignal("f1", "hmr", clock);
  });
  // Another workspace's save toasts on the same 600 ms timer, proving f1's toast window elapsed cleanly.
  save({ workspaceId: "ws-2" });
  act(() => {
    clock += 10;
    noteFrameSignal("f2", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 1 frame(?!s)/u));
  assert.equal(toastText().length, 1, "the earlier save must not toast over Adopt's toast");
  assert.equal(frameFeedback("f1").updated, true, "the frame still gets its updated dot");
});

test("Show fits exactly the counted frames", async () => {
  stand("f1", null);
  stand("f2", false);
  stand("f3", null);
  const fits = mount([frame("f1"), frame("f2"), frame("f3")]);
  save();
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
    noteFrameSignal("f3", "hmr", clock);
  });
  await waitFor(() => assert.ok(screen.getByRole("button", { name: "Show" })));
  fireEvent.click(screen.getByRole("button", { name: "Show" }));
  assert.deepEqual(fits, [["f1", "f3"]]);
});

test("without an own write the toast reads Updated 2 frames; several own files read 3 files saved · 2 frames updated", async () => {
  stand("f1", null);
  stand("f2", null);
  mount([frame("f1"), frame("f2")]);
  save();
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
    noteFrameSignal("f2", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /Updated 2 frames/u));
  clock += 6000;
  save({ own: { name: "Header.tsx", count: 3 } });
  act(() => {
    clock += 10;
    noteFrameSignal("f1", "hmr", clock);
    noteFrameSignal("f2", "hmr", clock);
  });
  await waitFor(() => assert.match(toastText()[0] ?? "", /3 files saved · 2 frames updated/u));
});

const watchOff = (workspaceId: string, appRoot: string, since: number) =>
  act(() =>
    emitBotTestNotification(DESIGN_APP_SAVE_WATCH_OFF_CHANNEL, { workspaceId, appRoot, since }),
  );
const offToasts = () => toastText().filter((text) => /Save updates are off/u.test(text));

/** The workspace's app statuses as main's status stream says them: `[appRoot, phase, since]`. */
function apps(...entries: Array<[string, DesignAppStatus["phase"], number]>): DesignAppsSnapshot {
  return {
    workspaceId: "ws-1",
    target: "single",
    apps: entries.map(([appRoot, phase, since], index) => ({
      workspaceId: "ws-1",
      appRoot,
      source: "started",
      frameworkLabel: "Vite",
      phase,
      since,
      revision: since + index,
    })),
    candidates: [],
    chosen: [],
  };
}
const statusIs = (snapshot: DesignAppsSnapshot) =>
  act(() => emitBotTestNotification("designApp:status", snapshot));

test("an app whose save watch stopped says once that save updates are off, naming the app in a monorepo; another workspace's says nothing (S312)", async () => {
  installBotTestIpc({
    "designApp:status:get": () => apps([".", "running", 1], ["apps/web", "running", 1]),
  });
  mount([frame("f1")]);
  watchOff("ws-2", ".", 1);
  watchOff("ws-1", ".", 1);
  await waitFor(() => assert.equal(offToasts().length, 1));
  assert.match(offToasts()[0]!, /Save updates are off for this app/u);
  assert.match(offToasts()[0]!, /Restart the app/u);
  watchOff("ws-1", "apps/web", 1);
  await waitFor(() =>
    assert.ok(offToasts().some((text) => /Save updates are off for apps\/web/u.test(text))),
  );
});

test("a canvas that opens after the watch stopped asks main and says it once; a remount or the same run's broadcast says nothing more, a new run does (S314)", async () => {
  let asked = 0;
  installBotTestIpc({
    "designApp:status:get": () => apps([".", "running", 7]),
    "designApp:saveWatchOff:get": () => {
      asked += 1;
      return [{ appRoot: ".", since: 7 }];
    },
  });
  mount([frame("f1")]);
  await waitFor(() => assert.equal(offToasts().length, 1));
  assert.equal(asked, 1);
  cleanup();
  mount([frame("f1")]);
  await waitFor(() => assert.equal(asked, 2));
  watchOff("ws-1", ".", 7);
  await pause(50);
  assert.equal(offToasts().length, 0, "already said for this run");
  statusIs(apps([".", "running", 8]));
  watchOff("ws-1", ".", 8);
  await waitFor(() => assert.equal(offToasts().length, 1));
});

/** A save-watch read that answers only when the test says so. */
function lateRead() {
  let answer: (value: unknown) => void = () => undefined;
  const reads = new Promise((resolve) => (answer = resolve));
  return { handler: () => reads, answer: (value: unknown) => act(async () => answer(value)) };
}

test("a read that snapshots run 100's notice but answers after the app restarted into run 200 says nothing; run 200's own notice still shows (S325)", async () => {
  const read = lateRead();
  installBotTestIpc({
    "designApp:status:get": () => apps([".", "running", 100]),
    "designApp:saveWatchOff:get": read.handler,
  });
  mount([frame("f1")]);
  await pause(20);
  statusIs(apps([".", "stopped", 150]));
  statusIs(apps([".", "running", 200]));
  await read.answer([{ appRoot: ".", since: 100 }]);
  await pause(50);
  assert.deepEqual(offToasts(), [], "save updates are back on in run 200");
  watchOff("ws-1", ".", 200);
  await waitFor(() => assert.equal(offToasts().length, 1));
});

test("a read that answers before the canvas has the app's status waits for it, and one that answers after the canvas closed says nothing (S325)", async () => {
  const read = lateRead();
  let status: (value: unknown) => void = () => undefined;
  installBotTestIpc({
    "designApp:status:get": () => new Promise((resolve) => (status = resolve)),
    "designApp:saveWatchOff:get": read.handler,
  });
  mount([frame("f1")]);
  await read.answer([{ appRoot: ".", since: 300 }]);
  await pause(50);
  assert.deepEqual(offToasts(), [], "not before the canvas knows run 300 is the one running");
  await act(async () => status(apps([".", "running", 300])));
  await waitFor(() => assert.equal(offToasts().length, 1));

  resetSaveWatchNoticesForTests();
  cleanup();
  const closed = lateRead();
  installBotTestIpc({
    "designApp:status:get": () => apps([".", "running", 300]),
    "designApp:saveWatchOff:get": closed.handler,
  });
  mount([frame("f1")]);
  await pause(20);
  cleanup();
  await closed.answer([{ appRoot: ".", since: 300 }]);
  render(<Toaster />);
  await pause(50);
  assert.deepEqual(offToasts(), []);
});

test("flag off: no listener, no toast, no expect-update", async () => {
  const posted = stand("f1", true);
  mount([frame("f1")], { designLive: false });
  noteFrameSignal("f1", "hmr", clock - 10);
  save();
  await pause(900);
  assert.deepEqual(posted, []);
  assert.deepEqual(toastText(), []);
  assert.equal(frameFeedback("f1").updated, false);
});

function Forget({ chatId, frames }: { chatId: string; frames: DesignFrame[] }) {
  useForgetRemovedFrames(chatId, frames);
  return null;
}

test("an app frame removed from the canvas forgets its error; another chat's canvas coming in forgets nothing (S181)", () => {
  const error = { origin: "page" as const, kind: "error" as const, message: "Boom", more: 0 };
  notePageError("app-a", error, 1);
  notePageError("app-b", error, 1);
  const view = render(<Forget chatId="chat-1" frames={[frame("app-a"), frame("app-b")]} />);
  view.rerender(<Forget chatId="chat-1" frames={[frame("app-b")]} />);
  assert.equal(frameFeedback("app-a").error, null);
  assert.equal(frameFeedback("app-b").error?.message, "Boom");
  view.rerender(<Forget chatId="chat-2" frames={[]} />);
  assert.equal(frameFeedback("app-b").error?.message, "Boom", "a chat switch keeps it");
  view.rerender(<Forget chatId="chat-1" frames={[frame("app-b")]} />);
  assert.equal(frameFeedback("app-b").error?.message, "Boom");
});

test("6a: a save broadcast marks a live component card updated and removing it forgets its feedback", () => {
  const componentCard: DesignFrame = {
    id: "comp-1",
    pageId: "p1",
    kind: "component",
    title: "Primary",
    x: 0,
    y: 0,
    w: 260,
    h: 140,
    appRoot: ".",
    componentFile: "src/components/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 260, height: 140 },
    scale: 1,
    createdBy: "person",
  };
  stand("comp-1", true);
  mount([componentCard]);
  noteFrameSignal("comp-1", "hmr", clock - 10);
  save();
  assert.equal(frameFeedback("comp-1").updated, true);

  const view = render(<Forget chatId="chat-1" frames={[componentCard]} />);
  view.rerender(<Forget chatId="chat-1" frames={[]} />);
  assert.equal(frameFeedback("comp-1").updated, false);
});
