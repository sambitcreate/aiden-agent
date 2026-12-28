//! port-of: main/services/pi-credential-store-core.test.ts

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use aiden_secrets::pi_store::{
    CLASSIFIER_MODELS_FIELD, Credential, CredentialInfo, EncryptedPiCredentialStore, Modifier, PiCredentialWriteChange,
    PiStoreOptions, pi_credential_change_fences_bot_authority, pi_credential_grant_identity,
    pi_credential_with_fresh_grant,
};
use aiden_secrets::{AbortSignal, SecretsError};
use aiden_testkit::{TempRoot, assert_json_eq};

use crate::support::{Leases, PrefixCipher};

const TEST_EXPIRY: f64 = 2_000_000_000_000.0;

struct Fixture {
    _root: TempRoot,
    file: PathBuf,
    store: EncryptedPiCredentialStore,
}

impl Fixture {
    fn make_store(&self) -> EncryptedPiCredentialStore {
        EncryptedPiCredentialStore::new(self.options(PrefixCipher::new()))
    }

    fn options(&self, cipher: PrefixCipher) -> PiStoreOptions {
        PiStoreOptions::new(&self.file, Arc::new(cipher))
    }
}

fn fixture_with(configure: impl FnOnce(&mut PiStoreOptions), cipher: PrefixCipher) -> Fixture {
    let root = TempRoot::new();
    let file = root.dir("aiden-pi-credentials-").join("credentials.json");
    let mut options = PiStoreOptions::new(&file, Arc::new(cipher));
    configure(&mut options);
    Fixture { store: EncryptedPiCredentialStore::new(options), _root: root, file }
}

fn fixture() -> Fixture {
    fixture_with(|_| {}, PrefixCipher::new())
}

fn obj(value: Value) -> Credential {
    value.as_object().cloned().unwrap()
}

fn oauth_with(access: &str, refresh: &str) -> Credential {
    obj(
        json!({ "type": "oauth", "access": access, "refresh": refresh, "expires": TEST_EXPIRY, "accountId": "account-test" }),
    )
}

fn oauth(access: &str) -> Credential {
    oauth_with(access, &format!("refresh-{access}"))
}

fn api_key(key: &str) -> Credential {
    obj(json!({ "type": "api_key", "key": key }))
}

fn returns(credential: Credential) -> Modifier {
    Box::new(move |_| Ok(Some(credential)))
}

fn keep() -> Modifier {
    Box::new(|_| Ok(None))
}

fn read(store: &EncryptedPiCredentialStore, id: &str) -> Option<Value> {
    store.read(id, None).unwrap().map(Value::Object)
}

fn infos(list: &[(&str, &str)]) -> Vec<CredentialInfo> {
    list.iter()
        .map(|(id, t)| CredentialInfo { provider_id: (*id).to_owned(), credential_type: (*t).to_owned() })
        .collect()
}

fn access(credential: &Option<Credential>) -> String {
    credential.as_ref().and_then(|c| c.get("access")).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn document(file: &PathBuf) -> Object {
    aiden_json::parse(&std::fs::read_to_string(file).unwrap()).unwrap().as_object().cloned().unwrap()
}

/// ts: stores full credentials encrypted and lists metadata only
#[test]
fn stores_full_credentials_encrypted_and_lists_metadata_only() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    f.store.modify("openai-codex", returns(oauth("access-secret")), None).unwrap();

    assert_json_eq(&read(&f.store, "openai-codex").unwrap(), &Value::Object(oauth("access-secret")));
    assert_eq!(f.store.list(None).unwrap(), infos(&[("openai-codex", "oauth")]));
    let raw = std::fs::read_to_string(&f.file).unwrap();
    for secret in ["access-secret", "refresh-access-secret", "account-test"] {
        assert!(!raw.contains(secret), "{secret} leaked");
    }
    assert_eq!(std::fs::metadata(&f.file).unwrap().permissions().mode() & 0o777, 0o600);
}

