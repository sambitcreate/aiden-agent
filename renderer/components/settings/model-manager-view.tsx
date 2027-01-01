// On-device model management subview: search, download/delete, and activate
// speech models. Downloaded models sit above available ones, each showing
// accuracy/speed, languages and size, capabilities, and its licence.

import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertDialog, Badge, Button, Separator, Text, toast } from "../ui";
import { Progress } from "../ui-primitives";
import { ListSearchField } from "../list-search-field";
import { cn } from "../../lib/ui-utils";
import { Check, Download, Globe, Loader2, Trash2 } from "lucide-react";
import { localVoiceApi } from "../../lib/ipc";
import type { ModelDownloadProgress } from "../../lib/ipc";
import { onNotification } from "../../lib/ipc";
import { queryKeys, useSettings } from "../../lib/queries";
import { useLocalModels } from "../../lib/queries-settings";
import { useSettingsSave } from "../../lib/use-settings-save";
import type { LocalVoiceModel } from "../../lib/types";
import { SettingsSubpage } from "./settings-page";
import { SettingsSaveBanner } from "./settings-save-banner";

function Meter({ label, value }: { label: string; value: number }) {
  return (
    <div className="flex items-center gap-2">
      <Text variant="small" color="tertiary" className="w-14 shrink-0 text-right">
        {label}
      </Text>
      <Progress
        label={label}
        value={Math.round(value * 100)}
        max={100}
        className="h-1.5 flex-1 bg-well"
      />
    </div>
  );
}

const PHASE_LABEL: Record<ModelDownloadProgress["phase"], string> = {
  download: "Downloading…",
  verify: "Verifying…",
  extract: "Installing…",
};

function DownloadProgress({
  percentage,
  phase,
}: {
  percentage: number;
  phase: ModelDownloadProgress["phase"];
}) {
  return (
    <div className="flex flex-col gap-1">
      <Progress
        label={PHASE_LABEL[phase]}
        value={Math.max(0, Math.min(100, percentage))}
        max={100}
        className="h-1.5 bg-well"
      />
      <Text variant="small" color="tertiary" className="tabular-nums">
        {PHASE_LABEL[phase]}
        {phase === "download" ? ` ${percentage}%` : null}
      </Text>
    </div>
  );
}

interface CardProps {
  model: LocalVoiceModel;
  active: boolean;
  progress?: ModelDownloadProgress;
  busy?: "download" | "delete";
  onDownload: (id: string) => void;
  onCancel: (id: string) => void;
  onDelete: (id: string) => void;
  onActivate: (id: string) => void;
}

function ModelCard({
  model,
  active,
  progress,
  busy,
  onDownload,
  onCancel,
  onDelete,
  onActivate,
}: CardProps) {
  return (
    <div
      role="group"
      aria-label={model.name}
      className={cn(
        "settings-card flex flex-col gap-2.5 p-3 transition-colors duration-(--motion-duration) ease-standard",
        active && "bg-list-selection",
      )}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Text variant="small-strong">{model.name}</Text>
            {active ? (
              <Badge color="green">
                <Check className="size-3" />
                Active
              </Badge>
            ) : null}
            {model.recommended && !model.installed ? <Badge color="blue">Recommended</Badge> : null}
          </div>
          <Text variant="small" color="tertiary">
            {model.description}
          </Text>
          <Text
            as="p"
            variant="small"
            color="secondary"
            className="mt-1 flex items-center gap-1 tabular-nums"
          >
            <Globe className="size-3.5 shrink-0 text-tertiary" aria-hidden="true" />
            <span className="min-w-0">
              {model.languagesLabel} · {model.sizeLabel}
            </span>
          </Text>
        </div>
        <div className="flex w-36 shrink-0 flex-col gap-1">
          <Meter label="accuracy" value={model.accuracy} />
          <Meter label="speed" value={model.speed} />
        </div>
      </div>

      <Separator />

      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          {model.capabilities.autoDetect ? <Badge>Auto-detect</Badge> : null}
          {model.capabilities.translateToEnglish ? <Badge>Translate</Badge> : null}
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {busy === "download" ? (
            <Button
              size="small"
              variant="transparent"
              aria-label={`Cancel downloading ${model.name}`}
              onClick={() => onCancel(model.id)}
            >
              Cancel
            </Button>
          ) : model.installed ? (
            <>
              {active ? null : (
                <Button
                  size="small"
                  variant="filled"
                  aria-label={`Use ${model.name}`}
                  onClick={() => onActivate(model.id)}
                >
                  Use
                </Button>
              )}
              <Button
                size="small"
                variant="transparent"
                iconOnly
                disabled={busy === "delete"}
                onClick={() => onDelete(model.id)}
                aria-label={`Delete ${model.name}`}
              >
                {busy === "delete" ? (
                  <Loader2 className="motion-safe:animate-spin" />
                ) : (
                  <Trash2 className="text-status-red" />
                )}
              </Button>
            </>
          ) : (
            <Button
              size="small"
              variant="filled"
              aria-label={`Download ${model.name}`}
              onClick={() => onDownload(model.id)}
            >
              <Download />
              Download
            </Button>
          )}
        </div>
      </div>

      <Text variant="small" color="tertiary">
        License: {model.license.name}
        {model.license.attribution ? ` — ${model.license.attribution}` : null}
      </Text>

      {busy === "download" ? (
        <DownloadProgress
          percentage={progress?.percentage ?? 0}
          phase={progress?.phase ?? "download"}
        />
      ) : null}
    </div>
  );
}

