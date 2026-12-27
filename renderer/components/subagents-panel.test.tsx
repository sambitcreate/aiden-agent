import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { DOMImplementation } from "@xmldom/xmldom";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  SubagentMessageReferenceV1,
  SubagentRunSnapshotV1,
  SubagentRunSnapshotV2,
} from "../shared/subagent-runs.js";
import type {
  SubagentMcpMutationApprovalDetails,
  SubagentWorkspaceWriteApprovalDetails,
} from "../shared/assistant.js";
import { mergeSubagentSnapshots, type SubagentRunView } from "../lib/subagent-view-state.js";
import { activeSubagentContextUsage } from "../lib/subagent-context-usage-store.js";
import {
  SubagentLiveAnnouncementCoordinator,
  captureSubagentChipFocus,
  focusSubagentRosterRun,
  resolveSubagentChipFocusHandoff,
  retainSubagentChipFocusAfterPointerDown,
  shouldRestoreSubagentDetailFocus,
  subagentDetailAnnouncement,
  subagentDetailFocusFrame,
  subagentDetailGrowthAction,
  subagentDetailIsAwayFromLatest,
  subagentDetailPendingLoading,
  subagentDetailPresentation,
  subagentDetailRestoreRunId,
  subagentLiveSummary,
  subagentModelDisplay,
  subagentOverviewSummary,
  subagentPanelBreakpointFocusTarget,
  subagentPanelOwnerKey,
  subagentPanelSelectionState,
  subagentSnapshotLiveSummary,
  subagentSnapshotLiveSummaryIsTerminal,
  type SubagentChipFocusTarget,
} from "../lib/subagent-panel-state.js";
import {
  SubagentChips,
  SubagentMark,
  subagentActivityMark,
  subagentStatusLabel,
} from "./subagent-chips.js";
import { SubagentOwnerFocusBoundary } from "./subagent-owner-focus-boundary.js";
import { useSubagentSelectionRestoreRunRepair } from "./subagent-owner-focus-boundary.js";
import {
  SubagentLiveAnnouncer,
  type SubagentDetailAnnouncementRequest,
} from "./subagent-live-announcer.js";
import { groupSubagentRuns, SubagentRoster } from "./subagent-roster.js";
import { SubagentDetail } from "./subagent-detail.js";
import { SubagentEventProjector } from "../../main/services/subagents/subagent-event-projector.js";
import { CopyButton } from "./copy-button.js";
import { SubagentsPanel } from "./subagents-panel.js";
import { SubagentWorkspaceWriteApproval } from "./subagent-workspace-write-approval.js";
import { ChatApprovalCard } from "./chat-approval-card.js";
import type { ApprovalPrompt } from "../lib/ipc.js";
import {
  SubagentMcpMutationApproval,
  subagentMcpMutationAllowLabel,
} from "./subagent-mcp-mutation-approval.js";

function run(runId: string, extra: Partial<SubagentRunSnapshotV1> = {}): SubagentRunSnapshotV1 {
  return {
    version: 1,
    runId,
    groupId: "group-1",
    generationId: "generation-1",
    childId: `child-${runId}`,
    chatId: "chat-1",
    workspaceId: "workspace-1",
    revision: 1,
    role: "scout",
    label: "Code scout",
    taskPreview: "Review the renderer integration",
    state: "running",
    activity: "Reading component boundaries",
    startedAt: 1_000,
    updatedAt: 2_000,
    modelId: "test-model",
    turns: 2,
    tools: 3,
    tokens: 120,
    warnings: [],
    ...extra,
  };
}

function v2Run(extra: Partial<SubagentRunSnapshotV2> = {}): SubagentRunSnapshotV2 {
  return {
    ...run("v2-run"),
    version: 2,
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 3,
    ...extra,
  };
}

function reference(runIds: string[]): SubagentMessageReferenceV1 {
  return {
    version: 1,
    generationId: "generation-1",
    runIds,
    total: runIds.length,
    completed: 1,
    failed: 0,
    timedOut: 0,
    interrupted: 0,
  };
}

function view(snapshot: SubagentRunSnapshotV1 | SubagentRunSnapshotV2): SubagentRunView {
  return {
    runId: snapshot.runId,
    generationId: snapshot.generationId,
    label: snapshot.label,
    role: snapshot.role,
    state: snapshot.state,
    terminal: snapshot.finishedAt !== undefined,
    source: "live",
    sortKey: `${snapshot.startedAt}:${snapshot.runId}`,
    snapshot,
  };
}

interface MountedDom {
  document: Document;
  container: HTMLElement;
  outside: HTMLElement;
  restore: () => void;
}

let mountedDomTestQueue = Promise.resolve();

async function acquireMountedDomTest(): Promise<() => void> {
  const previous = mountedDomTestQueue;
  let release: () => void = () => undefined;
  mountedDomTestQueue = new Promise<void>((resolve) => {
    release = resolve;
  });
  await previous;
  return release;
}

function installMountedDom(): MountedDom {
  const document = new DOMImplementation().createDocument(
    null,
    "html",
    null,
  ) as unknown as Document;
  const body = document.createElement("body");
  const container = document.createElement("div");
  const outside = document.createElement("button");
  body.appendChild(container);
  body.appendChild(outside);
  document.documentElement.appendChild(body);

  const elementPrototype = Object.getPrototypeOf(document.createElement("div")) as HTMLElement &
    Record<string, unknown>;
  elementPrototype.addEventListener = () => undefined;
  elementPrototype.removeEventListener = () => undefined;
  elementPrototype.getContext = () =>
    new Proxy(
      {},
      {
        get: () => () => undefined,
        set: () => true,
      },
    );
  if (!elementPrototype.contains) {
    elementPrototype.contains = function contains(target: Node | null) {
      let current = target;
      while (current) {
        if (current === this) return true;
        current = current.parentNode;
      }
      return false;
    };
  }
  elementPrototype.querySelector = function querySelector(selector: string) {
    const matches = (element: Element) => {
      if (selector === "[data-subagent-empty-heading]")
        return element.hasAttribute("data-subagent-empty-heading");
      if (selector === "[data-subagent-detail-heading]")
        return element.hasAttribute("data-subagent-detail-heading");
      if (selector === '[data-subagent-run-id][aria-selected="true"]')
        return (
          element.hasAttribute("data-subagent-run-id") &&
          element.getAttribute("aria-selected") === "true"
        );
      return selector === "[data-subagent-run-id]" && element.hasAttribute("data-subagent-run-id");
    };
    const queue = this.childNodes ? Array.from(this.childNodes) : [];
    while (queue.length > 0) {
      const candidate = queue.shift();
      if (candidate?.nodeType === 1 && matches(candidate as Element)) return candidate;
      if (candidate?.childNodes) queue.push(...Array.from(candidate.childNodes));
    }
    return null;
  };
  elementPrototype.focus = function focus() {
    Object.defineProperty(document, "activeElement", {
      configurable: true,
      value: this,
      writable: true,
    });
  };
  Object.defineProperty(elementPrototype, "isConnected", {
    configurable: true,
    get() {
      let current: Node | null = this as unknown as Node;
      while (current?.parentNode) current = current.parentNode;
      return current === (this as unknown as Node).ownerDocument;
    },
  });
  Object.defineProperty(elementPrototype, "style", {
    configurable: true,
    get() {
      return {};
    },
  });
  Object.defineProperty(elementPrototype, "dataset", {
    configurable: true,
    get() {
      return {
        subagentRunId:
          (this as unknown as Element).getAttribute("data-subagent-run-id") ?? undefined,
      };
    },
  });
  const documentPrototype = Object.getPrototypeOf(document) as Document;
  documentPrototype.addEventListener = () => undefined;
  documentPrototype.removeEventListener = () => undefined;
  Object.defineProperty(document, "body", {
    configurable: true,
    value: body,
  });
  Object.defineProperty(document, "activeElement", {
    configurable: true,
    value: body,
    writable: true,
  });

  const window = {
    document,
    event: undefined,
    HTMLIFrameElement: class HTMLIFrameElement {},
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    requestAnimationFrame: () => 1,
    cancelAnimationFrame: () => undefined,
    matchMedia: () => ({
      matches: true,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
    }),
  };
  Object.defineProperty(document, "defaultView", {
    configurable: true,
    value: window,
  });
  const globals = [
    "window",
    "document",
    "navigator",
    "Node",
    "Element",
    "HTMLElement",
    "matchMedia",
    "requestAnimationFrame",
    "cancelAnimationFrame",
  ] as const;
  const previous = new Map<PropertyKey, PropertyDescriptor | undefined>(
    globals.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
  );
  const elementConstructor = Object.getPrototypeOf(document.documentElement).constructor;
  Object.defineProperties(globalThis, {
    window: { configurable: true, value: window },
    document: { configurable: true, value: document },
    navigator: {
      configurable: true,
      value: { userAgent: "node-subagent-focus-test" },
    },
    Node: { configurable: true, value: elementConstructor },
    Element: { configurable: true, value: elementConstructor },
    HTMLElement: { configurable: true, value: elementConstructor },
    matchMedia: { configurable: true, value: window.matchMedia },
    requestAnimationFrame: { configurable: true, value: window.requestAnimationFrame },
    cancelAnimationFrame: { configurable: true, value: window.cancelAnimationFrame },
  });

  return {
    document,
    container,
    outside,
    restore: () => {
      for (const key of globals) {
        const descriptor = previous.get(key);
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else Reflect.deleteProperty(globalThis, key);
      }
    },
  };
}

function mountedElementsWithAttribute(document: Document, attribute: string): HTMLElement[] {
  return Array.from(document.getElementsByTagName("*")).filter(
    (element): element is HTMLElement =>
      element instanceof HTMLElement && element.hasAttribute(attribute),
  );
}

function mountedButtonClick(button: HTMLElement): () => Promise<void> {
  const propsKey = Object.keys(button).find((key) => key.startsWith("__reactProps"));
  assert.ok(propsKey, "mounted React button should expose its click props");
  const props = (button as unknown as Record<string, { onClick?: () => Promise<void> }>)[propsKey];
  assert.equal(typeof props?.onClick, "function");
  return props.onClick!;
}

function mountedCopyAnnouncement(document: Document, status: string): string | undefined {
  return mountedElementsWithAttribute(document, "data-copy-announcement").find(
    (element) => element.getAttribute("data-copy-announcement") === status,
  )?.textContent;
}

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

function SuspendForCopyTest({ promise }: { promise: Promise<unknown> }): React.ReactElement {
  throw promise;
}

function InterruptedCopyRenderHarness({
  gate,
  suspend,
  text,
}: {
  gate: Promise<unknown>;
  suspend: boolean;
  text: string;
}) {
  return (
    <>
      <CopyButton text={text} label="Copy result" />
      {suspend ? <SuspendForCopyTest promise={gate} /> : null}
    </>
  );
}

function MountedSelectionRepairHarness({
  compact,
  compactView,
  focusedSurface,
  requestedRunId,
  runIds,
}: {
  compact: boolean;
  compactView: "detail" | "roster";
  focusedSurface: "back" | "detail";
  requestedRunId: string;
  runIds: readonly string[];
}) {
  const rootRef = React.useRef<HTMLDivElement | null>(null);
  const restoreRunIdRef = React.useRef<string | null>(requestedRunId);
  const previousCompactRef = React.useRef(compact);
  const selectedRunId = runIds.includes(requestedRunId) ? requestedRunId : (runIds[0] ?? null);
  useSubagentSelectionRestoreRunRepair(
    restoreRunIdRef,
    selectedRunId,
    runIds.map((runId) => ({ runId })),
  );

  React.useLayoutEffect(() => {
    const breakpointChanged = previousCompactRef.current !== compact;
    previousCompactRef.current = compact;
    const returningFromDetail = compact && compactView === "roster";
    const breakpointReturnsToRoster = breakpointChanged && focusedSurface === "back";
    if (!returningFromDetail && !breakpointReturnsToRoster) return;
    focusSubagentRosterRun(
      Array.from(rootRef.current?.getElementsByTagName("button") ?? []).filter((button) =>
        button.hasAttribute("data-subagent-run-id"),
      ),
      restoreRunIdRef.current,
    );
  }, [compact, compactView, focusedSurface, runIds]);

  const roster = runIds.map((runId) => (
    <button key={runId} type="button" data-subagent-run-id={runId}>
      {runId}
    </button>
  ));
  return (
    <div ref={rootRef}>
      {!compact || compactView === "roster" ? (
        roster
      ) : (
        <>
          <button type="button" data-subagent-back="true">
            Back
          </button>
          <h2 tabIndex={-1} data-subagent-detail-heading="true">
            {selectedRunId}
          </h2>
        </>
      )}
    </div>
  );
}

function MountedLiveAnnouncerHarness({
  detailRequest,
  runs,
}: {
  detailRequest: SubagentDetailAnnouncementRequest | null;
  runs: readonly SubagentRunSnapshotV1[];
}) {
  return (
    <SubagentLiveAnnouncer
      ownerKey={subagentPanelOwnerKey("chat-1", "workspace-1")}
      runs={runs}
      detailRequest={detailRequest}
    />
  );
}

function renderApprovalCard(
  details: unknown,
  prompt: Partial<ApprovalPrompt> = {},
): { markup: string; buttons: string[] } {
  const markup = renderToStaticMarkup(
    <ChatApprovalCard
      pending={{
        approvalId: "approval-1",
        toolCallId: "call-1",
        toolName: "run_command",
        summary: "summary",
        details: details as ApprovalPrompt["details"],
        ...prompt,
      }}
      deciding={false}
      onDecide={() => {}}
    />,
  );
  const buttons = [...markup.matchAll(/<button[^>]*>([\s\S]*?)<\/button>/gu)].map((match) =>
    (match[1] ?? "").replace(/<[^>]+>/gu, "").trim(),
  );
  return { markup, buttons };
}

test("subagent chips are accessible buttons with live or frozen activity marks", () => {
  const runs = [
    run("active", { label: "Active scout" }),
    run("done", {
      label: "Finished reviewer",
      role: "reviewer",
      state: "completed",
      finishedAt: 3_000,
    }),
  ];
  const markup = renderToStaticMarkup(
    <SubagentChips
      reference={reference(["active", "done"])}
      runs={runs}
      onOpen={() => undefined}
    />,
  );

  assert.equal((markup.match(/data-subagent-chip-run-id=/gu) ?? []).length, 2);
  assert.match(markup, /aria-label="Open Active scout\. Status: Reading component boundaries\."/u);
  assert.match(markup, /aria-label="Open Finished reviewer\. Status: Done\."/u);
  assert.match(markup, /data-subagent-chip-run-id="active"/u);
  assert.match(markup, /data-subagent-chip-run-id="done"/u);
  assert.match(markup, /data-subagent-mark-state="active"/u);
  assert.match(markup, /data-subagent-mark-state="terminal"/u);
  assert.match(markup, />Reading component boundaries</u);
  assert.match(markup, />Done</u);
  assert.doesNotMatch(markup, /role="status"/u);
  assert.doesNotMatch(markup, /aria-live=/u);
  assert.doesNotMatch(
    markup,
    /1 active subagent; 1 done\. Active scout: Reading component boundaries\./u,
  );
});

