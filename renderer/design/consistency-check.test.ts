// Running a consistency check (design mode v2 Phase 5a, S224, S227, N2), with
// a fake bridge request and a fake DESIGN.md API.
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import type { DesignSystemReply } from "../lib/ipc";
import type { SkippedReason } from "../shared/design-canvas/consistency";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import {
  clearConsistencyResults,
  consistencyResultsFor,
  consistencyTicket,
  invalidateConsistencyChecks,
  noteConsistencyWorkspace,
  resetConsistencyForTests,
  runConsistencyCheck,
  type ConsistencyApi,
} from "./consistency-check";

afterEach(() => resetConsistencyForTests());

const app = (id: string, over: Partial<DesignFrame> = {}): DesignFrame =>
  ({
    id,
    kind: "app",
    title: id,
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 320,
    h: 200,
    createdBy: "person",
    appRoot: "web",
    route: `/${id}`,
    ...over,
  }) as DesignFrame;
const canvas = (...frames: DesignFrame[]): DesignCanvas => ({
  ...emptyDesignCanvas(),
  revision: 1,
  frames,
});

const DESIGN_MD: DesignSystemReply = {
  status: "ok",
  appRoot: "web",
  path: "web/DESIGN.md",
  hash: "h1",
  tokens: [
    { path: "colors.primary", kind: "color", value: "#1A1C1E" },
    { path: "spacing.md", kind: "dimension", value: "16px" },
  ],
};

function fakeApi(reply: DesignSystemReply = DESIGN_MD) {
  const designCalls: string[] = [];
  const checked: number[] = [];
  const api: ConsistencyApi = {
    designSystem: async (_chatId, appRoot) => {
      designCalls.push(appRoot ?? "");
      return reply;
    },
    driftChecked: async (_chatId, count) => {
      checked.push(count);
    },
  };
  return { api, designCalls, checked };
}

type Command = { type: string; requestId: string };
const example = (over: Record<string, unknown> = {}) => ({
  selector: ".odd",
  tag: "div",
  text: "Odd",
  rect: { x: 0, y: 0, w: 10, h: 10 },
  ...over,
});
/** A page for each frame: tokens-read answers `--color-primary: #1b1c1e`, scan one 13px padding group, after `delay` ms. */
function fakeRequest(
  options: {
    delay?: number;
    silent?: ReadonlySet<string>;
    groups?: unknown[] | ((frameId: string) => unknown[]);
    vars?: (frameId: string) => Array<{ name: string; value: string }>;
  } = {},
) {
  const asked: Array<{ frameId: string; type: string }> = [];
  let inFlight = 0;
  let most = 0;
  const request = (async (frameId: string, command: Command) => {
    asked.push({ frameId, type: command.type });
    if (options.silent?.has(frameId)) return null;
    const scan = command.type === "scan";
    if (scan) inFlight += 1;
    most = Math.max(most, inFlight);
    await new Promise((resolve) => setTimeout(resolve, options.delay ?? 1));
    if (scan) inFlight -= 1;
    if (command.type === "tokens-read") {
      const vars = options.vars
        ? options.vars(frameId)
        : [{ name: "--color-primary", value: "#1b1c1e" }];
      return {
        type: "tokens",
        requestId: command.requestId,
        rootFontSize: 16,
        vars,
        truncated: false,
      };
    }
    return {
      type: "scanned",
      requestId: command.requestId,
      groups: (typeof options.groups === "function" ? options.groups(frameId) : options.groups) ?? [
        { property: "padding", value: "13px", count: 2, examples: [example()] },
      ],
      elements: 4,
      truncated: false,
    };
  }) as never;
  return {
    request,
    asked,
    most: () => most,
    scans: () => asked.filter((entry) => entry.type === "scan").map((entry) => entry.frameId),
  };
}

const live =
  (reason: SkippedReason | null = null) =>
  () =>
    reason;

