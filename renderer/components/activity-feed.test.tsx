// Installs happy-dom and the fake IPC bridge for interactive CommandOutputPanel tests; must stay first.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test, { afterEach } from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import { ActivityFeed } from "./activity-feed.js";
import { MAX_COMMAND_TAIL_BYTES, utf8ByteLength } from "../shared/command-output.js";
import type {
  AgentStep,
  AgentToolStep,
  GenerationTimeline,
} from "../shared/generation-timeline.js";

afterEach(cleanup);

function step(
  order: number,
  toolName: string,
  status: AgentToolStep["status"] = "completed",
  extra: Partial<AgentToolStep> = {},
): AgentToolStep {
  return {
    id: `tool-${order + 1}`,
    order,
    kind: "tool",
    toolCallId: `call-${order + 1}`,
    toolName,
    label: toolName,
    status,
    startedAt: order,
    updatedAt: order,
    ...extra,
  };
}

function timeline(
  status: GenerationTimeline["status"],
  steps: AgentStep[],
  extra: Partial<GenerationTimeline> = {},
): GenerationTimeline {
  return {
    version: 3,
    generationId: "generation-1",
    status,
    startedAt: 1,
    ...(status === "running" ? {} : { finishedAt: 2 }),
    steps,
    ...extra,
  };
}

function repeat(toolName: string, count: number, from: number): AgentToolStep[] {
  return Array.from({ length: count }, (_, index) => step(from + index, toolName));
}

function styles(): string {
  return readFileSync(new URL("../styles.css", import.meta.url), "utf8");
}

test("a live turn shows a three-row ticker with the newest line last", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("running", [
        step(0, "read_file", "completed", { target: "package.json" }),
        step(1, "grep", "completed", { detail: "export", target: "services" }),
        step(2, "list_dir", "completed", { target: "renderer" }),
        step(3, "run_command", "running", { detail: "Count tests in the workspace" }),
      ])}
    />,
  );

  const ticker = markup.slice(markup.indexOf("activity-feed-window"), markup.indexOf("</summary>"));
  assert.equal((ticker.match(/activity-feed-row/gu) ?? []).length, 3);
  assert.doesNotMatch(ticker, /package\.json/u);
  assert.match(ticker, /data-masked="true"/u);
  assert.match(ticker, /aria-live="polite"/u);
  assert.match(ticker, /aria-label="Running Count tests in the workspace"/u);
  // The active row is the last one, so older lines drift up out of the mask.
  const stack = ticker.slice(ticker.indexOf("activity-feed-stack"));
  assert.ok(stack.indexOf("Grepped") < stack.indexOf("Listed"));
  assert.ok(stack.indexOf("Listed") < stack.indexOf("Running"));
  assert.match(ticker, /agent-thinking-shimmer/u);
});

test("a call whose arguments are still streaming announces a preparing stage", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("running", [
        step(0, "read_file", "completed", { target: "package.json" }),
        step(1, "edit_file", "pending", { label: "Edit file", target: "src/app.ts" }),
      ])}
    />,
  );
  assert.match(markup, /aria-label="Preparing Edit file"/u);
  // The path is not claimed as edited (or being edited) before the call runs.
  assert.doesNotMatch(markup, /Editing/u);
  assert.match(markup, /data-activity-stage="preparing"[^>]*>\s*<span[^>]*agent-thinking-shimmer/u);
});

test("a short run leaves the mask off so the first line is fully legible", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed timeline={timeline("running", [step(0, "read_file", "running")])} />,
  );
  assert.match(markup, /data-masked="false"/u);
});

test("a settled turn collapses to one deterministic summary", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        ...repeat("read_file", 8, 0),
        ...repeat("grep", 3, 8),
        ...repeat("glob", 1, 11),
        ...repeat("run_command", 1, 12),
      ])}
    />,
  );
  assert.doesNotMatch(markup, /activity-feed-window/u);
  assert.match(markup, /Explored 8 files, 4 searches, ran 1 command/u);
  assert.equal((markup.match(/role="listitem"/gu) ?? []).length, 13);
});

