//! port-of: renderer/lib/use-model-selection.test.ts
//!
//! `localStorage`, the window events and `settings:set` become a [`ModelSelectionStore`] over a
//! [`MemorySelectionStorage`] with a recording host sink.

use std::cell::RefCell;
use std::rc::Rc;

use aiden_json::json;
use aiden_provider_prefs::model_selection::{
    ActiveChatModelTarget, ChatModel, HostNewChatModel, HostNewChatPatch, MODEL_KEY, MemorySelectionStorage,
    ModelSelection, ModelSelectionStore, PROVIDER_KEY, THINKING_LEVEL_KEY, chat_model_selection,
    initial_visible_model_selection, is_model_selection_available, is_model_selection_ready_for_new_work,
    resolve_visible_model_selection,
};
use aiden_provider_prefs::types::Provider;

fn provider() -> Provider {
    Provider {
        id: "google".into(),
        kind: "openai".into(),
        label: "Google".into(),
        base_url: String::new(),
        models: vec!["gemini-pro".into(), "gemini-flash".into()],
        default_model: Some("gemini-pro".into()),
        needs_key: true,
        has_key: true,
        is_builtin: Some(true),
        ..Provider::default()
    }
}

type Invoked = Rc<RefCell<Vec<HostNewChatPatch>>>;

fn store_with(pairs: &[(&str, &str)]) -> (ModelSelectionStore, Invoked) {
    let invoked: Invoked = Rc::default();
    let sink = Rc::clone(&invoked);
    let mut storage = MemorySelectionStorage::default();
    for (k, v) in pairs {
        storage.0.insert((*k).to_owned(), (*v).to_owned());
    }
    let store = ModelSelectionStore::new(Box::new(storage), move |patch| sink.borrow_mut().push(patch));
    (store, invoked)
}

fn patch(provider_id: &str, model: &str, level: Option<&str>) -> HostNewChatPatch {
    HostNewChatPatch {
        last_provider_id: provider_id.into(),
        last_model: model.into(),
        last_thinking_level: level.map(str::to_owned),
    }
}

/// ts: new work resolves away from a hidden active or default model
#[test]
fn new_work_resolves_away_from_a_hidden_active_or_default_model() {
    let providers = [provider()];
    let empty = ModelSelection::default();
    assert_eq!(initial_visible_model_selection(&empty, Some(&providers), None, false), None);
    let hidden_pro = json!({ "google": ["gemini-pro"] });
    assert_eq!(
        initial_visible_model_selection(&empty, Some(&providers), Some(&hidden_pro), true),
        Some(ModelSelection::new("google", "gemini-flash"))
    );
    let pro = ModelSelection::new("google", "gemini-pro");
    assert_eq!(
        resolve_visible_model_selection(&pro, Some(&providers), Some(&hidden_pro)),
        Some(ModelSelection::new("google", "gemini-flash"))
    );
    let hidden_both = json!({ "google": ["gemini-pro", "gemini-flash"] });
    assert_eq!(resolve_visible_model_selection(&pro, Some(&providers), Some(&hidden_both)), None);
    let all_hidden = json!({ "google": { "defaultVisibility": "hidden", "exceptions": [] } });
    assert!(!is_model_selection_ready_for_new_work(&pro, Some(&providers), Some(&all_hidden), false));
    assert!(is_model_selection_ready_for_new_work(&pro, Some(&providers), Some(&all_hidden), true));
}

/// ts: readiness requires the selected model to exist on a usable live provider
#[test]
fn readiness_requires_the_selected_model_to_exist_on_a_usable_live_provider() {
    let selection = ModelSelection::new("google", "gemini-pro");
    assert!(is_model_selection_available(&selection, Some(&[provider()])));
    assert!(!is_model_selection_available(&ModelSelection::new("google", "removed-model"), Some(&[provider()])));
    let keyless = Provider { has_key: false, ..provider() };
    assert!(!is_model_selection_available(&selection, Some(&[keyless])));
    assert!(!is_model_selection_available(&selection, None));
}