test("a page check scans only live app frames, at most 4 at a time and 12 in all, and lists the rest with reasons", async () => {
  const frames = Array.from({ length: 15 }, (_, index) =>
    app(`a${String(index).padStart(2, "0")}`, { y: index * 10 }),
  );
  const zoomed = app("zoomed", { y: 500 });
  const doc = canvas(
    ...frames,
    zoomed,
    app("hidden", { hidden: true }),
    app("other-page", { pageId: "page-2" }),
    {
      id: "file-1",
      kind: "file",
      title: "Hero",
      pageId: "page-1",
      x: 0,
      y: 0,
      w: 10,
      h: 10,
      createdBy: "person",
      path: "hero.html",
    } as DesignFrame,
  );
  const { api, designCalls } = fakeApi();
  const fake = fakeRequest({ delay: 5 });
  const ticket = consistencyTicket("chat-1", "workspace-1", "page-1");
  const results = await runConsistencyCheck({
    ticket,
    doc,
    frameIds: "page",
    skippedReason: (frame) => (frame.id === "zoomed" ? "zoomed-out" : null),
    api,
    request: fake.request,
  });
  assert.ok(results);
  assert.deepEqual(
    fake.scans(),
    frames.slice(0, 12).map((frame) => frame.id),
    "12 frames, in reading order",
  );
  assert.equal(fake.most(), 4, "at most 4 frames scanned at a time");
  assert.equal(results.checked, 12);
  assert.deepEqual(
    results.skipped.map((entry) => [entry.frameId, entry.reason]),
    [
      ["a12", "over-limit"],
      ["a13", "over-limit"],
      ["a14", "over-limit"],
      ["zoomed", "zoomed-out"],
    ],
  );
  assert.deepEqual(designCalls, ["web"], "DESIGN.md once per app root");
  assert.equal(consistencyResultsFor("chat-1", "page-1"), results);
});

test("a check overtaken by a newer check, a page change, a workspace change or design mode off resolves null and reports nothing", async () => {
  for (const makeStale of [
    () => consistencyTicket("chat-1", "workspace-1", "page-1"),
    () => invalidateConsistencyChecks("chat-1"),
    () => clearConsistencyResults("chat-1"),
  ]) {
    resetConsistencyForTests();
    const { api, checked } = fakeApi();
    const ticket = consistencyTicket("chat-1", "workspace-1", "page-1");
    const run = runConsistencyCheck({
      ticket,
      doc: canvas(app("a")),
      frameIds: "page",
      skippedReason: live(),
      api,
      request: fakeRequest({ delay: 5 }).request,
      person: true,
    });
    await new Promise((resolve) => setTimeout(resolve, 1));
    makeStale();
    assert.equal(await run, null);
    await new Promise((resolve) => setTimeout(resolve, 5));
    assert.deepEqual(checked, [], "no event");
    assert.equal(consistencyResultsFor("chat-1", "page-1"), null, "no results");
  }
});

test("the ticket is taken before the first await", async () => {
  const { api, checked } = fakeApi();
  const ticket = consistencyTicket("chat-1", "workspace-1", "page-1");
  const run = runConsistencyCheck({
    ticket,
    doc: canvas(app("a")),
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fakeRequest().request,
    person: true,
  });
  // Synchronously after the call: a page change the same moment.
  invalidateConsistencyChecks("chat-1");
  assert.equal(await run, null);
  assert.deepEqual(checked, []);
});

test("a completed person check calls driftChecked once with the count; one Aiden or the inspector started doesn't", async () => {
  const { api, checked } = fakeApi();
  const doc = canvas(app("a"), app("b", { x: 400 }));
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "w", "page-1"),
    doc,
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fakeRequest().request,
    person: true,
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(results);
  // One off-scale group (13px padding from both frames, merged) and one drift (#1A1C1E against #1b1c1e).
  assert.equal(results.groups.length, 1);
  assert.equal(results.groups[0]?.count, 4);
  assert.deepEqual(
    results.drifts.map((drift) => [drift.token, drift.cssVar, drift.designMdPath]),
    [["colors.primary", "--color-primary", "web/DESIGN.md"]],
  );
  assert.deepEqual(checked, [2]);
  await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "w", "page-1"),
    doc,
    frameIds: ["a"],
    skippedReason: live(),
    api,
    request: fakeRequest().request,
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(checked, [2], "not a person's check");
});

test("a frame that doesn't answer scan within 3 s is listed as no reply", async () => {
  const { api } = fakeApi();
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "w", "page-1"),
    doc: canvas(app("a"), app("quiet", { x: 400 })),
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fakeRequest({ silent: new Set(["quiet"]) }).request,
  });
  assert.ok(results);
  assert.equal(results.checked, 1);
  assert.deepEqual(results.skipped, [{ frameId: "quiet", title: "quiet", reason: "no-reply" }]);
});

test("frames, app roots and routes come from the document even when the page reports others", async () => {
  const { api } = fakeApi();
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "w", "page-1"),
    doc: canvas(app("a", { route: "/pricing" })),
    frameIds: ["a"],
    skippedReason: live(),
    api,
    request: fakeRequest({
      groups: [
        {
          property: "padding",
          value: "13px",
          count: 1,
          examples: [example({ frameId: "other", route: "/admin", appRoot: "../secret" })],
        },
      ],
    }).request,
  });
  assert.ok(results);
  const [group] = results.groups;
  assert.equal(group?.appRoot, "web");
  assert.deepEqual(
    group?.examples.map((entry) => [entry.frameId, entry.route]),
    [["a", "/pricing"]],
  );
});

const NO_DESIGN_MD: DesignSystemReply = { error: "unavailable" };

