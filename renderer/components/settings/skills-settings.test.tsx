import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createSettingsApplicationEffects } from "../../../main/services/settings-application-effects-core.js";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import { SkillsSettings } from "./skills-settings";
import { Toaster, toast } from "../ui";
import type { AppSettings, Skill } from "../../lib/types";

afterEach(() => {
  toast.dismiss();
  cleanup();
  localStorage.clear();
});

const WORKSPACE = { id: "workspace-1", name: "Workspace", path: "/tmp/workspace" };

function discoveredSkill(index: number, description = `Helps with task ${index}.`) {
  return {
    available: true,
    description,
    invocationId: `sk1_${String(index).padStart(43, "a")}`,
    name: `skill-${index}`,
    source: "workspace",
  };
}

function mount({
  settings = {},
  skills = [],
  discovered = [],
  saveFails = false,
  skillSaveFails = false,
}: {
  settings?: Partial<AppSettings>;
  skills?: Skill[];
  discovered?: ReturnType<typeof discoveredSkill>[];
  saveFails?: boolean;
  skillSaveFails?: boolean;
} = {}) {
  let current: Partial<AppSettings> = { ...settings };
  const calls = installBotTestIpc({
    "settings:get": () => current,
    "settings:set": (patch: unknown) => {
      if (saveFails) throw new Error("Could not save");
      current = { ...current, ...(patch as Partial<AppSettings>) };
      return current;
    },
    "skills:list": () => skills,
    "skills:save": (skill: unknown) => {
      if (skillSaveFails) throw new Error("Couldn’t write the skill file.");
      return skill;
    },
    "skills:catalog": () => discovered,
    "workspaces:list": () => [WORKSPACE],
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Toaster />
      <SkillsSettings />
    </QueryClientProvider>,
  );
  return calls;
}

const ownSkill: Skill = {
  id: "skill-own",
  name: "Reviewer",
  description: "Reviews code.",
  instructions: "Review it.",
  enabled: true,
};

test("turning skills off saves the setting, says so and locks each skill's switch", async () => {
  const calls = mount({ skills: [ownSkill] });
  const toggle = await screen.findByRole("switch", { name: "Use skills globally" });
  const row = await screen.findByRole("switch", { name: "Enable Reviewer" });
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "true"));
  assert.equal(row.hasAttribute("disabled"), false);

  fireEvent.click(toggle);

  await screen.findByText(/Skills are off\./u);
  assert.equal(row.hasAttribute("disabled"), true);
  assert.deepEqual(
    calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]),
    [{ skillsEnabled: false }],
  );
});

test("a failed save leaves skills on", async () => {
  mount({ saveFails: true });
  const toggle = await screen.findByRole("switch", { name: "Use skills globally" });
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(screen.queryByText(/Skills are off\./u) === null, true);
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Couldn’t update skills settings\./u);
  assert.match(alert.textContent ?? "", /Could not save/u);
});

test("a skill switch that fails to save says why and stays as it was", async () => {
  mount({ skills: [ownSkill], skillSaveFails: true });
  const row = await screen.findByRole("switch", { name: "Enable Reviewer" });
  await waitFor(() => assert.equal(row.hasAttribute("disabled"), false));
  fireEvent.click(row);
  await screen.findByText("Couldn’t write the skill file.");
  assert.equal(row.getAttribute("aria-checked"), "true");
});

test("each skill's delete button names its skill", async () => {
  mount({ skills: [ownSkill, { ...ownSkill, id: "skill-two", name: "Writer" }] });
  await screen.findByRole("button", { name: "Delete Reviewer" });
  screen.getByRole("button", { name: "Delete Writer" });
});

test("eight discovered skills list without a search field", async () => {
  mount({ discovered: Array.from({ length: 8 }, (_, index) => discoveredSkill(index + 1)) });
  await screen.findByText("skill-8");
  assert.equal(screen.queryByRole("searchbox") === null, true);
  assert.equal(screen.queryByLabelText("Search discovered skills") === null, true);
});

