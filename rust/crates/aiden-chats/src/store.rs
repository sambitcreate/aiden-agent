//! Chat history persistence (`main/services/chat-store-core.ts`): an `index.json` of metadata
//! plus one file per chat, written with the same on-disk protocol as the Electron build so
//! either app can open a profile the other wrote (storage.md 3.4).
//!
//! # Differences from TS, on purpose
//!
//! - **Unported message fields stay raw on read.** As in TS, every stored message is rebuilt
//!   from the known-field allow-list on read, so injected keys are dropped. Fields whose parsers
//!   belong to later features (`grabbedElements`; `appPanels`, artifacts, placements, visuals,
//!   snapshots) and `subagents` are kept role-gated but unparsed, so a rewrite never destroys
//!   what the Electron app wrote. A *new* message (append, first message) is rebuilt from the
//!   TS allow-list in [`crate::message_fields`], so a caller can never add a key.
//! - **Grabbed elements and other v0.2 message fields** (`subagents`, `appPanels`, artifacts,
//!   placements, visuals, snapshots) are dropped from new messages until their parsers are
//!   ported, so a first message made only of grabbed elements is refused as empty.
//! - **Lanes on threads.** As in TS, calls on one chat run one at a time in call order (a FIFO
//!   ticket per chat lane) while different chats write side by side; the index and in-memory
//!   state sit behind one store lock that a call lets go of while it writes image bytes and its
//!   staged payload. Maintenance waits for in-flight calls to drain. Listeners run after the
//!   lock is released.
//! - **No pixel sizes.** Stored image references carry `sha256` but not `width`/`height`
//!   (`imagePixelSize` arrives with the transcript port); both are optional in every reader.
//!
//! This module also carries v0.2's visible-history copy and fork
//! ([`ChatStore::copy_visible_history_with`]) and fork-summary settlement
//! ([`ChatStore::update_fork_summary`]); the export document lives in [`crate::export`].

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::DurableIo;
use aiden_fs::store::is_lower_uuid_v4;
use aiden_json::{Object, Value};
use aiden_shared::chat_row_state::is_failed_assistant_turn;
use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::google_provider::migrate_legacy_pi_provider_id;
use aiden_shared::js::{is_safe_integer, trim};
use aiden_shared::provider_failure::{parse_provider_failure_v1, provider_failure_from_legacy_pi_message};
use aiden_shared::skill_provenance::parse_skill_provenance_v1;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::contracts::{
    DEFAULT_CHAT_TITLE, FORK_SUMMARY_HOLD_MESSAGE, can_replace_generated_chat_title, chat_surface,
    derive_chat_title_seed, fork_summary_holds_send, is_default_chat_title, parse_chat_fork_lineage_v1,
    parse_chat_owner_v1, parse_chat_started_by_v1,
};
use crate::images::{ChatImageStore, ImageStoreError};
use crate::message_fields::{insert_stored_message_fields, node_base64_decode, safe_stored_attachments};
use crate::summary_revision::{chat_summary_revision, is_chat_summary_revision, new_chat_summary_revision};

const INDEX: &str = "index.json";
/// `DEFAULT_WORKSPACE_ID`.
pub const DEFAULT_WORKSPACE_ID: &str = "default";
const MAX_CHAT_META_PREVIEW_CHARS: usize = 500;
const MAX_CHAT_META_PREVIEW_BYTES: usize = 2_000;
const MAX_SUMMARY_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_SUMMARY_INDEX_ENTRIES: usize = 10_000;
const SUMMARY_UNAVAILABLE: &str = "The chat summary index is unavailable.";

/// `isSafeChatId`: `^[A-Za-z0-9._:-]+$`, at most 160 characters (ASCII, so NFKC-stable).
pub fn is_safe_chat_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 160 && value.bytes().all(is_safe_id_byte)
}

fn is_safe_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b".:_-".contains(&b)
}

/// `<prefix><uuid v4><suffix>` with an arbitrary middle checked by `middle`.
fn staged_name(name: &str, suffix: &str, middle: impl Fn(&str) -> bool) -> bool {
    let Some(rest) = name.strip_suffix(suffix) else { return false };
    if rest.len() < 38 || !rest.is_char_boundary(rest.len() - 37) {
        return false;
    }
    let (head, uuid) = rest.split_at(rest.len() - 37);
    uuid.strip_prefix('.').is_some_and(is_lower_uuid_v4) && middle(head)
}

/// `.<safe id>.json`.
fn is_hidden_payload_name(head: &str) -> bool {
    head.strip_prefix('.')
        .and_then(|h| h.strip_suffix(".json"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(is_safe_id_byte))
}

fn is_crash_left_stage(name: &str) -> bool {
    staged_name(name, ".chat-delete.tmp", |h| h == ".index.json")
        || staged_name(name, ".index-write.tmp", |h| h == ".index.json")
        || staged_name(name, ".chat-write.tmp", is_hidden_payload_name)
}

/// `QUARANTINED_PAYLOAD`.
fn is_quarantined_payload(name: &str) -> bool {
    staged_name(name, ".corrupt", is_hidden_payload_name)
}

/// `CHAT_TRANSACTION`: the chat id of `.chat-transaction.<id>.pending`.
fn transaction_id(name: &str) -> Option<&str> {
    name.strip_prefix(".chat-transaction.")?
        .strip_suffix(".pending")
        .filter(|id| !id.is_empty() && id.bytes().all(is_safe_id_byte))
}

/// Errors a chat store call can raise. Messages match the TS errors.
#[derive(Debug, thiserror::Error)]
pub enum ChatStoreError {
    /// A filesystem failure (never turned into an empty listing).
    #[error(transparent)]
    Io(#[from] io::Error),
    /// An image store failure.
    #[error(transparent)]
    Image(#[from] ImageStoreError),
    /// A refusal with the TS message, safe to show.
    #[error("{0}")]
    Refused(String),
    /// `ChatCreateReconciliationRequiredError`.
    #[error("Chat creation could not be reconciled safely.")]
    ReconciliationRequired {
        /// The chat being created.
        chat_id: String,
    },
}

impl ChatStoreError {
    fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }

    fn not_found(id: &str) -> Self {
        Self::Refused(format!("Chat {id} not found"))
    }

    fn code(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(e) => Some(e.kind()),
            _ => None,
        }
    }
}

type Result<T> = std::result::Result<T, ChatStoreError>;

/// An authority check against the chat as currently stored (`assertCurrent(chat)`).
pub type ChatFence<'a> = &'a dyn Fn(&Object) -> Result<()>;

/// `ChatStoreDurability`: filesystem seams for fault-injection tests.
pub trait ChatStoreIo: Send + Sync {
    /// `readFile(target)` as UTF-8 (lossy, as Node decodes).
    fn read_file(&self, target: &Path) -> io::Result<String> {
        fs::read(target).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }
    /// `syncFile(target)`.
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        aiden_fs::sync_file(target)
    }
    /// `syncDirectory(target)`.
    fn sync_directory(&self, target: &Path) -> io::Result<()> {
        aiden_fs::sync_directory(target)
    }
}

/// The real filesystem.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealChatIo;
impl ChatStoreIo for RealChatIo {}

/// Hands the store's flush seams to the image store, as TS does.
struct ImageIo(Arc<dyn ChatStoreIo>);
impl DurableIo for ImageIo {
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        self.0.sync_file(target)
    }
    fn sync_directory(&self, directory: &Path) -> io::Result<()> {
        self.0.sync_directory(directory)
    }
}

/// Resolves a stored provider id (alias resolution plus `migrateLegacyPiProviderId`).
pub type ProviderResolver = Arc<dyn Fn(Option<&str>) -> Option<String> + Send + Sync>;
type Signal = Arc<dyn Fn() + Send + Sync>;

/// `createChatStore` options.
#[derive(Default)]
pub struct ChatStoreOptions {
    /// `resolveProviderId`; `migrateLegacyPiProviderId` when absent.
    pub resolve_provider_id: Option<ProviderResolver>,
    /// Filesystem seams.
    pub io: Option<Arc<dyn ChatStoreIo>>,
    /// Told once per unreadable payload moved aside with its bytes intact.
    pub on_quarantine: Option<Signal>,
    /// Told once per image hash whose file is missing or damaged on a read with bytes.
    pub on_image_unavailable: Option<Signal>,
    /// The image store; `<chats>/images` when absent.
    pub images: Option<Arc<ChatImageStore>>,
    /// When set, deletes and clears remove unused image files after this delay. Unset, only an
    /// explicit [`ChatStore::sweep_unused_images`] removes them.
    pub image_sweep_delay_ms: Option<u64>,
    /// How long an unused image file is kept (a day when absent).
    pub image_sweep_grace_ms: Option<u64>,
    /// The timer driving the image sweep (the process timer when absent).
    pub image_timer: Option<Arc<dyn crate::triage::TriageTimer>>,
    /// Clock for `createdAt`/`updatedAt`.
    pub clock: Option<Arc<dyn Clock>>,
    /// Ids for new chats, messages, staging and quarantine names.
    pub ids: Option<Arc<dyn IdSource>>,
}

/// `MAX_VISIBLE_COPY_MESSAGES` (`renderer/shared/chat-copy-contract.ts`).
pub const MAX_VISIBLE_COPY_MESSAGES: usize = 10_000;
/// `MAX_VISIBLE_COPY_BYTES`.
const MAX_VISIBLE_COPY_BYTES: usize = 64 * 1024 * 1024;
/// `MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS`.
pub const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;

/// A fork's summary instructions (`forkSummary`).
#[derive(Debug, Clone, Copy)]
pub struct CopyForkSummary<'a> {
    /// The person's focus for the summary.
    pub instructions: Option<&'a str>,
}

/// `assertSource`: a caller's check of the source under the copy lock.
pub type CopySourceFence<'a> = &'a dyn Fn(&Object) -> Result<()>;
/// `beforeInstall`: prepare dependent records before the copy becomes visible.
pub type CopyBeforeInstall<'a> = &'a dyn Fn(&Object, &[String]) -> Result<()>;

/// `copyVisibleHistory(input)`.
#[derive(Default)]
pub struct CopyVisibleHistory<'a> {
    /// The chat to copy.
    pub source_chat_id: &'a str,
    /// Main-owned target identity used by recoverable Bot-copy workflows.
    pub target_chat_id: Option<&'a str>,
    /// Main-owned destination for copies that move legacy Bot history into its hidden home.
    pub target_workspace_id: Option<&'a str>,
    /// Refuse when the source moved to another workspace since the caller looked.
    pub expected_workspace_id: Option<&'a str>,
    /// Legacy cut used by Bot copies: through a settled assistant reply, without lineage.
    pub through_assistant_message_id: Option<&'a str>,
    /// Fork cut that records `forkedFrom` lineage on the new chat.
    pub fork_at: Option<(&'a str, &'a str)>,
    /// Start the fork with a pending summary of the source after the cut.
    pub fork_summary: Option<CopyForkSummary<'a>>,
    /// Authority fence checked before the copy and again at install.
    pub assert_current: Option<&'a dyn Fn() -> Result<()>>,
    /// Check the source under the copy lock, for example against a client's revision.
    pub assert_source: Option<CopySourceFence<'a>>,
    /// Prepare dependent durable records before this chat becomes visible.
    pub before_install: Option<CopyBeforeInstall<'a>>,
}

/// What [`ChatStore::update_fork_summary`] does with the stored summary.
pub enum ForkSummaryUpdate {
    /// Leave the chat as it is (`null` in TS).
    Refuse,
    /// Remove the summary.
    Clear,
    /// Store this summary.
    Set(Value),
}

/// `projectVisibleChatMetadata(chat)` plus the bounded-identifier checks.
struct VisibleMetadata {
    title: String,
    workspace_id: Option<String>,
    provider_id: Option<String>,
    model: Option<String>,
}

fn bounded_metadata_string(
    value: Option<&Value>,
    label: &str,
    max_chars: usize,
    max_bytes: usize,
    optional: bool,
) -> Result<Option<String>> {
    let Some(value) = value else {
        if optional {
            return Ok(None);
        }
        return Err(ChatStoreError::refused(format!("This chat contains an invalid {label}.")));
    };
    let Some(text) = value.as_str() else {
        return Err(ChatStoreError::refused(format!("This chat contains an invalid {label}.")));
    };
    let length = aiden_shared::js::length(&aiden_json::JsString::from(text));
    if length == 0 || length > max_chars || text.len() > max_bytes {
        return Err(ChatStoreError::refused(format!("This chat contains an invalid {label}.")));
    }
    Ok(Some(text.to_owned()))
}

/// `projectVisibleChatMetadata`.
fn project_visible_metadata(chat: &Object) -> Result<VisibleMetadata> {
    let title = bounded_metadata_string(chat.get("title"), "title", 1_024, 4_096, false)?
        .unwrap_or_else(|| DEFAULT_CHAT_TITLE.to_owned());
    Ok(VisibleMetadata {
        title,
        workspace_id: bounded_metadata_string(
            chat.get("workspaceId"),
            "workspace identifier",
            aiden_protocol::chat_message_contract::MAX_WORKSPACE_ID_CHARS,
            aiden_protocol::chat_message_contract::MAX_WORKSPACE_ID_BYTES,
            true,
        )?,
        provider_id: bounded_metadata_string(
            chat.get("providerId"),
            "provider identifier",
            aiden_protocol::chat_message_contract::MAX_PROVIDER_ID_CHARS,
            aiden_protocol::chat_message_contract::MAX_PROVIDER_ID_BYTES,
            true,
        )?,
        model: bounded_metadata_string(
            chat.get("model"),
            "model identifier",
            aiden_protocol::chat_message_contract::MAX_MODEL_ID_CHARS,
            aiden_protocol::chat_message_contract::MAX_MODEL_ID_BYTES,
            true,
        )?,
    })
}

