//! Bot bubbles: the one owner of the bubble list. Loads and saves
//! `<userData>/bot-bubbles.json`, keeps it free of deleted Bots, derives the host
//! from app settings and tells every window about each change.
//! Mirrors `main/services/bot-bubbles/bot-bubbles-service.ts`.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use serde_json::Value;

use crate::core::{
    BotBubbleAppSettings, BotBubbleList, BotBubblePlatform, BubbleOptions, bot_bubble_settings_from,
    bot_bubble_state_from, bubble_bot, close_bubble, forget_recent_bubble, move_bubble,
    move_bubbles_off_missing_displays, open_bubble, parse_bot_bubble_file, prune_bubbles, serialize_bot_bubble_file,
};
use crate::shared::{BotBubbleHost, BotBubblePlacement, BotBubbleSettings, BotBubbleState};

/// Errors returned by [`BotBubbleService`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotBubbleServiceError(pub String);

impl fmt::Display for BotBubbleServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BotBubbleServiceError {}

pub type BotBubbleChangeListener = Arc<dyn Fn(&BotBubbleState, &BotBubbleState) + Send + Sync>;

/// External dependencies for [`BotBubbleService`].
pub trait BotBubbleServiceDeps: Send + Sync {
    fn file_path(&self) -> &Path;
    fn platform(&self) -> BotBubblePlatform;
    fn read_settings(&self) -> Result<BotBubbleAppSettings, String>;
    fn bot_exists(&self, bot_id: &str) -> Result<bool, String>;
    fn list_bot_ids(&self) -> Result<Vec<String>, String>;
    /// Every change, to every window that shows heads or bubble controls.
    fn broadcast(&self, state: &BotBubbleState);
    fn on_warning(&self, _message: &str, _error: Option<&str>) {}

    /// Defaults to reading the real file from disk.
    fn read_file(&self, file_path: &Path) -> io::Result<String> {
        fs::read_to_string(file_path)
    }

    /// Defaults to an atomic JSON write (2-space indent + trailing newline).
    fn write_file(&self, file_path: &Path, value: &Value) -> io::Result<()> {
        write_json_atomic(file_path, value)
    }
}

/// Atomic JSON file write matching `writeJsonAtomic(filePath, value, { space: 2, trailingNewline: true })`:
/// staged beside the target, flushed, then renamed over it; a failure removes the staged file.
/// The list names the person's Bots, so only they can read it.
pub fn write_json_atomic(file_path: &Path, value: &Value) -> io::Result<()> {
    let mut text =
        serde_json::to_string_pretty(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    text.push('\n');
    let options = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() };
    write_file_atomic(file_path, text.as_bytes(), options).map_err(|err| io::Error::other(err.to_string()))
}

fn same_list(left: &BotBubbleList, right: &BotBubbleList) -> bool {
    serde_json::to_value(serialize_bot_bubble_file(left)).ok()
        == serde_json::to_value(serialize_bot_bubble_file(right)).ok()
}

/// Whether two JSON values mean the same thing to JavaScript: `0` and `0.0` are one number
/// there, so a file Electron wrote is not "damaged" because its whole numbers have no `.0`.
fn same_json(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_json(x, y)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, x)| b.get(key).is_some_and(|y| same_json(x, y)))
        }
        _ => left == right,
    }
}

struct ServiceInner {
    loaded: bool,
    list: BotBubbleList,
    settings: BotBubbleSettings,
    state: BotBubbleState,
    next_listener_id: u64,
    listeners: Vec<(u64, BotBubbleChangeListener)>,
    /// Changes not announced yet, oldest first: `(next, previous)`.
    announcements: VecDeque<(BotBubbleState, BotBubbleState)>,
    /// A thread is announcing; it also takes whatever is queued meanwhile, so order holds.
    announcing: bool,
}

/// Owns the Bot bubble list, persistence, pruning, settings sync, and change notifications.
///
/// `gate` runs the changes one at a time (TypeScript's promise queue) and is held across file
/// and Bot lookups. `inner` is only ever held for a moment, so [`Self::current`] never waits for
/// the disk. Broadcasts and listeners run with neither held: they may call back in.
pub struct BotBubbleService {
    deps: Arc<dyn BotBubbleServiceDeps>,
    gate: Mutex<()>,
    inner: Mutex<ServiceInner>,
}

impl BotBubbleService {
    pub fn new(deps: Arc<dyn BotBubbleServiceDeps>) -> Self {
        let list = BotBubbleList::empty();
        let settings = bot_bubble_settings_from(BotBubbleAppSettings::default());
        let state = bot_bubble_state_from(&list, settings, deps.platform());
        Self {
            deps,
            gate: Mutex::new(()),
            inner: Mutex::new(ServiceInner {
                loaded: false,
                list,
                settings,
                state,
                next_listener_id: 0,
                listeners: Vec::new(),
                announcements: VecDeque::new(),
                announcing: false,
            }),
        }
    }

