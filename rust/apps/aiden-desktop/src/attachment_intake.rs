//! Reads the files a person picks, drops or pastes (`main/handlers/attachments.ts`).
//!
//! Every read first reserves room with the process-wide [`AttachmentIngestionAdmission`], and a
//! picker holds its reservation while its dialog is open. Paths come only from a native dialog or
//! drop, and are read once, within the room the message has left.

use std::path::{Path, PathBuf};

use aiden_chat_orchestration::attachment_ingestion::{
    AttachmentIngestionLease, ClipboardImage, ImageIntake, MAX_IMAGE_BYTES, PdfIntake, PickedAttachmentReadOptions,
    SelectedAttachmentPaths, attachment_ingestion_representation_bytes, materialize_clipboard_attachments,
    read_picked_attachments, select_attachment_paths, validate_clipboard_attachments,
};
use aiden_chat_orchestration::attachment_staging::{
    StagedImageLimits, StagedImages, clipboard_image_dir, stage_clipboard_attachments, sweep_staged_images,
};
use aiden_kernel::AppFeedback as _;
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::{
    InlineAttachment, MAX_ATTACHMENT_INLINE_BYTES, attachment_inline_bytes_remaining, attachment_slots_remaining,
};
use rune::Tx;

use crate::app::App;
use crate::quick_chat::QuickChatBridge;
use crate::quick_chat::state::QuickChatAttachment;

/// The main window, as the admission knows it.
pub(crate) const MAIN_DOCUMENT: &str = "main";
/// The Quick Chat window, as the admission knows it.
pub(crate) const QUICK_CHAT_DOCUMENT: &str = "quick-chat";

const SKIPPED: &str = "skipped because of the attachment limit or model support.";

/// What a message can still take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttachmentRoom {
    /// Files it has slots for.
    pub slots: usize,
    /// Bytes it can still carry.
    pub bytes: u64,
    /// What it does with a picture.
    pub images: ImageIntake,
    /// What it does with a PDF.
    pub pdfs: PdfIntake,
}

impl AttachmentRoom {
    /// The room left beside `attachments`.
    pub(crate) fn beside(attachments: &[Attachment], images: ImageIntake, pdfs: PdfIntake) -> Self {
        let inline: Vec<InlineAttachment<'_>> = attachments.iter().map(InlineAttachment::from).collect();
        Self {
            slots: attachment_slots_remaining(attachments.len() as f64),
            bytes: attachment_inline_bytes_remaining(&inline),
            images,
            pdfs,
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.slots == 0 || self.bytes == 0
    }
}

/// One admitted read: `runOwnedAttachmentIngestion` for a picker, from before its dialog opens.
#[derive(Debug)]
pub(crate) struct AdmittedPick {
    lease: AttachmentIngestionLease,
    room: AttachmentRoom,
}

impl AdmittedPick {
    /// Reserves `room` for a picker in `document`.
    pub(crate) fn admit(bridge: &QuickChatBridge, document: &str, room: AttachmentRoom) -> Result<Self, String> {
        let bytes = attachment_ingestion_representation_bytes(room.bytes, room.slots)?;
        let lease = bridge.attachment_admission().acquire(document, room.slots, bytes)?;
        Ok(Self { lease, room })
    }

