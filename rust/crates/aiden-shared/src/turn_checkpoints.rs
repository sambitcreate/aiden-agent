//! `renderer/shared/turn-checkpoints.ts`: the Git checkpoint the Electron app stores on a reply.
//!
//! This app keeps the record so the turn can still be compared and rolled back there; it does not
//! take checkpoints or roll back itself. It holds only ref names, object ids and counts.

use aiden_json::{Object, Value};

use crate::js::is_safe_integer;

/// `TURN_CHECKPOINT_VERSION`.
const TURN_CHECKPOINT_VERSION: f64 = 1.0;
/// `CHECKPOINT_REF_PREFIX`.
const CHECKPOINT_REF_PREFIX: &str = "refs/aiden/checkpoints/";
const MAX_SEGMENT_CHARS: usize = 160;
const MAX_REF_CHARS: usize = 400;

/// `isSafeCheckpointSegment`.
fn is_safe_segment(value: &str) -> bool {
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
        ("turnId", true, &text(is_safe_segment)),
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
