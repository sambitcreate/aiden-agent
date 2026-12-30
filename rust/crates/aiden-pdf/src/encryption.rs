//! `detectPdfEncryption`: whether a PDF opens without a password.
//!
//! A PDF that only limits printing or copying is encrypted too, with an empty password, and opens
//! in every viewer. The empty password is tried the way the file's revision asks for.

use aes::Aes128;
use cbc::cipher::{BlockModeEncrypt as _, KeyIvInit as _, block_padding::NoPadding};
use memchr::memmem;
use sha2::{Digest as _, Sha256, Sha384, Sha512};

use crate::digest::{md5, rc4};
use crate::is_pdf;
use crate::syntax::{
    Lexer, ObjectId, Token, integer_of, name_of, object_header, reference, string_bytes, string_of, value_of,
};

/// `PDF_STANDARD_PADDING`.
const PADDING: [u8; 32] = [
    0x28, 0xbf, 0x4e, 0x5e, 0x4e, 0x75, 0x8a, 0x41, 0x64, 0x00, 0x4e, 0x56, 0xff, 0xfa, 0x01, 0x08, 0x2e, 0x2e, 0x00,
    0xb6, 0xd0, 0x68, 0x3e, 0x80, 0x2f, 0x0c, 0xa9, 0xfe, 0x64, 0x53, 0x69, 0x7a,
];

/// `PdfEncryptionCheck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfEncryption {
    /// The file is encrypted.
    pub encrypted: bool,
    /// It opens with a password only.
    pub needs_password: bool,
}

/// `detectPdfEncryption`.
#[must_use]
pub fn pdf_encryption(bytes: &[u8]) -> PdfEncryption {
    const ENCRYPT: &[u8] = b"/Encrypt";
    let open = PdfEncryption { encrypted: false, needs_password: false };
    if !is_pdf(bytes) {
        return open;
    }
    let values = || {
        memmem::rfind_iter(bytes, ENCRYPT).filter_map(|at| bytes.get(at + ENCRYPT.len()..)).filter(|value| {
            value.first().is_none_or(|next| !next.is_ascii_alphanumeric() && *next != b'_' && *next != b'-')
        })
    };
    if values().next().is_none() {
        return open;
    }
    // The last one that names a dictionary. When none does, the file counts as locked.
    let dictionary = values().take(MAX_ENCRYPTION_ENTRIES).find_map(|value| {
        let value = &value[..value.len().min(MAX_ENCRYPTION_BYTES)];
        match Lexer::new(value).next()? {
            Token::DictionaryStart => Some(value),
            Token::Word(_) => Some(object_body(bytes, reference(&value[..value.len().min(40)])?)?),
            _ => None,
        }
    });
    let opens = dictionary.is_some_and(|dictionary| empty_password_opens(dictionary, first_file_id(bytes).as_deref()));
    PdfEncryption { encrypted: true, needs_password: !opens }
}

/// A file has one for each time it was saved again; each may cost a search through the file.
const MAX_ENCRYPTION_ENTRIES: usize = 64;
/// More than any encryption dictionary takes.
const MAX_ENCRYPTION_BYTES: usize = 64 * 1024;

/// `findObjectBody`: the dictionary of an object, as it was last written.
fn object_body(bytes: &[u8], id: ObjectId) -> Option<&[u8]> {
    let at = memmem::rfind_iter(bytes, b"obj").find(|at| object_header(bytes, *at) == Some(id))?;
    let body = &bytes[at + 3..];
    let body = &body[..body.len().min(MAX_ENCRYPTION_BYTES)];
    let mut lexer = Lexer::new(body);
    lexer.skip_space();
    Some(lexer.rest())
}

/// `parseTrailerFirstId`.
fn first_file_id(bytes: &[u8]) -> Option<Vec<u8>> {
    memmem::rfind_iter(bytes, b"/ID").find_map(|at| {
        let value = &bytes[at + 3..];
        let mut lexer = Lexer::new(&value[..value.len().min(MAX_ENCRYPTION_BYTES)]);
        (lexer.next()? == Token::ArrayStart).then_some(())?;
        string_bytes(lexer.next()?)
    })
}

