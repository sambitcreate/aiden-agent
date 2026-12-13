// Settings → Voice → Dictation → History: how long dictations are kept on
// this device, which recordings are kept, and the History sheet with Copy,
// Retry, Play, Star and Delete. Everything stays on this device; the store
// lives in main (services/dictation-history*.ts).

import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Copy, Pause, Play, RotateCcw, Star, Trash2 } from "lucide-react";
import {
  AlertDialog,
  Badge,
  Button,
  Dialog,
  EmptyState,
  Field,
  FieldSet,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Text,
  toast,
} from "../ui";
import { Tooltip } from "../ui-primitives";
import { InfoHint } from "../ui-info-hint";
import { dictationHistoryApi, settingsApi } from "../../lib/ipc";
import { queryKeys, useSettings } from "../../lib/queries";
import { useLocalModels } from "../../lib/queries-settings";
import type { LocalVoiceModel } from "../../lib/types";
import { cloudVoiceModelLabel } from "../../shared/voice-models";
import { blobToMono16k } from "../../lib/voice-recorder-core";
import { encodeMonoPcm16Wav } from "../../lib/wav-audio";
import {
  DICTATION_HISTORY_AUDIO_POLICIES,
  DICTATION_HISTORY_RETENTIONS,
  isDictationHistoryAudioPolicy,
  isDictationHistoryRetention,
  resolveDictationHistoryPolicy,
  type DictationHistoryAudioPolicy,
  type DictationHistoryItem,
  type DictationHistoryRetention,
} from "../../shared/dictation-history";

const RETENTION_LABEL: Record<DictationHistoryRetention, string> = {
  off: "Off",
  "1d": "1 day",
  "7d": "7 days",
  "30d": "30 days",
  "90d": "90 days",
};

const AUDIO_LABEL: Record<DictationHistoryAudioPolicy, string> = {
  none: "None",
  failed: "Failed only",
  all: "All",
};

const PROVIDER_LABEL: Record<DictationHistoryItem["provider"], string> = {
  local: "On-device",
  openai: "OpenAI",
  gemini: "Gemini",
};

/** The model's display name: the on-device catalog's name, or the cloud model's label. */
export function dictationModelName(
  item: Pick<DictationHistoryItem, "provider" | "modelId">,
  localModels: readonly Pick<LocalVoiceModel, "id" | "name">[] | undefined,
): string | undefined {
  if (!item.modelId) return undefined;
  if (item.provider !== "local") return cloudVoiceModelLabel(item.modelId);
  return localModels?.find((model) => model.id === item.modelId)?.name ?? item.modelId;
}

/** "3 dictations · 1 starred" above the list. */
export function dictationHistorySummary(
  items: readonly Pick<DictationHistoryItem, "starred">[],
): string {
  const count = `${items.length} ${items.length === 1 ? "dictation" : "dictations"}`;
  const starred = items.filter((item) => item.starred).length;
  return starred > 0 ? `${count} · ${starred} starred` : count;
}

function formatWhen(epochMs: number): string {
  try {
    return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(
      epochMs,
    );
  } catch {
    return new Date(epochMs).toLocaleString();
  }
}

