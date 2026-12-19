//! Command palette (`⌘K`, `renderer/components/command-palette.tsx`):
//! Root commands, Search chats, Change model, Manage providers, Search settings, and
//! New chat in… (Workspaces) with stable-id selection preservation, keyboard navigation,
//! Escape back-navigation, and typed-path workspace intake.

use std::collections::HashMap;

use aiden_icons::{Icon, lucide};
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_keymap::{COMMANDS, CommandId, CommandSurface};
use aiden_shared::text_match::{MatchRange, byte_range};
use aiden_shell_core::command_palette_recent::{
    COMMAND_PALETTE_RECENT_KEY, normalize_recent_commands, record_recent_command,
};
use aiden_shell_core::command_palette_results::{PaletteResult, rank_palette_results, reconcile_palette_result};
use aiden_shell_core::route::Route;
use aiden_theme::AppearanceMode;
use aiden_ui::components::overlay::DialogState;
use rune::{El, Key, KeyEvent, LiveRegion, TextHighlight, Tx, col, el, row, text, text_input};

use crate::app::App;
use crate::hosts::kit;

pub const PALETTE_CONTENT_KEY: &str = "command-palette-content";
pub const PALETTE_INPUT_KEY: &str = "command-palette-input";
pub const PALETTE_LIVE_KEY: &str = "command-palette-live";
/// `CHAT_RESULTS_PAGE`: chat rows the palette renders before a Show more row.
pub const CHAT_PAGE_SIZE: usize = 50;
/// The Show more row's stable id.
pub const SHOW_MORE_CHATS_ID: &str = "chats:show-more";
/// `useDebouncedAnnouncement(…, 500)`: the result count settles this long after it last changed.
const ANNOUNCE_DEBOUNCE_MS: i64 = 500;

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
#[derive(Debug, Clone)]
pub struct PaletteState {
    pub mode: PaletteMode,
    pub query: rune::TextEdit,
    pub query_focused: bool,
    /// Stable id of the currently selected option (preserved across live updates).
    pub selected_id: Option<String>,
    /// Last activated root command id, reselected when stepping back to Root.
    pub recent_root_command: Option<String>,
    /// Recent commands in MRU order (`command-palette-recent.ts`), read from
    /// `aiden.command-palette.recent.v1` when the palette opens; root commands sort by it.
    pub recent_commands: Vec<CommandId>,
    /// `useListLimit`: chat rows shown before the "Show N more" row; grows a page per press.
    pub chats_page_limit: usize,
    /// The polite live region's text (`useDebouncedAnnouncement`).
    pub announcement: String,
    /// The count message the region will settle on, and when.
    pub announce_target: String,
    pub announce_due_ms: Option<i64>,
    pub dialog_state: DialogState,
}

impl Default for PaletteState {
    fn default() -> Self {
        Self {
            mode: PaletteMode::default(),
            query: rune::TextEdit::default(),
            query_focused: false,
            selected_id: None,
            recent_root_command: None,
            recent_commands: Vec::new(),
            chats_page_limit: CHAT_PAGE_SIZE,
            announcement: String::new(),
            announce_target: String::new(),
            announce_due_ms: None,
            dialog_state: DialogState::default(),
        }
    }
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
    ShowMoreChats { first_revealed_id: String },
    SetAppearance(AppearanceMode),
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
    /// The row's leading 16 pt glyph (`size-4 text-secondary`).
    pub glyph: Option<&'static Icon>,
    /// The command's key, shown as a chip at the row's end (`Shortcut`).
    pub shortcut: Option<String>,
    /// The row opens another palette mode (`ChevronRight`).
    pub chevron: bool,
}

impl PaletteItem {
    fn new(id: impl Into<String>, label: impl Into<String>, action: PaletteAction) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            secondary: None,
            icon_tag: None,
            disabled: false,
            current: false,
            force_mount: false,
            action,
            glyph: None,
            shortcut: None,
            chevron: false,
        }
    }
}

fn looks_like_path(q: &str) -> bool {
    let t = q.trim();
    t.starts_with('/') || t.starts_with('~') || t == "." || t == ".." || t.starts_with("./") || t.starts_with("../")
}

/// Full palette listing including match highlight ranges, custom aria labels, and total match count
/// (including rows hidden behind "Show N more").
#[derive(Debug, Clone)]
pub struct PaletteListing {
    pub items: Vec<PaletteItem>,
    pub status_message: Option<String>,
    pub total_count: usize,
    pub ranges: HashMap<String, Vec<MatchRange>>,
    pub aria_labels: HashMap<String, String>,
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
    let listing = items_listing(s, state);
    (listing.items, listing.status_message)
}

