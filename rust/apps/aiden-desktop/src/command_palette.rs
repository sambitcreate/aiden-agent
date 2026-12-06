//! Command palette (`⌘K`, `renderer/components/command-palette.tsx`):
//! Root commands, Search chats, Change model, Manage providers, Search settings, and
//! New chat in… (Workspaces) with stable-id selection preservation, keyboard navigation,
//! Escape back-navigation, and typed-path workspace intake.

use aiden_keymap::{COMMANDS, CommandId, CommandSurface};
use aiden_shell_core::route::Route;
use aiden_ui::components::overlay::DialogState;
use rune::{El, Key, KeyEvent, Tx, col, el, row, text, text_input};

use crate::app::App;
use crate::hosts::kit;

pub const PALETTE_CONTENT_KEY: &str = "command-palette-content";
pub const PALETTE_INPUT_KEY: &str = "command-palette-input";

/// Which page of the command palette is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaletteMode {
    #[default]
    Root,
    Chats,
    Models,
    Providers,
    Settings,
    Workspaces,
}

impl PaletteMode {
    pub fn combobox_label(self) -> &'static str {
        match self {
            Self::Root => "Search commands",
            Self::Chats => "Search chats",
            Self::Models => "Search models",
            Self::Providers => "Search providers",
            Self::Settings => "Search settings",
            Self::Workspaces => "Search workspaces",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::Root => "Search commands, chats, models, providers, or settings…",
            Self::Chats => "Search chats…",
            Self::Models => "Search models…",
            Self::Providers => "Search providers…",
            Self::Settings => "Search settings…",
            Self::Workspaces => "Search workspaces or paste a path…",
        }
    }
}

/// Live state for the Command+K palette while open.
#[derive(Debug, Clone, Default)]
pub struct PaletteState {
    pub mode: PaletteMode,
    pub query: rune::TextEdit,
    pub query_focused: bool,
    /// Stable id of the currently selected option (preserved across live updates).
    pub selected_id: Option<String>,
    /// Last activated root command id, reselected when stepping back to Root.
    pub recent_root_command: Option<String>,
    pub dialog_state: DialogState,
}

/// Provider-refresh busy state for the command palette (TS `busy` around `providers:refresh`), plus
/// test-only faults at the `chats:list` / `providers:list` / `providers:refresh` boundaries. The
/// palette's loading, error and retry rows read production state (`sidebar.load`,
/// `providers.loaded`, `providers.load_error`); these faults only make the real reads fail or
/// pause, the way the TS e2e replaces the IPC handlers.
#[derive(Debug, Clone, Default)]
pub struct PaletteFaultSeams {
    /// `busy`: a `Refresh provider catalogs` request is in flight (its row is disabled).
    pub refreshing_providers: bool,
    /// Test fault: [`App::reload_chats`] reads fail while set (`chats:list` throws).
    pub chats_list_fails: bool,
    /// Test fault: [`App::reload_providers`] reads fail while set (`providers:list` throws).
    pub providers_list_fails: bool,
    /// Test pause: a refresh stays in flight until [`finish_held_provider_refresh`].
    pub hold_refresh_providers: bool,
    /// Boundary call counters (the TS e2e handler counters).
    pub chats_list_calls: usize,
    pub providers_list_calls: usize,
    pub providers_refresh_calls: usize,
}

/// Settles an in-flight provider refresh: re-reads the provider list, then reports the outcome
/// (`refreshProviders` in `command-palette.tsx`).
fn finish_provider_refresh(s: &mut App) {
    s.palette_faults.refreshing_providers = false;
    s.reload_providers();
    if s.providers.load_error.is_none() {
        aiden_kernel::AppFeedback::toast(s, "Provider model catalogs refreshed", None);
    }
    s.sync();
}

/// Releases a refresh held by [`PaletteFaultSeams::hold_refresh_providers`]; it settles through
/// the same path as an unheld refresh.
pub fn finish_held_provider_refresh(s: &mut App) {
    s.palette_faults.hold_refresh_providers = false;
    if s.palette_faults.refreshing_providers {
        finish_provider_refresh(s);
    }
}