test("the trail is a flat list, never a nested disclosure", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "read_file", "completed", { target: "package.json" }),
        {
          id: "think-1",
          order: 1,
          kind: "thinking",
          startedAt: 1,
          updatedAt: 2,
          finishedAt: 2,
          durationMs: 4_000,
        },
        step(2, "grep", "completed", { detail: "export", target: "services" }),
      ])}
    />,
  );
  assert.equal((markup.match(/<details/gu) ?? []).length, 1);
  assert.match(markup, /Read<\/span><span[^>]*> package\.json/u);
  assert.match(markup, /Thought<\/span><span[^>]*> for 4s/u);
  assert.match(markup, /Grepped<\/span><span[^>]*> export in services/u);
});

test("activity typography keeps summaries above compact details", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "read_file", "completed", { target: "package.json" }),
        step(1, "run_command", "failed", { detail: "Run the test suite" }),
      ])}
    />,
  );

  assert.match(markup, /text-small-strong font-medium text-secondary activity-feed-summary-label/u);
  assert.match(markup, /activity-feed-detail-label[^"]*text-mini text-secondary/u);
  assert.match(markup, /text-secondary font-medium">Read/u);
  assert.match(markup, /font-normal text-tertiary"> package\.json/u);
  assert.match(markup, /text-status-red font-medium">run_command failed/u);
});

test("completed file mutations show accessible inline line totals", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "edit_file", "completed", {
          target: "renderer/app.tsx",
          lineChanges: { additions: 1_240, deletions: 17 },
        }),
        step(1, "write_file", "completed", {
          target: "empty.ts",
          lineChanges: { additions: 0, deletions: 0 },
        }),
      ])}
    />,
  );

  assert.match(markup, /aria-label="1240 additions, 17 deletions"/u);
  assert.match(markup, /text-support-green">\+1\.2k/u);
  assert.match(markup, /text-support-red">−17/u);
  assert.equal((markup.match(/role="group"/gu) ?? []).length, 1);
});

test("the feed carries no outline of its own", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed timeline={timeline("completed", [step(0, "read_file")])} />,
  );
  const summary = markup.slice(0, markup.indexOf("</summary>"));
  assert.doesNotMatch(summary, /\bborder(?:-|\s|")/u);
  assert.doesNotMatch(summary, /\bbg-surface/u);
});

test("failed work is counted for review and states why", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [step(0, "read_file"), step(1, "run_command", "cancelled")], {
        claimCheck: { kind: "unverified_success", stepIds: ["tool-2"] },
      })}
    />,
  );
  assert.match(markup, />1 issue</u);
  assert.match(markup, /run_command cancelled/u);
  assert.match(markup, /Success not verified/u);
});

test("a compaction the person stopped reads stopped, not as an issue", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline(
        "cancelled",
        [
          step(0, "compact_context", "cancelled", {
            label: "Compact context",
            stoppedByUser: true,
          }),
        ],
        { cancellationOrigin: "user_stop" },
      )}
    />,
  );
  assert.match(markup, /Compact context stopped/u);
  assert.doesNotMatch(markup, /cancelled/u);
  assert.doesNotMatch(markup, /\bissues?\b/u);
  assert.doesNotMatch(markup, /text-support-warning|text-red/u);
  // One quiet line: no disclosure is forced open to show it.
  assert.doesNotMatch(markup, /data-state="open"/u);
  assert.doesNotMatch(markup, /<details[^>]* open/u);
});

