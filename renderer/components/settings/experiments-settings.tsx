import * as React from "react";
import { Badge, Button, Callout, Field, FieldSet, Switch, Text } from "../ui";
import { settingsApi } from "../../lib/ipc";
import { errorMessage } from "../../lib/ipc-error";
import {
  APPEARANCE_CHANGE_EVENT,
  applyAppearanceConfig,
  beginAppearanceIntent,
  createNativeAppearanceRevisionTracker,
  readAppearanceIntentRevision,
  readCurrentAppearance,
  reconcileNativeThemeChange,
  reconcileRuntimeAppearanceEvent,
  runAppearanceIntent,
  type AppliedAppearance,
} from "../../lib/appearance-runtime";
import {
  createDefaultAppearanceConfig,
  normalizeAppearanceConfig,
  type AppearanceConfig,
} from "../../shared/appearance";
import type { NativeThemeInfo } from "../../preload";

function fallbackNativeThemeInfo(): NativeThemeInfo {
  const dark =
    typeof window !== "undefined" &&
    window.matchMedia?.("(prefers-color-scheme: dark)").matches === true;
  return {
    themeSource: "system",
    shouldUseDarkColors: dark,
    shouldUseHighContrastColors: false,
  };
}

/**
 * Settings → Experiments: opt-in early features users can turn on and test.
 */
export function ExperimentsSettings() {
  const [config, setConfig] = React.useState<AppearanceConfig>(
    () => readCurrentAppearance() ?? createDefaultAppearanceConfig(),
  );
  const [saveError, setSaveError] = React.useState<string | null>(null);
  const configRef = React.useRef(config);
  configRef.current = config;
  const nativeInfoRef = React.useRef<NativeThemeInfo>(fallbackNativeThemeInfo());
  const pendingSaveRef = React.useRef<{ config: AppearanceConfig; revision: number } | null>(null);
  const mountedRef = React.useRef(true);

  React.useEffect(() => {
    mountedRef.current = true;
    let cancelled = false;
    const nativeRevision = createNativeAppearanceRevisionTracker();
    const hydrationRevision = readAppearanceIntentRevision();

    void (async () => {
      const [settings, nativeInfo] = await Promise.all([
        settingsApi.get(),
        window.aidenAPI?.nativeTheme?.getInfo
          ? nativeRevision.readStable(() => window.aidenAPI.nativeTheme.getInfo())
          : Promise.resolve(nativeInfoRef.current),
      ]);
      if (cancelled || !mountedRef.current) return;
      nativeInfoRef.current = nativeInfo;
      if (hydrationRevision !== readAppearanceIntentRevision() || pendingSaveRef.current) return;
      const hydrated = normalizeAppearanceConfig(settings.appearance);
      configRef.current = hydrated;
      setConfig(hydrated);
    })().catch(() => undefined);

    const unsubscribeNative = window.aidenAPI?.nativeTheme?.onChanged?.((nativeInfo) => {
      nativeRevision.markChanged();
      const reconciled = reconcileNativeThemeChange(configRef.current, nativeInfo);
      if (!reconciled) return;
      nativeInfoRef.current = nativeInfo;
    });

    const handleChange = (event: Event) => {
      const detail = (event as CustomEvent<AppliedAppearance>).detail;
      if (!detail?.config) return;
      const reconciled = reconcileRuntimeAppearanceEvent(
        detail.config,
        pendingSaveRef.current?.revision ?? null,
        readAppearanceIntentRevision(),
      );
      if (reconciled.supersedesPending) {
        pendingSaveRef.current = null;
        setSaveError(null);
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
    window.addEventListener(APPEARANCE_CHANGE_EVENT, handleChange);
    return () => {
      cancelled = true;
      mountedRef.current = false;
      unsubscribeNative?.();
      window.removeEventListener(APPEARANCE_CHANGE_EVENT, handleChange);
    };
  }, []);

  const persist = React.useCallback((next: AppearanceConfig, revision: number) => {
    pendingSaveRef.current = { config: next, revision };
    void runAppearanceIntent(revision, async (isCurrent) => {
      if (!isCurrent()) return;
      try {
        await settingsApi.set({ appearance: next });
        if (isCurrent() && pendingSaveRef.current?.revision === revision) {
          pendingSaveRef.current = null;
          if (mountedRef.current) setSaveError(null);
        }
      } catch (error) {
        if (isCurrent() && pendingSaveRef.current?.revision === revision) {
          if (mountedRef.current) {
            setSaveError(errorMessage(error, "Aiden could not save experiment settings."));
          }
        }
      }
    });
  }, []);

  const setChatBubblesEnabled = React.useCallback(
    (enabled: boolean) => {
      const revision = beginAppearanceIntent();
      const next = normalizeAppearanceConfig({
        ...configRef.current,
        chatViewStyle: enabled ? "cards" : "classic",
      });
      configRef.current = next;
      setConfig(next);
      setSaveError(null);
      applyAppearanceConfig(
        next,
        nativeInfoRef.current.shouldUseDarkColors,
        nativeInfoRef.current.shouldUseHighContrastColors === true,
      );
      void settingsApi.previewAppearance?.(next)?.catch(() => undefined);
      persist(next, revision);
    },
    [persist],
  );

  const chatBubblesEnabled = config.chatViewStyle === "cards";

  return (
    <div className="space-y-4">
      {saveError ? (
        <Callout color="red" role="alert" className="flex items-center justify-between gap-3">
          <Text variant="small" color="red">
            {saveError}
          </Text>
          <Button
            size="small"
            variant="muted"
            onClick={() => {
              const pending = pendingSaveRef.current;
              if (!pending) return;
              const retryRevision = beginAppearanceIntent();
              setSaveError(null);
              persist(pending.config, retryRevision);
            }}
          >
            Retry
          </Button>
        </Callout>
      ) : null}

      <FieldSet title="Chat">
        <Field
          label={
            <span className="inline-flex items-center gap-2">
              <span>Chat bubbles</span>
              <Badge size="compact">Experimental</Badge>
            </span>
          }
          description="Show one prompt and reply per magnetic card with a left scrubber rail, calm working bubble, opt-in Work Trace, and minimized outcome pills."
        >
          <Switch
            checked={chatBubblesEnabled}
            onCheckedChange={setChatBubblesEnabled}
            aria-label="Chat bubbles"
          />
        </Field>
      </FieldSet>
    </div>
  );
}