    /// Reads what the person picked: the attachments, and how many files were left out.
    pub(crate) fn read(&self, picked: &[PathBuf]) -> Result<(Vec<Attachment>, usize), String> {
        let SelectedAttachmentPaths { paths, skipped } =
            select_attachment_paths(picked, self.room.slots, self.room.images);
        let is_active = || self.lease.is_active();
        let options = PickedAttachmentReadOptions {
            is_active: Some(&is_active),
            max_batch_bytes: Some(self.room.bytes),
            images: self.room.images,
            pdfs: self.room.pdfs,
            ..PickedAttachmentReadOptions::default()
        };
        Ok((read_picked_attachments(&paths, &options)?, skipped))
    }
}

/// Reads one file Aiden wrote or was already given, as an attachment.
pub(crate) fn read_attachment(path: &Path, pdfs: PdfIntake) -> Result<Attachment, String> {
    let options = PickedAttachmentReadOptions { pdfs, ..PickedAttachmentReadOptions::default() };
    read_picked_attachments(&[path.to_path_buf()], &options)?.pop().ok_or_else(|| "Couldn't read that file.".to_owned())
}

fn quick_chat_attachment(attachment: Attachment) -> QuickChatAttachment {
    QuickChatAttachment {
        kind: match attachment.kind {
            AttachmentKind::Image => "image",
            AttachmentKind::Text => "text",
            AttachmentKind::Document => "document",
        }
        .to_owned(),
        id: attachment.id,
        name: attachment.name.to_string(),
        mime_type: attachment.mime_type,
        size: attachment.size as u64,
        text: attachment.text.map(|t| t.to_string()),
        data: attachment.data,
    }
}

/// What a full message says to one more file.
pub(crate) const QUICK_CHAT_FULL: &str = "Attachment limit reached for this message.";

/// What a Quick Chat message still has room for; `None` when it is full.
pub(crate) fn quick_chat_room(attachments: &[QuickChatAttachment]) -> Option<AttachmentRoom> {
    let used: u64 = attachments.iter().map(|a| a.size).sum();
    let room = AttachmentRoom {
        slots: attachment_slots_remaining(attachments.len() as f64),
        bytes: MAX_ATTACHMENT_INLINE_BYTES.saturating_sub(used),
        images: ImageIntake::Inline,
        pdfs: PdfIntake::Accepted,
    };
    (!room.is_empty()).then_some(room)
}

/// Reserves what a Quick Chat message still has room for, before its dialog opens.
pub(crate) fn admit_quick_chat_pick(
    bridge: &QuickChatBridge,
    attachments: &[QuickChatAttachment],
) -> Result<AdmittedPick, String> {
    let room = quick_chat_room(attachments).ok_or_else(|| QUICK_CHAT_FULL.to_owned())?;
    AdmittedPick::admit(bridge, QUICK_CHAT_DOCUMENT, room)
}

/// The picture pasted into a Quick Chat message.
pub(crate) fn read_quick_chat_image(
    bridge: &QuickChatBridge,
    png: &[u8],
    room: AttachmentRoom,
) -> Result<Vec<QuickChatAttachment>, String> {
    let read = read_image(bridge, QUICK_CHAT_DOCUMENT, png, room)?;
    Ok(read.into_iter().map(quick_chat_attachment).collect())
}

/// The files picked for a Quick Chat message, and what to say about any that were left out.
pub(crate) fn read_quick_chat_pick(
    pick: &AdmittedPick,
    paths: &[PathBuf],
) -> Result<(Vec<QuickChatAttachment>, Option<String>), String> {
    let (attachments, skipped) = pick.read(paths)?;
    let notice = match skipped {
        0 => None,
        1 => Some("1 attachment was skipped (size or slot limit).".to_owned()),
        n => Some(format!("{n} attachments were skipped (size or slot limit).")),
    };
    Ok((attachments.into_iter().map(quick_chat_attachment).collect(), notice))
}

/// Whether a pasted picture is one a message with this `room` can take.
pub(crate) fn clipboard_image_fits(png: &[u8], room: AttachmentRoom) -> bool {
    let size = png.len() as u64;
    !room.is_empty() && size > 0 && size <= MAX_IMAGE_BYTES.min(room.bytes)
}

/// `attachments:readClipboardImages`, for the one image a paste into the main window carries.
pub(crate) fn read_clipboard_image(
    bridge: &QuickChatBridge,
    png: &[u8],
    room: AttachmentRoom,
) -> Result<Vec<Attachment>, String> {
    read_image(bridge, MAIN_DOCUMENT, png, room)
}

fn read_image(
    bridge: &QuickChatBridge,
    document: &str,
    png: &[u8],
    room: AttachmentRoom,
) -> Result<Vec<Attachment>, String> {
    let images = [ClipboardImage { mime_type: "image/png", bytes: png }];
    let payload = validate_clipboard_attachments(&images, room.slots, room.bytes)?;
    let lease = bridge.attachment_admission().acquire(document, payload.count(), payload.representation_bytes)?;
    materialize_clipboard_attachments(&payload, &|| lease.is_active())
}

/// The same for a model that can't see: the picture becomes a private file in `dir`, which goes
/// again unless a message takes it.
fn stage_clipboard_image(
    bridge: &QuickChatBridge,
    png: &[u8],
    room: AttachmentRoom,
    dir: &Path,
) -> Result<StagedImages, String> {
    let images = [ClipboardImage { mime_type: "image/png", bytes: png }];
    let payload = validate_clipboard_attachments(&images, room.slots, room.bytes)?;
    let lease = bridge.attachment_admission().acquire(MAIN_DOCUMENT, payload.count(), payload.representation_bytes)?;
    stage_clipboard_attachments(&payload, dir, StagedImageLimits::default(), &|| lease.is_active())
}

/// How many files or images were left out, and why.
pub(crate) fn skipped_copy(count: usize, what: &str, noun: &str) -> String {
    let files = if count == 1 { format!("{noun} was") } else { format!("{noun}s were") };
    format!("{count} {what} {files} {SKIPPED}")
}

impl App {
    fn attachment_room(&self) -> AttachmentRoom {
        let images = match crate::browser_grab::text_only_model(self) {
            false => ImageIntake::Inline,
            // A path on this computer means nothing to the computer the chat runs on.
            true if crate::peers::active_peer_route(self).is_some() => ImageIntake::Refused,
            true => ImageIntake::ByPath,
        };
        AttachmentRoom::beside(&self.composer.attachments, images, PdfIntake::Accepted)
    }

