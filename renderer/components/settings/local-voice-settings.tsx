// On-device voice settings: engine status, the active model, whether it loads
// ahead of the first dictation, when an idle model is unloaded to free memory,
// and silence trimming.

import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Callout,
  Field,
  FieldSet,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
  Text,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { Download, Settings2 } from "lucide-react";
import { localVoiceApi, onNotification } from "../../lib/ipc";
import type { ModelDownloadProgress } from "../../lib/ipc";
import type { LocalVoiceModel } from "../../lib/types";
import { queryKeys, useSettings } from "../../lib/queries";
import { useEngineStatus, useLocalModels } from "../../lib/queries-settings";
import { useSettingsSave, type SettingsSaveController } from "../../lib/use-settings-save";
import { ModelManagerView } from "./model-manager-view";
import { useSettingsSubpage } from "./settings-page";
import { SettingsSaveBanner } from "./settings-save-banner";
import { effectiveLocalModelId } from "../../shared/voice-provider";
import {
  DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES,
  isLocalVoiceIdleUnloadMinutes,
  LOCAL_VOICE_IDLE_UNLOAD_CHOICES,
} from "../../shared/dictation-preferences";
import { localVoicePreloadEnabled, voiceTrimSilenceEnabled } from "../../shared/voice-preferences";

function idleUnloadLabel(minutes: number): string {
  if (minutes === 0) return "Never";
  if (minutes === 60) return "After 1 hour";
  return `After ${minutes} minutes`;
}

function idleUnloadSummary(minutes: number): string {
  if (minutes === 0) return "Never unload";
  if (minutes === 60) return "Unload after 1h";
  return `Unload after ${minutes}m`;
}

