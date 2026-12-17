//! Changes sent from a Bot's panels whose outcome isn't known yet (`bot-peer-journal.ts`,
//! `open-work-journal.ts`, `routine-model-journal.ts` and the watches' saved request).
//!
//! Each request is saved before it is sent. A lost answer, or Aiden closing in between, leaves it
//! here to be retried under the same identity, so nothing is ever done twice.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aiden_shared::bots::local_pending::{
    PendingKeyValueStore, assert_bot_can_save_pending_changes, encode_uri_component, forget_bot_pending_changes,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::locked;

/// The file name in the profile.
pub const PENDING_CHANGES_FILE: &str = "bot-pending-changes.json";
/// The host remembers a request's identity for a day; past this a retry could act twice.
const RETRY_MAX_AGE_MS: i64 = 23 * 60 * 60 * 1_000;
const UNREADABLE: &str = "This device’s saved Bot changes need review.";
const TOO_OLD: &str = "This request is too old to retry safely. Its outcome remains unconfirmed.";

/// What a change is about. One change per slot waits at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeSlot {
    Watch,
    OpenWork,
    RoutineModel { routine_id: String },
    PeerSettings,
    PeerStop { exchange_id: String },
}

impl ChangeSlot {
    fn prefix(&self, bot_id: &str) -> String {
        let bot = encode_uri_component(bot_id);
        match self {
            // The watches keep one request per Bot, so its key is the whole name.
            Self::Watch => format!("aiden:pending-connector-watch:{bot_id}"),
            Self::OpenWork => format!("aiden:open-work:pending:{bot}:"),
            Self::RoutineModel { routine_id } => {
                format!("aiden:routine-model:pending:{bot}:{}:", encode_uri_component(routine_id))
            }
            Self::PeerSettings => format!("aiden:bot-peer:pending:{bot}:settings:"),
            Self::PeerStop { exchange_id } => {
                format!("aiden:bot-peer:pending:{bot}:stop:{}:", encode_uri_component(exchange_id))
            }
        }
    }

    fn key(&self, bot_id: &str, mutation_id: &str) -> String {
        match self {
            Self::Watch => self.prefix(bot_id),
            _ => format!("{}{mutation_id}", self.prefix(bot_id)),
        }
    }

    fn holds(&self, bot_id: &str, key: &str) -> bool {
        match self {
            Self::Watch => key == self.prefix(bot_id),
            _ => key.starts_with(&self.prefix(bot_id)),
        }
    }

    /// Why a new change can't be sent while an earlier one waits.
    fn waiting(&self) -> &'static str {
        match self {
            Self::Watch => "Another saved watch change needs confirmation. Retry that request first.",
            Self::OpenWork => "Confirm the saved Open work change before making another.",
            Self::RoutineModel { .. } => "Confirm the device’s saved model change first.",
            Self::PeerSettings | Self::PeerStop { .. } => "Confirm the saved request for this control first.",
        }
    }

    /// Whether the host forgets this kind of request's identity after a day.
    fn expires(&self) -> bool {
        matches!(self, Self::RoutineModel { .. } | Self::PeerSettings | Self::PeerStop { .. })
    }
}

/// One saved request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedChange {
    pub created_at: i64,
    pub attempts: u32,
    pub mutation_id: String,
    pub request: Value,
}

/// How a request is being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// For the first time.
    First,
    /// Again, unchanged, because its answer was lost.
    Again,
    /// Again, with fresh proof from the host that it still waits for this one, however old it is.
    AgainWhileHostWaits,
}

/// A request that was saved and is now being sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentChange {
    key: String,
    mutation_id: String,
    attempts: u32,
}

impl SentChange {
    /// Whether an earlier attempt's outcome is still unknown.
    pub fn is_retry(&self) -> bool {
        self.attempts > 1
    }
}

/// What the host's answer says about a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOutcome {
    Confirmed,
    /// The host refused it. That says nothing about an earlier attempt whose answer was lost.
    Refused,
    Unknown,
}

/// Why a request wasn't sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotSent {
    /// The same control is already sending one.
    Busy,
    Refused(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    entries: BTreeMap<String, String>,
}

impl PendingKeyValueStore for Document {
    fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    fn get(&self, key: &str) -> Option<String> {
        self.entries.get(key).cloned()
    }

