export interface LegacyPiCredentialMigrationDependencies<T> {
  listProviders: () => Promise<T[]>;
  migrationReady: () => Promise<boolean>;
  migrate: () => Promise<boolean | void>;
  onDeferred?: () => void;
  onMigrationError?: (error: unknown) => void;
}

export interface LegacyPiCredentialMigrationGateDependencies<T> {
  listProviders: () => Promise<T[]>;
  migrationReady: () => Promise<boolean>;
  migrate: (force: boolean) => Promise<boolean>;
  onDeferred?: () => void;
  onMigrationError?: (error: unknown) => void;
}

export interface LegacyPiCredentialMigrationGateOptions {
  /** Set false when the caller only ensures migration ran and discards providers. */
  includeProviders?: boolean;
}

export interface LegacyPiCredentialMigrationGate {
  isDone(): boolean;
  reset(): void;
  run<T>(
    dependencies: LegacyPiCredentialMigrationGateDependencies<T>,
    options?: LegacyPiCredentialMigrationGateOptions,
  ): Promise<T[]>;
}

/**
 * Stateful per-process latch for legacy Pi credential migration. Once a run
 * confirms no legacy credentials remain (and no concurrent reset occurred),
 * later turns skip listing providers and Keychain decryption until a credential
 * write, config import/reload, or reset invalidates the latch.
 */
export function createLegacyPiCredentialMigrationGate(): LegacyPiCredentialMigrationGate {
  let done = false;
  let resetEpoch = 0;
  let migratedEpoch = -1;
  let inFlight: Promise<void> | null = null;

  const ensureMigrated = async <T>(
    dependencies: LegacyPiCredentialMigrationGateDependencies<T>,
  ): Promise<void> => {
    for (let attempt = 0; attempt < 2 && !done; attempt += 1) {
      const entryEpoch = resetEpoch;
      if (!inFlight) {
        inFlight = (async () => {
          const startEpoch = resetEpoch;
          if (!(await dependencies.migrationReady())) {
            dependencies.onDeferred?.();
            return;
          }
          try {
            const force = migratedEpoch !== startEpoch;
            migratedEpoch = startEpoch;
            const complete = await dependencies.migrate(force);
            if (complete && resetEpoch === startEpoch) {
              done = true;
            }
          } catch (error) {
            dependencies.onMigrationError?.(error);
          }
        })().finally(() => {
          inFlight = null;
        });
      }
      await inFlight;
      if (done || resetEpoch === entryEpoch) return;
    }
  };

  return {
    isDone: () => done,
    reset: () => {
      done = false;
      resetEpoch += 1;
    },
    run: async <T>(
      dependencies: LegacyPiCredentialMigrationGateDependencies<T>,
      options?: LegacyPiCredentialMigrationGateOptions,
    ): Promise<T[]> => {
      const includeProviders = options?.includeProviders ?? true;
      const providers = includeProviders ? await dependencies.listProviders() : ([] as T[]);
      if (done) return providers;
      await ensureMigrated(dependencies);
      return providers;
    },
  };
}

const processMigrationGate = createLegacyPiCredentialMigrationGate();

export function isLegacyPiCredentialMigrationDone(): boolean {
  return processMigrationGate.isDone();
}

export function resetLegacyPiCredentialMigration(): void {
  processMigrationGate.reset();
}

export function runProcessLegacyPiCredentialMigration<T>(
  dependencies: LegacyPiCredentialMigrationGateDependencies<T>,
  options?: LegacyPiCredentialMigrationGateOptions,
): Promise<T[]> {
  return processMigrationGate.run(dependencies, options);
}

/**
 * Every path that can reach Pi credentials must pass through the same config
 * and encrypted-alias gate. Returning the provider list keeps Settings from
 * needing a separate, accidentally divergent migration path.
 */
export async function listProvidersWithSafeLegacyPiCredentialMigration<T>(
  dependencies: LegacyPiCredentialMigrationDependencies<T>,
): Promise<T[]> {
  const providers = await dependencies.listProviders();
  if (!(await dependencies.migrationReady())) {
    dependencies.onDeferred?.();
    return providers;
  }
  try {
    await dependencies.migrate();
  } catch (error) {
    dependencies.onMigrationError?.(error);
  }
  return providers;
}
