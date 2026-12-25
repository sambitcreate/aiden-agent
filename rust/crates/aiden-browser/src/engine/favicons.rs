//! The tab strip's favicons: a page's icon and its picture (`page_icon.rs` in the engine).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use super::{BrowserEngineError, SidecarBrowserEngine};

/// The icon a page named. Only that page may load it: another one has its own rules for pictures and
/// would tell the icon's server its own address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageIcon {
    pub url: String,
    /// The page's document ([`EnginePageUpdate::committed_navigation`](super::EnginePageUpdate)).
    pub document: u64,
}

/// Keeps what a page's update says about its icon. A new page counts its documents afresh, so one that
/// named no icon yet drops the last page's.
pub(super) fn note(icons: &Mutex<HashMap<String, PageIcon>>, tab_id: &str, url: Option<String>, document: u64) {
    let mut icons = icons.lock().unwrap_or_else(PoisonError::into_inner);
    match url {
        Some(url) => drop(icons.insert(tab_id.to_owned(), PageIcon { url, document })),
        None => drop(icons.remove(tab_id)),
    }
}

impl BrowserEngineError {
    /// [`favicon_image`](super::BrowserEngine::favicon_image) ended without a verdict about the icon:
    /// with its page or engine, or because the tab asked again.
    pub fn is_favicon_unanswered(&self) -> bool {
        match self {
            Self::ProcessCrashed(_) => true,
            Self::CommandFailed(why) => {
                matches!(why.as_str(), "The favicon ended with its page." | "The tab asked for a favicon again.")
            }
            _ => false,
        }
    }
}

impl SidecarBrowserEngine {
    /// The icon the open page of `tab_id` named, once it did.
    pub(super) fn open_page_icon(&self, tab_id: &str) -> Option<PageIcon> {
        let icon = self.favicons.lock().ok()?.get(tab_id).cloned()?;
        let document = self.page_updates.lock().ok()?.get(tab_id)?.committed_navigation;
        (icon.document == document).then_some(icon)
    }

    pub(super) fn load_favicon(&self, tab_id: &str, icon: &PageIcon) -> Result<Vec<u8>, BrowserEngineError> {
        use base64::Engine as _;
        let params = serde_json::json!({
            "tabId": tab_id,
            "action": "favicon_image",
            "params": { "url": icon.url, "document": icon.document },
        });
        // The engine answers when the download ends, however long the site takes, or its page does.
        let value = self.request(false, Duration::MAX, "interact", params)?;
        value
            .get("data")
            .and_then(serde_json::Value::as_str)
            .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            .ok_or_else(|| BrowserEngineError::CommandFailed("The favicon did not load.".to_owned()))
    }
}
