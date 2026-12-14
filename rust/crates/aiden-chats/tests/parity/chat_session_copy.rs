//! port-of: main/services/chat-session-copy.test.ts

use std::fs;

use aiden_chats::{AppendMeta, CopyForkSummary, CopyVisibleHistory, ForkSummaryUpdate, NewChat};
use aiden_json::{Object, Value, json};

use crate::support::{Scratch, id, messages, store};

/// ts: clone and fork copy visible linear history with fresh identities
#[test]
fn clone_and_fork_copy_visible_linear_history_with_fresh_identities() {
    let dir = Scratch::new("aiden-chat-copy-");
    let store = store(dir.path());
    let chat = store
        .create(NewChat {
            title: Some("Visible session".into()),
            workspace_id: Some("workspace-copy".into()),
            provider_id: Some("provider-copy".into()),
            model: Some("model-copy".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    store
        .append_message(
            &chat_id,
            &json!({ "role": "system", "content": "PRIVATE SYSTEM STATE" }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({
                "role": "user",
                "content": "First request",
                "skill": { "version": 1, "name": "Review", "source": "workspace" },
                "attachments": [{
                    "id": "attachment-one",
                    "name": "note.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": 4,
                    "text": "note"
                }]
            }),
            AppendMeta::default(),
        )
        .unwrap();
    let first_turn = store
        .append_message(
            &chat_id,
            &json!({
                "role": "assistant",
                "content": "First response",
                "appPanels": [{ "version": 1, "id": "source-controls", "topic": "memory", "fallback": "Memory controls on the original desktop." }],
                "reasoning": "PRIVATE REASONING",
                "providerFailure": { "version": 1, "category": "network", "attempts": 2, "retryExhausted": true }
            }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(&chat_id, &json!({ "role": "user", "content": "Second request" }), AppendMeta::default())
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Second response", "reasoning": "MORE PRIVATE REASONING" }),
            AppendMeta::default(),
        )
        .unwrap();
    let source = store.get(&chat_id).unwrap().unwrap();
    let first_assistant =
        messages(&first_turn).into_iter().find(|m| m.get("role").and_then(Value::as_str) == Some("assistant")).unwrap();

    let clone =
        store.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    let fork = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            expected_workspace_id: Some("workspace-copy"),
            through_assistant_message_id: first_assistant.get("id").and_then(Value::as_str),
            ..Default::default()
        })
        .unwrap();
    let pairs = |chat: &Object| {
        messages(chat)
            .into_iter()
            .map(|m| {
                (
                    m.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        pairs(&clone),
        [
            ("user".to_owned(), "First request".to_owned()),
            ("assistant".to_owned(), "First response\n\nMemory controls on the original desktop.".to_owned()),
            ("user".to_owned(), "Second request".to_owned()),
            ("assistant".to_owned(), "Second response".to_owned()),
        ]
    );
    assert_eq!(
        pairs(&fork),
        [
            ("user".to_owned(), "First request".to_owned()),
            ("assistant".to_owned(), "First response\n\nMemory controls on the original desktop.".to_owned()),
        ]
    );
    assert_eq!(clone.get("workspaceId").and_then(Value::as_str), Some("workspace-copy"));
    assert_eq!(clone.get("providerId").and_then(Value::as_str), Some("provider-copy"));
    assert_eq!(clone.get("model").and_then(Value::as_str), Some("model-copy"));
    let source_messages = messages(&source);
    let source_ids: Vec<&str> = source_messages.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
    let clone_messages = messages(&clone);
    assert!(
        !clone_messages
            .iter()
            .any(|m| { m.get("id").and_then(Value::as_str).is_some_and(|id| source_ids.contains(&id)) })
    );
    assert!(clone_messages.iter().all(|m| !m.as_object().unwrap().contains_key("reasoning")));
    assert!(clone_messages.iter().all(|m| !m.as_object().unwrap().contains_key("timeline")));
    assert!(clone_messages.iter().all(|m| !m.as_object().unwrap().contains_key("appPanels")));
    let fork_messages = messages(&fork);
    assert!(fork_messages.iter().all(|m| !m.as_object().unwrap().contains_key("appPanels")));
    assert!(clone_messages.iter().all(|m| !m.as_object().unwrap().contains_key("subagents")));
    assert_eq!(
        clone_messages[1].get("providerFailure"),
        Some(&json!({ "version": 1, "category": "network", "attempts": 2, "retryExhausted": true }))
    );
    assert_eq!(fork_messages[1].get("providerFailure"), clone_messages[1].get("providerFailure"));
    let restarted = crate::support::store(dir.path());
    let clone_id = id(&clone);
    let restarted_clone = messages(&restarted.get(&clone_id).unwrap().unwrap());
    assert_eq!(restarted_clone[1].get("providerFailure"), clone_messages[1].get("providerFailure"));
    assert_eq!(clone_messages[0].get("skill"), Some(&json!({ "version": 1, "name": "Review", "source": "workspace" })));
    assert_eq!(
        clone_messages[0]
            .get("attachments")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str),
        Some("note.txt")
    );
    let user_id = source_messages
        .iter()
        .find_map(|m| {
            (m.get("role").and_then(Value::as_str) == Some("user"))
                .then(|| m.get("id").and_then(Value::as_str))
                .flatten()
        })
        .map(str::to_owned);
    let error = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            through_assistant_message_id: user_id.as_deref(),
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("completed assistant turn"), "{error}");
    let error = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            expected_workspace_id: Some("stale-workspace"),
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("workspace changed"), "{error}");
    store.remove(&chat_id).unwrap();
    let after_deletion = crate::support::store(dir.path());
    for copy in [&clone, &fork] {
        let copy_id = id(copy);
        assert_eq!(
            messages(&after_deletion.get(&copy_id).unwrap().unwrap())[0].get("attachments"),
            Some(
                &json!([{ "id": "attachment-one", "name": "note.txt", "mimeType": "text/plain", "kind": "text", "size": 4, "text": "note" }])
            )
        );
    }
}

/// ts: forks record lineage, number titles, and can cut before a prompt
#[test]
fn forks_record_lineage_number_titles_and_can_cut_before_a_prompt() {
    let dir = Scratch::new("aiden-chat-fork-");
    let store = store(dir.path());
    let chat = store
        .create(NewChat {
            title: Some("Plan trip".into()),
            workspace_id: Some("workspace-fork".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    let first = store
        .append_message(&chat_id, &json!({ "role": "user", "content": "Where to go?" }), AppendMeta::default())
        .unwrap();
    let first_reply = store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "Lisbon." }), AppendMeta::default())
        .unwrap();
    let second = store
        .append_message(
            &chat_id,
            &json!({
                "role": "user",
                "content": "And for food?",
                "attachments": [{ "id": "attachment-menu", "name": "menu.txt", "mimeType": "text/plain", "kind": "text", "size": 4, "text": "menu" }]
            }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "Pastéis." }), AppendMeta::default())
        .unwrap();
    let last_id =
        |chat: &Object| messages(chat).last().and_then(|m| m.get("id").and_then(Value::as_str)).unwrap().to_owned();
    let first_user_id = last_id(&first);
    let first_reply_id = last_id(&first_reply);
    let second_user_id = last_id(&second);

    let after = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            fork_at: Some((&first_reply_id, "after")),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(after.get("title").and_then(Value::as_str), Some("Plan trip (fork)"));
    assert_eq!(
        messages(&after).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["Where to go?", "Lisbon."]
    );
    let lineage = after.get("forkedFrom").and_then(Value::as_object).unwrap();
    assert_eq!(lineage.get("chatId").and_then(Value::as_str), Some(chat_id.as_str()));
    assert_eq!(lineage.get("messageId").and_then(Value::as_str), Some(first_reply_id.as_str()));
    assert_eq!(lineage.get("position").and_then(Value::as_str), Some("after"));

    // Editing the second prompt keeps everything strictly before it.
    let pairs = std::cell::RefCell::new(Vec::<(String, String)>::new());
    let record_pairs = |installed: &Object, source_ids: &[String]| {
        *pairs.borrow_mut() = messages(installed)
            .iter()
            .enumerate()
            .map(|(index, message)| {
                (source_ids[index].clone(), message.get("id").and_then(Value::as_str).unwrap_or_default().to_owned())
            })
            .collect();
        Ok(())
    };
    let before = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            fork_at: Some((&second_user_id, "before")),
            before_install: Some(&record_pairs),
            ..Default::default()
        })
        .unwrap();
    let pairs = pairs.into_inner();
    assert_eq!(
        pairs.iter().map(|(source, _)| source.as_str()).collect::<Vec<_>>(),
        [first_user_id.as_str(), first_reply_id.as_str()]
    );
    assert_eq!(
        pairs.iter().map(|(_, id)| id.as_str()).collect::<Vec<_>>(),
        messages(&before).iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect::<Vec<_>>()
    );
    assert_eq!(before.get("title").and_then(Value::as_str), Some("Plan trip (fork 2)"));
    assert_eq!(
        messages(&before).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["Where to go?", "Lisbon."]
    );
    assert_eq!(before.get("forkedFrom").and_then(|l| l.get("position")).and_then(Value::as_str), Some("before"));

    // Forking a fork numbers against the shared base title instead of stacking suffixes.
    let after_id = id(&after);
    let nested = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &after_id,
            fork_at: Some((messages(&after)[1].get("id").and_then(Value::as_str).unwrap(), "after")),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nested.get("title").and_then(Value::as_str), Some("Plan trip (fork 3)"));
    assert_eq!(nested.get("forkedFrom").and_then(|l| l.get("chatId")).and_then(Value::as_str), Some(after_id.as_str()));

    // A plain clone stays a copy with no lineage.
    let clone =
        store.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    assert_eq!(clone.get("forkedFrom"), None);

    for (message_id, position, expected) in [
        (first_user_id.as_str(), "before", "nothing comes before"),
        (first_reply_id.as_str(), "before", "your messages"),
        (second_user_id.as_str(), "after", "completed assistant turn"),
    ] {
        let error = store
            .copy_visible_history_with(CopyVisibleHistory {
                source_chat_id: &chat_id,
                fork_at: Some((message_id, position)),
                ..Default::default()
            })
            .unwrap_err();
        assert!(error.to_string().to_lowercase().contains(expected), "{error}");
    }

    // Lineage survives a restart and stays visible after the source is deleted.
    store.remove(&chat_id).unwrap();
    let restarted = crate::support::store(dir.path());
    let listed = restarted.list(Some("workspace-fork")).unwrap();
    let after_meta = listed.iter().find(|meta| id(meta) == after_id).unwrap();
    assert_eq!(
        after_meta.get("forkedFrom").and_then(|l| l.get("chatId")).and_then(Value::as_str),
        Some(chat_id.as_str())
    );
    let clone_meta = listed.iter().find(|meta| id(meta) == id(&clone)).unwrap();
    assert_eq!(clone_meta.get("forkedFrom"), None);
    let before_id = id(&before);
    assert_eq!(
        restarted
            .get(&before_id)
            .unwrap()
            .unwrap()
            .get("forkedFrom")
            .and_then(|l| l.get("messageId"))
            .and_then(Value::as_str),
        Some(second_user_id.as_str())
    );
}

