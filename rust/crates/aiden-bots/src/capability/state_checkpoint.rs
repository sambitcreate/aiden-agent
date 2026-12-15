//! Signed two-phase rollback checkpoint: `main/services/bot-capability-state-checkpoint.ts`.

use std::any::Any;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::{IdSource, RandomIds};
use serde_json::{Map, Value};

use crate::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use crate::capability::errors::BotCapabilityCommitUncertainError;
use crate::capability::shared::{
    CapResult, CapabilityError, hex_decode, hex_encode, hmac_sha256, sha256_hex, timing_safe_equal,
};
use crate::capability::store_core::{BotCapabilityState, bot_capability_state_to_value, parse_bot_capability_state};
use crate::capability_key_store::BotCapabilityOpaqueKeyStore;

const VERSION: i64 = 1;
/// The checkpoint head file name.
pub const BOT_CAPABILITY_STATE_HEAD_FILE: &str = "bot-capability-state-head.json";
const MAX_BYTES: usize = 1_024;
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const MAC_DOMAIN: &str = "aiden.bot-capability-state-head.v1\0";

fn unavailable(message: &str) -> CapabilityError {
    CapabilityError::Unavailable(message.to_owned())
}

fn current_uid() -> u32 {
    use aiden_fs::private::{RealStorageIo, StorageIo};
    RealStorageIo.uid()
}

/// `BotCapabilityStateCheckpoint`.
pub trait BotCapabilityStateCheckpoint: Send + Sync {
    /// Initialize and reconcile the protected state.
    fn initialize(&self, state: &BotCapabilityState, state_file_present: bool) -> CapResult<()>;
    /// Commit a transition, running `publish` inside the two-phase checkpoint.
    fn commit(
        &self,
        previous: &BotCapabilityState,
        next: &BotCapabilityState,
        publish: &mut dyn FnMut() -> CapResult<Box<dyn Any + Send>>,
    ) -> CapResult<Box<dyn Any + Send>>;
}

/// `BotCapabilityInitialBootstrapDisposition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotCapabilityInitialBootstrapDisposition {
    /// Clean profile.
    Clean,
    /// Legacy profile eligible for one-time bootstrap.
    Legacy,
    /// Unknown inventory; fail closed.
    Deny,
}

/// `BotCapabilityPersistence`.
pub trait BotCapabilityPersistence: Send + Sync {
    /// Load the current state.
    fn load(&self) -> CapResult<BotCapabilityState>;
    /// Save the whole state.
    fn save(&self, next: &BotCapabilityState, is_current: &dyn Fn() -> bool) -> CapResult<()>;
    /// Read-modify-write update.
    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut BotCapabilityState) -> CapResult<Box<dyn Any + Send>>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<Box<dyn Any + Send>>;
    /// Whether the cached load came from a corrupt file.
    fn loaded_from_corrupt_file(&self) -> CapResult<bool>;
    /// Whether the cached load came from an unsafe file.
    fn loaded_from_unsafe_file(&self) -> CapResult<bool>;
    /// The exact cached disk bytes, or `None` when absent.
    fn loaded_disk_contents(&self) -> CapResult<Option<Vec<u8>>>;
}

/// Box a value for `BotCapabilityPersistence` generic returns.
pub fn boxed_any<T: Send + 'static>(value: T) -> Box<dyn Any + Send> {
    Box::new(value)
}

/// Unbox a value returned by `BotCapabilityPersistence`.
pub fn unbox_any<T: 'static>(value: Box<dyn Any + Send>) -> Option<T> {
    value.downcast::<T>().ok().map(|boxed| *boxed)
}

#[derive(Debug, Clone)]
enum StateHead {
    Committed {
        version: i64,
        phase: String,
        sequence: i64,
        digest: String,
        mac: String,
    },
    Pending {
        version: i64,
        phase: String,
        previous_sequence: i64,
        previous_digest: String,
        next_sequence: i64,
        next_digest: String,
        mac: String,
    },
}

