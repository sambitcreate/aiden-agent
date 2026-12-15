//! Port of `main/services/aiden-remote-bot-files.ts`: opaque-handle confined Bot Files
//! (`GET /bot-conversations/:chatId/files`, `GET/PUT /bot-conversations/:chatId/files/:fileId`).
//!
//! Managed-home paths and Workspace ids stay host-only; callers receive only display paths
//! plus device/chat/policy-bound opaque `file_` handles.

use std::path::Path;
use std::sync::Arc;

use aiden_bots::runtime_authority::{
    BotRuntimeAuthorityAdmission as ResolvedAdmission, BotRuntimeAuthorityError, BotRuntimeAuthorityFailure,
    BotRuntimeAuthorityResolver, BotRuntimeEffectiveAuthority,
};
use aiden_json::{Value, json};
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::files::{
    FILE_HANDLE_TTL_MS, FileScope, assert_remote_may_write_target, is_remote_writable_target, parse_write,
    projected_document, projected_file_entry, projected_file_index, safe_display_path,
};
use aiden_remote_host::handles::{
    HandleClaims, HandleCode, HandleError, HandleFilesystem, HandleKind, HandleResource, HandleStore, IssueOptions,
    ResolveOptions, SystemFilesystem, inspect_filesystem_identity, now_millis, rebind_file_handle_to_saved_file,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_files::{
    FileIdentity, METADATA_CONCURRENCY, MetadataSlot, WorkspaceFileEntry, WorkspaceFileWriteHooks,
    WorkspaceFileWriteOptions, WorkspaceFileWriteTarget, list_workspace_files, map_snapshot_read_error,
    map_snapshot_write_error, read_workspace_file, write_workspace_file_installing,
};
use aiden_remote_proto::ErrorCode;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};

/// Map a [`BotRuntimeAuthorityError`] into the wire [`HostError`].
#[must_use]
pub fn map_authority_error(err: &BotRuntimeAuthorityError) -> HostError {
    match err.classification {
        BotRuntimeAuthorityFailure::BotUnavailable | BotRuntimeAuthorityFailure::ChatUnavailable => {
            HostError::service(ErrorCode::NotFound, "This Bot conversation is no longer available.", 404)
        }
        _ if err.notice_required => HostError::service(ErrorCode::CapabilityDenied, err.message.clone(), 403),
        _ => HostError::Service(
            aiden_remote_host::ServiceError::new(
                ErrorCode::OperationStale,
                "This Bot's file access changed. Refresh the conversation and try again.",
                409,
            )
            .retryable(),
        ),
    }
}

/// Live admission guard returned by [`BotRuntimeAuthorityPort::admit`].
pub trait BotRuntimeAuthorityAdmission: Send + Sync {
    /// Effective authority snapshot.
    fn authority(&self) -> &BotRuntimeEffectiveAuthority;
    /// True if the admission signal has been aborted.
    fn is_aborted(&self) -> bool;
    /// Revalidate before any effect or handle issuance.
    fn revalidate_before_effect(&self) -> BoxFut<'_, Result<(), BotRuntimeAuthorityError>>;
    /// Release the admission guard. Idempotent.
    fn release(&self);
}

/// Port for admitting Bot runtime authority.
pub trait BotRuntimeAuthorityPort: Send + Sync {
    /// Admit Bot runtime authority for `(audience_id, bot_id, chat_id)`.
    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> BoxFut<'_, Result<Box<dyn BotRuntimeAuthorityAdmission>, BotRuntimeAuthorityError>>;
}

/// The host's own admission.
impl BotRuntimeAuthorityAdmission for ResolvedAdmission {
    fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        &self.authority
    }

    fn is_aborted(&self) -> bool {
        self.signal.aborted()
    }

    fn revalidate_before_effect(&self) -> BoxFut<'_, Result<(), BotRuntimeAuthorityError>> {
        Box::pin(async move { Self::revalidate_before_effect(self) })
    }

    fn release(&self) {
        Self::release(self);
    }
}

