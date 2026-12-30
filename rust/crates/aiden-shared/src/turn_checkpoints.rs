//! `renderer/shared/turn-checkpoints.ts`: the Git checkpoint a reply keeps, in the exact form both
//! apps read. It holds only ref names, object ids and counts. `aiden_git::turn_checkpoints` takes
//! the checkpoints.

use aiden_json::{Object, Value};

use crate::js::is_safe_integer;

/// `TURN_CHECKPOINT_VERSION`.
const TURN_CHECKPOINT_VERSION: f64 = 1.0;
/// `CHECKPOINT_REF_PREFIX`.
pub const CHECKPOINT_REF_PREFIX: &str = "refs/aiden/checkpoints/";
/// `DEFAULT_TURN_CHECKPOINT_RETENTION`: how many turns of a chat keep their refs.
pub const DEFAULT_TURN_CHECKPOINT_RETENTION: usize = 20;
/// `MAX_TURN_DIFF_BYTES`.
pub const MAX_TURN_DIFF_BYTES: usize = 256 * 1024;
const MAX_SEGMENT_CHARS: usize = 160;
const MAX_REF_CHARS: usize = 400;

/// `TurnCheckpointSummaryV1` as a turn that just ended writes it: not rolled back yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCheckpointSummary {
    /// The turn the refs are named after.
    pub turn_id: String,
    /// The ref of the state before the turn.
    pub pre_ref: String,
    /// The ref of the state after it.
    pub post_ref: String,
    /// The commit `pre_ref` points to.
    pub pre_commit: String,
    /// The commit `post_ref` points to.
    pub post_commit: String,
    /// `HEAD` before the turn, unless there was no commit yet.
    pub pre_head: Option<String>,
    /// `HEAD` after it.
    pub post_head: Option<String>,
    /// One of the two states was a clean `HEAD`.
    pub used_clean_head_fast_path: bool,
    /// Files the turn changed.
    pub file_count: u64,
    /// Lines it added.
    pub additions: u64,
    /// Lines it deleted.
    pub deletions: u64,
    /// When it was recorded.
    pub captured_at_ms: i64,
}

impl TurnCheckpointSummary {
    /// The stored record, in main's key order.
    pub fn to_value(&self) -> Value {
        let mut record = Object::new();
        record.insert("version", TURN_CHECKPOINT_VERSION.into());
        record.insert("turnId", self.turn_id.as_str().into());
        record.insert("preRef", self.pre_ref.as_str().into());
        record.insert("postRef", self.post_ref.as_str().into());
        record.insert("preCommit", self.pre_commit.as_str().into());
        record.insert("postCommit", self.post_commit.as_str().into());
        if let Some(head) = &self.pre_head {
            record.insert("preHead", head.as_str().into());
        }
        if let Some(head) = &self.post_head {
            record.insert("postHead", head.as_str().into());
        }
        if self.used_clean_head_fast_path {
            record.insert("usedCleanHeadFastPath", true.into());
        }
        record.insert("fileCount", Value::Number(self.file_count as f64));
        record.insert("additions", Value::Number(self.additions as f64));
        record.insert("deletions", Value::Number(self.deletions as f64));
        record.insert("hasChanges", (self.file_count > 0).into());
        record.insert("capturedAt", Value::Number(self.captured_at_ms as f64));
        Value::Object(record)
    }
}

/// `isSafeCheckpointSegment`: a chat or turn id that may name a checkpoint ref.
pub fn is_safe_checkpoint_segment(value: &str) -> bool {
    (1..=MAX_SEGMENT_CHARS).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        && !value.contains("..")
        && !value.starts_with('.')
        && !value.ends_with('.')
}

/// `isCheckpointRef`.
fn is_checkpoint_ref(value: &str) -> bool {
    value.starts_with(CHECKPOINT_REF_PREFIX)
        && value.encode_utf16().count() <= MAX_REF_CHARS
        && !value.contains("..")
        && !value.contains([' ', '\0'])
}

/// `isGitOid`.
fn is_git_oid(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn is_count(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| is_safe_integer(n) && n >= 0.0)
}

/// A field's name, whether the record needs it, and what its value must be.
type Field<'a> = (&'a str, bool, &'a dyn Fn(&Value) -> bool);

/// `parseTurnCheckpointSummaryV1`: strict replay; anything malformed drops the whole record, and
/// unknown keys are never carried forward.
pub fn parse_turn_checkpoint_summary_v1(value: &Value) -> Option<Value> {
    let text = |check: fn(&str) -> bool| move |value: &Value| value.as_str().is_some_and(check);
    let fields: [Field<'_>; 15] = [
        ("version", true, &|value| value.as_f64() == Some(TURN_CHECKPOINT_VERSION)),
        ("turnId", true, &text(is_safe_checkpoint_segment)),
        ("preRef", true, &text(is_checkpoint_ref)),
        ("postRef", true, &text(is_checkpoint_ref)),
        ("preCommit", true, &text(is_git_oid)),
        ("postCommit", true, &text(is_git_oid)),
        ("preHead", false, &text(is_git_oid)),
        ("postHead", false, &text(is_git_oid)),
        ("usedCleanHeadFastPath", false, &|value| value.as_bool().is_some()),
        ("fileCount", true, &is_count),
        ("additions", true, &is_count),
        ("deletions", true, &is_count),
        ("hasChanges", true, &|value| value.as_bool().is_some()),
        ("capturedAt", true, &is_count),
        ("rolledBackAt", false, &is_count),
    ];
    let record = value.as_object()?;
    let mut summary = Object::new();
    for (key, required, valid) in fields {
        match record.get(key) {
            Some(value) if valid(value) => {
                summary.insert(key, value.clone());
            }
            None if !required => {}
            _ => return None,
        }
    }
    Some(Value::Object(summary))
}

