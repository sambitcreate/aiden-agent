//! How present a tab is in the engine: its scheduling (`set_scheduling`), and the steps the host
//! takes with a tab nobody has looked at for a while (`crates/aiden-browser/src/residency.rs`):
//!
//! - `drop_frame`: forget its last painted frame; the next time it shows it paints a new one.
//! - `freeze_page`: Chromium's Page Lifecycle freeze (`Page.setWebLifecycleState`): no timers, no
//!   script, everything in memory kept.
//! - `hibernate_page`: close its browser. The host keeps the tab and opens its address again
//!   (`create_page`).
//!
//! The host decides when; the engine has the last word on whether, because it alone hears a page
//! play sound, download, sit under DevTools or wait for a window it opened. A refused step names what is
//! in the way (`blockers`) and changes nothing. `thaw_page`, and any other request that reaches into a frozen
//! page, sets it running first, so no caller can end up waiting on a page that cannot run.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cef::rc::Rc as _;
use cef::{
    AudioHandler, AudioParameters, Browser, ImplAudioHandler, ImplBrowserHost, WrapAudioHandler, wrap_audio_handler,
};
use serde_json::{Value, json};

use super::{EngineManager, ManagedTab};
use crate::handlers::{TabMeta, send_observer_message};

impl ManagedTab {
    /// Closes the page, and the windows it opened first (`wc.once("destroyed", destroyPopup)`).
    pub(super) fn close(&self) {
        if let Some(popups) = &self.popups {
            crate::popups::close_now(popups);
        }
        self.host.close_browser(1);
    }
}

/// What the engine remembers for these steps, by tab.
#[derive(Default)]
pub(super) struct Lifecycle {
    /// Tabs Chromium holds frozen.
    frozen: std::collections::HashSet<String>,
    /// The document (`committed_navigation`) somebody last typed into, unsent text included.
    typed: HashMap<String, u64>,
    /// The newest frame id of a tab's closed browser. The next one counts on from there: the host
    /// draws only a frame newer than the one it has.
    frames: HashMap<String, u64>,
}

impl Lifecycle {
    /// Where `tab_id`'s frame ids continue.
    pub(super) fn first_frame(&self, tab_id: &str) -> u64 {
        self.frames.get(tab_id).copied().unwrap_or(0)
    }

    /// The tab closed.
    pub(super) fn forget(&mut self, tab_id: &str) {
        self.frozen.remove(tab_id);
        self.typed.remove(tab_id);
        self.frames.remove(tab_id);
    }
}

// Chromium's own word on sound, which needs no script in the page: CEF asks for stream parameters
// whenever the tab starts to be heard. Answering 0 declines the capture, so it plays on as before.
// CEF tells nobody when a declined stream stops, so the document counts as sounding until it is
// replaced.
wrap_audio_handler! {
    pub struct TabAudioHandler {
        meta: Arc<Mutex<TabMeta>>,
    }

    impl AudioHandler {
        fn audio_parameters(
            &self,
            _browser: Option<&mut Browser>,
            _params: Option<&mut AudioParameters>,
        ) -> ::std::os::raw::c_int {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.sounded_in = Some(meta.committed_navigation);
            0
        }
    }
}

/// Whether `method` reaches into the page, so that a frozen page has to run again first.
fn needs_running_page(method: &str, params: &Value) -> bool {
    let flag = |name: &str| params.get(name).and_then(Value::as_bool);
    match method {
        "set_scheduling" => flag("visible") == Some(true) || flag("backgroundThrottling") == Some(false),
        "scheduling" | "freeze_page" | "hibernate_page" | "drop_frame" | "close_page" | "route_blocked"
        | "devtools_state" => false,
        _ => true,
    }
}

/// Whether `method` puts text into the page.
fn types_text(method: &str, params: &Value) -> bool {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_owned();
    match method {
        "input_key" => params.get("down").and_then(Value::as_bool).unwrap_or(true),
        "interact" => match text(params.get("action")).as_str() {
            "type" | "press" => true,
            "cdp" => {
                let method = text(params.get("params").and_then(|p| p.get("method")));
                matches!(method.as_str(), "Input.insertText" | "Input.dispatchKeyEvent")
            }
            _ => false,
        },
        _ => false,
    }
}

impl EngineManager {
    /// Every request passes here before its handler.
    pub(super) fn before_request(&mut self, method: &str, params: &Value) {
        let Some(tab_id) = params.get("tabId").and_then(Value::as_str) else { return };
        if needs_running_page(method, params) {
            self.thaw(tab_id);
        }
        if types_text(method, params)
            && let Some(tab) = self.tabs.get(tab_id)
        {
            let document = tab.meta.lock().unwrap_or_else(|e| e.into_inner()).committed_navigation;
            self.lifecycle.typed.insert(tab_id.to_owned(), document);
        }
    }

    fn thaw(&mut self, tab_id: &str) {
        if self.lifecycle.frozen.remove(tab_id)
            && let Some(tab) = self.tabs.get(tab_id)
        {
            // Not awaited: the browser process applies it before it reads the next message.
            send_observer_message(&tab.host, None, "Page.setWebLifecycleState", json!({ "state": "active" }));
        }
    }