impl StateHead {
    fn phase(&self) -> &'static str {
        match self {
            Self::Committed { .. } => "committed",
            Self::Pending { .. } => "pending",
        }
    }

    fn mac(&self) -> &str {
        match self {
            Self::Committed { mac, .. } | Self::Pending { mac, .. } => mac,
        }
    }

    fn unsigned_json(&self) -> String {
        let mut map = Map::new();
        match self {
            Self::Committed { version, phase, sequence, digest, .. } => {
                map.insert("version".to_owned(), Value::Number((*version).into()));
                map.insert("phase".to_owned(), Value::String(phase.clone()));
                map.insert("sequence".to_owned(), Value::Number((*sequence).into()));
                map.insert("digest".to_owned(), Value::String(digest.clone()));
            }
            Self::Pending {
                version, phase, previous_sequence, previous_digest, next_sequence, next_digest, ..
            } => {
                map.insert("version".to_owned(), Value::Number((*version).into()));
                map.insert("phase".to_owned(), Value::String(phase.clone()));
                map.insert("previousSequence".to_owned(), Value::Number((*previous_sequence).into()));
                map.insert("previousDigest".to_owned(), Value::String(previous_digest.clone()));
                map.insert("nextSequence".to_owned(), Value::Number((*next_sequence).into()));
                map.insert("nextDigest".to_owned(), Value::String(next_digest.clone()));
            }
        }
        serde_json::to_string(&Value::Object(map)).unwrap_or_default()
    }

    fn signed_json(&self) -> String {
        let mut map = Map::new();
        map.insert("version".to_owned(), Value::Number(VERSION.into()));
        map.insert("phase".to_owned(), Value::String(self.phase().to_owned()));
        match self {
            Self::Committed { sequence, digest, mac, .. } => {
                map.insert("sequence".to_owned(), Value::Number((*sequence).into()));
                map.insert("digest".to_owned(), Value::String(digest.clone()));
                map.insert("mac".to_owned(), Value::String(mac.clone()));
            }
            Self::Pending { previous_sequence, previous_digest, next_sequence, next_digest, mac, .. } => {
                map.insert("previousSequence".to_owned(), Value::Number((*previous_sequence).into()));
                map.insert("previousDigest".to_owned(), Value::String(previous_digest.clone()));
                map.insert("nextSequence".to_owned(), Value::Number((*next_sequence).into()));
                map.insert("nextDigest".to_owned(), Value::String(next_digest.clone()));
                map.insert("mac".to_owned(), Value::String(mac.clone()));
            }
        }
        serde_json::to_string(&Value::Object(map)).unwrap_or_default()
    }

    fn sequence_digest(&self) -> Option<(i64, String)> {
        match self {
            Self::Committed { sequence, digest, .. } => Some((*sequence, digest.clone())),
            Self::Pending { .. } => None,
        }
    }
}

fn is_sequence(value: Option<&Value>) -> bool {
    value.and_then(Value::as_i64).is_some_and(|n| (0..=9_007_199_254_740_991).contains(&n))
}

