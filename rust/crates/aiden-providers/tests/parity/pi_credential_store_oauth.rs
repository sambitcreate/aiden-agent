//! port-of: main/services/pi-credential-store-core.test.ts
//!
//! The two cases that drive Pi's `Models.getAuth` over the encrypted credential store. They live
//! here because `getAuth` (`aiden_providers::pi_auth`) is the code under test; the store's own
//! cases are in `aiden-secrets/tests/parity/pi_credential_store_core.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_providers::pi_auth::EncryptedPiCredentials;
use aiden_providers::pi_catalog_refresh::{CredentialStore, PiModelsRegistry};
use aiden_providers::pi_remote_catalog::{AuthConfig, AuthContext, CancelToken, OAuthAuth, PiError, StaticProvider};
use aiden_secrets::MemorySafeStorage;
use aiden_secrets::pi_store::{Credential, EncryptedPiCredentialStore, PiCredentialWriteChange, PiStoreOptions};
use aiden_testkit::TempRoot;

const TEST_EXPIRY: f64 = 2_000_000_000_000.0;

struct Fixture {
    _root: TempRoot,
    file: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new();
        let file = root.dir("aiden-pi-credentials-").join("credentials.json");
        Self { _root: root, file }
    }

    fn options(&self) -> PiStoreOptions {
        PiStoreOptions::new(&self.file, Arc::new(MemorySafeStorage::new(b"aiden-test")))
    }

    fn make_store(&self) -> EncryptedPiCredentialStore {
        EncryptedPiCredentialStore::new(self.options())
    }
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

fn expired(access: &str) -> Credential {
    let mut credential = oauth(access);
    credential.insert("expires", Value::Number(0.0));
    credential
}

/// `{ ...base, auth: { oauth: { name: "Fixture", login, refresh, toAuth } } }` for `openai-codex`.
fn models_with_refresh(refresh: impl Fn(&Value) -> Result<Value, PiError> + Send + Sync + 'static) -> PiModelsRegistry {
    let models = PiModelsRegistry::new();
    let auth = AuthConfig {
        api_key: None,
        oauth: Some(OAuthAuth {
            name: "Fixture".to_owned(),
            login: Arc::new(|| Ok(Value::Object(oauth("unused")))),
            refresh: Arc::new(refresh),
            to_auth: Arc::new(|credential| Ok(json!({ "apiKey": credential.get("access").cloned().unwrap() }))),
        }),
    };
    models.set_provider(Arc::new(StaticProvider::pinned("openai-codex").with_auth(auth)));
    models
}

fn set(store: &EncryptedPiCredentialStore, credential: Credential) {
    store.modify("openai-codex", Box::new(move |_| Ok(Some(credential))), None).unwrap();
}

/// A stand-in for `BotRuntimeInventoryLeaseRegistry` (owned by the Bots spec), as in the
/// aiden-secrets port of this file: a revision every invalidation bumps.
#[derive(Default)]
struct Leases(AtomicU64);