/// ts: same-window model writes notify every mounted consumer
#[test]
fn same_window_model_writes_notify_every_mounted_consumer() {
    let (mut store, _) = store_with(&[]);
    let first: Rc<RefCell<Vec<ModelSelection>>> = Rc::default();
    let second: Rc<RefCell<Vec<ModelSelection>>> = Rc::default();
    let (f, s) = (Rc::clone(&first), Rc::clone(&second));
    let unsubscribe_first = store.subscribe(move |sel| f.borrow_mut().push(sel.clone()));
    let unsubscribe_second = store.subscribe(move |sel| s.borrow_mut().push(sel.clone()));

    let previous_revision = store.read_model_selection_revision();
    store.persist_model_selection("anthropic", "claude-sonnet", None);

    assert_eq!(*first.borrow(), [ModelSelection::new("anthropic", "claude-sonnet")]);
    assert_eq!(*second.borrow(), *first.borrow());
    assert_eq!(store.read_model_selection_revision(), previous_revision + 1);
    store.unsubscribe(unsubscribe_first);
    store.unsubscribe(unsubscribe_second);
    store.focus();
    assert_eq!(first.borrow().len(), 1, "an unsubscribed consumer hears nothing more");
}

/// ts: a chat with messages answers with its own model; an empty chat follows the app's
#[test]
fn a_chat_with_messages_answers_with_its_own_model_an_empty_chat_follows_the_apps() {
    let app = ModelSelection::new("google", "gemini-flash");
    let chat =
        ChatModel { provider_id: Some("anthropic".into()), model: Some("claude-sonnet".into()), thinking_level: None };
    assert_eq!(chat_model_selection(Some(&chat), true, &app), ModelSelection::new("anthropic", "claude-sonnet"));
    assert_eq!(chat_model_selection(Some(&chat), false, &app), app, "an empty chat uses the new-chat model");
    let partial = ChatModel { provider_id: Some("anthropic".into()), ..ChatModel::default() };
    assert_eq!(
        chat_model_selection(Some(&partial), true, &app),
        app,
        "a chat that never recorded a whole pair falls back to the new-chat model"
    );
    assert_eq!(chat_model_selection(None, true, &app), app);
}

/// ts: leaving a chat cannot clear the model target of the chat opened after it
#[test]
fn leaving_a_chat_cannot_clear_the_model_target_of_the_chat_opened_after_it() {
    let (mut store, _) = store_with(&[]);
    let target = |chat_id: &str| ActiveChatModelTarget {
        chat_id: chat_id.into(),
        selection: ModelSelection::new("google", "gemini-pro"),
    };
    let leave_a = store.set_active_chat_model_target(target("chat-a"));
    let leave_b = store.set_active_chat_model_target(target("chat-b"));
    store.leave_active_chat_model_target(leave_a);
    assert_eq!(store.read_active_chat_model_target().map(|t| t.chat_id.as_str()), Some("chat-b"));
    store.leave_active_chat_model_target(leave_b);
    assert_eq!(
        store.read_active_chat_model_target(),
        None,
        "with no chat open, a model change sets the new-chat model"
    );
}

/// ts: a new-chat model Aiden sets on the host reaches the window, and a pick here reaches the host once
#[test]
fn a_new_chat_model_aiden_sets_on_the_host_reaches_the_window_and_a_pick_here_reaches_the_host_once() {
    let (mut store, invoked) = store_with(&[]);
    store.persist_model_selection("lmstudio", "qwen3-8b", None);
    store.persist_model_selection("lmstudio", "qwen3-8b", None);
    assert_eq!(*invoked.borrow(), [patch("lmstudio", "qwen3-8b", None)]);

    store.host_new_chat_model_changed(Some(&json!({ "providerId": "openai", "model": "gpt-5.5" })));
    assert_eq!(store.read_model_selection(), ModelSelection::new("openai", "gpt-5.5"));
    store.host_new_chat_model_changed(Some(&json!({ "providerId": 7, "model": "x" })));
    assert_eq!(store.read_model_selection(), ModelSelection::new("openai", "gpt-5.5"));
}

