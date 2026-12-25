//! `renderer/lib/slash-command-core.ts`: slash and skill palette sessions, parsing, ranking,
//! keyboard selection, and the selected-skill and failed-send reconciliation helpers.
//!
//! Draft offsets (`token_start`, `token_end`, carets) are UTF-8 byte offsets into the draft;
//! the TypeScript uses UTF-16 units. They agree on ASCII drafts.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::LazyLock;

use aiden_shared::js::{is_js_whitespace, trim};
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

use crate::catalog::{
    SLASH_COMMANDS, SLASH_LIMITS, SkillCatalogEntry, SkillInvocationV1, SlashCommandArgument, SlashCommandDefinition,
};

/// A skill chosen in the composer, bound to the workspace it was picked in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedSkillInvocation {
    /// The workspace.
    pub workspace_id: String,
    /// The opaque reference.
    pub invocation: SkillInvocationV1,
}

/// `SelectedSkillComposerState`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SelectedSkillComposerState {
    /// The chosen skill.
    pub selected: Option<SelectedSkillInvocation>,
    /// Bumped on every accepted change.
    pub revision: u64,
}

/// `SelectedSkillComposerAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedSkillComposerAction {
    /// A palette choice.
    Select(SelectedSkillInvocation),
    /// A taken-back prompt's skill returns, unless another was chosen meanwhile.
    Restore(SelectedSkillInvocation),
    /// The chip was removed.
    Remove,
    /// A send took the skill optimistically.
    SendStarted {
        /// The revision the send captured.
        submitted_revision: u64,
    },
    /// The send failed: restore its skill unless the composer moved on.
    SendFailed {
        /// The revision after the optimistic clear.
        optimistic_revision: u64,
        /// The skill the send carried.
        submitted: Option<SelectedSkillInvocation>,
    },
    /// The send was accepted.
    SendSucceeded {
        /// The revision the send captured.
        submitted_revision: u64,
    },
}

/// Keeps a skill attached to exactly one accepted message, without erasing a replacement.
pub fn selected_skill_composer_reducer(
    state: &SelectedSkillComposerState,
    action: SelectedSkillComposerAction,
) -> SelectedSkillComposerState {
    let next = |selected| SelectedSkillComposerState { selected, revision: state.revision + 1 };
    match action {
        SelectedSkillComposerAction::Select(selected) => next(Some(selected)),
        SelectedSkillComposerAction::Restore(_) if state.selected.is_some() => state.clone(),
        SelectedSkillComposerAction::Restore(selected) => next(Some(selected)),
        SelectedSkillComposerAction::Remove => next(None),
        SelectedSkillComposerAction::SendStarted { submitted_revision }
        | SelectedSkillComposerAction::SendSucceeded { submitted_revision } => {
            if submitted_revision == state.revision {
                next(None)
            } else {
                state.clone()
            }
        }
        SelectedSkillComposerAction::SendFailed { optimistic_revision, submitted } => {
            if optimistic_revision == state.revision { next(submitted) } else { state.clone() }
        }
    }
}

/// Where the workspace's skill catalog stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillCatalogState {
    /// Still loading.
    Loading,
    /// Failed to load.
    Error,
    /// Loaded.
    Ready,
}

/// `SelectedSkillStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedSkillStatus<'a> {
    /// The exact skill is available.
    Valid(&'a SkillCatalogEntry),
    /// Still checking.
    Checking(String),
    /// It cannot be used; the reason is shown.
    Invalid(String),
}

