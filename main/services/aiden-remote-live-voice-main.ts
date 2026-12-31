/**
 * Builds the desktop's Live voice relay for paired phones (Remote revision 72).
 * The computer's own Google API key, approved Live model and chosen voice are
 * used; nothing here reaches the network until a phone starts a call.
 */
import {
  AidenRemoteLiveVoiceService,
  type AidenRemoteLiveVoiceCredential,
} from "./aiden-remote-live-voice.js";
import { configStore } from "./config-store.js";
import { piCredentialStore } from "./pi-credential-store.js";
import {
  experimentalGeminiLiveModel,
  geminiLiveScreenEnabled,
} from "./gemini-live/feature-flag.js";
import { GeminiLiveProtocol } from "./gemini-live/protocol.js";
import { createOwnedGoogleGenAIConnector } from "./gemini-live/owned-sdk-connector.js";
import { safeGeminiLiveStartError } from "./gemini-live/service.js";
import { aidenLivePreferences } from "../../renderer/shared/aiden-live-settings.js";

/** The fixed text a phone sees when a call cannot start; never the provider's own words. */
export function liveVoiceStartFailureMessage(reason: string): string {
  switch (reason) {
    case "google_live_authentication_failed":
      return "Google rejected the API key on your computer. Replace it in Aiden's Settings.";
    case "google_live_quota_exceeded":
      return "Google Live quota is used up for the API key on your computer.";
    case "google_live_model_unavailable":
      return "Google Live is unavailable for the API key or region on your computer.";
    case "google_live_service_unavailable":
      return "Google Live is temporarily unavailable. Try again shortly.";
    case "google_live_network_failed":
      return "Your computer could not reach Google Live. Check its network and try again.";
    default:
      return "The Live call could not start.";
  }
}

async function readCredential(): Promise<AidenRemoteLiveVoiceCredential> {
  let credential: Awaited<ReturnType<typeof piCredentialStore.read>>;
  try {
    credential = await piCredentialStore.read("google");
  } catch {
    return { reason: "unavailable" };
  }
  if (!credential) return { reason: "missing_google_credential" };
  if (credential.type !== "api_key") return { reason: "google_oauth_unsupported" };
  const key = typeof credential.key === "string" ? credential.key.trim() : "";
  return key ? { apiKey: key } : { reason: "google_api_key_invalid" };
}

/** The relay the running Remote server serves, so a Settings change can reach its calls. */
let currentRelay: AidenRemoteLiveVoiceService | null = null;

/**
 * Ends the phones' running Live calls when Live is no longer available on this
 * computer (Aiden Live turned off, or the Google key gone). Called by the
 * settings effects right after Aiden Live is turned off.
 */
export async function recheckPhoneLiveVoiceCalls(): Promise<void> {
  await currentRelay?.recheckAvailability();
}

/** Null when this build has no approved Live model, so the `/live` routes stay unwired. */
export function createDesktopLiveVoiceService(): AidenRemoteLiveVoiceService | null {
  if (experimentalGeminiLiveModel() === null) return null;
  const relay = new AidenRemoteLiveVoiceService({
    enabled: async () =>
      experimentalGeminiLiveModel() !== null &&
      (await configStore.getSettings()).aidenLiveEnabled !== false,
    credential: readCredential,
    // Camera stills share Live's visual-input kill switch with screen sharing.
    camera: () => geminiLiveScreenEnabled(),
    createProtocol: async ({ apiKey, signal, onEvent }) => {
      const model = experimentalGeminiLiveModel();
      if (model === null) throw new Error("Live is unavailable in this build.");
      let voice: string | null = null;
      try {
        voice = aidenLivePreferences(await configStore.getSettings()).voice ?? null;
      } catch {
        // A settings read failure keeps the provider's default voice.
      }
      return new GeminiLiveProtocol({
        connector: createOwnedGoogleGenAIConnector({ apiKey }),
        model,
        signal,
        onEvent,
        ...(voice ? { voice } : {}),
      });
    },
    describeStartError: (error) =>
      liveVoiceStartFailureMessage(safeGeminiLiveStartError(error).reason),
  });
  currentRelay = relay;
  return relay;
}
