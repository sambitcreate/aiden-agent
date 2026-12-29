//! The model lists that `aiden catalog refresh` and a sign-in fetch from pi.dev, in Pi's own
//! `<agentDir>/models-store.json` (`models-store.ts`, `remote-catalog-provider.ts`), which the npm
//! CLI reads and writes too. Nothing else here uses the network: serve and every other command only
//! read what is saved.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::catalog::builtin_provider_ids;
use aiden_pi_ai::types::Model;
use aiden_providers::http::HttpFetch;
use aiden_providers::pi_catalog_refresh::{CredentialStore, NativeRefresh, PiModelsRegistry};
use aiden_providers::pi_models_store::{ModelsCatalogStore, entry_from_value, entry_to_value};
use aiden_providers::pi_remote_catalog::{
    AuthContext, CancelToken, CatalogProvider as _, Credential, ModelsStoreEntry, PiError, PiRemoteCatalog,
    PiRemoteCatalogOptions, RefreshModelsContext, StaticProvider, api_key_credential,
};

use super::{CliModelRuntime, FileLease, acquire_lease, lock, read_json_optional, write_private_atomic};

const FILE: &str = "models-store.json";

/// Its list depends on the account, not on pi.dev.
const ACCOUNT_LIST: &str = "radius";

/// How long a sign-in waits for the provider's list (`auth.ts`, `commitCredential`).
const AFTER_SIGN_IN: Duration = Duration::from_secs(15);

/// Longer than another Aiden needs to save one list.
const LEASE_WAIT_MS: i64 = 5_000;

type Lists = BTreeMap<String, Vec<Model>>;

/// Which file, and which state of it (`getFileRevision`).
type Revision = (PathBuf, i64, i64, u64, u64);

/// The lists of a file, and the state of it that they were read from.
type ReadLists = (Revision, Arc<Lists>);

fn revision(file: &Path) -> Option<Revision> {
    let found = std::fs::metadata(file).ok()?;
    Some((file.to_owned(), found.mtime(), found.mtime_nsec(), found.len(), found.ino()))
}

fn catalog(provider_id: &str, options: PiRemoteCatalogOptions) -> PiRemoteCatalog {
    PiRemoteCatalog::wrap(Arc::new(StaticProvider::pinned(provider_id)), options)
}

/// The built-in providers' models with their saved lists, for the providers that have one. A file
/// that cannot be read counts as none: the built-in lists still work.
pub(super) fn saved_lists(agent_dir: &Path) -> Arc<Lists> {
    static LAST: Mutex<Option<ReadLists>> = Mutex::new(None);
    let file = agent_dir.join(FILE);
    let Some(now) = revision(&file) else { return Arc::default() };
    if let Some((_, lists)) = lock(&LAST).as_ref().filter(|(then, _)| *then == now) {
        return Arc::clone(lists);
    }
    let lists = Arc::new(read_lists(&file));
    *lock(&LAST) = Some((now, Arc::clone(&lists)));
    lists
}

fn read_lists(file: &Path) -> Lists {
    let document = read_document(file).unwrap_or_default();
    let saved = builtin_provider_ids().into_iter().filter_map(|id| Some((id, chat_entry(document.get(id)?)?)));
    let lists = saved.map(|(id, entry)| {
        let catalog = catalog(id, PiRemoteCatalogOptions::default());
        // Offline this only reads the entry, and one it refuses leaves the built-in list.
        let read = catalog.refresh_models(RefreshModelsContext {
            credential: None,
            stored: Some(entry),
            publish: &|publication| {
                if let Some(update) = publication.update {
                    update();
                }
                Ok(true)
            },
            allow_network: false,
            force: false,
            signal: CancelToken::new(),
        });
        drop(read);
        (id.to_owned(), catalog.models())
    });
    lists.collect()
}

fn read_document(file: &Path) -> Result<Object, String> {
    match read_json_optional(file)? {
        None => Ok(Object::new()),
        Some(Value::Object(document)) => Ok(document),
        Some(_) => Err(format!("{}: not an object", file.display())),
    }
}

fn is_chat(model: &Value) -> bool {
    model.get("type").and_then(Value::as_str).is_none_or(|kind| kind == "chat")
}

/// The chat models of a saved entry. Pi also keeps image and decision models in it.
fn chat_entry(saved: &Value) -> Option<ModelsStoreEntry> {
    let mut entry = saved.as_object()?.clone();
    let models = entry.get("models")?.as_array()?.iter().filter(|model| is_chat(model)).cloned().collect();
    entry.insert("models", Value::Array(models));
    entry_from_value(&Value::Object(entry))
}

/// `entry` as it is saved in place of `saved`.
fn merged_entry(saved: Option<&Value>, entry: &ModelsStoreEntry) -> Value {
    let models = saved.and_then(|saved| saved.get("models")).and_then(Value::as_array);
    let mut next = entry_to_value(entry);
    let Some(fields) = next.as_object_mut() else { return next };
    if saved.and_then(chat_entry).is_some_and(|before| before.models == entry.models) {
        // The same list: the saved models may say more than this app reads.
        fields.insert("models", Value::Array(models.cloned().unwrap_or_default()));
        return next;
    }
    // This app does not ask for other models. Without the validator the npm CLI does so again.
    let others = models.into_iter().flatten().filter(|model| !is_chat(model)).cloned();
    let chat = fields.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
    fields.insert("models", Value::Array(chat.into_iter().chain(others).collect()));
    fields.remove("etag");
    next
}

struct ModelsStore {
    file: PathBuf,
}

