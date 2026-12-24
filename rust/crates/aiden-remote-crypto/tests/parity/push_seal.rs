//! port-of: main/services/push/push-seal.test.ts

use aiden_remote_crypto::{
    CryptoError, OsRandom, PUSH_SEAL_MAX_PLAINTEXT_BYTES, PushPreview, PushUserInfo, RandomSource, encode_base64,
    open_push_preview, push_pairing_tag, seal_push_preview,
};
use base64::Engine as _;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vector {
    key_base64: String,
    nonce_base64: String,
    kind: String,
    pairing_tag: String,
    preview: PushPreview,
    expected_sealed: String,
}

fn decode(value: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(value).unwrap()
}

/// The vector the iOS and Android suites check too.
fn vector() -> Vector {
    serde_json::from_str(include_str!("../../../../../protocol/aiden-remote/v1/fixtures/push-seal.json")).unwrap()
}

/// Hands out the vector's nonce.
struct FixedNonce(Vec<u8>);

impl RandomSource for FixedNonce {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        buf.copy_from_slice(&self.0);
        Ok(())
    }
}

fn random_key() -> Vec<u8> {
    OsRandom.bytes(32).unwrap()
}

/// ts: seals the committed vector byte for byte
#[test]
fn seals_the_committed_vector_byte_for_byte() {
    let vector = vector();
    let key = decode(&vector.key_base64);
    assert_eq!(push_pairing_tag(&key).unwrap(), vector.pairing_tag);
    let nonce = FixedNonce(decode(&vector.nonce_base64));
    let sealed = seal_push_preview(&key, &vector.kind, &vector.preview, &nonce).unwrap();
    assert_eq!(sealed, vector.expected_sealed);
    assert_eq!(open_push_preview(&key, &vector.kind, &sealed), Some(vector.preview));
}

/// ts: round-trips with a fresh random key and nonce
#[test]
fn round_trips_with_a_fresh_random_key_and_nonce() {
    let key = random_key();
    let preview = PushPreview {
        title: "Morning Brief".into(),
        body: "2 urgent emails and 1 calendar conflict.".into(),
        deep_link: "aiden-otg://bot/bot-cos/chat?instance=mac-1".into(),
        category: None,
        user_info: Some(PushUserInfo(vec![("botID".into(), "bot-cos".into())])),
    };
    let sealed = seal_push_preview(&key, "scheduled_run", &preview, &OsRandom).unwrap();
    assert_eq!(open_push_preview(&key, "scheduled_run", &sealed), Some(preview.clone()));
    // A nonce is never used twice, so the same alert never seals to the same bytes.
    assert_ne!(seal_push_preview(&key, "scheduled_run", &preview, &OsRandom).unwrap(), sealed);
}

/// ts: returns null for a different kind, key, or tampered byte
#[test]
fn returns_null_for_a_different_kind_key_or_tampered_byte() {
    let vector = vector();
    let key = decode(&vector.key_base64);
    let mut other_key = key.clone();
    other_key[0] ^= 0x01;
    assert_eq!(open_push_preview(&key, "question", &vector.expected_sealed), None);
    assert_eq!(open_push_preview(&other_key, &vector.kind, &vector.expected_sealed), None);

    let mut bytes = decode(&vector.expected_sealed);
    *bytes.last_mut().unwrap() ^= 0xff;
    assert_eq!(open_push_preview(&key, &vector.kind, &encode_base64(&bytes)), None);
    assert_eq!(open_push_preview(&key, &vector.kind, "not-valid-base64!!!"), None);
    assert_eq!(open_push_preview(&key, &vector.kind, ""), None);
    assert_eq!(open_push_preview(&[0; 16], &vector.kind, &vector.expected_sealed), None);
}

/// ts: refuses plaintext over 2048 bytes
#[test]
fn refuses_plaintext_over_2048_bytes() {
    let preview = PushPreview {
        title: "Aiden".into(),
        body: "x".repeat(PUSH_SEAL_MAX_PLAINTEXT_BYTES),
        deep_link: "aiden-otg://chat/1".into(),
        category: None,
        user_info: None,
    };
    let refused = seal_push_preview(&random_key(), "completed", &preview, &OsRandom).unwrap_err();
    assert_eq!(refused.to_string(), "Push preview plaintext exceeds 2048 bytes.");
}

/// ts: pairing tag is 16 lowercase hex chars
#[test]
fn pairing_tag_is_16_lowercase_hex_chars() {
    let tag = push_pairing_tag(&random_key()).unwrap();
    assert_eq!(tag.len(), 16);
    assert!(tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
}