    fn set(&mut self, key: &str, value: &str) {
        self.entries.insert(key.to_owned(), value.to_owned());
    }

    fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

impl Document {
    fn changes(&self, bot_id: &str, slot: &ChangeSlot) -> Result<Vec<(String, SavedChange)>, String> {
        let mut rows = Vec::new();
        for (key, text) in self.entries.iter().filter(|(key, _)| slot.holds(bot_id, key)) {
            let change: SavedChange = serde_json::from_str(text).map_err(|_| UNREADABLE.to_owned())?;
            if slot.key(bot_id, &change.mutation_id) != *key {
                return Err(UNREADABLE.to_owned());
            }
            rows.push((key.clone(), change));
        }
        rows.sort_by(|(left_key, left), (right_key, right)| {
            left.created_at.cmp(&right.created_at).then_with(|| left_key.cmp(right_key))
        });
        Ok(rows)
    }
}

/// The saved requests of one profile.
#[derive(Debug)]
pub struct PendingChanges {
    path: PathBuf,
    /// Requests being sent right now. Held while the file changes, so writes never interleave.
    sending: Mutex<HashSet<String>>,
}

impl PendingChanges {
    pub fn new(profile_dir: &Path) -> Self {
        Self { path: profile_dir.join(PENDING_CHANGES_FILE), sending: Mutex::default() }
    }