    fn clipboard_image_dir(&self) -> PathBuf {
        clipboard_image_dir(self.env.env_snapshot.non_empty("TMPDIR").map(Path::new))
    }

    /// Clears pasted pictures an earlier run left behind (`main/index.ts:3739`), off the window's
    /// thread.
    pub(crate) fn sweep_left_clipboard_images(&self) {
        let (dir, now_ms) = (self.clipboard_image_dir(), self.env.clock.now_ms());
        std::thread::spawn(move || {
            if let Err(error) = sweep_staged_images(&dir, StagedImageLimits::default(), now_ms) {
                eprintln!("aiden: could not sweep stale pasted images at startup: {error}");
            }
        });
    }

    /// `pdfSupported`: whether the composer's model reads PDFs itself. `None` when that is not
    /// known.
    pub(crate) fn composer_model_reads_pdfs(&self) -> Option<bool> {
        let selection = aiden_feature_models::ModelsHost::model_selection(self);
        let model = self.providers.models_info.as_ref()?.get(&selection.provider_id)?.get(&selection.model)?;
        let reads = model.input_modalities.iter().flatten().any(|modality| modality == "pdf");
        // Main asks the catalog alone, and also calls a PDF native over an API that gets its text
        // (ELECTRON-DEFECTS.md).
        let api_takes_it = || {
            let resolved = self.services.providers.resolve_now(&selection.provider_id, &selection.model);
            resolved.is_none_or(|(model, _)| model.api_takes_pdfs())
        };
        Some(model.vision == Some(true) && reads && api_takes_it())
    }

