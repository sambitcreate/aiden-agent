import * as fs from "node:fs/promises";
import path from "node:path";
import { botDirectoryName } from "../bot-runtime/harness-host.js";
import { saveComposioDiagnosticFile } from "./composio-diagnostic-storage.js";
import {
  publicComposioWatchProbeResult,
  type ComposioWatchProbeResult,
} from "./connector-watch-composio-probe.js";

export const COMPOSIO_INSPECTION_FILE = "connector-watch-composio-inspection.json";

function validDiagnostic(record: ComposioWatchProbeResult): boolean {
  const view = publicComposioWatchProbeResult(record);
  return (
    record.checkedAt === view.checkedAt &&
    record.status === view.status &&
    record.code === view.code
  );
}

/** Structural evidence produced by the probe, kept beside the Bot's private session. */
export async function saveComposioWatchInspection(
  profileDir: string,
  botId: string,
  result: ComposioWatchProbeResult,
  assertCurrent: () => Promise<void>,
): Promise<void> {
  // No mkdir: a removed Bot must never be recreated by an inspection finishing late.
  // The caller holds the Bot's mutation lock.
  await saveComposioDiagnosticFile({
    resolveDirectory: async () =>
      path.join(await fs.realpath(profileDir), "bots", botDirectoryName(botId)),
    fileName: COMPOSIO_INSPECTION_FILE,
    current: assertCurrent,
    normalizePayload: () => {
      if (!validDiagnostic(result)) throw new Error("The inspection diagnostic is invalid.");
      const view = publicComposioWatchProbeResult(result);
      // Only the probe's closed, host-private structural view is retained. No raw response is accepted here.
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
    isValidExisting: (existing) => validDiagnostic(existing as unknown as ComposioWatchProbeResult),
    errors: {
      unavailableDirectory: "The Bot's private directory is unavailable.",
      tooLarge: "The inspection record is too large.",
      directoryChanged: "The Bot's private directory changed.",
      unsafeTarget: "The inspection record is unsafe.",
      invalidExisting: "The saved inspection diagnostic is invalid or from a newer version.",
    },
  });
}
