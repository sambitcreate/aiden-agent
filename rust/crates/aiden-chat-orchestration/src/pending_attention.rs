//! `main/services/chat-pending-attention.ts`, `renderer/shared/chat-pending-attention.ts` and
//! `main/handlers/chat-pending-attention.ts`: what each local chat is waiting on, for the Inbox's
//! Needs you section, its Working shelf and the Dock badge.
//!
//! Live prompts come from [`HostRunRegistry`](crate::host_runs::HostRunRegistry). A prompt the
//! host settled because its window left the chat is kept in memory by [`DetachedPromptLog`] until
//! the chat runs again or the person dismisses it. Waits a quit or crash cut short come from the
//! interrupted-wait store. Summaries are the bounded approval summary or the question text, never
//! tool details or file contents.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};

use crate::host_runs::{HostRunPendingPrompt, HostRunRegistry, HostRunState, HostRunSummary, MAX_PROMPT_ID_LENGTH};
use crate::interrupted_wait::{InterruptedWait, InterruptedWaitSnapshot};

/// `CHAT_PENDING_ATTENTION_SUMMARY_MAX`.
pub const CHAT_PENDING_ATTENTION_SUMMARY_MAX: usize = 200;
/// `CHAT_PENDING_ATTENTION_MAX_IDS`.
pub const CHAT_PENDING_ATTENTION_MAX_IDS: usize = 2_000;
/// `MAX_DETACHED_CHATS`.
pub const MAX_DETACHED_CHATS: usize = 200;
/// `MAX_DETACHED_PER_CHAT`.
pub const MAX_DETACHED_PER_CHAT: usize = 10;

/// The `kind` values `chats:pendingAttention` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPendingAttentionKind {
    /// A live approval.
    Approval,
    /// A live question.
    Question,
    /// A prompt settled because its window left the chat.
    Detached,
    /// A saved wait from a run a quit or crash cut short.
    Interrupted,
    /// A keep-going goal stopped at Needs you.
    Goal,
    /// A live run with nothing to answer.
    Working,
}

impl ChatPendingAttentionKind {
    /// `ChatPendingAttention["kind"]`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::Detached => "detached",
            Self::Interrupted => "interrupted",
            Self::Goal => "goal",
            Self::Working => "working",
        }
    }
}

/// `ChatPendingAttention`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatPendingAttention {
    /// The chat.
    pub chat_id: String,
    /// What it is waiting on.
    pub kind: ChatPendingAttentionKind,
    /// The oldest waiting prompt's command or question, at most 200 characters; empty for
    /// `working`.
    pub summary: String,
    /// When the oldest waiting prompt was raised.
    pub since: Option<f64>,
    /// When the run the prompt belongs to started.
    pub run_started_at: Option<f64>,
    /// Prompts of this kind waiting; 0 for `working`.
    pub count: usize,
}

/// The emoji tag characters `\p{Cf}` covers (a subdivision flag keeps them inside its sequence).
fn is_format_char(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x180E | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD
        | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// `stripFormatCharacters`: a subdivision flag keeps its tag characters; joiners shape scripts and
/// emoji, so they stay; every other control or invisible formatting character goes.
fn strip_format_characters(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\u{1F3F4}' {
            let mut end = index + 1;
            while end < chars.len() && ('\u{E0020}'..='\u{E007E}').contains(&chars[end]) {
                end += 1;
            }
            if end > index + 1 && end < chars.len() && chars[end] == '\u{E007F}' {
                out.extend(&chars[index..=end]);
                index = end + 1;
                continue;
            }
        }
        let character = chars[index];
        let keep_joiner = matches!(character, '\u{200C}' | '\u{200D}');
        if keep_joiner || (!character.is_control() && !is_format_char(character)) {
            out.push(character);
        }
        index += 1;
    }
    out
}