test("a stopped call among other work leaves the trail closed", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline(
        "cancelled",
        [
          step(0, "read_file", "completed", { target: "package.json" }),
          step(1, "run_command", "cancelled", { label: "Run command", stoppedByUser: true }),
        ],
        { cancellationOrigin: "user_stop" },
      )}
    />,
  );
  assert.match(markup, /data-state="closed"/u);
  assert.doesNotMatch(markup, /\bissues?\b/u);
  assert.match(markup, /Run command stopped/u);
});

test("cancellations the person did not ask for, and failures, are still flagged", () => {
  const cases: Array<[string, GenerationTimeline]> = [
    [
      "compact_context cancelled",
      timeline("cancelled", [step(0, "compact_context", "cancelled")], {
        cancellationOrigin: "application_shutdown",
      }),
    ],
    ["compact_context cancelled", timeline("cancelled", [step(0, "compact_context", "cancelled")])],
    [
      "compact_context failed",
      timeline("cancelled", [step(0, "compact_context", "failed")], {
        cancellationOrigin: "user_stop",
      }),
    ],
    // A Stop ends the generation, but this call was cancelled earlier for
    // another reason (an agent permission cancelled on detach): no mark.
    [
      "compact_context cancelled",
      timeline("cancelled", [step(0, "compact_context", "cancelled")], {
        cancellationOrigin: "user_stop",
      }),
    ],
  ];
  for (const [line, flagged] of cases) {
    const markup = renderToStaticMarkup(<ActivityFeed timeline={flagged} />);
    assert.match(markup, />1 issue</u, line);
    assert.match(markup, new RegExp(line, "u"));
    assert.match(markup, /data-state="open"/u, line);
  }
});

test("a stopped call that a claim check names stays an issue", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline(
        "cancelled",
        [step(0, "read_file"), step(1, "run_command", "cancelled", { stoppedByUser: true })],
        {
          cancellationOrigin: "user_stop",
          claimCheck: { kind: "unverified_success", stepIds: ["tool-2"] },
        },
      )}
    />,
  );
  assert.match(markup, />1 issue</u);
  assert.match(markup, /run_command cancelled/u);
});

test("a compact-only trail is one line, not a second Compacted context disclosure", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "compact_context", "completed", {
          detail: "LLM · 10.6s · ~37153 → 14440 tokens",
        }),
      ])}
    />,
  );
  assert.doesNotMatch(markup, /<details/u);
  assert.doesNotMatch(markup, /agent-activity-chevron/u);
  assert.equal((markup.match(/Compacted context/gu) ?? []).length, 1);
  assert.match(markup, /LLM · 10\.6s · ~37153 → 14440 tokens/u);
  assert.doesNotMatch(markup, /role="listitem"/u);
});

test("compaction among other work still expands into the trail", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "read_file", "completed", { target: "package.json" }),
        step(1, "compact_context", "completed", { detail: "LLM · 1.0s · ~100 → 40 tokens" }),
      ])}
    />,
  );
  assert.match(markup, /<details/u);
  assert.match(markup, /Explored 1 file, compacted context/u);
  assert.match(markup, /Compacted context<\/span><span[^>]*> LLM · 1\.0s · ~100 → 40 tokens/u);
});

test("a failed compact-only trail stays expandable without repeating the summary line", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed timeline={timeline("completed", [step(0, "compact_context", "failed")])} />,
  );
  assert.match(markup, /<details/u);
  assert.match(markup, /Compacted context/u);
  assert.equal((markup.match(/compact_context failed/gu) ?? []).length, 1);
});

test("repeated compactions keep every run's metrics in the trail", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "compact_context", "completed", { detail: "LLM · 10.6s · ~37153 → 14440 tokens" }),
        step(1, "compact_context", "completed", { detail: "pi-vcc · 0.4s · ~25900 → 6758 tokens" }),
      ])}
    />,
  );
  assert.match(markup, /<details/u);
  assert.equal((markup.match(/role="listitem"/gu) ?? []).length, 2);
  assert.match(markup, /LLM · 10\.6s · ~37153 → 14440 tokens/u);
  assert.match(markup, /pi-vcc · 0\.4s · ~25900 → 6758 tokens/u);
});

