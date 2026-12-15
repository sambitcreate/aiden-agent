//! Pending-change journals for Bots (`renderer/lib/bot-local-pending.ts`). Only a successful
//! delete or the host's explicit deletion receipt may erase pending changes; a deleted Bot ID is
//! fenced so a late callback cannot recreate its journal.

/// A small key-value storage port (the desktop's device storage or a test map).
pub trait PendingKeyValueStore {
    /// All current keys.
    fn keys(&self) -> Vec<String>;
    /// Read a key.
    fn get(&self, key: &str) -> Option<String>;
    /// Write a key.
    fn set(&mut self, key: &str, value: &str);
    /// Remove a key.
    fn remove(&mut self, key: &str);
}

fn deleted_key(bot_id: &str) -> String {
    format!("aiden:deleted-bot-pending:{}", encode_uri_component(bot_id))
}

const WATCH_PREFIX: &str = "aiden:pending-connector-watch:";
const JOURNAL_PREFIXES: [&str; 4] = [
    "aiden:open-work:pending:",
    "aiden:routine-model:pending:",
    "aiden:bot-resume:pending:",
    "aiden:bot-peer:pending:",
];

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')')
}

/// `encodeURIComponent`.
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if is_unreserved(*byte) {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `decodeURIComponent`.
pub fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `deletedKey` membership: the Bot's ID was fenced after deletion.
pub fn bot_was_deleted(store: &dyn PendingKeyValueStore, bot_id: &str) -> bool {
    store.get(&deleted_key(bot_id)).is_some()
}

/// `assertBotCanSavePendingChanges`.
pub fn assert_bot_can_save_pending_changes(store: &dyn PendingKeyValueStore, bot_id: &str) -> Result<(), String> {
    if bot_was_deleted(store, bot_id) {
        return Err("This Bot was deleted. Its saved changes cannot be sent again.".to_owned());
    }
    Ok(())
}

/// `forgetBotPendingChanges`: erase every pending journal for the Bot and fence its ID.
pub fn forget_bot_pending_changes(store: &mut dyn PendingKeyValueStore, bot_id: &str) -> bool {
    let encoded = encode_uri_component(bot_id);
    let watch = format!("{WATCH_PREFIX}{bot_id}");
    let prefixes: Vec<String> = JOURNAL_PREFIXES.iter().map(|prefix| format!("{prefix}{encoded}:")).collect();
    let names: Vec<String> = store
        .keys()
        .into_iter()
        .filter(|name| *name == watch || prefixes.iter().any(|prefix| name.starts_with(prefix)))
        .collect();
    for name in names {
        store.remove(&name);
    }
    let key = deleted_key(bot_id);
    store.set(&key, "1");
    store.get(&key).as_deref() == Some("1")
}

fn valid_bot_id(candidate: &str) -> bool {
    (1..=160).contains(&candidate.len())
        && candidate.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// `pendingChangeBotIds`: every Bot with a pending journal in storage.
pub fn pending_change_bot_ids(store: &dyn PendingKeyValueStore) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for name in store.keys() {
        let mut candidate: Option<String> = None;
        if let Some(rest) = name.strip_prefix(WATCH_PREFIX) {
            candidate = Some(rest.to_owned());
        } else {
            for prefix in JOURNAL_PREFIXES {
                if let Some(rest) = name.strip_prefix(prefix) {
                    let encoded = rest.split(':').next().unwrap_or_default();
                    if let Some(decoded) = decode_uri_component(encoded) {
                        candidate = Some(decoded);
                    }
                    break;
                }
            }
        }
        if let Some(candidate) = candidate.filter(|candidate| valid_bot_id(candidate))
            && !result.contains(&candidate)
        {
            result.push(candidate);
        }
    }
    result
}
