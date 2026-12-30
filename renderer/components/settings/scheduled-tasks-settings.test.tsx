import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { emitBotTestNotification, installBotTestIpc } from "../../main/bots/test-dom";
import { mountWithBotRouter } from "../../main/bots/test-providers";
import { KEEP_AWAKE_CHANGED_CHANNEL, type KeepAwakeStatus } from "../../shared/keep-awake";
import { ScheduledTasksSettings } from "./scheduled-tasks-settings";

afterEach(cleanup);

const idle: KeepAwakeStatus = {
  supported: true,
  enabled: true,
  holding: false,
  pausedWhileIdle: false,
  counts: {},
};

async function mount(status: KeepAwakeStatus = idle, stored: Record<string, unknown> = {}) {
  let settings = { ...stored };
  const patches: unknown[] = [];
  installBotTestIpc({
    "schedule:settings": (patch: unknown) => {
      if (patch && typeof patch === "object") {
        patches.push(patch);
        const keepAwake = (patch as { keepAwakeWhileWorking?: unknown }).keepAwakeWhileWorking;
        if (typeof keepAwake === "boolean")
          settings = { ...settings, keepAwakeWhileWorking: keepAwake ? undefined : false };
      }
      return {
        enabled: true,
        defaultMode: "llm",
        defaultPermission: "read-only",
        defaultMcpEnabled: false,
        defaultNotify: true,
        defaultTimezone: "UTC",
        keepAwakeWhileWorking: settings.keepAwakeWhileWorking !== false,
      };
    },
    "schedule:keepAwakeStatus": () => status,
    "schedule:list": () => [],
    "mcp:list": () => [],
  });
  await mountWithBotRouter(<ScheduledTasksSettings />, { initialPath: "/settings" });
  return { patches, stored: () => settings };
}

test("While you're away follows Background execution and turning keep-awake off saves false", async () => {
  const page = await mount();
  const groups = screen.getAllByRole("heading", { level: 2 }).map((heading) => heading.textContent);
  assert.deepEqual(groups.slice(0, 2), ["Background execution", "While you're away"]);

  const row = await screen.findByRole("group", {
    name: "Keep this computer awake while Aiden works",
  });
  within(row).getByText(/closing a laptop's lid still puts it to sleep/u);
  await within(row).findByText("Not needed right now");
  const toggle = within(row).getByRole("switch", {
    name: "Keep this computer awake while Aiden works",
  });
  // On by default.
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "true"));

  fireEvent.click(toggle);
  await waitFor(() => assert.deepEqual(page.patches, [{ keepAwakeWhileWorking: false }]));
  assert.equal(page.stored().keepAwakeWhileWorking, false);
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));
});

test("the live line follows main's pushes", async () => {
  await mount();
  const row = await screen.findByRole("group", {
    name: "Keep this computer awake while Aiden works",
  });
  await within(row).findByText("Not needed right now");
  act(() => {
    emitBotTestNotification(KEEP_AWAKE_CHANGED_CHANNEL, {
      ...idle,
      holding: true,
      counts: { chat: 1 },
    });
  });
  await within(row).findByText("Keeping awake: 1 chat working");
});

test("a host that can't keep itself awake shows no keep-awake row", async () => {
  await mount({ ...idle, supported: false });
  await screen.findByText("Background execution");
  await waitFor(() =>
    assert.equal(
      screen.queryByRole("group", { name: "Keep this computer awake while Aiden works" }),
      null,
    ),
  );
});

test("New task defaults folds with a live summary, preserves half-filled timezone, and opens automatically on Full permission", async () => {
  await mount();
  const trigger = await screen.findByRole("button", { name: /^New task defaults/u });
  await waitFor(() => assert.match(trigger.textContent ?? "", /Ask Aiden · Read-only · UTC/u));
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  // Open, type a partial timezone, close and reopen — input stays mounted.
  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  const tzInput = screen.getByRole("textbox", { name: "Default timezone" }) as HTMLInputElement;
  fireEvent.change(tzInput, { target: { value: "America/Los" } });
  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  fireEvent.click(trigger);
  assert.equal(
    (screen.getByRole("textbox", { name: "Default timezone" }) as HTMLInputElement).value,
    "America/Los",
  );
  cleanup();

  // When defaultPermission is "full", New task defaults opens automatically.
  installBotTestIpc({
    "schedule:settings": () => ({
      enabled: true,
      defaultMode: "script",
      defaultPermission: "full",
      defaultMcpEnabled: false,
      defaultNotify: true,
      defaultTimezone: "America/New_York",
      keepAwakeWhileWorking: true,
    }),
    "schedule:keepAwakeStatus": () => idle,
    "schedule:list": () => [],
    "mcp:list": () => [],
  });
  await mountWithBotRouter(<ScheduledTasksSettings />, { initialPath: "/settings" });
  const fullTrigger = await screen.findByRole("button", { name: /^New task defaults/u });
  await waitFor(() => {
    assert.equal(fullTrigger.getAttribute("aria-expanded"), "true");
    assert.match(fullTrigger.textContent ?? "", /Run script · Full · America\/New_York/u);
  });
});

