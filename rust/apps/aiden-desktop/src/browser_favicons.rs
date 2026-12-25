//! NOTE O-browser13: the browser tab strip's favicons (`BrowserFavicon` in
//! `renderer/components/browser-panel.tsx`): `tab.favicon` (the page's `page-favicon-updated`
//! URL) is loaded once per URL, off the main thread, through the engine (CEF `DownloadImage` in
//! the tab's own request context, so a page's partition and sign-ins apply as they do to the
//! page itself). A URL that fails to load or decode is remembered as failed (`failedSource`), and
//! the strip keeps its globe for it; a new URL is tried afresh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::app::App;

#[derive(Clone)]
enum Entry {
    Loading,
    Ready(rune::Image),
    Failed,
}

/// The tab that asked, the URL and what came of it.
type Finished = Arc<Mutex<Vec<(String, String, Result<Vec<u8>, String>)>>>;

/// Favicon loads by URL.
#[derive(Clone, Default)]
pub struct Favicons {
    entries: HashMap<String, Entry>,
    finished: Finished,
}

impl std::fmt::Debug for Favicons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Favicons").field("urls", &self.entries.len()).finish()
    }
}

impl Favicons {
    /// The decoded favicon for `url`, once it loaded; `None` while loading or after a failure
    /// (the strip shows the globe).
    pub fn image(&self, url: &str) -> Option<&rune::Image> {
        match self.entries.get(url) {
            Some(Entry::Ready(image)) if image.is_ready() && image.error().is_none() => Some(image),
            _ => None,
        }
    }

    /// Whether `url` failed to load or decode (`failedSource === src`).
    pub fn failed(&self, url: &str) -> bool {
        match self.entries.get(url) {
            Some(Entry::Failed) => true,
            Some(Entry::Ready(image)) => image.is_ready() && image.error().is_some(),
            _ => false,
        }
    }
}

/// Starts loads for new favicon URLs of the shown tabs and folds in finished ones. Returns
/// whether the strip should repaint.
pub fn tick(app: &mut App) -> bool {
    let mut changed = false;
    let finished: Vec<_> =
        std::mem::take(&mut *app.browser.favicons.finished.lock().unwrap_or_else(|e| e.into_inner()));
    for (tab_id, url, result) in finished {
        changed = true;
        let entry = match result {
            Ok(bytes) => Entry::Ready(app.shell_cores.image_cache.load(bytes)),
            // The load ended with its tab; another tab with this icon asks for itself.
            Err(_) if !app.browser.strip_state.as_ref().is_some_and(|s| s.tabs.iter().any(|tab| tab.id == tab_id)) => {
                app.browser.favicons.entries.remove(&url);
                continue;
            }
            Err(_) => Entry::Failed,
        };
        app.browser.favicons.entries.insert(url, entry);
    }
    let wanted: Vec<(String, String)> = app
        .browser
        .strip_state
        .as_ref()
        .map(|state| state.tabs.iter().filter_map(|tab| tab.favicon.clone().map(|url| (tab.id.clone(), url))).collect())
        .unwrap_or_default();
    for (tab_id, url) in wanted {
        if app.browser.favicons.entries.contains_key(&url) {
            continue;
        }
        app.browser.favicons.entries.insert(url.clone(), Entry::Loading);
        let engine = app.services.browser.engine();
        let finished = Arc::clone(&app.browser.favicons.finished);
        std::thread::spawn(move || {
            let result = engine.favicon_image(&tab_id, &url).map_err(|error| error.to_string());
            finished.lock().unwrap_or_else(|e| e.into_inner()).push((tab_id, url, result));
        });
    }
    changed
}
