// Global dictation shortcut, Accessibility paste permission, and capture
// options. Shown for every voice provider — paste needs Accessibility even
// when transcription is hosted.

import * as React from "react";
import { useNavigate } from "@tanstack/react-router";
import { settingsLocation } from "../../lib/settings-section";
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
import { useSettings, useShortcuts } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { prettyAccelerator } from "../../shared/keybindings";
import { installAccessibilityRefresh } from "../../lib/accessibility-refresh";
import {
  checkAccessibilityPermission,
  requestAccessibilityPermission,
  type AccessibilityPermissionState,
} from "../../lib/accessibility-permission-core";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { DictationLinuxPasteSettings } from "./dictation-linux-paste-settings";
import { SettingsSaveBanner } from "./settings-save-banner";
import {
  DICTATION_ACTIVATION_MODES,
  isDictationActivationMode,
  resolveDictationActivationMode,
  type DictationActivationMode,
} from "../../shared/dictation-preferences";

const ACTIVATION_LABEL: Record<DictationActivationMode, string> = {
  hold: "Hold to dictate",
  hybrid: "Tap or hold",
  toggle: "Press to toggle",
};

const ACTIVATION_DESCRIPTION: Record<DictationActivationMode, string> = {
  hold: "Hold the shortcut while speaking; release it to transcribe.",
  hybrid: "Tap to start and tap again to stop, or hold while speaking and release to transcribe.",
  toggle: "Press once to start; press again to stop and transcribe.",
};

async function openAccessibilitySettings(): Promise<void> {
  try {
    await window.aidenAPI.accessibility.openSettings();
  } catch {
    toast.error(
      "Aiden couldn’t open Accessibility Settings. Open Privacy & Security → Accessibility manually.",
    );
  }
}

function AccessibilityAccess() {
  const [permission, setPermission] = React.useState<AccessibilityPermissionState>({
    status: "checking",
  });
  const [requesting, setRequesting] = React.useState(false);
  const permissionRevision = React.useRef(0);
  const requestingRef = React.useRef(false);

  const refresh = React.useCallback(async (showChecking = false) => {
    if (requestingRef.current) return;
    const revision = ++permissionRevision.current;
    if (showChecking) setPermission({ status: "checking" });
    const next = await checkAccessibilityPermission(window.aidenAPI.accessibility.isTrusted);
    if (revision === permissionRevision.current) setPermission(next);
  }, []);

  React.useEffect(() => {
    void refresh(true);
    return installAccessibilityRefresh(() => void refresh());
  }, [refresh]);

  const grant = async () => {
    requestingRef.current = true;
    const revision = ++permissionRevision.current;
    setRequesting(true);
    const next = await requestAccessibilityPermission(window.aidenAPI.accessibility.request);
    if (revision === permissionRevision.current) setPermission(next);
    requestingRef.current = false;
    setRequesting(false);
    if (next.status === "needed") {
      toast.info(
        "Enable Aiden Agent in System Settings → Privacy & Security → Accessibility, then come back.",
      );
    }
  };

  if (permission.status === "checking") {
    return (
      <Field
        label="Accessibility access"
        description="Checking whether Aiden can paste dictated text into other apps."
      >
        <Badge>Checking…</Badge>
      </Field>
    );
  }

  if (permission.status === "granted") {
    return (
      <Field
        label="Accessibility access"
        description="Lets Aiden paste dictated text into the focused field. Stays local and is not shared with providers."
      >
        <div className="flex items-center gap-2">
          <Badge color="green">Granted</Badge>
          <Button size="small" variant="transparent" onClick={() => void refresh(true)}>
            Check again
          </Button>
        </div>
      </Field>
    );
  }

  return (
    <Field
      label="Accessibility access"
      description="Optional and used only for local paste. Dictation still works without it and keeps the transcript on your clipboard."
      orientation="vertical"
    >
      <Callout
        color={permission.status === "error" ? "red" : "blue"}
        role={permission.status === "error" ? "alert" : undefined}
        aria-live="polite"
        aria-busy={requesting}
      >
        <Text variant="small-strong">
          {permission.status === "error" ? "Accessibility check failed" : "Paste access needed"}
        </Text>
        <Text as="p" variant="small" color="secondary">
          {permission.status === "error"
            ? permission.message
            : "Allow the current Aiden app to paste automatically. Until then, completed transcripts are copied."}
        </Text>
        <div className="mt-3 flex flex-wrap gap-2">
          <Button size="small" variant="filled" onClick={() => void grant()} disabled={requesting}>
            {requesting ? "Checking…" : "Grant access"}
          </Button>
          <Button
            size="small"
            onClick={() => void openAccessibilitySettings()}
            disabled={requesting}
          >
            Open System Settings
          </Button>
          <Button
            size="small"
            variant="transparent"
            onClick={() => void refresh(true)}
            disabled={requesting}
          >
            Check again
          </Button>
        </div>
      </Callout>
    </Field>
  );
}

