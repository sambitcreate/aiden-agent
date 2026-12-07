//! `main/services/interrupted-reply.ts` (the saved-wait half) and
//! `renderer/shared/interrupted-reply.ts`: what an interrupted reply was waiting on when Aiden
//! quit or crashed. A question is offered again and its answer starts a new turn; an approval is
//! only named, because approving an old command after a restart is unsafe.

use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, format_ask_user_question_answers, parse_ask_user_questions,
};
use aiden_json::{Object, Value};

/// `INTERRUPTED_WAIT_MAX_AGE_MS`.
pub const INTERRUPTED_WAIT_MAX_AGE_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1_000.0;
/// `INTERRUPTED_WAIT_MAX_SUMMARY_LENGTH`.
pub const INTERRUPTED_WAIT_MAX_SUMMARY_LENGTH: usize = 300;
/// `INTERRUPTED_REPLY_FOLLOW_UP`.
pub const INTERRUPTED_REPLY_FOLLOW_UP: &str = "Continue where you left off.";

const MAX_INTERRUPTED_WAITS: usize = 100;
const MAX_INTERRUPTED_WAITS_PER_CHAT: usize = 10;

/// `InterruptedWaitV1`.
#[derive(Debug, Clone, PartialEq)]
pub enum InterruptedWait {
    /// A question card the reply was waiting on.
    Question {
        /// The card id.
        wait_id: String,
        /// When it was asked.
        asked_at: f64,
        /// The questions.
        questions: Vec<AskUserQuestion>,
    },
    /// An approval card the reply was waiting on.
    Approval {
        /// The card id.
        wait_id: String,
        /// When it was asked.
        asked_at: f64,
        /// A short, safe summary.
        summary: String,
    },
}

impl InterruptedWait {
    /// `waitId`.
    pub fn wait_id(&self) -> &str {
        match self {
            Self::Question { wait_id, .. } | Self::Approval { wait_id, .. } => wait_id,
        }
    }

    /// `askedAt`.
    pub fn asked_at(&self) -> f64 {
        match self {
            Self::Question { asked_at, .. } | Self::Approval { asked_at, .. } => *asked_at,
        }
    }

    fn is_question(&self) -> bool {
        matches!(self, Self::Question { .. })
    }

    /// The shape stored under one chat's key.
    pub fn to_value(&self) -> Value {
        let mut record = Object::new();
        match self {
            Self::Question { wait_id, asked_at, questions } => {
                record.insert("kind", "question".into());
                record.insert("waitId", wait_id.as_str().into());
                record.insert("askedAt", (*asked_at).into());
                record.insert("questions", Value::Array(questions.iter().map(question_to_value).collect()));
            }
            Self::Approval { wait_id, asked_at, summary } => {
                record.insert("kind", "approval".into());
                record.insert("waitId", wait_id.as_str().into());
                record.insert("askedAt", (*asked_at).into());
                record.insert("summary", summary.as_str().into());
            }
        }
        Value::Object(record)
    }
}

/// `AskUserQuestionV1` as the saved card stores it.
fn question_to_value(question: &AskUserQuestion) -> Value {
    let mut value = Object::new();
    value.insert("question", question.question.as_str().into());
    value.insert("header", question.header.as_str().into());
    value.insert("multiSelect", question.multi_select.into());
    value.insert(
        "options",
        Value::Array(
            question
                .options
                .iter()
                .map(|option| {
                    let mut record = Object::new();
                    record.insert("label", option.label.as_str().into());
                    record.insert("description", option.description.as_str().into());
                    Value::Object(record)
                })
                .collect(),
        ),
    );
    Value::Object(value)
}

/// `InterruptedWaitRecord`: a wait and the chat it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct InterruptedWaitRecord {
    /// The chat.
    pub chat_id: String,
    /// What it waits on.
    pub wait: InterruptedWait,
}

/// `InterruptedWaitDatabase`.
#[derive(Debug, Clone, PartialEq)]
pub struct InterruptedWaitDatabase {
    /// Format version.
    pub version: u32,
    /// Saved waits, oldest first.
    pub waits: Vec<InterruptedWaitRecord>,
}

impl InterruptedWaitDatabase {
    /// The stored document (`{ version, waits: [{ chatId, ...wait }] }`).
    pub fn to_value(&self) -> Value {
        let waits: Vec<Value> = self
            .waits
            .iter()
            .map(|record| {
                let mut value = record.wait.to_value().as_object().cloned().unwrap_or_default();
                value.insert("chatId", record.chat_id.as_str().into());
                Value::Object(value)
            })
            .collect();
        let mut document = Object::new();
        document.insert("version", self.version.into());
        document.insert("waits", Value::Array(waits));
        Value::Object(document)
    }
}

/// `emptyInterruptedWaits`.
pub fn empty_interrupted_waits() -> InterruptedWaitDatabase {
    InterruptedWaitDatabase { version: 1, waits: Vec::new() }
}

/// `shortText`: a non-blank string of at most `maximum` code points.
fn short_text(value: Option<&Value>, maximum: usize) -> Option<String> {
    let text = value?.as_str()?;
    if aiden_shared::js::trim(text).is_empty() || text.chars().count() > maximum {
        return None;
    }
    Some(text.to_owned())
}

