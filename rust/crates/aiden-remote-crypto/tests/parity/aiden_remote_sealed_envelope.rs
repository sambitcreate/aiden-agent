//! port-of: main/services/aiden-remote-sealed-envelope.test.ts

use aiden_remote_crypto::{
    MatchCodeInput, OsRandom, PairingRequestNonce, encode_base64, encode_base64url, generate_pairing_request_key_pair,
    open_pairing_request_envelope_value, pairing_request_commitment, pairing_request_match_code,
    parse_pairing_request_public_key, seal_pairing_request_envelope, x25519_shared_secret,
};
use base64::Engine as _;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatchCodeVector {
    requester_public_key: String,
    server_spki_sha256: String,
    request_id: String,
    requester_nonce: String,
    host_nonce: String,
    host_commitment: String,
    match_code: String,
}

impl MatchCodeVector {
    fn input(&self) -> MatchCodeInput<'_> {
        MatchCodeInput {
            requester_public_key: &self.requester_public_key,
            server_spki_sha256: &self.server_spki_sha256,
            request_id: &self.request_id,
            requester_nonce: PairingRequestNonce::Base64Url(&self.requester_nonce),
            host_nonce: PairingRequestNonce::Base64Url(&self.host_nonce),
        }
    }
}

fn fixture_vectors() -> Vec<MatchCodeVector> {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json");
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
    serde_json::from_value(fixture["pairingRequests"]["matchCodeVectors"].clone()).unwrap()
}

const REQUEST_ID: &str = "pairreq_AwgNEhccISYrMDU6P0RJTlNYXWJnbHF2";
const EXPIRES_AT: &str = "2026-08-18T19:02:00.000Z";

/// `Buffer.from(value, "base64url")` with the first byte flipped, re-encoded.
fn flip(value: &str) -> String {
    let mut bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value).unwrap();
    bytes[0] ^= 1;
    encode_base64url(&bytes)
}

fn flip_spki(value: &str) -> String {
    let mut bytes = base64::engine::general_purpose::STANDARD.decode(&value["sha256/".len()..]).unwrap();
    bytes[0] ^= 1;
    format!("sha256/{}", encode_base64(&bytes))
}

/// ts: match codes and host commitments reproduce the shared contract vectors
#[test]
fn match_codes_and_host_commitments_reproduce_the_shared_contract_vectors() {
    let vectors = fixture_vectors();
    assert!(vectors.len() >= 3);
    // The vectors were produced by an independent implementation and include a code with a
    // leading zero, which must stay six characters long.
    assert!(vectors.iter().any(|vector| vector.match_code.starts_with('0')));
    for vector in &vectors {
        assert_eq!(pairing_request_match_code(&vector.input()).unwrap(), vector.match_code);
        assert_eq!(
            pairing_request_commitment(&vector.request_id, vector.host_nonce.as_str()).unwrap(),
            vector.host_commitment
        );
    }
}

/// ts: every match-code input changes the code
#[test]
fn every_match_code_input_changes_the_code() {
    let vector = fixture_vectors().remove(0);
    let other_request = format!("pairreq_{}", "A".repeat(32));
    let flipped_key = flip(&vector.requester_public_key);
    let flipped_spki = flip_spki(&vector.server_spki_sha256);
    let flipped_requester_nonce = flip(&vector.requester_nonce);
    let flipped_host_nonce = flip(&vector.host_nonce);
    let base = vector.input();
    let variants = [
        MatchCodeInput { requester_public_key: &flipped_key, ..base },
        MatchCodeInput { server_spki_sha256: &flipped_spki, ..base },
        MatchCodeInput { request_id: &other_request, ..base },
        MatchCodeInput { requester_nonce: PairingRequestNonce::Base64Url(&flipped_requester_nonce), ..base },
        MatchCodeInput { host_nonce: PairingRequestNonce::Base64Url(&flipped_host_nonce), ..base },
    ];
    for variant in &variants {
        assert_ne!(pairing_request_match_code(variant).unwrap(), vector.match_code);
    }
}

/// ts: match code inputs are validated rather than coerced
#[test]
fn match_code_inputs_are_validated_rather_than_coerced() {
    let vector = fixture_vectors().remove(0);
    let base = vector.input();
    let zero_key = encode_base64url(&[0_u8; 32]);
    assert!(pairing_request_match_code(&MatchCodeInput { request_id: "pairreq_short", ..base }).is_err());
    assert!(pairing_request_match_code(&MatchCodeInput { server_spki_sha256: "sha256/nope", ..base }).is_err());
    assert!(
        pairing_request_match_code(&MatchCodeInput { host_nonce: PairingRequestNonce::Base64Url("AAAA"), ..base })
            .is_err()
    );
    assert!(pairing_request_match_code(&MatchCodeInput { requester_public_key: &zero_key, ..base }).is_err());
}