/// ts: a fork with a summary holds new messages until the summary settles
#[test]
fn a_fork_with_a_summary_holds_new_messages_until_the_summary_settles() {
    let dir = Scratch::new("aiden-chat-fork-summary-");
    let store = store(dir.path());
    let chat = store
        .create(NewChat {
            title: Some("Source".into()),
            workspace_id: Some("workspace-summary".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    store.append_message(&chat_id, &json!({ "role": "user", "content": "First" }), AppendMeta::default()).unwrap();
    let first_reply = store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "One" }), AppendMeta::default())
        .unwrap();
    store.append_message(&chat_id, &json!({ "role": "user", "content": "Second" }), AppendMeta::default()).unwrap();
    let last_reply = store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "Two" }), AppendMeta::default())
        .unwrap();
    let last_id =
        |chat: &Object| messages(chat).last().and_then(|m| m.get("id").and_then(Value::as_str)).unwrap().to_owned();
    let first_reply_id = last_id(&first_reply);
    let last_reply_id = last_id(&last_reply);

    let fork = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            fork_at: Some((&first_reply_id, "after")),
            fork_summary: Some(CopyForkSummary { instructions: Some("the second question") }),
            ..Default::default()
        })
        .unwrap();
    let fork_id = id(&fork);
    assert_eq!(
        fork.get("forkedFrom").and_then(|l| l.get("summary")),
        Some(&json!({
            "state": "pending",
            "afterMessageId": messages(&fork).last().and_then(|m| m.get("id")).and_then(Value::as_str).unwrap(),
            "instructions": "the second question"
        }))
    );
    let error = store
        .append_message(&fork_id, &json!({ "role": "user", "content": "Too early" }), AppendMeta::default())
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("waiting for its summary"), "{error}");

    // The sidebar index keeps the state without the summary text.
    store
        .update_fork_summary(&fork_id, &|summary, _chat| {
            let mut ready = summary.cloned().unwrap_or(Value::Null);
            let Some(object) = ready.as_object_mut() else { return ForkSummaryUpdate::Refuse };
            object.insert("state", "ready".into());
            object.insert("text", "They asked a second question.".into());
            object.insert("files", json!({ "read": [], "modified": [] }));
            ForkSummaryUpdate::Set(ready)
        })
        .unwrap()
        .unwrap();
    let listed = crate::support::store(dir.path()).list(Some("workspace-summary")).unwrap();
    let listed_fork = listed.iter().find(|meta| id(meta) == fork_id).unwrap();
    assert_eq!(
        listed_fork.get("forkedFrom").and_then(|l| l.get("summary")),
        Some(&json!({
            "state": "ready",
            "afterMessageId": messages(&fork).last().and_then(|m| m.get("id")).and_then(Value::as_str).unwrap()
        }))
    );
    let sent =
        store.append_message(&fork_id, &json!({ "role": "user", "content": "Now" }), AppendMeta::default()).unwrap();
    assert_eq!(messages(&sent).len(), 3);
    assert_eq!(
        sent.get("forkedFrom").and_then(|l| l.get("summary")).and_then(|s| s.get("text")).and_then(Value::as_str),
        Some("They asked a second question.")
    );

    let error = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            fork_at: Some((&last_reply_id, "after")),
            fork_summary: Some(CopyForkSummary { instructions: None }),
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("nothing happened after"), "{error}");
    let error = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            fork_summary: Some(CopyForkSummary { instructions: None }),
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("only a fork"), "{error}");
}

