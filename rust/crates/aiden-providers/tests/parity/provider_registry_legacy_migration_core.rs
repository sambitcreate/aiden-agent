//! port-of: main/services/provider-registry-legacy-migration-core.test.ts

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use aiden_json::Value;
use aiden_providers::legacy_migration::*;

use crate::support::json;

/// Durable stores shared across simulated launches.
#[derive(Default)]
struct Stores {
    legacy: RefCell<BTreeMap<String, String>>,
    pi: RefCell<BTreeMap<String, Value>>,
    signed_out: RefCell<BTreeSet<String>>,
    custom_owned: Vec<String>,
    fail_modify_for: RefCell<Option<String>>,
    /// Pi's store refuses the key: the person signed out after the record was read.
    changed_meanwhile: Cell<bool>,
}

impl PiCredentialStore for Stores {
    fn list(&self) -> Result<Vec<String>, String> {
        Ok(self.pi.borrow().keys().cloned().collect())
    }
    fn modify(&self, id: &str, next: NextCredential) -> Result<Option<Value>, String> {
        if self.fail_modify_for.borrow().as_deref() == Some(id) {
            return Err("credential store unavailable".into());
        }
        if self.changed_meanwhile.get() {
            return Ok(None);
        }
        let value = next(self.pi.borrow().get(id).cloned());
        if let Some(v) = &value {
            self.pi.borrow_mut().insert(id.into(), v.clone());
        }
        Ok(value)
    }
}

fn stores(legacy: &[(&str, &str)], pi: &[(&str, &str)], custom_owned: &[&str]) -> Stores {
    Stores {
        legacy: RefCell::new(legacy.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()),
        pi: RefCell::new(pi.iter().map(|(k, v)| ((*k).into(), json(v))).collect()),
        custom_owned: custom_owned.iter().map(|s| (*s).into()).collect(),
        ..Stores::default()
    }
}

impl Stores {
    fn launch_with(&self, signed_out: &dyn Fn(&str) -> Result<bool, String>) -> LegacyApiKeyMigrationOutcome {
        migrate_legacy_api_keys_to_pi(&LegacyApiKeyMigrationDependencies {
            read_legacy: &|id| Ok(self.legacy.borrow().get(id).cloned()),
            delete_legacy: &|id| {
                self.legacy.borrow_mut().remove(id);
                Ok(())
            },
            signed_out,
            credentials: self,
        })
    }
    fn launch(&self) -> LegacyApiKeyMigrationOutcome {
        self.launch_with(&|id| Ok(self.signed_out.borrow().contains(id)))
    }
    /// What the provider logout path does: drop Pi's credential and its pre-Pi record.
    fn logout(&self, pi_id: &str) {
        self.pi.borrow_mut().remove(pi_id);
        delete_legacy_api_keys_for_pi_provider(
            pi_id,
            &LegacyApiKeyLogoutDependencies {
                owned_by_builtin: &|id| Ok(!self.custom_owned.iter().any(|c| c == id)),
                delete_legacy: &|id| {
                    self.legacy.borrow_mut().remove(id);
                    Ok(())
                },
                mark_signed_out: &|id| {
                    self.signed_out.borrow_mut().insert(id.into());
                    Ok(())
                },
            },
        )
        .unwrap();
    }
}

