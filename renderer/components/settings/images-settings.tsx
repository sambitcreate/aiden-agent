// Settings → Create Images: auto-save folder, canvas navigation preset, and run confirmation.
// Persisted in `<userData>/create-images-preferences.json` and mirrored to localStorage for
// instant renderer reads (`aiden.createImages.navPreset`, `aiden.createImages.runConfirmation`).

import * as React from "react";
import { FolderOpen, RotateCcw } from "lucide-react";
import { invoke } from "../../lib/ipc-bridge";
import {
  CANVAS_NAV_PRESET_HELP,
  CANVAS_NAV_PRESET_LABELS,
  CANVAS_NAVIGATION_PRESETS,
  CREATE_IMAGES_PREFERENCES_CHANNELS,
  mirrorCreateImagesPreferencesToStorage,
  RUN_CONFIRMATION_HELP,
  RUN_CONFIRMATION_LABELS,
  RUN_CONFIRMATION_MODES,
  type CanvasNavigationPreset,
  type ChooseSaveFolderResponse,
  type CreateImagesPreferencesPatch,
  type CreateImagesPreferencesView,
  type RunConfirmationMode,
} from "../../shared/images-preferences";
import {
  Button,
  Field,
  FieldSet,
  RadioGroup,
  RadioGroupItem,
  Switch,
  Text,
  toast,
} from "../ui";

const createImagesPreferencesApi = {
  get: () => invoke<CreateImagesPreferencesView>(CREATE_IMAGES_PREFERENCES_CHANNELS.get),
  update: (patch: CreateImagesPreferencesPatch) =>
    invoke<CreateImagesPreferencesView>(CREATE_IMAGES_PREFERENCES_CHANNELS.update, patch),
  chooseFolder: () =>
    invoke<ChooseSaveFolderResponse>(CREATE_IMAGES_PREFERENCES_CHANNELS.chooseFolder),
  resetFolder: () =>
    invoke<CreateImagesPreferencesView>(CREATE_IMAGES_PREFERENCES_CHANNELS.resetFolder),
};

