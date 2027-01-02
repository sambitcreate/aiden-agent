import * as React from "react";
import { LiveAudioSettings } from "./live-audio-settings";
import { LiveChatAccessField } from "./live-chat-access-settings";
import { AidenLiveVoiceAndLook } from "./aiden-live-voice-settings";
import { LiveAppControlField } from "./live-app-control-settings";
import { LiveVoiceApprovalField, LiveVoicePhraseList } from "./live-voice-approval-settings";
import { aidenLivePreferences } from "../../shared/aiden-live-settings";
import { useNavigate } from "@tanstack/react-router";
import { settingsLocation } from "../../lib/settings-section";
import { CheckCircle2, Clock3, Mic, MousePointer2, Server, TriangleAlert } from "lucide-react";
import { assistantLiveApi } from "../../lib/ipc-bots";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { useSettings, useShortcuts } from "../../lib/queries";
import { useComputerUseStatus } from "../../lib/queries-settings";
import { combineSettingsSaveControllers, useSettingsSave } from "../../lib/use-settings-save";
import type { AppSettings } from "../../lib/types";
import type { AssistantLiveSnapshot } from "../../shared/assistant-live";
import { AidenLiveMark } from "../assistant/aiden-live-mark";
import { Badge, Button, Callout, Field, FieldSet, SettingsDisclosure, Switch, Text } from "../ui";
import { SettingsSaveBanner } from "./settings-save-banner";

function StateBadge({
  ready,
  checking = false,
  unknown = false,
}: {
  ready: boolean;
  checking?: boolean;
  /** The host can't report this state until it's asked, so nothing is known to be wrong. */
  unknown?: boolean;
}) {
  if (checking) return <Badge>Checking…</Badge>;
  if (ready) return <Badge color="green">Ready</Badge>;
  if (unknown) return <Badge>Not checked</Badge>;
  return <Badge color="red">Needs attention</Badge>;
}

type AidenLiveSwitchPatch = Pick<AppSettings, "aidenLiveEnabled" | "aidenLiveButtonVisible">;

/** The on/off switches. "Show Live in the send button" exists only while Live is on. */
export function AidenLiveSwitches({
  enabled,
  buttonVisible,
  disabled = false,
  onChange,
}: {
  enabled: boolean;
  buttonVisible: boolean;
  disabled?: boolean;
  onChange(patch: AidenLiveSwitchPatch): void;
}): React.ReactElement {
  return (
    <FieldSet title="Availability">
      <Field label="Aiden Live" description="Turns voice and on-screen actions on or off.">
        <Switch
          aria-label="Aiden Live"
          checked={enabled}
          disabled={disabled}
          onCheckedChange={(checked) => onChange({ aidenLiveEnabled: checked })}
        />
      </Field>
      {enabled ? (
        <Field
          label="Show Live in the send button"
          description="When the message box is empty, the send button starts Live. The shortcut still works when this is off."
        >
          <Switch
            aria-label="Show Live in the send button"
            checked={buttonVisible}
            disabled={disabled}
            onCheckedChange={(checked) => onChange({ aidenLiveButtonVisible: checked })}
          />
        </Field>
      ) : null}
    </FieldSet>
  );
}

