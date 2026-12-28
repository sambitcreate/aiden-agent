//! Port of `main/services/pi-credential-store-core.ts` (and the production wiring of
//! `main/services/pi-credential-store.ts`): complete Pi credentials, each encrypted whole, in
//! `<userData>/pi-provider-credentials.json`:
//!
//! ```json
//! { "version": 1, "entries": { "<id>": { "type": "api_key" | "oauth", "ciphertext": "<base64>" } } }
//! ```
//!
//! Written pretty (2 spaces) through a `.<name>.<uuid>.tmp` sibling with mode 0600, fsync, rename
//! and a directory fsync (a failed directory fsync only warns). Locks are per provider plus one
//! for the document, shared by every store object on the same file in this process. Cancellation
//! ([`AbortSignal`]) rejects the caller promptly while unfinished work keeps its lock; once the
//! rename starts the result wins over cancellation.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use aiden_core::{IdSource, RandomIds};
use aiden_json::{Object, Value};

use crate::durable::{read_regular_utf8, staged_path_for, sync_directory};
use crate::stored_secrets::{credential_secrets, remember_stored_secrets, retain_stored_secrets};
use crate::{AbortSignal, Cipher, SecretsError, node_base64};

/// A Pi credential: `{ type: "api_key", key?, env? }` or
/// `{ type: "oauth", access, refresh, expires, ...metadata }`, in its JSON key order.
pub type Credential = Object;

/// `CredentialInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialInfo {
    /// Stored id.
    pub provider_id: String,
    /// `api_key` or `oauth`.
    pub credential_type: String,
}

/// The file name under userData (`pi-credential-store.ts`).
pub const FILE: &str = "pi-provider-credentials.json";

/// Aiden-internal slots never authorize a Bot's inference provider.
pub const PI_CREDENTIAL_INTERNAL_PREFIX: &str = "aiden-internal:";

const AIDEN_GRANT_ID_FIELD: &str = "aidenGrantId";
const VOLATILE_OAUTH_FIELDS: [&str; 4] = ["access", "refresh", "expires", "availableModelIds"];

/// Copilot's second list of the account's models. Main leaves it out of the volatile fields, so a
/// refresh that changes it looks like another account there (`pi-credential-store-core.ts:70`).
/// Here it never makes a grant; only [`pi_credential_grant_identity`] still has it, because that is
/// also what Electron signs for a Bot.
pub const CLASSIFIER_MODELS_FIELD: &str = "availableClassifierModelIds";

/// `PiCredentialWriteChange`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiCredentialWriteChange {
    /// False for an in-place OAuth refresh.
    pub grant_changed: bool,
    /// The id written or deleted; `None` for whole-document migrations.
    pub provider_id: Option<String>,
}

/// `piCredentialChangeFencesBotAuthority`.
pub fn pi_credential_change_fences_bot_authority(change: &PiCredentialWriteChange) -> bool {
    if !change.grant_changed {
        return false;
    }
    !change.provider_id.as_deref().is_some_and(|id| id.starts_with(PI_CREDENTIAL_INTERNAL_PREFIX))
}

fn credential_type(credential: &Credential) -> Option<&str> {
    credential.get("type").and_then(Value::as_str)
}

