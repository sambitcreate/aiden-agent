import * as fs from "node:fs/promises";
import { createKeyedSerial } from "../bot-routine-notes.js";
import type { ForegroundComposioSettingsClientPort } from "../foreground-composio-settings-client.js";
import type { McpServer } from "../types.js";
import {
  checkComposioCalendarRead,
  publicComposioCalendarReadCheckResult,
  type ComposioCalendarReadCheckResult,
} from "./composio-calendar-read-check.js";
import { saveComposioDiagnosticFile } from "./composio-diagnostic-storage.js";
import { createComposioSettingsProbe } from "./composio-settings-probe.js";

export const COMPOSIO_CALENDAR_READ_CHECK_FILE = "composio-calendar-read-check.json";
const serialize = createKeyedSerial();

/** Bounded private diagnostics only. No account identities or runtime authority. */
export async function saveComposioCalendarReadCheck(
  profileDir: string,
  result: ComposioCalendarReadCheckResult,
  current: () => Promise<void>,
): Promise<void> {
  await saveComposioDiagnosticFile({
    resolveDirectory: () => fs.realpath(profileDir),
    serialize,
    fileName: COMPOSIO_CALENDAR_READ_CHECK_FILE,
    current,
    normalizePayload: () => {
      const view = publicComposioCalendarReadCheckResult(result);
      return {
        checkedAt: view.checkedAt,
        payload: {
          version: 1,
          checkedAt: view.checkedAt,
          status: view.status,
          code: view.code,
          privateProof: result.privateProof,
        },
      };
    },
    isValidExisting: (existing) => {
      const previous = existing as unknown as ComposioCalendarReadCheckResult;
      const view = publicComposioCalendarReadCheckResult(previous);
      return (
        previous.checkedAt === view.checkedAt &&
        previous.status === view.status &&
        previous.code === view.code
      );
    },
    errors: {
      unavailableDirectory: "Calendar check storage is unavailable.",
      tooLarge: "Calendar check storage is full.",
      directoryChanged: "Calendar check storage changed.",
      unsafeTarget: "Calendar check storage is unavailable.",
      invalidExisting: "Calendar check storage is unavailable.",
    },
  });
}

/** Separate explicit Settings action: metadata, invalid-account refusal and bounded reads. */
export function createComposioSettingsCalendarReadCheck(ports: {
  configured(): Promise<McpServer | undefined>;
  withClient<T>(
    server: McpServer,
    signal: AbortSignal,
    action: (raw: ForegroundComposioSettingsClientPort) => Promise<T>,
  ): Promise<T>;
  publish(result: ComposioCalendarReadCheckResult, current: () => Promise<void>): Promise<void>;
  now?(): number;
  timeoutMs?: number;
}) {
  return createComposioSettingsProbe<ComposioCalendarReadCheckResult, { message: string }>({
    ports,
    invalidDeadlineMessage: "Invalid Calendar check deadline.",
    cancelledMessage: "Calendar check cancelled.",
    run: ({ raw, signal, current, timeoutMs }) =>
      checkComposioCalendarRead(raw, {
        signal,
        current,
        now: ports.now,
        timeoutMs,
      }),
    toPublicResult: (result) => ({
      message: publicComposioCalendarReadCheckResult(result).message,
    }),
    onFailure: () => ({
      message:
        "The Calendar read check could not finish. Review the existing connection and try again.",
    }),
  });
}
