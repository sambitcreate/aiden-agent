import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  CREATE_IMAGES_PREFERENCES_CHANNELS,
  DEFAULT_CREATE_IMAGES_PREFERENCES,
  parseCreateImagesPreferencesPatch,
} from "../../renderer/shared/images-preferences.js";
import {
  CREATE_IMAGES_PREFERENCES_FILE,
  CreateImagesPreferencesStore,
  formatSaveFolderDisplayLabel,
  registerCreateImagesPreferencesHandlersWithDeps,
} from "./create-images-preferences.js";

async function withTempDir(run: (dir: string) => Promise<void>): Promise<void> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-images-prefs-"));
  try {
    await run(dir);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
}

test("CreateImagesPreferencesStore returns defaults when absent and recovers from corrupt JSON", async () => {
  await withTempDir(async (dir) => {
    const store = new CreateImagesPreferencesStore({
      userDataDir: () => dir,
      homeDir: () => "/Users/tester",
    });

    const initial = await store.getView();
    assert.deepEqual(initial.preferences, DEFAULT_CREATE_IMAGES_PREFERENCES);
    assert.equal(initial.saveFolderLabel, "Pictures › Aiden › Create Images");
    assert.equal(initial.isCustomSaveFolder, false);

    await fs.writeFile(path.join(dir, CREATE_IMAGES_PREFERENCES_FILE), "{not valid json", "utf8");
    const recovered = await store.load();
    assert.deepEqual(recovered, DEFAULT_CREATE_IMAGES_PREFERENCES);
  });
});

test("CreateImagesPreferencesStore persists updates and custom save folders atomically", async () => {
  await withTempDir(async (dir) => {
    const homeDir = path.join(dir, "home");
    const customFolder = path.join(homeDir, "Design", "Outputs");
    const store = new CreateImagesPreferencesStore({
      userDataDir: () => dir,
      homeDir: () => homeDir,
    });

    const updated = await store.update({
      autoSave: false,
      navPreset: "mouse",
      runConfirmation: "large-batches",
    });
    assert.equal(updated.preferences.autoSave, false);
    assert.equal(updated.preferences.navPreset, "mouse");
    assert.equal(updated.preferences.runConfirmation, "large-batches");

    const withFolder = await store.setSaveFolder(customFolder);
    assert.equal(withFolder.preferences.saveFolder, path.resolve(customFolder));
    assert.equal(withFolder.isCustomSaveFolder, true);
    assert.equal(withFolder.saveFolderLabel, "~ › Design › Outputs");

    // Reload from disk with a fresh store instance.
    const reloaded = await new CreateImagesPreferencesStore({
      userDataDir: () => dir,
      homeDir: () => homeDir,
    }).getView();
    assert.deepEqual(reloaded.preferences, {
      autoSave: false,
      saveFolder: path.resolve(customFolder),
      navPreset: "mouse",
      runConfirmation: "large-batches",
    });

    const reset = await store.setSaveFolder(null);
    assert.equal(reset.preferences.saveFolder, null);
    assert.equal(reset.isCustomSaveFolder, false);
    assert.equal(reset.saveFolderLabel, "Pictures › Aiden › Create Images");
  });
});

test("CreateImagesPreferencesStore rejects relative paths and invalid IPC patches", async () => {
  await withTempDir(async (dir) => {
    const store = new CreateImagesPreferencesStore({ userDataDir: () => dir });
    await assert.rejects(store.setSaveFolder("relative/folder"), /absolute directory path/u);
    assert.throws(() => parseCreateImagesPreferencesPatch({ unknownKey: true }), /Unknown/u);
    assert.throws(() => parseCreateImagesPreferencesPatch({ navPreset: "joystick" }), /navigation preset/u);
    assert.throws(() => parseCreateImagesPreferencesPatch({ runConfirmation: "never" }), /run confirmation/u);
    assert.throws(() => parseCreateImagesPreferencesPatch({ autoSave: "yes" }), /auto-save/u);
  });
});

test("formatSaveFolderDisplayLabel formats home-relative paths and falls back outside home", () => {
  assert.equal(formatSaveFolderDisplayLabel(null, "/Users/alice"), "Pictures › Aiden › Create Images");
  assert.equal(formatSaveFolderDisplayLabel("/Users/alice/Exports/Art", "/Users/alice"), "~ › Exports › Art");
  assert.equal(formatSaveFolderDisplayLabel("/tmp/renders", "/Users/alice"), path.resolve("/tmp/renders"));
});

test("preferences IPC handlers register channels, enforce sender guard, and round-trip changes", async () => {
  await withTempDir(async (dir) => {
    const store = new CreateImagesPreferencesStore({
      userDataDir: () => dir,
      defaultSaveFolder: () => path.join(dir, "Pictures", "Aiden", "Create Images"),
      homeDir: () => dir,
    });
    const handlers = new Map<string, (event: { allowed: boolean }, input: unknown) => unknown>();
    let pickedFolder: string | null = path.join(dir, "MyImages");

    registerCreateImagesPreferencesHandlersWithDeps<{ allowed: boolean }>({
      handle: (channel, listener) => handlers.set(channel, listener),
      requireSender: (event) => {
        if (!event.allowed) throw new Error("unauthorized");
      },
      store,
      chooseFolder: async () => pickedFolder,
    });

    const invoke = (channel: string, input?: unknown, allowed = true) => {
      const handler = handlers.get(channel);
      assert.ok(handler, `missing handler for ${channel}`);
      return handler({ allowed }, input);
    };

    await assert.rejects(
      () => Promise.resolve(invoke(CREATE_IMAGES_PREFERENCES_CHANNELS.get, undefined, false)),
      /unauthorized/u,
    );

    const updated = (await invoke(CREATE_IMAGES_PREFERENCES_CHANNELS.update, {
      runConfirmation: "always",
    })) as { preferences: { runConfirmation: string } };
    assert.equal(updated.preferences.runConfirmation, "always");

    const chosen = (await invoke(CREATE_IMAGES_PREFERENCES_CHANNELS.chooseFolder)) as {
      cancelled: boolean;
      view: { isCustomSaveFolder: boolean; saveFolderLabel: string };
    };
    assert.equal(chosen.cancelled, false);
    assert.equal(chosen.view.isCustomSaveFolder, true);
    assert.equal(chosen.view.saveFolderLabel, "~ › MyImages");

    pickedFolder = null;
    const cancelled = (await invoke(CREATE_IMAGES_PREFERENCES_CHANNELS.chooseFolder)) as {
      cancelled: boolean;
      view: { isCustomSaveFolder: boolean };
    };
    assert.equal(cancelled.cancelled, true);
    assert.equal(cancelled.view.isCustomSaveFolder, true);

    const reset = (await invoke(CREATE_IMAGES_PREFERENCES_CHANNELS.resetFolder)) as {
      isCustomSaveFolder: boolean;
    };
    assert.equal(reset.isCustomSaveFolder, false);
  });
});
