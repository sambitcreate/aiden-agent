//! The files and pictures of a message nobody sent yet, on this computer. Each is a file of its own
//! in `rust-composer-drafts-blobs/`, named by what is in it and written once, so typing never writes
//! a picture again; the saved words ([`super::drafts`]) name the ones their message box holds.
//! Electron keeps only the words over a restart. The picture of a grabbed page element is no file of
//! the message: it stays in memory with its element.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_feature_bots_pages::chat_pane::BotChatAttachment;
use aiden_fs::BlobFolder;
use aiden_fs::blob_folder::is_sha256_name;
use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};
use aiden_protocol::Attachment;
use aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id;

/// No saved file is larger: an attachment is at most 20 MB, a third more in base64.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// The files that the saved words at `drafts` name.
fn folder(drafts: &Path) -> Result<BlobFolder, String> {
    BlobFolder::beside(drafts, "json", is_sha256_name).map_err(|error| error.to_string())
}

/// What a message box holds beside its words.
#[derive(Debug, Clone, Copy)]
pub(super) enum BoxFiles<'a> {
    Chat(&'a [Attachment]),
    Bot(&'a [BotChatAttachment]),
}

/// A file as the saved words name it.
#[derive(Debug, Clone)]
pub(super) struct KeptFile {
    id: String,
    size: usize,
    body: Arc<Mutex<Body>>,
}

#[derive(Debug)]
enum Body {
    Unwritten(Value),
    /// Its name in the folder.
    OnDisk(String),
}

/// The same file in the same box: what is in one never changes.
impl PartialEq for KeptFile {
    fn eq(&self, other: &Self) -> bool {
        self.is(&other.id, other.size)
    }
}
impl Eq for KeptFile {}

/// The id and size of an attachment, which tell it from another one.
fn sign(file: &Attachment) -> (&str, usize) {
    let text = file.text.as_ref().map_or(0, |text| text.as_str().len());
    (&file.id, file.data.as_ref().map_or(0, String::len) + text)
}

fn sign_of_bots(file: &BotChatAttachment) -> (&str, usize) {
    (&file.id, file.data.as_ref().map_or(0, String::len))
}

/// The files of a chat's box that are saved.
fn kept_of(files: &[Attachment]) -> impl Iterator<Item = &Attachment> {
    files.iter().filter(|file| !is_grabbed_element_thumbnail_id(&file.id))
}

impl BoxFiles<'_> {
    pub(super) fn is_empty(self) -> bool {
        match self {
            Self::Chat(files) => kept_of(files).next().is_none(),
            Self::Bot(files) => files.is_empty(),
        }
    }

    /// Whether `kept` are these files, after `waiting` that are still being read.
    pub(super) fn are(self, waiting: &[KeptFile], kept: &[KeptFile]) -> bool {
        let Some((first, rest)) = kept.split_at_checked(waiting.len()) else { return false };
        first == waiting
            && match self {
                Self::Chat(files) => {
                    kept_of(files).count() == rest.len()
                        && kept_of(files).map(sign).zip(rest).all(|((id, size), k)| k.is(id, size))
                }
                Self::Bot(files) => {
                    files.len() == rest.len()
                        && files.iter().map(sign_of_bots).zip(rest).all(|((id, size), k)| k.is(id, size))
                }
            }
    }

    /// These files for the disk. One that is in `known` already is not copied again.
    pub(super) fn keep(self, known: &[KeptFile]) -> Vec<KeptFile> {
        let keep = |(id, size): (&str, usize), value: &dyn Fn() -> Option<Value>| {
            let same = known.iter().find(|kept| kept.is(id, size)).cloned();
            same.or_else(|| {
                let body = Arc::new(Mutex::new(Body::Unwritten(value()?)));
                Some(KeptFile { id: id.to_owned(), size, body })
            })
        };
        match self {
            Self::Chat(files) => {
                kept_of(files).filter_map(|file| keep(sign(file), &|| aiden_json::to_value(file).ok())).collect()
            }
            Self::Bot(files) => {
                files.iter().filter_map(|file| keep(sign_of_bots(file), &|| Some(bot_file_value(file)))).collect()
            }
        }
    }
}

impl KeptFile {
    fn is(&self, id: &str, size: usize) -> bool {
        self.id == id && self.size == size
    }

    fn body(&self) -> MutexGuard<'_, Body> {
        self.body.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn name(&self) -> Option<String> {
        match &*self.body() {
            Body::OnDisk(name) => Some(name.clone()),
            Body::Unwritten(_) => None,
        }
    }

    /// The picture of a grabbed element, which an earlier build saved.
    pub(super) fn is_of_grabbed_element(&self) -> bool {
        is_grabbed_element_thumbnail_id(&self.id)
    }

    pub(super) fn is_on_disk(&self) -> bool {
        matches!(&*self.body(), Body::OnDisk(_))
    }

