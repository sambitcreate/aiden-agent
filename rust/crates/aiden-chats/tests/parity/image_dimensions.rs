//! port-of: renderer/shared/image-dimensions.test.ts

use aiden_chats::image_dimensions::image_pixel_size;
use base64::Engine as _;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut header = vec![0u8; 33];
    header[..8].copy_from_slice(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    header[8..12].copy_from_slice(&13u32.to_be_bytes());
    header[12..16].copy_from_slice(b"IHDR");
    header[16..20].copy_from_slice(&width.to_be_bytes());
    header[20..24].copy_from_slice(&height.to_be_bytes());
    header
}

/// ts: reads PNG, GIF, BMP, WebP and JPEG sizes from the header
#[test]
fn reads_png_gif_bmp_webp_and_jpeg_sizes_from_the_header() {
    assert_eq!(image_pixel_size("image/png", &b64(&png_header(1536, 1024))), Some((1536, 1024)));

    let mut gif = vec![0u8; 13];
    gif[..6].copy_from_slice(b"GIF89a");
    gif[6..8].copy_from_slice(&320u16.to_le_bytes());
    gif[8..10].copy_from_slice(&200u16.to_le_bytes());
    assert_eq!(image_pixel_size("image/gif", &b64(&gif)), Some((320, 200)));

    let mut bmp = vec![0u8; 54];
    bmp[..2].copy_from_slice(b"BM");
    bmp[18..22].copy_from_slice(&640i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&(-480i32).to_le_bytes()); // top-down rows
    assert_eq!(image_pixel_size("image/bmp", &b64(&bmp)), Some((640, 480)));

    let mut webp = vec![0u8; 30];
    webp[..4].copy_from_slice(b"RIFF");
    webp[8..12].copy_from_slice(b"WEBP");
    webp[12..16].copy_from_slice(b"VP8X");
    webp[24..27].copy_from_slice(&1023u32.to_le_bytes()[..3]);
    webp[27..30].copy_from_slice(&767u32.to_le_bytes()[..3]);
    assert_eq!(image_pixel_size("image/webp", &b64(&webp)), Some((1024, 768)));

    // SOI, an APP0 segment to skip, then SOF0 (height before width).
    let jpeg = [
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x02, 0xd0, 0x05, 0x00, 0x03, 0,
        0, 0,
    ];
    assert_eq!(image_pixel_size("image/jpeg", &b64(&jpeg)), Some((1280, 720)));
}

/// ts: unreadable or implausible headers reserve nothing
#[test]
fn unreadable_or_implausible_headers_reserve_nothing() {
    assert_eq!(image_pixel_size("image/png", &b64(&png_header(0, 10))), None);
    assert_eq!(image_pixel_size("image/png", &b64(&png_header(100_000, 10))), None);
    assert_eq!(image_pixel_size("image/png", "not base64!"), None);
    assert_eq!(image_pixel_size("image/png", &b64(&[1, 2, 3])), None);
    assert_eq!(image_pixel_size("image/jpeg", &b64(&png_header(10, 10))), None);
    assert_eq!(image_pixel_size("image/heic", &b64(&png_header(10, 10))), None);
}
