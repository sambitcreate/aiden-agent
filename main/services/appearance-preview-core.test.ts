import assert from "node:assert/strict";
import test from "node:test";
import {
  createDefaultAppearanceConfig,
  getPresetVariant,
} from "../../renderer/shared/appearance.js";
import {
  AppearancePreviewState,
  createAppearanceChangePublisher,
} from "./appearance-preview-core.js";

test("a newer appearance preview survives an older persistence completion", () => {
  const state = new AppearancePreviewState();
  const original = createDefaultAppearanceConfig();
  const first = {
    ...original,
    mode: "dark" as const,
  };
  const newer = {
    ...first,
    dark: getPresetVariant("moss", "dark"),
  };

  assert.deepEqual(state.effective(original), original);
  assert.deepEqual(state.preview(first), first);
  assert.deepEqual(state.effective(original), first);
  assert.deepEqual(state.preview(newer), newer);
  assert.deepEqual(state.persisted(first), newer);
  assert.deepEqual(state.persisted(newer), newer);
  assert.deepEqual(state.effective(original), original);
});

test("a failed save keeps the preview authoritative for reopened and reloaded readers", () => {
  const state = new AppearancePreviewState();
  const persisted = createDefaultAppearanceConfig();
  const preview = {
    ...persisted,
    mode: "dark" as const,
    dark: getPresetVariant("berry", "dark"),
  };

  state.preview(preview);
  assert.deepEqual(state.effective(persisted), preview, "Appearance page reopen");
  assert.deepEqual(state.effective(persisted), preview, "renderer theme reload");
  assert.deepEqual(state.snapshot(persisted), {
    appearance: preview,
    pending: true,
  });
  state.persisted(preview);
  assert.deepEqual(state.snapshot(preview), {
    appearance: preview,
    pending: false,
  });
});

test("appearance change publisher notifies both broadcast and main listeners for preview and persistence", () => {
  const state = new AppearancePreviewState();
  const broadcasts: boolean[] = [];
  const mainUpdates: boolean[] = [];
  const publisher = createAppearanceChangePublisher(state, (appearance) => {
    broadcasts.push(appearance.dark.translucentSidebar);
  });

  const base = createDefaultAppearanceConfig();
  const previewDarkSolid = {
    ...base,
    mode: "dark" as const,
    dark: { ...base.dark, translucentSidebar: false },
  };
  const unsubscribe = publisher.onChange((appearance) => {
    mainUpdates.push(appearance.dark.translucentSidebar);
  });

  publisher.preview(previewDarkSolid);
  publisher.persisted(base);
  publisher.persisted(previewDarkSolid);
  unsubscribe();
  publisher.persisted(base);

  assert.deepEqual(broadcasts, [false, false, false, true]);
  assert.deepEqual(mainUpdates, [false, false, false]);
});
