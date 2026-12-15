//! What a Bot learned, as one history with Undo, and the daily cap on background learning:
//! `renderer/shared/bot-learning.ts` and
//! `main/services/bot-learning/{fingerprint,history,budget,restore-skill}.ts`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_fs::{WriteAtomic, write_file_atomic};
use aiden_schedule::tz::to_local_datetime;
use aiden_skills::discovery::parse_skill_md;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::issues::store::bot_session_directory;
use crate::json_file::{KeyedLocks, read_text, slice_utf16, write_private_json};
use crate::skill_inventory::bot_skill_content_fingerprint;

/// `BOT_LEARNING_HISTORY_FILE`.
pub const BOT_LEARNING_HISTORY_FILE: &str = "learning-history.json";
/// The daily budget's file.
pub const BOT_LEARNING_BUDGET_FILE: &str = "learning-budget.json";
/// `BOT_LEARNING_HISTORY_LIMITS.changes`.
pub const BOT_LEARNING_HISTORY_CHANGES: usize = 100;
/// `BOT_LEARNING_HISTORY_LIMITS.bytes`.
pub const BOT_LEARNING_HISTORY_BYTES: usize = 1_048_576;
/// `BOT_LEARNING_HISTORY_LIMITS.summaryChars`.
pub const BOT_LEARNING_SUMMARY_CHARS: usize = 160;
/// `BOT_LEARNING_DAILY_LIMITS.requests`.
pub const BOT_LEARNING_DAILY_REQUESTS: i64 = 12;
/// `BOT_LEARNING_DAILY_LIMITS.outputTokens`.
pub const BOT_LEARNING_DAILY_OUTPUT_TOKENS: i64 = 24_000;

/// One skill in the behavior fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotBehaviorSkillFingerprint {
    /// Skill name.
    pub name: String,
    /// Content fingerprint.
    pub content_fingerprint: String,
}

/// What shapes a Bot's behavior (`BotFingerprintInputs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotBehaviorFingerprintInput {
    /// Bot revision.
    pub bot_revision: String,
    /// Memory revision.
    pub memory_revision: String,
    /// Lessons revision.
    pub lessons_revision: String,
    /// Skills, in any order.
    pub skills: Vec<BotBehaviorSkillFingerprint>,
    /// App version.
    pub app_version: String,
}

/// A full SHA-256 over what shapes a Bot's behavior, recorded on every learning change
/// (`botBehaviorFingerprint`).
pub fn bot_behavior_fingerprint(input: &BotBehaviorFingerprintInput) -> String {
    let mut skills: Vec<(&str, &str)> =
        input.skills.iter().map(|skill| (skill.name.as_str(), skill.content_fingerprint.as_str())).collect();
    // `Array.prototype.sort` compares each pair as its joined UTF-16 text.
    skills.sort_by_cached_key(|(name, content)| format!("{name},{content}").encode_utf16().collect::<Vec<_>>());
    let canonical = json!({
        "botRevision": input.bot_revision,
        "memoryRevision": input.memory_revision,
        "lessonsRevision": input.lessons_revision,
        "skills": skills,
        "appVersion": input.app_version,
    });
    crate::capability::shared::sha256_hex(canonical.to_string().as_bytes())
}

/// What a learning change touched (`BotLearningTarget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BotLearningTarget {
    /// The Bot's memory.
    Memory,
    /// One lesson.
    Lesson {
        /// The lesson.
        #[serde(rename = "lessonId")]
        lesson_id: String,
    },
    /// One home skill.
    Skill {
        /// Its name.
        name: String,
    },
}

/// What [`BotLearningHistory::record`] takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLearningChangeInput {
    /// The Bot.
    pub bot_id: String,
    /// `memory_review | memory_tidy | lesson_added | lesson_removed | skill_added`.
    pub kind: String,
    /// One line for the person.
    pub summary: String,
    /// What changed.
    pub target: BotLearningTarget,
    /// The target's state before; `None` when it didn't exist.
    pub before: Option<String>,
    /// The target's state after; `None` when it was removed.
    pub after: Option<String>,
    /// The behavior fingerprint before the change, when the caller read it.
    pub fingerprint_before: Option<String>,
}

