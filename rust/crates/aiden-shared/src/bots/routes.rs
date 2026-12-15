//! Where the Bots surfaces live in the route tree, what the panel shortcut acts on there, where
//! ‹ in the Bots sidebar goes back to, and whether the person asked for the Bot list while the
//! Inbox is the sidebar view (`renderer/lib/bot-routes.ts`).

use std::collections::HashMap;

/// `isBotsPath`: `/bots`, everything under it, and a paired Mac's Bot chat.
pub fn is_bots_path(pathname: &str) -> bool {
    if pathname == "/bots" || pathname.starts_with("/bots/") {
        return true;
    }
    let Some(rest) = pathname.strip_prefix("/host/") else { return false };
    let Some((host, after_host)) = rest.split_once('/') else { return false };
    if host.is_empty() {
        return false;
    }
    let Some(after_bots) = after_host.strip_prefix("bots/") else { return false };
    let bot = after_bots.split('/').next().unwrap_or_default();
    !bot.is_empty()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decoded_segment(segment: Option<&str>) -> Option<String> {
    let segment = segment.filter(|segment| !segment.is_empty())?;
    decode_uri_component(segment)
}

/// `botChatRouteBotId`: the Bot whose chat is open, or `None`.
pub fn bot_chat_route_bot_id(pathname: &str) -> Option<String> {
    let rest = pathname.strip_prefix("/bots/")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let segment = rest.strip_suffix("/chat")?;
    if segment.contains('/') {
        return None;
    }
    decoded_segment(Some(segment))
}

/// `botRouteBotId`: the Bot a `/bots/$botId` or `/bots/$botId/chat` page belongs to, or `None`.
pub fn bot_route_bot_id(pathname: &str) -> Option<String> {
    let rest = pathname.strip_prefix("/bots/")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let segment = rest.strip_suffix("/chat").unwrap_or(rest);
    if segment.is_empty() || segment.contains('/') {
        return None;
    }
    decoded_segment(Some(segment))
}

/// `hostBotChatRouteKey`: the paired host's Bot whose chat is open, as `hostId/botId`.
pub fn host_bot_chat_route_key(pathname: &str) -> Option<String> {
    let rest = pathname.strip_prefix("/host/")?;
    let (host, after_host) = rest.split_once('/')?;
    let after_bots = after_host.strip_prefix("bots/")?;
    let after_bots = after_bots.strip_suffix('/').unwrap_or(after_bots);
    let (bot, tail) = after_bots.split_once('/')?;
    if tail != "chat" || host.is_empty() || bot.is_empty() {
        return None;
    }
    let host = decoded_segment(Some(host))?;
    let bot = decoded_segment(Some(bot))?;
    Some(format!("{host}/{bot}"))
}

/// `EnvironmentToggleTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvironmentToggleTarget {
    /// The Bot panel in a Bot chat.
    BotPanel,
    /// Nothing on other Bots pages.
    None,
    /// The workspace panel outside Bots.
    Workspace,
}

impl EnvironmentToggleTarget {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BotPanel => "bot-panel",
            Self::None => "none",
            Self::Workspace => "workspace",
        }
    }
}

/// `environmentToggleTarget`.
pub fn environment_toggle_target(pathname: &str) -> EnvironmentToggleTarget {
    if bot_chat_route_bot_id(pathname).is_some() {
        return EnvironmentToggleTarget::BotPanel;
    }
    if is_bots_path(pathname) { EnvironmentToggleTarget::None } else { EnvironmentToggleTarget::Workspace }
}

/// `botChatPath` parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatParams {
    /// Bot id.
    pub bot_id: String,
}

/// `botChatPath`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatPath {
    /// Route template.
    pub to: &'static str,
    /// Params.
    pub params: BotChatParams,
}

/// `botChatPath`: the Bot's one conversation, addressed by Bot id only.
pub fn bot_chat_path(bot_id: &str) -> BotChatPath {
    BotChatPath { to: "/bots/$botId/chat", params: BotChatParams { bot_id: bot_id.to_owned() } }
}

/// History state carried on entries (`HistoryState` augmentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BotHistoryState {
    /// `Some(true)` asks for the Bot list, `Some(false)` explicitly refuses it, `None` is absent.
    pub aiden_bot_list: Option<bool>,
}

impl BotHistoryState {
    /// No ask recorded on the entry.
    pub const fn absent() -> Self {
        Self { aiden_bot_list: None }
    }

    /// An entry asking for (or explicitly refusing) the Bot list.
    pub const fn with_bot_list(value: bool) -> Self {
        Self { aiden_bot_list: Some(value) }
    }
}

/// `botListLocation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotListLocation {
    /// Route.
    pub to: &'static str,
    /// History state that asks for the Bot list.
    pub state: BotHistoryState,
}

/// `botListLocation`: the Bots nav entry, `bots.open` and the All Bots links navigate here.
pub fn bot_list_location() -> BotListLocation {
    BotListLocation { to: "/bots", state: BotHistoryState::with_bot_list(true) }
}

fn pathname_of(href: &str) -> &str {
    href.split(['?', '#']).next().unwrap_or(href)
}

/// `nextBotListState`: an ask for the Bot list lasts through the Bots pages that follow it and
/// ends when the person leaves Bots; an entry that says either way itself keeps what it says.
pub fn next_bot_list_state(current: BotHistoryState, pathname: &str, state: BotHistoryState) -> BotHistoryState {
    if !is_bots_path(pathname) {
        if state.aiden_bot_list.is_some() {
            return BotHistoryState::absent();
        }
        return state;
    }
    if state.aiden_bot_list.is_some() {
        return state;
    }
    if current.aiden_bot_list == Some(true) {
        return BotHistoryState::with_bot_list(true);
    }
    state
}