/// The visible copy's content: the message plus any app panels' readable fallbacks.
fn copy_message_content(message: &Object) -> String {
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    let fallbacks: Vec<String> = message
        .get("appPanels")
        .and_then(Value::as_array)
        .map(|panels| {
            panels.iter().filter_map(|panel| panel.get("fallback").and_then(Value::as_str)).map(str::to_owned).collect()
        })
        .unwrap_or_default();
    [content.to_owned()].into_iter().chain(fallbacks).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// `remappedHtmlArtifactMediaId(targetChatId, sourceMediaId)`.
fn remapped_html_artifact_media_id(target_chat_id: &str, source_media_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(target_chat_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(source_media_id.as_bytes());
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

type RemappedArtifacts = (Option<Value>, Option<Value>, Option<Value>);

/// The copy's `htmlArtifacts`, `htmlArtifactPlacements` and `visualSnapshots`, with artifact
/// media ids remapped to `new_chat_id`.
fn remap_html_artifacts(message: &Object, new_chat_id: &str) -> Option<RemappedArtifacts> {
    let source_artifacts = message.get("htmlArtifacts").and_then(Value::as_array);
    let artifacts = source_artifacts.map(|artifacts| {
        Value::Array(
            artifacts
                .iter()
                .filter_map(|artifact| {
                    let record = artifact.as_object()?;
                    let media_id = record.get("mediaId").and_then(Value::as_str)?;
                    let mut remapped = record.clone();
                    remapped.insert("mediaId", remapped_html_artifact_media_id(new_chat_id, media_id).into());
                    Some(Value::Object(remapped))
                })
                .collect(),
        )
    });
    let media_ids: HashSet<String> = source_artifacts
        .map(|artifacts| {
            artifacts
                .iter()
                .filter_map(|artifact| artifact.get("mediaId").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let placements = source_artifacts.and_then(|_| {
        message.get("htmlArtifactPlacements").and_then(Value::as_array).map(|placements| {
            Value::Array(
                placements
                    .iter()
                    .filter_map(|placement| {
                        let record = placement.as_object()?;
                        let media_id = record.get("mediaId").and_then(Value::as_str)?;
                        let mut remapped = Object::new();
                        remapped.insert("mediaId", remapped_html_artifact_media_id(new_chat_id, media_id).into());
                        if let Some(tool_call_id) = record.get("toolCallId").and_then(Value::as_str) {
                            remapped.insert("toolCallId", tool_call_id.into());
                        }
                        if record.get("layout").and_then(Value::as_str) == Some("wide") {
                            remapped.insert("layout", "wide".into());
                        }
                        Some(Value::Object(remapped))
                    })
                    .collect(),
            )
        })
    });
    let snapshots = message.get("visualSnapshots").and_then(Value::as_array).map(|snapshots| {
        Value::Array(
            snapshots
                .iter()
                .filter_map(|snapshot| {
                    let record = snapshot.as_object()?;
                    let visual_id = record.get("visualId").and_then(Value::as_str)?;
                    let attachment_id = record.get("attachmentId").and_then(Value::as_str)?;
                    let visual_id = if media_ids.contains(visual_id) {
                        remapped_html_artifact_media_id(new_chat_id, visual_id)
                    } else {
                        visual_id.to_owned()
                    };
                    Some(aiden_json::json!({ "visualId": visual_id, "attachmentId": attachment_id }))
                })
                .collect(),
        )
    });
    (artifacts.is_some() || placements.is_some() || snapshots.is_some()).then_some((artifacts, placements, snapshots))
}

/// The copy's bounded byte budget (`createExportBudget`'s copy twin).
struct CopyBudget {
    charged: usize,
}

impl CopyBudget {
    fn new() -> Self {
        Self { charged: 4 * 1024 }
    }

    fn charge(&mut self, text: Option<&str>) -> Result<()> {
        let Some(text) = text else { return Ok(()) };
        let remaining = MAX_VISIBLE_COPY_BYTES.saturating_sub(self.charged);
        self.charged += crate::export::json_string_bytes_bounded(text, remaining);
        if self.charged > MAX_VISIBLE_COPY_BYTES {
            return Err(ChatStoreError::refused("This chat is too large to copy safely."));
        }
        Ok(())
    }

    fn charge_message(&mut self, message: &Object, content: &str) -> Result<()> {
        self.charged += 512;
        self.charge(Some(content))?;
        self.charge(message.get("model").and_then(Value::as_str))?;
        for attachment in message.get("attachments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            self.charged += 256;
            self.charge(attachment.get("id").and_then(Value::as_str))?;
            self.charge(attachment.get("name").and_then(Value::as_str))?;
            self.charge(attachment.get("mimeType").and_then(Value::as_str))?;
            let payload = if attachment.get("kind").and_then(Value::as_str) == Some("image") {
                attachment.get("data").or_else(|| attachment.get("sha256"))
            } else {
                attachment.get("text")
            };
            self.charge(payload.and_then(Value::as_str))?;
        }
        for artifact in message.get("htmlArtifacts").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            self.charged += 128;
            self.charge(artifact.get("title").and_then(Value::as_str))?;
            self.charge(artifact.get("mediaId").and_then(Value::as_str))?;
        }
        for visual in message.get("uiVisuals").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            self.charge(Some(&aiden_json::to_string(visual)))?;
        }
        for element in message.get("grabbedElements").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            self.charged += 256;
            self.charge(Some(&aiden_json::to_string(element)))?;
        }
        if self.charged > MAX_VISIBLE_COPY_BYTES {
            return Err(ChatStoreError::refused("This chat is too large to copy safely."));
        }
        Ok(())
    }
}

/// How a payload read may react to what it finds (`ReadPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    /// The caller owns the chat: migrations are written back, corrupt payloads quarantined and
    /// dropped from the index.
    Owner,
    /// Maintenance: as owner, except the caller rebuilds the index itself.
    Exclusive,
    /// Never writes anything.
    Pure,
}

#[derive(Default)]
struct Inner {
    memo: Option<Vec<Object>>,
    memo_stamp: Option<String>,
    initialized: bool,
    reconcile_needed: bool,
    exclusive: bool,
    pending_directory_sync: Option<PathBuf>,
    reported_missing_images: HashSet<String>,
    /// Hashes of stored images this process read back with their bytes, by message and
    /// attachment id (`inlineImageHashes` in TS).
    stored_image_refs: std::collections::HashMap<(String, String), String>,
    /// Committed index writes since the last listener flush.
    index_writes: usize,
    /// Shared operations admitted and not yet finished (`activeShared`); maintenance waits for 0.
    active_shared: usize,
}

/// Per-chat admission lanes (`admissionTails` + `withLocks`): calls on one chat run one at a
/// time in call order, while calls on different chats run side by side.
#[derive(Default)]
struct Lanes {
    /// Chat id to (next ticket, ticket being served).
    tickets: Mutex<HashMap<String, (u64, u64)>>,
    turn: Condvar,
}

impl Lanes {
    /// Take a ticket on every key at once (so multi-chat calls never deadlock), then wait until
    /// every earlier caller on those keys is done.
    fn admit(&self, keys: &[&str]) -> LaneTurn<'_> {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        let mut held: Vec<(String, u64)> = Vec::with_capacity(keys.len());
        for key in keys {
            if held.iter().any(|(k, _)| k == key) {
                continue;
            }
            let entry = tickets.entry((*key).to_owned()).or_insert((0, 0));
            held.push(((*key).to_owned(), entry.0));
            entry.0 += 1;
        }
        while !held.iter().all(|(key, ticket)| tickets.get(key).is_some_and(|(_, serving)| serving == ticket)) {
            tickets = self.turn.wait(tickets).unwrap_or_else(PoisonError::into_inner);
        }
        LaneTurn { lanes: self, held }
    }
}

/// A turn on one or more chat lanes; dropping it lets the next caller in.
struct LaneTurn<'a> {
    lanes: &'a Lanes,
    held: Vec<(String, u64)>,
}

impl Drop for LaneTurn<'_> {
    fn drop(&mut self) {
        let mut tickets = self.lanes.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        for (key, _) in &self.held {
            if let Some(entry) = tickets.get_mut(key) {
                entry.1 += 1;
                if entry.0 == entry.1 {
                    tickets.remove(key);
                }
            }
        }
        drop(tickets);
        self.lanes.turn.notify_all();
    }
}

/// The store state as seen by an operation: [`Inner`] itself (maintenance, nested reads) or a
/// [`Held`] lock a shared operation can let go of around slow payload I/O.
trait Scope {
    fn state(&mut self) -> &mut Inner;
    /// Run `f` without the store lock (only a shared operation's own chat lanes stay held).
    fn unlocked<T>(&mut self, f: impl FnOnce() -> T) -> T;
}

impl Scope for Inner {
    fn state(&mut self) -> &mut Inner {
        self
    }
    fn unlocked<T>(&mut self, f: impl FnOnce() -> T) -> T {
        f()
    }
}

/// The store lock held by a shared operation.
struct Held<'a> {
    mutex: &'a Mutex<Inner>,
    guard: Option<MutexGuard<'a, Inner>>,
}

impl Held<'_> {
    fn guard(&mut self) -> &mut Inner {
        let mutex = self.mutex;
        self.guard.get_or_insert_with(|| mutex.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl std::ops::Deref for Held<'_> {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        match self.guard.as_ref() {
            Some(guard) => guard,
            None => unreachable!("the store lock is held outside `unlocked`"),
        }
    }
}

impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        self.guard()
    }
}

impl Scope for Held<'_> {
    fn state(&mut self) -> &mut Inner {
        self.guard()
    }
    fn unlocked<T>(&mut self, f: impl FnOnce() -> T) -> T {
        self.guard = None;
        let result = f();
        self.guard();
        result
    }
}

type Listeners<F> = Mutex<Vec<(u64, Arc<F>)>>;

/// The chat store.
pub struct ChatStore {
    dir: PathBuf,
    resolve_provider: ProviderResolver,
    io: Arc<dyn ChatStoreIo>,
    on_quarantine: Option<Signal>,
    on_image_unavailable: Option<Signal>,
    images: Arc<ChatImageStore>,
    sweeper: Arc<crate::sweeper::ImageSweeper>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    inner: Mutex<Inner>,
    /// Signalled when the last shared operation leaves, so maintenance can run alone.
    drained: Condvar,
    lanes: Lanes,
    index_listeners: Listeners<dyn Fn() + Send + Sync>,
    title_listeners: Listeners<dyn Fn(&str) + Send + Sync>,
    next_listener: AtomicU64,
}

/// Removes a listener when dropped or [`Subscription::unsubscribe`]d.
#[must_use = "dropping a subscription unsubscribes it"]
pub struct Subscription {
    remove: Option<Box<dyn FnOnce() + Send>>,
}

impl Subscription {
    /// A subscription over any unsubscribe action.
    pub fn new(remove: impl FnOnce() + Send + 'static) -> Self {
        Self { remove: Some(Box::new(remove)) }
    }

    /// Stop listening.
    pub fn unsubscribe(mut self) {
        if let Some(remove) = self.remove.take() {
            remove();
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(remove) = self.remove.take() {
            remove();
        }
    }
}

/// `create(input)`.
#[derive(Default)]
pub struct NewChat<'a> {
    /// A caller-chosen id; a new UUID when absent.
    pub id: Option<String>,
    /// Title; [`DEFAULT_CHAT_TITLE`] when blank.
    pub title: Option<String>,
    /// Workspace; `default` when absent.
    pub workspace_id: Option<String>,
    /// Bot owner.
    pub bot_id: Option<String>,
    /// Feature owner (`ChatOwnerV1`).
    pub owner: Option<Value>,
    /// The lead chat that started this one (`ChatStartedByV1`).
    pub started_by: Option<Value>,
    /// A throwaway chat.
    pub ephemeral: bool,
    /// Provider id, resolved through the store's resolver.
    pub provider_id: Option<String>,
    /// Model id.
    pub model: Option<String>,
    /// Authority fence checked at admission and right before the payload rename.
    pub assert_current: Option<&'a (dyn Fn() -> Result<()> + Sync)>,
}

/// `createWithFirstMessage(input)`.
pub struct FirstMessageChat<'a> {
    /// The draft's chat id.
    pub id: String,
    /// Title; seeded from the message when blank.
    pub title: Option<String>,
    /// Workspace.
    pub workspace_id: String,
    /// A throwaway chat.
    pub ephemeral: bool,
    /// Provider id.
    pub provider_id: Option<String>,
    /// Model id.
    pub model: Option<String>,
    /// The chat's own effort, saved only with a model.
    pub thinking_level: Option<String>,
    /// The turn this first message belongs to.
    pub turn_id: String,
    /// Fingerprint of the message, so a replay is recognized.
    pub fingerprint: String,
    /// `id`, `content`, `attachments`, `grabbedElements`, `skill`, `model`, `inputSource`.
    pub message: Value,
    /// Authority fence.
    pub assert_current: &'a (dyn Fn() -> Result<()> + Sync),
}

/// `appendMessage(id, message, meta)` options.
#[derive(Default)]
pub struct AppendMeta<'a> {
    /// Provider id to record on the chat.
    pub provider_id: Option<String>,
    /// Model id to record on the chat.
    pub model: Option<String>,
    /// Seed the title from the first user message.
    pub auto_title: bool,
    /// Refuse when the chat moved to another workspace.
    pub expected_workspace_id: Option<String>,
    /// The renderer document is still the one that asked (checked again at commit).
    pub is_current: Option<&'a (dyn Fn() -> bool + Sync)>,
    /// Renderer-authored appends refuse feature-owned conversations.
    pub reject_feature_owned: bool,
    /// `Some(Some(level))` saves the chat's own level, `Some(None)` clears it.
    pub thinking_level: Option<Option<String>>,
}

fn as_str<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn finite(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(f64::is_finite)
}

fn safe_timestamp(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(|n| is_safe_integer(n) && n >= 0.0)
}

