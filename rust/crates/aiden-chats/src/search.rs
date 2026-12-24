//! Cross-workspace chat search, ranking, and copyable `aiden://chat/<id>` deep-link helpers
//! (`renderer/lib/command-palette-chat-search.ts`, `renderer/shared/deep-link.ts`).
//!
//! Only ordinary saved chats (`is_user_visible_chat`) belonging to an existing workspace are
//! openable in cross-workspace chat search and `aiden://` deep links. Temporary (Floating Quick
//! Chat), Assistant, Bot, feature-owned (e.g. Design Studio), and removed-workspace chats are
//! excluded.

use std::collections::{HashMap, HashSet};

use aiden_json::{Object, Value};
use aiden_shared::deep_link::{format_chat_deep_link, parse_chat_deep_link};
use aiden_shared::text_match::{MatchRange, match_item};
use aiden_shared::workspace_name::workspace_display_name;

use crate::contracts::is_user_visible_chat;
use crate::store::{ChatStore, ChatStoreError, DEFAULT_WORKSPACE_ID};

/// Display label shared by every hidden No workspace record in chat search (`NO_WORKSPACE_GROUP_LABEL`).
pub const NO_WORKSPACE_GROUP_LABEL: &str = "Chats";
/// Score for an exact (case-insensitive) chat ID match (`EXACT_ID_SCORE`).
pub const EXACT_ID_SCORE: u32 = 500;
/// Score for a 4+ character chat ID prefix match (`PREFIX_ID_SCORE`), below title matches.
pub const PREFIX_ID_SCORE: u32 = 180;
/// Minimum query length before a chat ID prefix matches (`MIN_ID_PREFIX_LENGTH`).
pub const MIN_ID_PREFIX_LENGTH: usize = 4;

/// Minimal workspace record needed to filter openable chats and label rows in cross-workspace search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSearchWorkspace {
    /// Workspace ID.
    pub id: String,
    /// Display name (ignored for hidden No workspace records, which always show `"Chats"`).
    pub name: String,
    /// Whether this record is a hidden No workspace folder (`noWorkspace: true`).
    pub no_workspace: bool,
}

/// Borrowed sort/match fields for one candidate row passed to [`rank_chat_search_results`].
#[derive(Debug, Clone, Copy)]
pub struct ChatSearchKey<'a> {
    /// Chat ID.
    pub id: &'a str,
    /// Chat title.
    pub title: &'a str,
    /// Persisted workspace ID.
    pub workspace_id: &'a str,
    /// Resolved workspace display label (`"Chats"` for hidden No workspace records).
    pub workspace_name: &'a str,
    /// Last updated / activity timestamp in epoch milliseconds.
    pub updated_at: f64,
}

/// One stored chat matched by [`ChatStore::search_regular_chats`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChatSearchRow {
    /// Chat ID.
    pub id: String,
    /// Chat title.
    pub title: String,
    /// Persisted workspace ID.
    pub workspace_id: String,
    /// Resolved workspace display label (`"Chats"` for hidden No workspace records).
    pub workspace_name: String,
    /// Last updated timestamp in epoch milliseconds.
    pub updated_at: f64,
    /// Raw metadata object from the chat index.
    pub meta: Object,
}

/// One ranked search hit paired with the matched title highlight ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedChatSearchHit<T> {
    /// Matched item.
    pub item: T,
    /// Highlight ranges within the chat title (empty when only workspace/ID/deep link matched).
    pub ranges: Vec<MatchRange>,
}

/// `persistedChatWorkspaceId`: normalizes an absent or empty `workspaceId` to `"default"`.
#[must_use]
pub fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> &str {
    workspace_id.filter(|s| !s.is_empty()).unwrap_or(DEFAULT_WORKSPACE_ID)
}