/// ts: a post-commit directory sync failure warns without rejecting the committed credential
#[test]
fn a_post_commit_directory_sync_failure_warns_without_rejecting_the_committed_credential() {
    let warnings = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = warnings.clone();
    let f = fixture_with(
        move |o| {
            o.sync_directory = Some(Arc::new(|_| Err(SecretsError::msg("directory sync unsupported"))));
            o.on_durability_warning = Some(Arc::new(move |e| {
                sink.lock().unwrap().push(e.to_string());
                Ok(())
            }));
        },
        PrefixCipher::new(),
    );
    f.store.modify("example-api-key-provider", returns(api_key("secret")), None).unwrap();
    assert_json_eq(
        &read(&f.store, "example-api-key-provider").unwrap(),
        &json!({ "type": "api_key", "key": "secret" }),
    );
    let warnings = warnings.lock().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("unsupported"));
}

/// ts: a throwing durability reporter cannot turn a committed credential write into a failure
#[test]
fn a_throwing_durability_reporter_cannot_turn_a_committed_credential_write_into_a_failure() {
    let f = fixture_with(
        |o| {
            o.sync_directory = Some(Arc::new(|_| Err(SecretsError::msg("directory sync unsupported"))));
            o.on_durability_warning = Some(Arc::new(|_| Err(SecretsError::msg("diagnostic failure"))));
        },
        PrefixCipher::new(),
    );
    f.store.modify("example-api-key-provider", returns(api_key("secret")), None).unwrap();
    assert_json_eq(
        &read(&f.store, "example-api-key-provider").unwrap(),
        &json!({ "type": "api_key", "key": "secret" }),
    );
}

/// A modifier that reports it started, then waits to be released before returning `next`.
fn gated(next: Credential, seen: Option<Arc<Mutex<Vec<String>>>>) -> (Modifier, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let modifier: Modifier = Box::new(move |current| {
        if let Some(seen) = seen {
            seen.lock().unwrap().push(access(&current));
        }
        started_tx.send(()).ok();
        release_rx.recv().ok();
        Ok(Some(next))
    });
    (modifier, started_rx, release_tx)
}

/// ts: serializes same-provider refreshes and preserves rotated credentials
#[test]
fn serializes_same_provider_refreshes_and_preserves_rotated_credentials() {
    let f = fixture();
    f.store.modify("openai-codex", returns(oauth("old")), None).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (first_modifier, first_started, release_first) = gated(oauth("first"), Some(seen.clone()));
    std::thread::scope(|scope| {
        let store = f.store.clone();
        let first = scope.spawn(move || store.modify("openai-codex", first_modifier, None));
        first_started.recv().unwrap();
        let store = f.store.clone();
        let seen_second = seen.clone();
        let second = scope.spawn(move || {
            store.modify(
                "openai-codex",
                Box::new(move |current| {
                    seen_second.lock().unwrap().push(access(&current));
                    Ok(Some(oauth("second")))
                }),
                None,
            )
        });
        release_first.send(()).unwrap();
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
    });
    assert_eq!(*seen.lock().unwrap(), ["old", "first"]);
    assert_json_eq(&read(&f.store, "openai-codex").unwrap(), &Value::Object(oauth("second")));
}

/// ts: does not lose entries when different providers update concurrently
#[test]
fn does_not_lose_entries_when_different_providers_update_concurrently() {
    let f = fixture();
    let other = f.make_store();
    std::thread::scope(|scope| {
        let store = f.store.clone();
        let a = scope.spawn(move || store.modify("openai-codex", returns(oauth("codex")), None));
        let b = scope.spawn(move || other.modify("anthropic", returns(api_key("anthropic-secret")), None));
        a.join().unwrap().unwrap();
        b.join().unwrap().unwrap();
    });
    assert_eq!(read(&f.store, "openai-codex").unwrap().get("type").and_then(Value::as_str), Some("oauth"));
    assert_json_eq(&read(&f.store, "anthropic").unwrap(), &json!({ "type": "api_key", "key": "anthropic-secret" }));
}

