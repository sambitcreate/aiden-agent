//! Copy and Save on an image stored in a settled assistant reply (`message-attachments.tsx`
//! `copyImage` / `saveImageToDownloads`, `main/handlers/chats.ts` image IPC). The checks
//! (the image must be stored in that chat, safe file names, never overwriting) live in
//! [`aiden_chats::chat_image_actions`]; this module gives them the app's stores and feedback.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chats::chat_image_actions::{ChatImageActionDeps, ChatImageActions};
use aiden_core::OpenRequest;
use aiden_json::{Object, Value};
use aiden_protocol::Attachment;
use aiden_transcript_core::effects::ImageAction;
use aiden_ui::toast::{ToastAction, ToastKind, ToastSpec};
use rune::Tx;

use crate::app::App;
use crate::html_guests::PdfSource;

/// A toast action id that reveals the file a save just wrote.
const SHOW_SAVED_ACTION_PREFIX: &str = "show-saved-image:";

/// The session's image actions, with the bytes the last Copy handed to the clipboard.
pub struct ImageActions {
    actions: Arc<ChatImageActions>,
    clipboard: Arc<Mutex<Option<Vec<u8>>>>,
    copies: Arc<Copies>,
}

#[derive(Default)]
struct Copies {
    /// How many were asked for so far: an older one that is read later leaves the clipboard alone.
    asked: AtomicU64,
    /// One at a time: each leaves its bytes where the next one would.
    turn: Mutex<()>,
}

impl std::fmt::Debug for ImageActions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageActions").finish_non_exhaustive()
    }
}

fn actions(s: &App) -> &ImageActions {
    s.image_actions.get_or_init(|| {
        let chats = Arc::clone(&s.services.chats);
        let images = Arc::clone(&s.services.chats);
        let downloads = s.paths.home.join("Downloads");
        let opener = Arc::clone(&s.env.opener);
        let clipboard = Arc::new(Mutex::new(None));
        let sink = Arc::clone(&clipboard);
        let actions = ChatImageActions::new(ChatImageActionDeps {
            get_chat: Arc::new(move |chat_id: &str| match chats.get(chat_id) {
                Ok(chat) => Ok(chat.map(Value::Object)),
                Err(aiden_chats::store::ChatStoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            }),
            read_image: Some(Arc::new(move |sha256: &str, size: u64| {
                images.images().read(sha256, size).map_err(|e| e.to_string())
            })),
            downloads_dir: Arc::new(move || downloads.clone()),
            write_clipboard_image: Arc::new(move |bytes: &[u8]| {
                *sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(bytes.to_vec());
                Ok(())
            }),
            show_item_in_folder: Arc::new(move |path: &str| {
                drop(opener.open(OpenRequest::Reveal(PathBuf::from(path))));
            }),
        });
        ImageActions { actions: Arc::new(actions), clipboard, copies: Arc::default() }
    })
}

fn image_ref(chat_id: &str, attachment_id: &str) -> Value {
    let mut input = Object::new();
    input.insert("chatId".to_owned(), Value::from(chat_id));
    input.insert("attachmentId".to_owned(), Value::from(attachment_id));
    Value::Object(input)
}

/// Runs one image action beside the window, which reads the whole chat and the picture, and reports it the way
/// TS does.
pub fn run(s: &mut App, chat_id: &str, attachment_id: &str, action: ImageAction) {
    let input = image_ref(chat_id, attachment_id);
    let started = match action {
        ImageAction::Copy => copy(s, input, attachment_id.to_owned()),
        ImageAction::SaveToDownloads => {
            let actions = Arc::clone(&actions(s).actions);
            s.write_apart(move || actions.save_to_downloads(&input), save_ended)
        }
    };
    if let Err(message) = started {
        s.toast_error_now(&message, None);
    }
}

fn copy(s: &App, input: Value, attachment_id: String) -> Result<(), String> {
    let ImageActions { actions, clipboard, copies } = actions(s);
    let (actions, clipboard, copies) = (Arc::clone(actions), Arc::clone(clipboard), Arc::clone(copies));
    let mine = copies.asked.fetch_add(1, Ordering::Relaxed) + 1;
    let newest = Arc::clone(&copies);
    s.run_apart(
        move || {
            let _turn = copies.turn.lock().unwrap_or_else(PoisonError::into_inner);
            actions.copy(&input)?;
            Ok(clipboard.lock().unwrap_or_else(PoisonError::into_inner).take())
        },
        move |s, bytes| {
            if newest.asked.load(Ordering::Relaxed) != mine {
                return;
            }
            s.after_window_task(move |s, tx| {
                match bytes.map(|bytes| copy_to_clipboard(s, &attachment_id, bytes, tx)) {
                    Ok(true) => s.toast_now(ToastKind::Normal, "Image copied", None),
                    Ok(false) => s.toast_error_now("Aiden couldn't copy this image.", None),
                    Err(message) => s.toast_error_now(&message, None),
                }
            });
        },
    )
}

fn save_ended(s: &mut App, result: Result<PathBuf, String>) {
    match result {
        Ok(path) => saved(s, &path),
        Err(message) => s.toast_error_now(&message, None),
    }
}

fn saved(s: &mut App, path: &Path) {
    let spec = ToastSpec {
        kind: ToastKind::Normal,
        title: "Saved to Downloads".to_owned(),
        action: Some(ToastAction {
            label: "Show in Finder".to_owned(),
            id: format!("{SHOW_SAVED_ACTION_PREFIX}{}", path.display()),
        }),
        ..ToastSpec::default()
    };
    let now = s.now() as f64;
    s.toasts.push(spec, crate::app::toast_height(false), now);
}

/// Save on a PDF in the full view. Its file may be large, so it is read and written beside the window.
pub fn save_pdf(s: &mut App, attachment: &Attachment) {
    let actions = Arc::clone(&actions(s).actions);
    let source = PdfSource::new(s, attachment);
    let name = attachment.name.to_string();
    let started = s.write_apart(move || actions.save_pdf_to_downloads(&name, &source.read()?), save_ended);
    if let Err(message) = started {
        s.toast_error_now(&message, None);
    }
}

/// PNG bytes go to the clipboard as they are; other stored types (JPEG, GIF, WebP) go as the
/// decoded image the transcript already draws.
fn copy_to_clipboard(s: &App, attachment_id: &str, bytes: Option<Vec<u8>>, tx: &mut Tx) -> bool {
    let Some(bytes) = bytes else { return false };
    if let Some(png) = rune::ClipboardImage::from_png(bytes) {
        tx.copy_rich(rune::ClipboardContent::new("").with_image(png));
        return true;
    }
    let attachment = s
        .transcript
        .messages
        .iter()
        .filter_map(|m| m.attachments.as_ref())
        .flatten()
        .find(|a| a.id == attachment_id)
        .cloned();
    let Some(attachment) = attachment else { return false };
    match aiden_feature_transcript::host::TranscriptHost::attachment_image(s, &attachment) {
        aiden_feature_transcript::host::AttachmentImage::Ready(image) => {
            tx.copy_image(&image);
            true
        }
        _ => false,
    }
}

/// A toast action: "Show in Finder" reveals only a file this session saved (`showSaved`).
/// Returns whether the id was an image action.
pub fn toast_action(s: &App, id: &str) -> bool {
    let Some(path) = id.strip_prefix(SHOW_SAVED_ACTION_PREFIX) else { return false };
    drop(actions(s).actions.show_saved(&Value::from(path)));
    true
}
