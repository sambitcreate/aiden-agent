//! Shared helpers for the chat parity tests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_chats::{ChatStore, ChatStoreIo, ChatStoreOptions};
use aiden_json::{Object, Value};

/// A temporary directory removed on drop.
pub struct Scratch(tempfile::TempDir);

impl Scratch {
    pub fn new(prefix: &str) -> Self {
        Self(tempfile::Builder::new().prefix(prefix).tempdir().unwrap())
    }
    pub fn path(&self) -> &Path {
        self.0.path()
    }
    pub fn join(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(self.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.join(name)).unwrap()
    }
    pub fn write(&self, name: &str, text: &str) {
        fs::write(self.join(name), text).unwrap();
    }
}

type PathHook = Box<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;
type ReadHook = Box<dyn Fn(&Path) + Send + Sync>;

/// `ChatStoreDurability` seams; unset hooks use the real filesystem.
#[derive(Default)]
pub struct Hooks {
    pub sync_file: Option<PathHook>,
    pub sync_directory: Option<PathHook>,
    pub on_read: Option<ReadHook>,
}

impl ChatStoreIo for Hooks {
    fn read_file(&self, target: &Path) -> io::Result<String> {
        if let Some(hook) = &self.on_read {
            hook(target);
        }
        fs::read(target).map(|b| String::from_utf8_lossy(&b).into_owned())
    }
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        match &self.sync_file {
            Some(hook) => hook(target),
            None => aiden_fs::sync_file(target),
        }
    }
    fn sync_directory(&self, target: &Path) -> io::Result<()> {
        match &self.sync_directory {
            Some(hook) => hook(target),
            None => aiden_fs::sync_directory(target),
        }
    }
}

/// `createChatStore(async () => directory)`.
pub fn store(dir: &Path) -> Arc<ChatStore> {
    Arc::new(ChatStore::new(dir, ChatStoreOptions::default()))
}

/// `createChatStore(async () => directory, undefined, durability)`.
pub fn store_with(dir: &Path, hooks: Hooks) -> Arc<ChatStore> {
    Arc::new(ChatStore::new(dir, ChatStoreOptions { io: Some(Arc::new(hooks)), ..Default::default() }))
}

pub fn no_sync() -> Hooks {
    Hooks { sync_file: Some(Box::new(|_| Ok(()))), sync_directory: Some(Box::new(|_| Ok(()))), on_read: None }
}

pub fn id(chat: &Object) -> String {
    chat.get("id").and_then(Value::as_str).unwrap().to_owned()
}

pub fn str_of<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

pub fn messages(chat: &Object) -> Vec<Value> {
    chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn contents(chat: &Object) -> Vec<String> {
    messages(chat).iter().map(|m| m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()).collect()
}

pub fn parse_file(path: &Path) -> Value {
    aiden_json::parse(&fs::read_to_string(path).unwrap()).unwrap()
}
