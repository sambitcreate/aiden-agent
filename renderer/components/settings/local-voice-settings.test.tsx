import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import { LocalVoiceSettings } from "./local-voice-settings";
import type { AppSettings, LocalVoiceModel } from "../../lib/types";
import { localModelsTestCatalog } from "./local-models-test-catalog";

afterEach(cleanup);

const catalog = localModelsTestCatalog(["parakeet-v3", "whisper-turbo"]);

async function openEnginePerformance() {
  const summary = await screen.findByText(/^Preload (?:on|off) · .* · Trim silence (?:on|off)$/u);
  const details = summary.closest("details") as HTMLDetailsElement | null;
  assert.ok(details);
  fireEvent.click(summary);
  assert.equal(details.open, true);
  return details;
}

function mount(
  settings: Partial<AppSettings>,
  models: LocalVoiceModel[] | (() => LocalVoiceModel[]) = catalog,
  extra: Record<string, (...args: unknown[]) => unknown> = {},
) {
  let current: Partial<AppSettings> = { ...settings };
  const calls = installBotTestIpc({
    ...extra,
    "settings:get": () => current,
    "settings:set": (patch: unknown) => {
      current = { ...current, ...(patch as Partial<AppSettings>) };
      return current;
    },
    "localModels:list": () => (typeof models === "function" ? models() : models),
    "localVoice:status": () => ({ ready: true, error: null }),
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <LocalVoiceSettings />
    </QueryClientProvider>,
  );
  return calls;
}

test("Automatic with no chosen model shows the model dictation will use", async () => {
  mount({});
  await screen.findByText("Parakeet TDT 0.6B v3 (automatic)");
  assert.equal(screen.queryByText("None selected"), null);
});

test("an explicitly chosen installed model is shown as-is", async () => {
  mount({ localVoiceModel: "whisper-turbo" });
  await screen.findByText("Whisper Large v3 Turbo");
});

test("choosing a model in the manager keeps the provider choice untouched", async () => {
  const calls = mount({});
  fireEvent.click(await screen.findByRole("button", { name: /Manage Models/ }));
  const use = await screen.findAllByRole("button", { name: "Use" });
  fireEvent.click(use[1]!);
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "settings:set")));
  const patches = calls
    .filter((call) => call.channel === "settings:set")
    .map((call) => call.args[0]);
  assert.deepEqual(patches, [{ localVoiceModel: "whisper-turbo" }]);
});

test("Trim silence is on by default and can be turned off", async () => {
  const calls = mount({});
  await openEnginePerformance();
  const toggle = await screen.findByRole("switch", { name: "Trim silence" });
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  fireEvent.click(toggle);
  await waitFor(() =>
    assert.deepEqual(
      calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]),
      [{ voiceTrimSilence: false }],
    ),
  );
});

test("Load in advance is on by default and can be turned off", async () => {
  const calls = mount({});
  await openEnginePerformance();
  const toggle = await screen.findByRole("switch", { name: "Load in advance" });
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  fireEvent.click(toggle);
  await waitFor(() =>
    assert.deepEqual(
      calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]),
      [{ localVoicePreload: false }],
    ),
  );
});

test("Free memory when idle defaults to 10 minutes", async () => {
  mount({});
  await openEnginePerformance();
  const trigger = await screen.findByRole("combobox", { name: "Unload the on-device model" });
  assert.match(trigger.textContent ?? "", /After 10 minutes/u);
});

test("off Apple silicon, Parakeet v3 has no faster build to offer", async () => {
  mount({});
  await screen.findByText("Parakeet TDT 0.6B v3 (automatic)");
  assert.equal(screen.queryByRole("button", { name: /Download and Use/ }), null);
});

test("on Apple silicon, a chosen Parakeet v3 is offered Metal, and the choice follows the download", async () => {
  let installed = ["parakeet-v3"];
  const models = () => localModelsTestCatalog(installed, { appleSilicon: true });
  // Main lists the download once it lands.
  const calls = mount({ localVoiceModel: "parakeet-v3" }, models, {
    "localModels:download": (id: unknown) => {
      installed = [...installed, id as string];
    },
  });
  fireEvent.click(await screen.findByRole("button", { name: /Download and Use/ }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "localModels:download")));
  assert.deepEqual(calls.find((call) => call.channel === "localModels:download")?.args, [
    "parakeet-v3-metal",
  ]);
  await screen.findByText("Parakeet TDT 0.6B v3 · Metal");
  const patches = calls
    .filter((call) => call.channel === "settings:set")
    .map((call) => call.args[0]);
  assert.deepEqual(patches, [{ localVoiceModel: "parakeet-v3-metal" }]);
  assert.equal(screen.queryByRole("button", { name: /Download and Use/ }), null);
});