/// A history entry's location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLocation {
    /// Pathname without query or hash.
    pub pathname: String,
    /// Search string including `?`, when present.
    pub search: Option<String>,
    /// Entry state.
    pub state: BotHistoryState,
}

impl BotLocation {
    fn from_entry(entry: &str) -> Self {
        let (pathname, search) = match entry.split_once('?') {
            Some((pathname, query)) => {
                let pathname = pathname.split('#').next().unwrap_or(pathname);
                let query = query.split('#').next().unwrap_or(query);
                (pathname.to_owned(), (!query.is_empty()).then(|| format!("?{query}")))
            }
            None => (entry.split('#').next().unwrap_or(entry).to_owned(), None),
        };
        Self { pathname, search, state: BotHistoryState::absent() }
    }
}

/// `BotHistory`: a session history stack for the Bot routes.
#[derive(Debug, Clone)]
pub struct BotHistory {
    entries: Vec<BotLocation>,
    index: usize,
}

impl BotHistory {
    /// Start from one entry.
    pub fn new(initial_entry: &str) -> Self {
        Self { entries: vec![BotLocation::from_entry(initial_entry)], index: 0 }
    }

    /// The current location.
    pub fn location(&self) -> &BotLocation {
        &self.entries[self.index]
    }

    /// The number of history entries.
    pub fn length(&self) -> usize {
        self.entries.len()
    }

    /// Go back one entry.
    pub fn back(&mut self) -> bool {
        if self.index == 0 {
            return false;
        }
        self.index -= 1;
        true
    }

    /// Go forward one entry.
    pub fn forward(&mut self) -> bool {
        if self.index + 1 >= self.entries.len() {
            return false;
        }
        self.index += 1;
        true
    }

    fn commit(&mut self, location: BotLocation, replace: bool) {
        if replace {
            self.entries[self.index] = location;
        } else {
            self.entries.truncate(self.index + 1);
            self.entries.push(location);
            self.index = self.entries.len() - 1;
        }
    }
}

/// Options for a router navigation.
#[derive(Debug, Clone, Default)]
pub struct BotNavigateOptions {
    /// Route template or path.
    pub to: String,
    /// Route params.
    pub params: HashMap<String, String>,
    /// Search fields.
    pub search: HashMap<String, String>,
    /// Requested entry state.
    pub state: BotHistoryState,
    /// Replace the current entry instead of pushing.
    pub replace: bool,
}

impl BotNavigateOptions {
    /// A navigation to `to`.
    pub fn to(to: impl Into<String>) -> Self {
        Self { to: to.into(), ..Self::default() }
    }
}

/// `createAppRouter` + `carryBotListRequest` for Bot routes: carries the Bot-list ask from entry
/// to entry inside Bots and avoids pushing duplicates for the entry that is already open.
#[derive(Debug, Clone)]
pub struct BotRouter {
    pub history: BotHistory,
}

impl BotRouter {
    /// Create a router over history starting at `initial_entry`.
    pub fn new(initial_entry: &str) -> Self {
        Self { history: BotHistory::new(initial_entry) }
    }

    fn resolve(options: &BotNavigateOptions) -> (String, Option<String>) {
        let mut path = options.to.clone();
        for (key, value) in &options.params {
            path = path.replace(&format!("${key}"), value);
        }
        let search = if options.search.is_empty() {
            None
        } else {
            let mut keys: Vec<&String> = options.search.keys().collect();
            keys.sort();
            let query = keys
                .into_iter()
                .map(|key| format!("{key}={}", options.search.get(key).unwrap_or(&String::new())))
                .collect::<Vec<_>>()
                .join("&");
            Some(format!("?{query}"))
        };
        (path, search)
    }

    /// Navigate, carrying the Bot-list ask as `carryBotListRequest` does.
    pub fn navigate(&mut self, options: &BotNavigateOptions) {
        let (pathname, search) = Self::resolve(options);
        let current = self.history.location();
        let state = next_bot_list_state(current.state, &pathname, options.state);
        let location = BotLocation { pathname, search, state };
        if *self.history.location() == location {
            return;
        }
        self.history.commit(location, options.replace);
    }
}

/// `sidebarShowsBotList`: whether the sidebar shows the Bot list rather than the workspace
/// sidebar. On any Bots page it does, except with the Inbox as the view: a Bot opened from the
/// Inbox, a notification or a redirect keeps the Inbox, and the list shows only on an entry
/// where the person asked for it.
pub fn sidebar_shows_bot_list(location: &BotLocation, inbox_view: bool) -> bool {
    if !is_bots_path(&location.pathname) {
        return false;
    }
    !inbox_view || location.state.aiden_bot_list == Some(true)
}

/// `rememberRoute` / `lastNonBotRoute` memory: Bots pages are never a back target.
#[derive(Debug, Clone)]
pub struct BotRouteMemory {
    last_non_bot_href: String,
}

impl Default for BotRouteMemory {
    fn default() -> Self {
        Self { last_non_bot_href: "/".to_owned() }
    }
}

impl BotRouteMemory {
    /// A fresh session memory whose back target is `/`.
    pub fn new() -> Self {
        Self::default()
    }

    /// `rememberRoute`: called on every resolved chat-shell navigation.
    pub fn remember_route(&mut self, href: &str) {
        if !is_bots_path(pathname_of(href)) {
            self.last_non_bot_href = href.to_owned();
        }
    }

    /// `lastNonBotRoute`: where ‹ in the Bots sidebar goes.
    pub fn last_non_bot_route(&self) -> &str {
        &self.last_non_bot_href
    }
}
