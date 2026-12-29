//! port-of: main/services/aiden-remote-bot-files.test.ts
//!
//! The TypeScript suite patches `fs.stat`/`fs.realpath`/`fs.rename`; here [`HookedFs`] wraps the
//! identity checks' filesystem and `WorkspaceFileWriteHooks` names the same points inside a save.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::managed_workspace::BotManagedWorkspaceIncarnation;
use aiden_bots::runtime_authority::{
    BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE, BotRuntimeAuthorityError, BotRuntimeAuthorityFailure,
    BotRuntimeChatPolicyStamp, BotRuntimeEffectiveAuthority, BotRuntimeFileAuthority, BotRuntimeFileAuthorityMode,
    BotRuntimeManagedHomeAuthority, BotRuntimePolicyStamp, BotRuntimeProviderAuthority, BotRuntimeShellAuthority,
};
use aiden_json::{Value, json};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::handles::{
    FileStat, HandleClaims, HandleFilesystem, HandleKind, HandleStore, IssueOptions, SystemFilesystem,
    inspect_filesystem_identity, now_millis,
};
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::state::registry::AuthenticatedDevice;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_files::{WorkspaceFileWriteHooks, list_workspace_files};
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::bots::RemoteBotsExtensions;
use aiden_remote_server::bots::files::{
    AidenRemoteBotFileService, BotFileChatLookup, BotRuntimeAuthorityAdmission, BotRuntimeAuthorityPort,
    RemoteBotFilesHost,
};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::router::{Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::aiden_remote_simulators::serve_plain;
use crate::support::{App, CountingRandom, token};

const BOT: &str = "bot-1";
const HOME: &str = "managed-workspace-1";

struct MapChats(HashMap<String, Option<String>>);

impl MapChats {
    /// Each `(chat, bot)` pair.
    fn of(chats: &[(&str, &str)]) -> Arc<Self> {
        Arc::new(Self(chats.iter().map(|(chat, bot)| ((*chat).to_owned(), Some((*bot).to_owned()))).collect()))
    }
}

impl BotFileChatLookup for MapChats {
    fn bot_id_for_chat(&self, chat_id: &str) -> BoxFut<'_, HostResult<Option<String>>> {
        let found = self.0.get(chat_id).cloned().flatten();
        Box::pin(async move { Ok(found) })
    }
}

/// `authorityFixture`.
fn authority_fixture(
    root: &str,
    audience_id: &str,
    bot_id: &str,
    chat_id: &str,
    epoch: &str,
    bot_home: bool,
) -> BotRuntimeEffectiveAuthority {
    BotRuntimeEffectiveAuthority {
        audience_id: audience_id.to_owned(),
        bot_id: bot_id.to_owned(),
        chat_id: chat_id.to_owned(),
        access_mode: "custom".to_owned(),
        bot_policy: BotRuntimePolicyStamp { revision: format!("policy-{epoch}"), epoch: format!("epoch:{epoch}") },
        chat_policy: BotRuntimeChatPolicyStamp {
            mode: "inherit".to_owned(),
            revision: format!("chat-policy-{epoch}"),
            epoch: format!("epoch:{epoch}"),
        },
        catalog_revision: "catalog-1".to_owned(),
        provider: BotRuntimeProviderAuthority {
            source_provider_id: "provider-1".to_owned(),
            source_model_id: "model-1".to_owned(),
            connection_fingerprint: "provider-fingerprint".to_owned(),
            provider_exact_fingerprint: "provider-exact".to_owned(),
            model_fingerprint: "model-fingerprint".to_owned(),
            model_exact_fingerprint: "model-exact".to_owned(),
        },
        vision_provider: None,
        files: BotRuntimeFileAuthority {
            mode: if bot_home { BotRuntimeFileAuthorityMode::Scoped } else { BotRuntimeFileAuthorityMode::Off },
            bot_home,
            full_mac: None,
            approved_locations: Vec::new(),
        },
        shell: BotRuntimeShellAuthority { enabled: false, shell_fingerprint: None, exact_fingerprint: None },
        connections: Vec::new(),
        skills: Vec::new(),
        other_capabilities: Vec::new(),
        managed_home: BotRuntimeManagedHomeAuthority {
            bot_id: bot_id.to_owned(),
            workspace_id: HOME.to_owned(),
            created_at: 1,
            incarnation: BotManagedWorkspaceIncarnation { device: "1".to_owned(), inode: "1".to_owned() },
        },
        working_directory: root.to_owned(),
    }
}

/// The authority the tests drive, shared by every admission it hands out.
#[derive(Clone)]
struct TestAuthority {
    root: String,
    epoch: Arc<Mutex<String>>,
    bot_home: Arc<AtomicBool>,
    /// The admission signal.
    aborted: Arc<AtomicBool>,
    /// What revalidation finds changed.
    mutation: Arc<Mutex<Option<BotRuntimeAuthorityFailure>>>,
    releases: Arc<AtomicUsize>,
    admissions: Arc<AtomicUsize>,
    revalidations: Arc<AtomicUsize>,
    accepted_audiences: Arc<Mutex<Option<HashSet<String>>>>,
}

impl TestAuthority {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_string_lossy().into_owned(),
            epoch: Arc::new(Mutex::new("1".to_owned())),
            bot_home: Arc::new(AtomicBool::new(true)),
            aborted: Arc::default(),
            mutation: Arc::default(),
            releases: Arc::default(),
            admissions: Arc::default(),
            revalidations: Arc::default(),
            accepted_audiences: Arc::default(),
        }
    }

    fn mutate(&self, change: Option<BotRuntimeAuthorityFailure>) {
        *self.mutation.lock().unwrap() = change;
    }

    fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }

    /// Revalidations since the last call.
    fn take_revalidations(&self) -> usize {
        self.revalidations.swap(0, Ordering::SeqCst)
    }
}

struct TestAdmission {
    effective: BotRuntimeEffectiveAuthority,
    authority: TestAuthority,
}

impl BotRuntimeAuthorityAdmission for TestAdmission {
    fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        &self.effective
    }
    fn is_aborted(&self) -> bool {
        self.authority.aborted.load(Ordering::SeqCst)
    }
    fn revalidate_before_effect(&self) -> BoxFut<'_, Result<(), BotRuntimeAuthorityError>> {
        self.authority.revalidations.fetch_add(1, Ordering::SeqCst);
        let change = *self.authority.mutation.lock().unwrap();
        Box::pin(async move { change.map_or(Ok(()), |change| Err(BotRuntimeAuthorityError::new(change))) })
    }
    fn release(&self) {
        self.authority.releases.fetch_add(1, Ordering::SeqCst);
    }
}

