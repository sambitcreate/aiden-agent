//! One-time workspace offer log keyed by per-install HMAC-SHA256
//! (`main/services/design-canvas/offer-log.ts`).
//!
//! Stores at most 1 000 entries (newest kept, oldest dropped), claiming keys in memory until
//! `settle(key, true)` persists them or `settle(key, false)` releases them for a later turn.

use aiden_core::{Clock, SystemClock};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::{Object, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex as AsyncMutex, OnceCell};
use uuid::Uuid;

const MAX_REMEMBERED: usize = 1_000;

/// Options for [`OfferLog::new`].
pub struct OfferLogOptions {
    /// Returns the path of the offer log JSON file; the HMAC key lives beside it with `.key`.
    pub file: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Optional wall-clock milliseconds supplier (defaults to system time).
    pub now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Optional error callback if saving the log fails.
    pub on_save_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

impl OfferLogOptions {
    /// Convenience constructor for a fixed file path.
    pub fn for_file(file: impl Into<PathBuf>) -> Self {
        let path = file.into();
        Self { file: Arc::new(move || path.clone()), now: None, on_save_error: None }
    }
}

/// Persistent HMAC-keyed log of one-time workspace offers.
pub struct OfferLog {
    file: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    on_save_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    loaded: OnceCell<Arc<AsyncMutex<HashMap<String, u64>>>>,
    hash_key: OnceCell<[u8; 32]>,
    write_mu: AsyncMutex<()>,
    claimed: Mutex<HashSet<String>>,
}

impl OfferLog {
    /// Creates a new offer log with the given options.
    pub fn new(options: OfferLogOptions) -> Self {
        let clock = SystemClock::new();
        let now = options.now.unwrap_or_else(|| Arc::new(move || u64::try_from(clock.now_ms()).unwrap_or(0)));
        Self {
            file: options.file,
            now,
            on_save_error: options.on_save_error,
            loaded: OnceCell::new(),
            hash_key: OnceCell::new(),
            write_mu: AsyncMutex::new(()),
            claimed: Mutex::new(HashSet::new()),
        }
    }

    /// Computes the lowercase hex HMAC-SHA256 of `parts` joined by NUL (`\0`).
    pub async fn key_for(&self, parts: &[&str]) -> String {
        let key = self.load_hash_key().await;
        let joined = parts.join("\0");
        hmac_sha256_hex(&key, joined.as_bytes())
    }

    /// Returns `true` and claims `key` if it was neither logged nor claimed in this run.
    pub async fn claim(&self, key: &str) -> bool {
        {
            let claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
            if claimed.contains(key) {
                return false;
            }
        }
        let offered_arc = self.load().await;
        let offered = offered_arc.lock().await;
        let mut claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
        if offered.contains_key(key) || claimed.contains(key) {
            return false;
        }
        claimed.insert(key.to_owned());
        true
    }

    /// If `delivered` is `true`, persists `key` with the current timestamp; otherwise releases the claim.
    pub async fn settle(&self, key: &str, delivered: bool) {
        if !delivered {
            let mut claimed = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
            claimed.remove(key);
            return;
        }
        let offered_arc = self.load().await;
        let ts = (self.now)();
        {
            let mut offered = offered_arc.lock().await;
            offered.insert(key.to_owned(), ts);
        }
        if let Err(err) = self.save(&offered_arc).await
            && let Some(ref on_err) = self.on_save_error
        {
            on_err(err);
        }
    }

    async fn load_hash_key(&self) -> [u8; 32] {
        *self
            .hash_key
            .get_or_init(|| async {
                let mut key_path = (self.file)().into_os_string();
                key_path.push(".key");
                let key_file = PathBuf::from(key_path);
                if let Ok(text) = tokio::fs::read_to_string(&key_file).await {
                    let trimmed = text.trim();
                    if let Some(decoded) = decode_hex32(trimmed) {
                        return decoded;
                    }
                }
                let key = random_32_bytes();
                let hex = format!("{}\n", encode_hex(&key));
                if let Some(parent) = key_file.parent() {
                    drop(tokio::fs::create_dir_all(parent).await);
                }
                if write_private_key_file(&key_file, hex.as_bytes()).await.is_ok() {
                    set_private_mode(&key_file);
                }
                key
            })
            .await
    }

    async fn load(&self) -> Arc<AsyncMutex<HashMap<String, u64>>> {
        Arc::clone(
            self.loaded
                .get_or_init(|| async {
                    let file = (self.file)();
                    let mut map = HashMap::new();
                    if let Ok(text) = tokio::fs::read_to_string(&file).await
                        && let Ok(parsed) = aiden_json::parse(&text)
                        && let Some(obj) = parsed.as_object()
                        && obj.get("version").and_then(Value::as_f64) == Some(2.0)
                        && let Some(offered) = obj.get("offered").and_then(Value::as_object)
                    {
                        for (k, v) in offered.iter() {
                            if is_hex64(k)
                                && let Some(num) = v.as_f64()
                                && num.is_finite()
                                && num >= 0.0
                            {
                                map.insert(k.clone(), num as u64);
                            }
                        }
                    }
                    Arc::new(AsyncMutex::new(map))
                })
                .await,
        )
    }

    async fn save(&self, offered_arc: &Arc<AsyncMutex<HashMap<String, u64>>>) -> Result<(), String> {
        let _write_guard = self.write_mu.lock().await;
        let kept: Vec<(String, u64)> = {
            let mut offered = offered_arc.lock().await;
            let mut entries: Vec<(String, u64)> = offered.iter().map(|(k, v)| (k.clone(), *v)).collect();
            entries.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
            if entries.len() > MAX_REMEMBERED {
                entries.truncate(MAX_REMEMBERED);
                offered.clear();
                for (k, at) in &entries {
                    offered.insert(k.clone(), *at);
                }
            }
            entries
        };

        let mut offered_obj = Object::new();
        for (k, at) in kept {
            offered_obj.insert(k.as_str(), Value::Number(at as f64));
        }
        let mut root_obj = Object::new();
        root_obj.insert("version", Value::from(2u32));
        root_obj.insert("offered", Value::Object(offered_obj));

        let file = (self.file)();
        if let Some(parent) = file.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
        }
        write_json_atomic(
            &file,
            &Value::Object(root_obj),
            WriteJson {
                space: None,
                trailing_newline: false,
                write: WriteAtomic { mode: None, mkdir_mode: None, ..Default::default() },
            },
        )
        .map_err(|e| e.to_string())
    }
}

/// Computes RFC 2104 HMAC-SHA256 and returns lowercase hex.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    encode_hex(&outer.finalize())
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn decode_hex32(s: &str) -> Option<[u8; 32]> {
    if !is_hex64(s) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[2 * i])?;
        let lo = hex_nibble(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn random_32_bytes() -> [u8; 32] {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let c = *Uuid::new_v4().as_bytes();
    let d = *Uuid::new_v4().as_bytes();
    let mut out = [0u8; 32];
    for i in 0..16 {
        out[i] = a[i] ^ c[(i + 5) % 16];
        out[i + 16] = b[i] ^ d[(i + 7) % 16];
    }
    out
}

/// Creates or truncates the HMAC key file directly with mode `0600` on Unix so it never exists
/// with default umask permissions.
async fn write_private_key_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut opts = tokio::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        opts.mode(0o600);
    }
    let mut file = opts.open(path).await?;
    file.write_all(bytes).await?;
    file.flush().await
}

#[cfg(unix)]
fn set_private_mode(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    drop(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)));
}

#[cfg(not(unix))]
fn set_private_mode(_path: &std::path::Path) {}