    fn read(&self) -> Result<Document, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Document { version: 1, entries: BTreeMap::new() });
            }
            Err(_) => return Err(UNREADABLE.to_owned()),
        };
        // A file this build can't read may hold requests already sent, so it is never replaced.
        serde_json::from_str::<Document>(&text)
            .ok()
            .filter(|document| document.version == 1)
            .ok_or_else(|| UNREADABLE.to_owned())
    }

    fn write(&self, document: &Document) -> Result<(), String> {
        let value = serde_json::to_value(document).map_err(|error| error.to_string())?;
        let options =
            aiden_fs::WriteJson { space: Some(2), trailing_newline: true, write: aiden_fs::WriteAtomic::default() };
        aiden_fs::write_json_atomic(&self.path, &aiden_json::Value::from(value), options)
            .map_err(|_| "This device couldn’t save the change safely.".to_owned())
    }

    /// Saves a request before it is sent.
    pub fn record(
        &self,
        bot_id: &str,
        slot: &ChangeSlot,
        mutation_id: &str,
        request: &Value,
        now_ms: i64,
        attempt: Attempt,
    ) -> Result<SentChange, NotSent> {
        let mut sending = locked(&self.sending);
        if sending.iter().any(|key| slot.holds(bot_id, key)) {
            return Err(NotSent::Busy);
        }
        let mut document = self.read().map_err(NotSent::Refused)?;
        assert_bot_can_save_pending_changes(&document, bot_id).map_err(NotSent::Refused)?;
        let waiting = document.changes(bot_id, slot).map_err(NotSent::Refused)?;
        let previous = waiting.iter().find(|(_, change)| change.mutation_id == mutation_id).map(|(_, change)| change);
        let allowed = match attempt {
            Attempt::First => waiting.is_empty(),
            Attempt::Again | Attempt::AgainWhileHostWaits => previous.is_some_and(|change| change.request == *request),
        };
        if !allowed {
            return Err(NotSent::Refused(slot.waiting().to_owned()));
        }
        if let Some(previous) = previous
            && slot.expires()
            && !(0..RETRY_MAX_AGE_MS).contains(&(now_ms - previous.created_at))
            && attempt != Attempt::AgainWhileHostWaits
        {
            return Err(NotSent::Refused(TOO_OLD.to_owned()));
        }
        let change = SavedChange {
            created_at: previous.map_or(now_ms, |change| change.created_at),
            attempts: previous.map_or(0, |change| change.attempts) + 1,
            mutation_id: mutation_id.to_owned(),
            request: request.clone(),
        };
        let key = slot.key(bot_id, mutation_id);
        let text = serde_json::to_string(&change).map_err(|error| NotSent::Refused(error.to_string()))?;
        document.set(&key, &text);
        self.write(&document).map_err(NotSent::Refused)?;
        sending.insert(key.clone());
        Ok(SentChange { key, mutation_id: mutation_id.to_owned(), attempts: change.attempts })
    }

    /// Settles what was sent. Only a confirmation, or a refusal of the first attempt, lets go of it.
    pub fn settle(&self, sent: &SentChange, outcome: ChangeOutcome) -> Result<(), String> {
        let mut sending = locked(&self.sending);
        sending.remove(&sent.key);
        let done = match outcome {
            ChangeOutcome::Confirmed => true,
            ChangeOutcome::Refused => !sent.is_retry(),
            ChangeOutcome::Unknown => false,
        };
        if done { self.remove(&sent.key, &sent.mutation_id).map(drop) } else { Ok(()) }
    }

    fn remove(&self, key: &str, mutation_id: &str) -> Result<bool, String> {
        let mut document = self.read()?;
        let saved = document.get(key).and_then(|text| serde_json::from_str::<SavedChange>(&text).ok());
        if saved.is_none_or(|change| change.mutation_id != mutation_id) {
            return Ok(false);
        }
        document.remove(key);
        self.write(&document).map(|()| true)
    }

    /// The host itself reports this request done. Returns whether one was waiting.
    pub fn confirm(&self, bot_id: &str, slot: &ChangeSlot, mutation_id: &str) -> Result<bool, String> {
        let key = slot.key(bot_id, mutation_id);
        let sending = locked(&self.sending);
        // One being sent right now settles with its own answer.
        if sending.contains(&key) { Ok(false) } else { self.remove(&key, mutation_id) }
    }

    /// Requests whose outcome is unknown, oldest first. One being sent right now isn't there yet.
    pub fn waiting(&self, bot_id: &str, slot: &ChangeSlot) -> Result<Vec<SavedChange>, String> {
        let sending = locked(&self.sending);
        Ok(self
            .read()?
            .changes(bot_id, slot)?
            .into_iter()
            .filter(|(key, _)| !sending.contains(key))
            .map(|(_, change)| change)
            .collect())
    }

    /// The Bot is gone: its requests go with it, and a late answer can't bring one back.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        let _sending = locked(&self.sending);
        let mut document = self.read()?;
        forget_bot_pending_changes(&mut document, bot_id);
        self.write(&document)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    const BOT: &str = "bot-1";
    const HOUR: i64 = 60 * 60 * 1_000;

    fn store() -> (tempfile::TempDir, PendingChanges) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = PendingChanges::new(dir.path());
        (dir, store)
    }

    #[test]
    fn a_request_whose_answer_was_lost_survives_a_restart_and_only_it_can_be_sent_again() {
        let (dir, store) = store();
        let request = json!({ "botId": BOT, "mutationId": "m-1", "name": "Receipts" });
        store.record(BOT, &ChangeSlot::Watch, "m-1", &request, 10, Attempt::First).expect("saved");
        assert_eq!(store.waiting(BOT, &ChangeSlot::Watch), Ok(Vec::new()), "it is still being sent");
        assert_eq!(
            store.record(BOT, &ChangeSlot::Watch, "m-2", &json!({}), 11, Attempt::First),
            Err(NotSent::Busy),
            "a second press while it is being sent sends nothing"
        );

        let restarted = PendingChanges::new(dir.path());
        let waiting = restarted.waiting(BOT, &ChangeSlot::Watch).expect("waiting");
        assert_eq!(waiting.iter().map(|change| &change.request).collect::<Vec<_>>(), vec![&request]);
        assert!(matches!(
            restarted.record(BOT, &ChangeSlot::Watch, "m-2", &json!({}), 12, Attempt::First),
            Err(NotSent::Refused(_))
        ));
        let changed = json!({ "botId": BOT, "mutationId": "m-1", "name": "Something else" });
        assert!(matches!(
            restarted.record(BOT, &ChangeSlot::Watch, "m-1", &changed, 12, Attempt::Again),
            Err(NotSent::Refused(_))
        ));
        let again = restarted.record(BOT, &ChangeSlot::Watch, "m-1", &request, 12, Attempt::Again).expect("retry");
        assert!(again.is_retry());
        restarted.settle(&again, ChangeOutcome::Refused).expect("settle");
        assert_eq!(
            restarted.waiting(BOT, &ChangeSlot::Watch).expect("waiting").len(),
            1,
            "a refused retry says nothing about the first attempt"
        );
        let last = restarted.record(BOT, &ChangeSlot::Watch, "m-1", &request, 13, Attempt::Again).expect("retry");
        restarted.settle(&last, ChangeOutcome::Confirmed).expect("settle");
        assert_eq!(restarted.waiting(BOT, &ChangeSlot::Watch), Ok(Vec::new()));
    }

    #[test]
    fn a_refused_first_attempt_lets_go_and_a_host_receipt_settles_a_lost_one() {
        let (_dir, store) = store();
        let request = json!({ "action": "add" });
        let first = store.record(BOT, &ChangeSlot::OpenWork, "m-1", &request, 1, Attempt::First).expect("saved");
        store.settle(&first, ChangeOutcome::Refused).expect("settle");
        assert_eq!(store.waiting(BOT, &ChangeSlot::OpenWork), Ok(Vec::new()));

        let second = store.record(BOT, &ChangeSlot::OpenWork, "m-2", &request, 2, Attempt::First).expect("saved");
        assert_eq!(store.confirm(BOT, &ChangeSlot::OpenWork, "m-2"), Ok(false), "its own answer settles it");
        store.settle(&second, ChangeOutcome::Unknown).expect("settle");
        assert_eq!(store.confirm(BOT, &ChangeSlot::OpenWork, "m-1"), Ok(false));
        assert_eq!(store.confirm(BOT, &ChangeSlot::OpenWork, "m-2"), Ok(true));
        assert_eq!(store.waiting(BOT, &ChangeSlot::OpenWork), Ok(Vec::new()));
    }

    #[test]
    fn an_old_stop_is_sent_again_only_while_the_host_still_holds_it() {
        let (_dir, store) = store();
        let slot = ChangeSlot::PeerStop { exchange_id: "ex/1".to_owned() };
        let request = json!({ "exchangeId": "ex/1" });
        let sent = store.record(BOT, &slot, "m-1", &request, 0, Attempt::First).expect("saved");
        store.settle(&sent, ChangeOutcome::Unknown).expect("settle");
        assert_eq!(
            store.record(BOT, &slot, "m-1", &request, 24 * HOUR, Attempt::Again),
            Err(NotSent::Refused(TOO_OLD.to_owned()))
        );
        store
            .record(BOT, &slot, "m-1", &request, 24 * HOUR, Attempt::AgainWhileHostWaits)
            .expect("the host still holds it");
    }

    #[test]
    fn deleting_a_bot_drops_its_requests_and_keeps_every_other_bots() {
        let (_dir, store) = store();
        let model = ChangeSlot::RoutineModel { routine_id: "r-1".to_owned() };
        for (bot, slot) in [(BOT, &ChangeSlot::Watch), (BOT, &model), ("bot-10", &ChangeSlot::Watch)] {
            let sent = store.record(bot, slot, "m-1", &json!({}), 1, Attempt::First).expect("saved");
            store.settle(&sent, ChangeOutcome::Unknown).expect("settle");
        }
        store.forget_bot(BOT).expect("forget");
        assert_eq!(store.waiting(BOT, &ChangeSlot::Watch), Ok(Vec::new()));
        assert_eq!(store.waiting(BOT, &model), Ok(Vec::new()));
        assert_eq!(store.waiting("bot-10", &ChangeSlot::Watch).expect("waiting").len(), 1);
        assert!(matches!(
            store.record(BOT, &ChangeSlot::Watch, "m-2", &json!({}), 2, Attempt::First),
            Err(NotSent::Refused(_))
        ));
    }

    #[test]
    fn a_file_this_build_cannot_read_is_kept_and_blocks_new_changes() {
        let (dir, store) = store();
        let path = dir.path().join(PENDING_CHANGES_FILE);
        std::fs::write(&path, "{\"version\":2,\"entries\":{}}").expect("write");
        assert!(matches!(
            store.record(BOT, &ChangeSlot::Watch, "m-1", &json!({}), 1, Attempt::First),
            Err(NotSent::Refused(_))
        ));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{\"version\":2,\"entries\":{}}");
    }
}
