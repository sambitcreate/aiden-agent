import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../main/bots/test-dom";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import * as React from "react";
import { useSettings } from "./queries";
import {
  combineSettingsSaveControllers,
  useSettingsSave,
  useSettingsSaveQueue,
} from "./use-settings-save";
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
              {
                cacheWarmingEnabled: !(settings.data?.cacheWarmingEnabled === true),
              },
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
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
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
    const p1 = controllerRef!.save({ dictationSounds: true }, "Failed", {
      revision: 1,
    });
    const p2 = controllerRef!.save({ dictationCleanup: true }, "Failed", {
      revision: 2,
    });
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
    const p3 = controllerRef!.save({ dictationSilenceStop: true }, "Failed", {
      revision: 3,
    });
    controllerRef!.cancelPending();
    cancelledResult = await p3;
  });
  assert.equal(cancelledResult, false);
  assert.deepEqual(patches, [{ dictationCleanup: true }]);
});

test("a stale full response from one sibling controller never reverts another controller's newer save", async () => {
  const { held } = installSettingsIpc(
    { cacheWarmingEnabled: false, longPromptCacheRetention: false },
    { hold: true },
  );

  function Harness() {
    const settings = useSettings();
    const warmingSave = useSettingsSave();
    const hourSave = useSettingsSave();
    return (
      <div>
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

  // Sibling B resolves first with both keys confirmed.
  await act(async () => held[1]!.finish());
  await waitFor(() => assert.equal(hour.getAttribute("aria-pressed"), "true"));
  // Sibling A resolves last with a stale snapshot of B's key.
  await act(async () =>
    held[0]!.finish({
      longPromptCacheRetention: false,
      cacheWarmingEnabled: true,
    }),
  );
  await waitFor(() => assert.equal(warming.getAttribute("aria-pressed"), "true"));
  assert.equal(
    hour.getAttribute("aria-pressed"),
    "true",
    "the earlier controller's full response must not overwrite the newer sibling value",
  );
});

test("a failed write rolls back with a sibling queued, and a later sibling success keeps its error retryable", async () => {
  const { held, patches } = installSettingsIpc(
    { cacheWarmingEnabled: false, longPromptCacheRetention: false },
    { hold: true },
  );

  function Harness() {
    const settings = useSettings();
    const saveState = useSettingsSave();
    return (
      <div>
        <SettingsSaveBanner save={saveState} />
        <button
          type="button"
          aria-label="Warming"
          aria-pressed={settings.data?.cacheWarmingEnabled === true}
          onClick={() =>
            void saveState.save({ cacheWarmingEnabled: true }, "Couldn't update cache warming.")
          }
        >
          Warming
        </button>
        <button
          type="button"
          aria-label="Hour"
          aria-pressed={settings.data?.longPromptCacheRetention === true}
          onClick={() =>
            void saveState.save(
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
  await waitFor(() => assert.equal(held.length, 1));

  // First write fails while the sibling is still queued: its own key rolls back
  // immediately instead of being skipped because pending > 1.
  await act(async () => held[0]!.fail("Permission denied"));
  await waitFor(() => assert.equal(held.length, 2));
  assert.equal(warming.getAttribute("aria-pressed"), "false");
  assert.equal(hour.getAttribute("aria-pressed"), "true");
  assert.match((await screen.findByRole("alert")).textContent ?? "", /Permission denied/u);

  // The sibling succeeds; the earlier failure stays visible and retryable.
  await act(async () => held[1]!.finish());
  await waitFor(() => assert.equal(hour.getAttribute("aria-pressed"), "true"));
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Couldn't update cache warming\./u);
  assert.match(alert.textContent ?? "", /Permission denied/u);

  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.equal(held.length, 3));
  assert.deepEqual(patches[2], { cacheWarmingEnabled: true });
  await act(async () => held[2]!.finish());
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  await waitFor(() => assert.equal(warming.getAttribute("aria-pressed"), "true"));
});

test("two failures queued in one batch are both kept, rolled back, and retried together", async () => {
  const { held, patches } = installSettingsIpc(
    { cacheWarmingEnabled: false, longPromptCacheRetention: false },
    { hold: true },
  );

  function Harness() {
    const settings = useSettings();
    const saveState = useSettingsSave();
    return (
      <div>
        <SettingsSaveBanner save={saveState} />
        <button
          type="button"
          aria-label="Warming"
          aria-pressed={settings.data?.cacheWarmingEnabled === true}
          onClick={() =>
            void saveState.save({ cacheWarmingEnabled: true }, "Couldn't update cache warming.")
          }
        >
          Warming
        </button>
        <button
          type="button"
          aria-label="Hour"
          aria-pressed={settings.data?.longPromptCacheRetention === true}
          onClick={() =>
            void saveState.save(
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
  await waitFor(() => assert.equal(held.length, 1));
  await act(async () => held[0]!.fail("First failure"));
  await waitFor(() => assert.equal(held.length, 2));
  assert.equal(warming.getAttribute("aria-pressed"), "false");
  await act(async () => held[1]!.fail("Second failure"));
  await waitFor(() => assert.equal(hour.getAttribute("aria-pressed"), "false"));

  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Couldn't update cache warming\./u);
  assert.match(alert.textContent ?? "", /First failure/u);
  assert.match(alert.textContent ?? "", /Couldn't update cache lifetime\./u);
  assert.match(alert.textContent ?? "", /Second failure/u);

  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.equal(held.length, 3));
  await act(async () => held[2]!.finish());
  await waitFor(() => assert.equal(held.length, 4));
  assert.deepEqual(patches.slice(2), [
    { cacheWarmingEnabled: true },
    { longPromptCacheRetention: true },
  ]);
  await act(async () => held[3]!.finish());
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  assert.equal(warming.getAttribute("aria-pressed"), "true");
  assert.equal(hour.getAttribute("aria-pressed"), "true");
});

test("Retry during a newer debounce keeps the newer choice, revision and error state", async () => {
  const { held, patches } = installSettingsIpc({ dictationSounds: false }, { hold: true });
  let controllerRef: ReturnType<typeof useSettingsSave> | null = null;

  function Harness() {
    const controller = useSettingsSave({ debounceMs: 30, optimistic: false });
    controllerRef = controller;
    return <SettingsSaveBanner save={controller} />;
  }

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.ok(controllerRef !== null));

  await act(async () => {
    void controllerRef!.save({ dictationSounds: true }, "Couldn't change dictation sounds.", {
      revision: 1,
      debounceMs: 0,
    });
  });
  await waitFor(() => assert.equal(held.length, 1));
  await act(async () => held[0]!.fail("Disk full"));
  await screen.findByRole("alert");

  // A newer choice sits in the debounce window while the old Retry is visible.
  await act(async () => {
    void controllerRef!.save(
      { dictationActivationMode: "hybrid" },
      "Couldn't change dictation shortcut behavior.",
      { revision: 2 },
    );
  });
  const retryResult = await controllerRef!.retry();
  assert.equal(retryResult, false);
  assert.equal(held.length, 1, "stale Retry must not cancel or replace the debounced write");
  assert.ok(await screen.findByRole("alert"), "stale Retry must not clear the error banner");

  await waitFor(() => assert.equal(patches.length, 2));
  await waitFor(() => assert.equal(held.length, 2));
  assert.deepEqual(patches[1], { dictationActivationMode: "hybrid" });
  await act(async () =>
    held[1]!.finish({
      dictationActivationMode: "hybrid",
      dictationSounds: false,
    }),
  );
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
});

test("Retry with a newer queued save does not rewind the revision or overwrite the newer value", async () => {
  const { held, patches } = installSettingsIpc(
    { cacheWarmingEnabled: false, longPromptCacheRetention: false },
    { hold: true },
  );
  let controllerRef: ReturnType<typeof useSettingsSave> | null = null;

  function Harness() {
    const settings = useSettings();
    const controller = useSettingsSave({ optimistic: false });
    controllerRef = controller;
    return (
      <div>
        <SettingsSaveBanner save={controller} />
        <span data-testid="warming">{String(settings.data?.cacheWarmingEnabled)}</span>
        <span data-testid="hour">{String(settings.data?.longPromptCacheRetention)}</span>
      </div>
    );
  }

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.ok(controllerRef !== null));

  await act(async () => {
    void controllerRef!.save({ cacheWarmingEnabled: true }, "Couldn't update cache warming.", {
      revision: 1,
    });
  });
  await waitFor(() => assert.equal(held.length, 1));
  await act(async () => held[0]!.fail("Permission denied"));
  await screen.findByRole("alert");

  // A newer revision for the same setting is queued when the old Retry is pressed.
  await act(async () => {
    void controllerRef!.save({ cacheWarmingEnabled: false }, "Couldn't update cache warming.", {
      revision: 2,
    });
  });
  await waitFor(() => assert.equal(held.length, 2));
  const retryResultPromise = controllerRef!.retry();
  await act(async () =>
    held[1]!.finish({
      cacheWarmingEnabled: false,
      longPromptCacheRetention: false,
    }),
  );
  const retryResult = await retryResultPromise;
  assert.equal(retryResult, false);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(patches, [{ cacheWarmingEnabled: true }, { cacheWarmingEnabled: false }]);
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  assert.equal(screen.getByTestId("warming").textContent, "false");
  assert.equal(screen.getByTestId("hour").textContent, "false");
});

test("a post-persistence effect failure keeps the saved value and surfaces a partially applied error", async () => {
  const { settingsEffectsFailureError } = await import("../shared/settings-save-errors");
  let stored: Partial<AppSettings> = { cacheWarmingEnabled: false };
  const attempts: Partial<AppSettings>[] = [];
  installBotTestIpc({
    "settings:get": () => stored,
    "settings:set": (value: unknown) => {
      const patch = value as Partial<AppSettings>;
      attempts.push(patch);
      stored = { ...stored, ...patch };
      if (attempts.length === 1) {
        throw settingsEffectsFailureError(new Error("Cache warmer service unavailable"));
      }
      return stored;
    },
  });

  function Harness() {
    const settings = useSettings();
    const saveState = useSettingsSave({ optimistic: false });
    return (
      <div>
        <SettingsSaveBanner save={saveState} />
        <button
          type="button"
          aria-label="Warming"
          aria-pressed={settings.data?.cacheWarmingEnabled === true}
          onClick={() =>
            void saveState.save({ cacheWarmingEnabled: true }, "Couldn't update cache warming.")
          }
        >
          Warming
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
  await waitFor(() => assert.equal(warming.getAttribute("aria-pressed"), "false"));
  fireEvent.click(warming);
  await waitFor(() => assert.equal(attempts.length, 1));

  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Saved, but not fully applied/u);
  assert.match(alert.textContent ?? "", /Cache warmer service unavailable/u);
  assert.equal(
    warming.getAttribute("aria-pressed"),
    "true",
    "a persisted value must not roll back when only follow-up effects failed",
  );

  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.equal(attempts.length, 2));
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  assert.equal(warming.getAttribute("aria-pressed"), "true");
});

test("useSettingsSaveQueue serializes writes in FIFO order, rolls back only failed keys, retains unrelated failures, and supports Retry and Dismiss", async () => {
  const order: string[] = [];
  const held: Array<{ key: string; finish(): void; fail(msg: string): void }> = [];

  function Harness() {
    const queue = useSettingsSaveQueue();
    const [alpha, setAlpha] = React.useState(false);
    const [beta, setBeta] = React.useState(false);
    const confirmedRef = React.useRef({ alpha: false, beta: false });

    const toggleAlpha = () => {
      const next = !alpha;
      void queue.enqueue({
        key: "alpha",
        failure: "Could not save Alpha.",
        optimistic: () => setAlpha(next),
        write: () =>
          new Promise<void>((resolve, reject) => {
            order.push(`alpha:${next}`);
            held.push({
              key: "alpha",
              finish: () => {
                confirmedRef.current.alpha = next;
                setAlpha(next);
                resolve();
              },
              fail: (msg) => reject(new Error(msg)),
            });
          }),
        onRollback: () => setAlpha(confirmedRef.current.alpha),
      });
    };

    const toggleBeta = () => {
      const next = !beta;
      void queue.enqueue({
        key: "beta",
        failure: "Could not save Beta.",
        optimistic: () => setBeta(next),
        write: () =>
          new Promise<void>((resolve, reject) => {
            order.push(`beta:${next}`);
            held.push({
              key: "beta",
              finish: () => {
                confirmedRef.current.beta = next;
                setBeta(next);
                resolve();
              },
              fail: (msg) => reject(new Error(msg)),
            });
          }),
        onRollback: () => setBeta(confirmedRef.current.beta),
      });
    };

    return (
      <div>
        <SettingsSaveBanner save={queue} />
        <button type="button" aria-label="Alpha" aria-pressed={alpha} onClick={toggleAlpha}>
          Alpha
        </button>
        <button type="button" aria-label="Beta" aria-pressed={beta} onClick={toggleBeta}>
          Beta
        </button>
      </div>
    );
  }

  render(<Harness />);
  const alphaBtn = screen.getByRole("button", { name: "Alpha" });
  const betaBtn = screen.getByRole("button", { name: "Beta" });

  fireEvent.click(alphaBtn);
  fireEvent.click(betaBtn);
  assert.equal(alphaBtn.getAttribute("aria-pressed"), "true");
  assert.equal(betaBtn.getAttribute("aria-pressed"), "true");
  await waitFor(() => assert.equal(held.length, 1));
  assert.deepEqual(order, ["alpha:true"]);

  // Alpha fails while Beta is queued: Alpha rolls back, Beta stays optimistic and runs next.
  await act(async () => held[0]!.fail("read-only store"));
  await waitFor(() => assert.equal(held.length, 2));
  assert.deepEqual(order, ["alpha:true", "beta:true"]);
  assert.equal(alphaBtn.getAttribute("aria-pressed"), "false");
  assert.equal(betaBtn.getAttribute("aria-pressed"), "true");

  // Beta succeeds: Alpha's failure remains visible in the sticky banner.
  await act(async () => held[1]!.finish());
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Could not save Alpha\./u);
  assert.match(alert.textContent ?? "", /read-only store/u);
  const stickyWrapper = alert.closest("[data-settings-save-banner]");
  assert.ok(stickyWrapper);
  assert.match(stickyWrapper.className, /\bsticky\b/u);
  assert.match(stickyWrapper.className, /\btop-0\b/u);

  // Retry replays Alpha and clears the banner on success.
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.equal(held.length, 3));
  assert.deepEqual(order, ["alpha:true", "beta:true", "alpha:true"]);
  await act(async () => held[2]!.finish());
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  assert.equal(alphaBtn.getAttribute("aria-pressed"), "true");
});

test("combineSettingsSaveControllers merges useSettingsSave and useSettingsSaveQueue errors, Retry, and Dismiss", async () => {
  let settingsShouldFail = true;
  let queueShouldFail = true;
  installBotTestIpc({
    "settings:get": () => ({ cacheWarmingEnabled: false }),
    "settings:set": (value: unknown) => {
      if (settingsShouldFail) throw new Error("settings offline");
      return value;
    },
  });

  function Harness() {
    const appSave = useSettingsSave();
    const domainQueue = useSettingsSaveQueue();
    const combined = React.useMemo(
      () => combineSettingsSaveControllers([appSave, domainQueue]),
      [appSave, domainQueue],
    );
    return (
      <div>
        <SettingsSaveBanner save={combined} />
        <button
          type="button"
          onClick={() => void appSave.save({ cacheWarmingEnabled: true }, "Could not save cache.")}
        >
          Save app
        </button>
        <button
          type="button"
          onClick={() =>
            void domainQueue.enqueue({
              key: "links",
              failure: "Could not save links.",
              write: async () => {
                if (queueShouldFail) throw new Error("links offline");
              },
            })
          }
        >
          Save domain
        </button>
      </div>
    );
  }

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
    </QueryClientProvider>,
  );

  fireEvent.click(screen.getByRole("button", { name: "Save app" }));
  fireEvent.click(screen.getByRole("button", { name: "Save domain" }));
  const alert = await screen.findByRole("alert");
  await waitFor(() => {
    assert.match(alert.textContent ?? "", /Could not save cache\./u);
    assert.match(alert.textContent ?? "", /Could not save links\./u);
  });

  settingsShouldFail = false;
  queueShouldFail = false;
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
});