test("archived chips use embedded terminal metadata without loading snapshots", () => {
  const savedReference: SubagentMessageReferenceV1 = {
    ...reference(["saved"]),
    items: [
      {
        runId: "saved",
        label: "Saved reviewer",
        role: "reviewer",
        state: "failed",
      },
    ],
    completed: 0,
    failed: 1,
  };
  const markup = renderToStaticMarkup(
    <SubagentChips reference={savedReference} onOpen={() => undefined} />,
  );

  assert.match(markup, /aria-label="Open Saved reviewer\. Status: Failed\."/u);
  assert.match(markup, />Saved reviewer</u);
  assert.match(markup, />Failed</u);
  assert.match(markup, /data-subagent-mark-state="terminal"/u);
});

test("streaming chips render ordered live snapshots before a message reference exists", () => {
  const markup = renderToStaticMarkup(
    <SubagentChips
      runs={[run("first", { label: "First scout" }), run("second", { label: "Second scout" })]}
      onOpen={() => undefined}
    />,
  );

  assert.match(markup, /aria-label="2 scouts"/u);
  assert.match(markup, /role="group"/u);
  assert.ok(markup.indexOf("First scout") < markup.indexOf("Second scout"));
  assert.equal(renderToStaticMarkup(<SubagentChips runs={[]} onOpen={() => undefined} />), "");
});

test("a waiting child shows its pending question in chips, roster, detail, and live summary", () => {
  const question = "Should I delete the generated fixtures in tests/tmp?";
  const asking = v2Run({
    runId: "asking",
    label: "Fixture cleaner",
    state: "needs_attention",
    activity: question,
  });
  const generic = v2Run({
    runId: "generic",
    label: "Silent scout",
    state: "needs_attention",
    activity: "Needs attention.",
  });

  const chips = renderToStaticMarkup(
    <SubagentChips runs={[asking, generic]} onOpen={() => undefined} />,
  );
  assert.match(
    chips,
    /aria-label="Open Fixture cleaner\. Status: Waiting on you: Should I delete the generated fixtures in tests\/tmp\?\."/u,
  );
  assert.match(chips, />Waiting on you: Should I delete the generated fixtures in tests\/tmp\?</u);
  assert.match(chips, /aria-label="Open Silent scout\. Status: Waiting on you\."/u);
  assert.doesNotMatch(chips, /Needs attention\.</u);

  const roster = renderToStaticMarkup(
    <SubagentRoster
      runs={[view(asking), view(generic)]}
      selectedRunId="asking"
      onSelect={() => undefined}
    />,
  );
  assert.match(
    roster,
    /aria-label="Fixture cleaner, scout, Waiting on you: Should I delete the generated fixtures in tests\/tmp\?"/u,
  );
  assert.match(
    roster,
    /data-subagent-pending-question="true"[^>]*>Should I delete the generated fixtures/u,
  );
  assert.equal((roster.match(/data-subagent-pending-question/gu) ?? []).length, 1);
  // Without a question the row keeps its task preview instead of generic copy.
  assert.match(roster, /aria-label="Silent scout, scout, Waiting on you"/u);
  assert.match(roster, />Review the renderer integration</u);

  const detail = renderToStaticMarkup(<SubagentDetail run={asking} />);
  assert.match(detail, />Waiting on</u);
  assert.match(detail, /Should I delete the generated fixtures in tests\/tmp\?/u);
  const genericDetail = renderToStaticMarkup(<SubagentDetail run={generic} />);
  assert.match(genericDetail, />Latest activity</u);

  assert.match(
    subagentSnapshotLiveSummary([{ ...asking, updatedAt: 9_000 }, generic]),
    /^2 active subagents: 2 waiting on you; 0 done\. Latest active update: Fixture cleaner, Waiting on you: Should I delete the generated fixtures in tests\/tmp\?\.$/u,
  );
});

test("chips, roster, and detail show each child's recorded model and effort only when known", () => {
  const chosen = v2Run({
    runId: "chosen",
    label: "Cheap scout",
    providerId: "anthropic",
    modelId: "claude-haiku",
    thinkingLevel: "xhigh",
    modelSelection: "requested",
  });
  const inherited = v2Run({
    runId: "inherited",
    label: "Parent-model scout",
    providerId: "openai",
    modelId: "gpt-main",
    thinkingLevel: "high",
    modelSelection: "inherited",
  });
  const legacy = v2Run({ runId: "legacy", label: "Older scout", modelId: "legacy-model" });

  const chips = renderToStaticMarkup(
    <SubagentChips runs={[chosen, inherited, legacy]} onOpen={() => undefined} />,
  );
  assert.match(
    chips,
    /aria-label="Open Cheap scout\. Status: Reading component boundaries\. Model Claude Haiku · Extra high\."/u,
  );
  assert.match(
    chips,
    /aria-label="Open Parent-model scout\. Status: Reading component boundaries\. Model GPT Main · High\."/u,
  );
  assert.match(chips, /aria-label="Open Older scout\. Status: Reading component boundaries\."/u);

  const roster = renderToStaticMarkup(
    <SubagentRoster
      runs={[view(chosen), view(inherited), view(legacy)]}
      selectedRunId="chosen"
      onSelect={() => undefined}
    />,
  );
  assert.match(
    roster,
    /aria-label="Cheap scout, scout, Running, Model anthropic\/claude-haiku, effort extra high"/u,
  );
  assert.match(roster, /data-subagent-model="chosen"[^>]*>anthropic\/claude-haiku · Extra high</u);
  // Inherited and legacy rows keep their compact layout; only a child-specific choice adds a line.
  assert.equal((roster.match(/data-subagent-model=/gu) ?? []).length, 1);
  assert.match(roster, /aria-label="Older scout, scout, Running"/u);

  // The fallback detail names the model as people see it, with effort only when it is on.
  const chosenDetail = renderToStaticMarkup(<SubagentDetail run={chosen} />);
  assert.match(chosenDetail, />Claude Haiku · Extra high</u);
  assert.doesNotMatch(chosenDetail, /anthropic\/claude-haiku|Chosen by the agent|Model:/u);
  const legacyDetail = renderToStaticMarkup(<SubagentDetail run={legacy} />);
  assert.match(legacyDetail, />Legacy Model</u);
  assert.doesNotMatch(legacyDetail, /Effort|· Off/u);
});

test("V2 detail gates controls on production callbacks", () => {
  const fresh = v2Run();
  const unavailable = renderToStaticMarkup(<SubagentDetail run={fresh} />);
  assert.doesNotMatch(unavailable, /data-subagent-controls/u);

  const stoppable = renderToStaticMarkup(<SubagentDetail run={fresh} onStop={() => undefined} />);
  assert.match(stoppable, /data-subagent-controls="true"/u);
  assert.match(stoppable, /aria-label="Stop subtree Code scout"/u);
  assert.doesNotMatch(stoppable, /aria-label="Retry Code scout"/u);

  const forked = v2Run({
    state: "completed",
    context: "fork",
    activity: undefined,
    finishedAt: 2_000,
    terminalMarkdown: "Done.",
  });
  const retryable = renderToStaticMarkup(<SubagentDetail run={forked} />);
  assert.doesNotMatch(retryable, /aria-label="Retry Code scout"/u);

  const legacy = renderToStaticMarkup(
    <SubagentDetail run={run("legacy")} onStop={() => undefined} />,
  );
  assert.doesNotMatch(legacy, /data-subagent-controls/u);
});

test("detail renders bounded effect kind, state, and explicit unknown guidance", () => {
  const html = renderToStaticMarkup(
    <SubagentDetail
      run={v2Run()}
      effectActivity={[
        {
          version: 1,
          kind: "mcp_mutation",
          state: "unknown",
          label: "Remote change outcome unknown. Check the remote system before retrying.",
          updatedAt: 2_100,
        },
      ]}
    />,
  );
  assert.match(html, /External effects/u);
  assert.match(html, /data-subagent-effect-kind="mcp_mutation"/u);
  assert.match(html, /data-subagent-effect-state="unknown"/u);
  assert.match(html, /Check the remote system before retrying/u);
  assert.match(html, /State: unknown/u);
  assert.doesNotMatch(html, /terminalDigest|authorityDigest|argumentDigest/u);
});

test("fallback shows the saved task and result with copy controls and no saved-view notice", () => {
  const projected = v2Run({
    taskPreview: "Inspect encoded-looking text ... [task preview truncated]",
    state: "completed",
    activity: undefined,
    finishedAt: 3_000,
    terminalMarkdown: "Result with [REDACTED ENCODED TEXT]\n\n… [report truncated]",
    projectionNotices: ["task_truncated", "report_truncated", "display_filtered"],
  });
  const html = renderToStaticMarkup(<SubagentDetail run={projected} />);
  assert.match(html, />What it was asked</u);
  assert.match(html, /Inspect encoded-looking text/u);
  assert.match(html, /aria-label="Copy what Code scout was asked"/u);
  assert.match(html, /aria-label="Copy result from Code scout"/u);
  assert.doesNotMatch(html, /Saved view notice/u);
  assert.doesNotMatch(html, /privacy marker/u);
});

test("fallback names the role in words, leaves out raw counts, and words the report step by state", () => {
  const writing = v2Run({
    milestones: ["reading", "composing"],
    activity: "Writing a bounded report",
  });
  const writingHtml = renderToStaticMarkup(<SubagentDetail run={writing} now={4_000} />);
  assert.match(writingHtml, />Scout · Running · /u);
  assert.doesNotMatch(writingHtml, /\bscout ·/u);
  assert.doesNotMatch(writingHtml, /tool uses?|\bturns?\b|120 tokens/u);
  assert.match(writingHtml, /<li>Read a file<\/li><li>Writing its report<\/li>/u);
  assert.doesNotMatch(writingHtml, /Wrote its report/u);

  const done = renderToStaticMarkup(
    <SubagentDetail
      run={v2Run({
        milestones: ["reading", "composing"],
        state: "completed",
        activity: undefined,
        finishedAt: 3_000,
        terminalMarkdown: "Report.",
      })}
    />,
  );
  assert.match(done, /<li>Read a file<\/li><li>Wrote its report<\/li>/u);
  assert.doesNotMatch(done, /Writing its report/u);

  // With no steps saved there is no empty "What it did" heading left behind.
  const bare = renderToStaticMarkup(<SubagentDetail run={v2Run({ milestones: [] })} />);
  assert.doesNotMatch(bare, />What it did</u);
});

test("detail renders and copies one terminal result when live and terminal text coexist", () => {
  const html = renderToStaticMarkup(
    <SubagentDetail
      run={v2Run({
        state: "completed",
        activity: undefined,
        finishedAt: 3_000,
        latestText: "Older live summary that must not render",
        terminalMarkdown: "Authoritative **terminal** report",
      })}
    />,
  );

  assert.equal((html.match(/>Result</gu) ?? []).length, 1);
  assert.equal((html.match(/aria-label="Copy result from Code scout"/gu) ?? []).length, 1);
  assert.match(html, /Authoritative/u);
  assert.match(html, /<strong>terminal<\/strong>/u);
  assert.doesNotMatch(html, /Older live summary/u);
});

test("CopyButton writes exact Markdown, encoded-looking, Unicode, and newline payloads", async () => {
  const release = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const payloads = [
    "**Markdown** result",
    "encoded-looking: SGVsbG8gd29ybGQ= and 0xdeadbeef01234567",
    "combining: e\u0301",
    "first line\nsecond line",
  ];
  const writes: string[] = [];
  const previousActEnvironment = Object.getOwnPropertyDescriptor(
    globalThis,
    "IS_REACT_ACT_ENVIRONMENT",
  );
  Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
    configurable: true,
    value: true,
  });
  const root = createRoot(mounted.container);
  const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (value: string) => writes.push(value) },
  });

  try {
    for (const [index, payload] of payloads.entries()) {
      await React.act(async () => {
        root.render(<CopyButton key={index} text={payload} label="Copy result" />);
      });
      const button = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
      await React.act(async () => {
        await mountedButtonClick(button)();
      });
      assert.equal(button.getAttribute("data-copy-status"), "copied");
      assert.equal(button.getAttribute("aria-label"), "Copy result");
      assert.equal(button.getAttribute("title"), "Copied");
      assert.equal(mountedCopyAnnouncement(mounted.document, "copied"), "Copied to clipboard.");
    }
  } finally {
    await React.act(async () => {
      root.unmount();
    });
    if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
    if (previousActEnvironment) {
      Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", previousActEnvironment);
    } else {
      Reflect.deleteProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT");
    }
    mounted.restore();
    release();
  }

  assert.deepEqual(writes, payloads);
});

test("CopyButton exposes a polite failure state without claiming success", async () => {
  const release = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const previousActEnvironment = Object.getOwnPropertyDescriptor(
    globalThis,
    "IS_REACT_ACT_ENVIRONMENT",
  );
  Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
    configurable: true,
    value: true,
  });
  const root = createRoot(mounted.container);
  const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async () => {
        throw new Error("Clipboard unavailable");
      },
    },
  });

  try {
    await React.act(async () => {
      root.render(<CopyButton text="Result" label="Copy result" />);
    });
    const button = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
    await React.act(async () => {
      await mountedButtonClick(button)();
    });
    assert.equal(button.getAttribute("data-copy-status"), "error");
    assert.equal(button.getAttribute("aria-label"), "Copy result");
    assert.notEqual(button.getAttribute("aria-label"), "Copied");
    assert.equal(button.getAttribute("title"), "Copy failed — try again");
    assert.equal(mountedCopyAnnouncement(mounted.document, "error"), "Copy failed. Try again.");
  } finally {
    await React.act(async () => {
      root.unmount();
    });
    if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
    if (previousActEnvironment) {
      Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", previousActEnvironment);
    } else {
      Reflect.deleteProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT");
    }
    mounted.restore();
    release();
  }
});

test("CopyButton ignores stale out-of-order clipboard completions", async () => {
  const release = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const previousActEnvironment = Object.getOwnPropertyDescriptor(
    globalThis,
    "IS_REACT_ACT_ENVIRONMENT",
  );
  Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
    configurable: true,
    value: true,
  });
  const root = createRoot(mounted.container);
  const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const pending: Array<{ value: string; request: ReturnType<typeof deferred<void>> }> = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (value: string) => {
        const request = deferred<void>();
        pending.push({ value, request });
        return request.promise;
      },
    },
  });

  try {
    await React.act(async () => {
      root.render(<CopyButton text="first" label="Copy result" />);
    });
    const button = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
    const firstCopy = mountedButtonClick(button)();
    const secondCopy = mountedButtonClick(button)();
    assert.deepEqual(
      pending.map(({ value }) => value),
      ["first", "first"],
    );

    await React.act(async () => {
      pending[1].request.resolve();
      await secondCopy;
    });
    assert.equal(button.getAttribute("data-copy-status"), "copied");
    assert.equal(button.getAttribute("title"), "Copied");
    assert.equal(button.getAttribute("aria-label"), "Copy result");

    await React.act(async () => {
      pending[0].request.resolve();
      await firstCopy;
    });
    assert.equal(button.getAttribute("data-copy-status"), "copied");
    assert.equal(button.getAttribute("title"), "Copied");
    assert.equal(mountedCopyAnnouncement(mounted.document, "copied"), "Copied to clipboard.");
  } finally {
    await React.act(async () => {
      root.unmount();
    });
    if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
    if (previousActEnvironment) {
      Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", previousActEnvironment);
    } else {
      Reflect.deleteProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT");
    }
    mounted.restore();
    release();
  }
});

