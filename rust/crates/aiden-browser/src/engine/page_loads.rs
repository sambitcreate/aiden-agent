//! Opening a page: the engine's process starts the load and answers at once, and whoever wants the
//! page loaded waits here for its events, so another tab's request never waits behind it.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::{
    BrowserEngine as _, BrowserEngineError, EngineNavEvent, EnginePageInfo, SidecarBrowserEngine, guest_identity,
    node_platform,
};
use crate::scheduling::lock;

/// How long an open waits for its page; a slower one goes on loading.
const LOAD_LIMIT: Duration = Duration::from_secs(10);

/// The first paint lands before the open answers.
const SETTLE: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    Going,
    /// It finished or failed, or its renderer ended.
    Over,
    EngineEnded,
}

/// The first load of each page of one engine process that somebody waits for.
#[derive(Default)]
pub(super) struct PageLoads {
    waited: Mutex<HashMap<String, Load>>,
    changed: Condvar,
}

impl PageLoads {
    /// The engine reported `event` on `tab_id`.
    pub(super) fn heard(&self, tab_id: &str, event: &EngineNavEvent) {
        let over = match event.kind.as_str() {
            "finish" | "gone" => true,
            // An aborted load was replaced by another one.
            "fail" => event.code != Some(-3),
            _ => false,
        };
        if over && let Some(load) = lock(&self.waited).get_mut(tab_id) {
            *load = Load::Over;
            self.changed.notify_all();
        }
    }

    /// The engine's process ended, and every page with it.
    pub(super) fn engine_ended(&self) {
        lock(&self.waited).values_mut().for_each(|load| *load = Load::EngineEnded);
        self.changed.notify_all();
    }

    fn expect(&self, tab_id: &str) {
        lock(&self.waited).insert(tab_id.to_owned(), Load::Going);
    }

    fn wait(&self, tab_id: &str, limit: Duration) -> Load {
        let going = |waited: &mut HashMap<String, Load>| waited.get(tab_id) == Some(&Load::Going);
        let (mut waited, _) =
            self.changed.wait_timeout_while(lock(&self.waited), limit, going).unwrap_or_else(|e| e.into_inner());
        waited.remove(tab_id).unwrap_or(Load::Over)
    }

    fn forget(&self, tab_id: &str) {
        lock(&self.waited).remove(tab_id);
    }
}

impl SidecarBrowserEngine {
    /// Create the page of a tab (`create_page`); with `wait` answer once it loaded.
    pub(super) fn open_page(
        &self,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
        wait: bool,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        // The page that starts the engine: hand it the preview grants set while it was stopped.
        if !self.is_running() {
            let pending = self.preview_grants.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(params) = pending {
                let _ = self.rpc("preview_grants_set", params)?;
            }
        }
        // `session.fromPartition(browserPartition(profile.id, profile.kind === "incognito"))`.
        let partition = crate::core_helpers::browser_partition(profile_id, profile_id == "incognito");
        // NOTE O-browser12: `session.setUserAgent(browserGuestUserAgent(session.getUserAgent()))` and
        // `applyBrowserGuestIdentityHeaders`: the engine reports its Chromium major (`hello`).
        let chromium_major =
            self.rpc("hello", serde_json::json!({}))?.get("chromiumMajor").and_then(serde_json::Value::as_u64);
        let guest_identity = chromium_major.map(|major| guest_identity(major, node_platform()));
        let wait = wait && url.is_some_and(|url| !url.trim().is_empty() && url.trim() != "about:blank");
        let loads = lock(&self.process).as_ref().map(|process| Arc::clone(&process.loads)).filter(|_| wait);
        if let Some(loads) = &loads {
            loads.expect(tab_id);
        }
        let result = self
            .rpc(
                "create_page",
                serde_json::json!({
                    "workspaceId": workspace_id,
                    "tabId": tab_id,
                    "profileId": profile_id,
                    "partition": partition,
                    "url": url,
                    // The engine does one request at a time: waiting there would keep every other tab waiting.
                    "wait": false,
                    // NOTE O-browser9: `applyBrowserGuestIdentityHeaders` gives `https://accounts.google.com`
                    // a current Firefox `User-Agent` and no client hints; the engine applies it.
                    "signInUserAgent": crate::core_helpers::browser_google_sign_in_user_agent(
                        node_platform(),
                        aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
                    ),
                    "guestIdentity": guest_identity,
                    // A sign-in's window keeps the page that opened it. On Linux it is a tab.
                    "popupWindows": cfg!(target_os = "macos"),
                }),
            )
            .inspect_err(|_| loads.iter().for_each(|loads| loads.forget(tab_id)))?;
        let started: EnginePageInfo =
            serde_json::from_value(result).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        let Some(loads) = loads else { return Ok(started) };
        if loads.wait(tab_id, LOAD_LIMIT) == Load::EngineEnded {
            return Err(BrowserEngineError::ProcessCrashed("the engine ended while the page loaded".to_owned()));
        }
        std::thread::park_timeout(SETTLE);
        let loaded = lock(&self.page_updates).get(tab_id).map(|update| update.info.clone());
        Ok(loaded.filter(|info| !info.url.is_empty()).unwrap_or(started))
    }
}
