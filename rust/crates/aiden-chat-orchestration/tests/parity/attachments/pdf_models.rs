//! port-of: main/services/pdf-extract.test.ts
//!
//! PDFs on their way to a model. The attaching is in [`super::pdf`], the reading of their text in
//! `aiden-pdf`.

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::media::projection::{estimate_pdfs, message_contents, read_pdfs_ahead};
use aiden_agent_runtime::media::{ScreenshotTrimLimits, measure_inline_media, trim_request_media};
use aiden_chat_orchestration::generation::project_messages_for_model;
use aiden_chat_orchestration::generation::{GenerationContextOptions, project_chat_context_pressure};
use aiden_generation_core::messages::{
    NoGrabbedElements, PiModelRef, attachments_for_pricing, chat_message_to_pi_message, draft_user_pi_message,
};
use aiden_json::{JsString, Value, json};
use aiden_pi_ai::transport::prepare;
use aiden_pi_ai::{Content, Context, Message, MessageContent, Model, SimpleStreamOptions, UserMessage};
use aiden_protocol::{Attachment, ChatMessage};
use aiden_testkit::pdf::{locked_pdf, pdf};
use base64::Engine as _;

const FIXTURE: &str = "rust/parity/fixtures/provider-protocol/pdf-chat.json";

fn as_journaled(message: &ChatMessage, model: &Model, images: bool, pdfs: bool) -> AgentMessage {
    let model = PiModelRef { id: model.id.clone(), api: model.api.clone(), provider: model.provider.clone() };
    let message = chat_message_to_pi_message(message, &model, images, pdfs, None, &NoGrabbedElements);
    AgentMessage::from_json(&message).expect("a message")
}

fn request(model: &Model, codex_key: &str, messages: Vec<AgentMessage>, now: f64) -> String {
    let messages = messages.into_iter().map(|message| match message {
        AgentMessage::User(message) => Message::User(message),
        AgentMessage::Assistant(message) => Message::Assistant(message),
        other => panic!("{other:?}"),
    });
    let context = Context { system_prompt: None, messages: messages.collect(), tools: None };
    let key = if model.provider == "openai-codex" { codex_key } else { "key" };
    let options = SimpleStreamOptions { api_key: Some(key.to_owned()), ..SimpleStreamOptions::default() };
    prepare(model, &context, &options, now).expect("a request").0.body
}

/// ts: model capability resolution, native payload rewriting, and mid-thread fallback work end-to-end
///
/// Every request is byte for byte the one of main (`pdf-chat.mjs`): the message with the files in the
/// form of each model, and a later request over the journal, which keeps every file whatever model it
/// was sent to.
#[test]
fn each_model_gets_the_pdfs_of_a_chat_as_it_reads_them() {
    let fixture = aiden_json::parse(&aiden_testkit::repo_file(FIXTURE)).unwrap();
    let field = |key: &str| fixture.get(key).unwrap();
    let chat = |key: &str| aiden_json::from_value_ref::<ChatMessage>(field(key)).unwrap();
    let (first, next) = (chat("first"), chat("next"));
    let now = field("now").as_f64().unwrap();
    let codex_key = field("codexKey").as_str().unwrap();
    let cases = field("cases").as_array().unwrap();
    assert_eq!(cases.len(), 12);
    for case in cases {
        let name = case.get("name").and_then(Value::as_str).unwrap();
        let model: Model = aiden_json::from_value_ref(case.get("model").unwrap()).unwrap();
        let (images, pdfs) = (model.accepts_images(), model.accepts_pdfs());
        assert_eq!(pdfs, images && model.api != "openai-completions", "{name}");
        let messages = if case.get("turn").and_then(Value::as_str) == Some("first") {
            vec![as_journaled(&first, &model, images, pdfs)]
        } else {
            let mut reply = aiden_pi_ai::AssistantMessage::pending(&model, 2.0);
            reply.content = vec![Content::text("Q4 was better.")];
            reply.stop_reason = aiden_pi_ai::StopReason::Stop;
            let journal = [
                as_journaled(&first, &model, true, true),
                AgentMessage::Assistant(reply),
                as_journaled(&next, &model, true, true),
            ];
            project_messages_for_model(&journal, images, pdfs)
        };
        let body = request(&model, codex_key, messages, now);
        pretty_assertions::assert_eq!(body, case.get("body").and_then(Value::as_str).unwrap(), "{name}");
    }
}

fn document(name: &str, bytes: &[u8]) -> Attachment {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    aiden_json::from_value(json!({
        "id": name, "name": name, "mimeType": "application/pdf", "kind": "document",
        "size": bytes.len() as f64, "data": data,
    }))
    .unwrap()
}

fn draft(words: &str, files: &[Attachment], images: bool, pdfs: bool) -> AgentMessage {
    let message =
        draft_user_pi_message(&JsString::from(words), Some(files), images, pdfs, None, 1.0, &NoGrabbedElements);
    AgentMessage::from_json(&message).unwrap()
}