impl ModelsStore {
    fn lease(&self) -> Result<FileLease, String> {
        let clock = SystemClock::new();
        let deadline = clock.now_ms().saturating_add(LEASE_WAIT_MS);
        loop {
            match acquire_lease(&self.file) {
                Err(_) if clock.now_ms() < deadline => std::thread::park_timeout(Duration::from_millis(25)),
                done => return done,
            }
        }
    }

    /// Changes the file as it is now; one that cannot be read stays as it is.
    fn change(&self, change: impl FnOnce(&mut Object)) -> Result<(), PiError> {
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = lock(&WRITING);
        let _lease = self.lease().map_err(PiError::new)?;
        let mut document = read_document(&self.file).map_err(PiError::new)?;
        change(&mut document);
        write_private_atomic(&self.file, &aiden_json::to_string_pretty(&Value::Object(document))).map_err(PiError::new)
    }
}

impl ModelsCatalogStore for ModelsStore {
    fn read(&self, provider_id: &str, _signal: Option<&CancelToken>) -> Result<Option<ModelsStoreEntry>, PiError> {
        Ok(read_document(&self.file).map_err(PiError::new)?.get(provider_id).and_then(chat_entry))
    }
    fn write(&self, provider_id: &str, entry: ModelsStoreEntry, _signal: Option<&CancelToken>) -> Result<(), PiError> {
        self.change(|document| {
            let next = merged_entry(document.get(provider_id), &entry);
            document.insert(provider_id, next);
        })
    }
    fn delete(&self, provider_id: &str, _signal: Option<&CancelToken>) -> Result<(), PiError> {
        self.change(|document| drop(document.remove(provider_id)))
    }
}

/// Says which providers are set up. pi.dev's lists are public, so no key is read or sent.
struct SetUp(Vec<String>);

impl CredentialStore for SetUp {
    fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError> {
        Ok(self.0.iter().any(|id| id == provider_id).then(|| api_key_credential("set-up")))
    }
    fn modify(
        &self,
        _provider_id: &str,
        _modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError> {
        Err(PiError::new("A refresh changes no credential."))
    }
    fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
        Ok(self.0.iter().map(|id| (id.clone(), api_key_credential("set-up"))).collect())
    }
    fn delete(&self, _provider_id: &str) -> Result<(), PiError> {
        Err(PiError::new("A refresh changes no credential."))
    }
}

impl CliModelRuntime {
    /// The providers that have a key or a sign-in.
    fn set_up_providers(&self) -> Vec<String> {
        let guard = lock(&self.inner);
        let set_up = guard.providers.iter().filter(|one| guard.auth.has_credentials(&one.id, one.api_key.as_deref()));
        set_up.map(|provider| provider.id.clone()).collect()
    }
}

fn refresh(
    agent_dir: &Path,
    env: &EnvSnapshot,
    fetch: Arc<dyn HttpFetch>,
    only: Option<&str>,
    signal: CancelToken,
) -> Result<Value, String> {
    let set_up = CliModelRuntime::open_with_env(agent_dir, env.clone())?.set_up_providers();
    let wanted = |id: &&str| *id != ACCOUNT_LIST && only.is_none_or(|only| only == *id);
    let registry = PiModelsRegistry::new();
    for id in builtin_provider_ids().into_iter().filter(wanted).filter(|id| set_up.iter().any(|one| one == id)) {
        let options = PiRemoteCatalogOptions { fetch: Some(Arc::clone(&fetch)), ..PiRemoteCatalogOptions::default() };
        registry.set_provider(Arc::new(catalog(id, options)));
    }
    let result = registry.refresh(&NativeRefresh {
        provider_ids: None,
        force: false,
        allow_network: true,
        auth_context: &AuthContext::default(),
        credentials: &SetUp(set_up),
        store: &ModelsStore { file: agent_dir.join(FILE) },
        signal,
    });
    let errors = result.errors.iter().map(|(id, error)| (id.clone(), Value::from(error.message())));
    Ok(json!({ "aborted": result.aborted, "errors": Value::Object(errors.collect()) }))
}

/// `aiden catalog refresh`: fetches the lists of the providers that are set up, unless pi.dev was
/// asked less than four hours ago. A list that fails is named in `errors` and stays as it was.
///
/// # Errors
/// `models.json` cannot be read.
pub async fn refresh_model_lists(
    agent_dir: &Path,
    env: &EnvSnapshot,
    fetch: Arc<dyn HttpFetch>,
) -> Result<Value, String> {
    let (agent_dir, env) = (agent_dir.to_owned(), env.clone());
    let refreshed = tokio::task::spawn_blocking(move || refresh(&agent_dir, &env, fetch, None, CancelToken::new()));
    refreshed.await.map_err(|error| error.to_string())?
}

/// Fetches the list of the provider that a person just signed in to. Returns what to tell them when
/// that failed; they are signed in all the same.
pub(crate) fn refresh_after_sign_in(
    agent_dir: &Path,
    env: &EnvSnapshot,
    fetch: Arc<dyn HttpFetch>,
    provider_id: &str,
) -> Option<String> {
    let (controller, signal) = CancelToken::controller();
    let (done, refreshed) = channel();
    let (agent_dir, env, id) = (agent_dir.to_owned(), env.clone(), provider_id.to_owned());
    std::thread::spawn(move || drop(done.send(refresh(&agent_dir, &env, fetch, Some(&id), signal))));
    let answer = refreshed.recv_timeout(AFTER_SIGN_IN);
    controller.abort();
    let without_errors = |result: Value| result.get("errors").and_then(Value::as_object).is_some_and(Object::is_empty);
    let refreshed = answer.is_ok_and(|result| result.is_ok_and(without_errors));
    (!refreshed).then(|| "Credentials were saved; the inference catalog could not refresh.".to_owned())
}
