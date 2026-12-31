import { logger } from "../platform.js";
import { configStore } from "./config-store.js";
import {
  runProcessLegacyPiCredentialMigration,
  type LegacyPiCredentialMigrationGateOptions,
} from "./legacy-pi-credential-migration-core.js";
import { providerRegistry } from "./provider-registry.js";

export function listProvidersWithLegacyPiCredentialMigration(
  options?: LegacyPiCredentialMigrationGateOptions,
) {
  return runProcessLegacyPiCredentialMigration(
    {
      listProviders: () => configStore.listProviders(),
      migrationReady: () => configStore.providerLegacyCredentialMigrationReady(),
      migrate: (force) =>
        providerRegistry.migrateLegacyApiKeys(force ? { force: true } : undefined),
      onDeferred: () => {
        logger.warn(
          "providers",
          "Deferred legacy Pi credential migration until portable provider aliases are safe.",
        );
      },
      onMigrationError: (error) => {
        logger.warn("providers", "Could not migrate a legacy provider credential into Pi.", {
          error: error instanceof Error ? error.message : String(error),
        });
      },
    },
    options,
  );
}
