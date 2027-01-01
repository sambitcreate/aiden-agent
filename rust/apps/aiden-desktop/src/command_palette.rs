//! Command palette (`⌘K`, `renderer/components/command-palette.tsx`):
//! Root commands, Open a Bot, Search chats, Change model, Manage providers, Search settings, and
//! New chat in… (Workspaces) with stable-id selection preservation, keyboard navigation,
//! Escape back-navigation, and typed-path workspace intake.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_feature_settings::host::SettingsHost;
use aiden_icons::{Icon, lucide};
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_keymap::dispatch::palette_commands;
use aiden_keymap::{CommandCapability, CommandId};
use aiden_settings_core::{NARROW_YOUR_SEARCH, SettingsSearchEntry, SettingsSearchIndex, SettingsSection, section};
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shared::text_match::{MatchRange, title_ranges};
use aiden_shell::host::SidebarChat;
use aiden_shell_core::command_palette_recent::{
    COMMAND_PALETTE_RECENT_KEY, normalize_recent_commands, record_recent_command,
};
use aiden_shell_core::command_palette_results::{
    PaletteResult, PaletteSnippet, rank_palette_results, reconcile_palette_result,
};
use aiden_shell_core::route::Route;
use aiden_theme::AppearanceMode;
use aiden_ui::components::overlay::DialogState;
use rune::{Key, KeyEvent, Tx};

use crate::app::App;

mod bots;
mod snippets;
pub mod tabs;
mod view;

pub use view::view;

pub const PALETTE_CONTENT_KEY: &str = "command-palette-content";
pub const PALETTE_INPUT_KEY: &str = "command-palette-input";
pub const PALETTE_LIVE_KEY: &str = "command-palette-live";
const PALETTE_LIST_KEY: &str = "command-palette-list";
/// Setting rows the top level lists under its commands.
const ROOT_SETTINGS: usize = 3;
/// `CHAT_RESULTS_PAGE`, `MODEL_RESULTS_PAGE`: chat or model rows the palette renders before a
/// Show more row.
pub const RESULTS_PAGE_SIZE: usize = 50;
/// The Show more row's stable id, in the model list.
pub const SHOW_MORE_MODELS_ID: &str = "models:show-more";
/// The Show more row's stable id, in the chat list.
pub const SHOW_MORE_CHATS_ID: &str = "chats:show-more";
/// `useDebouncedAnnouncement(…, 500)`: the result count settles this long after it last changed.
const ANNOUNCE_DEBOUNCE_MS: i64 = 500;

/// Which page of the command palette is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaletteMode {
    #[default]
    Root,
    Bots,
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
            Self::Bots => "Search bots",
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
            Self::Bots => "Search bots…",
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
    /// `useListLimit`: chat or model rows shown before the "Show N more" row; grows a page per press.
    pub page_limit: usize,
    /// The polite live region's text (`useDebouncedAnnouncement`).
    pub announcement: String,
    /// The count message the region will settle on, and when.
    pub announce_target: String,
    pub announce_due_ms: Option<i64>,
    pub dialog_state: DialogState,
    /// Message matches in Search chats.
    snippets: snippets::ChatSnippets,
    settings: SettingsSearch,
}

/// The session's Settings search.
#[derive(Debug, Clone, Default)]
struct SettingsSearch {
    /// Every row, built by the first search that lists them. It stays the same all session, so a
    /// query always finds the same rows.
    index: OnceCell<Arc<SettingsSearchIndex>>,
    /// The last search: the rows drawn, their count and Enter all ask for the same one.
    last: RefCell<Option<Arc<SettingsHits>>>,
}

#[derive(Debug)]
struct SettingsHits {
    query: String,
    /// Best first, each with the matched part of its title.
    rows: Vec<(SettingsSearchEntry, Vec<MatchRange>)>,
    truncated: bool,
}

