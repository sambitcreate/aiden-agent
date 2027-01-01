//! `rememberPdfFilename` / `lookupPdfFilename` (`main/services/generation-messages.ts`): the names
//! of PDFs by their bytes. A journal keeps a PDF as its bytes alone, as the Electron app does, but a
//! request names the file.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::{Mutex, PoisonError};

/// `MAX_REMEMBERED_PDF_FILENAMES`.
const MAX_REMEMBERED: usize = 256;
/// What a PDF is called whose name nobody knows.
const UNNAMED: &str = "document.pdf";

/// The files named last, newest at the end.
static NAMES: Mutex<Vec<(FileKey, String)>> = Mutex::new(Vec::new());

/// The whole file counts, where main compares its length and both ends: two invoices from one
/// template can agree in those.
type FileKey = (usize, u64);

fn key(base64: &str) -> FileKey {
    let mut hasher = DefaultHasher::new();
    base64.hash(&mut hasher);
    (base64.len(), hasher.finish())
}

/// Remembers what the PDF with these bytes is called.
pub fn remember_pdf_name(base64: &str, name: &str) {
    let key = key(base64);
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    names.retain(|(known, _)| *known != key);
    names.push((key, name.to_owned()));
    let extra = names.len().saturating_sub(MAX_REMEMBERED);
    names.drain(..extra);
}

/// The name of the PDF with these bytes, or `document.pdf`.
#[must_use]
pub fn pdf_name(base64: &str) -> String {
    known_pdf_name(base64).unwrap_or_else(|| UNNAMED.to_owned())
}

/// The name of the PDF with these bytes, if it was seen.
#[must_use]
pub fn known_pdf_name(base64: &str) -> Option<String> {
    let key = key(base64);
    let names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    names.iter().find(|(known, _)| *known == key).map(|(_, name)| name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_agree_in_length_and_at_both_ends_keep_their_own_names() {
        let file = |middle: &str| format!("{}{middle}{}", "JVBERi0x".repeat(20), "JSVFT0YK".repeat(20));
        let (march, april) = (file("bWFy"), file("YXBy"));
        remember_pdf_name(&march, "march.pdf");
        remember_pdf_name(&april, "april.pdf");
        assert_eq!((pdf_name(&march), pdf_name(&april)), ("march.pdf".to_owned(), "april.pdf".to_owned()));
        remember_pdf_name(&march, "march-2.pdf");
        assert_eq!(pdf_name(&march), "march-2.pdf");
        assert_eq!(pdf_name("bm9ib2R5"), "document.pdf");
    }
}