    /// Reads the text of attached PDFs ahead for a model that can't read them itself, so a send
    /// doesn't wait for it. Off the window's thread: a large PDF takes seconds.
    fn read_pdf_texts_ahead(&self, attachments: &[Attachment]) {
        if self.composer_model_reads_pdfs() == Some(true) {
            return;
        }
        let pdfs = attachments.iter().filter(|attachment| attachment.kind == AttachmentKind::Document);
        let pdfs: Vec<String> = pdfs.filter_map(|pdf| pdf.data.clone()).collect();
        if pdfs.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            aiden_pdf::read_pdf_texts_ahead(pdfs.iter().map(String::as_str));
        });
    }

    /// `handleAttach`: one native dialog, then the picked files become chips on the chat it was
    /// opened from.
    pub(crate) fn pick_composer_files(&mut self, tx: &mut Tx) {
        let room = self.attachment_room();
        if room.is_empty() {
            return;
        }
        let Some(token) = self.composer.attach_op.begin() else { return };
        let pick = match AdmittedPick::admit(&self.quick_chat_bridge, MAIN_DOCUMENT, room) {
            Ok(pick) => pick,
            Err(error) => {
                self.composer.attach_op.finish(token);
                self.toast_error_now(&error, None);
                return;
            }
        };
        tx.open_files(
            rune::FileDialogOptions { title: "Attach files".to_owned(), ..rune::FileDialogOptions::default() },
            move |app: &mut App, result: rune::FileDialogFilesResult, _tx: &mut Tx| {
                // The chat the files were picked for is no longer on screen.
                if !app.composer.attach_op.is_current(token) {
                    return;
                }
                app.composer.attach_op.finish(token);
                let Ok(Some(paths)) = result else { return };
                let read = pick.read(&paths);
                app.take_read_files(read, room, "selected");
            },
        );
    }

    /// `readDroppedAttachments`.
    pub(crate) fn read_dropped_files(&mut self, paths: &[PathBuf]) {
        let room = self.attachment_room();
        if room.is_empty() {
            self.toast("This message has reached its attachment limit.", None);
            return;
        }
        let Some(token) = self.composer.attach_op.begin() else { return };
        let read = AdmittedPick::admit(&self.quick_chat_bridge, MAIN_DOCUMENT, room).and_then(|pick| pick.read(paths));
        self.composer.attach_op.finish(token);
        self.take_read_files(read, room, "dropped");
    }

    fn take_read_files(&mut self, read: Result<(Vec<Attachment>, usize), String>, room: AttachmentRoom, what: &str) {
        match read {
            Ok((attachments, skipped)) => {
                let accepted =
                    aiden_feature_composer::accept_attachments(self, &attachments, room.images == ImageIntake::Inline);
                self.read_pdf_texts_ahead(&attachments);
                let skipped = skipped + attachments.len() - accepted;
                if skipped > 0 {
                    self.toast(&skipped_copy(skipped, what, "file"), None);
                }
            }
            Err(error) => self.toast_error_now(&error, None),
        }
        self.sync();
    }

    /// `readClipboardImages`, for the one image a paste carries or another panel hands over, which
    /// then has a `name` of its own.
    pub(crate) fn read_image(&mut self, png_bytes: &[u8], name: Option<&str>) {
        let room = self.attachment_room();
        if !clipboard_image_fits(png_bytes, room) {
            self.toast("Clipboard images were empty, unsupported, or beyond the attachment limit.", None);
            return;
        }
        let Some(token) = self.composer.attach_op.begin() else { return };
        let read = self.take_image(png_bytes, name, room);
        self.composer.attach_op.finish(token);
        match read {
            Ok(0) => self.toast(&skipped_copy(1, "clipboard", "image"), None),
            Ok(_) => {}
            Err(error) => self.toast_error_now(&error, None),
        }
        self.sync();
    }

    /// Puts the picture on the message, and says how many it took.
    fn take_image(&mut self, png: &[u8], name: Option<&str>, room: AttachmentRoom) -> Result<usize, String> {
        let named = |read: &[Attachment]| -> Vec<Attachment> {
            let own_name = |a: &Attachment| name.map_or_else(|| a.name.clone(), Into::into);
            read.iter().map(|a| Attachment { name: own_name(a), ..a.clone() }).collect()
        };
        match room.images {
            ImageIntake::Refused => Ok(0),
            ImageIntake::Inline => {
                let added = read_clipboard_image(&self.quick_chat_bridge, png, room)?;
                Ok(aiden_feature_composer::accept_attachments(self, &named(&added), true))
            }
            ImageIntake::ByPath => {
                let staged = stage_clipboard_image(&self.quick_chat_bridge, png, room, &self.clipboard_image_dir())?;
                let accepted = aiden_feature_composer::accept_attachments(self, &named(staged.attachments()), false);
                if accepted > 0 {
                    staged.keep();
                }
                Ok(accepted)
            }
        }
    }
}