test("a frame whose page has no CSS variables doesn't hide another frame's: the variables still make the scale", async () => {
  const doc = canvas(app("home", { y: 0 }), app("tokens", { y: 400 }));
  const { api } = fakeApi(NO_DESIGN_MD);
  const fake = fakeRequest({
    vars: (frameId) => (frameId === "tokens" ? [{ name: "--spacing-md", value: "16px" }] : []),
    groups: [{ property: "padding", value: "13px", count: 3, examples: [example()] }],
  });
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "workspace-1", "page-1"),
    doc,
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fake.request,
  });
  assert.ok(results);
  const padding = results.groups.find(
    (group) => group.property === "padding" && group.value === "13px",
  );
  assert.ok(
    padding,
    "13px is off the variables' spacing scale, not on a frequency scale built from itself",
  );
  assert.equal(padding.source, "css-vars");
  assert.equal(padding.nearest?.name, "--spacing-md");
  assert.equal(padding.count, 6, "home, with no variables of its own, borrows the same app's");
});

test("a light and a dark frame of one app are each judged against their own scheme's variables", async () => {
  const doc = canvas(
    app("light", { y: 0 }),
    app("dark", { y: 400, colorScheme: "dark" } as Partial<DesignFrame>),
  );
  const { api } = fakeApi(NO_DESIGN_MD);
  const ink = (frameId: string) => (frameId === "dark" ? "#f5f5f5" : "#1b1c1e");
  const fake = fakeRequest({
    vars: (frameId) => [{ name: "--color-primary", value: ink(frameId) }],
    groups: (frameId) => [
      { property: "color", value: ink(frameId), count: 4, examples: [example()] },
    ],
  });
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "workspace-1", "page-1"),
    doc,
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fake.request,
  });
  assert.ok(results);
  assert.deepEqual(results.groups, [], "each frame's text is its own scheme's --color-primary");
});

test("a route whose page has no variables doesn't count DESIGN.md's tokens as unused when another route uses them", async () => {
  const doc = canvas(app("home", { y: 0 }), app("tokens", { y: 400 }));
  const { api } = fakeApi();
  const fake = fakeRequest({
    vars: (frameId) =>
      frameId === "tokens"
        ? [
            { name: "--color-primary", value: "#1a1c1e" },
            { name: "--spacing-md", value: "16px" },
          ]
        : [],
  });
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "workspace-1", "page-1"),
    doc,
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fake.request,
  });
  assert.ok(results);
  assert.equal(results.notAsVariables, 0, "both tokens are variables on /tokens");
  assert.deepEqual(results.drifts, []);
});

test("5a (S282): tokens used as variables on different routes are all used; only a token no route defines counts as not a variable", async () => {
  const doc = canvas(app("home", { y: 0 }), app("tokens", { y: 400 }));
  const reply: DesignSystemReply = {
    ...DESIGN_MD,
    tokens: [
      ...(DESIGN_MD as { tokens: unknown[] }).tokens,
      { path: "colors.secondary", kind: "color", value: "#6C7278" },
    ],
  } as DesignSystemReply;
  const { api } = fakeApi(reply);
  const fake = fakeRequest({
    vars: (frameId) =>
      frameId === "home"
        ? [{ name: "--color-primary", value: "#1a1c1e" }]
        : [{ name: "--spacing-md", value: "16px" }],
  });
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "workspace-1", "page-1"),
    doc,
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fake.request,
  });
  assert.ok(results);
  assert.equal(
    results.notAsVariables,
    1,
    "colors.primary is a variable on home and spacing.md on tokens; only colors.secondary is on neither",
  );
});

test("results belong to the workspace they were checked in: another workspace's page of the same id never shows them, and a move forgets them", async () => {
  const { api } = fakeApi();
  const fake = fakeRequest();
  noteConsistencyWorkspace("chat-1", "workspace-1");
  const results = await runConsistencyCheck({
    ticket: consistencyTicket("chat-1", "workspace-1", "page-1"),
    doc: canvas(app("a")),
    frameIds: "page",
    skippedReason: live(),
    api,
    request: fake.request,
  });
  assert.ok(results);
  assert.equal(consistencyResultsFor("chat-1", "page-1", "workspace-1"), results);
  assert.equal(
    consistencyResultsFor("chat-1", "page-1", "workspace-2"),
    null,
    "workspace-2's page-1 isn't workspace-1's",
  );
  noteConsistencyWorkspace("chat-1", "workspace-1");
  assert.equal(
    consistencyResultsFor("chat-1", "page-1", "workspace-1"),
    results,
    "seeing the same workspace again keeps them",
  );
  noteConsistencyWorkspace("chat-1", "workspace-2");
  assert.equal(consistencyResultsFor("chat-1", "page-1"), null, "the move forgets them");
});