fn is_digest(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn state_digest(state: &BotCapabilityState) -> CapResult<String> {
    let parsed = parse_bot_capability_state(&bot_capability_state_to_value(state))?;
    let value = bot_capability_state_to_value(&parsed);
    let text = serde_json::to_string(&value).map_err(|e| CapabilityError::Message(e.to_string()))?;
    Ok(sha256_hex(text.as_bytes()))
}

fn sign_head(head: StateHead, key: &[u8]) -> StateHead {
    let unsigned = head.unsigned_json();
    let message = format!("{MAC_DOMAIN}{unsigned}");
    let mac = hex_encode(&hmac_sha256(key, &[message.as_bytes()]));
    match head {
        StateHead::Committed { version, phase, sequence, digest, .. } => {
            StateHead::Committed { version, phase, sequence, digest, mac }
        }
        StateHead::Pending {
            version, phase, previous_sequence, previous_digest, next_sequence, next_digest, ..
        } => StateHead::Pending { version, phase, previous_sequence, previous_digest, next_sequence, next_digest, mac },
    }
}

fn verify_mac(head: &StateHead, key: &[u8]) -> CapResult<()> {
    let unsigned = head.unsigned_json();
    let message = format!("{MAC_DOMAIN}{unsigned}");
    let expected = hmac_sha256(key, &[message.as_bytes()]);
    let actual = hex_decode(head.mac()).unwrap_or_default();
    if actual.len() != expected.len() || !timing_safe_equal(&actual, &expected) {
        return Err(unavailable("Bot access rollback checkpoint authentication failed."));
    }
    Ok(())
}

fn parse_head(bytes: &[u8], key: &[u8]) -> CapResult<StateHead> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(unavailable("Bot access rollback checkpoint is invalid."));
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| unavailable("Bot access rollback checkpoint is invalid."))?;
    let Some(map) = value.as_object() else {
        return Err(unavailable("Bot access rollback checkpoint is invalid."));
    };
    if map.get("version").and_then(Value::as_i64) != Some(VERSION) || !is_digest(map.get("mac")) {
        return Err(unavailable("Bot access rollback checkpoint is invalid."));
    }
    let head = match map.get("phase").and_then(Value::as_str) {
        Some("committed") if map.len() == 5 && is_sequence(map.get("sequence")) && is_digest(map.get("digest")) => {
            StateHead::Committed {
                version: VERSION,
                phase: "committed".to_owned(),
                sequence: map.get("sequence").and_then(Value::as_i64).unwrap_or(0),
                digest: map.get("digest").and_then(Value::as_str).unwrap_or("").to_owned(),
                mac: map.get("mac").and_then(Value::as_str).unwrap_or("").to_owned(),
            }
        }
        Some("pending")
            if map.len() == 7
                && is_sequence(map.get("previousSequence"))
                && is_digest(map.get("previousDigest"))
                && is_sequence(map.get("nextSequence"))
                && is_digest(map.get("nextDigest"))
                && map.get("nextSequence").and_then(Value::as_i64).unwrap_or(0)
                    > map.get("previousSequence").and_then(Value::as_i64).unwrap_or(0) =>
        {
            StateHead::Pending {
                version: VERSION,
                phase: "pending".to_owned(),
                previous_sequence: map.get("previousSequence").and_then(Value::as_i64).unwrap_or(0),
                previous_digest: map.get("previousDigest").and_then(Value::as_str).unwrap_or("").to_owned(),
                next_sequence: map.get("nextSequence").and_then(Value::as_i64).unwrap_or(0),
                next_digest: map.get("nextDigest").and_then(Value::as_str).unwrap_or("").to_owned(),
                mac: map.get("mac").and_then(Value::as_str).unwrap_or("").to_owned(),
            }
        }
        _ => return Err(unavailable("Bot access rollback checkpoint is invalid.")),
    };
    verify_mac(&head, key)?;
    Ok(head)
}

fn resolve_absolute(candidate: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn private_root(candidate: &Path) -> CapResult<PathBuf> {
    if !candidate.is_absolute() || resolve_absolute(candidate) == Path::new("/") {
        return Err(unavailable("Bot access rollback checkpoint requires a private absolute root."));
    }
    let requested = resolve_absolute(candidate);
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIRECTORY_MODE)
            .create(&requested)
            .map_err(|e| CapabilityError::Message(e.to_string()))?;
    }
    let info = fs::symlink_metadata(&requested).map_err(|e| CapabilityError::Message(e.to_string()))?;
    if !info.is_dir() || info.file_type().is_symlink() {
        return Err(unavailable("Bot access rollback checkpoint root is not a private directory."));
    }
    if info.uid() != current_uid() {
        return Err(unavailable("Bot access rollback checkpoint root has the wrong owner."));
    }
    fs::set_permissions(&requested, fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE))
        .map_err(|e| CapabilityError::Message(e.to_string()))?;
    fs::canonicalize(&requested).map_err(|e| CapabilityError::Message(e.to_string()))
}

enum HeadReadError {
    NotFound,
    Unavailable(CapabilityError),
    Io(std::io::Error),
}

