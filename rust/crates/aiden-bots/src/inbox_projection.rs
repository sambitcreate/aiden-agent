//! Bounded Bot inbox projection: `main/services/bot-inbox-projection.ts`
//! and `main/services/bot-canonical-chat.ts`.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use aiden_shared::js::trim as js_trim;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use icu_normalizer::ComposingNormalizer;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::js_regex::js_regex;
use crate::types::BotDefinition;

/// Projection bounds matching `BOT_INBOX_PROJECTION_LIMITS`.
pub const BOT_INBOX_LIMIT_BOT_COUNT: usize = 256;
/// Maximum projected favorites.
pub const BOT_INBOX_LIMIT_FAVORITE_COUNT: usize = 20;
/// Maximum chat metadata index entries.
pub const BOT_INBOX_LIMIT_INDEX_ENTRIES: usize = 20_000;
/// Default page size.
pub const BOT_INBOX_LIMIT_DEFAULT_PAGE_SIZE: usize = 30;
/// Maximum page size.
pub const BOT_INBOX_LIMIT_PAGE_SIZE: usize = 50;
/// Maximum search candidates scanned per call.
pub const BOT_INBOX_LIMIT_SEARCH_CANDIDATES: usize = 200;
/// Maximum query Unicode scalar values.
pub const BOT_INBOX_LIMIT_QUERY_SCALARS: usize = 200;
/// Maximum query UTF-8 bytes.
pub const BOT_INBOX_LIMIT_QUERY_BYTES: usize = 800;
/// Maximum title Unicode scalar values.
pub const BOT_INBOX_LIMIT_TITLE_SCALARS: usize = 1_024;
/// Maximum preview Unicode scalar values.
pub const BOT_INBOX_LIMIT_PREVIEW_SCALARS: usize = 500;
/// Maximum cursor characters.
pub const BOT_INBOX_LIMIT_CURSOR_CHARS: usize = 128;
/// Maximum serialized response bytes.
pub const BOT_INBOX_LIMIT_RESPONSE_BYTES: usize = 256 * 1_024;

/// Projection error (`BotInboxProjectionError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BotInboxProjectionError(pub String);

impl BotInboxProjectionError {
    /// Default generic message.
    pub fn generic() -> Self {
        Self("The Bot inbox could not be projected safely.".to_owned())
    }
}

/// Canonical Bot chat candidate.
pub trait CanonicalBotChatCandidate {
    /// Chat id.
    fn chat_id(&self) -> &str;
    /// Creation timestamp (ms).
    fn created_at(&self) -> i64;
    /// Last update timestamp (ms).
    fn updated_at(&self) -> i64;
}

/// Choose one persistent chat for a Bot without deleting legacy duplicates.
pub fn select_canonical_bot_chat<C: CanonicalBotChatCandidate>(chats: &[C]) -> Option<&C> {
    let mut selected: Option<&C> = None;
    for candidate in chats {
        let better = match selected {
            None => true,
            Some(sel) => {
                candidate.updated_at() > sel.updated_at()
                    || (candidate.updated_at() == sel.updated_at()
                        && (candidate.created_at() > sel.created_at()
                            || (candidate.created_at() == sel.created_at() && candidate.chat_id() < sel.chat_id())))
            }
        };
        if better {
            selected = Some(candidate);
        }
    }
    selected
}

/// Indexed chat metadata input to inbox projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInboxChatMeta {
    /// Chat id.
    pub id: String,
    /// Title.
    pub title: String,
    /// Owning Bot id (if any).
    pub bot_id: Option<String>,
    /// Feature owner (e.g. `design-project`); if `Some`, chat surface is not `"bot"`.
    pub has_feature_owner: bool,
    /// Creation timestamp (ms).
    pub created_at: i64,
    /// Last update timestamp (ms).
    pub updated_at: i64,
    /// Optional bounded precomputed preview.
    pub preview: Option<String>,
}