/// ts: serializes refresh and logout across independent store instances
#[test]
fn serializes_refresh_and_logout_across_independent_store_instances() {
    let f = fixture();
    f.store.modify("openai-codex", returns(oauth("old")), None).unwrap();
    let (refresh_modifier, refresh_started, release_refresh) = gated(oauth("rotated"), None);
    let (queued_tx, queued_rx) = mpsc::channel();
    let queued_tx = Mutex::new(queued_tx);
    let mut options = f.options(PrefixCipher::new());
    options.on_lock_queued = Some(Arc::new(move |scope| {
        if scope == "provider:openai-codex" {
            queued_tx.lock().unwrap().send(()).ok();
        }
    }));
    let other = EncryptedPiCredentialStore::new(options);
    std::thread::scope(|scope| {
        let store = f.store.clone();
        let refresh = scope.spawn(move || store.modify("openai-codex", refresh_modifier, None));
        refresh_started.recv().unwrap();
        let logout = scope.spawn(move || other.delete("openai-codex", None));
        queued_rx.recv().unwrap();
        release_refresh.send(()).unwrap();
        refresh.join().unwrap().unwrap();
        logout.join().unwrap().unwrap();
    });
    assert_eq!(read(&f.store, "openai-codex"), None);
}

/// ts: a second store instance observes a rotated token before modifying
#[test]
fn a_second_store_instance_observes_a_rotated_token_before_modifying() {
    let f = fixture();
    let other = f.make_store();
    f.store.modify("openai-codex", returns(oauth("old")), None).unwrap();
    let (first_modifier, first_started, release_first) = gated(oauth("first"), None);
    std::thread::scope(|scope| {
        let store = f.store.clone();
        let first = scope.spawn(move || store.modify("openai-codex", first_modifier, None));
        first_started.recv().unwrap();
        let second = scope.spawn(move || {
            other.modify(
                "openai-codex",
                Box::new(|current| Ok(Some(oauth(&format!("after-{}", access(&current)))))),
                None,
            )
        });
        release_first.send(()).unwrap();
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
    });
    assert_json_eq(&read(&f.store, "openai-codex").unwrap(), &Value::Object(oauth("after-first")));
}

/// ts: undefined and rejected modifiers leave the current credential intact
#[test]
fn undefined_and_rejected_modifiers_leave_the_current_credential_intact() {
    let f = fixture();
    f.store.modify("openai-codex", returns(oauth("current")), None).unwrap();
    let kept = f.store.modify("openai-codex", keep(), None).unwrap();
    assert_json_eq(&Value::Object(kept.unwrap()), &Value::Object(oauth("current")));
    let error =
        f.store.modify("openai-codex", Box::new(|_| Err(SecretsError::msg("refresh failed"))), None).unwrap_err();
    assert!(error.to_string().contains("refresh failed"));
    assert_json_eq(&read(&f.store, "openai-codex").unwrap(), &Value::Object(oauth("current")));
}

/// ts: delete is serialized with modify
#[test]
fn delete_is_serialized_with_modify() {
    let f = fixture();
    f.store.modify("openai-codex", returns(oauth("current")), None).unwrap();
    f.store.delete("openai-codex", None).unwrap();
    assert_eq!(read(&f.store, "openai-codex"), None);
    assert_eq!(f.store.list(None).unwrap(), []);
}