test("CopyButton ignores a pending result after text changes or unmount", async () => {
  const release = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const previousActEnvironment = Object.getOwnPropertyDescriptor(
    globalThis,
    "IS_REACT_ACT_ENVIRONMENT",
  );
  Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
    configurable: true,
    value: true,
  });
  const root = createRoot(mounted.container);
  const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const pending: Array<{ value: string; request: ReturnType<typeof deferred<void>> }> = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (value: string) => {
        const request = deferred<void>();
        pending.push({ value, request });
        return request.promise;
      },
    },
  });

  try {
    await React.act(async () => {
      root.render(<CopyButton text="old" label="Copy result" />);
    });
    const oldButton = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
    const oldCopy = mountedButtonClick(oldButton)();
    await React.act(async () => {
      root.render(<CopyButton text="new" label="Copy result" />);
    });
    pending[0].request.resolve();
    await React.act(async () => {
      await oldCopy;
    });
    const newButton = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
    assert.equal(newButton.getAttribute("data-copy-status"), "idle");
    assert.equal(newButton.getAttribute("title"), "Copy result");
    assert.equal(newButton.getAttribute("aria-label"), "Copy result");
    assert.equal(mountedCopyAnnouncement(mounted.document, "idle"), "");
    assert.deepEqual(
      pending.map(({ value }) => value),
      ["old"],
    );

    const newCopy = mountedButtonClick(newButton)();
    assert.equal(pending.length, 2);
    await React.act(async () => {
      root.unmount();
    });
    pending[1].request.resolve();
    await React.act(async () => {
      await newCopy;
    });
  } finally {
    if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
    if (previousActEnvironment) {
      Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", previousActEnvironment);
    } else {
      Reflect.deleteProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT");
    }
    mounted.restore();
    release();
  }
});

test("CopyButton does not invalidate a completion from an interrupted speculative render", async () => {
  const release = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const previousActEnvironment = Object.getOwnPropertyDescriptor(
    globalThis,
    "IS_REACT_ACT_ENVIRONMENT",
  );
  Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
    configurable: true,
    value: true,
  });
  const root = createRoot(mounted.container);
  const gate = deferred<void>();
  const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const copyRequest = deferred<void>();
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async () => copyRequest.promise },
  });

  const renderHarness = (text: string, suspend: boolean) => (
    <React.Suspense fallback={<span data-copy-fallback="true">Loading</span>}>
      <InterruptedCopyRenderHarness gate={gate.promise} suspend={suspend} text={text} />
    </React.Suspense>
  );

  try {
    await React.act(async () => {
      root.render(renderHarness("stable", false));
    });
    const button = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
    const copy = mountedButtonClick(button)();

    await React.act(async () => {
      React.startTransition(() => {
        root.render(renderHarness("speculative", true));
      });
    });
    assert.equal(button.isConnected, true);

    await React.act(async () => {
      root.render(renderHarness("stable", false));
    });
    copyRequest.resolve();
    await React.act(async () => {
      await copy;
    });
    const restoredButton = mounted.container.getElementsByTagName("button")[0] as HTMLElement;
    assert.equal(restoredButton.getAttribute("data-copy-status"), "copied");
    assert.equal(restoredButton.getAttribute("title"), "Copied");
  } finally {
    gate.resolve();
    await React.act(async () => {
      root.unmount();
    });
    if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
    if (previousActEnvironment) {
      Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", previousActEnvironment);
    } else {
      Reflect.deleteProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT");
    }
    mounted.restore();
    release();
  }
});

test("workspace-write approvals render exact bounded safety facts and stay wired to deny-first controls", () => {
  const details: SubagentWorkspaceWriteApprovalDetails = {
    kind: "subagent-workspace-write",
    operation: "edit",
    childLabel: "Correct parser",
    path: "renderer/shared/assistant.ts",
    workspaceLabel: "Aiden",
    worktreeLabel: "feature/approval-ui",
    isManagedWorktree: true,
    preDigestPrefix: "0123456789ab",
    postDigestPrefix: "abcdef012345",
    beforeBytes: 1_024,
    afterBytes: 2_048,
    diffPreview: "- old parser\n+ strict parser",
    diffTruncated: true,
    commandWillRun: false,
    refuseIfChanged: true,
  };
  const markup = renderToStaticMarkup(
    <SubagentWorkspaceWriteApproval details={details} descriptionId="approval-description" />,
  );

  assert.match(markup, /data-subagent-write-approval="true"/u);
  assert.match(markup, /id="approval-description"/u);
  assert.match(markup, />Edit file</u);
  assert.match(markup, /renderer\/shared\/assistant\.ts/u);
  assert.match(markup, />Aiden</u);
  assert.match(markup, />feature\/approval-ui</u);
  assert.match(markup, /0123456789ab · 1\.0 KB/u);
  assert.match(markup, /abcdef012345 · 2\.0 KB/u);
  assert.match(markup, /Change preview · truncated/u);
  assert.match(markup, /- old parser[\s\S]*\+ strict parser/u);
  assert.match(markup, /No command will run\./u);
  assert.match(markup, /refuse this change if the workspace or file has drifted/u);

  const card = renderApprovalCard(details, { toolName: "edit_file" });
  assert.match(card.markup, /Correct parser wants to /u);
  assert.match(card.markup, /data-subagent-write-approval="true"/u);
  assert.deepEqual(
    card.buttons,
    ["Deny", "Allow once"],
    "Deny remains the first and default-focused approval action",
  );

  const malformed = renderApprovalCard({ ...details, extra: true });
  assert.match(malformed.markup, /Invalid privileged approval blocked/u);
  assert.match(malformed.markup, /Aiden cannot safely authorize this action from this view/u);
  assert.doesNotMatch(malformed.markup, /data-subagent-write-approval/u);
  assert.deepEqual(malformed.buttons, ["Deny"]);
  assert.deepEqual(renderApprovalCard(details, { canAllow: false }).buttons, ["Deny"]);

  const chatPaneSource = readFileSync(new URL("../main/chat-pane.tsx", import.meta.url), "utf8");
  assert.match(chatPaneSource, /decidingApprovalRef\.current/u);
  assert.match(chatPaneSource, /if \(decidingApprovalRef\.current\) return/u);
});

test("mutation approvals expose fixed risk copy, prior-unknown semantics, and deny-first controls", () => {
  const details: SubagentMcpMutationApprovalDetails = {
    kind: "subagent-mcp-mutation",
    childLabel: "Publisher",
    serverId: "docs",
    toolName: "publish",
    connectionDigestPrefix: "aaaaaaaaaaaa",
    schemaDigestPrefix: "bbbbbbbbbbbb",
    profileDigestPrefix: "cccccccccccc",
    argumentDigestPrefix: "dddddddddddd",
    classification: "unproven_mutating",
    destructive: "unknown",
    idempotency: "not_declared",
    openWorld: "unknown",
    taskSupport: "optional",
    timeoutMs: 30_000,
    canonicalArguments: '{"title":"Launch"}',
    priorUnknownEffect: true,
    automaticRetry: false,
    rollbackAvailable: false,
  };
  const markup = renderToStaticMarkup(
    <SubagentMcpMutationApproval details={details} descriptionId="mutation-approval-description" />,
  );
  assert.match(markup, /data-subagent-mcp-mutation-approval="true"/u);
  assert.match(markup, /Complete canonical MCP mutation arguments/u);
  assert.match(markup, /Mutation cannot be ruled out/u);
  assert.match(markup, /configured server controls the effect/u);
  assert.match(markup, /Data outside Aiden may change/u);
  assert.match(markup, /Rollback is unavailable/u);
  assert.match(markup, /outcome unknown/u);
  assert.match(markup, /Automatic retry is disabled/u);
  assert.match(markup, /prior call to this target has an unknown outcome/u);
  assert.equal(subagentMcpMutationAllowLabel(details), "Allow once after unknown outcome");

  const card = renderApprovalCard(details, { scopes: ["chat", "always"] });
  assert.match(card.markup, /Publisher wants to call docs:publish/u);
  assert.deepEqual(
    card.buttons,
    ["Deny", "Allow once after unknown outcome"],
    "Deny remains first, and an external mutation is never remembered",
  );
  const malformed = renderApprovalCard({ ...details, extra: true });
  assert.match(malformed.markup, /Invalid privileged approval blocked/u);
  assert.deepEqual(malformed.buttons, ["Deny"]);
});

test("mounted mutation approval exposes VoiceOver relationships and starts focus on Deny", async () => {
  const release = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const details: SubagentMcpMutationApprovalDetails = {
    kind: "subagent-mcp-mutation",
    childLabel: "Publisher",
    serverId: "docs",
    toolName: "publish",
    connectionDigestPrefix: "aaaaaaaaaaaa",
    schemaDigestPrefix: "bbbbbbbbbbbb",
    profileDigestPrefix: "cccccccccccc",
    argumentDigestPrefix: "dddddddddddd",
    classification: "declared_mutating",
    destructive: "destructive",
    idempotency: "not_declared",
    openWorld: "open",
    taskSupport: "forbidden",
    timeoutMs: 30_000,
    canonicalArguments: '{"title":"Launch"}',
    priorUnknownEffect: false,
    automaticRetry: false,
    rollbackAvailable: false,
  };

  function Harness() {
    const denyRef = React.useRef<HTMLButtonElement | null>(null);
    React.useLayoutEffect(() => denyRef.current?.focus(), []);
    return (
      <section aria-labelledby="mutation-title" aria-describedby="mutation-description">
        <p id="mutation-title">Publisher wants to call docs:publish</p>
        <SubagentMcpMutationApproval details={details} descriptionId="mutation-description" />
        <button ref={denyRef} type="button">
          Deny
        </button>
        <button type="button" aria-label="Allow docs publish once">
          Allow once
        </button>
      </section>
    );
  }

  try {
    flushSync(() => root.render(<Harness />));
    const section = mounted.container.getElementsByTagName("section")[0] as HTMLElement;
    const buttons = Array.from(mounted.container.getElementsByTagName("button"));
    const argumentRegion = mounted.container.getElementsByTagName("pre")[0] as HTMLElement;
    assert.equal(section.getAttribute("aria-labelledby"), "mutation-title");
    assert.equal(section.getAttribute("aria-describedby"), "mutation-description");
    assert.equal(
      argumentRegion.getAttribute("aria-label"),
      "Complete canonical MCP mutation arguments",
    );
    assert.equal(buttons[0]?.textContent, "Deny");
    assert.equal(mounted.document.activeElement, buttons[0]);
    assert.equal(buttons[1]?.getAttribute("aria-label"), "Allow docs publish once");
  } finally {
    flushSync(() => root.unmount());
    mounted.restore();
    release();
  }
});

test("subagents reuse Aiden's activity marks and freeze terminal motion", () => {
  const markup = renderToStaticMarkup(
    <SubagentMark
      role="planner"
      state="running"
      activity="Reading a workspace file"
      size={64}
      className="summary-mark"
    />,
  );

  assert.equal(subagentActivityMark("queued", "reviewer"), "bounce");
  assert.equal(subagentActivityMark("needs_attention", "scout", "Which file?"), "glance");
  assert.equal(
    subagentActivityMark("running", "reviewer", "Searching workspace text"),
    "scan-grid",
  );
  assert.equal(subagentActivityMark("running", "scout", "Reviewing workspace context"), "tri-step");
  assert.equal(subagentActivityMark("running", "scout", "Writing a bounded report"), "compose");
  assert.equal(subagentActivityMark("running", "planner"), "tri-step");
  assert.equal(subagentActivityMark("running", "reviewer"), "quad-shuffle");
  assert.match(markup, /data-subagent-mark-state="active"/u);
  assert.match(markup, /data-aiden-mark="scan-grid"/u);
  assert.doesNotMatch(markup, /data-paused/u);
  assert.match(markup, /summary-mark/u);
  assert.match(markup, /width:64px/u);

  const terminal = renderToStaticMarkup(
    <SubagentMark
      role="reviewer"
      state="completed"
      activity="Writing a bounded report"
      size={20}
    />,
  );
  assert.match(terminal, /data-subagent-mark-state="terminal"/u);
  assert.match(terminal, /data-aiden-mark="compose"/u);
  assert.match(terminal, /data-paused=""/u);
});

test("the roster separates active and terminal runs without color-only status", () => {
  const active = run("active");
  const done = run("done", {
    label: "Final reviewer",
    role: "reviewer",
    state: "completed",
    finishedAt: 3_000,
  });

  const activeView = view(active);
  const doneView = view(done);
  assert.deepEqual(groupSubagentRuns([doneView, activeView]), {
    active: [activeView],
    done: [doneView],
  });

  const markup = renderToStaticMarkup(
    <SubagentRoster
      runs={[doneView, activeView]}
      selectedRunId="active"
      onSelect={() => undefined}
    />,
  );
  assert.match(markup, />Active · 1</u);
  assert.match(markup, />Done · 1</u);
  assert.match(markup, /aria-label="Code scout, scout, Running"/u);
  assert.match(markup, /aria-label="Final reviewer, reviewer, Done"/u);
  assert.match(markup, /aria-selected="true"/u);
  assert.equal((markup.match(/aria-selected="true"/gu) ?? []).length, 1);
  assert.equal((markup.match(/aria-selected="false"/gu) ?? []).length, 1);

  const rosterSource = readFileSync(new URL("./subagent-roster.tsx", import.meta.url), "utf8");
  assert.match(rosterSource, /role="tree"/u);
  assert.match(rosterSource, /role="treeitem"/u);
  assert.match(rosterSource, /aria-level=\{node\.level\}/u);
  assert.match(rosterSource, /aria-posinset=\{node\.position\}/u);
  assert.match(rosterSource, /aria-setsize=\{node\.setSize\}/u);
  assert.match(rosterSource, /treeRef\.current\s*\?\.querySelector/u);
  assert.doesNotMatch(rosterSource, /document\.querySelector/u);
});