impl SettingsSearch {
    fn find(&self, s: &App, query: &str) -> Arc<SettingsHits> {
        if let Some(last) = self.last.borrow().as_ref().filter(|last| last.query == query) {
            return last.clone();
        }
        let index = self.index.get_or_init(|| Arc::new(aiden_feature_settings::search::search_index(s)));
        let results = index.search(query);
        let hits = Arc::new(SettingsHits {
            query: query.to_owned(),
            rows: results.entries().map(|entry| (entry.clone(), title_ranges(entry.title, query))).collect(),
            truncated: results.is_truncated(),
        });
        *self.last.borrow_mut() = Some(hits.clone());
        hits
    }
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
            page_limit: RESULTS_PAGE_SIZE,
            announcement: String::new(),
            announce_target: String::new(),
            announce_due_ms: None,
            dialog_state: DialogState::default(),
            snippets: snippets::ChatSnippets::default(),
            settings: SettingsSearch::default(),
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
    OpenBot(String),
    SelectModel {
        provider_id: String,
        model: String,
    },
    OpenProvidersSettings,
    RefreshProviders,
    OpenSettingsSection(String),
    /// Opens the page of a [`SettingsSearchEntry`] at its row and lights it.
    OpenSettingsRow(Box<SettingsSearchEntry>),
    SelectWorkspace(String),
    OpenWorkspacePath {
        query: String,
        create: bool,
    },
    OpenFolderDialog,
    OpenClonePicker,
    RetryChats,
    RetryModels,
    RetryProviders,
    ShowMore {
        first_revealed_id: String,
    },
    SetAppearance(AppearanceMode),
    Noop,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    /// Workspace display label shown next to cross-workspace chat rows (`"Chats"` for hidden No workspace).
    pub workspace_name: Option<String>,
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
    /// A second line: the part of a message that matched, with its marked ranges.
    pub detail: Option<PaletteSnippet>,
    /// The chat's status, marked as its sidebar row marks it.
    pub chat_mark: Option<ChatMark>,
    /// 4 pt before the row (`mt-1`) or after it (`mb-1`): the row starts or ends a group.
    pub gap_before: bool,
    pub gap_after: bool,
}

/// What a chat's sidebar row marks: a request waiting, work running, or output not seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatMark {
    pub state: ChatRowState,
    pub unread: bool,
    pub failed: bool,
}

impl PaletteItem {
    fn new(id: impl Into<String>, label: impl Into<String>, action: PaletteAction) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            workspace_name: None,
            secondary: None,
            icon_tag: None,
            disabled: false,
            current: false,
            force_mount: false,
            action,
            glyph: None,
            shortcut: None,
            chevron: false,
            detail: None,
            chat_mark: None,
            gap_before: false,
            gap_after: false,
        }
    }

    fn chat(id: String, chat: &SidebarChat, open: bool) -> Self {
        let mut item = Self::new(id, chat.title.clone(), PaletteAction::OpenChat(chat.id.clone()));
        item.current = open;
        item.glyph = Some(&lucide::CLOCK_3);
        item.chat_mark = Some(ChatMark { state: chat.state, unread: chat.unread && !open, failed: chat.failed });
        item
    }
}

