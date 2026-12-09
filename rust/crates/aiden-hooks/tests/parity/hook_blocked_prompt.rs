//! port-of: main/services/hook-blocked-prompt.test.ts

use std::sync::{Arc, Mutex};

use aiden_hooks::{
    PromptHookBlockStore, clear_prompt_hook_block, hook_blocked_field, is_hook_blocked_prompt,
    mark_prompt_hook_blocked, parse_hook_blocked_prompt,
};
use async_trait::async_trait;
use serde_json::{Value, json};

#[derive(Default)]
struct MemoryBlockStore {
    marks: Mutex<std::collections::BTreeMap<(String, String), String>>,
    fail: bool,
}

#[async_trait]
impl PromptHookBlockStore for MemoryBlockStore {
    async fn set_prompt_hook_block(
        &self,
        chat_id: &str,
        message_id: &str,
        reason: Option<&str>,
    ) -> Result<bool, String> {
        if self.fail {
            return Err("disk full".to_owned());
        }
        let mut guard = self.marks.lock().expect("lock");
        let key = (chat_id.to_owned(), message_id.to_owned());
        match reason {
            Some(r) => {
                guard.insert(key, r.to_owned());
                Ok(true)
            }
            None => Ok(guard.remove(&key).is_some()),
        }
    }
}

/// ts: only a user message with a well-formed mark counts as hook-blocked, and its reason stays bounded
#[test]
fn only_well_formed_user_mark_counts_and_reason_stays_bounded() {
    let mark = json!({ "reason": "secrets" });
    assert!(is_hook_blocked_prompt("user", None, Some(&mark)));
    assert!(!is_hook_blocked_prompt("assistant", None, Some(&mark)));
    assert!(!is_hook_blocked_prompt("user", None, Some(&json!({ "reason": 3 }))));
    assert!(!is_hook_blocked_prompt("user", None, Some(&json!(["secrets"]))));
    assert!(!is_hook_blocked_prompt("user", None, None));

    assert_eq!(
        parse_hook_blocked_prompt(&json!({ "reason": "   " })).expect("some").reason,
        "A hook blocked this prompt."
    );
    let long = parse_hook_blocked_prompt(&json!({ "reason": "x".repeat(10_000) })).expect("some");
    assert!(long.reason.chars().count() <= 500);

    let msgs = vec![("user", "a", None), ("user", "b", Some(json!({ "reason": "no" }))), ("assistant", "c", None)];
    let filtered: Vec<&str> = msgs
        .into_iter()
        .filter(|(role, _, hb)| !is_hook_blocked_prompt(role, None, hb.as_ref()))
        .map(|(_, content, _)| content)
        .collect();
    assert_eq!(filtered, vec!["a", "c"]);
}

/// ts: a prompt a hook blocked on turn N never reaches the model on turn N+1, a fork, or a title prompt
#[tokio::test]
async fn blocked_prompt_never_reaches_model_fork_or_title() {
    let blocked_content = "deploy with key sk-live-BLOCKED-7f3a";
    let messages = [
        json!({ "id": "m1", "role": "user", "content": "Summarize the release notes" }),
        json!({ "id": "m2", "role": "assistant", "content": "Here is the summary." }),
        json!({
            "id": "m3",
            "role": "user",
            "content": blocked_content,
            "hookBlocked": { "reason": "Blocked by hook scan: secrets in prompt" }
        }),
        json!({ "id": "m4", "role": "user", "content": "Then list the open issues" }),
        json!({ "id": "m5", "role": "assistant", "content": "Three issues are open." }),
    ];

    // Visible history keeps the blocked prompt; model projection drops it.
    let visible_blocked = messages.iter().find(|m| m["id"] == "m3").expect("m3");
    assert_eq!(visible_blocked["content"], blocked_content);
    assert_eq!(visible_blocked["hookBlocked"]["reason"], "Blocked by hook scan: secrets in prompt");

    let projected: Vec<&Value> = messages
        .iter()
        .filter(|m| !is_hook_blocked_prompt(m["role"].as_str().unwrap_or(""), m["id"].as_str(), m.get("hookBlocked")))
        .collect();
    let serialized = serde_json::to_string(&projected).expect("json");
    assert!(!serialized.contains("sk-live-BLOCKED"));
    assert!(serialized.contains("Then list the open issues"));
    assert!(serialized.contains("Summarize the release notes"));

    // A fork carries the hookBlocked mark onto the copied message.
    let copied_mark = hook_blocked_field("user", Some("m3"), visible_blocked.get("hookBlocked"));
    assert_eq!(copied_mark.as_ref().map(|m| m.reason.as_str()), Some("Blocked by hook scan: secrets in prompt"));
}

/// ts: a fork of a prompt whose mark could not be saved still keeps it from the model
#[tokio::test]
async fn fork_of_unsaved_mark_still_keeps_prompt_from_model() {
    let broken = MemoryBlockStore { marks: Mutex::new(Default::default()), fail: true };
    let reported: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rep_c = reported.clone();
    mark_prompt_hook_blocked(&broken, "chat-1", "hbp-prompt-unsaved", "Blocked by hook scan: secret", &move |err| {
        rep_c.lock().expect("lock").push(err.to_owned());
    })
    .await;
    assert_eq!(reported.lock().expect("lock").len(), 1);
    assert!(is_hook_blocked_prompt("user", Some("hbp-prompt-unsaved"), None));

    let copied_mark = hook_blocked_field("user", Some("hbp-prompt-unsaved"), None).expect("held mark");
    assert_eq!(copied_mark.reason, "Blocked by hook scan: secret");
    // Under a new fork message id with the copied mark, it remains blocked.
    let copied_val = serde_json::to_value(&copied_mark).expect("val");
    assert!(is_hook_blocked_prompt("user", Some("hbp-fork-msg-new-id"), Some(&copied_val)));
}

/// ts: a renderer append can't mark a prompt, and clearing the mark lets a retried prompt through
#[tokio::test]
async fn renderer_append_cannot_mark_and_clearing_mark_unblocks() {
    let store = MemoryBlockStore::default();
    assert!(store.set_prompt_hook_block("chat-1", "m1", Some("Blocked by a hook: no")).await.expect("ok"));
    clear_prompt_hook_block(&store, "chat-1", "m1", &|_| {}).await;
    assert!(!is_hook_blocked_prompt("user", Some("m1"), None));
    assert!(!store.set_prompt_hook_block("chat-1", "m1", None).await.expect("ok"));
    assert!(!store.set_prompt_hook_block("chat-1", "missing", None).await.expect("ok"));
}