test("live context readings show only on active roster rows and the running detail", () => {
  const active = view(run("active"));
  const hot = view(run("hot", { label: "Deep scout" }));
  const done = view(
    run("done", { label: "Final reviewer", state: "completed", finishedAt: 3_000 }),
  );
  const readings = new Map([
    [active.runId, { tokens: 84_000, window: 200_000 }],
    [hot.runId, { tokens: 170_000, window: 200_000 }],
    [done.runId, { tokens: 190_000, window: 200_000 }],
  ]);
  const shown = activeSubagentContextUsage([active, hot, done], readings);

  const roster = renderToStaticMarkup(
    <SubagentRoster
      runs={[active, hot, done]}
      selectedRunId={active.runId}
      onSelect={() => undefined}
      contextUsageByRunId={shown}
    />,
  );
  assert.match(
    roster,
    /aria-label="Code scout, scout, Running, context 42 percent, 84K of 200K tokens"/u,
  );
  assert.match(roster, /title="Context window: 84K \/ 200K tokens \(42%\)"/u);
  assert.match(roster, /title="Context window: 170K \/ 200K tokens \(85%\)"/u);
  assert.match(roster, /aria-label="Final reviewer, scout, Done"/u);
  assert.doesNotMatch(roster, /data-subagent-context-usage="done"/u);
  assert.doesNotMatch(roster, /95%/u);

  const detail = renderToStaticMarkup(
    <SubagentDetail run={active.snapshot!} contextUsage={shown.get(active.runId)} />,
  );
  assert.match(detail, /Context window: 84K \/ 200K tokens \(42%\)/u);
  const withoutReading = renderToStaticMarkup(<SubagentDetail run={done.snapshot!} />);
  assert.doesNotMatch(withoutReading, /Context window:/u);
});

test("presentation-only saving and stale states stay visible without rewriting protocol state", () => {
  const active = view(run("active", { updatedAt: 1_000 }));
  const done = view(
    run("done", {
      state: "completed",
      activity: undefined,
      finishedAt: 2_000,
      terminalMarkdown: "Done.",
    }),
  );
  const presentations = new Map([
    [active.runId, { state: "stale_active", label: "Still running; last update 45s ago" } as const],
    [
      done.runId,
      { state: "saving", label: "Saving subagent result · child outcome: Done" } as const,
    ],
  ]);
  const roster = renderToStaticMarkup(
    <SubagentRoster
      runs={[active, done]}
      selectedRunId={active.runId}
      onSelect={() => undefined}
      presentationByRunId={presentations}
    />,
  );
  assert.match(roster, /data-subagent-presentation="stale_active"/u);
  assert.match(roster, /data-subagent-presentation="saving"/u);
  assert.match(roster, /Still running; last update 45s ago/u);
  assert.match(roster, /Saving subagent result/u);
  assert.equal(active.state, "running");
  assert.equal(done.state, "completed");

  const staleDetail = renderToStaticMarkup(
    <SubagentDetail run={active.snapshot!} presentation={presentations.get(active.runId)} />,
  );
  assert.match(staleDetail, /data-subagent-presentation="stale_active"/u);
  assert.match(staleDetail, /No recent update/u);

  const savingDetail = renderToStaticMarkup(
    <SubagentDetail run={done.snapshot!} presentation={presentations.get(done.runId)} />,
  );
  assert.match(savingDetail, /data-subagent-presentation="saving"/u);
  assert.match(savingDetail, /Recording subagent outcome/u);
  assert.match(savingDetail, /Done\. Aiden is waiting for this outcome/u);

  const delayedDetail = renderToStaticMarkup(
    <SubagentDetail
      run={done.snapshot!}
      presentation={{
        state: "save_delayed",
        label: "Save delayed · child outcome: Done",
      }}
    />,
  );
  assert.match(delayedDetail, /data-subagent-presentation="save_delayed"/u);
  assert.match(delayedDetail, /Outcome not yet saved/u);
  assert.match(delayedDetail, /Done\. This outcome has not appeared/u);
});

test("a stuck helper offers Stop inside its No recent update notice, once", () => {
  const stuck = v2Run({ runId: "stuck", label: "Slow scout", updatedAt: 1_000 });
  const stale = { state: "stale_active", label: "Still running; last update 45s ago" } as const;
  const detail = renderToStaticMarkup(
    <SubagentDetail run={stuck} presentation={stale} onStop={async () => undefined} />,
  );
  const stopButtons = detail.match(/aria-label="Stop subtree Slow scout"/gu) ?? [];
  assert.equal(stopButtons.length, 1);
  const notice = detail.indexOf("No recent update");
  const stop = detail.indexOf('aria-label="Stop subtree Slow scout"');
  const task = detail.indexOf("What it was asked");
  assert.ok(notice >= 0 && notice < stop && stop < task);

  // A helper that is updating normally keeps its Stop in the ordinary controls row.
  const fresh = renderToStaticMarkup(
    <SubagentDetail
      run={stuck}
      presentation={{ state: "active", label: "Working" }}
      onStop={async () => undefined}
    />,
  );
  assert.equal((fresh.match(/aria-label="Stop subtree Slow scout"/gu) ?? []).length, 1);
  assert.doesNotMatch(fresh, /No recent update/u);
});

test("a stopped helper without a report shows its warning once, with no Result or Latest activity", () => {
  let now = 1_000;
  const projector = new SubagentEventProjector({
    generationId: "generation-1",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    modelId: "test-model",
    now: () => now,
  });
  projector.begin(
    { runId: "stopped", groupId: "generation-1:group-1", childId: "child-stopped" },
    { role: "scout", label: "Bot scout", task: "Survey the repository." },
  );
  now += 1_000;
  projector.finish("stopped", {
    role: "scout",
    label: "Bot scout",
    status: "timed_out",
    summary: "",
    warning: "Stopped at the 60-minute limit for Bot replies.",
  });
  const snapshot = projector.snapshot()[0]!;

  const detail = renderToStaticMarkup(<SubagentDetail run={snapshot} />);
  assert.equal(
    (detail.match(/Stopped at the 60-minute limit for Bot replies\./gu) ?? []).length,
    1,
  );
  assert.doesNotMatch(detail, />Result</u);
  assert.doesNotMatch(detail, />Latest activity</u);

  // A stopped helper that did report keeps that report as its Result.
  const partial = renderToStaticMarkup(
    <SubagentDetail run={{ ...snapshot, terminalMarkdown: "Surveyed the first two packages." }} />,
  );
  assert.match(partial, />Result</u);
  assert.match(partial, /Surveyed the first two packages\./u);
  assert.doesNotMatch(partial, />Latest activity</u);
});

test("terminal-only handoff presentation ages from saving to delayed on the panel clock", () => {
  const snapshot = v2Run({
    state: "failed",
    activity: undefined,
    updatedAt: 10_000,
    finishedAt: 10_000,
    terminalMarkdown: "Failed report",
  });
  const originalNow = Date.now;
  try {
    Date.now = () => 20_000;
    const saving = renderToStaticMarkup(
      <SubagentsPanel
        chatId="chat-1"
        workspaceId="workspace-1"
        runs={[view(snapshot)]}
        handoffSnapshots={[snapshot]}
        selectedRunId={snapshot.runId}
      />,
    );
    assert.match(saving, /Saving subagent result · child outcome: Failed/u);
    assert.match(saving, /data-subagent-presentation="saving"/u);

    Date.now = () => 140_000;
    const delayed = renderToStaticMarkup(
      <SubagentsPanel
        chatId="chat-1"
        workspaceId="workspace-1"
        runs={[view(snapshot)]}
        handoffSnapshots={[snapshot]}
        selectedRunId={snapshot.runId}
      />,
    );
    assert.match(delayed, /Save delayed · child outcome: Failed/u);
    assert.match(delayed, /data-subagent-presentation="save_delayed"/u);
  } finally {
    Date.now = originalNow;
  }

  const panelSource = readFileSync(new URL("./subagents-panel.tsx", import.meta.url), "utf8");
  assert.match(panelSource, /state === "saving"/u);
  assert.match(panelSource, /!hasActiveRuns && !hasUndelayedHandoff/u);
  assert.doesNotMatch(panelSource, /!hasActiveRuns && handoffSnapshots\.length === 0/u);
});

test("loaded detail shows refresh progress and preserves last activity after failure", () => {
  const snapshot = v2Run({
    state: "completed",
    activity: undefined,
    finishedAt: 3_000,
    terminalMarkdown: "Last available report",
  });
  const refreshing = renderToStaticMarkup(
    <SubagentDetail run={snapshot} refreshing refreshError="stale failure" />,
  );
  assert.match(refreshing, /data-subagent-detail-refreshing="true"/u);
  assert.match(refreshing, /Refreshing saved activity…/u);
  assert.match(refreshing, /Last available report/u);
  assert.doesNotMatch(refreshing, /Showing the last available activity/u);

  const failed = renderToStaticMarkup(
    <SubagentDetail
      run={snapshot}
      refreshError="transport failed"
      onRetryRefresh={() => undefined}
    />,
  );
  assert.match(failed, /data-subagent-detail-refresh-error="true"/u);
  assert.match(failed, /Showing the last available activity/u);
  assert.match(failed, /Retry refresh/u);
  assert.match(failed, /Last available report/u);
  assert.doesNotMatch(failed, /transport failed/u);
});

test("saved refresh presentation is suppressed for a reference-less live run", () => {
  const snapshot = v2Run({
    state: "running",
    finishedAt: undefined,
    terminalMarkdown: undefined,
    latestText: "Live activity remains visible",
  });
  const liveView = view(snapshot);
  const live = renderToStaticMarkup(
    <SubagentsPanel
      chatId="chat-1"
      workspaceId="workspace-1"
      runs={[liveView]}
      selectedRunId={snapshot.runId}
      detailLoading
      detailError="history unavailable"
    />,
  );
  assert.match(live, /Live activity remains visible/u);
  assert.doesNotMatch(live, /data-subagent-detail-refresh/u);
  assert.doesNotMatch(live, /Refreshing saved activity/u);
  assert.doesNotMatch(live, /Showing the last available activity/u);

  const savedView = { ...liveView, referenceMessageId: "message-1" };
  const saved = renderToStaticMarkup(
    <SubagentsPanel
      chatId="chat-1"
      workspaceId="workspace-1"
      runs={[savedView]}
      selectedRunId={snapshot.runId}
      detailLoading
    />,
  );
  assert.match(saved, /data-subagent-detail-refreshing="true"/u);
});

test("owner-provided stop pending survives detail selection and remount", () => {
  const stopping = v2Run({ runId: "stopping", childId: "child-stopping", label: "Stopping scout" });
  const sibling = v2Run({ runId: "sibling", childId: "child-sibling", label: "Sibling scout" });
  const render = (selectedRunId: string) =>
    renderToStaticMarkup(
      <SubagentsPanel
        chatId="chat-1"
        workspaceId="workspace-1"
        runs={[view(stopping), view(sibling)]}
        selectedRunId={selectedRunId}
        stopPendingRunIds={["stopping"]}
        onStopRun={() => undefined}
      />,
    );

  const first = render("stopping");
  assert.match(first, />Stopping…</u);
  assert.match(first, /data-subagent-presentation="stopping"/u);
  assert.match(first, /aria-label="Stopping Stopping scout"/u);
  assert.match(first, /aria-busy="true"/u);
  assert.match(first, /disabled=""/u);
  assert.match(render("sibling"), /aria-label="Stop subtree Sibling scout"/u);
  assert.doesNotMatch(render("sibling"), /aria-label="Stopping Sibling scout"/u);
  const remounted = render("stopping");
  assert.match(remounted, />Stopping…</u);
  assert.match(remounted, /disabled=""/u);

  const compactRoster = renderToStaticMarkup(
    <SubagentsPanel
      chatId="chat-1"
      workspaceId="workspace-1"
      runs={[view(stopping), view(sibling)]}
      selectedRunId="stopping"
      stopPendingRunIds={["stopping"]}
      compact
    />,
  );
  assert.match(compactRoster, /data-subagents-layout="compact"/u);
  assert.match(compactRoster, /data-subagent-presentation="stopping"/u);
  assert.match(compactRoster, />Stopping…</u);
});

test("owner-provided Stop failures survive selection and detail remount", () => {
  const failed = v2Run({ runId: "failed-stop", childId: "child-failed", label: "Code scout" });
  const sibling = v2Run({ runId: "sibling", childId: "child-sibling", label: "Sibling scout" });
  const render = (selectedRunId: string) =>
    renderToStaticMarkup(
      <SubagentsPanel
        chatId="chat-1"
        workspaceId="workspace-1"
        runs={[view(failed), view(sibling)]}
        selectedRunId={selectedRunId}
        stopErrorsByRunId={{ "failed-stop": "Stop service unavailable." }}
        onStopRun={() => undefined}
      />,
    );

  const first = render("failed-stop");
  assert.match(first, /Stop service unavailable\./u);
  assert.doesNotMatch(first, /role="alert"/u);
  assert.doesNotMatch(render("sibling"), /Stop service unavailable\./u);
  assert.match(render("failed-stop"), /data-subagent-control-error="true"/u);
});

test("the roster renders strict V2 nesting as an expanded semantic tree with roving focus", () => {
  const parent = v2Run({
    runId: "parent",
    childId: "child-parent",
    label: "Parent planner",
    role: "planner",
    state: "completed",
    finishedAt: 3_000,
  });
  const child = v2Run({
    runId: "nested",
    childId: "child-nested",
    groupId: "parent:nested-1",
    label: "Nested scout",
    parentRunId: "parent",
    depth: 2,
    state: "running",
    activity: "Inspecting nested evidence",
    finishedAt: undefined,
  });
  const markup = renderToStaticMarkup(
    <SubagentRoster
      runs={[view(parent), view(child)]}
      selectedRunId="nested"
      onSelect={() => undefined}
    />,
  );
  assert.match(markup, /role="tree"/u);
  assert.match(markup, /role="treeitem" aria-level="1"[^>]*data-subagent-treeitem="parent"/u);
  assert.match(markup, /role="treeitem" aria-level="2"[^>]*data-subagent-treeitem="nested"/u);
  assert.match(markup, /aria-expanded="true"/u);
  assert.match(markup, /role="group" aria-label="Children of Parent planner"/u);
  assert.match(markup, /Parent planner, planner, Done, 1 active descendant/u);
  assert.match(markup, />1 active · Done</u);
  assert.match(markup, /data-subagent-run-id="nested" tabindex="0"/u);
  assert.match(markup, /data-subagent-run-id="parent" tabindex="-1"/u);
});

test("depth-2 stop is node-only while depth-1 stop is explicitly cascading", () => {
  const nested = v2Run({
    runId: "nested",
    childId: "child-nested",
    parentRunId: "parent",
    depth: 2,
  });
  const rootMarkup = renderToStaticMarkup(
    <SubagentDetail run={v2Run()} onStop={() => undefined} />,
  );
  const nestedMarkup = renderToStaticMarkup(
    <SubagentDetail run={nested} onStop={() => undefined} />,
  );
  assert.match(rootMarkup, /aria-label="Stop subtree Code scout"/u);
  assert.match(nestedMarkup, /aria-label="Stop subagent Code scout"/u);
  assert.doesNotMatch(rootMarkup + nestedMarkup, /aria-label="Retry Code scout"/u);
});

