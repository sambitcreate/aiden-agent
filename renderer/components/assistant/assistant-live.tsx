import * as React from "react";
import "../gemini-live/gemini-live.css";
import {
  AppWindow,
  Check,
  ChevronRight,
  CircleAlert,
  Info,
  Mic,
  Monitor,
  MousePointer2,
  Radio,
  Settings2,
  Square,
} from "lucide-react";
import {
  Badge,
  Button,
  Callout,
  Dialog,
  HoverCard,
  HoverCardContent,
  HoverCardTrigger,
  Label,
  RadioGroup,
  RadioGroupItem,
  Text,
} from "../ui";
import { AidenLiveMark, type AidenLiveMarkState } from "./aiden-live-mark";
import type { AssistantLiveCaption, AssistantLiveController } from "./use-assistant-live";
import { settingsPathLabel } from "../../lib/settings-section";

const STATE_LABEL: Record<AssistantLiveController["state"], string> = {
  idle: "Ready",
  connecting: "Connecting…",
  open: "Live",
  resuming: "Resuming…",
  closing: "Stopping…",
  closed: "Stopped",
  failed: "Unavailable",
  disconnected: "Disconnected",
};

export function assistantLiveTranscriptFollowsLatest(
  scrollHeight: number,
  scrollTop: number,
  clientHeight: number,
): boolean {
  return scrollHeight - scrollTop - clientHeight <= 24;
}

export function assistantLiveMarkState(live: AssistantLiveController): AidenLiveMarkState {
  if (!live.available && !live.setupComplete) return "unavailable";
  if (live.error || ["failed", "disconnected"].includes(live.state)) return "error";
  if (live.state === "closing") return "ready";
  if (live.busy || ["connecting", "resuming", "closing"].includes(live.state)) return "connecting";
  if (!live.active) return "ready";
  if (live.computerUseActing) return "acting";
  const latest = live.captions[live.captions.length - 1];
  if (latest?.direction === "output" && !latest.sealed) return "speaking";
  if (latest?.direction === "input" && latest.final) return "thinking";
  return "listening";
}

function ReadinessRow({
  icon,
  title,
  detail,
  ready,
  busy = false,
  action,
  onAction,
  trailing,
}: {
  icon: React.ReactNode;
  title: string;
  detail: string;
  ready: boolean;
  busy?: boolean;
  action: string;
  onAction(): void;
  /** Extra controls shown beside the ready mark once the row is ready. */
  trailing?: React.ReactNode;
}): React.ReactElement {
  return (
    <div className="gemini-live-readiness-row">
      <span className="gemini-live-readiness-icon" aria-hidden="true">
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <Text variant="strong" className="block">
          {title}
        </Text>
        <Text variant="small" color="secondary" className="mt-0.5 block">
          {detail}
        </Text>
      </span>
      {ready ? (
        <span className="gemini-live-ready-mark" aria-label="Ready">
          <Check className="size-3.5" aria-hidden="true" />
        </span>
      ) : (
        <Button size="small" variant="transparent" onClick={onAction} disabled={busy}>
          {busy ? "Working…" : action}
          <ChevronRight className="size-3.5" aria-hidden="true" />
        </Button>
      )}
      {trailing}
    </div>
  );
}

