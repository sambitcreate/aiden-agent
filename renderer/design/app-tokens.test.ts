// Token sets per live app frame (design mode v2 Phase 5a, S215, S228, S233,
// S264), with a fake frame probe answering the bridge's requests and a fake
// DESIGN.md API.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { DesignSystemReply } from "../lib/ipc";
import type { DesignFrame } from "../shared/design-canvas/schema";
import {
  clearFrameTokenCache,
  invalidateDesignSystemReads,
  useFrameTokenSet,
  type FrameTokenState,
  type TokenApi,
} from "./app-tokens";
import {
  deliverFrameEvent,
  deliverFrameReply,
  registerFrameProbe,
  type FrameProbe,
} from "./frame-probe";

const unregister: Array<() => void> = [];
afterEach(() => {
  cleanup();
  for (const stop of unregister.splice(0)) stop();
  clearFrameTokenCache();
});

const frame = (over: Partial<DesignFrame> = {}): DesignFrame => ({
  createdBy: "person",
  id: "app-1",
  pageId: "page-1",
  kind: "app",
  title: "Tokens",
  x: 0,
  y: 0,
  w: 320,
  h: 200,
  appRoot: "web",
  route: "/tokens",
  ...over,
});

const DESIGN_MD: DesignSystemReply = {
  status: "ok",
  appRoot: "web",
  path: "web/DESIGN.md",
  hash: "h1",
  tokens: [{ path: "spacing.md", kind: "dimension", value: "16px" }],
};

type Posted = { type: string; requestId?: string };
/** A probe whose page answers `tokens-read` with `vars(scheme)` and `scan` with a 13px padding and the scheme's text colour, unless held. */
function fakePage(
  options: {
    hold?: boolean;
    vars?: (dark: boolean) => Array<{ name: string; value: string }>;
  } = {},
) {
  const posted: Posted[] = [];
  const held: Array<() => void> = [];
  let dark = false;
  const vars =
    options.vars ??
    ((isDark: boolean) => [{ name: "--color-primary", value: isDark ? "#f5f5f5" : "#1b1c1e" }]);
  const probe: FrameProbe = {
    frameId: "app-1",
    kind: "app",
    pageKey: "p1",
    post(command) {
      const message = command as Posted & { dark?: boolean };
      posted.push(message);
      const key = probe.pageKey;
      const answer = () => {
        if (message.type === "tokens-read") {
          deliverFrameReply("app-1", key, {
            type: "tokens",
            requestId: message.requestId!,
            rootFontSize: 16,
            vars: vars(dark),
            truncated: false,
          });
        } else if (message.type === "scan") {
          const example = {
            selector: "div",
            tag: "div",
            text: "",
            rect: { x: 0, y: 0, w: 10, h: 10 },
          };
          deliverFrameReply("app-1", key, {
            type: "scanned",
            requestId: message.requestId!,
            groups: [
              { property: "padding", value: "13px", count: 5, examples: [example] },
              {
                property: "color",
                value: dark ? "#f5f5f5" : "#111111",
                count: 5,
                examples: [example],
              },
            ],
            elements: 5,
            truncated: false,
          });
        }
      };
      if (options.hold) held.push(answer);
      else queueMicrotask(answer);
    },
    pagePoint: () => null,
    screenRect: () => null,
  };
  unregister.push(registerFrameProbe(probe));
  return {
    probe,
    posted,
    count: (type: string) => posted.filter((entry) => entry.type === type).length,
    release: () => held.splice(0).forEach((answer) => answer()),
    setDark: (value: boolean) => {
      dark = value;
      deliverFrameEvent("app-1", { type: "scheme", dark: value });
    },
  };
}

function fakeApi(reply: DesignSystemReply = DESIGN_MD) {
  const calls: Array<[string, string | undefined]> = [];
  const api: TokenApi = {
    designSystem: async (chatId: string, appRoot?: string) => {
      calls.push([chatId, appRoot]);
      return reply;
    },
  };
  return { api, calls };
}

const ready = (state: FrameTokenState) => {
  assert.equal(state.status, "ready");
  return state as Extract<FrameTokenState, { status: "ready" }>;
};
const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

test("a live app frame reads DESIGN.md and tokens-read once, and builds the set", async () => {
  const page = fakePage();
  const { api, calls } = fakeApi();
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api,
    }),
  );
  assert.equal(result.current.status, "loading");
  await waitFor(() => assert.equal(result.current.status, "ready"));
  const state = ready(result.current);
  assert.deepEqual(calls, [["chat-1", "web"]]);
  assert.equal(page.count("tokens-read"), 1);
  assert.equal(page.count("scan"), 0, "no scan without withFrequency");
  assert.equal(state.set.scales.spacing.source, "design-md");
  assert.equal(state.set.scales.color.source, "css-vars");
  assert.equal(state.pageKey, "p1");
});