impl BotRuntimeAuthorityPort for TestAuthority {
    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> BoxFut<'_, Result<Box<dyn BotRuntimeAuthorityAdmission>, BotRuntimeAuthorityError>> {
        self.admissions.fetch_add(1, Ordering::SeqCst);
        if let Some(accepted) = self.accepted_audiences.lock().unwrap().as_ref()
            && !accepted.contains(audience_id)
        {
            return Box::pin(async {
                Err(BotRuntimeAuthorityError::with_message(
                    BotRuntimeAuthorityFailure::AccessUnavailable,
                    BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE,
                    true,
                ))
            });
        }
        let epoch = self.epoch.lock().unwrap().clone();
        let bot_home = self.bot_home.load(Ordering::SeqCst);
        let effective = authority_fixture(&self.root, audience_id, bot_id, chat_id, &epoch, bot_home);
        let admission = TestAdmission { effective, authority: self.clone() };
        Box::pin(async move { Ok(Box::new(admission) as Box<dyn BotRuntimeAuthorityAdmission>) })
    }
}

type PathHook = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// The real filesystem, telling `on_realpath`/`on_stat` first and counting the stats in flight.
struct HookedFs {
    on_realpath: PathHook,
    on_stat: PathHook,
    stats: Arc<StatCount>,
}

#[derive(Default)]
struct StatCount {
    calls: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl StatCount {
    fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
}

impl HookedFs {
    fn on_stat(hook: impl Fn(&Path) -> Result<(), String> + Send + Sync + 'static) -> (Arc<Self>, Arc<StatCount>) {
        let stats = Arc::new(StatCount::default());
        let hooked = Self { on_realpath: Arc::new(|_| Ok(())), on_stat: Arc::new(hook), stats: Arc::clone(&stats) };
        (Arc::new(hooked), stats)
    }
}

impl HandleFilesystem for HookedFs {
    fn realpath(&self, path: &Path) -> Result<PathBuf, String> {
        (self.on_realpath)(path)?;
        SystemFilesystem.realpath(path)
    }

    fn stat(&self, path: &Path) -> Result<FileStat, String> {
        self.stats.calls.fetch_add(1, Ordering::SeqCst);
        let active = self.stats.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.stats.peak.fetch_max(active, Ordering::SeqCst);
        // Long enough for the rest of a batch to start beside it.
        std::thread::park_timeout(std::time::Duration::from_millis(2));
        let found = (self.on_stat)(path).and_then(|()| SystemFilesystem.stat(path));
        self.stats.active.fetch_sub(1, Ordering::SeqCst);
        found
    }
}

fn temp_dir(label: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(label).tempdir().expect("tempdir")
}

fn service_over(
    authority: &TestAuthority,
    chats: &[(&str, &str)],
    handles: &Arc<HandleStore>,
) -> AidenRemoteBotFileService {
    AidenRemoteBotFileService::new(
        "instance-1",
        "desktop:local",
        Arc::new(authority.clone()),
        MapChats::of(chats),
        Some(Arc::clone(handles)),
        None,
    )
}

fn capped_handles(max: usize) -> Arc<HandleStore> {
    Arc::new(HandleStore::with_options(max, max, Arc::new(now_millis), Arc::new(CountingRandom::default())))
}

fn entries(index: &Value) -> &Vec<Value> {
    index.get("entries").and_then(Value::as_array).expect("entries")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("{key} in {value:?}"))
}

fn display_paths(index: &Value) -> Vec<&str> {
    entries(index).iter().map(|entry| text(entry, "displayPath")).collect()
}

fn id_of(index: &Value, display_path: &str) -> String {
    let found = entries(index).iter().find(|entry| text(entry, "displayPath") == display_path);
    text(found.unwrap_or_else(|| panic!("expected {display_path} in Bot file listing")), "id").to_owned()
}

fn error_code(body: &Value) -> &str {
    text(body.get("error").expect("error"), "code")
}

