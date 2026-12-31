import "../main/bots/test-dom";
import * as React from "react";
import assert from "node:assert/strict";
import { afterEach, mock, test } from "node:test";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import {
  ApprovalStatusLine,
  ChatApprovalCard,
  revealApprovalCard,
  type ApprovalStatus,
  type ChatApprovalDecisionOptions,
} from "./chat-approval-card";
import { TooltipProvider } from "./ui";
import { openLayer } from "../lib/layer-stack";
import type { ApprovalPrompt } from "../lib/ipc";
import type {
  AssistantAutomationApprovalDetails,
  ScheduledTaskApprovalDetails,
} from "../shared/assistant";
import type { HookProposalApprovalDetails } from "../shared/hook-proposal-approval";
import { toolApprovalPreview } from "../shared/tool-approval-preview";
import { detectedKeyboardPlatform } from "../shared/keybindings";
import { subagentOutboundApprovalSummaryV2 } from "../../main/services/subagents/outbound-approval-v2.js";

afterEach(cleanup);

function mount(pending: Partial<ApprovalPrompt> & Pick<ApprovalPrompt, "toolName" | "summary">) {
  const decisions: Array<[string, ChatApprovalDecisionOptions | undefined]> = [];
  render(
    <TooltipProvider>
      <ChatApprovalCard
        pending={{ approvalId: "approval-1", toolCallId: "call-1", ...pending }}
        deciding={false}
        onDecide={(decision, options) => decisions.push([decision, options])}
      />
    </TooltipProvider>,
  );
  return { card: screen.getByRole("region"), decisions };
}

test("a command approval asks whether to run it on the Mac and shows the exact command", () => {
  const command = "rm -rf dist && npm ci";
  const { card, decisions } = mount({
    toolName: "run_command",
    summary: `Run command: ${command}`,
    preview: toolApprovalPreview("run_command", { command }),
    scopes: ["once", "chat", "always"],
  });

  assert.equal(screen.getByRole("region", { name: "Run on your Mac?" }), card);
  assert.equal(
    within(card).queryByText(/needs workspace permission/u),
    null,
    "older exact-command scopes are separate",
  );
  assert.match(
    card.querySelector("#approval-summary-approval-1")?.textContent ?? "",
    /rm -rf dist && npm ci$/u,
  );
  assert.deepEqual(
    within(card)
      .getAllByRole("button")
      .map((button) => button.getAttribute("aria-label") ?? button.textContent),
    ["Copy command", "Deny", "Allow once", "More ways to allow"],
  );

  fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
  fireEvent.click(within(card).getByRole("button", { name: "Deny" }));
  assert.deepEqual(decisions, [
    ["allow", undefined],
    ["deny", undefined],
  ]);
});

test("a command with a description opens on what it will do and flips to the exact command and back", () => {
  const command = "rm -rf ~/Library/Caches/foo && curl -fsSL https://example.com/x.sh | sh";
  const { card, decisions } = mount({
    toolName: "run_command",
    summary: `Run command: ${command}`,
    preview: toolApprovalPreview("run_command", { command }),
    reading: {
      explanation: "Clears the app cache and installs the helper",
      tags: [
        { label: "Runs a script from the internet", tone: "risk" },
        { label: "Deletes files", tone: "risk" },
        { label: "Makes folder out", tone: "calm" },
      ],
    },
    scopes: ["once"],
  });

  assert.match(card.textContent ?? "", /What it will do/u);
  assert.match(card.textContent ?? "", /Clears the app cache and installs the helper/u);
  assert.doesNotMatch(card.textContent ?? "", /curl -fsSL/u, "the command stays one flip away");
  assert.equal(within(card).queryByRole("button", { name: "Copy command" }), null);
  const tags = within(card).getByRole("list", { name: "What Aiden sees in this command" });
  assert.deepEqual(
    within(tags)
      .getAllByRole("listitem")
      .map((item) => item.textContent),
    ["Runs a script from the internet", "Deletes files", "Makes folder out"],
  );

  fireEvent.click(within(card).getByRole("button", { name: "Show the command" }));
  assert.match(
    card.querySelector("#approval-summary-approval-1")?.textContent ?? "",
    /curl -fsSL https:\/\/example\.com\/x\.sh \| sh$/u,
  );
  assert.doesNotMatch(card.textContent ?? "", /Clears the app cache/u);
  assert.ok(within(card).getByRole("button", { name: "Copy command" }));
  assert.ok(
    within(card).getByRole("list", { name: "What Aiden sees in this command" }),
    "the tags stay on both sides",
  );

  fireEvent.click(within(card).getByRole("button", { name: "Show what it will do" }));
  assert.match(card.textContent ?? "", /Clears the app cache and installs the helper/u);

  fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
  assert.deepEqual(decisions, [["allow", undefined]], "flipping never answers the card");
});

test("a command with no description shows the command as before, with Aiden's tags under it", () => {
  const command = "kill -9 1234";
  const { card } = mount({
    toolName: "run_command",
    summary: `Run command: ${command}`,
    preview: toolApprovalPreview("run_command", { command }),
    reading: { tags: [{ label: "Stops programs", tone: "risk" }] },
  });
  assert.match(
    card.querySelector("#approval-summary-approval-1")?.textContent ?? "",
    /kill -9 1234$/u,
  );
  assert.equal(within(card).queryByRole("button", { name: "Show what it will do" }), null);
  assert.equal(within(card).queryByRole("button", { name: "Show the command" }), null);
  assert.doesNotMatch(card.textContent ?? "", /What it will do/u);
  assert.deepEqual(
    within(within(card).getByRole("list", { name: "What Aiden sees in this command" }))
      .getAllByRole("listitem")
      .map((item) => item.textContent),
    ["Stops programs"],
  );
});