export function AidenLiveSettings(): React.ReactElement {
  const navigate = useNavigate();
  const capabilities = useAppCapabilities();
  const computerUse = useComputerUseStatus();
  const settings = useSettings();
  const shortcuts = useShortcuts();
  const settingsSave = useSettingsSave();
  // Security switches share one non-optimistic controller so the page shows a
  // single alert banner for every failed save.
  const permissionsSave = useSettingsSave({ optimistic: false });
  const pageSave = combineSettingsSaveControllers([settingsSave, permissionsSave]);
  const liveEnabled = settings.data?.aidenLiveEnabled !== false;
  // Main runs scheduled tasks unless the setting is explicitly false.
  const scheduledTasksOn = settings.data?.scheduledTasksEnabled !== false;
  const saveSwitches = (patch: AidenLiveSwitchPatch) => {
    const failure =
      patch.aidenLiveEnabled !== undefined
        ? "Couldn’t change whether Aiden Live is on."
        : "Couldn’t change whether the send button shows Live.";
    void settingsSave.save(patch, failure);
  };
  const [live, setLive] = React.useState<AssistantLiveSnapshot | null>(null);
  const [microphone, setMicrophone] = React.useState<string | null>(null);

  React.useEffect(() => {
    let cancelled = false;
    void Promise.all([
      assistantLiveApi.status().catch(() => null),
      window.aidenAPI.systemPreferences
        .getMediaAccessStatus("microphone")
        .catch(() => "unavailable"),
    ]).then(([snapshot, mic]) => {
      if (!cancelled) {
        setLive(snapshot);
        setMicrophone(mic);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const go = (section: "providers" | "computerUse" | "scheduledTasks" | "shortcut") =>
    void navigate({ ...settingsLocation(section), replace: true });
  const liveReady = capabilities.geminiLive && live?.available === true;
  // Linux has no app microphone permission to read or request.
  const linuxMicrophone = capabilities.platform === "linux";
  const liveChecking = live === null;
  const micChecking = !linuxMicrophone && microphone === null;
  const micReady = linuxMicrophone || microphone === "granted";
  const micUnknown = !linuxMicrophone && microphone === "unknown";
  const readinessChecking = liveChecking || micChecking;
  const requiredChecksReady = liveReady && micReady;
  const readinessNeedsAttention = (!liveChecking && !liveReady) || (!micChecking && !micReady);
  const readinessSummary = readinessChecking
    ? "Checking Google Live model and microphone…"
    : [
        liveReady ? (live?.model ?? "Google Gemini") : "Google Live model needed",
        micReady
          ? "Microphone ready"
          : micUnknown
            ? "Microphone not checked"
            : "Microphone needs attention",
        capabilities.computerUse
          ? computerUse.data?.ready
            ? "Screen access ready"
            : "Screen access optional"
          : null,
      ]
        .filter(Boolean)
        .join(" · ");
  const voiceApprovalsEnabled = aidenLivePreferences(settings.data).voiceApprovals;
  const shortcut = shortcuts.data?.global.find((item) => item.commandId === "assistant.open");
  const requestMicrophone = async () => {
    const granted = await window.aidenAPI.systemPreferences.askForMediaAccess("microphone");
    setMicrophone(granted ? "granted" : "denied");
  };

  return (
    <>
      <Callout className="mb-7">
        <div className="flex items-center gap-3">
          <span className="block size-14 shrink-0">
            <AidenLiveMark state={liveReady ? "ready" : "unavailable"} />
          </span>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <Text variant="strong">Aiden Live</Text>
              <Badge color="blue">Beta</Badge>
            </div>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              {capabilities.computerUse
                ? "Speak naturally and let Aiden act on your screen during Live. Stop Live to end session access."
                : "Speak naturally with Aiden, and let it use your chats and move through Aiden during Live. Stop Live to end session access."}
            </Text>
          </div>
        </div>
      </Callout>

      <SettingsSaveBanner save={pageSave} />

      <AidenLiveSwitches
        enabled={liveEnabled}
        buttonVisible={settings.data?.aidenLiveButtonVisible !== false}
        disabled={settings.isLoading}
        onChange={saveSwitches}
      />

      {liveEnabled ? (
        <>
          <SettingsDisclosure
            title="Live readiness"
            summary={readinessSummary}
            badge={
              <StateBadge
                ready={requiredChecksReady}
                checking={readinessChecking}
                unknown={liveReady && micUnknown}
              />
            }
            defaultOpen={readinessNeedsAttention}
          >
            <Field
              label="Google Live model"
              description={
                live?.reason === "available"
                  ? `Using ${live.model ?? "Google Gemini"}.`
                  : "Connect a Google API key and choose an approved Live model."
              }
            >
              <div className="flex items-center gap-2">
                <StateBadge ready={liveReady} checking={live === null} />
                <Button
                  size="small"
                  variant="filled"
                  aria-label="Manage Google Live model"
                  onClick={() => go("providers")}
                >
                  <Server />
                  Manage
                </Button>
              </div>
            </Field>
            {linuxMicrophone ? (
              <Field
                label="Microphone"
                description="Linux doesn’t ask apps for microphone permission. Used only while a Live session is open."
              >
                <StateBadge ready />
              </Field>
            ) : (
              <Field label="Microphone" description="Used only while a Live session is open.">
                <div className="flex items-center gap-2">
                  <StateBadge
                    ready={microphone === "granted"}
                    checking={microphone === null}
                    unknown={microphone === "unknown"}
                  />
                  <Button size="small" variant="filled" onClick={() => void requestMicrophone()}>
                    <Mic />
                    Allow
                  </Button>
                </div>
              </Field>
            )}
            {capabilities.computerUse ? (
              <Field
                label="Screen and Accessibility"
                description={`Optional, to let Live use other apps. ${computerUse.data?.detail ?? "Checking the signed Computer Use helper."}`}
              >
                <div className="flex items-center gap-2">
                  <StateBadge
                    ready={computerUse.data?.ready === true}
                    checking={computerUse.isLoading}
                  />
                  <Button
                    size="small"
                    variant="filled"
                    aria-label="Manage Screen and Accessibility"
                    onClick={() => go("computerUse")}
                  >
                    <MousePointer2 />
                    Manage
                  </Button>
                </div>
              </Field>
            ) : null}
          </SettingsDisclosure>

          <LiveAudioSettings />
          <AidenLiveVoiceAndLook />

          <FieldSet title="Permissions">
            <LiveChatAccessField saveState={permissionsSave} />
            <LiveVoiceApprovalField saveState={permissionsSave} />
            <LiveAppControlField saveState={permissionsSave} />
          </FieldSet>
          {voiceApprovalsEnabled ? <LiveVoicePhraseList /> : null}

          <FieldSet title="Actions">
            <Field
              label="Scheduled tasks"
              description="Create or review one-time and recurring work through Aiden’s existing scheduled-task interface."
            >
              <div className="flex items-center gap-2">
                <Badge color={scheduledTasksOn ? "green" : undefined}>
                  {scheduledTasksOn ? "On" : "Off"}
                </Badge>
                <Button size="small" variant="filled" onClick={() => go("scheduledTasks")}>
                  <Clock3 />
                  Review
                </Button>
              </div>
            </Field>
            <Field
              label="Global shortcut"
              description="The Aiden shortcut now opens setup, starts Live, or reveals the active Live controls."
            >
              <div className="flex items-center gap-2">
                {shortcut?.state === "active" ? (
                  <CheckCircle2 className="size-4 text-status-green" />
                ) : (
                  <TriangleAlert className="size-4 text-status-warning" />
                )}
                <Badge>{shortcut?.state === "active" ? "Active" : "Not active"}</Badge>
                <Button
                  size="small"
                  variant="filled"
                  aria-label="Manage Global shortcut"
                  onClick={() => go("shortcut")}
                >
                  Manage
                </Button>
              </div>
            </Field>
          </FieldSet>
        </>
      ) : null}
    </>
  );
}