/// ts: fails closed for unavailable secure storage, corrupt files, and bad ciphertext
#[test]
fn fails_closed_for_unavailable_secure_storage_corrupt_files_and_bad_ciphertext() {
    let unavailable = fixture_with(|_| {}, PrefixCipher { available: false, ..PrefixCipher::new() });
    let error = unavailable.store.modify("openai-codex", returns(oauth("secret")), None).unwrap_err();
    assert!(error.to_string().contains("Secure storage is unavailable"), "{error}");

    let corrupt = fixture();
    std::fs::create_dir_all(corrupt.file.parent().unwrap()).unwrap();
    std::fs::write(&corrupt.file, "not json").unwrap();
    let error = corrupt.store.list(None).unwrap_err();
    assert!(error.to_string().contains("not valid JSON"), "{error}");

    let undecryptable = fixture();
    undecryptable.store.modify("openai-codex", returns(oauth("secret")), None).unwrap();
    let broken_reader = EncryptedPiCredentialStore::new(undecryptable.options(PrefixCipher {
        decrypt: Some(Box::new(|_| Err(SecretsError::msg("keychain failure")))),
        ..PrefixCipher::new()
    }));
    let error = broken_reader.read("openai-codex", None).unwrap_err();
    assert!(error.to_string().contains("could not be decrypted"), "{error}");

    let sentinel = "sentinel-access-token-should-never-leak";
    let malformed_reader = EncryptedPiCredentialStore::new(undecryptable.options(PrefixCipher {
        decrypt: Some(Box::new(move |_| Ok(format!("{{\"access\":\"{sentinel}")))),
        ..PrefixCipher::new()
    }));
    let error = malformed_reader.read("openai-codex", None).unwrap_err();
    assert!(error.to_string().contains("invalid or corrupted"), "{error}");
    assert!(!error.to_string().contains(sentinel));
    assert!(!format!("{error:?}").contains(sentinel));
}

/// ts: cancelled queued ${operation} cannot replace or remove a newer credential
#[test]
fn cancelled_queued_operation_cannot_replace_or_remove_a_newer_credential() {
    for operation in ["modify", "delete"] {
        let f = fixture();
        let (first_modifier, entered, release) = gated(api_key("current"), None);
        let (queued_tx, queued_rx) = mpsc::channel();
        let queued_tx = Mutex::new(queued_tx);
        let mut options = f.options(PrefixCipher::new());
        options.on_lock_queued = Some(Arc::new(move |_| {
            queued_tx.lock().unwrap().send(()).ok();
        }));
        let other = EncryptedPiCredentialStore::new(options);
        let modifier_calls = Arc::new(Mutex::new(0));
        let controller = AbortSignal::new();
        std::thread::scope(|scope| {
            let store = f.store.clone();
            let first = scope.spawn(move || store.modify("anthropic", first_modifier, None));
            entered.recv().unwrap();
            let calls = modifier_calls.clone();
            let signal = controller.clone();
            let other_store = other.clone();
            let pending = scope.spawn(move || -> Result<(), SecretsError> {
                if operation == "modify" {
                    let modifier: aiden_secrets::pi_store::Modifier = Box::new(move |_| {
                        *calls.lock().unwrap() += 1;
                        Ok(Some(api_key("cancelled")))
                    });
                    other_store.modify("anthropic", modifier, Some(&signal)).map(|_| ())
                } else {
                    other_store.delete("anthropic", Some(&signal))
                }
            });
            queued_rx.recv().unwrap();
            controller.abort();
            release.send(()).unwrap();
            first.join().unwrap().unwrap();
            assert!(pending.join().unwrap().unwrap_err().is_abort(), "{operation}");
        });
        // Drain the same lock so a detached cancelled operation cannot write later.
        other.modify("anthropic", keep(), None).unwrap();
        assert_eq!(*modifier_calls.lock().unwrap(), 0, "{operation}");
        assert_json_eq(&read(&f.store, "anthropic").unwrap(), &json!({ "type": "api_key", "key": "current" }));
    }
}

/// ts: cancelling an active refresh promptly rejects but retains its lock until cleanup settles
#[test]
fn cancelling_an_active_refresh_promptly_rejects_but_retains_its_lock_until_cleanup_settles() {
    let f = fixture();
    f.store.modify("anthropic", returns(api_key("current")), None).unwrap();
    let (modifier, entered, release) = gated(api_key("cancelled"), None);
    let controller = AbortSignal::new();
    let following_started = Arc::new(Mutex::new(false));
    std::thread::scope(|scope| {
        let store = f.store.clone();
        let signal = controller.clone();
        let pending = scope.spawn(move || store.modify("anthropic", modifier, Some(&signal)));
        entered.recv().unwrap();
        controller.abort();
        // Cancellation does not wait for uncooperative provider cleanup.
        assert!(pending.join().unwrap().unwrap_err().is_abort());
        let started = following_started.clone();
        let next = f.make_store();
        let following = scope.spawn(move || {
            next.modify(
                "anthropic",
                Box::new(move |current| {
                    *started.lock().unwrap() = true;
                    assert_json_eq(&Value::Object(current.unwrap()), &json!({ "type": "api_key", "key": "current" }));
                    Ok(Some(api_key("replacement")))
                }),
                None,
            )
        });
        // Cleanup keeps exclusive provider ownership until it settles.
        assert!(!*following_started.lock().unwrap(), "cleanup must keep exclusive provider ownership");
        release.send(()).unwrap();
        following.join().unwrap().unwrap();
    });
    assert_json_eq(&read(&f.store, "anthropic").unwrap(), &json!({ "type": "api_key", "key": "replacement" }));
}

