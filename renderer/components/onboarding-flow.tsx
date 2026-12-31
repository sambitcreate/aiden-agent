import {
  Blocks,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  FolderOpen,
  LoaderCircle,
  Lock,
  Monitor,
  Moon,
  Network,
  ShieldAlert,
  Sun,
} from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import "../main/settings/settings.css";
import * as React from "react";
import {
  markOnboardingCheckPending,
  OnboardingDialogShell,
  settleOnboardingCheck,
} from "./onboarding-gate";
import { ProviderIcon } from "./provider-icon";
import { handleRadioNavigation } from "./settings/radio-navigation";
import { Badge, Button, Input, Text, toast } from "./ui";
import { UsageDataNotice, UsageDataOnboardingRow } from "./usage-data";
import { analyticsApi, profileApi } from "../lib/ipc-settings";
import { appApi, providersApi, settingsApi, workspacesApi } from "../lib/ipc";
import { botsApi } from "../lib/ipc-bots";
import { useAppCapabilities } from "../lib/app-capabilities";
import {
  APPEARANCE_CHANGE_EVENT,
  announceAppearanceIntentFailure,
  applyAppearanceConfig,
  beginAppearanceIntent,
  createNativeAppearanceRevisionTracker,
  readAppearanceIntentRevision,
  readCachedAppearance,
  reconcileNativeThemeChange,
  reconcileRuntimeAppearanceEvent,
  runAppearanceIntent,
  type AppliedAppearance,
} from "../lib/appearance-runtime";
import { useBrowserSurfaceBlocker } from "../lib/link-opener";
import { useOptionalNewChatActions } from "../lib/new-chat-actions";
import {
  clearLegacyOnboardingCompletion,
  markOnboardingComplete,
  shouldShowOnboarding,
} from "../lib/onboarding-state";
import {
  discoveredDefaultModel,
  fieldsAfterProviderChoiceChange,
  makeOnboardingProvider,
  type OnboardingProviderChoice,
} from "../lib/onboarding-provider";
import {
  canConfigureOnboardingBuiltinProvider,
  getOnboardingMoreProviders,
  isOnboardingBuiltinProviderReady,
  onboardingBuiltinProviderSetupLabel,
  onboardingChatGptSelection,
} from "../lib/pi-provider-display";
import {
  createProviderAuthSession,
  type PiAuthMethod,
  type ProviderAuthSession,
} from "../lib/provider-auth-session";
import { availableChatModel } from "../lib/provider-chat-readiness";
import { queryKeys, useCodexProviderStatus, useProviders, useSettings } from "../lib/queries";
import { persistModelSelection } from "../lib/use-model-selection";
import { seedAgentSliderForModel } from "../lib/agent-slider-seed";
import type { LayerHandle } from "../lib/layer-stack";
import type {
  AppSettings,
  GeminiUsageScope,
  Provider,
  ProviderAuthEvent,
  ProviderAuthPrompt,
  Workspace,
} from "../lib/types";
import type { NativeThemeInfo } from "../preload";
import {
  leadingClusterOffset,
  useWindowChrome,
  useWindowControlsInset,
} from "../lib/window-chrome";
import { useActiveWorkspace } from "../lib/workspace-context";
import { harnessSignInHint, isAcpHarnessProvider } from "../shared/acp-harness";
import {
  THEME_PRESETS,
  createDefaultAppearanceConfig,
  getPresetVariant,
  normalizeAppearanceConfig,
  type AppearanceConfig,
  type AppearanceMode,
  type AppearanceScheme,
  type ThemePresetId,
} from "../shared/appearance";
import { approvalModeHelp, parseApprovalMode, type ApprovalMode } from "../shared/approval-mode";
import { BOT_FULL_ACCESS_NOTICE_VERSION } from "../shared/bot-capabilities";
import { localComputerNoun, type LocalComputerNoun } from "../shared/computer-noun";
import {
  onboardingStepIndex,
  shouldOpenOnboarding,
  type OnboardingSnapshot,
} from "../shared/onboarding";
import { focusRegionWhenShown } from "../lib/focus-regions";
import { settingsPathLabel } from "../lib/settings-section";

type Step = "profile" | "provider" | "workspace";
const steps: readonly Step[] = ["profile", "provider", "workspace"];
const stepLabels: Readonly<Record<Step, string>> = {
  profile: "Identity & Theme",
  provider: "Connect AI",
  workspace: "Project & Safety",
};

type ThemePreset = (typeof THEME_PRESETS)[number];
type ChatReadinessSettings = Pick<AppSettings, "hiddenModelsByProvider" | "geminiUsageScope">;
const EMPTY_READINESS_SETTINGS: ChatReadinessSettings = {};

/**
 * What Step 3 says new Bots start with: Full access, the review-first choice
 * made earlier, or (when this Mac's choice couldn't be read) no claim at all.
 */
type BotAccessDisclosure = "full" | "review-first" | "unknown";
const BOT_REVIEW_FIRST_KEPT =
  "You chose earlier to review a Bot’s access first, and Start using Aiden keeps that choice. You can give a Bot more access any time in its Settings tab.";

/** The scheme that visually defines each preset on its tile. */
const TILE_SIGNATURE_SCHEME: Record<ThemePresetId, AppearanceScheme> = {
  aiden: "light",
  slate: "light",
  berry: "light",
  moss: "light",
  paper: "light",
  calm: "light",
  graphite: "dark",
  dusk: "dark",
  midnight: "dark",
  monochrome: "light",
};

const APPEARANCE_MODES: ReadonlyArray<{
  value: AppearanceMode;
  label: string;
  icon: React.ReactNode;
}> = [
  { value: "system", label: "System", icon: <Monitor className="size-3.5" aria-hidden="true" /> },
  { value: "light", label: "Light", icon: <Sun className="size-3.5" aria-hidden="true" /> },
  { value: "dark", label: "Dark", icon: <Moon className="size-3.5" aria-hidden="true" /> },
];

export type StarterWorkspaceSafetyChoice = ApprovalMode | "chat-only";

function starterSafetyOptions(computer: LocalComputerNoun): ReadonlyArray<{
  value: StarterWorkspaceSafetyChoice;
  label: string;
  description: string;
  recommended?: boolean;
}> {
  return [
    {
      value: "auto",
      label: "Auto",
      description: approvalModeHelp("auto", computer),
      recommended: true,
    },
    {
      value: "ask",
      label: "Ask",
      description: approvalModeHelp("ask", computer),
    },
    {
      value: "never",
      label: "Never ask",
      description: approvalModeHelp("never", computer),
    },
    {
      value: "chat-only",
      label: "Chat only",
      description: "Chat without reading files or running commands in this workspace.",
    },
  ];
}

export function starterWorkspaceApprovalPatch(choice: StarterWorkspaceSafetyChoice): {
  approvalMode: ApprovalMode | null;
  permission: "ask" | "none";
} {
  if (choice === "chat-only") {
    return { approvalMode: null, permission: "none" };
  }
  return { approvalMode: choice, permission: "ask" };
}

function initialStarterSafetyChoice(workspace: Workspace | null | undefined): {
  choice: StarterWorkspaceSafetyChoice;
  customized: boolean;
} {
  if (!workspace) return { choice: "auto", customized: false };
  if (workspace.permission === "none") return { choice: "chat-only", customized: true };
  const ownMode = parseApprovalMode(workspace.approvalMode);
  if (ownMode) return { choice: ownMode, customized: true };
  if (workspace.permission === "full") return { choice: "never", customized: true };
  return { choice: "auto", customized: false };
}

function useOptionalActiveWorkspace() {
  try {
    return useActiveWorkspace();
  } catch {
    return null;
  }
}

function authEventCopy(event: ProviderAuthEvent): string {
  if (event.type === "device_code") {
    return `Use code ${event.userCode} in the browser that just opened.`;
  }
  if (event.type === "auth_url") {
    return event.instructions ?? "Continue setup in your browser.";
  }
  return event.message;
}

interface InlineAuthState {
  providerId: string | null;
  prompt: ProviderAuthPrompt | null;
  value: string;
  message: string | null;
  starting: boolean;
  responding: boolean;
  authLink: string | null;
}

const EMPTY_INLINE_AUTH_STATE: InlineAuthState = {
  providerId: null,
  prompt: null,
  value: "",
  message: null,
  starting: false,
  responding: false,
  authLink: null,
};

export function OnboardingOpenAiLogin({
  available,
  disabled,
  onConnect,
}: {
  available: boolean;
  disabled: boolean;
  onConnect: () => void;
}) {
  return (
    <div className="flex items-center justify-between gap-3 max-[520px]:flex-col max-[520px]:items-start">
      <Text as="p" variant="small" color="secondary" className="min-w-0 flex-1 leading-4.5">
        Connect your ChatGPT subscription. Sign-in shares a random installation ID with OpenAI,
        never your chats or workspace details.
      </Text>
      <Button
        size="small"
        variant="filled"
        className="shrink-0"
        disabled={disabled || !available}
        onClick={onConnect}
      >
        Sign in with OpenAI
      </Button>
    </div>
  );
}

function OnboardingThemeModePicker({
  value,
  onChange,
}: {
  value: AppearanceMode;
  onChange: (mode: AppearanceMode) => void;
}) {
  return (
    <div
      role="radiogroup"
      aria-label="Appearance mode"
      className="grid grid-cols-3 gap-1 rounded-control bg-well p-1"
    >
      {APPEARANCE_MODES.map((option, optionIndex) => {
        const selected = value === option.value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={selected}
            tabIndex={selected ? 0 : -1}
            className={`flex h-8 items-center justify-center gap-1.5 rounded-menu px-2.5 text-small font-medium outline-none transition-colors duration-(--motion-duration) ease-standard ${
              selected
                ? "bg-popover text-primary shadow-control"
                : "text-secondary hover:text-primary"
            }`}
            onClick={() => onChange(option.value)}
            onKeyDown={(event) =>
              handleRadioNavigation(event, optionIndex, APPEARANCE_MODES, onChange)
            }
          >
            {option.icon}
            <span>{option.label}</span>
          </button>
        );
      })}
    </div>
  );
}

function OnboardingThemePresetGrid({
  value,
  onChange,
}: {
  value: ThemePresetId | null;
  onChange: (preset: ThemePresetId) => void;
}) {
  const selectedIndex = THEME_PRESETS.findIndex((preset) => preset.id === value);
  const focusIndex = selectedIndex >= 0 ? selectedIndex : 0;
  return (
    <div
      className="appearance-theme-grid max-[460px]:!grid-cols-2"
      role="radiogroup"
      aria-label="Themes"
    >
      {THEME_PRESETS.map((preset: ThemePreset, presetIndex: number) => {
        const selected = preset.id === value;
        const palette = preset[TILE_SIGNATURE_SCHEME[preset.id]];
        return (
          <button
            key={preset.id}
            type="button"
            role="radio"
            aria-checked={selected}
            tabIndex={presetIndex === focusIndex ? 0 : -1}
            className="appearance-tile"
            onClick={() => onChange(preset.id)}
            onKeyDown={(event) =>
              handleRadioNavigation(
                event,
                presetIndex,
                THEME_PRESETS.map((entry) => ({ value: entry.id })),
                onChange,
              )
            }
          >
            <span
              className="appearance-tile-swatch"
              aria-hidden="true"
              style={{ backgroundColor: palette.canvas, color: palette.foreground }}
            >
              Aa
              <span
                className="appearance-tile-accent"
                style={{ backgroundColor: palette.accent }}
              />
              {selected ? (
                <span className="appearance-tile-check">
                  <Check strokeWidth={3} />
                </span>
              ) : null}
            </span>
            <span className="appearance-tile-label">{preset.label}</span>
          </button>
        );
      })}
    </div>
  );
}

