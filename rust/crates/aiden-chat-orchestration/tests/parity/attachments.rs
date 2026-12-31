//! port-of: main/services/attachments.test.ts

mod pdf;
mod pdf_models;
mod staging;

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

use aiden_chat_orchestration::attachment_ingestion::{
    AttachmentIngestionAdmission, AttachmentIngestionAdmissionOptions, ClipboardImage, MAX_ATTACHMENT_BATCH_BYTES,
    MAX_ATTACHMENT_INGESTION_REPRESENTATION_BYTES, MAX_CLIPBOARD_IMAGES, MAX_IMAGE_BYTES, MAX_TEXT_CHARS,
    MAX_TEXT_READ_BYTES, PickedAttachmentReadOptions, attachment_ingestion_representation_bytes,
    image_bytes_match_mime, read_clipboard_attachments, read_picked_attachments,
};
use aiden_protocol::AttachmentKind;
use aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE;
use base64::Engine as _;
use tempfile::TempDir;

pub const ONE_PIXEL_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const ONE_PIXEL_GIF_BASE64: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

pub fn one_pixel_png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG_BASE64).expect("png fixture")
}

pub fn one_pixel_gif() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_GIF_BASE64).expect("gif fixture")
}

/// A PNG padded to `size` bytes.
pub fn padded_png(size: u64) -> Vec<u8> {
    let mut bytes = one_pixel_png();
    assert!(size as usize >= bytes.len());
    bytes.resize(size as usize, 0);
    bytes
}

fn temporary_file(name: &str, contents: &[u8]) -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join(name);
    fs::write(&path, contents).expect("write fixture");
    (directory, path)
}

fn read(path: &Path) -> Result<Vec<aiden_protocol::Attachment>, String> {
    read_picked_attachments(&[path.to_owned()], &PickedAttachmentReadOptions::default())
}

#[track_caller]
fn rejects<T: std::fmt::Debug>(result: Result<T, String>, any_of: &[&str]) {
    let error = result.expect_err("the read is refused");
    assert!(any_of.iter().any(|part| error.contains(part)), "{error}");
}

/// ts: picked text files are read through a bounded prefix and truncated
#[test]
fn picked_text_files_are_read_through_a_bounded_prefix_and_truncated() {
    let (_dir, path) = temporary_file("large.txt", &vec![b'a'; MAX_TEXT_READ_BYTES as usize]);
    let sparse_size = 512 * 1024 * 1024;
    fs::OpenOptions::new().write(true).open(&path).expect("open").set_len(sparse_size).expect("truncate");

    let attachment = read(&path).expect("read").remove(0);
    assert_eq!(attachment.kind, AttachmentKind::Text);
    assert_eq!(attachment.size, sparse_size as f64);
    let text = attachment.text.expect("text").to_string();
    assert!(text.encode_utf16().count() <= MAX_TEXT_CHARS);
    assert!(text.ends_with("[truncated]"));
}

/// ts: a bounded text prefix drops only an incomplete trailing UTF-8 code point
#[test]
fn a_bounded_text_prefix_drops_only_an_incomplete_trailing_utf8_code_point() {
    let mut contents = vec![b'a'; MAX_TEXT_READ_BYTES as usize - 1];
    contents.extend_from_slice("€tail".as_bytes());
    let (_dir, path) = temporary_file("multibyte.txt", &contents);
    let attachment = read(&path).expect("read").remove(0);
    assert_eq!(attachment.kind, AttachmentKind::Text);
    assert!(attachment.text.expect("text").to_string().ends_with("[truncated]"));
}

/// ts: picked binary-looking text is rejected without returning bytes
#[test]
fn picked_binary_looking_text_is_rejected_without_returning_bytes() {
    let (_dir, path) = temporary_file("secret.bin", &[97, 0, 98]);
    rejects(read(&path), &["isn't a supported text or image file"]);
}

/// ts: empty images are rejected before they can create an unsendable composer chip
#[test]
fn empty_images_are_rejected_before_they_can_create_an_unsendable_composer_chip() {
    let (_dir, path) = temporary_file("empty.png", &[]);
    rejects(read(&path), &["empty"]);
}

/// ts: unreadable picker selections fail the batch instead of disappearing silently
#[test]
fn unreadable_picker_selections_fail_the_batch_instead_of_disappearing_silently() {
    rejects(read(&std::env::temp_dir().join("aiden-missing-attachment")), &["couldn't be read"]);
}

/// ts: picked attachment reads enforce count and owner lifetime
#[test]
fn picked_attachment_reads_enforce_count_and_owner_lifetime() {
    let many = vec![PathBuf::from("/not-read"); MAX_ATTACHMENTS_PER_MESSAGE + 1];
    rejects(read_picked_attachments(&many, &PickedAttachmentReadOptions::default()), &["Up to 20 files"]);

    let (_dir, path) = temporary_file("note.txt", b"hello");
    let options = PickedAttachmentReadOptions { is_active: Some(&|| false), ..Default::default() };
    rejects(read_picked_attachments(&[path], &options), &["no longer active"]);
}