/// `computeR6UserHash` for the empty password (ISO 32000-2, algorithm 2.B).
fn revision_6_hash(salt: &[u8]) -> [u8; 32] {
    let mut key = Sha256::digest(salt).to_vec();
    for round in 0..=512_u32 {
        let repeated = key.repeat(64);
        let Ok(cipher) = cbc::Encryptor::<Aes128>::new_from_slices(&key[..16], &key[16..32]) else { break };
        let encrypted = cipher.encrypt_padded_vec::<NoPadding>(&repeated);
        // 256 leaves 1 when divided by 3, so the number leaves what its digits' sum does.
        key = match encrypted.iter().take(16).map(|byte| u32::from(*byte)).sum::<u32>() % 3 {
            0 => Sha256::digest(&encrypted).to_vec(),
            1 => Sha384::digest(&encrypted).to_vec(),
            _ => Sha512::digest(&encrypted).to_vec(),
        };
        if round >= 63 && encrypted.last().is_none_or(|last| u32::from(*last) <= round - 31) {
            break;
        }
    }
    std::array::from_fn(|index| key[index])
}

/// The length of the file key in bytes.
fn key_length(dictionary: &[u8], version: i64) -> usize {
    let bits = match (version, integer_of(dictionary, "Length")) {
        (1, _) => 40,
        // Some writers give bytes.
        (_, Some(bytes @ 5..=16)) => bytes * 8,
        (_, Some(bits)) => bits,
        (4, None) => 128,
        (_, None) => 40,
    };
    usize::try_from(bits / 8).unwrap_or_default().clamp(5, 16)
}

/// `emptyPasswordAuthenticatesStandard`.
fn empty_password_opens(dictionary: &[u8], file_id: Option<&[u8]>) -> bool {
    if name_of(dictionary, "Filter").is_some_and(|filter| filter != b"Standard") {
        return false;
    }
    let (Some(revision), Some(user)) = (integer_of(dictionary, "R"), string_of(dictionary, "U")) else {
        return false;
    };
    if revision == 5 || revision == 6 {
        let (Some(expected), Some(salt)) = (user.get(..32), user.get(32..40)) else { return false };
        let hash = if revision == 5 { Sha256::digest(salt).into() } else { revision_6_hash(salt) };
        return hash[..] == *expected;
    }
    if !(2..=4).contains(&revision) {
        return false;
    }
    let (Some(owner), Some(permissions)) = (string_of(dictionary, "O"), integer_of(dictionary, "P")) else {
        return false;
    };
    let Some(owner) = owner.get(..32) else { return false };
    let file_id = file_id.unwrap_or_default();
    let key_length = key_length(dictionary, integer_of(dictionary, "V").unwrap_or(1));

    // Some writers give the permissions as an unsigned number; the low four bytes are the same.
    let permissions = &permissions.to_le_bytes()[..4];
    let mut input = [&PADDING[..], owner, permissions, file_id].concat();
    let plain_metadata = value_of(dictionary, "EncryptMetadata").is_some_and(|value| value.starts_with(b"false"));
    if revision >= 4 && plain_metadata {
        input.extend([0xff; 4]);
    }
    let mut key = md5(&input);
    if revision >= 3 {
        for _ in 0..50 {
            key = md5(&key[..key_length]);
        }
    }
    let key = &key[..key_length];
    if revision == 2 {
        return user.get(..32) == Some(&rc4(key, &PADDING)[..]);
    }
    let mut check = md5(&[&PADDING[..], file_id].concat()).to_vec();
    for round in 0..20_u8 {
        let round_key: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
        check = rc4(&round_key, &check);
    }
    user.get(..16) == Some(&check[..])
}
