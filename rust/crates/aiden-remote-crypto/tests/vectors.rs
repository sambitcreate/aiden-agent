//! Byte vectors from the real TS code (`rust/tools/ts-fixtures/remote-foundation/crypto-vectors.mjs`)
//! plus the frozen cross-platform manual pairing vector. No TS twin: these pin the Rust port to
//! the bytes Electron produces (master plan 4.3).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use std::collections::VecDeque;
use std::sync::Mutex;

use aiden_remote_crypto::{
    CryptoError, ManualPairingBootstrap, RandomSource, constant_time_eq, credential_lookup_digest,
    decode_base64url_exact, derive_credential_digest, derive_manual_pairing_key, encode_base64url,
    format_manual_pairing_code, generate_manual_pairing_code, normalize_manual_pairing_code,
    open_manual_pairing_bootstrap, seal_manual_pairing_bootstrap, spki_pin, spki_pin_digest_bytes,
};
use base64::Engine as _;

fn fixture() -> serde_json::Value {
    let text = aiden_testkit::repo_file("rust/parity/fixtures/remote-foundation/crypto-vectors.json");
    serde_json::from_str(&text).unwrap()
}

/// Replays the byte strings the TS random source handed out, one call at a time.
struct Replay(Mutex<VecDeque<Vec<u8>>>);

impl RandomSource for Replay {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let next = self.0.lock().unwrap().pop_front().unwrap();
        assert_eq!(next.len(), buf.len(), "random call sizes follow the TS order");
        buf.copy_from_slice(&next);
        Ok(())
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn manual_pairing_window_matches_the_ts_pairing_service_byte_for_byte() {
    for case in fixture()["manual"].as_array().unwrap() {
        let calls: Vec<Vec<u8>> =
            case["randomCalls"].as_array().unwrap().iter().map(|c| hex(c.as_str().unwrap())).collect();
        // begin(): secret (32), code (13), session id (24), salt (16); seal: nonce (12).
        let code_random = Replay(Mutex::new(VecDeque::from([calls[1].clone()])));
        let code = generate_manual_pairing_code(&code_random).unwrap();
        assert_eq!(format_manual_pairing_code(&code), case["manualCode"].as_str().unwrap());
        let session_id = format!("pairing_{}", encode_base64url(&calls[2]));
        assert_eq!(session_id, case["sessionId"].as_str().unwrap());
        let key = derive_manual_pairing_key(&code, &calls[3], &session_id);
        let expected: ManualPairingBootstrap = serde_json::from_value(case["bootstrap"].clone()).unwrap();
        let nonce_random = Replay(Mutex::new(VecDeque::from([calls[4].clone()])));
        let sealed = seal_manual_pairing_bootstrap(
            &key,
            &calls[3],
            &session_id,
            &expected.expires_at,
            case["payload"].as_str().unwrap(),
            &nonce_random,
        )
        .unwrap();
        assert_eq!(sealed, expected);
        let opened = open_manual_pairing_bootstrap(&sealed, case["manualCode"].as_str().unwrap()).unwrap();
        assert_eq!(opened, case["payload"].as_str().unwrap().as_bytes());
    }
}

#[test]
fn frozen_manual_pairing_vector_opens_and_a_wrong_code_does_not() {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/manual-pairing-vector.json");
    let vector: serde_json::Value = serde_json::from_str(&text).unwrap();
    let bootstrap: ManualPairingBootstrap = serde_json::from_value(vector["bootstrap"].clone()).unwrap();
    let code = vector["code"].as_str().unwrap();
    let opened = open_manual_pairing_bootstrap(&bootstrap, code).unwrap();
    assert_eq!(String::from_utf8(opened).unwrap(), vector["payload"].as_str().unwrap());
    // Lowercase and spaced codes normalize to the same key.
    assert!(open_manual_pairing_bootstrap(&bootstrap, &code.to_lowercase().replace('-', " ")).is_ok());
    assert_eq!(open_manual_pairing_bootstrap(&bootstrap, "0123-4567-89AB-CDEF-GHJM"), Err(CryptoError::Authentication));
    let mut later = bootstrap.clone();
    later.expires_at = "2026-08-21T17:06:00.000Z".to_owned();
    assert_eq!(open_manual_pairing_bootstrap(&later, code), Err(CryptoError::Authentication));
}

#[test]
fn setup_codes_normalize_and_format_like_ts() {
    for pair in fixture()["formatted"].as_array().unwrap() {
        assert_eq!(format_manual_pairing_code(pair[0].as_str().unwrap()), pair[1].as_str().unwrap());
    }
    assert_eq!(normalize_manual_pairing_code("0123 4567-89ab-cdef-ghjk").unwrap(), "0123456789ABCDEFGHJK");
    for bad in
        ["0123-4567-89AB-CDEF-GHJ", "0123-4567-89AB-CDEF-GHJI", "0123-4567-89AB-CDEF-GHJKL", "0123-4567-89AB-CDEF-GHJU"]
    {
        assert_eq!(normalize_manual_pairing_code(bad), Err(CryptoError::InvalidManualCode));
    }
}

#[test]
fn credential_digests_match_the_ts_state_registry() {
    for case in fixture()["credentials"].as_array().unwrap() {
        let credential = case["credential"].as_str().unwrap();
        let salt = decode_base64url_exact(case["saltBase64Url"].as_str().unwrap(), 32).unwrap();
        assert_eq!(credential_lookup_digest(credential), case["lookupDigest"].as_str().unwrap());
        let digest = derive_credential_digest(credential, &salt).unwrap();
        assert_eq!(encode_base64url(&digest), case["credentialDigest"].as_str().unwrap());
        let stored = decode_base64url_exact(case["credentialDigest"].as_str().unwrap(), 32).unwrap();
        assert!(constant_time_eq(&stored, &digest));
        assert!(!constant_time_eq(&stored[..31], &digest[..31].iter().map(|b| b ^ 1).collect::<Vec<_>>()));
        assert!(!constant_time_eq(&stored, &digest[..31]));
    }
}

#[test]
fn spki_pins_round_trip_and_reject_other_forms() {
    let pin = spki_pin(b"not really DER, but any bytes hash the same way");
    let raw = spki_pin_digest_bytes(&pin).unwrap();
    assert_eq!(format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode(raw)), pin);
    for bad in [
        "sha256/nope",
        "sha1/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    ] {
        assert_eq!(spki_pin_digest_bytes(bad), Err(CryptoError::InvalidSpkiFingerprint));
    }
}
