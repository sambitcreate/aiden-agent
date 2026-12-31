//! port-of: main/services/pdf-extract.test.ts
//!
//! Attaching PDFs; the reading of their text is in `aiden-pdf`.

use std::fs;
use std::path::{Path, PathBuf};

use aiden_chat_orchestration::attachment_ingestion::{
    ImageIntake, MAX_PDF_BYTES, PdfIntake, PickedAttachmentReadOptions, read_picked_attachments,
};
use aiden_chat_orchestration::parse::append::{
    ParsedAttachment, ParsedAttachmentKind, attachment_representation_bytes, parse_attachments,
};
use aiden_json::{Value, json};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_testkit::TempRoot;
use aiden_testkit::pdf::{locked_pdf, pdf, permissions_only_pdf};
use base64::Engine as _;

struct Files(TempRoot);

impl Files {
    fn new() -> Self {
        Self(TempRoot::new())
    }

    fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.workspace().join(name);
        fs::write(&path, contents).expect("write");
        path
    }
}

const ACCEPTED: PickedAttachmentReadOptions<'static> = PickedAttachmentReadOptions {
    is_active: None,
    max_batch_bytes: None,
    images: ImageIntake::Inline,
    pdfs: PdfIntake::Accepted,
    after_lexical_capture: None,
    before_open: None,
    before_consistency_check: None,
};

fn read(path: &Path) -> Result<Attachment, String> {
    read_picked_attachments(&[path.to_owned()], &ACCEPTED).map(|mut files| files.remove(0))
}

