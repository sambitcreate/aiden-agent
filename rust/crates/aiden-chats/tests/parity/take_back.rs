//! Cases of `main/services/chat-store-core.test.ts` that main added in #1161; the TypeScript in this tree does not have
//! them yet, so they carry `rust-only` with main's title until it lands.
//!
//! `removeTrailingUserMessage`: a prompt stopped before any answer leaves the chat, and the title
//! it gave the chat goes with it.

use std::sync::{Arc, Mutex};

use aiden_chats::{AppendMeta, FirstMessageChat, NewChat, TakeBackOptions};
use aiden_json::{Object, Value, json};

use crate::support::{Scratch, id, messages, store, str_of};

fn user(content: &str) -> Value {
    json!({ "role": "user", "content": content })
}

fn auto_title<'a>() -> AppendMeta<'a> {
    AppendMeta { auto_title: true, ..Default::default() }
}

fn last_id(chat: &Object) -> String {
    messages(chat).last().and_then(|m| m.get("id")).and_then(Value::as_str).expect("a saved message").to_owned()
}

/// rust-only: #1161: removeTrailingUserMessage rolls back a matching trailing user prompt and preserves workspace and model
#[test]
fn a_matching_trailing_prompt_is_taken_back_and_the_chat_keeps_its_workspace_and_model() {
    let dir = Scratch::new("aiden-chat-takeback-");
    let chats = store(dir.path());
    let created = chats
        .create(NewChat {
            title: Some("New chat".into()),
            workspace_id: Some("ws-keep".into()),
            provider_id: Some("openai".into()),
            model: Some("gpt-5".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&created);
    let saved = chats
        .append_message(
            &chat_id,
            &user("First prompt to take back"),
            AppendMeta { provider_id: Some("openai".into()), model: Some("gpt-5".into()), ..Default::default() },
        )
        .unwrap();
    let prompt = last_id(&saved);

    assert!(chats.remove_trailing_user_message(&chat_id, "wrong-id", TakeBackOptions::default()).unwrap().is_none());
    assert_eq!(messages(&chats.get(&chat_id).unwrap().unwrap()).len(), 1, "a mismatched id leaves the chat alone");

    let taken = chats.remove_trailing_user_message(&chat_id, &prompt, TakeBackOptions::default()).unwrap().unwrap();
    let updated = |chat: &Object| chat.get("updatedAt").and_then(Value::as_f64).unwrap();
    assert!(updated(&taken) >= updated(&saved));
    // A fresh store sees the durable rollback.
    let reloaded = store(dir.path()).get(&chat_id).unwrap().unwrap();
    for chat in [&taken, &reloaded] {
        assert!(messages(chat).is_empty());
        assert_eq!(str_of(chat, "workspaceId"), Some("ws-keep"));
        assert_eq!(str_of(chat, "providerId"), Some("openai"));
        assert_eq!(str_of(chat, "model"), Some("gpt-5"));
    }
}

/// rust-only: #1161: removeTrailingUserMessage retains partial assistant replies and refuses feature-owned chats
#[test]
fn an_answered_prompt_and_a_feature_owned_chat_are_left_alone() {
    let dir = Scratch::new("aiden-chat-takeback-guard-");
    let chats = store(dir.path());
    let regular = id(&chats.create(NewChat { title: Some("Partial reply".into()), ..Default::default() }).unwrap());
    let prompt = last_id(&chats.append_message(&regular, &user("Prompt"), AppendMeta::default()).unwrap());
    chats
        .append_message(&regular, &json!({ "role": "assistant", "content": "Partial answer" }), AppendMeta::default())
        .unwrap();
    assert!(chats.remove_trailing_user_message(&regular, &prompt, TakeBackOptions::default()).unwrap().is_none());
    let kept = chats.get(&regular).unwrap().unwrap();
    assert_eq!(messages(&kept).len(), 2);
    assert_eq!(messages(&kept)[1].get("content").and_then(Value::as_str), Some("Partial answer"));

    let owned = id(&chats
        .create(NewChat {
            title: Some("Design chat".into()),
            owner: Some(json!({ "kind": "design-project", "projectId": "proj-1" })),
            ..Default::default()
        })
        .unwrap());
    let prompt = last_id(&chats.append_message(&owned, &user("Design prompt"), AppendMeta::default()).unwrap());
    let refused = chats
        .remove_trailing_user_message(
            &owned,
            &prompt,
            TakeBackOptions { reject_feature_owned: true, ..Default::default() },
        )
        .unwrap_err();
    assert!(refused.to_string().contains("belongs to another Aiden feature"), "{refused}");
    assert_eq!(messages(&chats.get(&owned).unwrap().unwrap()).len(), 1);
}

/// rust-only: #1161: removeTrailingUserMessage rolls back auto-seeded and auto-generated titles while preserving manual renames
#[test]
fn a_title_the_prompt_gave_goes_with_it_and_a_chosen_title_stays() {
    let dir = Scratch::new("aiden-chat-takeback-title-");
    let chats = store(dir.path());
    let new_chat =
        || id(&chats.create(NewChat { workspace_id: Some("ws-title".into()), ..Default::default() }).unwrap());
    let take_back = |chat: &str, prompt: &str| {
        chats.remove_trailing_user_message(chat, prompt, TakeBackOptions::default()).unwrap().unwrap()
    };

    // 1. A seeded title goes with its message, and the chat can be named again.
    let chat = new_chat();
    let changes = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&changes);
    let _listening = chats.on_title_changed(move |id| seen.lock().unwrap().push(id.to_owned()));
    let seeded = chats.append_message(&chat, &user("Draft first prompt to abort"), auto_title()).unwrap();
    assert_eq!(str_of(&seeded, "title"), Some("Draft first prompt to abort"));
    let first = last_id(&seeded);
    let taken = take_back(&chat, &first);
    assert!(messages(&taken).is_empty());
    assert_eq!(str_of(&taken, "title"), Some("New agent"));
    assert_eq!(*changes.lock().unwrap(), [chat.clone(), chat.clone()]);
    // A generated title that arrives late names nothing.
    let late =
        chats.replace_auto_title(&chat, "Draft first prompt to abort", "Stale Generated Title", Some(&first)).unwrap();
    assert_eq!(late, None);
    assert_eq!(str_of(&chats.get(&chat).unwrap().unwrap(), "title"), Some("New agent"));
    let second = chats.append_message(&chat, &user("Real first prompt"), auto_title()).unwrap();
    assert_eq!(str_of(&second, "title"), Some("Real first prompt"));

    // 2. So does a generated title.
    let prompt = last_id(&second);
    let generated =
        chats.replace_auto_title(&chat, "Real first prompt", "Generated First Title", Some(&prompt)).unwrap().unwrap();
    assert_eq!(str_of(&generated, "title"), Some("Generated First Title"));
    assert_eq!(str_of(&take_back(&chat, &prompt), "title"), Some("New agent"));

    // 3. So does the title of a chat created with its first message.
    let created = chats
        .create_with_first_message(FirstMessageChat {
            id: "chat-first-takeback".into(),
            title: None,
            workspace_id: "ws-title".into(),
            ephemeral: false,
            provider_id: None,
            model: None,
            thinking_level: None,
            turn_id: "turn-first".into(),
            fingerprint: "fp-first".into(),
            message: json!({ "id": "msg-first", "content": "Created draft prompt" }),
            assert_current: &|| Ok(()),
        })
        .unwrap();
    assert_eq!(str_of(&created, "title"), Some("Created draft prompt"));
    let taken = take_back("chat-first-takeback", "msg-first");
    assert_eq!(str_of(&taken, "title"), Some("New agent"));
    assert!(messages(&taken).is_empty());

    // 4. A name the person chose stays.
    let manual = new_chat();
    let prompt = last_id(&chats.append_message(&manual, &user("Prompt before manual rename"), auto_title()).unwrap());
    chats.rename(&manual, "Custom Kept Title", None).unwrap();
    let taken = take_back(&manual, &prompt);
    assert_eq!(str_of(&taken, "title"), Some("Custom Kept Title"));
    assert!(messages(&taken).is_empty());

    // 5. A later message named nothing.
    let long = new_chat();
    chats.append_message(&long, &user("Original question"), auto_title()).unwrap();
    chats
        .append_message(&long, &json!({ "role": "assistant", "content": "Original answer" }), AppendMeta::default())
        .unwrap();
    let follow_up =
        last_id(&chats.append_message(&long, &user("Follow-up to take back"), AppendMeta::default()).unwrap());
    let taken = take_back(&long, &follow_up);
    assert_eq!(str_of(&taken, "title"), Some("Original question"));
    assert_eq!(messages(&taken).len(), 2);
}

/// rust-only: the person renames a chat to exactly what the seed says; TS covers this only
/// through `manuallyRenamedChats`.
#[test]
fn a_chosen_title_that_equals_the_seed_stays() {
    let dir = Scratch::new("aiden-chat-takeback-same-title-");
    let chats = store(dir.path());
    let chat = id(&chats.create(NewChat::default()).unwrap());
    let prompt = last_id(&chats.append_message(&chat, &user("Plan the trip"), auto_title()).unwrap());
    chats.rename(&chat, "Plan the trip", None).unwrap();
    let taken = chats.remove_trailing_user_message(&chat, &prompt, TakeBackOptions::default()).unwrap().unwrap();
    assert_eq!(str_of(&taken, "title"), Some("Plan the trip"));
}

/// rust-only: a window that left the chat can't take a prompt out of it.
#[test]
fn a_stale_window_takes_nothing_back() {
    let dir = Scratch::new("aiden-chat-takeback-stale-");
    let chats = store(dir.path());
    let chat = id(&chats.create(NewChat::default()).unwrap());
    let prompt = last_id(&chats.append_message(&chat, &user("Keep me"), auto_title()).unwrap());
    let gone = || false;
    let refused = chats
        .remove_trailing_user_message(&chat, &prompt, TakeBackOptions { is_current: Some(&gone), ..Default::default() })
        .unwrap_err();
    assert_eq!(refused.to_string(), "The renderer document is no longer active.");
    assert_eq!(messages(&chats.get(&chat).unwrap().unwrap()).len(), 1);
}
