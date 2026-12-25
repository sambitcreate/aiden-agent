//! The tab strip's `<img src={tab.favicon}>`: CEF downloads the page's icon through the tab's own
//! request context (`DownloadImage`, is_favicon) and the engine returns it as PNG; a failed
//! download is the `<img>`'s onError.
//!
//! An `<img>` waits as long as its server takes and holds up nothing meanwhile. So the reply is
//! deferred and has no time limit: the host remembers a failed icon as failed.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use cef::{CefString, ImplBrowserHost};
use serde_json::{Value, json};

use super::{Deferred, EngineManager};
use crate::handlers::{FaviconDownload, FaviconSlot};

/// A download the engine still has to answer for.
pub struct PendingIcon {
    tab_id: String,
    slot: FaviconSlot,
}

impl EngineManager {
    pub(super) fn request_icon(&mut self, tab_id: &str, url: &str) -> Result<Value, String> {
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let slot: FaviconSlot = Arc::new(Mutex::new(None));
        let mut callback = FaviconDownload::new(Arc::clone(&slot));
        tab.host.download_image(Some(&CefString::from(url)), 1, 64, 0, Some(&mut callback));
        self.deferred = Some(Deferred::Icon(PendingIcon { tab_id: tab_id.to_owned(), slot }));
        Ok(Value::Null)
    }

    /// Adds the replies of the downloads that ended, or whose tab closed.
    pub(super) fn poll_icons(&mut self, done: &mut Vec<(u64, Result<Value, String>)>) {
        let tabs = &self.tabs;
        self.pending_icons.retain(|(id, icon)| {
            let reply = match icon.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                Some(png) => png.map(|png| json!({ "data": base64::engine::general_purpose::STANDARD.encode(png) })),
                None if tabs.contains_key(&icon.tab_id) => return true,
                None => Err(format!("Tab {} closed", icon.tab_id)),
            };
            done.push((*id, reply));
            false
        });
    }
}
