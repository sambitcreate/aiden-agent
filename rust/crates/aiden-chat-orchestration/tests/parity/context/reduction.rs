//! rust-only: the reduction and media-limit cases of `main/services/generation-context.test.ts`
//! as of main `4c0fc0606d` (#1242) and `c4eed4f557` (#1147). The case's cyclic and raw-string tool arguments cannot exist in Rust.
//!
//! port-of: main/services/generation-context.test.ts

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_core::{AgentMessage, AgentToolResultMessage, CompactionSummaryMessage};
use aiden_agent_runtime::media::{OLDER_TOOL_IMAGE_NOTE, OLDER_USER_IMAGE_NOTE, ScreenshotTrimLimits};
use aiden_chat_orchestration::generation::context::{
    GenerationContextCompaction, GenerationContextOptions, GenerationEmergencyProjection, compact_generation_context,
    create_initial_system_message, project_next_context_usage,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{
    AssistantMessage, Content, ImageContent, MessageContent, StopReason, ThinkingContent, ToolCall, Usage, UserMessage,
};

const PROVIDER: &str = "openai-codex";
const MODEL: &str = "gpt-5.3-codex-spark";
/// Pi's marker for reasoning no provider signed.
const PLAIN: &str = "reasoning_content";
const SIGNED: &str = "EqoBCkYICxgCKkSignedBlock";

fn options(context_window: f64) -> GenerationContextOptions {
    GenerationContextOptions {
        context_window,
        system_prompt: "You are a coding agent.".to_owned(),
        provider_id: Some(PROVIDER.to_owned()),
        model_id: Some(MODEL.to_owned()),
        ..GenerationContextOptions::default()
    }
}

fn user(content: &str) -> AgentMessage {
    AgentMessage::User(UserMessage { content: MessageContent::Text(content.to_owned()), timestamp: 1_000.0 })
}

fn thinking(text: String, signature: &str) -> Content {
    Content::Thinking(ThinkingContent {
        thinking: text,
        thinking_signature: Some(signature.to_owned()),
        redacted: None,
    })
}

fn call(id: &str, name: &str, arguments: Value) -> Content {
    Content::ToolCall(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: arguments.as_object().cloned().unwrap(),
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })
}

fn read_call(id: &str) -> Content {
    call(id, "read_file", json!({ "path": "a.ts" }))
}

/// A reply that reported `tokens` in total.
fn reply(content: Vec<Content>, tokens: f64, timestamp: f64) -> AssistantMessage {
    let stop_reason = if content.iter().any(|part| matches!(part, Content::ToolCall(_))) {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    };
    AssistantMessage {
        content,
        api: "openai-codex-responses".to_owned(),
        provider: PROVIDER.to_owned(),
        model: MODEL.to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage { input: tokens, total_tokens: tokens, ..Usage::default() },
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp,
        duration_ms: None,
    }
}

fn said(content: Vec<Content>, timestamp: f64) -> AgentMessage {
    AgentMessage::Assistant(reply(content, 0.0, timestamp))
}

fn result(id: &str, content: Vec<Content>) -> AgentMessage {
    AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: id.to_owned(),
        tool_name: "read_file".to_owned(),
        content,
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp: 1_000.0,
    })
}

fn done(id: &str, text: &str) -> AgentMessage {
    result(id, vec![Content::text(text)])
}

fn checkpoint(summary: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::CompactionSummary(CompactionSummaryMessage {
        summary: summary.to_owned(),
        tokens_before: 124_392.0,
        timestamp,
    })
}

fn json_of(messages: &[AgentMessage]) -> String {
    aiden_json::to_string(&Value::Array(messages.iter().map(AgentMessage::to_json).collect()))
}

fn assistants(messages: &[AgentMessage]) -> Vec<&AssistantMessage> {
    messages.iter().filter_map(AgentMessage::as_assistant).collect()
}

fn thinks(message: &AssistantMessage) -> bool {
    message.content.iter().any(|part| matches!(part, Content::Thinking(_)))
}

fn calls(message: &AssistantMessage) -> impl Iterator<Item = &ToolCall> {
    message.content.iter().filter_map(|part| match part {
        Content::ToolCall(call) => Some(call),
        _ => None,
    })
}