/// ts: a corrupt fork lineage is dropped without hiding the chat
#[test]
fn a_corrupt_fork_lineage_is_dropped_without_hiding_the_chat() {
    let dir = Scratch::new("aiden-chat-fork-lineage-");
    let store = store(dir.path());
    let chat = store
        .create(NewChat {
            title: Some("Source".into()),
            workspace_id: Some("workspace-lineage".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    store.append_message(&chat_id, &json!({ "role": "user", "content": "Hello" }), AppendMeta::default()).unwrap();
    let reply = store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "Hi" }), AppendMeta::default())
        .unwrap();
    let reply_id = messages(&reply).last().and_then(|m| m.get("id").and_then(Value::as_str)).unwrap().to_owned();
    let fork = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &chat_id,
            fork_at: Some((&reply_id, "after")),
            ..Default::default()
        })
        .unwrap();
    let fork_id = id(&fork);

    let file = dir.join(&format!("{fork_id}.json"));
    let mut payload: Object = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    payload.insert("forkedFrom", json!({ "chatId": "../escape", "messageId": "m", "position": "sideways", "at": -1 }));
    fs::write(&file, aiden_json::to_string(&Value::Object(payload))).unwrap();
    fs::remove_file(dir.join("index.json")).ok();

    let restarted = crate::support::store(dir.path());
    let reopened = restarted.get(&fork_id).unwrap().unwrap();
    assert_eq!(reopened.get("title").and_then(Value::as_str), Some("Source (fork)"));
    assert_eq!(reopened.get("forkedFrom"), None);
    let listed = restarted.list(Some("workspace-lineage")).unwrap();
    assert!(listed.iter().any(|meta| id(meta) == fork_id && meta.get("forkedFrom").is_none()));
}

