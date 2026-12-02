import { ipcMain } from "../platform.js";
import {
  AppearancePreviewState,
  createAppearanceChangePublisher,
} from "./appearance-preview-core.js";

/** Shared preview state and main-process side-effect publisher for appearance changes. */
export const appearancePreview = new AppearancePreviewState();
export const appearanceEvents = createAppearanceChangePublisher(
  appearancePreview,
  (appearance) => ipcMain.broadcast("settings:appearance-changed", appearance),
);