fn argument<'a>(message: &'a AssistantMessage, key: &str) -> &'a str {
    calls(message).next().and_then(|call| call.arguments.get(key)).and_then(Value::as_str).unwrap_or_default()
}

/// The request was reduced to its budget without the "context was lost" notice, and every call
/// still has its result.
fn assert_reduced(outcome: &GenerationContextCompaction) {
    assert!(outcome.compacted && !outcome.used_context_fallback);
    assert!(outcome.estimated_tokens_after <= outcome.input_budget_tokens);
    let asked: HashSet<&str> =
        assistants(&outcome.messages).into_iter().flat_map(calls).map(|call| call.id.as_str()).collect();
    let answered: HashSet<&str> = outcome
        .messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::ToolResult(result) => Some(result.tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, answered);
}

/// `(kind is active_payload_reduced, its reduced assistant payloads)`.
fn reduced_payloads(outcome: &GenerationContextCompaction) -> Option<usize> {
    match &outcome.emergency_projection {
        GenerationEmergencyProjection::ActivePayloadReduced { reduced_assistant_payloads, .. } => {
            Some(*reduced_assistant_payloads)
        }
        _ => None,
    }
}

/// ts: ignores pre-compaction provider usage carried in a split-turn retained tail while anchoring post-compaction usage
#[test]
fn usage_reported_before_a_compaction_is_not_an_anchor_after_it() {
    let before = reply(vec![call("pre", "write_file", json!({ "path": "app.html" }))], 124_383.0, 1_000.0);
    let mut messages = vec![
        checkpoint("Split-turn checkpoint", 2_000.0),
        AgentMessage::Assistant(before),
        done("pre", "Wrote 100 chars to app.html."),
    ];
    let projected = project_next_context_usage(&messages, &options(128_000.0));
    assert_eq!((projected.usage_anchor_index, projected.provider_usage_tokens), (None, 0.0));
    assert!(!projected.should_compact);
    assert!(!compact_generation_context(&messages, &options(128_000.0)).compacted);

    messages.push(AgentMessage::Assistant(reply(vec![read_call("post")], 20_500.0, 3_000.0)));
    let projected = project_next_context_usage(&messages, &options(128_000.0));
    assert_eq!((projected.usage_anchor_index, projected.provider_usage_tokens), (Some(3), 20_500.0));
}

/// ts: hasCompactionAtOrAfterAnchor fails closed on NaN/missing timestamps and rejects checkpoints after anchor
#[test]
fn an_anchor_that_cannot_be_dated_after_the_checkpoint_is_refused() {
    let used = |timestamp| AgentMessage::Assistant(reply(vec![read_call("call")], 120_000.0, timestamp));
    for messages in [
        [checkpoint("Checkpoint", f64::NAN), used(2_000.0)],
        [checkpoint("Checkpoint", 1_000.0), used(f64::NAN)],
        [used(5_000.0), checkpoint("Checkpoint", 1_000.0)],
    ] {
        let projected = project_next_context_usage(&messages, &options(128_000.0));
        assert_eq!((projected.usage_anchor_index, projected.provider_usage_tokens), (None, 0.0));
    }
}

/// ts: post-compaction split turn strips oversized reasoning instead of wiping context with fallback notice
#[test]
fn oversized_reasoning_goes_before_the_context_does() {
    let system = "system guidance ".repeat(3_600);
    let write = reply(
        vec![
            thinking("r".repeat(290_000), PLAIN),
            Content::text("I'll write the single-file game to inkline.html."),
            call(
                "write-1",
                "write_file",
                json!({ "path": "inkline.html", "content": format!("<html>{}</html>", "g".repeat(80_000)) }),
            ),
        ],
        124_383.0,
        1_000.0,
    );
    let messages = vec![
        create_initial_system_message(&system, Vec::new()).unwrap(),
        checkpoint("Split-turn checkpoint: create inkline.html and open in browser.", 2_000.0),
        AgentMessage::Assistant(write),
        done("write-1", "Wrote 80013 chars to inkline.html."),
    ];
    let outcome = compact_generation_context(
        &messages,
        &GenerationContextOptions { system_prompt: system, ..options(128_000.0) },
    );
    assert_reduced(&outcome);
    assert!(reduced_payloads(&outcome).is_some());
    assert!(outcome.messages.iter().any(|message| message.role() == "compactionSummary"));
    let kept = assistants(&outcome.messages)[0];
    assert!(!thinks(kept) && calls(kept).any(|call| call.name == "write_file"));
}