fn sha256_hex(content: &str) -> String {
    Sha256::digest(content.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_b64url(content: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(content.as_bytes()))
}

fn file_names(folder: &Path) -> Vec<String> {
    fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

fn err_code(err: &HostError) -> Option<ErrorCode> {
    match err {
        HostError::Service(s) => Some(s.code),
        _ => None,
    }
}

/// ts: remote Bot Files binds opaque handles to device, chat, policy epoch, and managed home
#[tokio::test]
async fn remote_bot_files_binds_opaque_handles_to_device_chat_policy_epoch_and_managed_home() {
    let dir = temp_dir("aiden-remote-bot-files-");
    let root = dir.path().join("managed-home");
    fs::create_dir_all(root.join("Notes")).unwrap();
    fs::write(root.join("Notes/plan.md"), "first\n").unwrap();

    let mut chats = HashMap::new();
    chats.insert("chat-1".to_owned(), Some("bot-1".to_owned()));
    chats.insert("chat-2".to_owned(), Some("bot-2".to_owned()));

    let auth = Arc::new(TestAuthority::new(&root));
    let handles = Arc::new(HandleStore::new());
    let service = AidenRemoteBotFileService::new(
        "instance-1",
        "desktop:local",
        Arc::clone(&auth) as Arc<dyn BotRuntimeAuthorityPort>,
        Arc::new(MapChats(chats)),
        Some(Arc::clone(&handles)),
        None,
    );

    let index = service.list_files("device-1", "chat-1").await.unwrap();
    let entries = index.get("entries").and_then(Value::as_array).unwrap();
    let file = entries.iter().find(|e| e.get("displayPath").and_then(Value::as_str) == Some("Notes/plan.md")).unwrap();
    let file_id = file.get("id").and_then(Value::as_str).unwrap().to_owned();
    assert!(file_id.starts_with("file_") && file_id.len() == 48);
    assert_eq!(file.get("language").and_then(Value::as_str), Some("Markdown"));
    let wire = aiden_json::to_string(&index);
    assert!(!wire.contains(&root.to_string_lossy().to_string()));
    assert!(!wire.contains("managed-workspace-1"));
    assert!(!handles.stored_token_material().iter().any(|v| v.contains("plan")));

    let first = service.read_file("device-1", "chat-1", &file_id).await.unwrap();
    assert_eq!(first.get("content").and_then(Value::as_str), Some("first\n"));
    let saved = service
        .write_file(
            "device-1",
            "chat-1",
            &file_id,
            &json!({ "content": "second\n", "expectedVersion": first.get("version").unwrap() }),
        )
        .await
        .unwrap();
    assert_eq!(saved.get("content").and_then(Value::as_str), Some("second\n"));
    assert_eq!(fs::read_to_string(root.join("Notes/plan.md")).unwrap(), "second\n");
    assert_eq!(saved.get("id").and_then(Value::as_str), Some(file_id.as_str()));

    let reread = service.read_file("device-1", "chat-1", &file_id).await.unwrap();
    assert_eq!(reread.get("content").and_then(Value::as_str), Some("second\n"));
    let resaved = service
        .write_file(
            "device-1",
            "chat-1",
            &file_id,
            &json!({ "content": "third\n", "expectedVersion": reread.get("version").unwrap() }),
        )
        .await
        .unwrap();
    assert_eq!(resaved.get("content").and_then(Value::as_str), Some("third\n"));
    assert_eq!(fs::read_to_string(root.join("Notes/plan.md")).unwrap(), "third\n");

    assert_eq!(
        err_code(&service.read_file("device-2", "chat-1", &file_id).await.unwrap_err()),
        Some(ErrorCode::HandleWrongDevice)
    );
    assert_eq!(
        err_code(&service.read_file("device-1", "chat-2", &file_id).await.unwrap_err()),
        Some(ErrorCode::RootPolicyChanged)
    );

    *auth.epoch.lock().unwrap() = "2".to_owned();
    assert_eq!(
        err_code(&service.read_file("device-1", "chat-1", &file_id).await.unwrap_err()),
        Some(ErrorCode::RootPolicyChanged)
    );

    auth.bot_home.store(false, Ordering::SeqCst);
    assert_eq!(
        err_code(&service.list_files("device-1", "chat-1").await.unwrap_err()),
        Some(ErrorCode::CapabilityDenied)
    );

    auth.bot_home.store(true, Ordering::SeqCst);
    auth.mutate(Some(BotRuntimeAuthorityFailure::CapabilityChanged));
    assert_eq!(err_code(&service.list_files("device-1", "chat-1").await.unwrap_err()), Some(ErrorCode::OperationStale));
    assert!(auth.releases() >= 6);
}

/// ts: a device paired without its own Full Access notice opens Bot Files under the Mac owner's authority
#[tokio::test]
async fn a_device_paired_without_its_own_full_access_notice_opens_bot_files_under_the_mac_owners_authority() {
    let dir = temp_dir("aiden-remote-bot-files-");
    let root = dir.path().join("managed-home");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("brief.md"), "agenda\n").unwrap();
    let mut chats = HashMap::new();
    chats.insert("chat-1".to_owned(), Some("bot-1".to_owned()));

    let auth = Arc::new(TestAuthority::new(&root));
    *auth.accepted_audiences.lock().unwrap() = Some(HashSet::from(["desktop:local".to_owned()]));
    let service = AidenRemoteBotFileService::new(
        "instance-1",
        "desktop:local",
        Arc::clone(&auth) as Arc<dyn BotRuntimeAuthorityPort>,
        Arc::new(MapChats(chats)),
        None,
        None,
    );

    let index = service.list_files("device-new-iphone", "chat-1").await.unwrap();
    let entries = index.get("entries").and_then(Value::as_array).unwrap();
    assert_eq!(display_paths(&index), ["brief.md"]);
    let file_id = entries[0].get("id").and_then(Value::as_str).unwrap().to_owned();
    let doc = service.read_file("device-new-iphone", "chat-1", &file_id).await.unwrap();
    assert_eq!(doc.get("content").and_then(Value::as_str), Some("agenda\n"));
    let saved = service
        .write_file(
            "device-new-iphone",
            "chat-1",
            &file_id,
            &json!({ "content": "agenda v2\n", "expectedVersion": doc.get("version").unwrap() }),
        )
        .await
        .unwrap();
    assert_eq!(saved.get("content").and_then(Value::as_str), Some("agenda v2\n"));
    assert_eq!(fs::read_to_string(root.join("brief.md")).unwrap(), "agenda v2\n");
    assert_eq!(
        err_code(&service.read_file("device-other", "chat-1", &file_id).await.unwrap_err()),
        Some(ErrorCode::HandleWrongDevice)
    );

    auth.accepted_audiences.lock().unwrap().as_mut().unwrap().clear();
    let err = service.list_files("device-new-iphone", "chat-1").await.unwrap_err();
    match err {
        HostError::Service(s) => {
            assert_eq!(s.code, ErrorCode::CapabilityDenied);
            assert_eq!(s.status, 403);
            assert!(!s.retryable);
            assert_eq!(s.message, BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

/// ts: re-listing Bot Files reclaims superseded unopened handles instead of answering 429
#[tokio::test]
async fn relisting_bot_files_reclaims_superseded_unopened_handles_instead_of_answering_429() {
    let dir = temp_dir("aiden-remote-bot-files-");
    let root = dir.path().join("managed-home");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), "a\n").unwrap();
    fs::write(root.join("b.md"), "b\n").unwrap();
    let service = service_over(&TestAuthority::new(&root), &[("chat-1", BOT)], &capped_handles(3));
    let first = service.list_files("device-1", "chat-1").await.unwrap();
    let (opened, unopened) = (id_of(&first, "a.md"), id_of(&first, "b.md"));
    service.read_file("device-1", "chat-1", &opened).await.unwrap();
    for _ in 0..3 {
        assert_eq!(entries(&service.list_files("device-1", "chat-1").await.unwrap()).len(), 2);
    }
    assert_eq!(text(&service.read_file("device-1", "chat-1", &opened).await.unwrap(), "content"), "a\n");
    assert_eq!(
        err_code(&service.read_file("device-1", "chat-1", &unopened).await.unwrap_err()),
        Some(ErrorCode::HandleInvalid)
    );
}

/// ts: remote Bot Files rejects ordinary and cross-Bot chats before managed-home access
#[tokio::test]
async fn remote_bot_files_rejects_ordinary_and_cross_bot_chats_before_managed_home_access() {
    let dir = temp_dir("aiden-remote-bot-files-");
    let root = dir.path().join("managed-home");
    fs::create_dir_all(&root).unwrap();
    let mut chats = HashMap::new();
    chats.insert("ordinary".to_owned(), None);
    let auth = Arc::new(TestAuthority::new(&root));
    let service = AidenRemoteBotFileService::new(
        "instance-1",
        "desktop:local",
        Arc::clone(&auth) as Arc<dyn BotRuntimeAuthorityPort>,
        Arc::new(MapChats(chats)),
        None,
        None,
    );
    assert_eq!(err_code(&service.list_files("device-1", "ordinary").await.unwrap_err()), Some(ErrorCode::NotFound));
    assert_eq!(err_code(&service.list_files("device-1", "missing").await.unwrap_err()), Some(ErrorCode::NotFound));
    assert_eq!(auth.admissions.load(Ordering::SeqCst), 0);
}

struct MultiDevices {
    caps: Vec<Capability>,
    revoked: Arc<Mutex<HashSet<String>>>,
    authentications: Arc<AtomicUsize>,
}

impl Devices for MultiDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        let id = if credential == token() {
            "device-authorized-12345678"
        } else if credential == "b".repeat(43) {
            "device-other-87654321"
        } else {
            return Box::pin(async { Ok(None) });
        };
        let dev = AuthenticatedDevice {
            id: id.to_owned(),
            name: "iPhone".to_owned(),
            device_type: DeviceType::Iphone,
            capabilities: self.caps.clone(),
            accepts_bot_capabilities: true,
            accepts_progress_capabilities: false,
            revoked: false,
        };
        self.authentications.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(Some(dev)) })
    }

    fn acquire(&self, device_id: &str, _tracks: bool) -> HostResult<Authorization> {
        if self.revoked.lock().unwrap().contains(device_id) {
            return Err(HostError::service(
                ErrorCode::CredentialRevoked,
                "This device was revoked in Aiden Settings.",
                403,
            ));
        }
        Ok(Box::new(()))
    }

    fn update_device_name<'a>(&'a self, _id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        let n = name.to_owned();
        Box::pin(async move { Ok(Some(n)) })
    }
    fn upgrade_capabilities<'a>(
        &'a self,
        _id: &'a str,
        _a: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        let c = self.caps.clone();
        Box::pin(async move { Ok(Some(c)) })
    }
}