/// Resolves stable, path-free display names for every live workspace:
/// - Visible workspaces keep [`workspace_display_name`] (disambiguated only when two visible
///   workspaces share the same name).
/// - Hidden No workspace records all display as [`NO_WORKSPACE_GROUP_LABEL`] (`"Chats"`), never
///   their disambiguated internal IDs.
#[must_use]
pub fn workspace_search_names(workspaces: &[ChatSearchWorkspace]) -> HashMap<String, String> {
    let visible: Vec<(&str, &str)> =
        workspaces.iter().filter(|w| !w.no_workspace).map(|w| (w.id.as_str(), w.name.as_str())).collect();
    let mut names = HashMap::with_capacity(workspaces.len());
    for workspace in workspaces {
        if workspace.no_workspace {
            names.insert(workspace.id.clone(), NO_WORKSPACE_GROUP_LABEL.to_owned());
        } else {
            names.insert(
                workspace.id.clone(),
                workspace_display_name(&workspace.id, &workspace.name, visible.iter().copied()),
            );
        }
    }
    names
}

/// Whether `chat` is an ordinary saved chat in one of `live_workspace_ids`.
///
/// Rejects Temporary (`ephemeral: true`), Assistant (`workspaceId == "assistant"`), Bot (`botId`),
/// feature-owned (`owner`), and chats whose workspace was removed.
#[must_use]
pub fn is_openable_regular_chat(chat: &Object, live_workspace_ids: &HashSet<&str>) -> bool {
    if !is_user_visible_chat(chat) {
        return false;
    }
    let workspace_id = persisted_chat_workspace_id(chat.get("workspaceId").and_then(Value::as_str));
    live_workspace_ids.contains(workspace_id)
}

/// Returns the copyable `aiden://chat/<id>` deep link only for an ordinary saved chat in an
/// existing workspace (`formatCopyableChatDeepLink`).
#[must_use]
pub fn format_copyable_chat_deep_link(chat: Option<&Object>, has_workspace: bool) -> Option<String> {
    let chat = chat?;
    if !has_workspace || !is_user_visible_chat(chat) {
        return None;
    }
    let id = chat.get("id").and_then(Value::as_str)?;
    format_chat_deep_link(id)
}

/// Match score for an exact or 4+ character prefix chat ID query (`chatIdScore`).
#[must_use]
pub fn chat_id_score(chat_id: &str, trimmed_query: &str) -> u32 {
    if trimmed_query.is_empty() {
        return 0;
    }
    let lower_id = chat_id.to_lowercase();
    let lower_query = trimmed_query.to_lowercase();
    if lower_id == lower_query {
        return EXACT_ID_SCORE;
    }
    if lower_query.chars().count() >= MIN_ID_PREFIX_LENGTH && lower_id.starts_with(&lower_query) {
        return PREFIX_ID_SCORE;
    }
    0
}

/// Ranks cross-workspace chat rows (`rankChatPaletteResults`):
/// - Active-workspace chats rank ahead of other workspaces on equal match quality, then newest
///   `updated_at` first.
/// - Pasted `aiden://chat/<id>` deep links match that exact chat ID immediately.
/// - Queries match chat title, workspace display name, combined workspace + title words, and
///   exact or 4+ character chat ID prefix without making dates searchable.
#[must_use]
pub fn rank_chat_search_results<T: Clone>(
    items: &[T],
    query: &str,
    active_workspace_id: Option<&str>,
    key_of: impl Fn(&T) -> ChatSearchKey<'_>,
) -> Vec<RankedChatSearchHit<T>> {
    let mut ordered: Vec<&T> = items.iter().collect();
    ordered.sort_by(|left, right| {
        let lk = key_of(left);
        let rk = key_of(right);
        let left_active = u8::from(active_workspace_id != Some(lk.workspace_id));
        let right_active = u8::from(active_workspace_id != Some(rk.workspace_id));
        left_active.cmp(&right_active).then_with(|| rk.updated_at.total_cmp(&lk.updated_at))
    });

    let trimmed = query.trim();
    if trimmed.is_empty() {
        return ordered
            .into_iter()
            .map(|item| RankedChatSearchHit { item: item.clone(), ranges: Vec::new() })
            .collect();
    }

    if let Some(deep_link) = parse_chat_deep_link(trimmed) {
        return ordered
            .into_iter()
            .filter(|item| key_of(item).id == deep_link.chat_id)
            .map(|item| RankedChatSearchHit { item: item.clone(), ranges: Vec::new() })
            .collect();
    }

    let mut matched: Vec<(&T, Vec<MatchRange>, u32, usize)> = Vec::new();
    for (index, item) in ordered.into_iter().enumerate() {
        let key = key_of(item);
        let keywords: [&str; 1] = [key.workspace_name];
        let keyword_slice: &[&str] = if key.workspace_name.is_empty() { &[] } else { &keywords };
        let text_match = match_item(key.title, keyword_slice, trimmed);
        let id_score = chat_id_score(key.id, trimmed);
        let score = text_match.as_ref().map_or(0, |m| m.score).max(id_score);
        if score > 0 {
            matched.push((item, text_match.map(|m| m.ranges).unwrap_or_default(), score, index));
        }
    }

    matched.sort_by(|left, right| right.2.cmp(&left.2).then_with(|| left.3.cmp(&right.3)));
    matched.into_iter().map(|(item, ranges, _, _)| RankedChatSearchHit { item: item.clone(), ranges }).collect()
}