#[derive(Debug, Clone)]
pub enum PaletteAction {
    EnterMode(PaletteMode),
    RunCommand(CommandId),
    NewChat,
    OpenChat(String),
    SelectModel { provider_id: String, model: String },
    OpenProvidersSettings,
    RefreshProviders,
    OpenSettingsSection(String),
    SelectWorkspace(String),
    OpenWorkspacePath { query: String, create: bool },
    OpenFolderDialog,
    OpenClonePicker,
    RetryChats,
    RetryModels,
    RetryProviders,
    Noop,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    pub secondary: Option<String>,
    pub icon_tag: Option<String>,
    pub disabled: bool,
    pub current: bool,
    /// `forceMount` in `command-palette.tsx`: retry fallback rows stay mounted regardless of query
    /// and are selected only when no ordinary (non-`force_mount`) enabled row matches.
    pub force_mount: bool,
    pub action: PaletteAction,
}

fn looks_like_path(q: &str) -> bool {
    let t = q.trim();
    t.starts_with('/') || t.starts_with('~') || t == "." || t == ".." || t.starts_with("./") || t.starts_with("../")
}

fn matches_terms(query: &str, terms: &[&str]) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|word| terms.iter().any(|term| term.to_ascii_lowercase().contains(word)))
}

fn provider_icon_tag(provider_id: &str, has_artwork: bool) -> String {
    if has_artwork {
        return "custom".to_owned();
    }
    match provider_id {
        "anthropic" => "anthropic".to_owned(),
        "openai" => "openai".to_owned(),
        "deepseek" => "deepseek".to_owned(),
        "zai" => "zai".to_owned(),
        "google" | "gemini" => "google".to_owned(),
        "lmstudio" | "lm-studio" => "lmstudio".to_owned(),
        other if other.starts_with("custom:") => "custom".to_owned(),
        other => other.to_owned(),
    }
}

fn model_icon_tag(provider_id: &str, model_id: &str, has_artwork: bool) -> String {
    if has_artwork {
        return "custom".to_owned();
    }
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("claude") {
        return "claude".to_owned();
    }
    provider_icon_tag(provider_id, false)
}