fn parts(message: &AgentMessage) -> &[Content] {
    message_contents(std::slice::from_ref(message)).next().expect("parts")
}

fn texts(message: &AgentMessage) -> Vec<&str> {
    parts(message)
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect()
}

/// rust-only: the notices of `formatExtractedPdfForPrompt` as a model reads them, in the turn itself
/// and when a later model gets the journal.
#[tokio::test]
async fn a_pdf_without_readable_text_says_why_to_a_model_that_reads_only_text() {
    let files = [
        document("scan.pdf", &pdf(&[""])),
        document("locked.pdf", &locked_pdf(&["Pay"])),
        document("broken.pdf", b"no PDF at all"),
    ];
    let notices =
        files.iter().map(|file| aiden_pdf::attached_pdf_text(file.data.as_deref().unwrap(), file.name.as_ref()));
    let notices: Vec<String> = notices.collect();
    for (notice, why) in notices.iter().zip(["no selectable text", "password", "could not extract text"]) {
        assert!(notice.to_lowercase().contains(why), "{notice}");
    }

    let asked = draft("Read them.", &files, false, false);
    assert_eq!(texts(&asked), [format!("{}\n\nRead them.", notices.join("\n\n"))]);

    let journal = [draft("Read them.", &files, true, true)];
    read_pdfs_ahead(message_contents(&journal)).await;
    let projected = project_messages_for_model(&journal, false, false).remove(0);
    let mut expected = vec!["Read them."];
    expected.extend(notices.iter().map(String::as_str));
    assert_eq!(texts(&projected), expected, "no picture was left out, so none is mentioned");
    assert_eq!(project_messages_for_model(&journal, true, true), journal);
}

fn picture(mime_type: &str, data: String) -> Content {
    Content::Image(aiden_pi_ai::types::ImageContent { data, mime_type: mime_type.to_owned() })
}

/// ts: screenshot trimming preserves native PDF parts while trimming older screenshots
///
/// The newer picture is in a message of its own: Rust never leaves out one of the newest message
/// (ELECTRON-DEFECTS.md).
#[test]
fn trimming_leaves_out_older_pictures_but_no_pdf() {
    let file = picture("application/pdf", "JVBERi0xLjQ=".to_owned());
    let (older, newer) = (picture("image/png", "a".repeat(200)), picture("image/png", "b".repeat(200)));
    let user = |blocks| AgentMessage::User(UserMessage { content: MessageContent::Blocks(blocks), timestamp: 1.0 });
    let mut reply = aiden_pi_ai::AssistantMessage::pending(&Model::default(), 1.0);
    reply.content = vec![Content::text("Seen.")];
    reply.stop_reason = aiden_pi_ai::StopReason::Stop;
    let messages = vec![user(vec![file.clone(), older]), AgentMessage::Assistant(reply), user(vec![newer.clone()])];
    let measured = measure_inline_media(&messages);
    assert_eq!((measured.image_count, measured.total_bytes), (2, 400));

    let limits =
        ScreenshotTrimLimits { max_images: 1, max_bytes: 1024, keep_images: 1, keep_bytes: 1024, allow_drop_all: true };
    let trimmed = trim_request_media(messages, limits);
    let [first, second] = parts(&trimmed[0]) else { panic!("{trimmed:?}") };
    assert_eq!(first, &file);
    assert!(matches!(second, Content::Text(_)));
    assert_eq!(parts(&trimmed[2]), [newer]);
}

/// ts: context pressure draft projection charges bounded fallback text for staged PDFs on non-PDF models
#[test]
fn the_context_meter_counts_a_pdf_as_the_model_will_get_it() {
    let staged = |size: f64| Attachment { size, ..document("report.pdf", b"") };
    let text = |size: f64| {
        let priced = attachments_for_pricing(&[staged(size)], false);
        priced[0].text.as_ref().unwrap().to_string().len()
    };
    assert_eq!((text(24_000.0), text(5_000_000.0), text(0.0)), (24_000, 100_000, 100_000));

    let tokens = |file: Attachment, pdfs: bool| {
        let message = draft("Check this", &attachments_for_pricing(&[file], pdfs), true, pdfs);
        let options = GenerationContextOptions {
            context_window: 200_000.0,
            supports_images: Some(true),
            supports_pdf: pdfs,
            ..GenerationContextOptions::default()
        };
        project_chat_context_pressure(&[message], &options, 1.0).context_tokens
    };
    assert_eq!(tokens(staged(24_000.0), true), tokens(staged(5_000_000.0), true), "like a picture, whatever its size");
    assert!(tokens(staged(24_000.0), false) > 6_000.0);
    assert!(tokens(staged(5_000_000.0), false) > 25_000.0);

    // The PDFs of a journal count the same without being read.
    let journaled = draft("Check this", &[document("long.pdf", &vec![b'x'; 24_000])], true, true);
    let estimated = estimate_pdfs(vec![journaled]).remove(0);
    assert_eq!(texts(&estimated).iter().map(|text| text.len()).collect::<Vec<_>>(), ["Check this".len(), 24_000]);
}