/// Computes the full palette listing with highlight ranges, pagination, and total match count.
pub fn items_listing(s: &App, state: &PaletteState) -> PaletteListing {
    let mut ranges: HashMap<String, Vec<MatchRange>> = HashMap::new();
    let mut aria_labels: HashMap<String, String> = HashMap::new();
    let (items, status_message, total_count) = items_for_inner(s, state, &mut ranges, &mut aria_labels);
    PaletteListing { items, status_message, total_count, ranges, aria_labels }
}

/// A row plus what else it answers to (`paletteResult(identity, title, keywords)`).
struct Candidate {
    item: PaletteItem,
    keywords: Vec<String>,
}

impl Candidate {
    fn new(item: PaletteItem, keywords: &[&str]) -> Self {
        Self { item, keywords: keywords.iter().map(|k| (*k).to_owned()).collect() }
    }
}

/// `rankPaletteResults`: the matching rows best first (ties in input order), recording each
/// row's matched title ranges for its highlight.
fn rank(rows: Vec<Candidate>, query: &str, ranges: &mut HashMap<String, Vec<MatchRange>>) -> Vec<PaletteItem> {
    let results: Vec<(PaletteResult, PaletteItem)> = rows
        .into_iter()
        .map(|c| {
            let result = PaletteResult::new(c.item.id.clone(), c.item.label.clone(), c.keywords)
                .disabled(c.item.disabled)
                .force_mount(c.item.force_mount);
            (result, c.item)
        })
        .collect();
    rank_palette_results(&results, query, |(r, _)| r)
        .into_iter()
        .map(|entry| {
            if !entry.ranges.is_empty() {
                ranges.insert(entry.item.1.id.clone(), entry.ranges);
            }
            entry.item.1
        })
        .collect()
}

/// The palette mode a root command opens instead of running (`runCommand`'s mode switches).
fn mode_for_command(id: CommandId) -> Option<PaletteMode> {
    match id {
        CommandId::ChatSearch => Some(PaletteMode::Chats),
        CommandId::ChatNewIn => Some(PaletteMode::Workspaces),
        CommandId::ModelChange => Some(PaletteMode::Models),
        CommandId::ProviderManage => Some(PaletteMode::Providers),
        CommandId::SettingsSearch => Some(PaletteMode::Settings),
        _ => None,
    }
}

/// The command a mode stands for in the recent list (`rememberCommand`).
fn command_for_mode(mode: PaletteMode) -> Option<CommandId> {
    match mode {
        PaletteMode::Root => None,
        PaletteMode::Chats => Some(CommandId::ChatSearch),
        PaletteMode::Workspaces => Some(CommandId::ChatNewIn),
        PaletteMode::Models => Some(CommandId::ModelChange),
        PaletteMode::Providers => Some(CommandId::ProviderManage),
        PaletteMode::Settings => Some(CommandId::SettingsSearch),
    }
}

fn mode_row_id(mode: PaletteMode) -> &'static str {
    match mode {
        PaletteMode::Root => "mode:root",
        PaletteMode::Chats => "mode:chats",
        PaletteMode::Models => "mode:models",
        PaletteMode::Providers => "mode:providers",
        PaletteMode::Settings => "mode:settings",
        PaletteMode::Workspaces => "mode:workspaces",
    }
}

/// `CATEGORY_ICON`.
fn category_glyph(category: aiden_keymap::CommandCategory) -> &'static Icon {
    use aiden_keymap::CommandCategory as C;
    match category {
        C::Aiden => &lucide::BOT,
        C::Chat => &lucide::MESSAGE_SQUARE,
        C::Navigate => &lucide::SEARCH,
        C::Tools => &lucide::WRENCH,
        C::Settings => &lucide::SETTINGS,
    }
}

/// `appearanceResults`: Follow system / Use light / Use dark (`["theme"]`), disabled while busy.
fn appearance_rows(s: &App, busy: bool) -> Vec<Candidate> {
    let saved = s.appearance.mode;
    [
        (AppearanceMode::System, "system", "Follow system appearance", &lucide::PALETTE),
        (AppearanceMode::Light, "light", "Use light appearance", &lucide::SUN),
        (AppearanceMode::Dark, "dark", "Use dark appearance", &lucide::MOON),
    ]
    .into_iter()
    .map(|(mode, slug, title, glyph)| {
        let mut item = PaletteItem::new(format!("appearance:{slug}"), title, PaletteAction::SetAppearance(mode));
        item.disabled = busy;
        item.current = saved == mode;
        item.glyph = Some(glyph);
        Candidate::new(item, &["theme"])
    })
    .collect()
}

