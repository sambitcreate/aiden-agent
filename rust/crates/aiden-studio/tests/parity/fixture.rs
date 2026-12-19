//! Shared test fixtures for `aiden-studio` parity tests (`main/services/studio-assets/test-fixture.ts`).

use std::sync::{Arc, Mutex};

use aiden_studio::{
    StudioAssetThumbnailEdge, StudioAssetThumbnailInput, StudioAssetThumbnailOutput, StudioAssetThumbnailer,
};

/// Minimal valid PNG carrying `width`, `height`, and a `seed` byte pair in `IDAT`.
pub fn png_bytes(width: u32, height: u32, seed: u16) -> Vec<u8> {
    fn chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + data.len());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0u8; 4]);
        out
    }

    let mut header = [0u8; 13];
    header[0..4].copy_from_slice(&width.to_be_bytes());
    header[4..8].copy_from_slice(&height.to_be_bytes());
    header[8] = 8;
    header[9] = 6;

    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    out.extend_from_slice(&chunk(b"IHDR", &header));
    out.extend_from_slice(&chunk(b"IDAT", &[(seed & 0xff) as u8, ((seed >> 8) & 0xff) as u8]));
    out.extend_from_slice(&chunk(b"IEND", &[]));
    out
}

/// Minimal JPEG: SOI, one baseline SOF0 frame header, EOI.
pub fn jpeg_bytes(width: u16, height: u16) -> Vec<u8> {
    let mut frame = [0u8; 11];
    frame[0..2].copy_from_slice(&11u16.to_be_bytes());
    frame[2] = 8;
    frame[3..5].copy_from_slice(&height.to_be_bytes());
    frame[5..7].copy_from_slice(&width.to_be_bytes());
    frame[7] = 1;
    frame[8] = 1;
    frame[9] = 0x11;

    let mut out = Vec::with_capacity(17);
    out.extend_from_slice(&[0xff, 0xd8, 0xff, 0xc0]);
    out.extend_from_slice(&frame);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

/// A RIFF/WEBP container holding exactly the given chunks (padded to even length).
pub fn webp_container_bytes(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (chunk_type, data) in chunks {
        body.extend_from_slice(*chunk_type);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        if (data.len() & 1) == 1 {
            body.push(0);
        }
    }
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    out
}

/// Minimal lossless (`VP8L`) or lossy (`VP8`) WebP carrying only the header dimensions.
pub fn webp_bytes(width: u32, height: u32, lossy_vp8: bool) -> Vec<u8> {
    if !lossy_vp8 {
        let mut data = [0u8; 6];
        data[0] = 0x2f;
        let packed = ((width - 1) & 0x3fff) | (((height - 1) & 0x3fff) << 14);
        data[1..5].copy_from_slice(&packed.to_le_bytes());
        return webp_container_bytes(&[(b"VP8L", &data)]);
    }
    let mut data = [0u8; 10];
    data[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
    data[6..8].copy_from_slice(&(width as u16).to_le_bytes());
    data[8..10].copy_from_slice(&(height as u16).to_le_bytes());
    webp_container_bytes(&[(b"VP8 ", &data)])
}

/// Recording fake thumbnailer (`fakeThumbnailer`).
#[derive(Clone, Default)]
pub struct FakeThumbnailer {
    state: Arc<Mutex<FakeThumbnailerState>>,
}

#[derive(Default)]
struct FakeThumbnailerState {
    calls: Vec<u32>,
    failures: usize,
}

impl FakeThumbnailer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fail_next(&self) {
        self.state.lock().unwrap().failures += 1;
    }

    pub fn calls(&self) -> Vec<u32> {
        self.state.lock().unwrap().calls.clone()
    }
}

impl StudioAssetThumbnailer for FakeThumbnailer {
    fn render(&self, input: StudioAssetThumbnailInput) -> Result<StudioAssetThumbnailOutput, String> {
        let edge = input.edge.pixels();
        let should_fail = {
            let mut state = self.state.lock().unwrap();
            state.calls.push(edge);
            if state.failures > 0 {
                state.failures -= 1;
                true
            } else {
                false
            }
        };
        if should_fail {
            return Err("decode failed".to_owned());
        }
        let _ = StudioAssetThumbnailEdge::Edge256;
        Ok(StudioAssetThumbnailOutput { bytes: png_bytes(edge, edge, 7), width: edge, height: edge })
    }
}
