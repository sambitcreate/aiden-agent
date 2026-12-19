//! `designCanvas:appSaved` and `designCanvas:appSaveWatchOff` parsers
//! (`renderer/shared/design-canvas/app-saved.ts`).

use aiden_core::utf16_len;
use aiden_json::Value;
use aiden_shared::js::is_safe_integer;
use serde::{Deserialize, Serialize};

use crate::app_frame::is_app_root;
use crate::page_text::page_text_str;

/// IPC channel name for app save bursts.
pub const DESIGN_APP_SAVED_CHANNEL: &str = "designCanvas:appSaved";

/// IPC channel name when main's file watch stops for a running app.
pub const DESIGN_APP_SAVE_WATCH_OFF_CHANNEL: &str = "designCanvas:appSaveWatchOff";

/// Bounds for `designCanvas:appSaved` (`DESIGN_APP_SAVED_LIMITS`).
pub struct DesignAppSavedLimits;

impl DesignAppSavedLimits {
    /// Maximum burst elapsed look-back in milliseconds.
    pub const ELAPSED_MS: i64 = 2300;
    /// Maximum UTF-16 length of the own-write basename.
    pub const NAME: usize = 120;
    /// Maximum own-write count.
    pub const COUNT: i64 = 10_000;
    /// Maximum UTF-16 length of `workspaceId`.
    pub const WORKSPACE_ID: usize = 256;
}

/// Aiden's own-write metadata on a [`DesignAppSaved`] event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignAppSavedOwn {
    /// Sanitized single-line file basename (no path separators).
    pub name: String,
    /// Number of files written (`1..=10_000`).
    pub count: i64,
}

/// Parsed `designCanvas:appSaved` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppSaved {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Validated app root path.
    pub app_root: String,
    /// Burst elapsed milliseconds (`0..=2300`).
    pub elapsed_ms: i64,
    /// Optional own-write details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<DesignAppSavedOwn>,
}

/// Parsed `designCanvas:appSaveWatchOff` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppSaveWatchOff {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Validated app root path.
    pub app_root: String,
    /// App run's `since` timestamp (`>= 0`).
    pub since: i64,
}

/// Parse `designCanvas:appSaved` field by field; unknown keys, paths, or invalid counts return `None`.
pub fn parse_design_app_saved(value: Option<&Value>) -> Option<DesignAppSaved> {
    let raw = value?.as_object()?;
    for (key, _) in raw.iter() {
        if !matches!(key.as_str(), "workspaceId" | "appRoot" | "elapsedMs" | "own") {
            return None;
        }
    }
    let workspace_id = raw.get("workspaceId")?.as_str()?;
    let ws_len = utf16_len(workspace_id);
    if ws_len == 0 || ws_len > DesignAppSavedLimits::WORKSPACE_ID {
        return None;
    }
    let app_root = raw.get("appRoot")?.as_str()?;
    if !is_app_root(app_root) {
        return None;
    }
    let elapsed_num = raw.get("elapsedMs")?.as_f64()?;
    if !is_safe_integer(elapsed_num) {
        return None;
    }
    let elapsed_ms = elapsed_num as i64;
    if !(0..=DesignAppSavedLimits::ELAPSED_MS).contains(&elapsed_ms) {
        return None;
    }

    let own = match raw.get("own") {
        None => None,
        Some(own_val) => {
            let own_obj = own_val.as_object()?;
            let raw_name = own_obj.get("name")?.as_str()?;
            if utf16_len(raw_name) > DesignAppSavedLimits::NAME * 4 {
                return None;
            }
            if raw_name.contains('/') || raw_name.contains('\\') {
                return None;
            }
            let name = page_text_str(raw_name, DesignAppSavedLimits::NAME + 1);
            if name.is_empty() || utf16_len(&name) > DesignAppSavedLimits::NAME {
                return None;
            }
            let count_num = own_obj.get("count")?.as_f64()?;
            if !is_safe_integer(count_num) {
                return None;
            }
            let count = count_num as i64;
            if !(1..=DesignAppSavedLimits::COUNT).contains(&count) {
                return None;
            }
            Some(DesignAppSavedOwn { name, count })
        }
    };

    Some(DesignAppSaved { workspace_id: workspace_id.to_owned(), app_root: app_root.to_owned(), elapsed_ms, own })
}

/// Parse `designCanvas:appSaveWatchOff`: exactly `workspaceId`, `appRoot`, and `since`.
pub fn parse_design_app_save_watch_off(value: Option<&Value>) -> Option<DesignAppSaveWatchOff> {
    let raw = value?.as_object()?;
    if raw.len() != 3 {
        return None;
    }
    for (key, _) in raw.iter() {
        if !matches!(key.as_str(), "workspaceId" | "appRoot" | "since") {
            return None;
        }
    }
    let workspace_id = raw.get("workspaceId")?.as_str()?;
    let ws_len = utf16_len(workspace_id);
    if ws_len == 0 || ws_len > DesignAppSavedLimits::WORKSPACE_ID {
        return None;
    }
    let app_root = raw.get("appRoot")?.as_str()?;
    if !is_app_root(app_root) {
        return None;
    }
    let since_num = raw.get("since")?.as_f64()?;
    if !is_safe_integer(since_num) || since_num < 0.0 {
        return None;
    }
    Some(DesignAppSaveWatchOff {
        workspace_id: workspace_id.to_owned(),
        app_root: app_root.to_owned(),
        since: since_num as i64,
    })
}