/// The host's own resolver. It reads the catalog, policies and managed home from disk, so it runs
/// off the server's async threads.
impl BotRuntimeAuthorityPort for Arc<BotRuntimeAuthorityResolver> {
    fn admit(
        &self,
        audience_id: &str,
        bot_id: &str,
        chat_id: &str,
    ) -> BoxFut<'_, Result<Box<dyn BotRuntimeAuthorityAdmission>, BotRuntimeAuthorityError>> {
        let resolver = Arc::clone(self);
        let (audience_id, bot_id, chat_id) = (audience_id.to_owned(), bot_id.to_owned(), chat_id.to_owned());
        Box::pin(async move {
            let admitted = tokio::task::spawn_blocking(move || {
                // Held from here: an admission whose request is gone still releases its leases.
                BotRuntimeAuthorityResolver::admit(&resolver, &audience_id, &bot_id, &chat_id)
                    .map(|admitted| HeldAdmission(Box::new(admitted)))
            });
            match admitted.await {
                Ok(admitted) => admitted.map(|held| Box::new(held) as Box<dyn BotRuntimeAuthorityAdmission>),
                Err(_) => Err(BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::AccessUnavailable)),
            }
        })
    }
}

/// Minimal chat lookup port returning the `botId` for a chat (if it is a Bot chat).
pub trait BotFileChatLookup: Send + Sync {
    /// Return `Some(bot_id)` when `chat_id` is a live Bot conversation.
    fn bot_id_for_chat(&self, chat_id: &str) -> BoxFut<'_, HostResult<Option<String>>>;
}

/// Router port for `/bot-conversations/:chatId/files*`.
pub trait RemoteBotFilesHost: Send + Sync {
    /// `GET /bot-conversations/:chatId/files`.
    fn list(&self, device_id: &str, chat_id: &str) -> BoxFut<'_, HostResult<Value>>;
    /// `GET /bot-conversations/:chatId/files/:fileId`.
    fn read(&self, device_id: &str, chat_id: &str, file_id: &str) -> BoxFut<'_, HostResult<Value>>;
    /// `PUT /bot-conversations/:chatId/files/:fileId`.
    fn write(&self, device_id: &str, chat_id: &str, file_id: &str, body: &Value) -> BoxFut<'_, HostResult<Value>>;
}

/// An admission held for one operation. Released on every exit, including a dropped request.
struct HeldAdmission(Box<dyn BotRuntimeAuthorityAdmission>);

impl std::ops::Deref for HeldAdmission {
    type Target = dyn BotRuntimeAuthorityAdmission;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref()
    }
}

impl Drop for HeldAdmission {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl BotRuntimeAuthorityAdmission for HeldAdmission {
    fn authority(&self) -> &BotRuntimeEffectiveAuthority {
        self.0.authority()
    }

    fn is_aborted(&self) -> bool {
        self.0.is_aborted()
    }

    fn revalidate_before_effect(&self) -> BoxFut<'_, Result<(), BotRuntimeAuthorityError>> {
        self.0.revalidate_before_effect()
    }

    /// Idempotent in the resolver, so a held admission may also be released by its holder.
    fn release(&self) {
        self.0.release();
    }
}

fn sha256_b64url(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn authority_policy_revision(auth: &BotRuntimeEffectiveAuthority) -> String {
    let payload = json!({
        "botId": auth.bot_id,
        "chatId": auth.chat_id,
        "workspaceId": auth.managed_home.workspace_id,
        "botPolicy": { "revision": auth.bot_policy.revision, "epoch": auth.bot_policy.epoch },
        "chatPolicy": {
            "mode": auth.chat_policy.mode, "revision": auth.chat_policy.revision, "epoch": auth.chat_policy.epoch,
        },
    });
    format!("botfiles_{}", sha256_b64url(aiden_json::to_string(&payload).as_bytes()))
}

fn authority_root_id(auth: &BotRuntimeEffectiveAuthority) -> String {
    let raw = format!("{}\0{}", auth.bot_id, auth.chat_id);
    format!("botfiles_{}", sha256_b64url(raw.as_bytes()))
}

/// `signal.throwIfAborted()` for an admission.
fn check(admission: &dyn BotRuntimeAuthorityAdmission) -> HostResult<()> {
    if !admission.is_aborted() {
        return Ok(());
    }
    Err(map_authority_error(&BotRuntimeAuthorityError::new(BotRuntimeAuthorityFailure::CapabilityChanged)))
}

/// Runs disk work off the server's async threads. Work already started finishes even when the
/// request is dropped, and holds its admission until then.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> HostResult<T> + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| HostError::msg("The Bot file work stopped."))?
}

/// One listed entry with the claims its handle will carry.
struct InspectedEntry {
    entry: WorkspaceFileEntry,
    display_path: String,
    claims: HandleClaims,
}

