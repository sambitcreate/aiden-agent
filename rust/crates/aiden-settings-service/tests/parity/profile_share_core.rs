//! port-of: main/services/profile-share-core.test.ts
//!
//! The snapshot never becomes a data URL here, so the base64 half of the TS decoder has no
//! counterpart: what follows the image is refused on the bytes instead.

use aiden_settings_service::profile_share::{ProfileSharePngError, validate_profile_share_png};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let body = [kind.as_slice(), data].concat();
    [&u32::try_from(data.len()).unwrap().to_be_bytes()[..], &body, &crc32(&body).to_be_bytes()].concat()
}

/// A one-bit gray PNG. Its pixels are not inflated by the check, only by the re-encoding after it.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[1, 0, 0, 0, 0]].concat();
    [&[137, 80, 78, 71, 13, 10, 26, 10][..], &chunk(b"IHDR", &header), &chunk(b"IDAT", &[0; 64]), &chunk(b"IEND", &[])]
        .concat()
}

/// ts: accepts a complete 1200 by 1600 PNG share image
#[test]
fn accepts_a_complete_1200_by_1600_png_share_image() {
    assert_eq!(validate_profile_share_png(&png(1200, 1600)), Ok(()));
}

/// ts: rejects malformed, non-canonical, or incorrectly sized PNG payloads
#[test]
fn rejects_malformed_non_canonical_or_incorrectly_sized_png_payloads() {
    let error = |image: &[u8]| validate_profile_share_png(image).unwrap_err();
    assert!(error(&png(1600, 1200)).to_string().contains("3:4 share size"));
    assert_eq!(error(b"\xff\xd8\xff\xe0 a JPEG, not a PNG image"), ProfileSharePngError::Signature);

    let whole = png(1200, 1600);
    assert!(error(&whole[..whole.len() - 12]).to_string().contains("incomplete PNG payload"));

    let mut corrupt = whole.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(error(&corrupt).to_string().contains("integrity check"));

    assert_eq!(error(&[whole.as_slice(), &[0, 0, 0]].concat()), ProfileSharePngError::Incomplete);
}