fn read_private_head(file: &Path) -> Result<Vec<u8>, HeadReadError> {
    let mut handle = match aiden_fs::open_no_follow(file) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(HeadReadError::NotFound),
        Err(error) if matches!(error.raw_os_error(), Some(62 | 40)) => {
            return Err(HeadReadError::Unavailable(unavailable(
                "Bot access rollback checkpoint is not a private regular file.",
            )));
        }
        Err(error) => return Err(HeadReadError::Io(error)),
    };
    let info = handle.metadata().map_err(HeadReadError::Io)?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(HeadReadError::Unavailable(unavailable(
            "Bot access rollback checkpoint is not a private regular file.",
        )));
    }
    if info.uid() != current_uid() {
        return Err(HeadReadError::Unavailable(unavailable("Bot access rollback checkpoint has the wrong owner.")));
    }
    if info.size() == 0 || info.size() as usize > MAX_BYTES {
        return Err(HeadReadError::Unavailable(unavailable("Bot access rollback checkpoint is invalid.")));
    }
    if info.mode() & 0o777 != PRIVATE_FILE_MODE {
        handle.set_permissions(fs::Permissions::from_mode(PRIVATE_FILE_MODE)).map_err(HeadReadError::Io)?;
    }
    let mut bytes = Vec::with_capacity(info.size() as usize);
    handle.read_to_end(&mut bytes).map_err(HeadReadError::Io)?;
    Ok(bytes)
}

fn write_private_head(root: &Path, head: &StateHead) -> CapResult<()> {
    let destination = root.join(BOT_CAPABILITY_STATE_HEAD_FILE);
    let staged = root.join(format!(".{BOT_CAPABILITY_STATE_HEAD_FILE}.{}.tmp", RandomIds.uuid()));
    let bytes = format!("{}\n", head.signed_json());
    let result = (|| -> CapResult<()> {
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(PRIVATE_FILE_MODE)
                .open(&staged)
                .map_err(|e| CapabilityError::Message(e.to_string()))?;
            file.write_all(bytes.as_bytes()).map_err(|e| CapabilityError::Message(e.to_string()))?;
            file.sync_all().map_err(|e| CapabilityError::Message(e.to_string()))?;
        }
        fs::rename(&staged, &destination).map_err(|e| CapabilityError::Message(e.to_string()))?;
        let directory = File::open(root).map_err(|e| CapabilityError::Message(e.to_string()))?;
        directory.sync_all().map_err(|e| CapabilityError::Message(e.to_string()))
    })();
    drop(fs::remove_file(&staged));
    result
}

fn committed_for(state: &BotCapabilityState, key: &[u8]) -> CapResult<StateHead> {
    let digest = state_digest(state)?;
    Ok(sign_head(
        StateHead::Committed {
            version: VERSION,
            phase: "committed".to_owned(),
            sequence: state.sequence,
            digest,
            mac: String::new(),
        },
        key,
    ))
}

fn head_matches_state(sequence: i64, digest: &str, state: &BotCapabilityState) -> CapResult<bool> {
    Ok(state.sequence == sequence && state_digest(state)? == digest)
}

/// Hook fired before or after writing a head.
pub type HeadWriteHook = Arc<dyn Fn(&str) -> CapResult<()> + Send + Sync>;

/// Options for `createBotCapabilityStateCheckpoint`.
pub struct BotCapabilityStateCheckpointOptions {
    /// Private service root resolver.
    pub root: Arc<dyn Fn() -> CapResult<PathBuf> + Send + Sync>,
    /// Opaque key store.
    pub key_store: BotCapabilityOpaqueKeyStore,
    /// Independent rollback anchor.
    pub anchor: Arc<dyn BotCapabilityRollbackAnchor>,
    /// One-way bootstrap marker.
    pub bootstrap_marker: Arc<dyn BotCapabilityBootstrapMarker>,
    /// Independent identity store classification for the one permitted bootstrap.
    pub inspect_initial_bootstrap: Arc<dyn Fn() -> BotCapabilityInitialBootstrapDisposition + Send + Sync>,
    /// Seam before writing a head (`pending` or `committed`).
    pub before_head_write: Option<HeadWriteHook>,
    /// Seam after writing a head.
    pub after_head_write: Option<HeadWriteHook>,
}

struct CheckpointInner {
    options: BotCapabilityStateCheckpointOptions,
    initialized: Mutex<bool>,
    consumed_marker_proof: Mutex<Option<String>>,
}

