// A Styles frame's reads and its DESIGN.md watch (design mode v2 Phase 5b,
// S238), through the real IPC helpers on the fake preload bridge: main's
// `designCanvas:designSystem` and `designCanvas:stylesWatch` answers are
// fakes, and `designCanvas:designSystemChanged` broadcasts are pushed by hand.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { DesignSystemReply } from "../lib/ipc";
import type { DesignFrame } from "../shared/design-canvas/schema";
import { stylesFrameRoots, useDesignSystemRead, useStylesWatch } from "./styles-frame-data";

afterEach(() => cleanup());

const CHANGED = "designCanvas:designSystemChanged";
const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

const okReply = (hash: string): DesignSystemReply => ({
  status: "ok",
  appRoot: "web",
  path: "web/DESIGN.md",
  hash,
  tokens: [],
});

/** `designSystem` answers `okReply("h<n>")` for its n-th call, unless the test holds the answers. */
function designSystemApi(options: { hold?: boolean } = {}) {
  let count = 0;
  const held: Array<() => void> = [];
  const handler = () => {
    count += 1;
    const reply = okReply(`h${count}`);
    if (!options.hold) return reply;
    return new Promise<DesignSystemReply>((resolve) => held.push(() => resolve(reply)));
  };
  return { handler, held, count: () => count };
}

const reads = (calls: BotTestIpcCall[]) =>
  calls.filter((call) => call.channel === "designCanvas:designSystem");
const watches = (calls: BotTestIpcCall[]) =>
  calls
    .filter((call) => call.channel === "designCanvas:stylesWatch")
    .map((call) => ({
      chatId: call.args[0],
      ...(call.args[1] as { seq: number; appRoots: string[] }),
    }));
const hashOf = (state: ReturnType<typeof useDesignSystemRead>) =>
  state.status === "ready" && "hash" in state.reply ? state.reply.hash : state.status;

test("a mounted frame reads once and shows the reply", async () => {
  const api = designSystemApi();
  const calls = installBotTestIpc({ "designCanvas:designSystem": api.handler });
  const { result } = renderHook(() => useDesignSystemRead("chat-1", "ws-1", "web", true));
  assert.equal(result.current.status, "loading");
  await waitFor(() => assert.equal(hashOf(result.current), "h1"));
  await flush();
  assert.deepEqual(
    reads(calls).map((call) => call.args),
    [[{ chatId: "chat-1", appRoot: "web" }]],
  );
});

test("a designSystemChanged for its workspace and app root reads again; one for another workspace doesn't", async () => {
  const api = designSystemApi();
  const calls = installBotTestIpc({ "designCanvas:designSystem": api.handler });
  const { result } = renderHook(() => useDesignSystemRead("chat-1", "ws-1", "web", true));
  await waitFor(() => assert.equal(hashOf(result.current), "h1"));
  act(() => emitBotTestNotification(CHANGED, { workspaceId: "ws-2", appRoot: "web" }));
  act(() => emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "admin" }));
  act(() => emitBotTestNotification(CHANGED, { appRoot: "web" }));
  await flush();
  assert.equal(
    reads(calls).length,
    1,
    "another workspace's, another app's and a malformed broadcast read nothing",
  );
  assert.equal(hashOf(result.current), "h1");
  act(() => emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "web" }));
  await waitFor(() => assert.equal(hashOf(result.current), "h2"));
  assert.equal(reads(calls).length, 2);
});

test("a watchFailed broadcast marks that app root failed and reads again", async () => {
  const api = designSystemApi();
  const calls = installBotTestIpc({
    "designCanvas:designSystem": api.handler,
    "designCanvas:stylesWatch": () => ({ failed: [] }),
  });
  const { result } = renderHook(() => ({
    read: useDesignSystemRead("chat-1", "ws-1", "web", true),
    watch: useStylesWatch("chat-1", "ws-1", ["web", "docs"], true),
  }));
  await waitFor(() => assert.equal(hashOf(result.current.read), "h1"));
  await flush();
  assert.deepEqual([...result.current.watch.failed], []);
  act(() =>
    emitBotTestNotification(CHANGED, { workspaceId: "ws-2", appRoot: "web", watchFailed: true }),
  );
  await flush();
  assert.deepEqual(
    [...result.current.watch.failed],
    [],
    "another workspace's failure isn't this canvas's",
  );
  act(() =>
    emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "web", watchFailed: true }),
  );
  await waitFor(() => assert.equal(hashOf(result.current.read), "h2"));
  assert.deepEqual([...result.current.watch.failed], ["web"]);
  assert.equal(reads(calls).length, 2);
  // A new list (a reopened canvas) tries again, and its answer says what failed.
  const { result: again } = renderHook(() => useStylesWatch("chat-1", "ws-1", ["web"], true));
  await waitFor(() => assert.equal(watches(calls).length, 2));
  await flush();
  assert.deepEqual([...again.current.failed], []);
});

