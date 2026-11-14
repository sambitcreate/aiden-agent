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
import { useQueryClient } from "@tanstack/react-query";
import * as React from "react";
import { Dialog as DialogPrimitive } from "radix-ui";
import { ProviderIcon } from "./provider-icon";
import { ProviderEditor } from "./settings/provider-editor";
import { CodexProviderSettings } from "./settings/codex-provider-settings";
import { HarnessRuntimeSection, useHarnessStatus } from "./settings/harness-runtime-section";
import { handleRadioNavigation } from "./settings/radio-navigation";
import { OnboardingOpenAiLogin } from "./onboarding-openai-login";
import { Badge, Button, Input, Text, toast } from "./ui";
import { UsageDataNotice, UsageDataOnboardingRow } from "./usage-data";
import {
  analyticsApi,
  appApi,
  profileApi,
  providersApi,
  settingsApi,
  workspacesApi,
} from "../lib/ipc";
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
import { clearLegacyOnboardingCompletion, shouldShowOnboarding } from "../lib/onboarding-state";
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
import { queryKeys, useCodexProviderStatus, useProviders } from "../lib/queries";
import { persistModelSelection } from "../lib/use-model-selection";
import type {
  AppSettings,
  Provider,
  ProviderAuthEvent,
  ProviderAuthPrompt,
  Workspace,
  WorkspacePermission,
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
import {
  onboardingStepIndex,
  shouldOpenOnboarding,
  type OnboardingSnapshot,
} from "../shared/onboarding";
import { focusRegionWhenShown } from "../lib/focus-regions";

type Step = "profile" | "provider" | "workspace";
const steps: readonly Step[] = ["profile", "provider", "workspace"];
const stepLabels: Readonly<Record<Step, string>> = {
  profile: "Identity & Theme",
  provider: "Connect AI",
  workspace: "Project & Safety",
};

type ThemePreset = (typeof THEME_PRESETS)[number];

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

const WORKSPACE_PERMISSIONS: ReadonlyArray<{
  value: WorkspacePermission;
  label: string;
  description: string;
  recommended?: boolean;
}> = [
  {
    value: "none",
    label: "No access",
    description: "Chat only; cannot read files or run commands.",
  },
  {
    value: "ask",
    label: "Ask first",
    description: "Reads workspace files; asks before editing files or running commands.",
    recommended: true,
  },
  {
    value: "full",
    label: "Full access",
    description: "Edits files and runs commands in this workspace without asking each time.",
  },
];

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
            className={`flex h-8 items-center justify-center gap-1.5 rounded-menu px-2.5 text-small font-medium outline-none transition-colors duration-150 ${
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
    <div className="appearance-theme-grid" role="radiogroup" aria-label="Themes">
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
  authState,
  onStart,
  onValueChange,
  onRespond,
  hideMethodList = false,
}: {
  provider: Provider;
  authState: InlineAuthState;
  onStart: (provider: Provider, method: PiAuthMethod) => void;
  onValueChange: (value: string) => void;
  onRespond: (response: string) => void;
  hideMethodList?: boolean;
}) {
  const harness = isAcpHarnessProvider(provider.id);
  const harnessState = useHarnessStatus(harness ? provider.id : undefined);
  const harnessStatus = harnessState.status;
  const harnessReady = !harness || harnessStatus?.runtime.status === "installed";
  const signInHint = harness ? harnessSignInHint(harnessStatus?.runtime) : undefined;
  const isReady = isOnboardingBuiltinProviderReady(provider);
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
            computer and follows each folder&apos;s permission setting.
          </Text>
          <HarnessRuntimeSection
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
          {!isReady ? (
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
                    <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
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
  disabled,
  iconProviderId,
  title,
  description,
  onSelect,
  children,
}: {
  selected: boolean;
  disabled?: boolean;
  iconProviderId?: string;
  title: string;
  description: string;
  onSelect: () => void;
  children?: React.ReactNode;
}) {
  return (
    <div
      className={`rounded-control transition-colors duration-150 ${
        selected ? "bg-control" : "bg-well hover:bg-control"
      }`}
    >
      <button
        type="button"
        disabled={disabled}
        aria-pressed={selected}
        className="flex w-full items-center gap-3 rounded-control px-3.5 py-2.5 text-left outline-none disabled:cursor-not-allowed disabled:opacity-50"
        onClick={onSelect}
      >
        <span className="grid size-8 shrink-0 place-items-center rounded-menu bg-popover text-primary shadow-control">
          {iconProviderId ? (
            <ProviderIcon providerId={iconProviderId} providerLabel={title} className="size-4.5" />
          ) : (
            <Network className="size-4.5" aria-hidden="true" />
          )}
        </span>
        <span className="min-w-0 flex-1">
          <Text variant="small-strong" className="block">
            {title}
          </Text>
          <Text variant="small" color="secondary" className="mt-0.5 block">
            {description}
          </Text>
        </span>
        <Check
          aria-hidden="true"
          className={`size-4 shrink-0 text-accent-text transition-opacity duration-150 ${
            selected ? "opacity-100" : "opacity-0"
          }`}
        />
      </button>
      {selected && children ? <div className="px-3.5 pb-3.5 pt-1">{children}</div> : null}
    </div>
  );
}

function OnboardingDialogShell({ children }: React.PropsWithChildren) {
  return (
    <DialogPrimitive.Root open>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-60 bg-background" />
        <DialogPrimitive.Content
          data-slot="dialog-content"
          data-onboarding-active="true"
          onEscapeKeyDown={(event) => event.preventDefault()}
          onPointerDownOutside={(event) => event.preventDefault()}
          className="fixed inset-0 z-60 flex flex-col bg-background outline-none"
        >
          <DialogPrimitive.Title className="sr-only">Set up Aiden</DialogPrimitive.Title>
          <DialogPrimitive.Description className="sr-only">
            Personalize your profile and theme, connect a model provider, and choose your starter
            workspace permission.
          </DialogPrimitive.Description>
          {children}
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

export function OnboardingFlow({
  onOpenBotChat: _onOpenBotChat,
}: {
  /** Retained for root-view compatibility while post-onboarding surfaces own Bot onboarding. */
  onOpenBotChat?(botId: string): void;
} = {}) {
  const queryClient = useQueryClient();
  const windowChrome = useWindowChrome();
  const windowControlsInset = useWindowControlsInset();
  const newChatActions = useOptionalNewChatActions();
  const workspaceCtx = useOptionalActiveWorkspace();
  const providers = useProviders();
  const codexStatus = useCodexProviderStatus();

  // Main-owned state is authoritative. Block the workbench until it has been
  // checked so a stale legacy renderer marker cannot expose a bypass window.
  const [open, setOpen] = React.useState(true);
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
  const [choice, setChoice] = React.useState<OnboardingProviderChoice | null>("openai-signin");
  const [builtinChoiceId, setBuiltinChoiceId] = React.useState<string | null>(null);
  const [showPrivacyNotes, setShowPrivacyNotes] = React.useState(false);
  const [showMoreProviders, setShowMoreProviders] = React.useState(false);
  const [providerSearch, setProviderSearch] = React.useState("");
  const [customProvider, setCustomProvider] = React.useState<Provider | null>(null);
  const [savedCustomProvider, setSavedCustomProvider] = React.useState<Provider | null>(null);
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

  // Step 3 workspace & permission state
  const [pickedWorkspace, setPickedWorkspace] = React.useState<Workspace | null>(null);
  const [permission, setPermission] = React.useState<WorkspacePermission>("ask");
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
  const scrollContainerRef = React.useRef<HTMLElement>(null);
  const profileInitializedRef = React.useRef(false);
  const loadGenerationRef = React.useRef(0);
  const [usageNoticeEligible, setUsageNoticeEligible] = React.useState(false);

  const step: Step = steps[index] ?? "profile";
  const profileStepActiveRef = React.useRef(false);
  profileStepActiveRef.current = open && stateReady && step === "profile";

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
      setStateReady(false);
      setOnboardingLoadError(null);
      setUsageShownEnabled(false);
      try {
        const snapshot = reopen
          ? await appApi.setOnboardingOutcome("incomplete")
          : await appApi.getOnboardingState(!shouldShowOnboarding());
        if (loadGenerationRef.current !== generation) return;
        onboardingSnapshotRef.current = snapshot;
        if (reopen) syncOnboardingSettingsCache(snapshot);
        readyProviderIdRef.current = snapshot.selectedProviderId ?? null;
        setProviderSkipped(false);
        const reached = onboardingStepIndex(snapshot);
        setIndex(Math.min(reached, steps.length - 1));
        const nextOpen = shouldOpenOnboarding(snapshot.outcome);
        setOpen(nextOpen);
        setUsageNoticeEligible(!reopen && !nextOpen);
        if (snapshot.profileReady && !profileInitializedRef.current) {
          const current = await profileApi.get();
          if (loadGenerationRef.current !== generation) return;
          profileInitializedRef.current = true;
          setName(current.name);
          queryClient.setQueryData(queryKeys.profile, current);
        }
        setStateReady(true);
        if (reopen) clearLegacyOnboardingCompletion();
      } catch (error) {
        if (loadGenerationRef.current !== generation) return;
        setOnboardingLoadError(
          error instanceof Error ? error.message : "Aiden couldn't load onboarding progress.",
        );
        setOpen(true);
      }
    },
    [queryClient, syncOnboardingSettingsCache],
  );

  React.useEffect(() => {
    void loadOnboarding();
    const reopen = () => void loadOnboarding(true);
    window.addEventListener("aiden:show-onboarding", reopen);
    return () => window.removeEventListener("aiden:show-onboarding", reopen);
  }, [loadOnboarding]);

  React.useEffect(() => {
    scrollContainerRef.current?.scrollTo({ top: 0, behavior: "auto" });
    const frame = requestAnimationFrame(() => {
      scrollContainerRef.current?.querySelector<HTMLElement>("h2")?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [index, open]);

  useBrowserSurfaceBlocker(open);

  const allProviders = providers.data ?? [];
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
  const chatGptSelection = onboardingChatGptSelection(openAiLoginProvider, codexStatus.data);

  const selectedChoiceReady = React.useMemo(() => {
    if (selectedBuiltinProvider) {
      return isOnboardingBuiltinProviderReady(selectedBuiltinProvider);
    }
    if (choice === "openai-signin") return Boolean(chatGptSelection);
    if (choice === "anthropic" || choice === "openai-key") {
      return validatedHosted?.choice === choice;
    }
    if (choice === "custom") return Boolean(savedCustomProvider);
    return Boolean(readyProviderIdRef.current);
  }, [
    chatGptSelection,
    choice,
    savedCustomProvider,
    selectedBuiltinProvider,
    validatedHosted?.choice,
  ]);

  const canContinue = React.useMemo(() => {
    if (!stateReady) return false;
    if (step === "profile") return name.trim().length > 0;
    if (step === "workspace") return true;
    if (selectedBuiltinProvider) {
      return isOnboardingBuiltinProviderReady(selectedBuiltinProvider);
    }
    if (!choice) return false;
    if (choice === "openai-signin") return Boolean(chatGptSelection);
    if (choice === "anthropic" || choice === "openai-key") {
      return validatedHosted?.choice === choice || apiKey.trim().length > 0;
    }
    if (choice === "lmstudio" || choice === "ollama") return true;
    if (choice === "tailscale") return baseUrl.trim().length > 0;
    if (choice === "custom") return Boolean(savedCustomProvider);
    return false;
  }, [
    apiKey,
    baseUrl,
    chatGptSelection,
    choice,
    name,
    savedCustomProvider,
    selectedBuiltinProvider,
    stateReady,
    step,
    validatedHosted?.choice,
  ]);

  const nextBlockedReason = React.useMemo(() => {
    if (!stateReady || step !== "provider" || canContinue) return undefined;
    if (selectedBuiltinProvider) {
      return `Finish connecting ${selectedBuiltinProvider.label} to continue, or skip provider for now.`;
    }
    if (choice === "openai-signin") {
      return "Sign in with ChatGPT to continue, or choose another connection.";
    }
    if (choice === "anthropic" || choice === "openai-key") {
      return "Paste an API key to continue, or skip provider for now.";
    }
    if (choice === "tailscale") {
      return "Enter the Tailscale server URL to continue.";
    }
    if (choice === "custom") {
      return "Configure and save a custom provider to continue.";
    }
    return "Choose a connection to continue, or skip provider for now.";
  }, [canContinue, choice, selectedBuiltinProvider, stateReady, step]);

  const selectProviderChoice = React.useCallback(
    (nextChoice: OnboardingProviderChoice | null) => {
      if (choice !== nextChoice || builtinChoiceId !== null) {
        cancelActiveAuthSession();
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

  const startInlineAuth = React.useCallback(
    async (provider: Provider, authType: PiAuthMethod) => {
      cancelActiveAuthSession();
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
              const refreshed = refreshedList.find((item) => item.id === provider.id);
              if (!refreshed || !isOnboardingBuiltinProviderReady(refreshed)) {
                if (mountedRef.current) {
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
                }
                return;
              }
              const model = refreshed.defaultModel ?? refreshed.models[0];
              if (model) persistModelSelection(refreshed.id, model);
              const snapshot = await appApi.setOnboardingProgress("provider", refreshed.id);
              onboardingSnapshotRef.current = snapshot;
              readyProviderIdRef.current = refreshed.id;
              if (mountedRef.current) {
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
              }
            } catch (error) {
              if (mountedRef.current) {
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
    [cancelActiveAuthSession, queryClient],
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

  const completeProviderStep = React.useCallback(async (providerId: string) => {
    const snapshot = await appApi.setOnboardingProgress("provider", providerId);
    onboardingSnapshotRef.current = snapshot;
    readyProviderIdRef.current = providerId;
    setProviderSkipped(false);
    setIndex(2);
  }, []);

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
        const model = saved.defaultModel ?? saved.models[0];
        if (!model) {
          throw new Error("Credentials were accepted, but no chat models are available.");
        }
        persistModelSelection(saved.id, model);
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
        const message =
          error instanceof Error ? error.message : "Couldn't validate that API key.";
        setProviderError(message);
      } finally {
        setDiscovering(false);
        savingRef.current = false;
        setSaving(false);
      }
    },
    [apiKey, queryClient],
  );

  const checkEndpointServer = React.useCallback(
    async (endpointChoice: "lmstudio" | "ollama" | "tailscale") => {
      if (savingRef.current || checkingServer) return;
      if (endpointChoice === "tailscale" && !baseUrl.trim()) {
        setProviderError("Enter the Tailscale model server URL first.");
        return;
      }
      setCheckingServer(true);
      setProviderError(null);
      setLocalServerModels(null);
      try {
        const isLocalRuntime = endpointChoice === "lmstudio" || endpointChoice === "ollama";
        const currentProviders = isLocalRuntime ? await providersApi.list() : allProviders;
        if (isLocalRuntime) {
          queryClient.setQueryData(queryKeys.providers, currentProviders);
        }
        const draft = makeOnboardingProvider(endpointChoice, baseUrl, currentProviders);
        if (!draft) return;
        const discovery = await providersApi.test(draft);
        const defaultModel = discoveredDefaultModel(draft, discovery);
        if (!defaultModel) {
          setProviderError(
            "Endpoint reached, but no chat models were found. Load one in the server, then try again.",
          );
          return;
        }
        setLocalServerModels(discovery.models.length);
      } catch (error) {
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
        setCheckingServer(false);
      }
    },
    [allProviders, baseUrl, checkingServer, queryClient],
  );

  const skipProvider = React.useCallback(() => {
    if (!stateReady || savingRef.current) return;
    cancelActiveAuthSession();
    selectProviderChoice(null);
    setBuiltinChoiceId(null);
    setValidatedHosted(null);
    setLocalServerModels(null);
    setShowMoreProviders(false);
    setProviderSkipped(true);
    readyProviderIdRef.current = null;
    setIndex(2);
    void appApi
      .setOnboardingOutcome("deferred")
      .then((snapshot) => {
        onboardingSnapshotRef.current = snapshot;
        syncOnboardingSettingsCache(snapshot);
      })
      .catch(() => undefined);
  }, [cancelActiveAuthSession, selectProviderChoice, stateReady, syncOnboardingSettingsCache]);

  const openCustomProviderEditor = React.useCallback(() => {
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
  }, [savedCustomProvider]);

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

  const next = React.useCallback(async () => {
    if (!canContinue || savingRef.current) return;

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
      if (selectedBuiltinProvider) {
        if (!isOnboardingBuiltinProviderReady(selectedBuiltinProvider)) {
          setProviderError(`Finish connecting ${selectedBuiltinProvider.label} before continuing.`);
          return;
        }
        savingRef.current = true;
        setSaving(true);
        try {
          const model =
            selectedBuiltinProvider.defaultModel ?? selectedBuiltinProvider.models[0];
          if (model) persistModelSelection(selectedBuiltinProvider.id, model);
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
          persistModelSelection(chatGptSelection.providerId, chatGptSelection.model);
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
            const model =
              savedCustomProvider.defaultModel ?? savedCustomProvider.models[0];
            if (model) persistModelSelection(savedCustomProvider.id, model);
            await completeProviderStep(savedCustomProvider.id);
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
        if (validatedHosted?.choice === choice) {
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
          persistModelSelection(saved.id, saved.defaultModel ?? providerToSave.defaultModel!);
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

    // Step 3: Starter workspace permission + finish onboarding
    savingRef.current = true;
    setSaving(true);
    try {
      const activeWorkspace = workspaceCtx?.active;
      if (pickedWorkspace) {
        if (permission !== pickedWorkspace.permission) {
          await workspacesApi.update(pickedWorkspace.id, { permission });
        }
        await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
        if (newChatActions) {
          await newChatActions.openNewChatIn(pickedWorkspace.id);
        } else {
          workspaceCtx?.select(pickedWorkspace.id);
        }
      } else if (activeWorkspace && permission !== activeWorkspace.permission) {
        await workspacesApi.update(activeWorkspace.id, { permission });
        await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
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
      clearLegacyOnboardingCompletion();
      setOpen(false);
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
    canContinue,
    chatGptSelection,
    choice,
    completeProviderStep,
    name,
    newChatActions,
    openCustomProviderEditor,
    permission,
    pickedWorkspace,
    providerSkipped,
    queryClient,
    savedCustomProvider,
    selectedBuiltinProvider,
    step,
    syncOnboardingSettingsCache,
    usageShownEnabled,
    validateHostedApiKey,
    validatedHosted?.choice,
    workspaceCtx,
  ]);

  // Cmd+Enter / Ctrl+Enter advances when enabled and no sub-dialog is open.
  React.useEffect(() => {
    if (!open || !stateReady) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.key !== "Enter") return;
      if (!canContinue || savingRef.current || customProvider !== null) return;
      if (document.querySelectorAll('[data-slot="dialog-content"]').length > 1) return;
      event.preventDefault();
      void next();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [canContinue, customProvider, next, open, stateReady]);

  if (!open) return usageNoticeEligible ? <UsageDataNotice /> : null;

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
                <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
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
                <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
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
    <OnboardingDialogShell>
      <section
        aria-busy={saving || undefined}
        aria-label="Set up Aiden"
        className="flex h-full min-h-0 w-full flex-col"
      >
        <header
          style={{
            paddingLeft: leadingClusterOffset(windowChrome),
            paddingRight: Math.max(16, windowControlsInset + 12),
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
                      className={`grid size-5 shrink-0 place-items-center rounded-full text-mini font-semibold ${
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
                className="no-drag"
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

        <main
          ref={scrollContainerRef}
          data-onboarding-scroll
          className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 py-6"
        >
          <div className="mx-auto flex min-h-full w-full max-w-[540px] flex-col justify-center">
            <div className="rounded-card bg-popover p-6 shadow-popover">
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
                <div className="grid min-h-48 place-items-center" role="status" aria-live="polite">
                  <div className="flex items-center gap-2 text-secondary">
                    <LoaderCircle className="size-4 animate-spin" aria-hidden="true" />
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
                        Stored locally on this computer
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

              {stateReady && step === "provider" ? (
                <div className="space-y-4">
                  <div>
                    <Text
                      as="h2"
                      tabIndex={-1}
                      variant="heading1"
                      className="block text-heading2 outline-none"
                    >
                      Connect your AI
                    </Text>
                    <Text as="p" variant="small" color="secondary" className="mt-1 block">
                      Sign in, paste an API key, or connect a local model server.
                    </Text>
                  </div>

                  <div>
                    <button
                      type="button"
                      aria-expanded={showPrivacyNotes}
                      aria-controls="onboarding-privacy-notes"
                      className="flex w-full items-center justify-between gap-2 rounded-control bg-well px-3 py-2 text-left outline-none transition-colors duration-150 hover:bg-control"
                      onClick={() => setShowPrivacyNotes((visible) => !visible)}
                    >
                      <Text variant="small-strong" color="secondary">
                        Privacy &amp; billing notes
                      </Text>
                      <ChevronDown
                        aria-hidden="true"
                        className={`size-4 shrink-0 text-tertiary transition-transform duration-150 ${
                          showPrivacyNotes ? "rotate-180" : ""
                        }`}
                      />
                    </button>
                    {showPrivacyNotes ? (
                      <div
                        id="onboarding-privacy-notes"
                        className="mt-2 space-y-2 rounded-card bg-well px-3.5 py-3"
                      >
                        <Text
                          as="p"
                          variant="small"
                          color="secondary"
                          className="block leading-5"
                          data-onboarding-tts-privacy
                        >
                          Read aloud is separate and off by default. Configure it later in Settings
                          → Text to Speech. Pressing the speaker sends the latest response text to
                          Google, even for local-model replies; Google charges may apply. Paired
                          phones and tablets use this same desktop setup; they cannot enable or
                          configure Read aloud themselves. This setup screen does not send speech
                          requests.
                        </Text>
                        <Text as="p" variant="small" color="secondary" className="block leading-5">
                          Settings → Memory offers optional background prompt cache warming. It is
                          off by default; enabling it allows paid refresh requests during active
                          desktop chats when estimated savings justify the cost.
                        </Text>
                        <Text as="p" variant="small" color="secondary" className="block leading-5">
                          Image generation uses separate keys configured in Settings → Image
                          Generation. Your chat connection here is never used for images.
                        </Text>
                      </div>
                    ) : null}
                  </div>

                  {/* Group 1 — Sign in */}
                  <div className="space-y-1.5">
                    <Text as="h3" variant="small-strong" color="tertiary" className="block px-1">
                      Sign in
                    </Text>
                    <div className="space-y-2">
                      <ProviderChoiceCard
                        selected={choice === "openai-signin"}
                        disabled={saving}
                        iconProviderId="openai-codex"
                        title="ChatGPT"
                        description="Sign in with your OpenAI or Codex account."
                        onSelect={() => selectProviderChoice("openai-signin")}
                      >
                        <div className="space-y-3">
                          {chatGptSelection ? (
                            <div className="flex items-center gap-2 rounded-control bg-status-green-surface px-3 py-2">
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
                          {openAiLoginProvider && inlineAuth.providerId === openAiLoginProvider.id ? (
                            <InlineBuiltinAuthBody
                              provider={openAiLoginProvider}
                              authState={inlineAuth}
                              onStart={(provider, method) => void startInlineAuth(provider, method)}
                              onValueChange={(value) =>
                                setInlineAuth((prev) => ({ ...prev, value }))
                              }
                              onRespond={(response) => void respondInlineAuth(response)}
                              hideMethodList
                            />
                          ) : null}
                          <CodexProviderSettings layer="onboarding" />
                        </div>
                      </ProviderChoiceCard>

                      {antigravityProvider ? (
                        <ProviderChoiceCard
                          selected={builtinChoiceId === antigravityProvider.id}
                          disabled={
                            saving || !canConfigureOnboardingBuiltinProvider(antigravityProvider)
                          }
                          iconProviderId={antigravityProvider.id}
                          title={antigravityProvider.label}
                          description={onboardingBuiltinProviderSetupLabel(antigravityProvider)}
                          onSelect={() => selectBuiltinProvider(antigravityProvider)}
                        >
                          <InlineBuiltinAuthBody
                            provider={antigravityProvider}
                            authState={inlineAuth}
                            onStart={(provider, method) => void startInlineAuth(provider, method)}
                            onValueChange={(value) => setInlineAuth((prev) => ({ ...prev, value }))}
                            onRespond={(response) => void respondInlineAuth(response)}
                          />
                        </ProviderChoiceCard>
                      ) : null}
                    </div>
                  </div>

                  {/* Group 2 — API Keys (BYOK) */}
                  <div className="space-y-1.5">
                    <Text as="h3" variant="small-strong" color="tertiary" className="block px-1">
                      API keys
                    </Text>
                    <div className="space-y-2">
                      <ProviderChoiceCard
                        selected={choice === "anthropic"}
                        disabled={saving}
                        iconProviderId="anthropic"
                        title="Anthropic API key"
                        description="Connect Claude models with your Anthropic key."
                        onSelect={() => selectProviderChoice("anthropic")}
                      >
                        {renderHostedKeyControls("anthropic")}
                      </ProviderChoiceCard>

                      <ProviderChoiceCard
                        selected={choice === "openai-key"}
                        disabled={saving}
                        iconProviderId="openai"
                        title="OpenAI API key"
                        description="Connect GPT and reasoning models with your OpenAI key."
                        onSelect={() => selectProviderChoice("openai-key")}
                      >
                        {renderHostedKeyControls("openai-key")}
                      </ProviderChoiceCard>

                      {googleProvider ? (
                        <ProviderChoiceCard
                          selected={builtinChoiceId === googleProvider.id}
                          disabled={
                            saving || !canConfigureOnboardingBuiltinProvider(googleProvider)
                          }
                          iconProviderId={googleProvider.id}
                          title={googleProvider.label}
                          description={onboardingBuiltinProviderSetupLabel(googleProvider)}
                          onSelect={() => selectBuiltinProvider(googleProvider)}
                        >
                          <InlineBuiltinAuthBody
                            provider={googleProvider}
                            authState={inlineAuth}
                            onStart={(provider, method) => void startInlineAuth(provider, method)}
                            onValueChange={(value) => setInlineAuth((prev) => ({ ...prev, value }))}
                            onRespond={(response) => void respondInlineAuth(response)}
                          />
                        </ProviderChoiceCard>
                      ) : null}

                      {openRouterProvider ? (
                        <ProviderChoiceCard
                          selected={builtinChoiceId === openRouterProvider.id}
                          disabled={
                            saving || !canConfigureOnboardingBuiltinProvider(openRouterProvider)
                          }
                          iconProviderId={openRouterProvider.id}
                          title={openRouterProvider.label}
                          description={onboardingBuiltinProviderSetupLabel(openRouterProvider)}
                          onSelect={() => selectBuiltinProvider(openRouterProvider)}
                        >
                          <InlineBuiltinAuthBody
                            provider={openRouterProvider}
                            authState={inlineAuth}
                            onStart={(provider, method) => void startInlineAuth(provider, method)}
                            onValueChange={(value) => setInlineAuth((prev) => ({ ...prev, value }))}
                            onRespond={(response) => void respondInlineAuth(response)}
                          />
                        </ProviderChoiceCard>
                      ) : null}
                    </div>
                  </div>

                  {/* Group 3 — Local & Private Models */}
                  <div className="space-y-1.5">
                    <Text as="h3" variant="small-strong" color="tertiary" className="block px-1">
                      Local &amp; private models
                    </Text>
                    <div className="space-y-2">
                      <ProviderChoiceCard
                        selected={choice === "lmstudio"}
                        disabled={saving}
                        iconProviderId="lmstudio"
                        title="LM Studio"
                        description="Use models running in LM Studio."
                        onSelect={() => selectProviderChoice("lmstudio")}
                      >
                        {renderLocalDraftControls("lmstudio")}
                      </ProviderChoiceCard>

                      <ProviderChoiceCard
                        selected={choice === "ollama"}
                        disabled={saving}
                        iconProviderId="ollama"
                        title="Ollama"
                        description="Use models running in Ollama."
                        onSelect={() => selectProviderChoice("ollama")}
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
                      className="flex w-full items-center gap-3 rounded-control bg-well px-3.5 py-2.5 text-left outline-none transition-colors duration-150 hover:bg-control"
                      onClick={() => setShowMoreProviders((visible) => !visible)}
                    >
                      <span className="grid size-8 shrink-0 place-items-center rounded-menu bg-popover text-secondary shadow-control">
                        <Blocks className="size-4.5" aria-hidden="true" />
                      </span>
                      <span className="min-w-0 flex-1">
                        <Text variant="small-strong" className="block">
                          More providers &amp; custom endpoints
                        </Text>
                        <Text variant="small" color="secondary" className="mt-0.5 block">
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
                        className={`size-4 shrink-0 text-tertiary transition-transform duration-150 ${
                          showMoreProviders ? "rotate-180" : ""
                        }`}
                      />
                    </button>

                    {showMoreProviders ? (
                      <div
                        id="onboarding-more-providers"
                        data-onboarding-more-providers
                        className="mt-2 space-y-2 rounded-card bg-well p-2.5"
                      >
                        <Input
                          aria-label="Search providers"
                          placeholder="Search providers…"
                          value={providerSearch}
                          onChange={(event) => setProviderSearch(event.currentTarget.value)}
                        />

                        {matchesSearch(["Tailscale custom model", "tailscale", "private"]) ? (
                          <ProviderChoiceCard
                            selected={choice === "tailscale"}
                            disabled={saving}
                            iconProviderId="tailscale"
                            title="Tailscale custom model"
                            description="Connect a private model server over your tailnet."
                            onSelect={() => selectProviderChoice("tailscale")}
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
                                onClick={openCustomProviderEditor}
                              >
                                {savedCustomProvider ? "Edit…" : "Configure…"}
                              </Button>
                            </div>
                          </ProviderChoiceCard>
                        ) : null}

                        {providers.isLoading && moreProviders.length === 0 ? (
                          <Text variant="small" color="secondary" className="block px-2 py-2">
                            Loading provider catalog…
                          </Text>
                        ) : providers.isError && moreProviders.length === 0 ? (
                          <div
                            role="alert"
                            className="flex items-center justify-between gap-3 px-2 py-2"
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
                          filteredMoreBuiltins.map((provider) => {
                            const canChoose = canConfigureOnboardingBuiltinProvider(provider);
                            const isSelected = builtinChoiceId === provider.id;
                            return (
                              <ProviderChoiceCard
                                key={provider.id}
                                selected={isSelected}
                                disabled={!canChoose || saving}
                                iconProviderId={provider.id}
                                title={provider.label}
                                description={onboardingBuiltinProviderSetupLabel(provider)}
                                onSelect={() => selectBuiltinProvider(provider)}
                              >
                                <InlineBuiltinAuthBody
                                  provider={provider}
                                  authState={inlineAuth}
                                  onStart={(target, method) => void startInlineAuth(target, method)}
                                  onValueChange={(value) =>
                                    setInlineAuth((prev) => ({ ...prev, value }))
                                  }
                                  onRespond={(response) => void respondInlineAuth(response)}
                                />
                              </ProviderChoiceCard>
                            );
                          })
                        )}
                      </div>
                    ) : null}
                  </div>

                  {providerError ? (
                    <div role="alert" className="rounded-card bg-status-red-surface px-3.5 py-2.5">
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
                      Configure your starter chat. Future folders you open always default to Ask
                      first.
                    </Text>
                  </div>

                  {providerSkipped && !selectedChoiceReady ? (
                    <div
                      role="status"
                      className="rounded-card bg-well px-3.5 py-2.5"
                    >
                      <Text variant="small" color="secondary" className="block">
                        Provider setup skipped — connect a provider anytime in Settings → Providers.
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
                      Starter workspace permission
                    </Text>
                    <div
                      role="radiogroup"
                      aria-label="Starter workspace permission"
                      className="space-y-2"
                    >
                      {WORKSPACE_PERMISSIONS.map((item, permIndex) => {
                        const checked = permission === item.value;
                        return (
                          <button
                            key={item.value}
                            type="button"
                            role="radio"
                            aria-checked={checked}
                            disabled={saving}
                            tabIndex={checked ? 0 : -1}
                            className={`flex w-full items-start gap-3 rounded-control px-3.5 py-3 text-left outline-none transition-colors duration-150 ${
                              checked ? "bg-control" : "bg-well hover:bg-control"
                            }`}
                            onClick={() => setPermission(item.value)}
                            onKeyDown={(event) =>
                              handleRadioNavigation(
                                event,
                                permIndex,
                                WORKSPACE_PERMISSIONS,
                                setPermission,
                              )
                            }
                          >
                            <span
                              aria-hidden="true"
                              className={`mt-0.5 grid size-4 shrink-0 place-items-center rounded-full ${
                                checked ? "bg-fill-accent" : "bg-input"
                              }`}
                            >
                              {checked ? (
                                <span className="size-1.5 rounded-full bg-fill-accent-foreground" />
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

                    {permission === "full" ? (
                      <div
                        role="note"
                        className="flex items-start gap-2.5 rounded-card bg-status-warning-surface px-3.5 py-2.5 text-status-warning"
                      >
                        <ShieldAlert className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                        <Text variant="small" className="block leading-5 text-status-warning">
                          Full access lets Aiden edit files and run shell commands in this starter
                          workspace without asking each time.
                        </Text>
                      </div>
                    ) : null}
                  </div>
                </div>
              ) : null}
            </div>

            <footer
              data-onboarding-footer
              className="mt-4 flex shrink-0 items-center justify-between gap-3 px-1"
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
                  variant="filled"
                  pressFeedback
                  disabled={!stateReady || !canContinue || saving}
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

      {customProvider ? (
        <ProviderEditor
          provider={customProvider}
          open
          layer="onboarding"
          requireReady
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setCustomProvider(null);
          }}
          onSaved={async () => {
            const refreshed = await providersApi.list();
            queryClient.setQueryData(queryKeys.providers, refreshed);
            const ready = refreshed.find((provider) => provider.id === customProvider.id);
            const model = ready?.defaultModel;
            if (!ready || !model || !ready.models.includes(model)) {
              throw new Error("Choose an available default model before continuing.");
            }
            setSavedCustomProvider(ready);
            persistModelSelection(ready.id, model);
            await completeProviderStep(ready.id);
          }}
        />
      ) : null}
    </OnboardingDialogShell>
  );
}
