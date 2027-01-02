// Settings → Voice & Speech → Text to Speech: setup, voice and delivery, and
// privacy and storage. Credential values never round-trip: the dedicated
// key field is cleared after submission and only readiness crosses IPC.

import * as React from "react";
import {
  Button,
  Callout,
  Field,
  FieldSet,
  Input,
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
import { useSettingsDirtyState } from "./settings-page";
import { SettingsSaveBanner } from "./settings-save-banner";
import { ttsApi } from "../../lib/ipc-tts";
import { useReadAloud } from "../../lib/tts-client";
import {
  useSettingsSaveQueue,
  type SettingsSaveBannerController,
} from "../../lib/use-settings-save";
import {
  TTS_MODEL_IDS,
  TTS_LIMITS,
  type TtsDeliveryPreset,
  type TtsModelId,
  type TtsSettingsV1,
} from "../../shared/tts";

import { BotPageSkeleton } from "../../main/bots/bot-page-shell";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";
interface TtsSettingsSnapshot {
  settings: TtsSettingsV1;
  settingsRevision: string;
  credentialReady: boolean;
  credentialSourceLabel: string;
}

const MODEL_LABELS: Record<TtsModelId, string> = {
  "gemini-3.8-flash-tts": "Gemini 3.8 Flash TTS",
  "gemini-3.8-flash-lite-tts": "Gemini 3.8 Flash-Lite TTS",
};

const DEFAULT_VOICE = "__default__";

const PRESET_LABELS: Record<TtsDeliveryPreset, string> = {
  neutral: "Neutral",
  conversational: "Conversational",
  calm: "Calm",
};

export function TtsSettings() {
  const { platform } = useAppCapabilities();
  const [snapshot, setSnapshot] = React.useState<TtsSettingsSnapshot | null>(null);
  const [voices, setVoices] = React.useState<Array<{ providerVoiceId: string; name: string }>>([]);
  const [dedicatedKey, setDedicatedKey] = React.useState("");
  const saveQueue = useSettingsSaveQueue();
  const confirmedRef = React.useRef<TtsSettingsSnapshot | null>(null);
  const [loadError, setLoadError] = React.useState(false);
  const [deliveryNote, setDeliveryNote] = React.useState("");
  const { state: previewState, controller: previewController } = useReadAloud(undefined);
  const previewActive = previewState.busy || previewState.playing || previewState.paused;
  const dedicatedKeyDirty =
    snapshot?.settings.credentialSource === "dedicated" && dedicatedKey.trim() !== "";
  const deliveryNoteDirty = snapshot !== null && deliveryNote !== snapshot.settings.delivery.note;
  useSettingsDirtyState(dedicatedKeyDirty || deliveryNoteDirty);

  const refresh = React.useCallback(async () => {
    try {
      const status = await ttsApi.status();
      setLoadError(false);
      const next: TtsSettingsSnapshot = {
        settings: status.settings,
        settingsRevision: status.settingsRevision,
        credentialReady: status.credentialReady,
        credentialSourceLabel: status.credentialSourceLabel,
      };
      confirmedRef.current = next;
      setSnapshot(next);
    } catch {
      setLoadError(true);
    }
  }, []);

  React.useEffect(() => {
    setDeliveryNote(snapshot?.settings.delivery.note ?? "");
  }, [snapshot?.settings.delivery.note]);

  React.useEffect(() => {
    void refresh();
  }, [refresh]);

  React.useEffect(() => {
    void ttsApi
      .starterVoices()
      .then((list) => setVoices(list))
      .catch(() => setVoices([]));
  }, []);

  const patch = React.useCallback(
    (update: Partial<TtsSettingsV1> & object) => {
      if (!confirmedRef.current) return;
      const keys = Object.keys(update) as Array<keyof TtsSettingsV1>;
      void saveQueue.enqueue({
        key: keys.length > 0 ? keys : "tts",
        failure: "Could not save Text to Speech settings.",
        optimistic: () => {
          setSnapshot((existing) =>
            existing
              ? {
                  ...existing,
                  settings: { ...existing.settings, ...update },
                }
              : existing,
          );
        },
        write: async () => {
          const revision = confirmedRef.current?.settingsRevision ?? "";
          const next = await ttsApi.updateSettings(revision, update);
          if (confirmedRef.current) {
            confirmedRef.current = {
              ...confirmedRef.current,
              settings: next.settings,
              settingsRevision: next.settingsRevision,
            };
          }
          return next;
        },
        onSuccess: async (next) => {
          setSnapshot((existing) =>
            existing
              ? {
                  ...existing,
                  settings: {
                    ...existing.settings,
                    ...Object.fromEntries(keys.map((key) => [key, next.settings[key]])),
                  },
                  settingsRevision: next.settingsRevision,
                }
              : existing,
          );
          if (keys.includes("credentialSource")) {
            await refresh();
          }
        },
        onRollback: (currentKeys) => {
          const confirmed = confirmedRef.current;
          if (!confirmed) return;
          setSnapshot((existing) => {
            if (!existing) return existing;
            const restored = { ...existing.settings } as Record<string, unknown>;
            for (const key of currentKeys) {
              restored[key] = (confirmed.settings as unknown as Record<string, unknown>)[key];
            }
            return {
              ...existing,
              settings: restored as unknown as TtsSettingsV1,
              settingsRevision: confirmed.settingsRevision,
            };
          });
        },
      });
    },
    [refresh, saveQueue],
  );

  const saveDedicatedKey = () => {
    const key = dedicatedKey.trim();
    if (!key) return;
    // Security/credential write stays non-optimistic until main confirms.
    void saveQueue.enqueue({
      key: "dedicatedCredential",
      failure: "Could not save that API key.",
      write: () => ttsApi.setDedicatedCredential(key),
      onSuccess: async () => {
        setDedicatedKey("");
        await refresh();
        toast.info("Dedicated Text to Speech key saved.");
      },
    });
  };

  const clearDedicatedKey = () => {
    // Security/credential removal stays non-optimistic until main confirms.
    void saveQueue.enqueue({
      key: "dedicatedCredential",
      failure: "Could not remove the dedicated key.",
      write: () => ttsApi.clearDedicatedCredential(),
      onSuccess: async () => {
        await refresh();
      },
    });
  };

  return (
    <TtsSettingsView
      platform={platform}
      snapshot={snapshot}
      loadError={loadError}
      voices={voices}
      saving={saveQueue.saving}
      saveBanner={saveQueue}
      dedicatedKey={dedicatedKey}
      deliveryNote={deliveryNote}
      previewActive={previewActive}
      previewError={previewState.error}
      onRetry={() => void refresh()}
      onPatch={patch}
      onDedicatedKeyChange={setDedicatedKey}
      onSaveDedicatedKey={saveDedicatedKey}
      onClearDedicatedKey={clearDedicatedKey}
      onPreview={() => void previewController.preview()}
      onStopPreview={() => previewController.stop()}
      onDeliveryNoteChange={setDeliveryNote}
      onClearCache={() =>
        void clearGeneratedAudio({
          stopPreview: () => previewController.stop(),
          clearCache: () => ttsApi.clearCache(),
          notify: (message) => toast.info(message),
        })
      }
    />
  );
}

/** Stop any audible preview before wiping the session cache, then report the outcome. */
export async function clearGeneratedAudio(deps: {
  stopPreview: () => void;
  clearCache: () => Promise<unknown>;
  notify: (message: string) => void;
}): Promise<void> {
  try {
    deps.stopPreview();
    await deps.clearCache();
    deps.notify("Generated audio cleared.");
  } catch {
    deps.notify("Could not clear generated audio.");
  }
}

export interface TtsSettingsViewProps {
  /** This computer's platform, which names it in the copy. */
  platform?: string | null;
  snapshot: TtsSettingsSnapshot | null;
  loadError: boolean;
  voices: ReadonlyArray<{ providerVoiceId: string; name: string }>;
  saving: boolean;
  saveBanner?: SettingsSaveBannerController;
  dedicatedKey: string;
  deliveryNote: string;
  previewActive: boolean;
  previewError: { message: string } | null;
  onRetry: () => void;
  onPatch: (update: Partial<TtsSettingsV1> & object) => void;
  onDedicatedKeyChange: (value: string) => void;
  onSaveDedicatedKey: () => void;
  onClearDedicatedKey: () => void;
  onPreview: () => void;
  onStopPreview: () => void;
  onDeliveryNoteChange: (value: string) => void;
  onClearCache: () => void;
}

/** Stateless Text to Speech settings surface; the container owns IPC and playback. */
export function TtsSettingsView({
  platform,
  snapshot,
  loadError,
  voices,
  saving,
  saveBanner,
  dedicatedKey,
  deliveryNote,
  previewActive,
  previewError,
  onRetry,
  onPatch,
  onDedicatedKeyChange,
  onSaveDedicatedKey,
  onClearDedicatedKey,
  onPreview,
  onStopPreview,
  onDeliveryNoteChange,
  onClearCache,
}: TtsSettingsViewProps) {
  if (!snapshot) {
    if (!loadError) {
      return <BotPageSkeleton label="Loading Text to Speech settings" groups={[3, 2]} />;
    }
    return (
      <Callout
        color="red"
        role="alert"
        className="mb-7 flex-row items-center justify-between gap-3"
      >
        <Text variant="small" color="status-red">
          Text to Speech settings could not be loaded.
        </Text>
        <Button size="small" variant="muted" onClick={onRetry}>
          Try again
        </Button>
      </Callout>
    );
  }

  const settings = snapshot.settings;
  const selectedVoiceLabel = settings.selectedVoice
    ? (voices.find((v) => v.providerVoiceId === settings.selectedVoice?.localVoiceId)?.name ??
      settings.selectedVoice.localVoiceId)
    : "Default (Kore)";
  const hasDeliveryNote = deliveryNote.trim().length > 0;
  const deliverySummary = `${hasDeliveryNote ? "Custom note" : "No note"} · Inline code ${settings.reading.inlineCode ? "on" : "off"} · Code blocks ${settings.reading.fencedCode ? "on" : "off"}`;
  const credentialSourceSummary =
    settings.credentialSource === "saved-google" ? "Saved Google key" : "Dedicated key";
  const disabledOptionsSummary = `${credentialSourceSummary} · ${MODEL_LABELS[settings.model]} · ${selectedVoiceLabel} · ${PRESET_LABELS[settings.delivery.preset]}`;
  const needsCredentialSource = !settings.enabled && !snapshot.credentialReady;

  const apiKeySourceField = (
    <Field
      label="Google API key"
      description="Reuse your saved Google provider key, or save a dedicated key used only for speech."
    >
      <Select
        value={settings.credentialSource}
        onValueChange={(value) =>
          onPatch({ credentialSource: value as "saved-google" | "dedicated" })
        }
      >
        <SelectTrigger size="small" className="w-56 max-w-full" aria-label="Google API key source">
          <SelectValue>
            {settings.credentialSource === "saved-google"
              ? "Use saved Google key"
              : "Dedicated key"}
          </SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="saved-google">Use saved Google key</SelectItem>
          <SelectItem value="dedicated">Dedicated key</SelectItem>
        </SelectContent>
      </Select>
    </Field>
  );

  const dedicatedKeyField =
    settings.credentialSource === "dedicated" ? (
      <Field
        label="Dedicated key"
        description={`Stored encrypted on this ${localComputerNoun(platform)}. The value is never read back into settings.`}
      >
        <div className="flex items-center gap-2">
          <Input
            type="password"
            value={dedicatedKey}
            placeholder="Paste a Google API key"
            onChange={(event) => onDedicatedKeyChange(event.target.value)}
            autoComplete="off"
            aria-label="Dedicated Google API key"
          />
          <Button
            size="small"
            variant="muted"
            disabled={dedicatedKey.trim().length === 0}
            onClick={onSaveDedicatedKey}
          >
            Save key
          </Button>
          <Button size="small" variant="transparent" onClick={onClearDedicatedKey}>
            Remove
          </Button>
        </div>
      </Field>
    ) : null;

  const speechModelField = (
    <Field
      label="Speech model"
      hint={
        <InfoHint topic="speech model">
          Flash is quality-oriented for natural speech. Flash-Lite is faster and lower cost for
          everyday reading.
        </InfoHint>
      }
      description="Choose between higher quality and lower cost."
    >
      <Select
        value={settings.model}
        onValueChange={(value) => onPatch({ model: value as TtsModelId })}
      >
        <SelectTrigger size="small" className="w-56 max-w-full" aria-label="Speech model">
          <SelectValue>{MODEL_LABELS[settings.model]}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          {TTS_MODEL_IDS.map((id) => (
            <SelectItem key={id} value={id}>
              {MODEL_LABELS[id]}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );

  const voiceField = (
    <Field label="Voice" description="Prebuilt Gemini voices. Selecting a voice does not speak.">
      <div className="flex flex-wrap items-center gap-2">
        <Select
          value={settings.selectedVoice?.localVoiceId ?? DEFAULT_VOICE}
          onValueChange={(providerVoiceId) => {
            onPatch({
              selectedVoice:
                providerVoiceId !== DEFAULT_VOICE
                  ? { kind: "prebuilt", localVoiceId: providerVoiceId }
                  : null,
            });
          }}
        >
          <SelectTrigger size="small" className="w-44 max-w-full" aria-label="Read aloud voice">
            <SelectValue>{selectedVoiceLabel}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={DEFAULT_VOICE}>Default (Kore)</SelectItem>
            {voices.map((voice) => (
              <SelectItem key={voice.providerVoiceId} value={voice.providerVoiceId}>
                {voice.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button
          size="small"
          variant="muted"
          disabled={!previewActive && (!settings.enabled || !snapshot.credentialReady)}
          onClick={() => {
            if (previewActive) onStopPreview();
            else onPreview();
          }}
        >
          {previewActive ? "Stop preview" : "Preview sample"}
        </Button>
      </div>
    </Field>
  );

  const deliveryStyleField = (
    <Field
      label="Delivery style"
      description="A short preset applied as the speech style instruction."
    >
      <Select
        value={settings.delivery.preset}
        onValueChange={(value) =>
          onPatch({
            delivery: {
              preset: value as TtsDeliveryPreset,
              note: settings.delivery.note,
            },
          })
        }
      >
        <SelectTrigger size="small" className="w-44 max-w-full" aria-label="Delivery style">
          <SelectValue>{PRESET_LABELS[settings.delivery.preset]}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          {(Object.keys(PRESET_LABELS) as TtsDeliveryPreset[]).map((preset) => (
            <SelectItem key={preset} value={preset}>
              {PRESET_LABELS[preset]}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );

  const deliveryAndCodeFields = (
    <>
      <Field
        label="Optional delivery note"
        description="Up to 240 characters, applied only as a delivery instruction."
      >
        <Input
          value={deliveryNote}
          aria-label="Optional delivery note"
          maxLength={TTS_LIMITS.deliveryNoteMaxChars}
          placeholder="e.g. slightly slower pace"
          onChange={(event) => onDeliveryNoteChange(event.target.value)}
          onBlur={() => {
            if (deliveryNote !== settings.delivery.note) {
              onPatch({
                delivery: {
                  preset: settings.delivery.preset,
                  note: deliveryNote,
                },
              });
            }
          }}
        />
      </Field>
      <Field
        label="Read inline code"
        description="Speak short inline names, commands, and flags literally."
      >
        <Switch
          aria-label="Read inline code"
          checked={settings.reading.inlineCode}
          onCheckedChange={(checked) =>
            onPatch({ reading: { ...settings.reading, inlineCode: checked } })
          }
        />
      </Field>
      <Field
        label="Read fenced code blocks"
        description="Off by default; skipped blocks are announced next to the speaker action."
      >
        <Switch
          aria-label="Read fenced code blocks"
          checked={settings.reading.fencedCode}
          onCheckedChange={(checked) =>
            onPatch({ reading: { ...settings.reading, fencedCode: checked } })
          }
        />
      </Field>
    </>
  );

  return (
    <div aria-busy={saving || saveBanner?.saving || undefined}>
      <SettingsSaveBanner save={saveBanner} />
      <FieldSet title="Setup">
        <Field
          label="Read aloud"
          description="Only the selected response is sent to Google when you press the speaker."
        >
          <Switch
            aria-label="Read aloud"
            checked={settings.enabled}
            onCheckedChange={(checked) => onPatch({ enabled: checked })}
          />
        </Field>
        {settings.enabled || needsCredentialSource ? apiKeySourceField : null}
        {dedicatedKeyField}
        <Field label="Status" description="Credentials stay encrypted; only readiness is shown.">
          <Text color={snapshot.credentialReady ? "secondary" : "tertiary"}>
            {snapshot.credentialReady
              ? `Connected · ${snapshot.credentialSourceLabel}`
              : "Needs setup"}
          </Text>
        </Field>
        {settings.enabled ? speechModelField : null}
      </FieldSet>

      {settings.enabled ? (
        <>
          <FieldSet title="Voice and delivery">
            {voiceField}
            {deliveryStyleField}
          </FieldSet>
          <SettingsDisclosure title="Delivery & code reading" summary={deliverySummary}>
            {deliveryAndCodeFields}
          </SettingsDisclosure>
        </>
      ) : (
        <SettingsDisclosure
          title="Voice and model options"
          summary={disabledOptionsSummary}
          defaultOpen={previewActive}
        >
          {snapshot.credentialReady ? apiKeySourceField : null}
          {speechModelField}
          {voiceField}
          {deliveryStyleField}
          {deliveryAndCodeFields}
        </SettingsDisclosure>
      )}

      {previewError ? (
        <div className="mb-7 px-4">
          <Text as="p" variant="small" color="status-red" role="alert">
            {previewError.message}
          </Text>
        </div>
      ) : null}

      <FieldSet title="Privacy and storage">
        <Field
          label="Cloud processing"
          description="Applies to responses from every provider, including local models."
        >
          <Callout color="gray">
            <Text variant="small" color="secondary">
              Read aloud sends the selected response text to Google. This also applies to responses
              generated by local models. Usage may be billed to your Google account.
            </Text>
          </Callout>
        </Field>
        <Field
          label="Audio retention"
          description="Generated speech is kept in a bounded session cache and never enters chats or exports."
        >
          <Button size="small" variant="muted" onClick={onClearCache}>
            Clear generated audio
          </Button>
        </Field>
      </FieldSet>
    </div>
  );
}