test("mounted narrow tree keeps the selected semantic treeitem focused across live revisions", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const snapshots = (revision: number) => {
    const parent = v2Run({
      runId: "mounted-parent",
      childId: "child-mounted-parent",
      label: "Mounted parent",
      state: "completed",
      finishedAt: 3_000,
      revision,
    });
    const child = v2Run({
      runId: "mounted-child",
      childId: "child-mounted-child",
      groupId: "mounted-parent:nested-1",
      label: "Mounted child",
      parentRunId: "mounted-parent",
      depth: 2,
      state: "running",
      finishedAt: undefined,
      revision,
    });
    return [view(parent), view(child)];
  };
  const render = (revision: number) =>
    flushSync(() => {
      root.render(
        <SubagentsPanel
          chatId="chat-1"
          workspaceId="workspace-1"
          runs={snapshots(revision)}
          selectedRunId="mounted-child"
          compact
        />,
      );
    });

  try {
    render(1);
    const panel = Array.from(mounted.container.getElementsByTagName("div")).find(
      (element) => element.getAttribute("data-subagents-layout") === "compact",
    );
    assert.ok(panel, "compact panel mounts inside the owner focus boundary");
    const tree = Array.from(mounted.container.getElementsByTagName("div")).find(
      (element) => element.getAttribute("role") === "tree",
    );
    assert.equal(tree?.getAttribute("aria-label"), "Subagent run hierarchy");
    const treeitems = Array.from(mounted.container.getElementsByTagName("button")).filter(
      (element) => element.getAttribute("role") === "treeitem",
    ) as HTMLElement[];
    assert.equal(treeitems.length, 2);
    assert.deepEqual(
      treeitems.map((element) => element.getAttribute("aria-level")),
      ["1", "2"],
    );
    const child = treeitems.find(
      (element) => element.getAttribute("data-subagent-run-id") === "mounted-child",
    )!;
    assert.equal(child.getAttribute("tabindex"), "0");
    child.focus();
    render(2);
    assert.equal(
      mounted.document.activeElement?.getAttribute("data-subagent-run-id"),
      "mounted-child",
      "a live revision preserves the selected treeitem node and focus",
    );
  } finally {
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    mounted.restore();
    releaseMountedDomTest();
  }
});

test("saved detail revisits stay loading until a request succeeds or fails", () => {
  assert.equal(subagentDetailPendingLoading(true, false, true, null), true);
  assert.equal(subagentDetailPendingLoading(true, false, false, null), false);
  assert.equal(subagentDetailPendingLoading(true, false, true, "unavailable"), false);
  assert.equal(subagentDetailPendingLoading(true, true, false, null), false);
  assert.equal(subagentDetailPendingLoading(false, false, false, null), false);

  const archived = view(
    run("saved", {
      state: "completed",
      finishedAt: 3_000,
    }),
  );
  archived.snapshot = undefined;
  archived.source = "message";
  assert.deepEqual(subagentPanelSelectionState([archived], null, true, false, null), {
    runId: "saved",
    loading: true,
  });
  assert.deepEqual(subagentPanelSelectionState([archived], "saved", true, false, null), {
    runId: "saved",
    loading: false,
  });
  assert.deepEqual(subagentPanelSelectionState([archived], null, true, false, "unavailable"), {
    runId: "saved",
    loading: false,
  });
});

test("detail focus follows async replacement only while the detail region owns it", () => {
  const archived = view(
    run("saved", {
      state: "completed",
      finishedAt: 3_000,
    }),
  );
  const initialLoading = subagentDetailFocusFrame(archived, false, true, 1);
  const initialFailure = subagentDetailFocusFrame(archived, false, false, 1);
  const retryLoading = subagentDetailFocusFrame(archived, false, true, 2);
  const retryFailure = subagentDetailFocusFrame(archived, false, false, 2);
  const secondRetryLoading = subagentDetailFocusFrame(archived, false, true, 3);
  const delayedSuccess = subagentDetailFocusFrame(archived, true, false, 3);

  assert.equal(
    shouldRestoreSubagentDetailFocus(true, initialLoading, initialFailure),
    true,
    "a failed initial load replaces the focused pending detail",
  );
  assert.equal(
    shouldRestoreSubagentDetailFocus(true, initialFailure, retryLoading),
    true,
    "Retry removes its focused button when loading begins",
  );
  assert.equal(
    shouldRestoreSubagentDetailFocus(true, retryLoading, retryFailure),
    true,
    "a failed Retry keeps focus in the replacement detail",
  );
  assert.equal(
    shouldRestoreSubagentDetailFocus(true, secondRetryLoading, delayedSuccess),
    true,
    "a delayed success moves focus into the loaded replacement",
  );
  assert.equal(
    shouldRestoreSubagentDetailFocus(false, retryLoading, delayedSuccess),
    false,
    "roster focus in wide mode must not be stolen",
  );
  assert.equal(
    shouldRestoreSubagentDetailFocus(true, delayedSuccess, delayedSuccess),
    false,
    "live updates do not repeatedly refocus an unchanged loaded presentation",
  );
  assert.equal(shouldRestoreSubagentDetailFocus(true, null, initialLoading), false);
});

test("saved detail announcements cover loading, success, failure, and Retry without live duplication", () => {
  const loading = {
    ownerKey: subagentPanelOwnerKey("chat-1", "workspace-1"),
    runId: "saved",
    label: "Saved review",
    saved: true,
    presentation: "loading" as const,
  };
  const loaded = {
    ...loading,
    presentation: "loaded" as const,
    activity: "Reading a workspace file",
  };
  const unavailable = {
    ...loading,
    presentation: "unavailable" as const,
  };

  assert.equal(
    subagentDetailAnnouncement(null, loading),
    "Loading saved activity for Saved review.",
  );
  assert.equal(
    subagentDetailAnnouncement(loading, loaded),
    "Saved activity loaded for Saved review. Reading a workspace file.",
  );
  assert.equal(
    subagentDetailAnnouncement(loading, unavailable),
    "Could not load saved activity for Saved review. Retry is available.",
  );
  assert.equal(
    subagentDetailAnnouncement(unavailable, loading),
    "Retrying saved activity for Saved review.",
  );
  const refreshing = { ...loaded, presentation: "refreshing" as const };
  const refreshFailed = { ...loaded, presentation: "refresh_failed" as const };
  assert.equal(
    subagentDetailAnnouncement(loaded, refreshing),
    "Refreshing saved activity for Saved review.",
  );
  assert.equal(
    subagentDetailAnnouncement(refreshing, refreshFailed),
    "Could not refresh saved activity for Saved review. Showing the last available activity. Retry is available.",
  );
  assert.equal(
    subagentDetailAnnouncement(null, refreshFailed),
    "Could not refresh saved activity for Saved review. Showing the last available activity. Retry is available.",
  );
  assert.equal(subagentDetailAnnouncement(refreshFailed, refreshFailed), null);
  assert.equal(
    subagentDetailAnnouncement(refreshFailed, refreshing),
    "Retrying saved activity for Saved review.",
  );
  assert.equal(
    subagentDetailAnnouncement(refreshing, loaded),
    "Saved activity refreshed for Saved review. Reading a workspace file.",
  );
  const stopping = {
    ...loaded,
    saved: false,
    presentation: "stopping" as const,
  };
  const stopFailed = { ...stopping, presentation: "stop_failed" as const };
  assert.equal(subagentDetailAnnouncement(loaded, stopping), "Stopping Saved review.");
  assert.equal(subagentDetailAnnouncement(stopping, stopping), null);
  assert.equal(
    subagentDetailAnnouncement(stopping, stopFailed),
    "Could not stop Saved review. Try again if the run is still available.",
  );

  const saving = {
    ...loaded,
    saved: false,
    presentation: "saving" as const,
    statusLabel: "Saving subagent result · child outcome: Failed",
  };
  const delayed = {
    ...saving,
    presentation: "save_delayed" as const,
    statusLabel: "Save delayed · child outcome: Failed",
  };
  assert.equal(
    subagentDetailAnnouncement(loaded, saving),
    "Saved review: Saving subagent result · child outcome: Failed.",
  );
  assert.equal(subagentDetailAnnouncement(saving, saving), null);
  assert.equal(
    subagentDetailAnnouncement(saving, delayed),
    "Saved review: Save delayed · child outcome: Failed.",
  );
  assert.equal(subagentDetailAnnouncement(delayed, delayed), null);
  assert.equal(
    subagentDetailAnnouncement(loaded, {
      ...loaded,
      activity: "Writing a bounded report",
    }),
    null,
    "live activity is owned by the provider-level batched announcer",
  );
  assert.equal(
    subagentDetailAnnouncement(
      {
        ...loaded,
        saved: false,
      },
      {
        ...loaded,
        saved: true,
      },
    ),
    null,
    "an already-loaded live detail becoming saved is a silent ownership handoff, not a retry",
  );
  assert.equal(
    subagentDetailAnnouncement(loading, {
      ...loaded,
      ownerKey: subagentPanelOwnerKey("chat-2", "workspace-1"),
    }),
    null,
    "an owner change must not announce the previous chat's transition",
  );
});

test("an inactive detail does not consume a saved refresh failure announcement", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const snapshot = v2Run({
    runId: "saved-inactive",
    childId: "child-saved-inactive",
    state: "completed",
    finishedAt: 4_000,
    terminalMarkdown: "Last saved result",
  });
  const savedView = { ...view(snapshot), referenceMessageId: "message-saved-inactive" };
  const announcements: string[] = [];
  const render = (active: boolean, detailLoading: boolean, detailError: string | null) => {
    flushSync(() => {
      root.render(
        <SubagentsPanel
          chatId="chat-inactive"
          workspaceId="workspace-1"
          runs={[savedView]}
          selectedRunId={snapshot.runId}
          selectedRunSnapshot={snapshot}
          active={active}
          detailLoading={detailLoading}
          detailError={detailError}
          onDetailAnnouncement={(_ownerKey, message) => announcements.push(message)}
        />,
      );
    });
  };

  try {
    render(true, false, null);
    await new Promise((resolve) => setTimeout(resolve, 10));
    render(false, true, null);
    render(false, false, "history unavailable");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(announcements, []);

    render(true, false, "history unavailable");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(announcements, [
      "Could not refresh saved activity for Code scout. Showing the last available activity. Retry is available.",
    ]);
  } finally {
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    mounted.restore();
    releaseMountedDomTest();
  }
});

test("a promoted selected detail remains loaded during persistence handoff", () => {
  const terminal = run("saved", {
    label: "Saved reviewer",
    role: "reviewer",
    revision: 7,
    state: "completed",
    activity: "Writing a bounded report",
    finishedAt: 3_000,
    updatedAt: 3_000,
  });
  const promoted = {
    ...view(terminal),
    referenceMessageId: "message-1",
  };

  assert.equal(
    subagentDetailPresentation(promoted.runId === "saved", promoted.snapshot !== undefined, false),
    "loaded",
  );
});

test("activity labels and the single live summary announce meaningful progress", () => {
  const reading = view(run("reading", { activity: "Reading a workspace file" }));
  const queued = view(
    run("queued", {
      label: "Queued review",
      state: "queued",
      activity: "Waiting for an execution slot",
    }),
  );

  assert.equal(
    subagentStatusLabel("running", reading.snapshot?.activity),
    "Reading a workspace file",
  );
  assert.equal(subagentStatusLabel("queued", queued.snapshot?.activity), "Queued");
  assert.equal(
    subagentLiveSummary([reading, queued]),
    "2 active subagents: 1 running, 1 queued; 0 done. Latest active update: Queued review, Queued.",
  );
  assert.equal(
    subagentSnapshotLiveSummary([reading.snapshot!, queued.snapshot!]),
    "2 active subagents: 1 running, 1 queued; 0 done. Latest active update: Queued review, Queued.",
  );
  assert.equal(
    subagentSnapshotLiveSummary([queued.snapshot!, reading.snapshot!]),
    subagentSnapshotLiveSummary([reading.snapshot!, queued.snapshot!]),
  );
  const sameLabelA = run("same-label-a", {
    label: "Same label",
    activity: "Reading a workspace file",
  });
  const sameLabelB = run("same-label-b", {
    label: "Same label",
    activity: "Searching workspace text",
  });
  assert.equal(
    subagentSnapshotLiveSummary([sameLabelA, sameLabelB]),
    subagentSnapshotLiveSummary([sameLabelB, sameLabelA]),
  );
  assert.match(
    subagentSnapshotLiveSummary([sameLabelA, sameLabelB]),
    /Latest active update: Same label, Searching workspace text\.$/u,
  );
  const composedLabel = run("unicode-a", {
    label: "é",
    activity: "Reading a workspace file",
  });
  const decomposedLabel = run("unicode-b", {
    label: "e\u0301",
    activity: "Searching workspace text",
  });
  assert.equal(
    subagentSnapshotLiveSummary([composedLabel, decomposedLabel]),
    subagentSnapshotLiveSummary([decomposedLabel, composedLabel]),
  );
  assert.equal(subagentSnapshotLiveSummaryIsTerminal([reading.snapshot!, queued.snapshot!]), false);
  assert.equal(
    subagentSnapshotLiveSummaryIsTerminal([run("done", { state: "completed", finishedAt: 3_000 })]),
    true,
  );
});

test("overview and terminal summaries preserve attention and exact outcomes", () => {
  const completed = run("completed", {
    label: "Private successful task",
    state: "completed",
    finishedAt: 3_000,
  });
  const failed = run("failed", {
    label: "Private failed task",
    state: "failed",
    error: "This error must not reach the live region.",
    finishedAt: 3_000,
  });
  const timedOut = run("timed-out", {
    state: "timed_out",
    finishedAt: 3_000,
  });
  const interrupted = run("interrupted", {
    state: "interrupted",
    finishedAt: 3_000,
  });
  const stopped = v2Run({
    runId: "stopped",
    state: "stopped",
    finishedAt: 3_000,
  });
  const unknown = v2Run({
    runId: "unknown",
    state: "unknown",
    finishedAt: 3_000,
  });

  assert.equal(subagentSnapshotLiveSummary([completed]), "0 active subagents; 1 done.");
  assert.equal(subagentSnapshotLiveSummary([failed]), "0 active subagents; 1 failed.");
  assert.equal(subagentSnapshotLiveSummary([timedOut]), "0 active subagents; 1 failed.");
  assert.equal(subagentSnapshotLiveSummary([interrupted]), "0 active subagents; 1 stopped.");
  assert.equal(subagentSnapshotLiveSummary([stopped]), "0 active subagents; 1 stopped.");
  assert.equal(subagentSnapshotLiveSummary([unknown]), "0 active subagents; 1 stopped.");
  const mixed = subagentSnapshotLiveSummary([
    completed,
    failed,
    timedOut,
    interrupted,
    stopped,
    unknown,
  ]);
  assert.equal(mixed, "0 active subagents; 2 failed; 3 stopped; 1 done.");
  assert.equal(subagentLiveSummary([view(failed)]), "0 active subagents; 1 failed.");
  const needsAttention = view(
    v2Run({
      runId: "attention",
      state: "needs_attention",
      activity: "Approval required",
      finishedAt: undefined,
    }),
  );
  assert.deepEqual(subagentOverviewSummary([needsAttention, view(failed), view(completed)]), {
    primary: "1 waiting on you",
    secondary: "1 failed · 1 done",
    ariaLabel: "1 waiting on you, 1 failed, 1 done",
  });
  const activeWithNewerTerminal = run("older-active", {
    updatedAt: 2_000,
    activity: "Reading a workspace file",
  });
  assert.match(
    subagentSnapshotLiveSummary([
      activeWithNewerTerminal,
      run("newer-failure", { state: "failed", updatedAt: 4_000, finishedAt: 4_000 }),
    ]),
    /Latest active update: Code scout, Reading a workspace file\.$/u,
  );
  assert.equal(
    subagentSnapshotLiveSummaryIsTerminal([
      completed,
      failed,
      timedOut,
      interrupted,
      stopped,
      unknown,
    ]),
    true,
  );
  // Only a helper that completed counts as done; failures and stops never do.
  assert.doesNotMatch(
    subagentSnapshotLiveSummary([failed, timedOut, interrupted, stopped, unknown]),
    /\bdone\b/u,
  );
  assert.doesNotMatch(mixed, /Private|error|Users/u);
});

