//! `main/services/profile-share-core.ts`: the snapshot must be one whole PNG of the share size.

use aiden_limits::profile_share_data::{PROFILE_SHARE_HEIGHT, PROFILE_SHARE_WIDTH};

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
/// The largest snapshot.
pub const MAX_SHARE_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Why a snapshot is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProfileSharePngError {
    #[error("The profile snapshot is empty or too large.")]
    Size,
    #[error("The profile snapshot has an invalid PNG signature.")]
    Signature,
    #[error("The profile snapshot has a malformed PNG chunk.")]
    Chunk,
    #[error("The profile snapshot has an invalid PNG chunk type.")]
    ChunkType,
    #[error("The profile snapshot failed its PNG integrity check.")]
    Integrity,
    #[error("The profile snapshot is missing PNG dimensions.")]
    MissingHeader,
    #[error("The profile snapshot must use Aiden's 3:4 share size.")]
    Dimensions,
    #[error("The profile snapshot uses an unsupported PNG format.")]
    Format,
    #[error("The profile snapshot contains duplicate PNG dimensions.")]
    DuplicateHeader,
    #[error("The profile snapshot has an incomplete PNG payload.")]
    Incomplete,
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ if crc & 1 == 1 { 0xedb8_8320 } else { 0 })
    })
}

/// The big-endian number at the front of `bytes`, and the rest.
fn read_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    bytes.split_first_chunk::<4>().map(|(head, rest)| (u32::from_be_bytes(*head), rest))
}

fn check_header(data: &[u8]) -> Result<(), ProfileSharePngError> {
    let Some((width, rest)) = read_u32(data) else { return Err(ProfileSharePngError::MissingHeader) };
    let Some((height, &[bit_depth, color_type, compression, filter, interlace])) = read_u32(rest) else {
        return Err(ProfileSharePngError::MissingHeader);
    };
    if (width, height) != (PROFILE_SHARE_WIDTH, PROFILE_SHARE_HEIGHT) {
        return Err(ProfileSharePngError::Dimensions);
    }
    let depth_fits = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        _ => false,
    };
    if depth_fits && compression == 0 && filter == 0 && interlace <= 1 {
        Ok(())
    } else {
        Err(ProfileSharePngError::Format)
    }
}

/// `decodeProfileSharePng`, for bytes: a complete PNG of the share size, with nothing after it.
///
/// # Errors
/// What is wrong with the image.
pub fn validate_profile_share_png(image: &[u8]) -> Result<(), ProfileSharePngError> {
    if image.len() < 24 || image.len() > MAX_SHARE_IMAGE_BYTES {
        return Err(ProfileSharePngError::Size);
    }
    let mut rest = image.strip_prefix(&PNG_SIGNATURE).ok_or(ProfileSharePngError::Signature)?;
    let mut first = true;
    let mut saw_image_data = false;
    while rest.len() >= 12 {
        let Some((length, chunk)) = read_u32(rest) else { break };
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        // The type, the data and the checksum.
        let Some((body, after)) = length.checked_add(4).and_then(|size| chunk.split_at_checked(size)) else {
            return Err(ProfileSharePngError::Chunk);
        };
        let Some((crc, next)) = read_u32(after) else { return Err(ProfileSharePngError::Chunk) };
        let (kind, data) = body.split_at(4);
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return Err(ProfileSharePngError::ChunkType);
        }
        if crc != crc32(body) {
            return Err(ProfileSharePngError::Integrity);
        }
        match (kind, first) {
            (b"IHDR", true) => check_header(data)?,
            (_, true) => return Err(ProfileSharePngError::MissingHeader),
            (b"IHDR", false) => return Err(ProfileSharePngError::DuplicateHeader),
            (b"IDAT", false) => saw_image_data = true,
            (b"IEND", false) => {
                let complete = data.is_empty() && saw_image_data && next.is_empty();
                return if complete { Ok(()) } else { Err(ProfileSharePngError::Incomplete) };
            }
            _ => {}
        }
        first = false;
        rest = next;
    }
    Err(ProfileSharePngError::Incomplete)
}
