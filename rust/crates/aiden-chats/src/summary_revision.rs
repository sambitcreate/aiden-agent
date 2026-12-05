//! Chat summary revisions (`main/services/chat-summary-revision.ts`).

use aiden_core::IdSource;
use aiden_json::{Object, Value};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// `SUMMARY_REVISION`: `^rev_[A-Za-z0-9_-]{43}$`.
pub fn is_chat_summary_revision(value: &str) -> bool {
    value.len() == 47
        && value.starts_with("rev_")
        && value.bytes().skip(4).all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `chatSummaryRevision(meta)`: the stored revision when well formed, otherwise the deterministic
/// legacy token over `{id, workspaceId, title, createdAt, updatedAt}`.
pub fn chat_summary_revision(meta: &Object) -> String {
    if let Some(revision) = meta.get("summaryRevision").and_then(Value::as_str)
        && is_chat_summary_revision(revision)
    {
        return revision.to_owned();
    }
    let mut legacy = Object::new();
    for key in ["id", "workspaceId", "title", "createdAt", "updatedAt"] {
        let value = match (key, meta.get(key)) {
            ("workspaceId", None | Some(Value::Null)) => Some(Value::from("default")),
            (_, value) => value.cloned(),
        };
        // JSON.stringify omits `undefined` members.
        if let Some(value) = value {
            legacy.insert(key, value);
        }
    }
    let digest = Sha256::digest(aiden_json::to_string(&Value::Object(legacy)).as_bytes());
    format!("rev_{}", URL_SAFE_NO_PAD.encode(digest))
}

/// `newChatSummaryRevision()`: an unpredictable token. TS draws 32 random bytes; the port hashes
/// two ids from the injected source (random in production, sequential in tests).
pub fn new_chat_summary_revision(ids: &dyn IdSource) -> String {
    let mut hasher = Sha256::new();
    hasher.update(ids.uuid().as_bytes());
    hasher.update(ids.uuid().as_bytes());
    format!("rev_{}", URL_SAFE_NO_PAD.encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::SequentialIds;
    use aiden_json::json;

    #[test]
    fn legacy_rows_get_a_stable_token_and_stored_tokens_win() {
        let meta = json!({ "id": "c", "title": "T", "createdAt": 1, "updatedAt": 2 });
        let legacy = chat_summary_revision(meta.as_object().unwrap());
        assert!(is_chat_summary_revision(&legacy));
        // sha256 of {"id":"c","workspaceId":"default","title":"T","createdAt":1,"updatedAt":2}
        let digest = Sha256::digest(br#"{"id":"c","workspaceId":"default","title":"T","createdAt":1,"updatedAt":2}"#);
        assert_eq!(legacy, format!("rev_{}", URL_SAFE_NO_PAD.encode(digest)));
        let fresh = new_chat_summary_revision(&SequentialIds::new(1, 1));
        assert!(is_chat_summary_revision(&fresh));
        let stored = json!({ "id": "c", "summaryRevision": fresh.clone() });
        assert_eq!(chat_summary_revision(stored.as_object().unwrap()), fresh);
        assert!(!is_chat_summary_revision("rev_short"));
    }
}