test("a reply for an older read is dropped when a newer one started", async () => {
  const api = designSystemApi({ hold: true });
  installBotTestIpc({ "designCanvas:designSystem": api.handler });
  const { result } = renderHook(() => useDesignSystemRead("chat-1", "ws-1", "web", true));
  await waitFor(() => assert.equal(api.held.length, 1));
  act(() => emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "web" }));
  await waitFor(() => assert.equal(api.held.length, 2));
  const [first, second] = api.held;
  await act(async () => second!());
  await waitFor(() => assert.equal(hashOf(result.current), "h2"));
  await act(async () => first!());
  await flush();
  assert.equal(hashOf(result.current), "h2", "the older read's h1 never lands over h2");
});

test("a read that lands after the frame moved to another app root or unmounted is dropped", async () => {
  const api = designSystemApi({ hold: true });
  installBotTestIpc({ "designCanvas:designSystem": api.handler });
  const { result, rerender, unmount } = renderHook(
    ({ appRoot }) => useDesignSystemRead("chat-1", "ws-1", appRoot, true),
    {
      initialProps: { appRoot: "web" },
    },
  );
  await waitFor(() => assert.equal(api.held.length, 1));
  rerender({ appRoot: "admin" });
  await waitFor(() => assert.equal(api.held.length, 2));
  await act(async () => api.held[0]!());
  await flush();
  assert.equal(result.current.status, "loading", "web's answer isn't admin's");
  unmount();
  await act(async () => api.held[1]!());
  await flush();
});

test("an unavailable answer or a failed read is unavailable", async () => {
  installBotTestIpc({ "designCanvas:designSystem": () => ({ error: "unavailable" }) });
  const { result } = renderHook(() => useDesignSystemRead("chat-1", "ws-1", "web", true));
  await waitFor(() => assert.equal(result.current.status, "unavailable"));
  installBotTestIpc({
    "designCanvas:designSystem": () => {
      throw new Error("gone");
    },
  });
  const { result: failed } = renderHook(() => useDesignSystemRead("chat-1", "ws-1", "web", true));
  await waitFor(() => assert.equal(failed.current.status, "unavailable"));
});

const styles = (id: string, appRoot: string, over: Partial<DesignFrame> = {}): DesignFrame =>
  ({
    id,
    kind: "styles",
    title: appRoot,
    x: 0,
    y: 0,
    w: 960,
    h: 720,
    pageId: "page-1",
    appRoot,
    createdBy: "person",
    ...over,
  }) as DesignFrame;

test("the watch list is the app roots of the shown page's styles frames, sent with a growing seq, and [] when the canvas hides", async () => {
  const frames: DesignFrame[] = [
    styles("s1", "web"),
    { ...styles("a1", "admin"), kind: "app", route: "/" } as DesignFrame,
    styles("s2", "docs"),
    styles("s3", "admin", { pageId: "page-2" }),
    styles("s4", "hidden-app", { hidden: true }),
  ];
  assert.deepEqual(stylesFrameRoots(frames, "page-1"), ["web", "docs"]);
  assert.deepEqual(stylesFrameRoots(frames, "page-2"), ["admin"]);
  assert.deepEqual(stylesFrameRoots(frames, "page-3"), []);

  const calls = installBotTestIpc({ "designCanvas:stylesWatch": () => ({ failed: [] }) });
  const { rerender, unmount } = renderHook(
    ({ roots, shown }) => useStylesWatch("chat-1", "ws-1", roots, shown),
    {
      initialProps: { roots: stylesFrameRoots(frames, "page-1"), shown: true },
    },
  );
  await flush();
  // The same roots in a new array send nothing new.
  rerender({ roots: ["web", "docs"], shown: true });
  await flush();
  rerender({ roots: stylesFrameRoots(frames, "page-2"), shown: true });
  await flush();
  rerender({ roots: ["admin"], shown: false });
  await flush();
  rerender({ roots: ["admin"], shown: true });
  await flush();
  unmount();
  await flush();
  const sent = watches(calls);
  assert.deepEqual(
    sent.map((call) => [call.chatId, call.appRoots]),
    [
      ["chat-1", ["web", "docs"]],
      ["chat-1", ["admin"]],
      ["chat-1", []],
      ["chat-1", ["admin"]],
      ["chat-1", []],
    ],
  );
  for (let index = 1; index < sent.length; index += 1)
    assert.ok(sent[index]!.seq > sent[index - 1]!.seq, `seq grows at ${index}`);
  // A canvas mounted later for the same chat keeps growing the seq, so main never ignores it.
  renderHook(() => useStylesWatch("chat-1", "ws-1", ["web"], true));
  await flush();
  const later = watches(calls);
  assert.ok(later[later.length - 1]!.seq > sent[sent.length - 1]!.seq);
});