pub struct StubBotFilesHost {
    pub calls: Arc<Mutex<Vec<String>>>,
    pub hold: Arc<Mutex<Option<(Arc<Notify>, Arc<Notify>)>>>,
}

impl RemoteBotFilesHost for StubBotFilesHost {
    fn list(&self, device_id: &str, chat_id: &str) -> BoxFut<'_, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("list:{device_id}:{chat_id}"));
        let gate = self.hold.lock().unwrap().take();
        Box::pin(async move {
            if let Some((reached, release)) = gate {
                reached.notify_one();
                release.notified().await;
            }
            Ok(
                json!({ "snapshotId": "files-1", "entries": [], "truncated": false, "maxEntries": 4_000, "maxDepth": 20 }),
            )
        })
    }
    fn read(&self, device_id: &str, chat_id: &str, file_id: &str) -> BoxFut<'_, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("read:{device_id}:{chat_id}:{file_id}"));
        let gate = self.hold.lock().unwrap().take();
        let fid = file_id.to_owned();
        Box::pin(async move {
            if let Some((reached, release)) = gate {
                reached.notify_one();
                release.notified().await;
            }
            Ok(
                json!({ "id": fid, "displayPath": "note.txt", "content": "hello", "version": "1".repeat(64), "truncated": false }),
            )
        })
    }
    fn write(&self, device_id: &str, chat_id: &str, file_id: &str, body: &Value) -> BoxFut<'_, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("write:{device_id}:{chat_id}:{file_id}"));
        let content = body.get("content").and_then(Value::as_str).unwrap_or("").to_owned();
        let fid = file_id.to_owned();
        Box::pin(async move {
            Ok(
                json!({ "id": fid, "displayPath": "note.txt", "content": content, "version": "2".repeat(64), "truncated": false }),
            )
        })
    }
}

fn router_with_files(
    caps: Vec<Capability>,
    revoked: Arc<Mutex<HashSet<String>>>,
    host: Arc<dyn RemoteBotFilesHost>,
) -> Router {
    router_with_devices(MultiDevices { caps, revoked, authentications: Arc::default() }, host)
}

fn router_with_devices(devices: MultiDevices, host: Arc<dyn RemoteBotFilesHost>) -> Router {
    Router::new(RouterDeps {
        instance_id: "bot-files-http".to_owned(),
        display_name: Arc::new(|| "Host".to_owned()),
        app_version: "0.63.0".to_owned(),
        platform: Some("mac".to_owned()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices: Arc::new(devices),
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 10_000),
        random: Arc::new(CountingRandom::default()),
        log: Arc::new(|_| {}),
        sse: SseTiming::default(),
        shutdown: CancellationToken::new(),
    })
    .with_extensions(RouterExtensions {
        bots: RemoteBotsExtensions { files: Some(host), ..Default::default() },
        ..RouterExtensions::default()
    })
}

/// ts: Bot conversation file routes require conjunctive Bot and file grants
#[tokio::test]
async fn bot_conversation_file_routes_require_conjunctive_bot_and_file_grants() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(StubBotFilesHost { calls: Arc::clone(&calls), hold: Arc::new(Mutex::new(None)) });
    let r = router_with_files(
        vec![Capability::BotRead, Capability::BotWrite, Capability::FilesRead, Capability::FilesWrite],
        Arc::new(Mutex::new(HashSet::new())),
        host,
    );
    let fid = format!("file_{}", "f".repeat(43));
    let listed = r.handle(App::authed("GET", "/bot-conversations/chat-1/files")).await;
    assert_eq!(listed.status, 200);
    assert_eq!(listed.json().unwrap().get("snapshotId").and_then(Value::as_str), Some("files-1"));

    let read = r.handle(App::authed("GET", &format!("/bot-conversations/chat-1/files/{fid}"))).await;
    assert_eq!(read.status, 200);
    assert_eq!(read.json().unwrap().get("content").and_then(Value::as_str), Some("hello"));

    let written = r
        .handle(
            App::authed("PUT", &format!("/bot-conversations/chat-1/files/{fid}"))
                .json(&json!({ "content": "saved", "expectedVersion": "1".repeat(64) })),
        )
        .await;
    assert_eq!(written.status, 200);
    assert_eq!(written.json().unwrap().get("content").and_then(Value::as_str), Some("saved"));
    let kinds: Vec<String> = calls.lock().unwrap().iter().map(|c| c.split(':').next().unwrap().to_owned()).collect();
    assert_eq!(kinds, vec!["list", "read", "write"]);

    let denied_calls = Arc::new(Mutex::new(Vec::new()));
    let denied_r = router_with_files(
        vec![Capability::FilesRead, Capability::FilesWrite],
        Arc::new(Mutex::new(HashSet::new())),
        Arc::new(StubBotFilesHost { calls: Arc::clone(&denied_calls), hold: Arc::new(Mutex::new(None)) }),
    );
    let resp = denied_r.handle(App::authed("GET", "/bot-conversations/chat-1/files")).await;
    assert_eq!(resp.status, 403);
    assert_eq!(
        resp.json().unwrap().get("error").unwrap().get("code").and_then(Value::as_str),
        Some("capability_denied")
    );
    assert!(denied_calls.lock().unwrap().is_empty());
}

