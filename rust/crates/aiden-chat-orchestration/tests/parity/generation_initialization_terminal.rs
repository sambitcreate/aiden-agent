//! port-of: main/services/generation-initialization-terminal.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use aiden_chat_orchestration::generation::initialization_terminal::{
    GenerationInitializationTerminalMessage, GenerationInitializationTerminalMeta,
    GenerationInitializationTerminalState, InitializationTerminalChatStore, InitializationTerminalOutcome,
    InitializationTerminalStatus, PersistInitializationTerminalOptions, chat_store_initialization_terminal_append,
    persist_generation_initialization_terminal,
};
use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};
use aiden_json::Value;
use aiden_protocol::GenerationCancellationOrigin;

/// ts: initialization terminal persistence is ordered, exact, and once-only
#[tokio::test]
async fn initialization_terminal_persistence_is_ordered_exact_and_once_only() {
    let events: Arc<Mutex<Vec<String>>> = Arc::default();
    let messages: Arc<Mutex<Vec<GenerationInitializationTerminalMessage>>> = Arc::default();
    let metas: Arc<Mutex<Vec<GenerationInitializationTerminalMeta>>> = Arc::default();
    let mut state = GenerationInitializationTerminalState::default();

    let make_append = |events: Arc<Mutex<Vec<String>>>,
                       messages: Arc<Mutex<Vec<GenerationInitializationTerminalMessage>>>,
                       metas: Arc<Mutex<Vec<GenerationInitializationTerminalMeta>>>| {
        Box::new(move |message: GenerationInitializationTerminalMessage, meta: GenerationInitializationTerminalMeta| {
            let events = Arc::clone(&events);
            let messages = Arc::clone(&messages);
            let metas = Arc::clone(&metas);
            Box::pin(async move {
                events.lock().unwrap().push("append-start".to_owned());
                tokio::task::yield_now().await;
                messages.lock().unwrap().push(message);
                metas.lock().unwrap().push(meta);
                events.lock().unwrap().push("append-durable".to_owned());
                Ok(())
            }) as Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
        })
    };

    let outcome = persist_generation_initialization_terminal(PersistInitializationTerminalOptions {
        state: &mut state,
        has_authoritative_chat: true,
        workspace_id: Some("workspace-1".to_owned()),
        stream_id: "stream-1".to_owned(),
        provider_id: "provider-1".to_owned(),
        model: "model-1".to_owned(),
        status: InitializationTerminalStatus::Cancelled,
        cancellation_origin: Some(GenerationCancellationOrigin::UserStop),
        is_current: Arc::new(|| true),
        append: make_append(Arc::clone(&events), Arc::clone(&messages), Arc::clone(&metas)),
        on_unknown_outcome: Box::new(|_| panic!("unexpected unknown persistence outcome")),
        now_ms: Arc::new(|| 1_000.0),
    })
    .await;
    assert_eq!(outcome, InitializationTerminalOutcome::Persisted);
    events.lock().unwrap().push("ownership-release".to_owned());
    assert_eq!(*events.lock().unwrap(), vec!["append-start", "append-durable", "ownership-release"]);
    {
        let saved = messages.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].timeline.get("status").and_then(Value::as_str), Some("cancelled"));
        assert_eq!(saved[0].timeline.get("cancellationOrigin").and_then(Value::as_str), Some("user_stop"));
    }
    assert_eq!(metas.lock().unwrap()[0].expected_workspace_id, "workspace-1");

    let second = persist_generation_initialization_terminal(PersistInitializationTerminalOptions {
        state: &mut state,
        has_authoritative_chat: true,
        workspace_id: Some("workspace-1".to_owned()),
        stream_id: "stream-1".to_owned(),
        provider_id: "provider-1".to_owned(),
        model: "model-1".to_owned(),
        status: InitializationTerminalStatus::Failed,
        cancellation_origin: None,
        is_current: Arc::new(|| true),
        append: make_append(Arc::clone(&events), Arc::clone(&messages), Arc::clone(&metas)),
        on_unknown_outcome: Box::new(|_| panic!("unexpected unknown persistence outcome")),
        now_ms: Arc::new(|| 1_000.0),
    })
    .await;
    assert_eq!(second, InitializationTerminalOutcome::Skipped);
    assert_eq!(messages.lock().unwrap().len(), 1);
}

