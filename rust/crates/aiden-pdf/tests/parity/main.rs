//! Parity tests for `aiden-pdf`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests fail loudly")]

mod damaged;
mod pdf_extract;
mod real_files;

use std::io::Write as _;

use aiden_pdf::{PdfText, PdfTextLimits, extract_pdf_text};
use aiden_testkit::pdf::PdfWriter;

/// `deflateSync`.
fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// The text of a PDF that has some, and whether it is all of it.
fn text(pdf: &[u8]) -> (String, bool) {
    match extract_pdf_text(pdf, &PdfTextLimits::default()) {
        PdfText::Text { text, truncated, .. } => (text, truncated),
        other => panic!("no text: {other:?}"),
    }
}

/// One page that runs `content`. `resources` are its fonts; objects from 4 on come from `more`.
fn page(content: &[u8], resources: &str, more: impl FnOnce(&mut PdfWriter)) -> Vec<u8> {
    let mut pdf = PdfWriter::default();
    pdf.object("<< /Type /Catalog /Pages 2 0 R >>");
    pdf.object("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    pdf.object(format!("<< /Type /Page /Parent 2 0 R /Resources << {resources} >> /Contents 4 0 R >>"));
    pdf.stream("/Filter /FlateDecode", &deflated(content));
    more(&mut pdf);
    pdf.finish()
}
