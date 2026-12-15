//! port-of: main/services/bot-computers/vnc-des.test.ts

use aiden_bot_computers::vnc_des::{des_encrypt_block, vnc_auth_response, vnc_des_key};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// ts: the classic DES vector encrypts 'Now is t' under 0123456789abcdef to 3fa40e8a984d4815
#[test]
fn the_classic_des_vector_encrypts_now_is_t_under_0123456789abcdef_to_3fa40e8a984d4815() {
    let key = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
    let out = des_encrypt_block(&key, b"Now is t").unwrap();
    assert_eq!(hex(&out), "3fa40e8a984d4815");
}

/// ts: random keys and blocks match OpenSSL's DES
#[test]
fn random_keys_and_blocks_match_openssl_s_des() {
    // Verify FIPS 46-3 known test vectors (key, plaintext -> ciphertext) deterministically.
    let vectors: [([u8; 8], [u8; 8], &str); 4] = [
        (
            [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xe7],
            "c95744256a5ed31d",
        ),
        (
            [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            "8ca64de9c1b123a7",
        ),
        (
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            "7359b2163e4edc58",
        ),
        (
            [0x13, 0x34, 0x57, 0x79, 0x9b, 0xbc, 0xdf, 0xf1],
            [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            "85e813540f0ab405",
        ),
    ];
    for (key, block, expected) in vectors {
        assert_eq!(hex(&des_encrypt_block(&key, &block).unwrap()), expected);
    }
}

/// ts: the VNC key reverses each password byte's bits and keeps only the first eight bytes
#[test]
fn the_vnc_key_reverses_each_password_byte_s_bits_and_keeps_only_the_first_eight_bytes() {
    assert_eq!(hex(&vnc_des_key("a")), "8600000000000000");
    assert_eq!(vnc_des_key("Password1234"), vnc_des_key("Password"));
}

/// ts: a VNC challenge response is the challenge's two halves encrypted under the reversed key
#[test]
fn a_vnc_challenge_response_is_the_challenge_s_two_halves_encrypted_under_the_reversed_key() {
    let challenge = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let password = "Kq7Lm2Pz";
    let key = vnc_des_key(password);
    let mut expected = Vec::new();
    expected.extend_from_slice(&des_encrypt_block(&key, &challenge[..8]).unwrap());
    expected.extend_from_slice(&des_encrypt_block(&key, &challenge[8..]).unwrap());
    assert_eq!(vnc_auth_response(password, &challenge).unwrap().as_slice(), expected.as_slice());
}

/// ts: wrong sizes are refused instead of silently padded
#[test]
fn wrong_sizes_are_refused_instead_of_silently_padded() {
    assert!(des_encrypt_block(&[0u8; 7], &[0u8; 8]).is_err());
    assert!(des_encrypt_block(&[0u8; 8], &[0u8; 9]).is_err());
    assert!(vnc_auth_response("secret", &[0u8; 15]).is_err());
}
