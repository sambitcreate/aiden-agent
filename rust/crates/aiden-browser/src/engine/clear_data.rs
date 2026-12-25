//! Clearing what profiles kept: the Browser menu's Clear cookies and Clear cache, a deleted
//! profile's data, and private sessions.

use std::sync::atomic::Ordering;

use super::{BrowserEngine, BrowserEngineError, BrowserService, SidecarBrowserEngine, UserAction};
use crate::types::BrowserState;

/// How often one clear is asked for: about a minute at the engine's 10 s a command.
const CLEAR_TRIES: u32 = 6;

/// A part of a private session [`BrowserEngine::clear_private_session`] clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateSessionPart {
    /// `session.clearStorageData()`: cookies, local storage, IndexedDB, service workers.
    Storage,
    /// `session.clearCache()`: the HTTP cache.
    Cache,
    /// `session.clearAuthCache()`: HTTP Basic/NTLM credentials.
    Auth,
}

impl PrivateSessionPart {
    fn wire(self) -> &'static str {
        match self {
            Self::Storage => "storage",
            Self::Cache => "cache",
            Self::Auth => "auth",
        }
    }
}

/// What the browser menu clears in a profile ([`BrowserEngine::clear_browsing_data`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowsingData {
    /// `clear_cookies`: cookies, local storage, IndexedDB, service workers.
    Sites,
    /// `clear_cache`: the HTTP cache.
    Cache,
}

impl SidecarBrowserEngine {
    /// Clears `profile_id` through Chromium's own commands, which a page of the profile has to
    /// carry: an empty one, for as long as it takes. The profile's open pages stay.
    fn clear_through_page(
        &self,
        profile_id: &str,
        commands: &[(&str, serde_json::Value)],
    ) -> Result<(), BrowserEngineError> {
        // A stopped engine kept nothing of a session that lives in memory only.
        if profile_id == "incognito" && !self.is_running() {
            return Ok(());
        }
        let page = format!("aiden-profile-clear-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.create_page(UserAction::explicit(), "", &page, profile_id, None)?;
        let cleared = commands.iter().try_for_each(|(method, params)| self.clear_until_done(&page, method, params));
        let closed = self.close_page(&page);
        cleared.and(closed)
    }

    /// Emptying a cache on a busy disk outlasts the engine's limit for one command. Chromium goes on
    /// with it, and the same command once more answers when that is done.
    fn clear_until_done(&self, page: &str, method: &str, params: &serde_json::Value) -> Result<(), BrowserEngineError> {
        let command = serde_json::json!({ "method": method, "params": params });
        let mut tries = 0;
        loop {
            tries += 1;
            match self.interact(page, "cdp", command.clone()) {
                Err(BrowserEngineError::CommandFailed(why)) if tries < CLEAR_TRIES && why.ends_with("timed out") => {}
                done => return done.map(drop),
            }
        }
    }

    /// `clear_cookies` or `clear_cache`.
    pub(super) fn clear_sites_or_cache(&self, profile_id: &str, data: BrowsingData) -> Result<(), BrowserEngineError> {
        let command = match data {
            BrowsingData::Sites => clear_sites_command("cookies,local_storage,indexeddb,service_workers"),
            BrowsingData::Cache => clear_cache_command(),
        };
        self.clear_through_page(profile_id, &[command])
    }

    /// Everything a deleted profile kept: through Chromium while the engine runs, else its folder.
    pub(super) fn erase_profile(&self, profile_id: &str) -> Result<(), BrowserEngineError> {
        let partition = crate::core_helpers::browser_partition(profile_id, false);
        let folder =
            partition.strip_prefix("persist:").zip(self.profile_dir.as_ref()).map(|(name, dir)| dir.join(name));
        // A profile that never opened a page kept nothing.
        let Some(folder) = folder.filter(|folder| folder.exists()) else { return Ok(()) };
        if self.is_running() {
            return self.clear_through_page(profile_id, &[clear_sites_command("all"), clear_cache_command()]);
        }
        std::fs::remove_dir_all(folder).map_err(|error| BrowserEngineError::CommandFailed(error.to_string()))
    }

    pub(super) fn clear_private_part(
        &self,
        profile_id: &str,
        part: PrivateSessionPart,
    ) -> Result<(), BrowserEngineError> {
        // A stopped engine kept nothing: private sessions live in memory only.
        if !self.is_running() {
            return Ok(());
        }
        let _ =
            self.rpc("private_session_clear", serde_json::json!({ "profileId": profile_id, "part": part.wire() }))?;
        Ok(())
    }
}

/// Every site's storage of the kinds in `types` (`clearStorageData`).
fn clear_sites_command(types: &str) -> (&'static str, serde_json::Value) {
    ("Storage.clearDataForOrigin", serde_json::json!({ "origin": "*", "storageTypes": types }))
}

/// `clearCache`.
fn clear_cache_command() -> (&'static str, serde_json::Value) {
    ("Network.clearBrowserCache", serde_json::json!({}))
}

impl BrowserService {
    /// Delete a custom profile (`action: "profile_delete"`): built-in profiles are refused, its
    /// tabs close, then its storage and cache are erased; only then is it forgotten (and the
    /// default profile falls back to `default`). A failed erase keeps the profile and returns the
    /// engine's message, which the panel shows.
    pub fn delete_profile(&self, workspace_id: &str, profile_id: &str) -> Result<BrowserState, String> {
        let tabs: Vec<(String, String)> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(profile) = guard.profiles.iter().find(|p| p.id == profile_id) else {
                return Err("Browser profile not found.".to_owned());
            };
            if !profile.id.starts_with("profile-") {
                return Err("Built-in profiles cannot be deleted.".to_owned());
            }
            guard
                .workspaces
                .iter()
                .flat_map(|(ws, w)| {
                    w.tabs.iter().filter(|t| t.profile_id == profile_id).map(|t| (ws.clone(), t.id.clone()))
                })
                .collect()
        };
        for (ws, tab) in tabs {
            drop(self.close_tab(&ws, &tab));
        }
        self.engine().clear_profile_data(profile_id).map_err(|e| e.to_string())?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.profiles.retain(|p| p.id != profile_id);
        if guard.defaults.profile_id == profile_id {
            guard.defaults.profile_id = "default".to_owned();
        }
        for ws in guard.workspaces.values_mut() {
            ws.revision += 1;
        }
        self.save(&guard);
        Ok(self.build_state(&guard, workspace_id))
    }

    /// Clear a profile's site data or cache (`clear_cookies`, `clear_cache`). Its tabs stay open.
    pub fn clear_browsing_data(&self, profile_id: &str, data: BrowsingData) -> Result<(), String> {
        let known = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.profiles.iter().any(|p| p.id == profile_id)
        };
        if !known {
            return Err("Browser profile not found.".to_owned());
        }
        self.engine().clear_browsing_data(profile_id, data).map_err(|e| e.to_string())
    }
}