test("past eight discovered skills, search narrows by name and by description", async () => {
  mount({
    discovered: [
      ...Array.from({ length: 8 }, (_, index) => discoveredSkill(index + 1)),
      discoveredSkill(9, "Drafts release notes."),
    ],
  });
  const search = await screen.findByLabelText("Search discovered skills");

  fireEvent.change(search, { target: { value: "skill-3" } });
  await waitFor(() => assert.equal(screen.queryByText("skill-1") === null, true));
  await screen.findByText("skill-3");

  fireEvent.change(search, { target: { value: "release notes" } });
  await screen.findByText("skill-9");
  assert.equal(screen.queryByText("skill-3") === null, true);

  fireEvent.change(search, { target: { value: "no such skill" } });
  await screen.findByText("No skills match “no such skill”.");
  assert.equal(screen.queryByText("skill-9") === null, true);
});

test("the settings boundary revokes cached skill authority before publishing the saved state, leaving running replies alone", async () => {
  const events: string[] = [];
  const effects = createSettingsApplicationEffects({
    invalidateSkills: () => {
      events.push("invalidate");
    },
    revokeBotSkills: () => {
      events.push("revoke");
    },
    reconfigureIdleUnload: async () => {
      events.push("idle");
    },
    preloadLocalVoice: () => {
      events.push("preload-voice");
    },
    applyDictationHistory: () => {
      events.push("dictation-history");
    },
    publishAppearance: () => {
      events.push("appearance");
    },
    publishControls: () => {
      events.push("publish");
    },
    stopCacheWarmers: () => {
      events.push("stop-warmers");
    },
    revokeComputerUseGrants: async () => {
      events.push("revoke-computer-use");
    },
    stopLiveSessions: async () => {
      events.push("stop-live");
    },
  });
  await effects({ skillsEnabled: false }, { skillsEnabled: false });
  assert.deepEqual(events, ["invalidate", "revoke", "publish"]);
  events.length = 0;
  await effects({ skillsEnabled: true }, { skillsEnabled: true });
  assert.deepEqual(events, ["invalidate", "revoke", "publish"]);
  events.length = 0;
  await effects({ memoryEnabled: false }, { memoryEnabled: false });
  assert.deepEqual(events, ["publish"]);
  events.length = 0;
  // Turning a feature off stops the work it owns; turning it on starts nothing.
  await effects(
    {},
    { cacheWarmingEnabled: false, computerUseAlwaysAllow: false, aidenLiveEnabled: false },
  );
  assert.deepEqual(events, ["stop-warmers", "revoke-computer-use", "stop-live", "publish"]);
  events.length = 0;
  await effects(
    {},
    { cacheWarmingEnabled: true, computerUseAlwaysAllow: true, aidenLiveEnabled: true },
  );
  assert.deepEqual(events, ["publish"]);
});

test("a skill attachment prepared before disabling is checked again before prompt injection", () => {
  const runtime = readFileSync(
    new URL("../../../main/services/llm-client.ts", import.meta.url),
    "utf8",
  );
  assert.match(
    runtime,
    /initialization\.skillPrompt[\s\S]*getSettings\(\)\)\.skillsEnabled === false[\s\S]*contentOverrides\.set\(currentUser\.id, initialization\.skillPrompt\)/u,
  );
});