/// Revalidate a selected skill by exact opaque id and workspace, never rebinding it.
pub fn selected_skill_status<'a>(
    selected: &SelectedSkillInvocation,
    current_workspace_id: Option<&str>,
    catalog: Option<&'a [SkillCatalogEntry]>,
    catalog_state: SkillCatalogState,
) -> SelectedSkillStatus<'a> {
    if current_workspace_id.is_none_or(|current| current.is_empty() || current != selected.workspace_id) {
        return SelectedSkillStatus::Invalid("This skill belongs to a different workspace.".into());
    }
    match catalog_state {
        SkillCatalogState::Error => {
            return SelectedSkillStatus::Invalid("This skill could not be verified. Remove or replace it.".into());
        }
        SkillCatalogState::Loading => {
            return SelectedSkillStatus::Checking("Checking skill availability\u{2026}".into());
        }
        SkillCatalogState::Ready => {}
    }
    let exact = catalog
        .and_then(|catalog| catalog.iter().find(|entry| entry.invocation_id == selected.invocation.invocation_id));
    match exact {
        Some(entry) if entry.available => SelectedSkillStatus::Valid(entry),
        Some(entry) => SelectedSkillStatus::Invalid(
            entry.unavailable_reason.clone().unwrap_or_else(|| "This skill is currently unavailable.".into()),
        ),
        None => SelectedSkillStatus::Invalid("This skill changed or is no longer available.".into()),
    }
}

/// After a successful send, the attachments added while it was starting.
pub fn successful_send_attachment_remainder<T: Clone>(
    current: &[T],
    submitted: &[T],
    unchanged: bool,
    id: impl Fn(&T) -> &str,
) -> Vec<T> {
    if unchanged {
        return Vec::new();
    }
    let submitted: BTreeSet<&str> = submitted.iter().map(&id).collect();
    current.iter().filter(|item| !submitted.contains(id(item))).cloned().collect()
}

/// Restores a rejected send without overwriting a draft written for the next turn.
pub fn failed_send_draft(submitted: &str, current: &str) -> String {
    if current.is_empty() {
        return submitted.to_owned();
    }
    if submitted.is_empty() || current == submitted {
        return current.to_owned();
    }
    format!("{submitted}\n\n{current}")
}

/// Restores rejected attachments ahead of newer selections, deduplicated by durable id.
pub fn failed_send_attachments<T: Clone>(submitted: &[T], current: &[T], id: impl Fn(&T) -> &str) -> Vec<T> {
    let mut seen = BTreeSet::new();
    submitted.iter().chain(current).filter(|item| seen.insert(id(item).to_owned())).cloned().collect()
}

/// `SlashSessionTracker`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SlashSessionTracker {
    /// Bumped when a new trigger token starts.
    pub epoch: u64,
    /// A trigger token leads the draft.
    pub active: bool,
    /// That token.
    pub token: Option<String>,
    /// The epoch Escape dismissed.
    pub dismissed_epoch: Option<u64>,
}

/// `SlashTriggerInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashTriggerInput<'a> {
    /// The draft.
    pub draft: &'a str,
    /// Selection start (byte offset).
    pub selection_start: usize,
    /// Selection end (byte offset).
    pub selection_end: usize,
    /// An IME composition is active.
    pub composing: bool,
    /// The tracker (derived from the draft when absent).
    pub tracker: Option<&'a SlashSessionTracker>,
}

/// Which palette a session opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashSessionKind {
    /// `/` commands.
    Command,
    /// `$` skills.
    Skill,
}

/// `SlashSession`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashSession {
    /// Commands or skills.
    pub kind: SlashSessionKind,
    /// `/` or `$`.
    pub trigger: char,
    /// Token start (byte offset).
    pub token_start: usize,
    /// Token end (byte offset).
    pub token_end: usize,
    /// The token, trigger included.
    pub token: String,
    /// The token without its trigger.
    pub query: String,
    /// Exact text after the token.
    pub argument: String,
    /// `epoch:token`.
    pub session_key: String,
}

/// A ranked palette row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashResult<'a> {
    /// A command.
    Command {
        /// DOM-safe option id.
        id: String,
        /// The command.
        command: &'a SlashCommandDefinition,
        /// Rank score.
        score: u32,
    },
    /// A skill.
    Skill {
        /// DOM-safe option id.
        id: String,
        /// The skill.
        skill: &'a SkillCatalogEntry,
        /// Rank score.
        score: u32,
    },
}