/// ts: bulk copies use collision-resistant identities even when Math.random repeats
#[test]
fn bulk_copies_use_collision_resistant_identities_even_when_math_random_repeats() {
    let dir = Scratch::new("aiden-chat-copy-ids-");
    let store = store(dir.path());
    let chat = store
        .create(NewChat {
            title: Some("Bulk copy".into()),
            workspace_id: Some("workspace-copy".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    let stored_path = dir.join(&format!("{chat_id}.json"));
    let mut stored: Object = serde_json::from_str(&fs::read_to_string(&stored_path).unwrap()).unwrap();
    stored.insert(
        "messages",
        Value::Array(
            (0..10_000)
                .map(|index| json!({ "id": format!("source-{index}"), "role": "user", "content": "", "createdAt": index }))
                .collect(),
        ),
    );
    fs::write(&stored_path, aiden_json::to_string(&Value::Object(stored))).unwrap();

    let copied =
        store.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    let copied_ids: Vec<String> =
        messages(&copied).iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    assert_eq!(copied_ids.len(), 10_000);
    assert_eq!(copied_ids.iter().collect::<std::collections::HashSet<_>>().len(), copied_ids.len());
    assert!(copied_ids.iter().all(|id| !id.starts_with("source-")));
    assert_ne!(id(&copied), chat_id);
}

/// ts: dependent copy preparation fails before the target chat is installed
#[test]
fn dependent_copy_preparation_fails_before_the_target_chat_is_installed() {
    let dir = Scratch::new("aiden-chat-copy-prepare-");
    let store = store(dir.path());
    let source = store
        .create(NewChat {
            title: Some("Prepared copy".into()),
            workspace_id: Some("workspace-copy".into()),
            ..Default::default()
        })
        .unwrap();
    let source_id = id(&source);
    store.append_message(&source_id, &json!({ "role": "user", "content": "Copy me" }), AppendMeta::default()).unwrap();
    let target_chat_id = "prepared-target";
    let prepared = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));

    let prepare = {
        let prepared = prepared.clone();
        move |copy: &Object, _source_ids: &[String]| {
            *prepared.lock().unwrap() = Some(id(copy));
            Err(aiden_chats::ChatStoreError::Refused("artifact preparation failed".into()))
        }
    };
    let error = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &source_id,
            target_chat_id: Some(target_chat_id),
            before_install: Some(&prepare),
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("artifact preparation failed"), "{error}");
    assert_eq!(prepared.lock().unwrap().as_deref(), Some(target_chat_id));
    assert_eq!(store.get(target_chat_id).unwrap(), None);
    assert!(!store.list(None).unwrap().iter().any(|chat| id(chat) == target_chat_id));
}

