import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../main/bots/test-dom";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import { useSettings } from "./queries";
import { useSettingsSave } from "./use-settings-save";
import type { AppSettings } from "./types";
import { SettingsSaveBanner } from "../components/settings/settings-save-banner";

afterEach(cleanup);

type HeldSave = {
  patch: Partial<AppSettings>;
  finish(override?: Partial<AppSettings>): void;
  fail(message?: string): void;
};

function installSettingsIpc(initial: Partial<AppSettings> = {}, options: { hold?: boolean } = {}) {
  let stored: Partial<AppSettings> = { ...initial };
  const held: HeldSave[] = [];
  const patches: Partial<AppSettings>[] = [];

  installBotTestIpc({
    "settings:get": () => stored,
    "settings:set": (value: unknown) => {
      const patch = value as Partial<AppSettings>;
      patches.push(patch);
      if (!options.hold) {
        stored = { ...stored, ...patch };
        return stored;
      }
      return new Promise((resolve, reject) => {
        held.push({
          patch,
          finish(override) {
            stored = { ...stored, ...patch, ...override };
            resolve(stored);
          },
          fail(message = "Disk full") {
            reject(new Error(message));
          },
        });
      });
    },
  });

  return { held, patches, stored: () => stored };
}

test("useSettingsSave applies optimistic updates immediately and serializes rapid writes in FIFO order without disabling controls", async () => {
  const { held, patches } = installSettingsIpc(
    { cacheWarmingEnabled: false, dictationSounds: false },
    { hold: true },
  );

  function Harness() {
    const settings = useSettings();
    const saveState = useSettingsSave();
    return (
      <div>
        <button
          type="button"
          aria-label="Toggle warming"
          aria-pressed={settings.data?.cacheWarmingEnabled === true}
          onClick={() =>
            void saveState.save(
              { cacheWarmingEnabled: !(settings.data?.cacheWarmingEnabled === true) },
              "Couldn't update warming.",
            )
          }
        >
          Warming
        </button>
        <button
          type="button"
          aria-label="Toggle sounds"
          aria-pressed={settings.data?.dictationSounds === true}
          onClick={() =>
            void saveState.save(
              { dictationSounds: !(settings.data?.dictationSounds === true) },
              "Couldn't update sounds.",
            )
          }
        >
          Sounds
        </button>
      </div>
    );
  }

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
    </QueryClientProvider>,
  );

  const warming = await screen.findByRole("button", { name: "Toggle warming" });
  const sounds = screen.getByRole("button", { name: "Toggle sounds" });
  await waitFor(() => assert.equal(warming.getAttribute("aria-pressed"), "false"));

  warming.focus();
  fireEvent.click(warming);
  // Optimistic update is immediate and focus stays on the enabled button.
  assert.equal(warming.getAttribute("aria-pressed"), "true");
  assert.equal(warming.hasAttribute("disabled"), false);
  assert.equal(document.activeElement, warming);
  await waitFor(() => assert.equal(held.length, 1));

  // Second save queues behind the first instead of racing or being dropped.
  fireEvent.click(sounds);
  assert.equal(sounds.getAttribute("aria-pressed"), "true");
  assert.equal(patches.length, 1, "second IPC write waits for the first to finish");

  await act(async () => held[0]!.finish());
  await waitFor(() => assert.equal(held.length, 2));
  assert.deepEqual(patches, [{ cacheWarmingEnabled: true }, { dictationSounds: true }]);

  await act(async () => held[1]!.finish());
  await waitFor(() => assert.equal(sounds.getAttribute("aria-pressed"), "true"));
  assert.equal(warming.getAttribute("aria-pressed"), "true");
});

