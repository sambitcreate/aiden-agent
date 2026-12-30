//! port-of: main/services/pdf-extract.test.ts

use std::time::Duration;

use aiden_pdf::{
    MAX_PDF_TEXT_CHARS, PdfEncryption, PdfText, PdfTextLimits, extract_pdf_text, is_pdf, pdf_encryption, pdf_text,
    pdf_text_for_prompt,
};
use aiden_testkit::pdf::{PdfWriter, encrypted_pdf, locked_pdf, pdf, permissions_only_pdf};
use pretty_assertions::assert_eq;

use crate::{deflated, page, text};

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// ts: pdf-extract-core extracts multi-page FlateDecode text, handles scanned PDFs, and caps output
#[test]
fn extracts_multi_page_text_handles_scanned_pdfs_and_caps_output() {
    let mut writer = PdfWriter::default();
    writer.object("<< /Type /Catalog /Pages 2 0 R >>");
    writer.object("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>");
    for words in ["Hello from page one.", "Second page details."] {
        let content = format!("BT /F1 12 Tf 72 720 Td ({words}) Tj ET\n");
        let content = writer.stream("/Filter /FlateDecode", &deflated(content.as_bytes()));
        writer.object(format!("<< /Type /Page /Parent 2 0 R /Contents {content} 0 R >>"));
    }
    let two_pages = writer.finish();
    assert!(is_pdf(&two_pages));
    assert_eq!(pdf_encryption(&two_pages), PdfEncryption { encrypted: false, needs_password: false });
    let expected = PdfText::Text {
        text: "--- Page 1 ---\nHello from page one.\n\n--- Page 2 ---\nSecond page details.".to_owned(),
        page_count: 2,
        truncated: false,
    };
    assert_eq!(extract_pdf_text(&two_pages, &PdfTextLimits::default()), expected);
    let cached = pdf_text(&two_pages);
    assert_eq!(*cached, expected);
    assert!(std::sync::Arc::ptr_eq(&cached, &pdf_text(&two_pages)), "the same file is read once");
    assert_eq!(
        pdf_text_for_prompt("report.pdf", &pdf_text(&pdf(&["One page."]))),
        "Attached PDF (extracted text): report.pdf\n```\n--- Page 1 ---\nOne page.\n```"
    );

    let scan = extract_pdf_text(&pdf(&["", ""]), &PdfTextLimits::default());
    assert_eq!(scan, PdfText::NoText { page_count: 2 });
    assert_eq!(
        pdf_text_for_prompt("scan.pdf", &scan),
        "[PDF attachment notice: \"scan.pdf\" contains no selectable text (it may be a scanned or image-only PDF). OCR \
         is not run locally; switch to a PDF-capable model such as Claude, Gemini, or GPT to inspect its pages \
         visually.]"
    );

    let (capped, truncated) = text(&pdf(&["A".repeat(MAX_PDF_TEXT_CHARS + 5_000).as_str()]));
    assert!(truncated);
    assert_eq!(utf16_len(&capped), MAX_PDF_TEXT_CHARS);
    assert!(capped.ends_with("A\n… [truncated]"));
}

/// ts: pdf encryption detection rejects open-password PDFs and admits permissions-only PDFs
#[test]
fn encryption_detection_rejects_open_password_pdfs_and_admits_permissions_only_pdfs() {
    let locked = locked_pdf(&["Secret"]);
    assert_eq!(pdf_encryption(&locked), PdfEncryption { encrypted: true, needs_password: true });
    let refused = extract_pdf_text(&locked, &PdfTextLimits::default());
    assert_eq!(refused, PdfText::Locked);
    assert_eq!(
        pdf_text_for_prompt("pay.pdf", &refused),
        "[PDF attachment notice: \"pay.pdf\" is password-protected and cannot be read. Ask the user to attach an \
         unlocked copy.]"
    );
    let open = permissions_only_pdf(&["Public"]);
    assert_eq!(pdf_encryption(&open), PdfEncryption { encrypted: true, needs_password: false });
    assert_eq!(text(&open).0, "--- Page 1 ---\nPublic");
}