    /// What keeps `tab_id` from being frozen, or with `closing` from being closed.
    fn step_blockers(&self, tab_id: &str, closing: bool) -> Vec<&'static str> {
        // A design canvas frame is live as long as the canvas shows it; the canvas closes it.
        let Some(tab) = self.tabs.get(tab_id).filter(|_| !self.design.owns(tab_id)) else {
            return vec!["design_canvas"];
        };
        let meta = tab.meta.lock().unwrap_or_else(|e| e.into_inner());
        let document = meta.committed_navigation;
        let downloading = self
            .downloads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|d| d.tab_id == tab_id && !d.done && d.error.is_none());
        [
            ("visible", !tab.hidden),
            ("loading", meta.loading || self.pending_loads.iter().any(|(_, load)| load.tab_id == tab_id)),
            ("crashed", meta.crashed || meta.renderer_dead),
            ("audio", meta.sounded_in == Some(document)),
            ("download", downloading),
            ("recording", self.recordings.contains_key(tab_id)),
            ("dev_tools", tab.host.has_dev_tools() == 1),
            // Its page waits for what the window has to say (`openPopupCount`).
            ("popup", crate::popups::open_for(tab_id) > 0),
            ("typed_text", closing && self.lifecycle.typed.get(tab_id) == Some(&document)),
        ]
        .into_iter()
        .filter_map(|(name, blocks)| blocks.then_some(name))
        .collect()
    }

    /// `freeze_page`, `thaw_page`, `hibernate_page` and `drop_frame {tabId}`: `{done, blockers}`.
    pub(super) fn cmd_lifecycle(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?.to_owned();
        let closing = method == "hibernate_page";
        if matches!(method, "freeze_page" | "hibernate_page") {
            let blockers = self.step_blockers(&tab_id, closing);
            if !blockers.is_empty() {
                return Ok(json!({ "done": false, "blockers": blockers }));
            }
        }
        let tab = self.tabs.get(&tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        if method == "freeze_page" {
            let state = json!({ "state": "frozen" });
            self.cdp_call(tab, "Page.setWebLifecycleState", state, Duration::from_secs(5))?;
            self.lifecycle.frozen.insert(tab_id);
            return Ok(json!({ "done": true, "blockers": [] }));
        }
        // `before_request` has thawed it.
        if method == "thaw_page" {
            return Ok(json!({ "done": true, "blockers": [] }));
        }
        let newest = if tab.hidden { tab.last_frame.lock().unwrap_or_else(|e| e.into_inner()).take() } else { None };
        let seen = newest.map(|f| f.frame_id).max(self.lifecycle.frames.get(&tab_id).copied()).unwrap_or(0);
        if closing {
            self.cmd_close_page(params.clone())?;
        }
        self.lifecycle.frames.insert(tab_id, seen);
        Ok(json!({ "done": true, "blockers": [] }))
    }

    /// `set_scheduling {tabId, visible?, backgroundThrottling?}`: the panel showing or hiding the
    /// tab, and `webContents.setBackgroundThrottling(enabled)` from a throttling lease.
    pub(super) fn cmd_set_scheduling(&mut self, params: &Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get_mut(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        if let Some(visible) = params.get("visible").and_then(Value::as_bool) {
            tab.presented = visible;
        }
        if let Some(enabled) = params.get("backgroundThrottling").and_then(Value::as_bool) {
            tab.background_throttling = enabled;
        }
        tab.apply_scheduling();
        Ok(json!({ "visible": tab.presented, "backgroundThrottling": tab.background_throttling, "hidden": tab.hidden }))
    }

    /// `scheduling {tabId}`: the tab's scheduling as Chromium sees it, with the page's own
    /// `document.visibilityState` when the page answers. The scheduling is the engine's own
    /// state (`webContents.getBackgroundThrottling()` never asks the renderer); a hidden tab's
    /// renderer is backgrounded and may miss the deadline on a busy machine, and that must not
    /// lose the rest of the answer.
    pub(super) fn cmd_scheduling(&mut self, params: &Value) -> Result<Value, String> {
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let tab = self.tabs.get(tab_id).ok_or_else(|| format!("Tab {tab_id} not found"))?;
        let visibility = self.cdp_eval(tab, "document.visibilityState", false, Duration::from_secs(3)).ok();
        Ok(json!({
            "visible": tab.presented,
            "backgroundThrottling": tab.background_throttling,
            "hidden": tab.hidden,
            "visibilityState": visibility,
            "frozen": self.lifecycle.frozen.contains(tab_id),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_a_tab_or_reading_its_state_leaves_a_frozen_page_frozen() {
        for (method, params) in [
            ("set_scheduling", json!({ "visible": false })),
            ("set_scheduling", json!({ "backgroundThrottling": true })),
            ("scheduling", json!({})),
            ("hibernate_page", json!({})),
        ] {
            assert!(!needs_running_page(method, &params), "{method} {params}");
        }
        for (method, params) in [
            ("set_scheduling", json!({ "visible": true })),
            ("set_scheduling", json!({ "backgroundThrottling": false })),
            ("snapshot", json!({})),
            ("interact", json!({ "action": "evaluate" })),
            ("navigate", json!({})),
        ] {
            assert!(needs_running_page(method, &params), "{method} {params}");
        }
    }

    #[test]
    fn only_keys_and_inserted_text_count_as_typing() {
        let cdp = |method: &str| json!({ "action": "cdp", "params": { "method": method } });
        assert!(types_text("input_key", &json!({ "down": true, "text": "a" })));
        assert!(types_text("interact", &json!({ "action": "type" })));
        assert!(types_text("interact", &cdp("Input.insertText")));
        assert!(!types_text("input_key", &json!({ "down": false })));
        assert!(!types_text("interact", &cdp("Page.getLayoutMetrics")));
        assert!(!types_text("interact", &json!({ "action": "click" })));
        assert!(!types_text("input_mouse", &json!({})));
    }
}