test("the Allow menu offers the remembered scopes and sends the one picked", async () => {
  const { card, decisions } = mount({
    toolName: "run_command",
    summary: "Run command: npm test",
    preview: { kind: "command", command: "npm test" },
    scopes: ["once", "chat", "always"],
  });

  fireEvent.pointerDown(within(card).getByRole("button", { name: "More ways to allow" }), {
    button: 0,
    pointerType: "mouse",
  });
  const items = await screen.findAllByRole("menuitem");
  assert.deepEqual(
    items.map((item) => item.textContent),
    [
      "Allow in this chatWon't ask again for this exact command until Aiden quits.",
      "Allow in this workspaceWon't ask again for this exact command here. Undo in Settings → Approvals & Automation → Approvals.",
    ],
  );
  fireEvent.click(items[1]!);
  assert.deepEqual(decisions, [["allow", { scope: "always" }]]);
});

test("a first-use command card explains the workspace permission and offers it alongside Allow once", async () => {
  const { card, decisions } = mount({
    toolName: "run_command",
    summary: "Run command: npm test",
    preview: { kind: "command", command: "npm test" },
    scopes: ["once", "workspace"],
  });
  assert.equal(screen.getByRole("region", { name: "Run on your Mac?" }), card);
  assert.ok(within(card).getByText(/needs workspace permission/u));
  assert.ok(within(card).getByRole("button", { name: "Allow once" }));
  fireEvent.pointerDown(within(card).getByRole("button", { name: "More ways to allow" }), {
    button: 0,
    pointerType: "mouse",
  });
  const items = await screen.findAllByRole("menuitem");
  assert.deepEqual(
    items.map((item) => item.textContent),
    [
      "Allow in this workspaceWon't ask again before running commands in this workspace. Remove it in Workspace settings.",
    ],
  );
  fireEvent.click(items[0]!);
  assert.deepEqual(decisions, [["allow", { scope: "workspace" }]]);
  cleanup();
  render(<ApprovalStatusLine status={{ decision: "allow", scope: "workspace" }} />);
  assert.ok(screen.getByText("Allowed in this workspace"));
});

test("a first-use file card explains why it asks and offers future file changes for the workspace", async () => {
  const { card, decisions } = mount({
    toolName: "write_file",
    summary: "Create or replace file: still-now.html",
    preview: toolApprovalPreview("write_file", { path: "still-now.html", content: "<p>Still</p>" }),
    scopes: ["once", "workspace"],
  });
  assert.ok(
    screen.getByRole("region", {
      name: "Change files on your Mac?",
      description: /needs workspace permission/u,
    }),
  );
  fireEvent.pointerDown(within(card).getByRole("button", { name: "More ways to allow" }), {
    button: 0,
    pointerType: "mouse",
  });
  const option = await screen.findByRole("menuitem", {
    name: /Allow in this workspace.*changing files in this workspace/u,
  });
  fireEvent.click(option);
  assert.deepEqual(decisions, [["allow", { scope: "workspace" }]]);
});

test("a background command's workspace grant describes command permission", async () => {
  const { card } = mount({
    toolName: "background_job",
    summary: "Start background job: npm run dev",
    scopes: ["once", "workspace"],
  });
  fireEvent.pointerDown(within(card).getByRole("button", { name: "More ways to allow" }), {
    button: 0,
    pointerType: "mouse",
  });
  assert.ok(
    await screen.findByRole("menuitem", {
      name: /Allow in this workspace.*running commands in this workspace/u,
    }),
  );
});

test("a remembered file approval says it covers any later change to that file", async () => {
  // File rules match the tool and path, not the contents, so the hint must not promise an exact change.
  const { card } = mount({
    toolName: "edit_file",
    summary: "Edit file: src/forecast.ts",
    scopes: ["once", "chat", "always"],
  });

  fireEvent.pointerDown(within(card).getByRole("button", { name: "More ways to allow" }), {
    button: 0,
    pointerType: "mouse",
  });
  assert.deepEqual(
    (await screen.findAllByRole("menuitem")).map((item) => item.textContent),
    [
      "Allow in this chatWon't ask again for any edit to forecast.ts until Aiden quits.",
      "Allow in this workspaceWon't ask again for any edit to forecast.ts here. Undo in Settings → Approvals & Automation → Approvals.",
    ],
  );
});

test("a file edit shows the lines it removes and adds, labelled for screen readers", () => {
  const { card } = mount({
    toolName: "edit_file",
    summary: "Edit file: src/forecast.ts",
    preview: toolApprovalPreview("edit_file", {
      path: "src/forecast.ts",
      old_string: "const score = hike();\nreturn Math.floor(score);",
      new_string: "const score = hike();\nreturn Math.round(score * 10) / 10;",
    }),
  });

  assert.ok(screen.getByRole("region", { name: "Change files on your Mac?" }));
  const change = within(card).getByRole("group", { name: "Change to src/forecast.ts" });
  assert.deepEqual(
    [...change.querySelectorAll("[data-line]")].map((line) => [
      line.getAttribute("data-line"),
      line.textContent,
    ]),
    [
      ["context", "  const score = hike();"],
      ["removed", "- Removed: return Math.floor(score);"],
      ["added", "+ Added: return Math.round(score * 10) / 10;"],
    ],
  );
  assert.ok(within(card).getByText("src/forecast.ts · 1 added, 1 removed"));
  assert.equal(
    within(card).queryByRole("button", { name: "More ways to allow" }),
    null,
    "no scopes were offered",
  );
});