fn format_model_display_name(model_id: &str) -> String {
    let base = model_id.rsplit('/').next().unwrap_or(model_id);
    if base.eq_ignore_ascii_case("glm-5.3") {
        return "GLM-5.3".to_owned();
    }
    base.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_timestamp(ms: f64) -> String {
    let secs = (ms / 1000.0).floor() as i64;
    if secs <= 0 {
        return String::new();
    }
    // Simple UTC year-month-day formatting without external date crates.
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Computes the visible items and optional empty/error message for the active palette mode.
pub fn items_for(s: &App, state: &PaletteState) -> (Vec<PaletteItem>, Option<String>) {
    let query = state.query.text.as_str();
    match state.mode {
        PaletteMode::Root => {
            let mut items = vec![
                PaletteItem {
                    id: "mode:chats".to_owned(),
                    label: "Search chats".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::EnterMode(PaletteMode::Chats),
                },
                PaletteItem {
                    id: "mode:models".to_owned(),
                    label: "Change model".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::EnterMode(PaletteMode::Models),
                },
                PaletteItem {
                    id: "mode:providers".to_owned(),
                    label: "Manage providers".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::EnterMode(PaletteMode::Providers),
                },
                PaletteItem {
                    id: "mode:settings".to_owned(),
                    label: "Search settings".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::EnterMode(PaletteMode::Settings),
                },
                PaletteItem {
                    id: "mode:workspaces".to_owned(),
                    label: "New chat in…".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::EnterMode(PaletteMode::Workspaces),
                },
            ];
            let surface = CommandSurface::v0_2();
            for def in COMMANDS {
                if !def.show_in_palette || !surface.has(def.id) {
                    continue;
                }
                if matches!(def.id, CommandId::CommandPaletteToggle | CommandId::ModelChange | CommandId::ChatNewIn) {
                    continue;
                }
                let enabled = s.kernel.commands.can_run(def.id, s);
                items.push(PaletteItem {
                    id: format!("cmd:{}", def.id.as_str()),
                    label: def.title.to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: !enabled,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::RunCommand(def.id),
                });
            }
            if query.trim().is_empty()
                && let Some(recent) = &state.recent_root_command
                && let Some(pos) = items.iter().position(|item| item.id == *recent && !item.disabled)
            {
                let item = items.remove(pos);
                items.insert(0, item);
            }
            let filtered: Vec<PaletteItem> =
                items.into_iter().filter(|item| matches_terms(query, &[item.label.as_str()])).collect();
            (filtered, None)
        }
        PaletteMode::Chats => {
            let mut items = Vec::new();
            if matches_terms(query, &["New chat"]) {
                items.push(PaletteItem {
                    id: "chat-action:new".to_owned(),
                    label: "New chat".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::NewChat,
                });
            }
            if s.sidebar.load == aiden_shell::host::LoadState::Loading {
                items.push(PaletteItem {
                    id: "loading-chats".to_owned(),
                    label: "Loading chats…".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: true,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::Noop,
                });
                return (items, None);
            }
            if s.sidebar.load == aiden_shell::host::LoadState::Error {
                items.push(PaletteItem {
                    id: "retry-chats".to_owned(),
                    label: "Chats could not be loaded".to_owned(),
                    secondary: Some("Retry".to_owned()),
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: true,
                    action: PaletteAction::RetryChats,
                });
                return (items, None);
            }
            let mut saved: Vec<_> = s.sidebar.chats.iter().filter(|c| !c.draft).collect();
            saved.sort_by(|a, b| b.last_activity_at.total_cmp(&a.last_activity_at));
            for chat in saved {
                // Chats match on title ONLY (never id or timestamp).
                if matches_terms(query, &[chat.title.as_str()]) {
                    let ts = format_timestamp(chat.last_activity_at);
                    items.push(PaletteItem {
                        id: format!("chat:{}", chat.id),
                        label: chat.title.clone(),
                        secondary: (!ts.is_empty()).then_some(ts),
                        icon_tag: None,
                        disabled: false,
                        current: s.open_chat_id() == Some(chat.id.as_str()),
                        force_mount: false,
                        action: PaletteAction::OpenChat(chat.id.clone()),
                    });
                }
            }
            (items, None)
        }
        PaletteMode::Models => {
            if !s.providers.loaded && s.providers.load_error.is_none() {
                return (
                    vec![PaletteItem {
                        id: "loading-models".to_owned(),
                        label: "Loading models…".to_owned(),
                        secondary: None,
                        icon_tag: None,
                        disabled: true,
                        current: false,
                        force_mount: false,
                        action: PaletteAction::Noop,
                    }],
                    None,
                );
            }
            if s.providers.load_error.is_some() {
                let items = vec![PaletteItem {
                    id: "retry-models".to_owned(),
                    label: "Models could not be loaded".to_owned(),
                    secondary: Some("Retry".to_owned()),
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: true,
                    action: PaletteAction::RetryModels,
                }];
                return (items, None);
            }
            // `useSettings` gates the model list: hidden models are part of settings, so no row
            // shows (and none can be picked) until settings resolve.
            if s.settings.is_none() {
                return (Vec::new(), None);
            }
            let mut items = Vec::new();
            let hidden = s
                .settings
                .as_ref()
                .and_then(|st| st.extra.get("hiddenModelsByProvider"))
                .and_then(aiden_json::Value::as_object);
            for provider in &s.providers.list {
                let has_artwork = provider.artwork.is_some();
                if provider.needs_key && !provider.has_key {
                    let label = format!("{} models", provider.label);
                    if matches_terms(query, &[label.as_str(), provider.label.as_str()]) {
                        items.push(PaletteItem {
                            id: format!("provider-setup:{}", provider.id),
                            label,
                            secondary: Some("Configure in Settings → Providers".to_owned()),
                            icon_tag: Some(provider_icon_tag(&provider.id, has_artwork)),
                            disabled: false,
                            current: false,
                            force_mount: false,
                            action: PaletteAction::OpenProvidersSettings,
                        });
                    }
                    continue;
                }
                let hidden_for_provider =
                    hidden.and_then(|map| map.get(&provider.id)).and_then(aiden_json::Value::as_array);
                for model_id in &provider.models {
                    if hidden_for_provider
                        .is_some_and(|list| list.iter().any(|h| h.as_str() == Some(model_id.as_str())))
                    {
                        continue;
                    }
                    let display = format_model_display_name(model_id);
                    // Search by display name, model id, and provider label (never provider id).
                    if matches_terms(query, &[display.as_str(), model_id.as_str(), provider.label.as_str()]) {
                        let current = s.providers.selection.provider_id == provider.id
                            && s.providers.selection.model == *model_id;
                        items.push(PaletteItem {
                            id: format!("model:{}::{}", provider.id, model_id),
                            label: display,
                            secondary: Some(provider.label.clone()),
                            icon_tag: Some(model_icon_tag(&provider.id, model_id, has_artwork)),
                            disabled: false,
                            current,
                            force_mount: false,
                            action: PaletteAction::SelectModel {
                                provider_id: provider.id.clone(),
                                model: model_id.clone(),
                            },
                        });
                    }
                }
            }
            (items, None)
        }
        PaletteMode::Providers => {
            let mut items = Vec::new();
            let busy = s.palette_faults.refreshing_providers;
            if matches_terms(query, &["Refresh provider catalogs", "Update catalogs", "model update"]) {
                items.push(PaletteItem {
                    id: "provider-action:refresh".to_owned(),
                    label: if busy {
                        "Refreshing providers…".to_owned()
                    } else {
                        "Refresh provider catalogs".to_owned()
                    },
                    secondary: None,
                    icon_tag: None,
                    disabled: busy,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::RefreshProviders,
                });
            }
            if !s.providers.loaded && s.providers.load_error.is_none() {
                items.push(PaletteItem {
                    id: "loading-providers".to_owned(),
                    label: "Loading providers…".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: true,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::Noop,
                });
            }
            if s.providers.load_error.is_some() {
                items.push(PaletteItem {
                    id: "retry-providers".to_owned(),
                    label: "Providers could not be loaded".to_owned(),
                    secondary: Some("Retry".to_owned()),
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: true,
                    action: PaletteAction::RetryProviders,
                });
                return (items, None);
            }
            for provider in &s.providers.list {
                if matches_terms(query, &[provider.label.as_str()]) {
                    items.push(PaletteItem {
                        id: format!("provider:{}", provider.id),
                        label: provider.label.clone(),
                        secondary: Some(if provider.needs_key && !provider.has_key {
                            "Not configured".to_owned()
                        } else {
                            format!("{} models", provider.models.len())
                        }),
                        icon_tag: Some(provider_icon_tag(&provider.id, provider.artwork.is_some())),
                        disabled: false,
                        current: false,
                        force_mount: false,
                        action: PaletteAction::OpenProvidersSettings,
                    });
                }
            }
            (items, None)
        }
        PaletteMode::Settings => {
            let sections = [
                ("general", "General"),
                ("providers", "Providers"),
                ("approvals", "Approvals"),
                ("appearance", "Appearance"),
                ("shortcuts", "Keyboard Shortcuts"),
                ("memory", "Memory"),
                ("about", "About"),
            ];
            let items = sections
                .into_iter()
                .filter(|(_, label)| matches_terms(query, &[label]))
                .map(|(id, label)| PaletteItem {
                    id: format!("settings:{id}"),
                    label: label.to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::OpenSettingsSection(id.to_owned()),
                })
                .collect();
            (items, None)
        }
        PaletteMode::Workspaces => {
            if looks_like_path(query) {
                let rel = crate::workspaces::effective_composer_workspace_id(s);
                let inspection = crate::workspace_intake::inspect_path(s, query, rel.as_deref());
                return match inspection {
                    aiden_feature_composer::WorkspacePathInspection::Folder { path, .. }
                    | aiden_feature_composer::WorkspacePathInspection::ExistingWorkspace { path, .. } => (
                        vec![PaletteItem {
                            id: format!("ws-path:{path}"),
                            label: format!("Open {path}"),
                            secondary: None,
                            icon_tag: None,
                            disabled: false,
                            current: false,
                            force_mount: false,
                            action: PaletteAction::OpenWorkspacePath { query: query.to_owned(), create: false },
                        }],
                        None,
                    ),
                    aiden_feature_composer::WorkspacePathInspection::Creatable { path } => (
                        vec![PaletteItem {
                            id: format!("ws-create:{path}"),
                            label: format!("Create folder {path}"),
                            secondary: None,
                            icon_tag: None,
                            disabled: false,
                            current: false,
                            force_mount: false,
                            action: PaletteAction::OpenWorkspacePath { query: query.to_owned(), create: true },
                        }],
                        None,
                    ),
                    aiden_feature_composer::WorkspacePathInspection::Invalid { reason, .. } => {
                        (Vec::new(), Some(reason))
                    }
                };
            }
            let active_ws = crate::workspaces::effective_composer_workspace_id(s);
            let mut items = Vec::new();
            // Folder/named workspaces first.
            for ws in s.workspaces.iter().filter(|w| !w.no_workspace) {
                if matches_terms(query, &[ws.name.as_str(), ws.folder_path.as_deref().unwrap_or("")]) {
                    let is_current = active_ws.as_deref() == Some(ws.id.as_str());
                    items.push(PaletteItem {
                        id: format!("ws:{}", ws.id),
                        label: ws.name.clone(),
                        secondary: is_current.then(|| "current".to_owned()),
                        icon_tag: None,
                        disabled: false,
                        current: is_current,
                        force_mount: false,
                        action: PaletteAction::SelectWorkspace(ws.id.clone()),
                    });
                }
            }
            // No workspace row.
            if let Some(no_ws) = crate::workspaces::no_workspace_home(&s.workspaces)
                && matches_terms(query, &["No workspace"])
            {
                let is_current =
                    active_ws.as_deref().is_some_and(|id| s.workspaces.iter().any(|w| w.id == id && w.no_workspace));
                items.push(PaletteItem {
                    id: format!("ws:{}", no_ws.id),
                    label: "No workspace".to_owned(),
                    secondary: is_current.then(|| "current".to_owned()),
                    icon_tag: None,
                    disabled: false,
                    current: is_current,
                    force_mount: false,
                    action: PaletteAction::SelectWorkspace(no_ws.id.clone()),
                });
            }
            if matches_terms(query, &["Open folder…", "Open folder"]) {
                items.push(PaletteItem {
                    id: "ws-action:open-folder".to_owned(),
                    label: "Open folder…".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::OpenFolderDialog,
                });
            }
            if matches_terms(query, &["Clone repository…", "Clone repository"]) {
                items.push(PaletteItem {
                    id: "ws-action:clone".to_owned(),
                    label: "Clone repository…".to_owned(),
                    secondary: None,
                    icon_tag: None,
                    disabled: false,
                    current: false,
                    force_mount: false,
                    action: PaletteAction::OpenClonePicker,
                });
            }
            (items, None)
        }
    }
}

/// Resolves the active selected item id (`reconcilePaletteResult` in `command-palette-results.ts`):
/// prefers enabled ordinary (non-`force_mount`) items over `force_mount` retry fallbacks, preserving
/// `current` if it is still among the candidate set.
pub fn resolved_selected_id(items: &[PaletteItem], current: Option<&str>) -> Option<String> {
    let ordinary: Vec<&PaletteItem> = items.iter().filter(|item| !item.disabled && !item.force_mount).collect();
    let candidates: Vec<&PaletteItem> = if !ordinary.is_empty() {
        ordinary
    } else {
        items.iter().filter(|item| !item.disabled && item.force_mount).collect()
    };
    if let Some(id) = current
        && candidates.iter().any(|item| item.id == id)
    {
        return Some(id.to_owned());
    }
    candidates.first().map(|item| item.id.clone())
}

/// Opens the command palette in `mode`, discarding any stale query or root selection.
pub fn open(s: &mut App, mode: PaletteMode, tx: &mut Tx) {
    let recent = s.command_palette.as_ref().and_then(|p| p.recent_root_command.clone());
    let opener = tx.focused().map(str::to_owned);
    let mut dialog_state = DialogState::new();
    dialog_state.open(&mut s.shell.layers, opener.as_deref());
    s.command_palette = Some(PaletteState {
        mode,
        query: rune::TextEdit::default(),
        query_focused: true,
        selected_id: None,
        recent_root_command: recent,
        dialog_state,
    });
    tx.focus(PALETTE_INPUT_KEY, true);
}

/// Closes the command palette and restores focus.
pub fn close(s: &mut App, tx: &mut Tx) {
    if let Some(p) = s.command_palette.take() {
        let mut dialog_state = p.dialog_state;
        dialog_state.close(&mut s.shell.layers);
        let target = dialog_state.opener.unwrap_or_else(|| aiden_feature_composer::COMPOSER_INPUT_KEY.to_owned());
        tx.focus(target, false);
    }
}

/// Activates `item` inside the command palette.
pub fn activate(s: &mut App, item: &PaletteItem, tx: &mut Tx) {
    if item.disabled {
        return;
    }
    if let Some(p) = &mut s.command_palette
        && p.mode == PaletteMode::Root
    {
        p.recent_root_command = Some(item.id.clone());
    }
    match &item.action {
        PaletteAction::EnterMode(mode) => {
            if let Some(p) = &mut s.command_palette {
                p.mode = *mode;
                p.query = rune::TextEdit::default();
                p.selected_id = None;
                p.query_focused = true;
            }
            tx.focus(PALETTE_INPUT_KEY, true);
        }
        PaletteAction::RunCommand(cmd) => {
            let cmd = *cmd;
            close(s, tx);
            let kernel = s.kernel.clone();
            kernel.commands.dispatch(cmd, s, tx);
        }
        PaletteAction::NewChat => {
            close(s, tx);
            s.new_chat(None);
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
        }
        PaletteAction::OpenChat(chat_id) => {
            let chat_id = chat_id.clone();
            close(s, tx);
            aiden_shell::host::SidebarHost::open_chat(s, &chat_id, tx);
        }
        PaletteAction::SelectModel { provider_id, model } => {
            let provider_id = provider_id.clone();
            let model = model.clone();
            close(s, tx);
            s.providers.selection.provider_id = provider_id;
            s.providers.selection.model = model;
            s.save_selection();
            s.sync();
        }
        PaletteAction::OpenProvidersSettings => {
            close(s, tx);
            s.navigate(Route::Settings { section: Some("providers".to_owned()) });
        }
        PaletteAction::RefreshProviders => {
            // `if (busy) return;` then `setBusy(true)` until the refresh settles.
            if s.palette_faults.refreshing_providers {
                return;
            }
            s.palette_faults.refreshing_providers = true;
            s.palette_faults.providers_refresh_calls += 1;
            if !s.palette_faults.hold_refresh_providers {
                finish_provider_refresh(s);
            }
        }
        PaletteAction::OpenSettingsSection(section) => {
            let section = section.clone();
            close(s, tx);
            s.navigate(Route::Settings { section: Some(section) });
        }
        PaletteAction::SelectWorkspace(ws_id) => {
            let ws_id = ws_id.clone();
            close(s, tx);
            s.new_chat(Some(&ws_id));
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
        }
        PaletteAction::OpenWorkspacePath { query, create } => {
            let query = query.clone();
            let create = *create;
            let rel = crate::workspaces::effective_composer_workspace_id(s);
            match crate::workspace_intake::open_workspace_path(s, &query, create, rel.as_deref()) {
                Ok(ws) => {
                    close(s, tx);
                    s.new_chat(Some(&ws.id));
                    tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
                }
                Err(err) => {
                    aiden_kernel::AppFeedback::toast_error(s, &err, None);
                }
            }
        }
        PaletteAction::OpenFolderDialog => {
            close(s, tx);
            aiden_shell::sidebar::open_folder_as_workspace::<App>(tx);
        }
        PaletteAction::OpenClonePicker => {
            close(s, tx);
            aiden_feature_composer::open_picker_in_mode(s, aiden_feature_composer::PickerMode::Clone, tx);
        }
        // `RetryRow onSelect`: refetch the failed query; the rows follow its new state.
        PaletteAction::RetryChats => {
            s.reload_chats();
            s.sync();
        }
        PaletteAction::RetryModels | PaletteAction::RetryProviders => {
            s.reload_providers();
            s.sync();
        }
        PaletteAction::Noop => {}
    }
}

/// Handles keyboard navigation inside the command palette.
pub fn handle_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(state) = s.command_palette.clone() else {
        return false;
    };
    let (items, _) = items_for(s, &state);
    let current = resolved_selected_id(&items, state.selected_id.as_deref());
    match ev.key {
        Key::Escape => {
            if state.mode != PaletteMode::Root {
                back_to_root(s, tx);
            } else {
                close(s, tx);
            }
            true
        }
        Key::Down | Key::Up => {
            let enabled: Vec<&PaletteItem> = items.iter().filter(|item| !item.disabled).collect();
            if enabled.is_empty() {
                if let Some(p) = &mut s.command_palette {
                    p.selected_id = None;
                }
                return true;
            }
            let pos = current.as_deref().and_then(|id| enabled.iter().position(|item| item.id == id)).unwrap_or(0);
            let next =
                if ev.key == Key::Down { (pos + 1) % enabled.len() } else { (pos + enabled.len() - 1) % enabled.len() };
            if let Some(p) = &mut s.command_palette {
                p.selected_id = Some(enabled[next].id.clone());
            }
            true
        }
        Key::Enter => {
            if let Some(sel_id) = current
                && let Some(item) = items.iter().find(|item| item.id == sel_id && !item.disabled)
            {
                activate(s, item, tx);
            }
            true
        }
        _ => false,
    }
}

/// `MODE_LABELS`.
fn mode_label(mode: PaletteMode) -> &'static str {
    match mode {
        PaletteMode::Root => "Commands",
        PaletteMode::Chats => "Chats",
        PaletteMode::Models => "Models",
        PaletteMode::Providers => "Providers",
        PaletteMode::Settings => "Settings",
        PaletteMode::Workspaces => "New chat in",
    }
}

