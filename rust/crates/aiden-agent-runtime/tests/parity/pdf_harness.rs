//! rust-only: a chat with a PDF through the managed harness (v0.75.0, #1202). The journal keeps the
//! file; each request has it as the model of that request reads it (`projectMessagesForModel` of
//! `main/services/generation-context.ts:461-507` at 949c8031c2, and `llm-client.ts:8492-8521`).

use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::harness::HarnessExtras;
use aiden_agent_runtime::harness_context::{GenerationContextOptions, GenerationContextTransform};
use aiden_agent_runtime::media::projection::pdf_as_text;
use aiden_agent_runtime::session::SessionPort as _;
use aiden_agent_runtime::{OutcomeKind, RunInput, RunOptions};
use aiden_agent_testkit::{
    FauxModel, FauxStep, clock, ids, memory_session, message_text, model_with_window, text_reply,
};
use aiden_compaction::{
    CompactionSettings, Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry,
};
use aiden_pi_ai::{Content, ImageContent, Message, MessageContent, Model, UserMessage};
use aiden_shared::pdf_names::remember_pdf_name;
use base64::Engine as _;

use crate::support::{Managed, managed, prompt};

fn person(parts: Vec<Content>) -> AgentMessage {
    AgentMessage::User(UserMessage { content: MessageContent::Blocks(parts), timestamp: 10.0 })
}

fn file(text: &str, name: &str) -> ImageContent {
    let data = base64::engine::general_purpose::STANDARD.encode(aiden_testkit::pdf::pdf(&[text]));
    remember_pdf_name(&data, name);
    ImageContent { data, mime_type: "application/pdf".to_owned() }
}

fn reads_pdfs(context_window: f64) -> Model {
    Model {
        api: "anthropic-messages".to_owned(),
        input: ["text", "image", "pdf"].map(str::to_owned).into(),
        ..model_with_window(context_window)
    }
}

/// The person's messages of the last request.
fn asked(model: &FauxModel) -> Vec<Vec<Content>> {
    let user = |message: &Message| match message {
        Message::User(UserMessage { content: MessageContent::Blocks(blocks), .. }) => Some(blocks.clone()),
        Message::User(UserMessage { content: MessageContent::Text(text), .. }) => Some(vec![Content::text(text)]),
        _ => None,
    };
    model.requests().last().expect("a request").iter().filter_map(user).collect()
}

/// The model changes in the middle of a chat: the form of the PDF changes with it, the journal never.
#[tokio::test(start_paused = true)]
async fn the_journal_keeps_a_pdf_and_each_model_gets_it_as_it_reads_it() {
    let (plan, bill) = (file("The plan", "plan.pdf"), file("The bill", "bill.pdf"));
    let session = memory_session("pdf-chat");
    let answers = async |input: &[&str], message: &AgentMessage| {
        let api = if input.contains(&"pdf") { "anthropic-messages" } else { "openai-completions" };
        let model = Model {
            api: api.to_owned(),
            input: input.iter().map(|kind| (*kind).to_owned()).collect(),
            ..model_with_window(200_000.0)
        };
        let projection = GenerationContextOptions::for_model(&model, String::new(), Vec::new());
        let options = Managed {
            model: Some(model),
            initial_session: Some(session.clone()),
            extras: HarnessExtras {
                context_transform: Some(GenerationContextTransform::new(projection)),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        };
        let m = managed(vec![FauxStep::Reply(text_reply("Read."))], options);
        let input = RunInput::AppendAndRun { message: message.clone(), following: Vec::new() };
        assert_eq!(m.harness.run_managed(input, RunOptions::default()).await.unwrap().kind, OutcomeKind::Completed);
        asked(&m.model)
    };
    let text = |file: &ImageContent| Content::text(pdf_as_text(file));
    assert!(pdf_as_text(&plan).contains("plan.pdf") && pdf_as_text(&plan).contains("The plan"));

    let first = person(vec![Content::text("Read this"), Content::Image(plan.clone())]);
    let as_text = vec![Content::text("Read this"), text(&plan)];
    assert_eq!(answers(&["text"], &first).await, std::slice::from_ref(&as_text));

    // One that reads PDFs gets the first file as well.
    let second = person(vec![Content::text("And this"), Content::Image(bill.clone())]);
    let files = [
        vec![Content::text("Read this"), Content::Image(plan)],
        vec![Content::text("And this"), Content::Image(bill.clone())],
    ];
    assert_eq!(answers(&["text", "image", "pdf"], &second).await, files);

    // And back: a model that sees pictures but reads no PDF.
    let expected = [as_text, vec![Content::text("And this"), text(&bill)], vec![Content::text("Thanks")]];
    assert_eq!(answers(&["text", "image"], &prompt("Thanks")).await, expected);

    let journal = session.build_context().await.unwrap().messages;
    assert_eq!((&journal[0], &journal[2]), (&first, &second));
}

/// A summary replaces the old messages; a PDF in the messages that stay is still the file.
#[tokio::test(start_paused = true)]
async fn a_compaction_keeps_the_pdf_of_the_messages_that_stay() {
    let bill = file("The bill", "bill.pdf");
    let session = memory_session("pdf-compaction");
    let kept = person(vec![Content::text("Read this"), Content::Image(bill)]);
    session.append_message(&prompt(&"old words ".repeat(4_000))).await.unwrap();
    session.append_message(&AgentMessage::Assistant(text_reply("Noted."))).await.unwrap();
    session.append_message(&kept).await.unwrap();
    session.append_message(&AgentMessage::Assistant(text_reply("It says 24."))).await.unwrap();
    let model = reads_pdfs(200_000.0);
    let summarizer = FauxModel::with_model(model.clone(), Vec::new());
    summarizer.set_summaries(vec![text_reply("## Goal\nOld words")]);
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(summarizer),
        model,
        thinking_level: Some("off".to_owned()),
        settings: CompactionSettings { keep_recent_tokens: 1_000.0, ..DEFAULT_COMPACTION_SETTINGS },
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        ids: ids(),
        on_event: None,
    })
    .unwrap();
    let check = coordinator.compact_now(None).await.unwrap();
    assert!(check.compacted, "{:?}", check.error_message);
    let journal = session.build_context().await.unwrap().messages;
    assert_eq!(journal[0].role(), "compactionSummary");
    assert!(!journal.iter().any(|message| message_text(message).contains("old words old words")));
    assert!(journal.contains(&kept), "{journal:?}");
}