export function ModelManagerView({ onBack }: { onBack: () => void }) {
  const qc = useQueryClient();
  const models = useLocalModels();
  const settings = useSettings();
  const settingsSave = useSettingsSave();
  const activeModel = settings.data?.localVoiceModel ?? "";
  const [query, setQuery] = React.useState("");
  const [progress, setProgress] = React.useState<Record<string, ModelDownloadProgress>>({});
  const [busy, setBusy] = React.useState<Record<string, "download" | "delete">>({});
  const [deletingModel, setDeletingModel] = React.useState<LocalVoiceModel | null>(null);

  React.useEffect(() => {
    return onNotification<ModelDownloadProgress>("localModels:progress", (p) => {
      setProgress((prev) => ({ ...prev, [p.id]: p }));
    });
  }, []);

  const clearBusy = (id: string) =>
    setBusy((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });

  const activate = (id: string) =>
    // Choosing a model never changes the provider choice (Automatic stays Automatic).
    settingsSave.save({ localVoiceModel: id }, "Couldn’t switch the on-device speech model.", {
      afterSave: async () => {
        await qc.invalidateQueries({ queryKey: queryKeys.voiceResolution });
        // GGUF models (transcribe.cpp) and sherpa-onnx models run on different engines.
        await qc.invalidateQueries({ queryKey: queryKeys.engineStatus });
      },
    });

  const download = async (id: string) => {
    setBusy((b) => ({ ...b, [id]: "download" }));
    setProgress((p) => ({
      ...p,
      [id]: { id, downloaded: 0, total: 0, percentage: 0, phase: "download" },
    }));
    try {
      await localVoiceApi.downloadModel(id);
      await qc.invalidateQueries({ queryKey: queryKeys.localModels });
      // Automatic voice resolution picks the download up; settings stay as chosen.
      await qc.invalidateQueries({ queryKey: queryKeys.voiceResolution });
      await qc.invalidateQueries({ queryKey: queryKeys.engineStatus });
      toast.success("Model downloaded.");
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      if (!/cancel/i.test(msg)) toast.error(msg);
    } finally {
      clearBusy(id);
      setProgress((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
    }
  };

  const remove = async (id: string) => {
    setBusy((b) => ({ ...b, [id]: "delete" }));
    try {
      await localVoiceApi.deleteModel(id);
      await Promise.all([
        qc.invalidateQueries({ queryKey: queryKeys.localModels }),
        qc.invalidateQueries({ queryKey: queryKeys.settings }),
        qc.invalidateQueries({ queryKey: queryKeys.voiceResolution }),
      ]);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      clearBusy(id);
    }
  };

  const all = models.data ?? [];
  const q = query.trim().toLowerCase();
  const filtered = q
    ? all.filter((m) => m.name.toLowerCase().includes(q) || m.description.toLowerCase().includes(q))
    : all;
  const downloaded = filtered.filter((m) => m.installed);
  const available = filtered.filter((m) => !m.installed);

  const renderCard = (m: LocalVoiceModel) => (
    <ModelCard
      key={m.id}
      model={m}
      active={m.id === activeModel}
      progress={progress[m.id]}
      busy={busy[m.id]}
      onDownload={(id) => void download(id)}
      onCancel={(id) => void localVoiceApi.cancelDownload(id)}
      onDelete={() => setDeletingModel(m)}
      onActivate={(id) => void activate(id)}
    />
  );

  return (
    <SettingsSubpage
      backLabel="Back to Voice"
      onBack={onBack}
      title="Transcription models"
      description="Download and manage on-device models. Everything runs locally — no audio leaves your device."
      className="gap-4"
    >
      <SettingsSaveBanner
        error={settingsSave.error}
        onRetry={settingsSave.canRetry ? settingsSave.retry : undefined}
        onDismiss={settingsSave.dismiss}
        retrying={settingsSave.saving}
        className="mb-0"
      />

      <ListSearchField
        noun="models"
        value={query}
        onChange={setQuery}
        placeholder="Search models by name…"
        fullWidth
        clearable
      />

      {models.isLoading ? (
        <Text variant="small" color="secondary">
          Loading models…
        </Text>
      ) : models.isError ? (
        <Text variant="small" color="red">
          Couldn't load transcription models.
        </Text>
      ) : null}

      {downloaded.length > 0 ? (
        <div className="flex flex-col gap-2">
          <Text variant="small-strong" color="secondary">
            Downloaded Models
          </Text>
          {downloaded.map(renderCard)}
        </div>
      ) : null}

      {available.length > 0 ? (
        <div className="flex flex-col gap-2">
          <Text variant="small-strong" color="secondary">
            Available to Download
          </Text>
          {available.map(renderCard)}
        </div>
      ) : null}

      {!models.isLoading && !models.isError && filtered.length === 0 ? (
        <Text variant="small" color="tertiary">
          {query.trim() ? `No models match “${query}”.` : "No transcription models are available."}
        </Text>
      ) : null}

      <AlertDialog
        open={deletingModel !== null}
        onOpenChange={(open) => !open && setDeletingModel(null)}
        title="Delete this model?"
        description={
          deletingModel
            ? `“${deletingModel.name}” will be removed from this device. You can download it again later.`
            : null
        }
        confirmLabel="Delete"
        confirmVariant="destructive"
        onConfirm={() => {
          if (deletingModel) void remove(deletingModel.id);
          setDeletingModel(null);
        }}
      />
    </SettingsSubpage>
  );
}