/// ts: post-compaction split turn without a user message still compacts tool results and batches
#[test]
fn a_turn_that_starts_at_a_checkpoint_still_shrinks_its_tool_results() {
    let mut messages = vec![checkpoint("Split-turn checkpoint", 1.0)];
    for index in 0..8 {
        let id = format!("split-read-{index}");
        messages.push(said(vec![read_call(&id)], 1_000.0));
        messages.push(done(&id, &format!("{id}\n{}", "x".repeat(20_000))));
    }
    let outcome = compact_generation_context(&messages, &options(24_000.0));
    assert_reduced(&outcome);
    assert!(outcome.compacted_tool_results > 0);
    assert_eq!(outcome.messages[0].role(), "compactionSummary");
}

/// ts: compacts oversized completed tool-call arguments before falling back to the context notice
/// rust-only: compacts oversized completed tool-call arguments before falling back to the context
/// notice, and before deleting batches or wiping tool results
#[test]
fn completed_tool_arguments_shrink_before_any_batch_or_result_goes() {
    let messages = vec![
        user("Build app.html and verify it in the browser."),
        said(
            vec![call(
                "write",
                "write_file",
                json!({ "path": "app.html", "content": format!("<html>{}</html>", "g".repeat(80_000)) }),
            )],
            10.0,
        ),
        done("write", "Wrote 80013 chars to app.html."),
        said(vec![call("open", "browser_open", json!({ "path": "app.html" }))], 20.0),
        done("open", "DOM OK"),
    ];
    let outcome = compact_generation_context(&messages, &options(16_000.0));
    assert_reduced(&outcome);
    assert_eq!((outcome.removed_current_turn_messages, outcome.compacted_tool_results), (0, 0));
    assert_eq!((outcome.reduced_assistant_payloads, reduced_payloads(&outcome)), (1, Some(1)));
    assert_eq!(outcome.messages.len(), 5);
    let write = assistants(&outcome.messages)[0];
    assert_eq!(argument(write, "path"), "app.html");
    let content = argument(write, "content");
    assert!(content.contains("characters compacted") && content.len() <= 2_100, "{}", content.len());
    assert_eq!((&outcome.messages[2], &outcome.messages[4]), (&messages[2], &messages[4]), "results stay whole");
}

/// ts: strips plain-text and prior-turn thinking before touching cryptographically signed current-turn thinking
#[test]
fn signed_reasoning_of_the_current_turn_outlives_the_rest() {
    let signed = "Keep this signed block";
    let messages = [
        user("First turn"),
        said(vec![thinking("p".repeat(16_000), SIGNED), Content::text("Prior answer.")], 10.0),
        user("Current turn"),
        said(vec![thinking("q".repeat(16_000), PLAIN), read_call("curr-1")], 20.0),
        done("curr-1", "ok"),
        said(vec![thinking(signed.to_owned(), SIGNED), read_call("curr-2")], 30.0),
        done("curr-2", "ok"),
    ];
    let outcome = compact_generation_context(&messages, &options(8_000.0));
    assert_reduced(&outcome);
    let kept = assistants(&outcome.messages);
    let last = kept.last().unwrap();
    assert!(calls(last).any(|call| call.id == "curr-2") && thinks(last));
}

/// ts: never strips cryptographically signed thinking from current-turn tool-call messages, but strips it on non-toolCall messages
#[test]
fn a_current_tool_call_never_loses_its_signed_reasoning() {
    let huge = || thinking("s".repeat(80_000), SIGNED);
    let messages = [user("Inspect"), said(vec![huge(), read_call("signed")], 20.0), done("signed", "ok")];
    let outcome = compact_generation_context(&messages, &options(16_000.0));
    assert!(outcome.compacted && outcome.used_context_fallback);
    assert!(assistants(&outcome.messages).iter().all(|reply| calls(reply).next().is_none() || thinks(reply)));

    let answer = [user("Summarize"), said(vec![huge(), Content::text("Final answer preserved.")], 30.0)];
    let outcome = compact_generation_context(&answer, &options(16_000.0));
    assert_reduced(&outcome);
    assert_eq!((outcome.reduced_assistant_payloads, reduced_payloads(&outcome)), (1, Some(1)));
    assert_eq!(assistants(&outcome.messages)[0].content, [Content::text("Final answer preserved.")]);
}