fn encoded(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn parse(attachment: &Value) -> Result<ParsedAttachment, String> {
    let parsed = parse_attachments(Some(&json!([attachment]))).map_err(|error| error.message)?;
    Ok(parsed.expect("attachments").remove(0))
}

/// ts: readPickedAttachments and attachment-contract admit valid PDFs and reject invalid/encrypted/oversized PDFs
#[test]
fn reading_and_sending_admit_valid_pdfs_and_reject_invalid_encrypted_and_oversized_ones() {
    let files = Files::new();
    let valid = pdf(&["Architecture RFC content"]);
    let named = files.write("architecture-rfc.PDF", &valid);
    let attached = read(&named).expect("a PDF");
    assert_eq!(
        (attached.kind, attached.mime_type.as_str(), attached.size, attached.data.as_deref()),
        (AttachmentKind::Document, "application/pdf", valid.len() as f64, Some(encoded(&valid).as_str()))
    );
    assert_eq!((attached.name.to_string().as_str(), &attached.text), ("architecture-rfc.PDF", &None));
    for (name, bytes) in [("unnamed-doc", &valid), ("perm-only.pdf", &permissions_only_pdf(&["Permissions only"]))] {
        assert_eq!(read(&files.write(name, bytes)).expect(name).kind, AttachmentKind::Document, "{name}");
    }

    let sent = aiden_json::to_value(&attached).expect("json");
    let parsed = parse(&sent).expect("a message takes it");
    assert_eq!((parsed.kind, parsed.data.as_deref()), (ParsedAttachmentKind::Document, attached.data.as_deref()));
    assert!(attachment_representation_bytes(Some(std::slice::from_ref(&parsed))) > encoded(&valid).len() as f64);

    let mut huge = b"%PDF-1.4\n".to_vec();
    huge.resize(huge.len() + MAX_PDF_BYTES as usize, 0);
    for (name, bytes, refusal) in [
        ("fake.pdf", b"not actually a pdf".to_vec(), "fake.pdf doesn't look like a valid PDF file."),
        ("locked.pdf", locked_pdf(&["Locked"]), "locked.pdf is password-protected. Please attach an unlocked copy."),
        ("huge.pdf", huge.clone(), "huge.pdf is too large to attach (max 8 MB)."),
        ("huge-unnamed", huge, "huge-unnamed is too large to attach (max 8 MB)."),
        ("empty.pdf", Vec::new(), "empty.pdf is empty and can't be attached as a PDF."),
    ] {
        assert_eq!(read(&files.write(name, bytes)).expect_err(name), refusal);
    }
    let both = [named.clone(), files.write("second.pdf", &valid)];
    let options = |max: usize| PickedAttachmentReadOptions { max_batch_bytes: Some(max as u64), ..ACCEPTED };
    assert_eq!(read_picked_attachments(&both, &options(valid.len() * 2)).expect("both fit").len(), 2);
    let refusal = read_picked_attachments(&both, &options(valid.len() * 2 - 1)).expect_err("one byte too many");
    assert_eq!(refusal, "The selected attachments exceed the 16 MB batch limit.");

    let grow = |path: &Path| fs::write(path, pdf(&["Another text"])).expect("change it");
    let options = PickedAttachmentReadOptions { before_consistency_check: Some(&grow), ..ACCEPTED };
    assert_eq!(
        read_picked_attachments(&[named], &options).expect_err("it changed"),
        "architecture-rfc.PDF changed while it was being attached. Please select it again."
    );
}

/// What a message refuses (`parseAttachment`, main/services/attachment-contract.ts:111-194).
#[test]
fn a_message_refuses_a_pdf_that_is_not_what_it_says() {
    let bytes = pdf(&["Words"]);
    let good = json!({
        "id": "pdf", "name": "a.pdf", "mimeType": "application/pdf", "kind": "document", "size": bytes.len(),
        "data": encoded(&bytes),
    });
    let with = |mut value: Value, key: &str, field: Value| {
        value.as_object_mut().expect("an attachment").insert(key.to_owned(), field);
        value
    };
    let changed = |key: &str, value: Value| with(good.clone(), key, value);
    let junk = with(changed("data", encoded(b"0123456789").into()), "size", 10.into());
    let too_long = "A".repeat((MAX_PDF_BYTES as usize).div_ceil(3) * 4 + 4);
    for (attachment, refusal) in [
        (junk, "Document attachment bytes are not a valid PDF."),
        (changed("size", 10.into()), "Invalid document attachment size."),
        (changed("mimeType", "text/plain".into()), "Invalid document attachment data."),
        (changed("data", "not base64".into()), "Invalid document attachment data."),
        (changed("data", too_long.into()), "Invalid document attachment data."),
        (changed("text", "words".into()), "Invalid attachment fields at index 0."),
        (changed("kind", "video".into()), "Invalid attachment kind."),
    ] {
        assert_eq!(parse(&attachment).expect_err(refusal), refusal);
    }
}

/// A source file that contains the signature is a text; main makes a broken PDF of it.
#[test]
fn a_text_that_mentions_the_signature_stays_a_text() {
    let files = Files::new();
    let source = "const MAGIC: &[u8] = b\"%PDF-\";\n";
    assert_eq!(read(&files.write("magic.rs", source)).expect("text").text.expect("text").to_string(), source);
    let mut late = vec![0_u8; 200];
    late.extend(pdf(&["After a header"]));
    assert_eq!(read(&files.write("download", late)).expect("a PDF").kind, AttachmentKind::Document);
}

/// A Bot's message says why it takes no PDF; one that knows none treats it like any other file.
#[test]
fn a_message_without_pdfs_refuses_them_in_its_own_words() {
    let files = Files::new();
    let paths = [files.write("report.pdf", pdf(&["Words"])), files.write("report", locked_pdf(&["Words"]))];
    for path in paths {
        let name = path.file_name().expect("name").to_string_lossy().into_owned();
        for (pdfs, refusal) in [
            (PdfIntake::Refused("Photos and text only."), "Photos and text only.".to_owned()),
            (PdfIntake::Unsupported, format!("{name} isn't a supported text or image file.")),
        ] {
            let options = PickedAttachmentReadOptions { pdfs, ..ACCEPTED };
            assert_eq!(read_picked_attachments(std::slice::from_ref(&path), &options).expect_err(&name), refusal);
        }
    }
}
