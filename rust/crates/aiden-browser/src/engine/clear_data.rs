//! Clearing what profiles kept: the Browser menu's Clear cookies and Clear cache, a deleted
//! profile's data, and private sessions. While a profile is being deleted nothing else may open or
//! change it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use super::{BrowserEngine, BrowserEngineError, BrowserService, BrowserServiceInner, SidecarBrowserEngine, UserAction};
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

/// `params` for a command on what `profile_id` keeps. The engine needs the partition too: a profile
/// may have no open page yet, and without it its cookies would live in memory only.
pub(super) fn of_profile(profile_id: &str, mut params: serde_json::Value) -> serde_json::Value {
    params["profileId"] = profile_id.into();
    params["partition"] = crate::core_helpers::browser_partition(profile_id, profile_id == "incognito").into();
    params
}

/// `deletingProfiles`: the profiles whose data is being erased, and those it began for before.
#[derive(Default)]
pub(super) struct DeletingProfiles(Mutex<HashMap<String, Deletions>>);

#[derive(Default)]
struct Deletions {
    begun: u32,
    now: bool,
}

/// The profile counts as being deleted until this goes, however the deletion ends.
struct Deleting<'a> {
    profiles: &'a DeletingProfiles,
    profile_id: &'a str,
}

impl DeletingProfiles {
    fn start<'a>(&'a self, profile_id: &'a str) -> Result<Deleting<'a>, BrowserEngineError> {
        let mut profiles = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let deletions = profiles.entry(profile_id.to_owned()).or_default();
        if deletions.now {
            return Err(Self::refusal(profile_id));
        }
        *deletions = Deletions { begun: deletions.begun + 1, now: true };
        Ok(Deleting { profiles: self, profile_id })
    }

    /// How many deletions of `profile_id` have begun: a page that finds another number once it is
    /// open opened across one.
    pub(super) fn begun(&self, profile_id: &str) -> u32 {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(profile_id).map_or(0, |deletions| deletions.begun)
    }

    /// An error while `profile_id` is being deleted (`profile()` and `browserSession()`).
    pub(super) fn refuse(&self, profile_id: &str) -> Result<(), BrowserEngineError> {
        let profiles = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let deleting = profiles.get(profile_id).is_some_and(|deletions| deletions.now);
        if deleting { Err(Self::refusal(profile_id)) } else { Ok(()) }
    }

    fn refusal(profile_id: &str) -> BrowserEngineError {
        let why = if crate::bot_profile::is_bot_browser_profile_id(profile_id) {
            "This Bot's browser is being deleted."
        } else {
            "This browser profile is being deleted."
        };
        BrowserEngineError::CommandFailed(why.to_owned())
    }
}

impl Drop for Deleting<'_> {
    fn drop(&mut self) {
        let mut profiles = self.profiles.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(deletions) = profiles.get_mut(self.profile_id) {
            deletions.now = false;
        }
    }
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
        if !profile_id.starts_with("profile-") && self.knows_profile(profile_id) {
            return Err("Built-in profiles cannot be deleted.".to_owned());
        }
        let deleting = self.deleting.start(profile_id).map_err(|e| e.to_string())?;
        let tabs: Vec<(String, String)> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.profiles.iter().any(|p| p.id == profile_id) {
                return Err("Browser profile not found.".to_owned());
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
        drop(deleting);
        Ok(self.build_state(&guard, workspace_id))
    }

    /// Delete a Bot's browser data (`clearBotProfile`): close its tabs (in its managed workspace
    /// and wherever its profile is open), clear the profile's storage/cache/auth through the
    /// engine, and forget the workspace admission. Idempotent, and works after a restart with
    /// no tabs.
    pub fn clear_bot_profile(&self, bot_id: &str) -> Result<(), BrowserEngineError> {
        let profile_id =
            crate::bot_profile::bot_browser_profile_id(bot_id).map_err(BrowserEngineError::CommandFailed)?;
        let _deleting = self.deleting.start(&profile_id)?;
        self.close_bot_tabs(bot_id);
        self.engine().clear_profile_data(&profile_id)?;
        crate::bot_workspaces::forget_bot_browser_workspace(bot_id);
        Ok(())
    }

    /// Closes a page whose tab went while it opened. What it kept meanwhile goes too: a private
    /// session's when no other tab uses it, and a profile's whose deletion began after `begun` were
    /// counted, for its erase may have come before the page's cookies.
    pub(super) fn close_late_page(&self, tab_id: &str, profile_id: &str, begun: u32) {
        drop(self.engine().close_page(tab_id));
        self.clear_private_session_after(&crate::scheduling::lock(&self.inner), profile_id);
        if self.deleting.begun(profile_id) != begun {
            drop(self.engine().clear_profile_data(profile_id));
        }
    }

    fn knows_profile(&self, profile_id: &str) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).profiles.iter().any(|p| p.id == profile_id)
    }

    /// Whether a page that was opened in `profile_id` may stay: not when the profile was deleted, or
    /// began to be, while the page opened.
    pub(super) fn still_open_to(
        &self,
        inner: &BrowserServiceInner,
        workspace_id: &str,
        profile_id: &str,
    ) -> Result<(), BrowserEngineError> {
        self.deleting.refuse(profile_id)?;
        let gone = if crate::bot_profile::is_bot_browser_profile_id(profile_id) {
            crate::bot_workspaces::bot_id_for_browser_workspace(workspace_id).is_none()
        } else {
            !inner.profiles.iter().any(|p| p.id == profile_id)
        };
        if gone { Err(BrowserEngineError::CommandFailed("Browser profile not found.".to_owned())) } else { Ok(()) }
    }

    /// Adds `cookies` (engine cookie objects) to a profile (`import_cookies`); returns how many it took.
    pub fn import_cookies(&self, profile_id: &str, cookies: Vec<serde_json::Value>) -> Result<usize, String> {
        self.deleting.refuse(profile_id).map_err(|e| e.to_string())?;
        if !self.knows_profile(profile_id) {
            return Err("Browser profile not found.".to_owned());
        }
        self.engine().import_cookies(profile_id, cookies).map_err(|e| e.to_string())
    }

    /// Clear a profile's site data or cache (`clear_cookies`, `clear_cache`). Its tabs stay open.
    pub fn clear_browsing_data(&self, profile_id: &str, data: BrowsingData) -> Result<(), String> {
        self.deleting.refuse(profile_id).map_err(|e| e.to_string())?;
        if !self.knows_profile(profile_id) {
            return Err("Browser profile not found.".to_owned());
        }
        self.engine().clear_browsing_data(profile_id, data).map_err(|e| e.to_string())
    }
}
