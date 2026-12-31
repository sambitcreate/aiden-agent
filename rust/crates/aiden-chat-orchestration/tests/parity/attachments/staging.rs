//! port-of: main/services/attachments.test.ts
//!
//! Pictures for a model that can't see them: named by path, and pasted ones kept in a private
//! folder.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aiden_chat_orchestration::attachment_ingestion::{
    ClipboardImage, ImageIntake, MAX_ATTACHMENT_BATCH_BYTES, PickedAttachmentReadOptions, read_picked_attachments,
    select_attachment_paths, validate_clipboard_attachments,
};
use aiden_chat_orchestration::attachment_staging::{
    StagedImageLimits, StagedImages, clipboard_image_dir, stage_clipboard_attachments, sweep_staged_images,
};
use aiden_chat_orchestration::parse::parse_attachments;
use aiden_protocol::{Attachment, AttachmentKind};

use super::{one_pixel_gif, one_pixel_png, rejects, temporary_file};

fn stage(images: &[(&str, &[u8])], dir: &Path, is_active: &dyn Fn() -> bool) -> Result<StagedImages, String> {
    let images: Vec<_> = images.iter().map(|&(mime_type, bytes)| ClipboardImage { mime_type, bytes }).collect();
    let payload = validate_clipboard_attachments(&images, images.len(), MAX_ATTACHMENT_BATCH_BYTES).expect("bounded");
    stage_clipboard_attachments(&payload, dir, StagedImageLimits::default(), is_active)
}

fn named_path(attachment: &Attachment) -> PathBuf {
    assert_eq!((attachment.kind, attachment.mime_type.as_str()), (AttachmentKind::Text, "text/plain"));
    let text = attachment.text.as_ref().expect("text").to_string();
    assert_eq!(attachment.size, text.len() as f64);
    PathBuf::from(text.strip_prefix("Image file path: ").expect("the path"))
}

fn is_sendable(attachments: &[Attachment]) -> bool {
    let sent = aiden_json::to_value(attachments).expect("JSON");
    parse_attachments(Some(&sent)).is_ok_and(|parsed| parsed.is_some_and(|parsed| parsed.len() == attachments.len()))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> =
        fs::read_dir(dir).expect("the folder").map(|e| e.expect("entry").file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// ts: stageClipboardAttachmentsToTemp writes 0o600 files and returns valid text path attachments
#[test]
fn staged_pictures_are_private_files_named_by_a_sendable_text() {
    let root = tempfile::tempdir().expect("temp dir");
    let dir = clipboard_image_dir(Some(root.path()));
    let (png, gif) = (one_pixel_png(), one_pixel_gif());
    let staged = stage(&[("image/png", &png), ("image/gif", &gif)], &dir, &|| true).expect("staged");
    let attachments = staged.attachments().to_vec();
    assert_eq!(
        attachments.iter().map(|a| a.name.to_string()).collect::<Vec<_>>(),
        ["Pasted image.png", "Pasted image.gif"]
    );
    assert!(is_sendable(&attachments));
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    for (attachment, (bytes, extension)) in attachments.iter().zip([(&png, "png"), (&gif, "gif")]) {
        let path = named_path(attachment);
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some(extension));
        assert_eq!(&fs::read(&path).expect("the picture"), bytes);
        assert_eq!(mode(&path), 0o600);
    }
    assert_eq!(mode(&dir), 0o700);

    // A message that took them keeps them; otherwise they go with the paste.
    staged.keep();
    assert_eq!(names(&dir).len(), 2);
    drop(stage(&[("image/png", &png)], &dir, &|| true).expect("staged"));
    assert_eq!(names(&dir).len(), 2);
}

/// ts: stageClipboardAttachmentsToTemp rejects magic-byte mismatches and cleans up on cancellation
#[test]
fn a_wrong_picture_or_a_closed_window_leaves_no_file() {
    let root = tempfile::tempdir().expect("temp dir");
    let dir = root.path().join("images");
    let (png, gif) = (one_pixel_png(), one_pixel_gif());
    // Checked before anything is written, also behind a good one.
    rejects(stage(&[("image/png", &gif)], &dir, &|| true), &["do not match the declared image type"]);
    rejects(stage(&[("image/png", &png), ("image/png", &gif)], &dir, &|| true), &["do not match"]);
    assert!(!dir.exists());

    // The window closes once the first of two files is written.
    let wrote = Cell::new(false);
    let is_active = || {
        wrote.set(wrote.get() || dir.exists() && !names(&dir).is_empty());
        !wrote.get()
    };
    rejects(stage(&[("image/png", &png), ("image/gif", &gif)], &dir, &is_active), &["no longer active"]);
    assert!(wrote.get());
    assert!(names(&dir).is_empty(), "cancelled staging must remove partially written files");
}

/// ts: stageClipboardAttachmentsToTemp fails cleanly when temp target is unsafe or unwritable
#[test]
fn a_linked_or_locked_folder_is_refused() {
    let parent = tempfile::tempdir().expect("temp dir");
    let (real, link) = (parent.path().join("real"), parent.path().join("link"));
    fs::create_dir(&real).expect("a folder");
    symlink(&real, &link).expect("a link");
    let png = one_pixel_png();
    rejects(stage(&[("image/png", &png)], &link, &|| true), &["safe temporary folder"]);
    assert!(names(&real).is_empty());

    // A folder that was there already is closed to others before a picture goes in.
    fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).expect("chmod");
    stage(&[("image/png", &png)], &real, &|| true).expect("staged").keep();
    assert_eq!(fs::metadata(&real).expect("metadata").permissions().mode() & 0o777, 0o700);

    fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o500)).expect("lock");
    let locked = stage(&[("image/png", &png)], &parent.path().join("new"), &|| true);
    fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o700)).expect("unlock");
    rejects(locked, &["Permission denied while saving the pasted image to temporary storage."]);
}