test("a claim check on a lone compaction keeps one Compacted context line", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline(
        "completed",
        [step(0, "compact_context", "completed", { detail: "LLM · 1.0s · ~100 → 40 tokens" })],
        { claimCheck: { kind: "unverified_success", stepIds: ["tool-1"] } },
      )}
    />,
  );
  assert.match(markup, /<details/u);
  assert.equal((markup.match(/Compacted context/gu) ?? []).length, 1);
  assert.match(markup, /LLM · 1\.0s · ~100 → 40 tokens/u);
  assert.doesNotMatch(markup, /role="listitem"/u);
  assert.match(markup, /Success not verified/u);
});

test("an empty timeline renders nothing at all", () => {
  assert.equal(renderToStaticMarkup(<ActivityFeed timeline={timeline("running", [])} />), "");
  assert.equal(renderToStaticMarkup(<ActivityFeed timeline={null} />), "");
});

test("the ticker preserves rows and only fades new content", () => {
  const css = styles();
  assert.doesNotMatch(css, /aiden-activity-stack-shift/u);
  assert.match(css, /animation: aiden-activity-row-in 120ms ease-out/u);
  assert.doesNotMatch(
    css.slice(
      css.indexOf("@keyframes aiden-activity-row-in"),
      css.indexOf("@keyframes aiden-environment-summary-in"),
    ),
    /blur|transform/u,
  );
  assert.match(
    css,
    /\.activity-feed-window\[data-masked="true"\]\s*\{[^}]*mask-image:\s*linear-gradient/u,
  );
  // Motion is opt-in, so a reduced-motion window still shows the same rows.
  assert.match(css, /:root\[data-reduce-motion="false"\] \.activity-feed-stack/u);
  assert.doesNotMatch(css, /aiden-agent-step-label-(?:in|out)/u);
});

test("successful produced files render explicit host provenance", () => {
  const markup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("completed", [
        step(0, "write_file", "completed", {
          producedFile: { relativePath: "out/report.txt", operation: "written", bytes: 12 },
        }),
      ])}
    />,
  );
  assert.match(markup, /File written/u);
  assert.match(markup, /report.txt/u);
  assert.match(markup, /title="out\/report.txt"/u);
});

test("run_command rows stay collapsed by default with a non-details output toggle for valid call-N ids only", () => {
  const validMarkup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("running", [
        step(0, "run_command", "running", { detail: "npm test", toolCallId: "call-1" }),
      ])}
    />,
  );
  assert.match(validMarkup, /aria-expanded="false"/u);
  assert.match(validMarkup, /aria-label="Show command output"/u);
  assert.doesNotMatch(validMarkup, /role="log"/u);
  assert.equal((validMarkup.match(/<details/gu) ?? []).length, 1);

  const invalidMarkup = renderToStaticMarkup(
    <ActivityFeed
      timeline={timeline("running", [
        step(0, "run_command", "running", { detail: "npm test", toolCallId: "tool-cmd-1" }),
      ])}
    />,
  );
  assert.doesNotMatch(invalidMarkup, /aria-label="Show command output"/u);
});