/// `clipPendingAttentionSummary(text, max)`: one line, at most `max` characters, ending in an
/// ellipsis when cut.
pub fn clip_pending_attention_summary(text: Option<&str>, max: usize) -> String {
    let Some(text) = text else { return String::new() };
    // `text.replace(/\s+/gu, " ")`: every JS whitespace run becomes one space.
    let mut spaced = String::with_capacity(text.len());
    let mut gap = false;
    for character in text.chars() {
        if aiden_shared::js::is_js_whitespace(character) {
            gap = true;
        } else {
            if gap && !spaced.is_empty() {
                spaced.push(' ');
            }
            gap = false;
            spaced.push(character);
        }
    }
    let stripped = strip_format_characters(&spaced);
    // `.replace(/ {2,}/gu, " ")`
    let mut collapsed = String::with_capacity(stripped.len());
    let mut spaces = 0;
    for character in stripped.chars() {
        if character == ' ' {
            spaces += 1;
            continue;
        }
        if spaces > 0 && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        spaces = 0;
        collapsed.push(character);
    }
    let one_line = collapsed.trim_matches(' ');
    let characters: Vec<char> = one_line.chars().collect();
    if characters.len() <= max {
        return characters.into_iter().collect();
    }
    let mut cut: String = characters[..max.saturating_sub(1)].iter().collect();
    cut = strip_format_characters(&cut);
    cut.push('\u{2026}');
    cut
}

/// One detached prompt (`DetachedPrompt`).
#[derive(Debug, Clone, PartialEq)]
pub struct DetachedPrompt {
    /// The chat.
    pub chat_id: String,
    /// The prompt id.
    pub prompt_id: String,
    /// `approval` or `question`.
    pub kind: ChatPendingAttentionKind,
    /// The bounded summary.
    pub summary: String,
    /// When it was raised.
    pub since: f64,
    /// When its run started.
    pub run_started_at: f64,
}

/// Memory only: a restart drops these, as it drops the runs they came from.
#[derive(Debug, Default)]
pub struct DetachedPromptLog {
    /// Least recently recorded chat first.
    chats: Mutex<Vec<(String, Vec<DetachedPrompt>)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DetachedPromptLog {
    /// An empty log.
    pub fn new() -> Self {
        Self::default()
    }

    /// `record(entry)`.
    pub fn record(&self, entry: DetachedPrompt) {
        let mut chats = lock(&self.chats);
        let mut kept: Vec<DetachedPrompt> = chats
            .iter()
            .find(|(chat_id, _)| *chat_id == entry.chat_id)
            .map(|(_, entries)| entries.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.prompt_id != entry.prompt_id)
            .collect();
        kept.push(entry.clone());
        if kept.len() > MAX_DETACHED_PER_CHAT {
            kept.drain(..kept.len() - MAX_DETACHED_PER_CHAT);
        }
        chats.retain(|(chat_id, _)| *chat_id != entry.chat_id);
        chats.push((entry.chat_id, kept));
        while chats.len() > MAX_DETACHED_CHATS {
            chats.remove(0);
        }
    }

    /// `clearChat(chatId)`: true when the chat had prompts to drop.
    pub fn clear_chat(&self, chat_id: &str) -> bool {
        let mut chats = lock(&self.chats);
        let before = chats.len();
        chats.retain(|(id, _)| id != chat_id);
        chats.len() < before
    }

    /// `forChat(chatId)`.
    pub fn for_chat(&self, chat_id: &str) -> Vec<DetachedPrompt> {
        lock(&self.chats).iter().find(|(id, _)| id == chat_id).map(|(_, entries)| entries.clone()).unwrap_or_default()
    }
}

fn prompt_summary(prompt: &HostRunPendingPrompt) -> String {
    if prompt.r#type == "approval_required" {
        return clip_pending_attention_summary(
            prompt.payload.get("summary").and_then(Value::as_str),
            CHAT_PENDING_ATTENTION_SUMMARY_MAX,
        );
    }
    let question = prompt
        .payload
        .get("questions")
        .and_then(Value::as_array)
        .and_then(|questions| questions.first())
        .and_then(|question| question.get("question"))
        .and_then(Value::as_str);
    clip_pending_attention_summary(question, CHAT_PENDING_ATTENTION_SUMMARY_MAX)
}

/// What a run was waiting on when its window left (`promptShortCircuited`'s argument).
#[derive(Debug, Clone, PartialEq)]
pub struct ShortCircuitedPrompt {
    /// The prompt id.
    pub id: String,
    /// `approval_required` or `question_required`.
    pub r#type: String,
    /// The prompt payload.
    pub payload: Object,
}

