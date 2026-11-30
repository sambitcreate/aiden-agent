// Device-local Create Images preferences stored in `<userData>/create-images-preferences.json`.
// Electron-free: paths and home directory are injected so unit tests never touch user data.

import { randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import {
  CREATE_IMAGES_PREFERENCES_CHANNELS,
  DEFAULT_CREATE_IMAGES_PREFERENCES,
  normalizeSaveFolder,
  parseCreateImagesPreferences,
  parseCreateImagesPreferencesPatch,
  type ChooseSaveFolderResponse,
  type CreateImagesPreferences,
  type CreateImagesPreferencesPatch,
  type CreateImagesPreferencesView,
} from "../../renderer/shared/images-preferences.js";
import { SAVE_FOLDER_LABEL, SAVE_FOLDER_SEGMENTS } from "./create-images/image-export.js";

export const CREATE_IMAGES_PREFERENCES_FILE = "create-images-preferences.json";

export interface CreateImagesPreferencesStoreOptions {
  /** Directory holding `create-images-preferences.json` (in production, `app.getPath("userData")`). */
  userDataDir: () => string;
  /** Default auto-save folder (in production, `<pictures>/Aiden/Create Images`). */
  defaultSaveFolder?: () => string;
  /** Home directory used only for shortening custom folder display labels. */
  homeDir?: () => string;
}

export function formatSaveFolderDisplayLabel(
  saveFolder: string | null,
  homeDir: string = os.homedir(),
): string {
  if (!saveFolder) return SAVE_FOLDER_LABEL;
  const resolved = path.resolve(saveFolder);
  const resolvedHome = path.resolve(homeDir);
  if (resolved === resolvedHome) return "~";
  if (resolved.startsWith(`${resolvedHome}${path.sep}`)) {
    const relative = resolved.slice(resolvedHome.length + 1);
    return `~ › ${relative.split(path.sep).filter(Boolean).join(" › ")}`;
  }
  return resolved;
}

export class CreateImagesPreferencesStore {
  private writeQueue: Promise<unknown> = Promise.resolve();

  constructor(private readonly options: CreateImagesPreferencesStoreOptions) {}

  filePath(): string {
    return path.join(this.options.userDataDir(), CREATE_IMAGES_PREFERENCES_FILE);
  }

  defaultSaveFolderPath(): string {
    if (this.options.defaultSaveFolder) return this.options.defaultSaveFolder();
    return path.join(this.homeDir(), "Pictures", ...SAVE_FOLDER_SEGMENTS);
  }

  private homeDir(): string {
    return this.options.homeDir ? this.options.homeDir() : os.homedir();
  }

  async load(): Promise<CreateImagesPreferences> {
    try {
      const raw = await fs.readFile(this.filePath(), "utf8");
      const parsed = JSON.parse(raw) as unknown;
      const prefs = parseCreateImagesPreferences(parsed);
      if (prefs.saveFolder && !path.isAbsolute(prefs.saveFolder)) {
        return { ...prefs, saveFolder: null };
      }
      return prefs;
    } catch {
      return { ...DEFAULT_CREATE_IMAGES_PREFERENCES };
    }
  }

  private toView(preferences: CreateImagesPreferences): CreateImagesPreferencesView {
    return {
      preferences,
      saveFolderLabel: formatSaveFolderDisplayLabel(preferences.saveFolder, this.homeDir()),
      defaultSaveFolderLabel: SAVE_FOLDER_LABEL,
      isCustomSaveFolder: preferences.saveFolder !== null,
    };
  }

  async getView(): Promise<CreateImagesPreferencesView> {
    return this.toView(await this.load());
  }

  async update(patchInput: CreateImagesPreferencesPatch): Promise<CreateImagesPreferencesView> {
    const patch = parseCreateImagesPreferencesPatch(patchInput);
    return this.enqueue(async () => {
      const current = await this.load();
      const next: CreateImagesPreferences = {
        ...current,
        ...(patch.autoSave !== undefined ? { autoSave: patch.autoSave } : {}),
        ...(patch.navPreset !== undefined ? { navPreset: patch.navPreset } : {}),
        ...(patch.runConfirmation !== undefined ? { runConfirmation: patch.runConfirmation } : {}),
      };
      await this.write(next);
      return this.toView(next);
    });
  }

  async setSaveFolder(folder: string | null): Promise<CreateImagesPreferencesView> {
    let normalized: string | null = null;
    if (folder !== null) {
      const candidate = normalizeSaveFolder(folder);
      if (!candidate || !path.isAbsolute(candidate)) {
        throw new Error("Save folder must be an absolute directory path.");
      }
      normalized = path.resolve(candidate);
    }
    return this.enqueue(async () => {
      const current = await this.load();
      const next: CreateImagesPreferences = {
        ...current,
        saveFolder: normalized,
      };
      await this.write(next);
      return this.toView(next);
    });
  }

  private enqueue<T>(work: () => Promise<T>): Promise<T> {
    const task = this.writeQueue.then(work, work);
    this.writeQueue = task.then(
      () => undefined,
      () => undefined,
    );
    return task;
  }

  private async write(preferences: CreateImagesPreferences): Promise<void> {
    const target = this.filePath();
    const dir = path.dirname(target);
    await fs.mkdir(dir, { recursive: true });
    const staging = path.join(dir, `.create-images-preferences-${randomUUID()}.tmp`);
    const payload = `${JSON.stringify(preferences, null, 2)}\n`;
    await fs.writeFile(staging, payload, { encoding: "utf8", mode: 0o600 });
    try {
      await fs.rename(staging, target);
    } catch (error) {
      await fs.rm(staging, { force: true }).catch(() => undefined);
      throw error;
    }
  }
}

export interface CreateImagesPreferencesHandlerDeps<Event> {
  handle(channel: string, listener: (event: Event, input: unknown) => unknown): void;
  requireSender(event: Event): void;
  store: Pick<
    CreateImagesPreferencesStore,
    "getView" | "load" | "update" | "setSaveFolder" | "defaultSaveFolderPath"
  >;
  chooseFolder(event: Event, defaultPath: string): Promise<string | null>;
  onUnexpected?: (action: string, error: unknown) => void;
}

export function registerCreateImagesPreferencesHandlersWithDeps<Event>(
  deps: CreateImagesPreferencesHandlerDeps<Event>,
): void {
  deps.handle(
    CREATE_IMAGES_PREFERENCES_CHANNELS.get,
    async (event): Promise<CreateImagesPreferencesView> => {
      deps.requireSender(event);
      try {
        return await deps.store.getView();
      } catch (error) {
        deps.onUnexpected?.("read", error);
        throw new Error("Aiden couldn't load Create Images preferences.");
      }
    },
  );

  deps.handle(
    CREATE_IMAGES_PREFERENCES_CHANNELS.update,
    async (event, input): Promise<CreateImagesPreferencesView> => {
      deps.requireSender(event);
      const patch = parseCreateImagesPreferencesPatch(input);
      try {
        return await deps.store.update(patch);
      } catch (error) {
        deps.onUnexpected?.("update", error);
        throw new Error("Aiden couldn't save Create Images preferences.");
      }
    },
  );

  deps.handle(
    CREATE_IMAGES_PREFERENCES_CHANNELS.chooseFolder,
    async (event): Promise<ChooseSaveFolderResponse> => {
      deps.requireSender(event);
      try {
        const current = await deps.store.load();
        const defaultPath = current.saveFolder ?? deps.store.defaultSaveFolderPath();
        const chosen = await deps.chooseFolder(event, defaultPath);
        if (!chosen) {
          return { cancelled: true, view: await deps.store.getView() };
        }
        const view = await deps.store.setSaveFolder(chosen);
        return { cancelled: false, view };
      } catch (error) {
        deps.onUnexpected?.("choose-folder", error);
        throw new Error("Aiden couldn't update the Create Images save folder.");
      }
    },
  );

  deps.handle(
    CREATE_IMAGES_PREFERENCES_CHANNELS.resetFolder,
    async (event): Promise<CreateImagesPreferencesView> => {
      deps.requireSender(event);
      try {
        return await deps.store.setSaveFolder(null);
      } catch (error) {
        deps.onUnexpected?.("reset-folder", error);
        throw new Error("Aiden couldn't reset the Create Images save folder.");
      }
    },
  );
}