test("main's failed roots are shown, an unavailable or failed call marks every root, and a late answer for an older list is dropped", async () => {
  const answers: Array<(value: unknown) => void> = [];
  installBotTestIpc({
    "designCanvas:stylesWatch": () => new Promise((resolve) => answers.push(resolve)),
  });
  const { result, rerender } = renderHook(
    ({ roots }) => useStylesWatch("chat-1", "ws-1", roots, true),
    {
      initialProps: { roots: ["web", "docs"] },
    },
  );
  await waitFor(() => assert.equal(answers.length, 1));
  rerender({ roots: ["web", "docs", "admin"] });
  await waitFor(() => assert.equal(answers.length, 2));
  await act(async () => answers[1]!({ failed: ["admin", "not-in-the-list"] }));
  await waitFor(() => assert.deepEqual([...result.current.failed], ["admin"]));
  await act(async () => answers[0]!({ failed: ["web", "docs"] }));
  await flush();
  assert.deepEqual([...result.current.failed], ["admin"], "the older list's answer is dropped");

  rerender({ roots: ["web"] });
  await waitFor(() => assert.equal(answers.length, 3));
  await act(async () => answers[2]!({ error: "unavailable" }));
  await waitFor(() => assert.deepEqual([...result.current.failed], ["web"]));

  installBotTestIpc({
    "designCanvas:stylesWatch": () => {
      throw new Error("gone");
    },
  });
  const { result: failed } = renderHook(() =>
    useStylesWatch("chat-1", "ws-1", ["web", "docs"], true),
  );
  await waitFor(() => assert.deepEqual([...failed.current.failed], ["web", "docs"]));
});

test("a canvas hidden and shown again on the same roots shows no old failure while the new watch's answer is out", async () => {
  const answers: Array<(value: unknown) => void> = [];
  installBotTestIpc({
    "designCanvas:stylesWatch": () => new Promise((resolve) => answers.push(resolve)),
  });
  const { result, rerender } = renderHook(
    ({ shown }) => useStylesWatch("chat-1", "ws-1", ["web"], shown),
    {
      initialProps: { shown: true },
    },
  );
  await waitFor(() => assert.equal(answers.length, 1));
  await act(async () => answers[0]!({ failed: ["web"] }));
  await waitFor(() => assert.deepEqual([...result.current.failed], ["web"]));
  // Hiding sends [].
  rerender({ shown: false });
  await waitFor(() => assert.equal(answers.length, 2));
  await act(async () => answers[1]!({ failed: [] }));
  assert.deepEqual([...result.current.failed], []);
  rerender({ shown: true });
  await waitFor(() => assert.equal(answers.length, 3));
  assert.deepEqual([...result.current.failed], [], "the earlier failure isn't shown again");
  await act(async () => answers[2]!({ failed: [] }));
  await flush();
  assert.deepEqual([...result.current.failed], []);
});

test("a failure broadcast while a newer list is out still shows once that list's answer lands", async () => {
  const answers: Array<(value: unknown) => void> = [];
  installBotTestIpc({
    "designCanvas:stylesWatch": () => new Promise((resolve) => answers.push(resolve)),
  });
  const { result } = renderHook(() => useStylesWatch("chat-1", "ws-1", ["web"], true));
  await waitFor(() => assert.equal(answers.length, 1));
  act(() =>
    emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "web", watchFailed: true }),
  );
  await act(async () => answers[0]!({ failed: [] }));
  await flush();
  assert.deepEqual([...result.current.failed], ["web"]);
});

test("flag off: nothing is read or watched", async () => {
  const calls = installBotTestIpc({
    "designCanvas:designSystem": () => okReply("h1"),
    "designCanvas:stylesWatch": () => ({ failed: [] }),
  });
  const { result, unmount } = renderHook(() => ({
    read: useDesignSystemRead("chat-1", "ws-1", "web", false),
    watch: useStylesWatch("chat-1", "ws-1", ["web"], false),
  }));
  await flush();
  act(() => emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "web" }));
  act(() =>
    emitBotTestNotification(CHANGED, { workspaceId: "ws-1", appRoot: "web", watchFailed: true }),
  );
  await flush();
  assert.equal(result.current.read.status, "unavailable");
  assert.deepEqual([...result.current.watch.failed], []);
  unmount();
  await flush();
  assert.deepEqual(
    calls.map((call) => call.channel),
    [],
  );
});

test("6b (M6): incrementing refreshTrigger re-reads DESIGN.md in place without dropping the current reply", async () => {
  const api = designSystemApi({ hold: true });
  const calls = installBotTestIpc({ "designCanvas:designSystem": api.handler });
  const { result, rerender } = renderHook(
    ({ trigger }) => useDesignSystemRead("chat-1", "ws-1", "web", true, trigger),
    {
      initialProps: { trigger: 0 },
    },
  );
  await waitFor(() => assert.equal(api.held.length, 1));
  await act(async () => api.held[0]!());
  await waitFor(() => assert.equal(hashOf(result.current), "h1"));

  rerender({ trigger: 1 });
  await waitFor(() => assert.equal(api.held.length, 2));
  assert.equal(
    hashOf(result.current),
    "h1",
    "keeps previous reply visible while refresh is in flight",
  );
  assert.equal(reads(calls).length, 2);

  await act(async () => api.held[1]!());
  await waitFor(() => assert.equal(hashOf(result.current), "h2"));
});