/// `(promptId) -> bool`: whether the prompt waits on although its run's window left.
pub type StillWaits = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// The host records, before settling, the prompts a leaving window was waiting on.
pub struct PendingAttentionRecorder {
    runs: Arc<HostRunRegistry>,
    log: Arc<DetachedPromptLog>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    still_waits: Option<StillWaits>,
}

impl PendingAttentionRecorder {
    /// `createPendingAttentionRecorder({ runs, log, now, onChange })`.
    pub fn new(
        runs: Arc<HostRunRegistry>,
        log: Arc<DetachedPromptLog>,
        now: Arc<dyn Fn() -> f64 + Send + Sync>,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self { runs, log, now, on_change, still_waits: None }
    }

    /// Prompts that nobody settles when their run's window leaves, so they are never unavailable.
    #[must_use]
    pub fn with_waiting(mut self, still_waits: StillWaits) -> Self {
        self.still_waits = Some(still_waits);
        self
    }

    fn prompt_detached(&self, prompt_id: &str) {
        let prompt = self.runs.pending_prompt(prompt_id);
        let Some(run_id) = self.runs.run_for_prompt(prompt_id) else { return };
        let run = self.runs.summary(&run_id);
        let (Some(prompt), Some(run)) = (prompt, run) else { return };
        self.log.record(DetachedPrompt {
            chat_id: run.chat_id.clone(),
            prompt_id: prompt_id.to_owned(),
            kind: if prompt.r#type == "approval_required" {
                ChatPendingAttentionKind::Approval
            } else {
                ChatPendingAttentionKind::Question
            },
            summary: prompt_summary(&prompt),
            since: self.runs.prompt_raised_at(prompt_id).unwrap_or(run.updated_at),
            run_started_at: run.started_at,
        });
    }

    /// The run's window left the chat, so the host is about to settle every prompt it waits on.
    pub fn run_detached(&self, run_id: &str) {
        let Some(run) = self.runs.summary(run_id) else { return };
        for id in run.pending_approval_ids.iter().chain(run.pending_question_ids.iter()) {
            if self.still_waits.as_ref().is_some_and(|still_waits| still_waits(id)) {
                continue;
            }
            self.prompt_detached(id);
        }
    }

    /// The run asked for an approval or answer after its window had left: the host refused it
    /// unpublished and told the model it was unavailable.
    pub fn prompt_short_circuited(&self, run_id: &str, prompt: ShortCircuitedPrompt) {
        let Some(run) = self.runs.summary(run_id) else { return };
        let pending = HostRunPendingPrompt { r#type: prompt.r#type.clone(), payload: prompt.payload };
        self.log.record(DetachedPrompt {
            chat_id: run.chat_id,
            prompt_id: prompt.id,
            kind: if prompt.r#type == "approval_required" {
                ChatPendingAttentionKind::Approval
            } else {
                ChatPendingAttentionKind::Question
            },
            summary: prompt_summary(&pending),
            since: (self.now)(),
            run_started_at: run.started_at,
        });
        if let Some(on_change) = &self.on_change {
            on_change();
        }
    }

    /// A new run started in the chat: what was left unanswered is moot.
    pub fn run_began(&self, chat_id: &str) {
        self.log.clear_chat(chat_id);
    }
}

/// A quit or crash cut this run short (`InterruptedRunWaits`).
#[derive(Debug, Clone, PartialEq)]
pub struct InterruptedRunWaits {
    /// When the cut-short run started.
    pub run_started_at: f64,
    /// The saved waits asked during it.
    pub waits: Vec<InterruptedWait>,
}

/// The runtime's read half of the interrupted rows (`listOperationsByChat`).
pub trait InterruptedRunSource {
    /// `initialize()`.
    fn initialize(&self) -> Result<(), String>;
    /// `latestInterruptedRun(chatId).startedAt`: the chat's latest foreground run, when a quit or
    /// crash cut it short.
    fn latest_interrupted_run_started_at(&self, chat_id: &str) -> Result<Option<f64>, String>;
}