/// One learning change (`BotLearningChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLearningChange {
    /// The Bot.
    pub bot_id: String,
    /// Change kind.
    pub kind: String,
    /// One line for the person.
    pub summary: String,
    /// What changed.
    pub target: BotLearningTarget,
    /// State before.
    pub before: Option<String>,
    /// State after.
    pub after: Option<String>,
    /// Change id.
    pub id: String,
    /// When (ms).
    pub at: i64,
    /// Behavior fingerprint before.
    pub fingerprint_before: String,
    /// Behavior fingerprint after.
    pub fingerprint_after: String,
    /// When it was undone (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone_at: Option<i64>,
    /// The change this one undid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_of: Option<String>,
}

/// The answer of [`BotLearningHistory::undo`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum BotLearningUndoOutcome {
    /// Undone.
    Ok(BotLearningChange),
    /// `conflict | not_found | already_undone`.
    Err(String),
}

/// `(bot, target)`: the target's state now, in the text form the change stored.
pub type LearningCurrentFn = dyn Fn(&str, &BotLearningTarget) -> Result<Option<String>, String> + Send + Sync;
/// Reads a Bot's behavior fingerprint.
pub type LearningFingerprintFn = dyn Fn(&str) -> Result<String, String> + Send + Sync;
/// Takes back the grants of the named skill.
type RevokeGrantFn<'a> = dyn Fn(&str) -> Result<(), String> + 'a;
/// `(bot, target, content, expected)`: put the target back to `content` (`None` removes it) only
/// while it still equals `expected`. `Ok(false)`, changing nothing, when it moved: the check must
/// sit inside the target's own write boundary.
pub type LearningApplyFn =
    dyn Fn(&str, &BotLearningTarget, Option<&str>, Option<&str>) -> Result<bool, String> + Send + Sync;

/// What the history reads and writes through.
pub struct BotLearningHistoryOptions {
    /// Profile directory.
    pub profile_dir: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// The target's state now.
    pub current: Box<LearningCurrentFn>,
    /// Put a target back.
    pub apply: Box<LearningApplyFn>,
    /// The Bot's behavior fingerprint now.
    pub fingerprint: Box<LearningFingerprintFn>,
    /// Clock (ms).
    pub now: Box<dyn Fn() -> i64 + Send + Sync>,
    /// Change ids.
    pub new_id: Box<dyn Fn() -> String + Send + Sync>,
}

/// The learning history per Bot (`createBotLearningHistory`).
pub struct BotLearningHistory {
    options: BotLearningHistoryOptions,
    locks: KeyedLocks,
}

/// Over the caps the oldest go first, undone ones before live ones.
fn bounded(changes: &mut Vec<BotLearningChange>) -> Result<(), String> {
    let mut sizes = Vec::with_capacity(changes.len());
    for change in changes.iter() {
        sizes.push(serde_json::to_vec(change).map_err(|error| error.to_string())?.len() + 1);
    }
    // `[a,b]`: every change plus its separator, and one more bracket.
    let mut bytes = sizes.iter().sum::<usize>() + 1;
    while changes.len() > BOT_LEARNING_HISTORY_CHANGES || (changes.len() > 1 && bytes > BOT_LEARNING_HISTORY_BYTES) {
        let index =
            changes.iter().position(|change| change.undone_at.is_some() || change.undo_of.is_some()).unwrap_or(0);
        changes.remove(index);
        bytes -= sizes.remove(index);
    }
    Ok(())
}

