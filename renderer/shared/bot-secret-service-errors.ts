/**
 * Closed set of safe, user-facing diagnostics for Linux Secret Service
 * failures in Bot authority storage. Never includes paths, D-Bus addresses,
 * environment variables, or helper stderr.
 */
export type BotSecretServiceFailureReason =
  | "secret-service-locked"
  | "secret-service-unavailable"
  | "secret-service-missing-libsecret"
  | "secret-service-helper-unavailable";

export const BOT_SECRET_SERVICE_GUIDANCE: Readonly<Record<BotSecretServiceFailureReason, string>> =
  {
    "secret-service-locked":
      "Your desktop keyring is locked. Unlock your Secret Service keyring (for example GNOME Keyring) and restart Aiden to use Bots.",
    "secret-service-unavailable":
      "No desktop Secret Service keyring is running. Start a Secret Service keyring (for example GNOME Keyring) and restart Aiden to use Bots.",
    "secret-service-missing-libsecret":
      "Aiden's Bot keyring helper requires libsecret (libsecret-1.so.0). Install libsecret and restart Aiden to use Bots.",
    "secret-service-helper-unavailable":
      "Aiden's Bot keyring helper couldn't start. Check that your Secret Service keyring is installed and running, then restart Aiden.",
  };

const SAFE_GUIDANCE_MESSAGES = new Set<string>(Object.values(BOT_SECRET_SERVICE_GUIDANCE));

export function botSecretServiceGuidance(
  reason: BotSecretServiceFailureReason | undefined,
): string | undefined {
  return reason ? BOT_SECRET_SERVICE_GUIDANCE[reason] : undefined;
}

export function isBotSecretServiceGuidanceMessage(message: string): boolean {
  return SAFE_GUIDANCE_MESSAGES.has(message);
}