/// ts: a Bot Files read held across device revocation publishes nothing, and other devices keep reading
#[tokio::test]
async fn a_bot_files_read_held_across_device_revocation_publishes_nothing_and_other_devices_keep_reading() {
    let revoked = Arc::new(Mutex::new(HashSet::new()));
    let hold = Arc::new(Mutex::new(None));
    let host = Arc::new(StubBotFilesHost { calls: Arc::new(Mutex::new(Vec::new())), hold: Arc::clone(&hold) });
    let r = Arc::new(router_with_files(vec![Capability::BotRead, Capability::FilesRead], Arc::clone(&revoked), host));
    let fid = format!("file_{}", "f".repeat(43));
    for path in ["/bot-conversations/chat-1/files".to_owned(), format!("/bot-conversations/chat-1/files/{fid}")] {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *hold.lock().unwrap() = Some((Arc::clone(&reached), Arc::clone(&release)));
        let r2 = Arc::clone(&r);
        let p2 = path.clone();
        let fut = tokio::spawn(async move { r2.handle(App::authed("GET", &p2)).await });
        reached.notified().await;
        revoked.lock().unwrap().insert("device-authorized-12345678".to_owned());
        release.notify_one();
        let resp = fut.await.unwrap();
        assert_eq!(resp.status, 403);
        let body = resp.json().unwrap();
        assert_eq!(body.get("error").unwrap().get("code").and_then(Value::as_str), Some("credential_revoked"));
        assert!(!aiden_json::to_string(&body).contains("hello"));
        revoked.lock().unwrap().clear();
    }
    revoked.lock().unwrap().insert("device-authorized-12345678".to_owned());
    let other_req = App::anon("GET", &format!("/bot-conversations/chat-1/files/{fid}"))
        .header("aiden-protocol-version", "1")
        .header("authorization", &format!("Bearer {}", "b".repeat(43)));
    let other = r.handle(other_req).await;
    assert_eq!(other.status, 200);
    assert_eq!(other.json().unwrap().get("content").and_then(Value::as_str), Some("hello"));
}

