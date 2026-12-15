//! Per-chat device tabs in the Environment panel and the workspace state around them. Port of
//! `renderer/lib/device-tabs.ts` and `renderer/lib/device-workspace-store.ts`.
//!
//! One tab per open device session, renamed per chat, and never resurrected once the user closed
//! it. [`ChatDeviceTabs`] is pure state; [`DeviceWorkspaceStore`] persists it.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::client::mini_player_layout::{
    MiniPlayerGeometry, parse_device_mini_player_geometry, serialize_device_mini_player_geometry,
};

pub const MAX_DEVICE_TAB_TITLE_LENGTH: usize = 64;
pub const MAX_REMEMBERED_DEVICE_CHATS: usize = 50;
const MAX_KEYS_PER_CHAT: usize = 32;
const MAX_KEY_LENGTH: usize = 400;
const MAX_CHAT_ID_LENGTH: usize = 200;

/// `(host_id, device_id)`.
pub type DeviceTarget = (String, String);

/// `encodeURIComponent`.
pub(crate) fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// `decodeURIComponent`; `None` where it throws.
fn decode_component(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte != b'%' {
            bytes.push(byte);
            rest = tail;
            continue;
        }
        let digits = std::str::from_utf8(tail.get(..2)?).ok().filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()))?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        rest = &tail[2..];
    }
    String::from_utf8(bytes).ok()
}

pub fn device_tab_key(host_id: &str, device_id: &str) -> String {
    format!("{}:{}", encode_component(host_id), encode_component(device_id))
}

pub fn parse_device_tab_key(key: &str) -> Option<DeviceTarget> {
    let (host, device) = key.split_once(':')?;
    if host.is_empty() || device.is_empty() || device.contains(':') {
        return None;
    }
    Some((decode_component(host)?, decode_component(device)?))
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `.slice(0, max)` in JavaScript's length units, never splitting a character.
fn truncate_utf16(value: &str, max: usize) -> String {
    let mut used = 0;
    value
        .chars()
        .take_while(|ch| {
            used += ch.len_utf16();
            used <= max
        })
        .collect()
}

fn keep_last<T>(items: &mut Vec<T>, max: usize) {
    if items.len() > max {
        items.drain(..items.len() - max);
    }
}

/// One chat's device tabs, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatDeviceTabs {
    /// Tab keys in strip order. Sessions not listed yet follow in session order.
    pub order: Vec<String>,
    /// Custom tab names, kept after a tab closes so reopening the device restores it.
    pub titles: Vec<(String, String)>,
    /// Tabs the user closed. A session that still exists never brings them back.
    pub dismissed: Vec<String>,
    /// The selected device tab, or `None` when the picker is selected.
    pub active: Option<String>,
    /// The device picker tab is open beside the device tabs.
    pub picker: bool,
}

/// A tab the strip shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceTab {
    pub key: String,
    pub host_id: String,
    pub device_id: String,
    /// The custom name, or the device's own name.
    pub title: String,
    pub custom: bool,
}

impl ChatDeviceTabs {
    /// The tabs a chat shows for its live sessions: closed ones stay hidden, user order wins, and
    /// a session the agent opened elsewhere joins at the end.
    pub fn visible(
        &self,
        sessions: &[DeviceTarget],
        device_name: impl Fn(&str, &str) -> Option<String>,
    ) -> Vec<DeviceTab> {
        let mut live: Vec<(String, &DeviceTarget)> = Vec::new();
        for session in sessions {
            let key = device_tab_key(&session.0, &session.1);
            if !live.iter().any(|(seen, _)| *seen == key) {
                live.push((key, session));
            }
        }
        let ordered = self.order.iter().filter_map(|key| live.iter().find(|(seen, _)| seen == key));
        let rest = live.iter().filter(|(key, _)| !self.order.contains(key));
        ordered
            .chain(rest)
            .filter(|(key, _)| !self.dismissed.contains(key))
            .map(|(key, target)| {
                let custom = self.title(key);
                let (host_id, device_id) = (*target).clone();
                DeviceTab {
                    key: key.clone(),
                    title: custom
                        .map(str::to_owned)
                        .or_else(|| device_name(&host_id, &device_id))
                        .unwrap_or_else(|| "Device".to_owned()),
                    host_id,
                    device_id,
                    custom: custom.is_some(),
                }
            })
            .collect()
    }