test("UI M2: a live component card frame also reads DESIGN.md and tokens-read for Tokens & Drift", async () => {
  const page = fakePage();
  const { api, calls } = fakeApi();
  const compFrame = frame({
    kind: "component",
    route: undefined,
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 240 },
    scale: 1,
  });
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: compFrame,
      enabled: true,
      live: true,
      withFrequency: false,
      api,
    }),
  );
  await waitFor(() => assert.equal(result.current.status, "ready"));
  const state = ready(result.current);
  assert.deepEqual(calls, [["chat-1", "web"]]);
  assert.equal(page.count("tokens-read"), 1);
  assert.equal(state.set.scales.spacing.source, "design-md");
  assert.equal(state.set.scales.color.source, "css-vars");
});

test("an hmr re-reads tokens 250 ms later; a ready re-reads at once; a scroll doesn't", async () => {
  const page = fakePage();
  const { api, calls } = fakeApi();
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api,
    }),
  );
  await waitFor(() => assert.equal(result.current.status, "ready"));
  deliverFrameEvent("app-1", { type: "scroll", x: 0, y: 40 });
  deliverFrameEvent("app-1", { type: "hmr" });
  assert.equal(page.count("tokens-read"), 1, "nothing at once for a scroll or an hmr");
  await act(async () => new Promise((resolve) => setTimeout(resolve, 300)));
  assert.equal(page.count("tokens-read"), 2, "the hmr's read, 250 ms later");
  page.probe.pageKey = "p2";
  deliverFrameEvent("app-1", { type: "ready", pageKey: "p2" });
  assert.equal(page.count("tokens-read"), 3, "a new page load reads at once");
  await waitFor(() => assert.equal(ready(result.current).pageKey, "p2"));
  assert.equal(calls.length, 1, "DESIGN.md is asked once per activation (S233)");
});

test("a scheme event re-reads the tokens, and light and dark sets are cached apart", async () => {
  const page = fakePage();
  const { api } = fakeApi();
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api,
    }),
  );
  await waitFor(() => assert.equal(result.current.status, "ready"));
  assert.equal(ready(result.current).scheme, "light");
  act(() => page.setDark(true));
  await waitFor(() => assert.equal(ready(result.current).scheme, "dark"));
  assert.deepEqual(ready(result.current).vars, [{ name: "--color-primary", value: "#f5f5f5" }]);
  assert.equal(page.count("tokens-read"), 2);
  // Back to light: the cached light set shows at once, before the page answers again.
  act(() => page.setDark(false));
  assert.equal(ready(result.current).scheme, "light");
  assert.deepEqual(ready(result.current).vars, [{ name: "--color-primary", value: "#1b1c1e" }]);
  assert.equal(page.count("tokens-read"), 3, "and it reads again");
});

test("a reply for an older page key is dropped", async () => {
  const page = fakePage({ hold: true });
  const { api } = fakeApi();
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api,
    }),
  );
  await flush();
  // The page loaded again while the read was out, with no ready seen yet.
  page.probe.pageKey = "p2";
  page.release();
  await flush();
  assert.equal(result.current.status, "loading", "p1's answer isn't p2's set");
});

test("withFrequency adds one lazy scan per page key and scheme", async () => {
  const page = fakePage({ vars: () => [] });
  const { api } = fakeApi({ status: "missing", appRoot: "web" });
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: true,
      api,
    }),
  );
  await waitFor(() => assert.equal(result.current.status, "ready"));
  assert.equal(ready(result.current).set.scales.spacing.source, "frequency");
  assert.deepEqual(
    ready(result.current).set.scales.color.tokens.map((token) => token.hex),
    ["#111111"],
  );
  assert.equal(page.count("scan"), 1);
  // Dark mode draws other colours: its frequency scale comes from a dark scan, not the light one.
  act(() => page.setDark(true));
  await waitFor(() =>
    assert.deepEqual(
      ready(result.current).set.scales.color.tokens.map((token) => token.hex),
      ["#f5f5f5"],
    ),
  );
  assert.equal(ready(result.current).scheme, "dark");
  assert.equal(page.count("scan"), 2);
  act(() => page.setDark(false));
  await waitFor(() => assert.equal(ready(result.current).scheme, "light"));
  await flush();
  assert.deepEqual(
    ready(result.current).set.scales.color.tokens.map((token) => token.hex),
    ["#111111"],
  );
  assert.equal(page.count("scan"), 2, "the same page load and scheme isn't scanned twice");
  page.probe.pageKey = "p2";
  deliverFrameEvent("app-1", { type: "ready", pageKey: "p2" });
  await waitFor(() => assert.equal(ready(result.current).pageKey, "p2"));
  assert.equal(page.count("scan"), 3, "a new page load is");
});

test("a frame that isn't live or isn't an app frame is unavailable and asks nothing", async () => {
  const page = fakePage();
  const { api, calls } = fakeApi();
  for (const input of [
    { frame: frame(), live: false },
    { frame: frame({ kind: "file", path: "page.html", appRoot: undefined }), live: true },
    { frame: undefined, live: true },
  ]) {
    const { result, unmount } = renderHook(() =>
      useFrameTokenSet({ chatId: "chat-1", enabled: true, withFrequency: true, api, ...input }),
    );
    await flush();
    assert.equal(result.current.status, "unavailable");
    unmount();
  }
  assert.deepEqual(calls, []);
  assert.deepEqual(page.posted, []);
});