impl Leases {
    fn invalidate(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn acquire(self: &Arc<Self>) -> Lease {
        Lease { leases: self.clone(), revision: self.0.load(Ordering::SeqCst) }
    }
}

struct Lease {
    leases: Arc<Leases>,
    revision: u64,
}

impl Lease {
    fn assert_current(&self) -> Result<(), String> {
        if self.leases.0.load(Ordering::SeqCst) == self.revision {
            Ok(())
        } else {
            Err("BotRuntimeInventoryLeaseInvalidError".to_owned())
        }
    }
}

/// ts: Pi persists a rotated OAuth credential even when the requesting turn is cancelled
#[test]
fn pi_persists_a_rotated_oauth_credential_even_when_the_requesting_turn_is_cancelled() {
    let fixture = Fixture::new();
    let store = fixture.make_store();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let started_tx = Mutex::new(started_tx);
    let release_rx = Mutex::new(release_rx);
    let models = models_with_refresh(move |_| {
        started_tx.lock().unwrap().send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        Ok(Value::Object(oauth("rotated-after-cancel")))
    });
    set(&store, expired("expired"));
    let credentials: Arc<dyn CredentialStore> = Arc::new(EncryptedPiCredentials(store.clone()));
    let controller = CancelToken::new();
    let pending = {
        let controller = controller.clone();
        std::thread::spawn(move || models.get_auth("openai-codex", &AuthContext::default(), credentials, &controller))
    };
    started_rx.recv().unwrap();
    controller.abort();
    release_tx.send(()).unwrap();
    let rejected = pending.join().unwrap().unwrap_err();
    assert!(rejected.name.to_lowercase().contains("abort") || rejected.message.to_lowercase().contains("abort"));
    // Join the credential queue before simulating a new process reading disk.
    store.modify("openai-codex", Box::new(|_| Ok(None)), None).unwrap();
    assert_eq!(fixture.make_store().read("openai-codex", None).unwrap(), Some(oauth("rotated-after-cancel")));
}

/// ts: a Pi OAuth refresh publishes as the same grant, so a running Bot lease survives it
#[test]
fn a_pi_oauth_refresh_publishes_as_the_same_grant_so_a_running_bot_lease_survives_it() {
    let fixture = Fixture::new();
    let changes: Arc<Mutex<Vec<bool>>> = Arc::default();
    let leases: Arc<Leases> = Arc::default();
    // Production wiring: only a grant change fences Bot runtime authority.
    let mut options = fixture.options();
    {
        let changes = changes.clone();
        let leases = leases.clone();
        options.before_write_publish = Some(Arc::new(move |change: &PiCredentialWriteChange| {
            changes.lock().unwrap().push(change.grant_changed);
            if change.grant_changed {
                leases.invalidate();
            }
        }));
    }
    let store = EncryptedPiCredentialStore::new(options);
    let models = models_with_refresh(|current| {
        let mut next = oauth_with("refreshed", "rotated-refresh");
        match current.get("accountId") {
            Some(account) => next.insert("accountId", account.clone()),
            None => next.remove("accountId"),
        };
        Ok(Value::Object(next))
    });

    set(&store, expired("expired"));
    assert_eq!(*changes.lock().unwrap(), vec![true], "signing in is a grant change");

    let turn = leases.acquire();
    let credentials: Arc<dyn CredentialStore> = Arc::new(EncryptedPiCredentials(store.clone()));
    models.get_auth("openai-codex", &AuthContext::default(), credentials, &CancelToken::new()).unwrap();
    let refreshed = store.read("openai-codex", None).unwrap();
    assert_eq!(
        refreshed
            .as_ref()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("oauth"))
            .and_then(|c| c.get("access")),
        Some(&Value::from("refreshed"))
    );
    assert_eq!(*changes.lock().unwrap(), vec![true, false]);
    assert!(turn.assert_current().is_ok());

    let mut other = oauth("other");
    other.insert("accountId", Value::from("account-other"));
    set(&store, other);
    store.delete("openai-codex", None).unwrap();
    assert_eq!(*changes.lock().unwrap(), vec![true, false, true, true]);
    assert!(turn.assert_current().is_err());
}

/// Rust-only: Pi's `ModelsError` names its cause (`withCauseDetail`), so a failed refresh says why.
#[test]
fn a_failed_refresh_says_what_the_provider_answered() {
    let fixture = Fixture::new();
    let store = fixture.make_store();
    let credentials: Arc<dyn CredentialStore> = Arc::new(EncryptedPiCredentials(store.clone()));
    let failing = |error: PiError| {
        let models = models_with_refresh(move |_| Err(error.clone()));
        models.get_auth("openai-codex", &AuthContext::default(), Arc::clone(&credentials), &CancelToken::new())
    };
    set(&store, expired("expired"));
    let refused = failing(PiError::new(" The session expired (status 401). ")).unwrap_err();
    assert_eq!(refused.message, "OAuth refresh failed for openai-codex: The session expired (status 401).");
    let unnamed = failing(PiError::named("TypeError", "")).unwrap_err();
    assert_eq!(unnamed.message, "OAuth refresh failed for openai-codex: TypeError");

    std::fs::write(&fixture.file, "{ damaged").unwrap();
    let unreadable = failing(PiError::new("unused")).unwrap_err().message;
    assert!(unreadable.starts_with("Credential store read failed for openai-codex: "), "{unreadable}");
}
