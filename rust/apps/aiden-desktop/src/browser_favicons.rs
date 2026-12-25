//! NOTE O-browser13: the browser tab strip's favicons (`BrowserFavicon` in
//! `renderer/components/browser-panel.tsx`): `tab.favicon` (the page's `page-favicon-updated`
//! URL) is loaded once per URL, off the main thread, through the engine (CEF `DownloadImage` in
//! the tab's own request context, so a page's partition and sign-ins apply as they do to the
//! page itself). A URL that fails to load or decode is remembered as failed (`failedSource`), and
//! the strip keeps its globe for it; a new URL is tried afresh. A load that ended with its page says
//! nothing about the icon: the next page asks again, a little later each time.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_browser::engine::BrowserEngineError;
use aiden_core::{Clock as _, SystemClock};

use crate::app::App;

/// How often a load may end at one page address, which ends the asking for a page that keeps
/// reloading itself, and the wait after the first time; each further wait is twice as long.
const ENDED_LIMIT: u32 = 8;
const ENDED_WAIT: Duration = Duration::from_millis(500);

#[derive(Clone)]
enum Entry {
    Loading,
    Ready(rune::Image),
    Failed,
}

/// The tab that asked, what it asked for and what came of it.
type Finished = Arc<Mutex<Vec<(String, Wanted, Result<Vec<u8>, BrowserEngineError>)>>>;

/// An icon's URL and the address of the page that asks for it.
type Wanted = (String, String);

/// Favicon loads by URL.
#[derive(Clone)]
pub struct Favicons {
    entries: HashMap<String, Entry>,
    /// How often a load ended with its page, and when that address may ask again.
    ended: HashMap<Wanted, (u32, Duration)>,
    finished: Finished,
    clock: SystemClock,
}

impl Default for Favicons {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            ended: HashMap::new(),
            finished: Finished::default(),
            clock: SystemClock::new(),
        }
    }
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

    /// Whether to ask now: nobody did yet, or the last load ended with its page.
    fn wants(&self, wanted: &Wanted, now: Duration) -> bool {
        let may_ask = |(times, again): &(u32, Duration)| *times < ENDED_LIMIT && now >= *again;
        !self.entries.contains_key(&wanted.0) && self.ended.get(wanted).is_none_or(may_ask)
    }

    /// The load ended with its page.
    fn ended(&mut self, wanted: Wanted, now: Duration) {
        self.entries.remove(&wanted.0);
        let (times, again) = self.ended.entry(wanted).or_default();
        *again = now + ENDED_WAIT * 2_u32.saturating_pow(*times);
        *times += 1;
    }
}

/// Starts loads for new favicon URLs of the shown tabs and folds in finished ones. Returns
/// whether the strip should repaint.
pub fn tick(app: &mut App) -> bool {
    let mut changed = false;
    let finished: Vec<_> =
        std::mem::take(&mut *app.browser.favicons.finished.lock().unwrap_or_else(|e| e.into_inner()));
    for (tab_id, wanted, result) in finished {
        changed = true;
        let entry = match result {
            Ok(bytes) => Entry::Ready(app.shell_cores.image_cache.load(bytes)),
            // The load ended with its tab; another tab with this icon asks for itself.
            Err(_) if !app.browser.strip_state.as_ref().is_some_and(|s| s.tabs.iter().any(|tab| tab.id == tab_id)) => {
                app.browser.favicons.entries.remove(&wanted.0);
                continue;
            }
            Err(error) if error.is_favicon_unanswered() => {
                let now = app.browser.favicons.clock.monotonic();
                app.browser.favicons.ended(wanted, now);
                continue;
            }
            Err(_) => Entry::Failed,
        };
        app.browser.favicons.ended.retain(|(icon, _), _| *icon != wanted.0);
        app.browser.favicons.entries.insert(wanted.0, entry);
    }
    let engine = app.services.browser.engine();
    let tabs = app.browser.strip_state.as_ref().map_or(&[][..], |state| state.tabs.as_slice());
    // Only a page that is there can load its icon; asking for another one would start the engine.
    let wanted: Vec<(String, Wanted)> = tabs
        .iter()
        .filter(|tab| tab.favicon.is_some() && !tab.crashed && engine.is_running())
        .filter(|tab| engine.page_favicon(&tab.id) == tab.favicon)
        .filter_map(|tab| Some((tab.id.clone(), (tab.favicon.clone()?, tab.url.clone()))))
        .collect();
    let now = app.browser.favicons.clock.monotonic();
    for (tab_id, wanted) in wanted {
        if !app.browser.favicons.wants(&wanted, now) {
            continue;
        }
        app.browser.favicons.entries.insert(wanted.0.clone(), Entry::Loading);
        let engine = Arc::clone(&engine);
        let finished = Arc::clone(&app.browser.favicons.finished);
        std::thread::spawn(move || {
            let result = engine.favicon_image(&tab_id, &wanted.0);
            finished.lock().unwrap_or_else(|e| e.into_inner()).push((tab_id, wanted, result));
        });
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_keeps_ending_its_icon_stops_asking_and_the_next_page_asks_afresh() {
        let page = |at: &str| ("https://a.test/icon.png".to_owned(), format!("https://a.test/{at}"));
        let (mut favicons, mut now) = (Favicons::default(), Duration::ZERO);
        for times in 0..ENDED_LIMIT {
            assert!(favicons.wants(&page("reloads"), now), "ended {times} times");
            favicons.entries.insert(page("reloads").0, Entry::Loading);
            assert!(!favicons.wants(&page("next"), now), "one load at a time");
            favicons.ended(page("reloads"), now);
            now += ENDED_WAIT * 2_u32.pow(times);
            assert!(!favicons.wants(&page("reloads"), now - Duration::from_millis(1)), "not at once");
        }
        assert!(!favicons.wants(&page("reloads"), now + Duration::from_secs(3_600)));
        assert!(favicons.wants(&page("next"), now) && !favicons.failed(&page("next").0));
    }
}