/// `parseInterruptedWait(record)`.
fn parse_record(value: &Value) -> Option<InterruptedWaitRecord> {
    let record = value.as_object()?;
    let chat_id = short_text(record.get("chatId"), 200)?;
    let wait_id = short_text(record.get("waitId"), 200)?;
    let asked_at = record.get("askedAt")?.as_f64().filter(|at| at.is_finite())?;
    match record.get("kind")?.as_str()? {
        "question" => {
            let questions = parse_ask_user_questions(record.get("questions")?)?;
            Some(InterruptedWaitRecord { chat_id, wait: InterruptedWait::Question { wait_id, asked_at, questions } })
        }
        "approval" => {
            let summary = short_text(record.get("summary"), INTERRUPTED_WAIT_MAX_SUMMARY_LENGTH)?;
            Some(InterruptedWaitRecord { chat_id, wait: InterruptedWait::Approval { wait_id, asked_at, summary } })
        }
        _ => None,
    }
}

/// `normalizeInterruptedWaits(value)`: a hand-edited or older file keeps only the waits that
/// still parse.
pub fn normalize_interrupted_waits(value: Option<&Value>) -> InterruptedWaitDatabase {
    let Some(waits) = value.and_then(|value| value.get("waits")).and_then(Value::as_array) else {
        return empty_interrupted_waits();
    };
    InterruptedWaitDatabase { version: 1, waits: waits.iter().filter_map(parse_record).collect() }
}

/// `clipInterruptedWaitSummary(summary)`.
pub fn clip_interrupted_wait_summary(summary: &str) -> String {
    let compact: String = {
        let mut out = String::new();
        let mut gap = false;
        for c in summary.chars() {
            if aiden_shared::js::is_js_whitespace(c) {
                gap = true;
            } else {
                if gap && !out.is_empty() {
                    out.push(' ');
                }
                gap = false;
                out.push(c);
            }
        }
        out
    };
    let characters: Vec<char> = compact.chars().collect();
    if characters.len() <= INTERRUPTED_WAIT_MAX_SUMMARY_LENGTH {
        characters.into_iter().collect()
    } else {
        let mut clipped: String = characters[..INTERRUPTED_WAIT_MAX_SUMMARY_LENGTH - 1].iter().collect();
        clipped.push('\u{2026}');
        clipped
    }
}

/// `formatRecoveredAskUserQuestionAnswers`.
pub fn format_recovered_ask_user_question_answers(
    questions: &[AskUserQuestion],
    answers: &[AskUserQuestionAnswer],
) -> String {
    format!(
        "Answering the question you asked before Aiden restarted:\n\n{}",
        format_ask_user_question_answers(questions, answers)
    )
}

/// `interruptedWaitSettled({ byPerson, timedOut, quitting })`.
pub fn interrupted_wait_settled(by_person: bool, timed_out: bool, quitting: bool) -> bool {
    by_person || timed_out || !quitting
}

/// `InterruptedWaitPersistence`: the file (or test fake) the waits live in.
pub trait InterruptedWaitPersistence {
    /// Read the saved database.
    fn load(&self) -> InterruptedWaitDatabase;
    /// Mutate and save it.
    fn update(&self, mutation: &mut dyn FnMut(&mut InterruptedWaitDatabase));
}

/// `<userData>/interrupted-waits.json` (`interrupted-waits-main.ts`): a compact [`DataStore`]
/// normalized through [`normalize_interrupted_waits`], so a damaged entry cannot hide the rest.
pub struct InterruptedWaitFile {
    store: aiden_fs::DataStore<Value>,
}

impl InterruptedWaitFile {
    /// The store over `<root>/interrupted-waits.json`.
    pub fn at(root: impl Into<std::path::PathBuf>) -> Self {
        let store = aiden_fs::DataStore::at(
            "interrupted-waits.json",
            empty_interrupted_waits().to_value(),
            root,
            aiden_fs::DataStoreOptions {
                compact: true,
                normalize: Some(std::sync::Arc::new(|value: &Value| {
                    normalize_interrupted_waits(Some(value)).to_value()
                })),
                file_mode: Some(0o600),
                ..Default::default()
            },
        );
        Self { store }
    }
}

impl InterruptedWaitPersistence for InterruptedWaitFile {
    fn load(&self) -> InterruptedWaitDatabase {
        match self.store.load() {
            Ok(value) => normalize_interrupted_waits(Some(&value)),
            Err(_) => empty_interrupted_waits(),
        }
    }

    fn update(&self, mutation: &mut dyn FnMut(&mut InterruptedWaitDatabase)) {
        drop(self.store.mutate(|value| {
            let mut database = normalize_interrupted_waits(Some(value));
            mutation(&mut database);
            *value = database.to_value();
            Ok(())
        }));
    }
}