export function AssistantLiveSetupDialog({
  live,
  onOpenSettings,
  onStart = live.start,
}: {
  live: AssistantLiveController;
  onOpenSettings(section: "providers" | "computerUse" | "scheduledTasks"): void;
  /** Starts the session from Start Live; defaults to `live.start`. */
  onStart?: () => void;
}): React.ReactElement {
  const accessibilityReady = live.computerUsePermissions?.accessibility === true;
  const screenReady = live.computerUsePermissions?.screenRecording === true;
  return (
    <Dialog
      open={live.setupOpen}
      onOpenChange={live.setSetupOpen}
      title="Set up Aiden Live"
      description="Give Aiden only the access it needs. Nothing is captured until you start a Live session."
      confirmLabel={live.busy ? "Starting…" : "Start Live"}
      confirmDisabled={
        !live.setupComplete || live.busy || live.screenBusy || Boolean(live.startBlockedReason)
      }
      cancelLabel={live.busy ? "Stop" : "Not now"}
      allowCancelWhileBusy
      busy={live.busy}
      onConfirm={onStart}
    >
      <div className="gemini-live-setup-hero">
        <AidenLiveMark state={live.setupComplete ? "ready" : "connecting"} />
        <div>
          <div className="flex flex-wrap items-center gap-2">
            <Text as="p" variant="strong">
              Aiden, ready to listen and act
            </Text>
            <Badge color="blue">Beta</Badge>
          </div>
          <Text as="p" variant="small" color="secondary" className="mt-0.5">
            {live.computerUseOffered || live.screenShareAvailable
              ? "Voice, screen context, and accessibility actions stay visible and stoppable."
              : "Voice, chats, and actions inside Aiden stay visible and stoppable."}
          </Text>
        </div>
      </div>
      {live.error ? (
        <Callout color="red" role="alert" className="text-small">
          {live.error}
        </Callout>
      ) : null}
      <div className="gemini-live-readiness-list">
        <ReadinessRow
          icon={<Radio className="size-4" />}
          title="Google Live model"
          detail={live.availabilityDetail}
          ready={live.available}
          action="Connect"
          onAction={() => onOpenSettings("providers")}
        />
        <ReadinessRow
          icon={<Mic className="size-4" />}
          title="Microphone"
          detail={`${live.microphonePermissionDetail} Choose input and output devices in ${settingsPathLabel("geminiLive")}.`}
          ready={live.microphonePermission === "granted"}
          action="Allow"
          onAction={() => void live.requestMicrophonePermission()}
        />
        {live.screenShareAvailable ? (
          <ReadinessRow
            icon={<Monitor className="size-4" />}
            title="Screen share"
            detail={
              live.screenSourceLabel
                ? `Ready to share ${live.screenSourceLabel} — one frame a second, only while Live runs.`
                : "Optional. Share one screen or window so Aiden can see what you see."
            }
            ready={Boolean(live.screenSourceLabel)}
            busy={live.screenBusy || live.busy}
            action="Choose…"
            onAction={() => void live.chooseScreenSource()}
            trailing={
              live.screenSourceLabel ? (
                <span className="flex items-center gap-1">
                  <Button
                    size="small"
                    variant="transparent"
                    onClick={() => void live.chooseScreenSource()}
                    disabled={live.screenBusy || live.busy}
                  >
                    Change
                  </Button>
                  <Button
                    size="small"
                    variant="transparent"
                    onClick={live.releaseScreen}
                    disabled={live.busy}
                  >
                    Remove
                  </Button>
                </span>
              ) : null
            }
          />
        ) : null}
        {live.screenError ? (
          <Callout color="red" role="alert" className="text-small">
            {live.screenError}
          </Callout>
        ) : null}
        {live.computerUseOffered ? (
          <ReadinessRow
            icon={<MousePointer2 className="size-4" />}
            title="Screen and Accessibility"
            detail={
              accessibilityReady && screenReady && live.computerUseEnabled
                ? "Aiden can inspect the screen and propose one action at a time."
                : `Optional, to let Aiden use other apps. ${live.computerUseDetail}`
            }
            ready={live.computerUseReady && live.computerUseEnabled}
            busy={live.computerUseBusy}
            action="Allow"
            onAction={() => void live.prepareComputerUse()}
          />
        ) : null}
        <ReadinessRow
          icon={<Settings2 className="size-4" />}
          title="Scheduled tasks"
          detail="Ask Live to create recurring or one-time tasks in Aiden."
          ready
          action="Review"
          onAction={() => onOpenSettings("scheduledTasks")}
        />
      </div>
      {live.computerUseError ? (
        <Callout color="red" role="alert" className="p-0">
          <Button
            variant="transparent"
            className="h-auto w-full justify-between gap-2 px-3 py-2 text-left text-small text-status-red hover:bg-transparent"
            onClick={() => onOpenSettings("computerUse")}
          >
            <CircleAlert className="size-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 flex-1 whitespace-normal">{live.computerUseError}</span>
            <ChevronRight className="size-4 shrink-0" aria-hidden="true" />
          </Button>
        </Callout>
      ) : null}
      <div className="flex justify-end">
        <HoverCard openDelay={250} closeDelay={100}>
          <HoverCardTrigger asChild>
            <Button
              iconOnly
              size="small"
              variant="transparent"
              className="text-tertiary"
              aria-label="About Aiden Live privacy"
            >
              <Info className="size-3.5" aria-hidden="true" />
            </Button>
          </HoverCardTrigger>
          <HoverCardContent align="end" className="w-80">
            <Text as="p" variant="small-strong">
              Live session privacy
            </Text>
            <Text as="p" variant="small" color="secondary" className="mt-1">
              {live.computerUseReady && live.computerUseEnabled
                ? "Starting Live enables screen actions without per-action prompts until you stop. "
                : null}
              Audio and captions remain in memory for this Live session and are not added to chat
              history.
            </Text>
          </HoverCardContent>
        </HoverCard>
      </div>
      <LiveScreenSourcePicker live={live} />
    </Dialog>
  );
}

/**
 * Aiden's own screen picker for Linux under X11, where the desktop offers no
 * picker of its own. Selection shows with the radio and a background fill.
 */
