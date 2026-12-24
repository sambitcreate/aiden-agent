//! Ports `main/services/data-store.ts` (`schemaVersion`, `lastGoodBackup`).
//!
//! A versioned JSON document both apps write.
//!
//! - A file written by a newer schema version is never touched: this build reads and writes
//!   `<file>.v<N>` beside it instead.
//! - Every write also updates `<file>.last-good`. It replaces a missing or unparseable file, never
//!   one that is too large, unreadable for its permissions, or not a regular file.
//! - A file that could not be read is never overwritten: [`VersionedJsonFile::write`] refuses.
//!
//! The caller owns the parsed value and serializes its own writes.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_json::Value;

use crate::durable::{WriteAtomic, parent_of, sync_directory, write_file_atomic};
use crate::error::{ReadError, StoreError};
use crate::read::{decode_utf8, read_regular_file};

/// What a [`VersionedJsonFile`] accepts.
#[derive(Debug, Clone, Copy)]
pub struct VersionedJsonOptions {
    /// The newest schema version this build writes.
    pub schema_version: i64,
    /// Refuse to read or write more than this many bytes.
    pub max_bytes: u64,
    /// POSIX mode of the file and its backup.
    pub file_mode: u32,
    /// The document's integer schema version, when it has one.
    pub version_of: fn(&Value) -> Option<i64>,
    /// Whether this build understands the document well enough to replace it.
    pub is_safe: fn(&Value) -> bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskState {
    /// Missing, readable, or restored from its backup: writes may replace it.
    Writable,
    /// The file exists and could not be read or parsed.
    Corrupt,
    /// The file parses, but not as a document this build understands.
    Unsafe,
}

/// Identity and change stamps of the file as last seen, to notice another program's write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn stamp(path: &Path) -> Option<DiskStamp> {
    let info = fs::symlink_metadata(path).ok()?;
    Some(DiskStamp {
        device: info.dev(),
        inode: info.ino(),
        size: info.size(),
        modified: (info.mtime(), info.mtime_nsec()),
        changed: (info.ctime(), info.ctime_nsec()),
    })
}

/// One versioned JSON document on disk.
#[derive(Debug, Clone)]
pub struct VersionedJsonFile {
    primary: PathBuf,
    options: VersionedJsonOptions,
    /// The newer version found in the primary file, while this build stays on `.v<N>`.
    newer: Option<i64>,
    state: DiskState,
    primary_seen: Option<DiskStamp>,
    active_seen: Option<DiskStamp>,
}

impl VersionedJsonFile {
    /// Read the document. `None` means there is nothing usable: no file yet, or a file
    /// [`Self::write`] will refuse to replace.
    pub fn open(path: &Path, options: VersionedJsonOptions) -> (Self, Option<Value>) {
        let mut file = Self {
            primary: path.to_path_buf(),
            options,
            newer: None,
            state: DiskState::Writable,
            primary_seen: None,
            active_seen: None,
        };
        let value = file.load();
        (file, value)
    }

    /// The file this build reads and writes.
    pub fn active_path(&self) -> PathBuf {
        match self.newer {
            Some(_) => with_suffix(&self.primary, &format!(".v{}", self.options.schema_version)),
            None => self.primary.clone(),
        }
    }

    /// The newer schema version found in the primary file, when writes go to `.v<N>` instead.
    pub fn newer_version(&self) -> Option<i64> {
        self.newer
    }

    /// Why a write would be refused right now.
    pub fn refusal(&self) -> Option<StoreError> {
        match self.state {
            DiskState::Writable => None,
            DiskState::Corrupt => Some(StoreError::CorruptWrite),
            DiskState::Unsafe => Some(StoreError::UnsafeWrite),
        }
    }

    /// Whether another program replaced, changed or removed the file since it was last seen.
    pub fn changed_on_disk(&self) -> bool {
        stamp(&self.primary) != self.primary_seen || stamp(&self.active_path()) != self.active_seen
    }

    /// Read the document again (see [`Self::open`]).
    pub fn reload(&mut self) -> Option<Value> {
        self.load()
    }