function InlineBuiltinAuthBody({
  provider,
  settings,
  authState,
  onStart,
  onValueChange,
  onRespond,
  onReviewGoogleChatAccess,
  hideMethodList = false,
  modules,
}: {
  provider: Provider;
  settings: ChatReadinessSettings;
  authState: InlineAuthState;
  onStart: (provider: Provider, method: PiAuthMethod) => void;
  onValueChange: (value: string) => void;
  onRespond: (response: string) => void;
  onReviewGoogleChatAccess?: (trigger: HTMLButtonElement) => void;
  hideMethodList?: boolean;
  modules: OnboardingModules;
}) {
  const harness = isAcpHarnessProvider(provider.id);
  const harnessState = modules.useHarnessStatus(harness ? provider.id : undefined);
  const harnessStatus = harnessState.status;
  const harnessReady = !harness || harnessStatus?.runtime.status === "installed";
  const signInHint = harness ? harnessSignInHint(harnessStatus?.runtime) : undefined;
  const isReady = isOnboardingBuiltinProviderReady(provider, settings);
  const needsGoogleAccess =
    provider.id === "google" &&
    provider.hasKey &&
    settings.geminiUsageScope === "transcription_only";
  const allModelsHidden =
    !isReady && !needsGoogleAccess && provider.hasKey && provider.models.length > 0;
  const isCurrentAuth = authState.providerId === provider.id;
  const prompt = isCurrentAuth ? authState.prompt : null;
  const starting = isCurrentAuth && authState.starting;
  const responding = isCurrentAuth && authState.responding;
  const message = isCurrentAuth ? authState.message : null;
  const authLink = isCurrentAuth ? authState.authLink : null;
  const value = isCurrentAuth ? authState.value : "";

  const interactiveMethods = (provider.authMethods ?? []).filter(
    (method): method is { type: PiAuthMethod; label: string; canLogin: true } => method.canLogin,
  );

  return (
    <div className="space-y-3">
      {harness ? (
        <>
          <Text variant="small" color="secondary" className="block">
            {provider.label} runs{" "}
            {harnessStatus?.publisher ? `${harnessStatus.publisher}'s` : "its own"} agent on this
            computer and follows each folder&apos;s approval setting.
          </Text>
          <modules.HarnessRuntimeSection
            providerId={provider.id}
            label={provider.label}
            status={harnessStatus}
            loadError={harnessState.error}
            onRetry={harnessState.retry}
          />
        </>
      ) : null}

      {isReady && !prompt && !starting ? (
        <div className="flex items-center gap-2 rounded-control bg-status-green-surface px-3 py-2 text-status-green">
          <Check className="size-3.5 shrink-0" aria-hidden="true" />
          <Text variant="small" className="text-status-green">
            Connected — {provider.models.length} model
            {provider.models.length === 1 ? "" : "s"} available.
          </Text>
        </div>
      ) : null}

      {needsGoogleAccess && !prompt && !starting ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-control bg-popover px-3 py-2.5">
          <Text variant="small" color="secondary" className="min-w-0 flex-1">
            Your saved Google key is limited to voice transcription. Allow Gemini chat models to use
            it here.
          </Text>
          <Button
            size="small"
            variant="filled"
            onClick={(event) => onReviewGoogleChatAccess?.(event.currentTarget)}
          >
            Review chat access
          </Button>
        </div>
      ) : null}

      {allModelsHidden && !prompt && !starting ? (
        <details className="rounded-control bg-popover p-3">
          <summary className="text-small-strong">Model visibility</summary>
          <div className="mt-2">
            <modules.ProviderModelVisibility provider={provider} />
          </div>
        </details>
      ) : null}

      {prompt?.type === "select" ? (
        <div className="grid gap-1.5" aria-label={prompt.message}>
          <Text variant="small" color="secondary" className="block">
            {prompt.message}
          </Text>
          {prompt.options?.map((option) => (
            <Button
              key={option.id}
              variant="muted"
              className="h-auto justify-start px-3 py-2 text-left"
              disabled={responding}
              onClick={() => onRespond(option.id)}
            >
              <span className="flex flex-col items-start gap-0.5">
                <span>{option.label}</span>
                {option.description ? (
                  <span className="text-small font-normal text-tertiary">{option.description}</span>
                ) : null}
              </span>
            </Button>
          ))}
        </div>
      ) : prompt ? (
        <div className="space-y-2">
          <label className="block">
            <Text variant="small-strong" className="block">
              {prompt.message}
            </Text>
            <Input
              autoFocus
              className="mt-1.5"
              type={prompt.type === "secret" ? "password" : "text"}
              value={value}
              placeholder={prompt.placeholder}
              onChange={(event) => onValueChange(event.currentTarget.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && value.trim() && !responding) {
                  event.preventDefault();
                  onRespond(value);
                }
              }}
            />
          </label>
          <div className="flex justify-end">
            <Button
              size="small"
              variant="filled"
              disabled={responding || !value.trim()}
              onClick={() => onRespond(value)}
            >
              {responding ? "Submitting…" : "Submit"}
            </Button>
          </div>
        </div>
      ) : !hideMethodList && interactiveMethods.length > 0 ? (
        <div className="space-y-2">
          {!isReady && !needsGoogleAccess ? (
            <Text variant="small" color="secondary" className="block">
              Choose how you want to connect {provider.label}. Credentials stay encrypted on this
              computer.
            </Text>
          ) : null}
          <div className="flex flex-wrap gap-2">
            {interactiveMethods.map((method) => (
              <Button
                key={method.type}
                size="small"
                variant="muted"
                disabled={starting || !harnessReady}
                onClick={() => onStart(provider, method.type)}
              >
                {starting ? (
                  <>
                    <LoaderCircle
                      className="size-3.5 motion-safe:animate-spin"
                      aria-hidden="true"
                    />
                    Connecting…
                  </>
                ) : (
                  method.label
                )}
              </Button>
            ))}
          </div>
          {signInHint ? (
            <Text variant="small" color="tertiary" className="block">
              {signInHint}
            </Text>
          ) : null}
        </div>
      ) : !hideMethodList && !isReady ? (
        <Text variant="small" color="secondary" className="block">
          {provider.label} uses credentials from your local environment. Set them up and reopen
          Providers in Settings anytime.
        </Text>
      ) : null}

      {message ? (
        <Text variant="small" color="secondary" aria-live="polite" className="block">
          {message}
        </Text>
      ) : null}

      {authLink ? (
        <Button asChild variant="filled" size="small">
          <a href={authLink} target="_blank" rel="noopener noreferrer" data-link-target="external">
            Open sign-in page <ExternalLink className="size-3.5" aria-hidden="true" />
          </a>
        </Button>
      ) : null}
    </div>
  );
}

function ProviderChoiceCard({
  selected,
  ready = false,
  disabled,
  iconProviderId,
  title,
  description,
  onSelect,
  children,
}: {
  selected: boolean;
  ready?: boolean;
  disabled?: boolean;
  iconProviderId?: string;
  title: string;
  description: string;
  onSelect: () => void;
  children?: React.ReactNode;
}) {
  return (
    <>
      <button
        type="button"
        disabled={disabled}
        aria-pressed={selected}
        className={`flex min-w-0 w-full items-center gap-2.5 rounded-button px-3 py-2 text-left outline-none transition-colors duration-(--motion-duration) ease-standard disabled:cursor-not-allowed disabled:opacity-50 ${
          selected ? "bg-control" : "bg-well hover:bg-control"
        }`}
        onClick={onSelect}
      >
        <span
          aria-hidden="true"
          className="grid size-7 shrink-0 place-items-center rounded-menu bg-popover text-primary shadow-control"
        >
          {iconProviderId ? (
            <ProviderIcon providerId={iconProviderId} providerLabel={title} className="size-4" />
          ) : (
            <Network className="size-4" aria-hidden="true" />
          )}
        </span>
        <span className="min-w-0 flex-1">
          <Text variant="small-strong" truncate className="block">
            {title}
          </Text>
          <Text variant="small" color="secondary" truncate className="block">
            {description}
          </Text>
        </span>
        {ready && !selected ? (
          <span
            aria-hidden="true"
            className="grid size-5 shrink-0 place-items-center rounded-pill bg-status-green-surface text-status-green"
          >
            <Check className="size-3" />
          </span>
        ) : (
          <Check
            aria-hidden="true"
            className={`size-4 shrink-0 text-accent-text transition-opacity duration-(--motion-duration) ease-standard ${
              selected ? "opacity-100" : "opacity-0"
            }`}
          />
        )}
      </button>
      {selected && children ? (
        <div className="col-span-full rounded-card bg-well p-3">{children}</div>
      ) : null}
    </>
  );
}

type OnboardingModules = {
  ProviderEditor: typeof import("./settings/provider-editor").ProviderEditor;
  CodexProviderSettings: typeof import("./settings/codex-provider-settings").CodexProviderSettings;
  GeminiVoiceSetupDialog: typeof import("./settings/gemini-voice-setup-dialog").GeminiVoiceSetupDialog;
  HarnessRuntimeSection: typeof import("./settings/harness-runtime-section").HarnessRuntimeSection;
  useHarnessStatus: typeof import("./settings/harness-runtime-section").useHarnessStatus;
  ProviderModelVisibility: typeof import("./settings/provider-model-visibility").ProviderModelVisibility;
};

let onboardingModulesPromise: Promise<OnboardingModules> | null = null;

function loadOnboardingModules(): Promise<OnboardingModules> {
  onboardingModulesPromise ??= Promise.all([
    import("./settings/provider-editor"),
    import("./settings/codex-provider-settings"),
    import("./settings/gemini-voice-setup-dialog"),
    import("./settings/harness-runtime-section"),
    import("./settings/provider-model-visibility"),
  ])
    .then(
      ([
        { ProviderEditor },
        { CodexProviderSettings },
        { GeminiVoiceSetupDialog },
        { HarnessRuntimeSection, useHarnessStatus },
        { ProviderModelVisibility },
      ]) => ({
        ProviderEditor,
        CodexProviderSettings,
        GeminiVoiceSetupDialog,
        HarnessRuntimeSection,
        useHarnessStatus,
        ProviderModelVisibility,
      }),
    )
    .catch((error) => {
      onboardingModulesPromise = null;
      throw error;
    });
  return onboardingModulesPromise;
}

