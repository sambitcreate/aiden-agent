//! Shared helpers for the chat parity tests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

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

/// Manual timers, fired by the test (`manualTimers()` in TS).
#[derive(Default)]
pub struct ManualTimer {
    next: AtomicU64,
    slots: Mutex<Vec<TimerSlot>>,
}

struct TimerSlot {
    handle: u64,
    callback: Arc<dyn Fn() + Send + Sync>,
    ms: u64,
    cleared: bool,
}

impl ManualTimer {
    /// The handles and delays of timers that have not fired or been cleared.
    pub fn live(&self) -> Vec<(u64, u64)> {
        self.slots.lock().unwrap().iter().filter(|s| !s.cleared).map(|s| (s.handle, s.ms)).collect()
    }

    /// Fire the first live timer, as its deadline passing would.
    pub fn fire_first(&self) {
        let callback = {
            let mut slots = self.slots.lock().unwrap();
            let Some(slot) = slots.iter_mut().find(|s| !s.cleared) else { panic!("no timer armed") };
            slot.cleared = true;
            slot.callback.clone()
        };
        callback();
    }
}

impl aiden_chats::TriageTimer for ManualTimer {
    fn set(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.slots.lock().unwrap().push(TimerSlot { handle, callback, ms, cleared: false });
        handle
    }

    fn clear(&self, handle: u64) {
        let mut slots = self.slots.lock().unwrap();
        if let Some(slot) = slots.iter_mut().find(|s| s.handle == handle) {
            slot.cleared = true;
        }
    }
}
