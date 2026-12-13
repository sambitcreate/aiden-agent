import * as React from "react";
import { QueryClientContext } from "@tanstack/react-query";
import { settingsApi } from "./ipc";
import { queryKeys } from "./queries";
import type { AppSettings } from "./types";

export type SettingsPatch = Parameters<typeof settingsApi.set>[0];

export interface UseSettingsSaveOptions {
  /**
   * Optional legacy guard mode kept for backwards compatibility.
   * Routine saves serialize through the optimistic FIFO queue so controls
   * never need to disable or drop keyboard focus.
   */
  guard?: "state" | "ref";
  /**
   * Optional debounce delay (in ms) for revision-tracked saves such as
   * Appearance live previews. When omitted or `0`, writes queue immediately.
   */
  debounceMs?: number;
  /**
   * Whether to optimistically patch `queryKeys.settings` before `settingsApi.set`
   * settles (default `true`). Set to `false` when the caller manages live preview
   * state locally.
   */
  optimistic?: boolean;
  /**
   * Optional custom merge for optimistic `queryKeys.settings` updates
   * (e.g. removing nullable fields such as `approvalModel: null`).
   */
  applyOptimistic?: (current: AppSettings, patch: SettingsPatch) => AppSettings;
  /** Default side effect / dependent query invalidations run after a successful save. */
  afterSave?: (saved: AppSettings) => Promise<unknown> | void;
  /** Optional error formatter (defaults to `error.message` when `errorText !== false`). */
  formatError?: (error: unknown, fallback: string) => string;
}

export interface SaveSettingsOptions {
  /** Show `error.message` when the caught value is an `Error` (default `true`). */
  errorText?: boolean;
  /** Dependent query invalidations or side effects after `settingsApi.set` resolves. */
  afterSave?: (saved: AppSettings) => Promise<unknown> | void;
  /** Optional revision number for debounced revision tracking. */
  revision?: number;
  /**
   * Optional outer runner (e.g. `runAppearanceIntent`) that wraps the persisted
   * write and can skip superseded work via `isCurrent()`.
   */
  run?: (task: (isCurrent: () => boolean) => Promise<void>) => Promise<void>;
  /** Override `debounceMs` for this call (e.g. `0` to flush immediately). */
  debounceMs?: number;
  /** Called after the write settles successfully (and is still the latest revision). */
  onSuccess?: (saved: AppSettings) => void;
  /** Called when the write fails (and is still the latest revision). */
  onError?: (error: unknown, message: string) => void;
}

interface FailedSave {
  patch: SettingsPatch;
  failure: string;
  options?: SaveSettingsOptions;
}

export interface SettingsSaveController {
  saving: boolean;
  error: string | null;
  canRetry: boolean;
  save: (patch: SettingsPatch, failure: string, options?: SaveSettingsOptions) => Promise<boolean>;
  retry: () => Promise<boolean>;
  dismiss: () => void;
  cancelPending: () => void;
}

function defaultApplyOptimistic(current: AppSettings, patch: SettingsPatch): AppSettings {
  return { ...current, ...patch } as AppSettings;
}

function resolveErrorMessage(
  error: unknown,
  failure: string,
  options: SaveSettingsOptions | undefined,
  formatError: UseSettingsSaveOptions["formatError"],
): string {
  if (formatError) return formatError(error, failure);
  return options?.errorText !== false && error instanceof Error && error.message
    ? error.message
    : failure;
}

/**
 * Shared optimistic, serialized settings persistence hook backed by `settingsApi.set`.
 *
 * - Updates `queryKeys.settings` immediately and serializes writes one at a time
 *   so controls never need to disable or drop keyboard focus.
 * - Rolls back only the fields changed by failed saves so concurrent updates from
 *   other groups on the same page are preserved.
 * - Supports optional debounced revision tracking for live-preview pages.
 * - Tracks the last failed patch for inline `SettingsSaveBanner` Retry / Dismiss.
 */