/// ts: copy rejects malformed visible fields and unbounded retained metadata
#[test]
fn copy_rejects_malformed_visible_fields_and_unbounded_retained_metadata() {
    let dir = Scratch::new("aiden-chat-copy-invalid-");
    let store = store(dir.path());
    let chat = store
        .create(NewChat {
            title: Some("Invalid copy".into()),
            workspace_id: Some("workspace-copy".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    let stored_path = dir.join(&format!("{chat_id}.json"));
    let mut stored: Object = serde_json::from_str(&fs::read_to_string(&stored_path).unwrap()).unwrap();
    stored.insert(
        "messages",
        json!([{ "id": "bad", "role": "user", "content": "visible", "createdAt": { "reasoning": "PRIVATE" } }]),
    );
    fs::write(&stored_path, aiden_json::to_string(&Value::Object(stored.clone()))).unwrap();
    let error = store
        .copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("timestamp"), "{error}");

    stored.insert("messages", json!([]));
    stored.insert("providerId", "p".repeat(2_048).into());
    fs::write(&stored_path, aiden_json::to_string(&Value::Object(stored))).unwrap();
    let error = store
        .copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("provider identifier"), "{error}");
}

/// ts: native visuals persist across restart, drop malformed entries, and survive a copy
#[test]
fn native_visuals_persist_across_restart_drop_malformed_entries_and_survive_a_copy() {
    let dir = Scratch::new("aiden-chat-ui-");
    let st = store(dir.path());
    let chat = st
        .create(NewChat {
            title: Some("Native".into()),
            workspace_id: Some("w".into()),
            provider_id: Some("p".into()),
            model: Some("m".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    st.append_message(&chat_id, &json!({ "role": "user", "content": "Show it" }), AppendMeta::default()).unwrap();
    let native_visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-abc",
        "title": "Board",
        "catalogVersion": 1,
        "tree": { "t": "Visual", "k": "0", "c": [{ "t": "Text", "k": "0.0", "c": [{ "t": "#text", "k": "0.0.0", "s": "Hi" }] }] },
        "fallbackText": "Hi"
    });
    let mut bad = native_visual.clone();
    bad.as_object_mut().unwrap().insert("id", "ui-bad".into());
    bad.as_object_mut().unwrap().remove("tree");
    let mut wide = native_visual.clone();
    wide.as_object_mut().unwrap().insert("id", "ui-wide".into());
    wide.as_object_mut().unwrap().insert("layout", "wide".into());

    st.append_message(
        &chat_id,
        &json!({ "role": "assistant", "content": "Here", "uiVisuals": [native_visual, bad, wide] }),
        AppendMeta::default(),
    )
    .unwrap();

    let restarted = store(dir.path());
    let stored_chat = restarted.get(&chat_id).unwrap().unwrap();
    let stored = &messages(&stored_chat)[1];
    let stored_visuals = stored.get("uiVisuals").and_then(Value::as_array).unwrap();
    let ids: Vec<&str> = stored_visuals.iter().filter_map(|v| v.get("id").and_then(Value::as_str)).collect();
    assert_eq!(ids, vec!["ui-abc", "ui-wide"]);
    assert_eq!(stored_visuals[1].get("layout").and_then(Value::as_str), Some("wide"));

    let clone =
        st.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    assert_eq!(messages(&clone)[1].get("uiVisuals"), stored.get("uiVisuals"));
}

/// ts: artifact selection stops at a fork boundary in one pass
#[test]
fn artifact_selection_stops_at_a_fork_boundary_in_one_pass() {
    let message_count = 20_000usize;
    let msgs: Vec<Value> = (0..message_count)
        .map(|index| {
            json!({
                "id": format!("message-{index}"),
                "role": "assistant",
                "content": "",
                "createdAt": index,
                "htmlArtifacts": [{
                    "version": 1,
                    "kind": "html",
                    "id": format!("artifact-{index}"),
                    "title": format!("Artifact {index}"),
                    "mimeType": "text/html",
                    "size": 1,
                    "mediaId": format!("html_{index:043}"),
                }],
            })
        })
        .collect();
    let boundary_id = format!("message-{}", message_count - 1);
    let selected =
        aiden_chats::chat_artifacts::selected_html_artifact_media_ids(&msgs, Some((&boundary_id, "after"))).unwrap();
    assert_eq!(selected.len(), message_count);
    assert_eq!(selected.last().map(String::as_str), Some(format!("html_{:043}", message_count - 1).as_str()));
}

/// ts: copies remap placement mediaIds together with their artifacts
#[test]
fn copies_remap_placement_media_ids_together_with_their_artifacts() {
    let dir = Scratch::new("aiden-chat-placement-");
    let st = store(dir.path());
    let chat = st
        .create(NewChat {
            title: Some("Placed".into()),
            workspace_id: Some("w".into()),
            provider_id: Some("p".into()),
            model: Some("m".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    let source_media_id = format!("html_{}", "1".repeat(43));
    st.append_message(&chat_id, &json!({ "role": "user", "content": "Chart it" }), AppendMeta::default()).unwrap();
    st.append_message(
        &chat_id,
        &json!({
            "role": "assistant",
            "content": "Here it is",
            "htmlArtifacts": [{
                "version": 1, "kind": "html", "id": "artifact-1", "title": "Chart",
                "mimeType": "text/html", "size": 1, "mediaId": source_media_id,
            }],
            "htmlArtifactPlacements": [{ "mediaId": source_media_id, "toolCallId": "call_1", "layout": "wide" }],
            "imagePlacements": [{ "attachmentId": "generated-1", "toolCallId": "call_2" }],
        }),
        AppendMeta::default(),
    )
    .unwrap();
    let restarted = store(dir.path());
    let source = restarted.get(&chat_id).unwrap().unwrap();
    assert_eq!(
        messages(&source)[1].get("htmlArtifactPlacements"),
        Some(&json!([{ "mediaId": source_media_id, "toolCallId": "call_1", "layout": "wide" }]))
    );
    let clone =
        st.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    let copied = &messages(&clone)[1];
    let copied_media_id = copied
        .get("htmlArtifacts")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|a| a.get("mediaId"))
        .and_then(Value::as_str)
        .expect("copied mediaId");
    assert_ne!(copied_media_id, source_media_id);
    assert_eq!(
        copied.get("htmlArtifactPlacements"),
        Some(&json!([{ "mediaId": copied_media_id, "toolCallId": "call_1", "layout": "wide" }]))
    );
    assert_eq!(
        messages(&source)[1].get("imagePlacements"),
        Some(&json!([{ "attachmentId": "generated-1", "toolCallId": "call_2" }]))
    );
    assert_eq!(
        copied.get("imagePlacements"),
        Some(&json!([{ "attachmentId": "generated-1", "toolCallId": "call_2" }]))
    );
}