impl BotLearningHistory {
    /// A history over these ports.
    pub fn new(options: BotLearningHistoryOptions) -> Self {
        Self { options, locks: KeyedLocks::default() }
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.options.profile_dir)(), bot_id)?.join(BOT_LEARNING_HISTORY_FILE))
    }

    fn load(&self, bot_id: &str) -> Result<Vec<BotLearningChange>, String> {
        let text = read_text(&self.file_of(bot_id)?).ok().flatten().unwrap_or_default();
        let records: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        Ok(records
            .into_iter()
            .filter_map(|record| serde_json::from_value::<BotLearningChange>(record).ok())
            .filter(|change| change.bot_id == bot_id)
            .collect())
    }

    fn save(&self, bot_id: &str, mut changes: Vec<BotLearningChange>) -> Result<(), String> {
        bounded(&mut changes)?;
        write_private_json(&self.file_of(bot_id)?, &changes)
    }

    /// Add one change (`record`).
    pub fn record(&self, input: BotLearningChangeInput) -> Result<BotLearningChange, String> {
        let fingerprint_after = (self.options.fingerprint)(&input.bot_id)?;
        let bot_id = input.bot_id.clone();
        self.locks.with(&bot_id, || {
            let change = BotLearningChange {
                bot_id: input.bot_id,
                kind: input.kind,
                summary: input.summary.chars().take(BOT_LEARNING_SUMMARY_CHARS).collect(),
                target: input.target,
                before: input.before,
                after: input.after,
                id: (self.options.new_id)(),
                at: (self.options.now)(),
                fingerprint_before: input.fingerprint_before.unwrap_or_else(|| fingerprint_after.clone()),
                fingerprint_after,
                undone_at: None,
                undo_of: None,
            };
            let mut changes = self.load(&bot_id)?;
            changes.push(change.clone());
            self.save(&bot_id, changes)?;
            Ok(change)
        })
    }

    /// Every change, newest first (`list`).
    pub fn list(&self, bot_id: &str) -> Result<Vec<BotLearningChange>, String> {
        let mut changes = self.load(bot_id)?;
        changes.reverse();
        Ok(changes)
    }

    /// Restore a change's "before", only while the current state still equals its "after"
    /// (`undo`).
    pub fn undo(&self, bot_id: &str, change_id: &str) -> Result<BotLearningUndoOutcome, String> {
        let refused = |code: &str| Ok(BotLearningUndoOutcome::Err(code.to_owned()));
        self.locks.with(bot_id, || {
            let mut changes = self.load(bot_id)?;
            let Some(index) = changes.iter().position(|change| change.id == change_id) else {
                return refused("not_found");
            };
            let change = changes[index].clone();
            if change.undone_at.is_some() {
                return refused("already_undone");
            }
            if (self.options.current)(bot_id, &change.target)? != change.after {
                return refused("conflict");
            }
            let fingerprint_before = (self.options.fingerprint)(bot_id)?;
            if !(self.options.apply)(bot_id, &change.target, change.before.as_deref(), change.after.as_deref())? {
                return refused("conflict");
            }
            let at = (self.options.now)();
            changes[index].undone_at = Some(at);
            let undone = changes[index].clone();
            changes.push(BotLearningChange {
                bot_id: bot_id.to_owned(),
                kind: change.kind,
                summary: slice_utf16(&format!("Undid: {}", change.summary), BOT_LEARNING_SUMMARY_CHARS),
                target: change.target,
                before: change.after,
                after: change.before,
                id: (self.options.new_id)(),
                at,
                fingerprint_before,
                fingerprint_after: (self.options.fingerprint)(bot_id)?,
                undone_at: None,
                undo_of: Some(change.id),
            });
            self.save(bot_id, changes)?;
            Ok(BotLearningUndoOutcome::Ok(undone))
        })
    }
}

/// Put one skill's SKILL.md back to `content` while it still reads `expected` (`restoreSkillFile`).
///
/// Undoing an added skill removes only that file: anything the person added beside it stays, and
/// the folder goes only when nothing else is in it. `revoke` drops the approval of the version
/// being undone first, so it can't load again if it comes back.
pub fn restore_skill_file(
    file: &Path,
    content: Option<&str>,
    expected: Option<&str>,
    revoke: Option<&RevokeGrantFn<'_>>,
) -> Result<bool, String> {
    let text = |error: std::io::Error| error.to_string();
    if fs::read_to_string(file).ok().as_deref() != expected {
        return Ok(false);
    }
    if let Some(revoke) = revoke
        && let Some(undone) = expected.and_then(parse_skill_md)
        && let (Some(name), Some(description)) = (undone.frontmatter.name, undone.frontmatter.description)
        && !name.is_empty()
    {
        revoke(&bot_skill_content_fingerprint(&name, &description, &undone.body))?;
    }
    match content {
        None => {
            match fs::remove_file(file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(text(error)),
                _ => {}
            }
            if let Some(folder) = file.parent() {
                // Only an empty folder goes; a folder with anything else in it stays.
                fs::remove_dir(folder).ok();
            }
        }
        Some(content) => {
            let options = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() };
            write_file_atomic(file, content.as_bytes(), options).map_err(|error| error.to_string())?;
        }
    }
    Ok(true)
}