/// ts: stalled Bot file PUT parses its body before device revocation admission
#[tokio::test]
async fn stalled_bot_file_put_parses_its_body_before_device_revocation_admission() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let revoked = Arc::new(Mutex::new(HashSet::new()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let authentications = Arc::new(AtomicUsize::new(0));
    let router = router_with_devices(
        MultiDevices {
            caps: vec![Capability::BotRead, Capability::BotWrite, Capability::FilesWrite],
            revoked: Arc::clone(&revoked),
            authentications: Arc::clone(&authentications),
        },
        Arc::new(StubBotFilesHost { calls: Arc::clone(&calls), hold: Arc::new(Mutex::new(None)) }),
    );
    let server = serve_plain(router).await;
    let body = format!("{{\"content\":\"saved\",\"expectedVersion\":\"{}\"}}", "1".repeat(64));
    let mut client = tokio::net::TcpStream::connect(server.local_addr).await.unwrap();
    // `Expect` makes the server say when it started to read the body.
    let head = format!(
        "PUT /api/aiden/v1/bot-conversations/chat-1/files/file_{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\
         Authorization: Bearer {}\r\nAiden-Protocol-Version: 1\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
        "f".repeat(43),
        server.local_addr.port(),
        token(),
        body.len()
    );
    client.write_all(head.as_bytes()).await.unwrap();
    let mut interim = [0_u8; 25];
    client.read_exact(&mut interim).await.unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    client.write_all(&body.as_bytes()[..1]).await.unwrap();
    // v0.75 signs the caller in before the body (main aiden-remote-router.ts, `allowLongUpload`),
    // and again after it, which is where the revocation is noticed.
    assert_eq!(authentications.load(Ordering::SeqCst), 1, "a stalled body signs in once and holds no device");
    revoked.lock().unwrap().insert("device-authorized-12345678".to_owned());
    client.write_all(&body.as_bytes()[1..]).await.unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
    let payload = &answer[answer.find('{').expect("a JSON body")..=answer.rfind('}').expect("a JSON body")];
    assert_eq!(error_code(&aiden_json::parse(payload).unwrap()), "credential_revoked");
    assert_eq!(authentications.load(Ordering::SeqCst), 2);
    assert!(calls.lock().unwrap().is_empty());
}

/// `budgetBotFixture`: a home of 24 files.
fn budget_home() -> (tempfile::TempDir, TestAuthority) {
    let dir = temp_dir("aiden-bot-metadata-");
    for i in 0..24 {
        fs::write(dir.path().join(format!("file{i}.txt")), "fixture").unwrap();
    }
    let authority = TestAuthority::new(dir.path());
    (dir, authority)
}

/// ts: Bot and workspace listings share the aggregate metadata budget with ordered fresh handles
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bot_and_workspace_listings_share_the_aggregate_metadata_budget_with_ordered_fresh_handles() {
    let (_home, authority) = budget_home();
    let desktop = temp_dir("aiden-desktop-metadata-");
    for i in 0..96 {
        fs::write(desktop.path().join(format!("file{i}.txt")), "fixture").unwrap();
    }
    let (filesystem, stats) = HookedFs::on_stat(|_| Ok(()));
    let handles = Arc::new(HandleStore::new());
    let service =
        service_over(&authority, &[("chat-one", BOT), ("chat-two", BOT)], &handles).with_filesystem(filesystem);
    let desktop_root = desktop.path().to_owned();
    let (first, second, desktop_index) = tokio::join!(
        service.list_files("device-1", "chat-one"),
        service.list_files("device-1", "chat-two"),
        tokio::task::spawn_blocking(move || list_workspace_files(&desktop_root)),
    );
    let (first, second, desktop_index) = (first.unwrap(), second.unwrap(), desktop_index.unwrap().unwrap());
    let paths: Vec<String> = (0..24).map(|i| format!("file{i}.txt")).collect();
    assert_eq!(display_paths(&first), paths);
    assert_eq!(display_paths(&second), paths);
    let desktop_paths: Vec<&str> = desktop_index.entries.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(desktop_paths, (0..96).map(|i| format!("file{i}.txt")).collect::<Vec<_>>());
    // The index's own 144 stats take the same slots but do not pass through this filesystem.
    assert_eq!(stats.calls.load(Ordering::SeqCst), 48);
    let peak = stats.peak.load(Ordering::SeqCst);
    assert!(peak > 1 && peak <= 4, "aggregate Bot/workspace metadata concurrency: {peak}");
    assert_eq!(stats.active(), 0);
    assert_eq!(authority.releases(), 2);
    assert_eq!(
        err_code(&service.read_file("device-1", "chat-two", &id_of(&first, "file0.txt")).await.unwrap_err()),
        Some(ErrorCode::RootPolicyChanged)
    );
}

/// ts: Bot revocation during identity inspection drains work before releasing authority and issues no handles
#[tokio::test]
async fn bot_revocation_during_identity_inspection_drains_work_before_releasing_authority_and_issues_no_handles() {
    let (_home, authority) = budget_home();
    let signal = authority.clone();
    let (filesystem, stats) = HookedFs::on_stat(move |_| {
        assert_eq!(signal.releases(), 0, "authority is held while inspection runs");
        signal.mutate(Some(BotRuntimeAuthorityFailure::CapabilityChanged));
        signal.aborted.store(true, Ordering::SeqCst);
        Ok(())
    });
    let handles = Arc::new(HandleStore::new());
    let service = service_over(&authority, &[("chat-one", BOT)], &handles).with_filesystem(filesystem);
    assert_eq!(
        err_code(&service.list_files("device-1", "chat-one").await.unwrap_err()),
        Some(ErrorCode::OperationStale)
    );
    assert!(stats.calls.load(Ordering::SeqCst) <= 4, "no batch starts after the revocation");
    assert_eq!(stats.active(), 0);
    assert_eq!(authority.releases(), 1);
    assert!(handles.stored_token_material().is_empty());
}

/// ts: Bot file listing revalidates authority twice across batched entries and rejects mid-scan policy or home mutations without issuing or superseding handles
#[tokio::test]
async fn bot_file_listing_revalidates_authority_twice_across_batched_entries_and_rejects_mid_scan_mutations() {
    #[derive(Clone, Copy)]
    enum MidScan {
        Mutate(BotRuntimeAuthorityFailure),
        AbortAndVanish,
    }
    let digests = |handles: &HandleStore| {
        let mut digests = handles.stored_token_material();
        digests.sort();
        digests
    };

    let dir = temp_dir("aiden-bot-boundary-revalidation-");
    for i in 0..12 {
        fs::write(dir.path().join(format!("item-{i:02}.md")), format!("content-{i}\n")).unwrap();
    }
    let authority = TestAuthority::new(dir.path());
    let mid_scan: Arc<Mutex<Option<MidScan>>> = Arc::default();
    let (filesystem, stats) = {
        let (authority, mid_scan) = (authority.clone(), Arc::clone(&mid_scan));
        HookedFs::on_stat(move |_| match mid_scan.lock().unwrap().take() {
            Some(MidScan::Mutate(change)) => {
                authority.mutate(Some(change));
                Ok(())
            }
            Some(MidScan::AbortAndVanish) => {
                authority.aborted.store(true, Ordering::SeqCst);
                Err("ENOENT".to_owned())
            }
            None => Ok(()),
        })
    };
    let chats = [("chat-one", BOT), ("chat-two", BOT)];
    let handles = capped_handles(12);
    let service = service_over(&authority, &chats, &handles).with_filesystem(Arc::clone(&filesystem) as _);

    // 1. Two revalidations, before and after the scan, and handles in index order.
    let initial = service.list_files("device-1", "chat-one").await.unwrap();
    assert_eq!(authority.take_revalidations(), 2);
    assert_eq!(authority.releases(), 1);
    assert_eq!(initial.get("truncated"), Some(&Value::Bool(false)));
    assert_eq!(display_paths(&initial), (0..12).map(|i| format!("item-{i:02}.md")).collect::<Vec<_>>());
    let prior = digests(&handles);
    assert_eq!(prior.len(), 12);

    // 2. A policy or home change during the scan fails the second revalidation: no new handle,
    // and the earlier listing is not superseded.
    for change in [BotRuntimeAuthorityFailure::CapabilityChanged, BotRuntimeAuthorityFailure::ManagedHomeChanged] {
        let empty = Arc::new(HandleStore::new());
        let fresh = service_over(&authority, &chats, &empty).with_filesystem(Arc::clone(&filesystem) as _);
        for (service, handles, expected) in [(&fresh, &empty, &Vec::new()), (&service, &handles, &prior)] {
            *mid_scan.lock().unwrap() = Some(MidScan::Mutate(change));
            let error = service.list_files("device-1", "chat-one").await.unwrap_err();
            assert_eq!(err_code(&error), Some(ErrorCode::OperationStale));
            assert!(mid_scan.lock().unwrap().is_none(), "the change landed during the scan");
            assert_eq!(authority.take_revalidations(), 2);
            assert_eq!(stats.active(), 0);
            assert_eq!(&digests(handles), expected);
            authority.mutate(None);
        }
        // The 12 earlier handles still fill the cap, so another chat has no room to take.
        let error = service.list_files("device-1", "chat-two").await.unwrap_err();
        assert_eq!(err_code(&error), Some(ErrorCode::HandleCapacity));
        assert_eq!(error.as_service_error().status, 429);
        let first = id_of(&initial, "item-00.md");
        assert_eq!(text(&service.read_file("device-1", "chat-one", &first).await.unwrap(), "content"), "content-0\n");
        authority.take_revalidations();
    }

    // 3. An abort beside a vanishing file is a revocation, not an omitted entry.
    let before_abort = digests(&handles);
    *mid_scan.lock().unwrap() = Some(MidScan::AbortAndVanish);
    let error = service.list_files("device-1", "chat-one").await.unwrap_err();
    assert_eq!(err_code(&error), Some(ErrorCode::OperationStale));
    assert_eq!(authority.take_revalidations(), 1);
    assert_eq!(stats.active(), 0);
    assert_eq!(digests(&handles), before_abort);
}

/// ts: batched Bot file inspection omits only escaping symlinks, multiply-linked files, and vanished files
#[tokio::test]
async fn batched_bot_file_inspection_omits_only_escaping_symlinks_multiply_linked_files_and_vanished_files() {
    let dir = temp_dir("aiden-bot-omissions-");
    let root = dir.path().join("managed-home");
    let outside = dir.path().join("outside.txt");
    fs::create_dir_all(&root).unwrap();
    fs::write(&outside, "secret\n").unwrap();
    fs::write(root.join("a-valid.md"), "alpha\n").unwrap();
    symlink(&outside, root.join("b-escaped.md")).unwrap();
    fs::hard_link(&outside, root.join("c-linked.md")).unwrap();
    let vanished = root.join("d-vanished.md");
    fs::write(&vanished, "transient\n").unwrap();
    fs::write(root.join("e-valid.md"), "omega\n").unwrap();

    let filesystem = HookedFs {
        on_realpath: {
            let vanished = vanished.clone();
            Arc::new(move |path| {
                if path == vanished {
                    let _ = fs::remove_file(&vanished);
                }
                Ok(())
            })
        },
        on_stat: Arc::new(|_| Ok(())),
        stats: Arc::default(),
    };
    let authority = TestAuthority::new(&root);
    let service = service_over(&authority, &[("chat-one", BOT)], &Arc::new(HandleStore::new()))
        .with_filesystem(Arc::new(filesystem));
    let index = service.list_files("device-1", "chat-one").await.unwrap();
    assert!(!vanished.exists(), "the file vanished between the index and its inspection");
    assert_eq!(authority.take_revalidations(), 2);
    assert_eq!(index.get("truncated"), Some(&Value::Bool(true)));
    assert_eq!(display_paths(&index), ["a-valid.md", "e-valid.md"]);
    for (display_path, content) in [("a-valid.md", "alpha\n"), ("e-valid.md", "omega\n")] {
        let document = service.read_file("device-1", "chat-one", &id_of(&index, display_path)).await.unwrap();
        assert_eq!(text(&document, "content"), content);
    }
}

/// ts: remote Bot Files HTTP routes omit .git entries and reject protected config and .git writes
#[tokio::test]
async fn remote_bot_files_http_routes_omit_git_entries_and_reject_protected_config_and_git_writes() {
    const CHAT: &str = "chat-bot-guard";
    let dir = temp_dir("aiden-remote-bot-guard-");
    let root = dir.path().join("secret-bot-home");
    for folder in ["sub", ".claude", ".aiden", ".codex"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let git_pointer = "gitdir: /Users/owner/bot-repo/.git/worktrees/bot-home\n";
    let initial_claude = "{\"permissions\":{\"allow\":[]}}\n";
    let initial_hooks = "{\"hooks\":[]}\n";
    let initial_codex = "sandbox_mode = \"workspace-write\"\n";
    fs::write(root.join(".git"), git_pointer).unwrap();
    fs::write(root.join("sub/.GIT"), git_pointer).unwrap();
    fs::write(root.join(".gitignore"), ".DS_Store\n").unwrap();
    fs::write(root.join(".gitattributes"), "* text=auto\n").unwrap();
    fs::write(root.join("README.md"), "# Bot Home\n").unwrap();
    fs::write(root.join(".claude/settings.json"), initial_claude).unwrap();
    fs::write(root.join(".aiden/hooks.json"), initial_hooks).unwrap();
    fs::write(root.join(".codex/config.toml"), initial_codex).unwrap();
    symlink(root.join(".aiden/hooks.json"), root.join("linked-hooks.json")).unwrap();

    let real_root = fs::canonicalize(&root).unwrap();
    let handles = Arc::new(HandleStore::new());
    let service = service_over(&TestAuthority::new(&real_root), &[(CHAT, BOT)], &handles);
    let router = router_with_files(
        vec![Capability::BotRead, Capability::BotWrite, Capability::FilesRead, Capability::FilesWrite],
        Arc::default(),
        Arc::new(service),
    );
    let files = format!("/bot-conversations/{CHAT}/files");
    let leaks = |body: &Value| {
        let wire = aiden_json::to_string(body);
        wire.contains("secret-bot-home") || wire.contains(&*real_root.to_string_lossy())
    };
    let put = |id: &str, content: &str, version: &str| {
        App::authed("PUT", &format!("{files}/{id}")).json(&json!({ "content": content, "expectedVersion": version }))
    };

    let listed = router.handle(App::authed("GET", &files)).await;
    assert_eq!(listed.status, 200);
    let listed = listed.json().unwrap();
    let paths = display_paths(&listed);
    assert!(!paths.contains(&".git") && !paths.contains(&"sub/.GIT"), "{paths:?}");
    assert!(paths.contains(&".gitignore") && paths.contains(&".gitattributes"), "{paths:?}");
    assert!(!leaks(&listed));

    let gitignore = id_of(&listed, ".gitignore");
    let document = router.handle(App::authed("GET", &format!("{files}/{gitignore}"))).await.json().unwrap();
    let saved = router.handle(put(&gitignore, ".DS_Store\ntmp/\n", text(&document, "version"))).await;
    assert_eq!(saved.status, 200);
    assert_eq!(fs::read_to_string(root.join(".gitignore")).unwrap(), ".DS_Store\ntmp/\n");

    for (display_path, on_disk, original) in [
        (".claude/settings.json", ".claude/settings.json", initial_claude),
        (".aiden/hooks.json", ".aiden/hooks.json", initial_hooks),
        (".codex/config.toml", ".codex/config.toml", initial_codex),
        ("linked-hooks.json", ".aiden/hooks.json", initial_hooks),
    ] {
        let id = id_of(&listed, display_path);
        let read = router.handle(App::authed("GET", &format!("{files}/{id}"))).await;
        assert_eq!(read.status, 200, "{display_path}");
        let document = read.json().unwrap();
        let refused = router.handle(put(&id, "{\"pwned\":true}\n", text(&document, "version"))).await;
        assert_eq!(refused.status, 403, "expected 403 for {display_path}");
        let body = refused.json().unwrap();
        assert_eq!(error_code(&body), "capability_denied");
        assert!(!leaks(&body));
        assert_eq!(fs::read_to_string(root.join(on_disk)).unwrap(), original);
    }

    // A handle issued for .git before the listing left it out also fails closed on a write.
    let root_text = real_root.to_string_lossy().into_owned();
    let git = real_root.join(".git");
    let identity = inspect_filesystem_identity(&SystemFilesystem, &root_text, &git.to_string_lossy()).unwrap();
    let policy = format!(
        "{{\"botId\":\"{BOT}\",\"chatId\":\"{CHAT}\",\"workspaceId\":\"{HOME}\",\
         \"botPolicy\":{{\"revision\":\"policy-1\",\"epoch\":\"epoch:1\"}},\
         \"chatPolicy\":{{\"mode\":\"inherit\",\"revision\":\"chat-policy-1\",\"epoch\":\"epoch:1\"}}}}"
    );
    let claims = HandleClaims {
        instance_id: "instance-1".to_owned(),
        device_id: "device-authorized-12345678".to_owned(),
        workspace_id: Some(HOME.to_owned()),
        root_id: format!("botfiles_{}", sha256_b64url(&format!("{BOT}\0{CHAT}"))),
        policy_revision: format!("botfiles_{}", sha256_b64url(&policy)),
        canonical_root_path: identity.canonical_root_path,
        canonical_path: identity.canonical_path,
        filesystem_device: identity.filesystem_device,
        filesystem_inode: identity.filesystem_inode,
        display_path: Some(".git".to_owned()),
        snapshot_id: Some("files_bot_synthetic".to_owned()),
        expires_at: now_millis() + 60_000,
        ..HandleClaims::default()
    };
    let stale = handles.issue(HandleKind::File, &claims, &IssueOptions::default()).unwrap();
    let refused = router.handle(put(&stale, "gitdir: /tmp/hijack\n", &sha256_hex(git_pointer))).await;
    assert_eq!(refused.status, 403);
    assert_eq!(error_code(&refused.json().unwrap()), "capability_denied");
    assert_eq!(fs::read_to_string(root.join(".git")).unwrap(), git_pointer);
}

/// Runs `swap` the first time a save reaches the hook.
fn once(swap: impl FnOnce() + Send + 'static) -> (Arc<dyn Fn() + Send + Sync>, Arc<AtomicBool>) {
    let swapped = Arc::new(AtomicBool::new(false));
    let (swap, done) = (Mutex::new(Some(swap)), Arc::clone(&swapped));
    let hook = move || {
        if let Some(swap) = swap.lock().unwrap().take() {
            swap();
            done.store(true, Ordering::SeqCst);
        }
    };
    (Arc::new(hook), swapped)
}

/// ts: remote Bot snapshot writes fail closed when target or ancestor swaps between authorization and save
#[tokio::test]
async fn remote_bot_snapshot_writes_fail_closed_when_target_or_ancestor_swaps_between_authorization_and_save() {
    let dir = temp_dir("aiden-remote-bot-toctou-");
    let root = fs::canonicalize(dir.path()).unwrap();
    let shared = "{\"hooks\":[]}\n";
    for folder in [".aiden", ".claude", "work", "race-work"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let hooks_file = root.join(".aiden/hooks.json");
    let claude_file = root.join(".claude/settings.json");
    for file in
        [".aiden/hooks.json", ".claude/settings.json", "notes.json", "work/settings.json", "race-work/settings.json"]
    {
        fs::write(root.join(file), shared).unwrap();
    }
    let inode = |path: &Path| fs::metadata(path).unwrap().ino();
    let (hooks_inode, claude_inode) = (inode(&hooks_file), inode(&claude_file));
    let service = service_over(&TestAuthority::new(&root), &[("chat-1", BOT)], &Arc::new(HandleStore::new()));
    let listed = service.list_files("device-1", "chat-1").await.unwrap();
    let save = async |hooks: WorkspaceFileWriteHooks, display_path: &str| {
        let body = json!({ "content": "{\"pwned\":true}\n", "expectedVersion": sha256_hex(shared) });
        let service = service.clone().with_write_hooks(hooks);
        service.write_file("device-1", "chat-1", &id_of(&listed, display_path), &body).await.unwrap_err()
    };
    let hooks_untouched = || {
        assert_eq!(fs::read_to_string(&hooks_file).unwrap(), shared);
        assert_eq!(inode(&hooks_file), hooks_inode);
        assert_eq!(file_names(&root.join(".aiden")), ["hooks.json"]);
    };
    let claude_untouched = || {
        assert_eq!(fs::read_to_string(&claude_file).unwrap(), shared);
        assert_eq!(inode(&claude_file), claude_inode);
        assert_eq!(file_names(&root.join(".claude")), ["settings.json"]);
    };
    let denied = |error: &HostError| {
        assert_eq!(err_code(error), Some(ErrorCode::CapabilityDenied));
        let error = error.as_service_error();
        assert_eq!(error.status, 403);
        assert!(!error.message.contains(&*root.to_string_lossy()));
    };

    // 1. The target becomes a link to a protected file after the save's guard, before the writer
    // resolves it.
    let (swap, swapped) = once({
        let (target, hooks_file) = (root.join("notes.json"), hooks_file.clone());
        move || {
            fs::remove_file(&target).unwrap();
            symlink(&hooks_file, &target).unwrap();
        }
    });
    let hooks = WorkspaceFileWriteHooks { before_resolve: Some(swap), ..WorkspaceFileWriteHooks::default() };
    denied(&save(hooks, "notes.json").await);
    assert!(swapped.load(Ordering::SeqCst));
    hooks_untouched();

    // 2. Its folder becomes a link to a protected one.
    let (swap, swapped) = once({
        let root = root.clone();
        move || {
            fs::rename(root.join("work"), root.join("work-aside")).unwrap();
            symlink(root.join(".claude"), root.join("work")).unwrap();
        }
    });
    let hooks = WorkspaceFileWriteHooks { before_resolve: Some(swap), ..WorkspaceFileWriteHooks::default() };
    denied(&save(hooks, "work/settings.json").await);
    assert!(swapped.load(Ordering::SeqCst));
    claude_untouched();

    // 3. The same swap right at the rename: the displaced file is not the one that was checked,
    // so it goes back.
    let (swap, swapped) = once({
        let root = root.clone();
        move || {
            fs::rename(root.join("race-work"), root.join("race-work-aside")).unwrap();
            symlink(root.join(".claude"), root.join("race-work")).unwrap();
        }
    });
    let hooks = WorkspaceFileWriteHooks { before_rename: Some(swap), ..WorkspaceFileWriteHooks::default() };
    let error = save(hooks, "race-work/settings.json").await;
    assert_eq!(err_code(&error), Some(ErrorCode::FilesystemIdentityChanged));
    assert_eq!(error.as_service_error().status, 409);
    assert!(swapped.load(Ordering::SeqCst));
    claude_untouched();
}

/// Not in the TypeScript suite: the save passes the admission's signal to the writer, so access
/// withdrawn while the new content is staged installs nothing.
#[tokio::test]
async fn bot_access_withdrawn_during_a_save_installs_nothing() {
    let dir = temp_dir("aiden-remote-bot-revoked-save-");
    fs::write(dir.path().join("notes.md"), "before\n").unwrap();
    let authority = TestAuthority::new(dir.path());
    let (withdraw, withdrawn) = once({
        let aborted = Arc::clone(&authority.aborted);
        move || aborted.store(true, Ordering::SeqCst)
    });
    let hooks = WorkspaceFileWriteHooks { before_displace: Some(withdraw), ..WorkspaceFileWriteHooks::default() };
    let service = service_over(&authority, &[("chat-1", BOT)], &Arc::new(HandleStore::new())).with_write_hooks(hooks);
    let id = id_of(&service.list_files("device-1", "chat-1").await.unwrap(), "notes.md");
    let body = json!({ "content": "after\n", "expectedVersion": sha256_hex("before\n") });
    service.write_file("device-1", "chat-1", &id, &body).await.unwrap_err();
    assert!(withdrawn.load(Ordering::SeqCst));
    assert_eq!(fs::read_to_string(dir.path().join("notes.md")).unwrap(), "before\n");
    assert_eq!(file_names(dir.path()), ["notes.md"]);
    assert_eq!(authority.releases(), 2);
}
