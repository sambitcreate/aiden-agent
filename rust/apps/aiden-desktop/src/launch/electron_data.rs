//! The first start after the switch from Electron: the unsent messages and the view choices the
//! Electron window kept in its `localStorage`. They are read once, while this app has no file of
//! its own for them yet, and Electron's data stays as it is.

use std::path::Path;

use aiden_feature_terminal::TERMINAL_PLACEMENT_STORAGE_KEY;
use aiden_json::{Object, Value, json};
use aiden_profile::ElectronLocalStorage;
use aiden_shell_core::sidebar::prefs::parse_sidebar_preferences_default;
use aiden_shell_core::sidebar::store::SIDEBAR_PREFERENCES_KEY;
use aiden_shell_core::split::{SIDEBAR_COLLAPSED_KEY, SIDEBAR_WIDTH_KEY};
use aiden_voice::sounds::LIVE_AUDIO_DEVICES_STORAGE_KEY;

use crate::app::AppPaths;
use crate::core::external_editors::PREFERRED_EDITOR_STORAGE_KEY;
use crate::live::LiveAudioDevice;

/// `prefix` (`renderer/lib/composer-draft-store.ts`).
const DRAFT_PREFIX: &str = "aiden:composer-draft:";
/// The new chat of a paired computer (`renderer/lib/hosts/remote-new-chat-draft-key.ts`).
const REMOTE_NEW_CHAT: &str = "draft:new-chat";