/// Activity state of a Bot conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInboxBatchItem {
    /// Chat id.
    pub chat_id: String,
    /// Authoritative activity state string (`"idle" | "queued" | "running" | "reconciling" | "waiting_for_approval"`).
    pub activity_state: String,
    /// Whether the user can respond to an approval.
    pub can_respond_to_approval: bool,
    /// Optional precomputed preview.
    pub preview: Option<String>,
}

/// One requested chat in `project_batch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInboxBatchRequestItem {
    /// Chat id.
    pub chat_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Updated timestamp (ms).
    pub updated_at: i64,
    /// Optional bounded preview.
    pub preview: Option<String>,
}

/// Query parameters for `BotInboxProjectionService::list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotInboxQuery {
    /// Optional search query.
    pub query: Option<String>,
    /// Optional Bot id filter.
    pub bot_id: Option<String>,
    /// Optional page size (1..=50, default 30).
    pub limit: Option<usize>,
    /// Optional opaque keyset cursor.
    pub cursor: Option<String>,
}

/// Projected Bot conversation item (`AidenRemoteBotConversationItem`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInboxConversationItem {
    /// Chat id.
    pub chat_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Sanitized title.
    pub title: String,
    /// Optional sanitized preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Activity state.
    pub activity_state: String,
    /// Whether approval response is enabled.
    pub can_respond_to_approval: bool,
    /// ISO-8601 UTC created timestamp.
    pub created_at: String,
    /// ISO-8601 UTC updated timestamp.
    pub updated_at: String,
    /// Stable revision hash.
    pub revision: String,
}

/// Projected page (`AidenRemoteBotConversationPage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInboxConversationPage {
    /// Conversations on this page.
    pub conversations: Vec<BotInboxConversationItem>,
    /// Optional continuation cursor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Dependencies for `BotInboxProjectionService`.
pub struct BotInboxProjectionDeps {
    /// List all Bots (including archived).
    pub list_bots: Box<dyn Fn() -> Result<Vec<BotDefinition>, String> + Send + Sync>,
    /// List indexed chat metadata without hydrating payloads.
    pub list_chat_metadata: Box<dyn Fn() -> Result<Vec<BotInboxChatMeta>, String> + Send + Sync>,
    /// Bounded batch lookup of previews and authoritative activity.
    pub project_batch: Box<dyn Fn(&[BotInboxBatchRequestItem]) -> Result<Vec<BotInboxBatchItem>, String> + Send + Sync>,
}

fn safe_chat_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn safe_bot_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_safe_timestamp(v: i64) -> bool {
    (0..=8_640_000_000_000_000).contains(&v)
}

fn digest_b64url(value: &str) -> String {
    let mut h = Sha256::new();
    h.update(value.as_bytes());
    URL_SAFE_NO_PAD.encode(h.finalize())
}

fn scalar_prefix(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn normalized_search_text(s: &str) -> String {
    let norm = ComposingNormalizer::new_nfkc();
    norm.normalize(s).to_lowercase()
}

/// `new Date(ms).toISOString()`: always three fraction digits, which phones parse.
pub(crate) fn iso_date_time(ms: i64) -> String {
    let at = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let (year, month, day) = (at.year(), u8::from(at.month()), at.day());
    let (hour, minute, second, millisecond) = (at.hour(), at.minute(), at.second(), at.millisecond());
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millisecond:03}Z")
}

fn base36_encode(mut n: u64) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap_or_default()
}

fn base36_decode(s: &str) -> Option<i64> {
    if s.is_empty() || s.len() > 11 {
        return None;
    }
    let mut val: u64 = 0;
    for b in s.bytes() {
        let d = match b {
            b'0'..=b'9' => u64::from(b - b'0'),
            b'a'..=b'z' => u64::from(b - b'a') + 10,
            _ => return None,
        };
        val = val.checked_mul(36)?.checked_add(d)?;
    }
    // `Number.isSafeInteger`.
    i64::try_from(val).ok().filter(|value| *value <= 9_007_199_254_740_991)
}