test("useSettingsSave rolls back only failed keys, preserves concurrent updates from other groups, and supports Retry and Dismiss via SettingsSaveBanner", async () => {
  const { held, patches } = installSettingsIpc(
    { cacheWarmingEnabled: false, longPromptCacheRetention: false },
    { hold: true },
  );

  function Harness() {
    const settings = useSettings();
    const warmingSave = useSettingsSave();
    const hourSave = useSettingsSave();
    return (
      <div>
        <SettingsSaveBanner save={warmingSave} />
        <button
          type="button"
          aria-label="Warming"
          aria-pressed={settings.data?.cacheWarmingEnabled === true}
          onClick={() =>
            void warmingSave.save({ cacheWarmingEnabled: true }, "Couldn't update cache warming.")
          }
        >
          Warming
        </button>
        <button
          type="button"
          aria-label="Hour"
          aria-pressed={settings.data?.longPromptCacheRetention === true}
          onClick={() =>
            void hourSave.save(
              { longPromptCacheRetention: true },
              "Couldn't update cache lifetime.",
            )
          }
        >
          Hour
        </button>
      </div>
    );
  }

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
    </QueryClientProvider>,
  );

  const warming = await screen.findByRole("button", { name: "Warming" });
  const hour = screen.getByRole("button", { name: "Hour" });
  await waitFor(() => assert.equal(warming.getAttribute("aria-pressed"), "false"));

  fireEvent.click(warming);
  fireEvent.click(hour);
  await waitFor(() => assert.equal(held.length, 2));

  // Second group succeeds, first group fails.
  await act(async () => held[1]!.finish());
  await act(async () => held[0]!.fail("Permission denied"));

  // Only the failed key rolls back; the concurrent group's confirmed update stays intact.
  await waitFor(() => assert.equal(warming.getAttribute("aria-pressed"), "false"));
  assert.equal(hour.getAttribute("aria-pressed"), "true");

  // Inline alert banner renders with Retry and Dismiss.
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Changes could not be saved/u);
  assert.match(alert.textContent ?? "", /Permission denied/u);

  // Clicking Retry replays the failed patch and clears the banner on success.
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.equal(held.length, 3));
  assert.deepEqual(patches[2], { cacheWarmingEnabled: true });

  await act(async () => held[2]!.finish());
  await waitFor(() => assert.equal(screen.queryByRole("alert"), null));
  assert.equal(warming.getAttribute("aria-pressed"), "true");

  // A subsequent failure can be dismissed cleanly.
  fireEvent.click(warming);
  await waitFor(() => assert.equal(held.length, 4));
  await act(async () => held[3]!.fail("Temporary error"));
  await screen.findByRole("alert");
  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  assert.equal(screen.queryByRole("alert"), null);
});

test("useSettingsSave debounced revision tracking supersedes earlier pending writes and supports cancelPending", async () => {
  const { patches } = installSettingsIpc({ dictationSounds: false });
  const afterSaveCalls: AppSettings[] = [];
  let controllerRef: ReturnType<typeof useSettingsSave> | null = null;

  function Harness() {
    const controller = useSettingsSave({
      debounceMs: 30,
      optimistic: false,
      afterSave: (saved) => {
        afterSaveCalls.push(saved);
      },
    });
    controllerRef = controller;
    return <SettingsSaveBanner save={controller} />;
  }

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
    </QueryClientProvider>,
  );

  await waitFor(() => assert.ok(controllerRef !== null));

  let firstResult: boolean | undefined;
  let secondResult: boolean | undefined;
  await act(async () => {
    const p1 = controllerRef!.save({ dictationSounds: true }, "Failed", { revision: 1 });
    const p2 = controllerRef!.save({ dictationCleanup: true }, "Failed", { revision: 2 });
    firstResult = await p1;
    secondResult = await p2;
  });

  assert.equal(firstResult, false, "superseded debounced write resolves false without sending IPC");
  assert.equal(secondResult, true, "latest debounced write succeeds");
  assert.deepEqual(patches, [{ dictationCleanup: true }]);
  assert.equal(afterSaveCalls.length, 1);

  // cancelPending prevents a scheduled write from firing.
  let cancelledResult: boolean | undefined;
  await act(async () => {
    const p3 = controllerRef!.save({ dictationSilenceStop: true }, "Failed", { revision: 3 });
    controllerRef!.cancelPending();
    cancelledResult = await p3;
  });
  assert.equal(cancelledResult, false);
  assert.deepEqual(patches, [{ dictationCleanup: true }]);
});