export function LiveScreenSourcePicker({
  live,
}: {
  live: Pick<AssistantLiveController, "screenSourceChoices" | "pickScreenSource">;
}): React.ReactElement | null {
  const choices = live.screenSourceChoices;
  const [selected, setSelected] = React.useState<string | null>(null);
  React.useEffect(() => {
    setSelected(choices?.[0]?.id ?? null);
  }, [choices]);
  if (!choices) return null;
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) live.pickScreenSource(null);
      }}
      title="Choose what to share"
      description="Aiden sees one frame a second, only while Live runs."
      size="large"
      confirmLabel="Share"
      confirmDisabled={!selected}
      cancelLabel="Cancel"
      onConfirm={() => live.pickScreenSource(selected)}
    >
      <RadioGroup
        value={selected ?? ""}
        onValueChange={setSelected}
        aria-label="Screens and windows"
        className="grid grid-cols-2 gap-2"
      >
        {choices.map((source) => (
          <Label
            key={source.id}
            className="flex-col items-stretch gap-2 rounded-control bg-well p-2 transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover has-[[data-state=checked]]:bg-list-selection motion-reduce:transition-none"
          >
            <span className="block aspect-[16/10] overflow-hidden rounded-control bg-control">
              {source.thumbnail ? (
                <img
                  src={source.thumbnail}
                  alt=""
                  className="size-full object-contain"
                  draggable={false}
                />
              ) : (
                <span
                  className="grid size-full place-items-center text-tertiary"
                  aria-hidden="true"
                >
                  {source.kind === "screen" ? (
                    <Monitor className="size-6" />
                  ) : (
                    <AppWindow className="size-6" />
                  )}
                </span>
              )}
            </span>
            <span className="flex min-w-0 items-center gap-2">
              <RadioGroupItem value={source.id} className="shrink-0" />
              <span className="min-w-0">
                <Text variant="regular" truncate className="block">
                  {source.name}
                </Text>
                <Text variant="small" color="secondary" className="block">
                  {source.kind === "screen" ? "Screen" : "Window"}
                </Text>
              </span>
            </span>
          </Label>
        ))}
      </RadioGroup>
    </Dialog>
  );
}

function Transcript({ captions }: { captions: readonly AssistantLiveCaption[] }) {
  const viewportRef = React.useRef<HTMLDivElement>(null);
  const followLatest = React.useRef(true);
  const latestText = captions[captions.length - 1]?.text ?? "";
  React.useEffect(() => {
    const viewport = viewportRef.current;
    if (viewport && followLatest.current) viewport.scrollTop = viewport.scrollHeight;
  }, [captions.length, latestText]);
  return (
    <div
      ref={viewportRef}
      className="gemini-live-hud-transcript"
      aria-label="Live captions"
      role="log"
      data-live-content="chat"
      aria-live="polite"
      aria-relevant="additions text"
      onScroll={(event) => {
        const viewport = event.currentTarget;
        followLatest.current = assistantLiveTranscriptFollowsLatest(
          viewport.scrollHeight,
          viewport.scrollTop,
          viewport.clientHeight,
        );
      }}
    >
      {captions.length === 0 ? (
        <p className="text-secondary">Start speaking when you’re ready.</p>
      ) : (
        captions.slice(-4).map((turn) => (
          <p key={turn.id}>
            <span>{turn.direction === "input" ? "You" : "Aiden"}</span> {turn.text}
          </p>
        ))
      )}
    </div>
  );
}

export function AssistantLiveHud({
  live,
  markState,
}: {
  live: AssistantLiveController;
  markState: AidenLiveMarkState;
}): React.ReactElement {
  return (
    <section className="gemini-live-hud" aria-label="Aiden Live conversation">
      <div className="gemini-live-hud-header">
        <AidenLiveMark state={markState} level={live.microphoneLevel} />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Text as="p" variant="strong" role="status" aria-live="polite">
              {STATE_LABEL[live.state]}
            </Text>
            {live.screenActive ? (
              <Badge color="blue">
                <Monitor className="size-3" aria-hidden="true" />
                Sharing {live.screenSourceLabel ?? "screen"}
              </Badge>
            ) : null}
          </div>
          <Text
            as="p"
            variant="small"
            color="tertiary"
            truncate
            title={live.model ?? "Google Gemini"}
          >
            Google Gemini{live.model ? ` · ${live.model}` : ""}
          </Text>
        </div>
        <Button
          variant="filled"
          size="small"
          iconOnly
          aria-label="Stop Live"
          title="Stop Live"
          onClick={() => void live.stop()}
          disabled={live.busy}
        >
          <Square className="size-3.5 fill-current" aria-hidden="true" />
        </Button>
      </div>
      <Transcript captions={live.captions} />
      {live.error ? (
        <Callout color="red" role="alert" className="text-small">
          {live.error}
        </Callout>
      ) : null}
    </section>
  );
}