/// Whether this app has never written `path`.
pub(crate) fn never_written(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

fn local_storage(user_data: &Path) -> Option<ElectronLocalStorage> {
    ElectronLocalStorage::read(user_data).unwrap_or_else(|error| {
        eprintln!("aiden: Electron's unsent text and view choices could not be read ({error})");
        None
    })
}

/// The messages typed in Electron and not sent, by this app's id of their chat
/// (`loadComposerDraft`).
pub(crate) fn unsent_messages(user_data: &Path) -> Vec<(String, String)> {
    let Some(storage) = local_storage(user_data) else { return Vec::new() };
    storage.with_prefix(DRAFT_PREFIX).filter_map(|(id, saved)| Some((chat_id(id), draft_text(saved)?))).collect()
}

/// A stored draft's words. A message whose sending was never confirmed counts as unsent.
fn draft_text(saved: &str) -> Option<String> {
    let saved = aiden_json::parse(saved).ok()?;
    if saved.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let text = saved.get("text")?.as_str()?;
    let unresolved = saved.get("unresolvedText").map_or(Some(""), Value::as_str)?;
    Some(if text.is_empty() { unresolved } else { text }.to_owned()).filter(|words| !words.is_empty())
}

/// A chat on a paired computer is `hostResourceKey` there, `chat_key` here; other ids are the same.
fn chat_id(id: &str) -> String {
    let key = aiden_json::parse(id).ok();
    match key.as_ref().and_then(Value::as_array).map(Vec::as_slice) {
        Some([host, chat]) => match (host.as_str(), chat.as_str()) {
            (Some(host), Some(REMOTE_NEW_CHAT)) => crate::remote_chat::chat_key(host, ""),
            (Some(host), Some(chat)) => crate::remote_chat::chat_key(host, chat),
            _ => id.to_owned(),
        },
        _ => id.to_owned(),
    }
}

/// The first launch without `rust-ui-state.json`: writes it with the view choices made in Electron.
/// `devices` lists this computer's microphones and speakers.
pub(crate) fn take_over_view_choices(paths: &AppPaths, devices: impl FnOnce() -> Vec<LiveAudioDevice>) {
    let path = paths.user_data.join(crate::ui_state::RUST_UI_STATE_FILE);
    if !never_written(&path) {
        return;
    }
    let Some(storage) = local_storage(&paths.user_data) else { return };
    let choices = view_choices(&storage, &paths.user_data, devices);
    if choices.is_empty() {
        return;
    }
    crate::write_guard::check(&path, paths);
    if let Err(error) = crate::ui_state::write_at(&path, choices) {
        eprintln!("aiden: the view choices made in Electron could not be saved ({error})");
    }
}

fn view_choices(
    storage: &ElectronLocalStorage,
    user_data: &Path,
    devices: impl FnOnce() -> Vec<LiveAudioDevice>,
) -> Object {
    let mut choices = Object::new();
    for key in [SIDEBAR_WIDTH_KEY, PREFERRED_EDITOR_STORAGE_KEY, TERMINAL_PLACEMENT_STORAGE_KEY] {
        if let Some(value) = storage.get(key) {
            choices.insert(key.to_owned(), Value::from(value));
        }
    }
    // A sidebar that design mode had closed to make room is not one the person closed.
    let closed_by_design =
        storage.get(aiden_feature_design_mode::panels::layout::SIDEBAR_COLLAPSED_BY_DESIGN_STORAGE_KEY);
    if let Some(collapsed) = storage.get(SIDEBAR_COLLAPSED_KEY).filter(|_| closed_by_design.is_none()) {
        choices.insert(SIDEBAR_COLLAPSED_KEY.to_owned(), Value::from(collapsed));
    }
    if let Some(sidebar) = storage.get(SIDEBAR_PREFERENCES_KEY) {
        let sidebar = parse_sidebar_preferences_default(Some(sidebar), None);
        for (key, value) in [
            ("view", sidebar.view.as_str().to_owned()),
            ("chatSort", sidebar.chat_sort.as_str().to_owned()),
            ("projectSort", sidebar.project_sort.as_str().to_owned()),
            ("projectOrder", sidebar.project_order.join(",")),
            ("expandedWorkspaceIds", sidebar.expanded_workspace_ids.join(",")),
            ("machineFilter", sidebar.machine_filter.as_str().to_string()),
            ("projectGrouping", sidebar.project_grouping.as_str().to_owned()),
            ("dockBadge", sidebar.dock_badge.to_string()),
        ] {
            choices.insert(format!("{SIDEBAR_PREFERENCES_KEY}:{key}"), Value::from(value));
        }
    }
    if let Some(chosen) = storage.get(LIVE_AUDIO_DEVICES_STORAGE_KEY).and_then(|saved| aiden_json::parse(saved).ok()) {
        choices.insert(
            LIVE_AUDIO_DEVICES_STORAGE_KEY.to_owned(),
            Value::from(aiden_json::to_string(&live_devices(&chosen, user_data, devices))),
        );
    }
    choices
}

/// The microphone and speaker chosen for Live. A page knows a device by a scrambled id
/// (`GetHMACForRawMediaDeviceID` in Chromium), this app by the system's. A device that is not
/// connected now keeps the scrambled one: Live then says it is not available, as Electron does for
/// a device that is gone, and does not turn to another one by itself.
fn live_devices(chosen: &Value, user_data: &Path, devices: impl FnOnce() -> Vec<LiveAudioDevice>) -> Value {
    let id = |kind: &str| chosen.get(kind).and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or("default");
    let (input, output) = (id("input"), id("output"));
    let salt = aiden_profile::electron_device_id_salt(user_data).filter(|_| (input, output) != ("default", "default"));
    let Some(salt) = salt else { return json!({ "input": input, "output": output }) };
    let devices = devices();
    let system_id = |kind: &str, id: &str| {
        let seen_by_page = |device: &&LiveAudioDevice| {
            let raw = format!("{}{salt}", device.device_id);
            device.kind == kind && aiden_design_canvas::canvas_store::hmac_sha256_hex(b"file://", raw.as_bytes()) == id
        };
        devices.iter().find(seen_by_page).map_or_else(|| id.to_owned(), |device| device.device_id.clone())
    };
    json!({ "input": system_id("audioinput", input), "output": system_id("audiooutput", output) })
}

#[cfg(test)]
mod tests;