/// `readInterruptedRunWaits(chatIds, { waits, operations, onError })`: saved waits from each
/// listed chat's interrupted run, read only for chats that hold a wait at all. The wait file is
/// read once by the caller ([`InterruptedWaitStore::snapshot`](crate::interrupted_wait::InterruptedWaitStore::snapshot)).
/// Unreadable history yields none; `on_error` hears why.
pub fn read_interrupted_run_waits(
    chat_ids: &[String],
    waits: &InterruptedWaitSnapshot,
    runs: &dyn InterruptedRunSource,
    on_error: Option<&dyn Fn(&str)>,
) -> HashMap<String, InterruptedRunWaits> {
    let mut result = HashMap::new();
    let mut read = || -> Result<(), String> {
        let candidates: Vec<&String> = chat_ids.iter().filter(|id| waits.chat_ids.contains(*id)).collect();
        if candidates.is_empty() {
            return Ok(());
        }
        runs.initialize()?;
        for chat_id in candidates {
            let Some(started_at) = runs.latest_interrupted_run_started_at(chat_id)? else { continue };
            let found = waits.for_run(chat_id, started_at);
            if !found.is_empty() {
                result.insert(chat_id.clone(), InterruptedRunWaits { run_started_at: started_at, waits: found });
            }
        }
        Ok(())
    };
    if let Err(error) = read() {
        if let Some(on_error) = on_error {
            on_error(&error);
        }
        return HashMap::new();
    }
    result
}

/// A keep-going goal that stopped at Needs you (`GoalNeedsYou`).
#[derive(Debug, Clone, PartialEq)]
pub struct GoalNeedsYou {
    /// When it stopped.
    pub since: f64,
    /// Why it needs the person.
    pub reason: String,
}

/// The sources one chat's attention is computed from.
pub struct AttentionSources<'a> {
    /// The host run registry.
    pub runs: &'a HostRunRegistry,
    /// Detached prompts.
    pub detached: &'a DetachedPromptLog,
    /// Saved waits from an interrupted run.
    pub interrupted: Option<&'a InterruptedRunWaits>,
    /// Its keep-going goal, when it stopped at Needs you.
    pub goal: Option<&'a GoalNeedsYou>,
}

fn is_live(run: &HostRunSummary) -> bool {
    matches!(run.state, HostRunState::Working | HostRunState::NeedsApproval | HostRunState::NeedsInput)
}

/// `pendingAttentionForChat`: one chat's attention, most pressing first. Undefined when the chat
/// is waiting on nothing.
pub fn pending_attention_for_chat(chat_id: &str, sources: &AttentionSources<'_>) -> Option<ChatPendingAttention> {
    let run = sources.runs.current_run_for_chat(chat_id);
    let live = run.as_ref().filter(|run| is_live(run));
    let run_started_at = live.map(|run| run.started_at);
    for (kind, ids) in [
        (ChatPendingAttentionKind::Approval, live.map(|run| run.pending_approval_ids.as_slice()).unwrap_or(&[])),
        (ChatPendingAttentionKind::Question, live.map(|run| run.pending_question_ids.as_slice()).unwrap_or(&[])),
    ] {
        let prompts: Vec<(HostRunPendingPrompt, Option<f64>)> = ids
            .iter()
            .filter_map(|id| sources.runs.pending_prompt(id).map(|prompt| (prompt, sources.runs.prompt_raised_at(id))))
            .collect();
        if prompts.is_empty() {
            continue;
        }
        // Arrival order, so the first is the oldest.
        let (oldest, raised_at) = &prompts[0];
        return Some(ChatPendingAttention {
            chat_id: chat_id.to_owned(),
            kind,
            summary: prompt_summary(oldest),
            since: raised_at.or_else(|| live.map(|run| run.updated_at)),
            run_started_at,
            count: prompts.len(),
        });
    }
    let detached = sources.detached.for_chat(chat_id);
    if !detached.is_empty() {
        let oldest = detached
            .iter()
            .min_by(|left, right| left.since.partial_cmp(&right.since).unwrap_or(std::cmp::Ordering::Equal))
            .cloned()
            .unwrap_or_else(|| detached[0].clone());
        return Some(ChatPendingAttention {
            chat_id: chat_id.to_owned(),
            kind: ChatPendingAttentionKind::Detached,
            summary: oldest.summary,
            since: Some(oldest.since),
            run_started_at: run_started_at.or(Some(oldest.run_started_at)),
            count: detached.len(),
        });
    }
    let superseded = sources
        .interrupted
        .is_some_and(|interrupted| run_started_at.is_some_and(|started| interrupted.run_started_at < started));
    let waits: &[InterruptedWait] = if superseded {
        &[]
    } else {
        sources.interrupted.map(|interrupted| interrupted.waits.as_slice()).unwrap_or(&[])
    };
    if !waits.is_empty() {
        let oldest = waits
            .iter()
            .min_by(|left, right| left.asked_at().partial_cmp(&right.asked_at()).unwrap_or(std::cmp::Ordering::Equal))
            .cloned()
            .unwrap_or_else(|| waits[0].clone());
        let summary = match &oldest {
            InterruptedWait::Approval { summary, .. } => {
                clip_pending_attention_summary(Some(summary), CHAT_PENDING_ATTENTION_SUMMARY_MAX)
            }
            InterruptedWait::Question { questions, .. } => clip_pending_attention_summary(
                questions.first().map(|question| question.question.as_str()),
                CHAT_PENDING_ATTENTION_SUMMARY_MAX,
            ),
        };
        return Some(ChatPendingAttention {
            chat_id: chat_id.to_owned(),
            kind: ChatPendingAttentionKind::Interrupted,
            summary,
            since: Some(oldest.asked_at()),
            run_started_at: sources.interrupted.map(|interrupted| interrupted.run_started_at),
            count: waits.len(),
        });
    }
    if let Some(goal) = sources.goal.filter(|_| live.is_none()) {
        return Some(ChatPendingAttention {
            chat_id: chat_id.to_owned(),
            kind: ChatPendingAttentionKind::Goal,
            summary: clip_pending_attention_summary(Some(&goal.reason), CHAT_PENDING_ATTENTION_SUMMARY_MAX),
            since: Some(goal.since),
            run_started_at: None,
            count: 1,
        });
    }
    if live.is_some() {
        return Some(ChatPendingAttention {
            chat_id: chat_id.to_owned(),
            kind: ChatPendingAttentionKind::Working,
            summary: String::new(),
            since: None,
            run_started_at,
            count: 0,
        });
    }
    None
}

