//! Ports the two-file index shared by `main/services/{generative-ui,display-image}-artifact-store.ts`.
//!
//! `<name>-v2.json` lists the artifacts and `<name>-blobs/<sha256>.<extension>` holds each payload,
//! so a change to the list does not rewrite every payload. `<name>.json` is the older list with the
//! payloads inline. It is still read and trimmed but never gets new rows or keys, so an older app
//! can keep reading it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_fs::blob_folder::is_sha256_name;
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_fs::read::read_regular_file;
use aiden_fs::store::{DataStore, DataStoreOptions, PublicationReceipt, PublicationState, RootResolver};
use aiden_fs::{BlobFolder, StoreError};
use aiden_json::{Object, Value};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

const MAX_INDEX_BYTES: u64 = 48 * 1024 * 1024;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Where a row keeps its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Payload {
    /// In the row: the older list, version 1.
    Inline,
    /// In the blob folder, by hash: the current list, version 2.
    Blob,
}

impl Payload {
    pub(crate) fn version(self) -> f64 {
        match self {
            Self::Inline => 1.0,
            Self::Blob => 2.0,
        }
    }
}

/// One artifact row.
pub(crate) trait ArtifactRow: Clone + Send + Sync + 'static {
    /// Read a row that keeps its payload in `payload` and is marked as `version`.
    fn parse(value: &Value, payload: Payload, version: f64) -> Option<Self>;
    fn to_value(&self) -> Value;
    fn media_id(&self) -> &str;
    /// The payload's hash, when it is in the blob folder.
    fn blob(&self) -> Option<&str>;
    /// Whether one list may hold these rows.
    fn fit(rows: &[Self]) -> bool;
    /// Take what `other`, a row with the same id, knows. `false` when they are different artifacts.
    fn merge(&mut self, other: &Self) -> bool;
}

/// One list file.
#[derive(Debug, Clone)]
pub(crate) struct Index<R> {
    payload: Payload,
    pub(crate) revision: u64,
    pub(crate) rows: Vec<R>,
}

impl<R: ArtifactRow> Index<R> {
    fn empty(payload: Payload) -> Self {
        Self { payload, revision: 0, rows: Vec::new() }
    }

    fn parse(value: &Value, payload: Payload) -> Option<Self> {
        let (revision, rows) = parse_rows(value, payload, |row| R::parse(row, payload, payload.version()))?;
        Some(Self { payload, revision, rows })
    }
}

/// The revision and rows of a list, unless anything in it is unexpected.
fn parse_rows<R: ArtifactRow>(
    value: &Value,
    payload: Payload,
    parse: impl Fn(&Value) -> Option<R>,
) -> Option<(u64, Vec<R>)> {
    if !has_exact_keys(value, &["version", "revision", "records"], &[]) {
        return None;
    }
    let number = |key: &str| value.get(key).and_then(Value::as_f64);
    if number("version") != Some(payload.version()) {
        return None;
    }
    let revision = number("revision").filter(|n| n.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(n))?;
    let rows: Vec<R> = value.get("records")?.as_array()?.iter().map(parse).collect::<Option<_>>()?;
    let mut ids = HashSet::new();
    (R::fit(&rows) && rows.iter().all(|row| ids.insert(row.media_id()))).then_some(())?;
    Some((revision as u64, rows))
}

impl<R: ArtifactRow> Serialize for Index<R> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = Object::new();
        object.insert("version", Value::from(self.payload.version()));
        object.insert("revision", Value::from(self.revision as f64));
        object.insert("records", Value::Array(self.rows.iter().map(R::to_value).collect()));
        object.serialize(serializer)
    }
}

impl<'de, R: ArtifactRow> Deserialize<'de> for Index<R> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::parse(&value, Payload::Blob)
            .or_else(|| Self::parse(&value, Payload::Inline))
            .ok_or_else(|| de::Error::custom("not an artifact index"))
    }
}

/// `hasExactKeys(value, required, optional)`.
pub(crate) fn has_exact_keys(value: &Value, required: &[&str], optional: &[&str]) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.keys().map(String::as_str).all(|key| required.contains(&key) || optional.contains(&key))
        && required.iter().all(|key| object.contains_key(key))
}

/// `String.length`.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `boundedIdentity`: a non-empty, trimmed, control-free identity of at most 256 UTF-16 units.
pub fn bounded_identity(value: &str) -> bool {
    !value.is_empty()
        && utf16_len(value) <= 256
        && aiden_shared::js::trim(value) == value
        && !value.chars().any(|ch| (ch as u32) <= 0x1f || ch == '\u{7f}')
}