test("terminal activity flushes when the same owner clears before the live debounce", () => {
  const tasks = new Map<number, () => void>();
  const published: string[] = [];
  let timerId = 0;
  const coordinator = new SubagentLiveAnnouncementCoordinator(
    (announcement) => published.push(announcement),
    (callback) => {
      const id = ++timerId;
      tasks.set(id, callback);
      return id;
    },
    (timer) => tasks.delete(timer as number),
  );
  const terminalSummary = "0 active subagents; 1 done.";

  coordinator.update("chat-1", terminalSummary, true);
  assert.deepEqual(published, []);
  assert.equal(tasks.size, 1);

  coordinator.update("chat-1", "", false);
  assert.deepEqual(published, [terminalSummary]);
  assert.equal(tasks.size, 0, "the canceled timer must not announce the terminal sentence twice");
  coordinator.dispose();
});

test("owner changes suppress pending terminal activity and debounce only the new owner", () => {
  const tasks = new Map<number, () => void>();
  const published: string[] = [];
  let timerId = 0;
  const coordinator = new SubagentLiveAnnouncementCoordinator(
    (announcement) => published.push(announcement),
    (callback) => {
      const id = ++timerId;
      tasks.set(id, callback);
      return id;
    },
    (timer) => tasks.delete(timer as number),
  );
  const staleTerminalSummary = "0 active subagents; 1 done.";
  const newOwnerSummary = "1 active subagent; 0 done. New scout: Working.";

  coordinator.update("chat-1", staleTerminalSummary, true);
  coordinator.update("chat-2", newOwnerSummary, false);
  assert.deepEqual(published, [""], "owner change clears the previous owner's live region");
  assert.equal(tasks.size, 1, "only the new owner's debounce remains");

  for (const callback of tasks.values()) callback();
  assert.deepEqual(published, ["", newOwnerSummary]);
  assert.doesNotMatch(published.join(" "), /1 done/u);
  coordinator.dispose();
});

test("an A terminal snapshot cannot be reassigned or announced after navigating to empty B", () => {
  const tasks = new Map<number, () => void>();
  const published: string[] = [];
  let timerId = 0;
  const coordinator = new SubagentLiveAnnouncementCoordinator(
    (announcement) => published.push(announcement),
    (callback) => {
      const id = ++timerId;
      tasks.set(id, callback);
      return id;
    },
    (timer) => tasks.delete(timer as number),
  );
  const terminalA = run("done-a", {
    chatId: "chat-a",
    workspaceId: "workspace-1",
    state: "completed",
    finishedAt: 3_000,
  });

  coordinator.update(
    subagentPanelOwnerKey("chat-a", "workspace-1"),
    subagentSnapshotLiveSummary([terminalA]),
    true,
  );
  const bSnapshots = mergeSubagentSnapshots([], [terminalA], {
    chatId: "chat-b",
    workspaceId: "workspace-1",
  });
  assert.deepEqual(bSnapshots, [], "the provider ingestion boundary must reject A's snapshot");
  coordinator.update(
    subagentPanelOwnerKey("chat-b", "workspace-1"),
    bSnapshots.length > 0 ? subagentSnapshotLiveSummary(bSnapshots) : "",
    subagentSnapshotLiveSummaryIsTerminal(bSnapshots),
  );

  assert.deepEqual(published, [""], "navigation clears the region without announcing A as B");
  assert.equal(tasks.size, 0);
  assert.doesNotMatch(published.join(" "), /1 done/u);
  coordinator.dispose();
});

test("saved-detail lifecycle shares the coordinator without being overwritten by live activity", () => {
  const tasks = new Map<number, () => void>();
  const published: string[] = [];
  let timerId = 0;
  const coordinator = new SubagentLiveAnnouncementCoordinator(
    (announcement) => published.push(announcement),
    (callback) => {
      const id = ++timerId;
      tasks.set(id, callback);
      return id;
    },
    (timer) => tasks.delete(timer as number),
  );
  const owner = subagentPanelOwnerKey("chat-1", "workspace-1");
  const runNext = () => {
    const entry = tasks.entries().next().value as [number, () => void] | undefined;
    assert.ok(entry, "expected a queued shared announcement");
    tasks.delete(entry[0]);
    entry[1]();
  };

  coordinator.update(owner, "1 active subagent; 0 done. Scout: Reading.", false);
  coordinator.announceDetail(owner, "Loading saved activity for Saved review.");
  coordinator.update(owner, "1 active subagent; 0 done. Scout: Writing.", false);
  assert.equal(tasks.size, 1, "detail and live activity use one serialized debounce");

  runNext();
  assert.deepEqual(published, ["Loading saved activity for Saved review."]);
  assert.equal(tasks.size, 1, "the latest live summary remains queued after the detail message");
  runNext();
  assert.deepEqual(published, [
    "Loading saved activity for Saved review.",
    "1 active subagent; 0 done. Scout: Writing.",
  ]);

  coordinator.announceDetail(owner, "Retrying saved activity for Saved review.");
  coordinator.update(subagentPanelOwnerKey("chat-2", "workspace-1"), "", false);
  assert.equal(tasks.size, 0, "an owner change discards the old detail lifecycle message");
  assert.equal(published[published.length - 1], "");
  coordinator.dispose();
});

test("live-to-persisted chip focus waits by run ID and never overrides moved focus", () => {
  const inside = {} as Node;
  let focused = "";
  const chip = (runId: string, isConnected: boolean): SubagentChipFocusTarget => ({
    dataset: { subagentChipRunId: runId },
    isConnected,
    contains: (target) => target === inside,
    focus: () => {
      focused = runId;
    },
  });
  const oldLiveChip = chip("run-1", true);
  const replacementChip = chip("run-1", true);
  const capture = captureSubagentChipFocus(oldLiveChip);
  const body = {};
  const documentElement = {};

  assert.deepEqual(
    resolveSubagentChipFocusHandoff(
      capture,
      oldLiveChip,
      [body, documentElement],
      [replacementChip],
    ),
    { action: "retain" },
    "a still-connected live chip keeps its own focus",
  );
  assert.equal(retainSubagentChipFocusAfterPointerDown(capture, inside), capture);
  assert.equal(retainSubagentChipFocusAfterPointerDown(capture, {} as Node), null);

  oldLiveChip.isConnected = false;
  assert.deepEqual(
    resolveSubagentChipFocusHandoff(capture, body, [body, documentElement], []),
    { action: "retain" },
    "identity survives the render gap before persistence mounts a replacement",
  );
  const handoff = resolveSubagentChipFocusHandoff(
    capture,
    body,
    [body, documentElement],
    [chip("other", true), replacementChip],
  );
  assert.equal(handoff.action, "focus");
  if (handoff.action === "focus") handoff.target.focus({ preventScroll: true });
  assert.equal(focused, "run-1");

  assert.deepEqual(
    resolveSubagentChipFocusHandoff(
      capture,
      { moved: true },
      [body, documentElement],
      [replacementChip],
    ),
    { action: "clear" },
    "a connected destination chosen by the user always wins",
  );
});

test("detail growth follows untouched live updates and preserves user navigation", () => {
  const previous = { runId: "run-1", revision: 1 };
  assert.equal(
    subagentDetailGrowthAction(previous, { runId: "run-1", revision: 2 }, false),
    "follow",
  );
  assert.equal(
    subagentDetailGrowthAction(previous, { runId: "run-1", revision: 2 }, true),
    "measure",
  );
  assert.equal(
    subagentDetailGrowthAction(previous, { runId: "run-2", revision: 1 }, false),
    "reset",
  );
  assert.equal(subagentDetailIsAwayFromLatest(1_000, 400, 200), true);
  assert.equal(subagentDetailIsAwayFromLatest(1_000, 400, 560), false);
});

test("mounted SubagentDetail resets to top on runId change, honors OS reduced motion on jump to latest, and guards Stop", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const { Window } = await import("happy-dom");
  const happyWindow = new Window({
    url: "http://localhost/",
    settings: {
      disableJavaScriptFileLoading: true,
      disableJavaScriptEvaluation: true,
      disableCSSFileLoading: true,
      disableIframePageLoading: true,
      handleDisabledFileLoadingAsSuccess: true,
    },
  });
  const resizeCallbacks: Array<(entries: ResizeObserverEntry[]) => void> = [];
  class FakeResizeObserver {
    private readonly callback: (entries: ResizeObserverEntry[]) => void;
    constructor(callback: (entries: ResizeObserverEntry[]) => void) {
      this.callback = callback;
      resizeCallbacks.push(callback);
    }
    observe() {}
    unobserve() {}
    disconnect() {
      const index = resizeCallbacks.indexOf(this.callback);
      if (index >= 0) resizeCallbacks.splice(index, 1);
    }
  }
  const globals = [
    "window",
    "document",
    "navigator",
    "Node",
    "Element",
    "HTMLElement",
    "HTMLButtonElement",
    "HTMLDivElement",
    "SVGElement",
    "Event",
    "MouseEvent",
    "PointerEvent",
    "WheelEvent",
    "KeyboardEvent",
    "ResizeObserver",
    "matchMedia",
    "requestAnimationFrame",
    "cancelAnimationFrame",
  ] as const;
  const previous = new Map<PropertyKey, PropertyDescriptor | undefined>(
    globals.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
  );
  let osReducedMotion = true;
  const matchMedia = (query: string) => ({
    matches: query === "(prefers-reduced-motion: reduce)" ? osReducedMotion : false,
    media: query,
    onchange: null,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    addListener: () => undefined,
    removeListener: () => undefined,
    dispatchEvent: () => false,
  });
  const source = happyWindow as unknown as Record<string, unknown>;
  for (const key of globals) {
    if (key === "ResizeObserver") {
      Object.defineProperty(globalThis, key, {
        configurable: true,
        writable: true,
        value: FakeResizeObserver,
      });
      continue;
    }
    if (key === "matchMedia") {
      Object.defineProperty(globalThis, key, {
        configurable: true,
        writable: true,
        value: matchMedia,
      });
      continue;
    }
    if (key === "requestAnimationFrame") {
      Object.defineProperty(globalThis, key, {
        configurable: true,
        writable: true,
        value: () => 1,
      });
      continue;
    }
    if (key === "cancelAnimationFrame") {
      Object.defineProperty(globalThis, key, {
        configurable: true,
        writable: true,
        value: () => undefined,
      });
      continue;
    }
    const value = source[key];
    if (value === undefined) continue;
    Object.defineProperty(globalThis, key, {
      configurable: true,
      writable: true,
      value:
        typeof value === "function" && /^[a-z]/u.test(key)
          ? (value as (...args: unknown[]) => unknown).bind(happyWindow)
          : value,
    });
  }
  Object.defineProperty(happyWindow, "matchMedia", {
    configurable: true,
    writable: true,
    value: matchMedia,
  });
  Object.defineProperty(happyWindow, "requestAnimationFrame", {
    configurable: true,
    writable: true,
    value: () => 1,
  });
  Object.defineProperty(happyWindow, "cancelAnimationFrame", {
    configurable: true,
    writable: true,
    value: () => undefined,
  });

  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const { fireEvent } = await import("@testing-library/react");
  const containerNode = happyWindow.document.createElement("div");
  happyWindow.document.body.appendChild(containerNode);
  const container = containerNode as unknown as HTMLElement;
  const root = createRoot(container);
  let unhandledRejection: unknown = null;
  const onUnhandledRejection = (reason: unknown) => {
    unhandledRejection = reason;
  };
  process.on("unhandledRejection", onUnhandledRejection);

  try {
    let scrollHeight = 1_000;
    const clientHeight = 300;
    const scrollToCalls: Array<{ top?: number; behavior?: ScrollBehavior }> = [];
    const stopCalls: string[] = [];
    const onStop = async (target: { runId: string }) => {
      stopCalls.push(target.runId);
      throw new Error("IPC stop failed");
    };

    const renderDetail = (
      snapshot: SubagentRunSnapshotV2,
      options: { stopPending?: boolean; stopError?: string | null } = {},
    ) => {
      flushSync(() => {
        root.render(
          <SubagentDetail
            run={snapshot}
            onStop={onStop}
            stopPending={options.stopPending ?? false}
            stopError={options.stopError ?? null}
            now={4_000}
          />,
        );
      });
    };

    renderDetail(v2Run({ runId: "detail-1", revision: 1 }));
    const scrollRegion = container.querySelector<HTMLDivElement>("[data-subagent-scroll-region]");
    assert.ok(scrollRegion);
    Object.defineProperty(scrollRegion, "scrollHeight", {
      configurable: true,
      get: () => scrollHeight,
    });
    Object.defineProperty(scrollRegion, "clientHeight", {
      configurable: true,
      get: () => clientHeight,
    });
    scrollRegion.scrollTo = ((options: ScrollToOptions) => {
      scrollToCalls.push({ top: options.top, behavior: options.behavior });
      if (typeof options.top === "number") scrollRegion.scrollTop = options.top;
    }) as typeof scrollRegion.scrollTo;

    assert.equal(scrollRegion.scrollTop, 0, "initial mount resets detail to top");
    scrollHeight = 1_200;
    flushSync(() => {
      for (const callback of resizeCallbacks) callback([]);
    });
    assert.equal(
      scrollRegion.scrollTop,
      0,
      "top reset leaves followGrowth disabled until live revision growth occurs",
    );

    renderDetail(v2Run({ runId: "detail-1", revision: 2 }));
    assert.equal(
      scrollRegion.scrollTop,
      1_200,
      "live revision growth on the same run follows to the latest content",
    );

    fireEvent.wheel(scrollRegion);
    scrollRegion.scrollTop = 100;
    fireEvent.scroll(scrollRegion);
    const jumpButton = container.querySelector<HTMLButtonElement>("[data-subagent-jump-latest]");
    assert.ok(jumpButton, "scrolling away after user navigation reveals Jump to latest");

    delete (happyWindow.document.documentElement as unknown as HTMLElement).dataset.reduceMotion;
    osReducedMotion = true;
    fireEvent.click(jumpButton);
    assert.deepEqual(
      scrollToCalls[scrollToCalls.length - 1],
      { top: 1_200, behavior: "auto" },
      "OS reduced motion disables smooth scrolling when dataset.reduceMotion is unset",
    );
    assert.equal(container.querySelector("[data-subagent-jump-latest]"), null);

    fireEvent.wheel(scrollRegion);
    scrollRegion.scrollTop = 100;
    fireEvent.scroll(scrollRegion);
    const secondJumpButton = container.querySelector<HTMLButtonElement>(
      "[data-subagent-jump-latest]",
    );
    assert.ok(secondJumpButton);
    (happyWindow.document.documentElement as unknown as HTMLElement).dataset.reduceMotion = "false";
    fireEvent.click(secondJumpButton);
    assert.deepEqual(
      scrollToCalls[scrollToCalls.length - 1],
      { top: 1_200, behavior: "smooth" },
      "explicit dataset.reduceMotion='false' keeps smooth scrolling",
    );

    renderDetail(v2Run({ runId: "detail-2", revision: 1 }));
    assert.equal(scrollRegion.scrollTop, 0, "switching runId resets SubagentDetail back to top");

    renderDetail(v2Run({ runId: "detail-2", revision: 1 }), { stopPending: true });
    const pendingStopButton = container.querySelector<HTMLButtonElement>(
      "[data-subagent-controls] button",
    );
    assert.ok(pendingStopButton);
    assert.equal(pendingStopButton.disabled, true);
    fireEvent.click(pendingStopButton);
    assert.deepEqual(stopCalls, [], "Stop ignores clicks while stopPending is true");

    renderDetail(v2Run({ runId: "detail-2", revision: 1 }), {
      stopPending: false,
      stopError: "Timed out",
    });
    const activeStopButton = container.querySelector<HTMLButtonElement>(
      "[data-subagent-controls] button",
    );
    assert.ok(activeStopButton);
    fireEvent.click(activeStopButton);
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.deepEqual(stopCalls, ["detail-2"]);
    assert.equal(unhandledRejection, null, "guarded Stop swallows rejected onStop promises");
    const controlError = container.querySelector("[data-subagent-control-error]");
    assert.ok(controlError);
    assert.match(controlError.textContent ?? "", /Subagent action failed/u);
    assert.match(controlError.textContent ?? "", /Timed out/u);
  } finally {
    process.off("unhandledRejection", onUnhandledRejection);
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    await happyWindow.happyDOM.close();
    for (const key of globals) {
      const descriptor = previous.get(key);
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
    releaseMountedDomTest();
  }
});