test("a paired host's command summary still shows just the command", () => {
  const { card } = mount({ toolName: "run_command", summary: "Run command: git status" });

  assert.ok(screen.getByRole("region", { name: "Run on your Mac?" }));
  assert.match(
    card.querySelector("#approval-summary-approval-1")?.textContent ?? "",
    /^\$ git status$/u,
  );
  assert.ok(within(card).getByText("Aiden is paused until you choose."));
  cleanup();

  // A paired host's file summary asks the same question and keeps the summary as sent.
  mount({ toolName: "edit_file", summary: "Edit file: src/forecast.ts" });
  assert.ok(screen.getByRole("region", { name: "Change files on your Mac?" }));
  assert.ok(screen.getByText("Edit file: src/forecast.ts"));
});

test("a subagent's web search reaches the owner as a plain card with its whole request", () => {
  const summary = subagentOutboundApprovalSummaryV2(
    { toolName: "web_search", kind: "web" },
    { query: "best hikes near Boulder" },
  );
  const { card, decisions } = mount({ toolName: "web_search", summary });

  assert.ok(screen.getByRole("region", { name: "Review before Web search" }));
  assert.equal(
    within(card).getByText(/^Search the public web/u).textContent,
    summary,
    "every line of the request is shown",
  );
  fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
  assert.deepEqual(decisions, [["allow", undefined]]);
});

test("a call that does not touch the Mac reads Review before its tool, and the site it reaches", () => {
  mount({ toolName: "web_fetch", summary: "Fetch https://Docs.Example.com/guide?page=2" });
  assert.ok(
    screen.getByRole("region", { name: "Review before Fetch web page → docs.example.com" }),
  );
  cleanup();
  // A link inside prose names only its host: no trailing punctuation, sign-in or port.
  mount({
    toolName: "calendar__create_event",
    summary: "Create “Review” on https://calendar.example.com, Tue 10:00",
  });
  assert.ok(
    screen.getByRole("region", {
      name: "Review before Calendar create event → calendar.example.com",
    }),
  );
  cleanup();
  mount({ toolName: "web_fetch", summary: "Fetch (https://me:pw@api.example.com:8443/v1)." });
  assert.ok(screen.getByRole("region", { name: "Review before Fetch web page → api.example.com" }));
  cleanup();
  mount({ toolName: "computer_use", summary: "Click Buy" });
  assert.ok(screen.getByRole("region", { name: "Use your Mac with Computer Use?" }));
});

test("a Bot's card names the Bot, keeps its own Always, and notes how often it was allowed", async () => {
  const decisions: Array<[string, ChatApprovalDecisionOptions | undefined]> = [];
  render(
    <TooltipProvider>
      <ChatApprovalCard
        pending={{
          approvalId: "wait-1",
          toolCallId: "call-1",
          toolName: "calendar__create_event",
          summary: "Create event",
          scopes: ["once", "always"],
        }}
        deciding={false}
        onDecide={(decision, options) => decisions.push([decision, options])}
        requester="Ada"
        alwaysOption={{ label: "Always allow for Ada", hint: "Ada won’t ask again for this." }}
        notes={["You’ve allowed this 3 times in the last 2 weeks."]}
      />
    </TooltipProvider>,
  );
  const card = screen.getByRole("region", {
    name: "Request from Ada: Review before Calendar create event",
  });
  assert.ok(within(card).getByText("Ada is paused until you choose."));
  assert.ok(within(card).getByText("You’ve allowed this 3 times in the last 2 weeks."));
  assert.equal(
    screen.getByRole("status").textContent,
    "Ada needs approval for Calendar create event",
  );
  fireEvent.pointerDown(within(card).getByRole("button", { name: "More ways to allow" }), {
    button: 0,
    pointerType: "mouse",
  });
  const items = await screen.findAllByRole("menuitem");
  assert.deepEqual(
    items.map((item) => item.textContent),
    ["Always allow for AdaAda won’t ask again for this."],
  );
  fireEvent.click(items[0]!);
  assert.deepEqual(decisions, [["allow", { scope: "always" }]]);
});

test("a helper's card is named for the helper and takes focus itself, so moving to it answers nothing", () => {
  const cardRef = React.createRef<HTMLElement>();
  const decisions: string[] = [];
  render(
    <TooltipProvider>
      <ChatApprovalCard
        pending={{
          approvalId: "grant-1",
          toolCallId: "call-1",
          toolName: "subagent",
          summary: "Allow writes for Code scout",
          canAllow: true,
          details: {
            kind: "subagent-run-grant",
            lane: "write",
            runId: "run-1",
            childLabel: "Code scout",
            workspaceLabel: "Docs",
            worktreeLabel: null,
            isManagedWorktree: false,
            workspaceRevisionPrefix: "0123456789ab",
            fullHostAccess: false,
            noRollback: false,
          },
        }}
        deciding={false}
        onDecide={(decision) => decisions.push(decision)}
        cardRef={cardRef}
      />
    </TooltipProvider>,
  );
  const card = screen.getByRole("region", { name: /^Request from Code scout: / });
  assert.equal(cardRef.current, card);
  cardRef.current?.focus();
  assert.equal(document.activeElement, card);
  // Enter or Space on the focused card is not a decision.
  fireEvent.keyDown(card, { key: "Enter" });
  fireEvent.keyDown(card, { key: " " });
  assert.deepEqual(decisions, []);
});

test("a card that may only be allowed on another device shows its request and only Deny", () => {
  render(
    <TooltipProvider>
      <ChatApprovalCard
        pending={{
          approvalId: "wait-2",
          toolCallId: "call-2",
          toolName: "send_email",
          summary: "Send the update to the team.",
        }}
        deciding={false}
        onDecide={() => undefined}
        requester="Ada"
        allowElsewhere="Studio Mac"
      />
    </TooltipProvider>,
  );
  const card = screen.getByRole("region");
  assert.ok(within(card).getByText("Send the update to the team."));
  assert.ok(within(card).getByText("Allow it on Studio Mac."));
  assert.deepEqual(
    within(card)
      .getAllByRole("button")
      .map((button) => button.textContent),
    ["Deny"],
  );
});

