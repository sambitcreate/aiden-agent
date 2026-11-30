import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { installBotTestIpc } from "../../main/bots/test-dom";
import {
  CREATE_IMAGES_PREF_STORAGE_KEYS,
  CREATE_IMAGES_PREFERENCES_CHANNELS,
  DEFAULT_CREATE_IMAGES_PREFERENCES,
  type CreateImagesPreferences,
  type CreateImagesPreferencesPatch,
  type CreateImagesPreferencesView,
} from "../../shared/images-preferences";
import { ImagesSettings } from "./images-settings";

afterEach(() => {
  cleanup();
  window.localStorage.removeItem(CREATE_IMAGES_PREF_STORAGE_KEYS.navPreset);
  window.localStorage.removeItem(CREATE_IMAGES_PREF_STORAGE_KEYS.runConfirmation);
});

function makeView(overrides: Partial<CreateImagesPreferences> = {}): CreateImagesPreferencesView {
  const preferences: CreateImagesPreferences = {
    ...DEFAULT_CREATE_IMAGES_PREFERENCES,
    ...overrides,
  };
  return {
    preferences,
    saveFolderLabel: preferences.saveFolder ? "~ › Custom Images" : "Pictures › Aiden › Create Images",
    defaultSaveFolderLabel: "Pictures › Aiden › Create Images",
    isCustomSaveFolder: preferences.saveFolder !== null,
  };
}

test("ImagesSettings loads preferences, mirrors navPreset and runConfirmation to localStorage, and updates controls", async () => {
  let state = makeView();
  const calls = installBotTestIpc({
    [CREATE_IMAGES_PREFERENCES_CHANNELS.get]: () => state,
    [CREATE_IMAGES_PREFERENCES_CHANNELS.update]: (patch: unknown) => {
      state = makeView({ ...state.preferences, ...(patch as CreateImagesPreferencesPatch) });
      return state;
    },
    [CREATE_IMAGES_PREFERENCES_CHANNELS.chooseFolder]: () => {
      state = makeView({ ...state.preferences, saveFolder: "/Users/me/Custom Images" });
      return { cancelled: false, view: state };
    },
    [CREATE_IMAGES_PREFERENCES_CHANNELS.resetFolder]: () => {
      state = makeView({ ...state.preferences, saveFolder: null });
      return state;
    },
  });

  render(<ImagesSettings />);

  const autoSaveSwitch = await screen.findByRole("switch", { name: "Auto-save generated images" });
  assert.equal(autoSaveSwitch.getAttribute("aria-checked"), "true");
  assert.ok(screen.getByText("Pictures › Aiden › Create Images"));
  assert.equal(
    screen.getByRole("button", { name: "Reset to default" }).hasAttribute("disabled"),
    true,
    "Reset to default stays disabled while using the default folder",
  );
  assert.equal(window.localStorage.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.navPreset), "trackpad");
  assert.equal(window.localStorage.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.runConfirmation), "instant");

  // Toggle auto-save off.
  fireEvent.click(autoSaveSwitch);
  await waitFor(() => assert.equal(autoSaveSwitch.getAttribute("aria-checked"), "false"));

  // Choose a custom folder, then reset back to default.
  fireEvent.click(screen.getByRole("button", { name: "Choose Folder…" }));
  await screen.findByText("~ › Custom Images");
  assert.equal(screen.getByRole("button", { name: "Reset to default" }).hasAttribute("disabled"), false);

  fireEvent.click(screen.getByRole("button", { name: "Reset to default" }));
  await screen.findByText("Pictures › Aiden › Create Images");

  // Switch canvas navigation preset to Mouse.
  fireEvent.click(screen.getByRole("radio", { name: "Mouse" }));
  await waitFor(() =>
    assert.equal(window.localStorage.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.navPreset), "mouse"),
  );

  // Switch run confirmation to Confirm large batches (9+) and then Always confirm.
  fireEvent.click(screen.getByRole("radio", { name: "Confirm large batches (9+)" }));
  await waitFor(() =>
    assert.equal(
      window.localStorage.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.runConfirmation),
      "large-batches",
    ),
  );

  fireEvent.click(screen.getByRole("radio", { name: "Always confirm before running" }));
  await waitFor(() =>
    assert.equal(
      window.localStorage.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.runConfirmation),
      "always",
    ),
  );

  const updateArgs = calls
    .filter((call) => call.channel === CREATE_IMAGES_PREFERENCES_CHANNELS.update)
    .map((call) => call.args[0]);
  assert.deepEqual(updateArgs, [
    { autoSave: false },
    { navPreset: "mouse" },
    { runConfirmation: "large-batches" },
    { runConfirmation: "always" },
  ]);
});

test("ImagesSettings offers retry when initial load fails", async () => {
  let fail = true;
  installBotTestIpc({
    [CREATE_IMAGES_PREFERENCES_CHANNELS.get]: () => {
      if (fail) throw new Error("disk offline");
      return makeView();
    },
  });

  render(<ImagesSettings />);
  await screen.findByText("Create Images preferences could not be loaded.");
  fail = false;
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await screen.findByRole("switch", { name: "Auto-save generated images" });
});