impl SlashResult<'_> {
    /// The option id.
    pub fn id(&self) -> &str {
        match self {
            Self::Command { id, .. } | Self::Skill { id, .. } => id,
        }
    }

    /// The rank score.
    pub fn score(&self) -> u32 {
        match self {
            Self::Command { score, .. } | Self::Skill { score, .. } => *score,
        }
    }
}

/// Keyboard direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Down / next.
    Next,
    /// Up / previous.
    Previous,
}

/// Move the selection by one, wrapping.
pub fn move_slash_selection_id<'a>(ids: &[&'a str], current: Option<&str>, direction: Direction) -> Option<&'a str> {
    let first_or_last = || if direction == Direction::Next { ids.first() } else { ids.last() };
    let Some(index) = current.and_then(|current| ids.iter().position(|id| *id == current)) else {
        return first_or_last().copied();
    };
    let len = ids.len();
    let next = match direction {
        Direction::Next => (index + 1) % len,
        Direction::Previous => (index + len - 1) % len,
    };
    ids.get(next).copied()
}

/// Move the selection by a page, clamped.
pub fn page_slash_selection_id<'a>(
    ids: &[&'a str],
    current: Option<&str>,
    direction: Direction,
    page_size: usize,
) -> Option<&'a str> {
    let first_or_last = || if direction == Direction::Next { ids.first() } else { ids.last() };
    let Some(index) = current.and_then(|current| ids.iter().position(|id| *id == current)) else {
        return first_or_last().copied();
    };
    let next = match direction {
        Direction::Next => (index + page_size).min(ids.len().saturating_sub(1)),
        Direction::Previous => index.saturating_sub(page_size),
    };
    ids.get(next).copied()
}

/// Default page size for PgUp/PgDn.
pub const SLASH_PAGE_SIZE: usize = 8;

fn selectable_ids<'r>(results: &'r [SlashResult<'_>], selectable: impl Fn(&SlashResult<'_>) -> bool) -> Vec<&'r str> {
    results.iter().filter(|result| selectable(result)).map(SlashResult::id).collect()
}

/// [`move_slash_selection_id`] over the selectable results.
pub fn move_slash_selection<'r>(
    results: &'r [SlashResult<'_>],
    current: Option<&str>,
    direction: Direction,
    selectable: impl Fn(&SlashResult<'_>) -> bool,
) -> Option<&'r str> {
    move_slash_selection_id(&selectable_ids(results, selectable), current, direction)
}

/// [`page_slash_selection_id`] over the selectable results.
pub fn page_slash_selection<'r>(
    results: &'r [SlashResult<'_>],
    current: Option<&str>,
    direction: Direction,
    selectable: impl Fn(&SlashResult<'_>) -> bool,
    page_size: usize,
) -> Option<&'r str> {
    page_slash_selection_id(&selectable_ids(results, selectable), current, direction, page_size)
}

struct FirstToken<'a> {
    start: usize,
    end: usize,
    token: &'a str,
    trigger: char,
}

fn first_token(draft: &str) -> Option<FirstToken<'_>> {
    let (start, trigger) = draft.char_indices().find(|(_, c)| !is_js_whitespace(*c))?;
    if trigger != '/' && trigger != '$' {
        return None;
    }
    let end = draft[start..]
        .char_indices()
        .find(|(_, c)| is_js_whitespace(*c))
        .map_or(draft.len(), |(offset, _)| start + offset);
    let token = &draft[start..end];
    // A second slash makes the word a path such as /tmp/build.sh or $HOME/notes.
    if token[trigger.len_utf8()..].contains('/') {
        return None;
    }
    Some(FirstToken { start, end, token, trigger })
}