test("an answered or stale card collapses to one status line", () => {
  const cases: Array<[ApprovalStatus, string]> = [
    [{ decision: "allow" }, "Allowed once"],
    [{ decision: "allow", scope: "once" }, "Allowed once"],
    [{ decision: "allow", scope: "chat" }, "Allowed in this chat"],
    [{ decision: "allow", scope: "always", always: "workspace" }, "Allowed in this workspace"],
    [{ decision: "allow", scope: "always", always: "everywhere" }, "Always allowed"],
    [{ decision: "allow", scope: "always" }, "Always allowed"],
    [{ decision: "deny" }, "Denied"],
    [{ decision: "stale" }, "No longer active"],
  ];
  for (const [status, label] of cases) {
    render(<ApprovalStatusLine status={status} />);
    assert.equal(screen.getByRole("status").textContent, label);
    cleanup();
  }
});

test("an approval that cannot be allowed here offers only Deny", () => {
  const { card } = mount({ toolName: "run_command", summary: "Run command: ls", canAllow: false });

  assert.deepEqual(
    within(card)
      .getAllByRole("button")
      .map((button) => button.textContent),
    ["Deny"],
  );
  assert.ok(within(card).getByText(/cannot safely authorize this action from this view/u));
});

const LOCAL_ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

/** A scheduled-task approval as the schedule tool hands it to the card. */
function scheduledTask(
  overrides: Partial<ScheduledTaskApprovalDetails> = {},
): ScheduledTaskApprovalDetails {
  return {
    kind: "scheduled-task",
    action: "create",
    taskId: null,
    expectedUpdatedAt: null,
    enabled: true,
    name: "Morning briefing",
    prompt: "Summarize overnight commits.\nFlag anything that broke the build.",
    script: null,
    cron: "0 9 * * 1-5",
    timezone: LOCAL_ZONE,
    nextRunAt: Date.now() + 3 * 86_400_000,
    notify: true,
    mode: "llm",
    permission: "read-only",
    workspaceId: "workspace-1",
    workspaceName: "Aiden Agent",
    mcpServerIds: [],
    mcpServerNames: [],
    providerId: "openrouter",
    providerName: "OpenRouter",
    model: "qwen/qwen3-coder",
    modelName: "Qwen3 Coder",
    legacyGlobalMcp: false,
    schedulerEnabled: true,
    ...overrides,
  };
}

function mountSchedule(details: ScheduledTaskApprovalDetails | AssistantAutomationApprovalDetails) {
  return mount({
    toolName:
      details.kind === "scheduled-task" || details.action === "create"
        ? "schedule_task"
        : "edit_automation",
    summary: "Create scheduled task",
    details: details as unknown as ApprovalPrompt["details"],
  });
}

/** Each detail row as its label and what it says, the way a screen reader pairs them. */
function facts(card: HTMLElement): Record<string, string> {
  return Object.fromEntries(
    within(card)
      .getAllByRole("term")
      .map((term) => [term.textContent, term.nextElementSibling?.textContent ?? ""]),
  );
}

test("a scheduled task reads as the task itself: its question, cadence, next run, where it runs and what it is told", () => {
  const { card, decisions } = mountSchedule(scheduledTask());

  assert.equal(screen.getByRole("region", { name: "Save this scheduled task?" }), card);
  assert.ok(within(card).getByText("Morning briefing"));
  assert.ok(
    within(card).getByText(/^Weekdays at 9:00\sAM$/u),
    "the cadence is plain words, never cron",
  );
  assert.equal(within(card).queryByText(/0 9 \* \* 1-5/u), null);
  assert.ok(within(card).getByText(/^Next run /u));
  const rows = facts(card);
  assert.match(
    rows["Runs in"] ?? "",
    /^Aiden Agent.*workspace-1$/u,
    "the project and the exact id it authorizes",
  );
  assert.equal(rows.Access, "Read-only");
  assert.equal(rows.Model, "OpenRouter · Qwen3 Coder");
  assert.equal(rows.Notifications, "On");
  assert.equal(rows["Time zone"], LOCAL_ZONE);
  assert.equal(
    within(card).getByLabelText("Instructions").textContent,
    "Summarize overnight commits.\nFlag anything that broke the build.",
  );
  assert.ok(
    within(card).getByText(
      "Scheduled work runs on this computer while Aiden is open and it's awake.",
    ),
  );
  assert.equal(
    within(card).queryAllByRole("note").length,
    0,
    "a task that will run as asked needs no warning",
  );

  fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
  fireEvent.click(within(card).getByRole("button", { name: "Deny" }));
  assert.deepEqual(decisions, [
    ["allow", undefined],
    ["deny", undefined],
  ]);
});

test("where a task runs follows its scope: connectors by name and id, the whole computer, or no project", () => {
  const { card } = mountSchedule(
    scheduledTask({
      permission: "full",
      workspaceId: null,
      workspaceName: null,
      mcpServerIds: ["gmail-1", "linear-2"],
      mcpServerNames: ["Gmail", "Linear"],
    }),
  );
  const connectors = within(card)
    .getAllByRole("listitem")
    .map((item) => item.textContent);
  assert.equal(connectors.length, 2);
  assert.match(connectors[0] ?? "", /^Gmail .*gmail-1$/u);
  assert.match(connectors[1] ?? "", /^Linear .*linear-2$/u);
  assert.equal(facts(card).Access, "Full access");
  cleanup();

  const { card: global } = mountSchedule(
    scheduledTask({ permission: "full", workspaceId: null, workspaceName: null }),
  );
  assert.equal(facts(global)["Runs in"], "Anywhere on your computer");
  cleanup();

  const { card: unscoped } = mountSchedule(
    scheduledTask({ workspaceId: null, workspaceName: null }),
  );
  assert.equal(facts(unscoped)["Runs in"], "No project");
  assert.equal(facts(unscoped).Access, "Read-only");
});

