//! Grants for the `aiden-design` scheme (`main/services/design-canvas/grants.ts` and `grants-main.ts`).
//!
//! A grant is a random 52-character lowercase RFC 4648 base32 token (32 random bytes) mapping to
//! one chat and its workspace root for this app run only.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use uuid::Uuid;

const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// Resolved grant payload: the chat id and workspace root the token authorizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignGrant {
    /// Authorized chat id.
    pub chat_id: String,
    /// Authorized workspace root path.
    pub workspace_root: String,
}

fn is_valid_grant_token(token: &str) -> bool {
    token.len() == 52 && token.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
}

fn encode_base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(52);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            let idx = ((buffer >> (bits - 5)) & 31) as usize;
            out.push(char::from(BASE32_ALPHABET[idx]));
            bits -= 5;
        }
    }
    if bits > 0 {
        let idx = ((buffer << (5 - bits)) & 31) as usize;
        out.push(char::from(BASE32_ALPHABET[idx]));
    }
    out
}

/// Generates 32 cryptographically random bytes using OS-backed UUIDv4 entropy.
fn random_32_bytes() -> [u8; 32] {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let c = *Uuid::new_v4().as_bytes();
    let d = *Uuid::new_v4().as_bytes();
    let mut out = [0u8; 32];
    for i in 0..16 {
        // Rotate/XOR across four v4 UUIDs so even version/variant nibble positions are uniform.
        out[i] = a[i] ^ c[(i + 5) % 16];
        out[i + 16] = b[i] ^ d[(i + 7) % 16];
    }
    out
}

/// Normalizes a path lexically like Node's `path.resolve` (collapsing `.`, `..`, and trailing `/`).
fn resolve_lexical(input: &str) -> PathBuf {
    let path = Path::new(input);
    let base = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    };
    let combined = base.join(path);
    let mut out = PathBuf::new();
    for comp in combined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[derive(Default)]
struct RegistryState {
    by_grant: HashMap<String, DesignGrant>,
    by_chat: HashMap<String, String>,
}

/// In-memory registry of live `aiden-design://` grants.
#[derive(Default)]
pub struct DesignGrantRegistry {
    state: Mutex<RegistryState>,
}

impl DesignGrantRegistry {
    /// Creates an empty grant registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the chat's grant for `workspace_root`; a different root replaces and revokes the old grant.
    pub fn issue(&self, chat_id: &str, workspace_root: &str) -> String {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = st.by_chat.get(chat_id).cloned() {
            if st.by_grant.get(&existing).is_some_and(|g| g.workspace_root == workspace_root) {
                return existing;
            }
            st.by_grant.remove(&existing);
        }
        let mut grant = encode_base32(&random_32_bytes());
        while st.by_grant.contains_key(&grant) {
            grant = encode_base32(&random_32_bytes());
        }
        st.by_grant.insert(
            grant.clone(),
            DesignGrant { chat_id: chat_id.to_owned(), workspace_root: workspace_root.to_owned() },
        );
        st.by_chat.insert(chat_id.to_owned(), grant.clone());
        grant
    }

    /// Resolves a grant token to its chat id and workspace root, or `None` if malformed/unknown/revoked.
    pub fn resolve(&self, grant: &str) -> Option<DesignGrant> {
        if !is_valid_grant_token(grant) {
            return None;
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.by_grant.get(grant).cloned()
    }

    /// Returns whether `chat_id`'s live grant covers exactly `workspace_root`.
    pub fn holds(&self, chat_id: &str, workspace_root: &str) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.by_chat
            .get(chat_id)
            .and_then(|grant| st.by_grant.get(grant))
            .is_some_and(|entry| entry.workspace_root == workspace_root)
    }

    /// Revokes `chat_id`'s current grant.
    pub fn revoke_chat(&self, chat_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(grant) = st.by_chat.remove(chat_id) {
            st.by_grant.remove(&grant);
        }
    }

    /// Revokes every grant whose resolved workspace root equals `workspace_root`.
    pub fn revoke_root(&self, workspace_root: &str) {
        let target = resolve_lexical(workspace_root);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let to_remove: Vec<(String, String)> = st
            .by_grant
            .iter()
            .filter(|(_, entry)| resolve_lexical(&entry.workspace_root) == target)
            .map(|(grant, entry)| (grant.clone(), entry.chat_id.clone()))
            .collect();
        for (grant, chat_id) in to_remove {
            st.by_grant.remove(&grant);
            if st.by_chat.get(&chat_id).map(String::as_str) == Some(grant.as_str()) {
                st.by_chat.remove(&chat_id);
            }
        }
    }

    /// Revokes all live grants.
    pub fn revoke_all(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.by_grant.clear();
        st.by_chat.clear();
    }
}

/// Process-wide live `aiden-design://` grant registry (`grants-main.ts`).
pub static DESIGN_GRANTS: LazyLock<DesignGrantRegistry> = LazyLock::new(DesignGrantRegistry::new);