test("on Apple silicon, Automatic stays Automatic and simply picks the Metal build up", async () => {
  let installed = ["parakeet-v3"];
  const calls = mount({}, localModelsTestCatalog(installed, { appleSilicon: true }), {
    "localModels:download": (id: unknown) => {
      installed = [...installed, id as string];
    },
  });
  fireEvent.click(await screen.findByRole("button", { name: /Download and Use/ }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "localModels:download")));
  assert.equal(
    calls.some((call) => call.channel === "settings:set"),
    false,
  );
});

test("a model without a faster build gets no offer, even on Apple silicon", async () => {
  mount(
    { localVoiceModel: "whisper-turbo" },
    localModelsTestCatalog(["parakeet-v3", "whisper-turbo"], { appleSilicon: true }),
  );
  await screen.findByText("Whisper Large v3 Turbo");
  assert.equal(screen.queryByRole("button", { name: /Download and Use/ }), null);
});

test("Download and Use keeps the faster build chosen when the model list answers after settings", async () => {
  let installed = ["parakeet-v3"];
  let downloaded = false;
  const models = () => {
    const list = localModelsTestCatalog(installed, { appleSilicon: true });
    // After the download, main is slow to list models while settings answer at once.
    return downloaded
      ? new Promise<LocalVoiceModel[]>((resolve) => setTimeout(() => resolve(list), 60))
      : list;
  };
  const calls = mount({ localVoiceModel: "parakeet-v3" }, models as () => LocalVoiceModel[], {
    "localModels:download": (id: unknown) => {
      installed = [...installed, id as string];
      downloaded = true;
    },
  });
  fireEvent.click(await screen.findByRole("button", { name: /Download and Use/ }));
  await screen.findByText("Parakeet TDT 0.6B v3 · Metal");
  // Let any late effect run against the settled lists.
  await new Promise((resolve) => setTimeout(resolve, 120));
  const patches = calls
    .filter((call) => call.channel === "settings:set")
    .map((call) => call.args[0]);
  assert.deepEqual(patches, [{ localVoiceModel: "parakeet-v3-metal" }]);
  screen.getByText("Parakeet TDT 0.6B v3 · Metal");
});

test("Engine performance folds preload, idle unload, and trim silence behind a live summary", async () => {
  mount({});
  const summary = await screen.findByText("Preload on · Unload after 10m · Trim silence on");
  const details = summary.closest("details") as HTMLDetailsElement | null;
  assert.ok(details, "Engine performance renders a <details> disclosure");
  assert.equal(details.open, false);

  fireEvent.click(summary);
  assert.equal(details.open, true);

  fireEvent.click(screen.getByRole("switch", { name: "Load in advance" }));
  await screen.findByText("Preload off · Unload after 10m · Trim silence on");

  fireEvent.click(screen.getByRole("switch", { name: "Trim silence" }));
  await screen.findByText("Preload off · Unload after 10m · Trim silence off");
});

test("Engine performance rows expose accessible InfoHint triggers", async () => {
  mount({});
  await openEnginePerformance();
  for (const topic of ["loading in advance", "freeing memory when idle", "trim silence"]) {
    const trigger = await screen.findByRole("button", { name: `About ${topic}` });
    fireEvent.click(trigger);
    const tooltip = await screen.findByRole("tooltip");
    assert.ok((tooltip.textContent ?? "").trim().length > 0);
    fireEvent.click(trigger);
  }
});

test("a failed missing-model cleanup reports once and Retry clears it without looping", async () => {
  let current: Partial<AppSettings> = { localVoiceModel: "gone-model" };
  let failNext = true;
  const patches: Partial<AppSettings>[] = [];
  installBotTestIpc({
    "settings:get": () => current,
    "settings:set": (patch: unknown) => {
      const next = patch as Partial<AppSettings>;
      patches.push(next);
      if (failNext) {
        failNext = false;
        throw new Error("Disk full");
      }
      current = { ...current, ...next };
      return current;
    },
    "localModels:list": () => localModelsTestCatalog(["whisper-turbo"]),
    "localVoice:status": () => ({ ready: true, error: null }),
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <LocalVoiceSettings />
    </QueryClientProvider>,
  );

  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /missing speech model selection/u);
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.deepEqual(patches, [{ localVoiceModel: "" }], "the automatic cleanup runs once");

  fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.equal(patches.length, 2));
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  assert.equal(current.localVoiceModel, "");
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(patches.length, 2);
});