/// Create the signed two-phase checkpoint.
pub fn create_bot_capability_state_checkpoint(
    options: BotCapabilityStateCheckpointOptions,
) -> Arc<dyn BotCapabilityStateCheckpoint> {
    Arc::new(CheckpointInner { options, initialized: Mutex::new(false), consumed_marker_proof: Mutex::new(None) })
}

struct ReconcileResult {
    root: PathBuf,
    key: Vec<u8>,
    anchor_value: String,
}

impl CheckpointInner {
    fn write(&self, root: &Path, head: &StateHead) -> CapResult<()> {
        if let Some(before) = &self.options.before_head_write {
            before(head.phase())?;
        }
        write_private_head(root, head)?;
        if let Some(after) = &self.options.after_head_write {
            after(head.phase())?;
        }
        Ok(())
    }

    fn load_head(&self, root: &Path, key: &[u8]) -> CapResult<Option<StateHead>> {
        match read_private_head(&root.join(BOT_CAPABILITY_STATE_HEAD_FILE)) {
            Ok(bytes) => Ok(Some(parse_head(&bytes, key)?)),
            Err(HeadReadError::NotFound) => Ok(None),
            Err(HeadReadError::Unavailable(e)) => Err(e),
            Err(HeadReadError::Io(e)) => Err(CapabilityError::Message(e.to_string())),
        }
    }

    fn reconcile(&self, state: &BotCapabilityState, state_file_present: bool) -> CapResult<ReconcileResult> {
        let root = private_root(&(self.options.root)()?)?;
        let consumed_proof =
            self.consumed_marker_proof.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let stored_anchor = self.options.anchor.load().map_err(|e| CapabilityError::Unavailable(e.message))?;
        let initial_marker = match &consumed_proof {
            None => self.options.bootstrap_marker.load().map_err(|e| CapabilityError::Unavailable(e.message))?,
            Some(proof) => {
                if stored_anchor.is_none() {
                    self.options.bootstrap_marker.load().map_err(|e| CapabilityError::Unavailable(e.message))?
                } else {
                    Some(BotCapabilityBootstrapMarkerState {
                        phase: BootstrapMarkerPhase::Consumed,
                        key_proof: proof.clone(),
                    })
                }
            }
        };
        if stored_anchor.is_none()
            && initial_marker.as_ref().is_some_and(|marker| marker.phase == BootstrapMarkerPhase::Consumed)
        {
            return Err(unavailable(
                "Bot access rollback authority is missing after bootstrap was consumed; access remains disabled for repair.",
            ));
        }
        let key_result = self.options.key_store.load_with_metadata();
        let key = key_result.map_err(|e| CapabilityError::Unavailable(e.to_string()))?.0;
        let key_proof = sha256_hex(&key);
        if let Some(marker) = &initial_marker
            && marker.key_proof != key_proof
        {
            return Err(unavailable(
                "Bot access bootstrap marker does not match its installation key; access remains disabled for repair.",
            ));
        }
        let existing = self.load_head(&root, &key)?;
        let Some(stored_anchor_value) = stored_anchor else {
            if state_file_present
                || state.sequence != 0
                || existing.is_some()
                || (initial_marker.is_none()
                    && (self.options.inspect_initial_bootstrap)() == BotCapabilityInitialBootstrapDisposition::Deny)
            {
                return Err(unavailable(
                    "Bot access rollback authority is missing; access remains disabled for repair.",
                ));
            }
            let pending_marker = BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Pending,
                key_proof: key_proof.clone(),
            };
            if initial_marker.is_none() {
                self.options
                    .bootstrap_marker
                    .store(&pending_marker, None)
                    .map_err(|e| CapabilityError::Unavailable(e.message))?;
            }
            let head = committed_for(state, &key)?;
            let anchor_value = head.signed_json();
            self.options.anchor.store(&anchor_value, None).map_err(|e| CapabilityError::Unavailable(e.message))?;
            let consumed = BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Consumed,
                key_proof: key_proof.clone(),
            };
            self.options
                .bootstrap_marker
                .store(&consumed, Some(&pending_marker))
                .map_err(|e| CapabilityError::Unavailable(e.message))?;
            self.write(&root, &head)?;
            *self.consumed_marker_proof.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(key_proof);
            return Ok(ReconcileResult { root, key, anchor_value });
        };
        let anchor = parse_head(stored_anchor_value.as_bytes(), &key)?;
        let anchor_sequence_digest =
            anchor.sequence_digest().ok_or_else(|| unavailable("Bot access rollback authority is not committed."))?;
        let (anchor_sequence, anchor_digest) = anchor_sequence_digest;
        let head: StateHead;
        let mut anchor_value = anchor.signed_json();
        let mut publish_anchor = false;
        if head_matches_state(anchor_sequence, &anchor_digest, state)? {
            head = committed_for(state, &key)?;
        } else if let Some(StateHead::Pending {
            previous_sequence, previous_digest, next_sequence, next_digest, ..
        }) = &existing
            && anchor_sequence == *previous_sequence
            && anchor_digest == *previous_digest
            && head_matches_state(*next_sequence, next_digest, state)?
        {
            head = committed_for(state, &key)?;
            anchor_value = head.signed_json();
            publish_anchor = true;
        } else {
            return Err(unavailable(
                "Bot access state is older than or different from its independent rollback authority.",
            ));
        }
        let pending_marker =
            BotCapabilityBootstrapMarkerState { phase: BootstrapMarkerPhase::Pending, key_proof: key_proof.clone() };
        if initial_marker.is_none() {
            self.options
                .bootstrap_marker
                .store(&pending_marker, None)
                .map_err(|e| CapabilityError::Unavailable(e.message))?;
        }
        if publish_anchor {
            self.options
                .anchor
                .store(&anchor_value, Some(&stored_anchor_value))
                .map_err(|e| CapabilityError::Unavailable(e.message))?;
        }
        if !initial_marker.as_ref().is_some_and(|marker| marker.phase == BootstrapMarkerPhase::Consumed) {
            let consumed = BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Consumed,
                key_proof: key_proof.clone(),
            };
            self.options
                .bootstrap_marker
                .store(&consumed, Some(&pending_marker))
                .map_err(|e| CapabilityError::Unavailable(e.message))?;
        }
        let head_matches_existing = match &existing {
            Some(StateHead::Committed { sequence, digest, .. }) => match &head {
                StateHead::Committed { sequence: hs, digest: hd, .. } => *sequence == *hs && *digest == *hd,
                _ => false,
            },
            _ => false,
        };
        if !head_matches_existing {
            self.write(&root, &head)?;
        }
        *self.consumed_marker_proof.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(key_proof);
        Ok(ReconcileResult { root, key, anchor_value })
    }
}