export function IdleUnload({ saveController }: { saveController?: SettingsSaveController } = {}) {
  const localSave = useSettingsSave();
  const controller = saveController ?? localSave;
  const settings = useSettings();
  const stored = settings.data?.localVoiceIdleUnloadMinutes;
  const minutes = isLocalVoiceIdleUnloadMinutes(stored)
    ? stored
    : DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES;
  const choices = LOCAL_VOICE_IDLE_UNLOAD_CHOICES.includes(minutes)
    ? LOCAL_VOICE_IDLE_UNLOAD_CHOICES
    : [...LOCAL_VOICE_IDLE_UNLOAD_CHOICES, minutes].sort((a, b) => a - b);

  const change = (value: string) => {
    void controller.save(
      { localVoiceIdleUnloadMinutes: Number(value) },
      "Aiden couldn’t change when the on-device model unloads.",
    );
  };

  return (
    <>
      {!saveController ? (
        <SettingsSaveBanner
          error={localSave.error}
          onRetry={localSave.canRetry ? localSave.retry : undefined}
          onDismiss={localSave.dismiss}
          retrying={localSave.saving}
        />
      ) : null}
      <Field
        label="Free memory when idle"
        hint={
          <InfoHint topic="freeing memory when idle">
            Unloads an idle model to free memory. It reloads automatically when you dictate.
          </InfoHint>
        }
        description={
          minutes === 0
            ? "Keeps the model loaded after first use."
            : "Unloads the idle model to free memory."
        }
      >
        <Select value={String(minutes)} onValueChange={(value) => void change(value)}>
          <SelectTrigger size="small" aria-label="Unload the on-device model">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {choices.map((choice) => (
              <SelectItem key={choice} value={String(choice)}>
                {idleUnloadLabel(choice)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
    </>
  );
}

function LoadInAdvance({ saveController }: { saveController: SettingsSaveController }) {
  const settings = useSettings();
  const enabled = localVoicePreloadEnabled(settings.data?.localVoicePreload);

  const change = (value: boolean) => {
    void saveController.save(
      { localVoicePreload: value },
      "Aiden couldn’t change when the on-device model loads.",
    );
  };

  return (
    <Field
      label="Load in advance"
      hint={
        <InfoHint topic="loading in advance">
          Loads the model when Aiden starts and when you choose one, so the first dictation starts
          instantly. Off loads it when you start dictating.
        </InfoHint>
      }
      description="Preload the active model for faster first dictation."
    >
      <Switch aria-label="Load in advance" checked={enabled} onCheckedChange={change} />
    </Field>
  );
}

function TrimSilence({ saveController }: { saveController: SettingsSaveController }) {
  const settings = useSettings();
  const enabled = voiceTrimSilenceEnabled(settings.data?.voiceTrimSilence);

  const change = (value: boolean) => {
    void saveController.save(
      { voiceTrimSilence: value },
      "Aiden couldn’t change silence trimming.",
    );
  };

  return (
    <Field
      label="Trim silence"
      hint={
        <InfoHint topic="trim silence">
          Skips leading and trailing silence and splits long recordings so every on-device model can
          transcribe them reliably.
        </InfoHint>
      }
      description="Skip silence and split long recordings automatically."
    >
      <Switch aria-label="Trim silence" checked={enabled} onCheckedChange={change} />
    </Field>
  );
}

function EngineStatus() {
  const status = useEngineStatus();
  if (status.isLoading) {
    return (
      <Field label="Engine" description="Checking the bundled on-device transcription engine.">
        <Badge>Checking…</Badge>
      </Field>
    );
  }
  if (status.isError || (status.data && !status.data.ready)) {
    return (
      <div className="p-4">
        <Callout color="red">
          <Text variant="small-strong" color="status-red">
            On-device engine unavailable
          </Text>
          <Text variant="small" color="secondary">
            {status.data?.error ??
              (status.error instanceof Error
                ? status.error.message
                : "The speech engine failed to load.")}
          </Text>
        </Callout>
      </div>
    );
  }
  return (
    <Field
      label="Engine"
      description="Transcription runs locally after you download a speech model."
    >
      <Badge color="green">Ready</Badge>
    </Field>
  );
}

/** Faster builds of a model that only some hosts list, such as Parakeet on this Mac's GPU. */
const FASTER_MODEL: Readonly<Record<string, string>> = { "parakeet-v3": "parakeet-v3-metal" };

/**
 * Offers the faster build of the model dictation uses, when this host lists
 * it and it is not downloaded. A chosen model follows the upgrade; Automatic
 * stays Automatic and picks the faster build up on its own.
 */
function FasterModelOffer({
  inUse,
  faster,
  chosen,
  onBusyChange,
  saveController,
}: {
  inUse: LocalVoiceModel;
  faster: LocalVoiceModel;
  chosen: boolean;
  onBusyChange: (busy: boolean) => void;
  saveController: SettingsSaveController;
}) {
  const qc = useQueryClient();
  const [percentage, setPercentage] = React.useState<number | null>(null);

  React.useEffect(
    () =>
      onNotification<ModelDownloadProgress>("localModels:progress", (progress) => {
        if (progress.id === faster.id) setPercentage(progress.percentage);
      }),
    [faster.id],
  );

  const upgrade = async () => {
    setPercentage(0);
    onBusyChange(true);
    try {
      await localVoiceApi.downloadModel(faster.id);
      // Read the new model list before choosing the download, so the page never sees a chosen model it doesn't list.
      await qc.invalidateQueries({ queryKey: queryKeys.localModels });
      if (chosen) {
        const ok = await saveController.save(
          { localVoiceModel: faster.id },
          "Aiden couldn’t switch to the faster on-device model.",
          {
            afterSave: () =>
              Promise.all([
                qc.invalidateQueries({ queryKey: queryKeys.voiceResolution }),
                qc.invalidateQueries({ queryKey: queryKeys.engineStatus }),
              ]),
          },
        );
        if (!ok) return;
      } else {
        await Promise.all([
          qc.invalidateQueries({ queryKey: queryKeys.voiceResolution }),
          qc.invalidateQueries({ queryKey: queryKeys.engineStatus }),
        ]);
      }
      toast.success(`${faster.name} is ready. You can remove ${inUse.name} in Manage Models.`);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (!/cancel/i.test(message)) toast.error(message);
    } finally {
      setPercentage(null);
      onBusyChange(false);
    }
  };

  return (
    <Field
      label="Faster on this Mac"
      description={`${faster.description} ${faster.sizeLabel} download.`}
    >
      {percentage === null ? (
        <Button size="small" variant="filled" onClick={() => void upgrade()}>
          <Download />
          Download and Use
        </Button>
      ) : (
        <div className="flex items-center gap-2">
          <Text variant="small" color="secondary" className="tabular-nums">
            Downloading… {percentage}%
          </Text>
          <Button
            size="small"
            variant="transparent"
            onClick={() => void localVoiceApi.cancelDownload(faster.id)}
          >
            Cancel
          </Button>
        </div>
      )}
    </Field>
  );
}

function ActiveModel({
  onManage,
  saveController,
}: {
  onManage: () => void;
  saveController: SettingsSaveController;
}) {
  const models = useLocalModels();
  const settings = useSettings();
  const activeId = settings.data?.localVoiceModel ?? "";
  const installed = (models.data ?? []).filter((m) => m.installed);
  const installedCount = installed.length;
  const active = installed.find((m) => m.id === activeId);
  // With no usable choice, dictation falls back to the first installed model.
  const fallbackId = active
    ? undefined
    : effectiveLocalModelId(
        undefined,
        installed.map((m) => m.id),
      );
  const fallback = installed.find((m) => m.id === fallbackId);
  const inUse = active ?? fallback;
  const fasterId = inUse ? FASTER_MODEL[inUse.id] : undefined;
  const faster = fasterId
    ? (models.data ?? []).find((m) => m.id === fasterId && !m.installed)
    : undefined;
  // Set while a faster build downloads and becomes the choice: the model list can be a step behind settings then.
  const [upgrading, setUpgrading] = React.useState(false);
  // A failed cleanup must not loop: retry only after the user uses the banner
  // Retry action or the installed model list changes.
  const cleanupAttemptedRef = React.useRef<string | null>(null);

  React.useEffect(() => {
    // A choice is cleared only against a settled model list: one still loading may not list a model just downloaded.
    if (upgrading || models.isFetching) return;
    const list = models.data;
    if (!activeId || !list || list.some((m) => m.id === activeId && m.installed)) {
      cleanupAttemptedRef.current = null;
      return;
    }
    const attemptKey = `${activeId}|${list
      .map((m) => `${m.id}:${m.installed ? 1 : 0}`)
      .sort()
      .join(",")}`;
    if (cleanupAttemptedRef.current === attemptKey) return;
    cleanupAttemptedRef.current = attemptKey;
    void saveController.save(
      { localVoiceModel: "" },
      "Aiden couldn’t clear the missing speech model selection.",
    );
  }, [activeId, models.data, models.isFetching, upgrading, saveController]);

  return (
    <>
      {installedCount === 0 ? (
        <div className="px-4 py-3">
          <Callout color="blue">
            <Text variant="small">
              No on-device models yet. Download one to start transcribing locally.
            </Text>
          </Callout>
        </div>
      ) : (
        <Field
          label="Active model"
          description="Used when you dictate with the on-device provider."
        >
          <Text variant="small-strong">
            {active ? active.name : fallback ? `${fallback.name} (automatic)` : "None selected"}
          </Text>
        </Field>
      )}
      {inUse && faster ? (
        <FasterModelOffer
          inUse={inUse}
          faster={faster}
          chosen={active !== undefined}
          onBusyChange={setUpgrading}
          saveController={saveController}
        />
      ) : null}
      <Field
        label="Models"
        description="Download, remove, and choose your on-device transcription model."
      >
        <Button id="voice-manage-models" size="small" variant="filled" onClick={onManage}>
          <Settings2 />
          Manage Models
        </Button>
      </Field>
    </>
  );
}

export function LocalVoiceSettings({ onManageModels }: { onManageModels?: () => void } = {}) {
  const subpage = useSettingsSubpage();
  const saveController = useSettingsSave();
  const settings = useSettings();
  const preload = localVoicePreloadEnabled(settings.data?.localVoicePreload);
  const storedUnload = settings.data?.localVoiceIdleUnloadMinutes;
  const unloadMinutes = isLocalVoiceIdleUnloadMinutes(storedUnload)
    ? storedUnload
    : DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES;
  const trimSilence = voiceTrimSilenceEnabled(settings.data?.voiceTrimSilence);
  const performanceSummary = `Preload ${preload ? "on" : "off"} · ${idleUnloadSummary(unloadMinutes)} · Trim silence ${trimSilence ? "on" : "off"}`;

  const openManager =
    onManageModels ??
    (() =>
      subpage.push("models", {
        returnFocus: () => document.getElementById("voice-manage-models"),
      }));

  if (!onManageModels && subpage.current?.id === "models") {
    return <ModelManagerView onBack={() => subpage.pop()} />;
  }

  return (
    <>
      <SettingsSaveBanner
        error={saveController.error}
        onRetry={saveController.canRetry ? saveController.retry : undefined}
        onDismiss={saveController.dismiss}
        retrying={saveController.saving}
      />
      <FieldSet title="On-device engine">
        <EngineStatus />
        <ActiveModel onManage={openManager} saveController={saveController} />
      </FieldSet>
      <SettingsDisclosure title="Engine performance" summary={performanceSummary}>
        <LoadInAdvance saveController={saveController} />
        <IdleUnload saveController={saveController} />
        <TrimSilence saveController={saveController} />
      </SettingsDisclosure>
    </>
  );
}