/// `isValidMeta`.
pub fn is_valid_meta(value: &Value) -> bool {
    let Some(meta) = value.as_object() else { return false };
    let optional = |key: &str, check: &dyn Fn(&Value) -> bool| meta.get(key).is_none_or(check);
    let is_string = |v: &Value| v.as_str().is_some();
    meta.get("id").and_then(Value::as_str).is_some_and(is_safe_chat_id)
        && meta.get("title").is_some_and(is_string)
        && finite(meta.get("createdAt"))
        && finite(meta.get("updatedAt"))
        && optional("workspaceId", &is_string)
        && optional("botId", &|v| v.as_str().is_some_and(is_safe_chat_id))
        && optional("owner", &|v| parse_chat_owner_v1(v).is_some() && !meta.contains_key("botId"))
        && optional("providerId", &is_string)
        && optional("model", &is_string)
        && optional("thinkingLevel", &|v| v.as_str().is_some_and(is_generation_thinking_level))
        && optional("preview", &|v| {
            v.as_str().is_some_and(|p| {
                p.chars().count() <= MAX_CHAT_META_PREVIEW_CHARS && p.len() <= MAX_CHAT_META_PREVIEW_BYTES
            })
        })
        && optional("summaryRevision", &|v| v.as_str().is_some_and(is_chat_summary_revision))
        && optional("lastAssistantMessageId", &is_string)
        && optional("lastAssistantSequence", &|v| safe_timestamp(Some(v)))
        && optional("lastAssistantAt", &|v| safe_timestamp(Some(v)))
        && optional("lastAssistantFailed", &|v| *v == Value::Bool(true))
        && optional("forkedFrom", &|v| parse_chat_fork_lineage_v1(v).is_some())
        && optional("startedBy", &|v| parse_chat_started_by_v1(v).is_some())
        && optional("ephemeral", &|v| *v == Value::Bool(true))
        && optional("designMode", &|v| *v == Value::Bool(true))
}

fn messages_of(chat: &Object) -> &[Value] {
    chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn has_items(message: &Value, key: &str) -> bool {
    message.get(key).and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

fn failed_turn(message: &Value) -> bool {
    let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
    let status = message.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str);
    is_failed_assistant_turn(role, message.get("providerFailure"), status)
}

fn content_of(message: &Value) -> &str {
    message.get("content").and_then(Value::as_str).unwrap_or_default()
}

/// `metaOf(chat)`: the index row a payload implies.
pub fn meta_of(chat: &Object) -> Object {
    let messages = messages_of(chat);
    let preview = messages.iter().rev().find(|m| {
        matches!(m.get("role").and_then(Value::as_str), Some("user" | "assistant")) && !trim(content_of(m)).is_empty()
    });
    let last_assistant = messages.iter().rposition(|m| {
        m.get("role").and_then(Value::as_str) == Some("assistant")
            && (!trim(content_of(m)).is_empty()
                || ["attachments", "htmlArtifacts", "uiVisuals", "appPanels"].iter().any(|k| has_items(m, k))
                || failed_turn(m))
            && safe_timestamp(m.get("createdAt"))
    });
    let mut meta = Object::new();
    let copy = |meta: &mut Object, key: &str| {
        if let Some(v) = chat.get(key) {
            meta.insert(key, v.clone());
        }
    };
    copy(&mut meta, "id");
    copy(&mut meta, "title");
    meta.insert(
        "workspaceId",
        chat.get("workspaceId")
            .filter(|v| !matches!(v, Value::Null))
            .cloned()
            .unwrap_or_else(|| DEFAULT_WORKSPACE_ID.into()),
    );
    if chat.get("botId").is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
        copy(&mut meta, "botId");
    }
    if chat.get("owner").is_some_and(|v| !matches!(v, Value::Null)) {
        copy(&mut meta, "owner");
    }
    copy(&mut meta, "providerId");
    copy(&mut meta, "model");
    if chat.get("designMode") == Some(&Value::Bool(true)) {
        copy(&mut meta, "designMode");
    }
    if chat.get("thinkingLevel").is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
        copy(&mut meta, "thinkingLevel");
    }
    if let Some(preview) = preview {
        let bounded: String = content_of(preview).chars().take(MAX_CHAT_META_PREVIEW_CHARS).collect();
        if !bounded.is_empty() {
            meta.insert("preview", bounded.into());
        }
    }
    meta.insert("summaryRevision", chat_summary_revision(chat).into());
    if let Some(index) = last_assistant
        && let Some(message) = messages.get(index)
    {
        if let Some(at) = message.get("createdAt") {
            meta.insert("lastAssistantAt", at.clone());
        }
        meta.insert("lastAssistantSequence", (index as f64).into());
        if let Some(id) = message.get("id") {
            meta.insert("lastAssistantMessageId", id.clone());
        }
        if failed_turn(message) {
            meta.insert("lastAssistantFailed", true.into());
        }
    }
    if let Some(lineage) = chat.get("forkedFrom").and_then(Value::as_object) {
        // The index keeps a summary's state, not its text.
        let mut indexed = lineage.clone();
        if let Some(summary) = lineage.get("summary") {
            let mut kept = Object::new();
            for key in ["state", "afterMessageId"] {
                if let Some(v) = summary.get(key) {
                    kept.insert(key, v.clone());
                }
            }
            indexed.insert("summary", Value::Object(kept));
        }
        meta.insert("forkedFrom", Value::Object(indexed));
    }
    if chat.get("startedBy").is_some_and(Value::is_object) {
        copy(&mut meta, "startedBy");
    }
    for key in ["ephemeral", "designMode"] {
        if chat.get(key) == Some(&Value::Bool(true)) {
            meta.insert(key, true.into());
        }
    }
    copy(&mut meta, "createdAt");
    copy(&mut meta, "updatedAt");
    meta
}

fn updated_at(meta: &Object) -> f64 {
    meta.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0)
}

fn sorted_newest_first(mut rows: Vec<Object>) -> Vec<Object> {
    // Array.prototype.sort is stable.
    rows.sort_by(|a, b| updated_at(b).total_cmp(&updated_at(a)));
    rows
}

fn rows_json(rows: &[Object]) -> String {
    aiden_json::to_string(&Value::Array(rows.iter().cloned().map(Value::Object).collect()))
}