impl BotCapabilityStateCheckpoint for CheckpointInner {
    fn initialize(&self, state: &BotCapabilityState, state_file_present: bool) -> CapResult<()> {
        self.reconcile(state, state_file_present)?;
        *self.initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        Ok(())
    }

    fn commit(
        &self,
        previous: &BotCapabilityState,
        next: &BotCapabilityState,
        publish: &mut dyn FnMut() -> CapResult<Box<dyn Any + Send>>,
    ) -> CapResult<Box<dyn Any + Send>> {
        if !*self.initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            return Err(unavailable("Bot access rollback protection is not initialized."));
        }
        let current = self.reconcile(previous, true)?;
        let previous_digest = state_digest(previous)?;
        let next_digest = state_digest(next)?;
        if previous.sequence == next.sequence && previous_digest == next_digest {
            return publish();
        }
        if next.sequence <= previous.sequence {
            return Err(unavailable("Bot access commit sequence did not advance monotonically."));
        }
        let pending = sign_head(
            StateHead::Pending {
                version: VERSION,
                phase: "pending".to_owned(),
                previous_sequence: previous.sequence,
                previous_digest,
                next_sequence: next.sequence,
                next_digest,
                mac: String::new(),
            },
            &current.key,
        );
        self.write(&current.root, &pending)?;
        let outcome = (|| -> CapResult<Box<dyn Any + Send>> {
            let result = publish()?;
            let committed = committed_for(next, &current.key)?;
            let anchor_value = committed.signed_json();
            self.options
                .anchor
                .store(&anchor_value, Some(&current.anchor_value))
                .map_err(|e| CapabilityError::Unavailable(e.message))?;
            self.write(&current.root, &committed)?;
            Ok(result)
        })();
        match outcome {
            Ok(result) => Ok(result),
            Err(error) => {
                let uncertain = BotCapabilityCommitUncertainError::new(error.to_string());
                Err(CapabilityError::CommitUncertain(uncertain.message))
            }
        }
    }
}

