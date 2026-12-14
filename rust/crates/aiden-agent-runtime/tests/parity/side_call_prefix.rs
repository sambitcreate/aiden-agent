//! port-of: main/services/side-call-prefix.test.ts
//!
//! The ledger, memory-fact and chat prompt-cache cases. The ledger is the real
//! [`SideCallPrefixLedger`]; the tool-declaration case records a request through the real
//! [`SideCallPrefixStream`] (TS `withSideCallPrefixLedger`) on a scripted provider.

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AssistantEventStream, StreamFn, StreamRequest};
use aiden_agent_runtime::side_call_prefix::{
    ApprovedMemoryFacts, SideCallContinuationOptions, SideCallPrefixLedger, SideCallPrefixLedgerSettings,
    SideCallPrefixStream, SideCallRequestOptions, chat_prompt_prefix_compacted, chat_side_call_prefixes,
    forget_chat_prompt_cache_state, one_off_call_options, side_call_continuation,
};
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::transcript::normalize_context;
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, CacheRetention, Content, Context, Message, MessageContent, Model,
    SimpleStreamOptions, StopReason, TextContent, Tool, Usage, UserMessage,
};

const CHAT_ID: &str = "chat-a";

fn model() -> Model {
    Model {
        id: "model-a".to_owned(),
        name: "Model A".to_owned(),
        api: "anthropic-messages".to_owned(),
        provider: "provider-a".to_owned(),
        base_url: "https://example.invalid".to_owned(),
        reasoning: true,
        context_window: 200_000.0,
        max_tokens: 8_192.0,
        ..aiden_pi_ai::faux::faux_model()
    }
}

fn reply(text: &str, stop_reason: StopReason) -> AssistantMessage {
    let mut message = aiden_pi_ai::faux::faux_assistant_message(
        vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })],
        stop_reason,
        5.0,
    );
    message.api = "anthropic-messages".to_owned();
    message.provider = "provider-a".to_owned();
    message.model = "model-a".to_owned();
    message.usage = Usage { input: 1.0, output: 1.0, total_tokens: 2.0, ..Usage::default() };
    message
}

fn user(text: &str, timestamp: f64) -> Message {
    Message::User(UserMessage { content: MessageContent::Text(text.to_owned()), timestamp })
}

fn context_with(system_prompt: &str, tools: Option<Vec<Tool>>) -> Vec<Message> {
    normalize_context(&Context {
        system_prompt: Some(system_prompt.to_owned()),
        messages: vec![user("Hello", 1.0)],
        tools,
    })
}

fn context() -> Vec<Message> {
    context_with("You are Aiden.", Some(Vec::new()))
}

fn live_ledger() -> SideCallPrefixLedger {
    ledger_with(SideCallPrefixLedgerSettings { ttl_ms: Some(Arc::new(|_, _| 300_000.0)), ..Default::default() })
}

fn ledger_with(settings: SideCallPrefixLedgerSettings) -> SideCallPrefixLedger {
    SideCallPrefixLedger::new(settings)
}

fn options(stream: SimpleStreamOptions) -> SideCallRequestOptions {
    SideCallRequestOptions::from(stream)
}

/// ts: a continuation replays the parent's request options and appends after its reply
#[tokio::test]
async fn a_continuation_replays_the_parents_request_options_and_appends_after_its_reply() {
    let ledger = live_ledger();
    let request_options = options(SimpleStreamOptions {
        session_id: Some("session-a".to_owned()),
        reasoning: Some("high".to_owned()),
        tool_choice: Some("auto".to_owned()),
        api_key: Some("parent-secret".to_owned()),
        ..SimpleStreamOptions::default()
    });
    let finished = ledger.begin(CHAT_ID, &model(), &context(), Some(&request_options), None, None);
    assert!(ledger.latest(CHAT_ID).await.is_none(), "a request with no reply yet is not a prefix");
    let parent_reply = reply("Hi there.", StopReason::Stop);
    finished(&parent_reply);
    let prefix = ledger.latest(CHAT_ID).await.expect("prefix");

    let question = user("Side question", 9.0);
    let request = side_call_continuation(
        &prefix,
        std::slice::from_ref(&question),
        &SideCallContinuationOptions {
            api_key: Some("side-secret".to_owned()),
            max_tokens: Some(64.0),
            ..SideCallContinuationOptions::default()
        },
    );
    // The system prompt travels as the context's first message.
    let mut expected = context();
    expected.push(Message::Assistant(parent_reply));
    expected.push(question);
    assert_eq!(request.messages, expected);
    assert_eq!(request.options.stream.session_id.as_deref(), Some("session-a"));
    assert_eq!(request.options.stream.reasoning.as_deref(), Some("high"));
    assert_eq!(request.options.stream.tool_choice.as_deref(), Some("auto"));
    assert_eq!(request.options.stream.cache_retention, Some(CacheRetention::Short));
    assert!(request.options.disable_continuation);
    // The side call sends its own credentials, never the parent's.
    assert_eq!(request.options.stream.api_key.as_deref(), Some("side-secret"));
    assert_eq!(request.options.stream.max_tokens, Some(64.0));
}