/// The fields both kinds of artifact row share.
pub(crate) struct RowHead {
    pub(crate) chat_id: String,
    pub(crate) generation_id: String,
    pub(crate) model: Option<String>,
    pub(crate) staged_at: f64,
}

/// The shared fields of a row marked `version` with exactly these keys besides them.
pub(crate) fn parse_head(value: &Value, version: f64, keys: &[&str]) -> Option<RowHead> {
    let required: Vec<&str> = ["version", "chatId", "generationId", "stagedAt"].iter().chain(keys).copied().collect();
    if !has_exact_keys(value, &required, &["model"]) || value.get("version").and_then(Value::as_f64) != Some(version) {
        return None;
    }
    let identity = |key: &str| value.get(key).and_then(Value::as_str).filter(|id| bounded_identity(id));
    let model = match value.get("model") {
        None => None,
        Some(model) => Some(model.as_str().filter(|model| utf16_len(model) <= 512)?.to_owned()),
    };
    Some(RowHead {
        chat_id: identity("chatId")?.to_owned(),
        generation_id: identity("generationId")?.to_owned(),
        model,
        staged_at: value.get("stagedAt").and_then(Value::as_f64).filter(|at| at.is_finite() && *at >= 0.0)?,
    })
}

/// The payload hash at `key`.
pub(crate) fn parse_hash(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|hash| is_sha256_name(hash)).map(str::to_owned)
}

/// Both lists and the payload folder of one artifact kind. The owner keeps it behind one lock, so a
/// sweep never meets a payload that is about to be listed.
pub(crate) struct ArtifactFiles<R: ArtifactRow> {
    /// `<name>.json`.
    pub(crate) older: DataStore<Index<R>>,
    /// `<name>-v2.json`.
    pub(crate) current: DataStore<Index<R>>,
    root: RootResolver,
    filename: String,
    extension: &'static str,
    invalid_folder: &'static str,
    /// Payloads whose row may or may not have reached the disk. They are kept until a restart
    /// reads the list again.
    uncertain: HashSet<String>,
}

impl<R: ArtifactRow> ArtifactFiles<R> {
    /// `invalid_folder` is the error for a payload folder that is a link or a file.
    pub(crate) fn new(
        root: RootResolver,
        filename: &str,
        extension: &'static str,
        invalid_folder: &'static str,
    ) -> Self {
        Self {
            older: open(&root, filename, Payload::Inline),
            current: open(&root, filename, Payload::Blob),
            root,
            filename: filename.to_owned(),
            extension,
            invalid_folder,
            uncertain: HashSet::new(),
        }
    }

    /// Open one list again, after its file was moved away.
    pub(crate) fn reopen(&mut self, payload: Payload) {
        *self.list_mut(payload) = open(&self.root, &self.filename, payload);
    }

    pub(crate) fn list(&self, payload: Payload) -> &DataStore<Index<R>> {
        match payload {
            Payload::Inline => &self.older,
            Payload::Blob => &self.current,
        }
    }

    fn list_mut(&mut self, payload: Payload) -> &mut DataStore<Index<R>> {
        match payload {
            Payload::Inline => &mut self.older,
            Payload::Blob => &mut self.current,
        }
    }

    /// Every row of both lists, older first.
    pub(crate) fn rows(&self) -> Result<Vec<R>, StoreError> {
        let mut rows = self.older.load_shared()?.rows.clone();
        rows.extend_from_slice(&self.current.load_shared()?.rows);
        Ok(rows)
    }

    fn blobs(&self) -> Result<BlobFolder, StoreError> {
        BlobFolder::beside(&self.older.path()?, self.extension, is_sha256_name).map_err(|error| match error {
            StoreError::UnsafeStorage(_) => StoreError::other(self.invalid_folder),
            error => error,
        })
    }

    /// The payload with this hash, unless it is missing or was changed.
    pub(crate) fn payload(&self, hash: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.blobs().ok()?.read_hashed(hash, max_bytes)
    }