function formatDuration(seconds: number): string {
  const total = Math.max(0, Math.round(seconds));
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

export interface DictationHistoryListProps {
  items: readonly DictationHistoryItem[] | undefined;
  /** Entries with a retry, star, delete or playback request in flight. */
  busyIds: ReadonlySet<string>;
  playingId: string | null;
  /** The name to show for a model id; the id itself when there is none. */
  modelName?: (item: DictationHistoryItem) => string | undefined;
  onCopy: (item: DictationHistoryItem) => void;
  onRetry: (item: DictationHistoryItem) => void;
  onPlay: (item: DictationHistoryItem) => void;
  onStar: (item: DictationHistoryItem, starred: boolean) => void;
  onDelete: (item: DictationHistoryItem) => void;
}

/** An icon-only row action with its name as a hover and focus hint. */
function RowAction({
  label,
  hint,
  pressed,
  disabled,
  onClick,
  children,
}: {
  label: string;
  hint?: string;
  pressed?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <Tooltip content={hint ?? label}>
      <Button
        variant="transparent"
        size="small"
        iconOnly
        className="text-secondary hover:text-primary"
        disabled={disabled}
        aria-label={label}
        aria-pressed={pressed}
        onClick={onClick}
      >
        {children}
      </Button>
    </Tooltip>
  );
}

/** Row-shaped placeholders while the first read is in flight. */
function DictationHistorySkeleton() {
  return (
    <div role="status" aria-label="Loading dictation history" className="flex flex-col gap-1">
      {[0, 1, 2].map((row) => (
        <div key={row} className="flex flex-col gap-2 px-3 py-3">
          <span className="h-2.5 w-48 max-w-full rounded-pill bg-control motion-safe:animate-pulse" />
          <span className="h-3 w-full max-w-md rounded-pill bg-control motion-safe:animate-pulse" />
        </div>
      ))}
    </div>
  );
}

/** The History list, newest first. Pure, so it renders in tests without IPC. */
export function DictationHistoryList({
  items,
  busyIds,
  playingId,
  modelName,
  onCopy,
  onRetry,
  onPlay,
  onStar,
  onDelete,
}: DictationHistoryListProps) {
  if (items === undefined) return <DictationHistorySkeleton />;
  if (items.length === 0) {
    return (
      <EmptyState
        placement="inline"
        title="No dictations yet"
        description="Dictations from the global shortcut appear here. Failed ones keep their recording so you can retry them."
      />
    );
  }
  return (
    <ul className="flex flex-col gap-1" aria-label="Dictation history">
      {items.map((item) => {
        const busy = busyIds.has(item.id);
        const failed = item.status === "failed";
        const words = failed ? (item.rawText ?? "") : item.text;
        const model = item.modelId ? (modelName?.(item) ?? item.modelId) : null;
        const meta = [
          formatWhen(item.createdAt),
          model ? `${PROVIDER_LABEL[item.provider]} · ${model}` : PROVIDER_LABEL[item.provider],
          item.durationSeconds > 0 ? formatDuration(item.durationSeconds) : null,
        ].filter(Boolean);
        const playing = playingId === item.id;
        return (
          <li
            key={item.id}
            aria-busy={busy || undefined}
            className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-1 rounded-control py-2 pl-3 pr-1.5 hover:bg-list-hover"
          >
            <div className="flex min-h-7 min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
              {failed ? <Badge color="red">Failed</Badge> : null}
              <Text variant="small" color="secondary" className="min-w-0 break-words">
                {meta.join(" · ")}
              </Text>
            </div>
            <div className="flex shrink-0 items-center">
              {words ? (
                <RowAction label="Copy text" onClick={() => onCopy(item)}>
                  <Copy className="size-4" />
                </RowAction>
              ) : null}
              {item.audio ? (
                <>
                  <RowAction
                    label="Retry transcription"
                    hint="Transcribe again and copy"
                    disabled={busy}
                    onClick={() => onRetry(item)}
                  >
                    <RotateCcw className="size-4" />
                  </RowAction>
                  <RowAction
                    label={playing ? "Stop playback" : "Play recording"}
                    onClick={() => onPlay(item)}
                  >
                    {playing ? <Pause className="size-4" /> : <Play className="size-4" />}
                  </RowAction>
                </>
              ) : null}
              <RowAction
                label={item.starred ? "Unstar" : "Star"}
                hint={item.starred ? "Unstar" : "Star to keep it until you delete it"}
                pressed={item.starred}
                disabled={busy}
                onClick={() => onStar(item, !item.starred)}
              >
                <Star className={item.starred ? "size-4 fill-current text-primary" : "size-4"} />
              </RowAction>
              <RowAction label="Delete" disabled={busy} onClick={() => onDelete(item)}>
                <Trash2 className="size-4" />
              </RowAction>
            </div>
            {words ? (
              <Text
                as="p"
                variant="small"
                className="col-span-2 line-clamp-3 select-text break-words pr-1.5"
              >
                {words}
              </Text>
            ) : null}
            {failed && item.error ? (
              <Text
                as="p"
                variant="small"
                color="red"
                className="col-span-2 line-clamp-2 break-words pr-1.5"
              >
                {item.error}
              </Text>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

/** A WebM recording decoded here to 16 kHz WAV, for providers that cannot take WebM. */
async function decodedWavFor(
  bytes: Uint8Array,
  mimeType: string,
): Promise<ArrayBuffer | undefined> {
  if (mimeType !== "audio/webm") return undefined;
  const samples = await blobToMono16k(
    new Blob([bytes as Uint8Array<ArrayBuffer>], { type: mimeType }),
  );
  return encodeMonoPcm16Wav(samples, 16_000).buffer as ArrayBuffer;
}

function DictationHistorySheet({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [items, setItems] = React.useState<DictationHistoryItem[] | undefined>(undefined);
  const [busyIds, setBusyIds] = React.useState<ReadonlySet<string>>(new Set());
  const [playingId, setPlayingId] = React.useState<string | null>(null);
  const [confirmClear, setConfirmClear] = React.useState(false);
  const [clearing, setClearing] = React.useState(false);
  const audioRef = React.useRef<{ element: HTMLAudioElement; url: string } | null>(null);
  const localModels = useLocalModels();
  const modelName = React.useCallback(
    (item: DictationHistoryItem) => dictationModelName(item, localModels.data),
    [localModels.data],
  );

  const refresh = React.useCallback(async () => {
    try {
      setItems(await dictationHistoryApi.list());
    } catch {
      setItems([]);
      toast.error("Aiden couldn’t read dictation history.");
    }
  }, []);

  const stopPlayback = React.useCallback(() => {
    const current = audioRef.current;
    audioRef.current = null;
    if (current) {
      current.element.pause();
      URL.revokeObjectURL(current.url);
    }
    setPlayingId(null);
  }, []);

  React.useEffect(() => {
    if (!open) {
      stopPlayback();
      return;
    }
    void refresh();
    return dictationHistoryApi.onChanged(() => void refresh());
  }, [open, refresh, stopPlayback]);

  React.useEffect(() => stopPlayback, [stopPlayback]);

  const withBusy = async (id: string, work: () => Promise<void>) => {
    setBusyIds((current) => new Set(current).add(id));
    try {
      await work();
    } finally {
      setBusyIds((current) => {
        const next = new Set(current);
        next.delete(id);
        return next;
      });
    }
  };

  const copy = async (item: DictationHistoryItem) => {
    const words = item.status === "failed" ? (item.rawText ?? "") : item.text;
    try {
      await navigator.clipboard.writeText(words);
      toast.success("Copied");
    } catch {
      toast.error("Aiden couldn’t copy the text.");
    }
  };

  const retry = (item: DictationHistoryItem) =>
    withBusy(item.id, async () => {
      try {
        const audio =
          item.audio?.mimeType === "audio/webm" ? await dictationHistoryApi.audio(item.id) : null;
        const decoded = audio ? await decodedWavFor(audio.bytes, audio.mimeType) : undefined;
        await dictationHistoryApi.retry(item.id, decoded);
        toast.success("Transcribed and copied to the clipboard.");
      } catch (error) {
        toast.error(error instanceof Error && error.message ? error.message : "Retry failed.");
      }
    });

  const play = async (item: DictationHistoryItem) => {
    if (playingId === item.id) {
      stopPlayback();
      return;
    }
    stopPlayback();
    try {
      const audio = await dictationHistoryApi.audio(item.id);
      if (!audio) {
        toast.error("This recording is no longer saved.");
        return;
      }
      const url = URL.createObjectURL(
        new Blob([audio.bytes as Uint8Array<ArrayBuffer>], { type: audio.mimeType }),
      );
      const element = new Audio(url);
      audioRef.current = { element, url };
      element.onended = () => {
        if (audioRef.current?.element === element) stopPlayback();
      };
      setPlayingId(item.id);
      await element.play();
    } catch {
      stopPlayback();
      toast.error("Aiden couldn’t play the recording.");
    }
  };

  const star = (item: DictationHistoryItem, starred: boolean) =>
    withBusy(item.id, async () => {
      try {
        await dictationHistoryApi.star(item.id, starred);
      } catch {
        toast.error("Aiden couldn’t update the dictation.");
      }
    });

  const remove = (item: DictationHistoryItem) =>
    withBusy(item.id, async () => {
      if (playingId === item.id) stopPlayback();
      try {
        await dictationHistoryApi.remove(item.id);
      } catch {
        toast.error("Aiden couldn’t delete the dictation.");
      }
    });

  const clearAll = async () => {
    setClearing(true);
    stopPlayback();
    try {
      await dictationHistoryApi.clear();
      setConfirmClear(false);
    } catch {
      toast.error("Aiden couldn’t clear dictation history.");
    } finally {
      setClearing(false);
    }
  };

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={onOpenChange}
        title="Dictation history"
        description="Saved only on this device. Retry transcribes a recording again with your current voice settings and copies the text."
        size="large"
        confirmHidden
      >
        {items && items.length > 0 ? (
          <div className="mb-1 flex items-center justify-between gap-3 pl-3">
            <Text variant="small" color="secondary">
              {dictationHistorySummary(items)}
            </Text>
            <Button variant="transparent" size="small" onClick={() => setConfirmClear(true)}>
              Clear all…
            </Button>
          </div>
        ) : null}
        <DictationHistoryList
          items={items}
          busyIds={busyIds}
          playingId={playingId}
          modelName={modelName}
          onCopy={(item) => void copy(item)}
          onRetry={(item) => void retry(item)}
          onPlay={(item) => void play(item)}
          onStar={(item, starred) => void star(item, starred)}
          onDelete={(item) => void remove(item)}
        />
      </Dialog>
      <AlertDialog
        open={confirmClear}
        onOpenChange={setConfirmClear}
        title="Clear dictation history?"
        description="Every saved dictation and recording on this device is deleted, starred ones included."
        confirmLabel="Clear all"
        confirmVariant="destructive"
        busy={clearing}
        keepOpenOnConfirm
        onConfirm={clearAll}
      />
    </>
  );
}

export interface DictationHistoryControlsProps {
  retention: DictationHistoryRetention;
  audio: DictationHistoryAudioPolicy;
  saving: boolean;
  onRetentionChange: (value: DictationHistoryRetention) => void;
  onAudioChange: (value: DictationHistoryAudioPolicy) => void;
  onOpenHistory: () => void;
}

/** The History group's rows. Pure, so it renders in tests without IPC. */
export function DictationHistoryControls({
  retention,
  audio,
  saving,
  onRetentionChange,
  onAudioChange,
  onOpenHistory,
}: DictationHistoryControlsProps) {
  const off = retention === "off";
  return (
    <FieldSet title="History">
      <Field
        label="Keep dictations"
        description={
          off
            ? "New dictations aren’t saved."
            : "Saved only on this device. Starred dictations stay until you delete them."
        }
      >
        <Select
          value={retention}
          onValueChange={(value) => {
            if (!saving && isDictationHistoryRetention(value)) onRetentionChange(value);
          }}
        >
          <SelectTrigger
            size="small"
            className="w-44 max-w-full"
            aria-label="Keep dictations"
            aria-busy={saving}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {DICTATION_HISTORY_RETENTIONS.map((value) => (
              <SelectItem key={value} value={value}>
                {RETENTION_LABEL[value]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {off ? null : (
        <>
          <Field
            label="Keep recordings"
            hint={
              <InfoHint topic="keeping recordings">
                Failed only keeps the audio of failed dictations so you can retry them. All keeps
                every recording, up to 1 GB.
              </InfoHint>
            }
            description="Choose which dictation recordings are kept on this device."
          >
            <Select
              value={audio}
              onValueChange={(value) => {
                if (!saving && isDictationHistoryAudioPolicy(value)) onAudioChange(value);
              }}
            >
              <SelectTrigger
                size="small"
                className="w-44 max-w-full"
                aria-label="Keep recordings"
                aria-busy={saving}
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {DICTATION_HISTORY_AUDIO_POLICIES.map((value) => (
                  <SelectItem key={value} value={value}>
                    {AUDIO_LABEL[value]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field
            label="Dictation history"
            description="Copy, retry, play, star or delete recent dictations."
          >
            <div className="flex justify-end max-[540px]:justify-start">
              <Button size="small" variant="filled" onClick={onOpenHistory}>
                Open
              </Button>
            </div>
          </Field>
        </>
      )}
    </FieldSet>
  );
}

export function DictationHistorySettings() {
  const qc = useQueryClient();
  const settings = useSettings();
  const policy = resolveDictationHistoryPolicy(settings.data ?? {});
  const [saving, setSaving] = React.useState(false);
  const [open, setOpen] = React.useState(false);
  const [confirmOff, setConfirmOff] = React.useState(false);

  const patch = async (next: {
    dictationHistoryRetention?: DictationHistoryRetention;
    dictationHistoryAudio?: DictationHistoryAudioPolicy;
  }) => {
    setSaving(true);
    try {
      await settingsApi.set(next);
      await qc.invalidateQueries({ queryKey: queryKeys.settings });
    } catch {
      toast.error("Aiden couldn’t change dictation history settings.");
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <DictationHistoryControls
        retention={policy.retention}
        audio={policy.audio}
        saving={saving}
        onRetentionChange={(value) => {
          // Off deletes everything saved, so it asks first.
          if (value === "off") setConfirmOff(true);
          else void patch({ dictationHistoryRetention: value });
        }}
        onAudioChange={(value) => void patch({ dictationHistoryAudio: value })}
        onOpenHistory={() => setOpen(true)}
      />
      <DictationHistorySheet open={open} onOpenChange={setOpen} />
      <AlertDialog
        open={confirmOff}
        onOpenChange={setConfirmOff}
        title="Turn off dictation history?"
        description="Every saved dictation and recording on this device is deleted, starred ones included, and new dictations aren’t saved."
        confirmLabel="Turn off and delete"
        confirmVariant="destructive"
        busy={saving}
        onConfirm={() => patch({ dictationHistoryRetention: "off" })}
      />
    </>
  );
}