/// A detached-prompt log nothing records to, for reads that want live runs only.
fn no_detached_prompts() -> DetachedPromptLog {
    DetachedPromptLog::default()
}

/// A chat's live run, for paired devices' Inbox signals (`LiveRunAttention`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LiveRunAttention {
    /// When the live run's oldest pending approval was raised, or else its oldest question.
    pub attention_since: Option<f64>,
    /// When the live run started.
    pub run_started_at: Option<f64>,
    /// That prompt's bounded summary or question text; absent while nothing waits.
    pub summary: Option<String>,
}

/// `liveRunAttention(chatId, runs)`: detached and interrupted waits are this Mac's own rows and
/// are left out. Undefined when no run is live.
pub fn live_run_attention(chat_id: &str, runs: &HostRunRegistry) -> Option<LiveRunAttention> {
    let detached = no_detached_prompts();
    let attention = pending_attention_for_chat(
        chat_id,
        &AttentionSources { runs, detached: &detached, interrupted: None, goal: None },
    )?;
    let waiting = matches!(attention.kind, ChatPendingAttentionKind::Approval | ChatPendingAttentionKind::Question);
    Some(LiveRunAttention {
        attention_since: if waiting { attention.since } else { None },
        run_started_at: attention.run_started_at,
        summary: (waiting && !attention.summary.is_empty()).then_some(attention.summary),
    })
}

/// `isSafeSubagentIdentifier`'s shape for an incoming id: the separator-delimited slices, bounded
/// (the `aiden-chats` stand-in, until the credential scanner ships with subagents in v0.4).
fn is_safe_identifier(id: &str) -> bool {
    const SECRET_PREFIXES: [&str; 14] =
        ["sk", "pk", "rk", "ghp", "gho", "ghu", "ghs", "ghr", "xoxb", "xoxp", "xoxa", "akia", "aiza", "glpat"];
    if id.is_empty() || id.len() > 160 {
        return false;
    }
    if !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')) {
        return false;
    }
    let mut slices = id.split(['.', '_', ':', '-']);
    if slices.clone().any(|slice| slice.len() > 12) {
        return false;
    }
    !slices.next().is_some_and(|first| SECRET_PREFIXES.contains(&first.to_ascii_lowercase().as_str()))
}

