// Shared, Electron-free contract for Settings → Create Images preferences.
// Persisted in `<userData>/create-images-preferences.json` by main and
// mirrored to device-local `localStorage` for instant synchronous canvas reads.

export const CANVAS_NAVIGATION_PRESETS = ["trackpad", "mouse"] as const;
export type CanvasNavigationPreset = (typeof CANVAS_NAVIGATION_PRESETS)[number];

export const RUN_CONFIRMATION_MODES = ["instant", "large-batches", "always"] as const;
export type RunConfirmationMode = (typeof RUN_CONFIRMATION_MODES)[number];

export const CREATE_IMAGES_PREF_STORAGE_KEYS = Object.freeze({
  runConfirmation: "aiden.createImages.runConfirmation",
  navPreset: "aiden.createImages.navPreset",
} as const);

export const CREATE_IMAGES_PREFERENCES_CHANNELS = Object.freeze({
  get: "imageWorkflows:preferences:get",
  update: "imageWorkflows:preferences:update",
  chooseFolder: "imageWorkflows:preferences:choose-folder",
  resetFolder: "imageWorkflows:preferences:reset-folder",
} as const);

export const CANVAS_NAV_PRESET_LABELS: Readonly<Record<CanvasNavigationPreset, string>> =
  Object.freeze({
    trackpad: "Trackpad",
    mouse: "Mouse",
  });

export const CANVAS_NAV_PRESET_HELP: Readonly<Record<CanvasNavigationPreset, string>> =
  Object.freeze({
    trackpad: "Two-finger scroll pans the canvas and pinch zooms.",
    mouse: "Scroll wheel zooms the canvas and middle-drag or Hand tool pans.",
  });

export const RUN_CONFIRMATION_LABELS: Readonly<Record<RunConfirmationMode, string>> = Object.freeze({
  instant: "Instant run",
  "large-batches": "Confirm large batches (9+)",
  always: "Always confirm before running",
});

export const RUN_CONFIRMATION_HELP: Readonly<Record<RunConfirmationMode, string>> = Object.freeze({
  instant: "Start workflow runs immediately without a confirmation sheet.",
  "large-batches": "Run small jobs right away, and ask before runs with 9 or more image requests.",
  always: "Review providers, models, and request counts before every run starts.",
});

export interface CreateImagesPreferences {
  autoSave: boolean;
  saveFolder: string | null;
  navPreset: CanvasNavigationPreset;
  runConfirmation: RunConfirmationMode;
}

export const DEFAULT_CREATE_IMAGES_PREFERENCES: Readonly<CreateImagesPreferences> = Object.freeze({
  autoSave: true,
  saveFolder: null,
  navPreset: "trackpad",
  runConfirmation: "instant",
});

export interface CreateImagesPreferencesView {
  preferences: CreateImagesPreferences;
  saveFolderLabel: string;
  defaultSaveFolderLabel: string;
  isCustomSaveFolder: boolean;
}

export interface CreateImagesPreferencesPatch {
  autoSave?: boolean;
  navPreset?: CanvasNavigationPreset;
  runConfirmation?: RunConfirmationMode;
}

export interface ChooseSaveFolderResponse {
  cancelled: boolean;
  view: CreateImagesPreferencesView;
}

const MAX_SAVE_FOLDER_LENGTH = 1_024;

export function isCanvasNavigationPreset(value: unknown): value is CanvasNavigationPreset {
  return (
    typeof value === "string" &&
    (CANVAS_NAVIGATION_PRESETS as readonly string[]).includes(value)
  );
}

export function isRunConfirmationMode(value: unknown): value is RunConfirmationMode {
  return (
    typeof value === "string" &&
    (RUN_CONFIRMATION_MODES as readonly string[]).includes(value)
  );
}

export function normalizeSaveFolder(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > MAX_SAVE_FOLDER_LENGTH || trimmed.includes("\0")) {
    return null;
  }
  return trimmed;
}

