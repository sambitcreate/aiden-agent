import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { BotIssue, BotIssueAction } from "../../shared/bot-issues";
import { BOT_DISMISSED_UNKNOWN_COST_HINT, BotIssueCard } from "./bot-issue-card";

afterEach(() => cleanup());

const ISSUE: BotIssue = {
  id: "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c",
  botId: "bot:ada",
  kind: "routine_failed",
  dedupeKey: "routine:r1:failed",
  title: "Ada couldn’t finish your morning briefing",
  body: "The model was unavailable, so nothing ran.",
  routineId: "r1",
  actions: [{ kind: "keep_waiting" }, { kind: "stop_run" }],
  createdAt: 1_000,
};

function mount() {
  const actions: BotIssueAction[] = [];
  render(
    <BotIssueCard
      issue={ISSUE}
      onAct={async (action) => {
        actions.push(action);
      }}
    />,
  );
  return { actions };
}

const buttonNames = () => screen.getAllByRole("button").map((button) => button.textContent);

test("an open issue shows its title, body and action buttons and calls onAct", async () => {
  const { actions } = mount();
  screen.getByRole("group", { name: ISSUE.title });
  screen.getByText(ISSUE.body);
  assert.deepEqual(buttonNames(), ["Keep waiting", "Stop run"]);

  fireEvent.click(screen.getByRole("button", { name: "Stop run" }));
  await waitFor(() => assert.deepEqual(actions, [{ kind: "stop_run" }]));
  assert.equal(actions.length, 1, "one answer per click");
});

test("an access issue offers Allow this folder and calls onAct with allow_folder", async () => {
  const actions: BotIssueAction[] = [];
  render(
    <BotIssueCard
      issue={{ ...ISSUE, kind: "access_needed", actions: [{ kind: "allow_folder" }] }}
      onAct={(action) => {
        actions.push(action);
      }}
    />,
  );
  const button = screen.getByRole("button", { name: "Allow this folder" });
  button.focus();
  assert.equal(document.activeElement, button);
  fireEvent.click(button);
  await waitFor(() => assert.deepEqual(actions, [{ kind: "allow_folder" }]));
});

test("buttons keep focus-visible styling", () => {
  mount();
  const buttons = screen.getAllByRole("button");
  // Tab order is document order for controls at tabIndex 0; nothing is
  // removed from it, and each action can take keyboard focus.
  assert.deepEqual(
    buttons.map((button) => button.tabIndex),
    [0, 0],
  );
  for (const button of buttons) {
    button.focus();
    assert.equal(document.activeElement, button, button.textContent ?? "");
  }
  // The shared Button primitive owns the visible ring: it is not a div or a span.
  for (const button of buttons) assert.equal(button.tagName, "BUTTON");
});

test("an access issue has a Not now exit that sends only dismissal", async () => {
  const actions: BotIssueAction[] = [];
  render(
    <BotIssueCard
      issue={{
        ...ISSUE,
        kind: "access_needed",
        actions: [{ kind: "dismiss_access" }, { kind: "open_settings", section: "access" }],
      }}
      onAct={(action) => {
        actions.push(action);
      }}
    />,
  );
  assert.deepEqual(buttonNames(), ["Not now", "Review access"]);
  const dismiss = screen.getByRole("button", { name: "Not now" });
  dismiss.focus();
  assert.equal(document.activeElement, dismiss);
  fireEvent.click(dismiss);
  await waitFor(() => assert.deepEqual(actions, [{ kind: "dismiss_access" }]));
});

test("in-chat execution-cost cards replace the no-op Open chat button with Resume when interrupted or a hint when dismissed", async () => {
  const costIssue: BotIssue = {
    ...ISSUE,
    kind: "preflight_failed",
    dedupeKey: "execution-cost:dispatch-1",
    title: "Review this run before resuming",
    body: "500: Connection error — The prior provider request may have incurred charges, but its cost is unknown.",
    actions: [{ kind: "open_chat" }],
  };

  let resumed = 0;
  const { rerender } = render(
    <BotIssueCard
      issue={costIssue}
      inChat
      onResumeRun={() => {
        resumed += 1;
      }}
      onAct={() => undefined}
    />,
  );
  assert.equal(screen.queryByRole("button", { name: "Open chat" }), null);
  fireEvent.click(screen.getByRole("button", { name: "Resume" }));
  await waitFor(() => assert.equal(resumed, 1));

  // After the interrupted turn is dismissed, no dead button remains and the hint explains how to confirm.
  rerender(<BotIssueCard issue={costIssue} inChat onAct={() => undefined} />);
  assert.equal(screen.queryByRole("button", { name: "Open chat" }), null);
  assert.equal(screen.queryByRole("button", { name: "Resume" }), null);
  screen.getByText(BOT_DISMISSED_UNKNOWN_COST_HINT);
});