/// ts: initialization terminal persistence is authority gated and unknown outcomes never retry
#[tokio::test]
async fn initialization_terminal_persistence_is_authority_gated_and_unknown_outcomes_never_retry() {
    let appends = Arc::new(AtomicUsize::new(0));
    let mut skipped_state = GenerationInitializationTerminalState::default();
    let appends_ref = Arc::clone(&appends);
    let outcome = persist_generation_initialization_terminal(PersistInitializationTerminalOptions {
        state: &mut skipped_state,
        has_authoritative_chat: true,
        workspace_id: None,
        stream_id: "stream-2".to_owned(),
        provider_id: "provider-1".to_owned(),
        model: "model-1".to_owned(),
        status: InitializationTerminalStatus::Failed,
        cancellation_origin: None,
        is_current: Arc::new(|| true),
        append: Box::new(move |_, _| {
            let appends = Arc::clone(&appends_ref);
            Box::pin(async move {
                appends.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }),
        on_unknown_outcome: Box::new(|_| panic!("unexpected unknown persistence outcome")),
        now_ms: Arc::new(|| 1_000.0),
    })
    .await;
    assert_eq!(outcome, InitializationTerminalOutcome::Skipped);

    let mut state = GenerationInitializationTerminalState::default();
    let unknowns = Arc::new(AtomicUsize::new(0));
    for expected in [InitializationTerminalOutcome::Unknown, InitializationTerminalOutcome::Skipped] {
        let appends_ref = Arc::clone(&appends);
        let unknowns_ref = Arc::clone(&unknowns);
        let res = persist_generation_initialization_terminal(PersistInitializationTerminalOptions {
            state: &mut state,
            has_authoritative_chat: true,
            workspace_id: Some("workspace-1".to_owned()),
            stream_id: "stream-3".to_owned(),
            provider_id: "provider-1".to_owned(),
            model: "model-1".to_owned(),
            status: InitializationTerminalStatus::Failed,
            cancellation_origin: None,
            is_current: Arc::new(|| true),
            append: Box::new(move |_, _| {
                let appends = Arc::clone(&appends_ref);
                Box::pin(async move {
                    appends.fetch_add(1, Ordering::SeqCst);
                    Err("unknown append outcome".to_owned())
                })
            }),
            on_unknown_outcome: Box::new(move |_| {
                unknowns_ref.fetch_add(1, Ordering::SeqCst);
            }),
            now_ms: Arc::new(|| 1_000.0),
        })
        .await;
        assert_eq!(res, expected);
    }
    assert_eq!(appends.load(Ordering::SeqCst), 1);
    assert_eq!(unknowns.load(Ordering::SeqCst), 1);
}

/// ts: a run that fails while starting saves its outcome in the chat while it still owns it, and an in-chat task run leaves the chat's model alone
#[tokio::test]
async fn a_run_that_fails_while_starting_saves_its_outcome_in_the_chat_while_it_still_owns_it_and_an_in_chat_task_run_leaves_the_chats_model_alone()
 {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(ChatStore::new(directory.path(), ChatStoreOptions::default()));

    // With the append llm-client's generation start hands it, over a real chat store.
    let persist = |chat_id: String, owns: bool, keep_chat_model: Option<bool>, stream_id: &str| {
        let store: Arc<dyn InitializationTerminalChatStore> = store.clone();
        let stream_id = stream_id.to_owned();
        async move {
            let mut state = GenerationInitializationTerminalState::default();
            persist_generation_initialization_terminal(PersistInitializationTerminalOptions {
                state: &mut state,
                has_authoritative_chat: true,
                workspace_id: Some("workspace-1".to_owned()),
                stream_id,
                provider_id: "task-provider".to_owned(),
                model: "task-model".to_owned(),
                status: InitializationTerminalStatus::Failed,
                cancellation_origin: None,
                is_current: Arc::new(move || owns),
                append: chat_store_initialization_terminal_append(store, chat_id, keep_chat_model),
                on_unknown_outcome: Box::new(|err| panic!("{err}")),
                now_ms: Arc::new(|| 1_000.0),
            })
            .await
        }
    };
    let create = |provider_id: Option<&str>, model: Option<&str>| -> String {
        let chat = store
            .create(NewChat {
                workspace_id: Some("workspace-1".to_owned()),
                provider_id: provider_id.map(str::to_owned),
                model: model.map(str::to_owned),
                ..NewChat::default()
            })
            .unwrap();
        chat.get("id").and_then(Value::as_str).unwrap().to_owned()
    };
    let get = |id: &str| store.get(id).unwrap().unwrap();
    let field = |chat: &aiden_json::Object, key: &str| chat.get(key).and_then(Value::as_str).map(str::to_owned);
    let messages = |chat: &aiden_json::Object| chat.get("messages").and_then(Value::as_array).cloned().unwrap();

    let task_chat = create(Some("chat-provider"), Some("chat-model"));
    assert_eq!(
        persist(task_chat.clone(), true, Some(true), "stream-task").await,
        InitializationTerminalOutcome::Persisted
    );
    let after_task = get(&task_chat);
    let after_task_messages = messages(&after_task);
    let outcome = after_task_messages.last().unwrap();
    assert_eq!(outcome.get("role").and_then(Value::as_str), Some("assistant"));
    assert_eq!(outcome.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
    assert_eq!(
        [field(&after_task, "providerId"), field(&after_task, "model")],
        [Some("chat-provider".to_owned()), Some("chat-model".to_owned())],
        "the chat stays on its own model"
    );

    let ordinary = create(Some("chat-provider"), Some("chat-model"));
    assert_eq!(
        persist(ordinary.clone(), true, None, "stream-ordinary").await,
        InitializationTerminalOutcome::Persisted
    );
    let after_ordinary = get(&ordinary);
    assert_eq!(
        [field(&after_ordinary, "providerId"), field(&after_ordinary, "model")],
        [Some("task-provider".to_owned()), Some("task-model".to_owned())]
    );

    // Once the run no longer owns its chat, nothing is written for it.
    let released = create(None, None);
    assert_eq!(persist(released.clone(), false, None, "stream-released").await, InitializationTerminalOutcome::Skipped);
    assert_eq!(messages(&get(&released)).len(), 0);
}