/// ts: cancellation during encryption prevents publication and leaves the prior credential intact
#[test]
fn cancellation_during_encryption_prevents_publication_and_leaves_the_prior_credential_intact() {
    let f = fixture();
    f.store.modify("anthropic", returns(api_key("current")), None).unwrap();
    let controller = AbortSignal::new();
    let signal = controller.clone();
    let cancellable = EncryptedPiCredentialStore::new(f.options(PrefixCipher {
        encrypt: Some(Box::new(move |value| {
            signal.abort();
            format!("encrypted:{value}").into_bytes()
        })),
        ..PrefixCipher::new()
    }));
    let error = cancellable.modify("anthropic", returns(api_key("cancelled")), Some(&controller)).unwrap_err();
    assert!(error.is_abort());
    cancellable.modify("anthropic", keep(), None).unwrap();
    assert_json_eq(&read(&f.store, "anthropic").unwrap(), &json!({ "type": "api_key", "key": "current" }));
}

/// ts: cancellation after file publication reports the committed credential
#[test]
fn cancellation_after_file_publication_reports_the_committed_credential() {
    let controller = AbortSignal::new();
    let signal = controller.clone();
    let f = fixture_with(move |o| o.after_write_publish = Some(Arc::new(move |_| signal.abort())), PrefixCipher::new());
    let credential = api_key("committed");
    let result = f.store.modify("anthropic", returns(credential.clone()), Some(&controller)).unwrap();
    assert_json_eq(&Value::Object(result.unwrap()), &Value::Object(credential.clone()));
    assert_json_eq(&read(&f.store, "anthropic").unwrap(), &Value::Object(credential));
}

/// ts: already aborted reads and metadata listings do not touch the credential file
#[test]
fn already_aborted_reads_and_metadata_listings_do_not_touch_the_credential_file() {
    let reads = Arc::new(Mutex::new(0));
    let counter = reads.clone();
    let mut options = PiStoreOptions::new("unused", Arc::new(PrefixCipher::new()));
    options.file_path = Arc::new(move || {
        *counter.lock().unwrap() += 1;
        Err(SecretsError::msg("must not access storage"))
    });
    let store = EncryptedPiCredentialStore::new(options);
    let signal = AbortSignal::aborted_signal();
    assert!(store.read("anthropic", Some(&signal)).unwrap_err().is_abort());
    assert!(store.list(Some(&signal)).unwrap_err().is_abort());
    assert_eq!(*reads.lock().unwrap(), 0);
}

/// ts: cancelling ${operation} immediately before rename preserves the file and cleans staging
#[test]
fn cancelling_operation_immediately_before_rename_preserves_the_file_and_cleans_staging() {
    for operation in ["modify", "delete"] {
        let f = fixture();
        let original = api_key("current");
        f.store.modify("anthropic", returns(original.clone()), None).unwrap();
        let controller = AbortSignal::new();
        let signal = controller.clone();
        let mut options = f.options(PrefixCipher::new());
        options.before_write_publish = Some(Arc::new(move |_| signal.abort()));
        let cancellable = EncryptedPiCredentialStore::new(options);
        let error = if operation == "modify" {
            cancellable.modify("anthropic", returns(api_key("cancelled")), Some(&controller)).unwrap_err()
        } else {
            cancellable.delete("anthropic", Some(&controller)).unwrap_err()
        };
        assert!(error.is_abort(), "{operation}");
        f.store.modify("anthropic", keep(), None).unwrap(); // Drain cleanup under the shared lock.
        assert_json_eq(&read(&f.store, "anthropic").unwrap(), &Value::Object(original));
        let names: Vec<String> = std::fs::read_dir(f.file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["credentials.json"], "{operation}");
    }
}