/// ts: public keys must be canonical 32-byte base64url and not the zero point
#[test]
fn public_keys_must_be_canonical_32_byte_base64url_and_not_the_zero_point() {
    let pair = generate_pairing_request_key_pair(&OsRandom).unwrap();
    let public_key = pair.public_key;
    assert_eq!(parse_pairing_request_public_key(&public_key).map(|key| key.len()), Some(32));
    assert_eq!(parse_pairing_request_public_key(&format!("{public_key}=")), None);
    assert_eq!(parse_pairing_request_public_key(&public_key[1..]), None);
    assert_eq!(parse_pairing_request_public_key(&encode_base64url(&[0_u8; 32])), None);
    assert_eq!(parse_pairing_request_public_key(&encode_base64(&[1_u8; 32])), None);
    // `parsePairingRequestPublicKey(42)`: a non-string never parses. The Rust signature only
    // accepts text, so the untyped case is the JSON envelope reader's (`hostPublicKey: 42`).
    let not_a_key = serde_json::json!({
        "kind": "aiden-pairing-request-v1", "protocolVersion": 1, "requestId": REQUEST_ID,
        "expiresAt": EXPIRES_AT, "hostPublicKey": 42, "salt": "", "nonce": "", "ciphertext": "A", "tag": "",
    });
    assert!(open_pairing_request_envelope_value(&not_a_key, REQUEST_ID, &public_key, &pair.private_key).is_err());
}

/// ts: a sealed grant opens only with the requester's private key and exact binding
#[test]
fn a_sealed_grant_opens_only_with_the_requester_s_private_key_and_exact_binding() {
    let requester = generate_pairing_request_key_pair(&OsRandom).unwrap();
    let plaintext = br#"{"hello":"desktop"}"#;
    let envelope =
        seal_pairing_request_envelope(REQUEST_ID, EXPIRES_AT, &requester.public_key, plaintext, &OsRandom).unwrap();
    assert_eq!(envelope.kind, "aiden-pairing-request-v1");
    assert_ne!(envelope.host_public_key, requester.public_key);
    assert!(!envelope.ciphertext.contains(&encode_base64url(plaintext)));
    let value = serde_json::to_value(&envelope).unwrap();
    let opened =
        open_pairing_request_envelope_value(&value, REQUEST_ID, &requester.public_key, &requester.private_key).unwrap();
    assert_eq!(opened, plaintext);

    let stranger = generate_pairing_request_key_pair(&OsRandom).unwrap();
    assert!(
        open_pairing_request_envelope_value(&value, REQUEST_ID, &stranger.public_key, &stranger.private_key).is_err()
    );
    // The requester's own key under a substituted public-key claim fails too: the HKDF info
    // binds the exact key the host sealed to.
    assert!(
        open_pairing_request_envelope_value(&value, REQUEST_ID, &stranger.public_key, &requester.private_key).is_err()
    );
    assert!(
        open_pairing_request_envelope_value(
            &value,
            &format!("pairreq_{}", "B".repeat(32)),
            &requester.public_key,
            &requester.private_key
        )
        .is_err()
    );
    for field in ["ciphertext", "tag", "salt", "nonce"] {
        let mut tampered = value.clone();
        tampered[field] = serde_json::Value::String(flip(value[field].as_str().unwrap()));
        assert!(
            open_pairing_request_envelope_value(&tampered, REQUEST_ID, &requester.public_key, &requester.private_key)
                .is_err(),
            "{field}"
        );
    }
    let mut later = value.clone();
    later["expiresAt"] = serde_json::Value::String("2026-08-18T19:03:00.000Z".to_owned());
    assert!(
        open_pairing_request_envelope_value(&later, REQUEST_ID, &requester.public_key, &requester.private_key).is_err()
    );
    let mut extra = value.clone();
    extra["extra"] = serde_json::Value::Bool(true);
    assert!(
        open_pairing_request_envelope_value(&extra, REQUEST_ID, &requester.public_key, &requester.private_key).is_err()
    );
}

/// ts: sealing refuses empty or oversized grants and invalid requester keys
#[test]
fn sealing_refuses_empty_or_oversized_grants_and_invalid_requester_keys() {
    let requester = generate_pairing_request_key_pair(&OsRandom).unwrap();
    let seal =
        |key: &str, plaintext: &[u8]| seal_pairing_request_envelope(REQUEST_ID, EXPIRES_AT, key, plaintext, &OsRandom);
    assert!(seal(&requester.public_key, &[]).is_err());
    assert!(seal(&requester.public_key, &[1_u8; 8_193]).is_err());
    assert!(seal(&encode_base64url(&[0_u8; 32]), b"{}").is_err());
}

/// ts: X25519 agreement refuses low-order peer keys
#[test]
fn x25519_agreement_refuses_low_order_peer_keys() {
    let pair = generate_pairing_request_key_pair(&OsRandom).unwrap();
    // u = 1 is a small-order point on Curve25519; agreement yields all zeroes.
    let mut low_order = [0_u8; 32];
    low_order[0] = 1;
    assert!(x25519_shared_secret(&pair.private_key, &low_order).is_err());
    assert!(x25519_shared_secret(&pair.private_key, &[0_u8; 32]).is_err());
}
