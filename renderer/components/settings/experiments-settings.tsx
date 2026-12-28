import * as React from "react";
import { Badge, Button, Callout, Field, FieldSet, Switch, Text } from "../ui";
import { InfoHint } from "../ui-info-hint";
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
  const [hydrated, setHydrated] = React.useState(false);
  const [hydrationAttempt, setHydrationAttempt] = React.useState(0);
  const [saveError, setSaveError] = React.useState<string | null>(null);
  const [retryKind, setRetryKind] = React.useState<"load" | "save" | null>(null);
  const configRef = React.useRef(config);
  const hydratedRef = React.useRef(hydrated);
  React.useLayoutEffect(() => {
    configRef.current = config;
    hydratedRef.current = hydrated;
  }, [config, hydrated]);
  const nativeInfoRef = React.useRef<NativeThemeInfo>(fallbackNativeThemeInfo());
  const pendingSaveRef = React.useRef<{ config: AppearanceConfig; revision: number } | null>(null);
  const mountedRef = React.useRef(true);

  const persist = React.useCallback((next: AppearanceConfig, revision: number) => {
    pendingSaveRef.current = { config: next, revision };
    void runAppearanceIntent(revision, async (isCurrent) => {
      if (!isCurrent()) return;
      try {
        await settingsApi.set({ appearance: next });
        if (isCurrent() && pendingSaveRef.current?.revision === revision) {
          pendingSaveRef.current = null;
          if (mountedRef.current) {
            setSaveError(null);
            setRetryKind(null);
          }
        }
      } catch (error) {
        if (isCurrent() && pendingSaveRef.current?.revision === revision) {
          if (mountedRef.current) {
            setSaveError(errorMessage(error, "Aiden could not save experiment settings."));
            setRetryKind("save");
          }
        }
      }
    });
  }, []);

  React.useEffect(() => {
    mountedRef.current = true;
    let cancelled = false;
    const nativeRevision = createNativeAppearanceRevisionTracker();
    const hydrationRevision = readAppearanceIntentRevision();

    void (async () => {
      const readNativeInfo = window.aidenAPI?.nativeTheme?.getInfo
        ? nativeRevision
            .readStable(() => window.aidenAPI.nativeTheme.getInfo())
            .catch(() => fallbackNativeThemeInfo())
        : Promise.resolve(nativeInfoRef.current);
      const [appearanceState, nativeInfo] = await Promise.all([
        settingsApi.getAppearanceState(),
        readNativeInfo,
      ]);
      if (cancelled || !mountedRef.current) return;
      nativeInfoRef.current = nativeInfo;
      if (hydrationRevision !== readAppearanceIntentRevision() || pendingSaveRef.current) {
        hydratedRef.current = true;
        setHydrated(true);
        setSaveError(null);
        setRetryKind(null);
        return;
      }
      const next = normalizeAppearanceConfig(appearanceState.appearance);
      configRef.current = next;
      setConfig(next);
      setSaveError(null);
      setRetryKind(null);
      if (appearanceState.pending) {
        persist(next, beginAppearanceIntent());
      } else {
        pendingSaveRef.current = null;
      }
      applyAppearanceConfig(
        next,
        nativeInfo.shouldUseDarkColors,
        nativeInfo.shouldUseHighContrastColors === true,
      );
      hydratedRef.current = true;
      setHydrated(true);
    })().catch((error: unknown) => {
      if (cancelled || !mountedRef.current) return;
      setSaveError(errorMessage(error, "Aiden could not load experiment settings."));
      setRetryKind("load");
    });

    const unsubscribeNative = window.aidenAPI?.nativeTheme?.onChanged?.((nativeInfo) => {
      nativeRevision.markChanged();
      const reconciled = reconcileNativeThemeChange(configRef.current, nativeInfo);
      if (!reconciled) return;
      nativeInfoRef.current = nativeInfo;
      configRef.current = reconciled.config;
      setConfig(reconciled.config);
      applyAppearanceConfig(
        reconciled.config,
        reconciled.nativeUsesDarkColors,
        reconciled.systemHighContrast,
      );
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
        setRetryKind(null);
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
  }, [hydrationAttempt, persist]);

  const setChatBubblesEnabled = React.useCallback(
    (enabled: boolean) => {
      if (!hydratedRef.current) return;
      const revision = beginAppearanceIntent();
      const next = normalizeAppearanceConfig({
        ...configRef.current,
        chatViewStyle: enabled ? "cards" : "classic",
      });
      configRef.current = next;
      setConfig(next);
      setSaveError(null);
      setRetryKind(null);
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
          {retryKind ? (
            <Button
              size="small"
              variant="muted"
              onClick={() => {
                if (retryKind === "load") {
                  setSaveError(null);
                  setRetryKind(null);
                  setHydrationAttempt((attempt) => attempt + 1);
                  return;
                }
                const pending = pendingSaveRef.current;
                if (!pending) return;
                const retryRevision = beginAppearanceIntent();
                setSaveError(null);
                setRetryKind(null);
                persist(pending.config, retryRevision);
              }}
            >
              Retry
            </Button>
          ) : null}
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
          hint={
            <InfoHint topic="chat bubbles">
              Includes a left scrubber rail, calm working bubble, opt-in Work Trace, and minimized
              outcome pills.
            </InfoHint>
          }
          description="Show one prompt and reply per magnetic card instead of the classic chat stream."
        >
          <Switch
            checked={chatBubblesEnabled}
            disabled={!hydrated}
            onCheckedChange={setChatBubblesEnabled}
            aria-label="Chat bubbles"
          />
        </Field>
      </FieldSet>
    </div>
  );
}
