import { configStore } from "./config-store.js";
import { imageGeneration } from "./image-generation/runtime-main.js";
import { mcpOAuthStore } from "./mcp-oauth-store.js";
import { deleteEveryCredential, performOnboardingReset } from "./onboarding-reset-core.js";
import { piCredentialStore } from "./pi-credential-store.js";
import { cleanUpRetiredModelScoring } from "./retired-model-scoring-cleanup.js";
import { resetLegacyPiCredentialMigration } from "./legacy-pi-credential-migration-core.js";
import { secrets } from "./secrets.js";

async function clearPiCredentials(): Promise<void> {
  const credentials = await piCredentialStore.list();
  await deleteEveryCredential(
    credentials.map((credential) => credential.providerId),
    (providerId) => piCredentialStore.delete(providerId),
  );
}

/** Clear setup and preferences while preserving user-created work. */
export function resetOnboardingData(): Promise<void> {
  return performOnboardingReset({
    clearImageGeneration: () => imageGeneration.clearAll(),
    clearRetiredModelScoring: cleanUpRetiredModelScoring,
    resetConfiguration: () => configStore.resetUserSetup(),
    clearLegacySecrets: () => secrets.clearAll(),
    clearPiCredentials,
    clearMcpOAuth: () => mcpOAuthStore.clearAll(),
  }).finally(() => {
    resetLegacyPiCredentialMigration();
  });
}