/// ts: picked attachment reads enforce one aggregate byte budget sequentially
#[test]
fn picked_attachment_reads_enforce_one_aggregate_byte_budget_sequentially() {
    let png = one_pixel_png();
    let (_first, first) = temporary_file("first.png", &png);
    let (_second, second) = temporary_file("second.png", &png);
    let paths = [first, second];
    let within = |max: u64| {
        let options = PickedAttachmentReadOptions { max_batch_bytes: Some(max), ..Default::default() };
        read_picked_attachments(&paths, &options)
    };
    assert_eq!(within(png.len() as u64 * 2).expect("both fit").len(), 2);
    rejects(within(png.len() as u64 * 2 - 1), &["batch limit"]);
}

/// ts: picked attachment reads reject a file that grows after the bounded read
#[test]
fn picked_attachment_reads_reject_a_file_that_grows_after_the_bounded_read() {
    let (_dir, path) = temporary_file("growing.png", &one_pixel_png());
    let grow = |selected: &Path| {
        fs::OpenOptions::new().append(true).open(selected).expect("open").write_all(&[4]).expect("append");
    };
    let options = PickedAttachmentReadOptions { before_consistency_check: Some(&grow), ..Default::default() };
    rejects(read_picked_attachments(&[path], &options), &["changed while it was being attached"]);
}

/// ts: picked images must match the raster type selected by their extension
#[test]
fn picked_images_must_match_the_raster_type_selected_by_their_extension() {
    let (_dir, path) = temporary_file("mislabeled.png", &one_pixel_gif());
    rejects(read(&path), &["doesn't match its image file type"]);
}

struct Redirect {
    directory: TempDir,
    selected_path: PathBuf,
}

impl Redirect {
    /// `selected/note.txt` as the person picked it, next to an attacker's folder.
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temp dir");
        for (folder, text) in [("selected", "USER_SELECTED"), ("attacker", "ATTACKER_REDIRECTED_SECRET")] {
            fs::create_dir(directory.path().join(folder)).expect("mkdir");
            fs::write(directory.path().join(folder).join("note.txt"), text).expect("write");
        }
        let selected_path = directory.path().join("selected/note.txt");
        Self { directory, selected_path }
    }

    fn displace(&self) {
        let root = self.directory.path();
        fs::rename(root.join("selected"), root.join("selected-original")).expect("rename");
    }

    fn redirect(&self) {
        self.displace();
        symlink(self.directory.path().join("attacker"), self.directory.path().join("selected")).expect("symlink");
    }
}

/// ts: picked attachment reads reject an ancestor redirected before open
#[test]
fn picked_attachment_reads_reject_an_ancestor_redirected_before_open() {
    let files = Redirect::new();
    let redirect = |_: &Path| files.redirect();
    let options = PickedAttachmentReadOptions { before_open: Some(&redirect), ..Default::default() };
    rejects(
        read_picked_attachments(std::slice::from_ref(&files.selected_path), &options),
        &["couldn't be read", "path changed"],
    );
}

/// ts: picked attachment reads reject an ancestor directory replaced during identity capture
#[test]
fn picked_attachment_reads_reject_an_ancestor_directory_replaced_during_identity_capture() {
    let files = Redirect::new();
    let replace = |_: &Path| {
        files.displace();
        fs::create_dir(files.directory.path().join("selected")).expect("mkdir");
        fs::write(&files.selected_path, "ATTACKER_REPLACEMENT_SECRET").expect("write");
    };
    let options = PickedAttachmentReadOptions { after_lexical_capture: Some(&replace), ..Default::default() };
    rejects(
        read_picked_attachments(std::slice::from_ref(&files.selected_path), &options),
        &["couldn't be read safely", "path changed"],
    );
}

/// ts: picked attachment reads reject same-inode content replacement before open
#[test]
fn picked_attachment_reads_reject_same_inode_content_replacement_before_open() {
    let (_dir, path) = temporary_file("same-inode.txt", b"USER_SELECTED");
    let before = fs::metadata(&path).expect("stat").ino();
    let replace = |selected: &Path| fs::write(selected, "ATTACKER_DATA").expect("write");
    let options = PickedAttachmentReadOptions { before_open: Some(&replace), ..Default::default() };
    rejects(read_picked_attachments(std::slice::from_ref(&path), &options), &["path changed"]);
    assert_eq!(fs::metadata(&path).expect("stat").ino(), before);
}

/// ts: picked attachment reads reject a picker path already redirected through an ancestor
#[test]
fn picked_attachment_reads_reject_a_picker_path_already_redirected_through_an_ancestor() {
    let files = Redirect::new();
    files.redirect();
    rejects(read(&files.selected_path), &["couldn't be read safely"]);
}

