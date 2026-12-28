import * as fs from "node:fs/promises";
import { createKeyedSerial } from "../bot-routine-notes.js";
import { COMPOSIO_WATCH_INVENTORY_LIMITS } from "../mcp-tool-inventory.js";
import type { ForegroundComposioSettingsClientPort } from "../foreground-composio-settings-client.js";
import type { McpServer } from "../types.js";
import { saveComposioDiagnosticFile } from "./composio-diagnostic-storage.js";
import { createComposioSettingsProbe } from "./composio-settings-probe.js";
import {
  inspectComposioWatchSchemas,
  publicComposioWatchProbeResult,
  type ComposioWatchProbeResult,
  type ComposioWatchProbePublicResult,
} from "./connector-watch-composio-probe.js";

export const COMPOSIO_SETTINGS_INSPECTION_FILE = "composio-watch-inspection.json";
const serialize = createKeyedSerial();

/** Settings-owned evidence never writes a Bot's definition, access binding or session. */
export async function saveComposioSettingsInspection(
  profileDir: string,
  result: ComposioWatchProbeResult,
  current: () => Promise<void>,
): Promise<void> {
  await saveComposioDiagnosticFile({
    resolveDirectory: () => fs.realpath(profileDir),
    serialize,
    fileName: COMPOSIO_SETTINGS_INSPECTION_FILE,
    current,
    normalizePayload: () => {
      const view = publicComposioWatchProbeResult(result);
      return {
        checkedAt: view.checkedAt,
        payload: {
          version: 1,
          checkedAt: view.checkedAt,
          status: view.status,
          code: view.code,
          ...(result.privateProof ? { privateProof: result.privateProof } : {}),
        },
      };
    },
    isValidExisting: (existing) => {
      const previous = existing as unknown as ComposioWatchProbeResult;
      const view = publicComposioWatchProbeResult(previous);
      return (
        previous.checkedAt === view.checkedAt &&
        previous.code === view.code &&
        previous.status === view.status
      );
    },
    errors: {
      unavailableDirectory: "Inspection storage is unavailable.",
      tooLarge: "Inspection storage is full.",
      directoryChanged: "Inspection storage changed.",
      unsafeTarget: "Inspection storage is unavailable.",
      invalidExisting: "Inspection storage is unavailable.",
    },
  });
}

/** An explicit Settings action uses the person's service allowance, without editing Bot grants. */
export function createComposioSettingsInspection(ports: {
  configured(): Promise<McpServer | undefined>;
  withClient<T>(
    server: McpServer,
    signal: AbortSignal,
    action: (raw: ForegroundComposioSettingsClientPort) => Promise<T>,
  ): Promise<T>;
  publish(result: ComposioWatchProbeResult, current: () => Promise<void>): Promise<void>;
  now?(): number;
  timeoutMs?: number;
}) {
  return createComposioSettingsProbe<ComposioWatchProbeResult, ComposioWatchProbePublicResult>({
    ports,
    invalidDeadlineMessage: "Invalid inspection deadline.",
    cancelledMessage: "Inspection cancelled.",
    run: ({ raw, signal, current, now }) =>
      inspectComposioWatchSchemas(
        {
          foreground: true,
          assertCurrent: current,
          listTools: async (cursor) => {
            if (cursor !== undefined) throw new Error("Incomplete tool metadata.");
            await current();
            const tools = await raw.list(COMPOSIO_WATCH_INVENTORY_LIMITS);
            await current();
            return { tools, nextCursor: null };
          },
          call: async (tool, args) => {
            if (tool !== "COMPOSIO_SEARCH_TOOLS" && tool !== "COMPOSIO_GET_TOOL_SCHEMAS")
              throw new Error("Unsupported inspection operation.");
            await current();
            return raw.call(tool, args);
          },
        },
        { kind: "both", signal, now },
      ),
    toPublicResult: (result) => publicComposioWatchProbeResult(result),
    onFailure: ({ checkedAt, lifetimeAborted, timedOut }) =>
      publicComposioWatchProbeResult({
        available: false,
        checkedAt,
        status: "unavailable",
        code: lifetimeAborted ? "cancelled" : timedOut ? "timed_out" : "inspection_failed",
      }),
  });
}