/// ts: at startup the host's new-chat model is brought in line with this window's pick
#[test]
fn at_startup_the_hosts_new_chat_model_is_brought_in_line_with_this_windows_pick() {
    let (mut store, _) = store_with(&[(PROVIDER_KEY, "lmstudio"), (MODEL_KEY, "model-b")]);
    // The host still names the model an older version wrote after a send in another chat.
    let mut host = HostNewChatModel {
        last_provider_id: Some("lmstudio".into()),
        last_model: Some("model-a".into()),
        last_thinking_level: None,
    };
    let mut writes = Vec::new();
    let mirror = |store: &ModelSelectionStore, host: &mut HostNewChatModel, writes: &mut Vec<HostNewChatPatch>| {
        if let Some(p) = store.mirror_new_chat_model_to_host(host) {
            *host = HostNewChatModel {
                last_provider_id: Some(p.last_provider_id.clone()),
                last_model: Some(p.last_model.clone()),
                last_thinking_level: p.last_thinking_level.clone(),
            };
            writes.push(p);
        }
    };
    mirror(&store, &mut host, &mut writes);
    assert_eq!(host.last_model.as_deref(), Some("model-b"));
    assert_eq!(host.last_thinking_level, None);
    mirror(&store, &mut host, &mut writes);
    assert_eq!(writes.len(), 1, "nothing is written when they already match");
    store.storage_mut().remove_item(PROVIDER_KEY);
    store.storage_mut().remove_item(MODEL_KEY);
    let mut host = HostNewChatModel {
        last_provider_id: Some("lmstudio".into()),
        last_model: Some("model-a".into()),
        last_thinking_level: None,
    };
    mirror(&store, &mut host, &mut writes);
    assert_eq!(host.last_model.as_deref(), Some("model-a"), "a window with no pick yet leaves the host alone");
}

/// ts: a pick made while the startup read is pending is the one the host keeps
#[test]
fn a_pick_made_while_the_startup_read_is_pending_is_the_one_the_host_keeps() {
    let (mut store, _) = store_with(&[(PROVIDER_KEY, "lmstudio"), (MODEL_KEY, "model-b")]);
    let stale_read = HostNewChatModel {
        last_provider_id: Some("lmstudio".into()),
        last_model: Some("model-a".into()),
        last_thinking_level: None,
    };
    // The person picks model C while the read is pending; the pick reaches the host on its own.
    store.storage_mut().set_item(MODEL_KEY, "model-c");
    let mut host = HostNewChatModel {
        last_provider_id: Some("lmstudio".into()),
        last_model: Some("model-c".into()),
        last_thinking_level: None,
    };
    // The stale answer arrives; the mirror reads the pick only now.
    let write = store.mirror_new_chat_model_to_host(&stale_read).unwrap();
    host.last_model = Some(write.last_model);
    host.last_thinking_level = write.last_thinking_level;
    assert_eq!(host.last_model.as_deref(), Some("model-c"));
    assert_eq!(host.last_thinking_level, None);
    assert_eq!(store.storage().get_item(MODEL_KEY).as_deref(), Some("model-c"));
}

/// ts: a new-chat pick keeps its level until another model is picked, and the host follows
#[test]
fn a_new_chat_pick_keeps_its_level_until_another_model_is_picked_and_the_host_follows() {
    let (mut store, invoked) = store_with(&[]);
    store.persist_model_selection("anthropic", "claude", Some("high"));
    assert_eq!(store.read_model_selection(), ModelSelection::new("anthropic", "claude").with_level("high"));
    store.persist_model_selection("anthropic", "claude", Some("low"));
    assert_eq!(
        store.read_model_selection().thinking_level.as_deref(),
        Some("low"),
        "a level-only change is a new pick"
    );
    store.persist_model_selection("openai", "gpt", None);
    assert_eq!(store.read_model_selection(), ModelSelection::new("openai", "gpt"), "a pick without a level clears it");
    store.storage_mut().set_item(THINKING_LEVEL_KEY, "turbo");
    assert_eq!(store.read_model_selection().thinking_level, None, "an unknown stored level reads as none");
    assert_eq!(
        *invoked.borrow(),
        [
            patch("anthropic", "claude", Some("high")),
            patch("anthropic", "claude", Some("low")),
            patch("openai", "gpt", None),
        ]
    );
    let app = ModelSelection::new("openai", "gpt").with_level("low");
    let chat = ChatModel {
        provider_id: Some("anthropic".into()),
        model: Some("claude".into()),
        thinking_level: Some("max".into()),
    };
    assert_eq!(
        chat_model_selection(Some(&chat), true, &app),
        ModelSelection::new("anthropic", "claude").with_level("max"),
        "a chat that owns its model answers with its own level"
    );
    let chat = ChatModel { thinking_level: None, ..chat };
    assert_eq!(chat_model_selection(Some(&chat), true, &app), ModelSelection::new("anthropic", "claude"));
    assert_eq!(chat_model_selection(Some(&chat), false, &app), app);
}
