import {
  isSafeSubagentIdentifier,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "../../../renderer/shared/subagent-safe-text.js";

export const SUBAGENT_NOTIFICATION_MAX_LABEL_CHARS = 80;
const MAX_SEEN_NOTIFICATION_KEYS = 512;

export interface SubagentOsNotification {
  on(event: "click", listener: () => void): unknown;
  show(): void;
}

export interface SubagentNotificationPayload {
  readonly title: string;
  readonly body: string;
}

export interface SubagentNotificationDependencies {
  readonly isSupported: () => boolean;
  readonly isAppFocused: () => boolean;
  readonly chatExists: (chatId: string) => Promise<boolean> | boolean;
  readonly create: (options: SubagentNotificationPayload) => SubagentOsNotification;
  readonly openPath: (path: string) => void | Promise<void>;
  readonly onError?: (stage: "delivery" | "navigation", error: unknown) => void;
}

function fixedBodyForState(state: SubagentRunSnapshotV2["state"]): string | null {
  switch (state) {
    case "needs_attention":
      return "Needs your input";
    case "failed":
      return "Stopped with an error";
    case "timed_out":
      return "Timed out";
    default:
      return null;
  }
}

function sanitizeNotificationLabel(label: string): string {
  const single = sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(label)).trim();
  if (!single) return "Background helper";
  const chars = Array.from(single);
  if (chars.length <= SUBAGENT_NOTIFICATION_MAX_LABEL_CHARS) return single;
  return `${chars
    .slice(0, SUBAGENT_NOTIFICATION_MAX_LABEL_CHARS - 1)
    .join("")
    .trimEnd()}…`;
}

/**
 * Build a strictly sanitized, single-line OS notification payload for a
 * background subagent that needs human attention or failed terminally.
 * Contains ONLY the sanitized helper label and a fixed state phrase — never
 * raw reports, prompts, errors, secrets, or host paths.
 */
export function buildSubagentNotificationPayload(
  snapshot: SubagentRunSnapshotV2,
): SubagentNotificationPayload | null {
  if (snapshot.execution !== "background") return null;
  const body = fixedBodyForState(snapshot.state);
  if (!body) return null;
  return {
    title: sanitizeNotificationLabel(snapshot.label),
    body,
  };
}

/**
 * Build a validated deep-link path to open the chat and highlight a specific
 * subagent run in the side panel. Fails closed if either identifier is unsafe.
 */
export function buildSubagentDeepLinkPath(chatId: string, runId: string): string | null {
  if (!isSafeSubagentIdentifier(chatId) || !isSafeSubagentIdentifier(runId)) {
    return null;
  }
  return `/chat/${encodeURIComponent(chatId)}?subagentRunId=${encodeURIComponent(runId)}`;
}

/**
 * Electron-free OS notification controller for background subagents. Fires
 * only when the application window is unfocused, deduplicates per
 * `(runId, revision)`, and validates chat existence before deep-linking.
 */
export function createSubagentNotificationService(dependencies: SubagentNotificationDependencies) {
  const seenKeys = new Set<string>();

  const report = (stage: "delivery" | "navigation", error: unknown) => {
    try {
      dependencies.onError?.(stage, error);
    } catch {
      // Diagnostics are best-effort and must never affect lifecycle updates.
    }
  };

  const rememberKey = (key: string): boolean => {
    if (seenKeys.has(key)) return false;
    if (seenKeys.size >= MAX_SEEN_NOTIFICATION_KEYS) {
      const oldest = seenKeys.values().next().value;
      if (oldest !== undefined) seenKeys.delete(oldest);
    }
    seenKeys.add(key);
    return true;
  };

  return {
    notify(snapshot: SubagentRunSnapshotV2): boolean {
      const payload = buildSubagentNotificationPayload(snapshot);
      if (!payload) return false;
      const deepLink = buildSubagentDeepLinkPath(snapshot.chatId, snapshot.runId);
      if (!deepLink) return false;
      try {
        if (dependencies.isAppFocused() || !dependencies.isSupported()) {
          return false;
        }
        const dedupeKey = `${snapshot.runId}:${snapshot.revision}:${snapshot.state}`;
        if (!rememberKey(dedupeKey)) return false;
        const notification = dependencies.create(payload);
        const targetChatId = snapshot.chatId;
        const targetRunId = snapshot.runId;
        notification.on("click", () => {
          void Promise.resolve()
            .then(async () => {
              const verifiedPath = buildSubagentDeepLinkPath(targetChatId, targetRunId);
              if (!verifiedPath) return;
              const exists = await dependencies.chatExists(targetChatId);
              if (!exists) return;
              await dependencies.openPath(verifiedPath);
            })
            .catch((error: unknown) => report("navigation", error));
        });
        notification.show();
        return true;
      } catch (error) {
        report("delivery", error);
        return false;
      }
    },
  };
}