/// ts: a provider logged out after migration stays logged out on the next launch
#[test]
fn a_provider_logged_out_after_migration_stays_logged_out_on_the_next_launch() {
    let s = stores(&[("openai", " sk-openai "), ("moonshot", "sk-moonshot")], &[], &[]);
    s.launch();
    assert_eq!(s.pi.borrow().get("openai"), Some(&json(r#"{"type":"api_key","key":"sk-openai"}"#)));
    assert_eq!(s.pi.borrow().get("moonshotai"), Some(&json(r#"{"type":"api_key","key":"sk-moonshot"}"#)));
    assert!(s.legacy.borrow().is_empty(), "migration moves the legacy records");

    s.logout("openai");
    s.launch();
    assert!(!s.pi.borrow().contains_key("openai"));
    assert_eq!(s.pi.borrow().get("moonshotai"), Some(&json(r#"{"type":"api_key","key":"sk-moonshot"}"#)));
}

/// ts: logging out removes a renamed provider's pre-Pi record before it is migrated
#[test]
fn logging_out_removes_a_renamed_providers_pre_pi_record_before_it_is_migrated() {
    let s = stores(
        &[("moonshot", "sk-moonshot"), ("deepseek", "sk-deepseek")],
        &[("moonshotai", r#"{"type":"api_key","key":"sk-moonshot"}"#)],
        &[],
    );
    s.logout("moonshotai");
    s.launch();
    assert!(!s.pi.borrow().contains_key("moonshotai"));
    assert!(!s.legacy.borrow().contains_key("moonshot"));
    assert_eq!(s.pi.borrow().get("deepseek"), Some(&json(r#"{"type":"api_key","key":"sk-deepseek"}"#)));
}

/// ts: logout keeps a legacy key a custom alias owns, and the next launch still does not import it
#[test]
fn logout_keeps_a_legacy_key_a_custom_alias_owns_and_the_next_launch_still_does_not_import_it() {
    let s = stores(
        &[("openai", "sk-custom-endpoint")],
        &[("openai", r#"{"type":"api_key","key":"sk-builtin"}"#)],
        &["openai"],
    );
    s.logout("openai");
    assert_eq!(
        s.legacy.borrow().get("openai").map(String::as_str),
        Some("sk-custom-endpoint"),
        "the custom endpoint's key survives"
    );
    s.launch();
    assert!(!s.pi.borrow().contains_key("openai"), "the signed-out built-in stays signed out");
    assert_eq!(s.legacy.borrow().get("openai").map(String::as_str), Some("sk-custom-endpoint"));
}

/// ts: an unreadable sign-out marker skips the import this run instead of resurrecting the key
#[test]
fn an_unreadable_sign_out_marker_skips_the_import_this_run_instead_of_resurrecting_the_key() {
    let s = stores(&[("openai", "sk-custom-endpoint")], &[], &["openai"]);
    s.logout("openai");
    let failures = RefCell::new(1);
    let unreadable = s.launch_with(&|id| {
        if *failures.borrow() > 0 {
            *failures.borrow_mut() -= 1;
            return Err("decryption failed".into());
        }
        Ok(s.signed_out.borrow().contains(id))
    });
    assert!(!unreadable.complete, "it is tried again");
    assert!(!s.pi.borrow().contains_key("openai"), "an unreadable marker fails closed");
    assert_eq!(s.legacy.borrow().get("openai").map(String::as_str), Some("sk-custom-endpoint"));
    s.launch();
    assert!(!s.pi.borrow().contains_key("openai"), "the marker still holds once it reads");
}

/// ts: a current Pi credential wins over the legacy record
#[test]
fn a_current_pi_credential_wins_over_the_legacy_record() {
    let oauth = r#"{"type":"oauth","access":"a","refresh":"r","expires":1}"#;
    let s = stores(&[("anthropic", "sk-stale")], &[("anthropic", oauth)], &[]);
    s.launch();
    assert_eq!(s.pi.borrow().get("anthropic"), Some(&json(oauth)));
}

/// ts: a failed Pi write keeps the legacy record so the key is not lost
#[test]
fn a_failed_pi_write_keeps_the_legacy_record_so_the_key_is_not_lost() {
    let s = stores(&[("google", "sk-google")], &[], &[]);
    *s.fail_modify_for.borrow_mut() = Some("google".into());
    let outcome = s.launch();
    assert_eq!(outcome.failure.as_deref(), Some("credential store unavailable"));
    assert!(!outcome.complete && outcome.moved == 0);
    assert_eq!(s.legacy.borrow().get("google").map(String::as_str), Some("sk-google"));
    assert!(!s.pi.borrow().contains_key("google"));
}

/// ts: uses metadata listing to avoid decrypting existing Pi credentials and reports incomplete when secrets fail
#[test]
fn uses_metadata_listing_to_avoid_decrypting_existing_pi_credentials_and_reports_incomplete_when_secrets_fail() {
    let current = r#"{"type":"api_key","key":"sk-current"}"#;
    let s = stores(&[("openai", "sk-stale")], &[("openai", current)], &[]);
    // `PiCredentialStore` has no way to read a credential: listing is all there is before a change.
    *s.fail_modify_for.borrow_mut() = Some("openai".into());
    assert_eq!(s.launch(), LegacyApiKeyMigrationOutcome { complete: true, moved: 0, failure: None });
    assert_eq!(s.pi.borrow().get("openai"), Some(&json(current)));

    // A record that is there and cannot be decrypted is not a record that is absent.
    let locked = migrate_legacy_api_keys_to_pi(&LegacyApiKeyMigrationDependencies {
        read_legacy: &|id| if id == "anthropic" { Err("decryption failed".into()) } else { Ok(None) },
        delete_legacy: &|_| unreachable!("nothing was moved"),
        signed_out: &|_| Ok(false),
        credentials: &s,
    });
    assert_eq!(locked, LegacyApiKeyMigrationOutcome { complete: false, moved: 0, failure: None });
}

/// rust-only: a key that Pi's store did not take stays where it is, and one that it took counts even
/// when the old record cannot be deleted.
#[test]
fn the_legacy_record_goes_only_after_pi_took_the_key() {
    let s = stores(&[("google", "sk-google")], &[], &[]);
    s.changed_meanwhile.set(true);
    assert_eq!(s.launch().moved, 0);
    assert_eq!(s.legacy.borrow().get("google").map(String::as_str), Some("sk-google"));

    s.changed_meanwhile.set(false);
    let kept = migrate_legacy_api_keys_to_pi(&LegacyApiKeyMigrationDependencies {
        read_legacy: &|id| Ok(s.legacy.borrow().get(id).cloned()),
        delete_legacy: &|_| Err("disk full".into()),
        signed_out: &|_| Ok(false),
        credentials: &s,
    });
    assert_eq!(kept, LegacyApiKeyMigrationOutcome { complete: false, moved: 1, failure: Some("disk full".into()) });
    assert!(s.launch().complete, "Pi's key wins from now on");
}