test("clearing Default timezone shows inline validation feedback and valid changes save cleanly", async () => {
  const page = await mount();
  fireEvent.click(await screen.findByRole("button", { name: /^New task defaults/u }));
  const input = await screen.findByRole("textbox", { name: "Default timezone" });
  await waitFor(() => assert.equal((input as HTMLInputElement).value, "UTC"));

  fireEvent.change(input, { target: { value: "   " } });
  fireEvent.blur(input);

  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Enter an IANA timezone/u);
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.deepEqual(page.patches, []);

  fireEvent.change(input, { target: { value: "America/New_York" } });
  assert.equal(screen.queryByRole("alert"), null);
  fireEvent.blur(input);

  await waitFor(() => assert.deepEqual(page.patches, [{ defaultTimezone: "America/New_York" }]));
  assert.equal(screen.queryByRole("alert"), null);
  assert.equal(screen.queryByText("Saved"), null, "settings saves do not add a success label");
});

test("a timezone change made while another scheduled save is in flight queues instead of being dropped", async () => {
  let stored: Record<string, unknown> = {};
  const patches: unknown[] = [];
  let releaseFirst!: () => void;
  const firstGate = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  let calls = 0;
  installBotTestIpc({
    "schedule:settings": async (patch: unknown) => {
      if (!patch || typeof patch !== "object") {
        return {
          enabled: true,
          defaultMode: "llm",
          defaultPermission: "read-only",
          defaultMcpEnabled: false,
          defaultNotify: true,
          defaultTimezone: "UTC",
          keepAwakeWhileWorking: true,
        };
      }
      const next = patch as Partial<{ defaultTimezone: string; enabled: boolean }>;
      patches.push(next);
      calls += 1;
      if (calls === 1) await firstGate;
      stored = { ...stored, ...next };
      return {
        enabled: stored.enabled !== false,
        defaultMode: "llm",
        defaultPermission: "read-only",
        defaultMcpEnabled: false,
        defaultNotify: true,
        defaultTimezone: (stored.defaultTimezone as string | undefined) ?? "UTC",
        keepAwakeWhileWorking: true,
      };
    },
    "schedule:keepAwakeStatus": () => idle,
    "schedule:list": () => [],
    "mcp:list": () => [],
  });
  await mountWithBotRouter(<ScheduledTasksSettings />, { initialPath: "/settings" });

  const toggle = await screen.findByRole("switch", { name: "Enable scheduled tasks" });
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(patches.length, 1));
  fireEvent.click(screen.getByRole("button", { name: /^New task defaults/u }));
  const input = await screen.findByRole("textbox", { name: "Default timezone" });
  await waitFor(() => assert.equal((input as HTMLInputElement).value, "UTC"));
  fireEvent.change(input, { target: { value: "America/New_York" } });
  fireEvent.blur(input);
  assert.equal(patches.length, 1, "the queued timezone save waits for the in-flight write");

  releaseFirst();
  await waitFor(() => assert.equal(patches.length, 2));
  assert.deepEqual(patches, [{ enabled: false }, { defaultTimezone: "America/New_York" }]);
  await waitFor(() => assert.equal(screen.queryByRole("alert") === null, true));
});

test("Delete scheduled task AlertDialog stays open while deleting and surfaces an inline alert on failure", async () => {
  let rejectRemove!: (error: Error) => void;
  installBotTestIpc({
    "schedule:settings": () => ({
      enabled: true,
      defaultMode: "llm",
      defaultPermission: "read-only",
      defaultMcpEnabled: false,
      defaultNotify: true,
      defaultTimezone: "UTC",
      keepAwakeWhileWorking: true,
    }),
    "schedule:keepAwakeStatus": () => idle,
    "schedule:list": () => [
      {
        id: "task-1",
        name: "Nightly summary",
        prompt: "Summarize",
        enabled: true,
        schedule: { kind: "interval", everyMinutes: 60 },
        updatedAt: 100,
      },
    ],
    "schedule:remove": () =>
      new Promise<void>((_, reject) => {
        rejectRemove = reject;
      }),
    "mcp:list": () => [],
  });
  await mountWithBotRouter(<ScheduledTasksSettings />, { initialPath: "/settings" });

  await screen.findByText("Nightly summary");
  fireEvent.click(screen.getByRole("button", { name: "Delete Nightly summary" }));
  const confirm = await screen.findByRole("alertdialog", { name: "Delete this scheduled task?" });
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  assert.equal(confirm.getAttribute("aria-busy"), "true");

  rejectRemove(new Error("Schedule locked"));
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Schedule locked/u);
  assert.ok(screen.getByRole("alertdialog", { name: "Delete this scheduled task?" }));
  assert.ok(screen.getByRole("button", { name: "Try again" }));
});