export function OnboardingFlow({
  onOpenBotChat: _onOpenBotChat,
  initiallyOpen = true,
  reopenSeq = 0,
  onClosed,
}: {
  /** Retained for root-view compatibility while post-onboarding surfaces own Bot onboarding. */
  onOpenBotChat?(botId: string): void;
  /**
   * False when the gate already found setup finished: the flow starts closed,
   * so its own recheck never puts the blocking shell back over the workbench.
   */
  initiallyOpen?: boolean;
  /** Incremented by OnboardingGate when `aiden:show-onboarding` triggers a reopen. */
  reopenSeq?: number;
  /** Called by the flow once finished/closed when mounted on demand by OnboardingGate. */
  onClosed?(): void;
} = {}) {
  const queryClient = useQueryClient();
  const onboardingLayerRef = React.useRef<Pick<LayerHandle, "isTop"> | null>(null);
  const [onboardingModules, setOnboardingModules] = React.useState<OnboardingModules | null>(null);
  const persistAndSeedModel = React.useCallback(
    (providerId: string, model: string) => {
      persistModelSelection(providerId, model);
      void seedAgentSliderForModel(providerId, model, queryClient).catch(() => undefined);
    },
    [queryClient],
  );
  const capabilities = useAppCapabilities();
  const computerNoun = localComputerNoun(capabilities.platform);
  const windowChrome = useWindowChrome();
  const windowControlsInset = useWindowControlsInset();
  const newChatActions = useOptionalNewChatActions();
  const workspaceCtx = useOptionalActiveWorkspace();
  const providers = useProviders();
  const settings = useSettings();
  const codexStatus = useCodexProviderStatus();

  const triggerRef = React.useRef<HTMLButtonElement | null>(null);
  const continueRef = React.useRef<HTMLButtonElement | null>(null);
  const returnFocus = React.useCallback(
    () => (triggerRef.current?.isConnected ? triggerRef.current : continueRef.current),
    [],
  );

  // Main-owned state is authoritative. Block the workbench until it has been
  // checked so a stale legacy renderer marker cannot expose a bypass window
  // (the gate has already checked when it passes initiallyOpen=false).
  const [open, setOpen] = React.useState(initiallyOpen);
  const startsClosedRef = React.useRef(!initiallyOpen);
  const [stateReady, setStateReady] = React.useState(false);
  const [onboardingLoadError, setOnboardingLoadError] = React.useState<string | null>(null);
  const [index, setIndex] = React.useState(0);
  const [name, setName] = React.useState("");

  // Step 1 live appearance state
  const [appearance, setAppearance] = React.useState<AppearanceConfig>(
    () => readCachedAppearance() ?? createDefaultAppearanceConfig(),
  );
  const appearanceRef = React.useRef(appearance);
  appearanceRef.current = appearance;
  const nativeInfoRef = React.useRef<NativeThemeInfo | null>(null);
  const pendingAppearanceRevisionRef = React.useRef<number | null>(null);

  // Step 2 provider state
  const [choice, setChoice] = React.useState<OnboardingProviderChoice | null>(null);
  const [builtinChoiceId, setBuiltinChoiceId] = React.useState<string | null>(null);
  const [showPrivacyNotes, setShowPrivacyNotes] = React.useState(false);
  const [showMoreProviders, setShowMoreProviders] = React.useState(false);
  const [providerSearch, setProviderSearch] = React.useState("");
  const [customProvider, setCustomProvider] = React.useState<Provider | null>(null);
  const [savedCustomProvider, setSavedCustomProvider] = React.useState<Provider | null>(null);
  const [googleScope, setGoogleScope] = React.useState<GeminiUsageScope | null>(null);
  const [apiKey, setApiKey] = React.useState("");
  const [baseUrl, setBaseUrl] = React.useState("");
  const [validatedHosted, setValidatedHosted] = React.useState<{
    choice: "openai-key" | "anthropic";
    provider: Provider;
  } | null>(null);
  const [checkingServer, setCheckingServer] = React.useState(false);
  const [localServerModels, setLocalServerModels] = React.useState<number | null>(null);
  const [inlineAuth, setInlineAuth] = React.useState<InlineAuthState>(EMPTY_INLINE_AUTH_STATE);
  const authSessionRef = React.useRef<ProviderAuthSession | null>(null);

  // Step 3 workspace & starter safety state
  const [pickedWorkspace, setPickedWorkspace] = React.useState<Workspace | null>(null);
  const [safetyChoice, setSafetyChoice] = React.useState<StarterWorkspaceSafetyChoice>("auto");
  const [safetyTouched, setSafetyTouched] = React.useState(false);
  const [pickingFolder, setPickingFolder] = React.useState(false);

  // Shared progress & lifecycle state
  const [saving, setSaving] = React.useState(false);
  const [discovering, setDiscovering] = React.useState(false);
  const [providerError, setProviderError] = React.useState<string | null>(null);
  const [providerSkipped, setProviderSkipped] = React.useState(false);
  const onboardingSnapshotRef = React.useRef<OnboardingSnapshot | null>(null);
  const readyProviderIdRef = React.useRef<string | null>(null);
  const savingRef = React.useRef(false);
  const mountedRef = React.useRef(true);
  const [usageShownEnabled, setUsageShownEnabled] = React.useState(false);
  const scrollContainerRef = React.useRef<HTMLDivElement>(null);
  const profileInitializedRef = React.useRef(false);
  const loadGenerationRef = React.useRef(0);
  const serverCheckGenerationRef = React.useRef(0);
  const providerSelectionGenerationRef = React.useRef(0);
  // When the gate already read a finished setup, the post-onboarding usage
  // notice is eligible from the first render: the flow's own reread only
  // refreshes it, so a reread that fails or never answers cannot hide it.
  const [usageNoticeEligible, setUsageNoticeEligible] = React.useState(!initiallyOpen);

  const step: Step = steps[index] ?? "profile";
  // Step 3 names the Bot access finishing leaves in place, so it reads this
  // Mac's notice each time it shows (onboarding can be reopened from Settings).
  // An earlier choice to review a Bot's access first stands: the step says so
  // and finishing accepts nothing. Until the read answers it names neither,
  // and a failed read fails closed: a neutral line, and nothing is accepted.
  const botAccessNotice = useQuery({
    queryKey: ["bot-access-notice"],
    queryFn: () => botsApi.getAccessNotice(),
    enabled: capabilities.bots && open && stateReady && step === "workspace",
    staleTime: 0,
    gcTime: 0,
  });
  // Only this visit's answer counts: React Query keeps the last answer through
  // a refetch and after a failed one, so neither may stand in for it.
  const botAccessDisclosure: BotAccessDisclosure | null =
    !capabilities.bots || botAccessNotice.isFetching
      ? null
      : botAccessNotice.isError
        ? "unknown"
        : !botAccessNotice.isSuccess
          ? null
          : botAccessNotice.data.acceptedDecision === "customize_first"
            ? "review-first"
            : "full";
  const profileStepActiveRef = React.useRef(false);
  profileStepActiveRef.current = open && stateReady && step === "profile";

  const effectiveSettings: ChatReadinessSettings = settings.data ?? EMPTY_READINESS_SETTINGS;
  const effectiveSettingsRef = React.useRef(effectiveSettings);
  effectiveSettingsRef.current = effectiveSettings;

  const readCurrentSettings = React.useCallback(async (): Promise<ChatReadinessSettings> => {
    try {
      const fresh = await settingsApi.get();
      queryClient.setQueryData(queryKeys.settings, fresh);
      return fresh;
    } catch {
      return effectiveSettingsRef.current;
    }
  }, [queryClient]);

  const handleUsageDisplay = React.useCallback((enabled: boolean) => {
    if (profileStepActiveRef.current) {
      setUsageShownEnabled(enabled);
    }
  }, []);

  const cancelActiveAuthSession = React.useCallback(() => {
    const session = authSessionRef.current;
    authSessionRef.current = null;
    setInlineAuth(EMPTY_INLINE_AUTH_STATE);
    if (!session?.isActive()) return;
    void session
      .cancel()
      .then((result) => {
        if (result.cancelled) session.dispose();
      })
      .catch(() => session.dispose());
  }, []);

  React.useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      cancelActiveAuthSession();
    };
  }, [cancelActiveAuthSession]);

  // Hydrate live appearance on Step 1 without failing isolated unit tests that omit appearance IPC.
  React.useEffect(() => {
    if (!open) return;
    let cancelled = false;
    const nativeRevision = createNativeAppearanceRevisionTracker();
    const hydrationRevision = readAppearanceIntentRevision();

    void (async () => {
      const appearanceState = await settingsApi.getAppearanceState().catch(() => null);
      const nativeTheme = window.aidenAPI?.nativeTheme;
      const nativeInfo = nativeTheme?.getInfo
        ? await nativeRevision.readStable(() => nativeTheme.getInfo()).catch(() => null)
        : null;
      if (cancelled) return;
      if (nativeInfo) nativeInfoRef.current = nativeInfo;
      if (!appearanceState || hydrationRevision !== readAppearanceIntentRevision()) return;
      const next = normalizeAppearanceConfig(appearanceState.appearance);
      appearanceRef.current = next;
      setAppearance(next);
      applyAppearanceConfig(
        next,
        nativeInfo?.shouldUseDarkColors,
        nativeInfo?.shouldUseHighContrastColors === true,
      );
    })();

    const unsubscribeNative = window.aidenAPI?.nativeTheme?.onChanged
      ? window.aidenAPI.nativeTheme.onChanged((nativeInfo) => {
          nativeRevision.markChanged();
          const reconciled = reconcileNativeThemeChange(appearanceRef.current, nativeInfo);
          if (!reconciled) return;
          nativeInfoRef.current = nativeInfo;
          appearanceRef.current = reconciled.config;
          applyAppearanceConfig(
            reconciled.config,
            reconciled.nativeUsesDarkColors,
            reconciled.systemHighContrast,
          );
        })
      : undefined;

    const handleRuntimeChange = (event: Event) => {
      const detail = (event as CustomEvent<AppliedAppearance>).detail;
      if (!detail?.config) return;
      const reconciled = reconcileRuntimeAppearanceEvent(
        detail.config,
        pendingAppearanceRevisionRef.current,
        readAppearanceIntentRevision(),
      );
      if (reconciled.supersedesPending) {
        pendingAppearanceRevisionRef.current = null;
      }
      appearanceRef.current = reconciled.config;
      setAppearance(reconciled.config);
      nativeInfoRef.current = {
        themeSource: reconciled.config.mode,
        shouldUseDarkColors: detail.scheme === "dark",
        shouldUseHighContrastColors: detail.systemHighContrast,
      };
    };

    window.addEventListener(APPEARANCE_CHANGE_EVENT, handleRuntimeChange);
    return () => {
      cancelled = true;
      unsubscribeNative?.();
      window.removeEventListener(APPEARANCE_CHANGE_EVENT, handleRuntimeChange);
    };
  }, [open]);

  const changeAppearancePreset = React.useCallback((preset: ThemePresetId) => {
    const revision = beginAppearanceIntent();
    pendingAppearanceRevisionRef.current = revision;
    const next = normalizeAppearanceConfig({
      ...appearanceRef.current,
      light: getPresetVariant(preset, "light"),
      dark: getPresetVariant(preset, "dark"),
    });
    appearanceRef.current = next;
    setAppearance(next);
    applyAppearanceConfig(
      next,
      nativeInfoRef.current?.shouldUseDarkColors,
      nativeInfoRef.current?.shouldUseHighContrastColors === true,
    );
    void settingsApi.previewAppearance(next).catch(() => undefined);
    void runAppearanceIntent(revision, async (isCurrent) => {
      if (!isCurrent()) return;
      try {
        await settingsApi.set({ appearance: next });
        if (isCurrent() && pendingAppearanceRevisionRef.current === revision) {
          pendingAppearanceRevisionRef.current = null;
        }
      } catch (error) {
        if (isCurrent()) {
          toast.error(
            error instanceof Error ? error.message : "Aiden could not save appearance settings.",
          );
        }
      }
    });
  }, []);

  const changeAppearanceMode = React.useCallback((mode: AppearanceMode) => {
    if (mode === appearanceRef.current.mode) return;
    const revision = beginAppearanceIntent();
    pendingAppearanceRevisionRef.current = revision;
    const next = normalizeAppearanceConfig({ ...appearanceRef.current, mode });
    appearanceRef.current = next;
    setAppearance(next);
    applyAppearanceConfig(
      next,
      mode === "system" ? nativeInfoRef.current?.shouldUseDarkColors : mode === "dark",
      nativeInfoRef.current?.shouldUseHighContrastColors === true,
    );
    void settingsApi.previewAppearance(next).catch(() => undefined);

    void runAppearanceIntent(revision, async (isCurrent) => {
      const nativeTheme = window.aidenAPI?.nativeTheme;
      try {
        if (nativeTheme?.setThemeSource) {
          await nativeTheme.setThemeSource(mode);
          if (!isCurrent()) {
            await nativeTheme.setThemeSource(appearanceRef.current.mode);
            return;
          }
        }
      } catch (error) {
        if (isCurrent()) {
          announceAppearanceIntentFailure(revision);
          toast.error(
            error instanceof Error ? error.message : "Aiden could not change the theme mode.",
          );
        }
        return;
      }

      if (!isCurrent()) return;
      try {
        await settingsApi.set({ appearance: next });
        if (isCurrent() && pendingAppearanceRevisionRef.current === revision) {
          pendingAppearanceRevisionRef.current = null;
        }
      } catch (error) {
        if (isCurrent()) {
          toast.error(
            error instanceof Error ? error.message : "Aiden could not save appearance settings.",
          );
        }
      }

      if (nativeTheme?.getInfo) {
        try {
          const info = await nativeTheme.getInfo();
          if (isCurrent()) {
            nativeInfoRef.current = info;
            applyAppearanceConfig(
              appearanceRef.current,
              info.shouldUseDarkColors,
              info.shouldUseHighContrastColors === true,
            );
          }
        } catch {
          // Keep optimistic mode if system refresh fails.
        }
      }
    });
  }, []);

  const syncOnboardingSettingsCache = React.useCallback(
    (snapshot: OnboardingSnapshot) => {
      queryClient.setQueryData<AppSettings>(queryKeys.settings, (current) =>
        current
          ? {
              ...current,
              onboarding: {
                version: snapshot.version,
                outcome: snapshot.outcome,
                lastSatisfiedStep: snapshot.lastSatisfiedStep,
                ...(snapshot.selectedProviderId
                  ? { selectedProviderId: snapshot.selectedProviderId }
                  : {}),
              },
            }
          : current,
      );
      void queryClient.invalidateQueries({ queryKey: queryKeys.settings });
    },
    [queryClient],
  );

  const loadOnboarding = React.useCallback(
    async (reopen = false) => {
      const generation = loadGenerationRef.current + 1;
      loadGenerationRef.current = generation;
      // After the gate found setup finished, this first read runs behind an
      // open workbench: it leaves the settled check alone and blocks again
      // only if main now says setup needs to open.
      if (reopen) startsClosedRef.current = false;
      const background = startsClosedRef.current;
      if (!background) markOnboardingCheckPending();
      setStateReady(false);
      setOnboardingLoadError(null);
      setUsageShownEnabled(false);
      try {
        const snapshot = reopen
          ? await appApi.setOnboardingOutcome("incomplete")
          : await appApi.getOnboardingState(!shouldShowOnboarding());
        if (loadGenerationRef.current !== generation) return;
        onboardingSnapshotRef.current = snapshot;
        if (reopen) {
          syncOnboardingSettingsCache(snapshot);
          profileInitializedRef.current = false;
        }
        serverCheckGenerationRef.current += 1;
        providerSelectionGenerationRef.current += 1;
        setCheckingServer(false);
        readyProviderIdRef.current = snapshot.selectedProviderId ?? null;
        setProviderSkipped(!snapshot.selectedProviderId && snapshot.lastSatisfiedStep === "bots");
        setChoice(null);
        setBuiltinChoiceId(null);
        setGoogleScope(null);
        setCustomProvider(null);
        setProviderError(null);
        setSafetyTouched(false);
        const reached = onboardingStepIndex(snapshot);
        setIndex(Math.min(reached, steps.length - 1));
        const nextOpen = shouldOpenOnboarding(snapshot.outcome);
        setOpen(nextOpen);
        if (!nextOpen) onClosed?.();
        if (!background || nextOpen) settleOnboardingCheck(nextOpen);
        setUsageNoticeEligible(!reopen && !nextOpen);
        if (snapshot.profileReady && !profileInitializedRef.current) {
          const current = await profileApi.get();
          if (loadGenerationRef.current !== generation) return;
          profileInitializedRef.current = true;
          setName(current.name);
          queryClient.setQueryData(queryKeys.profile, current);
        }
        if (nextOpen) {
          const loaded = await loadOnboardingModules();
          if (loadGenerationRef.current !== generation) return;
          setOnboardingModules(loaded);
        }
        setStateReady(true);
        if (reopen) clearLegacyOnboardingCompletion();
      } catch (error) {
        if (loadGenerationRef.current !== generation) return;
        // The gate already read a finished setup; a failed reread changes nothing.
        if (background) return;
        setOnboardingLoadError(
          error instanceof Error ? error.message : "Aiden couldn't load onboarding progress.",
        );
        setOpen(true);
        settleOnboardingCheck(true);
      }
    },
    [onClosed, queryClient, syncOnboardingSettingsCache],
  );

  React.useEffect(() => {
    void loadOnboarding(reopenSeq > 0);
    if (onClosed) {
      return () => {
        loadGenerationRef.current += 1;
      };
    }
    const reopen = () => void loadOnboarding(true);
    window.addEventListener("aiden:show-onboarding", reopen);
    return () => {
      loadGenerationRef.current += 1;
      window.removeEventListener("aiden:show-onboarding", reopen);
    };
  }, [loadOnboarding, onClosed, reopenSeq]);

  React.useEffect(() => {
    if (!open || !stateReady) return;
    scrollContainerRef.current?.scrollTo({ top: 0, behavior: "auto" });
    const frame = requestAnimationFrame(() => {
      scrollContainerRef.current?.querySelector<HTMLElement>("h2")?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [index, open, stateReady]);

  useBrowserSurfaceBlocker(open);

  const allProviders = React.useMemo(() => providers.data ?? [], [providers.data]);
  const openAiLoginProvider = allProviders.find(
    (provider) => provider.id === "openai" && provider.isBuiltin,
  );
  const antigravityProvider = allProviders.find(
    (provider) => provider.isBuiltin && isAcpHarnessProvider(provider.id),
  );
  const googleProvider = allProviders.find(
    (provider) => provider.id === "google" && provider.isBuiltin,
  );
  const openRouterProvider = allProviders.find(
    (provider) => provider.id === "openrouter" && provider.isBuiltin,
  );
  const moreProviders = getOnboardingMoreProviders(allProviders);
  const selectedBuiltinProvider = builtinChoiceId
    ? allProviders.find((provider) => provider.id === builtinChoiceId)
    : undefined;
  const chatGptSelection = onboardingChatGptSelection(
    openAiLoginProvider,
    codexStatus.data,
    effectiveSettings,
  );

  const codexProvider: Provider | null =
    codexStatus.data?.configured && codexStatus.data.needsAttention === false
      ? {
          id: "openai-codex",
          label: "ChatGPT / Codex",
          kind: "openai",
          baseUrl: "",
          models: codexStatus.data.models.map((item) => item.id),
          needsKey: true,
          hasKey: true,
        }
      : null;

  const existingConnections = allProviders.filter((provider) => {
    if (provider.id === "openai-codex") return false;
    if (provider.isBuiltin) return provider.hasKey || provider.canLogout === true;
    // Keyless empty local runtime placeholders are configured directly in Group 3.
    if (
      (provider.id === "custom:lmstudio" || provider.id === "custom:ollama") &&
      provider.models.length === 0 &&
      !provider.needsKey
    ) {
      return false;
    }
    return true;
  });

  const needsGoogleChatAccess = React.useCallback(
    (provider: Provider): boolean =>
      provider.id === "google" &&
      provider.hasKey &&
      effectiveSettings.geminiUsageScope === "transcription_only",
    [effectiveSettings.geminiUsageScope],
  );

  const selectedChoiceReady = React.useMemo(() => {
    if (selectedBuiltinProvider) {
      return isOnboardingBuiltinProviderReady(selectedBuiltinProvider, effectiveSettings);
    }
    if (choice === "openai-signin") return Boolean(chatGptSelection);
    if (choice === "anthropic" || choice === "openai-key") {
      return (
        validatedHosted?.choice === choice &&
        Boolean(availableChatModel(validatedHosted.provider, effectiveSettings))
      );
    }
    if (choice === "custom") {
      return Boolean(
        savedCustomProvider && availableChatModel(savedCustomProvider, effectiveSettings),
      );
    }
    return Boolean(readyProviderIdRef.current);
  }, [
    chatGptSelection,
    choice,
    effectiveSettings,
    savedCustomProvider,
    selectedBuiltinProvider,
    validatedHosted,
  ]);

  const canContinue = React.useMemo(() => {
    if (!stateReady) return false;
    if (step === "profile") return name.trim().length > 0;
    if (step === "workspace") return true;
    if (selectedBuiltinProvider) {
      return isOnboardingBuiltinProviderReady(selectedBuiltinProvider, effectiveSettings);
    }
    if (!choice) return false;
    if (choice === "openai-signin") return Boolean(chatGptSelection);
    if (choice === "anthropic" || choice === "openai-key") {
      return (
        (validatedHosted?.choice === choice &&
          Boolean(availableChatModel(validatedHosted.provider, effectiveSettings))) ||
        apiKey.trim().length > 0
      );
    }
    if (choice === "lmstudio" || choice === "ollama") return true;
    if (choice === "tailscale") return baseUrl.trim().length > 0;
    if (choice === "custom") {
      return Boolean(
        savedCustomProvider && availableChatModel(savedCustomProvider, effectiveSettings),
      );
    }
    return false;
  }, [
    apiKey,
    baseUrl,
    chatGptSelection,
    choice,
    effectiveSettings,
    name,
    savedCustomProvider,
    selectedBuiltinProvider,
    stateReady,
    step,
    validatedHosted,
  ]);

  const nextBlockedReason = React.useMemo(() => {
    if (!stateReady || step !== "provider" || canContinue) return undefined;
    if (selectedBuiltinProvider) {
      if (needsGoogleChatAccess(selectedBuiltinProvider)) {
        return "Review Google Gemini chat access to continue.";
      }
      return `Finish connecting ${selectedBuiltinProvider.label} to continue.`;
    }
    if (choice === "openai-signin") {
      return "Sign in with ChatGPT to continue, or choose another connection.";
    }
    if (choice === "anthropic" || choice === "openai-key") {
      return "Paste an API key to continue.";
    }
    if (choice === "tailscale") {
      return "Enter the Tailscale server URL to continue.";
    }
    if (choice === "custom") {
      return "Configure and save a custom provider to continue.";
    }
    return "Choose a model connection to continue.";
  }, [canContinue, choice, needsGoogleChatAccess, selectedBuiltinProvider, stateReady, step]);

  const selectProviderChoice = React.useCallback(
    (nextChoice: OnboardingProviderChoice | null) => {
      if (choice !== nextChoice || builtinChoiceId !== null) {
        cancelActiveAuthSession();
        serverCheckGenerationRef.current += 1;
        providerSelectionGenerationRef.current += 1;
        setCheckingServer(false);
      }
      const nextFields = fieldsAfterProviderChoiceChange(choice, nextChoice, { apiKey, baseUrl });
      setApiKey(nextFields.apiKey);
      setBaseUrl(nextFields.baseUrl);
      if (choice !== nextChoice) {
        setValidatedHosted(null);
        setLocalServerModels(null);
      }
      setChoice(nextChoice);
      setBuiltinChoiceId(null);
      setProviderError(null);
    },
    [apiKey, baseUrl, builtinChoiceId, cancelActiveAuthSession, choice],
  );

  const selectBuiltinProvider = React.useCallback(
    (provider: Provider) => {
      if (builtinChoiceId !== provider.id || choice !== null) {
        cancelActiveAuthSession();
        serverCheckGenerationRef.current += 1;
        providerSelectionGenerationRef.current += 1;
        setCheckingServer(false);
      }
      const nextFields = fieldsAfterProviderChoiceChange(choice, null, { apiKey, baseUrl });
      setApiKey(nextFields.apiKey);
      setBaseUrl(nextFields.baseUrl);
      setValidatedHosted(null);
      setLocalServerModels(null);
      setChoice(null);
      setBuiltinChoiceId(provider.id);
      setProviderError(null);
    },
    [apiKey, baseUrl, builtinChoiceId, cancelActiveAuthSession, choice],
  );

  const openGoogleChatAccessDialog = React.useCallback((trigger?: HTMLButtonElement | null) => {
    if (trigger) triggerRef.current = trigger;
    setProviderError(null);
    setGoogleScope("transcription_only");
  }, []);

  const completeProviderStep = React.useCallback(async (providerId: string) => {
    const snapshot = await appApi.setOnboardingProgress("provider", providerId);
    onboardingSnapshotRef.current = snapshot;
    readyProviderIdRef.current = providerId;
    setProviderSkipped(false);
    setIndex(2);
  }, []);

  const confirmExistingConnection = React.useCallback(
    async (
      provider: Pick<Provider, "id" | "label" | "defaultModel" | "models" | "needsKey" | "hasKey">,
    ) => {
      if (savingRef.current) return;
      savingRef.current = true;
      setSaving(true);
      setProviderError(null);
      try {
        const currentSettings = await readCurrentSettings();
        const model = availableChatModel(provider, currentSettings);
        if (!model) {
          throw new Error(
            `This connection has no available chat model. Check model visibility and chat access in ${settingsPathLabel("providers")}.`,
          );
        }
        persistAndSeedModel(provider.id, model);
        await completeProviderStep(provider.id);
      } catch (cause) {
        setProviderError(cause instanceof Error ? cause.message : "Couldn’t use this connection.");
      } finally {
        savingRef.current = false;
        setSaving(false);
      }
    },
    [completeProviderStep, persistAndSeedModel, readCurrentSettings],
  );

  const repairSavedConnection = React.useCallback(
    (provider: Provider, trigger: HTMLButtonElement) => {
      triggerRef.current = trigger;
      setProviderError(null);
      if (
        provider.id === "google" &&
        provider.hasKey &&
        effectiveSettingsRef.current.geminiUsageScope === "transcription_only"
      ) {
        setGoogleScope("transcription_only");
        return;
      }
      if (provider.isBuiltin) {
        if (
          provider.id !== "google" &&
          provider.id !== "openrouter" &&
          !isAcpHarnessProvider(provider.id)
        ) {
          setShowMoreProviders(true);
        }
        selectBuiltinProvider(provider);
        return;
      }
      if (provider.id === "custom:lmstudio" && !provider.needsKey) {
        selectProviderChoice("lmstudio");
        return;
      }
      if (provider.id === "custom:ollama" && !provider.needsKey) {
        selectProviderChoice("ollama");
        return;
      }
      selectProviderChoice("custom");
      setCustomProvider(provider);
    },
    [selectBuiltinProvider, selectProviderChoice],
  );

  const startInlineAuth = React.useCallback(
    async (provider: Provider, authType: PiAuthMethod) => {
      cancelActiveAuthSession();
      const selectionGen = providerSelectionGenerationRef.current;
      setProviderError(null);
      setInlineAuth({
        providerId: provider.id,
        prompt: null,
        value: "",
        message: `Starting ${provider.label} sign-in…`,
        starting: true,
        responding: false,
        authLink: null,
      });

      try {
        const session = createProviderAuthSession(providersApi, provider.id, authType, {
          onPrompt: (nextPrompt) => {
            if (!mountedRef.current) return;
            setInlineAuth((prev) =>
              prev.providerId === provider.id
                ? {
                    ...prev,
                    prompt: nextPrompt,
                    value: "",
                    message: null,
                    starting: false,
                    authLink: nextPrompt.type === "manual_code" ? prev.authLink : null,
                  }
                : prev,
            );
          },
          onEvent: (event) => {
            if (!mountedRef.current) return;
            setInlineAuth((prev) => {
              if (prev.providerId !== provider.id) return prev;
              let nextLink = prev.authLink;
              if (event.type === "auth_url" || event.type === "browser_open_failed") {
                nextLink = event.url;
              } else if (event.type === "device_code") {
                nextLink = event.verificationUri;
              }
              return {
                ...prev,
                message: authEventCopy(event),
                starting: false,
                authLink: nextLink,
              };
            });
          },
          onDone: async (event) => {
            authSessionRef.current = null;
            if (event.cancelled) return;
            try {
              const refreshedList = await providersApi.list();
              queryClient.setQueryData(queryKeys.providers, refreshedList);
              const currentSettings = await readCurrentSettings();
              if (!mountedRef.current || providerSelectionGenerationRef.current !== selectionGen) {
                return;
              }
              const refreshed = refreshedList.find((item) => item.id === provider.id);
              if (
                refreshed?.id === "google" &&
                refreshed.hasKey &&
                currentSettings.geminiUsageScope === "transcription_only"
              ) {
                setInlineAuth((prev) =>
                  prev.providerId === provider.id
                    ? {
                        ...prev,
                        prompt: null,
                        value: "",
                        starting: false,
                        responding: false,
                        message: null,
                      }
                    : prev,
                );
                setGoogleScope("transcription_only");
                return;
              }
              const model = refreshed ? availableChatModel(refreshed, currentSettings) : undefined;
              if (!refreshed || !model) {
                setInlineAuth((prev) =>
                  prev.providerId === provider.id
                    ? {
                        ...prev,
                        prompt: null,
                        starting: false,
                        message: `${provider.label} is connected, but no chat model is available yet.`,
                      }
                    : prev,
                );
                return;
              }
              persistAndSeedModel(refreshed.id, model);
              const snapshot = await appApi.setOnboardingProgress("provider", refreshed.id);
              if (!mountedRef.current || providerSelectionGenerationRef.current !== selectionGen) {
                return;
              }
              onboardingSnapshotRef.current = snapshot;
              readyProviderIdRef.current = refreshed.id;
              setProviderSkipped(false);
              setInlineAuth((prev) =>
                prev.providerId === provider.id
                  ? {
                      ...prev,
                      prompt: null,
                      value: "",
                      starting: false,
                      responding: false,
                      message: null,
                    }
                  : prev,
              );
              if (event.warning) toast.warning(event.warning);
              else toast.success(`${provider.label} connected.`);
            } catch (error) {
              if (mountedRef.current && providerSelectionGenerationRef.current === selectionGen) {
                setInlineAuth((prev) =>
                  prev.providerId === provider.id
                    ? {
                        ...prev,
                        prompt: null,
                        starting: false,
                        message:
                          error instanceof Error
                            ? error.message
                            : "Connected, but provider readiness could not be verified.",
                      }
                    : prev,
                );
              }
            }
          },
          onError: (error) => {
            authSessionRef.current = null;
            if (!mountedRef.current) return;
            setInlineAuth((prev) =>
              prev.providerId === provider.id
                ? {
                    ...prev,
                    prompt: null,
                    starting: false,
                    responding: false,
                    message: error.message,
                  }
                : prev,
            );
          },
        });
        authSessionRef.current = session;
        await session.start();
      } catch (error) {
        authSessionRef.current?.dispose();
        authSessionRef.current = null;
        if (mountedRef.current) {
          setInlineAuth((prev) =>
            prev.providerId === provider.id
              ? {
                  ...prev,
                  starting: false,
                  message:
                    error instanceof Error
                      ? error.message
                      : `Couldn't start ${provider.label} setup.`,
                }
              : prev,
          );
        }
      }
    },
    [cancelActiveAuthSession, persistAndSeedModel, queryClient, readCurrentSettings],
  );

  const respondInlineAuth = React.useCallback(
    async (response: string) => {
      const prompt = inlineAuth.prompt;
      const session = authSessionRef.current;
      if (!prompt || !session?.isCurrentPrompt(prompt.promptId)) return;
      setInlineAuth((prev) => ({ ...prev, responding: true }));
      try {
        await session.respond(prompt.promptId, response);
        if (mountedRef.current) {
          setInlineAuth((prev) => ({
            ...prev,
            prompt: null,
            value: "",
            responding: false,
            message: "Continuing sign-in…",
          }));
        }
      } catch (error) {
        if (mountedRef.current) {
          setInlineAuth((prev) => ({
            ...prev,
            responding: false,
            message: error instanceof Error ? error.message : "Couldn't continue sign-in.",
          }));
        }
      }
    },
    [inlineAuth.prompt],
  );

  const validateHostedApiKey = React.useCallback(
    async (hostedChoice: "openai-key" | "anthropic", advanceOnSuccess: boolean) => {
      if (savingRef.current) return;
      const trimmedKey = apiKey.trim();
      if (!trimmedKey) {
        setProviderError("Paste an API key before continuing.");
        return;
      }
      const providerId = hostedChoice === "openai-key" ? "openai" : "anthropic";
      savingRef.current = true;
      setSaving(true);
      setDiscovering(true);
      setProviderError(null);
      try {
        const validation = await providersApi.validateOnboardingApiKey(providerId, trimmedKey);
        const saved = validation.provider;
        queryClient.setQueryData<Provider[]>(queryKeys.providers, (current) => {
          const without = (current ?? []).filter((item) => item.id !== saved.id);
          return [...without, saved];
        });
        const currentSettings = await readCurrentSettings();
        const model = availableChatModel(saved, currentSettings);
        if (!model) {
          throw new Error(
            `This connection has no available chat model. Check model visibility and chat access in ${settingsPathLabel("providers")}.`,
          );
        }
        persistAndSeedModel(saved.id, model);
        setValidatedHosted({ choice: hostedChoice, provider: saved });
        setProviderSkipped(false);
        const snapshot = await appApi.setOnboardingProgress("provider", saved.id);
        onboardingSnapshotRef.current = snapshot;
        readyProviderIdRef.current = saved.id;
        if (validation.catalogWarning) toast.warning(validation.catalogWarning);
        else toast.success(`${saved.label} credentials accepted.`);
        if (advanceOnSuccess) {
          setApiKey("");
          setIndex(2);
        }
      } catch (error) {
        const message = error instanceof Error ? error.message : "Couldn't validate that API key.";
        setProviderError(message);
      } finally {
        setDiscovering(false);
        savingRef.current = false;
        setSaving(false);
      }
    },
    [apiKey, persistAndSeedModel, queryClient, readCurrentSettings],
  );

  const checkEndpointServer = React.useCallback(
    async (endpointChoice: "lmstudio" | "ollama" | "tailscale") => {
      if (savingRef.current || checkingServer) return;
      if (endpointChoice === "tailscale" && !baseUrl.trim()) {
        setProviderError("Enter the Tailscale model server URL first.");
        return;
      }
      const generation = ++serverCheckGenerationRef.current;
      setCheckingServer(true);
      setProviderError(null);
      setLocalServerModels(null);
      try {
        const isLocalRuntime = endpointChoice === "lmstudio" || endpointChoice === "ollama";
        const currentProviders = isLocalRuntime ? await providersApi.list() : allProviders;
        if (!mountedRef.current || serverCheckGenerationRef.current !== generation) return;
        if (isLocalRuntime) {
          queryClient.setQueryData(queryKeys.providers, currentProviders);
        }
        const draft = makeOnboardingProvider(endpointChoice, baseUrl, currentProviders);
        if (!draft) return;
        const discovery = await providersApi.test(draft);
        if (!mountedRef.current || serverCheckGenerationRef.current !== generation) return;
        const defaultModel = discoveredDefaultModel(draft, discovery);
        if (!defaultModel) {
          setProviderError(
            "Endpoint reached, but no chat models were found. Load one in the server, then try again.",
          );
          return;
        }
        setLocalServerModels(discovery.models.length);
      } catch (error) {
        if (!mountedRef.current || serverCheckGenerationRef.current !== generation) return;
        const title =
          endpointChoice === "lmstudio"
            ? "LM Studio"
            : endpointChoice === "ollama"
              ? "Ollama"
              : "Tailscale custom model";
        setProviderError(
          `Couldn't reach ${title}: ${error instanceof Error ? error.message : String(error)}`,
        );
      } finally {
        if (mountedRef.current && serverCheckGenerationRef.current === generation) {
          setCheckingServer(false);
        }
      }
    },
    [allProviders, baseUrl, checkingServer, queryClient],
  );

  const skipProvider = React.useCallback(() => {
    if (!stateReady || savingRef.current) return;
    cancelActiveAuthSession();
    serverCheckGenerationRef.current += 1;
    providerSelectionGenerationRef.current += 1;
    setCheckingServer(false);
    selectProviderChoice(null);
    setBuiltinChoiceId(null);
    setValidatedHosted(null);
    setLocalServerModels(null);
    setShowMoreProviders(false);
    setGoogleScope(null);
    setProviderSkipped(true);
    readyProviderIdRef.current = null;
    setIndex(2);
  }, [cancelActiveAuthSession, selectProviderChoice, stateReady]);

  const openCustomProviderEditor = React.useCallback(
    (trigger?: HTMLButtonElement | null) => {
      if (trigger) triggerRef.current = trigger;
      setCustomProvider(
        (current) =>
          current ??
          savedCustomProvider ?? {
            id: `custom:${crypto.randomUUID()}`,
            kind: "openai",
            label: "Custom Provider",
            baseUrl: "",
            models: [],
            needsKey: true,
            hasKey: false,
            deployment: "hosted",
          },
      );
    },
    [savedCustomProvider],
  );

  const chooseProjectFolder = React.useCallback(async () => {
    if (pickingFolder || savingRef.current) return;
    setPickingFolder(true);
    try {
      const created = await workspacesApi.createFromFolder();
      if (created) {
        setPickedWorkspace(created);
        await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't open that project folder.");
    } finally {
      setPickingFolder(false);
    }
  }, [pickingFolder, queryClient]);

  const targetWorkspace = pickedWorkspace ?? workspaceCtx?.active ?? null;
  const inheritedSafety = initialStarterSafetyChoice(targetWorkspace);
  const effectiveSafetyChoice: StarterWorkspaceSafetyChoice = safetyTouched
    ? safetyChoice
    : inheritedSafety.choice;

  const next = React.useCallback(async () => {
    if (!canContinue || savingRef.current) return;
    if (step === "workspace" && pickingFolder) return;

    if (step === "profile") {
      savingRef.current = true;
      setSaving(true);
      try {
        const saved = await profileApi.setName(name);
        profileInitializedRef.current = true;
        queryClient.setQueryData(queryKeys.profile, saved);
        const snapshot = await appApi.setOnboardingProgress("profile");
        onboardingSnapshotRef.current = snapshot;
        setIndex(1);
      } catch (error) {
        toast.error(error instanceof Error ? error.message : "Couldn't save your profile name.");
      } finally {
        savingRef.current = false;
        setSaving(false);
      }
      return;
    }

    if (step === "provider") {
      serverCheckGenerationRef.current += 1;
      setCheckingServer(false);
      if (selectedBuiltinProvider) {
        savingRef.current = true;
        setSaving(true);
        try {
          const currentSettings = await readCurrentSettings();
          if (
            selectedBuiltinProvider.id === "google" &&
            selectedBuiltinProvider.hasKey &&
            currentSettings.geminiUsageScope === "transcription_only"
          ) {
            setGoogleScope("transcription_only");
            return;
          }
          const model = availableChatModel(selectedBuiltinProvider, currentSettings);
          if (!model) {
            setProviderError(
              `This connection has no available chat model. Check model visibility and chat access in ${settingsPathLabel("providers")}.`,
            );
            return;
          }
          persistAndSeedModel(selectedBuiltinProvider.id, model);
          await completeProviderStep(selectedBuiltinProvider.id);
        } catch (error) {
          setProviderError(
            error instanceof Error ? error.message : "Couldn't save provider progress.",
          );
        } finally {
          savingRef.current = false;
          setSaving(false);
        }
        return;
      }

      if (!choice) {
        toast.error("Choose a model provider before continuing.");
        return;
      }

      if (choice === "openai-signin") {
        if (!chatGptSelection) {
          setProviderError("Complete ChatGPT sign-in before continuing.");
          return;
        }
        savingRef.current = true;
        setSaving(true);
        try {
          persistAndSeedModel(chatGptSelection.providerId, chatGptSelection.model);
          await completeProviderStep(chatGptSelection.providerId);
        } catch (error) {
          setProviderError(
            error instanceof Error ? error.message : "Couldn't save provider progress.",
          );
        } finally {
          savingRef.current = false;
          setSaving(false);
        }
        return;
      }

      if (choice === "custom") {
        if (savedCustomProvider) {
          savingRef.current = true;
          setSaving(true);
          try {
            const currentSettings = await readCurrentSettings();
            const model = availableChatModel(savedCustomProvider, currentSettings);
            if (!model) {
              setProviderError(
                `This connection has no available chat model. Check model visibility in ${settingsPathLabel("providers")}.`,
              );
              return;
            }
            persistAndSeedModel(savedCustomProvider.id, model);
            await completeProviderStep(savedCustomProvider.id);
          } catch (error) {
            setProviderError(
              error instanceof Error ? error.message : "Couldn't save provider progress.",
            );
          } finally {
            savingRef.current = false;
            setSaving(false);
          }
        } else {
          openCustomProviderEditor();
        }
        return;
      }

      if (choice === "openai-key" || choice === "anthropic") {
        if (
          validatedHosted?.choice === choice &&
          availableChatModel(validatedHosted.provider, effectiveSettings)
        ) {
          setApiKey("");
          setIndex(2);
          return;
        }
        await validateHostedApiKey(choice, true);
        return;
      }

      if (choice === "tailscale" && !baseUrl.trim()) {
        setProviderError("Enter the Tailscale model server URL before continuing.");
        return;
      }

      savingRef.current = true;
      setSaving(true);
      setProviderError(null);
      try {
        const isLocalRuntime = choice === "lmstudio" || choice === "ollama";
        const currentProviders = isLocalRuntime ? await providersApi.list() : allProviders;
        if (isLocalRuntime) {
          queryClient.setQueryData(queryKeys.providers, currentProviders);
        }
        let providerToSave = makeOnboardingProvider(choice, baseUrl, currentProviders);
        if (providerToSave) {
          let discovery: Awaited<ReturnType<typeof providersApi.test>>;
          try {
            setDiscovering(true);
            discovery = await providersApi.test(providerToSave);
          } catch (error) {
            const title =
              choice === "lmstudio"
                ? "LM Studio"
                : choice === "ollama"
                  ? "Ollama"
                  : "Tailscale custom model";
            setProviderError(
              `Couldn't reach ${title}: ${error instanceof Error ? error.message : String(error)}`,
            );
            return;
          } finally {
            setDiscovering(false);
          }
          const defaultModel = discoveredDefaultModel(providerToSave, discovery);
          if (!defaultModel) {
            setProviderError(
              "Endpoint reached, but no chat models were found. Load one in the server, then try again.",
            );
            return;
          }
          providerToSave = {
            ...providerToSave,
            models: discovery.models,
            modelMetadata: discovery.modelMetadata,
            defaultModel,
          };
          const saved = await providersApi.save(providerToSave);
          queryClient.setQueryData<Provider[]>(queryKeys.providers, (current) => {
            const without = (current ?? []).filter((item) => item.id !== saved.id);
            return [...without, saved];
          });
          const currentSettings = await readCurrentSettings();
          const model = availableChatModel(saved, currentSettings);
          if (!model) {
            setProviderError(
              `This connection has no available chat model. Check model visibility in ${settingsPathLabel("providers")}.`,
            );
            return;
          }
          persistAndSeedModel(saved.id, model);
          await completeProviderStep(saved.id);
          toast.success(`${saved.label} added.`);
        }
      } catch (error) {
        setProviderError(error instanceof Error ? error.message : "Couldn't add that provider.");
      } finally {
        setDiscovering(false);
        savingRef.current = false;
        setSaving(false);
      }
      return;
    }

    // Step 3: Starter workspace approvals + finish onboarding
    savingRef.current = true;
    setSaving(true);
    try {
      const activeWorkspace = workspaceCtx?.active;
      const patch = starterWorkspaceApprovalPatch(effectiveSafetyChoice);
      if (pickedWorkspace) {
        const pickedChanged =
          pickedWorkspace.permission !== patch.permission ||
          (pickedWorkspace.approvalMode ?? null) !== patch.approvalMode;
        if (pickedChanged) {
          await workspacesApi.update(pickedWorkspace.id, patch);
        }
        await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
        if (newChatActions) {
          await newChatActions.openNewChatIn(pickedWorkspace.id);
        } else {
          workspaceCtx?.select(pickedWorkspace.id);
        }
      } else if (activeWorkspace) {
        const activeInitial = initialStarterSafetyChoice(activeWorkspace);
        const shouldWriteActive =
          safetyTouched ||
          (!activeInitial.customized &&
            (activeWorkspace.permission !== patch.permission ||
              (activeWorkspace.approvalMode ?? null) !== patch.approvalMode));
        if (shouldWriteActive) {
          await workspacesApi.update(activeWorkspace.id, patch);
          await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
        }
      }

      const verifiedProviderId = providerSkipped
        ? undefined
        : (readyProviderIdRef.current ?? onboardingSnapshotRef.current?.selectedProviderId);
      if (usageShownEnabled) {
        await analyticsApi.markNoticeShown("ok").catch(() => undefined);
      }
      const snapshot = await appApi.setOnboardingOutcome(
        verifiedProviderId ? "completed" : "deferred",
        verifiedProviderId,
      );
      onboardingSnapshotRef.current = snapshot;
      syncOnboardingSettingsCache(snapshot);
      markOnboardingComplete();
      clearLegacyOnboardingCompletion();
      setOpen(false);
      onClosed?.();
      settleOnboardingCheck(false);
      if (botAccessDisclosure === "full") {
        // This press is the go-ahead for the Bot Full access the step named. Every
        // Bot turn, a phone's included, is admitted under this Mac's notice, and a
        // paired phone can't accept it. A review-first choice the step named, or
        // one made since it was read (main keeps it), is never widened here.
        void botsApi
          .acceptFirstBotAccess({
            version: BOT_FULL_ACCESS_NOTICE_VERSION,
            decision: "continue_full",
            confirmedForeground: true,
          })
          .then((notice) => {
            if (notice.acceptedDecision === "customize_first") toast.info(BOT_REVIEW_FIRST_KEPT);
          })
          .catch(() =>
            toast.error("Aiden couldn’t save Bot access. You can set it when you make a Bot."),
          );
      }
      focusRegionWhenShown("composer");
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Aiden couldn't finish onboarding.");
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }, [
    allProviders,
    baseUrl,
    botAccessDisclosure,
    canContinue,
    chatGptSelection,
    choice,
    completeProviderStep,
    effectiveSafetyChoice,
    effectiveSettings,
    name,
    newChatActions,
    onClosed,
    openCustomProviderEditor,
    persistAndSeedModel,
    pickedWorkspace,
    pickingFolder,
    providerSkipped,
    queryClient,
    readCurrentSettings,
    safetyTouched,
    savedCustomProvider,
    selectedBuiltinProvider,
    step,
    syncOnboardingSettingsCache,
    usageShownEnabled,
    validateHostedApiKey,
    validatedHosted,
    workspaceCtx,
  ]);

  // Cmd+Enter / Ctrl+Enter advances when enabled and no sub-dialog is open.
  React.useEffect(() => {
    if (!open || !stateReady) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.key !== "Enter") return;
      if (!canContinue || savingRef.current || customProvider !== null || googleScope !== null) {
        return;
      }
      // A sub-dialog, menu or popover over the setup gate keeps its own Enter.
      if (!onboardingLayerRef.current?.isTop()) return;
      event.preventDefault();
      void next();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [canContinue, customProvider, googleScope, next, open, stateReady]);

  if (!open) return onClosed ? null : usageNoticeEligible ? <UsageDataNotice /> : null;

  const selectedPreset =
    appearance.light.preset !== "custom" && appearance.light.preset === appearance.dark.preset
      ? appearance.light.preset
      : null;

  const trimmedSearch = providerSearch.trim().toLowerCase();
  const matchesSearch = (terms: readonly string[]) =>
    !trimmedSearch || terms.some((term) => term.toLowerCase().includes(trimmedSearch));

  const featuredGroupBuiltinIds = new Set<string>([
    "google",
    "openrouter",
    ...(antigravityProvider ? [antigravityProvider.id] : []),
  ]);
  const filteredMoreBuiltins = moreProviders.filter((provider) => {
    if (!trimmedSearch && featuredGroupBuiltinIds.has(provider.id)) return false;
    return matchesSearch([provider.label, provider.id]);
  });

  const showCodexQuickPick =
    Boolean(codexProvider && availableChatModel(codexProvider, effectiveSettings)) &&
    !existingConnections.some(
      (provider) => provider.id === "openai" && availableChatModel(provider, effectiveSettings),
    );
  const showSavedConnections = existingConnections.length > 0 || showCodexQuickPick;
  const safetyOptions = starterSafetyOptions(computerNoun);

  const renderLocalDraftControls = (localChoice: "lmstudio" | "ollama") => {
    const draftBaseUrl =
      makeOnboardingProvider(localChoice, "", allProviders)?.baseUrl ??
      (localChoice === "lmstudio" ? "http://127.0.0.1:1234/v1" : "http://127.0.0.1:11434/v1");
    return (
      <div className="space-y-2.5">
        <div className="flex items-center gap-2 max-[480px]:flex-col max-[480px]:items-stretch">
          <Input
            aria-label="Server URL"
            className="flex-1"
            disabled={saving || checkingServer}
            value={baseUrl}
            placeholder={draftBaseUrl}
            onChange={(event) => {
              serverCheckGenerationRef.current += 1;
              setCheckingServer(false);
              setBaseUrl(event.currentTarget.value);
              setLocalServerModels(null);
              setProviderError(null);
            }}
          />
          <Button
            size="small"
            variant="muted"
            disabled={saving || checkingServer}
            onClick={() => void checkEndpointServer(localChoice)}
          >
            {checkingServer ? (
              <>
                <LoaderCircle className="size-3.5 motion-safe:animate-spin" aria-hidden="true" />
                Checking…
              </>
            ) : (
              "Check server"
            )}
          </Button>
        </div>
        {localServerModels !== null ? (
          <div className="flex items-center gap-2 rounded-control bg-status-green-surface px-3 py-2">
            <Check className="size-3.5 shrink-0 text-status-green" aria-hidden="true" />
            <Text variant="small" className="text-status-green">
              Server reachable — {localServerModels} model
              {localServerModels === 1 ? "" : "s"} found.
            </Text>
          </div>
        ) : null}
      </div>
    );
  };

  const renderHostedKeyControls = (hostedChoice: "openai-key" | "anthropic") => {
    const verified = validatedHosted?.choice === hostedChoice ? validatedHosted.provider : null;
    return (
      <div className="space-y-2.5">
        <div className="flex items-center gap-2 max-[480px]:flex-col max-[480px]:items-stretch">
          <Input
            aria-label="API key"
            type="password"
            className="flex-1"
            disabled={saving}
            value={apiKey}
            placeholder="Paste your API key"
            onChange={(event) => {
              setApiKey(event.currentTarget.value);
              if (validatedHosted?.choice === hostedChoice) {
                setValidatedHosted(null);
              }
              setProviderError(null);
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter" && apiKey.trim() && !saving) {
                event.preventDefault();
                void validateHostedApiKey(hostedChoice, true);
              }
            }}
          />
          <Button
            size="small"
            variant="muted"
            disabled={saving || !apiKey.trim()}
            onClick={() => void validateHostedApiKey(hostedChoice, false)}
          >
            {discovering ? (
              <>
                <LoaderCircle className="size-3.5 motion-safe:animate-spin" aria-hidden="true" />
                Validating…
              </>
            ) : (
              "Validate key"
            )}
          </Button>
        </div>
        {verified ? (
          <div className="flex items-center gap-2 rounded-control bg-status-green-surface px-3 py-2">
            <Check className="size-3.5 shrink-0 text-status-green" aria-hidden="true" />
            <Text variant="small" className="text-status-green">
              Key verified — {verified.models.length} model
              {verified.models.length === 1 ? "" : "s"} available.
            </Text>
          </div>
        ) : null}
      </div>
    );
  };

  const primaryButtonLabel =
    discovering && (choice === "openai-key" || choice === "anthropic")
      ? "Validating key…"
      : discovering
        ? "Discovering models…"
        : saving && step === "provider"
          ? "Connecting…"
          : step === "workspace"
            ? "Start using Aiden"
            : "Continue";

  return (
    <OnboardingDialogShell
      checking={!stateReady && !onboardingLoadError}
      layerRef={onboardingLayerRef}
    >
      <section
        aria-busy={saving || undefined}
        aria-label="Set up Aiden"
        className="flex h-full min-h-0 w-full flex-col"
      >
        <header
          style={{
            paddingLeft: Math.max(leadingClusterOffset(windowChrome), windowControlsInset + 12),
            paddingRight: Math.max(leadingClusterOffset(windowChrome), windowControlsInset + 12),
          }}
          className="drag-region grid h-13 shrink-0 grid-cols-[1fr_auto_1fr] items-center gap-3"
        >
          <div />
          <ol aria-label="Setup steps" className="flex items-center gap-2 text-small">
            {steps.map((item, itemIndex) => {
              const active = itemIndex === index;
              const completed = itemIndex < index;
              return (
                <React.Fragment key={item}>
                  {itemIndex > 0 ? (
                    <span aria-hidden="true" className="text-quaternary select-none">
                      ·
                    </span>
                  ) : null}
                  <li
                    aria-current={active ? "step" : undefined}
                    className="flex items-center gap-1.5 whitespace-nowrap"
                  >
                    <span
                      className={`grid size-5 shrink-0 place-items-center rounded-pill text-mini font-semibold tabular-nums ${
                        active
                          ? "bg-fill-accent text-fill-accent-foreground"
                          : completed
                            ? "bg-control text-primary"
                            : "bg-well text-tertiary"
                      }`}
                    >
                      {completed ? <Check className="size-3" aria-hidden="true" /> : itemIndex + 1}
                    </span>
                    <Text
                      variant={active ? "small-strong" : "small"}
                      color={active ? "primary" : "tertiary"}
                      className="max-[560px]:hidden"
                    >
                      {stepLabels[item]}
                    </Text>
                  </li>
                </React.Fragment>
              );
            })}
          </ol>
          <div className="flex justify-end">
            {step === "provider" ? (
              <Button
                className="no-drag relative z-10"
                size="small"
                variant="transparent"
                disabled={!stateReady || saving}
                onClick={skipProvider}
              >
                Skip provider
              </Button>
            ) : null}
          </div>
        </header>

        <main className="flex min-h-0 flex-1 flex-col justify-center overflow-hidden px-5 py-4">
          <div
            className={`mx-auto flex max-h-full min-h-0 w-full flex-col transition-[max-width] duration-(--motion-large-duration) ease-emphasized motion-reduce:transition-none ${
              step === "provider" ? "max-w-[740px]" : "max-w-[540px]"
            }`}
          >
            <div className="flex max-h-full min-h-0 flex-col overflow-hidden rounded-card bg-popover shadow-popover">
              <div
                ref={scrollContainerRef}
                data-onboarding-scroll
                className="min-h-0 overflow-y-auto overscroll-contain px-6 pt-5 pb-4"
              >
                {onboardingLoadError ? (
                  <div role="alert" className="mb-4 rounded-card bg-status-red-surface p-3.5">
                    <Text variant="small" color="status-red" className="block">
                      {onboardingLoadError}
                    </Text>
                    <Button
                      className="mt-2.5"
                      size="small"
                      variant="filled"
                      onClick={() => void loadOnboarding()}
                    >
                      Try again
                    </Button>
                  </div>
                ) : null}

                {!stateReady && !onboardingLoadError ? (
                  <div
                    className="grid min-h-48 place-items-center"
                    role="status"
                    aria-live="polite"
                  >
                    <div className="flex items-center gap-2 text-secondary">
                      <LoaderCircle
                        className="size-4 motion-safe:animate-spin"
                        aria-hidden="true"
                      />
                      <Text variant="small" color="secondary">
                        Checking setup…
                      </Text>
                    </div>
                  </div>
                ) : null}

                {stateReady && step === "profile" ? (
                  <div className="space-y-5">
                    <div>
                      <Text
                        as="h2"
                        tabIndex={-1}
                        variant="heading1"
                        className="block text-heading2 outline-none"
                      >
                        Welcome to Aiden
                      </Text>
                      <Text as="p" variant="small" color="secondary" className="mt-1 block">
                        Set your name and pick a look for your workspace.
                      </Text>
                    </div>

                    <div>
                      <label className="block">
                        <Text variant="small-strong" className="block">
                          Your name
                        </Text>
                        <Input
                          className="mt-1.5 h-10"
                          disabled={saving}
                          value={name}
                          maxLength={80}
                          placeholder="Your name"
                          onChange={(event) => setName(event.currentTarget.value)}
                          onKeyDown={(event) => {
                            if (event.key === "Enter" && !event.metaKey && !event.ctrlKey) {
                              void next();
                            }
                          }}
                        />
                      </label>
                      <div className="mt-2 flex items-center gap-1.5 text-secondary">
                        <Lock className="size-3.5 shrink-0 text-tertiary" aria-hidden="true" />
                        <Text variant="small" color="secondary">
                          Stored locally on this {computerNoun}
                        </Text>
                      </div>
                    </div>

                    <div className="space-y-3">
                      <div className="flex items-center justify-between gap-3">
                        <Text variant="small-strong">Appearance</Text>
                      </div>
                      <OnboardingThemeModePicker
                        value={appearance.mode}
                        onChange={changeAppearanceMode}
                      />
                      <OnboardingThemePresetGrid
                        value={selectedPreset}
                        onChange={changeAppearancePreset}
                      />
                    </div>

                    <UsageDataOnboardingRow onDisplay={handleUsageDisplay} />
                  </div>
                ) : null}

                {stateReady && step === "provider" && onboardingModules ? (
                  <div className="space-y-3">
                    <div className="space-y-2">
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div className="min-w-0">
                          <Text
                            as="h2"
                            tabIndex={-1}
                            variant="heading1"
                            className="block text-heading2 outline-none"
                          >
                            Connect your AI
                          </Text>
                          <Text as="p" variant="small" color="secondary" className="mt-0.5 block">
                            Sign in, paste an API key, or connect a local model server.
                          </Text>
                        </div>
                        <Button
                          size="small"
                          variant="transparent"
                          aria-expanded={showPrivacyNotes}
                          aria-controls="onboarding-privacy-notes"
                          className="shrink-0 text-secondary hover:text-primary"
                          onClick={() => setShowPrivacyNotes((visible) => !visible)}
                        >
                          Privacy &amp; billing notes
                          <ChevronDown
                            aria-hidden="true"
                            className={`size-3.5 shrink-0 text-tertiary transition-transform duration-(--motion-duration) ease-standard ${
                              showPrivacyNotes ? "rotate-180" : ""
                            }`}
                          />
                        </Button>
                      </div>
                      {showPrivacyNotes ? (
                        <div
                          id="onboarding-privacy-notes"
                          className="space-y-1.5 rounded-card bg-well px-3.5 py-2.5"
                        >
                          <Text
                            as="p"
                            variant="small"
                            color="secondary"
                            className="block leading-5"
                            data-onboarding-tts-privacy
                          >
                            Read aloud is separate and off by default. Configure it later in{" "}
                            {settingsPathLabel("tts")}. Pressing the speaker sends the latest
                            response text to Google, even for local-model replies; Google charges
                            may apply. Paired phones and tablets use this {computerNoun}’s setup;
                            they cannot enable or configure Read aloud themselves. This setup screen
                            does not send speech requests.
                          </Text>
                          <Text
                            as="p"
                            variant="small"
                            color="secondary"
                            className="block leading-5"
                          >
                            {settingsPathLabel("limits")} offers optional prompt cache warming. It
                            is off by default; enabling it allows paid refresh requests during
                            active Aiden Agent chats when estimated savings justify the cost.
                          </Text>
                          <Text
                            as="p"
                            variant="small"
                            color="secondary"
                            className="block leading-5"
                          >
                            Image generation uses separate keys configured in{" "}
                            {settingsPathLabel("imageGeneration")}. Your chat connection here is
                            never used for images.
                          </Text>
                        </div>
                      ) : null}
                    </div>

                    {showSavedConnections ? (
                      <div
                        className="flex flex-wrap items-center gap-1.5"
                        data-onboarding-saved-connections
                      >
                        <Text
                          as="h3"
                          variant="small-strong"
                          color="tertiary"
                          className="mr-1 shrink-0"
                        >
                          Saved
                        </Text>
                        {existingConnections.map((provider) => {
                          const ready = Boolean(availableChatModel(provider, effectiveSettings));
                          const reviewGoogle = !ready && needsGoogleChatAccess(provider);
                          const ariaLabel = ready
                            ? `Use this connection: ${provider.label}`
                            : reviewGoogle
                              ? `Review chat access: ${provider.label}`
                              : `Finish connection: ${provider.label}`;
                          return (
                            <Button
                              key={provider.id}
                              variant="filled"
                              size="small"
                              aria-label={ariaLabel}
                              className="h-8 gap-1.5 px-2.5 text-small"
                              disabled={saving}
                              onClick={(event) => {
                                if (ready) {
                                  void confirmExistingConnection(provider);
                                } else {
                                  repairSavedConnection(provider, event.currentTarget);
                                }
                              }}
                            >
                              <ProviderIcon
                                providerId={provider.id}
                                providerLabel={provider.label}
                                className="size-3.5 shrink-0"
                              />
                              <span>
                                {provider.label}
                                {ready ? "" : reviewGoogle ? " · Review" : " · Finish"}
                              </span>
                            </Button>
                          );
                        })}
                        {showCodexQuickPick && codexProvider ? (
                          <Button
                            variant="filled"
                            size="small"
                            aria-label="Use this connection: ChatGPT / Codex"
                            className="h-8 gap-1.5 px-2.5 text-small"
                            disabled={saving}
                            onClick={() => void confirmExistingConnection(codexProvider)}
                          >
                            <ProviderIcon
                              providerId="openai-codex"
                              providerLabel="ChatGPT / Codex"
                              className="size-3.5 shrink-0"
                            />
                            <span>ChatGPT / Codex</span>
                          </Button>
                        ) : null}
                      </div>
                    ) : null}

                    {/* Group 1 — Sign in */}
                    <div>
                      <Text
                        as="h3"
                        variant="small-strong"
                        color="tertiary"
                        className="mb-1.5 block px-1"
                      >
                        Sign in
                      </Text>
                      <div className="grid grid-cols-2 grid-flow-row-dense gap-2 max-[560px]:grid-cols-1">
                        <ProviderChoiceCard
                          selected={choice === "openai-signin"}
                          ready={Boolean(chatGptSelection)}
                          disabled={saving}
                          iconProviderId="openai-codex"
                          title="ChatGPT"
                          description="Sign in with OpenAI or Codex"
                          onSelect={() =>
                            selectProviderChoice(
                              choice === "openai-signin" ? null : "openai-signin",
                            )
                          }
                        >
                          <div className="space-y-2.5">
                            {chatGptSelection ? (
                              <div className="flex items-center gap-2 rounded-control bg-status-green-surface px-3 py-1.5">
                                <Check
                                  className="size-3.5 shrink-0 text-status-green"
                                  aria-hidden="true"
                                />
                                <Text variant="small" className="text-status-green">
                                  Connected and ready ({chatGptSelection.model}).
                                </Text>
                              </div>
                            ) : null}
                            <OnboardingOpenAiLogin
                              available={
                                openAiLoginProvider?.authMethods?.some(
                                  (method) => method.type === "oauth" && method.canLogin,
                                ) === true
                              }
                              disabled={
                                saving ||
                                (inlineAuth.providerId === "openai" && inlineAuth.starting)
                              }
                              onConnect={() => {
                                if (openAiLoginProvider) {
                                  void startInlineAuth(openAiLoginProvider, "oauth");
                                }
                              }}
                            />
                            {openAiLoginProvider &&
                            inlineAuth.providerId === openAiLoginProvider.id ? (
                              <InlineBuiltinAuthBody
                                modules={onboardingModules}
                                provider={openAiLoginProvider}
                                settings={effectiveSettings}
                                authState={inlineAuth}
                                onStart={(provider, method) =>
                                  void startInlineAuth(provider, method)
                                }
                                onValueChange={(value) =>
                                  setInlineAuth((prev) => ({ ...prev, value }))
                                }
                                onRespond={(response) => void respondInlineAuth(response)}
                                hideMethodList
                              />
                            ) : null}
                            <div className="border-t border-separator pt-2.5">
                              <onboardingModules.CodexProviderSettings layer="onboarding" compact />
                            </div>
                            {codexProvider &&
                            !availableChatModel(codexProvider, effectiveSettings) ? (
                              <details className="rounded-control bg-popover p-2.5">
                                <summary className="text-small-strong">
                                  Advanced model visibility
                                </summary>
                                <div className="mt-2">
                                  <onboardingModules.ProviderModelVisibility
                                    provider={codexProvider}
                                  />
                                </div>
                              </details>
                            ) : null}
                          </div>
                        </ProviderChoiceCard>

                        {antigravityProvider ? (
                          <ProviderChoiceCard
                            selected={builtinChoiceId === antigravityProvider.id}
                            ready={isOnboardingBuiltinProviderReady(
                              antigravityProvider,
                              effectiveSettings,
                            )}
                            disabled={
                              saving ||
                              !canConfigureOnboardingBuiltinProvider(
                                antigravityProvider,
                                effectiveSettings,
                              )
                            }
                            iconProviderId={antigravityProvider.id}
                            title={antigravityProvider.label}
                            description={onboardingBuiltinProviderSetupLabel(
                              antigravityProvider,
                              effectiveSettings,
                            )}
                            onSelect={() =>
                              builtinChoiceId === antigravityProvider.id
                                ? selectProviderChoice(null)
                                : selectBuiltinProvider(antigravityProvider)
                            }
                          >
                            <InlineBuiltinAuthBody
                              modules={onboardingModules}
                              provider={antigravityProvider}
                              settings={effectiveSettings}
                              authState={inlineAuth}
                              onStart={(provider, method) => void startInlineAuth(provider, method)}
                              onValueChange={(value) =>
                                setInlineAuth((prev) => ({ ...prev, value }))
                              }
                              onRespond={(response) => void respondInlineAuth(response)}
                            />
                          </ProviderChoiceCard>
                        ) : null}
                      </div>
                    </div>

                    {/* Group 2 — API Keys (BYOK) */}
                    <div>
                      <Text
                        as="h3"
                        variant="small-strong"
                        color="tertiary"
                        className="mb-1.5 block px-1"
                      >
                        API keys
                      </Text>
                      <div className="grid grid-cols-2 grid-flow-row-dense gap-2 max-[560px]:grid-cols-1">
                        <ProviderChoiceCard
                          selected={choice === "anthropic"}
                          ready={
                            validatedHosted?.choice === "anthropic" &&
                            Boolean(availableChatModel(validatedHosted.provider, effectiveSettings))
                          }
                          disabled={saving}
                          iconProviderId="anthropic"
                          title="Anthropic API key"
                          description="Use Claude with your API key"
                          onSelect={() =>
                            selectProviderChoice(choice === "anthropic" ? null : "anthropic")
                          }
                        >
                          {renderHostedKeyControls("anthropic")}
                        </ProviderChoiceCard>

                        <ProviderChoiceCard
                          selected={choice === "openai-key"}
                          ready={
                            validatedHosted?.choice === "openai-key" &&
                            Boolean(availableChatModel(validatedHosted.provider, effectiveSettings))
                          }
                          disabled={saving}
                          iconProviderId="openai"
                          title="OpenAI API key"
                          description="Use GPT models with your API key"
                          onSelect={() =>
                            selectProviderChoice(choice === "openai-key" ? null : "openai-key")
                          }
                        >
                          {renderHostedKeyControls("openai-key")}
                        </ProviderChoiceCard>

                        {googleProvider ? (
                          <ProviderChoiceCard
                            selected={builtinChoiceId === googleProvider.id}
                            ready={isOnboardingBuiltinProviderReady(
                              googleProvider,
                              effectiveSettings,
                            )}
                            disabled={
                              saving ||
                              !canConfigureOnboardingBuiltinProvider(
                                googleProvider,
                                effectiveSettings,
                              )
                            }
                            iconProviderId={googleProvider.id}
                            title={googleProvider.label}
                            description={onboardingBuiltinProviderSetupLabel(
                              googleProvider,
                              effectiveSettings,
                            )}
                            onSelect={() =>
                              builtinChoiceId === googleProvider.id
                                ? selectProviderChoice(null)
                                : selectBuiltinProvider(googleProvider)
                            }
                          >
                            <InlineBuiltinAuthBody
                              modules={onboardingModules}
                              provider={googleProvider}
                              settings={effectiveSettings}
                              authState={inlineAuth}
                              onStart={(provider, method) => void startInlineAuth(provider, method)}
                              onValueChange={(value) =>
                                setInlineAuth((prev) => ({ ...prev, value }))
                              }
                              onRespond={(response) => void respondInlineAuth(response)}
                              onReviewGoogleChatAccess={openGoogleChatAccessDialog}
                            />
                          </ProviderChoiceCard>
                        ) : null}

                        {openRouterProvider ? (
                          <ProviderChoiceCard
                            selected={builtinChoiceId === openRouterProvider.id}
                            ready={isOnboardingBuiltinProviderReady(
                              openRouterProvider,
                              effectiveSettings,
                            )}
                            disabled={
                              saving ||
                              !canConfigureOnboardingBuiltinProvider(
                                openRouterProvider,
                                effectiveSettings,
                              )
                            }
                            iconProviderId={openRouterProvider.id}
                            title={openRouterProvider.label}
                            description={onboardingBuiltinProviderSetupLabel(
                              openRouterProvider,
                              effectiveSettings,
                            )}
                            onSelect={() =>
                              builtinChoiceId === openRouterProvider.id
                                ? selectProviderChoice(null)
                                : selectBuiltinProvider(openRouterProvider)
                            }
                          >
                            <InlineBuiltinAuthBody
                              modules={onboardingModules}
                              provider={openRouterProvider}
                              settings={effectiveSettings}
                              authState={inlineAuth}
                              onStart={(provider, method) => void startInlineAuth(provider, method)}
                              onValueChange={(value) =>
                                setInlineAuth((prev) => ({ ...prev, value }))
                              }
                              onRespond={(response) => void respondInlineAuth(response)}
                            />
                          </ProviderChoiceCard>
                        ) : null}
                      </div>
                    </div>

                    {/* Group 3 — Local & Private Models */}
                    <div>
                      <Text
                        as="h3"
                        variant="small-strong"
                        color="tertiary"
                        className="mb-1.5 block px-1"
                      >
                        Local &amp; private models
                      </Text>
                      <div className="grid grid-cols-2 grid-flow-row-dense gap-2 max-[560px]:grid-cols-1">
                        <ProviderChoiceCard
                          selected={choice === "lmstudio"}
                          disabled={saving}
                          iconProviderId="lmstudio"
                          title="LM Studio"
                          description="Use models running in LM Studio"
                          onSelect={() =>
                            selectProviderChoice(choice === "lmstudio" ? null : "lmstudio")
                          }
                        >
                          {renderLocalDraftControls("lmstudio")}
                        </ProviderChoiceCard>

                        <ProviderChoiceCard
                          selected={choice === "ollama"}
                          disabled={saving}
                          iconProviderId="ollama"
                          title="Ollama"
                          description="Use models running in Ollama"
                          onSelect={() =>
                            selectProviderChoice(choice === "ollama" ? null : "ollama")
                          }
                        >
                          {renderLocalDraftControls("ollama")}
                        </ProviderChoiceCard>
                      </div>
                    </div>

                    {/* Group 4 — More providers & custom endpoints */}
                    <div>
                      <button
                        data-onboarding-more-provider-trigger
                        type="button"
                        disabled={saving}
                        aria-controls="onboarding-more-providers"
                        aria-expanded={showMoreProviders}
                        className="flex w-full items-center gap-2.5 rounded-button bg-well px-3 py-2 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-control"
                        onClick={() => setShowMoreProviders((visible) => !visible)}
                      >
                        <span
                          aria-hidden="true"
                          className="grid size-7 shrink-0 place-items-center rounded-menu bg-popover text-secondary shadow-control"
                        >
                          <Blocks className="size-4" />
                        </span>
                        <span className="min-w-0 flex-1">
                          <Text variant="small-strong" truncate className="block">
                            More providers &amp; custom endpoints
                          </Text>
                          <Text variant="small" color="secondary" truncate className="block">
                            {providers.isLoading
                              ? "Loading provider catalog…"
                              : selectedBuiltinProvider &&
                                  !featuredGroupBuiltinIds.has(selectedBuiltinProvider.id)
                                ? `${selectedBuiltinProvider.label} selected`
                                : "Tailscale, OpenAI-compatible servers, and additional providers"}
                          </Text>
                        </span>
                        <ChevronDown
                          aria-hidden="true"
                          className={`size-4 shrink-0 text-tertiary transition-transform duration-(--motion-duration) ease-standard ${
                            showMoreProviders ? "rotate-180" : ""
                          }`}
                        />
                      </button>

                      {showMoreProviders ? (
                        <div
                          id="onboarding-more-providers"
                          data-onboarding-more-providers
                          className="mt-2 space-y-2"
                        >
                          <Input
                            aria-label="Search providers"
                            placeholder="Search providers…"
                            value={providerSearch}
                            onChange={(event) => setProviderSearch(event.currentTarget.value)}
                          />

                          {providers.isLoading && moreProviders.length === 0 ? (
                            <Text variant="small" color="secondary" className="block px-2 py-2">
                              Loading provider catalog…
                            </Text>
                          ) : providers.isError && moreProviders.length === 0 ? (
                            <div
                              role="alert"
                              className="flex items-center justify-between gap-3 rounded-card bg-well px-3 py-2"
                            >
                              <Text variant="small" color="secondary">
                                Additional providers could not be loaded.
                              </Text>
                              <Button
                                variant="filled"
                                size="small"
                                onClick={() => void providers.refetch()}
                              >
                                Try again
                              </Button>
                            </div>
                          ) : (
                            <div className="grid grid-cols-2 grid-flow-row-dense gap-2 max-[560px]:grid-cols-1">
                              {matchesSearch(["Tailscale custom model", "tailscale", "private"]) ? (
                                <ProviderChoiceCard
                                  selected={choice === "tailscale"}
                                  disabled={saving}
                                  iconProviderId="tailscale"
                                  title="Tailscale custom model"
                                  description="Connect a private model server over your tailnet."
                                  onSelect={() =>
                                    selectProviderChoice(
                                      choice === "tailscale" ? null : "tailscale",
                                    )
                                  }
                                >
                                  <div className="space-y-2.5">
                                    <div className="flex items-center gap-2 max-[480px]:flex-col max-[480px]:items-stretch">
                                      <Input
                                        aria-label="Tailscale server URL"
                                        className="flex-1"
                                        disabled={saving || checkingServer}
                                        value={baseUrl}
                                        placeholder="http://model.tailnet.ts.net:11434/v1"
                                        onChange={(event) => {
                                          setBaseUrl(event.currentTarget.value);
                                          setLocalServerModels(null);
                                          setProviderError(null);
                                        }}
                                      />
                                      <Button
                                        size="small"
                                        variant="muted"
                                        disabled={saving || checkingServer || !baseUrl.trim()}
                                        onClick={() => void checkEndpointServer("tailscale")}
                                      >
                                        {checkingServer ? "Checking…" : "Check server"}
                                      </Button>
                                    </div>
                                    {localServerModels !== null ? (
                                      <div className="flex items-center gap-2 rounded-control bg-status-green-surface px-3 py-2">
                                        <Check
                                          className="size-3.5 shrink-0 text-status-green"
                                          aria-hidden="true"
                                        />
                                        <Text variant="small" className="text-status-green">
                                          Server reachable — {localServerModels} model
                                          {localServerModels === 1 ? "" : "s"} found.
                                        </Text>
                                      </div>
                                    ) : null}
                                  </div>
                                </ProviderChoiceCard>
                              ) : null}

                              {matchesSearch(["Other Custom Provider", "custom", "endpoint"]) ? (
                                <ProviderChoiceCard
                                  selected={choice === "custom"}
                                  ready={Boolean(
                                    savedCustomProvider &&
                                    availableChatModel(savedCustomProvider, effectiveSettings),
                                  )}
                                  disabled={saving}
                                  title="Other Custom Provider"
                                  description="Connect any OpenAI- or Anthropic-compatible endpoint."
                                  onSelect={() => {
                                    selectProviderChoice("custom");
                                    openCustomProviderEditor();
                                  }}
                                >
                                  <div className="flex items-center justify-between gap-2">
                                    <Text variant="small" color="secondary">
                                      {savedCustomProvider
                                        ? `${savedCustomProvider.label} ready (${savedCustomProvider.models.length} model${savedCustomProvider.models.length === 1 ? "" : "s"}).`
                                        : "Configure your endpoint URL, credentials, and default model."}
                                    </Text>
                                    <Button
                                      size="small"
                                      variant="muted"
                                      disabled={saving}
                                      onClick={(event) =>
                                        openCustomProviderEditor(event.currentTarget)
                                      }
                                    >
                                      {savedCustomProvider ? "Edit…" : "Configure…"}
                                    </Button>
                                  </div>
                                </ProviderChoiceCard>
                              ) : null}

                              {filteredMoreBuiltins.map((provider) => {
                                const canChoose = canConfigureOnboardingBuiltinProvider(
                                  provider,
                                  effectiveSettings,
                                );
                                const isSelected = builtinChoiceId === provider.id;
                                return (
                                  <ProviderChoiceCard
                                    key={provider.id}
                                    selected={isSelected}
                                    ready={isOnboardingBuiltinProviderReady(
                                      provider,
                                      effectiveSettings,
                                    )}
                                    disabled={!canChoose || saving}
                                    iconProviderId={provider.id}
                                    title={provider.label}
                                    description={onboardingBuiltinProviderSetupLabel(
                                      provider,
                                      effectiveSettings,
                                    )}
                                    onSelect={() =>
                                      isSelected
                                        ? selectProviderChoice(null)
                                        : selectBuiltinProvider(provider)
                                    }
                                  >
                                    <InlineBuiltinAuthBody
                                      modules={onboardingModules}
                                      provider={provider}
                                      settings={effectiveSettings}
                                      authState={inlineAuth}
                                      onStart={(target, method) =>
                                        void startInlineAuth(target, method)
                                      }
                                      onValueChange={(value) =>
                                        setInlineAuth((prev) => ({ ...prev, value }))
                                      }
                                      onRespond={(response) => void respondInlineAuth(response)}
                                      onReviewGoogleChatAccess={openGoogleChatAccessDialog}
                                    />
                                  </ProviderChoiceCard>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      ) : null}
                    </div>

                    {providerError ? (
                      <div
                        role="alert"
                        className="rounded-card bg-status-red-surface px-3.5 py-2.5"
                      >
                        <Text variant="small" color="status-red" className="block">
                          {providerError}
                        </Text>
                      </div>
                    ) : null}
                  </div>
                ) : null}

                {stateReady && step === "workspace" ? (
                  <div className="space-y-5">
                    <div>
                      <Text
                        as="h2"
                        tabIndex={-1}
                        variant="heading1"
                        className="block text-heading2 outline-none"
                      >
                        Project folder &amp; safety
                      </Text>
                      <Text as="p" variant="small" color="secondary" className="mt-1 block">
                        Configure your starter chat. Future folders follow{" "}
                        {settingsPathLabel("approvals")} unless customized.
                      </Text>
                    </div>

                    {providerSkipped && !selectedChoiceReady ? (
                      <div role="status" className="rounded-card bg-well px-3.5 py-2.5">
                        <Text variant="small" color="secondary" className="block">
                          Provider setup skipped — connect a provider anytime in{" "}
                          {settingsPathLabel("providers")}.
                        </Text>
                      </div>
                    ) : null}

                    <div className="space-y-1.5">
                      <Text variant="small-strong" className="block">
                        Project folder (optional)
                      </Text>
                      <div className="flex items-center justify-between gap-3 rounded-card bg-well px-3.5 py-3">
                        <div className="flex min-w-0 items-center gap-2.5">
                          <FolderOpen
                            className="size-4.5 shrink-0 text-secondary"
                            aria-hidden="true"
                          />
                          <div className="min-w-0">
                            {pickedWorkspace ? (
                              <>
                                <Text variant="small-strong" truncate className="block">
                                  {pickedWorkspace.name}
                                </Text>
                                {pickedWorkspace.folderPath ? (
                                  <Text
                                    variant="small"
                                    color="tertiary"
                                    truncate
                                    className="mt-0.5 block"
                                  >
                                    {pickedWorkspace.folderPath}
                                  </Text>
                                ) : null}
                              </>
                            ) : (
                              <Text variant="small" color="secondary" className="block">
                                No folder selected (general chat)
                              </Text>
                            )}
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {pickedWorkspace ? (
                            <>
                              <Button
                                size="small"
                                variant="muted"
                                disabled={saving || pickingFolder}
                                onClick={() => void chooseProjectFolder()}
                              >
                                Change…
                              </Button>
                              <Button
                                size="small"
                                variant="transparent"
                                disabled={saving || pickingFolder}
                                onClick={() => setPickedWorkspace(null)}
                              >
                                Clear
                              </Button>
                            </>
                          ) : (
                            <Button
                              size="small"
                              variant="muted"
                              disabled={saving || pickingFolder}
                              onClick={() => void chooseProjectFolder()}
                            >
                              Choose folder…
                            </Button>
                          )}
                        </div>
                      </div>
                    </div>

                    <div className="space-y-2">
                      <Text variant="small-strong" className="block">
                        Starter workspace approvals
                      </Text>
                      <div
                        role="radiogroup"
                        aria-label="Starter workspace approvals"
                        className="space-y-2"
                      >
                        {safetyOptions.map((item, safetyIndex) => {
                          const checked = effectiveSafetyChoice === item.value;
                          const choose = (value: StarterWorkspaceSafetyChoice) => {
                            setSafetyChoice(value);
                            setSafetyTouched(true);
                          };
                          return (
                            <button
                              key={item.value}
                              type="button"
                              role="radio"
                              aria-checked={checked}
                              disabled={saving}
                              tabIndex={checked ? 0 : -1}
                              className={`flex w-full items-start gap-3 rounded-control px-3.5 py-3 text-left outline-none transition-colors duration-(--motion-duration) ease-standard ${
                                checked ? "bg-control" : "bg-well hover:bg-control"
                              }`}
                              onClick={() => choose(item.value)}
                              onKeyDown={(event) =>
                                handleRadioNavigation(event, safetyIndex, safetyOptions, choose)
                              }
                            >
                              <span
                                aria-hidden="true"
                                className={`mt-0.5 grid size-4 shrink-0 place-items-center rounded-pill ${
                                  checked ? "bg-fill-accent" : "border border-field bg-popover"
                                }`}
                              >
                                {checked ? (
                                  <span className="size-1.5 rounded-pill bg-fill-accent-foreground" />
                                ) : null}
                              </span>
                              <span className="min-w-0 flex-1">
                                <span className="flex flex-wrap items-center gap-2">
                                  <Text variant="small-strong">{item.label}</Text>
                                  {item.recommended ? <Badge>Recommended</Badge> : null}
                                </span>
                                <Text
                                  variant="small"
                                  color="secondary"
                                  className="mt-0.5 block leading-5"
                                >
                                  {item.description}
                                </Text>
                              </span>
                            </button>
                          );
                        })}
                      </div>

                      {effectiveSafetyChoice === "never" ? (
                        <div
                          role="note"
                          className="flex items-start gap-2.5 rounded-card bg-status-warning-surface px-3.5 py-2.5 text-status-warning"
                        >
                          <ShieldAlert className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                          <Text variant="small" className="block leading-5 text-status-warning">
                            In this starter workspace Aiden won’t ask first, even before a purchase
                            or the first use of your {computerNoun}. Your other workspaces and your
                            Bots follow {settingsPathLabel("approvals")}.
                          </Text>
                        </div>
                      ) : null}

                      {botAccessDisclosure === "full" ? (
                        <Text as="p" variant="small" color="tertiary" className="leading-5">
                          Bots you make start with Full access: they can use your files, apps and
                          the web as you can. Start using Aiden accepts this; you can narrow a Bot’s
                          access any time in its Settings tab.
                        </Text>
                      ) : botAccessDisclosure === "review-first" ? (
                        <Text as="p" variant="small" color="tertiary" className="leading-5">
                          {BOT_REVIEW_FIRST_KEPT}
                        </Text>
                      ) : botAccessDisclosure === "unknown" ? (
                        <Text as="p" variant="small" color="tertiary" className="leading-5">
                          You can choose what a Bot may reach any time in its Settings tab.
                        </Text>
                      ) : null}
                    </div>
                  </div>
                ) : null}
              </div>
            </div>

            <footer
              data-onboarding-footer
              className="flex shrink-0 items-center justify-between gap-3 px-1 pt-3"
            >
              <div>
                {index > 0 ? (
                  <Button
                    variant="transparent"
                    disabled={!stateReady || saving}
                    onClick={() => {
                      cancelActiveAuthSession();
                      setIndex((value) => Math.max(0, value - 1));
                    }}
                  >
                    <ChevronLeft className="size-4" aria-hidden="true" /> Back
                  </Button>
                ) : null}
              </div>
              <div className="flex min-w-0 items-center gap-3">
                {nextBlockedReason ? (
                  <Text
                    id="onboarding-next-blocked-reason"
                    variant="small"
                    color="secondary"
                    className="min-w-0 text-right max-[520px]:hidden"
                  >
                    {nextBlockedReason}
                  </Text>
                ) : null}
                <Button
                  ref={continueRef}
                  variant="accent"
                  pressFeedback
                  disabled={
                    !stateReady || !canContinue || saving || (step === "workspace" && pickingFolder)
                  }
                  aria-describedby={
                    nextBlockedReason ? "onboarding-next-blocked-reason" : undefined
                  }
                  onClick={() => void next()}
                >
                  {primaryButtonLabel} <ChevronRight className="size-4" aria-hidden="true" />
                </Button>
              </div>
            </footer>
          </div>
        </main>
      </section>

      {onboardingModules && customProvider ? (
        <onboardingModules.ProviderEditor
          provider={customProvider}
          returnFocus={returnFocus}
          open
          layer="onboarding"
          requireReady
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setCustomProvider(null);
          }}
          onSaved={async () => {
            const refreshed = await providersApi.list();
            queryClient.setQueryData(queryKeys.providers, refreshed);
            const currentSettings = await readCurrentSettings();
            const ready = refreshed.find((provider) => provider.id === customProvider.id);
            const model = ready ? availableChatModel(ready, currentSettings) : undefined;
            if (!ready || !model) {
              throw new Error(
                "This connection has no available chat model. Choose an available default model before continuing.",
              );
            }
            setSavedCustomProvider(ready);
            persistAndSeedModel(ready.id, model);
            await completeProviderStep(ready.id);
          }}
        />
      ) : null}

      {onboardingModules && googleScope ? (
        <onboardingModules.GeminiVoiceSetupDialog
          open
          layer="onboarding"
          activatesVoice={false}
          returnFocus={returnFocus}
          scope={googleScope}
          hasKey={Boolean(googleProvider?.hasKey)}
          busy={saving}
          error={providerError}
          provider={googleProvider}
          onScopeChange={setGoogleScope}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setGoogleScope(null);
          }}
          onConfirm={async () => {
            if (savingRef.current) return;
            savingRef.current = true;
            setSaving(true);
            setProviderError(null);
            try {
              const updatedSettings = await settingsApi.setGeminiUsageScope(googleScope);
              queryClient.setQueryData(queryKeys.settings, updatedSettings);
              if (googleScope === "models_and_transcription") {
                const refreshed = await providersApi.list();
                queryClient.setQueryData(queryKeys.providers, refreshed);
                const google = refreshed.find((provider) => provider.id === "google");
                const model = google ? availableChatModel(google, updatedSettings) : undefined;
                if (!google || !model) {
                  throw new Error(
                    `This connection has no available chat model. Check model visibility in ${settingsPathLabel("providers")}.`,
                  );
                }
                persistAndSeedModel(google.id, model);
                await completeProviderStep(google.id);
              }
              setGoogleScope(null);
            } catch (cause) {
              setProviderError(
                cause instanceof Error ? cause.message : "Couldn’t save Google chat access.",
              );
            } finally {
              savingRef.current = false;
              setSaving(false);
            }
          }}
        />
      ) : null}
    </OnboardingDialogShell>
  );
}