/// The empty password, as each revision of the standard security handler checks it. The values
/// were made with OpenSSL and Python's hashlib from the algorithms of ISO 32000.
#[test]
fn every_revision_admits_the_empty_password_and_no_other() {
    let owner = "aa".repeat(32);
    let old = |numbers: &str, user: &str| format!("{numbers} /P -4 /O <{owner}> /U <{user}>");
    let zeros = "00".repeat(16);
    let r3 = format!("8859b0771e3e0bc33ed0138d42bb06a4{zeros}");
    for (name, entries) in [
        ("2", old("/V 1 /R 2", "9244c3159086b521a7aceaf151e0103df745dcd011c6224eb14462c470af513f")),
        ("3", old("/V 2 /R 3 /Length 128", &r3)),
        ("3, unsigned", old("/V 2 /R 3 /Length 128", &r3).replace("/P -4", "/P 4294967292")),
        // As Acrobat writes it: the crypt filter's own length, in bytes, stands in front.
        ("4", old("/CF << /StdCF << /AuthEvent /DocOpen /CFM /AESV2 /Length 16 >> >> /V 4 /R 4 /Length 128", &r3)),
        (
            "4 with readable metadata",
            old("/V 4 /R 4 /Length 128 /EncryptMetadata false", &format!("a5ba3be77ad12bf253376fd7d4cf681e{zeros}")),
        ),
        (
            "5",
            "/V 5 /R 5 /U <766edcd872bc061516ae2c8cd27773e4466e9961ccf7041db4e61118e86a657c\
             73616c7473616c746b657973616c7421>"
                .to_owned(),
        ),
        (
            "6",
            "/V 5 /R 6 /U <f383e1cdcd8e7e67f45a599473d3f5a7bd181c381364391074cafe0713e3331d\
             73616c7473616c746b657973616c7421>"
                .to_owned(),
        ),
    ] {
        let check = |entries: &str| pdf_encryption(&encrypted_pdf(&["Words"], entries)).needs_password;
        assert!(!check(&entries), "revision {name} opens without a password");
        let other = entries.replace("/U <", "/U <0");
        assert!(check(&other), "revision {name} with another check value is locked");
    }
    // A handler this app doesn't know, and a dictionary that is not there.
    let foreign = encrypted_pdf(&["Words"], &old("/V 2 /R 3 /Length 128", &r3));
    let foreign = String::from_utf8_lossy(&foreign).replace("/Standard", "/Adobe.PubSec").into_bytes();
    assert!(pdf_encryption(&foreign).needs_password);
    assert!(pdf_encryption(b"%PDF-1.4\ntrailer << /Encrypt 99 0 R >>").needs_password);
}

/// Text that stands in an encrypted file and can't be read is not called a scan.
#[test]
fn encrypted_text_is_an_error_not_a_scan() {
    let open = permissions_only_pdf(&[""]);
    let text = extract_pdf_text(&open, &PdfTextLimits::default());
    assert_eq!(text, PdfText::Failed("The text of this PDF is encrypted.".to_owned()));
    assert_eq!(
        pdf_text_for_prompt("bank.pdf", &text),
        "[PDF attachment notice: Aiden could not extract text from \"bank.pdf\". Switch to a PDF-capable model to \
         inspect it directly.]"
    );
}

#[test]
fn every_limit_ends_the_reading() {
    let limits = PdfTextLimits::default();
    let pages: Vec<String> = (1..=5).map(|page| format!("Page {page} of the book.")).collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let book = pdf(&pages);

    let PdfText::Text { text, page_count: 2, truncated: true } =
        extract_pdf_text(&book, &PdfTextLimits { pages: 2, ..limits })
    else {
        panic!("two pages");
    };
    assert_eq!(text, "--- Page 1 ---\nPage 1 of the book.\n\n--- Page 2 ---\nPage 2 of the book.\n… [truncated]");

    let PdfText::Text { text, truncated: true, .. } =
        extract_pdf_text(&book, &PdfTextLimits { inflated_bytes: 100, ..limits })
    else {
        panic!("a part of the pages");
    };
    assert!(text.contains("Page 1 of") && !text.contains("Page 4 of"), "{text}");

    let PdfText::Text { text, truncated: true, .. } = extract_pdf_text(&book, &PdfTextLimits { chars: 50, ..limits })
    else {
        panic!("50 characters");
    };
    assert_eq!(utf16_len(&text), 50);

    assert_eq!(
        extract_pdf_text(&book, &PdfTextLimits { time: Duration::ZERO, ..limits }),
        PdfText::Failed("PDF text extraction timed out.".to_owned())
    );
    assert_eq!(extract_pdf_text(b"plain words", &limits), PdfText::Failed("Not a valid PDF file.".to_owned()));

    // 60 MB of blanks in a few kilobytes: a stream gives no more than 4 MiB.
    let mut bomb = vec![b' '; 60 * 1024 * 1024];
    bomb.splice(..0, *b"BT (Before the blanks.) Tj ");
    bomb.extend(b" (After them.) Tj ET");
    let (words, truncated) = crate::text(&page(&bomb, "", |_| {}));
    assert_eq!((words.as_str(), truncated), ("--- Page 1 ---\nBefore the blanks.\n… [truncated]", true));
}

/// A signature further into the file than 1024 bytes is none.
#[test]
fn the_signature_stands_at_the_beginning() {
    let after = |bytes: usize| [vec![b'x'; bytes], b"%PDF-1.7".to_vec()].concat();
    assert!(is_pdf(&after(0)) && is_pdf(&after(1019)));
    assert!(!is_pdf(&after(1020)) && !is_pdf(b"%PDF") && !is_pdf(b""));
}