test("a DESIGN.md that isn't ok still builds a set from CSS variables", async () => {
  fakePage({ vars: () => [{ name: "--spacing-md", value: "16px" }] });
  const { api } = fakeApi({
    status: "invalid",
    appRoot: "web",
    path: "web/DESIGN.md",
    tokens: [{ path: "spacing.md", kind: "dimension", value: "12px" }],
  });
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api,
    }),
  );
  await waitFor(() => assert.equal(result.current.status, "ready"));
  const spacing = ready(result.current).set.scales.spacing;
  assert.equal(spacing.source, "css-vars");
  assert.deepEqual(
    spacing.tokens.map((token) => token.name),
    ["--spacing-md"],
  );
});

test("flag off: unavailable, nothing asked", async () => {
  const page = fakePage();
  const { api, calls } = fakeApi();
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: false,
      live: true,
      withFrequency: true,
      api,
    }),
  );
  await flush();
  assert.equal(result.current.status, "unavailable");
  assert.deepEqual(calls, []);
  assert.deepEqual(page.posted, []);
});

test("a tokens-read timeout leaves the DESIGN.md set and no CSS-variable scale", async () => {
  fakePage();
  const { api } = fakeApi();
  // The page never answers: the probe's timeout resolves null.
  const request = (async () => null) as never;
  const { result } = renderHook(() =>
    useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api,
      request,
    }),
  );
  await waitFor(() => assert.equal(result.current.status, "ready"));
  const state = ready(result.current);
  assert.equal(state.vars, undefined);
  assert.equal(state.set.scales.spacing.source, "design-md");
  assert.equal(state.set.scales.color.source, "none");
});

/** A DESIGN.md API whose answers come from `replies` in turn (the last one repeats). */
function sequencedApi(replies: DesignSystemReply[]) {
  const calls: Array<[string, string | undefined]> = [];
  const api: TokenApi = {
    designSystem: async (chatId: string, appRoot?: string) => {
      calls.push([chatId, appRoot]);
      return replies[Math.min(calls.length - 1, replies.length - 1)]!;
    },
  };
  return { api, calls };
}

test("after invalidateDesignSystemReads(appRoot), a mounted useFrameTokenSet for that root asks designSystem again and its set carries the new tokens; one for another root asks nothing", async () => {
  fakePage();
  const saved: DesignSystemReply = {
    ...DESIGN_MD,
    hash: "h2",
    tokens: [{ path: "spacing.md", kind: "dimension", value: "24px" }],
  };
  const web = sequencedApi([DESIGN_MD, saved]);
  const other = sequencedApi([{ ...DESIGN_MD, appRoot: "admin" }]);
  const { result } = renderHook(() => ({
    web: useFrameTokenSet({
      chatId: "chat-1",
      frame: frame(),
      enabled: true,
      live: true,
      withFrequency: false,
      api: web.api,
    }),
    admin: useFrameTokenSet({
      chatId: "chat-1",
      frame: frame({ appRoot: "admin" }),
      enabled: true,
      live: true,
      withFrequency: false,
      api: other.api,
    }),
  }));
  await waitFor(() => assert.equal(result.current.web.status, "ready"));
  await waitFor(() => assert.equal(result.current.admin.status, "ready"));
  assert.deepEqual(
    ready(result.current.web).set.scales.spacing.tokens.map((token) => token.px),
    [16],
  );
  act(() => invalidateDesignSystemReads("web"));
  await waitFor(() =>
    assert.equal((ready(result.current.web).designMd as { hash?: string }).hash, "h2"),
  );
  assert.deepEqual(
    ready(result.current.web).set.scales.spacing.tokens.map((token) => token.px),
    [24],
  );
  assert.equal(web.calls.length, 2, "web asked DESIGN.md again");
  assert.equal(other.calls.length, 1, "admin asked nothing");
});

test("a cached ready set for that root isn't served after the invalidation, including one whose reply was unavailable", async () => {
  for (const first of [DESIGN_MD, { error: "unavailable" } as DesignSystemReply]) {
    clearFrameTokenCache();
    const page = fakePage({ hold: true });
    const { api } = sequencedApi([first]);
    const mount = () =>
      renderHook(() =>
        useFrameTokenSet({
          chatId: "chat-1",
          frame: frame(),
          enabled: true,
          live: true,
          withFrequency: false,
          api,
        }),
      );
    const before = mount();
    await flush();
    page.release();
    await waitFor(() => assert.equal(before.result.current.status, "ready"));
    before.unmount();
    // The control: the cached set shows at once on a remount.
    const cached = mount();
    assert.equal(cached.result.current.status, "ready", "cached before the invalidation");
    cached.unmount();
    invalidateDesignSystemReads("web");
    const after = mount();
    assert.equal(
      after.result.current.status,
      "loading",
      `${"error" in first ? "an unavailable" : "an ok"} reply's set isn't served`,
    );
    after.unmount();
    unregister.splice(0).forEach((stop) => stop());
  }
});
