import { installBotTestIpc } from "./test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { deferred } from "../../../main/shared/async-test-support.js";
import { manualFrames } from "../../lib/frames-test-support";
import { mountWithBotRouter } from "./test-providers";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { BotRoutines } = await import("./bot-routines");

afterEach(cleanup);

const bot = { id: "bot-1", name: "Planner" };

function routine(overrides: Record<string, unknown> = {}) {
  return {
    id: "task-1",
    botId: "bot-1",
    name: "Weekly meal prep",
    prompt: "Plan this week's meals.",
    schedule: { kind: "weekly", days: [0], time: "08:41" },
    timezone: "UTC",
    label: "Every Sunday at 8:41 AM",
    enabled: true,
    updatedAt: 10,
    ...overrides,
  };
}

test("routines show the label the host gives them", async () => {
  installBotTestIpc({ "bots:routines:list": () => [routine()] });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  const list = await screen.findByRole("list", { name: "Routines" });
  assert.ok(within(list).getByText("Weekly meal prep"));
  assert.ok(within(list).getByText("Every Sunday at 8:41 AM"));
});

test("routines show pending recovery and overdue fires", async () => {
  installBotTestIpc({
    "bots:routines:list": () => [
      routine({ pendingFireCount: 1 }),
      routine({
        id: "task-2",
        name: "Morning brief",
        pendingFireCount: 0,
        overdueSince: Date.parse("2026-10-22T09:00:00Z"),
      }),
    ],
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  assert.ok(await screen.findByText("Finishing an earlier run"));
  assert.ok(screen.getByText(/Overdue since/u));
});

test("Add routine builds a weekly schedule from the picked days and time", async () => {
  const calls = installBotTestIpc({
    "bots:routines:list": () => [],
    "bots:routines:create": (input) =>
      routine({ ...(input as object), id: "task-2", label: "Every Sunday at 8:41 AM" }),
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  fireEvent.click(await screen.findByRole("button", { name: /Add routine/u }));
  const dialog = await screen.findByRole("dialog", { name: "Add routine" });

  fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
    target: { value: "Weekly meal prep" },
  });
  fireEvent.click(within(dialog).getByRole("radio", { name: "Weekly" }));
  // Weekly starts on Monday; switch it to Sunday.
  fireEvent.click(within(dialog).getByRole("button", { name: "Monday" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Sunday" }));
  fireEvent.change(within(dialog).getByLabelText("Time"), { target: { value: "08:41" } });
  fireEvent.change(within(dialog).getByRole("textbox", { name: "What should it do?" }), {
    target: { value: "Plan this week's meals." },
  });
  assert.ok(within(dialog).getByText("Every Sunday at 8:41 AM"));
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "bots:routines:create").length, 1),
  );
  const input = calls.find((call) => call.channel === "bots:routines:create")!.args[0] as Record<
    string,
    unknown
  >;
  assert.equal(input.botId, "bot-1");
  assert.equal(input.name, "Weekly meal prep");
  assert.equal(input.prompt, "Plan this week's meals.");
  assert.deepEqual(input.schedule, { kind: "weekly", days: [0], time: "08:41" });
  assert.equal(typeof input.timezone, "string");
});

test("a saved routine can be edited and deleted from its editor", async () => {
  const calls = installBotTestIpc({
    "bots:routines:list": () => [routine()],
    "bots:routines:delete": () => undefined,
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  fireEvent.click(await screen.findByRole("button", { name: /^Weekly meal prep\b/u }));
  const dialog = await screen.findByRole("dialog", { name: "Edit routine" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete routine" }));
  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "bots:routines:delete").length, 1),
  );
  assert.deepEqual(calls.find((call) => call.channel === "bots:routines:delete")!.args[0], {
    botId: "bot-1",
    id: "task-1",
    expectedUpdatedAt: 10,
  });
});

test("editing a routine starts from its saved name, schedule, and message, and saves the change", async () => {
  const calls = installBotTestIpc({
    "bots:routines:list": () => [
      routine(),
      routine({
        id: "task-2",
        name: "Morning brief",
        prompt: "Brief me.",
        schedule: { kind: "daily", time: "07:30" },
        label: "Every day at 7:30 AM",
      }),
    ],
    "bots:routines:update": (input) => routine(input as Record<string, unknown>),
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  // Open Add first, then close it: the next editor must not keep the blank form.
  fireEvent.click(await screen.findByRole("button", { name: /Add routine/u }));
  fireEvent.click(
    within(await screen.findByRole("dialog", { name: "Add routine" })).getByRole("button", {
      name: "Cancel",
    }),
  );
  fireEvent.click(await screen.findByRole("button", { name: /^Weekly meal prep\b/u }));
  const dialog = await screen.findByRole("dialog", { name: "Edit routine" });
  assert.equal(
    (within(dialog).getByRole("textbox", { name: "Name" }) as HTMLInputElement).value,
    "Weekly meal prep",
  );
  assert.equal(
    (within(dialog).getByRole("textbox", { name: "What should it do?" }) as HTMLTextAreaElement)
      .value,
    "Plan this week's meals.",
  );
  assert.equal(
    within(dialog).getByRole("radio", { name: "Weekly" }).getAttribute("aria-checked"),
    "true",
  );
  assert.equal(
    within(dialog).getByRole("button", { name: "Sunday" }).getAttribute("aria-pressed"),
    "true",
  );
  assert.equal((within(dialog).getByLabelText("Time") as HTMLInputElement).value, "08:41");
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
    target: { value: "Sunday meal prep" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "bots:routines:update").length, 1),
  );
  assert.deepEqual(calls.find((call) => call.channel === "bots:routines:update")!.args[0], {
    botId: "bot-1",
    id: "task-1",
    expectedUpdatedAt: 10,
    name: "Sunday meal prep",
    schedule: { kind: "weekly", days: [0], time: "08:41" },
    prompt: "Plan this week's meals.",
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
  });

  // A second routine opens with its own values, not the first one's.
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Edit routine" }), null));
  fireEvent.click(await screen.findByRole("button", { name: /^Morning brief\b/u }));
  const second = await screen.findByRole("dialog", { name: "Edit routine" });
  assert.equal(
    (within(second).getByRole("textbox", { name: "Name" }) as HTMLInputElement).value,
    "Morning brief",
  );
  assert.equal(
    within(second).getByRole("radio", { name: "Every day" }).getAttribute("aria-checked"),
    "true",
  );
});

test("an incomplete routine is not saved and says what is missing", async () => {
  const calls = installBotTestIpc({ "bots:routines:list": () => [] });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  fireEvent.click(await screen.findByRole("button", { name: /Add routine/u }));
  const dialog = await screen.findByRole("dialog", { name: "Add routine" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  assert.ok(await within(dialog).findByText("Give the routine a name."));

  fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
    target: { value: "Weekly" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  assert.ok(await within(dialog).findByText("Tell the Bot what to do."));

  fireEvent.change(within(dialog).getByRole("textbox", { name: "What should it do?" }), {
    target: { value: "Check in." },
  });
  fireEvent.click(within(dialog).getByRole("radio", { name: "Weekly" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Monday" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  assert.ok(await within(dialog).findByText("Choose at least one day."));

  fireEvent.click(within(dialog).getByRole("button", { name: "Tuesday" }));
  fireEvent.change(within(dialog).getByLabelText("Time"), { target: { value: "" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  assert.ok(await within(dialog).findByText("Choose a time."));
  assert.equal(
    calls.some((call) => call.channel === "bots:routines:create"),
    false,
  );
});

test("a time the host refuses keeps the editor open with its reason", async () => {
  installBotTestIpc({
    "bots:routines:list": () => [],
    "bots:routines:create": () =>
      Promise.reject(new Error("Pick a time in the future for this routine.")),
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  fireEvent.click(await screen.findByRole("button", { name: /Add routine/u }));
  const dialog = await screen.findByRole("dialog", { name: "Add routine" });
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
    target: { value: "Reminder" },
  });
  fireEvent.click(within(dialog).getByRole("radio", { name: "Once" }));
  fireEvent.change(within(dialog).getByRole("textbox", { name: "What should it do?" }), {
    target: { value: "Remind me." },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  assert.ok(await within(dialog).findByText("Pick a time in the future for this routine."));
  assert.ok(screen.getByRole("dialog", { name: "Add routine" }));
});

test("with no routines, Try a daily check-in opens a prefilled editor and creates nothing until Save", async () => {
  const calls = installBotTestIpc({
    "bots:routines:list": () => [],
    "bots:routines:create": (input) =>
      routine({ ...(input as object), id: "task-3", label: "Every day at 9:00 AM" }),
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  const suggestion = await screen.findByRole("button", { name: /Try a daily check-in/u });
  assert.match(suggestion.textContent ?? "", /Every day at 9:00 AM/u);
  fireEvent.click(suggestion);

  const dialog = await screen.findByRole("dialog", { name: "Add routine" });
  assert.equal(
    (within(dialog).getByRole("textbox", { name: "Name" }) as HTMLInputElement).value,
    "Daily check-in",
  );
  assert.match(
    (within(dialog).getByRole("textbox", { name: "What should it do?" }) as HTMLTextAreaElement)
      .value,
    /^Check in briefly\. Using what you remember about me/u,
  );
  assert.equal(
    within(dialog).getByRole("radio", { name: "Every day" }).getAttribute("aria-checked"),
    "true",
  );
  assert.equal((within(dialog).getByLabelText("Time") as HTMLInputElement).value, "09:00");
  assert.equal(
    calls.some((call) => call.channel === "bots:routines:create"),
    false,
    "opening creates nothing",
  );

  // Cancel leaves no routine behind; opening it again still starts prefilled.
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(document.querySelector("[role=dialog]") === null, true));
  assert.equal(
    calls.some((call) => call.channel === "bots:routines:create"),
    false,
  );

  fireEvent.click(await screen.findByRole("button", { name: /Try a daily check-in/u }));
  const again = await screen.findByRole("dialog", { name: "Add routine" });
  fireEvent.click(within(again).getByRole("button", { name: "Save" }));
  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "bots:routines:create").length, 1),
  );
  const input = calls.find((call) => call.channel === "bots:routines:create")!.args[0] as Record<
    string,
    unknown
  >;
  assert.equal(input.name, "Daily check-in");
  assert.deepEqual(input.schedule, { kind: "daily", time: "09:00" });
});

test("the daily check-in suggestion is offered only while a Bot has no routines", async () => {
  installBotTestIpc({ "bots:routines:list": () => [routine()] });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  await screen.findByRole("list", { name: "Routines" });
  assert.equal(screen.queryByRole("button", { name: /Try a daily check-in/u }) === null, true);
});

test("routines that fail to load say so instead of claiming there are none", async () => {
  let attempts = 0;
  installBotTestIpc({
    "bots:routines:list": () => {
      attempts += 1;
      return attempts === 1 ? Promise.reject(new Error("offline")) : [routine()];
    },
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  const alert = await screen.findByRole("alert");
  assert.ok(within(alert).getByText("Aiden couldn’t load Planner’s routines."));
  assert.equal(screen.queryByText(/No routines yet/u), null);
  fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
  assert.ok(await screen.findByText("Every Sunday at 8:41 AM"));
});

test("a saved or deleted routine changes the list at once, without waiting for it to be read again", async () => {
  let listReads = 0;
  installBotTestIpc({
    "bots:routines:list": () => {
      listReads += 1;
      // Only the first read answers; later rereads hang, so the list must come from the editor's answer.
      return listReads === 1 ? [routine()] : new Promise<never>(() => undefined);
    },
    "bots:routines:create": (input) =>
      routine({
        ...(input as Record<string, unknown>),
        id: "task-2",
        label: "Every day at 7:30 AM",
        updatedAt: 20,
      }),
    "bots:routines:delete": () => undefined,
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  await screen.findByRole("button", { name: /^Weekly meal prep\b/u });
  fireEvent.click(screen.getByRole("button", { name: /Add routine/u }));
  const add = await screen.findByRole("dialog", { name: "Add routine" });
  fireEvent.change(within(add).getByRole("textbox", { name: "Name" }), {
    target: { value: "Morning brief" },
  });
  fireEvent.change(within(add).getByRole("textbox", { name: "What should it do?" }), {
    target: { value: "Brief me." },
  });
  fireEvent.click(within(add).getByRole("radio", { name: "Every day" }));
  fireEvent.click(within(add).getByRole("button", { name: "Save" }));
  assert.ok(await screen.findByRole("button", { name: /^Morning brief\b/u }));
  assert.ok(screen.getByRole("button", { name: /^Weekly meal prep\b/u }));

  fireEvent.click(screen.getByRole("button", { name: /^Weekly meal prep\b/u }));
  const edit = await screen.findByRole("dialog", { name: "Edit routine" });
  fireEvent.click(within(edit).getByRole("button", { name: "Delete routine" }));
  await waitFor(() =>
    assert.equal(screen.queryByRole("button", { name: /^Weekly meal prep\b/u }), null),
  );
  assert.ok(screen.getByRole("button", { name: /^Morning brief\b/u }));
});

test("toggling a routine's inline switch updates enabled optimistically", async () => {
  const updates: unknown[] = [];
  let saved = routine();
  installBotTestIpc({
    "bots:routines:list": () => [saved],
    "bots:routines:update": (input) => {
      updates.push(input);
      saved = routine({ ...(input as Record<string, unknown>), updatedAt: 11 });
      return saved;
    },
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  const toggle = await screen.findByRole("switch", { name: "Enable Weekly meal prep" });
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(updates.length, 1));
  assert.deepEqual(updates[0], {
    botId: "bot-1",
    id: "task-1",
    expectedUpdatedAt: 10,
    enabled: false,
  });
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));
});

test("a failed inline routine toggle rolls back to its saved state", async () => {
  const saved = routine({ enabled: true });
  installBotTestIpc({
    "bots:routines:list": () => [saved],
    "bots:routines:update": () => Promise.reject(new Error("Host busy")),
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  const toggle = await screen.findByRole("switch", { name: "Enable Weekly meal prep" });
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "true"));
});

test("cancelling a wake-up sends its revision and returns focus even when main refuses", async () => {
  const wakeUp = routine({
    name: "Wake-up",
    prompt: "Check flight status.",
    schedule: { kind: "once", date: "2026-10-28", time: "15:10" },
    label: "Once",
    wakeUp: { setAt: 1 },
    updatedAt: 7,
  });
  const cancelDelete = deferred();
  const calls = installBotTestIpc({
    "bots:routines:list": () => [wakeUp],
    "bots:routines:delete": () => cancelDelete.promise,
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  const cancelBtn = await screen.findByRole("button", { name: "Cancel" });
  cancelBtn.focus();
  const frames = manualFrames();
  try {
    fireEvent.click(cancelBtn);
    await waitFor(() =>
      assert.equal(calls.filter((call) => call.channel === "bots:routines:delete").length, 1),
    );
    assert.deepEqual(calls.find((call) => call.channel === "bots:routines:delete")!.args[0], {
      botId: "bot-1",
      id: "task-1",
      expectedUpdatedAt: 7,
    });
    await waitFor(() => assert.equal(screen.queryByText("Check flight status."), null));
    await act(async () => {
      cancelDelete.reject(new Error("Host busy"));
      await Promise.resolve();
    });
    await screen.findByText("Check flight status.");
    assert.equal(frames.pending(), 1, "the refusal commit must not cancel the focus frame");
    act(() => frames.advance(16));
    assert.equal(document.activeElement, screen.getByRole("button", { name: /Add routine/u }));
  } finally {
    frames.restore();
  }
});

test("failing routines and wake-ups show lastError and Fix with Aiden sends one repair prompt while in flight", async () => {
  let resolveSend!: () => void;
  const sends: Array<Record<string, unknown>> = [];
  installBotTestIpc({
    "bots:routines:list": () => [
      routine({
        id: "task-err",
        name: "Weekly meal prep",
        lastResult: "error",
        lastError: "Calendar token expired",
      }),
      routine({
        id: "wake-err",
        name: "Wake-up",
        prompt: "Check booking.",
        wakeUp: { setAt: 1 },
        pendingFireCount: 0,
        lastResult: "error",
        lastError: "Webhook timed out",
      }),
    ],
    "bots:send": (input) => {
      sends.push(input as Record<string, unknown>);
      return new Promise<void>((resolve) => {
        resolveSend = resolve;
      });
    },
  });
  await mountWithBotRouter(<BotRoutines bot={bot} />, { initialPath: "/bots/bot-1" });
  assert.ok(await screen.findByText("Calendar token expired"));
  assert.ok(screen.getByText("Webhook timed out"));

  const fixBtn = screen.getByRole("button", { name: "Fix Weekly meal prep with Aiden" });
  fireEvent.click(fixBtn);
  fireEvent.click(fixBtn);
  await waitFor(() => assert.equal(sends.length, 1));
  assert.equal(sends[0]!.botId, "bot-1");
  assert.equal(typeof sends[0]!.requestId, "string");
  assert.match(String(sends[0]!.text), /task-err/u);
  assert.match(String(sends[0]!.text), /Weekly meal prep/u);
  assert.match(String(sends[0]!.text), /Calendar token expired/u);
  assert.equal((fixBtn as HTMLButtonElement).disabled, true);

  resolveSend();
  await waitFor(() => assert.equal((fixBtn as HTMLButtonElement).disabled, false));
});

test("Fix with Aiden uses a custom onFixWithAiden callback instead of bots:send", async () => {
  const received: Array<{ prompt: string; routineId: string }> = [];
  const calls = installBotTestIpc({
    "bots:routines:list": () => [
      routine({
        id: "task-custom",
        name: "Morning brief",
        lastResult: "error",
        lastError: "Missing RSS feed",
      }),
    ],
  });
  await mountWithBotRouter(
    <BotRoutines
      bot={bot}
      onFixWithAiden={(prompt, item) => {
        received.push({ prompt, routineId: item.id });
      }}
    />,
    { initialPath: "/bots/bot-1" },
  );
  const fixBtn = await screen.findByRole("button", { name: "Fix Morning brief with Aiden" });
  fireEvent.click(fixBtn);
  await waitFor(() => assert.equal(received.length, 1));
  assert.equal(received[0]!.routineId, "task-custom");
  assert.match(received[0]!.prompt, /Missing RSS feed/u);
  assert.equal(
    calls.some((call) => call.channel === "bots:send"),
    false,
  );
});

test("active routines show Running status and a per-run Stop button calling bots:routines:stop", async () => {
  const calls = installBotTestIpc({
    "bots:routines:list": () => [
      routine({ id: "task-running", name: "Morning brief" }),
      routine({ id: "task-idle", name: "Evening wrap" }),
    ],
    "bots:routines:stop": () => ({ kind: "idle" }),
  });
  await mountWithBotRouter(
    <BotRoutines
      bot={bot}
      activeRoutines={[
        {
          routineId: "task-running",
          name: "Morning brief",
          submissionId: "sub-1",
          startedAt: 1_000,
        },
      ]}
    />,
    { initialPath: "/bots/bot-1" },
  );
  await screen.findByText("Running");
  const stopBtn = await screen.findByRole("button", { name: "Stop Morning brief" });
  assert.equal(screen.queryByRole("button", { name: "Stop Evening wrap" }), null);
  fireEvent.click(stopBtn);
  await waitFor(() =>
    assert.ok(
      calls.some(
        (call) =>
          call.channel === "bots:routines:stop" &&
          (call.args[0] as { botId?: string; routineId?: string })?.botId === "bot-1" &&
          (call.args[0] as { botId?: string; routineId?: string })?.routineId === "task-running",
      ),
    ),
  );
});