/// ts: Azure identity migration durably moves ciphertext and survives restart and logout
#[test]
fn azure_identity_migration_durably_moves_ciphertext_and_survives_restart_and_logout() {
    let f = fixture();
    let azure = obj(
        json!({ "type": "api_key", "key": "azure-secret", "env": { "AZURE_OPENAI_BASE_URL": "https://deployment.example" } }),
    );
    f.store.modify("azure-openai-responses", returns(azure.clone()), None).unwrap();
    let before = document(&f.file);
    assert_json_eq(&read(&f.store, "azure").unwrap(), &Value::Object(azure));
    let after = document(&f.file);
    let entries = |d: &Object| d.get("entries").and_then(Value::as_object).cloned().unwrap();
    assert_json_eq(entries(&after).get("azure").unwrap(), entries(&before).get("azure-openai-responses").unwrap());
    assert!(entries(&after).get("azure-openai-responses").is_none());
    assert_eq!(f.make_store().list(None).unwrap(), infos(&[("azure", "api_key")]));
    f.make_store().delete("azure", None).unwrap();
    assert_eq!(read(&f.make_store(), "azure"), None);
}

/// ts: Azure collision preserves the current credential and encrypted recovery data
#[test]
fn azure_collision_preserves_the_current_credential_and_encrypted_recovery_data() {
    let f = fixture();
    f.store.modify("azure", returns(oauth("current")), None).unwrap();
    f.store.modify("azure-openai-responses", returns(oauth("previous")), None).unwrap();
    let legacy = document(&f.file).get("entries").and_then(|e| e.get("azure-openai-responses")).cloned().unwrap();
    assert_json_eq(&read(&f.make_store(), "azure").unwrap(), &Value::Object(oauth("current")));
    assert_json_eq(document(&f.file).get("retiredAzureCredential").unwrap(), &legacy);
    f.make_store().modify("other-provider", returns(oauth("other")), None).unwrap();
    assert_json_eq(document(&f.file).get("retiredAzureCredential").unwrap(), &legacy);
    f.make_store().delete("azure", None).unwrap();
    assert_eq!(read(&f.make_store(), "azure"), None, "logout must not resurrect the retired credential");
    assert_eq!(f.make_store().list(None).unwrap(), infos(&[("other-provider", "oauth")]));
}

/// ts: an explicit sign-in to a token-only OAuth account is a new grant, and refreshes keep it
#[test]
fn an_explicit_sign_in_to_a_token_only_oauth_account_is_a_new_grant_and_refreshes_keep_it() {
    let changes = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sink = changes.clone();
    let f = fixture_with(
        move |o| {
            o.before_write_publish =
                Some(Arc::new(move |c: &PiCredentialWriteChange| sink.lock().unwrap().push(c.grant_changed)))
        },
        PrefixCipher::new(),
    );
    let ids = aiden_testkit::ids(7);
    let signature = || {
        let current = f.store.read("anthropic", None).unwrap().unwrap();
        aiden_json::to_string(&pi_credential_grant_identity(&current))
    };
    f.store.modify("anthropic", returns(pi_credential_with_fresh_grant(&oauth("account-a"), &ids)), None).unwrap();
    let account_a = signature();

    // Pi rebuilds the credential on refresh and drops fields it does not know.
    f.store.modify("anthropic", returns(oauth_with("refreshed-a", "rotated-a")), None).unwrap();
    assert_eq!(signature(), account_a);

    f.store.modify("anthropic", returns(pi_credential_with_fresh_grant(&oauth("account-b"), &ids)), None).unwrap();
    assert_ne!(signature(), account_a);
    assert_eq!(*changes.lock().unwrap(), [true, false, true]);
}