impl ChatStore {
    /// Lists ordinary saved chats (`is_user_visible_chat`) across every live workspace in
    /// `live_workspace_ids`, excluding Temporary, Assistant, Bot, feature-owned, and
    /// removed-workspace chats.
    pub fn list_openable_regular(&self, live_workspace_ids: &[&str]) -> Result<Vec<Object>, ChatStoreError> {
        let live: HashSet<&str> = live_workspace_ids.iter().copied().collect();
        Ok(self.list_regular(None)?.into_iter().filter(|chat| is_openable_regular_chat(chat, &live)).collect())
    }

    /// Whether `chat_id` refers to an existing ordinary saved chat in one of `live_workspace_ids`.
    pub fn is_openable_regular_chat_id(
        &self,
        chat_id: &str,
        live_workspace_ids: &[&str],
    ) -> Result<bool, ChatStoreError> {
        let live: HashSet<&str> = live_workspace_ids.iter().copied().collect();
        Ok(self.list_regular(None)?.iter().any(|chat| {
            chat.get("id").and_then(Value::as_str) == Some(chat_id) && is_openable_regular_chat(chat, &live)
        }))
    }

    /// Searches ordinary saved chats across all live `workspaces`, matching titles, workspace
    /// display names, exact/4+-character chat ID prefixes, and pasted `aiden://chat/<id>` links.
    pub fn search_regular_chats(
        &self,
        query: &str,
        workspaces: &[ChatSearchWorkspace],
        active_workspace_id: Option<&str>,
    ) -> Result<Vec<RankedChatSearchHit<ChatSearchRow>>, ChatStoreError> {
        let live_ids: Vec<&str> = workspaces.iter().map(|w| w.id.as_str()).collect();
        let workspace_names = workspace_search_names(workspaces);
        let rows: Vec<ChatSearchRow> = self
            .list_openable_regular(&live_ids)?
            .into_iter()
            .filter_map(|meta| {
                let id = meta.get("id").and_then(Value::as_str)?.to_owned();
                let title = meta.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
                let workspace_id =
                    persisted_chat_workspace_id(meta.get("workspaceId").and_then(Value::as_str)).to_owned();
                let workspace_name = workspace_names.get(&workspace_id).cloned().unwrap_or_default();
                let updated_at = meta
                    .get("updatedAt")
                    .and_then(Value::as_f64)
                    .or_else(|| meta.get("createdAt").and_then(Value::as_f64))
                    .unwrap_or(0.0);
                Some(ChatSearchRow { id, title, workspace_id, workspace_name, updated_at, meta })
            })
            .collect();
        Ok(rank_chat_search_results(&rows, query, active_workspace_id, |row| ChatSearchKey {
            id: &row.id,
            title: &row.title,
            workspace_id: &row.workspace_id,
            workspace_name: &row.workspace_name,
            updated_at: row.updated_at,
        }))
    }
}