    /// Publish `value`, then refresh `.last-good`. Refused when the file on disk could not be read,
    /// changed since it was last seen, or `value` would exceed the size limit.
    pub fn write(&mut self, value: &Value) -> Result<(), StoreError> {
        if let Some(refusal) = self.refusal() {
            return Err(refusal);
        }
        if self.changed_on_disk() {
            return Err(StoreError::ExternalChange);
        }
        let mut text = aiden_json::to_string(value);
        text.push('\n');
        if text.len() as u64 > self.options.max_bytes {
            return Err(StoreError::UnsafeWrite);
        }
        let target = self.active_path();
        let published = self.publish(&target, text.as_bytes());
        // A failed directory flush is reported after the new bytes are already in place.
        self.remember();
        published?;
        let backup = with_suffix(&target, ".last-good");
        if self.publish(&backup, text.as_bytes()).is_err() {
            // A stale backup could later restore an older document.
            fs::remove_file(&backup).ok();
        }
        Ok(())
    }

    fn publish(&self, target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
        write_file_atomic(target, bytes, WriteAtomic { mode: Some(self.options.file_mode), ..Default::default() })
    }

    fn remember(&mut self) {
        self.primary_seen = stamp(&self.primary);
        self.active_seen = stamp(&self.active_path());
    }

    fn load(&mut self) -> Option<Value> {
        self.newer = None;
        // Stamped before the read, so a change during it is noticed by the next write.
        self.remember();
        let primary = self.primary.clone();
        let mut value = self.load_from(&primary);
        if let Some(found) = value.as_ref().and_then(|value| (self.options.version_of)(value))
            && found > self.options.schema_version
        {
            self.newer = Some(found);
            self.remember();
            let isolated = self.active_path();
            value = self.load_from(&isolated);
        }
        value
    }

    fn load_from(&mut self, target: &Path) -> Option<Value> {
        self.state = DiskState::Writable;
        let error = match read_document(target, self.options.max_bytes) {
            Ok(value) => {
                let newer = (self.options.version_of)(&value).is_some_and(|v| v > self.options.schema_version);
                if newer && self.newer.is_none() {
                    return Some(value);
                }
                if (self.options.is_safe)(&value) {
                    return Some(value);
                }
                self.state = DiskState::Unsafe;
                return None;
            }
            Err(error) => error,
        };
        let missing = matches!(&error, DocumentError::Read(error) if error.is_not_found())
            && fs::symlink_metadata(target).is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        let damaged = matches!(error, DocumentError::Damaged);
        if (missing || damaged)
            && let Some(restored) = self.read_backup(target)
        {
            if damaged {
                preserve_aside(target).ok();
                // Hard-linking the damaged file aside changes its stamps.
                self.remember();
            }
            return Some(restored);
        }
        if !missing {
            self.state = DiskState::Corrupt;
        }
        None
    }

    fn read_backup(&self, target: &Path) -> Option<Value> {
        let value = read_document(&with_suffix(target, ".last-good"), self.options.max_bytes).ok()?;
        let newer = (self.options.version_of)(&value).is_some_and(|v| v > self.options.schema_version);
        (!newer && (self.options.is_safe)(&value)).then_some(value)
    }
}

enum DocumentError {
    /// The bytes were read but are not JSON text.
    Damaged,
    Read(ReadError),
}