test("compact Back restores the externally selected roster row", () => {
  let focused = "";
  const buttons = [
    { dataset: { subagentRunId: "first" }, focus: () => (focused = "first") },
    {
      dataset: { subagentRunId: "selected" },
      focus: () => (focused = "selected"),
    },
  ];

  assert.equal(subagentDetailRestoreRunId({ runId: "selected" }), "selected");
  assert.equal(focusSubagentRosterRun(buttons, "selected"), true);
  assert.equal(focused, "selected");
  assert.equal(focusSubagentRosterRun(buttons, "missing"), false);
});

test("breakpoint changes restore detail and Back focus to deterministic semantic targets", () => {
  assert.equal(subagentPanelBreakpointFocusTarget(false, true, "detail"), "detail");
  assert.equal(subagentPanelBreakpointFocusTarget(true, false, "detail"), "detail");
  assert.equal(subagentPanelBreakpointFocusTarget(true, false, "back"), "roster");
  assert.equal(subagentPanelBreakpointFocusTarget(false, true, "roster"), "roster");
  assert.equal(subagentPanelBreakpointFocusTarget(false, false, "detail"), null);
  assert.equal(subagentPanelBreakpointFocusTarget(false, true, null), null);
});

test("mounted SubagentsPanel preserves narrow content and controls across exact width contracts", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const widths = [276, 356, 456, 520, 620] as const;
  const longLabel = `Long Unicode reviewer 😀 ${"界".repeat(96)}`;
  const longModel = `provider/model-${"m".repeat(180)}`;
  const longTask = `Inspect ${"task_segment_".repeat(90)} and preserve Unicode 🧭`;
  const longResult = `Result ${"result_segment_".repeat(100)} завершено`;
  let detailRequestVersion = 0;

  const parent = v2Run({
    runId: "narrow-parent",
    childId: "child-narrow-parent",
    label: `Parent ${longLabel}`,
    modelId: longModel,
    taskPreview: longTask,
    state: "running",
    finishedAt: undefined,
  });
  const child = v2Run({
    runId: "narrow-child",
    childId: "child-narrow-child",
    parentRunId: parent.runId,
    depth: 2,
    label: longLabel,
    modelId: longModel,
    taskPreview: longTask,
    state: "completed",
    activity: undefined,
    finishedAt: 4_000,
    updatedAt: 4_000,
    terminalMarkdown: longResult,
  });
  const parentView = view(parent);
  const childView = { ...view(child), referenceMessageId: "message-narrow-child" };
  const pendingView: SubagentRunView = {
    runId: "narrow-pending",
    generationId: child.generationId,
    label: `Pending ${longLabel}`,
    role: "reviewer",
    state: "completed",
    terminal: true,
    source: "message",
    sortKey: "9999:narrow-pending",
    referenceMessageId: "message-narrow-pending",
  };

  const renderPanel = (
    width: (typeof widths)[number],
    selectedRunId: string,
    options: { detailLoading?: boolean; detailError?: string | null } = {},
  ) => {
    const compact = width < 620;
    mounted.container.setAttribute("style", `width: ${width}px`);
    flushSync(() => {
      root.render(
        <SubagentsPanel
          chatId={`chat-width-${width}`}
          workspaceId="workspace-1"
          runs={[parentView, childView, pendingView]}
          selectedRunId={selectedRunId}
          compact={compact}
          detailRequestVersion={detailRequestVersion}
          detailLoading={options.detailLoading}
          detailError={options.detailError}
          onRetryDetail={() => undefined}
          onStopRun={() => undefined}
        />,
      );
    });
    const panel = mountedElementsWithAttribute(mounted.document, "data-subagents-layout")[0]!;
    assert.equal(mounted.container.getAttribute("style"), `width: ${width}px`);
    assert.equal(panel.getAttribute("data-subagents-layout"), compact ? "compact" : "wide");
    return { compact, panel };
  };

  const buttonWithText = (value: string) =>
    Array.from(mounted.container.getElementsByTagName("button")).find((button) =>
      button.textContent?.includes(value),
    ) as HTMLElement | undefined;
  const elementWithExactText = (tag: string, value: string) =>
    Array.from(mounted.container.getElementsByTagName(tag)).find(
      (element) => element.textContent === value,
    ) as HTMLElement | undefined;

  try {
    for (const width of widths) {
      const roster = renderPanel(width, child.runId);
      const treeItems = mountedElementsWithAttribute(mounted.document, "data-subagent-treeitem");
      assert.equal(treeItems.length, 3, `${width}px keeps the semantic tree intact`);
      const selectedTreeItem = treeItems.find(
        (item) => item.getAttribute("aria-selected") === "true",
      )!;
      assert.equal(selectedTreeItem.getAttribute("data-subagent-run-id"), child.runId);
      assert.equal(selectedTreeItem.getAttribute("tabindex"), "0");
      assert.match(selectedTreeItem.getAttribute("class") ?? "", /min-w-0/u);
      assert.match(selectedTreeItem.textContent ?? "", /Long Unicode reviewer/u);
      selectedTreeItem.focus();
      assert.equal(mounted.document.activeElement, selectedTreeItem);

      detailRequestVersion += 1;
      renderPanel(width, child.runId, { detailError: "persisted refresh failed" });
      const heading = mountedElementsWithAttribute(
        mounted.document,
        "data-subagent-detail-heading",
      )[0]!;
      assert.match(heading.textContent ?? "", /Long Unicode reviewer/u);
      assert.match(heading.getAttribute("class") ?? "", /break-words/u);
      const detailRegion = mountedElementsWithAttribute(
        mounted.document,
        "data-subagent-detail-region",
      )[0]!;
      assert.match(detailRegion.getAttribute("class") ?? "", /min-w-0/u);
      const modelText = Array.from(mounted.container.getElementsByTagName("p")).find((element) =>
        element.hasAttribute("data-subagent-detail-model"),
      ) as HTMLElement;
      assert.match(modelText.getAttribute("class") ?? "", /overflow-wrap:anywhere/u);
      const taskText = elementWithExactText("p", longTask)!;
      assert.match(taskText.getAttribute("class") ?? "", /break-words/u);
      assert.match(taskText.getAttribute("class") ?? "", /overflow-wrap:anywhere/u);
      const resultWrapper = Array.from(mounted.container.getElementsByTagName("div")).find(
        (element) =>
          element.textContent === longResult &&
          element.getAttribute("class")?.includes("overflow-wrap:anywhere"),
      ) as HTMLElement;
      assert.ok(resultWrapper, `${width}px retains the long result overflow contract`);
      assert.ok(buttonWithText("Retry refresh"), `${width}px retains refresh retry`);
      assert.ok(
        Array.from(mounted.container.getElementsByTagName("button")).some((button) =>
          button.getAttribute("aria-label")?.startsWith("Copy what "),
        ),
      );
      assert.ok(
        Array.from(mounted.container.getElementsByTagName("button")).some((button) =>
          button.getAttribute("aria-label")?.startsWith("Copy result from"),
        ),
      );
      assert.equal(Boolean(buttonWithText("Back to subagents")), roster.compact);

      renderPanel(width, parent.runId);
      const stop = Array.from(mounted.container.getElementsByTagName("button")).find((button) =>
        button.getAttribute("aria-label")?.startsWith("Stop subtree"),
      );
      assert.ok(stop, `${width}px retains the labeled Stop action`);

      renderPanel(width, pendingView.runId, { detailLoading: true });
      assert.ok(
        Array.from(mounted.container.getElementsByTagName("p")).some(
          (element) => element.textContent === "Loading subagent activity…",
        ),
        `${width}px retains pending detail copy`,
      );
      renderPanel(width, pendingView.runId, { detailError: "missing persisted detail" });
      assert.ok(
        mountedElementsWithAttribute(mounted.document, "data-subagent-detail-unavailable")[0],
        `${width}px retains the unavailable callout`,
      );
      assert.ok(
        Array.from(mounted.container.getElementsByTagName("button")).some((button) =>
          button.getAttribute("aria-label")?.startsWith("Retry loading details for"),
        ),
        `${width}px retains labeled unavailable retry`,
      );
    }
  } finally {
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    mounted.restore();
    releaseMountedDomTest();
  }
});

test("mounted compact selection repair restores Back and breakpoint focus to the surviving row", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const renderHarness = (
    runIds: readonly string[],
    compact: boolean,
    compactView: "detail" | "roster",
    focusedSurface: "back" | "detail",
  ) => {
    flushSync(() => {
      root.render(
        <MountedSelectionRepairHarness
          runIds={runIds}
          requestedRunId="A"
          compact={compact}
          compactView={compactView}
          focusedSurface={focusedSurface}
        />,
      );
    });
  };

  try {
    renderHarness(["A", "B"], true, "detail", "detail");
    const detail = mounted.container.querySelector("[data-subagent-detail-heading]") as HTMLElement;
    detail.focus();

    renderHarness(["B"], true, "detail", "detail");
    assert.notEqual(
      mounted.document.activeElement?.getAttribute("data-subagent-run-id"),
      "B",
      "repairing selection alone does not move focus into the hidden roster",
    );
    renderHarness(["B"], true, "roster", "detail");
    assert.equal(
      mounted.document.activeElement?.getAttribute("data-subagent-run-id"),
      "B",
      "Back focuses the repaired surviving row",
    );

    renderHarness(["A", "B"], true, "detail", "back");
    const back = Array.from(mounted.container.getElementsByTagName("button")).find((button) =>
      button.hasAttribute("data-subagent-back"),
    ) as HTMLElement;
    back.focus();
    renderHarness(["B"], false, "detail", "back");
    assert.equal(
      mounted.document.activeElement?.getAttribute("data-subagent-run-id"),
      "B",
      "a compact-to-wide breakpoint restores the repaired roster row",
    );

    renderHarness(["A", "B"], true, "detail", "detail");
    mounted.outside.focus();
    renderHarness(["B"], true, "detail", "detail");
    assert.equal(
      mounted.document.activeElement,
      mounted.outside,
      "selection repair never steals focus from outside Subagents",
    );
  } finally {
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    mounted.restore();
    releaseMountedDomTest();
  }
});

test("mounted live announcer stays singular and active in floating and pinned surfaces", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const host = mounted.document.createElement("aside");
  mounted.document.body.appendChild(host);
  const terminalRun = run("done", {
    state: "completed",
    activity: "Review complete",
    finishedAt: 3_000,
  });
  const renderHarness = (
    floating: boolean,
    detailRequest: SubagentDetailAnnouncementRequest | null,
  ) => {
    if (floating) {
      host.setAttribute("data-surface-mode", "tools-floating");
    } else {
      host.setAttribute("data-surface-mode", "tools-pinned");
    }
    flushSync(() => {
      root.render(
        <MountedLiveAnnouncerHarness detailRequest={detailRequest} runs={[terminalRun]} />,
      );
    });
  };
  const waitForAnnouncement = async (matches: (text: string) => boolean) => {
    const deadline = Date.now() + 1_000;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 10));
      flushSync(() => undefined);
      const regions = mountedElementsWithAttribute(
        mounted.document,
        "data-subagent-live-announcer",
      );
      if (regions.length === 1 && matches(regions[0].textContent ?? "")) return regions;
    }
    throw new Error("The mounted live announcer did not publish the expected message.");
  };

  try {
    renderHarness(true, null);
    let regions = await waitForAnnouncement((message) =>
      /0 active subagents; 1 done\./u.test(message),
    );
    assert.equal(regions.length, 1);
    const originalRegion = regions[0];
    let ancestor: HTMLElement | null = regions[0];
    while (ancestor) {
      assert.notEqual(ancestor.getAttribute("aria-hidden"), "true");
      assert.equal(ancestor.hasAttribute("inert"), false);
      assert.notEqual(ancestor.getAttribute("role"), "dialog");
      assert.equal(ancestor.hasAttribute("aria-modal"), false);
      ancestor = ancestor.parentNode instanceof HTMLElement ? ancestor.parentNode : null;
    }
    assert.equal(host.getAttribute("data-surface-mode"), "tools-floating");
    assert.match(regions[0].textContent ?? "", /0 active subagents; 1 done\./u);

    host.setAttribute("inert", "");
    host.setAttribute("aria-hidden", "true");
    renderHarness(true, {
      id: 1,
      ownerKey: subagentPanelOwnerKey("chat-1", "workspace-1"),
      message: "Saved activity loaded for Code scout. Review complete.",
    });
    regions = await waitForAnnouncement(
      (message) => message === "Saved activity loaded for Code scout. Review complete.",
    );
    assert.equal(regions.length, 1);
    assert.equal(regions[0].textContent, "Saved activity loaded for Code scout. Review complete.");

    renderHarness(false, {
      id: 2,
      ownerKey: subagentPanelOwnerKey("chat-1", "workspace-1"),
      message: "Loading saved activity for Code scout.",
    });
    regions = await waitForAnnouncement(
      (message) => message === "Loading saved activity for Code scout.",
    );
    assert.equal(regions.length, 1);
    assert.equal(regions[0], originalRegion, "panel changes preserve the live DOM node");
    assert.equal(
      regions[0].parentNode,
      mounted.container,
      "announcements stay outside the covered panel",
    );
    assert.equal(regions[0].textContent, "Loading saved activity for Code scout.");
  } finally {
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    mounted.restore();
    releaseMountedDomTest();
  }
});

