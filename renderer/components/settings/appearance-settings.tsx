import { handleRadioNavigation } from "./radio-navigation";
import { InboxDockBadgeSetting, SidebarViewPicker } from "./sidebar-view-picker";
import { LinksSettings } from "./links-settings";
import { QuickChatSettings } from "./quick-chat-settings";
import { SettingsAnchorContext } from "./settings-page";
import { SettingsSaveBanner } from "./settings-save-banner";
import * as React from "react";
import { Check, Monitor, Moon, Sun } from "lucide-react";
import {
  Badge,
  Field,
  FieldSet,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { isInlineVisualsMode, type InlineVisualsMode } from "../../shared/appearance";
import type { LinuxTitleBarPreference, WindowChrome } from "../../shared/window-chrome";
import { settingsApi } from "../../lib/ipc";
import { errorMessage } from "../../lib/ipc-error";
import {
  combineSettingsSaveControllers,
  useSettingsSave,
  useSettingsSaveQueue,
} from "../../lib/use-settings-save";
import { useShortcuts } from "../../lib/queries";
import { useBots } from "../../lib/queries-bots";
import { resolveComposerShortcutBindings } from "../../lib/composer-shortcuts";
import { prettyAccelerator } from "../../shared/keybindings";
import { showsBotToolActivity } from "../../shared/bots";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { useWindowChrome } from "../../lib/window-chrome";
import {
  APPEARANCE_CHANGE_EVENT,
  APPEARANCE_INTENT_FAILED_EVENT,
  announceAppearanceIntentFailure,
  applyAppearanceConfig,
  beginAppearanceIntent,
  createNativeAppearanceRevisionTracker,
  prefersReducedMotion,
  readCachedAppearance,
  readAppearanceIntentRevision,
  readAppliedAppearanceScheme,
  reconcileNativeThemeChange,
  reconcileRuntimeAppearanceEvent,
  rebaseAppearanceIntentAfterFailure,
  runAppearanceIntent,
  subscribeAppliedAppearanceScheme,
  type AppliedAppearance,
} from "../../lib/appearance-runtime";
import {
  CHAT_WIDTH_OPTIONS,
  WORK_DETAILS_LABELS,
  COLLAPSE_TIMING_LABELS,
  BUSY_SEND_LABELS,
  THEME_PRESETS,
  createDefaultAppearanceConfig,
  getPresetVariant,
  normalizeAppearanceConfig,
  resolveThemeTokens,
  themeVariantSafetyIssues,
  type AppearanceConfig,
  type AppearanceMode,
  type AppearanceScheme,
  type ChatWidthPreference,
  type ThemePresetId,
  type ThemeVariantConfig,
} from "../../shared/appearance";
import { glideIntoView } from "../../lib/scroll-into-view";
import type { NativeThemeInfo } from "../../preload";

const INLINE_VISUALS_LABELS: Record<InlineVisualsMode, string> = {
  automatic: "Automatic",
  on_request: "Only when I ask",
  off: "Off",
};

function ChatPreferenceField<Value extends string>({
  label,
  hint,
  description,
  value,
  labels,
  onChange,
}: {
  label: string;
  hint?: React.ReactNode;
  description: string;
  value: Value;
  labels: Record<Value, string>;
  onChange(value: Value): void;
}) {
  return (
    <Field label={label} hint={hint} description={description}>
      <Select
        value={value}
        onValueChange={(next) => {
          if (Object.prototype.hasOwnProperty.call(labels, next)) onChange(next as Value);
        }}
      >
        <SelectTrigger size="small" aria-label={label}>
          <SelectValue>{labels[value]}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          {Object.entries<string>(labels).map(([id, text]) => (
            <SelectItem key={id} value={id}>
              {text}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}

type CssProperties = React.CSSProperties & Record<`--${string}`, string>;

function appearanceSafetyIssues(config: AppearanceConfig): string[] {
  return [
    ...themeVariantSafetyIssues(config.light, "light"),
    ...themeVariantSafetyIssues(config.dark, "dark"),
  ];
}

function ThemeModePreview({ mode, config }: { mode: AppearanceMode; config: AppearanceConfig }) {
  const schemes: AppearanceScheme[] = mode === "system" ? ["light", "dark"] : [mode];
  return (
    <span className={`appearance-mode-preview appearance-mode-preview-${mode}`} aria-hidden="true">
      {schemes.map((scheme) => (
        <span
          key={scheme}
          className="appearance-mode-scene"
          data-preview-scheme={scheme}
          style={previewStyle(config[scheme], scheme)}
        >
          <span className="appearance-mode-preview-toolbar" />
          <span className="appearance-mode-preview-sidebar" />
          <span className="appearance-mode-preview-content">
            <i />
            <i />
            <i />
          </span>
        </span>
      ))}
    </span>
  );
}

function ThemeModePicker({
  value,
  config,
  disabled,
  onChange,
}: {
  value: AppearanceMode;
  config: AppearanceConfig;
  disabled?: boolean;
  onChange: (mode: AppearanceMode) => void;
}) {
  const options: Array<{
    value: AppearanceMode;
    label: string;
    icon: React.ReactNode;
  }> = [
    { value: "system", label: "System", icon: <Monitor /> },
    { value: "light", label: "Light", icon: <Sun /> },
    { value: "dark", label: "Dark", icon: <Moon /> },
  ];
  return (
    <div className="appearance-mode-picker" role="radiogroup" aria-label="Theme mode">
      {options.map((option, index) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-checked={value === option.value}
          disabled={disabled}
          tabIndex={value === option.value ? 0 : -1}
          className="appearance-mode-option"
          onClick={() => onChange(option.value)}
          onKeyDown={(event) => handleRadioNavigation(event, index, options, onChange)}
        >
          <ThemeModePreview mode={option.value} config={config} />
          <span className="appearance-mode-option-label">
            {option.icon}
            {option.label}
          </span>
        </button>
      ))}
    </div>
  );
}

function ChatWidthPicker({
  value,
  onChange,
}: {
  value: ChatWidthPreference;
  onChange: (width: ChatWidthPreference) => void;
}) {
  const options = CHAT_WIDTH_OPTIONS.map((option) => ({
    value: option.id,
    label: option.label,
  }));
  return (
    <div
      className="appearance-width-picker"
      role="radiogroup"
      aria-labelledby="appearance-chat-width-title"
    >
      {options.map((option, index) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-checked={value === option.value}
          tabIndex={value === option.value ? 0 : -1}
          className="appearance-width-option"
          onClick={() => onChange(option.value)}
          onKeyDown={(event) => handleRadioNavigation(event, index, options, onChange)}
        >
          <span
            className="appearance-width-preview"
            data-chat-width={option.value}
            aria-hidden="true"
          >
            <span className="appearance-width-preview-column">
              <i />
              <i />
              <i />
            </span>
          </span>
          <span className="appearance-width-option-label">{option.label}</span>
        </button>
      ))}
    </div>
  );
}

function previewStyle(variant: ThemeVariantConfig, scheme: AppearanceScheme): CssProperties {
  const tokens = resolveThemeTokens(variant, scheme);
  return {
    "--preview-bg": tokens["--surface-popover"],
    "--preview-sidebar": tokens["--theme-sidebar"],
    "--preview-fg": tokens["--text-primary"],
    "--preview-muted": tokens["--text-tertiary"],
    "--preview-accent": tokens["--accent"],
    "--preview-border": tokens["--border-separator"],
  };
}

type ThemePreset = (typeof THEME_PRESETS)[number];

function ThemeTile({
  preset,
  scheme,
  index,
  selected,
  tabbable,
  onChange,
}: {
  preset: ThemePreset;
  scheme: AppearanceScheme;
  index: number;
  selected: boolean;
  tabbable: boolean;
  onChange: (preset: ThemePresetId) => void;
}) {
  // Every theme has a light and a dark look, and the mode above picks which one Aiden uses,
  // so each tile shows the look this theme would have right now.
  const palette = preset[scheme];
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      tabIndex={tabbable ? 0 : -1}
      className="appearance-tile"
      onClick={() => onChange(preset.id)}
      onKeyDown={(event) =>
        handleRadioNavigation(
          event,
          index,
          THEME_PRESETS.map((entry) => ({ value: entry.id })),
          onChange,
        )
      }
    >
      <span
        className="appearance-tile-swatch"
        aria-hidden="true"
        data-preview-scheme={scheme}
        style={{ backgroundColor: palette.canvas, color: palette.foreground }}
      >
        Aa
        <span className="appearance-tile-accent" style={{ backgroundColor: palette.accent }} />
        {selected ? (
          <span className="appearance-tile-check">
            <Check strokeWidth={3} />
          </span>
        ) : null}
      </span>
      <span className="appearance-tile-label">{preset.label}</span>
    </button>
  );
}

function ThemeTileGrid({
  value,
  scheme,
  onChange,
}: {
  value: ThemePresetId | null;
  scheme: AppearanceScheme;
  onChange: (preset: ThemePresetId) => void;
}) {
  const selectedIndex = THEME_PRESETS.findIndex((preset) => preset.id === value);
  const focusIndex = selectedIndex >= 0 ? selectedIndex : 0;
  return (
    <div className="appearance-theme-grid" role="radiogroup" aria-label="Themes">
      {THEME_PRESETS.map((preset, index) => (
        <ThemeTile
          key={preset.id}
          preset={preset}
          scheme={scheme}
          index={index}
          selected={preset.id === value}
          tabbable={index === focusIndex}
          onChange={onChange}
        />
      ))}
    </div>
  );
}

/**
 * Whether the switch shows the system title bar. "auto" follows what this
 * window resolved to (Aiden's, unless a tiling window manager runs).
 */
function usesSystemTitleBar(preference: LinuxTitleBarPreference, current: WindowChrome): boolean {
  return preference === "auto" ? current === "system" : preference === "system";
}

function systemTitleBarDescription(
  preference: LinuxTitleBarPreference,
  current: WindowChrome,
): string {
  const base = "Show your desktop's own title bar and menu bar instead of Aiden's window buttons.";
  return usesSystemTitleBar(preference, current) === (current === "system")
    ? base
    : `${base} Takes effect the next time you open Aiden.`;
}

export function AppearanceSettings() {
  const shortcuts = useShortcuts();
  const composerBindings = resolveComposerShortcutBindings(shortcuts.data?.effective);
  const submitShortcutLabel = composerBindings.submit
    ? prettyAccelerator(composerBindings.submit)
    : null;
  const alternateBusyShortcutLabel = composerBindings.submitAlternate
    ? prettyAccelerator(composerBindings.submitAlternate)
    : null;
  const capabilities = useAppCapabilities();
  const windowChrome = useWindowChrome();
  const [config, setConfig] = React.useState<AppearanceConfig>(
    () => readCachedAppearance() ?? createDefaultAppearanceConfig(),
  );
  // Until it is set, the switch reads as the Bot chats do: on if a Bot was Detailed.
  const bots = useBots(false, config.showToolActivity === undefined);
  const showToolActivity = showsBotToolActivity(config.showToolActivity, bots.data ?? []);
  const [hydrated, setHydrated] = React.useState(false);
  // The mode just chosen, shown at once while the native change runs. The radios never disable for it: that would
  // drop keyboard focus mid-arrow. A newer choice supersedes an older one still in flight (latest wins).
  const [requestedMode, setRequestedMode] = React.useState<AppearanceMode | null>(null);
  // The look this window shows now (System resolves to the computer's), so the theme tiles match it.
  const appliedScheme = React.useSyncExternalStore(
    subscribeAppliedAppearanceScheme,
    readAppliedAppearanceScheme,
    () => "light" as const,
  );
  const requestedModeRef = React.useRef<{
    mode: AppearanceMode;
    revision: number;
  } | null>(null);
  const configRef = React.useRef(config);
  const nativeInfoRef = React.useRef<NativeThemeInfo | null>(null);
  const pendingSaveRef = React.useRef<{
    config: AppearanceConfig;
    revision: number;
    enqueued: boolean;
  } | null>(null);
  const dirtyRef = React.useRef(false);
  const saveTimerRef = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  const appearanceSave = useSettingsSave({
    debounceMs: 220,
    optimistic: false,
    formatError: errorMessage,
  });
  const hasSafetyIssues = React.useMemo(() => appearanceSafetyIssues(config).length > 0, [config]);
  configRef.current = config;

  const {
    save: saveAppearance,
    cancelPending: cancelPendingSave,
    dismiss: dismissSaveError,
  } = appearanceSave;

  const queueSave = React.useCallback(
    (next: AppearanceConfig, revision: number) => {
      if (pendingSaveRef.current?.revision === revision) {
        pendingSaveRef.current = { ...pendingSaveRef.current, enqueued: true };
      }
      void saveAppearance({ appearance: next }, "Aiden could not save appearance settings.", {
        debounceMs: 0,
        revision,
        run: (task) => runAppearanceIntent(revision, task),
        onSuccess: () => {
          if (pendingSaveRef.current?.revision === revision) {
            pendingSaveRef.current = null;
            dirtyRef.current = false;
          }
        },
        onError: () => {
          if (pendingSaveRef.current?.revision === revision) {
            dirtyRef.current = true;
          }
        },
      });
    },
    [saveAppearance],
  );

  const scheduleSave = React.useCallback(
    (next: AppearanceConfig, revision: number) => {
      pendingSaveRef.current = { config: next, revision, enqueued: false };
      dirtyRef.current = true;
      if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
      saveTimerRef.current = setTimeout(() => {
        saveTimerRef.current = null;
        const pending = pendingSaveRef.current;
        if (!pending || pending.revision !== revision) return;
        queueSave(pending.config, pending.revision);
      }, 220);
    },
    [queueSave],
  );

  const apply = React.useCallback((next: AppearanceConfig) => {
    const nativeInfo = nativeInfoRef.current;
    applyAppearanceConfig(
      next,
      nativeInfo?.shouldUseDarkColors,
      nativeInfo?.shouldUseHighContrastColors === true,
    );
  }, []);

  const update = React.useCallback(
    (
      updater: (current: AppearanceConfig) => AppearanceConfig,
      revision = beginAppearanceIntent(),
    ) => {
      const next = normalizeAppearanceConfig(updater(configRef.current));
      configRef.current = next;
      setConfig(next);
      apply(next);
      if (appearanceSafetyIssues(next).length === 0) {
        // Keep hidden/reused auxiliary windows on the live preview while the
        // durable settings write remains intentionally debounced.
        void settingsApi.previewAppearance(next).catch(() => {});
        scheduleSave(next, revision);
      } else {
        if (saveTimerRef.current) {
          clearTimeout(saveTimerRef.current);
          saveTimerRef.current = null;
        }
        cancelPendingSave();
      }
    },
    [apply, cancelPendingSave, scheduleSave],
  );

  const mountedRef = React.useRef(true);
  const anchor = React.useContext(SettingsAnchorContext);
  const chatBubblesScrollRequest = anchor?.section === "chatBubbles" ? anchor.request : null;
  const chatBubblesRowRef = React.useRef<HTMLDivElement>(null);

  React.useEffect(() => {
    if (chatBubblesScrollRequest === null || !chatBubblesRowRef.current) return;
    return glideIntoView(chatBubblesRowRef.current, { animate: !prefersReducedMotion() });
  }, [chatBubblesScrollRequest]);

  React.useEffect(() => {
    mountedRef.current = true;
    let cancelled = false;
    const nativeRevision = createNativeAppearanceRevisionTracker();
    const hydrationRevision = readAppearanceIntentRevision();
    void (async () => {
      const appearanceState = await settingsApi.getAppearanceState();
      const nativeInfo = await nativeRevision.readStable(() =>
        window.aidenAPI.nativeTheme.getInfo(),
      );
      if (cancelled) return;
      nativeInfoRef.current = nativeInfo;
      if (hydrationRevision !== readAppearanceIntentRevision()) {
        setHydrated(true);
        return;
      }
      const next = normalizeAppearanceConfig(appearanceState.appearance);
      configRef.current = next;
      setConfig(next);
      if (appearanceState.pending) {
        scheduleSave(next, beginAppearanceIntent());
      } else {
        pendingSaveRef.current = null;
        dirtyRef.current = false;
      }
      applyAppearanceConfig(
        next,
        nativeInfo.shouldUseDarkColors,
        nativeInfo.shouldUseHighContrastColors === true,
      );
      setHydrated(true);
    })().catch((error: unknown) => {
      if (!cancelled) {
        setHydrated(true);
        toast.error(errorMessage(error, "Aiden could not load appearance settings."));
      }
    });
    const unsubscribe = window.aidenAPI.nativeTheme.onChanged((nativeInfo) => {
      nativeRevision.markChanged();
      const reconciled = reconcileNativeThemeChange(configRef.current, nativeInfo);
      if (!reconciled) return;
      nativeInfoRef.current = nativeInfo;
      configRef.current = reconciled.config;
      applyAppearanceConfig(
        reconciled.config,
        reconciled.nativeUsesDarkColors,
        reconciled.systemHighContrast,
      );
    });
    const handleRuntimeChange = (event: Event) => {
      const detail = (event as CustomEvent<AppliedAppearance>).detail;
      if (!detail?.config) return;
      const reconciled = reconcileRuntimeAppearanceEvent(
        detail.config,
        pendingSaveRef.current?.revision ?? null,
        readAppearanceIntentRevision(),
      );
      if (reconciled.supersedesPending) {
        if (saveTimerRef.current) {
          clearTimeout(saveTimerRef.current);
          saveTimerRef.current = null;
        }
        cancelPendingSave();
        pendingSaveRef.current = null;
        dirtyRef.current = false;
        dismissSaveError();
      }
      configRef.current = reconciled.config;
      setConfig(reconciled.config);
      nativeInfoRef.current = {
        ...nativeInfoRef.current,
        themeSource: reconciled.config.mode,
        shouldUseDarkColors: detail.scheme === "dark",
        shouldUseHighContrastColors: detail.systemHighContrast,
      };
    };
    const handleIntentFailure = (event: Event) => {
      const failedRevision = (event as CustomEvent<{ revision?: unknown }>).detail?.revision;
      if (typeof failedRevision !== "number") return;
      const pending = pendingSaveRef.current;
      const rebasedRevision = rebaseAppearanceIntentAfterFailure(
        pending?.revision ?? null,
        failedRevision,
        readAppearanceIntentRevision(),
      );
      if (!pending || rebasedRevision === null) return;
      scheduleSave(pending.config, rebasedRevision);
    };
    window.addEventListener(APPEARANCE_CHANGE_EVENT, handleRuntimeChange);
    window.addEventListener(APPEARANCE_INTENT_FAILED_EVENT, handleIntentFailure);
    return () => {
      mountedRef.current = false;
      cancelled = true;
      unsubscribe();
      window.removeEventListener(APPEARANCE_CHANGE_EVENT, handleRuntimeChange);
      window.removeEventListener(APPEARANCE_INTENT_FAILED_EVENT, handleIntentFailure);
      if (saveTimerRef.current) {
        clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
      }
      cancelPendingSave();
      const pending = pendingSaveRef.current;
      if (dirtyRef.current && pending && !pending.enqueued) {
        queueSave(pending.config, pending.revision);
      }
    };
  }, [cancelPendingSave, dismissSaveError, queueSave, scheduleSave]);

  const changeMode = (mode: AppearanceMode) => {
    const shown = requestedModeRef.current?.mode ?? configRef.current.mode;
    if (mode === shown || appearanceSafetyIssues(configRef.current).length > 0) return;
    const revision = beginAppearanceIntent();
    requestedModeRef.current = { mode, revision };
    setRequestedMode(mode);
    void runAppearanceIntent(revision, async (isCurrent) => {
      try {
        await window.aidenAPI.nativeTheme.setThemeSource(mode);
        if (!isCurrent()) {
          await window.aidenAPI.nativeTheme.setThemeSource(configRef.current.mode);
          return;
        }
      } catch (error) {
        if (isCurrent()) {
          toast.error(errorMessage(error, "Aiden could not change the theme mode."));
          announceAppearanceIntentFailure(revision);
        }
        return;
      }
      update((current) => ({ ...current, mode }), revision);
      try {
        nativeInfoRef.current = await window.aidenAPI.nativeTheme.getInfo();
        if (!isCurrent()) return;
        apply(configRef.current);
      } catch (error) {
        if (isCurrent()) {
          toast.error(
            errorMessage(
              error,
              "The theme changed, but Aiden could not refresh the system appearance state.",
            ),
          );
        }
      }
    }).finally(() => {
      // Only the newest choice settles the radios: on success they now read the saved mode, on failure the previous one.
      if (requestedModeRef.current?.revision !== revision) return;
      requestedModeRef.current = null;
      if (mountedRef.current) setRequestedMode(null);
    });
  };

  const changeTheme = (preset: ThemePresetId) => {
    update((current) => ({
      ...current,
      light: getPresetVariant(preset, "light"),
      dark: getPresetVariant(preset, "dark"),
    }));
  };

  const changeChatWidth = (chatWidth: ChatWidthPreference) => {
    if (chatWidth === configRef.current.chatWidth) return;
    update((current) => ({ ...current, chatWidth }));
  };

  const selectedPreset =
    config.light.preset !== "custom" && config.light.preset === config.dark.preset
      ? config.light.preset
      : null;
  // A Light or Dark choice still on its way to the system already shows on the tiles.
  const tileScheme: AppearanceScheme =
    requestedMode === "light" || requestedMode === "dark" ? requestedMode : appliedScheme;
  const currentThemeLabel = selectedPreset
    ? (THEME_PRESETS.find((preset) => preset.id === selectedPreset)?.label ?? "Custom")
    : "Custom";

  const linksSave = useSettingsSaveQueue();
  const pageSave = React.useMemo(
    () => combineSettingsSaveControllers([appearanceSave, linksSave]),
    [appearanceSave, linksSave],
  );

  return (
    <div className="appearance-page" aria-busy={!hydrated} inert={!hydrated ? true : undefined}>
      <SettingsSaveBanner
        save={pageSave}
        title={
          appearanceSave.error && !linksSave.error ? "Appearance changes are not saved." : undefined
        }
      />

      <section className="appearance-theme-section" aria-labelledby="appearance-theme-title">
        <h2 id="appearance-theme-title">Theme</h2>
        <ThemeModePicker
          config={config}
          value={requestedMode ?? config.mode}
          disabled={hasSafetyIssues}
          onChange={changeMode}
        />
        <ThemeTileGrid value={selectedPreset} scheme={tileScheme} onChange={changeTheme} />
        <p className="appearance-current-theme">Current theme: {currentThemeLabel}</p>
      </section>

      <FieldSet title="Chat">
        <ChatPreferenceField
          label="Work details"
          hint={
            <InfoHint topic="work details">
              Verbose keeps tool activity open in history. Thinking stays one line until you open
              it.
            </InfoHint>
          }
          description="Choose how much tool activity to show."
          value={config.workDetails}
          labels={WORK_DETAILS_LABELS}
          onChange={(workDetails) => update((current) => ({ ...current, workDetails }))}
        />
        <LinksSettings embedded saveQueue={linksSave} />
        <ChatPreferenceField
          label="Send behavior while busy"
          hint={
            <InfoHint topic="send behavior while busy">
              {alternateBusyShortcutLabel
                ? `${alternateBusyShortcutLabel} uses the other action. Steer accepts text only.`
                : "Steer accepts text only."}
            </InfoHint>
          }
          description={
            submitShortcutLabel
              ? `${submitShortcutLabel} and the Send button use this default while a response runs.`
              : "The Send button uses this default while a response runs."
          }
          value={config.busySendBehavior}
          labels={BUSY_SEND_LABELS}
          onChange={(busySendBehavior) => update((current) => ({ ...current, busySendBehavior }))}
        />
        <Field
          label="Inline visuals"
          description="Let Aiden draw charts, diagrams, and interactive explainers in the chat."
        >
          <Select
            value={config.inlineVisuals}
            onValueChange={(inlineVisuals) => {
              if (!isInlineVisualsMode(inlineVisuals)) return;
              update((current) => ({ ...current, inlineVisuals }));
            }}
          >
            <SelectTrigger size="small" className="w-44 max-w-full" aria-label="Inline visuals">
              <SelectValue>{INLINE_VISUALS_LABELS[config.inlineVisuals]}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {(["automatic", "on_request", "off"] as const).map((mode) => (
                <SelectItem key={mode} value={mode}>
                  {INLINE_VISUALS_LABELS[mode]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field
          label={
            <span className="inline-flex items-center gap-2">
              <span>Chat bubbles</span>
              <Badge size="compact">Experimental</Badge>
            </span>
          }
          hint={
            <InfoHint topic="Chat bubbles">
              Includes a left scrubber rail, calm working bubble, opt-in Work Trace, and minimized
              outcome pills.
            </InfoHint>
          }
          description="Show one prompt and reply per magnetic card instead of the classic chat stream."
        >
          <div ref={chatBubblesRowRef}>
            <Switch
              checked={config.chatViewStyle === "cards"}
              disabled={!hydrated}
              onCheckedChange={(checked) =>
                update((current) => ({
                  ...current,
                  chatViewStyle: checked ? "cards" : "classic",
                }))
              }
              aria-label="Chat bubbles"
            />
          </div>
        </Field>
      </FieldSet>
      <SettingsDisclosure
        title="Chat details"
        summary={`${COLLAPSE_TIMING_LABELS[config.workDetailsCollapseTiming]} · ${showToolActivity ? "Tool activity on" : "Tool activity off"} · ${config.showComposerContextUsage ? "Context usage shown" : "Context usage hidden"}`}
      >
        <ChatPreferenceField
          label="When to collapse work details"
          hint={
            <InfoHint topic="collapsing work details">
              Verbose keeps previews open; manual choices always take priority.
            </InfoHint>
          }
          description="Choose when to automatically collapse work previews."
          value={config.workDetailsCollapseTiming}
          labels={COLLAPSE_TIMING_LABELS}
          onChange={(workDetailsCollapseTiming) =>
            update((current) => ({ ...current, workDetailsCollapseTiming }))
          }
        />
        <Field
          label="Show tool activity"
          description="In Bot chats on this computer, show the steps a Bot takes while it works. They fold to one line when it finishes."
        >
          <Switch
            checked={showToolActivity}
            onCheckedChange={(checked) =>
              update((current) => ({ ...current, showToolActivity: checked }))
            }
            aria-label="Show tool activity"
          />
        </Field>
        <Field
          label="Show context usage in composer"
          description="Show the token meter beside your message. Context details remain available in the workspace panel."
        >
          <Switch
            checked={config.showComposerContextUsage}
            onCheckedChange={(checked) =>
              update((current) => ({
                ...current,
                showComposerContextUsage: checked,
              }))
            }
            aria-label="Show context usage in composer"
          />
        </Field>
      </SettingsDisclosure>
      <QuickChatSettings />
      {capabilities.platform === "linux" ? (
        <SettingsDisclosure
          title="Window"
          summary={
            usesSystemTitleBar(config.linuxTitleBar, windowChrome)
              ? "System title bar"
              : "Aiden title bar"
          }
        >
          <Field
            label="Use system title bar"
            description={systemTitleBarDescription(config.linuxTitleBar, windowChrome)}
          >
            <Switch
              checked={usesSystemTitleBar(config.linuxTitleBar, windowChrome)}
              onCheckedChange={(checked) =>
                update((current) => ({
                  ...current,
                  linuxTitleBar: checked ? "system" : "aiden",
                }))
              }
              aria-label="Use system title bar"
            />
          </Field>
        </SettingsDisclosure>
      ) : null}
      <section
        className="appearance-theme-section appearance-layout-section"
        aria-labelledby="appearance-chat-width-title"
      >
        <h2 id="appearance-chat-width-title">Chat width</h2>
        <p className="appearance-section-description">
          Sets how wide messages and the composer can grow in the conversation.
        </p>
        <ChatWidthPicker value={config.chatWidth} onChange={changeChatWidth} />
      </section>
      <section
        className="appearance-theme-section appearance-layout-section"
        aria-labelledby="appearance-sidebar-title"
      >
        <h2 id="appearance-sidebar-title">Sidebar</h2>
        <p className="appearance-section-description">
          Chooses how the sidebar lists chats. The sidebar’s Organize menu switches the same
          setting.
        </p>
        <SidebarViewPicker labelledBy="appearance-sidebar-title" />
        <InboxDockBadgeSetting />
      </section>
    </div>
  );
}
