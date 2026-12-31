//! The photos and text files a person gives a Bot: picked, dropped or pasted, in the chat of a Bot
//! on this computer or on a paired one (`readDroppedAttachments` and `readClipboardImages` in
//! `composer.tsx`). They are read as an ordinary chat reads its own.

use std::path::{Path, PathBuf};

use aiden_bot_runtime::bot_session_service::BotInputAttachment;
use aiden_chat_orchestration::attachment_ingestion::{ImageIntake, PdfIntake};
use aiden_feature_bots_pages::chat_pane::BotChatAttachment;
use aiden_feature_bots_pages::composer_extras::BotIncomingFiles;
use aiden_feature_bots_pages::remote_bot_chat_view::RemoteBotAttachment;
use aiden_kernel::AppFeedback as _;
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE;

use super::composer_sync::{detach, open_box};
use super::ui::{DesktopBotsRoute, save_remote_draft, show_remote_bot_notices};
use crate::app::App;
use crate::attachment_intake::{
    AdmittedPick, AttachmentRoom, MAIN_DOCUMENT, clipboard_image_fits, read_attachment, read_clipboard_image,
    skipped_copy,
};

/// Takes files dropped on or pasted into the message box on screen. A box that can't send now
/// takes none, like its paperclip.
pub(super) fn receive(app: &mut App, incoming: BotIncomingFiles<'_>) {
    detach(app);
    match open_box(app) {
        Some(DesktopBotsRoute::Bot { bot_id }) if !app.bots_ui.chat_pane.composer_blocked() => match incoming {
            BotIncomingFiles::Dropped(paths) => attach_bot_files(app, &bot_id, paths, "dropped"),
            BotIncomingFiles::Pasted { files, picture } => {
                attach_bot_files(app, &bot_id, files, "dropped");
                if let Some(png) = picture {
                    attach_bot_picture(app, png);
                }
            }
        },
        Some(DesktopBotsRoute::RemoteBot { host_id, bot_id })
            if app.bots_ui.remote_bot.as_ref().is_some_and(|active| !active.state.composer_blocked()) =>
        {
            let (paths, picture) = match incoming {
                BotIncomingFiles::Dropped(paths) => (paths, None),
                BotIncomingFiles::Pasted { files, picture } => (files, picture),
            };
            attach_remote_bot_files(app, &host_id, &bot_id, paths);
            if let Some(png) = picture {
                attach_remote_bot_picture(app, &host_id, &bot_id, png);
            }
        }
        _ => {}
    }
}

/// Bots don't take PDFs, on this computer or another (`bot-chat-pane.tsx:1165` of v0.75.0).
const PDFS: PdfIntake = PdfIntake::Refused("Bots take photos and text files for now.");

fn is_image(attachment: &BotChatAttachment) -> bool {
    attachment.mime_type.starts_with("image/")
}

fn staged(app: &App, file: Attachment) -> BotChatAttachment {
    BotChatAttachment {
        id: format!("attachment-{}", app.env.ids.uuid()),
        name: file.name.to_string(),
        mime_type: file.mime_type,
        path: None,
        data: if file.kind == AttachmentKind::Image { file.data } else { file.text.map(|text| text.to_string()) },
    }
}

/// A text file or image of the box, as an ordinary message carries it.
fn carried(attachment: &BotChatAttachment) -> Result<Attachment, String> {
    let missing = || format!("Couldn’t read {}.", attachment.name);
    let Some(data) = &attachment.data else {
        return read_attachment(Path::new(attachment.path.as_ref().ok_or_else(missing)?), PDFS);
    };
    let image = is_image(attachment);
    // Every four base64 letters are three bytes.
    let size = if image { data.len() / 4 * 3 } else { data.len() };
    Ok(Attachment {
        id: attachment.id.clone(),
        name: attachment.name.as_str().into(),
        mime_type: attachment.mime_type.clone(),
        kind: if image { AttachmentKind::Image } else { AttachmentKind::Text },
        size: size as f64,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: (!image).then(|| data.as_str().into()),
        extra: Default::default(),
    })
}

/// What the open Bot's message can still take. Says so when that is nothing.
fn room(app: &mut App) -> Option<AttachmentRoom> {
    let staged: Vec<Attachment> =
        app.bots_ui.chat_pane.attachments.iter().filter_map(|attachment| carried(attachment).ok()).collect();
    let room = AttachmentRoom::beside(&staged, ImageIntake::Inline, PDFS);
    if room.is_empty() {
        app.toast("This message has reached its attachment limit.", None);
        return None;
    }
    Some(room)
}