/// Setting rows matching `query`, best first, ranked by the index Settings searches.
fn settings_rows(
    s: &App,
    state: &PaletteState,
    limit: usize,
    keep: impl Fn(&SettingsSearchEntry, &[MatchRange]) -> bool,
    ranges: &mut HashMap<String, Vec<MatchRange>>,
) -> (Vec<PaletteItem>, bool) {
    let query = state.query.text.as_str();
    if query.trim().is_empty() {
        return (Vec::new(), false);
    }
    let hits = state.settings.find(s, query);
    let rows = hits
        .rows
        .iter()
        .filter(|(entry, marked)| keep(entry, marked))
        .take(limit)
        .map(|(entry, marked)| {
            let mut item = PaletteItem::new(
                format!("setting-row:{}", entry.id),
                entry.title,
                PaletteAction::OpenSettingsRow(Box::new(entry.clone())),
            );
            item.secondary = Some(entry.breadcrumb.clone());
            item.glyph = Some(&lucide::SETTINGS);
            if !marked.is_empty() {
                ranges.insert(item.id.clone(), marked.clone());
            }
            item
        })
        .collect();
    (rows, hits.truncated)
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

/// `new Date(chat.updatedAt).toLocaleDateString()` on this computer's clock: `12/30/2025`.
fn chat_date(ms: f64, utc_offset_ms: i64) -> String {
    let at = ms as i64;
    if at <= 0 {
        return String::new();
    }
    let date_time = aiden_limits::dates::short_date_time(at, utc_offset_ms);
    date_time.split(',').next().unwrap_or_default().to_owned()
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
        CommandId::BotsSearch => Some(PaletteMode::Bots),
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
        PaletteMode::Bots => Some(CommandId::BotsSearch),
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
        PaletteMode::Bots => "mode:bots",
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
    let mut hidden = 0;
    let (items, status_message) = match state.mode {
        PaletteMode::Root => {
            // `paletteCommands(capabilities, canExecute)` in command order, recent ones first.
            let capabilities =
                [CommandCapability::DesignMode, CommandCapability::DesignLive, CommandCapability::CreateImages]
                    .map(|capability| (capability, SettingsHost::command_capability(s, capability)));
            let mut defs = palette_commands(&capabilities, |id| s.kernel.commands.can_run(id, s));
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
            let mut items = rank(rows, query, ranges);
            // The settings named by what was typed, under every command. Keyboard shortcuts stay
            // out: each is named after a command this level already lists.
            let named = |entry: &SettingsSearchEntry, marked: &[MatchRange]| {
                !marked.is_empty() && entry.section != SettingsSection::Shortcut
            };
            items.extend(settings_rows(s, state, ROOT_SETTINGS, named, ranges).0);
            (items, None)
        }
        PaletteMode::Bots => (bots::rows(s, query, ranges), None),
        PaletteMode::Chats => {
            let mut items = Vec::new();
            let mut new_chat = PaletteItem::new("chat-action:new", "New chat", PaletteAction::NewChat);
            new_chat.disabled = !s.kernel.commands.can_run(CommandId::ChatNew, s);
            new_chat.glyph = Some(&lucide::MESSAGE_SQUARE);
            new_chat.gap_after = true;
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
            let mut chat_status_message = None;
            if s.sidebar.load != aiden_shell::host::LoadState::Loading {
                let search_workspaces: Vec<aiden_chats::search::ChatSearchWorkspace> = s
                    .workspaces
                    .iter()
                    .map(|w| aiden_chats::search::ChatSearchWorkspace {
                        id: w.id.clone(),
                        name: w.name.clone(),
                        no_workspace: w.no_workspace,
                    })
                    .collect();
                let workspace_names = aiden_chats::search::workspace_search_names(&search_workspaces);
                let live_workspace_ids: HashSet<&str> = s.workspaces.iter().map(|w| w.id.as_str()).collect();
                let active_ws = crate::workspaces::effective_composer_workspace_id(s);

                // Cross-workspace search over ordinary saved chats in existing workspaces:
                // matches title, workspace display name, exact or 4+ char ID prefix, and pasted
                // `aiden://chat/<id>` links without making dates searchable.
                let candidates: Vec<(PaletteItem, String, String, f64)> = s
                    .sidebar
                    .chats
                    .iter()
                    .filter(|c| {
                        !c.draft
                            && c.workspace_id != "assistant"
                            && live_workspace_ids.contains(c.workspace_id.as_str())
                    })
                    .map(|chat| {
                        let ts = chat_date(chat.last_activity_at, s.sidebar.utc_offset_ms);
                        let open = s.open_chat_id() == Some(chat.id.as_str());
                        let mut item = PaletteItem::chat(format!("chat:{}", chat.id), chat, open);
                        item.workspace_name =
                            workspace_names.get(&chat.workspace_id).filter(|n| !n.is_empty()).cloned();
                        item.secondary = (!ts.is_empty()).then_some(ts);
                        (item, chat.id.clone(), chat.workspace_id.clone(), chat.last_activity_at)
                    })
                    .collect();
                let ranked = aiden_chats::search::rank_chat_search_results(
                    &candidates,
                    query,
                    active_ws.as_deref(),
                    |(item, chat_id, ws_id, updated_at)| aiden_chats::search::ChatSearchKey {
                        id: chat_id,
                        title: &item.label,
                        workspace_id: ws_id,
                        workspace_name: item.workspace_name.as_deref().unwrap_or(""),
                        updated_at: *updated_at,
                    },
                );
                let matched: Vec<PaletteItem> = ranked
                    .into_iter()
                    .map(|hit| {
                        if !hit.ranges.is_empty() {
                            ranges.insert(hit.item.0.id.clone(), hit.ranges);
                        }
                        hit.item.0
                    })
                    .collect();
                if s.sidebar.load == aiden_shell::host::LoadState::Ready
                    && matched.is_empty()
                    && aiden_shared::deep_link::parse_chat_deep_link(query.trim()).is_some()
                {
                    chat_status_message = Some(
                        "No saved chat matches that link. Check that the link points to a chat on this computer."
                            .to_owned(),
                    );
                }
                // Chats that match only in a message come after every title, shown once each.
                let titled: HashSet<&str> = matched.iter().filter_map(|item| item.id.strip_prefix("chat:")).collect();
                let messages: Vec<PaletteItem> = snippets::rows(state, &titled)
                    .into_iter()
                    .filter_map(|(chat_id, snippet)| {
                        let chat = s.sidebar.chats.iter().find(|c| {
                            c.id == chat_id
                                && !c.draft
                                && c.workspace_id != "assistant"
                                && live_workspace_ids.contains(c.workspace_id.as_str())
                        })?;
                        let open = s.open_chat_id() == Some(chat_id);
                        let mut item = PaletteItem::chat(format!("chat-message:{chat_id}"), chat, open);
                        item.workspace_name =
                            workspace_names.get(&chat.workspace_id).filter(|n| !n.is_empty()).cloned();
                        item.glyph = Some(&lucide::MESSAGE_SQUARE);
                        item.detail = Some(snippet);
                        Some(item)
                    })
                    .collect();
                // `useListLimit(CHAT_RESULTS_PAGE)` + `limitRows`: one page, then Show more.
                let limit = state.page_limit.max(1);
                hidden = matched.len().saturating_sub(limit);
                let next = matched.get(limit).map(|item| item.id.clone());
                items.extend(matched.into_iter().take(limit));
                if let Some(next) = next {
                    items.push(show_more_row(SHOW_MORE_CHATS_ID, hidden, next, aria_labels));
                }
                items.extend(messages);
            }
            (items, chat_status_message)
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
                let hidden_models = s
                    .settings
                    .as_ref()
                    .and_then(|st| st.extra.get("hiddenModelsByProvider"))
                    .and_then(aiden_json::Value::as_object);
                let mut models = Vec::new();
                let mut unavailable = Vec::new();
                let selection = aiden_feature_models::ModelsHost::model_selection(s);
                for provider in &s.providers.list {
                    let has_artwork = provider.artwork.is_some();
                    if provider.needs_key && !provider.has_key {
                        let mut item = PaletteItem::new(
                            format!("provider-setup:{}", provider.id),
                            format!("{} models", provider.label),
                            PaletteAction::OpenProvidersSettings,
                        );
                        item.secondary = Some(format!(
                            "Configure in {}",
                            section::settings_path_label(SettingsSection::Providers, &[])
                        ));
                        item.icon_tag = Some(provider_icon_tag(&provider.id, has_artwork));
                        let mut keywords: Vec<&str> = provider.models.iter().map(String::as_str).collect();
                        keywords.push("unavailable setup provider");
                        unavailable.push(Candidate::new(item, &keywords));
                        continue;
                    }
                    let hidden_for_provider =
                        hidden_models.and_then(|map| map.get(&provider.id)).and_then(aiden_json::Value::as_array);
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
                        item.current = selection.provider_id == provider.id && selection.model == *model_id;
                        // Search by name, model id and provider label (never the provider id).
                        models.push(Candidate::new(item, &[model_id.as_str(), provider.label.as_str()]));
                    }
                }
                models.extend(unavailable);
                // `limitRows` with `keep`: the model in use stays in the list, and can still be picked.
                let limit = state.page_limit.max(1);
                let mut next = None;
                let mut index = 0;
                let mut items = rank(models, query, ranges);
                items.retain(|item| {
                    index += 1;
                    if index <= limit || item.current {
                        return true;
                    }
                    hidden += 1;
                    next.get_or_insert_with(|| item.id.clone());
                    false
                });
                if let Some(next) = next {
                    items.push(show_more_row(SHOW_MORE_MODELS_ID, hidden, next, aria_labels));
                }
                (items, None)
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
            let caps = aiden_feature_settings::SettingsHost::settings_capabilities(s);
            let pages = section::available_settings_pages(&caps);
            let mut rows = appearance_rows(s, busy);
            rows.extend(section::available_settings_destinations(&caps).into_iter().map(|destination| {
                let page = section::page_for(destination.id).id;
                let page_title = pages.iter().find(|p| p.id == page).map_or("", |p| p.title);
                let id = destination.id.id();
                let mut item = PaletteItem::new(
                    format!("settings:{id}"),
                    section::settings_palette_title(destination.id),
                    PaletteAction::OpenSettingsSection(id.to_owned()),
                );
                item.glyph = Some(&lucide::SETTINGS);
                item.secondary = Some(page_title.to_owned());
                item.chevron = true;
                let mut keywords = vec![destination.title];
                keywords.extend(destination.keywords);
                keywords.push(page_title);
                Candidate::new(item, &keywords)
            }));
            let mut items = rank(rows, query, ranges);
            let (found, truncated) = settings_rows(s, state, usize::MAX, |_, _| true, ranges);
            items.extend(found);
            if truncated {
                let mut row = PaletteItem::new("settings:narrow", NARROW_YOUR_SEARCH, PaletteAction::Noop);
                row.disabled = true;
                items.push(row);
            }
            (items, None)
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
                        item.workspace_name = ws.folder_path.as_deref().filter(|path| !path.is_empty()).map(|path| {
                            aiden_shell::sidebar::format_workspace_path(path, s.appearance.workspace_path_format, 48)
                        });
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
                    item.workspace_name = Some("Just chat, with your global settings".to_owned());
                    item.gap_before = true;
                    items.extend(rank(vec![Candidate::new(item, &["just chat global settings"])], query, ranges));
                }
                let mut open_folder =
                    PaletteItem::new("ws-action:open-folder", "Open folder…", PaletteAction::OpenFolderDialog);
                open_folder.glyph = Some(&lucide::FOLDER_PLUS);
                open_folder.gap_before = !items.iter().any(|item| item.gap_before);
                let kp = KeyboardPlatform::from_host(s.env.platform);
                open_folder.shortcut = s
                    .bindings()
                    .get(CommandId::WorkspaceOpenFolder)
                    .map(|key| pretty_accelerator_for_platform(Some(key), kp));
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
    // rows it leaves out.
    let count = items.iter().filter(|item| !item.force_mount).count() + hidden.saturating_sub(1);
    (items, status_message, count)
}

/// The row that stands for the `hidden` ones left out; `next` is the first of them.
fn show_more_row(id: &str, hidden: usize, next: String, aria_labels: &mut HashMap<String, String>) -> PaletteItem {
    let (title, detail, label) = show_more_label(hidden, RESULTS_PAGE_SIZE);
    let mut row = PaletteItem::new(id, title, PaletteAction::ShowMore { first_revealed_id: next });
    row.secondary = Some(detail);
    row.glyph = Some(&lucide::ELLIPSIS);
    aria_labels.insert(id.to_owned(), label);
    row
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

/// Where focus returns when the palette closes. A palette opened from inside the palette (a mode's
/// shortcut over ⌘K) keeps the first one's origin: its own search field is about to unmount.
fn merge_restore_origin(focused: Option<&str>, inside_palette: bool, origin: Option<String>) -> Option<String> {
    if inside_palette { origin } else { focused.map(str::to_owned).or(origin) }
}

/// Opens the command palette in `mode`, discarding any stale query or root selection.
pub fn open(s: &mut App, mode: PaletteMode, tx: &mut Tx) {
    let previous = s.command_palette.take();
    let recent = previous.as_ref().and_then(|p| p.recent_root_command.clone());
    let recent_commands = load_recent_commands(s);
    // One session and one layer, however many modes open over each other.
    let (mut dialog_state, settings) = previous.map(|p| (p.dialog_state, p.settings)).unwrap_or_default();
    let origin = merge_restore_origin(tx.focused(), tx.focus_within(PALETTE_CONTENT_KEY), dialog_state.opener.take());
    dialog_state.open(&mut s.shell.layers, origin.as_deref());
    s.command_palette = Some(PaletteState {
        mode,
        query: rune::TextEdit::default(),
        query_focused: true,
        selected_id: None,
        recent_root_command: recent,
        recent_commands,
        ..PaletteState { dialog_state, settings, ..PaletteState::default() }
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
    // Best effort: a failed write keeps the in-memory order for this session.
    crate::ui_state::write_at(&path, state).ok();
}

/// Settles the polite result-count announcement 500 ms after its message last changed
/// (`useDebouncedAnnouncement`); returns whether the region's text changed.
pub fn tick(s: &mut App, tx: &mut Tx) -> bool {
    let found = snippets::poll(s);
    announce(s, tx) || found
}

fn announce(s: &mut App, tx: &mut Tx) -> bool {
    let Some(state) = s.command_palette.as_ref() else { return false };
    if snippets::pending(state) {
        // Count once, when the messages are in too.
        return false;
    }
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
                p.page_limit = RESULTS_PAGE_SIZE;
            }
            tx.focus(PALETTE_INPUT_KEY, true);
        }
        PaletteAction::RunCommand(cmd) => {
            let cmd = *cmd;
            remember_command(s, cmd);
            close(s, tx);
            crate::commands::run(s, cmd, tx);
        }
        PaletteAction::NewChat => {
            // `runCommand("chat.new")`.
            remember_command(s, CommandId::ChatNew);
            close(s, tx);
            if !s.held_by_open_work() {
                s.new_chat(None);
                tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
            }
        }
        PaletteAction::OpenChat(chat_id) => {
            let chat_id = chat_id.clone();
            remember_command(s, CommandId::ChatSearch);
            close(s, tx);
            aiden_shell::host::SidebarHost::open_chat(s, &chat_id, tx);
        }
        PaletteAction::OpenBot(bot_id) => {
            let bot_id = bot_id.clone();
            remember_command(s, CommandId::BotsSearch);
            close(s, tx);
            s.open_bot_route(&bot_id);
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
            if !s.pick_model(&provider_id, &model, None) {
                return;
            }
            remember_command(s, CommandId::ModelChange);
            aiden_kernel::AppFeedback::toast_success(s, &format!("Model changed to {model}"), None);
            s.sync();
        }
        PaletteAction::OpenProvidersSettings => {
            close(s, tx);
            s.go_to(Route::Settings { section: Some("providers".to_owned()) });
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
            s.go_to(Route::Settings { section: Some(section) });
        }
        PaletteAction::OpenSettingsRow(entry) => {
            let entry = entry.clone();
            close(s, tx);
            s.go_to(Route::Settings { section: Some(entry.section.id().to_owned()) });
            // Unfinished work can hold the route; there is no row to light then.
            if matches!(s.route(), Route::Settings { .. }) {
                aiden_feature_settings::reveal::reveal_row(s, &entry, tx);
            }
        }
        PaletteAction::SelectWorkspace(ws_id) => {
            let ws_id = ws_id.clone();
            remember_command(s, CommandId::ChatNewIn);
            close(s, tx);
            if !s.held_by_open_work() {
                s.new_chat(Some(&ws_id));
                tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
            }
        }
        PaletteAction::OpenWorkspacePath { query, create } => {
            let query = query.clone();
            let create = *create;
            if s.held_by_open_work() {
                close(s, tx);
                return;
            }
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
            if !s.held_by_open_work() {
                aiden_shell::sidebar::open_folder_as_workspace::<App>(tx);
            }
        }
        PaletteAction::OpenClonePicker => {
            remember_command(s, CommandId::ChatNewIn);
            close(s, tx);
            if !s.held_by_open_work() {
                aiden_feature_composer::open_picker_in_mode(s, aiden_feature_composer::PickerMode::Clone, tx);
            }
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
        PaletteAction::ShowMore { first_revealed_id } => {
            let first = first_revealed_id.clone();
            // Keep the keyboard where it was: the first row revealed takes this row's place.
            if let Some(p) = &mut s.command_palette {
                p.page_limit = p.page_limit.saturating_add(RESULTS_PAGE_SIZE);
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

/// The open palette's rows and the selected one's id.
fn listed(s: &App) -> Option<(Vec<PaletteItem>, Option<String>)> {
    let state = s.command_palette.as_ref()?;
    let (items, _) = items_for(s, state);
    let current = resolved_selected_id(&items, state.selected_id.as_deref());
    Some((items, current))
}

/// Handles keyboard navigation inside the command palette. Typed letters pass through here on
/// their way to the search field, so only the keys that act on the rows list them.
pub fn handle_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(mode) = s.command_palette.as_ref().map(|state| state.mode) else {
        return false;
    };
    match ev.key {
        Key::Escape => {
            if mode != PaletteMode::Root {
                back_to_root(s, tx);
            } else {
                close(s, tx);
            }
            true
        }
        Key::Down | Key::Up | Key::Home | Key::End => {
            let Some((items, current)) = listed(s) else { return false };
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
            tx.scroll_into_view_in(PALETTE_LIST_KEY, format!("palette-opt-{id}"));
            if let Some(p) = &mut s.command_palette {
                p.selected_id = Some(id);
            }
            true
        }
        Key::Enter => {
            let Some((items, current)) = listed(s) else { return false };
            if let Some(sel_id) = current
                && let Some(item) = items.iter().find(|item| item.id == sel_id && !item.disabled)
            {
                // NOTE R-worktrees: ⌥↵ on a New chat in… row opens the draft with New worktree
                // selected (`openNewChatIn(workspaceId, { newWorktree: true })`).
                if ev.mods.alt
                    && mode == PaletteMode::Workspaces
                    && let PaletteAction::SelectWorkspace(ws_id) = &item.action
                {
                    let ws_id = ws_id.clone();
                    remember_command(s, CommandId::ChatNewIn);
                    close(s, tx);
                    if s.held_by_open_work() {
                        return true;
                    }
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
        PaletteMode::Bots => "Bots",
        PaletteMode::Chats => "Chats",
        PaletteMode::Models => "Models",
        PaletteMode::Providers => "Providers",
        PaletteMode::Settings => "Settings",
        PaletteMode::Workspaces => "New chat in",
    }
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
    let Some((items, _)) = listed(s) else { return };
    if let Some(item) = items.into_iter().find(|item| item.id == id) {
        activate(s, &item, tx);
    }
}