test("expanding a run_command row subscribes with a unique subscriptionId, caps appended output at 64 KiB, and unsubscribes on collapse", async () => {
  const calls = installBotTestIpc({
    "chat:command-output:subscribe": (streamId, toolCallId) => ({
      streamId,
      toolCallId,
      status: "live",
      text: "initial\n",
      truncated: false,
      finished: false,
    }),
    "chat:command-output:unsubscribe": () => true,
  });

  render(
    <ActivityFeed
      mode="detailed"
      timeline={timeline("running", [
        step(0, "run_command", "running", { detail: "npm test", toolCallId: "call-1" }),
      ])}
    />,
  );

  fireEvent.click(screen.getByRole("button", { name: "Show command output" }));
  await waitFor(() => {
    assert.equal(screen.getByTestId("command-output-text").textContent, "initial\n");
  });

  const subCall = calls.find((entry) => entry.channel === "chat:command-output:subscribe");
  assert.ok(subCall);
  assert.equal(subCall.args[0], "generation-1");
  assert.equal(subCall.args[1], "call-1");
  const subscriptionId = String(subCall.args[2]);
  assert.ok(subscriptionId.length > 0);

  // Stream incremental appends that exceed MAX_COMMAND_TAIL_BYTES; renderer must cap and mark truncated.
  const chunk = "a".repeat(20 * 1024);
  act(() => {
    for (let i = 0; i < 4; i += 1) {
      emitBotTestNotification("chat:command-output", {
        streamId: "generation-1",
        toolCallId: "call-1",
        subscriptionId,
        kind: "append",
        text: `${chunk}-${i}\n`,
        truncated: false,
        finished: false,
      });
    }
  });

  const pre = screen.getByTestId("command-output-text");
  assert.ok(utf8ByteLength(pre.textContent ?? "") <= MAX_COMMAND_TAIL_BYTES);
  assert.match(pre.textContent ?? "", /-3\n$/u);
  assert.ok(screen.getByText("Showing latest output (truncated)"));

  // Live eviction transitions the panel cleanly to finished/evicted.
  act(() => {
    emitBotTestNotification("chat:command-output", {
      streamId: "generation-1",
      toolCallId: "call-1",
      subscriptionId,
      kind: "evicted",
      text: "",
      truncated: true,
      finished: true,
    });
  });
  assert.ok(screen.getByText("Live output buffer was evicted."));
  assert.equal(pre.getAttribute("data-command-output-status"), "evicted");
  assert.equal(pre.getAttribute("data-command-output-finished"), "true");

  fireEvent.click(screen.getByRole("button", { name: "Hide command output" }));
  const unsubCall = calls.find((entry) => entry.channel === "chat:command-output:unsubscribe");
  assert.deepEqual(unsubCall?.args, ["generation-1", "call-1", subscriptionId]);
});

test("two expanded panels for the same command receive distinct subscriptionIds and demux frames without clobbering", async () => {
  const calls = installBotTestIpc({
    "chat:command-output:subscribe": (streamId, toolCallId) => ({
      streamId,
      toolCallId,
      status: "live",
      text: "hello\n",
      truncated: false,
      finished: false,
    }),
    "chat:command-output:unsubscribe": () => true,
  });

  const tl = timeline("running", [
    step(0, "run_command", "running", { detail: "npm test", toolCallId: "call-1" }),
  ]);
  render(
    <>
      <ActivityFeed mode="detailed" timeline={tl} />
      <ActivityFeed mode="detailed" timeline={tl} />
    </>,
  );

  const toggles = screen.getAllByRole("button", { name: "Show command output" });
  assert.equal(toggles.length, 2);
  fireEvent.click(toggles[0]!);
  fireEvent.click(toggles[1]!);

  await waitFor(() => {
    assert.equal(screen.getAllByTestId("command-output-text").length, 2);
  });
  const subCalls = calls.filter((entry) => entry.channel === "chat:command-output:subscribe");
  assert.equal(subCalls.length, 2);
  const subA = String(subCalls[0]!.args[2]);
  const subB = String(subCalls[1]!.args[2]);
  assert.notEqual(subA, subB);

  act(() => {
    emitBotTestNotification("chat:command-output", {
      streamId: "generation-1",
      toolCallId: "call-1",
      subscriptionId: subA,
      kind: "append",
      text: "only-a\n",
      truncated: false,
      finished: false,
    });
    emitBotTestNotification("chat:command-output", {
      streamId: "generation-1",
      toolCallId: "call-1",
      subscriptionId: subB,
      kind: "append",
      text: "only-b\n",
      truncated: false,
      finished: false,
    });
  });

  const outputs = screen.getAllByTestId("command-output-text").map((node) => node.textContent);
  assert.deepEqual(outputs, ["hello\nonly-a\n", "hello\nonly-b\n"]);
});