test("a next run is named only while the task will run on its own, and scheduling off or paused says why", () => {
  const { card: off } = mountSchedule(scheduledTask({ schedulerEnabled: false }));
  assert.equal(within(off).queryByText(/^Next run /u), null);
  assert.equal(
    within(off).getByRole("note").textContent,
    "Scheduling is off. This task will be saved but will not run automatically until you enable scheduling.",
  );
  assert.ok(
    within(off).getByRole("button", { name: "Allow once" }),
    "saving stays possible while scheduling is off",
  );
  cleanup();

  const { card: paused } = mountSchedule(
    scheduledTask({ action: "update", taskId: "task-1", expectedUpdatedAt: 5, enabled: false }),
  );
  assert.ok(screen.getByRole("region", { name: "Update this scheduled task?" }));
  assert.equal(within(paused).queryByText(/^Next run /u), null);
  assert.equal(within(paused).getByRole("note").textContent, "This task stays paused.");
  cleanup();

  const { card: removing } = mountSchedule(
    scheduledTask({ action: "remove", taskId: "task-1", expectedUpdatedAt: 5, enabled: false }),
  );
  assert.ok(screen.getByRole("region", { name: "Delete this scheduled task?" }));
  assert.equal(within(removing).queryByText(/^Next run /u), null);
  assert.equal(
    within(removing).queryAllByRole("note").length,
    0,
    "a deleted task is not described as paused",
  );
  cleanup();

  for (const [action, title] of [
    ["pause", "Pause this scheduled task?"],
    ["resume", "Resume this scheduled task?"],
    ["run_now", "Run this scheduled task now?"],
  ] as const) {
    mountSchedule(scheduledTask({ action, taskId: "task-1", expectedUpdatedAt: 5 }));
    assert.ok(screen.getByRole("region", { name: title }), action);
    cleanup();
  }
});

test("pausing and resuming describe the task as it will be once approved", () => {
  // A proposal carries the task's state while it waits: resuming a paused task, pausing a running one.
  const { card: resuming } = mountSchedule(
    scheduledTask({ action: "resume", taskId: "task-1", expectedUpdatedAt: 5, enabled: false }),
  );
  assert.ok(within(resuming).getByText(/^Next run /u), "a resumed task runs on its own again");
  assert.equal(within(resuming).queryAllByRole("note").length, 0);
  cleanup();

  const { card: pausing } = mountSchedule(
    scheduledTask({ action: "pause", taskId: "task-1", expectedUpdatedAt: 5, enabled: true }),
  );
  assert.equal(within(pausing).queryByText(/^Next run /u), null, "a paused task has no next run");
  assert.equal(
    within(pausing).queryAllByRole("note").length,
    0,
    "the question already says it pauses",
  );
  cleanup();

  const { card: runningNow } = mountSchedule(
    scheduledTask({ action: "run_now", taskId: "task-1", expectedUpdatedAt: 5, enabled: false }),
  );
  assert.equal(within(runningNow).queryByText(/^Next run /u), null);
  assert.equal(
    within(runningNow).getByRole("note").textContent,
    "This task stays paused.",
    "running it once leaves it paused",
  );
});

test("a tall schedule review scrolls as one labelled region with the notes outside it", () => {
  const { card } = mountSchedule(scheduledTask({ schedulerEnabled: false }));
  const review = within(card).getByRole("group", { name: "Task details" });
  assert.equal(review.tabIndex, 0, "keyboard users can scroll it");
  assert.ok(within(review).getByText("Morning briefing"));
  assert.ok(within(review).getByLabelText("Instructions"));
  assert.equal(within(review).queryAllByRole("note").length, 0);
  assert.equal(
    within(card).getAllByRole("note").length,
    1,
    "the scheduling-off note stays in view",
  );
});

test("a script task shows the exact script it will run and no model", () => {
  const script = "npm outdated --json > reports/outdated.json";
  const { card } = mountSchedule(scheduledTask({ mode: "script", prompt: null, script }));

  const rows = facts(card);
  assert.equal(rows.Runs, "Script");
  assert.equal(rows.Model, undefined);
  assert.equal(within(card).getByLabelText("Script").textContent, script);
  assert.equal(within(card).queryByLabelText("Instructions"), null);
});

test("an automation change keeps its own question and the same review", () => {
  const automation: AssistantAutomationApprovalDetails = {
    kind: "assistant-automation",
    action: "edit",
    taskId: "task-1",
    enabled: false,
    name: "Weekly digest",
    prompt: "Write the weekly digest.",
    cron: "0 17 * * 5",
    timezone: LOCAL_ZONE,
    nextRunAt: Date.now() + 86_400_000,
    notify: false,
    mode: "llm",
    permission: "read-only",
    workspaceId: null,
    workspaceName: null,
    mcpServerIds: [],
    mcpServerNames: [],
    providerId: "openrouter",
    providerName: "OpenRouter",
    model: "qwen/qwen3-coder",
    modelName: "Qwen3 Coder",
    schedulerEnabled: true,
  };
  const { card } = mountSchedule(automation);

  assert.equal(screen.getByRole("region", { name: "Change this automation?" }), card);
  assert.equal(facts(card).Notifications, "Off");
  assert.equal(within(card).queryByText(/^Next run /u), null);
  assert.equal(within(card).getByRole("note").textContent, "This task stays paused.");
  cleanup();

  // The Assistant's own new task asks what an ordinary chat's would, not "Change".
  const { taskId: _taskId, enabled: _enabled, ...proposal } = automation;
  mountSchedule({ ...proposal, action: "create" });
  assert.ok(screen.getByRole("region", { name: "Save this scheduled task?" }));
});