    /// The custom name saved for a tab.
    pub fn title(&self, key: &str) -> Option<&str> {
        self.titles.iter().find(|(saved, _)| saved == key).map(|(_, title)| title.as_str())
    }

    /// The selected device tab key, falling back to the first tab; `None` selects the picker.
    pub fn selected(&self, visible: &[DeviceTab]) -> Option<String> {
        if let Some(active) = self.active.as_ref().filter(|active| visible.iter().any(|tab| tab.key == **active)) {
            return Some(active.clone());
        }
        if self.picker { None } else { visible.first().map(|tab| tab.key.clone()) }
    }

    /// Whether the strip shows the picker tab: on request, and always when no device is open.
    pub fn shows_picker(&self, visible: &[DeviceTab]) -> bool {
        self.picker || visible.is_empty()
    }

    /// Opening a device (user or agent) brings its tab back and selects it.
    pub fn open(&mut self, key: &str) {
        if !self.order.iter().any(|entry| entry == key) {
            self.order.push(key.to_owned());
            keep_last(&mut self.order, MAX_KEYS_PER_CHAT);
        }
        self.dismissed.retain(|entry| entry != key);
        self.active = Some(key.to_owned());
        self.picker = false;
    }

    /// Selects a device tab. The picker tab, if open, stays in the strip.
    pub fn select(&mut self, key: &str) {
        self.active = Some(key.to_owned());
    }

    pub fn open_picker(&mut self) {
        self.picker = true;
        self.active = None;
    }

    pub fn close_picker(&mut self) {
        self.picker = false;
    }

    /// Closing a tab dismisses it for good: the viewer session closes too, and if that close fails
    /// or a refresh still lists the session, the tab stays closed. Selection moves to its left.
    pub fn close(&mut self, key: &str, visible: &[DeviceTab]) {
        if self.selected(visible).as_deref() == Some(key) {
            let index = visible.iter().position(|tab| tab.key == key).unwrap_or(0);
            let remaining: Vec<&DeviceTab> = visible.iter().filter(|tab| tab.key != key).collect();
            self.active = remaining.get(index.saturating_sub(1)).map(|tab| tab.key.clone());
        }
        self.order.retain(|entry| entry != key);
        if !self.dismissed.iter().any(|entry| entry == key) {
            self.dismissed.push(key.to_owned());
            keep_last(&mut self.dismissed, MAX_KEYS_PER_CHAT);
        }
    }

    /// A blank name restores the device's own name.
    pub fn rename(&mut self, key: &str, title: &str) {
        let words: Vec<&str> =
            title.split(|ch: char| ch.is_whitespace() || ch == '\u{feff}').filter(|word| !word.is_empty()).collect();
        let trimmed = truncate_utf16(&words.join(" "), MAX_DEVICE_TAB_TITLE_LENGTH);
        self.titles.retain(|(saved, _)| saved != key);
        if !trimmed.is_empty() {
            self.titles.push((key.to_owned(), trimmed));
        }
    }

    /// Forgets dismissals for sessions that no longer exist, so the list stays bounded. A device
    /// opened again later is a new session and shows normally.
    pub fn prune_dismissed(&mut self, sessions: &[DeviceTarget]) {
        let live: HashSet<String> = sessions.iter().map(|(host, device)| device_tab_key(host, device)).collect();
        self.dismissed.retain(|key| live.contains(key));
    }

    fn parse(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let mut titles = Vec::new();
        if let Some(saved) = record.get("titles").and_then(Value::as_object) {
            for (key, title) in saved.iter().skip(saved.len().saturating_sub(MAX_KEYS_PER_CHAT)) {
                let title = title.as_str().map(str::trim).filter(|title| !title.is_empty());
                if let Some(title) = title.filter(|_| parse_device_tab_key(key).is_some()) {
                    titles.push((key.clone(), truncate_utf16(title, MAX_DEVICE_TAB_TITLE_LENGTH)));
                }
            }
        }
        Some(Self {
            order: key_list(record.get("order")),
            titles,
            dismissed: key_list(record.get("dismissed")),
            active: record
                .get("active")
                .and_then(Value::as_str)
                .filter(|key| parse_device_tab_key(key).is_some())
                .map(str::to_owned),
            picker: record.get("picker") == Some(&Value::Bool(true)),
        })
    }

