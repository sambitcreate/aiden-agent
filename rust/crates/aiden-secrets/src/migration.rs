//! Port of `main/services/legacy-pi-credential-migration-core.ts`: every path that can reach Pi
//! credentials passes through the same config and encrypted-alias gate.

/// `LegacyPiCredentialMigrationDependencies<T>`.
pub struct LegacyPiCredentialMigrationDependencies<'a, T, E> {
    /// `listProviders`.
    pub list_providers: &'a mut dyn FnMut() -> Result<Vec<T>, E>,
    /// `migrationReady`.
    pub migration_ready: &'a mut dyn FnMut() -> Result<bool, E>,
    /// `migrate`.
    pub migrate: &'a mut dyn FnMut() -> Result<(), E>,
    /// `onDeferred`.
    pub on_deferred: Option<&'a mut dyn FnMut()>,
    /// `onMigrationError`.
    pub on_migration_error: Option<&'a mut dyn FnMut(E)>,
}

/// `listProvidersWithSafeLegacyPiCredentialMigration`: returns the providers listed before the
/// gate; a migration failure is reported, never thrown; listing and readiness errors propagate.
pub fn list_providers_with_safe_legacy_pi_credential_migration<T, E>(
    dependencies: LegacyPiCredentialMigrationDependencies<'_, T, E>,
) -> Result<Vec<T>, E> {
    let LegacyPiCredentialMigrationDependencies {
        list_providers,
        migration_ready,
        migrate,
        on_deferred,
        on_migration_error,
    } = dependencies;
    let providers = list_providers()?;
    if !migration_ready()? {
        if let Some(on_deferred) = on_deferred {
            on_deferred();
        }
        return Ok(providers);
    }
    if let Err(error) = migrate()
        && let Some(on_error) = on_migration_error
    {
        on_error(error);
    }
    Ok(providers)
}
