//! port-of: main/services/legacy-pi-credential-migration-core.test.ts

use std::cell::RefCell;

use aiden_secrets::migration::{
    LegacyPiCredentialMigrationDependencies, list_providers_with_safe_legacy_pi_credential_migration,
};

/// ts: legacy Pi migration stays deferred for ${unsafeShape} portable config
#[test]
fn legacy_pi_migration_stays_deferred_for_unsafe_shape_portable_config() {
    for unsafe_shape in ["malformed", "invalid UTF-8", "FIFO", "directory", "unresolved alias secret"] {
        let mut migrated = false;
        let mut deferred = false;
        let providers = vec!["safe-projection"];
        let listed = providers.clone();
        let result = list_providers_with_safe_legacy_pi_credential_migration::<_, String>(
            LegacyPiCredentialMigrationDependencies {
                list_providers: &mut || Ok(listed.clone()),
                migration_ready: &mut || Ok(false),
                migrate: &mut || {
                    migrated = true;
                    Ok(())
                },
                on_deferred: Some(&mut || deferred = true),
                on_migration_error: None,
            },
        );
        assert_eq!(result.unwrap(), providers, "{unsafe_shape}");
        assert!(!migrated, "{unsafe_shape}");
        assert!(deferred, "{unsafe_shape}");
    }
}

/// ts: legacy Pi migration runs only after provider and secret reconciliation
#[test]
fn legacy_pi_migration_runs_only_after_provider_and_secret_reconciliation() {
    let order = RefCell::new(Vec::new());
    list_providers_with_safe_legacy_pi_credential_migration::<(), String>(LegacyPiCredentialMigrationDependencies {
        list_providers: &mut || {
            order.borrow_mut().push("providers");
            Ok(Vec::new())
        },
        migration_ready: &mut || {
            order.borrow_mut().push("ready");
            Ok(true)
        },
        migrate: &mut || {
            order.borrow_mut().push("migrate");
            Ok(())
        },
        on_deferred: None,
        on_migration_error: None,
    })
    .unwrap();
    assert_eq!(*order.borrow(), ["providers", "ready", "migrate"]);
}

/// ts: a transient Pi credential-store failure is reported without hiding providers
#[test]
fn a_transient_pi_credential_store_failure_is_reported_without_hiding_providers() {
    let mut reported = None;
    let providers = vec!["custom"];
    let listed = providers.clone();
    let result = list_providers_with_safe_legacy_pi_credential_migration(LegacyPiCredentialMigrationDependencies {
        list_providers: &mut || Ok(listed.clone()),
        migration_ready: &mut || Ok(true),
        migrate: &mut || Err("keychain unavailable".to_owned()),
        on_deferred: None,
        on_migration_error: Some(&mut |error| reported = Some(error)),
    });
    assert_eq!(result.unwrap(), providers);
    assert_eq!(reported.as_deref(), Some("keychain unavailable"));
}