    fn to_value(&self) -> Value {
        let titles: Map<String, Value> =
            self.titles.iter().map(|(key, title)| (key.clone(), Value::String(title.clone()))).collect();
        json!({
            "order": self.order,
            "titles": titles,
            "dismissed": self.dismissed,
            "active": self.active,
            "picker": self.picker,
        })
    }
}

fn key_list(value: Option<&Value>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for key in value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if utf16_len(key) <= MAX_KEY_LENGTH
            && parse_device_tab_key(key).is_some()
            && !keys.iter().any(|seen| seen == key)
        {
            keys.push(key.to_owned());
        }
    }
    keep_last(&mut keys, MAX_KEYS_PER_CHAT);
    keys
}

/// Every chat's tabs, least recently changed first; the oldest chats fall off past the cap.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredDeviceTabs {
    chats: Vec<(String, ChatDeviceTabs)>,
}

impl StoredDeviceTabs {
    pub fn parse(raw: Option<&str>) -> Self {
        let data = raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or_default();
        let chats = data.get("chats").and_then(Value::as_object);
        let Some(chats) = chats.filter(|_| data.get("version").and_then(Value::as_f64) == Some(1.0)) else {
            return Self::default();
        };
        let chats = chats
            .iter()
            .skip(chats.len().saturating_sub(MAX_REMEMBERED_DEVICE_CHATS))
            .filter(|(chat_id, _)| !chat_id.is_empty() && utf16_len(chat_id) <= MAX_CHAT_ID_LENGTH)
            .filter_map(|(chat_id, entry)| Some((chat_id.clone(), ChatDeviceTabs::parse(entry)?)))
            .collect();
        Self { chats }
    }

    pub fn serialize(&self) -> String {
        let chats: Map<String, Value> =
            self.chats.iter().map(|(chat_id, tabs)| (chat_id.clone(), tabs.to_value())).collect();
        json!({ "version": 1, "chats": chats }).to_string()
    }

    pub fn chat(&self, chat_id: &str) -> Option<&ChatDeviceTabs> {
        self.chats.iter().find(|(id, _)| id == chat_id).map(|(_, tabs)| tabs)
    }

    pub fn len(&self) -> usize {
        self.chats.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chats.is_empty()
    }

    /// Moves the chat to the most recent end and drops the oldest past the cap.
    pub fn set(&mut self, chat_id: &str, tabs: ChatDeviceTabs) {
        self.chats.retain(|(id, _)| id != chat_id);
        self.chats.push((chat_id.to_owned(), tabs));
        keep_last(&mut self.chats, MAX_REMEMBERED_DEVICE_CHATS);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceRevealAction {
    Float,
    Tab,
    Ignore,
}

/// Where an agent-opened device appears. It floats over the chat when the user keeps auto-show on
/// and the chat can host the player; otherwise its tab comes forward. Reveals for another chat, or
/// without a device, never float.
pub fn device_reveal_action(
    chat_id: &str,
    active_chat_id: Option<&str>,
    has_target: bool,
    auto_float: bool,
    can_float: bool,
) -> DeviceRevealAction {
    if active_chat_id.is_none_or(|active| active.is_empty() || active != chat_id) {
        return DeviceRevealAction::Ignore;
    }
    if has_target && auto_float && can_float { DeviceRevealAction::Float } else { DeviceRevealAction::Tab }
}

pub const DEVICE_TABS_STORAGE_KEY: &str = "aiden-agent.devices.tabs-v1";
pub const DEVICE_MINI_PLAYER_STORAGE_KEY: &str = "aiden-agent.devices.mini-player-v1";
pub const DEVICE_AUTO_FLOAT_STORAGE_KEY: &str = "aiden-agent.devices.auto-float";

/// Where the workspace is remembered. Failures keep the in-memory state working.
pub trait WorkspaceStorage: Send + Sync {
    fn get_item(&self, key: &str) -> Result<Option<String>, String>;
    fn set_item(&self, key: &str, value: &str) -> Result<(), String>;
}

/// Device workspace state shared by the tab strip, the device panel, and the floating player:
/// per-chat device tabs (persisted), which device floats over each chat (this session only), the
/// floating player's size and position, and the auto-float preference.
///
/// Every setter returns whether something changed, which is when the host should redraw.
#[derive(Clone)]
pub struct DeviceWorkspaceStore {
    storage: Option<Arc<dyn WorkspaceStorage>>,
    stored: StoredDeviceTabs,
    floating: BTreeMap<String, String>,
    geometry: MiniPlayerGeometry,
    auto_float: bool,
}

impl std::fmt::Debug for DeviceWorkspaceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceWorkspaceStore")
            .field("stored", &self.stored)
            .field("floating", &self.floating)
            .field("geometry", &self.geometry)
            .field("auto_float", &self.auto_float)
            .finish_non_exhaustive()
    }
}

