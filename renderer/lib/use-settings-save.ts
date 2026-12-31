import * as React from "react";
import { QueryClientContext } from "@tanstack/react-query";
import { settingsApi } from "./ipc";
import { stripIpcErrorPrefix } from "./ipc-error";
import { queryKeys } from "./queries";
import { settingsEffectsFailureDetail } from "../shared/settings-save-errors";
import type { AppSettings } from "./types";

export type SettingsPatch = Parameters<typeof settingsApi.set>[0];
type SettingsKey = Extract<keyof AppSettings, string>;

export interface UseSettingsSaveOptions {
  /**
   * Optional debounce delay (in ms) for revision-tracked saves such as
   * Appearance live previews. When omitted or `0`, writes queue immediately.
   */
  debounceMs?: number;
  /**
   * Whether to optimistically patch `queryKeys.settings` before `settingsApi.set`
   * settles (default `true`). Set to `false` when the caller manages live preview
   * state locally, or for security/privacy controls that must not show the safer
   * or more permissive state before main acknowledges it.
   */
  optimistic?: boolean;
  /**
   * Optional custom merge for optimistic `queryKeys.settings` updates
   * (e.g. removing nullable fields such as `approvalModel: null`).
   */
  applyOptimistic?: (current: AppSettings, patch: SettingsPatch) => AppSettings;
  /** Default side effect / dependent query invalidations run after a successful save. */
  afterSave?: (saved: AppSettings) => Promise<unknown> | void;
  /** Optional error formatter (defaults to the authored failure plus the cause). */
  formatError?: (error: unknown, fallback: string) => string;
}

export interface SaveSettingsOptions {
  /** Show only the authored failure line when `false` (default `true` also appends the error detail). */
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
  /** Override the hook's `optimistic` option for this call (security/privacy controls opt out). */
  optimistic?: boolean;
  /** Called after the write settles successfully (and is still the latest revision). */
  onSuccess?: (saved: AppSettings) => void;
  /** Called when the write fails (and is still the latest revision). */
  onError?: (error: unknown, message: string) => void;
}

interface FailedSave {
  patch: SettingsPatch;
  failure: string;
  message: string;
  title: string | null;
  options?: SaveSettingsOptions;
  keys: SettingsKey[];
  signature: string;
  /** The write reached disk; only follow-up effects failed, so there is no rollback. */
  persisted: boolean;
  sequence: number;
}

export interface SettingsSaveBannerController {
  saving: boolean;
  error: string | null;
  errorTitle: string | null;
  canRetry: boolean;
  retry: () => Promise<boolean>;
  dismiss: () => void;
  cancelPending: () => void;
}

export interface SettingsSaveController extends SettingsSaveBannerController {
  save: (patch: SettingsPatch, failure: string, options?: SaveSettingsOptions) => Promise<boolean>;
}

export interface QueuedSaveTask<TResult = unknown> {
  /** Logical key(s) for per-key failure retention, superseding, and partial rollback. */
  key: string | readonly string[];
  /** Authored failure line (e.g. `"Could not save Open chat links in."`). */
  failure: string;
  /** Show only the authored failure line when `false` (default `true` appends error detail). */
  errorText?: boolean;
  /**
   * Optional optimistic update run immediately on enqueue. Omit for non-optimistic
   * security, credential, or permission controls. May return a rollback callback.
   */
  optimistic?: () => (() => void) | void;
  /** Serialized async write executed in FIFO order. */
  write: () => Promise<TResult>;
  /** Optional callback after `write` resolves. */
  onSuccess?: (result: TResult) => Promise<unknown> | void;
  /** Optional custom rollback invoked if `write` rejects and at least one key is still current. */
  onRollback?: (currentKeys: readonly string[]) => void;
  /** Optional callback when `write` rejects and at least one key is still current. */
  onError?: (error: unknown, message: string) => void;
}

export interface UseSettingsSaveQueueOptions {
  /** Optional error formatter (defaults to the authored failure plus the cause). */
  formatError?: (error: unknown, fallback: string) => string;
}

export interface SettingsSaveQueueController extends SettingsSaveBannerController {
  enqueue: <TResult = unknown>(task: QueuedSaveTask<TResult>) => Promise<boolean>;
}