/// ts: a later parent request does not change a prefix already read
#[tokio::test]
async fn a_later_parent_request_does_not_change_a_prefix_already_read() {
    let ledger = live_ledger();
    let mut messages = context();
    ledger.begin(CHAT_ID, &model(), &messages, None, None, None)(&reply("One.", StopReason::Stop));
    let prefix = ledger.latest(CHAT_ID).await;
    messages.push(user("Edited in place", 2.0));
    assert_eq!(prefix.map(|p| p.messages), Some(context()));
}

/// ts: the prefix lapses with the provider's cache lifetime
#[tokio::test]
async fn the_prefix_lapses_with_the_providers_cache_lifetime() {
    let now = Arc::new(Mutex::new(1_000.0));
    let clock = Arc::clone(&now);
    let ledger = ledger_with(SideCallPrefixLedgerSettings {
        ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        now: Some(Arc::new(move || *clock.lock().unwrap())),
        ..Default::default()
    });
    ledger.begin(CHAT_ID, &model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    *now.lock().unwrap() += 299_999.0;
    assert!(ledger.latest(CHAT_ID).await.is_some());
    *now.lock().unwrap() += 1.0;
    assert!(ledger.latest(CHAT_ID).await.is_none());
}

/// ts: an hour-long parent stays continuable for its hour, and its side call asks for the default lifetime
#[tokio::test]
async fn an_hour_long_parent_stays_continuable_for_its_hour_and_its_side_call_asks_for_the_default_lifetime() {
    let now = Arc::new(Mutex::new(1_000.0));
    let clock = Arc::clone(&now);
    let ledger = ledger_with(SideCallPrefixLedgerSettings {
        now: Some(Arc::new(move || *clock.lock().unwrap())),
        ..Default::default()
    });
    let claude = Model {
        provider: "anthropic".to_owned(),
        id: "claude-opus-5".to_owned(),
        name: "Claude Opus 5".to_owned(),
        ..model()
    };
    let long =
        options(SimpleStreamOptions { cache_retention: Some(CacheRetention::Long), ..SimpleStreamOptions::default() });
    ledger.begin(CHAT_ID, &claude, &context(), Some(&long), None, None)(&reply("Hi.", StopReason::Stop));
    *now.lock().unwrap() += 30.0 * 60_000.0;
    let prefix = ledger.latest(CHAT_ID).await.expect("half an hour on, the hour-long entry is still warm");
    let request =
        side_call_continuation(&prefix, &[user("Side question", 9.0)], &SideCallContinuationOptions::default());
    assert_eq!(request.options.stream.cache_retention, Some(CacheRetention::Short));
    *now.lock().unwrap() += 30.0 * 60_000.0;
    assert!(ledger.latest(CHAT_ID).await.is_none(), "the entry lapses with the hour");

    // The same parent at the default lifetime lapses after five minutes.
    ledger.begin(CHAT_ID, &claude, &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    *now.lock().unwrap() += 5.0 * 60_000.0;
    assert!(ledger.latest(CHAT_ID).await.is_none());
    // A model with no documented lifetime is never continued; its side calls stay isolated.
    let undocumented = Model { provider: "provider-a".to_owned(), api: "openai-completions".to_owned(), ..model() };
    ledger.begin(CHAT_ID, &undocumented, &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    assert!(ledger.latest(CHAT_ID).await.is_none());
}

/// ts: no prefix is kept without a documented cache lifetime
#[tokio::test]
async fn no_prefix_is_kept_without_a_documented_cache_lifetime() {
    let ledger = ledger_with(SideCallPrefixLedgerSettings { ttl_ms: Some(Arc::new(|_, _| 0.0)), ..Default::default() });
    ledger.begin(CHAT_ID, &model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    assert!(ledger.latest(CHAT_ID).await.is_none());
}

/// ts: a request that cannot be replayed faithfully clears the chat's prefix
#[tokio::test]
async fn a_request_that_cannot_be_replayed_faithfully_clears_the_chats_prefix() {
    let mut metadata = aiden_json::Object::new();
    metadata.insert("user_id".to_owned(), aiden_json::Value::from("u"));
    let refused: Vec<(&str, SideCallRequestOptions)> = vec![
        (
            "cacheRetention",
            options(SimpleStreamOptions {
                cache_retention: Some(CacheRetention::None),
                ..SimpleStreamOptions::default()
            }),
        ),
        (
            "headers",
            options(SimpleStreamOptions {
                headers: vec![("x-extra".to_owned(), Some("1".to_owned()))],
                ..SimpleStreamOptions::default()
            }),
        ),
        ("onPayload", SideCallRequestOptions { on_payload: true, ..options(SimpleStreamOptions::default()) }),
        ("metadata", options(SimpleStreamOptions { metadata: Some(metadata), ..SimpleStreamOptions::default() })),
    ];
    for (label, refused) in refused {
        let ledger = live_ledger();
        ledger.begin(CHAT_ID, &model(), &context(), None, None, None)(&reply("Earlier.", StopReason::Stop));
        ledger.begin(CHAT_ID, &model(), &context(), Some(&refused), None, None)(&reply("Later.", StopReason::Stop));
        assert!(ledger.latest(CHAT_ID).await.is_none(), "{label}");
    }
}

/// ts: a failed or aborted reply is not a prefix
#[tokio::test]
async fn a_failed_or_aborted_reply_is_not_a_prefix() {
    for stop_reason in [StopReason::Error, StopReason::Aborted] {
        let ledger = live_ledger();
        ledger.begin(CHAT_ID, &model(), &context(), None, None, None)(&reply("", stop_reason));
        assert!(ledger.latest(CHAT_ID).await.is_none(), "{stop_reason:?}");
    }
}

/// ts: a reply to a superseded request does not overwrite the newer one
#[tokio::test]
async fn a_reply_to_a_superseded_request_does_not_overwrite_the_newer_one() {
    let ledger = live_ledger();
    let first = ledger.begin(CHAT_ID, &model(), &context(), None, None, None);
    let newer = context_with("Newer.", None);
    let second = ledger.begin(CHAT_ID, &model(), &newer, None, None, None);
    let newer_reply = reply("Newer reply.", StopReason::Stop);
    second(&newer_reply);
    first(&reply("Stale reply.", StopReason::Stop));
    let prefix = ledger.latest(CHAT_ID).await.expect("prefix");
    assert_eq!(prefix.messages, newer);
    assert_eq!(prefix.response, newer_reply);
}

/// ts: only the most recent chats keep a prefix
#[tokio::test]
async fn only_the_most_recent_chats_keep_a_prefix() {
    let ledger = ledger_with(SideCallPrefixLedgerSettings {
        ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        max_chats: Some(2),
        ..Default::default()
    });
    for chat in ["one", "two", "three"] {
        ledger.begin(chat, &model(), &context(), None, None, None)(&reply(chat, StopReason::Stop));
    }
    assert!(ledger.latest("one").await.is_none());
    assert!(ledger.latest("two").await.is_some());
    assert!(ledger.latest("three").await.is_some());
}

/// ts: forget drops the chat's prefix, as a completed compaction does
#[tokio::test]
async fn forget_drops_the_chats_prefix_as_a_completed_compaction_does() {
    let ledger = live_ledger();
    ledger.begin(CHAT_ID, &model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    ledger.forget(CHAT_ID);
    assert!(ledger.latest(CHAT_ID).await.is_none());
}

/// ts: one-off options never write a cache
#[test]
fn one_off_options_never_write_a_cache() {
    assert!(
        one_off_call_options(SimpleStreamOptions { max_tokens: Some(10.0), ..SimpleStreamOptions::default() })
            == SimpleStreamOptions {
                max_tokens: Some(10.0),
                cache_retention: Some(CacheRetention::None),
                ..SimpleStreamOptions::default()
            }
    );
    assert_eq!(
        one_off_call_options(SimpleStreamOptions {
            cache_retention: Some(CacheRetention::Long),
            ..SimpleStreamOptions::default()
        })
        .cache_retention,
        Some(CacheRetention::None)
    );
}

const FACT: &str = "- [memory:fact-1] Prefers tabs over spaces.";

fn approved_reader(lines: Arc<Mutex<Vec<String>>>) -> ApprovedMemoryFacts {
    Arc::new(move || {
        let lines = lines.lock().unwrap().clone();
        Box::pin(async move { Ok(lines) })
    })
}

/// ts: a prefix stating a fact replays only while the fact is still approved
#[tokio::test]
async fn a_prefix_stating_a_fact_replays_only_while_the_fact_is_still_approved() {
    let ledger = live_ledger();
    let with_fact = context_with(&format!("You are Aiden.\n\n{FACT}"), None);
    let approved = Arc::new(Mutex::new(vec![FACT.to_owned()]));
    ledger.begin(CHAT_ID, &model(), &with_fact, None, Some(approved_reader(Arc::clone(&approved))), None)(&reply(
        "Hi.",
        StopReason::Stop,
    ));
    assert!(ledger.latest(CHAT_ID).await.is_some());
    approved.lock().unwrap().clear();
    assert!(ledger.latest(CHAT_ID).await.is_none(), "a removed fact blocks the prefix");
    approved.lock().unwrap().push(FACT.to_owned());
    assert!(ledger.latest(CHAT_ID).await.is_none(), "the dropped prefix does not come back");

    let unreadable: ApprovedMemoryFacts = Arc::new(|| Box::pin(async { Err("store unreadable".to_owned()) }));
    for reader in [None, Some(unreadable)] {
        ledger.begin(CHAT_ID, &model(), &with_fact, None, reader, None)(&reply("Hi.", StopReason::Stop));
        assert!(ledger.latest(CHAT_ID).await.is_none(), "a fact nobody can confirm blocks the prefix");
    }
    ledger.begin(CHAT_ID, &model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    assert!(ledger.latest(CHAT_ID).await.is_some(), "a prefix with no facts needs no confirmation");
}

/// A provider that answers every request with one text reply.
struct Answer;

#[async_trait::async_trait]
impl StreamFn for Answer {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let mut message = reply("Two: a.ts and b.ts.", StopReason::Stop);
        message.provider = request.model.provider.clone();
        let event = AssistantMessageEvent::Done { reason: message.stop_reason, message };
        Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Start, event])))
    }
}

/// ts: the ledger keeps tool declarations, not their implementations
#[tokio::test]
async fn the_ledger_keeps_tool_declarations_not_their_implementations() {
    use futures_util::StreamExt as _;
    let ledger = live_ledger();
    let approved = Arc::new(Mutex::new(vec![FACT.to_owned()]));
    let stream = SideCallPrefixStream::new(Arc::new(Answer), ledger.clone(), CHAT_ID)
        .with_approved_memory_facts(approved_reader(approved));
    let list_files = Tool {
        name: "list_files".to_owned(),
        description: "List the files in the workspace.".to_owned(),
        parameters: aiden_json::parse(r#"{"type":"object","properties":{}}"#).unwrap(),
        constrained_sampling: None,
    };
    let mut messages = context_with(&format!("You are Aiden.\n\n{FACT}"), Some(vec![list_files]));
    messages[1] = user("Which files are there?", 1.0);
    let events: Vec<_> = stream
        .stream(StreamRequest {
            model: model(),
            messages,
            reasoning: None,
            api_key: None,
            session_id: None,
            cache_retention: None,
            disable_continuation: false,
            tool_choice: None,
            signal: aiden_agent_core::CancelSignal::default(),
        })
        .await
        .expect("stream")
        .collect()
        .await;
    assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })));

    let prefix = ledger.latest(CHAT_ID).await.expect("the request is on the ledger");
    let declared = aiden_pi_ai::transcript::current_tools(&prefix.messages);
    assert!(declared.iter().any(|tool| tool.name == "list_files"));
    // A declaration is name, description and schema: the stored request holds no executor.
    for tool in &declared {
        let json = aiden_json::to_value(tool).unwrap();
        assert!(json.get("execute").is_none(), "{}", tool.name);
    }
}

fn cached_model() -> Model {
    Model { prompt_cache: Some(PromptCacheConfig { short: Some(300.0), long: None }), ..model() }
}

/// ts: a completed compaction drops the chat's side-call prefix
#[tokio::test]
async fn a_completed_compaction_drops_the_chats_side_call_prefix() {
    let ledger = chat_side_call_prefixes();
    ledger.begin("compacted-chat", &cached_model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    assert!(ledger.latest("compacted-chat").await.is_some());
    chat_prompt_prefix_compacted("compacted-chat");
    assert!(ledger.latest("compacted-chat").await.is_none());
}

/// ts: forgetting a chat's context profile drops its side-call prefix
#[tokio::test]
async fn forgetting_a_chats_context_profile_drops_its_side_call_prefix() {
    let ledger = chat_side_call_prefixes();
    ledger.begin("deleted-chat", &cached_model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    ledger.begin("other-chat", &cached_model(), &context(), None, None, None)(&reply("Hi.", StopReason::Stop));
    forget_chat_prompt_cache_state("deleted-chat");
    assert!(ledger.latest("deleted-chat").await.is_none());
    assert!(ledger.latest("other-chat").await.is_some(), "other chats keep theirs");
    ledger.forget("other-chat");
}