/** Lenient load parser for persisted preferences on disk (falls back to defaults field-by-field). */
export function parseCreateImagesPreferences(raw: unknown): CreateImagesPreferences {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { ...DEFAULT_CREATE_IMAGES_PREFERENCES };
  }
  const record = raw as Record<string, unknown>;
  return {
    autoSave: typeof record.autoSave === "boolean" ? record.autoSave : DEFAULT_CREATE_IMAGES_PREFERENCES.autoSave,
    saveFolder: normalizeSaveFolder(record.saveFolder),
    navPreset: isCanvasNavigationPreset(record.navPreset)
      ? record.navPreset
      : DEFAULT_CREATE_IMAGES_PREFERENCES.navPreset,
    runConfirmation: isRunConfirmationMode(record.runConfirmation)
      ? record.runConfirmation
      : DEFAULT_CREATE_IMAGES_PREFERENCES.runConfirmation,
  };
}

/** Strict IPC input parser for preference patches; rejects unknown keys or invalid values. */
export function parseCreateImagesPreferencesPatch(raw: unknown): CreateImagesPreferencesPatch {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("Invalid Create Images preferences update.");
  }
  const record = raw as Record<string, unknown>;
  const allowed = new Set(["autoSave", "navPreset", "runConfirmation"]);
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) {
      throw new Error("Unknown Create Images preference field.");
    }
  }
  const patch: CreateImagesPreferencesPatch = {};
  if ("autoSave" in record && record.autoSave !== undefined) {
    if (typeof record.autoSave !== "boolean") {
      throw new Error("Invalid auto-save setting.");
    }
    patch.autoSave = record.autoSave;
  }
  if ("navPreset" in record && record.navPreset !== undefined) {
    if (!isCanvasNavigationPreset(record.navPreset)) {
      throw new Error("Invalid canvas navigation preset.");
    }
    patch.navPreset = record.navPreset;
  }
  if ("runConfirmation" in record && record.runConfirmation !== undefined) {
    if (!isRunConfirmationMode(record.runConfirmation)) {
      throw new Error("Invalid run confirmation mode.");
    }
    patch.runConfirmation = record.runConfirmation;
  }
  return patch;
}

function defaultStorage(): Storage | undefined {
  try {
    return typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : undefined;
  } catch {
    return undefined;
  }
}

export function mirrorCreateImagesPreferencesToStorage(
  preferences: Pick<CreateImagesPreferences, "navPreset" | "runConfirmation">,
  storage: Storage | undefined = defaultStorage(),
): void {
  if (!storage) return;
  try {
    storage.setItem(CREATE_IMAGES_PREF_STORAGE_KEYS.navPreset, preferences.navPreset);
    storage.setItem(CREATE_IMAGES_PREF_STORAGE_KEYS.runConfirmation, preferences.runConfirmation);
  } catch {
    // Private/restricted storage must never break Settings saves.
  }
}

export function readMirroredRunConfirmation(
  storage: Storage | undefined = defaultStorage(),
): RunConfirmationMode {
  try {
    const raw = storage?.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.runConfirmation);
    return isRunConfirmationMode(raw) ? raw : DEFAULT_CREATE_IMAGES_PREFERENCES.runConfirmation;
  } catch {
    return DEFAULT_CREATE_IMAGES_PREFERENCES.runConfirmation;
  }
}

export function readMirroredNavPreset(
  storage: Storage | undefined = defaultStorage(),
): CanvasNavigationPreset {
  try {
    const raw = storage?.getItem(CREATE_IMAGES_PREF_STORAGE_KEYS.navPreset);
    return isCanvasNavigationPreset(raw) ? raw : DEFAULT_CREATE_IMAGES_PREFERENCES.navPreset;
  } catch {
    return DEFAULT_CREATE_IMAGES_PREFERENCES.navPreset;
  }
}