impl Default for DeviceWorkspaceStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl DeviceWorkspaceStore {
    pub fn new(storage: Option<Arc<dyn WorkspaceStorage>>) -> Self {
        let read = |key: &str| storage.as_ref().and_then(|storage| storage.get_item(key).ok().flatten());
        Self {
            stored: StoredDeviceTabs::parse(read(DEVICE_TABS_STORAGE_KEY).as_deref()),
            floating: BTreeMap::new(),
            geometry: parse_device_mini_player_geometry(read(DEVICE_MINI_PLAYER_STORAGE_KEY).as_deref()),
            auto_float: read(DEVICE_AUTO_FLOAT_STORAGE_KEY).as_deref() != Some("0"),
            storage,
        }
    }

    /// The state still applies for this window when it cannot be saved.
    fn write(&self, key: &str, value: &str) {
        if let Some(storage) = &self.storage {
            let _unsaved = storage.set_item(key, value);
        }
    }

    pub fn tabs(&self, chat_id: &str) -> ChatDeviceTabs {
        self.stored.chat(chat_id).cloned().unwrap_or_default()
    }

    pub fn update_tabs(&mut self, chat_id: &str, update: impl FnOnce(&mut ChatDeviceTabs)) -> bool {
        let current = self.tabs(chat_id);
        let mut next = current.clone();
        update(&mut next);
        if next == current {
            return false;
        }
        self.stored.set(chat_id, next);
        self.write(DEVICE_TABS_STORAGE_KEY, &self.stored.serialize());
        true
    }

    /// The device tab key floating over this chat, if any.
    pub fn floating(&self, chat_id: &str) -> Option<&str> {
        self.floating.get(chat_id).map(String::as_str)
    }

    pub fn set_floating(&mut self, chat_id: &str, key: Option<String>) -> bool {
        if self.floating(chat_id) == key.as_deref() {
            return false;
        }
        match key {
            Some(key) => self.floating.insert(chat_id.to_owned(), key),
            None => self.floating.remove(chat_id),
        };
        true
    }

    pub fn geometry(&self) -> MiniPlayerGeometry {
        self.geometry
    }

    pub fn set_geometry(&mut self, geometry: MiniPlayerGeometry) -> bool {
        if self.geometry == geometry {
            return false;
        }
        self.geometry = geometry;
        self.write(DEVICE_MINI_PLAYER_STORAGE_KEY, &serialize_device_mini_player_geometry(geometry));
        true
    }

    /// Whether an agent-opened device floats over the chat. On unless the user turned it off.
    pub fn auto_float(&self) -> bool {
        self.auto_float
    }

    pub fn set_auto_float(&mut self, enabled: bool) -> bool {
        if self.auto_float == enabled {
            return false;
        }
        self.auto_float = enabled;
        self.write(DEVICE_AUTO_FLOAT_STORAGE_KEY, if enabled { "1" } else { "0" });
        true
    }
}