/// ts: preserves usageAnchor identity and providerPrefixRatio when rewriting the anchor message
#[test]
fn rewriting_the_anchor_keeps_the_provider_scale() {
    let anchored = |content, tokens| AgentMessage::Assistant(reply(content, tokens, 100.0));
    // About 55k estimated tokens billed as 110,001: dropping a 13-character thought saves almost
    // nothing, so the context stays over budget instead of seeming to halve.
    let small = vec![
        user(&"d".repeat(220_000)),
        anchored(vec![thinking("small thought".to_owned(), PLAIN), read_call("anchor")], 110_001.0),
        done("anchor", "ok"),
    ];
    let outcome = compact_generation_context(&small, &options(128_000.0));
    assert!(outcome.compacted && outcome.used_context_fallback);
    assert!(outcome.estimated_tokens_before >= 110_000.0);
    assert!(outcome.estimated_tokens_after <= outcome.input_budget_tokens);

    // Shrinking a large argument does bring it under budget, still at the provider's scale.
    let large = vec![
        user(&"u".repeat(120_000)),
        anchored(
            vec![call("anchor", "write_file", json!({ "path": "out.html", "content": "x".repeat(120_000) }))],
            120_000.0,
        ),
        done("anchor", "Wrote 120000 chars."),
    ];
    let outcome = compact_generation_context(&large, &options(128_000.0));
    assert_reduced(&outcome);
    assert_eq!(outcome.reduced_assistant_payloads, 1);
    assert!(outcome.estimated_tokens_after > 50_000.0, "{}", outcome.estimated_tokens_after);
}

/// ts: compacts non-string large arrays, many small keys, depth > 8 subtrees, and cyclic args while guarding raw string args
/// rust-only: compacts non-string large arrays, many small keys and depth > 8 subtrees
#[test]
fn every_shape_of_large_argument_shrinks_and_keeps_its_path() {
    let lines: Vec<Value> = (0..5_000).map(|index| format!("line_{index}_hello_world").into()).collect();
    let offsets: Vec<Value> = (0..10_000).map(|index| Value::from(i64::from(index))).collect();
    let mut keys = Object::new();
    keys.insert("path", "config.json".into());
    for index in 0..4_000 {
        keys.insert(format!("key_{index}"), Value::from(i64::from(index)));
    }
    let deep = (0..9).fold(json!({ "payload": "z".repeat(80_000) }), |inner, _| json!({ "child": inner }));
    for (path, arguments, notes) in [
        (
            "src/data.ts",
            json!({ "path": "src/data.ts", "lines": Value::Array(lines), "offsets": Value::Array(offsets) }),
            &["array of 5,000 items", "array of 10,000 items"][..],
        ),
        ("config.json", Value::Object(keys), &["additional argument keys compacted"]),
        ("deep.json", json!({ "path": "deep.json", "nested": deep }), &["compacted"]),
    ] {
        let messages =
            [user("Apply it."), said(vec![call("edit", "batch_edit", arguments)], 10.0), done("edit", "Applied.")];
        let outcome = compact_generation_context(&messages, &options(16_000.0));
        assert_reduced(&outcome);
        assert_eq!((outcome.compacted_tool_results, outcome.reduced_assistant_payloads), (0, 1), "{path}");
        assert_eq!(argument(assistants(&outcome.messages)[0], "path"), path);
        let json = json_of(&outcome.messages);
        assert!(notes.iter().all(|note| json.contains(note)), "{path}");
    }
}