/// Adds files to the message box of the Bot they were meant for; `what` says how they came.
pub(super) fn attach_bot_files(app: &mut App, bot_id: &str, paths: &[PathBuf], what: &str) {
    if app.bots_ui.chat_pane.bot_id != bot_id || paths.is_empty() {
        return;
    }
    let Some(room) = room(app) else { return };
    match AdmittedPick::admit(&app.quick_chat_bridge, MAIN_DOCUMENT, room).and_then(|pick| pick.read(paths)) {
        Ok((files, skipped)) => {
            stage(app, files);
            if skipped > 0 {
                app.toast(&skipped_copy(skipped, what, "file"), None);
            }
        }
        Err(error) => app.toast_error_now(&error, None),
    }
    app.sync();
}

fn stage(app: &mut App, files: Vec<Attachment>) {
    for file in files {
        let file = staged(app, file);
        app.bots_ui.chat_pane.add_attachment(file);
    }
}

fn attach_bot_picture(app: &mut App, png: &[u8]) {
    let Some(room) = room(app) else { return };
    if let Some(files) = pasted(app, png, room) {
        stage(app, files);
    }
    app.sync();
}

/// Reads a pasted picture. Says why when it can't be used.
fn pasted(app: &mut App, png: &[u8], room: AttachmentRoom) -> Option<Vec<Attachment>> {
    if !clipboard_image_fits(png, room) {
        app.toast("Clipboard images were empty, unsupported, or beyond the attachment limit.", None);
        return None;
    }
    match read_clipboard_image(&app.quick_chat_bridge, png, room) {
        Ok(files) => Some(files),
        Err(error) => {
            app.toast_error_now(&error, None);
            None
        }
    }
}

/// Adds files to the open paired computer's Bot chat, whose own limits it says itself.
pub(super) fn attach_remote_bot_files(app: &mut App, host_id: &str, bot_id: &str, paths: &[PathBuf]) {
    let mut files = Vec::new();
    // One more than a message takes is enough for the chat to say so.
    for path in paths.iter().take(MAX_ATTACHMENTS_PER_MESSAGE + 1) {
        match read_attachment(path, PDFS) {
            Ok(file) => files.push(file),
            Err(error) => app.toast_error_now(&error, None),
        }
    }
    stage_remote(app, host_id, bot_id, files);
}

fn attach_remote_bot_picture(app: &mut App, host_id: &str, bot_id: &str, png: &[u8]) {
    // The chat checks what is already in the box, as it does for picked files.
    if let Some(files) = pasted(app, png, AttachmentRoom::beside(&[], ImageIntake::Inline, PDFS)) {
        stage_remote(app, host_id, bot_id, files);
    }
}

fn stage_remote(app: &mut App, host_id: &str, bot_id: &str, files: Vec<Attachment>) {
    if files.is_empty() {
        return;
    }
    let incoming = files.into_iter().map(|file| {
        let image = file.kind == AttachmentKind::Image;
        RemoteBotAttachment {
            name: file.name.to_string(),
            mime_type: file.mime_type,
            kind: if image { "image" } else { "text" }.to_owned(),
            data: if image { file.data } else { file.text.map(|text| text.to_string()) }.unwrap_or_default(),
        }
    });
    let active = app.bots_ui.remote_bot.as_mut();
    if let Some(active) = active.filter(|active| active.state.host_id == host_id && active.state.bot_id == bot_id) {
        active.state.add_attachments(incoming.collect());
        save_remote_draft(app);
    }
    show_remote_bot_notices(app);
    app.sync();
}

/// The text files of a send, as the words Bots read them in.
pub(super) fn text_files_body(attachments: &[BotChatAttachment]) -> Result<String, String> {
    let files =
        attachments.iter().filter(|attachment| !is_image(attachment)).map(carried).collect::<Result<Vec<_>, _>>()?;
    Ok(aiden_shared::attachment_contract::text_attachment_body(&files))
}

/// Reads the composer's photos for a send.
pub(super) fn read_attachments(attachments: &[BotChatAttachment]) -> Result<Vec<BotInputAttachment>, String> {
    use base64::Engine as _;
    attachments
        .iter()
        .filter(|attachment| is_image(attachment))
        .map(|attachment| {
            let data = match (&attachment.data, &attachment.path) {
                (Some(data), _) => data.clone(),
                (None, Some(path)) => {
                    let bytes = std::fs::read(path).map_err(|_| format!("Couldn’t read {}.", attachment.name))?;
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                }
                (None, None) => return Err(format!("Couldn’t read {}.", attachment.name)),
            };
            Ok(BotInputAttachment { mime_type: attachment.mime_type.clone(), data })
        })
        .collect()
}