test("command output panel distinguishes unavailable, finished-empty, and live-empty states", async () => {
  for (const [status, finished, expectedText] of [
    ["unavailable", true, "Output is no longer available."],
    ["finished", true, "Command finished with no output."],
    ["live", false, "No output yet."],
  ] as const) {
    installBotTestIpc({
      "chat:command-output:subscribe": (streamId, toolCallId) => ({
        streamId,
        toolCallId,
        status,
        text: "",
        truncated: false,
        finished,
      }),
      "chat:command-output:unsubscribe": () => true,
    });

    const view = render(
      <ActivityFeed
        mode="detailed"
        timeline={timeline("completed", [
          step(0, "run_command", "completed", { detail: "true", toolCallId: "call-1" }),
        ])}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Show command output" }));
    await waitFor(() => {
      assert.equal(screen.getByTestId("command-output-text").textContent, expectedText);
    });
    assert.equal(
      screen.getByTestId("command-output-text").getAttribute("data-command-output-status"),
      status,
    );
    view.unmount();
  }
});

test("clicking file targets and produced-file badges in TrailRow opens the file for read, write, edit, and move steps", () => {
  const opened: string[] = [];
  const revealed: string[] = [];
  render(
    <ActivityFeed
      mode="detailed"
      onOpenFile={(path) => opened.push(path)}
      onRevealFile={(path) => {
        revealed.push(path);
      }}
      timeline={timeline("completed", [
        step(0, "read_file", "completed", { target: "renderer/components/activity-feed.tsx" }),
        step(1, "edit_file", "completed", {
          target: "main/handlers/workspaces.ts",
          lineChanges: { additions: 24, deletions: 3 },
          producedFile: {
            relativePath: "main/handlers/workspaces.ts",
            operation: "edited",
            bytes: 1280,
          },
        }),
        step(2, "write_file", "completed", {
          target: "renderer/lib/ipc.ts",
          producedFile: {
            relativePath: "renderer/lib/ipc.ts",
            operation: "written",
            bytes: 640,
          },
        }),
        step(3, "move_file", "completed", { target: "docs/renamed.md" }),
      ])}
    />,
  );

  const readButton = screen.getByRole("button", { name: "renderer/components/activity-feed.tsx" });
  const editButton = screen.getByRole("button", { name: "main/handlers/workspaces.ts" });
  const editBadge = screen.getByRole("button", { name: "File edited · workspaces.ts" });
  const writeButton = screen.getByRole("button", { name: "renderer/lib/ipc.ts" });
  const writeBadge = screen.getByRole("button", { name: "File written · ipc.ts" });
  const moveButton = screen.getByRole("button", { name: "docs/renamed.md" });
  const menuTrigger = screen.getByRole("button", {
    name: "Actions for main/handlers/workspaces.ts",
  });

  // Keyboard users can tab to file links, badges, and row menu triggers.
  for (const control of [
    readButton,
    editButton,
    editBadge,
    writeButton,
    writeBadge,
    moveButton,
    menuTrigger,
  ]) {
    assert.notEqual(control.getAttribute("tabindex"), "-1");
  }

  fireEvent.click(readButton);
  fireEvent.click(editButton);
  fireEvent.click(editBadge);
  fireEvent.click(writeButton);
  fireEvent.click(writeBadge);
  fireEvent.click(moveButton);

  assert.deepEqual(opened, [
    "renderer/components/activity-feed.tsx",
    "main/handlers/workspaces.ts",
    "main/handlers/workspaces.ts",
    "renderer/lib/ipc.ts",
    "renderer/lib/ipc.ts",
    "docs/renamed.md",
  ]);
  assert.deepEqual(revealed, []);
});

test("row action menu exposes Open file and platform-aware reveal action", async () => {
  const opened: string[] = [];
  const revealed: string[] = [];
  render(
    <ActivityFeed
      mode="detailed"
      onOpenFile={(path) => opened.push(path)}
      onRevealFile={(path) => {
        revealed.push(path);
      }}
      timeline={timeline("completed", [
        step(0, "edit_file", "completed", {
          target: "main/handlers/workspaces.ts",
          producedFile: {
            relativePath: "main/handlers/workspaces.ts",
            operation: "edited",
            bytes: 1280,
          },
        }),
      ])}
    />,
  );

  const trigger = screen.getByRole("button", { name: "Actions for main/handlers/workspaces.ts" });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  fireEvent.click(trigger);

  const openItem = await screen.findByRole("menuitem", { name: "Open file" });
  const revealLabel = /Mac/u.test(navigator.userAgent) ? "Show in Finder" : "Show in folder";
  assert.ok(screen.getByRole("menuitem", { name: revealLabel }));

  fireEvent.click(openItem);
  assert.deepEqual(opened, ["main/handlers/workspaces.ts"]);

  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  fireEvent.click(trigger);
  const revealItem = await screen.findByRole("menuitem", { name: revealLabel });
  fireEvent.click(revealItem);
  assert.deepEqual(revealed, ["main/handlers/workspaces.ts"]);
});

test("delete_file, unsafe paths, pending steps, and collapsed ticker rows omit interactive file controls", () => {
  const opened: string[] = [];
  const revealed: string[] = [];
  const view = render(
    <ActivityFeed
      mode="detailed"
      onOpenFile={(path) => opened.push(path)}
      onRevealFile={(path) => {
        revealed.push(path);
      }}
      timeline={timeline("completed", [
        step(0, "delete_file", "completed", { target: "tmp/scratch.log" }),
        step(1, "read_file", "completed", { target: "../outside.txt" }),
        step(2, "read_file", "completed", { target: "/etc/passwd" }),
        step(3, "edit_file", "pending", { label: "Edit file", target: "src/app.ts" }),
      ])}
    />,
  );

  assert.equal(view.container.querySelectorAll("button").length, 0);
  assert.match(view.container.textContent ?? "", /Deleted tmp\/scratch\.log/u);
  view.unmount();

  const tickerView = render(
    <ActivityFeed
      mode="standard"
      onOpenFile={(path) => opened.push(path)}
      onRevealFile={(path) => {
        revealed.push(path);
      }}
      timeline={timeline("running", [step(0, "read_file", "completed", { target: "src/app.ts" })])}
    />,
  );

  const summary = tickerView.container.querySelector("summary");
  assert.ok(summary);
  assert.equal(summary.querySelectorAll("button").length, 0);
  const details = tickerView.container.querySelector("details");
  assert.equal(details?.getAttribute("data-state"), "closed");
  fireEvent.click(summary);
  assert.equal(details?.getAttribute("data-state"), "open");
  assert.deepEqual(opened, []);
  assert.deepEqual(revealed, []);
});

test("ActivityFeed degrades cleanly to open-only controls when onRevealFile is omitted", async () => {
  const opened: string[] = [];
  render(
    <ActivityFeed
      mode="detailed"
      onOpenFile={(path) => opened.push(path)}
      timeline={timeline("completed", [
        step(0, "read_file", "completed", { target: "package.json" }),
      ])}
    />,
  );

  fireEvent.click(screen.getByRole("button", { name: "package.json" }));
  assert.deepEqual(opened, ["package.json"]);

  const trigger = screen.getByRole("button", { name: "Actions for package.json" });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  fireEvent.click(trigger);

  assert.ok(await screen.findByRole("menuitem", { name: "Open file" }));
  assert.equal(screen.queryByRole("menuitem", { name: /Show in (Finder|folder)/u }), null);
});