/// `showMoreLabel(hidden, page)`: what the next press reveals, what is left out, and both as the
/// row's accessible name (numbers grouped like `toLocaleString`).
fn show_more_label(hidden: usize, page: usize) -> (String, String, String) {
    let title = format!("Show {} more", group_thousands(hidden.min(page)));
    let detail = format!("{} not shown", group_thousands(hidden));
    let label = format!("{title}, {detail}");
    (title, detail, label)
}

fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `resultCountMessage`: "3 results" or "No results" for a filtered list; nothing for an empty query.
fn result_count_message(count: usize, query: &str) -> String {
    if query.trim().is_empty() {
        return String::new();
    }
    match count {
        0 => "No results".to_owned(),
        1 => "1 result".to_owned(),
        n => format!("{n} results"),
    }
}

fn items_for_inner(
    s: &App,
    state: &PaletteState,
    ranges: &mut HashMap<String, Vec<MatchRange>>,
    aria_labels: &mut HashMap<String, String>,
) -> (Vec<PaletteItem>, Option<String>, usize) {
    let query = state.query.text.as_str();
    // `busy`: a provider refresh or an appearance change is settling.
    let busy = s.palette_faults.refreshing_providers || aiden_feature_settings::appearance::mode_change_running(s);
    let mut hidden_chats = 0;
    let (items, status_message) = match state.mode {
        PaletteMode::Root => {
            // `paletteCommands(capabilities, canExecute)` in command order, recent ones first.
            let surface = CommandSurface::v0_2();
            let mut defs: Vec<_> = COMMANDS
                .iter()
                .filter(|def| {
                    def.show_in_palette
                        && (surface.has(def.id)
                            || (def.id == CommandId::ImagesOpen && s.create_images_enabled())
                            || (def.id == CommandId::DesignToggle && s.design_mode_enabled())
                            || (def.id == CommandId::DesignExpand && crate::design::layout::expanded(s).is_some())
                            || (def.id == CommandId::DesignCanvasFind
                                && s.design_live_enabled()
                                && s.is_open_chat_design_mode_on()))
                })
                .filter(|def| !def.palette_when_available.unwrap_or(false) || s.kernel.commands.can_run(def.id, s))
                .collect();
            defs.sort_by_key(|def| state.recent_commands.iter().position(|id| *id == def.id).unwrap_or(usize::MAX));
            let kp = KeyboardPlatform::from_host(s.env.platform);
            let mut rows: Vec<Candidate> = defs
                .into_iter()
                .map(|def| {
                    let mut item = match mode_for_command(def.id) {
                        // The palette itself answers these, so they are always available here.
                        Some(mode) => {
                            let mut item =
                                PaletteItem::new(mode_row_id(mode), def.title, PaletteAction::EnterMode(mode));
                            item.chevron = true;
                            item
                        }
                        None => {
                            let mut item = PaletteItem::new(
                                format!("cmd:{}", def.id.as_str()),
                                def.title,
                                PaletteAction::RunCommand(def.id),
                            );
                            item.disabled = !s.kernel.commands.can_run(def.id, s);
                            item.shortcut =
                                s.bindings().get(def.id).map(|key| pretty_accelerator_for_platform(Some(key), kp));
                            item
                        }
                    };
                    item.glyph = Some(category_glyph(def.category));
                    let mut keywords = vec![def.description];
                    keywords.extend(def.keywords.iter().copied());
                    Candidate::new(item, &keywords)
                })
                .collect();
            // Appearance rows also answer a typed search at the top level ("dark").
            if !query.trim().is_empty() {
                rows.extend(appearance_rows(s, busy));
            }
            (rank(rows, query, ranges), None)
        }
        PaletteMode::Chats => {
            let mut items = Vec::new();
            let mut new_chat = PaletteItem::new("chat-action:new", "New chat", PaletteAction::NewChat);
            new_chat.disabled = !s.kernel.commands.can_run(CommandId::ChatNew, s);
            new_chat.glyph = Some(&lucide::MESSAGE_SQUARE);
            if new_chat.disabled {
                new_chat.secondary = Some("Open a workspace first".to_owned());
            } else {
                let kp = KeyboardPlatform::from_host(s.env.platform);
                new_chat.shortcut =
                    s.bindings().get(CommandId::ChatNew).map(|key| pretty_accelerator_for_platform(Some(key), kp));
            }
            items.extend(rank(vec![Candidate::new(new_chat, &["conversation"])], query, ranges));
            match s.sidebar.load {
                aiden_shell::host::LoadState::Loading => {
                    let mut row = PaletteItem::new("loading-chats", "Loading chats…", PaletteAction::Noop);
                    row.disabled = true;
                    items.push(row);
                }
                aiden_shell::host::LoadState::Error => {
                    items.push(retry_row("retry-chats", "Chats could not be loaded", PaletteAction::RetryChats))
                }
                _ => {}
            }
            if s.sidebar.load != aiden_shell::host::LoadState::Loading {
                let mut saved: Vec<_> = s.sidebar.chats.iter().filter(|c| !c.draft).collect();
                saved.sort_by(|a, b| b.last_activity_at.total_cmp(&a.last_activity_at));
                // Chats match on their titles only: a date in the keywords would let "11" match
                // every chat from November.
                let rows: Vec<Candidate> = saved
                    .into_iter()
                    .map(|chat| {
                        let ts = format_timestamp(chat.last_activity_at);
                        let mut item = PaletteItem::new(
                            format!("chat:{}", chat.id),
                            chat.title.clone(),
                            PaletteAction::OpenChat(chat.id.clone()),
                        );
                        item.secondary = (!ts.is_empty()).then_some(ts);
                        item.current = s.open_chat_id() == Some(chat.id.as_str());
                        item.glyph = Some(&lucide::CLOCK_3);
                        Candidate::new(item, &[])
                    })
                    .collect();
                let matched = rank(rows, query, ranges);
                // `useListLimit(CHAT_RESULTS_PAGE)` + `limitRows`: one page, then Show more.
                let limit = state.chats_page_limit.max(1);
                hidden_chats = matched.len().saturating_sub(limit);
                let next = matched.get(limit).map(|item| item.id.clone());
                items.extend(matched.into_iter().take(limit));
                if let Some(next) = next {
                    let (title, detail, label) = show_more_label(hidden_chats, CHAT_PAGE_SIZE);
                    let mut row = PaletteItem::new(
                        SHOW_MORE_CHATS_ID,
                        title,
                        PaletteAction::ShowMoreChats { first_revealed_id: next },
                    );
                    row.secondary = Some(detail);
                    row.glyph = Some(&lucide::ELLIPSIS);
                    aria_labels.insert(SHOW_MORE_CHATS_ID.to_owned(), label);
                    items.push(row);
                }
            }
            (items, None)
        }
        PaletteMode::Models => {
            if !s.providers.loaded && s.providers.load_error.is_none() {
                let mut row = PaletteItem::new("loading-models", "Loading models…", PaletteAction::Noop);
                row.disabled = true;
                (vec![row], None)
            } else if s.providers.load_error.is_some() {
                (vec![retry_row("retry-models", "Models could not be loaded", PaletteAction::RetryModels)], None)
            } else if s.settings.is_none() {
                // `useSettings` gates the model list: hidden models are part of settings, so no
                // row shows (and none can be picked) until settings resolve.
                (Vec::new(), None)
            } else {
                let hidden = s
                    .settings
                    .as_ref()
                    .and_then(|st| st.extra.get("hiddenModelsByProvider"))
                    .and_then(aiden_json::Value::as_object);
                let mut models = Vec::new();
                let mut unavailable = Vec::new();
                for provider in &s.providers.list {
                    let has_artwork = provider.artwork.is_some();
                    if provider.needs_key && !provider.has_key {
                        let mut item = PaletteItem::new(
                            format!("provider-setup:{}", provider.id),
                            format!("{} models", provider.label),
                            PaletteAction::OpenProvidersSettings,
                        );
                        item.secondary = Some("Configure in Settings → Providers".to_owned());
                        item.icon_tag = Some(provider_icon_tag(&provider.id, has_artwork));
                        let mut keywords: Vec<&str> = provider.models.iter().map(String::as_str).collect();
                        keywords.push("unavailable setup provider");
                        unavailable.push(Candidate::new(item, &keywords));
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
                        let mut item = PaletteItem::new(
                            format!("model:{}::{}", provider.id, model_id),
                            format_model_display_name(model_id),
                            PaletteAction::SelectModel { provider_id: provider.id.clone(), model: model_id.clone() },
                        );
                        item.secondary = Some(provider.label.clone());
                        item.icon_tag = Some(model_icon_tag(&provider.id, model_id, has_artwork));
                        item.disabled = busy;
                        item.current = s.providers.selection.provider_id == provider.id
                            && s.providers.selection.model == *model_id;
                        // Search by name, model id and provider label (never the provider id).
                        models.push(Candidate::new(item, &[model_id.as_str(), provider.label.as_str()]));
                    }
                }
                models.extend(unavailable);
                (rank(models, query, ranges), None)
            }
        }
        PaletteMode::Providers => {
            let mut refresh = PaletteItem::new(
                "provider-action:refresh",
                if s.palette_faults.refreshing_providers {
                    "Refreshing providers…"
                } else {
                    "Refresh provider catalogs"
                },
                PaletteAction::RefreshProviders,
            );
            refresh.disabled = busy;
            refresh.glyph = Some(&lucide::REFRESH_CW);
            let mut items = rank(vec![Candidate::new(refresh, &["model update"])], query, ranges);
            if !s.providers.loaded && s.providers.load_error.is_none() {
                let mut row = PaletteItem::new("loading-providers", "Loading providers…", PaletteAction::Noop);
                row.disabled = true;
                items.push(row);
            }
            if s.providers.load_error.is_some() {
                items.push(retry_row(
                    "retry-providers",
                    "Providers could not be loaded",
                    PaletteAction::RetryProviders,
                ));
            } else {
                let rows = s
                    .providers
                    .list
                    .iter()
                    .map(|provider| {
                        let mut item = PaletteItem::new(
                            format!("provider:{}", provider.id),
                            provider.label.clone(),
                            PaletteAction::OpenProvidersSettings,
                        );
                        item.secondary = Some(if provider.needs_key && !provider.has_key {
                            "Not configured".to_owned()
                        } else {
                            format!("{} models", provider.models.len())
                        });
                        item.icon_tag = Some(provider_icon_tag(&provider.id, provider.artwork.is_some()));
                        Candidate::new(item, &[provider.id.as_str(), "manage connection models"])
                    })
                    .collect();
                items.extend(rank(rows, query, ranges));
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
            let mut rows = appearance_rows(s, busy);
            rows.extend(sections.into_iter().map(|(id, label)| {
                let mut item = PaletteItem::new(
                    format!("settings:{id}"),
                    label,
                    PaletteAction::OpenSettingsSection(id.to_owned()),
                );
                item.glyph = Some(&lucide::SETTINGS);
                Candidate::new(item, &[])
            }));
            (rank(rows, query, ranges), None)
        }
        PaletteMode::Workspaces => {
            if looks_like_path(query) {
                let rel = crate::workspaces::effective_composer_workspace_id(s);
                let inspection = crate::workspace_intake::inspect_path(s, query, rel.as_deref());
                let row = |id: String, label: String, create: bool| {
                    let mut item = PaletteItem::new(
                        id,
                        label,
                        PaletteAction::OpenWorkspacePath { query: query.to_owned(), create },
                    );
                    item.glyph = Some(if create { &lucide::FOLDER_PLUS } else { &lucide::FOLDER });
                    item
                };
                match inspection {
                    aiden_feature_composer::WorkspacePathInspection::Folder { path, .. }
                    | aiden_feature_composer::WorkspacePathInspection::ExistingWorkspace { path, .. } => {
                        (vec![row(format!("ws-path:{path}"), format!("Open {path}"), false)], None)
                    }
                    aiden_feature_composer::WorkspacePathInspection::Creatable { path } => {
                        (vec![row(format!("ws-create:{path}"), format!("Create folder {path}"), true)], None)
                    }
                    aiden_feature_composer::WorkspacePathInspection::Invalid { reason, .. } => {
                        (Vec::new(), Some(reason))
                    }
                }
            } else {
                let active_ws = crate::workspaces::effective_composer_workspace_id(s);
                let workspaces = s
                    .workspaces
                    .iter()
                    .filter(|w| !w.no_workspace)
                    .map(|ws| {
                        let is_current = active_ws.as_deref() == Some(ws.id.as_str());
                        let mut item = PaletteItem::new(
                            format!("ws:{}", ws.id),
                            ws.name.clone(),
                            PaletteAction::SelectWorkspace(ws.id.clone()),
                        );
                        item.secondary = is_current.then(|| "current".to_owned());
                        item.current = is_current;
                        item.glyph = Some(&lucide::FOLDER);
                        // The folder path matches without being highlighted.
                        Candidate::new(item, &[ws.name.as_str(), ws.folder_path.as_deref().unwrap_or("")])
                    })
                    .collect();
                let mut items = rank(workspaces, query, ranges);
                if let Some(no_ws) = crate::workspaces::no_workspace_home(&s.workspaces) {
                    let is_current = active_ws
                        .as_deref()
                        .is_some_and(|id| s.workspaces.iter().any(|w| w.id == id && w.no_workspace));
                    let mut item = PaletteItem::new(
                        format!("ws:{}", no_ws.id),
                        "No workspace",
                        PaletteAction::SelectWorkspace(no_ws.id.clone()),
                    );
                    item.secondary = is_current.then(|| "current".to_owned());
                    item.current = is_current;
                    item.glyph = Some(&lucide::MESSAGE_CIRCLE);
                    items.extend(rank(vec![Candidate::new(item, &["just chat global settings"])], query, ranges));
                }
                let mut open_folder =
                    PaletteItem::new("ws-action:open-folder", "Open folder…", PaletteAction::OpenFolderDialog);
                open_folder.glyph = Some(&lucide::FOLDER_PLUS);
                items.extend(rank(vec![Candidate::new(open_folder, &["add workspace directory"])], query, ranges));
                let mut clone =
                    PaletteItem::new("ws-action:clone", "Clone repository…", PaletteAction::OpenClonePicker);
                clone.glyph = Some(&lucide::FOLDER_DOWN);
                items.extend(rank(vec![Candidate::new(clone, &["git url github"])], query, ranges));
                (items, None)
            }
        }
    };
    // The count a screen reader hears: every ordinary row, and the Show more row stands for the
    // chats it leaves out.
    let count = items.iter().filter(|item| !item.force_mount).count() + hidden_chats.saturating_sub(1);
    (items, status_message, count)
}

fn retry_row(id: &str, label: &str, action: PaletteAction) -> PaletteItem {
    let mut row = PaletteItem::new(id, label, action);
    row.secondary = Some("Retry".to_owned());
    row.force_mount = true;
    row.glyph = Some(&lucide::REFRESH_CW);
    row
}

/// Resolves the active selected item id (`reconcilePaletteResult` in `command-palette-results.ts`):
/// prefers enabled ordinary (non-`force_mount`) items over `force_mount` retry fallbacks, preserving
/// `current` if it is still among the candidate set.
pub fn resolved_selected_id(items: &[PaletteItem], current: Option<&str>) -> Option<String> {
    let visible: Vec<PaletteResult> = items
        .iter()
        .map(|item| {
            PaletteResult::new(item.id.clone(), item.label.clone(), Vec::new())
                .disabled(item.disabled)
                .force_mount(item.force_mount)
        })
        .collect();
    let resolved = reconcile_palette_result(current.unwrap_or(""), &visible);
    (!resolved.is_empty()).then_some(resolved)
}

/// Opens the command palette in `mode`, discarding any stale query or root selection.
pub fn open(s: &mut App, mode: PaletteMode, tx: &mut Tx) {
    let recent = s.command_palette.as_ref().and_then(|p| p.recent_root_command.clone());
    let recent_commands = load_recent_commands(s);
    let opener = tx.focused().map(str::to_owned);
    let mut dialog_state = DialogState::new();
    dialog_state.open(&mut s.shell.layers, opener.as_deref());
    s.command_palette = Some(PaletteState {
        mode,
        query: rune::TextEdit::default(),
        query_focused: true,
        selected_id: None,
        recent_root_command: recent,
        recent_commands,
        ..PaletteState { dialog_state, ..PaletteState::default() }
    });
    tx.focus(PALETTE_INPUT_KEY, true);
}

/// The saved recent commands (`localStorage[COMMAND_PALETTE_RECENT_KEY]`, kept in
/// `rust-ui-state.json`); a missing or malformed value reads as none.
pub fn load_recent_commands(s: &App) -> Vec<CommandId> {
    crate::ui_state::load(s)
        .get(COMMAND_PALETTE_RECENT_KEY)
        .and_then(aiden_json::Value::as_str)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .map(|value| normalize_recent_commands(&value))
        .unwrap_or_default()
}

/// `rememberCommand`: moves `id` to the front of the recent list and saves it. Recents are
/// best-effort (`persistRecentCommands`): a failed write never blocks the command or toasts.
pub fn remember_command(s: &mut App, id: CommandId) {
    let current = s.command_palette.as_ref().map_or_else(|| load_recent_commands(s), |p| p.recent_commands.clone());
    let next = record_recent_command(&current, id);
    if let Some(p) = &mut s.command_palette {
        p.recent_commands = next.clone();
    }
    let ids: Vec<&str> = next.iter().map(|id| id.as_str()).collect();
    let Ok(raw) = serde_json::to_string(&ids) else { return };
    let mut state = crate::ui_state::load(s);
    state.insert(COMMAND_PALETTE_RECENT_KEY.to_owned(), aiden_json::Value::from(raw));
    let path = s.paths.user_data.join(crate::ui_state::RUST_UI_STATE_FILE);
    crate::write_guard::check(&path, &s.paths);
    let options =
        aiden_fs::WriteJson { space: Some(2), trailing_newline: true, write: aiden_fs::WriteAtomic::default() };
    // Best effort: a failed write keeps the in-memory order for this session.
    aiden_fs::write_json_atomic(&path, &aiden_json::Value::Object(state), options).ok();
}

/// Settles the polite result-count announcement 500 ms after its message last changed
/// (`useDebouncedAnnouncement`); returns whether the region's text changed.
pub fn tick(s: &mut App, tx: &mut Tx) -> bool {
    let Some(state) = s.command_palette.as_ref() else { return false };
    let target = if state.mode == PaletteMode::Workspaces && looks_like_path(&state.query.text) {
        String::new()
    } else {
        result_count_message(items_listing(s, state).total_count, &state.query.text)
    };
    let now = s.env.clock.now_ms();
    let Some(p) = s.command_palette.as_mut() else { return false };
    if p.announce_target != target {
        p.announce_target = target;
        p.announce_due_ms = Some(now + ANNOUNCE_DEBOUNCE_MS);
    }
    let Some(due) = p.announce_due_ms else { return false };
    if now < due {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(due - now).unwrap_or(1).max(1)));
        return false;
    }
    p.announce_due_ms = None;
    if p.announcement == p.announce_target {
        return false;
    }
    p.announcement = p.announce_target.clone();
    true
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

