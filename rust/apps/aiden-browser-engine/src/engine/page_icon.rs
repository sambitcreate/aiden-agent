//! The tab strip's `<img src={tab.favicon}>`: CEF downloads the page's icon through the tab's own
//! request context (`DownloadImage`, is_favicon) and the engine returns it as PNG; a failed
//! download is the `<img>`'s onError.
//!
//! An `<img>` waits as long as its server takes and holds up nothing meanwhile. So the reply is
//! deferred and has no time limit. It ends with the page it was asked for, though: that download is
//! gone, and says nothing about the icon. The host remembers a failed icon as failed, but asks
//! again after the two answers below (`BrowserEngineError::is_favicon_unanswered`).

use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use cef::{CefString, ImplBrowserHost, Urlparts};
use serde_json::{Value, json};

use super::{Deferred, EngineManager};
use crate::handlers::{FaviconDownload, FaviconSlot, TabMeta};

const ENDED_WITH_ITS_PAGE: &str = "The favicon ended with its page.";
const SUPERSEDED: &str = "The tab asked for a favicon again.";

/// What Chromium reports instead of an HTTP status for a download whose renderer went away.
const RENDERER_GONE_STATUS: i32 = 400;

/// A download the engine still has to answer for; at most one for each tab.
pub struct PendingIcon {
    tab_id: String,
    page: Arc<Mutex<TabMeta>>,
    /// The page's document (`committed_navigation`) that downloads it.
    document: u64,
    slot: FaviconSlot,
    superseded: bool,
}

impl EngineManager {
    /// `named_by` is the document that named the icon; an older app does not say.
    pub(super) fn request_icon(&mut self, tab_id: &str, url: &str, named_by: Option<u64>) -> Result<Value, String> {
        let tab = self.tabs.get(tab_id).ok_or(ENDED_WITH_ITS_PAGE)?;
        let page = Arc::clone(&tab.meta);
        let document = page.lock().unwrap_or_else(PoisonError::into_inner).committed_navigation;
        if named_by.is_some_and(|named_by| named_by != document) {
            return Err(ENDED_WITH_ITS_PAGE.to_owned());
        }
        let url = CefString::from(url);
        // `DownloadImage` drops an address it cannot read without calling back.
        if cef::parse_url(Some(&url), Some(&mut Urlparts::default())) != 1 {
            return Err("The favicon has no valid address.".to_owned());
        }
        for (_, older) in self.pending_icons.iter_mut().filter(|(_, icon)| icon.tab_id == tab_id) {
            older.superseded = true;
        }
        let slot: FaviconSlot = Arc::new(Mutex::new(None));
        let mut callback = FaviconDownload::new(Arc::clone(&slot));
        tab.host.download_image(Some(&url), 1, 64, 0, Some(&mut callback));
        let icon = PendingIcon { tab_id: tab_id.to_owned(), page, document, slot, superseded: false };
        self.deferred = Some(Deferred::Icon(icon));
        Ok(Value::Null)
    }

    /// Adds the replies of the downloads that ended, by themselves or with their page.
    pub(super) fn poll_icons(&mut self, done: &mut Vec<(u64, Result<Value, String>)>) {
        let tabs = &self.tabs;
        self.pending_icons.retain(|(id, icon)| {
            let open = tabs.get(&icon.tab_id).is_some_and(|tab| Arc::ptr_eq(&tab.meta, &icon.page));
            let reply = icon.answer(open);
            let waits = reply.is_none();
            done.extend(reply.map(|reply| (*id, reply)));
            waits
        });
    }
}

impl PendingIcon {
    fn answer(&self, open: bool) -> Option<Result<Value, String>> {
        let page = self.page.lock().unwrap_or_else(PoisonError::into_inner);
        let page_ended = !open || page.renderer_dead || page.committed_navigation != self.document;
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        let error = match &*slot {
            Some(Ok(png)) => {
                return Some(Ok(json!({ "data": base64::engine::general_purpose::STANDARD.encode(png) })));
            }
            _ if self.superseded => SUPERSEDED.to_owned(),
            _ if page_ended => ENDED_WITH_ITS_PAGE.to_owned(),
            None => return None,
            // Perhaps the page's own end, of which the engine has not heard yet.
            Some(Err(_)) if page.cross_document_pending => return None,
            Some(Err(RENDERER_GONE_STATUS)) => ENDED_WITH_ITS_PAGE.to_owned(),
            Some(Err(status)) => format!("The favicon did not load (HTTP {status})."),
        };
        slot.take();
        Some(Err(error))
    }
}
