//! rust-only: the media-recovery cases of `main/services/pi-agent-runtime-harness.test.ts` as of
//! main `c4eed4f557` (#1147); this checkout's TypeScript does not have them yet.

use std::sync::Arc;

use aiden_agent_core::{AgentMessage, AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::harness::HarnessExtras;
use aiden_agent_runtime::harness_context::{GenerationContextOptions, GenerationContextTransform};
use aiden_agent_runtime::media::limits::MediaLimitStore;
use aiden_agent_runtime::media::measure_inline_media;
use aiden_agent_runtime::session::SessionPort as _;
use aiden_agent_runtime::{FailureReason, OutcomeKind, RunInput, RunOptions};
use aiden_agent_testkit::{
    FauxModel, FauxStep, clock, error_reply, ids, memory_session, message_text, model_with_window, text_reply,
    tool_reply,
};
use aiden_compaction::{Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{AssistantMessage, Content, ImageContent, Message, MessageContent, UserMessage};
use aiden_shared::provider_failure::{PICTURES_REFUSED, provider_failure_presentation};
use async_trait::async_trait;

use crate::support::{Managed, ManagedHarness, Recorded, managed, prompt};

const CHAT: &str = "chat-media-harness";

fn mockups(from: usize, count: usize) -> AgentMessage {
    let images = (from..from + count)
        .map(|index| Content::Image(ImageContent { data: format!("img-{index}"), mime_type: "image/png".to_owned() }));
    AgentMessage::User(UserMessage {
        content: MessageContent::Blocks([Content::text("Mockups")].into_iter().chain(images).collect()),
        timestamp: 10.0,
    })
}

struct SnapshotTool(Value);

#[async_trait]
impl AgentTool for SnapshotTool {
    fn name(&self) -> &str {
        "browser_snapshot"
    }
    fn label(&self) -> &str {
        "Snapshot"
    }
    fn description(&self) -> &str {
        "Snapshot"
    }
    fn parameters(&self) -> &Value {
        &self.0
    }
    async fn execute(
        &self,
        _id: &str,
        _args: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let image = ImageContent { data: "shot".to_owned(), mime_type: "image/png".to_owned() };
        Ok(AgentToolResult { content: vec![Content::Image(image)], ..AgentToolResult::text("") })
    }
}

/// A harness whose requests and recovery share one set of media limits.
async fn vision_harness(replies: Vec<AssistantMessage>, history: Vec<AgentMessage>) -> ManagedHarness {
    let model = model_with_window(16_000.0);
    let limits = MediaLimitStore::new(clock());
    let session = memory_session(CHAT);
    for message in &history {
        session.append_message(message).await.unwrap();
    }
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(FauxModel::with_model(model.clone(), Vec::new())),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings: DEFAULT_COMPACTION_SETTINGS,
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        ids: ids(),
        on_event: None,
    })
    .unwrap()
    .with_media_limits(limits.clone(), CHAT);
    let projection = GenerationContextOptions {
        media_limits: Some(limits.resolver(CHAT, &model)),
        ..GenerationContextOptions::for_model(&model, String::new(), Vec::new())
    };
    managed(
        replies.into_iter().map(FauxStep::Reply).collect(),
        Managed {
            tools: vec![Arc::new(SnapshotTool(json!({ "type": "object" })))],
            model: Some(model),
            initial_session: Some(session),
            messages: history,
            compaction: Some(Arc::new(coordinator)),
            extras: HarnessExtras {
                context_transform: Some(GenerationContextTransform::new(projection)),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    )
}

/// How many images each request carried.
fn sent_images(harness: &ManagedHarness) -> Vec<usize> {
    let count = |parts: &[Content]| parts.iter().filter(|part| matches!(part, Content::Image(_))).count();
    let images = |message: &Message| match message {
        Message::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => count(blocks),
        Message::ToolResult(result) => count(&result.content),
        _ => 0,
    };
    harness.model.requests().iter().map(|request| request.iter().map(images).sum()).collect()
}

fn send(message: AgentMessage) -> RunInput {
    RunInput::AppendAndRun { message, following: Vec::new() }
}

/// rust-only: managed runtime recovers from provider image-count rejection via staged media
/// trimming without full compaction
#[tokio::test(start_paused = true)]
async fn an_image_count_refusal_is_retried_with_fewer_images() {
    let m = vision_harness(
        vec![error_reply("", "Request may contain at most 2 images."), text_reply("Recovered with trimmed images.")],
        vec![mockups(1, 2), AgentMessage::Assistant(text_reply("Looks good."))],
    )
    .await;
    let callbacks = Arc::new(Recorded::default());
    let options = RunOptions { callbacks: callbacks.clone(), ..RunOptions::default() };
    let outcome = m.harness.run_managed(send(mockups(3, 2)), options).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let last = outcome.final_message.map(AgentMessage::Assistant).unwrap();
    assert_eq!(message_text(&last), "Recovered with trimmed images.");
    assert_eq!(sent_images(&m), [4, 2], "the retry fits the learned cap");
    {
        let retries = callbacks.retries.lock().unwrap();
        assert_eq!(retries.len(), 1);
        assert!(retries[0].overflow && !retries[0].keeps_partial && retries[0].delay_ms == 0.0);
    }

    let stored = m.session.build_context().await.unwrap().messages;
    assert_eq!(measure_inline_media(&stored).image_count, 4, "the journal keeps every image");
    assert!(stored.iter().all(|message| message.role() != "compactionSummary"), "nothing was summarized");
}

/// rust-only: managed runtime falls back cleanly to provider_failed when image-count rejection
/// repeats beyond media retry cap
#[tokio::test(start_paused = true)]
async fn repeated_refusals_end_the_run_after_the_cuts_run_out() {
    let refusals = vec![error_reply("", "Too many images"); 4];
    let history = vec![mockups(0, 7), AgentMessage::Assistant(text_reply("Looks good."))];
    let m = vision_harness([refusals, vec![text_reply("must not be reached")]].concat(), history).await;
    let outcome = m.harness.run_managed(send(mockups(7, 1)), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::ProviderFailed(FailureReason::RequestFailed));
    assert_eq!(sent_images(&m), [8, 4, 2, 1], "one try and three cuts, the newest image in every one");
    assert_eq!(m.model.call_count(), 4);
}

/// rust-only: main sends the person's own eight new pictures again as four, two and one
/// (screenshot-trimming.ts:98-120), so the model answers about some of them (ELECTRON-DEFECTS.md). Here
/// the turn says that they were refused
#[tokio::test(start_paused = true)]
async fn refused_pictures_of_the_newest_message_are_named_and_never_sent_in_part() {
    let m =
        vision_harness(vec![error_reply("", "413 Payload Too Large"), text_reply("must not be reached")], Vec::new())
            .await;
    let outcome = m.harness.run_managed(send(mockups(0, 8)), RunOptions::default()).await.unwrap();
    assert!(matches!(outcome.kind, OutcomeKind::ProviderFailed(_)), "{:?}", outcome.kind);
    let failure = outcome.provider_failure.unwrap();
    assert_eq!(provider_failure_presentation(&failure).description, PICTURES_REFUSED);
    assert_eq!(sent_images(&m), [8]);
}

/// rust-only: a picture that went through makes room for the screenshot the model asked for next
#[tokio::test(start_paused = true)]
async fn a_picture_that_went_through_makes_room_for_a_tool_image() {
    let call = tool_reply(&[("look", "browser_snapshot", json!({}))]);
    let replies =
        vec![call, error_reply("", "At most 1 image(s) may be provided in one request."), text_reply("Compared.")];
    let m = vision_harness(replies, Vec::new()).await;
    let outcome = m.harness.run_managed(send(mockups(1, 1)), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed, "{:?}", outcome.final_message);
    assert_eq!(sent_images(&m), [1, 2, 1]);
}

/// rust-only: successful stop continuations do not consume the provider retry budget
#[tokio::test(start_paused = true)]
async fn earlier_drafts_do_not_use_up_provider_retries() {
    let drafts = (1..=8).map(|index| text_reply(&format!("Draft {index}.")));
    let replies = drafts.chain([error_reply("", "502 Bad Gateway"), text_reply("Final answer")]);
    let m = managed(
        replies.map(FauxStep::Reply).collect(),
        Managed { max_retries: 5, retry_delay_ms: 1.0, ..Managed::default() },
    );
    let callbacks = Arc::new(Recorded {
        on_stop: Some(Box::new(|event| Ok((event.continuations < 8).then(|| "Continue.".to_owned())))),
        ..Recorded::default()
    });
    let options = RunOptions { max_stop_continuations: 8, callbacks: callbacks.clone(), ..RunOptions::default() };
    let outcome = m.harness.run_managed(send(prompt("Keep going")), options).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(m.model.call_count(), 10);
    let retries: Vec<_> =
        callbacks.retries.lock().unwrap().iter().map(|retry| (retry.attempt, retry.max_attempts)).collect();
    assert_eq!(retries, [(2, 6)], "the late failure is still retried");
}