fn read_document(path: &Path, max_bytes: u64) -> Result<Value, DocumentError> {
    let bytes = read_regular_file(path, Some(max_bytes), None).map_err(DocumentError::Read)?;
    let text = decode_utf8(&bytes).map_err(|_| DocumentError::Damaged)?;
    aiden_json::parse(text).map_err(|_| DocumentError::Damaged)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Keep a damaged file beside itself as `<file>.invalid-<time>-<8 hex>`: hard link, else a copy,
/// else a rename.
fn preserve_aside(path: &Path) -> io::Result<()> {
    let time = crate::time::iso_string(SystemClock::new().now_ms()).replace([':', '.'], "-");
    let id: String = RandomIds.uuid().chars().take(8).collect();
    let rescue = with_suffix(path, &format!(".invalid-{time}-{id}"));
    fs::hard_link(path, &rescue)
        .or_else(|_| {
            fs::remove_file(&rescue).ok();
            let mut source = fs::File::open(path)?;
            let mut copy = OpenOptions::new().write(true).create_new(true).open(&rescue)?;
            io::copy(&mut source, &mut copy)?;
            copy.set_permissions(source.metadata()?.permissions())
        })
        .or_else(|_| {
            fs::remove_file(&rescue).ok();
            fs::rename(path, &rescue)
        })?;
    sync_directory(&parent_of(path))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use aiden_json::json;

    use super::*;

    const OPTIONS: VersionedJsonOptions = VersionedJsonOptions {
        schema_version: 1,
        max_bytes: 256,
        file_mode: 0o600,
        version_of: |value| value.get("version").and_then(Value::as_i64),
        is_safe: |value| value.get("items").is_some_and(Value::is_array),
    };

    fn doc(items: Value) -> Value {
        json!({ "version": 1, "items": items })
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_damaged_file_is_restored_from_the_backup_and_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        let (mut file, value) = VersionedJsonFile::open(&path, OPTIONS);
        assert_eq!(value, None);
        file.write(&doc(json!(["a"]))).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"version\":1,\"items\":[\"a\"]}\n");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        fs::write(&path, "{\"version\":1,\"ite").unwrap();
        let (mut file, value) = VersionedJsonFile::open(&path, OPTIONS);
        assert_eq!(value, Some(doc(json!(["a"]))));
        let kept = names(dir.path()).into_iter().find(|name| name.starts_with("doc.json.invalid-")).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(kept)).unwrap(), "{\"version\":1,\"ite");
        file.write(&doc(json!(["b"]))).unwrap();
        assert_eq!(VersionedJsonFile::open(&path, OPTIONS).1, Some(doc(json!(["b"]))));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        let oversized = format!("{{\"version\":1,\"items\":[\"{}\"]}}", "x".repeat(400));
        for (contents, refusal) in [
            ("{ not json", "Cannot overwrite a JSON file that does not parse."),
            ("{\"version\":1}", "Cannot overwrite a JSON file whose schema is not safe for this app version."),
            (oversized.as_str(), "Cannot overwrite a JSON file that does not parse."),
        ] {
            fs::write(&path, contents).unwrap();
            let (mut file, value) = VersionedJsonFile::open(&path, OPTIONS);
            assert_eq!(value, None);
            assert_eq!(file.write(&doc(json!([]))).unwrap_err().to_string(), refusal);
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        }
        // Too large is not damage: an older backup must not replace it.
        fs::write(with_suffix(&path, ".last-good"), "{\"version\":1,\"items\":[]}").unwrap();
        assert_eq!(VersionedJsonFile::open(&path, OPTIONS).1, None);

        fs::remove_file(&path).unwrap();
        fs::remove_file(with_suffix(&path, ".last-good")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("gone"), &path).unwrap();
        let (file, _) = VersionedJsonFile::open(&path, OPTIONS);
        assert!(matches!(file.refusal(), Some(StoreError::CorruptWrite)));
    }

    #[test]
    fn a_newer_file_is_left_alone_even_when_it_appears_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        let (mut file, _) = VersionedJsonFile::open(&path, OPTIONS);
        file.write(&doc(json!(["mine"]))).unwrap();

        let newer = "{\"version\":2,\"later\":{}}";
        fs::write(&path, newer).unwrap();
        assert!(matches!(file.write(&doc(json!(["again"]))), Err(StoreError::ExternalChange)));
        assert_eq!(file.reload(), None);
        assert_eq!(file.newer_version(), Some(2));
        file.write(&doc(json!(["again"]))).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);

        let (reopened, value) = VersionedJsonFile::open(&path, OPTIONS);
        assert_eq!(value, Some(doc(json!(["again"]))));
        assert_eq!(reopened.active_path(), with_suffix(&path, ".v1"));
    }

    #[test]
    fn a_document_over_the_limit_is_refused_and_the_old_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        let (mut file, _) = VersionedJsonFile::open(&path, OPTIONS);
        file.write(&doc(json!(["a"]))).unwrap();
        assert!(matches!(file.write(&doc(json!(["x".repeat(400)]))), Err(StoreError::UnsafeWrite)));
        assert_eq!(VersionedJsonFile::open(&path, OPTIONS).1, Some(doc(json!(["a"]))));
    }
}