    /// Writes the file unless it is there already.
    fn write(&self, folder: &BlobFolder) -> Result<(), String> {
        let mut body = self.body();
        let Body::Unwritten(value) = &*body else { return Ok(()) };
        let bytes = aiden_json::to_string(value).into_bytes();
        let name = sha256_hex(&bytes);
        folder.create_hashed(&name, &bytes).map_err(|error| error.to_string())?;
        *body = Body::OnDisk(name);
        Ok(())
    }

    /// How the saved words name this file, once it is on disk.
    pub(super) fn to_json(&self) -> Option<Value> {
        let mut out = Object::new();
        out.insert("id".to_owned(), Value::from(self.id.as_str()));
        out.insert("size".to_owned(), Value::from(self.size as f64));
        out.insert("file".to_owned(), Value::from(self.name()?.as_str()));
        Some(Value::Object(out))
    }

    pub(super) fn from_json(value: &Value) -> Option<Self> {
        let name = value.get("file").and_then(Value::as_str).filter(|name| is_sha256_name(name))?;
        Some(Self {
            id: value.get("id").and_then(Value::as_str)?.to_owned(),
            size: value.get("size").and_then(Value::as_f64)? as usize,
            body: Arc::new(Mutex::new(Body::OnDisk(name.to_owned()))),
        })
    }
}

fn bot_file_value(file: &BotChatAttachment) -> Value {
    let mut out = Object::new();
    for (key, text) in [("id", &file.id), ("name", &file.name), ("mimeType", &file.mime_type)] {
        out.insert(key.to_owned(), Value::from(text.as_str()));
    }
    for (key, text) in [("path", &file.path), ("data", &file.data)] {
        if let Some(text) = text {
            out.insert(key.to_owned(), Value::from(text.as_str()));
        }
    }
    Value::Object(out)
}

/// A Bot's file from what [`bot_file_value`] wrote.
pub(super) fn bot_file(value: &Value) -> Option<BotChatAttachment> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(BotChatAttachment {
        id: text("id")?,
        name: text("name")?,
        mime_type: text("mimeType")?,
        path: text("path"),
        data: text("data"),
    })
}

/// Writes the files that are not on disk yet. When one can't be written, the others are all the same.
pub(super) fn write_new<'a>(drafts: &Path, files: impl Iterator<Item = &'a KeptFile>) -> Result<(), String> {
    let mut result = Ok(());
    for file in files.filter(|file| !file.is_on_disk()) {
        if let Err(error) = folder(drafts).and_then(|folder| file.write(&folder)) {
            result = Err(error);
        }
    }
    result
}

/// Removes every file that no unsent message holds any more.
pub(super) fn sweep<'a>(drafts: &Path, files: impl Iterator<Item = &'a KeptFile>) {
    let held: BTreeSet<String> = files.filter_map(KeptFile::name).collect();
    if let Ok(folder) = folder(drafts) {
        folder.sweep(|name| held.contains(name));
    }
}

/// Files read at launch, on their way to their message boxes.
#[derive(Debug, Clone, Default)]
pub(super) struct Arrivals(Arc<Mutex<Vec<Arrival>>>);

#[derive(Debug)]
pub(super) struct Arrival {
    pub(super) owner: String,
    pub(super) files: Vec<Value>,
    /// Files that could not be read just now. They stay on disk for the next launch.
    pub(super) unread: Vec<KeptFile>,
}

impl Arrivals {
    /// Reads `wanted`, by the chat that holds them, away from the window: pictures can be large.
    pub(super) fn read(
        &self,
        drafts: &Path,
        wanted: BTreeMap<String, Vec<KeptFile>>,
        wake: impl Fn() + Send + 'static,
    ) {
        let (drafts, arrivals) = (drafts.to_owned(), self.clone());
        std::thread::spawn(move || {
            for (owner, kept) in wanted {
                let (mut files, mut unread) = (Vec::new(), Vec::new());
                for file in kept {
                    match read_file(&drafts, &file) {
                        Ok(value) => files.push(value),
                        Err(gone) => {
                            eprintln!("aiden: a file of an unsent message could not be read");
                            if !gone {
                                unread.push(file);
                            }
                        }
                    }
                }
                arrivals.lock().push(Arrival { owner, files, unread });
                wake();
            }
        });
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Arrival>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn take(&self) -> Vec<Arrival> {
        std::mem::take(&mut self.lock())
    }
}

/// What is in `file`, or whether it is gone for good.
fn read_file(drafts: &Path, file: &KeptFile) -> Result<Value, bool> {
    let name = file.name().ok_or(true)?;
    let bytes = folder(drafts)
        .map_err(|_| false)?
        .read(&name, MAX_FILE_BYTES)
        .map_err(|error| matches!(&error, aiden_fs::ReadError::Io(io) if io.kind() == std::io::ErrorKind::NotFound))?;
    aiden_json::parse_bytes(&bytes).map_err(|_| true)
}
