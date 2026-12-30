//! A Bot's `session.sqlite` in Pi Durable's own format (`@earendil-works/pi-durable/storage/sqlite`,
//! schema 3), read and written.
//!
//! The Electron app and this one open the same file, so nothing here converts a conversation: Pi's
//! tables are the only record, every commit leaves a state Pi itself could have written, and what
//! this app does not know is left as it is or, when it could be misread, refused before any write.

mod changes;
mod commit;
mod compactions;
mod docs;
mod legacy;
mod open;
mod records;
mod request_lookup;
mod resend;
mod runs;
mod schema;
mod serve_import;
mod tools;

pub(crate) use commit::{Commit, EntryDraft, Head, agent_model};
pub(crate) use compactions::compaction;
pub(crate) use docs::{read_doc_key, scoped_docs, set_doc_key};
pub(crate) use open::{BOT_SQLITE_MAX_PAGE_COUNT, open_session, open_session_with_max_pages, prepare, save_partial_at};
pub(crate) use records::{Names, entry_page, submission_input, submission_record};
pub(crate) use request_lookup::{SavedRequest, has_unfinished_input, saved_request};
pub(crate) use resend::resent_entries;
pub(crate) use runs::{Outcome, ResumePoint, park, running_task};
pub use serve_import::{ServeSessionImport, import_serve_session};
pub(crate) use tools::{CallPlace, ToolCallState, ToolOutcome, finished_round, memo, waiting_calls};

use serde_json::{Map, Value};

use crate::durable_harness::DurableError;

/// The conversation every Bot talks in; Pi gives it id 1.
pub(crate) const ROOT: i64 = 1;

pub(crate) const GENERATION_TASK: &str = "pi.generation";
pub(crate) const TOOL_TASK: &str = "pi.tool";
pub(crate) const COMPACTION_TASK: &str = "pi.compaction";

const LIVE_DOC: &str = "pi.live";
const INBOX_DOC: &str = "pi.inbox";
const USAGE_DOC: &str = "pi.usage";
const PROVIDER_DOC: &str = "pi.provider";
const AGENT_DOC: &str = "pi.agent";

/// A saved session that does not hold together. Never guessed at.
pub(crate) fn unreadable(what: &str) -> DurableError {
    DurableError::Storage(format!("This Bot's saved conversation could not be read: {what}."))
}

pub(crate) fn parse(raw: &str, what: &str) -> Result<Value, DurableError> {
    serde_json::from_str(raw).map_err(|_| unreadable(what))
}

pub(crate) fn parse_object(raw: &str, what: &str) -> Result<Map<String, Value>, DurableError> {
    match parse(raw, what)? {
        Value::Object(object) => Ok(object),
        _ => Err(unreadable(what)),
    }
}

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

fn id_of(object: &Map<String, Value>, key: &str) -> Option<i64> {
    object.get(key).and_then(Value::as_i64)
}

fn ids_of(value: Option<&Value>) -> Vec<i64> {
    value.and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
}