function DictationHotkey() {
  const navigate = useNavigate();
  const capabilities = useAppCapabilities();
  const shortcuts = useShortcuts();

  if (shortcuts.isError) {
    return (
      <Field label="Dictation hotkey" description="The saved shortcut could not be read.">
        <div className="flex flex-wrap items-center justify-end gap-2">
          <Badge color="red">Unavailable</Badge>
          <Button size="small" onClick={() => void shortcuts.refetch()}>
            Retry
          </Button>
          <Button
            size="small"
            variant="filled"
            onClick={() => void navigate({ ...settingsLocation("shortcut"), replace: true })}
          >
            Manage shortcuts
          </Button>
        </div>
      </Field>
    );
  }

  if (shortcuts.isLoading || !shortcuts.data) {
    return (
      <Field label="Dictation hotkey" description="Checking the saved global shortcut.">
        <Badge>Checking…</Badge>
      </Field>
    );
  }

  const binding = shortcuts.data?.effective["dictation.toggle"] ?? null;
  const runtime = shortcuts.data?.global.find((item) => item.commandId === "dictation.toggle");

  return (
    <Field
      label="Dictation hotkey"
      description={
        capabilities.accessibilityPaste
          ? "Press it from anywhere to dictate into the focused text field. When nothing editable is focused, the transcript is copied to the clipboard."
          : "Press it from anywhere to dictate. The completed transcript is copied to the clipboard."
      }
    >
      <div className="flex flex-wrap items-center justify-end gap-2">
        <Badge
          color={
            runtime?.state === "active"
              ? "green"
              : runtime?.state === "unavailable"
                ? "red"
                : undefined
          }
        >
          {runtime?.state === "active"
            ? "Active"
            : runtime?.state === "unavailable"
              ? "Unavailable"
              : "Off"}
        </Badge>
        <Text variant="small-strong">
          {capabilities.dictationHoldTrigger ?? prettyAccelerator(binding)}
        </Text>
        <Button
          size="small"
          variant="filled"
          onClick={() => void navigate({ ...settingsLocation("shortcut"), replace: true })}
        >
          Manage shortcuts
        </Button>
      </div>
    </Field>
  );
}