    fn persist(&self, next: &BotBubbleList) {
        let value = match serde_json::to_value(serialize_bot_bubble_file(next)) {
            Ok(v) => v,
            Err(err) => {
                self.deps.on_warning("Could not save the Bot bubble list.", Some(&err.to_string()));
                return;
            }
        };
        if let Err(err) = self.deps.write_file(self.deps.file_path(), &value) {
            self.deps.on_warning("Could not save the Bot bubble list.", Some(&err.to_string()));
        }
    }

    fn inner(&self) -> MutexGuard<'_, ServiceInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run one change alone, then announce what it did.
    fn exclusively<T>(&self, change: impl FnOnce(&Self) -> T) -> T {
        let result = {
            let _gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            self.ensure_loaded();
            change(self)
        };
        self.announce();
        result
    }

    fn announce(&self) {
        /// Lets the next change announce even if a listener panicked.
        struct Announcing<'a>(&'a BotBubbleService);
        impl Drop for Announcing<'_> {
            fn drop(&mut self) {
                self.0.inner().announcing = false;
            }
        }
        loop {
            {
                let mut inner = self.inner();
                if inner.announcing || inner.announcements.is_empty() {
                    return;
                }
                inner.announcing = true;
            }
            let _announcing = Announcing(self);
            loop {
                let (next, previous, listeners) = {
                    let mut inner = self.inner();
                    let Some((next, previous)) = inner.announcements.pop_front() else { break };
                    let listeners: Vec<BotBubbleChangeListener> =
                        inner.listeners.iter().map(|(_, cb)| Arc::clone(cb)).collect();
                    (next, previous, listeners)
                };
                self.deps.broadcast(&next);
                for listener in listeners {
                    listener(&next, &previous);
                }
            }
        }
    }

    /// Only with `gate` held.
    fn commit(&self, next_list: BotBubbleList, next_settings: BotBubbleSettings) -> BotBubbleState {
        let (list_changed, state) = {
            let mut inner = self.inner();
            let list_changed = !same_list(&inner.list, &next_list);
            let state = bot_bubble_state_from(&next_list, next_settings, self.deps.platform());
            inner.list = next_list.clone();
            inner.settings = next_settings;
            let previous = std::mem::replace(&mut inner.state, state.clone());
            if previous != state {
                inner.announcements.push_back((state.clone(), previous));
            }
            (list_changed, state)
        };
        if list_changed {
            self.persist(&next_list);
        }
        state
    }

    fn prune(&self, current: &BotBubbleList) -> Result<BotBubbleList, String> {
        if current.bubbles.is_empty() && current.recents.is_empty() {
            return Ok(current.clone());
        }
        let ids: HashSet<String> = self.deps.list_bot_ids()?.into_iter().collect();
        Ok(prune_bubbles(current, &ids))
    }

    /// Only with `gate` held.
    fn ensure_loaded(&self) {
        if std::mem::replace(&mut self.inner().loaded, true) {
            return;
        }
        let mut saved = BotBubbleList::empty();
        let mut rewrite = false;

        match self.deps.read_file(self.deps.file_path()) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(raw) => {
                    saved = parse_bot_bubble_file(&raw);
                    let serialized = serde_json::to_value(serialize_bot_bubble_file(&saved)).ok();
                    rewrite = !serialized.is_some_and(|clean| same_json(&clean, &raw));
                    if rewrite {
                        self.deps.on_warning(
                            "The saved Bot bubble list had entries Aiden can't use; starting without them.",
                            None,
                        );
                    }
                }
                Err(err) => {
                    rewrite = true;
                    self.deps.on_warning(
                        "The saved Bot bubble list was unreadable; starting empty.",
                        Some(&err.to_string()),
                    );
                }
            },
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    self.deps.on_warning("Could not read the saved Bot bubble list.", Some(&err.to_string()));
                }
            }
        }

        let next_settings = match self.deps.read_settings() {
            Ok(app_settings) => bot_bubble_settings_from(app_settings),
            Err(err) => {
                self.deps.on_warning("Could not read the Bot bubble settings.", Some(&err));
                self.inner().settings
            }
        };

        let pruned = match self.prune(&saved) {
            Ok(p) => p,
            Err(err) => {
                self.deps.on_warning("Could not check which bubbled Bots still exist.", Some(&err));
                saved.clone()
            }
        };

        // `commit` saves when pruning dropped a deleted Bot; a damaged or unknown
        // file is replaced too, so its warning doesn't repeat every launch.
        let unchanged_by_prune = same_list(&saved, &pruned);
        self.inner().list = saved;
        self.commit(pruned.clone(), next_settings);
        if rewrite && unchanged_by_prune {
            self.persist(&pruned);
        }
    }

    /// Load the saved list once; every other call waits for it.
    pub fn ready(&self) {
        self.exclusively(|_| ());
    }

    pub fn state(&self) -> BotBubbleState {
        self.exclusively(Self::current)
    }

    /// The latest state without waiting (empty until loaded).
    pub fn current(&self) -> BotBubbleState {
        self.inner().state.clone()
    }

    pub fn open_bot_id(&self) -> Option<String> {
        self.inner().state.open_bot_id.clone()
    }

    fn change(&self, next: impl FnOnce(&BotBubbleList) -> BotBubbleList) -> BotBubbleState {
        self.exclusively(|service| {
            let (list, settings) = service.held();
            service.commit(next(&list), settings)
        })
    }

    fn held(&self) -> (BotBubbleList, BotBubbleSettings) {
        let inner = self.inner();
        (inner.list.clone(), inner.settings)
    }

    pub fn bubble(&self, bot_id: &str, options: BubbleOptions) -> Result<BotBubbleState, BotBubbleServiceError> {
        self.exclusively(|service| {
            if service.current().host == BotBubbleHost::Off {
                return Err(BotBubbleServiceError("Bubbles are turned off in Settings.".to_owned()));
            }
            if !service.deps.bot_exists(bot_id).map_err(BotBubbleServiceError)? {
                return Err(BotBubbleServiceError("This Bot no longer exists.".to_owned()));
            }
            let (list, settings) = service.held();
            Ok(service.commit(bubble_bot(&list, bot_id, options), settings))
        })
    }

    pub fn close(&self, bot_id: &str) -> BotBubbleState {
        self.change(|list| close_bubble(list, bot_id))
    }

    /// With `if_open`, nothing changes unless that head's chat is the open one.
    pub fn open(&self, bot_id: Option<&str>, if_open: Option<&str>) -> BotBubbleState {
        self.change(|list| open_bubble(list, bot_id, if_open))
    }

    pub fn move_bubble(&self, bot_id: &str, placement: BotBubblePlacement) -> BotBubbleState {
        self.change(|list| move_bubble(list, bot_id, placement))
    }

    pub fn forget_recent(&self, bot_id: &str) -> BotBubbleState {
        self.change(|list| forget_recent_bubble(list, bot_id))
    }

    /// App settings changed: recompute the host.
    pub fn sync_settings(&self, app_settings: BotBubbleAppSettings) -> BotBubbleState {
        self.exclusively(|service| {
            let next_settings = bot_bubble_settings_from(app_settings);
            let (list, _) = service.held();
            let next_list = if next_settings.enabled { list } else { open_bubble(&list, None, None) };
            service.commit(next_list, next_settings)
        })
    }

    /// A Bot changed or went away (`None`: any Bot may have).
    pub fn bots_changed(&self, bot_id: Option<&str>) -> Result<BotBubbleState, BotBubbleServiceError> {
        self.exclusively(|service| {
            let (list, settings) = service.held();
            let next = if let Some(id) = bot_id {
                let named = list.bubbles.iter().any(|b| b.bot_id == id) || list.recents.iter().any(|r| r == id);
                if !named || service.deps.bot_exists(id).map_err(BotBubbleServiceError)? {
                    list
                } else {
                    let remaining: HashSet<String> = list
                        .bubbles
                        .iter()
                        .map(|b| b.bot_id.as_str())
                        .chain(list.recents.iter().map(String::as_str))
                        .filter(|other| *other != id)
                        .map(str::to_owned)
                        .collect();
                    prune_bubbles(&list, &remaining)
                }
            } else {
                service.prune(&list).map_err(BotBubbleServiceError)?
            };
            Ok(service.commit(next, settings))
        })
    }

    /// Displays were added or removed; heads on a missing one go to the primary display.
    pub fn displays_changed(&self, live_display_ids: &HashSet<i64>, primary_display_id: i64) -> BotBubbleState {
        self.change(|list| move_bubbles_off_missing_displays(list, live_display_ids, primary_display_id))
    }

    /// Subscribe to state changes. Returns a listener ID that can be passed to [`Self::off_change`].
    pub fn on_change(&self, listener: BotBubbleChangeListener) -> u64 {
        let mut inner = self.inner();
        inner.next_listener_id += 1;
        let id = inner.next_listener_id;
        inner.listeners.push((id, listener));
        id
    }

    pub fn off_change(&self, listener_id: u64) {
        let mut inner = self.inner();
        inner.listeners.retain(|(id, _)| *id != listener_id);
    }
}
