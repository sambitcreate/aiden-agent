import { isBotSecretServiceGuidanceMessage } from "../shared/bot-secret-service-errors";
import { stripIpcErrorPrefix } from "./ipc-error";

export interface BotsLoadError {
  detail: string;
  /** Whether Try again can help. Secret Service guidance asks for a restart instead. */
  retry: boolean;
}

/**
 * What the Bots list error says, in the Bots page and the Bots sidebar alike.
 * Only the closed, known-safe Secret Service guidance passes through; any other
 * error keeps the generic startup copy, so paths, bus details or raw helper
 * output never reach the UI. Bot startup does not run again until Aiden
 * restarts, so the keyring guidance offers no Try again.
 */
export function botsLoadError(error: unknown): BotsLoadError {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  const stripped = stripIpcErrorPrefix(raw).trim();
  return isBotSecretServiceGuidanceMessage(stripped)
    ? { detail: stripped, retry: false }
    : { detail: "Check that Aiden finished starting, then try again.", retry: true };
}