/// `piCredentialGrantIdentity`: API keys are their whole credential; OAuth keeps only stable
/// metadata, sorted by key.
pub fn pi_credential_grant_identity(credential: &Credential) -> Value {
    if credential_type(credential) != Some("oauth") {
        return Value::Object(credential.clone());
    }
    let mut entries: Vec<(&String, &Value)> =
        credential.iter().filter(|(key, _)| !VOLATILE_OAUTH_FIELDS.contains(&key.as_str())).collect();
    entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    Value::Object(entries.into_iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// `piCredentialWithFreshGrant`: an explicit sign-in is a new grant even if it looks like the old.
pub fn pi_credential_with_fresh_grant(credential: &Credential, ids: &dyn IdSource) -> Credential {
    let mut next = credential.clone();
    if credential_type(credential) == Some("oauth") {
        next.insert(AIDEN_GRANT_ID_FIELD, Value::from(ids.uuid()));
    }
    next
}

fn carry_pi_credential_grant(current: Option<&Credential>, next: Credential) -> Credential {
    let Some(current) = current else { return next };
    if credential_type(current) != Some("oauth") || credential_type(&next) != Some("oauth") {
        return next;
    }
    let Some(grant) = current.get(AIDEN_GRANT_ID_FIELD).and_then(Value::as_str) else { return next };
    if next.contains_key(AIDEN_GRANT_ID_FIELD) {
        return next;
    }
    let mut next = next;
    next.insert(AIDEN_GRANT_ID_FIELD, Value::from(grant));
    next
}

fn same_pi_credential_grant(left: Option<&Credential>, right: Option<&Credential>) -> bool {
    let grant = |credential: &Credential| {
        let mut credential = credential.clone();
        if credential_type(&credential) == Some("oauth") {
            credential.remove(CLASSIFIER_MODELS_FIELD);
        }
        aiden_json::to_string(&pi_credential_grant_identity(&credential))
    };
    match (left, right) {
        (Some(l), Some(r)) => grant(l) == grant(r),
        (None, None) => true,
        _ => false,
    }
}

fn validate_provider_id(provider_id: &str) -> Result<(), SecretsError> {
    let bytes = provider_id.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if ok { Ok(()) } else { Err(SecretsError::msg("Invalid provider credential identifier.")) }
}

/// `validateCredential`.
pub fn validate_credential(value: &Value) -> Result<Credential, SecretsError> {
    let Some(candidate) = value.as_object() else {
        return Err(SecretsError::msg("Stored provider credential is invalid."));
    };
    match candidate.get("type").and_then(Value::as_str) {
        Some("api_key") => {
            if candidate.get("key").is_some_and(|k| !matches!(k, Value::String(_))) {
                return Err(SecretsError::msg("Stored API-key credential is invalid."));
            }
            if let Some(env) = candidate.get("env")
                && !env.is_object()
                && !env.is_array()
            {
                return Err(SecretsError::msg("Stored API-key credential environment is invalid."));
            }
            Ok(candidate.clone())
        }
        Some("oauth")
            if candidate.get("access").is_some_and(|v| v.as_str().is_some())
                && candidate.get("refresh").is_some_and(|v| v.as_str().is_some())
                && candidate.get("expires").and_then(Value::as_f64).is_some_and(f64::is_finite) =>
        {
            Ok(candidate.clone())
        }
        _ => Err(SecretsError::msg("Stored OAuth credential is invalid.")),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct StoredCredential {
    credential_type: String,
    ciphertext: String,
}

impl StoredCredential {
    fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("type", Value::from(self.credential_type.as_str()));
        o.insert("ciphertext", Value::from(self.ciphertext.as_str()));
        Value::Object(o)
    }
}

#[derive(Debug, Clone, Default)]
struct CredentialDocument {
    entries: Vec<(String, StoredCredential)>,
    retired_azure_credential: Option<StoredCredential>,
}

impl CredentialDocument {
    fn get(&self, id: &str) -> Option<&StoredCredential> {
        self.entries.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }

    fn set(&mut self, id: &str, value: StoredCredential) {
        match self.entries.iter_mut().find(|(k, _)| k == id) {
            Some(slot) => slot.1 = value,
            None => self.entries.push((id.to_owned(), value)),
        }
    }

    fn remove(&mut self, id: &str) -> Option<StoredCredential> {
        let index = self.entries.iter().position(|(k, _)| k == id)?;
        Some(self.entries.remove(index).1)
    }

    fn to_value(&self) -> Value {
        let mut root = Object::new();
        root.insert("version", Value::from(1));
        let entries: Object = self.entries.iter().map(|(k, v)| (k.clone(), v.to_value())).collect();
        root.insert("entries", Value::Object(entries));
        if let Some(retired) = &self.retired_azure_credential {
            root.insert("retiredAzureCredential", retired.to_value());
        }
        Value::Object(root)
    }
}

fn parse_entries(entries: &Object) -> Result<Vec<(String, StoredCredential)>, SecretsError> {
    let mut parsed = Vec::new();
    for (provider_id, raw) in entries {
        validate_provider_id(provider_id)?;
        let invalid = || SecretsError::msg("Provider credential store contains an invalid entry.");
        let entry = raw.as_object().ok_or_else(invalid)?;
        let credential_type = match entry.get("type").and_then(Value::as_str) {
            Some(t @ ("api_key" | "oauth")) => t,
            _ => return Err(invalid()),
        };
        let ciphertext = match entry.get("ciphertext").and_then(Value::as_str) {
            Some(c) if !c.is_empty() => c,
            _ => return Err(invalid()),
        };
        parsed.push((
            provider_id.clone(),
            StoredCredential { credential_type: credential_type.to_owned(), ciphertext: ciphertext.to_owned() },
        ));
    }
    Ok(parsed)
}

fn parse_document(text: &str) -> Result<CredentialDocument, SecretsError> {
    let value =
        aiden_json::parse(text).map_err(|_| SecretsError::msg("Provider credential store is not valid JSON."))?;
    let Some(candidate) = value.as_object().filter(|_| !value.is_array()) else {
        return Err(SecretsError::msg("Provider credential store has an invalid shape."));
    };
    let entries = match (candidate.get("version"), candidate.get("entries")) {
        (Some(Value::Number(v)), Some(Value::Object(entries))) if *v == 1.0 => entries,
        _ => return Err(SecretsError::msg("Provider credential store version is unsupported.")),
    };
    let entries = parse_entries(entries)?;
    let retired_azure_credential = match candidate.get("retiredAzureCredential") {
        None => None,
        Some(retired) => {
            let mut one = Object::new();
            one.insert("azure", retired.clone());
            parse_entries(&one)?.pop().map(|(_, v)| v)
        }
    };
    Ok(CredentialDocument { entries, retired_azure_credential })
}

/// Errors a hook may raise; logged by the caller, never propagated as a write failure.
pub type HookResult = Result<(), SecretsError>;

/// `onLockQueued(scope)`.
pub type LockQueuedHook = Arc<dyn Fn(&str) + Send + Sync>;
/// `onDurabilityWarning(error)`.
pub type DurabilityHook = Arc<dyn Fn(&SecretsError) -> HookResult + Send + Sync>;
/// `syncDirectory(directory)`.
pub type SyncDirectoryHook = Arc<dyn Fn(&std::path::Path) -> Result<(), SecretsError> + Send + Sync>;
/// `beforeWritePublish` / `afterWritePublish`.
pub type PublishHook = Arc<dyn Fn(&PiCredentialWriteChange) + Send + Sync>;

/// Options of an [`EncryptedPiCredentialStore`].
#[derive(Clone)]
pub struct PiStoreOptions {
    /// The credential file.
    pub file_path: Arc<dyn Fn() -> Result<PathBuf, SecretsError> + Send + Sync>,
    /// The cipher (Aiden's [`crate::SecureStorage`] in production).
    pub cipher: Arc<dyn Cipher>,
    /// Called when an operation queues for a lock (lock-order tests).
    pub on_lock_queued: Option<LockQueuedHook>,
    /// A committed write whose directory fsync failed.
    pub on_durability_warning: Option<DurabilityHook>,
    /// Replaces the directory fsync.
    pub sync_directory: Option<SyncDirectoryHook>,
    /// Runs before every publication.
    pub before_write_publish: Option<PublishHook>,
    /// Runs after every publication.
    pub after_write_publish: Option<PublishHook>,
    /// Staged file names.
    pub ids: Arc<dyn IdSource>,
}

impl PiStoreOptions {
    /// Options for `file` with `cipher` and no hooks.
    pub fn new(file: impl Into<PathBuf>, cipher: Arc<dyn Cipher>) -> Self {
        let file = file.into();
        Self {
            file_path: Arc::new(move || Ok(file.clone())),
            cipher,
            on_lock_queued: None,
            on_durability_warning: None,
            sync_directory: None,
            before_write_publish: None,
            after_write_publish: None,
            ids: Arc::new(RandomIds),
        }
    }

    /// The production wiring of `pi-credential-store.ts`: `<userData>/pi-provider-credentials.json`
    /// with the Bot-authority fence around publications that change a grant.
    pub fn production(
        user_data: impl Into<PathBuf>,
        cipher: Arc<dyn Cipher>,
        invalidate_bot_authority: Arc<dyn Fn() + Send + Sync>,
        durability_warning: Arc<dyn Fn(&SecretsError) + Send + Sync>,
    ) -> Self {
        let mut options = Self::new(user_data.into().join(FILE), cipher);
        let fence = invalidate_bot_authority.clone();
        options.before_write_publish = Some(Arc::new(move |change| {
            if pi_credential_change_fences_bot_authority(change) {
                fence();
            }
        }));
        options.after_write_publish = Some(Arc::new(move |change| {
            if pi_credential_change_fences_bot_authority(change) {
                invalidate_bot_authority();
            }
        }));
        options.on_durability_warning = Some(Arc::new(move |error| {
            durability_warning(error);
            Ok(())
        }));
        options
    }
}

const ABORT_POLL: Duration = Duration::from_millis(2);

type Lock = Arc<Mutex<()>>;

fn shared_lock(key: String) -> Lock {
    static LOCKS: OnceLock<Mutex<HashMap<String, Lock>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

/// A modifier: given the current credential, the next one (`None` keeps the current).
pub type Modifier = Box<dyn FnOnce(Option<Credential>) -> Result<Option<Credential>, SecretsError> + Send>;

/// `EncryptedPiCredentialStore`. Clones share options.
#[derive(Clone)]
pub struct EncryptedPiCredentialStore {
    options: Arc<PiStoreOptions>,
    writes: Arc<Writes>,
}

/// The changed credentials that are on their way to the file.
#[derive(Default)]
struct Writes {
    count: Mutex<usize>,
    settled: Condvar,
}

impl Writes {
    fn begin(self: &Arc<Self>) -> Write {
        *self.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        Write(Arc::clone(self))
    }
}

/// One of them, until it is written or failed.
struct Write(Arc<Writes>);

impl Drop for Write {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        self.0.settled.notify_all();
    }
}

/// Run `op` under `signal` (`credentialOperation`): an abort rejects the caller at once while
/// the work keeps running (on its own thread) until it settles; `begin_publication` makes the
/// operation's result win from the rename on.
fn credential_operation<T: Send + 'static>(
    signal: Option<&AbortSignal>,
    op: impl FnOnce(&dyn Fn() -> Result<(), SecretsError>) -> Result<T, SecretsError> + Send + 'static,
) -> Result<T, SecretsError> {
    let Some(signal) = signal else {
        return op(&|| Ok(()));
    };
    signal.throw_if_aborted()?;
    let (tx, rx) = mpsc::channel::<Result<T, SecretsError>>();
    // `true` once publication began; the caller and the worker decide under one lock so an
    // abort and the rename can never both win.
    let published = Arc::new(Mutex::new(false));
    let worker_signal = signal.clone();
    let worker_published = published.clone();
    std::thread::spawn(move || {
        let begin = || {
            let mut began = worker_published.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            worker_signal.throw_if_aborted()?;
            *began = true;
            Ok(())
        };
        let result = worker_signal.throw_if_aborted().and_then(|()| op(&begin));
        tx.send(result).ok();
    });
    loop {
        match rx.recv_timeout(ABORT_POLL) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(SecretsError::Aborted),
            // Before the rename an abort rejects the caller at once; the work keeps its lock
            // until it settles. After the rename the work's own result wins.
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let began = published.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if signal.is_aborted() && !*began {
                    return Err(SecretsError::Aborted);
                }
            }
        }
    }
}