/** Combine controllers rendered behind one page-level banner while keeping their queues independent. */
export function combineSettingsSaveControllers(
  controllers: readonly SettingsSaveBannerController[],
): SettingsSaveController {
  const failures = controllers.filter((controller) => controller.error !== null);
  const titles = failures.map((controller) => controller.errorTitle);
  const sharedTitle =
    failures.length > 0 &&
    titles.every((title): title is string => title !== null && title === titles[0])
      ? titles[0]!
      : null;
  return {
    saving: controllers.some((controller) => controller.saving),
    error: failures.length > 0 ? failures.map((controller) => controller.error).join(" ") : null,
    errorTitle: sharedTitle,
    canRetry: failures.some((controller) => controller.canRetry),
    save: () => Promise.resolve(false),
    retry: async () => {
      const results = await Promise.all(
        controllers
          .filter((controller) => controller.error !== null && controller.canRetry)
          .map((controller) => controller.retry()),
      );
      return results.length > 0 && results.every(Boolean);
    },
    dismiss: () => {
      for (const controller of controllers) controller.dismiss();
    },
    cancelPending: () => {
      for (const controller of controllers) controller.cancelPending();
    },
  };
}

function defaultApplyOptimistic(current: AppSettings, patch: SettingsPatch): AppSettings {
  return { ...current, ...patch } as AppSettings;
}

function keysOfPatch(patch: SettingsPatch): SettingsKey[] {
  return Object.keys(patch) as SettingsKey[];
}

function failureSignature(keys: SettingsKey[]): string {
  return [...keys].sort().join("\u0000");
}

function rawErrorDetail(error: unknown): string {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return stripIpcErrorPrefix(raw).trim();
}

function resolveErrorMessage(
  error: unknown,
  failure: string,
  options: SaveSettingsOptions | undefined,
  formatError: UseSettingsSaveOptions["formatError"],
): string {
  if (options?.errorText === false) return failure;
  if (formatError) return formatError(error, failure);
  const detail = rawErrorDetail(error);
  if (!detail || detail === failure) return failure;
  return `${failure} ${detail}`;
}

/** Extract the persisted value of each patched key from a `settings:set` response. */
function persistedPatchValues(
  saved: AppSettings | undefined,
  keys: SettingsKey[],
  patch: SettingsPatch,
): Record<string, unknown> {
  const values: Record<string, unknown> = {};
  for (const key of keys) {
    if (saved && Object.prototype.hasOwnProperty.call(saved, key)) {
      values[key] = (saved as Record<string, unknown>)[key];
      continue;
    }
    const patchValue = (patch as Record<string, unknown>)[key];
    values[key] = patchValue === null ? undefined : patchValue;
  }
  return values;
}

function patchValues(keys: SettingsKey[], patch: SettingsPatch): Record<string, unknown> {
  const values: Record<string, unknown> = {};
  for (const key of keys) {
    const patchValue = (patch as Record<string, unknown>)[key];
    values[key] = patchValue === null ? undefined : patchValue;
  }
  return values;
}

/** Merge only the supplied keys, preserving sibling controllers' optimistic values. */
function mergeKeys(
  current: AppSettings | undefined,
  values: Record<string, unknown>,
  fallback?: AppSettings,
): AppSettings {
  const next = { ...(current ?? fallback ?? {}) } as Record<string, unknown>;
  for (const [key, value] of Object.entries(values)) {
    if (value === undefined) delete next[key];
    else next[key] = value;
  }
  return next as AppSettings;
}

/**
 * Shared optimistic, serialized settings persistence hook backed by `settingsApi.set`.
 *
 * - Updates only the keys touched by a write in `queryKeys.settings` and serializes
 *   writes through a FIFO queue so controls stay enabled and never drop keyboard focus.
 * - Rolls back only the keys changed by a failed save (and not since superseded by a
 *   newer save for the same key), preserving concurrent sibling updates.
 * - Tracks failed writes per key so a later success for an unrelated control never
 *   swallows an earlier failure; Retry replays all still-current failures.
 * - Supports optional debounced revision tracking for live-preview pages. Retry never
 *   cancels a newer debounce or rewinds the revision watermark.
 * - When main persisted the value but a follow-up effect failed, keeps the saved value
 *   and surfaces a partially-applied error instead of rolling back.
 */
