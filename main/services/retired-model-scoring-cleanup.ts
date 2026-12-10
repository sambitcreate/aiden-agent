import { app, logger } from "../platform.js";
import { piCredentialStore } from "./pi-credential-store.js";
import { secrets } from "./secrets.js";
import {
  removeRetiredModelScoringData,
  removeRetiredTelegramData,
  RETIRED_DESKTOP_MODEL_SCORING,
} from "./retired-model-scoring-cleanup-core.js";

function reportFailure(item: string, error: unknown): void {
  logger.debug("retired-data", `Could not remove ${item}; it will be retried next launch.`, {
    errorType: error instanceof Error ? error.name : typeof error,
  });
}

/**
 * Delete the retired benchmark, Artificial Analysis, measured-pace and Telegram
 * data. Runs at startup (not awaited) and on onboarding reset. Never rejects; a
 * failure is logged and the next run tries again.
 */
export async function cleanUpRetiredData(): Promise<void> {
  try {
    const directory = app.getPath("userData");
    await Promise.all([
      removeRetiredModelScoringData({
        directory,
        ...RETIRED_DESKTOP_MODEL_SCORING,
        credentials: {
          has: async (id) =>
            (await piCredentialStore.list()).some((entry) => entry.providerId === id),
          delete: (id) => piCredentialStore.delete(id),
        },
        onFailure: reportFailure,
      }),
      removeRetiredTelegramData({
        directory,
        deleteTokens: () => secrets.deleteKeyFamily("telegram"),
        onFailure: reportFailure,
      }),
    ]);
  } catch (error) {
    reportFailure("retired data", error);
  }
}