impl EncryptedPiCredentialStore {
    /// A store with `options`.
    pub fn new(options: PiStoreOptions) -> Self {
        Self { options: Arc::new(options), writes: Arc::default() }
    }

    /// Waits until every credential that was changed is written, for at most `limit`: a rotated
    /// refresh token that never reached the file is lost. False when one still is not.
    pub fn finish_writes(&self, limit: Duration) -> bool {
        let writes = self.writes.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let waited = self.writes.settled.wait_timeout_while(writes, limit, |count| *count > 0);
        *waited.unwrap_or_else(std::sync::PoisonError::into_inner).0 == 0
    }

    fn resolved_file_path(&self) -> Result<PathBuf, SecretsError> {
        let path = (self.options.file_path)()?;
        Ok(if path.is_absolute() { path } else { std::env::current_dir()?.join(path) })
    }

    fn lock(&self, scope: &str) -> Result<Lock, SecretsError> {
        let file = self.resolved_file_path()?;
        Ok(shared_lock(format!("{}\0{scope}", file.display())))
    }

    fn read_document(&self) -> Result<CredentialDocument, SecretsError> {
        let path = self.resolved_file_path()?;
        let document = match read_regular_utf8(&path) {
            Ok(text) => parse_document(&text)?,
            Err(e) if e.is_not_found() => CredentialDocument::default(),
            Err(e) => return Err(e),
        };
        Self::forget_changed_secrets(&path, &document);
        Ok(document)
    }

