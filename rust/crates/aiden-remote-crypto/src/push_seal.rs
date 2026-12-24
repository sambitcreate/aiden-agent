//! End-to-end sealing for mobile push previews (`main/services/push/push-seal.ts`).
//!
//! The phone makes the 32-byte key and only its paired computers get it, so the push relay,
//! Apple and Google carry previews they cannot read. The format is shared byte for byte with the
//! iOS and Android apps:
//! - pairing tag: lowercase hex of the first 8 bytes of SHA-256(key);
//! - AES-256-GCM, a fresh 12-byte nonce, AAD `aiden-push-v1|<kind>|<pairing tag>`;
//! - wire: `base64(nonce || ciphertext || tag)` over at most 2,048 bytes of UTF-8 JSON.

use std::fmt;

use base64::Engine as _;
use serde::de::{Error as _, MapAccess, Visitor};
use serde::ser::SerializeMap as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::{AES_GCM_NONCE_BYTES, AES_GCM_TAG_BYTES, CryptoError, RandomSource, open_aes_gcm, seal_aes_gcm};

/// `PUSH_SEAL_KEY_BYTES`.
pub const PUSH_SEAL_KEY_BYTES: usize = 32;
/// `PUSH_SEAL_MAX_PLAINTEXT_BYTES`.
pub const PUSH_SEAL_MAX_PLAINTEXT_BYTES: usize = 2_048;
/// `PUSH_RELAY_MAX_SEALED_CHARS`: the longest sealed preview the relay carries.
pub const PUSH_SEAL_MAX_CHARS: usize = 4_096;

/// `PushPreview`: what a phone shows once it opened the alert. Private text, so never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPreview {
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// The `aiden-otg://` link the alert opens.
    pub deep_link: String,
    /// Notification category.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub category: Option<String>,
    /// Ids the notification's actions use, in order.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub user_info: Option<PushUserInfo>,
}

impl fmt::Debug for PushPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PushPreview(..)")
    }
}

/// A key that is there must hold a value: `null` is not the same as absent.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// `userInfo`: string pairs in the order they were written, which the sealed bytes depend on.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct PushUserInfo(pub Vec<(String, String)>);

impl PushUserInfo {
    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
    }
}

impl Serialize for PushUserInfo {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for PushUserInfo {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Pairs;
        impl<'de> Visitor<'de> for Pairs {
            type Value = PushUserInfo;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of strings")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<PushUserInfo, A::Error> {
                let mut pairs: Vec<(String, String)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, String>()? {
                    if pairs.iter().any(|(known, _)| *known == key) {
                        return Err(A::Error::custom("repeated key"));
                    }
                    pairs.push((key, value));
                }
                Ok(PushUserInfo(pairs))
            }
        }
        deserializer.deserialize_map(Pairs)
    }
}

/// `pushPairingTag(key)`: 16 lowercase hex characters naming the key without revealing it.
pub fn push_pairing_tag(key: &[u8]) -> Result<String, CryptoError> {
    if key.len() != PUSH_SEAL_KEY_BYTES {
        return Err(CryptoError::InvalidPushPreviewKey);
    }
    Ok(Sha256::digest(key).iter().take(8).map(|byte| format!("{byte:02x}")).collect())
}

fn seal_aad(kind: &str, pairing_tag: &str) -> String {
    format!("aiden-push-v1|{kind}|{pairing_tag}")
}

/// `sealPushPreview(key, kind, preview)` with a fresh nonce from `random`.
pub fn seal_push_preview(
    key: &[u8],
    kind: &str,
    preview: &PushPreview,
    random: &dyn RandomSource,
) -> Result<String, CryptoError> {
    let pairing = push_pairing_tag(key)?;
    let plaintext = serde_json::to_vec(preview).map_err(|_| CryptoError::PushPreviewSize)?;
    if plaintext.len() > PUSH_SEAL_MAX_PLAINTEXT_BYTES {
        return Err(CryptoError::PushPreviewSize);
    }
    let mut wire = random.bytes(AES_GCM_NONCE_BYTES)?;
    let sealed = seal_aes_gcm(key, &wire, &plaintext, seal_aad(kind, &pairing).as_bytes())?;
    wire.extend_from_slice(&sealed.ciphertext);
    wire.extend_from_slice(&sealed.tag);
    Ok(crate::encode_base64(&wire))
}

/// `openPushPreview(key, kind, sealed)`: the preview, or `None` when the key, the kind or a byte
/// differs. Phones do this; the host keeps it so its tests read what a phone would.
pub fn open_push_preview(key: &[u8], kind: &str, sealed: &str) -> Option<PushPreview> {
    let pairing = push_pairing_tag(key).ok()?;
    if sealed.len() > PUSH_SEAL_MAX_CHARS {
        return None;
    }
    let wire = base64::engine::general_purpose::STANDARD.decode(sealed).ok()?;
    let (nonce, rest) = wire.split_at_checked(AES_GCM_NONCE_BYTES)?;
    let (ciphertext, tag) = rest.split_at_checked(rest.len().checked_sub(AES_GCM_TAG_BYTES)?)?;
    let plaintext = open_aes_gcm(key, nonce, ciphertext, tag, seal_aad(kind, &pairing).as_bytes()).ok()?;
    if plaintext.len() > PUSH_SEAL_MAX_PLAINTEXT_BYTES || plaintext.first() != Some(&b'{') {
        return None;
    }
    serde_json::from_slice(&plaintext).ok()
}