/// Follow the leading trigger token across edits.
pub fn update_slash_session_tracker(previous: Option<&SlashSessionTracker>, draft: &str) -> SlashSessionTracker {
    let prior = previous.cloned().unwrap_or_default();
    let Some(parsed) = first_token(draft) else {
        return SlashSessionTracker { active: false, token: None, ..prior };
    };
    if !prior.active || prior.token.as_deref() != Some(parsed.token) {
        return SlashSessionTracker {
            epoch: prior.epoch + 1,
            active: true,
            token: Some(parsed.token.to_owned()),
            dismissed_epoch: None,
        };
    }
    SlashSessionTracker { active: true, token: Some(parsed.token.to_owned()), ..prior }
}

/// The state an async slash action captured, checked before it commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashActionSnapshot {
    /// The draft.
    pub draft: String,
    /// The tracker epoch.
    pub epoch: u64,
    /// The composer interaction revision.
    pub interaction_revision: u64,
    /// The composer was blocked.
    pub blocked: bool,
}

/// An async action commits only against the exact unblocked draft session it started from.
pub fn slash_action_commit_is_current(expected: &SlashActionSnapshot, current: &SlashActionSnapshot) -> bool {
    expected == current
}

/// Session actions may own focus or navigation while preserving the exact draft.
pub fn slash_action_draft_commit_is_current(expected: (&str, u64), current: (&str, u64)) -> bool {
    expected == current
}

/// Tab accepts only a single selectable option with no action pending.
pub fn slash_tab_accepts_selection(selectable_count: usize, action_pending: bool) -> bool {
    selectable_count == 1 && !action_pending
}

/// Escape: keep the palette closed for this token.
pub fn dismiss_slash_session(tracker: &SlashSessionTracker) -> SlashSessionTracker {
    SlashSessionTracker { dismissed_epoch: Some(tracker.epoch), ..tracker.clone() }
}

/// `epoch:token`.
pub fn slash_session_key(epoch: u64, token: &str) -> String {
    format!("{epoch}:{token}")
}

/// The open palette session, if the caret sits inside a leading trigger token.
pub fn derive_slash_session(input: &SlashTriggerInput<'_>) -> Option<SlashSession> {
    if input.composing || input.selection_start != input.selection_end {
        return None;
    }
    let parsed = first_token(input.draft)?;
    if input.selection_start < parsed.start || input.selection_start > parsed.end {
        return None;
    }
    let query = &parsed.token[parsed.trigger.len_utf8()..];
    if query.chars().count() > SLASH_LIMITS.query_characters {
        return None;
    }
    let derived;
    let tracker = match input.tracker {
        Some(tracker) => tracker,
        None => {
            derived = update_slash_session_tracker(None, input.draft);
            &derived
        }
    };
    if !tracker.active || tracker.token.as_deref() != Some(parsed.token) {
        return None;
    }
    if tracker.dismissed_epoch == Some(tracker.epoch) {
        return None;
    }
    Some(SlashSession {
        kind: if parsed.trigger == '/' { SlashSessionKind::Command } else { SlashSessionKind::Skill },
        trigger: parsed.trigger,
        token_start: parsed.start,
        token_end: parsed.end,
        token: parsed.token.to_owned(),
        query: query.to_owned(),
        argument: input.draft[parsed.end..].to_owned(),
        session_key: slash_session_key(tracker.epoch, parsed.token),
    })
}

/// Commands that read the text after their name wait for it when picked, and run on send.
pub fn slash_command_takes_argument(command: &SlashCommandDefinition) -> bool {
    command.argument != SlashCommandArgument::None
}

/// Whether picking fills in "/name " and waits for text (an optional "off" runs at once).
pub fn slash_command_waits_for_argument(command: &SlashCommandDefinition) -> bool {
    slash_command_takes_argument(command) && command.argument != SlashCommandArgument::OptionalOff
}

/// Replace the typed token with the command's full name and a space.
pub fn complete_slash_command_token(
    draft: &str,
    token_start: usize,
    command: &SlashCommandDefinition,
) -> (String, usize) {
    let prefix = draft.get(..token_start).unwrap_or(draft);
    let completed = format!("{prefix}/{} ", command.name);
    let caret = completed.len();
    (completed, caret)
}