fn is_not_found(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// `readChat`'s message rebuild plus the privacy migration for one stored message: the message
/// is rebuilt from the known-field allow-list ([`crate::message_fields::rebuild_stored_message`]).
/// Returns whether the privacy migration must be written back.
fn normalize_stored_message(message: &mut Object) -> bool {
    let assistant = as_str(message, "role") == Some("assistant");
    let mut migrate = false;
    let failure = if assistant {
        let failure = parse_provider_failure_v1(message.get("providerFailure"))
            .or_else(|| message.get("pi").and_then(provider_failure_from_legacy_pi_message))
            .map(|f| f.to_value());
        if message
            .get("pi")
            .and_then(Value::as_object)
            .is_some_and(|pi| pi.contains_key("diagnostics") || pi.contains_key("errorMessage"))
        {
            migrate = true;
        }
        if message.get("providerFailure").map(aiden_json::to_string) != failure.as_ref().map(aiden_json::to_string) {
            migrate = true;
        }
        failure
    } else {
        None
    };
    *message = crate::message_fields::rebuild_stored_message(message, failure);
    migrate
}

impl ChatStore {
    /// `createChatStore(() => dir, resolveProviderId, durability)`.
    pub fn new(dir: impl Into<PathBuf>, options: ChatStoreOptions) -> Self {
        let dir = dir.into();
        let io = options.io.unwrap_or_else(|| Arc::new(RealChatIo));
        let clock = options.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
        let ids: Arc<dyn IdSource> = options.ids.unwrap_or_else(|| Arc::new(RandomIds));
        let images = options.images.unwrap_or_else(|| {
            Arc::new(ChatImageStore::new(dir.clone(), Some(Arc::new(ImageIo(io.clone()))), Some(clock.clone())))
        });
        let sweeper = crate::sweeper::ImageSweeper::new(
            dir.clone(),
            images.clone(),
            clock.clone(),
            options.image_sweep_grace_ms,
            options.image_sweep_delay_ms,
            options.image_timer,
            Some(ids.clone()),
        );
        Self {
            dir,
            resolve_provider: options
                .resolve_provider_id
                .unwrap_or_else(|| Arc::new(|id| migrate_legacy_pi_provider_id(id).map(str::to_owned))),
            io,
            on_quarantine: options.on_quarantine,
            on_image_unavailable: options.on_image_unavailable,
            images,
            sweeper,
            clock,
            ids,
            inner: Mutex::default(),
            drained: Condvar::new(),
            lanes: Lanes::default(),
            index_listeners: Mutex::default(),
            title_listeners: Mutex::default(),
            next_listener: AtomicU64::new(0),
        }
    }

    /// The image store beside the chats.
    pub fn images(&self) -> &ChatImageStore {
        &self.images
    }

    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX)
    }

    fn chat_path(&self, id: &str) -> Result<PathBuf> {
        if !is_safe_chat_id(id) {
            return Err(ChatStoreError::refused("Invalid chat id."));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn transaction_path(&self, id: &str) -> Result<PathBuf> {
        self.chat_path(id)?;
        Ok(self.dir.join(format!(".chat-transaction.{id}.pending")))
    }

    fn resolve(&self, id: Option<&str>) -> Option<String> {
        (self.resolve_provider)(id)
    }

    // --- Durability ---------------------------------------------------------------------------

    fn sync_directory_durably(&self, inner: &mut Inner, directory: &Path) -> Result<()> {
        inner.pending_directory_sync = Some(directory.to_path_buf());
        self.io.sync_directory(directory)?;
        inner.pending_directory_sync = None;
        Ok(())
    }

    fn retry_pending_directory_sync(&self, inner: &mut Inner) -> Result<()> {
        if let Some(directory) = inner.pending_directory_sync.clone() {
            self.io.sync_directory(&directory)?;
            inner.pending_directory_sync = None;
        }
        Ok(())
    }

    fn remove_staged_file_durably(&self, inner: &mut Inner, staged: &Path) -> Result<()> {
        match fs::remove_file(staged) {
            Ok(()) => self.sync_directory_durably(inner, &self.dir),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// `wx`, 0600, then `syncFile`.
    fn write_new_file(&self, target: &Path, text: &str) -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(target)?;
        file.write_all(text.as_bytes())?;
        drop(file);
        self.io.sync_file(target)?;
        Ok(())
    }

    fn current_index_stamp(&self) -> Result<Option<String>> {
        match fs::metadata(self.index_path()) {
            Ok(m) => Ok(Some(format!(
                "{}:{}:{}:{}",
                m.ino(),
                m.size(),
                i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
                i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec())
            ))),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    // --- Index --------------------------------------------------------------------------------

    fn write_index_durably(&self, inner: &mut Inner, index: Vec<Object>, purpose: &str) -> Result<()> {
        let sorted = sorted_newest_first(index);
        let staged = self.dir.join(format!(".{INDEX}.{}.{purpose}.tmp", self.ids.uuid()));
        inner.memo = None;
        inner.memo_stamp = None;
        let published = (|| -> Result<()> {
            self.write_new_file(&staged, &rows_json(&sorted))?;
            fs::rename(&staged, self.index_path())?;
            self.sync_directory_durably(inner, &self.dir)
        })();
        let cleaned = self.remove_staged_file_durably(inner, &staged);
        published?;
        cleaned?;
        inner.memo = Some(sorted);
        inner.memo_stamp = self.current_index_stamp()?;
        inner.index_writes += 1;
        Ok(())
    }

    fn write_index(&self, inner: &mut Inner, index: Vec<Object>) -> Result<()> {
        self.write_index_durably(inner, index, "index-write")
    }

    fn recover_index(
        &self,
        inner: &mut Inner,
        policy: Policy,
        quarantine_existing: bool,
        seed: &[Object],
    ) -> Result<Vec<Object>> {
        let mut recovered = Object::new();
        for meta in seed {
            let Some(id) = as_str(meta, "id") else { continue };
            if let Some(chat) = self.read_chat(inner, id, policy)? {
                let meta = meta_of(&chat);
                if is_valid_meta(&Value::Object(meta.clone())) {
                    recovered.insert(id, Value::Object(meta));
                }
            }
        }
        let mut names: Vec<String> = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !kind.is_file() || name == INDEX || name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            names.push(name);
        }
        for name in names {
            let id = &name[..name.len() - ".json".len()];
            if !is_safe_chat_id(id) {
                continue;
            }
            if let Some(chat) = self.read_chat(inner, id, policy)? {
                let meta = meta_of(&chat);
                if is_valid_meta(&Value::Object(meta.clone())) {
                    recovered.insert(id, Value::Object(meta));
                }
            }
        }
        let resolved: Vec<Object> = recovered
            .into_iter()
            .filter_map(|(_, v)| match v {
                Value::Object(o) => Some(o),
                _ => None,
            })
            .map(|mut meta| {
                let current = as_str(&meta, "providerId").map(str::to_owned);
                let provider = self.resolve(current.as_deref());
                if provider != current {
                    match provider {
                        Some(p) => {
                            meta.insert("providerId", p.into());
                        }
                        None => {
                            meta.remove("providerId");
                        }
                    }
                }
                meta
            })
            .collect();
        if quarantine_existing {
            let quarantine = self.dir.join(format!(".{INDEX}.{}.corrupt", self.ids.uuid()));
            match fs::rename(self.index_path(), &quarantine) {
                Ok(()) => self.sync_directory_durably(inner, &self.dir)?,
                Err(e) if is_not_found(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if !quarantine_existing && resolved.is_empty() {
            // A fresh store: nothing to persist until the first chat lands.
            inner.memo = Some(Vec::new());
            inner.memo_stamp = self.current_index_stamp()?;
            return Ok(Vec::new());
        }
        self.write_index(inner, resolved.clone())?;
        Ok(resolved)
    }

    /// `readIndex(policy)`: bind every index entry to its exact same-id payload.
    fn read_index(&self, inner: &mut Inner, policy: Policy) -> Result<Vec<Object>> {
        let text = match self.io.read_file(&self.index_path()) {
            Ok(text) => text,
            Err(e) if is_not_found(&e) => return self.recover_index(inner, policy, false, &[]),
            Err(e) => return Err(e.into()),
        };
        let Ok(parsed) = aiden_json::parse(&text) else { return self.recover_index(inner, policy, true, &[]) };
        let Some(rows) = parsed.as_array() else { return self.recover_index(inner, policy, true, &[]) };
        let valid: Vec<Object> =
            rows.iter().filter(|r| is_valid_meta(r)).filter_map(|r| r.as_object().cloned()).collect();
        if valid.len() != rows.len() {
            return self.recover_index(inner, policy, true, &valid);
        }
        let mut canonical = Object::new();
        for indexed in &valid {
            let Some(id) = as_str(indexed, "id") else { continue };
            if let Some(chat) = self.read_chat(inner, id, policy)? {
                let meta = meta_of(&chat);
                if is_valid_meta(&Value::Object(meta.clone())) {
                    canonical.insert(id, Value::Object(meta));
                }
            }
        }
        let resolved: Vec<Object> = canonical.into_iter().filter_map(|(_, v)| v.as_object().cloned()).collect();
        if rows_json(&resolved) != rows_json(&valid) {
            self.write_index(inner, resolved.clone())?;
        } else {
            inner.memo = Some(resolved.clone());
            inner.memo_stamp = self.current_index_stamp()?;
        }
        Ok(resolved)
    }

    fn load_index(&self, inner: &mut Inner) -> Result<Vec<Object>> {
        if let Some(memo) = &inner.memo {
            return Ok(memo.clone());
        }
        let policy = if inner.exclusive { Policy::Exclusive } else { Policy::Pure };
        self.read_index(inner, policy)
    }

    /// `readSummaryIndex`: metadata only, failing closed.
    fn read_summary_index(&self, inner: &mut Inner) -> Result<Vec<Object>> {
        let source = match self.io.read_file(&self.index_path()) {
            Ok(source) => source,
            Err(e) if is_not_found(&e) => {
                let entries = match fs::read_dir(&self.dir) {
                    Ok(entries) => entries,
                    Err(e) if is_not_found(&e) => return Ok(Vec::new()),
                    Err(e) => return Err(e.into()),
                };
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let state = transaction_id(&name).is_some()
                        || (name != INDEX && !name.starts_with('.') && name.ends_with(".json"));
                    if entry.file_type()?.is_file() && state {
                        return Err(ChatStoreError::refused(SUMMARY_UNAVAILABLE));
                    }
                }
                return Ok(Vec::new());
            }
            Err(e) => return Err(e.into()),
        };
        if source.len() > MAX_SUMMARY_INDEX_BYTES {
            return Err(ChatStoreError::refused("The chat summary index is too large."));
        }
        let parsed = aiden_json::parse(&source).map_err(|_| ChatStoreError::refused(SUMMARY_UNAVAILABLE))?;
        let rows = parsed.as_array().ok_or_else(|| ChatStoreError::refused(SUMMARY_UNAVAILABLE))?;
        if rows.len() > MAX_SUMMARY_INDEX_ENTRIES || !rows.iter().all(is_valid_meta) {
            return Err(ChatStoreError::refused(SUMMARY_UNAVAILABLE));
        }
        let mut ids = HashSet::new();
        let mut migrated = Vec::with_capacity(rows.len());
        let mut originals = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(row) = row.as_object() else { return Err(ChatStoreError::refused(SUMMARY_UNAVAILABLE)) };
            if !ids.insert(as_str(row, "id").unwrap_or_default().to_owned()) {
                return Err(ChatStoreError::refused(SUMMARY_UNAVAILABLE));
            }
            let mut next = row.clone();
            if !next.contains_key("workspaceId") {
                next.insert("workspaceId", DEFAULT_WORKSPACE_ID.into());
            }
            next.insert("summaryRevision", chat_summary_revision(row).into());
            originals.push(row.clone());
            migrated.push(next);
        }
        if rows_json(&migrated) != rows_json(&originals) {
            self.write_index(inner, migrated.clone())?;
            // These rows were not bound to payloads; verify before trusting them.
            inner.memo = None;
            inner.memo_stamp = None;
        }
        Ok(migrated)
    }

    // --- Payloads -----------------------------------------------------------------------------

    fn quarantine_payload(&self, inner: &mut Inner, id: &str, policy: Policy) -> Result<()> {
        let payload = self.chat_path(id)?;
        let quarantine = self.dir.join(format!(".{id}.json.{}.corrupt", self.ids.uuid()));
        match fs::rename(&payload, &quarantine) {
            Ok(()) => {}
            Err(e) if is_not_found(&e) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        self.sync_directory_durably(inner, &self.dir)?;
        if let Some(signal) = &self.on_quarantine {
            signal();
        }
        if policy == Policy::Owner {
            let index = self.load_index(inner)?;
            let next: Vec<Object> = index.iter().filter(|e| as_str(e, "id") != Some(id)).cloned().collect();
            if next.len() != index.len() {
                self.write_index(inner, next)?;
            }
        }
        Ok(())
    }

    fn has_quarantined_payload(&self, id: &str) -> Result<bool> {
        let prefix = format!(".{id}.json.");
        Ok(self.dir_names()?.iter().any(|n| n.starts_with(&prefix) && is_quarantined_payload(n)))
    }

    fn dir_names(&self) -> Result<Vec<String>> {
        match fs::read_dir(&self.dir) {
            Ok(entries) => entries.map(|e| Ok(e?.file_name().to_string_lossy().into_owned())).collect(),
            Err(e) if is_not_found(&e) => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// `readChat(id, policy)`: `None` for a missing, unreadable-shaped or foreign payload.
    fn read_chat(&self, inner: &mut Inner, id: &str, policy: Policy) -> Result<Option<Object>> {
        let path = self.chat_path(id)?;
        let data = match self.io.read_file(&path) {
            Ok(data) => data,
            Err(e) if is_not_found(&e) => return Ok(None),
            Err(e) => {
                if policy == Policy::Owner {
                    inner.memo = None;
                    inner.memo_stamp = None;
                }
                return Err(e.into());
            }
        };
        let Ok(mut parsed) = aiden_json::parse(&data) else {
            // Torn or garbled bytes: move them aside intact.
            if policy != Policy::Pure {
                self.quarantine_payload(inner, id, policy)?;
            }
            return Ok(None);
        };
        if let Some(record) = parsed.as_object_mut() {
            for (key, parse) in [
                ("forkedFrom", parse_chat_fork_lineage_v1 as fn(&Value) -> Option<Value>),
                ("startedBy", parse_chat_started_by_v1),
            ] {
                if let Some(value) = record.get(key) {
                    match parse(value) {
                        Some(clean) => {
                            record.insert(key, clean);
                        }
                        None => {
                            record.remove(key);
                        }
                    }
                }
            }
            for key in ["ephemeral", "designMode"] {
                if record.get(key).is_some_and(|v| *v != Value::Bool(true)) {
                    record.remove(key);
                }
            }
            if record.get("thinkingLevel").is_some_and(|v| v.as_str().is_none_or(|s| !is_generation_thinking_level(s)))
            {
                record.remove("thinkingLevel");
            }
        }
        let messages_ok = parsed.get("messages").is_some_and(|m| m.as_array().is_some());
        if policy != Policy::Pure && (!parsed.is_object() || !messages_ok) {
            self.quarantine_payload(inner, id, policy)?;
            return Ok(None);
        }
        if !is_valid_meta(&parsed)
            || parsed.get("id").and_then(Value::as_str) != Some(id)
            || !parsed.get("messages").and_then(Value::as_array).is_some_and(|m| m.iter().all(Value::is_object))
        {
            return Ok(None);
        }
        let Value::Object(mut chat) = parsed else { return Ok(None) };
        let current = as_str(&chat, "providerId").map(str::to_owned);
        let provider = self.resolve(current.as_deref());
        let migrated_provider = provider != current;
        if migrated_provider {
            match provider {
                Some(p) => {
                    chat.insert("providerId", p.into());
                }
                None => {
                    chat.remove("providerId");
                }
            }
        }
        let mut privacy = false;
        if let Some(messages) = chat.get_mut("messages").and_then(Value::as_array_mut) {
            for message in messages.iter_mut() {
                if let Some(message) = message.as_object_mut() {
                    privacy |= normalize_stored_message(message);
                }
            }
        }
        if policy != Policy::Pure {
            if privacy {
                self.write_chat(inner, &mut chat, &|| Ok(()))?;
            } else if migrated_provider {
                self.write_chat(inner, &mut chat, &|| Ok(())).ok();
            }
        }
        Ok(Some(chat))
    }

    /// `withStoredImages`: image bytes go to the image store before the chat that names them.
    fn with_stored_images(&self, chat: &Object) -> Result<Option<Vec<Value>>> {
        let messages = messages_of(chat);
        let has_image = |m: &Value| {
            m.get("attachments")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|x| x.get("kind").and_then(Value::as_str) == Some("image")))
        };
        if !messages.iter().any(has_image) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            if !has_image(message) {
                out.push(message.clone());
                continue;
            }
            let mut next = message.clone();
            if let Some(attachments) =
                next.as_object_mut().and_then(|m| m.get_mut("attachments")).and_then(Value::as_array_mut)
            {
                for attachment in attachments.iter_mut() {
                    let Some(a) = attachment.as_object_mut() else { continue };
                    if as_str(a, "kind") != Some("image") {
                        continue;
                    }
                    if let Some(data) = as_str(a, "data") {
                        // A new message's data is canonical (checked by `safe_stored_attachments`);
                        // a legacy inline image on disk decodes as Node's `Buffer.from` does.
                        let bytes = match STANDARD.decode(data) {
                            Ok(bytes) => bytes,
                            Err(_) => node_base64_decode(data),
                        };
                        let sha256 = self.images.put(&bytes)?;
                        let size = as_str(a, "mimeType")
                            .and_then(|mime| crate::image_dimensions::image_pixel_size(mime, data));
                        a.remove("data");
                        a.remove("url");
                        a.insert("sha256", sha256.clone().into());
                        // `imagePixelSize`: stored once so every reader draws the same box.
                        if let Some((width, height)) = size {
                            a.insert("width", f64::from(width).into());
                            a.insert("height", f64::from(height).into());
                        }
                        self.sweeper.note_reference(&sha256);
                    } else {
                        a.remove("url");
                        if let Some(sha256) = as_str(a, "sha256") {
                            self.sweeper.note_reference(sha256);
                        }
                    }
                }
            }
            out.push(next);
        }
        Ok(Some(out))
    }

    /// Fill the bytes of every stored image back in, in place (`withImageData`).
    fn with_image_data(&self, inner: &mut Inner, messages: &mut [Value]) {
        for message in messages.iter_mut() {
            let message_id = message.get("id").and_then(Value::as_str).map(str::to_owned);
            let Some(attachments) =
                message.as_object_mut().and_then(|m| m.get_mut("attachments")).and_then(Value::as_array_mut)
            else {
                continue;
            };
            for attachment in attachments.iter_mut() {
                let Some(a) = attachment.as_object_mut() else { continue };
                if as_str(a, "kind") != Some("image") || a.contains_key("data") {
                    continue;
                }
                let Some(sha256) = as_str(a, "sha256").map(str::to_owned) else { continue };
                let size = a.get("size").and_then(Value::as_f64).filter(|n| *n >= 0.0).map(|n| n as u64);
                let bytes = size.and_then(|size| self.images.read(&sha256, size).ok().flatten());
                let Some(bytes) = bytes else {
                    if inner.reported_missing_images.insert(sha256)
                        && let Some(signal) = &self.on_image_unavailable
                    {
                        signal();
                    }
                    continue;
                };
                if let (Some(message_id), Some(attachment_id)) =
                    (message_id.as_deref(), a.get("id").and_then(Value::as_str))
                {
                    inner.stored_image_refs.insert((message_id.to_owned(), attachment_id.to_owned()), sha256.clone());
                }
                a.insert("data", STANDARD.encode(bytes).into());
                for key in ["sha256", "width", "height"] {
                    a.remove(key);
                }
            }
        }
    }

    fn write_chat<S: Scope + ?Sized>(
        &self,
        scope: &mut S,
        chat: &mut Object,
        before_rename: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let target = self.chat_path(as_str(chat, "id").unwrap_or_default())?;
        let id = as_str(chat, "id").unwrap_or_default().to_owned();
        let staged = self.dir.join(format!(".{id}.json.{}.chat-write.tmp", self.ids.uuid()));
        // Image bytes and the staged payload are written outside the store lock: the chat's own
        // lane keeps its calls in order, and other chats keep writing meanwhile.
        let prepared = scope.unlocked(|| -> Result<Option<Vec<Value>>> {
            let stored = self.with_stored_images(chat)?;
            let text = match &stored {
                Some(messages) => {
                    let mut copy = chat.clone();
                    copy.insert("messages", Value::Array(messages.clone()));
                    aiden_json::to_string(&Value::Object(copy))
                }
                None => aiden_json::to_string(&Value::Object(chat.clone())),
            };
            self.write_new_file(&staged, &text)?;
            Ok(stored)
        });
        let inner = scope.state();
        let published = prepared.and_then(|stored| -> Result<Option<Vec<Value>>> {
            before_rename()?;
            fs::rename(&staged, &target)?;
            self.sync_directory_durably(inner, &self.dir)?;
            Ok(stored)
        });
        let cleaned = self.remove_staged_file_durably(inner, &staged);
        let stored = published?;
        cleaned?;
        if let Some(messages) = stored {
            chat.insert("messages", Value::Array(messages));
        }
        Ok(())
    }

    // --- Transactions -------------------------------------------------------------------------

    fn begin_chat_transaction(&self, inner: &mut Inner, id: &str) -> Result<()> {
        let target = self.transaction_path(id)?;
        if let Err(error) = self.write_new_file(&target, "1\n") {
            if error.code() == Some(io::ErrorKind::AlreadyExists) && inner.initialized {
                // An orphan from an earlier failed begin: reconcile before the next operation.
                inner.reconcile_needed = true;
            }
            return Err(error);
        }
        self.sync_directory_durably(inner, &self.dir)
    }

    fn clear_chat_transaction(&self, inner: &mut Inner, id: &str) -> Result<()> {
        match fs::remove_file(self.transaction_path(id)?) {
            Ok(()) => self.sync_directory_durably(inner, &self.dir),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn update_meta(&self, inner: &mut Inner, chat: &Object) -> Result<()> {
        let mut index = self.load_index(inner)?;
        let meta = meta_of(chat);
        match index.iter().position(|e| as_str(e, "id") == as_str(chat, "id")) {
            Some(i) => index[i] = meta,
            None => index.push(meta),
        }
        self.write_index(inner, index)
    }

    fn write_chat_and_meta<S: Scope + ?Sized>(
        &self,
        scope: &mut S,
        chat: &mut Object,
        before_rename: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        chat.insert("summaryRevision", new_chat_summary_revision(&*self.ids).into());
        let id = as_str(chat, "id").unwrap_or_default().to_owned();
        let result = (|| {
            self.begin_chat_transaction(scope.state(), &id)?;
            self.write_chat(scope, chat, before_rename)?;
            self.update_meta(scope.state(), chat)?;
            self.clear_chat_transaction(scope.state(), &id)
        })();
        if result.is_err() {
            // A marker may remain; reconcile it before the next operation.
            scope.state().reconcile_needed = true;
        }
        result
    }

    fn reconcile_chat_transactions(&self, inner: &mut Inner) -> Result<()> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = transaction_id(&name) else { continue };
            if !entry.file_type()?.is_file() {
                continue;
            }
            self.chat_path(id)?;
            ids.push(id.to_owned());
        }
        if ids.is_empty() {
            return Ok(());
        }
        let mut index = self.load_index(inner)?;
        let mut changed = false;
        for id in &ids {
            let chat = self.read_chat(inner, id, Policy::Exclusive)?;
            let position = index.iter().position(|e| as_str(e, "id") == Some(id));
            let Some(chat) = chat else {
                if let Some(i) = position {
                    index.remove(i);
                    changed = true;
                }
                continue;
            };
            let next = meta_of(&chat);
            match position {
                None => {
                    index.push(next);
                    changed = true;
                }
                Some(i) if rows_json(&index[i..=i]) != rows_json(std::slice::from_ref(&next)) => {
                    index[i] = next;
                    changed = true;
                }
                Some(_) => {}
            }
        }
        if changed {
            self.write_index(inner, index)?;
        }
        for id in &ids {
            self.clear_chat_transaction(inner, id)?;
        }
        Ok(())
    }

    fn remove_crash_left_stages(&self, inner: &mut Inner) -> Result<()> {
        let mut removed = false;
        for name in self.dir_names()? {
            if !is_crash_left_stage(&name) {
                continue;
            }
            let candidate = self.dir.join(&name);
            match fs::symlink_metadata(&candidate) {
                Ok(m) if m.is_file() => {
                    fs::remove_file(&candidate)?;
                    removed = true;
                }
                Ok(_) => {}
                Err(e) if is_not_found(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if removed {
            self.sync_directory_durably(inner, &self.dir)?;
        }
        Ok(())
    }

    /// `enterShared`: maintenance (startup cleanup, reconciliation, verification) before an
    /// operation, plus detection of an `index.json` changed behind this process's back.
    fn maintenance_needed(&self, inner: &mut Inner, needs_index: bool) -> bool {
        if inner.memo.is_some() && needs_index && inner.initialized && !inner.reconcile_needed {
            let stamp = self.current_index_stamp().unwrap_or_else(|_| Some("unreadable".into()));
            if stamp != inner.memo_stamp {
                inner.memo = None;
                inner.memo_stamp = None;
            }
        }
        !inner.initialized
            || inner.reconcile_needed
            || inner.pending_directory_sync.is_some()
            || (needs_index && inner.memo.is_none())
    }

    fn enter(&self, inner: &mut Inner, needs_index: bool) -> Result<()> {
        if !self.maintenance_needed(inner, needs_index) {
            return Ok(());
        }
        inner.exclusive = true;
        let result = (|| {
            self.retry_pending_directory_sync(inner)?;
            if !inner.initialized {
                self.remove_crash_left_stages(inner)?;
            }
            if !inner.initialized || inner.reconcile_needed {
                self.reconcile_chat_transactions(inner)?;
            }
            inner.initialized = true;
            inner.reconcile_needed = false;
            if needs_index && inner.memo.is_none() {
                self.read_index(inner, Policy::Exclusive)?;
            }
            Ok(())
        })();
        inner.exclusive = false;
        result
    }

    /// `shared(chatIds, needsIndex, operation)`: waits its turn on each chat's lane (call order),
    /// runs maintenance alone when it is due, then runs `operation` under the store lock — which
    /// the operation lets go of around slow payload writes, so other chats are never blocked by
    /// one chat's write. Index listeners hear about every committed index write afterwards,
    /// outside the lock.
    fn shared<T>(
        &self,
        chat_ids: &[&str],
        needs_index: bool,
        operation: impl FnOnce(&mut Held<'_>) -> Result<T>,
    ) -> Result<T> {
        let turn = self.lanes.admit(chat_ids);
        let mut guard = self.lock();
        // Maintenance waits for in-flight operations to drain (`runMaintenance`).
        while guard.active_shared > 0 && self.maintenance_needed(&mut guard, needs_index) {
            guard = self.drained.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
        let entered = self.enter(&mut guard, needs_index);
        guard.active_shared += 1;
        let mut held = Held { mutex: &self.inner, guard: Some(guard) };
        let result = entered.and_then(|()| operation(&mut held));
        let writes = {
            let inner = held.state();
            inner.active_shared -= 1;
            std::mem::take(&mut inner.index_writes)
        };
        drop(held);
        self.drained.notify_all();
        drop(turn);
        for _ in 0..writes {
            self.notify_index();
        }
        result
    }

    fn notify_index(&self) {
        let listeners: Vec<_> = self
            .index_listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for listener in listeners {
            // Observers are best-effort signals; the durable write already succeeded.
            catch_unwind(AssertUnwindSafe(|| listener())).ok();
        }
    }

    fn notify_title(&self, chat_id: &str) {
        let listeners: Vec<_> = self
            .title_listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for listener in listeners {
            catch_unwind(AssertUnwindSafe(|| listener(chat_id))).ok();
        }
    }

    /// Runs a title write and tells title listeners when the returned title differs.
    fn with_title_notice(
        &self,
        id: &str,
        write: impl FnOnce(&mut Option<String>) -> Result<Option<Object>>,
    ) -> Result<Option<Object>> {
        let mut before = None;
        let chat = write(&mut before)?;
        if let (Some(chat), Some(before)) = (&chat, &before)
            && as_str(chat, "title") != Some(before.as_str())
        {
            self.notify_title(id);
        }
        Ok(chat)
    }

    // --- Public API ---------------------------------------------------------------------------

    /// `onIndexChanged(listener)`.
    pub fn on_index_changed(self: &Arc<Self>, listener: impl Fn() + Send + Sync + 'static) -> Subscription {
        let key = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.index_listeners.lock().unwrap_or_else(PoisonError::into_inner).push((key, Arc::new(listener)));
        let store = Arc::downgrade(self);
        Subscription {
            remove: Some(Box::new(move || {
                if let Some(store) = store.upgrade() {
                    store.index_listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(k, _)| *k != key);
                }
            })),
        }
    }

    /// `onTitleChanged(listener)`.
    pub fn on_title_changed(self: &Arc<Self>, listener: impl Fn(&str) + Send + Sync + 'static) -> Subscription {
        let key = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.title_listeners.lock().unwrap_or_else(PoisonError::into_inner).push((key, Arc::new(listener)));
        let store = Arc::downgrade(self);
        Subscription {
            remove: Some(Box::new(move || {
                if let Some(store) = store.upgrade() {
                    store.title_listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(k, _)| *k != key);
                }
            })),
        }
    }

    /// `list(workspaceId?)`: the verified index, newest first.
    pub fn list(&self, workspace_id: Option<&str>) -> Result<Vec<Object>> {
        self.shared(&[], true, |inner| {
            let rows = self.load_index(inner)?.into_iter().map(|mut meta| {
                if !meta.contains_key("workspaceId") {
                    meta.insert("workspaceId", DEFAULT_WORKSPACE_ID.into());
                }
                meta
            });
            let filtered: Vec<Object> = match workspace_id.filter(|w| !w.is_empty()) {
                Some(w) => rows.filter(|m| as_str(m, "workspaceId") == Some(w)).collect(),
                None => rows.collect(),
            };
            Ok(sorted_newest_first(filtered))
        })
    }

    /// `listRegular(workspaceId?)`: ordinary and Assistant chats only.
    pub fn list_regular(&self, workspace_id: Option<&str>) -> Result<Vec<Object>> {
        Ok(self
            .list(workspace_id)?
            .into_iter()
            .filter(|c| matches!(chat_surface(c), "regular" | "assistant"))
            .collect())
    }

    /// `listSummaryMetadata()`: transcript-free, skips reconciliation and payload binding.
    pub fn list_summary_metadata(&self) -> Result<Vec<Object>> {
        let (result, writes) = {
            let mut inner = self.lock();
            let result =
                self.retry_pending_directory_sync(&mut inner).and_then(|()| self.read_summary_index(&mut inner));
            (result, std::mem::take(&mut inner.index_writes))
        };
        for _ in 0..writes {
            self.notify_index();
        }
        result
    }

    /// `quarantinedPayloadCount()`.
    pub fn quarantined_payload_count(&self) -> Result<usize> {
        Ok(self.dir_names()?.iter().filter(|n| is_quarantined_payload(n)).count())
    }

    /// `get(id)`: the chat with every stored image's bytes read back.
    pub fn get(&self, id: &str) -> Result<Option<Object>> {
        self.shared(&[id], false, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?;
            if let Some(messages) = chat.as_mut().and_then(|c| c.get_mut("messages")).and_then(Value::as_array_mut) {
                self.with_image_data(inner, messages);
            }
            Ok(chat)
        })
    }

    /// `getWithImageReferences(id)`: the chat as stored.
    pub fn get_with_image_references(&self, id: &str) -> Result<Option<Object>> {
        self.shared(&[id], false, |inner| self.read_chat(inner, id, Policy::Owner))
    }

    /// `getMeta(id)`: one chat's index row, without reading its transcript.
    pub fn get_meta(&self, id: &str) -> Result<Option<Object>> {
        self.shared(&[id], true, |inner| {
            Ok(self.load_index(inner)?.into_iter().find(|m| as_str(m, "id") == Some(id)).map(|mut meta| {
                if !meta.contains_key("workspaceId") {
                    meta.insert("workspaceId", DEFAULT_WORKSPACE_ID.into());
                }
                meta
            }))
        })
    }

    /// `readImage(sha256, size)`.
    pub fn read_image(&self, sha256: &str, size: u64) -> Result<Option<Vec<u8>>> {
        Ok(self.images.read(sha256, size)?)
    }

    /// `sweepUnusedImages({ onlyWhenNeeded })`: remove image files no chat refers to.
    pub fn sweep_unused_images(&self, only_when_needed: bool) -> Result<crate::sweeper::SweepOutcome> {
        self.sweeper.sweep(only_when_needed).map_err(ChatStoreError::from)
    }

    /// `scheduleImageSweep()`: sweep unused image files after `imageSweepDelayMs` when a deleted
    /// or cleared chat left a marker behind (the apps call this once after startup).
    pub fn schedule_image_sweep(&self) {
        self.sweeper.schedule(None);
    }

    /// The image sweep (marker, timers, grace).
    pub fn sweeper(&self) -> &crate::sweeper::ImageSweeper {
        &self.sweeper
    }

    /// `chatForRenderer(chat)` with this store's knowledge of hydrated image attachments.
    pub fn renderer_chat(&self, chat: &Object) -> Object {
        let stored = self.lock().stored_image_refs.clone();
        crate::renderer::chat_for_renderer_with(chat, &stored)
    }

    fn install_new_chat(
        &self,
        inner: &mut Held<'_>,
        mut chat: Object,
        assert_current: &dyn Fn() -> Result<()>,
    ) -> Result<Object> {
        let id = as_str(&chat, "id").unwrap_or_default().to_owned();
        let Err(create_error) = self.write_chat_and_meta(inner, &mut chat, assert_current) else { return Ok(chat) };
        let reconcile = || ChatStoreError::ReconciliationRequired { chat_id: id.clone() };
        let installed = self.read_chat(inner, &id, Policy::Owner).map_err(|_| reconcile())?;
        let Some(installed) = installed else {
            self.clear_chat_transaction(inner, &id).map_err(|_| reconcile())?;
            return Err(create_error);
        };
        self.update_meta(inner, &installed).map_err(|_| reconcile())?;
        self.clear_chat_transaction(inner, &id).map_err(|_| reconcile())?;
        Ok(installed)
    }

    /// `create(input)`.
    pub fn create(&self, input: NewChat<'_>) -> Result<Object> {
        let id = input.id.clone().unwrap_or_else(|| self.ids.uuid());
        let no_fence = || Ok(());
        let assert_current: &dyn Fn() -> Result<()> = match input.assert_current {
            Some(f) => f,
            None => &no_fence,
        };
        self.shared(&[id.as_str()], true, |inner| {
            assert_current()?;
            let owner = match &input.owner {
                None => None,
                Some(raw) => match parse_chat_owner_v1(raw) {
                    Some(owner) if input.bot_id.is_none() => Some(owner),
                    _ => return Err(ChatStoreError::refused("Invalid chat owner.")),
                },
            };
            let started_by = match &input.started_by {
                None => None,
                Some(raw) => match parse_chat_started_by_v1(raw) {
                    Some(s) if input.bot_id.is_none() && owner.is_none() => Some(s),
                    _ => return Err(ChatStoreError::refused("Invalid chat lineage.")),
                },
            };
            let now = self.now();
            let mut chat = Object::new();
            chat.insert("id", id.clone().into());
            let title = input.title.as_deref().map(trim).filter(|t| !t.is_empty()).unwrap_or(DEFAULT_CHAT_TITLE);
            chat.insert("title", title.into());
            chat.insert(
                "workspaceId",
                input.workspace_id.clone().unwrap_or_else(|| DEFAULT_WORKSPACE_ID.into()).into(),
            );
            if let Some(bot) = input.bot_id.clone().filter(|b| !b.is_empty()) {
                chat.insert("botId", bot.into());
            }
            if let Some(owner) = owner {
                chat.insert("owner", owner);
            }
            if let Some(started_by) = started_by {
                chat.insert("startedBy", started_by);
            }
            if input.ephemeral {
                chat.insert("ephemeral", true.into());
            }
            if let Some(provider) = self.resolve(input.provider_id.as_deref()) {
                chat.insert("providerId", provider.into());
            }
            if let Some(model) = input.model.clone() {
                chat.insert("model", model.into());
            }
            chat.insert("createdAt", now.into());
            chat.insert("updatedAt", now.into());
            chat.insert("messages", Value::Array(Vec::new()));
            self.install_new_chat(inner, chat, assert_current)
        })
    }

    /// `createWithFirstMessage(input)`: the first user message and its sidebar row as one
    /// recoverable transaction; a replay of the same turn returns the existing chat.
    pub fn create_with_first_message(&self, input: FirstMessageChat<'_>) -> Result<Object> {
        self.shared(&[input.id.as_str()], true, |inner| {
            (input.assert_current)()?;
            if let Some(existing) = self.read_chat(inner, &input.id, Policy::Pure)? {
                let commit = existing.get("firstMessageCommit");
                let same = commit.and_then(|c| c.get("turnId")).and_then(Value::as_str) == Some(input.turn_id.as_str())
                    && commit.and_then(|c| c.get("fingerprint")).and_then(Value::as_str)
                        == Some(input.fingerprint.as_str());
                if !same {
                    return Err(ChatStoreError::refused(
                        "This draft identifier has already been used for a different message.",
                    ));
                }
                return Ok(existing);
            }
            match fs::symlink_metadata(self.chat_path(&input.id)?) {
                Ok(_) => {
                    return Err(ChatStoreError::refused(
                        "This draft identifier belongs to an unreadable existing chat.",
                    ));
                }
                Err(e) if is_not_found(&e) => {}
                Err(e) => return Err(e.into()),
            }
            if self.has_quarantined_payload(&input.id)? {
                return Err(ChatStoreError::refused("This draft identifier belongs to an unreadable existing chat."));
            }
            let source = input.message.as_object().cloned().unwrap_or_default();
            let has_attachments = source.get("attachments").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
            let attachments = safe_stored_attachments(source.get("attachments"));
            let grabbed_elements = aiden_shared::browser_element_grab::parse_grabbed_elements(
                source.get("grabbedElements"),
                aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
            )
            .ok()
            .flatten();
            let content = as_str(&source, "content").unwrap_or_default().to_owned();
            if trim(&content).is_empty() && !has_attachments && grabbed_elements.is_none() {
                return Err(ChatStoreError::refused("Add a message or attachment before sending."));
            }
            let now = self.now();
            let mut message = Object::new();
            if let Some(id) = source.get("id") {
                message.insert("id", id.clone());
            }
            message.insert("role", "user".into());
            message.insert("content", content.into());
            if let Some(model) = source.get("model").filter(|m| m.as_str().is_some()) {
                message.insert("model", model.clone());
            }
            if let Some(attachments) = attachments {
                message.insert("attachments", Value::Array(attachments));
            }
            if let Some(elements) = grabbed_elements {
                message.insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
            }
            if let Some(skill) = source.get("skill").and_then(parse_skill_provenance_v1) {
                message
                    .insert("skill", aiden_json::json!({ "version": 1, "name": skill.name, "source": skill.source }));
            }
            if as_str(&source, "inputSource") == Some("voice") {
                message.insert("inputSource", "voice".into());
            }
            message.insert("createdAt", now.into());
            let message = Value::Object(message);
            let mut chat = Object::new();
            chat.insert("id", input.id.clone().into());
            chat.insert("workspaceId", input.workspace_id.clone().into());
            if input.ephemeral {
                chat.insert("ephemeral", true.into());
            }
            if let Some(provider) = self.resolve(input.provider_id.as_deref()) {
                chat.insert("providerId", provider.into());
            }
            if let Some(model) = input.model.clone() {
                chat.insert("model", model.into());
            }
            if let Some(level) = input
                .thinking_level
                .clone()
                .filter(|l| input.model.as_deref().is_some_and(|m| !m.is_empty()) && is_generation_thinking_level(l))
            {
                chat.insert("thinkingLevel", level.into());
            }
            let title = input
                .title
                .as_deref()
                .map(trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| derive_chat_title_seed(&message));
            chat.insert("title", title.into());
            chat.insert("createdAt", now.into());
            chat.insert("updatedAt", now.into());
            chat.insert("messages", Value::Array(vec![message]));
            chat.insert(
                "firstMessageCommit",
                aiden_json::json!({ "turnId": input.turn_id.clone(), "fingerprint": input.fingerprint.clone() }),
            );
            self.install_new_chat(inner, chat, input.assert_current)
        })
    }

    /// `appendMessage(id, message, meta)`.
    pub fn append_message(&self, id: &str, message: &Value, meta: AppendMeta<'_>) -> Result<Object> {
        if let Some(Some(level)) = &meta.thinking_level
            && !is_generation_thinking_level(level)
        {
            return Err(ChatStoreError::refused("Invalid thinking level."));
        }
        let chat = self.with_title_notice(id, |before| {
            self.shared(&[id], true, |inner| {
                let mut chat =
                    self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
                *before = as_str(&chat, "title").map(str::to_owned);
                if meta.reject_feature_owned && chat.contains_key("owner") {
                    return Err(ChatStoreError::refused(
                        "This conversation belongs to another Aiden feature and cannot be written from chat.",
                    ));
                }
                if meta.is_current.is_some_and(|f| !f()) {
                    return Err(ChatStoreError::refused("The renderer document is no longer active."));
                }
                if let Some(expected) = &meta.expected_workspace_id
                    && as_str(&chat, "workspaceId").unwrap_or(DEFAULT_WORKSPACE_ID) != expected
                {
                    return Err(ChatStoreError::refused(
                        "The chat workspace changed before the message could be saved.",
                    ));
                }
                let source = message.as_object().cloned().unwrap_or_default();
                let role = as_str(&source, "role").unwrap_or_default().to_owned();
                if role == "user" && fork_summary_holds_send(chat.get("forkedFrom")) {
                    return Err(ChatStoreError::refused(FORK_SUMMARY_HOLD_MESSAGE));
                }
                let full = self.full_message(&source);
                let first_user = role == "user"
                    && !messages_of(&chat).iter().any(|m| m.get("role").and_then(Value::as_str) == Some("user"));
                if let Some(messages) = chat.get_mut("messages").and_then(Value::as_array_mut) {
                    messages.push(full.clone());
                }
                chat.insert("updatedAt", self.now().into());
                let provider_changes = meta
                    .provider_id
                    .as_deref()
                    .is_some_and(|p| !p.is_empty() && Some(p) != as_str(&chat, "providerId"));
                let model_changes =
                    meta.model.as_deref().is_some_and(|m| !m.is_empty() && Some(m) != as_str(&chat, "model"));
                if provider_changes || model_changes {
                    // A chat's own effort belongs to the model it was chosen for.
                    chat.remove("thinkingLevel");
                }
                if let Some(p) = meta.provider_id.clone().filter(|p| !p.is_empty()) {
                    chat.insert("providerId", p.into());
                }
                if let Some(m) = meta.model.clone().filter(|m| !m.is_empty()) {
                    chat.insert("model", m.into());
                }
                if let Some(level) = &meta.thinking_level
                    && !chat.contains_key("botId")
                    && as_str(&chat, "providerId").is_some_and(|p| !p.is_empty())
                    && as_str(&chat, "model").is_some_and(|m| !m.is_empty())
                {
                    match level {
                        Some(level) => {
                            chat.insert("thinkingLevel", level.clone().into());
                        }
                        None => {
                            chat.remove("thinkingLevel");
                        }
                    }
                }
                if meta.auto_title && first_user && is_default_chat_title(as_str(&chat, "title").unwrap_or_default()) {
                    chat.insert("title", derive_chat_title_seed(&full).into());
                }
                let fence = || {
                    if meta.is_current.is_some_and(|f| !f()) {
                        return Err(ChatStoreError::refused("The renderer document is no longer active."));
                    }
                    Ok(())
                };
                self.write_chat_and_meta(inner, &mut chat, &fence)?;
                Ok(Some(chat))
            })
        })?;
        chat.ok_or_else(|| ChatStoreError::not_found(id))
    }

    /// The stored shape of an appended message: TS `appendMessage`'s `full`, rebuilt from the
    /// known fields only (see [`crate::message_fields`]).
    fn full_message(&self, source: &Object) -> Value {
        let mut full = Object::new();
        let id = source.get("id").filter(|v| v.as_str().is_some()).cloned().unwrap_or_else(|| self.ids.uuid().into());
        full.insert("id", id);
        for key in ["role", "content"] {
            if let Some(v) = source.get(key) {
                full.insert(key, v.clone());
            }
        }
        if let Some(model) = source.get("model").filter(|m| m.as_str().is_some()) {
            full.insert("model", model.clone());
        }
        insert_stored_message_fields(&mut full, source);
        let created_at = source.get("createdAt").filter(|v| v.as_f64().is_some()).cloned();
        full.insert("createdAt", created_at.unwrap_or_else(|| self.now().into()));
        Value::Object(full)
    }

    fn update_stored_chat(
        &self,
        id: &str,
        assert_current: &dyn Fn(&Object) -> Result<()>,
        mutate: impl FnOnce(&mut Object) -> bool,
    ) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            assert_current(&chat)?;
            if !mutate(&mut chat) {
                return Ok(chat);
            }
            chat.insert("updatedAt", self.now().into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    /// `rename(id, title, assertCurrent?)`: a blank title keeps the current one.
    pub fn rename(&self, id: &str, title: &str, assert_current: Option<ChatFence<'_>>) -> Result<Object> {
        let fence = assert_current.unwrap_or(&|_| Ok(()));
        let chat = self.with_title_notice(id, |before| {
            self.update_stored_chat(id, fence, |chat| {
                let current = as_str(chat, "title").unwrap_or_default().to_owned();
                *before = Some(current.clone());
                let next = trim(title);
                chat.insert("title", if next.is_empty() { current } else { next.to_owned() }.into());
                true
            })
            .map(Some)
        })?;
        chat.ok_or_else(|| ChatStoreError::not_found(id))
    }

    fn replace_title_if(
        &self,
        id: &str,
        title: &str,
        can_replace: impl FnOnce(&Object) -> bool,
    ) -> Result<Option<Object>> {
        self.with_title_notice(id, |before| {
            self.shared(&[id], true, |inner| {
                let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else { return Ok(None) };
                if !can_replace(&chat) {
                    return Ok(None);
                }
                let next = trim(title);
                let current = as_str(&chat, "title").unwrap_or_default().to_owned();
                if next.is_empty() || next == current {
                    return Ok(None);
                }
                *before = Some(current);
                chat.insert("title", next.into());
                chat.insert("updatedAt", self.now().into());
                self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
                Ok(Some(chat))
            })
        })
    }

    /// `replaceTitleIfUnchanged(id, expectedTitle, title)`.
    pub fn replace_title_if_unchanged(&self, id: &str, expected: &str, title: &str) -> Result<Option<Object>> {
        self.replace_title_if(id, title, |chat| as_str(chat, "title") == Some(expected))
    }

    /// `replaceAutoTitle(id, expectedSeed, title)`: replace only the untouched seed.
    pub fn replace_auto_title(&self, id: &str, expected_seed: &str, title: &str) -> Result<Option<Object>> {
        self.replace_title_if(id, title, |chat| {
            can_replace_generated_chat_title(as_str(chat, "title").unwrap_or_default(), expected_seed)
        })
    }

    /// `setChatModelSelection(id, providerId, model, assertCurrent?, thinkingLevel?)`.
    /// `thinking_level`: `None` keeps the level while the model stays, `Some(None)` clears it.
    pub fn set_chat_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: Option<ChatFence<'_>>,
        thinking_level: Option<Option<&str>>,
    ) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            if let Some(fence) = assert_current {
                fence(&chat)?;
            }
            if chat.contains_key("botId") {
                return Err(ChatStoreError::refused("A Bot chat's model changes in the Bot's settings."));
            }
            let provider = self.resolve(Some(provider_id)).filter(|p| !p.is_empty());
            let Some(provider) = provider.filter(|_| !trim(model).is_empty()) else {
                return Err(ChatStoreError::refused("A chat model selection requires a provider and model."));
            };
            if let Some(Some(level)) = thinking_level
                && !is_generation_thinking_level(level)
            {
                return Err(ChatStoreError::refused("Invalid thinking level."));
            }
            let same_model =
                as_str(&chat, "providerId") == Some(provider.as_str()) && as_str(&chat, "model") == Some(model);
            let next_level = match thinking_level {
                None if same_model => as_str(&chat, "thinkingLevel").map(str::to_owned),
                None => None,
                Some(level) => level.map(str::to_owned),
            };
            if same_model && as_str(&chat, "thinkingLevel").map(str::to_owned) == next_level {
                return Ok(chat);
            }
            chat.insert("providerId", provider.into());
            chat.insert("model", model.into());
            match next_level.filter(|l| !l.is_empty()) {
                Some(level) => {
                    chat.insert("thinkingLevel", level.into());
                }
                None => {
                    chat.remove("thinkingLevel");
                }
            }
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    /// `setBotModelSelection(id, providerId, model, assertCurrent)`: Bot model authority changes
    /// without touching history or `updatedAt`.
    pub fn set_bot_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: ChatFence<'_>,
    ) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            assert_current(&chat)?;
            if chat.get("botId").is_none() {
                return Err(ChatStoreError::refused("Only a Bot chat can change its Bot model authority."));
            }
            let provider = self.resolve(Some(provider_id)).filter(|p| !p.is_empty());
            let Some(provider) = provider.filter(|_| !trim(model).is_empty()) else {
                return Err(ChatStoreError::refused("A Bot model selection requires a provider and model."));
            };
            if as_str(&chat, "providerId") == Some(provider.as_str()) && as_str(&chat, "model") == Some(model) {
                return Ok(chat);
            }
            chat.insert("providerId", provider.into());
            chat.insert("model", model.into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    /// `setDesignMode(id, enabled)`: per-chat layout, refused for every non-regular surface.
    pub fn set_design_mode(&self, id: &str, enabled: bool, assert_current: ChatFence<'_>) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            assert_current(&chat)?;
            if enabled && crate::contracts::chat_surface(&chat) != "regular" {
                return Err(ChatStoreError::refused("Design mode is available in project chats only."));
            }
            if (chat.get("designMode") == Some(&Value::Bool(true))) == enabled {
                return Ok(chat);
            }
            if enabled {
                chat.insert("designMode", Value::Bool(true));
            } else {
                chat.remove("designMode");
            }
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    /// `moveEmptyChatToWorkspace(id, workspaceId)`: only a chat with no messages may change
    /// workspaces.
    pub fn move_empty_chat_to_workspace(&self, id: &str, workspace_id: &str) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            if chat.get("messages").and_then(Value::as_array).is_some_and(|m| !m.is_empty()) {
                return Err(ChatStoreError::refused("Only a new chat can change workspaces."));
            }
            chat.insert("workspaceId", workspace_id.into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    fn update_computer_use_access(&self, id: &str, mutate: impl FnOnce(&mut Object)) -> Result<Object> {
        self.shared(&[id], false, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            let before = [chat.get("computerUseAllowed").cloned(), chat.get("computerUsePendingContinue").cloned()];
            mutate(&mut chat);
            let after = [chat.get("computerUseAllowed").cloned(), chat.get("computerUsePendingContinue").cloned()];
            if before != after {
                self.write_chat(inner, &mut chat, &|| Ok(()))?;
            }
            Ok(chat)
        })
    }

    /// `setComputerUseAllowed(id, allowed)`: a per-chat grant, never reordering the index.
    pub fn set_computer_use_allowed(&self, id: &str, allowed: bool) -> Result<Object> {
        self.update_computer_use_access(id, |chat| {
            if allowed {
                chat.insert("computerUseAllowed", Value::Bool(true));
            } else {
                chat.remove("computerUseAllowed");
            }
        })
    }

    /// `setComputerUsePendingContinue(id, pending)`: a continue marker across a restart.
    pub fn set_computer_use_pending_continue(&self, id: &str, pending: bool) -> Result<Object> {
        self.update_computer_use_access(id, |chat| {
            if pending {
                chat.insert("computerUsePendingContinue", Value::Bool(true));
            } else {
                chat.remove("computerUsePendingContinue");
            }
        })
    }

    /// `remove(id)`: deletes `id`'s payload and index entry durably, telling index listeners after
    /// the write commits. Missing chats succeed idempotently; invalid ids fail before touching disk.
    pub fn remove(&self, id: &str) -> Result<()> {
        self.remove_if(id, None)
    }

    /// `remove(id, assertCurrent)`: [`Self::remove`] gated by a concurrency fence over the stored chat.
    pub fn remove_if(&self, id: &str, assert_current: Option<RemoveGuard<'_>>) -> Result<()> {
        let payload = self.chat_path(id)?;
        self.shared(&[id], true, |inner| {
            // Mark before removing, so a failure or crash after the payload is gone still
            // leaves its images to a later sweep.
            self.sweeper.mark_needed().ok();
            let chat = self.read_chat(inner, id, Policy::Owner)?;
            if let Some(fence) = assert_current {
                fence(chat.as_ref())?;
            }
            let removed_payload = match fs::remove_file(&payload) {
                Ok(()) => true,
                Err(e) if is_not_found(&e) => false,
                Err(e) => return Err(e.into()),
            };
            if removed_payload {
                self.sync_directory_durably(inner, &self.dir)?;
            }
            let index = self.load_index(inner)?;
            let next: Vec<Object> = index.iter().filter(|e| as_str(e, "id") != Some(id)).cloned().collect();
            if next.len() != index.len() {
                self.write_index_durably(inner, next, "chat-delete")?;
            }
            // Mark again: a sweep that overlapped the delete may have taken the first mark
            // while the chat still named its images.
            self.sweeper.after_chat_images_dropped();
            Ok(())
        })
    }

    /// `clearMessages(id)`: empty a chat's transcript in place, keeping its identity, title,
    /// owner and model. `false` when the chat is missing or already empty.
    pub fn clear_messages(&self, id: &str) -> Result<bool> {
        self.shared(&[id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else { return Ok(false) };
            let has_messages = chat.get("messages").and_then(Value::as_array).is_some_and(|m| !m.is_empty());
            if !has_messages && !chat.contains_key("forkedFrom") {
                return Ok(false);
            }
            chat.insert("messages", Value::Array(Vec::new()));
            chat.remove("forkedFrom");
            // Mark before the write, so a failure or crash after it still leaves the dropped
            // images to a later sweep.
            self.sweeper.mark_needed().ok();
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            self.sweeper.after_chat_images_dropped();
            Ok(true)
        })
    }

    /// `copyVisibleHistory`: copies `source_chat_id`'s visible linear history (all of it for
    /// Duplicate, or cut at `fork_at = Some((message_id, "before" | "after"))` for a fork) into a new
    /// chat in `target_workspace_id`, recording `forkedFrom` lineage when `fork_at` is present.
    /// Private runtime fields (`pi`, timelines, reasoning) never enter the copy.
    ///
    /// This is the positional wrapper over [`Self::copy_visible_history_with`] used by callers
    /// that only need the plain copy and fork cut.
    pub fn copy_visible_history(
        &self,
        source_chat_id: &str,
        target_workspace_id: &str,
        fork_at: Option<(&str, &str)>,
    ) -> Result<Object> {
        self.copy_visible_history_with(CopyVisibleHistory {
            source_chat_id,
            target_workspace_id: Some(target_workspace_id),
            fork_at,
            ..Default::default()
        })
    }

    /// `copyVisibleHistory(input)`: the full copy/fork request.
    ///
    /// `before_install` receives the prepared chat and, for each copied message, the source
    /// message id, so dependent durable records (the model journal, visual artifacts) are
    /// prepared before the chat becomes visible. `assert_source` runs under the copy lock.
    pub fn copy_visible_history_with(&self, input: CopyVisibleHistory<'_>) -> Result<Object> {
        let new_chat_id = input.target_chat_id.map(str::to_owned).unwrap_or_else(|| self.ids.uuid());
        self.shared(&[input.source_chat_id, new_chat_id.as_str()], true, |inner| {
            if let Some(assert_current) = input.assert_current {
                assert_current()?;
            }
            let source = self
                .read_chat(inner, input.source_chat_id, Policy::Owner)?
                .ok_or_else(|| ChatStoreError::not_found(input.source_chat_id))?;
            if source.get("owner").is_some() {
                return Err(ChatStoreError::refused(
                    "This chat belongs to another Aiden feature and cannot be copied.",
                ));
            }
            if let Some(assert_source) = input.assert_source {
                assert_source(&source)?;
            }
            let source_workspace = source
                .get("workspaceId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_WORKSPACE_ID);
            if let Some(expected) = input.expected_workspace_id
                && source_workspace != expected
            {
                return Err(ChatStoreError::refused("The chat workspace changed before it could be copied."));
            }
            let metadata = project_visible_metadata(&source)?;

            let cut = match (input.fork_at, input.through_assistant_message_id) {
                (Some(cut), _) => Some(cut),
                (None, Some(message_id)) => Some((message_id, "after")),
                (None, None) => None,
            };
            let messages = source.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            // Inclusive end of the copied range; -1 copies nothing (before the first message).
            let mut through_index: i64 = messages.len() as i64 - 1;
            if let Some((message_id, position)) = cut {
                let matches = |message: &Value, role: &str| {
                    message.get("id").and_then(Value::as_str) == Some(message_id)
                        && message.get("role").and_then(Value::as_str) == Some(role)
                };
                if position == "after" {
                    let found = messages.iter().position(|m| matches(m, "assistant"));
                    through_index = found
                        .map(|index| index as i64)
                        .ok_or_else(|| ChatStoreError::refused("Choose a completed assistant turn to fork from."))?;
                } else if position == "before" {
                    let found = messages.iter().position(|m| matches(m, "user"));
                    through_index = found
                        .map(|index| index as i64 - 1)
                        .ok_or_else(|| ChatStoreError::refused("Choose one of your messages to edit in a fork."))?;
                } else {
                    return Err(ChatStoreError::refused("Invalid fork position."));
                }
                let has_visible_user = messages
                    .iter()
                    .take((through_index + 1).max(0) as usize)
                    .any(|m| m.get("role").and_then(Value::as_str) == Some("user"));
                if !has_visible_user {
                    return Err(ChatStoreError::refused(if position == "before" {
                        "Nothing comes before the first message to fork."
                    } else {
                        "The selected turn has no user message to copy."
                    }));
                }
            }
            if let Some(fork_summary) = input.fork_summary.as_ref() {
                if input.fork_at.is_none() || source.get("botId").is_some() {
                    return Err(ChatStoreError::refused("Only a fork can carry a summary."));
                }
                if through_index >= messages.len() as i64 - 1 {
                    return Err(ChatStoreError::refused("Nothing happened after this point to summarize."));
                }
                if let Some(instructions) = fork_summary.instructions
                    && instructions.chars().count() > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS
                {
                    return Err(ChatStoreError::refused("The summary instructions are too long."));
                }
            }

            let target_workspace = input
                .target_workspace_id
                .map(str::to_owned)
                .or_else(|| metadata.workspace_id.clone())
                .unwrap_or_else(|| DEFAULT_WORKSPACE_ID.to_owned());
            let title = if cut.is_some() {
                let siblings: Vec<String> = self
                    .load_index(inner)?
                    .iter()
                    .filter(|meta| as_str(meta, "workspaceId").unwrap_or(DEFAULT_WORKSPACE_ID) == target_workspace)
                    .filter_map(|meta| as_str(meta, "title").map(str::to_owned))
                    .collect();
                next_fork_title(&metadata.title, siblings.iter().map(String::as_str))
            } else {
                let suffix = " (copy)";
                let max_base = MAX_CHAT_TITLE_CHARS.saturating_sub(suffix.chars().count()).max(1);
                let base: String = metadata.title.chars().take(max_base).collect();
                format!("{base}{suffix}")
            };

            let mut budget = CopyBudget::new();
            budget.charge(Some(&title))?;
            budget.charge(Some(&target_workspace))?;
            budget.charge(metadata.provider_id.as_deref())?;
            budget.charge(metadata.model.as_deref())?;

            let mut copied_messages = Vec::with_capacity(messages.len());
            let mut source_message_ids = Vec::with_capacity(messages.len());
            for raw in messages.iter().take((through_index + 1).max(0) as usize) {
                let Some(message) = raw.as_object() else {
                    return Err(ChatStoreError::refused("This chat contains an invalid visible message."));
                };
                let role = as_str(message, "role");
                if role != Some("user") && role != Some("assistant") {
                    continue;
                }
                if copied_messages.len() >= MAX_VISIBLE_COPY_MESSAGES {
                    return Err(ChatStoreError::refused("This chat has too many messages to copy safely."));
                }
                let Some(created_at) = message
                    .get("createdAt")
                    .and_then(Value::as_f64)
                    .filter(|at| aiden_shared::js::is_safe_integer(*at) && *at >= 0.0)
                else {
                    return Err(ChatStoreError::refused("This chat contains an invalid visible message timestamp."));
                };
                let content = copy_message_content(message);
                budget.charge_message(message, &content)?;

                let role = role.unwrap_or_default();
                let mut copy = Object::new();
                copy.insert("id", self.ids.uuid().into());
                copy.insert("role", role.into());
                copy.insert("content", content.into());
                copy.insert("createdAt", Value::Number(created_at));
                if let Some(model) = as_str(message, "model") {
                    copy.insert("model", model.into());
                }
                if let Some(attachments) = safe_stored_attachments(message.get("attachments")) {
                    copy.insert("attachments", Value::Array(attachments));
                }
                if role == "user" {
                    if let Some(elements) = message.get("grabbedElements").filter(|v| v.as_array().is_some()) {
                        copy.insert("grabbedElements", elements.clone());
                    }
                    if let Some(skill) = message.get("skill").and_then(parse_skill_provenance_v1) {
                        copy.insert(
                            "skill",
                            aiden_json::json!({ "version": 1, "name": skill.name, "source": skill.source }),
                        );
                    }
                    if let Some(notice) = crate::message_fields::parse_agent_notice_v1(message.get("notice")) {
                        copy.insert("notice", notice);
                    }
                    if as_str(message, "inputSource") == Some("voice") {
                        copy.insert("inputSource", "voice".into());
                    }
                    if let Some(mark) = crate::message_fields::parse_hook_blocked_prompt(message.get("hookBlocked")) {
                        copy.insert("hookBlocked", mark);
                    }
                } else {
                    if let Some(placements) =
                        crate::image_placements::parse_chat_image_placements(message.get("imagePlacements"))
                    {
                        copy.insert("imagePlacements", Value::Array(placements));
                    }
                    if let Some(visuals) = message.get("uiVisuals").filter(|v| v.as_array().is_some()) {
                        copy.insert("uiVisuals", visuals.clone());
                    }
                    if let Some(failure) = parse_provider_failure_v1(message.get("providerFailure")) {
                        copy.insert("providerFailure", failure.to_value());
                    }
                    let remapped = remap_html_artifacts(message, &new_chat_id);
                    if let Some((artifacts, placements, snapshots)) = remapped {
                        if let Some(artifacts) = artifacts {
                            copy.insert("htmlArtifacts", artifacts);
                        }
                        if let Some(placements) = placements {
                            copy.insert("htmlArtifactPlacements", placements);
                        }
                        if let Some(snapshots) = snapshots {
                            copy.insert("visualSnapshots", snapshots);
                        }
                    }
                }
                source_message_ids.push(as_str(message, "id").unwrap_or_default().to_owned());
                copied_messages.push(Value::Object(copy));
            }

            let now = self.now();
            let mut chat = Object::new();
            chat.insert("id", new_chat_id.clone().into());
            chat.insert("title", title.into());
            chat.insert("workspaceId", target_workspace.into());
            if let Some(bot) = as_str(&source, "botId").filter(|bot| !bot.is_empty()) {
                chat.insert("botId", bot.into());
            }
            if let Some(provider) = metadata.provider_id.clone() {
                chat.insert("providerId", provider.into());
            }
            if let Some(model) = metadata.model.clone() {
                chat.insert("model", model.into());
            }
            if let Some((message_id, position)) = input.fork_at
                && source.get("botId").is_none()
            {
                let mut lineage = Object::new();
                lineage.insert("chatId", input.source_chat_id.into());
                lineage.insert("messageId", message_id.into());
                lineage.insert("position", position.into());
                lineage.insert("at", now.into());
                if let Some(fork_summary) = input.fork_summary.as_ref() {
                    let last = copied_messages
                        .last()
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let mut summary = Object::new();
                    summary.insert("state", "pending".into());
                    summary.insert("afterMessageId", last.into());
                    if let Some(instructions) = fork_summary.instructions {
                        summary.insert("instructions", instructions.into());
                    }
                    lineage.insert("summary", Value::Object(summary));
                }
                chat.insert("forkedFrom", Value::Object(lineage));
            }
            chat.insert("createdAt", now.into());
            chat.insert("updatedAt", now.into());
            chat.insert("messages", Value::Array(copied_messages));

            if let Some(before_install) = input.before_install {
                before_install(&chat, &source_message_ids)?;
            }
            let no_fence = || Ok(());
            let assert_current: &dyn Fn() -> Result<()> = match input.assert_current {
                Some(fence) => fence,
                None => &no_fence,
            };
            self.install_new_chat(inner, chat, assert_current)
        })
    }

    /// `updateForkSummary(id, next)`: settle a fork's summary.
    ///
    /// The callback receives the stored summary and chat and returns [`ForkSummaryUpdate`]:
    /// `Refuse` leaves the chat untouched (`null` in TS), `Clear` removes the summary, and
    /// `Set` stores it. Returns `None` when the chat has no fork lineage.
    pub fn update_fork_summary(
        &self,
        id: &str,
        next: &dyn Fn(Option<&Value>, &Object) -> ForkSummaryUpdate,
    ) -> Result<Option<Object>> {
        self.shared(&[id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else {
                return Ok(None);
            };
            let Some(lineage) = chat.get("forkedFrom").and_then(Value::as_object).cloned() else {
                return Ok(None);
            };
            let update = next(lineage.get("summary"), &chat);
            let summary = match update {
                ForkSummaryUpdate::Refuse => return Ok(None),
                ForkSummaryUpdate::Clear => None,
                ForkSummaryUpdate::Set(summary) => Some(summary),
            };
            let mut lineage = lineage;
            lineage.remove("summary");
            if let Some(summary) = summary {
                lineage.insert("summary", summary);
            }
            chat.insert("forkedFrom", Value::Object(lineage));
            chat.insert("updatedAt", self.now().into());
            let no_fence = || Ok(());
            self.write_chat_and_meta(inner, &mut chat, &no_fence)?;
            Ok(Some(chat))
        })
    }

    /// Moves `id` to `workspace_id`, clearing `ephemeral` and updating both its chat file and index metadata.
    pub fn move_to_workspace(&self, id: &str, workspace_id: &str) -> Result<Option<Object>> {
        self.shared(&[id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else {
                return Ok(None);
            };
            chat.insert("workspaceId", workspace_id.into());
            chat.remove("ephemeral");
            chat.insert("updatedAt", self.now().into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(Some(chat))
        })
    }

    /// `updateUiVisualState(chatId, messageId, visualId, state)`: updates a native visual's
    /// local state in place and persists it. Returns `false` if chat/message/visual is missing
    /// or not an assistant message or state is invalid.
    pub fn update_ui_visual_state(
        &self,
        chat_id: &str,
        message_id: &str,
        visual_id: &str,
        state: &Value,
    ) -> Result<bool> {
        if aiden_genui_core::aiden_ui::parse_aiden_ui_state(state).is_none() {
            return Ok(false);
        }
        self.shared(&[chat_id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, chat_id, Policy::Owner)? else {
                return Ok(false);
            };
            let Some(Value::Array(messages)) = chat.get_mut("messages") else {
                return Ok(false);
            };
            let mut updated = false;
            for message in messages.iter_mut() {
                let Some(msg_obj) = message.as_object_mut() else { continue };
                if msg_obj.get("id").and_then(Value::as_str) != Some(message_id)
                    || msg_obj.get("role").and_then(Value::as_str) != Some("assistant")
                {
                    continue;
                }
                if let Some(Value::Array(visuals)) = msg_obj.get_mut("uiVisuals") {
                    for visual in visuals.iter_mut() {
                        if let Some(vis_obj) = visual.as_object_mut()
                            && vis_obj.get("id").and_then(Value::as_str) == Some(visual_id)
                        {
                            vis_obj.insert("state", state.clone());
                            updated = true;
                            break;
                        }
                    }
                }
                break;
            }
            if !updated {
                return Ok(false);
            }
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(true)
        })
    }

    /// Attaches or updates the persisted `subagents` reference on the latest assistant message.
    pub fn attach_latest_assistant_subagents(&self, chat_id: &str, reference: &Value) -> Result<bool> {
        self.shared(&[chat_id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, chat_id, Policy::Owner)? else {
                return Ok(false);
            };
            let Some(Value::Array(messages)) = chat.get_mut("messages") else {
                return Ok(false);
            };
            let Some(msg_obj) = messages
                .iter_mut()
                .rev()
                .find_map(|m| m.as_object_mut().filter(|o| o.get("role").and_then(Value::as_str) == Some("assistant")))
            else {
                return Ok(false);
            };
            msg_obj.insert("subagents", reference.clone());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(true)
        })
    }

    /// `setPromptHookBlock(chatId, messageId, reason)`: marks a user message as refused by a
    /// `UserPromptSubmit` hook (`reason` set, already bounded by the caller) or clears that mark
    /// (`None`). Returns whether it changed.
    // NOTE R-hooksgoals: additive, for the turn path's prompt-intake hooks.
    pub fn set_prompt_hook_block(&self, chat_id: &str, message_id: &str, reason: Option<&str>) -> Result<bool> {
        self.shared(&[chat_id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, chat_id, Policy::Owner)? else {
                return Ok(false);
            };
            let Some(Value::Array(messages)) = chat.get_mut("messages") else {
                return Ok(false);
            };
            let Some(message) = messages.iter_mut().filter_map(Value::as_object_mut).find(|m| {
                m.get("id").and_then(Value::as_str) == Some(message_id)
                    && m.get("role").and_then(Value::as_str) == Some("user")
            }) else {
                return Ok(false);
            };
            match reason {
                None => {
                    if message.remove("hookBlocked").is_none() {
                        return Ok(false);
                    }
                }
                Some(reason) => {
                    let mut mark = Object::new();
                    mark.insert("reason", Value::from(reason));
                    message.insert("hookBlocked", Value::Object(mark));
                }
            }
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(true)
        })
    }

    /// `addVisualSnapshots(chatId, messageId, entries)`: attaches reserved visual snapshot images
    /// to an assistant message, replacing any earlier snapshot for the same `visualId`.
    pub fn add_visual_snapshots(&self, chat_id: &str, message_id: &str, entries: &[(&str, Value)]) -> Result<bool> {
        if entries.is_empty() {
            return Ok(false);
        }
        self.shared(&[chat_id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, chat_id, Policy::Owner)? else {
                return Ok(false);
            };
            let Some(Value::Array(messages)) = chat.get_mut("messages") else {
                return Ok(false);
            };
            let mut changed = false;
            for message in messages.iter_mut() {
                let Some(msg_obj) = message.as_object_mut() else { continue };
                if msg_obj.get("id").and_then(Value::as_str) != Some(message_id)
                    || msg_obj.get("role").and_then(Value::as_str) != Some("assistant")
                {
                    continue;
                }
                // Collect known visual ids on this assistant message (uiVisuals[].id + htmlArtifacts[].mediaId).
                let mut known_visuals = std::collections::HashSet::new();
                if let Some(Value::Array(visuals)) = msg_obj.get("uiVisuals") {
                    for v in visuals {
                        if let Some(id) = v.get("id").and_then(Value::as_str) {
                            known_visuals.insert(id.to_owned());
                        }
                    }
                }
                if let Some(Value::Array(artifacts)) = msg_obj.get("htmlArtifacts") {
                    for a in artifacts {
                        if let Some(id) = a.get("mediaId").and_then(Value::as_str) {
                            known_visuals.insert(id.to_owned());
                        }
                    }
                }
                let mut attachments: Vec<Value> =
                    msg_obj.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
                let mut refs: Vec<aiden_genui_core::visual_snapshots::VisualSnapshotRefV1> = msg_obj
                    .get("visualSnapshots")
                    .and_then(aiden_genui_core::visual_snapshots::parse_visual_snapshots)
                    .unwrap_or_default();

                for (visual_id, attachment) in entries {
                    if !known_visuals.contains(*visual_id) {
                        continue;
                    }
                    let Some(att_id) = attachment.get("id").and_then(Value::as_str) else { continue };
                    if !aiden_genui_core::visual_snapshots::is_visual_snapshot_attachment_id(att_id) {
                        continue;
                    }
                    // Validate attachment via safe_stored_attachments on a single-element array.
                    let Some(mut parsed_att) =
                        crate::message_fields::safe_stored_attachments(Some(&Value::Array(vec![attachment.clone()])))
                    else {
                        continue;
                    };
                    let Some(valid_att) = parsed_att.pop() else { continue };

                    // Remove any previous snapshot for this visualId.
                    if let Some(prev_idx) = refs.iter().position(|r| r.visual_id == *visual_id) {
                        let prev = refs.remove(prev_idx);
                        attachments
                            .retain(|a| a.get("id").and_then(Value::as_str) != Some(prev.attachment_id.as_str()));
                    }
                    if attachments.len() >= crate::chat_artifacts::MAX_ATTACHMENTS_PER_MESSAGE {
                        continue;
                    }
                    attachments.push(valid_att);
                    refs.push(aiden_genui_core::visual_snapshots::VisualSnapshotRefV1 {
                        visual_id: (*visual_id).to_owned(),
                        attachment_id: att_id.to_owned(),
                    });
                    changed = true;
                }
                if changed {
                    msg_obj.insert("attachments", Value::Array(attachments));
                    msg_obj.insert("visualSnapshots", Value::Array(refs.into_iter().map(|r| r.to_value()).collect()));
                }
                break;
            }
            if !changed {
                return Ok(false);
            }
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(true)
        })
    }

    /// Promotes an ephemeral Quick Chat to a regular sidebar chat (`chats:promoteEphemeral`).
    pub fn promote_ephemeral(&self, id: &str) -> Result<Option<Object>> {
        self.shared(&[id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else {
                return Ok(None);
            };
            // `promoteEphemeralChat`: a chat that is not ephemeral is returned unchanged.
            if chat.get("ephemeral").and_then(Value::as_bool) != Some(true) {
                return Ok(Some(chat));
            }
            chat.remove("ephemeral");
            chat.insert("updatedAt", self.now().into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(Some(chat))
        })
    }

    /// `promoteEphemeralChat(id, assertAllowed)`: [`Self::promote_ephemeral`] with the authority
    /// fence run against the stored chat before anything changes.
    pub fn promote_ephemeral_if(&self, id: &str, assert_current: ChatFence<'_>) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            assert_current(&chat)?;
            if chat.get("ephemeral").and_then(Value::as_bool) != Some(true) {
                return Ok(chat);
            }
            chat.remove("ephemeral");
            chat.insert("updatedAt", self.now().into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    /// `moveEmptyChatToWorkspace(id, workspaceId, assertCurrent)`: [`Self::move_empty_chat_to_workspace`]
    /// with the authority fence run against the stored chat.
    pub fn move_empty_chat_to_workspace_if(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatFence<'_>,
    ) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            assert_current(&chat)?;
            if chat.get("messages").and_then(Value::as_array).is_some_and(|m| !m.is_empty()) {
                return Err(ChatStoreError::refused("Only a new chat can change workspaces."));
            }
            chat.insert("workspaceId", workspace_id.into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }

    /// `attachChatToWorkspace(id, workspaceId, assertCurrent)`: moves a chat with its history,
    /// clearing `ephemeral`, after the authority fence passes against the stored chat.
    pub fn attach_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatFence<'_>,
    ) -> Result<Object> {
        self.shared(&[id], true, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?.ok_or_else(|| ChatStoreError::not_found(id))?;
            assert_current(&chat)?;
            chat.insert("workspaceId", workspace_id.into());
            chat.remove("ephemeral");
            chat.insert("updatedAt", self.now().into());
            self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            Ok(chat)
        })
    }
}

/// `MAX_CHAT_TITLE_CHARS` (`renderer/shared/chat-copy-contract.ts`).
const MAX_CHAT_TITLE_CHARS: usize = 120;

/// `parseForkSuffix`: the `n` of a trailing ` (fork)` / ` (fork n)` suffix (`(fork)` is 1).
fn fork_suffix(title: &str) -> Option<(usize, u64)> {
    let body = title.strip_suffix(')')?;
    let at = body.rfind(" (fork")?;
    let rest = &body[at + " (fork".len()..];
    let n = if rest.is_empty() {
        1
    } else {
        let digits = rest.strip_prefix(' ')?;
        if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()?
    };
    Some((at, n))
}

/// `forkTitleBase`: the title a fork suffix was appended to.
fn fork_title_base(title: &str) -> String {
    let stripped = fork_suffix(title).map_or(title, |(at, _)| &title[..at]);
    let base = trim(stripped);
    if !base.is_empty() {
        return base.to_owned();
    }
    let whole = trim(title);
    if whole.is_empty() { "Chat".to_owned() } else { whole.to_owned() }
}

/// `nextForkTitle`: `Title (fork)`, then `Title (fork 2)`, numbered past the highest sibling fork.
pub fn next_fork_title<'a>(source_title: &str, existing: impl IntoIterator<Item = &'a str>) -> String {
    let base = fork_title_base(source_title);
    let mut highest = 0u64;
    for title in existing {
        let Some((_, n)) = fork_suffix(title) else { continue };
        let sibling_base = fork_title_base(title);
        let truncated = title.chars().count() >= MAX_CHAT_TITLE_CHARS && base.starts_with(&sibling_base);
        if sibling_base != base && !truncated {
            continue;
        }
        highest = highest.max(n);
    }
    let suffix = if highest == 0 { " (fork)".to_owned() } else { format!(" (fork {})", highest + 1) };
    let max_base = MAX_CHAT_TITLE_CHARS.saturating_sub(suffix.chars().count()).max(1);
    format!("{}{suffix}", base.chars().take(max_base).collect::<String>())
}

/// Optional concurrency guard passed to [`ChatStore::remove_if`].
pub type RemoveGuard<'a> = &'a dyn Fn(Option<&Object>) -> Result<()>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_names_match_only_the_ts_patterns() {
        let uuid = "00000000-0000-4000-8000-000000000001";
        assert!(is_crash_left_stage(&format!(".index.json.{uuid}.index-write.tmp")));
        assert!(is_crash_left_stage(&format!(".index.json.{uuid}.chat-delete.tmp")));
        assert!(is_crash_left_stage(&format!(".chat-1.json.{uuid}.chat-write.tmp")));
        assert!(!is_crash_left_stage(&format!(".chat-1.json.{uuid}.corrupt")));
        assert!(is_quarantined_payload(&format!(".chat-1.json.{uuid}.corrupt")));
        assert!(!is_crash_left_stage(".index.json.not-a-uuid.index-write.tmp"));
        assert_eq!(transaction_id(".chat-transaction.abc.pending"), Some("abc"));
        assert_eq!(transaction_id(".chat-transaction..pending"), None);
    }
}
