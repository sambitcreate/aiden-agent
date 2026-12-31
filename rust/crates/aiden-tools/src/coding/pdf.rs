//! `read_file` on a PDF: its text, for the agent, its helpers and Bots alike
//! (`formatWorkspacePdfReadResult` in `main/services/coding-tools.ts`).

use std::path::Path;

use aiden_pdf::PdfText;
use aiden_shared::attachment_contract::MAX_INLINE_PDF_BYTES;

use super::line_range::LineRange;

const MAX_PDF_BYTES: usize = MAX_INLINE_PDF_BYTES as usize;

/// What `read_file` found.
pub(crate) enum FoundFile {
    /// Any other file: its bytes from the start, and whether it goes on.
    Bytes(Vec<u8>, bool),
    /// A PDF, by its name or its first bytes: its whole text, whatever lines were asked for.
    Pdf(String),
}

/// Reads the file at `path`, which the model named, with `read(limit)`. `refuse` makes the caller's
/// error from what the model is told. Reading the text of a PDF takes up to five seconds.
pub(crate) fn read_file_or_pdf<E>(
    path: &str,
    range: Option<&LineRange>,
    read: impl Fn(usize) -> Result<(Vec<u8>, bool), E>,
    refuse: impl Fn(String) -> E,
) -> Result<FoundFile, E> {
    let named = Path::new(path).extension().is_some_and(|ending| ending.eq_ignore_ascii_case("pdf"));
    let (first, truncated) = read(if named { MAX_PDF_BYTES } else { LineRange::max_bytes(range) })?;
    if !named && !aiden_pdf::is_pdf(&first) {
        return Ok(FoundFile::Bytes(first, truncated));
    }
    let name = Path::new(path).file_name().map_or_else(|| path.into(), |name| name.to_string_lossy());
    let too_large =
        || refuse(format!("{name} is too large to read as a PDF (max {} MB).", MAX_PDF_BYTES / 1024 / 1024));
    let whole = match truncated {
        // It stopped at a text file's limit.
        true if first.len() < MAX_PDF_BYTES => Some(read(MAX_PDF_BYTES)?),
        _ => None,
    };
    let (bytes, truncated) = whole.as_ref().map_or((&first, truncated), |(bytes, truncated)| (bytes, *truncated));
    if truncated || bytes.len() > MAX_PDF_BYTES {
        // A PDF starts with its header; a log or source file only mentions it.
        let text = !named && !first.trim_ascii_start().starts_with(b"%PDF-") && is_text(&first);
        return if text { Ok(FoundFile::Bytes(first, true)) } else { Err(too_large()) };
    }
    let text = aiden_pdf::pdf_text(bytes);
    if !named && no_pages(&text) && is_text(&first) {
        return Ok(FoundFile::Bytes(first, whole.is_some()));
    }
    Ok(FoundFile::Pdf(aiden_pdf::pdf_text_for_prompt(&name, &text)))
}

/// Source code that only mentions a PDF's first bytes is read like any text; main can't read it.
fn no_pages(text: &PdfText) -> bool {
    matches!(text, PdfText::Failed(_) | PdfText::NoText { page_count: 0 })
}

/// UTF-8, but for a character that the read cut in two.
fn is_text(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).map_or_else(|error| error.error_len().is_none(), |text| !text.contains('\0'))
}