export function DictationShortcutSettings() {
  const capabilities = useAppCapabilities();
  const settings = useSettings();
  const { saving, error, canRetry, save, retry, dismiss } = useSettingsSave();
  const canChooseHold = capabilities.dictationHoldToTalk || capabilities.dictationHoldSetup;
  const setupOnly = capabilities.dictationHoldSetup && !capabilities.dictationHoldToTalk;
  const activationMode: DictationActivationMode = resolveDictationActivationMode(
    settings.data ?? {},
    capabilities.dictationHoldToTalk,
  );
  const silenceStop = settings.data?.dictationSilenceStop === true;
  const cleanup = settings.data?.dictationCleanup === true;
  const sounds = settings.data?.dictationSounds === true;

  const patch = (next: {
    dictationActivationMode?: DictationActivationMode;
    dictationSilenceStop?: boolean;
    dictationCleanup?: boolean;
    dictationSounds?: boolean;
  }) => {
    const failure =
      next.dictationActivationMode !== undefined
        ? "Aiden couldn’t change the dictation shortcut behavior. Your desktop may not support hold shortcuts or the request was cancelled."
        : next.dictationSilenceStop !== undefined
          ? "Couldn’t change Stop after silence."
          : next.dictationCleanup !== undefined
            ? "Couldn’t change transcript cleanup."
            : "Couldn’t change dictation sounds.";
    void save(next, failure);
  };

  const captureSummary = `Silence stop ${silenceStop ? "on" : "off"} · Sounds ${sounds ? "on" : "off"}`;

  return (
    <>
      <SettingsSaveBanner
        error={error}
        onRetry={canRetry ? retry : undefined}
        onDismiss={dismiss}
        retrying={saving}
      />
      <FieldSet title="Dictation shortcut">
        <DictationHotkey />
        {capabilities.accessibilityPaste ? (
          <AccessibilityAccess />
        ) : capabilities.linuxPaste ? (
          <DictationLinuxPasteSettings />
        ) : (
          <div className="px-4 py-3">
            <Callout color="blue">
              <Text variant="small">
                Completed transcripts are copied to the clipboard so you can paste them into any
                app.
              </Text>
            </Callout>
          </div>
        )}
        {canChooseHold ? (
          <Field
            label="Shortcut behavior"
            description={[
              ACTIVATION_DESCRIPTION[activationMode],
              setupOnly
                ? "Choose Hold to dictate to let your desktop assign a hold shortcut for this session."
                : null,
            ]
              .filter(Boolean)
              .join(" ")}
          >
            <Select
              value={activationMode}
              onValueChange={(value) => {
                // Not `disabled`: the trigger gets focus back as the list closes, and a
                // disabled trigger would drop it to the page while this saves. The shared
                // FIFO queue keeps the newest choice instead of dropping it.
                if (isDictationActivationMode(value)) {
                  patch({ dictationActivationMode: value });
                }
              }}
            >
              <SelectTrigger
                size="small"
                className="w-44 max-w-full"
                aria-label="Dictation shortcut behavior"
                aria-busy={saving}
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {DICTATION_ACTIVATION_MODES.map((mode) => (
                  <SelectItem key={mode} value={mode}>
                    {ACTIVATION_LABEL[mode]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        ) : (
          <Field
            label="Shortcut behavior"
            description="Press the global dictation shortcut once to start and again to stop."
          >
            <Text
              as="p"
              variant="small"
              color="secondary"
              className="text-right @max-[540px]:text-left"
            >
              {ACTIVATION_LABEL.toggle}
            </Text>
          </Field>
        )}
        <Field
          label="Clean up transcript"
          hint={
            <InfoHint topic="transcript cleanup">
              Polishes punctuation and filler words before pasting. Original words stay if cleanup
              fails.
            </InfoHint>
          }
          description="Sends the transcript to your chat model first to polish punctuation and filler words."
        >
          <Switch
            aria-label="Clean up transcript"
            checked={cleanup}
            onCheckedChange={(value) => void patch({ dictationCleanup: value })}
          />
        </Field>
      </FieldSet>
      <SettingsDisclosure title="Capture options" summary={captureSummary}>
        <Field
          label="Stop after silence"
          description={
            capabilities.dictationHoldToTalk
              ? "Applies to every shortcut behavior. Release or press the shortcut again to stop manually."
              : "Press the shortcut again to stop manually."
          }
        >
          <Switch
            aria-label="Stop after silence"
            checked={silenceStop}
            onCheckedChange={(value) => void patch({ dictationSilenceStop: value })}
          />
        </Field>
        <Field
          label="Play sounds"
          description="Short start, stop, and done cues from the dictation pill. Off by default."
        >
          <Switch
            aria-label="Play sounds"
            checked={sounds}
            onCheckedChange={(value) => void patch({ dictationSounds: value })}
          />
        </Field>
      </SettingsDisclosure>
    </>
  );
}