test("SkillEditor shows confirmDisabledReason and keeps the modal open with an inline alert when save fails", async () => {
  let rejectSave!: (error: Error) => void;
  mount({ skills: [] });
  installBotTestIpc({
    "settings:get": () => ({ skillsEnabled: true }),
    "skills:list": () => [],
    "workspaces:list": () => [WORKSPACE],
    "skills:catalog": () => [],
    "skills:save": () =>
      new Promise<void>((_, reject) => {
        rejectSave = reject;
      }),
  });

  fireEvent.click(await screen.findByRole("button", { name: "New skill" }));
  const dialog = await screen.findByRole("dialog", { name: "New skill" });
  const save = screen.getByRole("button", { name: "Save" });
  assert.equal(save.hasAttribute("disabled"), true);
  const nameReason = screen.getByText("Enter a skill name to save.");
  assert.ok((save.getAttribute("aria-describedby") ?? "").includes(nameReason.id));

  fireEvent.change(screen.getByPlaceholderText("Code Reviewer"), {
    target: { value: "Lint Helper" },
  });
  const instructionsReason = screen.getByText("Enter instructions to save.");
  assert.ok((save.getAttribute("aria-describedby") ?? "").includes(instructionsReason.id));

  fireEvent.change(screen.getByPlaceholderText("When reviewing code: 1) check for…"), {
    target: { value: "Run eslint before committing." },
  });
  assert.equal(save.hasAttribute("disabled"), false);

  fireEvent.click(save);
  assert.equal(dialog.getAttribute("aria-busy"), "true");
  rejectSave(new Error("Write failed"));

  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Write failed/u);
  assert.ok(screen.getByRole("dialog", { name: "New skill" }));
});

test("Delete skill AlertDialog stays open while deleting and shows an inline alert on failure", async () => {
  let rejectRemove!: (error: Error) => void;
  const existing: Skill = {
    id: "skill-1",
    name: "Code Reviewer",
    description: "Reviews code",
    instructions: "Check for bugs",
    enabled: true,
  };
  mount({ skills: [existing] });
  installBotTestIpc({
    "settings:get": () => ({ skillsEnabled: true }),
    "skills:list": () => [existing],
    "workspaces:list": () => [WORKSPACE],
    "skills:catalog": () => [],
    "skills:remove": () =>
      new Promise<void>((_, reject) => {
        rejectRemove = reject;
      }),
  });

  await screen.findByText("Code Reviewer");
  fireEvent.click(screen.getByRole("button", { name: "Delete Code Reviewer" }));
  const confirm = await screen.findByRole("alertdialog", { name: "Delete this skill?" });
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  assert.equal(confirm.getAttribute("aria-busy"), "true");

  rejectRemove(new Error("File busy"));
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /File busy/u);
  assert.ok(screen.getByRole("alertdialog", { name: "Delete this skill?" }));
  assert.ok(screen.getByRole("button", { name: "Try again" }));
});

test("SkillEditor prompts to discard unsaved edits, closes cleanly when unchanged, and saves without prompting", async () => {
  const existing: Skill = {
    id: "skill-1",
    name: "Code Reviewer",
    description: "Reviews code",
    instructions: "Check for bugs",
    enabled: true,
  };
  mount({ skills: [existing] });

  // Clean close: open editor and click Cancel with no edits -> closes immediately.
  fireEvent.click(await screen.findByRole("button", { name: "Edit Code Reviewer" }));
  await screen.findByRole("dialog", { name: "Edit Code Reviewer" });
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
  assert.equal(screen.queryByRole("alertdialog") === null, true);

  // Dirty close: edit instructions -> Cancel opens confirmation; Keep editing preserves draft; Discard changes closes.
  fireEvent.click(screen.getByRole("button", { name: "Edit Code Reviewer" }));
  await screen.findByRole("dialog", { name: "Edit Code Reviewer" });
  const instructions = screen.getByDisplayValue("Check for bugs") as HTMLTextAreaElement;
  fireEvent.change(instructions, { target: { value: "Check for bugs and races." } });

  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  const confirm = await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  assert.match(confirm.textContent ?? "", /Your edits to Code Reviewer have not been saved yet\./u);
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  assert.equal(instructions.value, "Check for bugs and races.");

  fireEvent.keyDown(instructions, { key: "Escape" });
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));

  // Save: editing and clicking Save closes without any discard prompt.
  fireEvent.click(screen.getByRole("button", { name: "Edit Code Reviewer" }));
  await screen.findByRole("dialog", { name: "Edit Code Reviewer" });
  const instructionsAgain = screen.getByDisplayValue("Check for bugs") as HTMLTextAreaElement;
  fireEvent.change(instructionsAgain, { target: { value: "Updated instructions." } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
  assert.equal(screen.queryByRole("alertdialog") === null, true);
});
