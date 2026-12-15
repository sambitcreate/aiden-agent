//! Ported from main/services/aiden-live-thread-store.test.ts (implementation: `main/services/aiden-live-thread-store.ts`)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_json::{Object, Value};

/// Metadata-only record for one Live session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AidenLiveThreadRecord {
    /// Schema version (1).
    pub schema_version: i64,
    /// Thread id.
    pub id: String,
    /// Start timestamp.
    pub started_at: String,
    /// End timestamp.
    pub ended_at: Option<String>,
    /// Outcome (`active`, `stopped`, `failed`, `disconnected`).
    pub outcome: String,
    /// Model id.
    pub model: String,
    /// Whether Computer Use was enabled.
    pub computer_use_enabled: bool,
}

impl AidenLiveThreadRecord {
    fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("schemaVersion", Value::from(self.schema_version));
        object.insert("id", Value::from(self.id.as_str()));
        object.insert("startedAt", Value::from(self.started_at.as_str()));
        if let Some(ended_at) = &self.ended_at {
            object.insert("endedAt", Value::from(ended_at.as_str()));
        }
        object.insert("outcome", Value::from(self.outcome.as_str()));
        object.insert("model", Value::from(self.model.as_str()));
        object.insert("computerUseEnabled", Value::from(self.computer_use_enabled));
        Value::Object(object)
    }

    fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let schema_version = object.get("schemaVersion").and_then(Value::as_i64)?;
        let id = object.get("id").and_then(Value::as_str)?.to_owned();
        let started_at = object.get("startedAt").and_then(Value::as_str)?.to_owned();
        let ended_at = object.get("endedAt").and_then(Value::as_str).map(str::to_owned);
        let outcome = object.get("outcome").and_then(Value::as_str)?.to_owned();
        let model = object.get("model").and_then(Value::as_str)?.to_owned();
        let computer_use_enabled = object.get("computerUseEnabled").and_then(Value::as_bool)?;
        Some(Self { schema_version, id, started_at, ended_at, outcome, model, computer_use_enabled })
    }
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn read_regular_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file() || metadata.len() > max_bytes as u64 {
        return Err("not a bounded regular file".to_owned());
    }
    fs::read(path).map_err(|error| error.to_string())
}

/// Writes the record beside its final path, readable only by its owner, then swaps it in whole.
fn write_record(path: &Path, record: &AidenLiveThreadRecord) -> Result<(), String> {
    let parent = path.parent().ok_or("the record has no folder")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let suffix: String = crate::random_id_bytes::<8>().iter().map(|byte| format!("{byte:02x}")).collect();
    let temporary = parent.join(format!(".thread.json.{suffix}"));
    let written = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary)?;
        file.write_all(aiden_json::to_string(&record.to_value()).as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    written.map_err(|error: std::io::Error| {
        drop(fs::remove_file(&temporary));
        error.to_string()
    })
}

/// Metadata-only journal for Aiden Live sessions.
pub struct AidenLiveThreadStore {
    root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> String + Send + Sync>,
    stores: HashMap<String, AidenLiveThreadRecord>,
    begun: HashSet<String>,
}

impl AidenLiveThreadStore {
    /// Creates a store rooted at `root()` with timestamps from `now()`.
    pub fn new(
        root: impl Fn() -> PathBuf + Send + Sync + 'static,
        now: impl Fn() -> String + Send + Sync + 'static,
    ) -> Self {
        Self { root: Arc::new(root), now: Arc::new(now), stores: HashMap::new(), begun: HashSet::new() }
    }

    /// Number of cached active thread stores.
    pub fn cached_count(&self) -> usize {
        self.stores.len()
    }

    /// Number of threads that began and have not finished.
    pub fn begun_count(&self) -> usize {
        self.begun.len()
    }

    fn thread_path(&self, id: &str) -> PathBuf {
        (self.root)().join("threads").join(id).join("thread.json")
    }

    /// Begins one session record.
    pub fn begin(&mut self, id: &str, model: &str, computer_use_enabled: bool) -> Result<(), String> {
        if !valid_id(id) {
            return Err("Invalid Aiden Live thread id.".to_owned());
        }
        let record = AidenLiveThreadRecord {
            schema_version: 1,
            id: id.to_owned(),
            started_at: (self.now)(),
            ended_at: None,
            outcome: "active".to_owned(),
            model: model.to_owned(),
            computer_use_enabled,
        };
        if let Err(error) = write_record(&self.thread_path(id), &record) {
            self.stores.remove(id);
            return Err(error);
        }
        self.stores.insert(id.to_owned(), record);
        self.begun.insert(id.to_owned());
        Ok(())
    }

    /// Finishes a session record.
    pub fn finish(&mut self, id: &str, outcome: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err("Invalid Aiden Live thread id.".to_owned());
        }
        if !self.begun.contains(id) && !self.has_persisted_active_record(id) {
            return Ok(());
        }
        let mut record = match self.stores.get(id).cloned() {
            Some(record) => record,
            None => match self.read_record(id) {
                Some(record) => record,
                None => return Ok(()),
            },
        };
        if record.id == id && record.outcome == "active" {
            record.outcome = outcome.to_owned();
            record.ended_at = Some((self.now)());
            write_record(&self.thread_path(id), &record)?;
        }
        self.begun.remove(id);
        self.stores.remove(id);
        Ok(())
    }

    /// Closes metadata records left active by a crash without restoring media or captions.
    pub fn reconcile_active(&mut self) -> Result<usize, String> {
        let threads_root = (self.root)().join("threads");
        let entries = match fs::read_dir(&threads_root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.to_string()),
        };
        let mut reconciled = 0;
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let Ok(file_type) = entry.file_type() else { continue };
            if !file_type.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !valid_id(&name) {
                continue;
            }
            let path = threads_root.join(&name).join("thread.json");
            let Ok(bytes) = read_regular_file(&path, 8 * 1024) else { continue };
            let Ok(text) = String::from_utf8(bytes) else { continue };
            let Ok(value) = aiden_json::parse(&text) else { continue };
            let Some(record) = AidenLiveThreadRecord::from_value(&value) else { continue };
            if record.id != name || record.schema_version != 1 || record.outcome != "active" {
                continue;
            }
            self.begun.insert(name.clone());
            // A record that can't be closed stays for the next launch and never holds up the others.
            if self.finish(&name, "disconnected").is_ok() {
                reconciled += 1;
            }
        }
        Ok(reconciled)
    }

    fn read_record(&self, id: &str) -> Option<AidenLiveThreadRecord> {
        let path = self.thread_path(id);
        let bytes = read_regular_file(&path, 8 * 1024).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        let value = aiden_json::parse(&text).ok()?;
        AidenLiveThreadRecord::from_value(&value)
    }

    fn has_persisted_active_record(&mut self, id: &str) -> bool {
        let Some(record) = self.read_record(id) else { return false };
        if record.schema_version != 1 || record.id != id || record.outcome != "active" {
            return false;
        }
        self.begun.insert(id.to_owned());
        true
    }
}