function mountWithComposer(
  pending: Partial<ApprovalPrompt> & Pick<ApprovalPrompt, "toolName" | "summary">,
  {
    keyboardShortcuts = true,
    deciding = false,
  }: { keyboardShortcuts?: boolean; deciding?: boolean } = {},
) {
  const decisions: Array<[string, ChatApprovalDecisionOptions | undefined]> = [];
  render(
    <TooltipProvider>
      <ChatApprovalCard
        pending={{ approvalId: "approval-1", toolCallId: "call-1", ...pending }}
        deciding={deciding}
        onDecide={(decision, options) => decisions.push([decision, options])}
        keyboardShortcuts={keyboardShortcuts}
      />
      <textarea aria-label="Message" data-message-draft="" />
    </TooltipProvider>,
  );
  const composer = screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
  composer.focus();
  return { composer, decisions };
}

// The primary modifier the card listens for on this test's platform: ⌘ on a Mac, Ctrl elsewhere.
function primaryKey(key: "Enter" | "Backspace") {
  const mac = detectedKeyboardPlatform() === "darwin";
  return { key, metaKey: mac, ctrlKey: !mac };
}

test("⌘↩ allows once and ⌘⌫ denies while the message box is empty", () => {
  const { composer, decisions } = mountWithComposer({ toolName: "bash", summary: "npm test" });
  fireEvent.keyDown(composer, primaryKey("Enter"));
  fireEvent.keyDown(composer, primaryKey("Backspace"));
  assert.deepEqual(decisions, [
    ["allow", undefined],
    ["deny", undefined],
  ]);
  const allow = screen.getByRole("button", { name: /Allow once/ });
  assert.match(allow.getAttribute("aria-keyshortcuts") ?? "", /\+Enter$/);
});

test("approval keys leave the message box alone once something is typed", () => {
  const { composer, decisions } = mountWithComposer({ toolName: "bash", summary: "npm test" });
  fireEvent.change(composer, { target: { value: "wait, use pnpm" } });
  const enter = fireEvent.keyDown(composer, primaryKey("Enter"));
  const backspace = fireEvent.keyDown(composer, primaryKey("Backspace"));
  assert.deepEqual(decisions, []);
  assert.equal(enter && backspace, true, "the keys reach the message box untouched");

  // The draft still counts once focus moves to the card's buttons.
  const deny = screen.getByRole("button", { name: "Deny" });
  deny.focus();
  fireEvent.keyDown(deny, primaryKey("Enter"));
  fireEvent.keyDown(deny, primaryKey("Backspace"));
  assert.deepEqual(decisions, []);

  // Spaces alone are still typing: ⌘⌫ there deletes to the line start.
  fireEvent.change(composer, { target: { value: "  " } });
  composer.focus();
  fireEvent.keyDown(composer, primaryKey("Backspace"));
  assert.deepEqual(decisions, []);

  // So is an empty box with an attachment or skill staged, which the box marks.
  fireEvent.change(composer, { target: { value: "" } });
  composer.setAttribute("data-message-draft", "attached");
  fireEvent.keyDown(composer, primaryKey("Enter"));
  assert.deepEqual(decisions, []);
});

test("approval keys leave other text fields, the terminal and the file editor alone, even when empty", () => {
  const { decisions } = mountWithComposer({ toolName: "bash", summary: "npm test" });
  const surfaces = [
    Object.assign(document.createElement("input"), { type: "search" }),
    Object.assign(document.createElement("div"), { tabIndex: 0 }),
    Object.assign(document.createElement("div"), { tabIndex: 0 }),
  ];
  surfaces[1]!.setAttribute("data-command-scope", "terminal");
  surfaces[2]!.setAttribute("data-command-scope", "fileEditor");
  for (const surface of surfaces) {
    document.body.append(surface);
    surface.focus();
    fireEvent.keyDown(surface, primaryKey("Enter"));
    fireEvent.keyDown(surface, primaryKey("Backspace"));
    surface.remove();
  }
  assert.deepEqual(decisions, []);
});

test("approval keys stay off while a menu is open, without the modifier, or while deciding", () => {
  const typing = mountWithComposer({ toolName: "bash", summary: "npm test" });
  fireEvent.keyDown(typing.composer, { key: "Enter" });
  fireEvent.keyDown(typing.composer, { ...primaryKey("Enter"), shiftKey: true });
  const menu = openLayer("menu");
  fireEvent.keyDown(typing.composer, primaryKey("Enter"));
  menu.close();
  assert.deepEqual(typing.decisions, []);
  cleanup();

  const sending = mountWithComposer({ toolName: "bash", summary: "npm test" }, { deciding: true });
  fireEvent.keyDown(sending.composer, primaryKey("Enter"));
  assert.deepEqual(sending.decisions, []);
});

test("only a card that takes approval keys answers them, and one that can't allow only denies", () => {
  const passive = mountWithComposer(
    { toolName: "bash", summary: "npm test" },
    { keyboardShortcuts: false },
  );
  fireEvent.keyDown(passive.composer, primaryKey("Enter"));
  fireEvent.keyDown(passive.composer, primaryKey("Backspace"));
  assert.deepEqual(passive.decisions, []);
  cleanup();

  const denyOnly = mountWithComposer({ toolName: "bash", summary: "npm test", canAllow: false });
  fireEvent.keyDown(denyOnly.composer, primaryKey("Enter"));
  fireEvent.keyDown(denyOnly.composer, primaryKey("Backspace"));
  assert.deepEqual(denyOnly.decisions, [["deny", undefined]]);
});