/// `[data-new-chat-in-footer]`.
pub const NEW_CHAT_IN_FOOTER_KEY: &str = "new-chat-in-footer";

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
            if let Some(id) = command_for_mode(*mode) {
                remember_command(s, id);
            }
            if let Some(p) = &mut s.command_palette {
                p.mode = *mode;
                p.query = rune::TextEdit::default();
                p.selected_id = None;
                p.query_focused = true;
                p.chats_page_limit = CHAT_PAGE_SIZE;
            }
            tx.focus(PALETTE_INPUT_KEY, true);
        }
        PaletteAction::RunCommand(cmd) => {
            let cmd = *cmd;
            remember_command(s, cmd);
            close(s, tx);
            let kernel = s.kernel.clone();
            kernel.commands.dispatch(cmd, s, tx);
        }
        PaletteAction::NewChat => {
            // `runCommand("chat.new")`.
            remember_command(s, CommandId::ChatNew);
            close(s, tx);
            s.new_chat(None);
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
        }
        PaletteAction::OpenChat(chat_id) => {
            let chat_id = chat_id.clone();
            remember_command(s, CommandId::ChatSearch);
            close(s, tx);
            aiden_shell::host::SidebarHost::open_chat(s, &chat_id, tx);
        }
        PaletteAction::SelectModel { provider_id, model } => {
            let provider_id = provider_id.clone();
            let model = model.clone();
            // Close this session first, so later work can never close a palette reopened since.
            close(s, tx);
            // The pick must still be offered and usable in the live provider list (TS re-reads
            // `providers:list`; here provider events keep `s.providers` current).
            let still_offered = s.providers.load_error.is_none()
                && s.providers.list.iter().any(|provider| {
                    provider.id == provider_id
                        && !(provider.needs_key && !provider.has_key)
                        && provider.models.contains(&model)
                });
            if !still_offered {
                aiden_kernel::AppFeedback::toast_error(
                    s,
                    "That model is no longer available. The model list has been refreshed.",
                    None,
                );
                s.sync();
                return;
            }
            s.providers.selection.provider_id = provider_id;
            s.providers.selection.model = model.clone();
            s.save_selection();
            remember_command(s, CommandId::ModelChange);
            aiden_kernel::AppFeedback::toast_success(s, &format!("Model changed to {model}"), None);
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
            remember_command(s, CommandId::ChatNewIn);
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
                    remember_command(s, CommandId::ChatNewIn);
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
            remember_command(s, CommandId::ChatNewIn);
            close(s, tx);
            aiden_shell::sidebar::open_folder_as_workspace::<App>(tx);
        }
        PaletteAction::OpenClonePicker => {
            remember_command(s, CommandId::ChatNewIn);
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
        PaletteAction::ShowMoreChats { first_revealed_id } => {
            let first = first_revealed_id.clone();
            // Keep the keyboard where it was: the first chat revealed takes this row's place.
            if let Some(p) = &mut s.command_palette {
                p.chats_page_limit = p.chats_page_limit.saturating_add(CHAT_PAGE_SIZE);
                p.selected_id = Some(first);
                p.query_focused = true;
            }
            tx.focus(PALETTE_INPUT_KEY, true);
        }
        PaletteAction::SetAppearance(mode) => {
            let mode = *mode;
            // Persist after dismissing the originating session; never close later.
            close(s, tx);
            aiden_feature_settings::appearance::change_mode(s, mode);
            if s.appearance.mode == mode && !aiden_feature_settings::appearance::mode_change_running(s) {
                aiden_kernel::AppFeedback::toast_success(
                    s,
                    match mode {
                        AppearanceMode::System => "Appearance now follows the system",
                        AppearanceMode::Dark => "Dark appearance enabled",
                        AppearanceMode::Light => "Light appearance enabled",
                    },
                    None,
                );
            }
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
        Key::Down | Key::Up | Key::Home | Key::End => {
            let enabled: Vec<&PaletteItem> = items.iter().filter(|item| !item.disabled).collect();
            if enabled.is_empty() {
                if let Some(p) = &mut s.command_palette {
                    p.selected_id = None;
                }
                return true;
            }
            let pos = current.as_deref().and_then(|id| enabled.iter().position(|item| item.id == id)).unwrap_or(0);
            let next = match ev.key {
                Key::Down => (pos + 1) % enabled.len(),
                Key::Up => (pos + enabled.len() - 1) % enabled.len(),
                Key::Home => 0,
                Key::End => enabled.len() - 1,
                _ => pos,
            };
            let id = enabled[next].id.clone();
            // cmdk keeps the selected row in view.
            tx.scroll_into_view_in("command-palette-list", format!("palette-opt-{id}"));
            if let Some(p) = &mut s.command_palette {
                p.selected_id = Some(id);
            }
            true
        }
        Key::Enter => {
            if let Some(sel_id) = current
                && let Some(item) = items.iter().find(|item| item.id == sel_id && !item.disabled)
            {
                // NOTE R-worktrees: ⌥↵ on a New chat in… row opens the draft with New worktree
                // selected (`openNewChatIn(workspaceId, { newWorktree: true })`).
                if ev.mods.alt
                    && state.mode == PaletteMode::Workspaces
                    && let PaletteAction::SelectWorkspace(ws_id) = &item.action
                {
                    let ws_id = ws_id.clone();
                    remember_command(s, CommandId::ChatNewIn);
                    close(s, tx);
                    crate::worktree_send::open_new_chat_in_new_worktree(s, &ws_id);
                    tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
                    return true;
                }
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
    let listing = items_listing(s, state);
    let items = listing.items;
    let status_message = listing.status_message;
    let item_ranges = listing.ranges;
    let item_aria_labels = listing.aria_labels;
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
            // A new query starts from one chat page again (`useListLimit`'s reset key).
            if let Some(pal) = &mut app.command_palette {
                pal.selected_id = None;
                pal.chats_page_limit = CHAT_PAGE_SIZE;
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
        let accessible_label = item_aria_labels.get(&item.id).cloned().unwrap_or_else(|| match &item.secondary {
            Some(sec) => format!("{} {}", item.label, sec),
            None => item.label.clone(),
        });
        let mut r = row()
            .key(option_key(&item.id))
            .role("option")
            .label(accessible_label)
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
            // cmdk selects on pointer move, so rows scrolling under a resting pointer don't steal
            // the keyboard selection.
            r = r.on_press_tx(move |app: &mut App, tx: &mut Tx| activate_id(app, &id, tx)).on_pointer_move(
                move |app: &mut App, _| {
                    if let Some(pal) = &mut app.command_palette
                        && pal.selected_id.as_deref() != Some(hover_id.as_str())
                    {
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
        } else if let Some(glyph) = item.glyph {
            r = r.child(rune::icon(glyph, 16.0).color(p.text2).a11y_hidden());
        }
        let mut label_el = text(item.label.clone()).font(t.regular).color(p.text).grow(1.0).min_w(0.0).truncate();
        if let Some(ranges) = item_ranges.get(&item.id) {
            for range in ranges {
                label_el = label_el.text_highlight(
                    TextHighlight::new(byte_range(&item.label, range), aiden_ui::pal::CLEAR).color(p.match_text),
                );
            }
        }
        r = r.child(label_el);
        if let Some(sec) = &item.secondary {
            r = r.child(text(sec.clone()).font(t.small).color(p.text3).min_w(0.0).truncate());
        }
        if let Some(key) = &item.shortcut {
            r = r.child(aiden_ui::components::text::kbd(key.clone(), &p, &t));
        }
        if item.chevron {
            r = r.child(rune::icon(&aiden_icons::lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden());
        }
        if item.current {
            r = r.child(rune::icon(&aiden_icons::lucide::CHECK, 16.0).color(p.accent_text).a11y_hidden());
        }
        list = list.child(r);
    }

    let live_region = text(state.announcement.clone())
        .key(PALETTE_LIVE_KEY)
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
        .opacity(0.0);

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
        .child(live_region)
        .child(header)
        .child(search)
        .child(list);
    for shadow in DialogLayer::Modal.elevation(&p) {
        content = content.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    if state.mode == PaletteMode::Workspaces {
        content = content.child(
            text("⌥↵ in a new worktree")
                .key(NEW_CHAT_IN_FOOTER_KEY)
                .font(t.mini)
                .color(p.text3)
                .px(20.0)
                .pt(4.0)
                .pb(12.0),
        );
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
