//! The PDF open in the transcript's full view (`previewDocumentSource`'s `<iframe>` in
//! `renderer/components/message-attachments.tsx`), as one more guest tab.
//!
//! The browser engine gets the attachment's bytes and draws them in Chromium's own viewer; the page
//! has no network, no files and no scripts of the PDF
//! ([`aiden_browser::engine::BrowserEngine::create_pdf_page`]). In main the window's own content
//! policy blocks the frame.

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError};
use aiden_browser::guest_page::PdfPage;
use aiden_chats::ChatStore;
use aiden_feature_transcript::TranscriptHost as _;
use aiden_feature_transcript::ui::FullViewBody;
use aiden_protocol::Attachment;
use aiden_transcript_core::stored_attachments::has_document_source;
use base64::Engine as _;
use rune::{El, Key, KeyEvent};

use super::Wanted;
use crate::app::App;

const OWNER_PREFIX: &str = "pdf-preview:";

fn owner_of(attachment: &Attachment) -> String {
    format!("{OWNER_PREFIX}{}", attachment.id)
}

pub(super) fn is_pdf(owner: &str) -> bool {
    owner.starts_with(OWNER_PREFIX)
}

/// The PDF a tab shows. Its bytes are read on the worker, when the tab opens.
#[derive(Clone)]
pub(super) struct PdfSource {
    attachment: Arc<Attachment>,
    chats: Arc<ChatStore>,
}

impl PdfSource {
    pub(super) fn page(&self, tab_id: &str, size: (f32, f32), scale: f32) -> PdfRequest {
        PdfRequest { source: self.clone(), tab_id: tab_id.to_owned(), size, scale }
    }

    /// The bytes that came with the message, or those kept beside the chat.
    fn bytes(&self) -> Option<Vec<u8>> {
        if let Some(data) = self.attachment.data.as_deref().filter(|data| !data.is_empty()) {
            return base64::engine::general_purpose::STANDARD.decode(data).ok();
        }
        self.chats.read_image(self.attachment.sha256.as_deref()?, self.attachment.size as u64).ok()?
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
        let Some(bytes) = self.source.bytes() else {
            return Err(BrowserEngineError::CommandFailed("Its file is no longer on this computer.".to_owned()));
        };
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

/// The PDF the full view shows now.
pub(super) fn wanted(app: &App) -> Option<Wanted> {
    let open = app.transcript_ui.expanded_image.as_ref()?;
    let FullViewBody::Document(attachment) = &open.body else { return None };
    Some(Wanted {
        owner: owner_of(attachment),
        src: owner_of(attachment),
        title: open.name.clone(),
        pdf: Some(PdfSource {
            attachment: Arc::new(attachment.as_ref().clone()),
            chats: Arc::clone(&app.services.chats),
        }),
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
