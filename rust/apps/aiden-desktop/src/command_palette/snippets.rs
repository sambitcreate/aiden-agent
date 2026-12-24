//! Message matches in Search chats: the local transcript index `recall_memory` keeps, read off the
//! UI thread. Nothing else runs: no network, and no connector, provider or Bot starts.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_memory::{ChatMessageHit, MAIN_MEMORY_BUSY_TIMEOUT_MS, MemoryReader};
use aiden_shell_core::command_palette_results::{PaletteSnippet, palette_snippet};

use super::{PaletteMode, PaletteState};
use crate::app::App;

/// Letters typed before messages are searched.
const MIN_QUERY_CHARS: usize = 2;
/// Message rows shown.
const SHOWN: usize = 8;
/// Chats asked for: some also match on their title, and those show only once.
const ASKED: usize = 32;

/// A finished search: its query and hits.
type Answer = (String, Vec<ChatMessageHit>);

/// The palette session's message search. One runs at a time; the newest query runs next.
#[derive(Debug, Clone, Default)]
pub struct ChatSnippets {
    /// The query being searched.
    running: Option<String>,
    /// The query `hits` answer.
    answered: Option<String>,
    hits: Vec<ChatMessageHit>,
    inbox: Arc<Mutex<Option<Answer>>>,
}

fn wanted(state: &PaletteState) -> Option<&str> {
    let query = state.query.text.trim();
    if state.mode != PaletteMode::Chats || query.chars().count() < MIN_QUERY_CHARS {
        return None;
    }
    if aiden_shared::deep_link::parse_chat_deep_link(query).is_some() {
        return None;
    }
    Some(query)
}

/// Whether the current query's messages are still being searched.
pub(super) fn pending(state: &PaletteState) -> bool {
    wanted(state).is_some_and(|query| state.snippets.answered.as_deref() != Some(query))
}

/// The message rows for the current query, leaving out chats in `titled`. Hits of an earlier query
/// stay while they still match, so rows don't blink with each key.
pub(super) fn rows<'a>(state: &'a PaletteState, titled: &HashSet<&str>) -> Vec<(&'a str, PaletteSnippet)> {
    let Some(query) = wanted(state) else { return Vec::new() };
    state
        .snippets
        .hits
        .iter()
        .filter(|hit| !titled.contains(hit.chat_id.as_str()))
        .filter_map(|hit| Some((hit.chat_id.as_str(), palette_snippet(&hit.text, query)?)))
        .take(SHOWN)
        .collect()
}

/// Takes a finished search and starts the next one. Returns whether rows may have changed.
pub(super) fn poll(s: &mut App) -> bool {
    let Some(p) = &mut s.command_palette else { return false };
    let answer = p.snippets.inbox.lock().unwrap_or_else(PoisonError::into_inner).take();
    let changed = answer.is_some();
    if let Some((query, hits)) = answer {
        p.snippets.running = None;
        p.snippets.answered = Some(query);
        p.snippets.hits = hits;
    }
    if p.snippets.running.is_none() && pending(p) {
        start(s);
    }
    changed
}

fn start(s: &mut App) {
    let Some(state) = &s.command_palette else { return };
    let Some(query) = wanted(state).map(str::to_owned) else { return };
    let live_workspaces: HashSet<&str> = s.workspaces.iter().map(|w| w.id.as_str()).collect();
    let chats: HashMap<String, String> = s
        .sidebar
        .chats
        .iter()
        .filter(|c| !c.draft && c.workspace_id != "assistant" && live_workspaces.contains(c.workspace_id.as_str()))
        .map(|c| (c.id.clone(), c.workspace_id.clone()))
        .collect();
    let reader =
        MemoryReader::new(&s.paths.config_dir.join("memory"), MAIN_MEMORY_BUSY_TIMEOUT_MS, s.env.clock.clone());
    let stores = s.services.stores.clone();
    let (inbox, wake) = (state.snippets.inbox.clone(), s.services.wake.clone());
    let asked = query.clone();
    let spawned = std::thread::Builder::new().name("aiden-palette-chats".to_owned()).spawn(move || {
        // Chats whose workspace has memory off stay out, as they do for `recall_memory`.
        let (settings, local) = (stores.settings.load().ok(), stores.local.load().ok());
        let policy =
            crate::turns::generation::ConfigMemoryPolicy { settings_doc: settings.as_ref(), local_doc: local.as_ref() };
        let mut allowed: HashMap<&str, bool> = HashMap::new();
        let hits = reader.search_chat_messages(&asked, ASKED, |chat_id| {
            chats.get(chat_id).is_some_and(|workspace| {
                *allowed
                    .entry(workspace)
                    .or_insert_with(|| aiden_memory::memory_enabled_for_chat(&policy, None, Some(workspace)))
            })
        });
        // Best effort, like memory itself: a busy or damaged index only leaves the titles.
        *inbox.lock().unwrap_or_else(PoisonError::into_inner) = Some((asked, hits.unwrap_or_default()));
        wake.wake();
    });
    if let Some(p) = &mut s.command_palette {
        match spawned {
            Ok(_) => p.snippets.running = Some(query),
            Err(_) => p.snippets.answered = Some(query),
        }
    }
}