/// `ProviderIcon` at 16 (`size-4 text-secondary`): the logo the slug names, a custom
/// connection's own picture (`data-provider-icon="custom"`), else the label's initial.
fn item_icon(item: &PaletteItem, p: &aiden_ui::Pal) -> Option<El> {
    let tag = item.icon_tag.as_deref()?;
    let mark = if tag == "custom" { None } else { aiden_ui::components::marks::provider_icon(tag, 16.0, p) };
    let mark = mark.unwrap_or_else(|| {
        let initial: String = item.label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        el().size(16.0, 16.0)
            .radius(16.0 * 0.28)
            .fill(p.control)
            .items_center()
            .justify_center()
            .child(text(initial).font(rune::TextStyle::new(16.0 * 0.62, 600.0)).color(p.text2))
    });
    Some(
        row()
            .key(format!("palette-icon-{}-{tag}", item.id))
            .size(16.0, 16.0)
            .items_center()
            .justify_center()
            .a11y_hidden()
            .child(mark),
    )
}

/// Renders the Command+K palette (`AppCommandPalette`) when open: a `min(92vw, 640)` popover
/// at 16 % of the window height with the modal shadow, a 40 pt mode header, the 44 pt search,
/// and a 320 pt list (`p 8`) of 44 pt rows whose selection fills with `control`.
pub fn view(s: &App) -> Option<El> {
    use aiden_theme::generated::RADII;
    use aiden_ui::components::overlay::{DialogLayer, PopupMotion, popup_motion};
    let state = s.command_palette.as_ref()?;
    let (p, t, m) = kit(s);
    let viewport = s.viewport();
    let (items, status_message) = items_for(s, state);
    let selected_id = resolved_selected_id(&items, state.selected_id.as_deref());
    let option_key = |id: &str| format!("palette-opt-{id}");

    let mut header = row().h(40.0).px(12.0).items_center();
    header = if state.mode == PaletteMode::Root {
        header.child(
            row()
                .mr(8.0)
                .size(24.0, 24.0)
                .radius(RADII.menu)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(rune::icon(&aiden_icons::lucide::KEYBOARD, 14.0).color(p.text2)),
        )
    } else {
        header.child(
            aiden_ui::components::button::Button::new("command-palette-back", "")
                .aria_label("Back to commands")
                .icon(&aiden_icons::lucide::ARROW_LEFT)
                .icon_only()
                .variant(aiden_ui::components::button::Variant::Transparent)
                .size(aiden_ui::components::button::Size::Small)
                .tint(p.text2)
                .on_press(|app: &mut App, tx: &mut Tx| back_to_root(app, tx))
                .build(&p, &t),
        )
    };
    let workspace_label =
        if crate::workspaces::effective_composer_workspace_id(s).is_some() { "Active workspace" } else { "Aiden" };
    header = header
        .child(text(mode_label(state.mode)).font(t.small_strong).color(p.text2))
        .child(text("/").font(t.regular).color(p.text3).mx(8.0))
        .child(text(workspace_label).font(t.small).color(p.text3).truncate())
        .child(row().grow(1.0))
        .child(aiden_ui::components::text::kbd("Esc", &p, &t));

    let mut input = text_input(&state.query, t.regular)
        .key(PALETTE_INPUT_KEY)
        .role("combobox")
        .label(state.mode.combobox_label())
        .single_line()
        .placeholder(state.mode.placeholder(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(|app: &mut App| &mut app.command_palette.get_or_insert_with(PaletteState::default).query)
        .on_input_change(|app: &mut App, _tx: &mut Tx| {
            // cmdk moves the selection to the top match when the search changes.
            if let Some(pal) = &mut app.command_palette {
                pal.selected_id = None;
            }
        })
        .on_focus_change(|app: &mut App, on: bool, _tx: &mut Tx| {
            if let Some(pal) = &mut app.command_palette {
                pal.query_focused = on;
            }
        })
        // cmdk listens on the input: arrows, Enter and Escape act on the list.
        .on_input_key(|app: &mut App, ev: &KeyEvent, tx: &mut Tx| handle_key(app, ev, tx));
    if let Some(id) = &selected_id {
        input = input.active_descendant(option_key(id));
    }
    let search = row()
        .h(44.0)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .child(rune::icon(&aiden_icons::lucide::SEARCH, 16.0).color(p.text3))
        .child(input);

    let mut list = col()
        .key("command-palette-list")
        .role("listbox")
        .w_full()
        .h(320.0_f32.min(viewport.1 - 192.0).max(0.0))
        .padding(8.0)
        .scroll(rune::ScrollSpec::default());
    if items.is_empty() && status_message.is_none() {
        let what = if state.mode == PaletteMode::Workspaces { "workspaces" } else { mode_label(state.mode) };
        list = list.child(
            col()
                .w_full()
                .items_center()
                .px(12.0)
                .py(24.0)
                .child(rune::icon(&aiden_icons::lucide::SEARCH, 20.0).color(p.text3).mb(8.0))
                .child(
                    text(format!("No {} match “{}”.", what.to_lowercase(), aiden_shared::js::trim(&state.query.text)))
                        .font(t.small)
                        .color(p.text3),
                ),
        );
    }
    if let Some(msg) = status_message {
        list = list.child(text(msg).role("status").font(t.small).color(p.text2).px(12.0).py(12.0).wrap());
    }
    for item in &items {
        let is_selected = selected_id.as_deref() == Some(item.id.as_str());
        let id = item.id.clone();
        let mut r = row()
            .key(option_key(&item.id))
            .role("option")
            .label(match &item.secondary {
                Some(sec) => format!("{} {}", item.label, sec),
                None => item.label.clone(),
            })
            .focus_selected(is_selected)
            .w_full()
            .min_h(44.0)
            .items_center()
            .gap(8.0)
            .px(12.0)
            .radius(RADII.menu)
            .fill(if is_selected { p.control } else { aiden_ui::pal::CLEAR });
        if item.disabled {
            r = r.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
        } else {
            let hover_id = id.clone();
            r = r.on_press_tx(move |app: &mut App, tx: &mut Tx| activate_id(app, &id, tx)).on_hover(
                move |app: &mut App| {
                    if let Some(pal) = &mut app.command_palette {
                        pal.selected_id = Some(hover_id.clone());
                    }
                },
            );
        }
        if item.current {
            r = r.current(rune::Current::True);
        }
        if let Some(icon) = item_icon(item, &p) {
            r = r.child(icon);
        }
        r = r.child(text(item.label.clone()).font(t.regular).color(p.text).grow(1.0).min_w(0.0).truncate());
        if let Some(sec) = &item.secondary {
            r = r.child(text(sec.clone()).font(t.small).color(p.text3).min_w(0.0).truncate());
        }
        if item.current {
            r = r.child(rune::icon(&aiden_icons::lucide::CHECK, 16.0).color(p.accent_text));
        }
        list = list.child(r);
    }

    let mut content = col()
        .key(PALETTE_CONTENT_KEY)
        .role("dialog")
        .label(mode_label(state.mode))
        .w((viewport.0 * 0.92).min(640.0))
        .min_h(420.0)
        .clip_rounded(RADII.dialog)
        .radius(RADII.dialog)
        .fill(p.popover)
        .modal_tx(true, |app: &mut App, tx: &mut Tx| close(app, tx))
        .child(header)
        .child(search)
        .child(list);
    for shadow in DialogLayer::Modal.elevation(&p) {
        content = content.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    if state.mode == PaletteMode::Workspaces {
        content = content.child(text("⌥↵ in a new worktree").font(t.mini).color(p.text3).px(20.0).pt(4.0).pb(12.0));
    }
    Some(
        popup_motion(
            el().key("command-palette-overlay")
                .absolute(0.0, 0.0)
                .size(viewport.0, viewport.1)
                .fill(aiden_ui::pal::CLEAR)
                .items_center()
                .pt(viewport.1 * 0.16),
            PopupMotion::Dialog,
            &m,
        )
        .child(content),
    )
}

/// Escape and the back button step a mode back to the command list, reselecting the command
/// that opened it.
fn back_to_root(s: &mut App, tx: &mut Tx) {
    if let Some(p) = &mut s.command_palette {
        p.mode = PaletteMode::Root;
        p.query = rune::TextEdit::default();
        p.selected_id = p.recent_root_command.clone();
        p.query_focused = true;
    }
    tx.focus(PALETTE_INPUT_KEY, true);
}

fn activate_id(s: &mut App, id: &str, tx: &mut Tx) {
    let Some(state) = s.command_palette.clone() else { return };
    let (items, _) = items_for(s, &state);
    if let Some(item) = items.into_iter().find(|item| item.id == id) {
        activate(s, &item, tx);
    }
}