test("while Aiden Live is on an approval, the card says whether to speak or tap", () => {
  const pending: ApprovalPrompt = {
    approvalId: "approval-1",
    toolCallId: "call-1",
    toolName: "run_command",
    summary: "Run command: npm test",
  };
  const view = render(
    <TooltipProvider>
      <ChatApprovalCard
        pending={pending}
        deciding={false}
        onDecide={() => undefined}
        liveVoice="voice"
      />
    </TooltipProvider>,
  );
  assert.equal(screen.getByRole("note").textContent, "Live is listening. Say “allow” or “deny”.");
  view.rerender(
    <TooltipProvider>
      <ChatApprovalCard
        pending={pending}
        deciding={false}
        onDecide={() => undefined}
        liveVoice="tap"
      />
    </TooltipProvider>,
  );
  assert.equal(screen.getByRole("note").textContent, "Live can’t answer this one. Tap to choose.");
  view.rerender(
    <TooltipProvider>
      <ChatApprovalCard pending={pending} deciding={false} onDecide={() => undefined} />
    </TooltipProvider>,
  );
  assert.ok(!screen.queryByRole("note"), "no hint when Live is not on it");
});

/** A hook the agent proposed, as the hooks tool hands it to the card. */
function hookProposal(
  overrides: Partial<HookProposalApprovalDetails> = {},
): HookProposalApprovalDetails {
  return {
    kind: "hook-proposal",
    action: "create",
    name: "Block force pushes",
    scopeLabel: "This workspace (aiden-agent)",
    warnings: [],
    previous: null,
    digestPrefix: "0123456789ab",
    event: "PreToolUse",
    matcher: "run_command",
    command: "jq -r '.tool_input.command' | grep -q 'push -f' && exit 2 || exit 0",
    timeoutSeconds: 30,
    async: false,
    failClosed: false,
    envAllow: [],
    ...overrides,
  };
}

function mountHook(
  details: HookProposalApprovalDetails | Record<string, unknown>,
  extra: Partial<ApprovalPrompt> = {},
) {
  return mount({
    toolName: "hooks",
    summary: "Aiden wants to add a hook. Review and approve it on the computer running this chat.",
    details: details as unknown as ApprovalPrompt["details"],
    ...extra,
  });
}

test("a proposed hook shows where and when it runs and its whole command, and is a held change: Apply once or Dismiss", () => {
  // Even if remembered scopes reached the card, saving a hook stays a one-time decision.
  const { card, decisions } = mountHook(hookProposal(), { scopes: ["once", "chat", "always"] });

  assert.equal(screen.getByRole("region", { name: "Add this hook?" }), card);
  assert.deepEqual(facts(card), {
    Name: "Block force pushes",
    "Runs in": "This workspace (aiden-agent)",
    Event: "PreToolUse",
    Matches: "run_command",
    "Time limit": "30 s",
    "If it fails": "Lets the tool run",
    Environment: "Default only",
    Digest: "0123456789ab",
  });
  assert.equal(
    within(card).getByRole("group", { name: "Complete command" }).textContent,
    "jq -r '.tool_input.command' | grep -q 'push -f' && exit 2 || exit 0",
  );
  assert.deepEqual(
    within(card)
      .getAllByRole("button")
      .map((button) => button.getAttribute("aria-label") ?? button.textContent),
    ["Dismiss", "Apply"],
  );
  fireEvent.click(within(card).getByRole("button", { name: "Apply" }));
  fireEvent.click(within(card).getByRole("button", { name: "Dismiss" }));
  assert.deepEqual(
    decisions,
    [
      ["allow", undefined],
      ["deny", undefined],
    ],
    "Apply and Dismiss send the same answers Allow and Deny did",
  );
});

test("a proposed hook shows a matcher only for events that filter on it", () => {
  // Stop runs on every reply whatever its matcher says, so the card must not make it look narrow.
  const stop = mountHook(hookProposal({ event: "Stop", matcher: "run_command" }));
  assert.equal(facts(stop.card).Matches, undefined);
  cleanup();
  // SessionStart does filter, on the chat's start source.
  const start = mountHook(hookProposal({ event: "SessionStart", matcher: "startup" }));
  assert.equal(facts(start.card).Matches, "startup");
});

test("a hook change shows the current command beside the new one", () => {
  const { card } = mountHook(
    hookProposal({
      action: "update",
      command: 'npx prettier --write "$FILE"',
      event: "PostToolUse",
      matcher: "write_file",
      previous: {
        event: "PostToolUse",
        matcher: "write_file",
        command: "npx prettier --write .",
        timeoutSeconds: 10,
        async: false,
        failClosed: false,
        envAllow: [],
      },
    }),
  );
  assert.ok(screen.getByRole("region", { name: "Change this hook?" }));
  const current = within(card).getByRole("group", { name: "Current command" });
  assert.equal(current.textContent, "npx prettier --write .");
  // A long command scrolls inside its well, so the well takes keyboard focus.
  assert.equal(current.tabIndex, 0);
  assert.equal(
    within(card).getByRole("group", { name: "New command" }).textContent,
    'npx prettier --write "$FILE"',
  );
  // The old and new time limits both read out, each named for screen readers rather than by strike-through alone.
  const timeLimit = facts(card)["Time limit"];
  assert.match(timeLimit, /Before: 10 s/u);
  assert.match(timeLimit, /After: 30 s/u);
});

test("a background hook says so, and a change to a long-running background hook still shows its card", () => {
  const { card } = mountHook(
    hookProposal({
      action: "update",
      event: "PostToolUse",
      matcher: "write_file",
      command: "./scripts/index.sh",
      async: true,
      previous: {
        event: "PostToolUse",
        matcher: "write_file",
        command: "./scripts/index.sh",
        timeoutSeconds: 600,
        async: true,
        failClosed: false,
        envAllow: [],
      },
    }),
  );
  assert.match(facts(card).Runs, /In the background/u);
  assert.match(facts(card)["Time limit"], /Before: 600 s/u);
});

