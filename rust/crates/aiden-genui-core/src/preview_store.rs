//! One-time `aiden-genui://preview/<token>` documents and progressive draft streams
//! (`main/services/generative-ui-preview-store.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;

use crate::generative_ui::{
    GENERATIVE_UI_GUEST_CSP, GENERATIVE_UI_PREVIEW_HOST, GENERATIVE_UI_PROTOCOL_SCHEME, generative_ui_draft_csp,
};
use crate::html::{GenerativeUiThemeTokens, generative_ui_draft_document_head};

const PREVIEW_TTL_MS: u64 = 30 * 60 * 1000;
const DRAFT_TTL_MS: u64 = 2 * 60 * 1000;

/// HTTP-like response returned by the preview store.
#[derive(Debug, Clone)]
pub struct PreviewResponse {
    /// Status code (200).
    pub status: u16,
    /// Headers.
    pub headers: HashMap<String, String>,
    /// Shared body buffer (for draft streams, reads everything appended up to close).
    body: Arc<Mutex<DraftBody>>,
}

impl PreviewResponse {
    /// Read the full response body text.
    pub fn text(&self) -> String {
        self.body.lock().map(|b| b.content.clone()).unwrap_or_default()
    }

    /// Look up a header (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

#[derive(Debug, Default)]
struct DraftBody {
    content: String,
    closed: bool,
}

/// Handle for appending to an open draft stream.
#[derive(Debug, Clone)]
pub struct GenerativeUiDraftStream {
    /// `aiden-genui://preview/<64-hex>` URL.
    pub src: String,
    body: Arc<Mutex<DraftBody>>,
}

impl GenerativeUiDraftStream {
    /// Append a chunk if not closed.
    pub fn append(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if let Ok(mut b) = self.body.lock()
            && !b.closed
        {
            b.content.push_str(chunk);
        }
    }

    /// Close the stream; subsequent appends are ignored.
    pub fn close(&self) {
        if let Ok(mut b) = self.body.lock() {
            b.closed = true;
        }
    }
}

enum PreviewEntry {
    Static { body: String, expires_at: u64 },
    Draft { body: Arc<Mutex<DraftBody>>, csp: String, expires_at: u64 },
}

/// Preview store managing static and streaming draft preview URLs.
#[derive(Default)]
pub struct GenerativeUiPreviewStore {
    previews: HashMap<String, PreviewEntry>,
}

impl GenerativeUiPreviewStore {
    /// Create an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(&mut self, now_ms: u64) {
        self.previews.retain(|_, entry| {
            let expires = match entry {
                PreviewEntry::Static { expires_at, .. } | PreviewEntry::Draft { expires_at, .. } => *expires_at,
            };
            if expires <= now_ms {
                if let PreviewEntry::Draft { body, .. } = entry
                    && let Ok(mut b) = body.lock()
                {
                    b.closed = true;
                }
                false
            } else {
                true
            }
        });
    }

    /// `registerGenerativeUiPreviewDocument`.
    pub fn register_document(&mut self, body: &str, now_ms: u64) -> String {
        self.prune(now_ms);
        let token = random_hex_32();
        self.previews
            .insert(token.clone(), PreviewEntry::Static { body: body.to_owned(), expires_at: now_ms + PREVIEW_TTL_MS });
        preview_url(&token)
    }

    /// `openGenerativeUiDraftStream`.
    pub fn open_draft_stream(
        &mut self,
        title: &str,
        theme: Option<&GenerativeUiThemeTokens>,
        now_ms: u64,
    ) -> Result<GenerativeUiDraftStream, String> {
        self.prune(now_ms);
        let token = random_hex_32();
        let nonce = random_nonce_base64();
        let head = generative_ui_draft_document_head(title, theme, &nonce)?;
        let body = Arc::new(Mutex::new(DraftBody { content: head, closed: false }));
        self.previews.insert(
            token.clone(),
            PreviewEntry::Draft {
                body: Arc::clone(&body),
                csp: generative_ui_draft_csp(&nonce),
                expires_at: now_ms + DRAFT_TTL_MS,
            },
        );
        Ok(GenerativeUiDraftStream { src: preview_url(&token), body })
    }

    /// `generativeUiPreviewResponse`.
    pub fn response(&mut self, token: &str, now_ms: u64) -> Option<PreviewResponse> {
        self.prune(now_ms);
        let is_draft = matches!(self.previews.get(token), Some(PreviewEntry::Draft { .. }));
        if is_draft {
            let Some(PreviewEntry::Draft { body, csp, .. }) = self.previews.remove(token) else {
                return None;
            };
            return Some(PreviewResponse { status: 200, headers: html_headers(&csp), body });
        }
        let PreviewEntry::Static { body, .. } = self.previews.get(token)? else {
            return None;
        };
        Some(PreviewResponse {
            status: 200,
            headers: html_headers(GENERATIVE_UI_GUEST_CSP),
            body: Arc::new(Mutex::new(DraftBody { content: body.clone(), closed: true })),
        })
    }
}

fn preview_url(token: &str) -> String {
    format!("{GENERATIVE_UI_PROTOCOL_SCHEME}://{GENERATIVE_UI_PREVIEW_HOST}/{token}")
}

fn html_headers(csp: &str) -> HashMap<String, String> {
    HashMap::from([
        ("content-type".to_owned(), "text/html; charset=utf-8".to_owned()),
        ("cache-control".to_owned(), "no-store".to_owned()),
        ("x-content-type-options".to_owned(), "nosniff".to_owned()),
        ("content-security-policy".to_owned(), csp.to_owned()),
    ])
}

fn random_hex_32() -> String {
    let mut bytes = [0u8; 32];
    let _ok = getrandom::fill(&mut bytes).is_ok();
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn random_nonce_base64() -> String {
    let mut bytes = [0u8; 16];
    let _ok = getrandom::fill(&mut bytes).is_ok();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
