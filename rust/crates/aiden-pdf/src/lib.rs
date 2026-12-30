//! `main/services/pdf-extract-core.ts` and `pdf-extract.ts`: recognises a PDF, tells whether it
//! opens without a password, and reads its text.
//!
//! The bytes come from a file somebody else made, so nothing here recurses, every index is
//! checked, and every scan is charged to a time limit. A PDF that breaks a limit gives the text
//! that was read until then, or an error; it never stops the app.

#![forbid(unsafe_code)]

mod digest;
mod document;
mod encryption;
mod fonts;
mod syntax;
mod text;
mod work;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest as _, Sha256};

pub use encryption::{PdfEncryption, pdf_encryption};

/// `DEFAULT_MAX_PDF_TEXT_CHARS`, in UTF-16 units.
pub const MAX_PDF_TEXT_CHARS: usize = 100_000;
/// `DEFAULT_MAX_PDF_PAGES`.
pub const MAX_PDF_PAGES: usize = 200;
/// `DEFAULT_MAX_PDF_INFLATED_BYTES`: everything unpacked from one file.
pub const MAX_PDF_INFLATED_BYTES: usize = 16 * 1024 * 1024;
/// `DEFAULT_EXTRACTION_TIMEOUT_MS`.
pub const PDF_TEXT_TIME_LIMIT: Duration = Duration::from_millis(5_000);
/// `MAX_EXTRACTION_CACHE_ENTRIES`.
const MAX_CACHED_TEXTS: usize = 64;
/// `MAX_PDF_HEADER_SCAN_BYTES`.
const HEADER_SCAN_BYTES: usize = 1024;

/// `isPdfMagicBytes`: `%PDF-` stands in the first 1024 bytes.
#[must_use]
pub fn is_pdf(bytes: &[u8]) -> bool {
    memchr::memmem::find(&bytes[..bytes.len().min(HEADER_SCAN_BYTES)], b"%PDF-").is_some()
}

/// `PdfTextExtractionResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfText {
    /// The text, page by page.
    Text {
        /// Each page under its own `--- Page N ---`.
        text: String,
        /// Pages looked at.
        page_count: usize,
        /// Some of the file's text is left out.
        truncated: bool,
    },
    /// The pages hold no text that can be selected.
    NoText {
        /// Pages looked at.
        page_count: usize,
    },
    /// It opens with a password only.
    Locked,
    /// It could not be read, and why.
    Failed(String),
}

/// `PdfTextExtractionOptions` with `timeoutMs`.
#[derive(Debug, Clone, Copy)]
pub struct PdfTextLimits {
    /// UTF-16 units of text.
    pub chars: usize,
    /// Pages.
    pub pages: usize,
    /// Bytes unpacked from the file altogether.
    pub inflated_bytes: usize,
    /// Time.
    pub time: Duration,
}

impl Default for PdfTextLimits {
    fn default() -> Self {
        Self {
            chars: MAX_PDF_TEXT_CHARS,
            pages: MAX_PDF_PAGES,
            inflated_bytes: MAX_PDF_INFLATED_BYTES,
            time: PDF_TEXT_TIME_LIMIT,
        }
    }
}

/// `extractPdfTextBounded`: the text of a PDF within `limits`.
#[must_use]
pub fn extract_pdf_text(bytes: &[u8], limits: &PdfTextLimits) -> PdfText {
    if !is_pdf(bytes) {
        return PdfText::Failed("Not a valid PDF file.".to_owned());
    }
    let work = work::Work::new(limits.time);
    let encryption = encryption::encryption_within(bytes, &work);
    if encryption.needs_password && work.check().is_ok() {
        return PdfText::Locked;
    }
    match text::read_pages(bytes, limits, &work) {
        Err(work::OutOfTime) => PdfText::Failed("PDF text extraction timed out.".to_owned()),
        // Its text is there, but encrypted: calling it a scan would be wrong.
        Ok(PdfText::NoText { .. }) if encryption.encrypted => {
            PdfText::Failed("The text of this PDF is encrypted.".to_owned())
        }
        Ok(text) => text,
    }
}

type CachedText = ([u8; 32], Arc<PdfText>);

/// The texts read last, newest at the end.
static CACHE: Mutex<Vec<CachedText>> = Mutex::new(Vec::new());

/// `extractPdfTextIsolated`: the text of a PDF within the usual limits, kept for the next request
/// with the same file. It can take [`PDF_TEXT_TIME_LIMIT`], so never call it on the window's thread.
#[must_use]
pub fn pdf_text(bytes: &[u8]) -> Arc<PdfText> {
    let key: [u8; 32] = Sha256::digest(bytes).into();
    let cache = || CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let known = {
        let mut cache = cache();
        cache.iter().position(|(cached, _)| *cached == key).map(|at| {
            let hit = cache.remove(at);
            let text = Arc::clone(&hit.1);
            cache.push(hit);
            text
        })
    };
    if let Some(text) = known {
        return text;
    }
    let text = Arc::new(extract_pdf_text(bytes, &PdfTextLimits::default()));
    let mut cache = cache();
    cache.retain(|(cached, _)| *cached != key);
    cache.push((key, Arc::clone(&text)));
    let extra = cache.len().saturating_sub(MAX_CACHED_TEXTS);
    cache.drain(..extra);
    text
}

/// [`pdf_text`] of a file as a message carries it.
fn text_of_base64(base64: &str) -> Arc<PdfText> {
    match STANDARD.decode(base64) {
        Ok(bytes) => pdf_text(&bytes),
        Err(_) => Arc::new(PdfText::Failed("Not a valid PDF file.".to_owned())),
    }
}

/// `warmPdfTextCacheFromBase64`: reads the texts of these files now, so that a request built from
/// them doesn't have to. It blocks as [`pdf_text`] does.
pub fn read_pdf_texts_ahead<'a>(files: impl IntoIterator<Item = &'a str>) {
    for file in files {
        text_of_base64(file);
    }
}

/// How many characters of text to count for a PDF of `size` bytes that nobody read yet.
#[must_use]
pub fn priced_text_chars(size: f64) -> usize {
    if size > 0.0 { (size as usize).min(MAX_PDF_TEXT_CHARS) } else { MAX_PDF_TEXT_CHARS }
}

/// `extractPdfTextFromBase64ForPrompt`: what a model without PDF input reads in place of this file.
#[must_use]
pub fn attached_pdf_text(base64: &str, name: &str) -> String {
    pdf_text_for_prompt(name, &text_of_base64(base64))
}

/// `formatExtractedPdfForPrompt`: what a model without PDF input reads in place of the file.
#[must_use]
pub fn pdf_text_for_prompt(name: &str, text: &PdfText) -> String {
    match text {
        PdfText::Text { text, .. } => format!("Attached PDF (extracted text): {name}\n```\n{text}\n```"),
        PdfText::NoText { .. } => format!(
            "[PDF attachment notice: \"{name}\" contains no selectable text (it may be a scanned or image-only PDF). \
             OCR is not run locally; switch to a PDF-capable model such as Claude, Gemini, or GPT to inspect its pages \
             visually.]"
        ),
        PdfText::Locked => format!(
            "[PDF attachment notice: \"{name}\" is password-protected and cannot be read. Ask the user to attach an \
             unlocked copy.]"
        ),
        PdfText::Failed(_) => format!(
            "[PDF attachment notice: Aiden could not extract text from \"{name}\". Switch to a PDF-capable model to \
             inspect it directly.]"
        ),
    }
}