/// What today has used (`today`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BotLearningToday {
    /// Requests.
    pub requests: i64,
    /// Output tokens.
    pub output_tokens: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BudgetState {
    day: String,
    requests: i64,
    output_tokens: i64,
}

/// The daily cap on background learning per Bot, shared by the memory review, routine reflection
/// and memory tidying (`createBotLearningBudget`).
#[derive(Clone)]
pub struct BotLearningBudget {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    time_zone: Arc<dyn Fn() -> String + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    locks: Arc<KeyedLocks>,
}

/// One counted request, settled once it answers.
#[must_use = "an unsettled request counts no tokens"]
pub struct BotLearningReservation {
    budget: BotLearningBudget,
    bot_id: String,
    max_tokens: i64,
}

impl BotLearningBudget {
    /// A budget under `profile_dir` whose day is `time_zone`'s.
    pub fn new(
        profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
        time_zone: Arc<dyn Fn() -> String + Send + Sync>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self { profile_dir, time_zone, now, locks: Arc::new(KeyedLocks::default()) }
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_LEARNING_BUDGET_FILE))
    }

    /// Today's use; a missing, unreadable or older file is a fresh day.
    fn load(&self, bot_id: &str) -> Result<BudgetState, String> {
        let zone = (self.time_zone)();
        let day = to_local_datetime(&zone, (self.now)().div_euclid(1_000))
            .ok_or_else(|| format!("Invalid time zone specified: {zone}"))?
            .date()
            .to_string();
        let text = read_text(&self.file_of(bot_id)?).ok().flatten().unwrap_or_default();
        Ok(serde_json::from_str::<BudgetState>(&text).ok().filter(|state| state.day == day).unwrap_or(BudgetState {
            day,
            requests: 0,
            output_tokens: 0,
        }))
    }

    /// Count one request of at most `max_tokens` now; `None` once the day's cap is reached
    /// (`reserve`).
    pub fn reserve(&self, bot_id: &str, max_tokens: i64) -> Result<Option<BotLearningReservation>, String> {
        self.locks.with(bot_id, || {
            let mut state = self.load(bot_id)?;
            if state.requests >= BOT_LEARNING_DAILY_REQUESTS || state.output_tokens >= BOT_LEARNING_DAILY_OUTPUT_TOKENS
            {
                return Ok(None);
            }
            state.requests += 1;
            write_private_json(&self.file_of(bot_id)?, &state)?;
            Ok(Some(BotLearningReservation { budget: self.clone(), bot_id: bot_id.to_owned(), max_tokens }))
        })
    }

    /// What today has used (`today`).
    pub fn today(&self, bot_id: &str) -> Result<BotLearningToday, String> {
        let state = self.load(bot_id)?;
        Ok(BotLearningToday { requests: state.requests, output_tokens: state.output_tokens })
    }
}

impl BotLearningReservation {
    /// Count the answer's output tokens; unknown usage counts as the request's cap (`settle`).
    pub fn settle(self, output_tokens: Option<i64>) -> Result<(), String> {
        let Self { budget, bot_id, max_tokens } = self;
        budget.locks.with(&bot_id, || {
            let mut state = budget.load(&bot_id)?;
            state.output_tokens = state.output_tokens.saturating_add(output_tokens.unwrap_or(max_tokens));
            write_private_json(&budget.file_of(&bot_id)?, &state)
        })
    }
}