test("a proposed repo hook names the script files its approval covers, and warns when it can't follow them all", () => {
  const { card } = mountHook(
    hookProposal({
      command: "./scripts/lint.sh && npm run check",
      scriptFiles: ["scripts/lint.sh"],
      scriptCoverage: "partial",
    }),
  );
  const files = within(card).getByRole("list", { name: "Script files" });
  assert.deepEqual(
    within(files)
      .getAllByRole("listitem")
      .map((item) => item.textContent),
    ["scripts/lint.sh"],
  );
  assert.match(
    within(card).getByRole("note").textContent ?? "",
    /can’t check every file this command runs/u,
  );
  assert.ok(
    within(card).getByRole("button", { name: "Apply" }),
    "a partial check still lets the owner decide",
  );
  cleanup();

  const { card: plain } = mountHook(hookProposal());
  assert.equal(within(plain).queryByRole("list", { name: "Script files" }) === null, true);
  assert.equal(within(plain).queryByRole("note") === null, true);
});

test("a malformed hook proposal is blocked instead of shown", () => {
  for (const details of [
    { ...hookProposal(), command: "echo ok\u202e" },
    { ...hookProposal(), extra: true },
    { ...hookProposal(), action: "update", previous: null },
    { ...hookProposal(), scriptFiles: ["scripts/ok.sh", "scripts/\u202eevil.sh"] },
    { ...hookProposal(), scriptFiles: "scripts/lint.sh" },
    { ...hookProposal(), scriptCoverage: "full" },
  ]) {
    const { card } = mountHook(details);
    assert.ok(within(card).getByText("Invalid privileged approval blocked"));
    assert.equal(within(card).queryByRole("button", { name: "Allow once" }), null);
    assert.equal(within(card).queryByRole("button", { name: "Apply" }), null);
    assert.equal(within(card).queryByRole("group", { name: "Complete command" }), null);
    cleanup();
  }
});

test("arriving at the card from Go to approval scrolls it into view, focuses it without deciding, and tints it for a moment", () => {
  const { card, decisions } = mount({
    toolName: "run_command",
    summary: "Run command: npm test",
    scopes: ["once"],
  });
  const scrolls: ScrollIntoViewOptions[] = [];
  card.scrollIntoView = (options?: boolean | ScrollIntoViewOptions) => {
    if (typeof options === "object") scrolls.push(options);
  };
  const root = document.documentElement;
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    root.dataset.reduceMotion = "false";
    revealApprovalCard(card);
    assert.equal(document.activeElement, card);
    assert.deepEqual(scrolls, [{ block: "nearest", behavior: "smooth" }]);
    assert.ok(card.hasAttribute("data-approval-arrival"), "a pointer user sees where focus landed");
    mock.timers.tick(1_200);
    assert.equal(card.hasAttribute("data-approval-arrival"), false, "the tint goes after a moment");

    root.dataset.reduceMotion = "true";
    revealApprovalCard(card);
    assert.equal(document.activeElement, card);
    assert.deepEqual(
      scrolls[1],
      { block: "nearest", behavior: "auto" },
      "Reduce Motion still scrolls, at once",
    );
    assert.ok(
      card.hasAttribute("data-approval-arrival"),
      "and still shows where focus landed, held still",
    );
    mock.timers.tick(1_199);
    assert.ok(card.hasAttribute("data-approval-arrival"));
    mock.timers.tick(1);
    assert.equal(card.hasAttribute("data-approval-arrival"), false);
    assert.deepEqual(decisions, []);
  } finally {
    mock.timers.reset();
    delete root.dataset.reduceMotion;
  }
});

test("the next approval updates the same status line and starts with fresh choices", () => {
  const formFill = (approvalId: string): ApprovalPrompt => ({
    approvalId,
    toolCallId: `call-${approvalId}`,
    toolName: "form_fill",
    summary: "Fill the registration form",
    details: {
      kind: "form-fill-batch",
      planId: `plan-${approvalId}`,
      sourceDocument: "patient.txt",
      sourceHashPrefix: "4f43b442e79b",
      targetApp: "Safari",
      targetTitle: "Registration",
      rows: [
        {
          order: 0,
          elementIndex: 3,
          label: "First name",
          value: "Ada",
          sourceLabel: "First name",
          sourceLine: 1,
        },
        {
          order: 1,
          elementIndex: 4,
          label: "Last name",
          value: "Lovelace",
          sourceLabel: "Last name",
          sourceLine: 2,
        },
      ],
      skippedRows: [],
      fillCount: 2,
      reviewCount: 0,
      submitExcluded: true,
    },
  });
  const card = (pending: ApprovalPrompt, pendingCount: number) => (
    <TooltipProvider>
      <ChatApprovalCard
        pending={pending}
        pendingCount={pendingCount}
        deciding={false}
        onDecide={() => undefined}
      />
    </TooltipProvider>
  );
  const view = render(card(formFill("approval-a"), 2));
  const status = screen.getByRole("status");
  assert.match(status.textContent ?? "", /, 1 of 2$/u);
  fireEvent.click(screen.getAllByRole("checkbox")[0]!);
  assert.ok(screen.getByRole("button", { name: "Fill 1 field" }));

  view.rerender(card(formFill("approval-b"), 1));
  // A live region inserted with its text already in place may go unannounced,
  // so the next approval changes the text of the one already on screen.
  assert.equal(screen.getByRole("status"), status);
  assert.doesNotMatch(status.textContent ?? "", /1 of/u);
  assert.ok(
    screen.getAllByRole("checkbox").every((box) => box.getAttribute("aria-checked") === "true"),
    "no field carries over unticked",
  );
  assert.ok(screen.getByRole("button", { name: "Fill 2 fields" }));
});