/// The checkpoints a saved chat's replies keep, oldest first.
pub fn recorded_checkpoints(chat: &Object) -> impl DoubleEndedIterator<Item = &Object> {
    let messages = chat.get("messages").and_then(Value::as_array).into_iter().flatten();
    messages
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
        .filter_map(|message| message.get("turnCheckpoint")?.as_object())
}

/// The strict checkpoint of one turn of a saved chat.
pub fn recorded_checkpoint(chat: &Object, turn_id: &str) -> Option<RecordedTurnCheckpoint> {
    recorded_checkpoints(chat)
        .find(|checkpoint| checkpoint.get("turnId").and_then(Value::as_str) == Some(turn_id))
        .and_then(RecordedTurnCheckpoint::parse)
}

/// Whether a turn of a saved chat changed files.
pub fn has_recorded_edits(chat: Option<&Object>) -> bool {
    chat.into_iter().flat_map(recorded_checkpoints).any(|kept| kept.get("hasChanges") == Some(&Value::Bool(true)))
}

/// What the app shows and compares of a saved checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedTurnCheckpoint {
    /// The turn.
    pub turn_id: String,
    /// The ref of the state before it.
    pub pre_ref: String,
    /// The ref of the state after it.
    pub post_ref: String,
    /// `HEAD` before it.
    pub pre_head: Option<String>,
    /// `HEAD` after it.
    pub post_head: Option<String>,
    /// Files it changed.
    pub file_count: u64,
    /// Lines it added.
    pub additions: u64,
    /// Lines it deleted.
    pub deletions: u64,
    /// It changed files.
    pub has_changes: bool,
    /// Its files were put back.
    pub rolled_back: bool,
}

impl RecordedTurnCheckpoint {
    /// Reads a reply's `turnCheckpoint`; anything malformed is none.
    pub fn parse(checkpoint: &Object) -> Option<Self> {
        let record = parse_turn_checkpoint_summary_v1(&Value::Object(checkpoint.clone()))?;
        let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
        let count = |key: &str| record.get(key).and_then(Value::as_f64).unwrap_or_default() as u64;
        Some(Self {
            turn_id: text("turnId")?,
            pre_ref: text("preRef")?,
            post_ref: text("postRef")?,
            pre_head: text("preHead"),
            post_head: text("postHead"),
            file_count: count("fileCount"),
            additions: count("additions"),
            deletions: count("deletions"),
            has_changes: record.get("hasChanges") == Some(&Value::Bool(true)),
            rolled_back: record.get("rolledBackAt").is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    fn checkpoint() -> Object {
        let oid = |c: &str| c.repeat(40);
        let Value::Object(record) = json!({
            "version": 1, "turnId": "turn-1",
            "preRef": "refs/aiden/checkpoints/chat/turn-1/pre", "postRef": "refs/aiden/checkpoints/chat/turn-1/post",
            "preCommit": oid("a"), "postCommit": oid("b"), "preHead": oid("c"), "postHead": oid("c"),
            "usedCleanHeadFastPath": true, "fileCount": 2, "additions": 10, "deletions": 3, "hasChanges": true,
            "capturedAt": 1999, "rolledBackAt": 2500
        }) else {
            unreachable!("an object literal")
        };
        record
    }

    #[test]
    fn a_checkpoint_is_kept_whole_and_an_unknown_key_is_left_out() {
        let whole = Value::Object(checkpoint());
        assert_eq!(parse_turn_checkpoint_summary_v1(&whole), Some(whole.clone()));
        let mut more = checkpoint();
        more.insert("patch", "diff".into());
        assert_eq!(parse_turn_checkpoint_summary_v1(&Value::Object(more)), Some(whole));
        for optional in ["preHead", "postHead", "usedCleanHeadFastPath", "rolledBackAt"] {
            let mut less = checkpoint();
            less.remove(optional);
            let less = Value::Object(less);
            assert_eq!(parse_turn_checkpoint_summary_v1(&less), Some(less.clone()), "{optional}");
        }
    }

    #[test]
    fn a_malformed_checkpoint_is_dropped() {
        for (key, value) in [
            ("version", json!(2)),
            ("turnId", json!("../x")),
            ("turnId", json!("")),
            ("preRef", json!("refs/heads/main")),
            ("postRef", json!("refs/aiden/checkpoints/a b")),
            ("preCommit", json!("A".repeat(40))),
            ("postCommit", json!("a".repeat(39))),
            ("preHead", json!(null)),
            ("usedCleanHeadFastPath", json!("yes")),
            ("fileCount", json!(-1)),
            ("additions", json!(1.5)),
            ("hasChanges", json!(1)),
            ("rolledBackAt", json!("now")),
        ] {
            let mut bad = checkpoint();
            bad.insert(key, value.clone());
            assert_eq!(parse_turn_checkpoint_summary_v1(&Value::Object(bad)), None, "{key} {value:?}");
        }
        let mut missing = checkpoint();
        missing.remove("capturedAt");
        assert_eq!(parse_turn_checkpoint_summary_v1(&Value::Object(missing)), None);
        assert_eq!(parse_turn_checkpoint_summary_v1(&json!([1])), None);
    }
}