    /// Stop masking what the credential file no longer holds.
    fn forget_changed_secrets(path: &std::path::Path, document: &CredentialDocument) {
        retain_stored_secrets(path, |id| document.get(id).map(|entry| entry.ciphertext.as_str()));
    }

    fn remember_secrets(&self, id: &str, entry: &StoredCredential, credential: &Credential) {
        if let Ok(path) = self.resolved_file_path() {
            remember_stored_secrets(&path, id, &entry.ciphertext, credential_secrets(credential));
        }
    }

    fn write_document(
        &self,
        document: &CredentialDocument,
        begin_publication: &dyn Fn() -> Result<(), SecretsError>,
        change: &PiCredentialWriteChange,
    ) -> Result<(), SecretsError> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        let destination = self.resolved_file_path()?;
        let directory = destination.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&directory)?;
        let temporary = staged_path_for(&destination, self.options.ids.as_ref());
        let text = aiden_json::to_string_pretty(&document.to_value());
        let result = (|| -> Result<(), SecretsError> {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.sync_all()?;
            drop(file);
            if let Some(hook) = &self.options.before_write_publish {
                hook(change);
            }
            begin_publication()?;
            std::fs::rename(&temporary, &destination)?;
            Self::forget_changed_secrets(&destination, document);
            if let Some(hook) = &self.options.after_write_publish {
                hook(change);
            }
            Ok(())
        })();
        if let Err(e) = result {
            std::fs::remove_file(&temporary).ok();
            return Err(e);
        }
        let synced = match &self.options.sync_directory {
            Some(sync) => sync(&directory),
            None => sync_directory(&directory).map_err(SecretsError::from),
        };
        if let Err(error) = synced
            && let Some(warn) = &self.options.on_durability_warning
        {
            // The file is committed; diagnostics never turn success into failure.
            warn(&error).ok();
        }
        Ok(())
    }

    fn migrate_azure_credential(&self, signal: Option<&AbortSignal>) -> Result<(), SecretsError> {
        let lock = self.lock("document")?;
        let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = signal {
            s.throw_if_aborted()?;
        }
        let mut document = self.read_document()?;
        let Some(legacy) = document.get("azure-openai-responses").cloned() else { return Ok(()) };
        if document.get("azure").is_some() {
            if let Some(retired) = &document.retired_azure_credential
                && *retired != legacy
            {
                return Err(SecretsError::msg(
                    "Azure credential migration has conflicting recovery data. Reconcile the credential store before continuing.",
                ));
            }
            document.retired_azure_credential = Some(legacy);
        } else {
            document.set("azure", legacy);
        }
        document.remove("azure-openai-responses");
        let begin = || signal.map_or(Ok(()), AbortSignal::throw_if_aborted);
        self.write_document(&document, &begin, &PiCredentialWriteChange { grant_changed: true, provider_id: None })
    }

    fn ensure_encryption(&self) -> Result<(), SecretsError> {
        if self.options.cipher.is_encryption_available() {
            Ok(())
        } else {
            Err(SecretsError::Unavailable(
                "Secure storage is unavailable; provider credentials cannot be accessed.".to_owned(),
            ))
        }
    }

    fn decrypt(&self, entry: &StoredCredential) -> Result<Credential, SecretsError> {
        self.ensure_encryption()?;
        let plaintext = self
            .options
            .cipher
            .decrypt_string(&node_base64::decode(&entry.ciphertext))
            .map_err(|_| SecretsError::msg("Stored provider credential could not be decrypted."))?;
        let credential = aiden_json::parse(&plaintext)
            .ok()
            .and_then(|v| validate_credential(&v).ok())
            .ok_or_else(|| SecretsError::msg("Stored provider credential is invalid or corrupted."))?;
        if credential_type(&credential) != Some(entry.credential_type.as_str()) {
            return Err(SecretsError::msg("Stored provider credential metadata does not match its encrypted value."));
        }
        Ok(credential)
    }

    fn encrypt(&self, credential: &Credential) -> Result<StoredCredential, SecretsError> {
        self.ensure_encryption()?;
        let validated = validate_credential(&Value::Object(credential.clone()))?;
        let encrypted =
            self.options.cipher.encrypt_string(&aiden_json::to_string(&Value::Object(validated.clone())))?;
        Ok(StoredCredential {
            credential_type: credential_type(&validated).unwrap_or_default().to_owned(),
            ciphertext: node_base64::encode(&encrypted),
        })
    }

    fn read_inner(&self, provider_id: &str, signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        if provider_id == "azure" {
            self.migrate_azure_credential(signal)?;
        }
        let entry = self.read_document()?.get(provider_id).cloned();
        if let Some(s) = signal {
            s.throw_if_aborted()?;
        }
        let Some(entry) = entry else { return Ok(None) };
        let credential = self.decrypt(&entry)?;
        self.remember_secrets(provider_id, &entry, &credential);
        Ok(Some(credential))
    }

    /// `read`.
    pub fn read(&self, provider_id: &str, signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        validate_provider_id(provider_id)?;
        let this = self.clone();
        let id = provider_id.to_owned();
        let inner_signal = signal.cloned();
        credential_operation(signal, move |_| this.read_inner(&id, inner_signal.as_ref()))
    }

    /// `list`: metadata only, sorted by id (`localeCompare`).
    pub fn list(&self, signal: Option<&AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError> {
        let this = self.clone();
        let inner_signal = signal.cloned();
        credential_operation(signal, move |_| {
            this.migrate_azure_credential(inner_signal.as_ref())?;
            let document = this.read_document()?;
            let mut infos: Vec<CredentialInfo> = document
                .entries
                .iter()
                .map(|(id, e)| CredentialInfo { provider_id: id.clone(), credential_type: e.credential_type.clone() })
                .collect();
            infos.sort_by(|a, b| aiden_shared::js::locale_compare(&a.provider_id, &b.provider_id));
            Ok(infos)
        })
    }

    /// `modify`: serialized per provider across every store object on this file.
    pub fn modify(
        &self,
        provider_id: &str,
        modifier: Modifier,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError> {
        validate_provider_id(provider_id)?;
        let this = self.clone();
        let id = provider_id.to_owned();
        let inner_signal = signal.cloned();
        credential_operation(signal, move |begin_publication| {
            let check = || inner_signal.as_ref().map_or(Ok(()), AbortSignal::throw_if_aborted);
            let scope = format!("provider:{id}");
            let lock = this.lock(&scope)?;
            if let Some(queued) = &this.options.on_lock_queued {
                queued(&scope);
            }
            let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            check()?;
            let current = this.read_inner(&id, inner_signal.as_ref())?;
            check()?;
            let modified = modifier(current.clone())?;
            check()?;
            let Some(modified) = modified else { return Ok(current) };
            let _write = this.writes.begin();
            let next = carry_pi_credential_grant(current.as_ref(), modified);
            let encrypted = this.encrypt(&next)?;
            check()?;
            let document_lock = this.lock("document")?;
            let _document_guard = document_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            check()?;
            let mut document = this.read_document()?;
            check()?;
            document.set(&id, encrypted.clone());
            let change = PiCredentialWriteChange {
                grant_changed: !same_pi_credential_grant(current.as_ref(), Some(&next)),
                provider_id: Some(id.clone()),
            };
            this.write_document(&document, begin_publication, &change)?;
            this.remember_secrets(&id, &encrypted, &next);
            Ok(Some(next))
        })
    }

    /// `delete`.
    pub fn delete(&self, provider_id: &str, signal: Option<&AbortSignal>) -> Result<(), SecretsError> {
        validate_provider_id(provider_id)?;
        if provider_id == "azure" {
            self.migrate_azure_credential(signal)?;
        }
        let this = self.clone();
        let id = provider_id.to_owned();
        let inner_signal = signal.cloned();
        credential_operation(signal, move |begin_publication| {
            let check = || inner_signal.as_ref().map_or(Ok(()), AbortSignal::throw_if_aborted);
            let scope = format!("provider:{id}");
            let lock = this.lock(&scope)?;
            if let Some(queued) = &this.options.on_lock_queued {
                queued(&scope);
            }
            let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            check()?;
            let document_lock = this.lock("document")?;
            let _document_guard = document_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            check()?;
            let mut document = this.read_document()?;
            check()?;
            if document.remove(&id).is_none() {
                return Ok(());
            }
            this.write_document(
                &document,
                begin_publication,
                &PiCredentialWriteChange { grant_changed: true, provider_id: Some(id.clone()) },
            )
        })
    }
}

/// Stored-id prefix for image-generation keys (`main/services/image-generation/credential-view.ts`).
///
/// Deliberately never equals an inference provider id, so an image key can never authorize chat,
/// and [`ImageCredentialView`] can never read a chat key such as `openrouter`.
pub const IMAGE_CREDENTIAL_PREFIX: &str = "aiden-internal:image-gen:";

/// Image-generation provider ids (`renderer/shared/image-generation/types.ts`).
pub const IMAGE_GENERATION_PROVIDER_IDS: [&str; 3] = ["openrouter", "replicate", "fal"];

/// Whether `provider_id` is one of the image-generation providers.
#[must_use]
pub fn is_image_generation_provider_id(provider_id: &str) -> bool {
    IMAGE_GENERATION_PROVIDER_IDS.contains(&provider_id)
}

/// Maps an image-generation provider id to its namespaced stored id.
#[must_use]
pub fn image_credential_stored_id(provider_id: &str) -> String {
    format!("{IMAGE_CREDENTIAL_PREFIX}{provider_id}")
}

fn image_slot_outside(provider_id: &str) -> SecretsError {
    let prefix: String = provider_id.chars().take(64).collect();
    SecretsError::msg(format!("Image generation has no credential slot for \"{prefix}\"."))
}

/// Namespaced view over the shared encrypted credential store (`createImageCredentialView`).
///
/// Provider id `p` maps to `aiden-internal:image-gen:<p>`, only the three image providers have a
/// slot, and every other stored credential is invisible.
#[derive(Clone)]
pub struct ImageCredentialView {
    base: EncryptedPiCredentialStore,
}

impl ImageCredentialView {
    #[must_use]
    pub fn new(base: EncryptedPiCredentialStore) -> Self {
        Self { base }
    }

    pub fn read(&self, provider_id: &str, signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        if !is_image_generation_provider_id(provider_id) {
            return Ok(None);
        }
        self.base.read(&image_credential_stored_id(provider_id), signal)
    }

    pub fn list(&self, signal: Option<&AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError> {
        let stored = self.base.list(signal)?;
        let mut visible = Vec::new();
        for info in stored {
            let Some(provider_id) = info.provider_id.strip_prefix(IMAGE_CREDENTIAL_PREFIX) else {
                continue;
            };
            if is_image_generation_provider_id(provider_id) {
                visible.push(CredentialInfo {
                    provider_id: provider_id.to_owned(),
                    credential_type: info.credential_type,
                });
            }
        }
        Ok(visible)
    }

    pub fn modify(
        &self,
        provider_id: &str,
        modifier: Modifier,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError> {
        if !is_image_generation_provider_id(provider_id) {
            return Err(image_slot_outside(provider_id));
        }
        self.base.modify(&image_credential_stored_id(provider_id), modifier, signal)
    }

    pub fn delete(&self, provider_id: &str, signal: Option<&AbortSignal>) -> Result<(), SecretsError> {
        if !is_image_generation_provider_id(provider_id) {
            return Err(image_slot_outside(provider_id));
        }
        self.base.delete(&image_credential_stored_id(provider_id), signal)
    }
}