/// Redact paths, links, and credentials from ambient inbox text (`sanitizeBotInboxText`).
pub fn sanitize_bot_inbox_text(value: Option<&str>, maximum_scalars: usize) -> String {
    static PATTERNS: OnceLock<[(Regex, &'static str); 6]> = OnceLock::new();
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            (
                js_regex(r"\b(?:authorization|proxy-authorization)\s*:\s*[^\s,;]+(?:\s+[^\s,;]+)?", true),
                "[private]",
            ),
            (
                js_regex(
                    r"\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|password)\s*[:=]\s*[^\s,;]+",
                    true,
                ),
                "[private]",
            ),
            (
                js_regex(r"\b(?:sk|rk|pk|ghp|github_pat|xox[baprs])[-_][A-Za-z0-9_-]{8,}\b", false),
                "[private]",
            ),
            (js_regex(r"\b(?:https?|file)://[^\s<>()]+", true), "[link]"),
            (js_regex(r"(?:^|\s)(?:\.{0,2}/|~/|/)[^\s<>()]+", false), "[file]"),
            (js_regex(r"(?:^|\s)(?:[A-Za-z]:\\|\\\\)[^\s<>()]+", false), "[file]"),
        ]
    });

    let Some(raw) = value else { return String::new() };
    let mut text: String = raw
        .chars()
        .take(maximum_scalars.saturating_mul(8).min(8_192))
        .map(|c| if (c <= '\u{1f}' && !matches!(c, '\t' | '\n' | '\r')) || c == '\u{7f}' { ' ' } else { c })
        .collect();
    for (pattern, label) in patterns {
        text = pattern
            .replace_all(&text, |found: &regex::Captures<'_>| {
                // A path match takes the space before it.
                format!("{}{label}", if found[0].starts_with(' ') { " " } else { "" })
            })
            .into_owned();
    }
    let text = SPACES.get_or_init(|| js_regex(r"\s+", false)).replace_all(&text, " ");
    scalar_prefix(js_trim(&text), maximum_scalars)
}

/// Join indexed previews with the activity batch (`mergeBotInboxActivityPreviews`).
pub fn merge_bot_inbox_activity_previews(
    request: &[BotInboxBatchRequestItem],
    activities: &[BotInboxBatchItem],
) -> Vec<BotInboxBatchItem> {
    let previews: HashMap<&str, Option<&str>> =
        request.iter().map(|r| (r.chat_id.as_str(), r.preview.as_deref())).collect();
    activities
        .iter()
        .map(|a| {
            let mut out = a.clone();
            if let Some(Some(p)) = previews.get(a.chat_id.as_str())
                && !p.is_empty()
            {
                out.preview = Some((*p).to_owned());
            }
            out
        })
        .collect()
}

/// Preserve favorite order while dropping unknown, duplicate, or excess entries (`projectBotFavoriteOrder`).
pub fn project_bot_favorite_order(stored_bot_ids: &[&str], bots: &[BotDefinition]) -> Vec<String> {
    let active: HashSet<&str> =
        bots.iter().take(BOT_INBOX_LIMIT_BOT_COUNT).filter(|b| safe_bot_id(&b.id)).map(|b| b.id.as_str()).collect();
    let mut seen = HashSet::new();
    let mut projected = Vec::new();
    for &id in stored_bot_ids {
        if projected.len() >= BOT_INBOX_LIMIT_FAVORITE_COUNT || !active.contains(id) || !seen.insert(id) {
            continue;
        }
        projected.push(id.to_owned());
    }
    projected
}

#[derive(Clone)]
struct IndexedBotChat {
    chat_id: String,
    bot_id: String,
    title: String,
    created_at: i64,
    updated_at: i64,
    tie_breaker: String,
    preview: Option<String>,
}

impl CanonicalBotChatCandidate for IndexedBotChat {
    fn chat_id(&self) -> &str {
        &self.chat_id
    }
    fn created_at(&self) -> i64 {
        self.created_at
    }
    fn updated_at(&self) -> i64 {
        self.updated_at
    }
}

struct BotSearchIdentity {
    name: String,
    purpose: String,
}

struct CursorBoundary {
    updated_at: i64,
    tie_breaker: String,
}

fn scope_digest(query: &str, bot_id: Option<&str>) -> String {
    let payload = json!({ "query": query, "botId": bot_id }).to_string();
    digest_b64url(&payload).chars().take(22).collect()
}