/// ts: sweepStaleClipboardTempImages removes expired and excess files while keeping recent ones
#[test]
fn a_sweep_removes_old_and_excess_files_and_nothing_else() {
    let root = tempfile::tempdir().expect("temp dir");
    let now_ms = 1_700_000_000_000_i64;
    let outside = root.path().join("outside.png");
    fs::write(&outside, b"mine").expect("write");
    let dir = root.path().join("images");
    fs::create_dir_all(dir.join("folder")).expect("a folder");
    symlink(&outside, dir.join("link.png")).expect("a link");
    for (name, age) in [("stale.png", 10_000), ("older.png", 3_000), ("newer.png", 2_000), ("newest.png", 1_000)] {
        fs::write(dir.join(name), one_pixel_png()).expect("write");
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis((now_ms - age) as u64);
        fs::File::options().write(true).open(dir.join(name)).expect("open").set_modified(time).expect("touch");
    }
    let limits = StagedImageLimits { max_age: Duration::from_secs(5), max_files: 2 };
    assert_eq!(sweep_staged_images(&dir, limits, now_ms).expect("swept"), 2);
    assert_eq!(names(&dir), ["folder", "link.png", "newer.png", "newest.png"]);
    assert!(outside.exists());

    assert_eq!(sweep_staged_images(&dir.join("missing"), limits, now_ms).expect("no folder"), 0);
    // A link in the folder's place is somebody else's folder.
    symlink(&dir, root.path().join("alias")).expect("a link");
    let none = StagedImageLimits { max_age: Duration::ZERO, max_files: 0 };
    assert_eq!(sweep_staged_images(&root.path().join("alias"), none, now_ms).expect("left alone"), 0);
    assert_eq!(names(&dir).len(), 4);
}

/// ts: readPickedAttachments returns validated path-reference text attachments when includeImages is false
#[test]
fn a_picked_picture_is_checked_and_named_by_its_path() {
    let by_path = PickedAttachmentReadOptions { images: ImageIntake::ByPath, ..PickedAttachmentReadOptions::default() };
    let (_dir, picture) = temporary_file("diagram.png", &one_pixel_png());
    let read = read_picked_attachments(std::slice::from_ref(&picture), &by_path).expect("read");
    assert_eq!(read[0].name.to_string(), "diagram.png");
    assert_eq!(named_path(&read[0]), picture);
    assert!(read[0].data.is_none() && is_sendable(&read));

    let (_dir, fake) = temporary_file("fake.png", &one_pixel_gif());
    rejects(read_picked_attachments(&[fake], &by_path), &["doesn't match its image file type"]);

    // Only the words count towards the message, so a large picture still fits a nearly full one.
    let small = PickedAttachmentReadOptions { max_batch_bytes: Some(4096), ..by_path };
    let (_dir, large) = temporary_file("large.png", &super::padded_png(64 * 1024));
    assert_eq!(read_picked_attachments(std::slice::from_ref(&large), &small).expect("read").len(), 1);
    let none = PickedAttachmentReadOptions { max_batch_bytes: Some(10), ..by_path };
    rejects(read_picked_attachments(&[large], &none), &["batch limit"]);
}

/// rust-only: a paired computer's model that can't see takes no pictures, by path or otherwise.
#[test]
fn a_message_that_takes_no_pictures_leaves_them_out() {
    let picked = [PathBuf::from("/a/shot.png"), PathBuf::from("/a/notes.txt")];
    let left = select_attachment_paths(&picked, 5, ImageIntake::Refused);
    assert_eq!((left.paths.as_slice(), left.skipped), (&picked[1..], 1));
    assert_eq!(select_attachment_paths(&picked, 5, ImageIntake::ByPath).skipped, 0);
}