export function ImagesSettings() {
  const [view, setView] = React.useState<CreateImagesPreferencesView | null>(null);
  const [loadError, setLoadError] = React.useState(false);
  const [busyKey, setBusyKey] = React.useState<string | null>(null);

  const applyView = React.useCallback((next: CreateImagesPreferencesView) => {
    setView(next);
    mirrorCreateImagesPreferencesToStorage(next.preferences);
  }, []);

  const load = React.useCallback(async () => {
    try {
      const next = await createImagesPreferencesApi.get();
      applyView(next);
      setLoadError(false);
    } catch {
      setLoadError(true);
    }
  }, [applyView]);

  React.useEffect(() => {
    void load();
  }, [load]);

  const savePatch = async (
    key: string,
    patch: CreateImagesPreferencesPatch,
    failureMessage: string,
  ) => {
    if (busyKey !== null || !view) return;
    setBusyKey(key);
    try {
      const next = await createImagesPreferencesApi.update(patch);
      applyView(next);
    } catch {
      toast.error(failureMessage);
    } finally {
      setBusyKey(null);
    }
  };

  const chooseFolder = async () => {
    if (busyKey !== null || !view) return;
    setBusyKey("folder");
    try {
      const result = await createImagesPreferencesApi.chooseFolder();
      applyView(result.view);
      if (!result.cancelled) {
        toast.success("Save folder updated.");
      }
    } catch {
      toast.error("Aiden couldn’t update the save folder.");
    } finally {
      setBusyKey(null);
    }
  };

  const resetFolder = async () => {
    if (busyKey !== null || !view || !view.isCustomSaveFolder) return;
    setBusyKey("folder");
    try {
      const next = await createImagesPreferencesApi.resetFolder();
      applyView(next);
      toast.success("Save folder reset to default.");
    } catch {
      toast.error("Aiden couldn’t reset the save folder.");
    } finally {
      setBusyKey(null);
    }
  };

  if (!view) {
    return (
      <div className="flex flex-col items-start gap-3">
        <Text color="secondary" role="status">
          {loadError
            ? "Create Images preferences could not be loaded."
            : "Loading Create Images preferences…"}
        </Text>
        {loadError ? (
          <Button variant="muted" onClick={() => void load()}>
            Try again
          </Button>
        ) : null}
      </div>
    );
  }

  const { preferences } = view;
  const folderBusy = busyKey === "folder";

  return (
    <div>
      <FieldSet title="Saving">
        <Field
          label="Auto-save generated images"
          description="Save each generated image into your folder automatically as workflows complete."
        >
          <Switch
            aria-label="Auto-save generated images"
            checked={preferences.autoSave}
            disabled={busyKey !== null}
            onCheckedChange={(checked) =>
              void savePatch(
                "autoSave",
                { autoSave: checked },
                "Aiden couldn’t change auto-save.",
              )
            }
          />
        </Field>
        <Field
          label="Save folder"
          description={view.saveFolderLabel}
        >
          <div className="flex flex-wrap items-center justify-end gap-2">
            <Button
              size="small"
              variant="filled"
              disabled={busyKey !== null}
              onClick={() => void chooseFolder()}
            >
              <FolderOpen aria-hidden="true" />
              Choose Folder…
            </Button>
            <Button
              size="small"
              variant="transparent"
              disabled={folderBusy || busyKey !== null || !view.isCustomSaveFolder}
              onClick={() => void resetFolder()}
            >
              <RotateCcw aria-hidden="true" />
              Reset to default
            </Button>
          </div>
        </Field>
      </FieldSet>

      <FieldSet title="Canvas navigation preset">
        <RadioGroup
          orientation="vertical"
          aria-label="Canvas navigation preset"
          value={preferences.navPreset}
          onValueChange={(value) => {
            const next = value as CanvasNavigationPreset;
            if (next === preferences.navPreset) return;
            void savePatch(
              "navPreset",
              { navPreset: next },
              "Aiden couldn’t change the canvas navigation preset.",
            );
          }}
          disabled={busyKey !== null}
          aria-busy={busyKey === "navPreset"}
          className="gap-1 p-2"
        >
          {CANVAS_NAVIGATION_PRESETS.map((preset) => (
            <label
              key={preset}
              className={`flex cursor-pointer items-start gap-3 rounded-lg p-3 transition-colors duration-(--motion-duration) ease-standard hover:bg-control-hover motion-reduce:transition-none ${
                preferences.navPreset === preset ? "bg-control" : ""
              }`}
            >
              <RadioGroupItem
                value={preset}
                aria-label={CANVAS_NAV_PRESET_LABELS[preset]}
                className="mt-0.5 shrink-0 focus-visible:ring-2 focus-visible:ring-focus-ring focus-visible:ring-offset-2 focus-visible:ring-offset-popover"
              />
              <span className="flex flex-col gap-1">
                <Text>{CANVAS_NAV_PRESET_LABELS[preset]}</Text>
                <Text as="span" variant="small" color="secondary">
                  {CANVAS_NAV_PRESET_HELP[preset]}
                </Text>
              </span>
            </label>
          ))}
        </RadioGroup>
      </FieldSet>

      <FieldSet title="Run confirmation">
        <RadioGroup
          orientation="vertical"
          aria-label="Run confirmation"
          value={preferences.runConfirmation}
          onValueChange={(value) => {
            const next = value as RunConfirmationMode;
            if (next === preferences.runConfirmation) return;
            void savePatch(
              "runConfirmation",
              { runConfirmation: next },
              "Aiden couldn’t change run confirmation.",
            );
          }}
          disabled={busyKey !== null}
          aria-busy={busyKey === "runConfirmation"}
          className="gap-1 p-2"
        >
          {RUN_CONFIRMATION_MODES.map((mode) => (
            <label
              key={mode}
              className={`flex cursor-pointer items-start gap-3 rounded-lg p-3 transition-colors duration-(--motion-duration) ease-standard hover:bg-control-hover motion-reduce:transition-none ${
                preferences.runConfirmation === mode ? "bg-control" : ""
              }`}
            >
              <RadioGroupItem
                value={mode}
                aria-label={RUN_CONFIRMATION_LABELS[mode]}
                className="mt-0.5 shrink-0 focus-visible:ring-2 focus-visible:ring-focus-ring focus-visible:ring-offset-2 focus-visible:ring-offset-popover"
              />
              <span className="flex flex-col gap-1">
                <Text>{RUN_CONFIRMATION_LABELS[mode]}</Text>
                <Text as="span" variant="small" color="secondary">
                  {RUN_CONFIRMATION_HELP[mode]}
                </Text>
              </span>
            </label>
          ))}
        </RadioGroup>
      </FieldSet>
    </div>
  );
}