export function useSettingsSave(hookOptions: UseSettingsSaveOptions = {}): SettingsSaveController {
  const queryClient = React.useContext(QueryClientContext);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [canRetry, setCanRetry] = React.useState(false);

  const optionsRef = React.useRef(hookOptions);
  optionsRef.current = hookOptions;

  const mountedRef = React.useRef(true);
  React.useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (debounceRef.current.timer) {
        clearTimeout(debounceRef.current.timer);
        debounceRef.current.timer = null;
      }
      if (debounceRef.current.resolve) {
        debounceRef.current.resolve(false);
        debounceRef.current.resolve = null;
      }
    };
  }, []);

  const queueRef = React.useRef({
    chain: Promise.resolve(),
    pending: 0,
    confirmed: undefined as AppSettings | undefined,
    changed: new Set<keyof AppSettings>(),
  });

  const failedRef = React.useRef<FailedSave | null>(null);
  const latestRevisionRef = React.useRef<number | null>(null);
  const debounceRef = React.useRef<{
    timer: ReturnType<typeof setTimeout> | null;
    resolve: ((ok: boolean) => void) | null;
  }>({ timer: null, resolve: null });

  const clearErrorState = React.useCallback(() => {
    failedRef.current = null;
    if (mountedRef.current) {
      setError(null);
      setCanRetry(false);
    }
  }, []);

  const cancelPending = React.useCallback(() => {
    if (debounceRef.current.timer) {
      clearTimeout(debounceRef.current.timer);
      debounceRef.current.timer = null;
    }
    if (debounceRef.current.resolve) {
      const resolve = debounceRef.current.resolve;
      debounceRef.current.resolve = null;
      resolve(false);
    }
  }, []);

  const enqueueImmediate = React.useCallback(
    (
      patch: SettingsPatch,
      failure: string,
      callOptions?: SaveSettingsOptions,
    ): Promise<boolean> => {
      const state = queueRef.current;
      const { optimistic = true, applyOptimistic, afterSave, formatError } = optionsRef.current;
      const revision = callOptions?.revision;
      if (revision !== undefined) {
        latestRevisionRef.current = revision;
      }

      const previous = queryClient?.getQueryData<AppSettings>(queryKeys.settings);
      if (state.pending === 0) {
        state.confirmed = previous;
        state.changed.clear();
      }
      state.pending += 1;
      for (const key of Object.keys(patch)) {
        state.changed.add(key as keyof AppSettings);
      }

      if (optimistic && previous) {
        const merge = applyOptimistic ?? defaultApplyOptimistic;
        queryClient?.setQueryData<AppSettings>(queryKeys.settings, merge(previous, patch));
      }

      clearErrorState();
      if (mountedRef.current) setSaving(true);

      const isRevisionCurrent = () =>
        revision === undefined || latestRevisionRef.current === revision;

      let settledOk = false;

      const execute = async (outerIsCurrent: () => boolean) => {
        if (!outerIsCurrent() || !isRevisionCurrent()) return;
        try {
          const saved = await settingsApi.set(patch);
          state.confirmed = saved;
          if (state.pending === 1 && saved) {
            queryClient?.setQueryData<AppSettings>(queryKeys.settings, saved);
          }
          await afterSave?.(saved);
          await callOptions?.afterSave?.(saved);
          settledOk = true;
          if (outerIsCurrent() && isRevisionCurrent()) {
            clearErrorState();
            callOptions?.onSuccess?.(saved);
          }
        } catch (caught) {
          const confirmed = state.confirmed;
          if (optimistic && state.pending === 1 && confirmed) {
            const restored = Object.fromEntries(
              [...state.changed].map((key) => [key, confirmed[key]]),
            );
            queryClient?.setQueryData<AppSettings>(queryKeys.settings, (current) => ({
              ...(current ?? confirmed),
              ...restored,
            }));
          }
          settledOk = false;
          if (outerIsCurrent() && isRevisionCurrent()) {
            const message = resolveErrorMessage(caught, failure, callOptions, formatError);
            failedRef.current = { patch, failure, options: callOptions };
            if (mountedRef.current) {
              setError(message);
              setCanRetry(true);
            }
            callOptions?.onError?.(caught, message);
          }
        }
      };

      const taskPromise = state.chain.then(async () => {
        try {
          if (callOptions?.run) {
            await callOptions.run((outerIsCurrent) => execute(outerIsCurrent));
          } else {
            await execute(() => true);
          }
        } finally {
          state.pending -= 1;
          if (state.pending === 0 && mountedRef.current) {
            setSaving(false);
          }
        }
        return settledOk;
      });

      state.chain = taskPromise.then(
        () => undefined,
        () => undefined,
      );

      return taskPromise;
    },
    [clearErrorState, queryClient],
  );

  const save = React.useCallback(
    (
      patch: SettingsPatch,
      failure: string,
      callOptions?: SaveSettingsOptions,
    ): Promise<boolean> => {
      const delay = callOptions?.debounceMs ?? optionsRef.current.debounceMs ?? 0;
      if (callOptions?.revision !== undefined) {
        latestRevisionRef.current = callOptions.revision;
      }

      if (delay <= 0) {
        cancelPending();
        return enqueueImmediate(patch, failure, callOptions);
      }

      cancelPending();
      return new Promise<boolean>((resolve) => {
        debounceRef.current.resolve = resolve;
        debounceRef.current.timer = setTimeout(() => {
          debounceRef.current.timer = null;
          debounceRef.current.resolve = null;
          void enqueueImmediate(patch, failure, callOptions).then(resolve);
        }, delay);
      });
    },
    [cancelPending, enqueueImmediate],
  );

  const retry = React.useCallback((): Promise<boolean> => {
    const failed = failedRef.current;
    if (!failed) return Promise.resolve(false);
    return save(failed.patch, failed.failure, { ...failed.options, debounceMs: 0 });
  }, [save]);

  const dismiss = React.useCallback(() => {
    clearErrorState();
  }, [clearErrorState]);

  return {
    saving,
    error,
    canRetry,
    save,
    retry,
    dismiss,
    cancelPending,
  };
}