/// A sent draft that starts with an argument-taking command (by name or alias).
pub fn parse_submitted_slash_command<'c>(
    draft: &str,
    commands: &'c [SlashCommandDefinition],
) -> Option<(&'c SlashCommandDefinition, SlashSession)> {
    let parsed = first_token(draft)?;
    if parsed.trigger != '/' {
        return None;
    }
    let name = normalized(&parsed.token[1..]);
    let command = commands.iter().find(|candidate| {
        slash_command_takes_argument(candidate)
            && (normalized(candidate.name) == name || candidate.aliases.iter().any(|alias| normalized(alias) == name))
    })?;
    Some((
        command,
        SlashSession {
            kind: SlashSessionKind::Command,
            trigger: '/',
            token_start: parsed.start,
            token_end: parsed.end,
            token: parsed.token.to_owned(),
            query: parsed.token[1..].to_owned(),
            argument: draft[parsed.end..].to_owned(),
            session_key: slash_session_key(0, parsed.token),
        },
    ))
}

/// [`parse_submitted_slash_command`] against [`SLASH_COMMANDS`].
pub fn parse_submitted_slash_command_default(draft: &str) -> Option<(&'static SlashCommandDefinition, SlashSession)> {
    parse_submitted_slash_command(draft, &SLASH_COMMANDS)
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || is_js_whitespace(c)
}

fn quoted(text: &str) -> Cow<'_, str> {
    Cow::Owned(format!("> {}", text.trim_start_matches(is_space)))
}

/// `text` that somebody else wrote (a connector's app, a visual) as a draft Send delivers as
/// words: one whose first word reads like a command, whole or only begun, becomes a quote. The
/// first word of a path has a second slash, and stays.
pub fn quote_leading_command(text: &str) -> Cow<'_, str> {
    let first = text.trim_start_matches(is_space).split(is_space).next().unwrap_or_default();
    let reads_as_command = first.strip_prefix('/').is_some_and(|name| !name.contains('/'));
    if reads_as_command { quoted(text) } else { Cow::Borrowed(text) }
}

/// A saved message as a draft that Send delivers as words. It may be the person's own, so it
/// becomes a quote only when Send would run it as a command.
pub fn quote_submitted_command(text: &str) -> Cow<'_, str> {
    if parse_submitted_slash_command_default(text).is_some() { quoted(text) } else { Cow::Borrowed(text) }
}

/// Remove exactly the trigger token; whitespace and formatting stay byte-for-byte.
pub fn consume_slash_token(draft: &str, session: &SlashSession) -> String {
    match (
        draft.get(..session.token_start),
        draft.get(session.token_start..session.token_end),
        draft.get(session.token_end..),
    ) {
        (Some(before), Some(token), Some(after)) if token == session.token => format!("{before}{after}"),
        _ => draft.to_owned(),
    }
}

fn normalized(value: &str) -> String {
    if value.is_ascii() {
        return value.trim().to_ascii_lowercase();
    }
    let nfkc = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    trim(&nfkc).to_lowercase()
}