/// `withBotCapabilityStateCheckpoint`.
pub fn with_bot_capability_state_checkpoint(
    persistence: Arc<dyn BotCapabilityPersistence>,
    checkpoint: Arc<dyn BotCapabilityStateCheckpoint>,
) -> Arc<dyn BotCapabilityPersistence> {
    Arc::new(CheckpointedPersistence {
        persistence,
        checkpoint,
        state: Mutex::new(CheckpointedState { initialized: false, poisoned: false }),
        serial: Mutex::new(()),
    })
}

struct CheckpointedState {
    initialized: bool,
    poisoned: bool,
}

struct CheckpointedPersistence {
    persistence: Arc<dyn BotCapabilityPersistence>,
    checkpoint: Arc<dyn BotCapabilityStateCheckpoint>,
    state: Mutex<CheckpointedState>,
    serial: Mutex<()>,
}

impl CheckpointedPersistence {
    fn ensure_initialized(&self) -> CapResult<BotCapabilityState> {
        {
            let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.poisoned {
                return Err(unavailable(
                    "Bot access is paused after an uncertain commit. Restart Aiden to reconcile it safely.",
                ));
            }
        }
        let state = self.persistence.load()?;
        let initialized = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).initialized;
        if !initialized {
            let present = self.persistence.loaded_disk_contents()?.is_some();
            self.checkpoint.initialize(&state, present)?;
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).initialized = true;
        }
        Ok(state)
    }

    fn mark_poisoned_on(&self, result: &CapResult<Box<dyn Any + Send>>) {
        if matches!(result, Err(CapabilityError::CommitUncertain(_))) {
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).poisoned = true;
        }
    }
}

impl BotCapabilityPersistence for CheckpointedPersistence {
    fn load(&self) -> CapResult<BotCapabilityState> {
        let _guard = self.serial.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_initialized()
    }

    fn save(&self, next: &BotCapabilityState, is_current: &dyn Fn() -> bool) -> CapResult<()> {
        let _guard = self.serial.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.ensure_initialized()?;
        let mut publish = || -> CapResult<Box<dyn Any + Send>> {
            self.persistence.save(next, is_current)?;
            Ok(boxed_any(()))
        };
        let result = self.checkpoint.commit(&previous, next, &mut publish);
        self.mark_poisoned_on(&result);
        result.map(|_| ())
    }

    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut BotCapabilityState) -> CapResult<Box<dyn Any + Send>>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<Box<dyn Any + Send>> {
        let _guard = self.serial.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !is_current() {
            return Err(unavailable("Bot capabilities changed before publication."));
        }
        let previous = self.ensure_initialized()?;
        let mut next = previous.clone();
        let result = mutation(&mut next)?;
        let mut result_slot = Some(result);
        let mut publish = || -> CapResult<Box<dyn Any + Send>> {
            self.persistence.save(&next, is_current)?;
            Ok(boxed_any(()))
        };
        let outcome = self.checkpoint.commit(&previous, &next, &mut publish);
        self.mark_poisoned_on(&outcome);
        outcome?;
        result_slot.take().ok_or_else(|| CapabilityError::Message("missing update result".to_owned()))
    }

    fn loaded_from_corrupt_file(&self) -> CapResult<bool> {
        self.persistence.loaded_from_corrupt_file()
    }

    fn loaded_from_unsafe_file(&self) -> CapResult<bool> {
        self.persistence.loaded_from_unsafe_file()
    }

    fn loaded_disk_contents(&self) -> CapResult<Option<Vec<u8>>> {
        self.persistence.loaded_disk_contents()
    }
}