/// ts: does not inflate short thinking-only assistant messages with synthetic omission text, but still strips large signatures
#[test]
fn short_reasoning_stays_and_a_large_signature_goes() {
    let short = said(vec![thinking("ok".to_owned(), PLAIN)], 10.0);
    let large = said(vec![thinking("r".repeat(40_000), PLAIN), read_call("big")], 20.0);
    let messages = [user("Inspect"), short.clone(), large.clone(), done("big", "done")];
    let outcome = compact_generation_context(&messages, &options(8_000.0));
    assert_reduced(&outcome);
    assert_eq!(outcome.reduced_assistant_payloads, 1);
    assert_eq!(outcome.messages[1], short);

    let signature = said(vec![thinking(String::new(), &"E".repeat(1_024)), Content::text("Prior done.")], 5.0);
    let messages = [user("First"), signature, checkpoint("Checkpoint", 10.0), large, done("big", "done")];
    let outcome = compact_generation_context(&messages, &options(8_000.0));
    assert_reduced(&outcome);
    assert_eq!(outcome.reduced_assistant_payloads, 2);
    assert_eq!(assistants(&outcome.messages)[0].content, [Content::text("Prior done.")]);
}

/// ts: anchors activeTurnBoundaryIndex on the latest summary so batch removal never splices across compactionSummary
#[test]
fn removed_batches_never_reach_back_past_the_checkpoint() {
    let batch = |id: &str, letter: &str| said(vec![Content::text(letter.repeat(20_000)), read_call(id)], 30.0);
    let messages = [
        user("Earlier user"),
        said(vec![thinking("p".repeat(16_000), SIGNED), Content::text("Before checkpoint.")], 10.0),
        checkpoint("Keep checkpoint intact.", 20.0),
        batch("after-1", "b"),
        done("after-1", "r1"),
        batch("after-2", "c"),
        done("after-2", "r2"),
        said(vec![read_call("after-3")], 50.0),
        done("after-3", "r3"),
    ];
    let outcome = compact_generation_context(&messages, &options(12_000.0));
    assert_reduced(&outcome);
    assert!(outcome.removed_current_turn_messages > 0);
    assert!(outcome.messages.iter().any(|message| message.role() == "compactionSummary"));
    let kept = assistants(&outcome.messages);
    assert_eq!(kept[0].content, [Content::text("Before checkpoint.")], "its reasoning went, its text stayed");
    let ids: Vec<&str> = kept.into_iter().flat_map(calls).map(|call| call.id.as_str()).collect();
    assert!(!ids.contains(&"after-1") && ids.contains(&"after-3"), "{ids:?}");
}

/// ts: compactGenerationContext respects dynamic mediaLimits across user attachments and Design Mode canvas images
#[test]
fn media_limits_that_tighten_mid_turn_apply_to_attachments_and_tool_images() {
    let image = |data: &str| Content::Image(ImageContent { data: data.to_owned(), mime_type: "image/png".to_owned() });
    let mockup = |data: &str| {
        AgentMessage::User(UserMessage {
            content: MessageContent::Blocks(vec![Content::text("Mockup"), image(data)]),
            timestamp: 1.0,
        })
    };
    let canvas = |id: &str| result(id, vec![Content::text("frame"), image(id)]);
    let messages = [
        mockup("user-1"),
        said(vec![call("canvas-1", "canvas_read", json!({}))], 1.0),
        canvas("canvas-1"),
        mockup("user-2"),
        said(vec![call("canvas-2", "canvas_read", json!({}))], 2.0),
        canvas("canvas-2"),
    ];
    let max_images = Arc::new(AtomicUsize::new(4));
    let current = max_images.clone();
    let options = GenerationContextOptions {
        media_limits: Some(Arc::new(move || {
            let max_images = current.load(Ordering::SeqCst);
            ScreenshotTrimLimits { max_images, keep_images: max_images * 3 / 4, ..ScreenshotTrimLimits::default() }
        })),
        ..options(128_000.0)
    };
    let sent = || {
        let json = json_of(&compact_generation_context(&messages, &options).messages);
        let images =
            ["user-1", "canvas-1", "user-2", "canvas-2"].map(|data| json.contains(&format!("\"data\":\"{data}\"")));
        (images, json.contains(OLDER_USER_IMAGE_NOTE), json.contains(OLDER_TOOL_IMAGE_NOTE))
    };
    assert_eq!(sent(), ([true; 4], false, false));
    max_images.store(3, Ordering::SeqCst);
    assert_eq!(sent(), ([false, false, true, true], true, true));
}