test("mounted owner replacement recovers focused detail without stealing outside focus", async () => {
  const releaseMountedDomTest = await acquireMountedDomTest();
  const mounted = installMountedDom();
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(mounted.container);
  const renderOwner = (
    ownerKey: string,
    destination: "compact" | "empty" | "fallback" | "wide",
  ) => {
    flushSync(() => {
      root.render(
        <SubagentOwnerFocusBoundary
          ownerKey={ownerKey}
          replacementKey={ownerKey}
          active
          fallbackFocusTarget={() => mounted.outside}
        >
          <div key={ownerKey}>
            {destination === "empty" ? (
              <h2 tabIndex={-1} data-subagent-empty-heading="true">
                No subagents yet
              </h2>
            ) : destination === "compact" ? (
              <button type="button" data-subagent-run-id="compact-run" aria-selected="true">
                Compact run
              </button>
            ) : destination === "wide" ? (
              <>
                <button type="button" data-subagent-run-id="wide-run" aria-selected="true">
                  Wide run
                </button>
                <h2 tabIndex={-1} data-subagent-detail-heading="true">
                  Wide detail
                </h2>
              </>
            ) : null}
          </div>
        </SubagentOwnerFocusBoundary>,
      );
    });
  };

  try {
    renderOwner("chat-a", "wide");
    const outgoingDetail = mounted.container.querySelector(
      "[data-subagent-detail-heading]",
    ) as HTMLElement;
    outgoingDetail.focus();

    renderOwner("chat-b", "empty");
    assert.equal(
      mounted.document.activeElement?.textContent,
      "No subagents yet",
      "an empty next owner receives focus before paint instead of leaving it on body",
    );

    renderOwner("chat-c", "wide");
    assert.equal(
      mounted.document.activeElement?.textContent,
      "Wide detail",
      "wide replacement keeps the semantic detail destination",
    );

    mounted.outside.focus();
    renderOwner("chat-d", "empty");
    assert.equal(
      mounted.document.activeElement,
      mounted.outside,
      "owner replacement must not steal focus that was outside Subagents",
    );

    const emptyHeading = mounted.container.querySelector(
      "[data-subagent-empty-heading]",
    ) as HTMLElement;
    emptyHeading.focus();
    renderOwner("chat-e", "compact");
    assert.equal(
      mounted.document.activeElement?.getAttribute("data-subagent-run-id"),
      "compact-run",
      "compact replacement restores to the selected roster row",
    );

    renderOwner("chat-f", "fallback");
    assert.equal(
      mounted.document.activeElement,
      mounted.outside,
      "the active Subagents tab fallback remains available when no internal target mounts",
    );
  } finally {
    flushSync(() => root.unmount());
    await new Promise<void>((resolve) => setImmediate(resolve));
    await new Promise<void>((resolve) => setImmediate(resolve));
    mounted.restore();
    releaseMountedDomTest();
  }
});

test("chat and workspace jointly own compact navigation state", () => {
  assert.equal(
    subagentPanelOwnerKey("chat-1", "workspace-1"),
    subagentPanelOwnerKey("chat-1", "workspace-1"),
  );
  assert.notEqual(
    subagentPanelOwnerKey("chat-1", "workspace-1"),
    subagentPanelOwnerKey("chat-2", "workspace-1"),
  );
  assert.notEqual(
    subagentPanelOwnerKey("chat-1", "workspace-1"),
    subagentPanelOwnerKey("chat-1", "workspace-2"),
  );
});

test("detail and panel preserve bounded rendering and navigation contracts", () => {
  const detailSource = readFileSync(new URL("./subagent-detail.tsx", import.meta.url), "utf8");
  const panelSource = readFileSync(new URL("./subagents-panel.tsx", import.meta.url), "utf8");

  assert.match(detailSource, /<ErrorBoundary/u);
  assert.match(detailSource, /<Markdown content=\{resultText\}/u);
  assert.match(detailSource, /data-subagent-detail-heading="true"/u);
  assert.match(detailSource, /Copy result from/u);

  assert.match(panelSource, /chatId: string \| null/u);
  assert.match(panelSource, /workspaceId: string \| null/u);
  assert.match(panelSource, /selectedRunSnapshot\?: SubagentRunSnapshot \| null/u);
  assert.match(panelSource, /detailLoading\?: boolean/u);
  assert.match(panelSource, /detailError\?: string \| null/u);
  assert.match(panelSource, /onRetryDetail\?: \(runId: string\) => void/u);
  assert.match(panelSource, /onStopRun\?: \(run: SubagentRunSnapshot\)/u);
  assert.match(
    panelSource,
    /onDetailAnnouncement\?: \(ownerKey: string, message: string\) => void/u,
  );
  assert.match(panelSource, /detailRequestVersion\?: number/u);
  assert.match(panelSource, /active\?: boolean/u);
  assert.match(panelSource, /matchingDetailSnapshot/u);
  assert.match(panelSource, /Loading subagent activity…/u);
  assert.match(panelSource, /data-subagent-detail-unavailable="true"/u);
  assert.match(panelSource, /aria-label=\{`Retry loading details for \$\{run\.label\}`\}/u);
  assert.match(panelSource, /\sRetry\s*<\/Button>/u);
  assert.match(panelSource, /data-subagent-detail-heading="true"/u);
  assert.match(panelSource, /data-subagent-detail-region="true"/u);
  assert.match(panelSource, /onFocusCapture=/u);
  assert.match(panelSource, /onBlurCapture=/u);
  assert.match(panelSource, /shouldRestoreSubagentDetailFocus/u);
  assert.doesNotMatch(panelSource, /aria-live=/u);
  assert.doesNotMatch(panelSource, /role="status"/u);
  assert.doesNotMatch(panelSource, /data-subagent-detail-announcer/u);
  assert.match(panelSource, /onDetailAnnouncement\?\.\(ownerKey, message\)/u);
  assert.match(panelSource, /subagentPanelBreakpointFocusTarget/u);
  assert.match(panelSource, /data-subagent-back="true"/u);
  assert.match(
    panelSource,
    /if \(!active \|\| \(!hasActiveRuns && !hasUndelayedHandoff\)\) return/u,
  );
  assert.doesNotMatch(panelSource, /loadingObservedRunIdRef/u);
  assert.match(
    panelSource,
    /subagentDetailPendingLoading\(\s*selectedRun !== null,\s*detailSnapshot !== null,\s*detailLoading,\s*detailError/u,
  );
  assert.match(panelSource, /if \(compact\) setCompactView\("detail"\)/u);
  assert.match(panelSource, /useRef\(detailRequestVersion\)/u);
  assert.match(panelSource, /<SubagentOwnerFocusBoundary/u);
  assert.match(panelSource, /<OwnedSubagentsPanel key=\{ownerKey\}/u);
  assert.match(panelSource, /data-subagent-empty-heading="true"/u);
  assert.match(panelSource, /ownerReplacementFallbackFocusTarget\?: \(\) => HTMLElement \| null/u);
  assert.doesNotMatch(panelSource, /initialCompactView/u);
  assert.match(
    panelSource,
    /restoreRunIdRef\.current = subagentDetailRestoreRunId\(selectedRun\)/u,
  );
  assert.match(panelSource, /useSubagentSelectionRestoreRunRepair\(/u);
  assert.match(
    panelSource,
    /focusSubagentRosterRun\(buttons \?\? \[\], restoreRunIdRef\.current\)/u,
  );
  assert.match(panelSource, /Back to subagents/u);
});

test("an inherited model names what it was inherited from: the main chat at the top, the starting helper below", () => {
  const base = { modelId: "m", modelSelection: "inherited" as const };
  assert.equal(subagentModelDisplay({ ...base, depth: 1 }).selection, "Same as main chat");
  assert.equal(subagentModelDisplay(base).selection, "Same as main chat");
  const nested = subagentModelDisplay({ ...base, depth: 2 }).selection;
  assert.ok(nested);
  assert.notEqual(nested, "Same as main chat");
  assert.doesNotMatch(nested, /parent/u);
  assert.equal(
    subagentModelDisplay({ modelId: "m", depth: 1, modelSelection: "requested" }).selection,
    "Chosen by the agent",
  );
});

test("SubagentRoster and SubagentDetail render Slice D1 WorkflowNode -> LaneNode -> StageNode hierarchy with semantic pills, steppers, and workflow milestones", () => {
  const blockedReview = v2Run({
    runId: "wf-run-1",
    role: "reviewer",
    label: "Review API",
    state: "completed",
    activity: "Blocked on verdict",
    finishedAt: 2_500,
    milestones: ["workflow_started", "reading", "lane_blocked"],
    workflow: {
      workflowId: "wf-e2e-1",
      workflowLabel: "Release Pipeline",
      laneId: "lane-api",
      laneLabel: "API Lane",
      laneIndex: 0,
      stageKey: "review",
      stageIndex: 0,
      stageCount: 2,
      laneStatus: "blocked",
      blockedByStageKey: "review",
      isolation: "lane-worktree",
    },
  });
  const skippedFix = v2Run({
    runId: "wf-run-2",
    role: "implementer",
    label: "Fix API",
    state: "stopped",
    activity: "Skipped: blocked by review",
    finishedAt: 2_501,
    milestones: ["stage_skipped"],
    workflow: {
      workflowId: "wf-e2e-1",
      workflowLabel: "Release Pipeline",
      laneId: "lane-api",
      laneLabel: "API Lane",
      laneIndex: 0,
      stageKey: "fix",
      stageIndex: 1,
      stageCount: 2,
      laneStatus: "skipped",
      blockedByStageKey: "review",
      skipReason: "Skipped because stage review blocked the lane.",
      isolation: "lane-worktree",
    },
  });
  const completedUiScout = v2Run({
    runId: "wf-run-3",
    role: "scout",
    label: "Audit UI",
    state: "completed",
    activity: "Done",
    finishedAt: 2_600,
    milestones: ["workflow_started", "stage_completed"],
    workflow: {
      workflowId: "wf-e2e-1",
      workflowLabel: "Release Pipeline",
      laneId: "lane-ui",
      laneLabel: "UI Lane",
      laneIndex: 1,
      stageKey: "scout",
      stageIndex: 0,
      stageCount: 2,
      laneStatus: "completed",
    },
  });
  const completedUiPlan = v2Run({
    runId: "wf-run-4",
    role: "planner",
    label: "Plan UI",
    state: "completed",
    activity: "Done",
    finishedAt: 2_800,
    milestones: ["stage_completed"],
    workflow: {
      workflowId: "wf-e2e-1",
      workflowLabel: "Release Pipeline",
      laneId: "lane-ui",
      laneLabel: "UI Lane",
      laneIndex: 1,
      stageKey: "plan",
      stageIndex: 1,
      stageCount: 2,
      laneStatus: "completed",
    },
  });

  const merged = mergeSubagentSnapshots(
    [],
    [blockedReview, skippedFix, completedUiScout, completedUiPlan],
    { chatId: "chat-1", workspaceId: "workspace-1" },
  );
  assert.equal(merged.length, 4);
  const views = merged.map((snapshot) => view(snapshot));
  const rosterHtml = renderToStaticMarkup(
    <SubagentRoster runs={views} selectedRunId="wf-run-1" onSelect={() => undefined} />,
  );

  assert.match(rosterHtml, /data-subagent-workflow="wf-e2e-1"/u);
  assert.match(rosterHtml, /Release Pipeline/u);
  assert.match(rosterHtml, /data-subagent-workflow-lane="lane-api"/u);
  assert.match(rosterHtml, /data-subagent-workflow-lane-status="blocked"/u);
  assert.match(rosterHtml, /data-subagent-workflow-stepper="1\/2"/u);
  assert.match(rosterHtml, /data-subagent-workflow-pill="blocked"[^>]*>Blocked</u);
  assert.match(rosterHtml, /data-subagent-workflow-stage="fix"/u);
  assert.match(rosterHtml, /Skipped/u);
  assert.match(rosterHtml, /data-subagent-workflow-lane="lane-ui"/u);
  assert.match(rosterHtml, /data-subagent-workflow-lane-status="completed"/u);
  assert.match(rosterHtml, /data-subagent-workflow-stepper="2\/2"/u);
  assert.match(rosterHtml, /data-subagent-workflow-pill="completed"[^>]*>Done</u);

  const detailHtml = renderToStaticMarkup(<SubagentDetail run={merged[0]!} />);
  assert.match(detailHtml, /data-subagent-workflow-status="blocked"/u);
  assert.match(detailHtml, /API Lane · 1\/2 · Blocked/u);
  assert.match(detailHtml, /Started workflow lane/u);
  assert.match(detailHtml, /Blocked lane/u);
});

test("SubagentRoster renders explicit Resume button when canResumeWorkflow is true and SubagentDetail labels stage_reused milestone (Slice D3)", () => {
  const resumableStage = v2Run({
    runId: "wf-res-1",
    role: "implementer",
    label: "Build API",
    state: "interrupted",
    finishedAt: 2_500,
    milestones: ["stage_reused"],
    canResumeWorkflow: true,
    workflow: {
      workflowId: "wf-resume-ui-1",
      workflowLabel: "Nightly Pipeline",
      laneId: "lane-api",
      laneLabel: "API Lane",
      laneIndex: 0,
      stageKey: "build",
      stageIndex: 0,
      stageCount: 2,
      laneStatus: "completed",
      isolation: "lane-worktree",
    },
  });
  const merged = mergeSubagentSnapshots([], [resumableStage], {
    chatId: "chat-1",
    workspaceId: "workspace-1",
  });
  const rosterHtml = renderToStaticMarkup(
    <SubagentRoster
      runs={merged.map((s) => view(s))}
      selectedRunId="wf-res-1"
      onSelect={() => undefined}
      onResumeWorkflow={() => undefined}
    />,
  );
  assert.match(rosterHtml, /data-subagent-resume-workflow="wf-resume-ui-1"/u);
  assert.match(rosterHtml, />Resume</u);

  const detailHtml = renderToStaticMarkup(<SubagentDetail run={merged[0]!} />);
  assert.match(detailHtml, /Reused verified stage/u);
});