/// A refresh by Electron replaces Copilot's list of decision models. Main takes that for another
/// account (`pi-credential-store-core.ts:70`); the account is the same.
#[test]
fn a_new_list_of_copilots_decision_models_is_not_another_account() {
    let changes = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sink = changes.clone();
    let f = fixture_with(
        move |o| {
            o.before_write_publish =
                Some(Arc::new(move |c: &PiCredentialWriteChange| sink.lock().unwrap().push(c.grant_changed)))
        },
        PrefixCipher::new(),
    );
    let ids = aiden_testkit::ids(7);
    let listing = |access: &str, models: &[&str]| {
        let mut credential = oauth(access);
        let models = models.iter().map(|id| Value::from(*id)).collect();
        credential.insert(CLASSIFIER_MODELS_FIELD, Value::Array(models));
        credential
    };
    f.store
        .modify("github-copilot", returns(pi_credential_with_fresh_grant(&listing("a", &["one"]), &ids)), None)
        .unwrap();
    f.store.modify("github-copilot", returns(listing("b", &["two"])), None).unwrap();
    f.store.modify("github-copilot", returns(oauth("c")), None).unwrap();
    f.store
        .modify("github-copilot", returns(pi_credential_with_fresh_grant(&listing("d", &["two"]), &ids)), None)
        .unwrap();
    assert_eq!(*changes.lock().unwrap(), [true, false, false, true]);
}

/// Quitting waits for a changed credential that is on its way to the file, and for nothing else.
#[test]
fn a_credential_on_its_way_to_the_file_is_waited_for() {
    let (writing, write_began) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel::<()>();
    let may_go_on = Mutex::new(may_go_on);
    let f = fixture_with(
        move |o| {
            o.before_write_publish = Some(Arc::new(move |_| {
                writing.send(()).unwrap();
                may_go_on.lock().unwrap().recv().unwrap();
            }))
        },
        PrefixCipher::new(),
    );
    assert!(f.store.finish_writes(Duration::ZERO), "nothing is being written");
    let store = f.store.clone();
    let writer = std::thread::spawn(move || store.modify("anthropic", returns(oauth("rotated")), None).unwrap());
    write_began.recv().unwrap();
    assert!(!f.store.finish_writes(Duration::from_millis(1)), "the write is held");
    go_on.send(()).unwrap();
    assert!(f.store.finish_writes(Duration::from_secs(30)));
    assert_eq!(read(&f.make_store(), "anthropic"), Some(Value::Object(oauth("rotated"))));
    writer.join().unwrap();
}

/// ts: writing an aiden-internal slot keeps running Bot turns, while a provider key change fences them
#[test]
fn writing_an_aiden_internal_slot_keeps_running_bot_turns_while_a_provider_key_change_fences_them() {
    let leases = Arc::new(Leases::default());
    let before = leases.clone();
    let after = leases.clone();
    let f = fixture_with(
        move |o| {
            o.before_write_publish = Some(Arc::new(move |change| {
                if pi_credential_change_fences_bot_authority(change) {
                    before.invalidate();
                }
            }));
            o.after_write_publish = Some(Arc::new(move |change| {
                if pi_credential_change_fences_bot_authority(change) {
                    after.invalidate();
                }
            }));
        },
        PrefixCipher::new(),
    );

    let turn = leases.acquire();
    f.store.modify("aiden-internal:image-gen:fal", returns(api_key("fal-image-key")), None).unwrap();
    f.store.modify("aiden-internal:image-gen:fal", returns(api_key("fal-image-key-2")), None).unwrap();
    f.store.delete("aiden-internal:image-gen:fal", None).unwrap();
    assert!(turn.is_current());

    f.store.modify("openrouter", returns(api_key("sk-or-chat-key")), None).unwrap();
    assert!(!turn.is_current());

    let next = leases.acquire();
    f.store.delete("openrouter", None).unwrap();
    assert!(!next.is_current());
}
