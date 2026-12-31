//! The PDF open in the transcript's full view (`previewDocumentSource`'s `<iframe>` in
//! `renderer/components/message-attachments.tsx`), as one more guest tab.
//!
//! The browser engine gets the attachment's bytes and draws them in Chromium's own viewer; the page
//! has no network, no files and no scripts of the PDF
//! ([`aiden_browser::engine::BrowserEngine::create_pdf_page`]). In main the window's own content
//! policy blocks the frame.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_browser::engine::{BrowserEngine, BrowserEngineError};
use aiden_browser::guest_page::{PdfPage, clicked_pdf_links};
use aiden_browser::link_opener::OpenLinkOptions;
use aiden_chats::ChatStore;
use aiden_feature_transcript::TranscriptHost as _;
use aiden_feature_transcript::ui::FullViewBody;
use aiden_protocol::Attachment;
use aiden_transcript_core::stored_attachments::has_document_source;
use base64::Engine as _;
use rune::{El, Key, KeyEvent, Tx};

use super::Wanted;
use crate::app::App;

const OWNER_PREFIX: &str = "pdf-preview:";

fn owner_of(attachment: &Attachment) -> String {
    format!("{OWNER_PREFIX}{}", attachment.id)
}

pub(super) fn is_pdf(owner: &str) -> bool {
    owner.starts_with(OWNER_PREFIX)
}

/// A PDF of a message. Its bytes are read away from the window: when its tab opens, and when it is saved.
#[derive(Clone)]
pub struct PdfSource {
    attachment: Arc<Attachment>,
    chats: Arc<ChatStore>,
}

impl PdfSource {
    pub fn new(app: &App, attachment: &Attachment) -> Self {
        Self { attachment: Arc::new(attachment.clone()), chats: Arc::clone(&app.services.chats) }
    }

    pub(super) fn page(&self, tab_id: &str, size: (f32, f32), scale: f32) -> PdfRequest {
        PdfRequest { source: self.clone(), tab_id: tab_id.to_owned(), size, scale }
    }

    /// The bytes that came with the message, or those kept beside the chat.
    ///
    /// # Errors
    /// Neither is there any more.
    pub fn read(&self) -> Result<Vec<u8>, String> {
        let bytes = match self.attachment.data.as_deref().filter(|data| !data.is_empty()) {
            Some(data) => base64::engine::general_purpose::STANDARD.decode(data).ok(),
            None => self
                .attachment
                .sha256
                .as_deref()
                .and_then(|sha256| self.chats.read_image(sha256, self.attachment.size as u64).ok().flatten()),
        };
        bytes.ok_or_else(|| "Its file is no longer on this computer.".to_owned())
    }
}

pub(super) struct PdfRequest {
    source: PdfSource,
    tab_id: String,
    size: (f32, f32),
    scale: f32,
}

impl PdfRequest {
    pub(super) fn open(&self, engine: &dyn BrowserEngine) -> Result<(), BrowserEngineError> {
        let bytes = self.source.read().map_err(BrowserEngineError::CommandFailed)?;
        engine.create_pdf_page(&PdfPage {
            tab_id: self.tab_id.clone(),
            name: self.source.attachment.name.to_string(),
            bytes,
            width: self.size.0,
            height: self.size.1,
            scale: self.scale,
        })
    }
}

/// How often a click in a PDF is followed by the question for its link, once per tick (33 ms): the
/// viewer hears of it in another process.
const LINK_QUESTIONS: u8 = 20;

/// The links of the open PDF that the person clicked.
#[derive(Default)]
pub(super) struct PdfLinks {
    /// Whose viewer is asked, and how often still.
    asking: Option<(String, u8)>,
    waiting: Arc<AtomicBool>,
    /// The answers: whose PDF, and the link's address.
    clicked: Arc<Mutex<Vec<(String, String)>>>,
}

/// The pointer goes down in a PDF: its viewer starts to keep the links that are clicked.
pub(super) fn before_click(app: &App, owner: &str) {
    let engine = app.services.browser.engine();
    app.html_guests.on_tab(&engine, owner, |engine, tab| drop(clicked_pdf_links(engine, tab)));
}