/// The file an admitted request names.
struct ResolvedFile {
    admission: Arc<HeldAdmission>,
    display_path: String,
    canonical_root_path: String,
    canonical_path: String,
    identity: FileIdentity,
}

impl ResolvedFile {
    fn folder(&self) -> &Path {
        Path::new(&self.admission.authority().working_directory)
    }
}

/// `AidenRemoteBotFileService`.
#[derive(Clone)]
pub struct AidenRemoteBotFileService {
    instance_id: String,
    bot_audience_id: String,
    authority: Arc<dyn BotRuntimeAuthorityPort>,
    chats: Arc<dyn BotFileChatLookup>,
    handles: Arc<HandleStore>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    filesystem: Arc<dyn HandleFilesystem>,
    write_hooks: Option<WorkspaceFileWriteHooks>,
}

impl AidenRemoteBotFileService {
    /// Construct a new Bot file service.
    #[must_use]
    pub fn new(
        instance_id: impl Into<String>,
        bot_audience_id: impl Into<String>,
        authority: Arc<dyn BotRuntimeAuthorityPort>,
        chats: Arc<dyn BotFileChatLookup>,
        handles: Option<Arc<HandleStore>>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Self {
        let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = now.unwrap_or_else(|| Arc::new(now_millis));
        let store = handles.unwrap_or_else(|| Arc::new(HandleStore::new()));
        Self {
            instance_id: instance_id.into(),
            bot_audience_id: bot_audience_id.into(),
            authority,
            chats,
            handles: store,
            now: now_fn,
            filesystem: Arc::new(SystemFilesystem),
            write_hooks: None,
        }
    }

    /// Replaces the filesystem identity checks read (the TypeScript suite patches `fs.stat`).
    #[must_use]
    pub fn with_filesystem(mut self, filesystem: Arc<dyn HandleFilesystem>) -> Self {
        self.filesystem = filesystem;
        self
    }

    /// Deterministic interleaving points inside a save, for tests.
    #[must_use]
    pub fn with_write_hooks(mut self, hooks: WorkspaceFileWriteHooks) -> Self {
        self.write_hooks = Some(hooks);
        self
    }

    /// The underlying opaque handle store.
    #[must_use]
    pub fn handles(&self) -> Arc<HandleStore> {
        Arc::clone(&self.handles)
    }

    async fn bot_id_for_chat(&self, chat_id: &str) -> HostResult<String> {
        self.chats.bot_id_for_chat(chat_id).await?.ok_or_else(|| {
            HostError::service(ErrorCode::NotFound, "This Bot conversation is no longer available.", 404)
        })
    }

    fn build_claims(
        &self,
        device_id: &str,
        auth: &BotRuntimeEffectiveAuthority,
        display_path: &str,
        snapshot_id: &str,
        expires_at: i64,
    ) -> Result<HandleClaims, HandleError> {
        let target = Path::new(&auth.working_directory).join(display_path);
        let target_str = target.to_string_lossy();
        let identity = inspect_filesystem_identity(self.filesystem.as_ref(), &auth.working_directory, &target_str)?;
        Ok(HandleClaims {
            instance_id: self.instance_id.clone(),
            device_id: device_id.to_owned(),
            workspace_id: Some(auth.managed_home.workspace_id.clone()),
            root_id: authority_root_id(auth),
            policy_revision: authority_policy_revision(auth),
            canonical_root_path: identity.canonical_root_path,
            canonical_path: identity.canonical_path,
            filesystem_device: identity.filesystem_device,
            filesystem_inode: identity.filesystem_inode,
            display_path: Some(display_path.to_owned()),
            snapshot_id: Some(snapshot_id.to_owned()),
            expires_at,
            ..HandleClaims::default()
        })
    }

    async fn admit_and_check(&self, bot_id: &str, chat_id: &str) -> HostResult<Arc<HeldAdmission>> {
        let admission =
            self.authority.admit(&self.bot_audience_id, bot_id, chat_id).await.map_err(|e| map_authority_error(&e))?;
        let admission = HeldAdmission(admission);
        if !admission.authority().files.bot_home {
            return Err(HostError::service(
                ErrorCode::CapabilityDenied,
                "Files are not enabled for this Bot conversation.",
                403,
            ));
        }
        Ok(Arc::new(admission))
    }

    /// Scans the managed home and inspects every entry, in index order, under the metadata budget
    /// every file listing on this computer shares. A `None` row cannot be shown.
    fn inspect_home(
        &self,
        device_id: &str,
        admission: &dyn BotRuntimeAuthorityAdmission,
        snapshot_id: &str,
    ) -> HostResult<(Vec<Option<InspectedEntry>>, bool)> {
        check(admission)?;
        let auth = admission.authority();
        let index = list_workspace_files(Path::new(&auth.working_directory)).map_err(|_| {
            check(admission).err().unwrap_or_else(|| {
                HostError::service(
                    ErrorCode::WorkspaceUnavailable,
                    "This Bot's files are not currently available on your computer.",
                    409,
                )
            })
        })?;
        let mut rows = Vec::with_capacity(index.entries.len());
        for batch in index.entries.chunks(METADATA_CONCURRENCY) {
            check(admission)?;
            let inspect = |entry: &WorkspaceFileEntry| {
                let display_path = safe_display_path(&entry.path, FileScope::Bot).ok()?;
                let _slot = MetadataSlot::acquire();
                let expires_at = (self.now)() + FILE_HANDLE_TTL_MS;
                let claims = self.build_claims(device_id, auth, &display_path, snapshot_id, expires_at).ok()?;
                Some(InspectedEntry { entry: entry.clone(), display_path, claims })
            };
            let inspected: Vec<Option<InspectedEntry>> = std::thread::scope(|scope| {
                let workers: Vec<_> = batch.iter().map(|entry| scope.spawn(move || inspect(entry))).collect();
                workers.into_iter().map(|worker| worker.join().ok().flatten()).collect()
            });
            check(admission)?;
            rows.extend(inspected);
        }
        Ok((rows, index.truncated))
    }

    /// `list(deviceId, chatId)`.
    pub async fn list_files(&self, device_id: &str, chat_id: &str) -> HostResult<Value> {
        let bot_id = self.bot_id_for_chat(chat_id).await?;
        let admission = self.admit_and_check(&bot_id, chat_id).await?;
        admission.revalidate_before_effect().await.map_err(|e| map_authority_error(&e))?;
        let mut raw_id = [0u8; 24];
        OsRandom.fill(&mut raw_id).map_err(|_| HostError::msg("The file listing id could not be made."))?;
        let snapshot_id = format!("files_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_id));
        let (rows, truncated) = {
            let (service, admission) = (self.clone(), Arc::clone(&admission));
            let (device_id, snapshot_id) = (device_id.to_owned(), snapshot_id.clone());
            off_thread(move || service.inspect_home(&device_id, &**admission, &snapshot_id)).await?
        };
        // Once more before superseding or issuing any handle.
        admission.revalidate_before_effect().await.map_err(|e| map_authority_error(&e))?;
        check(&**admission)?;

        let listing = format!("{device_id}\0{chat_id}");
        self.handles.supersede_listing(&listing);
        let options = IssueOptions { listing: Some(listing), ..IssueOptions::default() };
        let mut entries = Vec::with_capacity(rows.len());
        let mut omitted = false;
        for row in rows {
            let Some(InspectedEntry { entry, display_path, claims }) = row else {
                omitted = true;
                continue;
            };
            match self.handles.issue(HandleKind::File, &claims, &options) {
                Ok(token) => entries.push(projected_file_entry(&token, &display_path, &entry)),
                Err(error) if error.0 == HandleCode::Capacity => return Err(error.map(HandleResource::File)),
                Err(_) => omitted = true,
            }
        }
        Ok(projected_file_index(&snapshot_id, entries, truncated || omitted))
    }

    async fn resolve_file_context(&self, device_id: &str, chat_id: &str, file_id: &str) -> HostResult<ResolvedFile> {
        let stored = self.handles.claims_for(file_id, HandleKind::File).map_err(|e| e.map(HandleResource::File))?;
        let bot_id = self.bot_id_for_chat(chat_id).await?;
        let admission = self.admit_and_check(&bot_id, chat_id).await?;
        let auth = admission.authority();
        let raw_display =
            stored.display_path.as_deref().ok_or_else(|| HandleError(HandleCode::Invalid).map(HandleResource::File))?;
        let display_path = safe_display_path(raw_display, FileScope::Bot)?;
        admission.revalidate_before_effect().await.map_err(|e| map_authority_error(&e))?;
        let current = self
            .build_claims(
                device_id,
                auth,
                &display_path,
                stored.snapshot_id.as_deref().unwrap_or(""),
                stored.expires_at,
            )
            .map_err(|e| e.map(HandleResource::File))?;
        self.handles
            .resolve(file_id, HandleKind::File, &current, ResolveOptions::default())
            .map_err(|e| e.map(HandleResource::File))?;
        admission.revalidate_before_effect().await.map_err(|e| map_authority_error(&e))?;
        let identity = FileIdentity { device: current.filesystem_device, inode: current.filesystem_inode };
        Ok(ResolvedFile {
            admission,
            display_path,
            canonical_root_path: current.canonical_root_path,
            canonical_path: current.canonical_path,
            identity,
        })
    }

    /// `read(deviceId, chatId, fileId)`.
    pub async fn read_file(&self, device_id: &str, chat_id: &str, file_id: &str) -> HostResult<Value> {
        let _pin = self.handles.pin(Some(file_id));
        let file = self.resolve_file_context(device_id, chat_id, file_id).await?;
        let file_id = file_id.to_owned();
        off_thread(move || {
            let document = read_workspace_file(file.folder(), &file.display_path, Some(&file.identity), None);
            match document {
                Ok(document) if !file.admission.is_aborted() => {
                    Ok(projected_document(&file_id, &file.display_path, &document))
                }
                _ => Err(map_snapshot_read_error()),
            }
        })
        .await
    }

    /// `write(deviceId, chatId, fileId, value)`.
    pub async fn write_file(&self, device_id: &str, chat_id: &str, file_id: &str, value: &Value) -> HostResult<Value> {
        let (content, expected_version) = parse_write(value)?;
        let pin = self.handles.pin(Some(file_id));
        let file = self.resolve_file_context(device_id, chat_id, file_id).await?;
        let (service, file_id) = (self.clone(), file_id.to_owned());
        off_thread(move || {
            // A save outlives a dropped request, so its handle stays pinned with it.
            let _pin = pin;
            service.save(&file, &file_id, &content, &expected_version)
        })
        .await
    }

    /// `writeSnapshotFile`.
    fn save(&self, file: &ResolvedFile, file_id: &str, content: &str, expected_version: &str) -> HostResult<Value> {
        let lexical_target = file.folder().join(&file.display_path);
        let canonical_target =
            std::fs::canonicalize(&lexical_target).unwrap_or_else(|_| std::path::PathBuf::from(&file.canonical_path));
        assert_remote_may_write_target(&[
            file.display_path.as_str(),
            &lexical_target.to_string_lossy(),
            &canonical_target.to_string_lossy(),
            file.canonical_path.as_str(),
        ])?;
        let is_cancelled = || file.admission.is_aborted();
        let options = WorkspaceFileWriteOptions {
            authorized_target: Some(WorkspaceFileWriteTarget {
                canonical_root_path: file.canonical_root_path.clone(),
                canonical_path: file.canonical_path.clone(),
                exclusive_identity: file.identity.clone(),
                is_target_allowed: Some(Arc::new(|candidates: &[&str]| is_remote_writable_target(candidates))),
            }),
            is_cancelled: Some(&is_cancelled),
        };
        let (document, installed) = write_workspace_file_installing(
            file.folder(),
            &file.display_path,
            content,
            expected_version,
            self.write_hooks.as_ref(),
            Some(&options),
        )
        .map_err(map_snapshot_write_error)?;
        rebind_file_handle_to_saved_file(
            &self.handles,
            self.filesystem.as_ref(),
            file_id,
            &file.admission.authority().working_directory,
            &file.display_path,
            (installed.device.as_str(), installed.inode.as_str()),
        );
        Ok(projected_document(file_id, &file.display_path, &document))
    }
}

impl RemoteBotFilesHost for AidenRemoteBotFileService {
    fn list(&self, device_id: &str, chat_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let d = device_id.to_owned();
        let c = chat_id.to_owned();
        Box::pin(async move { self.list_files(&d, &c).await })
    }

    fn read(&self, device_id: &str, chat_id: &str, file_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let d = device_id.to_owned();
        let c = chat_id.to_owned();
        let f = file_id.to_owned();
        Box::pin(async move { self.read_file(&d, &c, &f).await })
    }

    fn write(&self, device_id: &str, chat_id: &str, file_id: &str, body: &Value) -> BoxFut<'_, HostResult<Value>> {
        let d = device_id.to_owned();
        let c = chat_id.to_owned();
        let f = file_id.to_owned();
        let b = body.clone();
        Box::pin(async move { self.write_file(&d, &c, &f, &b).await })
    }
}
