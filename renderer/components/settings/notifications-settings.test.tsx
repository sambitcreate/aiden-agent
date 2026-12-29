import "../../main/bots/test-dom";
import { installBotTestIpc } from "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { SettingsSection } from "../../lib/settings-section";
import { NotificationsSettings } from "./notifications-settings";

afterEach(() => {
  cleanup();
});

function mount(
  saved: Record<string, unknown> = {},
  options: {
    failSave?: boolean;
    onOpenSection?: (section: SettingsSection) => void;
  } = {},
) {
  let current: Record<string, unknown> = { ...saved };
  const calls = installBotTestIpc({
    "settings:get": () => current,
    "settings:set": (patch: unknown) => {
      if (options.failSave) throw new Error("disk full");
      current = { ...current, ...(patch as Record<string, unknown>) };
      return current;
    },
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false, gcTime: 0 } },
  });
  render(
    <QueryClientProvider client={client}>
      <NotificationsSettings onOpenSection={options.onOpenSection} />
    </QueryClientProvider>,
  );
  return calls;
}

const saves = (calls: { channel: string; args: unknown[] }[]) =>
  calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]);

test("Message previews defaults to on, saves false on toggle, and updates live banner preview", async () => {
  const calls = mount({});
  const toggle = await screen.findByRole("switch", { name: "Message previews" });
  await waitFor(() => assert.equal((toggle as HTMLButtonElement).disabled, false));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(
    screen.getByTestId("notification-banner-preview-body").textContent,
    "Drafted the Q3 summary — ready for your review.",
  );
  assert.ok(screen.getByText("How banners appear right now with previews turned on."));

  await act(async () => fireEvent.click(toggle));
  await waitFor(() => assert.deepEqual(saves(calls), [{ notificationPreviews: false }]));
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));
  assert.equal(
    screen.getByTestId("notification-banner-preview-body").textContent,
    "Needs your input",
  );
  assert.ok(screen.getByText("How banners appear right now with previews turned off."));
});

test("renders saved notificationPreviews: false and shows inline SettingsSaveBanner on save failure", async () => {
  mount({ notificationPreviews: false });
  const toggle = await screen.findByRole("switch", { name: "Message previews" });
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));
  assert.equal(
    screen.getByTestId("notification-banner-preview-body").textContent,
    "Needs your input",
  );

  cleanup();
  const failedCalls = mount({}, { failSave: true });
  const retryToggle = await screen.findByRole("switch", { name: "Message previews" });
  await waitFor(() => assert.equal((retryToggle as HTMLButtonElement).disabled, false));
  await act(async () => fireEvent.click(retryToggle));
  await waitFor(() => assert.deepEqual(saves(failedCalls), [{ notificationPreviews: false }]));
  await waitFor(() => assert.equal(retryToggle.getAttribute("aria-checked"), "true"));
  const alert = await screen.findByRole("alert");
  assert.ok(alert.textContent?.includes("Couldn't save the notification previews setting."));
  assert.equal(
    screen.getByTestId("notification-banner-preview-body").textContent,
    "Drafted the Q3 summary — ready for your review.",
  );
});

test("Where schedules live rows navigate to Scheduled tasks and Bots", async () => {
  const opened: SettingsSection[] = [];
  mount({}, { onOpenSection: (section) => opened.push(section) });
  const scheduledRow = await screen.findByRole("button", { name: /Scheduled tasks/u });
  const botsRow = screen.getByRole("button", { name: /Bots/u });

  fireEvent.click(scheduledRow);
  fireEvent.click(botsRow);
  assert.deepEqual(opened, ["scheduledTasks", "bots"]);
});