/// The saved waits, as one fresh read for asking about many chats at once.
#[derive(Debug, Clone, Default)]
pub struct InterruptedWaitSnapshot {
    /// Chats holding a fresh wait.
    pub chat_ids: std::collections::BTreeSet<String>,
    /// The fresh waits.
    pub waits: Vec<InterruptedWaitRecord>,
}

impl InterruptedWaitSnapshot {
    /// `forRun(chatId, runStartedAt)`: the waits asked during the run that began there, questions
    /// first.
    pub fn for_run(&self, chat_id: &str, run_started_at: f64) -> Vec<InterruptedWait> {
        waits_for_run(&self.waits, chat_id, run_started_at)
    }
}

fn waits_for_run(waits: &[InterruptedWaitRecord], chat_id: &str, run_started_at: f64) -> Vec<InterruptedWait> {
    let mut selected: Vec<&InterruptedWait> = waits
        .iter()
        .filter(|record| record.chat_id == chat_id && record.wait.asked_at() >= run_started_at)
        .map(|record| &record.wait)
        .collect();
    selected.sort_by(|left, right| {
        if left.is_question() == right.is_question() {
            left.asked_at().partial_cmp(&right.asked_at()).unwrap_or(std::cmp::Ordering::Equal)
        } else if left.is_question() {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        }
    });
    selected.into_iter().cloned().collect()
}

/// `createInterruptedWaitStore(persistence, now)`.
pub struct InterruptedWaitStore<P: InterruptedWaitPersistence, N: Fn() -> f64> {
    persistence: P,
    now: N,
}

impl<P: InterruptedWaitPersistence, N: Fn() -> f64> InterruptedWaitStore<P, N> {
    /// A store over `persistence`, reading time from `now`.
    pub fn new(persistence: P, now: N) -> Self {
        Self { persistence, now }
    }

    fn fresh(&self, wait: &InterruptedWait) -> bool {
        (self.now)() - wait.asked_at() <= INTERRUPTED_WAIT_MAX_AGE_MS
    }

    /// `remember(chatId, wait)`: save a card the chat's reply is waiting on. A reply can wait on
    /// a question and an approval at once.
    pub fn remember(&self, chat_id: &str, wait: InterruptedWait) {
        self.persistence.update(&mut |draft| {
            let mut kept: Vec<InterruptedWaitRecord> = draft
                .waits
                .iter()
                .filter(|record| record.wait.wait_id() != wait.wait_id() && self.fresh(&record.wait))
                .cloned()
                .collect();
            let same_chat: Vec<String> = kept
                .iter()
                .filter(|record| record.chat_id == chat_id)
                .map(|record| record.wait.wait_id().to_owned())
                .collect();
            let drop_count = same_chat.len().saturating_sub(MAX_INTERRUPTED_WAITS_PER_CHAT.saturating_sub(1));
            let dropped: std::collections::HashSet<String> = same_chat.into_iter().take(drop_count).collect();
            kept.retain(|record| !dropped.contains(record.wait.wait_id()));
            kept.push(InterruptedWaitRecord { chat_id: chat_id.to_owned(), wait: wait.clone() });
            if kept.len() > MAX_INTERRUPTED_WAITS {
                kept.drain(..kept.len() - MAX_INTERRUPTED_WAITS);
            }
            draft.waits = kept;
        });
    }

    /// `forget(waitId, chatId)`: the card was answered, dismissed or withdrawn. True when a
    /// saved wait was removed.
    pub fn forget(&self, wait_id: &str, chat_id: Option<&str>) -> bool {
        let mut removed = false;
        self.persistence.update(&mut |draft| {
            let before = draft.waits.len();
            draft.waits.retain(|record| {
                record.wait.wait_id() != wait_id || (chat_id.is_some() && Some(record.chat_id.as_str()) != chat_id)
            });
            removed = draft.waits.len() < before;
        });
        removed
    }

    /// `forgetChat(chatId)`: the chat was deleted.
    pub fn forget_chat(&self, chat_id: &str) {
        self.persistence.update(&mut |draft| {
            draft.waits.retain(|record| record.chat_id != chat_id);
        });
    }

    /// `snapshot()`: one read of the saved waits.
    pub fn snapshot(&self) -> InterruptedWaitSnapshot {
        let waits: Vec<InterruptedWaitRecord> =
            self.persistence.load().waits.into_iter().filter(|record| self.fresh(&record.wait)).collect();
        InterruptedWaitSnapshot { chat_ids: waits.iter().map(|record| record.chat_id.clone()).collect(), waits }
    }

    /// `prune()`: drop waits too old to offer, so their text does not stay on disk.
    pub fn prune(&self) {
        self.persistence.update(&mut |draft| {
            draft.waits.retain(|record| self.fresh(&record.wait));
        });
    }

    /// `forRun(chatId, runStartedAt)`: the chat's saved waits asked during the run that was cut
    /// short, questions first.
    pub fn for_run(&self, chat_id: &str, run_started_at: f64) -> Vec<InterruptedWait> {
        let waits: Vec<InterruptedWaitRecord> =
            self.persistence.load().waits.into_iter().filter(|record| self.fresh(&record.wait)).collect();
        waits_for_run(&waits, chat_id, run_started_at)
    }
}