/// `isDraftChatId`: the UUID v4 namespace local drafts use.
fn is_draft_chat_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let groups = [8, 4, 4, 4, 12];
    let mut index = 0;
    for (position, group) in groups.iter().enumerate() {
        if position > 0 {
            if bytes.get(index) != Some(&b'-') {
                return false;
            }
            index += 1;
        }
        let slice = &bytes[index..index + group];
        if !slice.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        match position {
            2 if slice[0] != b'4' => return false,
            3 if !matches!(slice[0], b'8' | b'9' | b'a' | b'b' | b'A' | b'B') => return false,
            _ => {}
        }
        index += group;
    }
    true
}

/// `isLocalChatOwnerId`: a draft UUID or a safe local identifier.
pub fn is_local_chat_owner_id(id: &str) -> bool {
    is_draft_chat_id(id) || is_safe_identifier(id)
}

/// `chatIds(value)` from `chats:pendingAttention`: the de-duplicated request ids, or why the
/// request was refused.
pub fn parse_pending_attention_ids(value: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Err("Invalid chat identifiers.".to_owned());
    };
    if items.len() > CHAT_PENDING_ATTENTION_MAX_IDS {
        return Err("Too many chat identifiers.".to_owned());
    }
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for item in items {
        let Some(id) = item.as_str() else { return Err("Invalid chat identifier.".to_owned()) };
        if !is_local_chat_owner_id(id) {
            return Err("Invalid chat identifier.".to_owned());
        }
        if seen.insert(id.to_owned()) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

/// `chats:pendingAttention(ids)` over the chats `known` reports as this host's.
pub fn pending_attention_for_chats<'a>(
    requested: &[String],
    known: impl Fn(&str) -> bool,
    sources: impl Fn(&str) -> ChatPendingAttentionSources<'a>,
) -> Vec<ChatPendingAttention> {
    let chats: Vec<&String> = requested.iter().filter(|id| known(id)).collect();
    chats
        .into_iter()
        .filter_map(|chat_id| {
            let sources = sources(chat_id);
            pending_attention_for_chat(
                chat_id,
                &AttentionSources {
                    runs: sources.runs,
                    detached: sources.detached,
                    interrupted: sources.interrupted.as_ref(),
                    goal: sources.goal.as_ref(),
                },
            )
        })
        .collect()
}

/// One chat's sources for [`pending_attention_for_chats`].
pub struct ChatPendingAttentionSources<'a> {
    /// The host run registry.
    pub runs: &'a HostRunRegistry,
    /// Detached prompts.
    pub detached: &'a DetachedPromptLog,
    /// Saved waits from an interrupted run.
    pub interrupted: Option<InterruptedRunWaits>,
    /// Its keep-going goal, when it stopped at Needs you.
    pub goal: Option<GoalNeedsYou>,
}

/// `chats:dismissDetachedAttention(id)`: drops the chat's Unavailable rows. Returns whether any
/// were dropped, so the caller announces the change once.
pub fn dismiss_detached_attention(detached: &DetachedPromptLog, chat_id: &str) -> bool {
    detached.clear_chat(chat_id)
}

/// `chats:dismissDetachedAttention(id)` as the IPC handler validates it: a safe identifier or a
/// known draft; anything else is refused with `Invalid chat identifier.`.
pub fn dismiss_detached_attention_request(
    value: Option<&Value>,
    known: impl Fn(&str) -> bool,
    detached: &DetachedPromptLog,
) -> Result<bool, String> {
    let Some(id) = value.and_then(Value::as_str) else {
        return Err("Invalid chat identifier.".to_owned());
    };
    // A draft UUID is checked against the chats this host has; TS reaches that branch because its
    // credential scanner redacts a UUID's long hex runs. Any other safe identifier is accepted.
    if is_draft_chat_id(id) {
        if !known(id) {
            return Ok(false);
        }
    } else if !is_safe_identifier(id) {
        return Err("Invalid chat identifier.".to_owned());
    }
    Ok(detached.clear_chat(id))
}

/// `MAX_PROMPT_ID_LENGTH` re-exported for the recorder's callers.
pub const PROMPT_ID_MAX: usize = MAX_PROMPT_ID_LENGTH;