/// The pointer came up in a PDF, perhaps on a link.
pub(super) fn after_click(app: &mut App, owner: &str) {
    app.html_guests.pdf_links.asking = Some((owner.to_owned(), LINK_QUESTIONS));
}

/// Shows the address of a clicked link and asks before it is opened: the PDF may come from a stranger,
/// and the words over a link need not be where it goes.
pub(super) fn follow_links(app: &mut App, engine: &Arc<dyn BrowserEngine>, tx: &mut Tx) -> bool {
    let links = &mut app.html_guests.pdf_links;
    let clicked = std::mem::take(&mut *links.clicked.lock().unwrap_or_else(PoisonError::into_inner));
    if let Some((owner, left)) = links.asking.take().filter(|_| clicked.is_empty()) {
        if links.waiting.swap(true, Ordering::SeqCst) {
            links.asking = Some((owner, left));
        } else {
            links.asking = (left > 1).then(|| (owner.clone(), left - 1));
            let (waiting, answers) = (Arc::clone(&links.waiting), Arc::clone(&links.clicked));
            let (engine, tab) = (Arc::clone(engine), app.html_guests.tab_id(&owner).map(str::to_owned));
            app.html_guests.enqueue(Box::new(move || {
                let found = tab.and_then(|tab| clicked_pdf_links(engine.as_ref(), &tab).ok()).unwrap_or_default();
                answers
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend(found.into_iter().map(|url| (owner.clone(), url)));
                waiting.store(false, Ordering::SeqCst);
            }));
        }
    }
    let shown = clicked.into_iter().rev().find(|(owner, _)| app.html_guests.tab_id(owner).is_some());
    let Some(url) = shown.and_then(|(_, url)| crate::links::parse_external(&url)) else { return false };
    let options = OpenLinkOptions { force_prompt: true, ..OpenLinkOptions::default() };
    aiden_feature_transcript::link_open::open_link(app, &url, options, tx)
}

/// The PDF the full view shows now.
pub(super) fn wanted(app: &App) -> Option<Wanted> {
    let open = app.transcript_ui.expanded_image.as_ref()?;
    let FullViewBody::Document(attachment) = &open.body else { return None };
    Some(Wanted {
        owner: owner_of(attachment),
        src: owner_of(attachment),
        title: open.name.clone(),
        pdf: Some(PdfSource::new(app, attachment)),
    })
}

/// Whether the bytes of `attachment` are on this computer. Another computer's chat names files that
/// only that one keeps.
pub fn document_opens(app: &App, attachment: &Attachment) -> bool {
    let here = !crate::remote_chat::active(app) || attachment.data.is_some();
    here && has_document_source(attachment)
}

/// The PDF in the full view: its page, or why it cannot be shown.
pub fn document_surface(app: &App, attachment: &Attachment) -> El {
    let owner = owner_of(attachment);
    let guests = &app.html_guests;
    let no_engine = app.services.browser.engine().availability().err().map(|error| error.to_string());
    let reason = no_engine.or_else(|| guests.error().or_else(|| guests.failure(&owner)).map(str::to_owned));
    let Some(reason) = reason else { return super::live_surface(app, &owner, "Opening PDF") };
    let theme = app.markdown_theme();
    rune::col()
        .key(format!("html-guest-error-{owner}"))
        .role("status")
        .w_full()
        .h_full()
        .px(aiden_ui::space::S4)
        .items_center()
        .justify_center()
        .child(
            rune::text(format!("Could not show this PDF. {reason}")).font(theme.ty.small).color(theme.pal.text2).wrap(),
        )
}

/// Escape closes the dialog and Tab leaves the PDF, which has the keyboard otherwise.
pub(super) fn dialog_takes(owner: &str, event: &KeyEvent) -> bool {
    is_pdf(owner) && matches!(event.key, Key::Escape | Key::Tab)
}