/// JavaScript `<` on strings: UTF-16 code unit order.
fn compare_stable(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn fuzzy_subsequence(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    let mut needle_chars = needle.chars();
    let Some(mut want) = needle_chars.next() else {
        return true;
    };
    for character in haystack.chars() {
        if character == want {
            match needle_chars.next() {
                Some(next) => want = next,
                None => return true,
            }
        }
    }
    false
}

static WORD_SEPARATOR: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").ok());

fn score_fields(query: &str, primary: &str, aliases: &[String], searchable: &[&str]) -> Option<u32> {
    if query.is_empty() {
        return Some(100);
    }
    if primary == query {
        return Some(1_000);
    }
    if aliases.iter().any(|alias| alias == query) {
        return Some(950);
    }
    if primary.starts_with(query) {
        return Some(850);
    }
    if aliases.iter().any(|alias| alias.starts_with(query)) {
        return Some(800);
    }
    let normalized_fields: Vec<String> = searchable.iter().map(|value| normalized(value)).collect();
    if let Some(separator) = WORD_SEPARATOR.as_ref() {
        let prefix = normalized_fields
            .iter()
            .flat_map(|value| separator.split(value))
            .filter(|word| !word.is_empty())
            .any(|word| word.starts_with(query));
        if prefix {
            return Some(700);
        }
    }
    let joined = normalized_fields.join(" ");
    if joined.contains(query) {
        return Some(600);
    }
    if fuzzy_subsequence(&joined, query) {
        return Some(400);
    }
    None
}

fn source_order(source: &str) -> i32 {
    match source {
        "builtin" => -1,
        "configured" => 0,
        "workspace" => 1,
        _ => 2,
    }
}

/// Slash input exceeded its bounded contract (`RangeError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Slash command input exceeds its bounded contract.")]
pub struct SlashInputTooLarge;

/// Ranked results, capped at [`crate::catalog::SlashLimits::visible_results`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedSlashResults<'a> {
    /// The rows.
    pub results: Vec<SlashResult<'a>>,
    /// More matched than are shown.
    pub truncated: bool,
}

/// Rank commands or skills, only inside the session's trigger namespace. Deterministic: score,
/// then commands by name, skills by source, name and id.
pub fn rank_slash_results<'a>(
    query_input: &str,
    skills: &'a [SkillCatalogEntry],
    kind: SlashSessionKind,
    commands: &'a [SlashCommandDefinition],
) -> Result<RankedSlashResults<'a>, SlashInputTooLarge> {
    if query_input.chars().count() > SLASH_LIMITS.query_characters
        || (kind == SlashSessionKind::Skill && skills.len() > SLASH_LIMITS.catalog_entries)
    {
        return Err(SlashInputTooLarge);
    }
    let query = normalized(query_input);
    let mut results = Vec::new();
    match kind {
        SlashSessionKind::Command => {
            for command in commands {
                let aliases: Vec<String> = command.aliases.iter().map(|alias| normalized(alias)).collect();
                let mut searchable = vec![command.name];
                searchable.extend(command.aliases.iter().copied());
                searchable.push(command.title);
                searchable.push(command.description);
                searchable.extend(command.keywords.iter().copied());
                if let Some(score) = score_fields(&query, &normalized(command.name), &aliases, &searchable) {
                    results.push(SlashResult::Command {
                        id: format!("slash-option-command-{}", command.name),
                        command,
                        score,
                    });
                }
            }
        }
        SlashSessionKind::Skill => {
            for skill in skills {
                let searchable = [skill.name.as_str(), skill.description.as_str(), skill.source];
                if let Some(score) = score_fields(&query, &normalized(&skill.name), &[], &searchable) {
                    results.push(SlashResult::Skill {
                        id: format!("slash-option-skill-{}", skill.invocation_id),
                        skill,
                        score,
                    });
                }
            }
        }
    }
    results.sort_by(|left, right| {
        right.score().cmp(&left.score()).then_with(|| match (left, right) {
            (SlashResult::Command { command: a, .. }, SlashResult::Command { command: b, .. }) => {
                compare_stable(a.name, b.name)
            }
            (SlashResult::Skill { skill: a, .. }, SlashResult::Skill { skill: b, .. }) => source_order(a.source)
                .cmp(&source_order(b.source))
                .then_with(|| compare_stable(&normalized(&a.name), &normalized(&b.name)))
                .then_with(|| compare_stable(&a.invocation_id, &b.invocation_id)),
            (SlashResult::Command { .. }, SlashResult::Skill { .. }) => Ordering::Less,
            (SlashResult::Skill { .. }, SlashResult::Command { .. }) => Ordering::Greater,
        })
    });
    let truncated = results.len() > SLASH_LIMITS.visible_results;
    results.truncate(SLASH_LIMITS.visible_results);
    Ok(RankedSlashResults { results, truncated })
}