fn encode_cursor(item: &IndexedBotChat, scope: &str) -> String {
    format!("bi1.{}.{}.{scope}", base36_encode(item.updated_at as u64), item.tie_breaker)
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn parse_cursor(value: Option<&str>, expected_scope: &str) -> Result<Option<CursorBoundary>, BotInboxProjectionError> {
    static RE_CURSOR: OnceLock<Regex> = OnceLock::new();
    let Some(raw) = value else { return Ok(None) };
    if raw.len() > BOT_INBOX_LIMIT_CURSOR_CHARS {
        return Err(BotInboxProjectionError("The Bot inbox cursor is invalid.".into()));
    }
    let re = RE_CURSOR
        .get_or_init(|| Regex::new(r"^bi1\.([0-9a-z]{1,11})\.([A-Za-z0-9_-]{43})\.([A-Za-z0-9_-]{22})$").expect("re"));
    let Some(caps) = re.captures(raw) else {
        return Err(BotInboxProjectionError("The Bot inbox cursor is invalid.".into()));
    };
    if &caps[3] != expected_scope {
        return Err(BotInboxProjectionError("The Bot inbox cursor is invalid.".into()));
    }
    let Some(updated_at) = base36_decode(&caps[1]) else {
        return Err(BotInboxProjectionError("The Bot inbox cursor is invalid.".into()));
    };
    Ok(Some(CursorBoundary { updated_at, tie_breaker: caps[2].to_owned() }))
}

fn is_after_cursor(item: &IndexedBotChat, cursor: &CursorBoundary) -> bool {
    item.updated_at < cursor.updated_at
        || (item.updated_at == cursor.updated_at && item.tie_breaker < cursor.tie_breaker)
}

fn conversation_revision(item: &IndexedBotChat) -> String {
    let payload = json!({
        "id": item.chat_id,
        "botId": item.bot_id,
        "title": item.title,
        "createdAt": item.created_at,
        "updatedAt": item.updated_at,
    })
    .to_string();
    format!("chat_{}", digest_b64url(&payload))
}

fn validate_activity(item: &BotInboxBatchItem) -> Result<(), BotInboxProjectionError> {
    match item.activity_state.as_str() {
        "waiting_for_approval" => Ok(()),
        "idle" | "queued" | "running" | "reconciling" => {
            if item.can_respond_to_approval {
                Err(BotInboxProjectionError::generic())
            } else {
                Ok(())
            }
        }
        _ => Err(BotInboxProjectionError::generic()),
    }
}

/// Bounded Bot inbox projection service (`createBotInboxProjectionService`).
pub struct BotInboxProjectionService {
    deps: BotInboxProjectionDeps,
}

impl BotInboxProjectionService {
    /// Create a new projection service.
    pub fn new(deps: BotInboxProjectionDeps) -> Self {
        Self { deps }
    }

    /// Project one bounded page of Bot conversations.
    pub fn list(&self, input: &BotInboxQuery) -> Result<BotInboxConversationPage, BotInboxProjectionError> {
        let query = match input.query.as_deref() {
            None => String::new(),
            Some(q) => {
                if q.chars().count() > BOT_INBOX_LIMIT_QUERY_SCALARS || q.len() > BOT_INBOX_LIMIT_QUERY_BYTES {
                    return Err(BotInboxProjectionError("The Bot inbox search is invalid.".into()));
                }
                normalized_search_text(js_trim(q))
            }
        };
        let bot_filter = match input.bot_id.as_deref() {
            None => None,
            Some(id) => {
                if !safe_bot_id(id) {
                    return Err(BotInboxProjectionError("The Bot inbox filter is invalid.".into()));
                }
                Some(id)
            }
        };
        let limit = match input.limit {
            None => BOT_INBOX_LIMIT_DEFAULT_PAGE_SIZE,
            Some(l) if (1..=BOT_INBOX_LIMIT_PAGE_SIZE).contains(&l) => l,
            Some(_) => return Err(BotInboxProjectionError("The Bot inbox page size is invalid.".into())),
        };
        let scope = scope_digest(&query, bot_filter);
        let cursor = parse_cursor(input.cursor.as_deref(), &scope)?;

        let bot_list = (self.deps.list_bots)().map_err(|_| BotInboxProjectionError::generic())?;
        let metadata = (self.deps.list_chat_metadata)().map_err(|_| BotInboxProjectionError::generic())?;

        if bot_list.len() > BOT_INBOX_LIMIT_BOT_COUNT {
            return Err(BotInboxProjectionError("The Bot inbox contains too many Bots.".into()));
        }
        let mut bots = HashMap::new();
        for b in &bot_list {
            if !safe_bot_id(&b.id) || bots.contains_key(&b.id) {
                continue;
            }
            bots.insert(
                b.id.clone(),
                BotSearchIdentity {
                    name: normalized_search_text(&sanitize_bot_inbox_text(
                        Some(&b.name),
                        BOT_INBOX_LIMIT_TITLE_SCALARS,
                    )),
                    purpose: normalized_search_text(&sanitize_bot_inbox_text(
                        b.description.as_deref(),
                        BOT_INBOX_LIMIT_PREVIEW_SCALARS,
                    )),
                },
            );
        }
        if let Some(bf) = bot_filter
            && !bots.contains_key(bf)
        {
            return Ok(BotInboxConversationPage { conversations: Vec::new(), next_cursor: None });
        }

        if metadata.len() > BOT_INBOX_LIMIT_INDEX_ENTRIES {
            return Err(BotInboxProjectionError("The Bot inbox is too large to project safely.".into()));
        }

        let mut raw_candidates = Vec::new();
        for c in &metadata {
            let Some(ref bid) = c.bot_id else { continue };
            if c.has_feature_owner
                || !bots.contains_key(bid)
                || bot_filter.is_some_and(|bf| bf != bid)
                || !safe_chat_id(&c.id)
                || !safe_bot_id(bid)
                || !is_safe_timestamp(c.created_at)
                || !is_safe_timestamp(c.updated_at)
                || c.updated_at < c.created_at
            {
                continue;
            }
            raw_candidates.push(IndexedBotChat {
                chat_id: c.id.clone(),
                bot_id: bid.clone(),
                title: c.title.clone(),
                created_at: c.created_at,
                updated_at: c.updated_at,
                tie_breaker: digest_b64url(&c.id),
                preview: c.preview.clone(),
            });
        }

        raw_candidates.sort_by(|l, r| r.updated_at.cmp(&l.updated_at).then_with(|| r.tie_breaker.cmp(&l.tie_breaker)));

        let mut by_bot: HashMap<&str, Vec<&IndexedBotChat>> = HashMap::new();
        for c in &raw_candidates {
            by_bot.entry(c.bot_id.as_str()).or_default().push(c);
        }
        let canonical_ids: HashSet<String> = by_bot
            .values()
            .filter_map(|entries| {
                let owned: Vec<IndexedBotChat> = entries.iter().map(|e| (*e).clone()).collect();
                select_canonical_bot_chat(&owned).map(|c| c.chat_id.clone())
            })
            .collect();

        let after_cursor: Vec<IndexedBotChat> = raw_candidates
            .into_iter()
            .filter(|c| canonical_ids.contains(&c.chat_id))
            .filter(|c| cursor.as_ref().is_none_or(|cur| is_after_cursor(c, cur)))
            .collect();

        let candidate_limit = if query.is_empty() { limit } else { BOT_INBOX_LIMIT_SEARCH_CANDIDATES };
        let candidates: Vec<IndexedBotChat> = after_cursor.iter().take(candidate_limit).cloned().collect();
        if candidates.is_empty() {
            return Ok(BotInboxConversationPage { conversations: Vec::new(), next_cursor: None });
        }

        let req_items: Vec<BotInboxBatchRequestItem> = candidates
            .iter()
            .map(|c| BotInboxBatchRequestItem {
                chat_id: c.chat_id.clone(),
                bot_id: c.bot_id.clone(),
                updated_at: c.updated_at,
                preview: c.preview.clone(),
            })
            .collect();
        let batch_values = (self.deps.project_batch)(&req_items).map_err(|_| BotInboxProjectionError::generic())?;
        if batch_values.len() > candidates.len() {
            return Err(BotInboxProjectionError::generic());
        }
        let requested_ids: HashSet<&str> = candidates.iter().map(|c| c.chat_id.as_str()).collect();
        let mut batch_map: HashMap<String, BotInboxBatchItem> = HashMap::new();
        for v in batch_values {
            if !safe_chat_id(&v.chat_id)
                || !requested_ids.contains(v.chat_id.as_str())
                || batch_map.contains_key(&v.chat_id)
            {
                return Err(BotInboxProjectionError::generic());
            }
            validate_activity(&v)?;
            batch_map.insert(v.chat_id.clone(), v);
        }
        if batch_map.len() != candidates.len() {
            return Err(BotInboxProjectionError::generic());
        }

        let matching: Vec<&IndexedBotChat> = if query.is_empty() {
            candidates.iter().collect()
        } else {
            candidates
                .iter()
                .filter(|item| {
                    let identity = &bots[&item.bot_id];
                    let title = normalized_search_text(&sanitize_bot_inbox_text(
                        Some(&item.title),
                        BOT_INBOX_LIMIT_TITLE_SCALARS,
                    ));
                    let preview = normalized_search_text(&sanitize_bot_inbox_text(
                        batch_map.get(&item.chat_id).and_then(|b| b.preview.as_deref()),
                        BOT_INBOX_LIMIT_PREVIEW_SCALARS,
                    ));
                    identity.name.contains(&query)
                        || identity.purpose.contains(&query)
                        || title.contains(&query)
                        || preview.contains(&query)
                })
                .collect()
        };

        let selected: Vec<&IndexedBotChat> = matching.iter().take(limit).copied().collect();
        let conversations: Vec<BotInboxConversationItem> = selected
            .iter()
            .map(|item| {
                let batch = &batch_map[&item.chat_id];
                let title = sanitize_bot_inbox_text(Some(&item.title), BOT_INBOX_LIMIT_TITLE_SCALARS);
                let prev = sanitize_bot_inbox_text(batch.preview.as_deref(), BOT_INBOX_LIMIT_PREVIEW_SCALARS);
                BotInboxConversationItem {
                    chat_id: item.chat_id.clone(),
                    bot_id: item.bot_id.clone(),
                    title,
                    preview: if prev.is_empty() { None } else { Some(prev) },
                    activity_state: batch.activity_state.clone(),
                    can_respond_to_approval: batch.can_respond_to_approval,
                    created_at: iso_date_time(item.created_at),
                    updated_at: iso_date_time(item.updated_at),
                    revision: conversation_revision(item),
                }
            })
            .collect();

        let scanned_to = candidates.last();
        let has_more = matching.len() > selected.len() || after_cursor.len() > candidates.len();
        if selected.is_empty()
            && has_more
            && let Some(last) = scanned_to
        {
            return Ok(BotInboxConversationPage {
                conversations: Vec::new(),
                next_cursor: Some(encode_cursor(last, &scope)),
            });
        }

        // Bounded response serialization
        let mut retained = conversations;
        while !retained.is_empty() {
            let last = selected[retained.len() - 1];
            let next_cursor =
                if has_more || retained.len() < selected.len() { Some(encode_cursor(last, &scope)) } else { None };
            let page = BotInboxConversationPage { conversations: retained.clone(), next_cursor };
            let bytes = serde_json::to_string(&page).map(|s| s.len()).unwrap_or(usize::MAX);
            if bytes <= BOT_INBOX_LIMIT_RESPONSE_BYTES {
                return Ok(page);
            }
            retained.pop();
        }
        if let Some(first) = selected.first() {
            return Ok(BotInboxConversationPage {
                conversations: Vec::new(),
                next_cursor: Some(encode_cursor(first, &scope)),
            });
        }
        Ok(BotInboxConversationPage { conversations: Vec::new(), next_cursor: None })
    }
}