/// ts: clipboard images are bounded, raster-only, and detached from renderer bytes
#[test]
fn clipboard_images_are_bounded_raster_only_and_detached_from_renderer_bytes() {
    let mut source = one_pixel_png();
    let size = source.len();
    let attachment = read_clipboard_attachments(
        &[ClipboardImage { mime_type: "image/png", bytes: &source }],
        1,
        MAX_ATTACHMENT_BATCH_BYTES,
    )
    .expect("pasted")
    .remove(0);
    assert_eq!(attachment.name.to_string(), "Pasted image.png");
    assert_eq!(attachment.mime_type, "image/png");
    assert_eq!(attachment.kind, AttachmentKind::Image);
    assert_eq!(attachment.size, size as f64);
    source.fill(9);
    assert_eq!(attachment.data.as_deref(), Some(ONE_PIXEL_PNG_BASE64));

    let (png, gif, largest) = (one_pixel_png(), one_pixel_gif(), padded_png(MAX_IMAGE_BYTES));
    let image = |mime_type, bytes| ClipboardImage { mime_type, bytes };
    rejects(
        read_clipboard_attachments(&[image("image/svg+xml", &[1])], 1, MAX_ATTACHMENT_BATCH_BYTES),
        &["Invalid clipboard"],
    );
    rejects(
        read_clipboard_attachments(
            &vec![image("image/png", &png); MAX_CLIPBOARD_IMAGES + 1],
            MAX_CLIPBOARD_IMAGES,
            MAX_ATTACHMENT_BATCH_BYTES,
        ),
        &["Invalid clipboard"],
    );
    rejects(
        read_clipboard_attachments(&[image("image/png", &largest)], 1, MAX_IMAGE_BYTES - 1),
        &["remaining attachment data limit"],
    );
    rejects(
        read_clipboard_attachments(&[image("image/png", &gif)], 1, MAX_ATTACHMENT_BATCH_BYTES),
        &["do not match the declared image type"],
    );
}

/// ts: canonical raster signatures match only their declared MIME
#[test]
fn canonical_raster_signatures_match_only_their_declared_mime() {
    let (png, gif) = (one_pixel_png(), one_pixel_gif());
    let signatures: [(&[u8], &str); 7] = [
        (&png, "image/png"),
        (&[0xff, 0xd8, 0xff, 0xe0], "image/jpeg"),
        (&gif, "image/gif"),
        (b"RIFF\x00\x00\x00\x00WEBP", "image/webp"),
        (b"BM", "image/bmp"),
        (b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00heic", "image/heic"),
        (b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00mif1", "image/heif"),
    ];
    for (bytes, mime_type) in signatures {
        assert!(image_bytes_match_mime(bytes, mime_type), "{mime_type}");
    }
    assert!(!image_bytes_match_mime(&gif, "image/png"));
    assert!(!image_bytes_match_mime(&png, "image/jpeg"));
}

/// ts: attachment admission rejects concurrent work from one document until final release
#[test]
fn attachment_admission_rejects_concurrent_work_from_one_document_until_final_release() {
    let admission = AttachmentIngestionAdmission::default();
    let bytes = attachment_ingestion_representation_bytes(1024, 1).expect("bytes");
    let first = admission.acquire("document-a", 1, bytes).expect("admitted");

    rejects(admission.acquire("document-a", 1, bytes), &["already running for this window"]);
    first.cancel();
    assert!(!first.is_active());
    // Owner cancellation must not free accounting before the read itself ends.
    rejects(admission.acquire("document-a", 1, bytes), &["already running for this window"]);

    first.release();
    first.release();
    let replacement = admission.acquire("document-a", 1, bytes).expect("admitted again");
    assert!(replacement.is_active());
    drop(first);
    assert!(replacement.is_active());
}

/// ts: attachment admission enforces global concurrent count and representation budgets
#[test]
fn attachment_admission_enforces_global_concurrent_count_and_representation_budgets() {
    let bytes = attachment_ingestion_representation_bytes(1024, 1).expect("bytes");
    let by_count = AttachmentIngestionAdmission::new(AttachmentIngestionAdmissionOptions {
        max_global_active: 4,
        max_global_attachments: 2,
        ..Default::default()
    });
    let first = by_count.acquire("document-a", 1, bytes).expect("a");
    let second = by_count.acquire("document-b", 1, bytes).expect("b");
    rejects(by_count.acquire("document-c", 1, bytes), &["Too many attachment requests"]);
    first.release();
    by_count.acquire("document-c", 1, bytes).expect("c after a").release();
    second.release();

    let by_bytes = AttachmentIngestionAdmission::new(AttachmentIngestionAdmissionOptions {
        max_global_active: 4,
        max_global_attachments: 4,
        max_global_representation_bytes: bytes * 2 - 1,
        ..Default::default()
    });
    let retained = by_bytes.acquire("document-a", 1, bytes).expect("a");
    rejects(by_bytes.acquire("document-b", 1, bytes), &["Too many attachment requests"]);
    retained.release();
    by_bytes.acquire("document-b", 1, bytes).expect("b after a").release();

    rejects(
        by_count.acquire("document-d", 1, MAX_ATTACHMENT_INGESTION_REPRESENTATION_BYTES + 1),
        &["Invalid attachment ingestion reservation"],
    );
}