    /// Write the payloads, then let `list` add their rows to the current list. It also gets the
    /// older list's rows, for limits that cover both. A payload no row names is deleted again.
    pub(crate) fn publish<T>(
        &mut self,
        payloads: &[(&str, &[u8])],
        list: impl FnOnce(&[R], &mut Index<R>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let blobs = self.blobs()?;
        let mut receipt = PublicationReceipt::default();
        let result = payloads.iter().try_for_each(|(hash, bytes)| blobs.create_hashed(hash, bytes)).and_then(|()| {
            let older = self.older.load_shared()?;
            self.current.update(|index| list(&older.rows, index), &|| true, Some(&mut receipt))
        });
        if result.is_err() && receipt.state == PublicationState::Uncertain {
            self.uncertain.extend(payloads.iter().map(|(hash, _)| (*hash).to_owned()));
        }
        self.sweep();
        result
    }

    /// Change the rows `matches` picks, writing only a list that has one.
    pub(crate) fn change(&self, matches: impl Fn(&R) -> bool, change: impl Fn(&mut R)) -> Result<(), StoreError> {
        for list in [&self.current, &self.older] {
            if list.load_shared()?.rows.iter().any(&matches) {
                list.mutate(|index| {
                    index.rows.iter_mut().filter(|row| matches(row)).for_each(&change);
                    index.revision += 1;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// Drop the rows `matches` picks and their payloads, writing only a list that has one.
    pub(crate) fn remove(&self, matches: impl Fn(&R) -> bool) -> Result<(), StoreError> {
        for list in [&self.current, &self.older] {
            if list.load_shared()?.rows.iter().any(&matches) {
                list.mutate(|index| {
                    index.rows.retain(|row| !matches(row));
                    index.revision += 1;
                    Ok(())
                })?;
                self.sweep();
            }
        }
        Ok(())
    }

    /// Delete the payloads no row names. A failure leaves them for the next sweep.
    fn sweep(&self) {
        let (Ok(blobs), Ok(index)) = (self.blobs(), self.current.load_shared()) else { return };
        let listed: HashSet<&str> = index.rows.iter().filter_map(R::blob).collect();
        blobs.sweep(|hash| listed.contains(hash) || self.uncertain.contains(hash));
    }

    /// Move rows an interim app version put in the older list, with their payload already in the
    /// folder, to the current list. Rows that conflict or do not fit stay where they are, which
    /// leaves the older list unsupported.
    pub(crate) fn move_interim_rows(&self) -> Result<(), StoreError> {
        let path = self.older.path()?;
        let Some(raw) = read_regular_file(&path, Some(MAX_INDEX_BYTES), None)
            .ok()
            .and_then(|raw| aiden_json::parse_bytes(&raw).ok())
        else {
            return Ok(());
        };
        let either = |row: &Value| {
            let version = Payload::Inline.version();
            R::parse(row, Payload::Inline, version).or_else(|| R::parse(row, Payload::Blob, version))
        };
        let Some((revision, rows)) = parse_rows(&raw, Payload::Inline, either) else { return Ok(()) };
        let (interim, inline): (Vec<R>, Vec<R>) = rows.into_iter().partition(|row| row.blob().is_some());
        if interim.is_empty() {
            return Ok(());
        }
        self.current.load_shared()?;
        if self.current.loaded_from_corrupt_file()? || self.current.loaded_from_unsafe_file()? {
            return Ok(());
        }
        self.current.mutate(|index| {
            for row in interim {
                let Some(listed) = index.rows.iter_mut().find(|listed| listed.media_id() == row.media_id()) else {
                    index.rows.push(row);
                    continue;
                };
                if !listed.merge(&row) {
                    return Err(StoreError::other("An interim artifact row conflicts with the current list."));
                }
            }
            if !R::fit(&index.rows) {
                return Err(StoreError::other("Interim artifact rows do not fit in the current list."));
            }
            index.revision += 1;
            Ok(())
        })?;
        // The list's own store refuses to replace a file it finds unsupported.
        let cleaned = Index { payload: Payload::Inline, revision: revision + 1, rows: inline };
        let text = format!("{}\n", aiden_fs::store::json_text(&cleaned, true)?);
        let options = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() };
        write_file_atomic(&path, text.as_bytes(), options)
    }

    /// The path of one list.
    pub(crate) fn path(&self, payload: Payload) -> Result<PathBuf, StoreError> {
        self.list(payload).path()
    }
}

fn open<R: ArtifactRow>(root: &RootResolver, filename: &str, payload: Payload) -> DataStore<Index<R>> {
    let filename = match payload {
        Payload::Inline => filename.to_owned(),
        Payload::Blob => format!("{}-v2.json", filename.strip_suffix(".json").unwrap_or(filename)),
    };
    let options = DataStoreOptions::<Index<R>> {
        max_bytes: Some(MAX_INDEX_BYTES),
        file_mode: Some(0o600),
        compact: true,
        normalize: Some(Arc::new(move |value| Index::parse(value, payload).unwrap_or_else(|| Index::empty(payload)))),
        is_safe: Some(Arc::new(move |value| Index::<R>::parse(value, payload).is_some())),
        reject_corrupt_write: true,
        reject_unsafe_write: true,
        ..Default::default()
    };
    DataStore::new(filename, Index::empty(payload), root.clone(), options)
}