export function useSettingsSave(hookOptions: UseSettingsSaveOptions = {}): SettingsSaveController {
  const queryClient = React.useContext(QueryClientContext);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [errorTitle, setErrorTitle] = React.useState<string | null>(null);
  const [canRetry, setCanRetry] = React.useState(false);

  const optionsRef = React.useRef(hookOptions);
  React.useInsertionEffect(() => {
    optionsRef.current = hookOptions;
  });

  const mountedRef = React.useRef(true);
  const queueRef = React.useRef({
    chain: Promise.resolve(),
    pending: 0,
    confirmed: {} as AppSettings,
    keyLatestSequence: new Map<SettingsKey, number>(),
  });

  const sequenceRef = React.useRef(0);
  const failedRef = React.useRef<FailedSave[]>([]);
  const latestRevisionRef = React.useRef<number | null>(null);
  const debounceRef = React.useRef<{
    timer: ReturnType<typeof setTimeout> | null;
    resolve: ((ok: boolean) => void) | null;
  }>({ timer: null, resolve: null });

  React.useEffect(() => {
    mountedRef.current = true;
    const debounce = debounceRef.current;
    return () => {
      mountedRef.current = false;
      if (debounce.timer) {
        clearTimeout(debounce.timer);
        debounce.timer = null;
      }
      if (debounce.resolve) {
        debounce.resolve(false);
        debounce.resolve = null;
      }
    };
  }, []);

  const publishErrorState = React.useCallback(() => {
    if (!mountedRef.current) return;
    const failures = failedRef.current;
    if (failures.length === 0) {
      setError(null);
      setErrorTitle(null);
      setCanRetry(false);
      return;
    }
    setError(failures.map((failure) => failure.message).join(" "));
    const titles = failures.map((failure) => failure.title);
    setErrorTitle(
      titles.every((title): title is string => title !== null) &&
        titles.every((title) => title === titles[0])
        ? titles[0]!
        : null,
    );
    setCanRetry(true);
  }, []);

  const recordFailure = React.useCallback(
    (failure: FailedSave) => {
      failedRef.current = [
        ...failedRef.current.filter((entry) => entry.signature !== failure.signature),
        failure,
      ];
      publishErrorState();
    },
    [publishErrorState],
  );

  const clearFailuresCoveredBy = React.useCallback(
    (keys: SettingsKey[], revision?: number) => {
      if (failedRef.current.length === 0) return;
      const remaining = failedRef.current.filter((entry) => {
        if (entry.keys.every((key) => keys.includes(key))) return false;
        // A newer revision-tracked write supersedes failures recorded against an
        // older revision, even when it touches a different key.
        if (
          revision !== undefined &&
          entry.options?.revision !== undefined &&
          entry.options.revision < revision
        ) {
          return false;
        }
        return true;
      });
      if (remaining.length === failedRef.current.length) return;
      failedRef.current = remaining;
      publishErrorState();
    },
    [publishErrorState],
  );

  const clearErrorState = React.useCallback(() => {
    failedRef.current = [];
    if (mountedRef.current) {
      setError(null);
      setErrorTitle(null);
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
      callOptions: SaveSettingsOptions | undefined,
      sequence: number,
    ): Promise<boolean> => {
      const state = queueRef.current;
      const {
        optimistic: hookOptimistic = true,
        applyOptimistic,
        afterSave,
        formatError,
      } = optionsRef.current;
      const optimistic = callOptions?.optimistic ?? hookOptimistic;
      const keys = keysOfPatch(patch);
      const signature = failureSignature(keys);
      const revision = callOptions?.revision;

      const previous = queryClient?.getQueryData<AppSettings>(queryKeys.settings);
      if (state.pending === 0) {
        state.confirmed = previous ? { ...previous } : {};
      }
      state.pending += 1;
      for (const key of keys) state.keyLatestSequence.set(key, sequence);

      if (optimistic && previous) {
        const merge = applyOptimistic ?? defaultApplyOptimistic;
        queryClient?.setQueryData<AppSettings>(queryKeys.settings, merge(previous, patch));
      }

      if (mountedRef.current) setSaving(true);

      const isRevisionCurrent = () =>
        revision === undefined || latestRevisionRef.current === revision;

      const updateConfirmed = (values: Record<string, unknown>) => {
        state.confirmed = mergeKeys(state.confirmed, values);
      };

      const publishPersisted = (values: Record<string, unknown>, publishSequence: number) => {
        updateConfirmed(values);
        if (!queryClient) return;
        const visible: Record<string, unknown> = {};
        for (const key of keys) {
          if (state.keyLatestSequence.get(key) === publishSequence) {
            visible[key] = values[key];
          }
        }
        if (Object.keys(visible).length === 0) return;
        queryClient.setQueryData<AppSettings>(queryKeys.settings, (current) =>
          mergeKeys(current, visible, state.confirmed),
        );
      };

      let settledOk = false;

      const execute = async (outerIsCurrent: () => boolean) => {
        if (!outerIsCurrent() || !isRevisionCurrent()) return;
        let saved: AppSettings;
        try {
          saved = await settingsApi.set(patch);
        } catch (caught) {
          const detail = rawErrorDetail(caught);
          const partialDetail = settingsEffectsFailureDetail(detail);
          if (partialDetail !== null) {
            // Main persisted the value before its side effects failed. Keep the
            // persisted value instead of rolling it back, and let Retry reapply it.
            const values = patchValues(keys, patch);
            publishPersisted(values, sequence);
            if (outerIsCurrent() && isRevisionCurrent()) {
              const message = `${failure} Aiden saved this change, but could not apply everything: ${partialDetail}`;
              recordFailure({
                patch,
                failure,
                message,
                title: "Saved, but not fully applied",
                options: callOptions,
                keys,
                signature,
                persisted: true,
                sequence,
              });
              callOptions?.onError?.(caught, message);
            }
            settledOk = false;
            return;
          }

          if (optimistic) {
            const restoreKeys = keys.filter((key) => state.keyLatestSequence.get(key) === sequence);
            if (restoreKeys.length > 0) {
              const restored: Record<string, unknown> = {};
              for (const key of restoreKeys) {
                restored[key] = (state.confirmed as Record<string, unknown>)[key];
              }
              queryClient?.setQueryData<AppSettings>(queryKeys.settings, (current) =>
                mergeKeys(current, restored, state.confirmed),
              );
            }
          }
          settledOk = false;
          if (outerIsCurrent() && isRevisionCurrent()) {
            const message = resolveErrorMessage(caught, failure, callOptions, formatError);
            recordFailure({
              patch,
              failure,
              message,
              title: null,
              options: callOptions,
              keys,
              signature,
              persisted: false,
              sequence,
            });
            callOptions?.onError?.(caught, message);
          }
          return;
        }

        if (!outerIsCurrent() || !isRevisionCurrent()) {
          // A newer revision superseded this persisted write; do not publish its
          // snapshot over the newer preview or its pending save.
          settledOk = false;
          return;
        }

        const values = persistedPatchValues(saved, keys, patch);
        publishPersisted(values, sequence);

        let followUpError: unknown = null;
        try {
          await afterSave?.(saved);
          await callOptions?.afterSave?.(saved);
        } catch (caught) {
          followUpError = caught;
        }
        if (!outerIsCurrent() || !isRevisionCurrent()) {
          settledOk = false;
          return;
        }
        if (followUpError !== null) {
          const detail = rawErrorDetail(followUpError) || "Follow-up update failed.";
          const message = `${failure} Aiden saved the change, but could not finish updating: ${detail}`;
          recordFailure({
            patch,
            failure,
            message,
            title: "Saved, but not fully applied",
            options: callOptions,
            keys,
            signature,
            persisted: true,
            sequence,
          });
          callOptions?.onError?.(followUpError, message);
          settledOk = false;
          return;
        }

        clearFailuresCoveredBy(keys, revision);
        settledOk = true;
        callOptions?.onSuccess?.(saved);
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
    [clearFailuresCoveredBy, queryClient, recordFailure],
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
      const sequence = ++sequenceRef.current;
      for (const key of keysOfPatch(patch)) {
        queueRef.current.keyLatestSequence.set(key, sequence);
      }

      if (delay <= 0) {
        cancelPending();
        return enqueueImmediate(patch, failure, callOptions, sequence);
      }

      cancelPending();
      return new Promise<boolean>((resolve) => {
        debounceRef.current.resolve = resolve;
        debounceRef.current.timer = setTimeout(() => {
          debounceRef.current.timer = null;
          debounceRef.current.resolve = null;
          void enqueueImmediate(patch, failure, callOptions, sequence).then(resolve);
        }, delay);
      });
    },
    [cancelPending, enqueueImmediate],
  );

  const retry = React.useCallback(async (): Promise<boolean> => {
    const failures = [...failedRef.current];
    if (failures.length === 0) return false;
    const state = queueRef.current;
    const retryable = failures.filter((entry) => {
      if (
        entry.options?.revision !== undefined &&
        latestRevisionRef.current !== entry.options.revision
      ) {
        return false;
      }
      return entry.keys.every((key) => state.keyLatestSequence.get(key) === entry.sequence);
    });
    if (retryable.length === 0) return false;
    const results = await Promise.all(
      retryable.map((entry) => {
        // Do not touch latestRevisionRef: retrying a still-current revision keeps
        // its watermark, and stale revisions were filtered out above.
        const sequence = ++sequenceRef.current;
        const result = enqueueImmediate(
          entry.patch,
          entry.failure,
          { ...entry.options, debounceMs: 0 },
          sequence,
        );
        return result;
      }),
    );
    return results.every(Boolean);
  }, [enqueueImmediate]);

  const dismiss = React.useCallback(() => {
    clearErrorState();
  }, [clearErrorState]);

  return {
    saving,
    error,
    errorTitle,
    canRetry,
    save,
    retry,
    dismiss,
    cancelPending,
  };
}

interface FailedQueuedSave {
  task: QueuedSaveTask<unknown>;
  message: string;
  title: string | null;
  keys: string[];
  signature: string;
  sequence: number;
}

function normalizeQueueKeys(key: string | readonly string[]): string[] {
  const list = typeof key === "string" ? [key] : [...key];
  return list.length > 0 ? list : ["__default__"];
}

function queueFailureSignature(keys: readonly string[]): string {
  return [...keys].sort().join("\u0000");
}

/**
 * Generalized FIFO save queue and failure-tracking controller for dedicated
 * `AppSettings` channels and domain settings APIs (`ttsApi`, `browserApi`,
 * `aidenMcpApi`, `hooksApi`, `workspacesApi`, `webSearchApi`).
 */
export function useSettingsSaveQueue(
  hookOptions: UseSettingsSaveQueueOptions = {},
): SettingsSaveQueueController {
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [errorTitle, setErrorTitle] = React.useState<string | null>(null);
  const [canRetry, setCanRetry] = React.useState(false);

  const optionsRef = React.useRef(hookOptions);
  React.useInsertionEffect(() => {
    optionsRef.current = hookOptions;
  });

  const mountedRef = React.useRef(true);
  const queueRef = React.useRef({
    chain: Promise.resolve(),
    pending: 0,
    keyLatestSequence: new Map<string, number>(),
  });
  const sequenceRef = React.useRef(0);
  const failedRef = React.useRef<FailedQueuedSave[]>([]);

  React.useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const publishErrorState = React.useCallback(() => {
    if (!mountedRef.current) return;
    const failures = failedRef.current;
    if (failures.length === 0) {
      setError(null);
      setErrorTitle(null);
      setCanRetry(false);
      return;
    }
    setError(failures.map((failure) => failure.message).join(" "));
    const titles = failures.map((failure) => failure.title);
    setErrorTitle(
      titles.every((title): title is string => title !== null) &&
        titles.every((title) => title === titles[0])
        ? titles[0]!
        : null,
    );
    setCanRetry(true);
  }, []);

  const recordFailure = React.useCallback(
    (failure: FailedQueuedSave) => {
      failedRef.current = [
        ...failedRef.current.filter((entry) => entry.signature !== failure.signature),
        failure,
      ];
      publishErrorState();
    },
    [publishErrorState],
  );

  const clearFailuresCoveredBy = React.useCallback(
    (keys: readonly string[]) => {
      if (failedRef.current.length === 0) return;
      const remaining = failedRef.current.filter(
        (entry) => !entry.keys.every((k) => keys.includes(k)),
      );
      if (remaining.length === failedRef.current.length) return;
      failedRef.current = remaining;
      publishErrorState();
    },
    [publishErrorState],
  );

  const enqueueWithSequence = React.useCallback(
    <TResult>(task: QueuedSaveTask<TResult>, sequence: number): Promise<boolean> => {
      const state = queueRef.current;
      const keys = normalizeQueueKeys(task.key);
      const signature = queueFailureSignature(keys);
      state.pending += 1;
      for (const k of keys) state.keyLatestSequence.set(k, sequence);

      const rollbackFn = task.optimistic?.();
      if (mountedRef.current) setSaving(true);

      let settledOk = false;

      const taskPromise = state.chain.then(async () => {
        try {
          let result: TResult;
          try {
            result = await task.write();
          } catch (caught) {
            const currentKeys = keys.filter((k) => state.keyLatestSequence.get(k) === sequence);
            if (currentKeys.length > 0) {
              rollbackFn?.();
              task.onRollback?.(currentKeys);
              const message = resolveErrorMessage(
                caught,
                task.failure,
                task.errorText === false ? { errorText: false } : undefined,
                optionsRef.current.formatError,
              );
              recordFailure({
                task: task as QueuedSaveTask<unknown>,
                message,
                title: null,
                keys,
                signature,
                sequence,
              });
              task.onError?.(caught, message);
            }
            settledOk = false;
            return settledOk;
          }

          try {
            await task.onSuccess?.(result);
          } catch (caught) {
            const currentKeys = keys.filter((k) => state.keyLatestSequence.get(k) === sequence);
            if (currentKeys.length > 0) {
              const detail = rawErrorDetail(caught) || "Follow-up update failed.";
              const message = `${task.failure} Aiden saved the change, but could not finish updating: ${detail}`;
              recordFailure({
                task: task as QueuedSaveTask<unknown>,
                message,
                title: "Saved, but not fully applied",
                keys,
                signature,
                sequence,
              });
              task.onError?.(caught, message);
            }
            settledOk = false;
            return settledOk;
          }

          clearFailuresCoveredBy(keys);
          settledOk = true;
          return settledOk;
        } finally {
          state.pending -= 1;
          if (state.pending === 0 && mountedRef.current) {
            setSaving(false);
          }
        }
      });

      state.chain = taskPromise.then(
        () => undefined,
        () => undefined,
      );

      return taskPromise;
    },
    [clearFailuresCoveredBy, recordFailure],
  );

  const enqueue = React.useCallback(
    <TResult = unknown>(task: QueuedSaveTask<TResult>): Promise<boolean> => {
      const sequence = ++sequenceRef.current;
      return enqueueWithSequence(task, sequence);
    },
    [enqueueWithSequence],
  );

  const retry = React.useCallback(async (): Promise<boolean> => {
    const failures = [...failedRef.current];
    if (failures.length === 0) return false;
    const state = queueRef.current;
    const retryable = failures.filter((entry) =>
      entry.keys.every((k) => state.keyLatestSequence.get(k) === entry.sequence),
    );
    if (retryable.length === 0) return false;
    const results = await Promise.all(
      retryable.map((entry) => {
        const sequence = ++sequenceRef.current;
        return enqueueWithSequence(entry.task, sequence);
      }),
    );
    return results.every(Boolean);
  }, [enqueueWithSequence]);

  const dismiss = React.useCallback(() => {
    failedRef.current = [];
    if (mountedRef.current) {
      setError(null);
      setErrorTitle(null);
      setCanRetry(false);
    }
  }, []);

  const cancelPending = React.useCallback(() => {}, []);

  return {
    saving,
    error,
    errorTitle,
    canRetry,
    enqueue,
    retry,
    dismiss,
    cancelPending,
  };
}
