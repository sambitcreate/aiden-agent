//! rust-only: the bounded-tail cases of `main/services/pi-compaction-core.test.ts` as of main
//! `4c0fc0606d` (#1242).
//!
//! port-of: main/services/pi-compaction-core.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentMessage, BranchSummaryMessage, CustomMessage};
use aiden_agent_runtime::session::SessionPort as _;
use aiden_agent_runtime::{CompactionPort as _, MemorySession};
use aiden_agent_testkit::{FauxModel, llm_text, memory_session};
use aiden_compaction::engine::{FileOps, Preparation};
use aiden_compaction::vcc::{LocalCompiler, local_compiler};
use aiden_compaction::{
    CompactionSettings, DEFAULT_COMPACTION_SETTINGS, ProjectedPressure, bound_preparation_retained_tail,
    compact_messages_for_llm_summary,
};
use aiden_generation_core::compaction::CompactionEngine;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{
    AssistantMessage, Content, MessageContent, Model, StopReason, SystemMessage, ThinkingContent, faux::faux_text,
};

use crate::support::{
    append, assistant, call, checkpoints, coordinator, failed, image, model, result, said, summary, user,
};

const SETTINGS: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 16_384.0, keep_recent_tokens: 20_000.0 };

fn wide_model() -> Model {
    model(128_000.0, 16_384.0)
}

fn thinking(chars: usize) -> Content {
    Content::Thinking(ThinkingContent {
        thinking: format!("THINKING_CANARY_{}", "t".repeat(chars)),
        thinking_signature: Some("reasoning_content".to_owned()),
        redacted: None,
    })
}

/// A tool step: reasoning of `reasoning` characters, then one call per id.
fn step(ids: &[&str], reasoning: usize, timestamp: f64) -> AgentMessage {
    let calls = ids.iter().map(|id| call(id, "read_file", json!({ "path": format!("{id}.txt") })));
    let content = [thinking(reasoning)].into_iter().chain(calls).collect();
    AgentMessage::Assistant(assistant(&wide_model(), content, StopReason::ToolUse, (950.0, 20.0), timestamp))
}

fn read(id: &str, text: &str, timestamp: f64) -> AgentMessage {
    result(id, "read_file", vec![Content::text(text)], timestamp)
}

/// A step that thought for long and wrote a large file.
fn huge_write(id: &str, path: &str, reasoning: usize, content: usize, usage: (f64, f64)) -> AssistantMessage {
    assistant(
        &wide_model(),
        vec![
            thinking(reasoning),
            faux_text("I'll write the file."),
            call(id, "write_file", json!({ "path": path, "content": format!("HEAD_{}_TAIL", "x".repeat(content)) })),
        ],
        StopReason::ToolUse,
        usage,
        20.0,
    )
}

fn wrote(id: &str, timestamp: f64) -> AgentMessage {
    result(id, "write_file", vec![Content::text("Wrote the file.")], timestamp)
}

fn split(turn_prefix: Vec<AgentMessage>, tail: Vec<AgentMessage>) -> Preparation {
    Preparation {
        messages_to_summarize: Vec::new(),
        is_split_turn: !turn_prefix.is_empty(),
        turn_prefix_messages: turn_prefix,
        retained_tail: tail,
        tokens_before: 115_000.0,
        previous_summary: None,
        file_ops: FileOps::default(),
        settings: SETTINGS,
    }
}

/// The bounded preparation, or the given one when its tail fits.
fn bound(preparation: Preparation) -> Preparation {
    bound_preparation_retained_tail(&preparation, &wide_model()).unwrap_or(preparation)
}

/// ts: boundPreparationRetainedTail advances past an oversized step to keep a fitting suffix in a split turn
#[test]
fn an_oversized_step_moves_and_the_fitting_suffix_stays() {
    let huge = AgentMessage::Assistant(huge_write("c1", "big.html", 240_000, 40_000, (950.0, 20.0)));
    let recent = vec![step(&["c2"], 0, 30.0), read("c2", "Opened big.html.", 31.0)];
    let tail = [vec![huge, wrote("c1", 21.0)], recent.clone()].concat();
    let bounded = bound(split(vec![user("Build and open big.html", 10.0)], tail));
    assert!(bounded.is_split_turn);
    assert!(bounded.retained_tail == recent);
    assert_eq!(bounded.turn_prefix_messages.len(), 3);
    assert!(bounded.file_ops.written.contains("big.html"));
}

/// ts: boundPreparationRetainedTail never orphans toolResult across intervening system, custom, branchSummary, or user messages
#[test]
fn a_cut_never_keeps_a_tool_result_without_its_call() {
    let huge = AgentMessage::Assistant(huge_write("call", "app.ts", 260_000, 40_000, (950.0, 20.0)));
    let done = said(&wide_model(), "All set.", 30.0);
    let between = [
        AgentMessage::System(SystemMessage {
            content: MessageContent::Text("runtime note".to_owned()),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: 22.0,
        }),
        AgentMessage::Custom(CustomMessage {
            custom_type: "hook-note".to_owned(),
            content: MessageContent::Text("hook note".to_owned()),
            display: true,
            details: None,
            timestamp: 22.0,
        }),
        AgentMessage::BranchSummary(BranchSummaryMessage {
            summary: "branch note".to_owned(),
            from_id: "entry-1".to_owned(),
            timestamp: 22.0,
        }),
    ];
    for middle in between {
        let role = middle.role();
        let tail = vec![huge.clone(), middle, wrote("call", 25.0), done.clone()];
        let bounded = bound(split(vec![user("Update app.ts", 10.0)], tail));
        assert!(bounded.retained_tail == [done.clone()], "a {role} message between the call and its result");
    }

    // A person's message between them is not a clean cut either: the next turn is.
    let steering = user("interleaved steering note", 22.0);
    let next = user("Now run tests.", 35.0);
    let step = vec![huge, steering, wrote("call", 25.0)];
    let bounded = bound(split(Vec::new(), [step.clone(), vec![done, next.clone()]].concat()));
    assert!(bounded.retained_tail == [next]);
    assert!(!bounded.is_split_turn);
    // Still unanswered, it keeps the whole step.
    assert!(bound(split(Vec::new(), step.clone())).retained_tail == step);
}

/// ts: boundPreparationRetainedTail never summarizes away input the model has not answered
#[test]
fn input_the_model_has_not_answered_is_never_summarized_away() {
    let model = wide_model();
    let kept = |tail: &[AgentMessage]| bound(split(Vec::new(), tail.to_vec())).retained_tail;
    let kept_in_turn =
        |tail: &[AgentMessage]| bound(split(vec![user("Compare the files", 3.0)], tail.to_vec())).retained_tail;
    let pasted = user(&format!("Review this document: {}", "d".repeat(180_000)), 20.0);
    let answered = said(&model, &"a".repeat(180_000), 10.0);

    let prompt = [pasted.clone()];
    assert!(kept(&prompt) == prompt, "a prompt sent just now");
    assert!(kept(&[answered, pasted.clone()]) == prompt, "only the answered reply before it moves");
    for stop in [StopReason::Error, StopReason::Aborted, StopReason::Length] {
        let cut_off = AgentMessage::Assistant(assistant(&model, vec![faux_text("Part")], stop, (950.0, 20.0), 21.0));
        let tail = [pasted.clone(), cut_off];
        assert!(kept(&tail) == tail, "a prompt whose reply ended with {stop:?}");
    }

    let reads = vec![
        step(&["left", "right"], 0, 30.0),
        read("left", &"l".repeat(100_000), 31.0),
        read("right", &"r".repeat(100_000), 32.0),
    ];
    assert!(kept_in_turn(&reads) == reads, "tool results the model has not read");
    let old = vec![step(&["old"], 180_000, 25.0), read("old", "Done.", 26.0)];
    assert!(kept_in_turn(&[old, reads.clone()].concat()) == reads, "earlier steps still move");
    let capture = [step(&["shot"], 180_000, 40.0), result("shot", "screenshot", vec![image("iVBORw0KGgo=")], 41.0)];
    assert!(kept_in_turn(&capture) == capture, "an unread image, which a summary cannot quote");
    let open = [step(&["pending"], 180_000, 50.0)];
    assert!(kept_in_turn(&open) == open, "a tool call whose result is still to come");
    // A short unread result is quoted in full, so an oversized step still moves.
    assert!(kept_in_turn(&[step(&["w"], 180_000, 60.0), read("w", "Wrote.", 61.0)]).is_empty());
}

/// ts: boundPreparationRetainedTail keeps the recent steps that fit when one long turn is oversized
#[test]
fn the_recent_steps_of_one_long_turn_stay() {
    let question = user(&"q".repeat(100_000), 10.0);
    let recent = vec![
        step(&["read"], 0, 20.0),
        read("read", &"r".repeat(40_000), 21.0),
        said(&wide_model(), &"a".repeat(40_000), 30.0),
    ];
    let older = user("Older question", 1.0);
    let bounded = bound(Preparation {
        messages_to_summarize: vec![older.clone()],
        ..split(Vec::new(), [vec![question.clone()], recent.clone()].concat())
    });
    assert!(bounded.retained_tail == recent);
    assert!(bounded.messages_to_summarize == [older]);
    assert!(bounded.turn_prefix_messages == [question]);
    assert!(bounded.is_split_turn);
}

/// ts: boundPreparationRetainedTail treats branchSummary as a turn start
#[test]
fn a_branch_summary_starts_a_turn() {
    let model = wide_model();
    let prompt = user(&format!("Huge initial prompt {}", "u".repeat(120_000)), 10.0);
    let huge = said(&model, &format!("Huge reply {}", "a".repeat(200_000)), 20.0);
    let branch = AgentMessage::BranchSummary(BranchSummaryMessage {
        summary: "Switched branch to fix-compaction.".to_owned(),
        from_id: "branch-entry-1".to_owned(),
        timestamp: 30.0,
    });
    let recent = said(&model, "Continuing on branch.", 40.0);
    let prefix = || vec![user("Earlier prefix", 5.0)];

    let clean = bound(split(prefix(), vec![prompt.clone(), huge.clone(), branch.clone(), recent.clone()]));
    assert!(!clean.is_split_turn);
    assert!(clean.retained_tail == [branch.clone(), recent.clone()]);
    assert!(clean.turn_prefix_messages.is_empty());
    assert_eq!(clean.messages_to_summarize.len(), 3);

    let inside = bound(split(prefix(), vec![prompt, branch.clone(), huge.clone(), recent.clone()]));
    assert!(inside.is_split_turn);
    assert!(inside.retained_tail == [recent]);
    assert!(inside.turn_prefix_messages == [branch, huge]);
    assert_eq!(inside.messages_to_summarize.len(), 2);
}

/// The first tool call's arguments in the summary's copy.
fn bounded_arguments(name: &str, arguments: Value) -> Object {
    let message =
        assistant(&wide_model(), vec![call("call", name, arguments)], StopReason::ToolUse, (950.0, 20.0), 10.0);
    let compacted = compact_messages_for_llm_summary(&[AgentMessage::Assistant(message)]);
    let Some(Content::ToolCall(call)) = compacted[0].as_assistant().and_then(|reply| reply.content.first()) else {
        panic!("the call stays")
    };
    call.arguments.clone()
}

/// ts: compactMessagesForLlmSummary bounds huge arrays, wide objects, deep nesting, cycles, BigInt, and non-object args without throwing
/// rust-only: compactMessagesForLlmSummary bounds huge arrays, wide objects and deep nesting, and
/// drops reasoning. The case's cycles, BigInt and non-object arguments cannot exist in Rust's
/// JSON arguments.
#[test]
fn a_summary_request_bounds_tool_arguments_and_drops_reasoning() {
    let json = |object: &Object| aiden_json::to_string(&Value::Object(object.clone()));
    let items: Vec<Value> = (0..5_000).map(|index| format!("item-{index}").into()).collect();
    let array = bounded_arguments("batch_write", json!({ "items": Value::Array(items), "path": "src/app.ts" }));
    assert_eq!(array.get("path").and_then(Value::as_str), Some("src/app.ts"));
    assert!(json(&array).len() < 5_000 && json(&array).contains("more items omitted"));

    let mut wide = Object::new();
    for index in 0..5_000 {
        wide.insert(format!("k{index}"), format!("v{index}").into());
    }
    wide.insert("path", "src/wide.ts".into());
    let wide = bounded_arguments("patch", Value::Object(wide));
    assert_eq!(wide.get("path").and_then(Value::as_str), Some("src/wide.ts"));
    assert!(json(&wide).len() < 5_500 && json(&wide).contains("more keys omitted"));

    let leaf = json!({ "leaf": format!("DEEP_CANARY_{}", "d".repeat(50_000)) });
    let deep = json(&bounded_arguments("inspect", (0..9).fold(leaf, |inner, _| json!({ "nested": inner }))));
    assert!(!deep.contains("DEEP_CANARY") && deep.contains("[nested content omitted]") && deep.len() < 500);

    let reasoning = [step(&[], 20, 60.0)];
    let compacted = compact_messages_for_llm_summary(&reasoning);
    assert!(compacted[0].as_assistant().is_some_and(|reply| reply.content.is_empty()));
    assert!(reasoning[0].as_assistant().is_some_and(|reply| reply.content.len() == 1), "the original is untouched");
}

fn runtime(model: &Model, label: &str) -> (Arc<MemorySession>, FauxModel) {
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![summary(label)]);
    (memory_session("bounded-tail"), faux)
}

/// All the text the only summary request carried.
fn summary_request(faux: &FauxModel) -> String {
    let requests = faux.completions();
    assert_eq!(requests.len(), 1);
    requests[0].messages.iter().map(llm_text).collect()
}

/// ts: an oversized single-step tail with long thinking and a large file write is summarized instead of pinned in retainedTail
#[tokio::test(start_paused = true)]
async fn an_oversized_step_is_summarized_instead_of_kept() {
    let model = model(128_000.0, 32_768.0);
    let (session, faux) = runtime(&model, "Wrote inkline.html; next open it.");
    let huge = huge_write("call-write", "inkline.html", 289_000, 77_500, (14_919.0, 109_464.0));
    let listing = assistant(
        &model,
        vec![call("call-list", "list_dir", json!({ "path": "." }))],
        StopReason::ToolUse,
        (12_665.0, 84.0),
        12.0,
    );
    append(
        &session,
        [
            user("make a side scroller in a single html file then open it", 10.0),
            AgentMessage::Assistant(listing),
            result("call-list", "list_dir", vec![Content::text("[empty directory]")], 15.0),
            AgentMessage::Assistant(huge.clone()),
            wrote("call-write", 35.0),
        ],
    )
    .await;

    let check = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS).check(&huge, &[]).await.unwrap();
    assert!(check.compacted && !check.should_retry, "{:?}", check.error_message);
    let request = summary_request(&faux);
    assert!(!request.contains("THINKING_CANARY"));
    for part in ["inkline.html", "HEAD_", "characters omitted"] {
        assert!(request.contains(part), "{part}");
    }
    assert!(request.len() < 15_000, "{}", request.len());

    let (text, kept) = checkpoints(&session).await.pop().unwrap();
    assert!(kept.is_empty());
    assert!(text.contains("<modified-files>\ninkline.html\n</modified-files>"), "{text}");
    let journal = session.entries().await.unwrap();
    assert!(format!("{journal:?}").contains("THINKING_CANARY"), "the journal keeps the reasoning");
}

/// ts: compaction keeps a large new prompt word for word, before the request and on an overflow retry
#[tokio::test(start_paused = true)]
async fn a_large_new_prompt_survives_compaction_word_for_word() {
    let model = wide_model();
    let prompt = user(&format!("Review this document: {}", "d".repeat(180_000)), 30.0);
    let older = assistant(&model, vec![faux_text("Working state.")], StopReason::Stop, (90_000.0, 20.0), 20.0);
    let history = [user("Older question", 10.0), AgentMessage::Assistant(older), prompt.clone()];

    let (session, faux) = runtime(&model, "Older question answered.");
    append(&session, history.clone()).await;
    let pressure =
        ProjectedPressure { context_tokens: 135_000.0, compressible_history_messages: 2, should_compact: true };
    let before = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS)
        .check_context_pressure_projected(Some(pressure))
        .await
        .unwrap();
    assert!(before.compacted, "{:?}", before.error_message);
    assert!(before.messages.unwrap().last() == Some(&prompt));

    let (session, faux) = runtime(&model, "Older question answered.");
    let overflow = failed(&model, "maximum context length exceeded", 40.0);
    append(&session, history.into_iter().chain([AgentMessage::Assistant(overflow.clone())])).await;
    let retry = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS).check(&overflow, &[]).await.unwrap();
    assert!(retry.compacted && retry.should_retry, "{:?}", retry.error_message);
    assert!(retry.messages.unwrap().last() == Some(&prompt));
}

/// ts: proactive checkContextPressure compacts an oversized retainedTail when a newer turn follows, but skips single-turn oversized tails
#[tokio::test(start_paused = true)]
async fn pressure_compacts_an_older_oversized_step_but_not_the_turn_in_progress() {
    let model = wide_model();
    let pressure = |history| ProjectedPressure {
        context_tokens: 120_000.0,
        compressible_history_messages: history,
        should_compact: true,
    };
    let (session, faux) = runtime(&model, "Compacted oversized prior turn.");
    let newer = user("Now open game.html.", 30.0);
    let huge = huge_write("call-big", "game.html", 260_000, 60_000, (10_000.0, 90_000.0));
    append(&session, [AgentMessage::Assistant(huge), wrote("call-big", 25.0), newer.clone()]).await;
    let check = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS)
        .check_context_pressure_projected(Some(pressure(3)))
        .await
        .unwrap();
    assert!(check.compacted, "{:?}", check.error_message);
    assert_eq!(faux.completions().len(), 1);
    assert!(checkpoints(&session).await.pop().unwrap().1 == [newer]);

    let (session, faux) = runtime(&model, "unused");
    append(
        &session,
        [
            user("Read the oversized payload.", 10.0),
            step(&["call-read"], 0, 20.0),
            read("call-read", &"x".repeat(400_000), 25.0),
        ],
    )
    .await;
    let check = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS)
        .check_context_pressure_projected(Some(pressure(1)))
        .await
        .unwrap();
    assert!(!check.compacted);
    assert_eq!(faux.completions().len(), 0, "nothing is asked for a turn still in progress");
}

/// ts: engine vcc compacts cleanly when boundPreparationRetainedTail trims an oversized retainedTail
#[tokio::test(start_paused = true)]
async fn the_local_engine_compacts_a_trimmed_tail() {
    let model = wide_model();
    let (session, faux) = runtime(&model, "unused");
    let follow_up = user("Verify page.html.", 30.0);
    let huge = huge_write("call-vcc", "page.html", 260_000, 60_000, (12_000.0, 95_000.0));
    append(
        &session,
        [user("Build page.html", 10.0), AgentMessage::Assistant(huge), wrote("call-vcc", 25.0), follow_up.clone()],
    )
    .await;
    let check = coordinator(&session, &faux, &model, DEFAULT_COMPACTION_SETTINGS)
        .with_local_compiler(local_compiler(str::to_owned))
        .with_engine(CompactionEngine::Vcc)
        .compact_now(None)
        .await
        .unwrap();
    assert!(check.compacted, "{:?}", check.error_message);
    assert_eq!(faux.completions().len(), 0);
    assert!(checkpoints(&session).await.pop().unwrap().1 == [follow_up]);
}

/// ts: CompactionSummaryBudgetError recovery feeds unclipped payloads to VCC so base64 and data URIs are scrubbed
#[tokio::test(start_paused = true)]
async fn budget_recovery_gives_the_local_compiler_whole_payloads_to_scrub() {
    let model = model(1_200.0, 150.0);
    let (session, faux) = runtime(&model, "Recovered with scrubbed payloads.");
    let raw = format!("RAWB64CANARY{}RAWB64END", "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2w".repeat(80));
    let uri = format!("data:image/png;base64,{}DATAURIEND", "iVBORw0KGgoAAAANSUhEUgAA".repeat(160));
    let inspecting = assistant(
        &model,
        vec![
            faux_text(&format!("Inspecting payloads {}", "b".repeat(2_000))),
            call(
                "blob",
                "write_file",
                json!({ "path": "artifact.bin", "rawPayload": raw.as_str(), "previewUri": uri.as_str() }),
            ),
        ],
        StopReason::ToolUse,
        (600.0, 100.0),
        20.0,
    );
    let last = assistant(&model, vec![faux_text("Ready.")], StopReason::Stop, (1_100.0, 20.0), 40.0);
    append(
        &session,
        [
            user(&format!("Investigate uploaded artifacts {}", "a".repeat(2_000)), 10.0),
            AgentMessage::Assistant(inspecting),
            result(
                "blob",
                "write_file",
                vec![Content::text(format!("Saved artifact.bin {}", "c".repeat(1_500)))],
                25.0,
            ),
            user("Continue with next step.", 30.0),
            AgentMessage::Assistant(last.clone()),
        ],
    )
    .await;
    let compiled: Arc<Mutex<Vec<String>>> = Arc::default();
    let (seen, compile) = (compiled.clone(), local_compiler(str::to_owned));
    let compiler: LocalCompiler = Arc::new(move |input, signal| {
        seen.lock().unwrap().push(format!("{:?}", input.preparation.messages_to_summarize));
        compile(input, signal)
    });
    let settings = CompactionSettings { enabled: true, reserve_tokens: 150.0, keep_recent_tokens: 80.0 };
    let check =
        coordinator(&session, &faux, &model, settings).with_local_compiler(compiler).check(&last, &[]).await.unwrap();
    assert!(check.compacted, "{:?}", check.error_message);
    assert!(compiled.lock().unwrap().iter().any(|input| input.contains(&raw) && input.contains(&uri)));
    let request = summary_request(&faux);
    for canary in ["RAWB64CANARY", "RAWB64END", "iVBORw0KGgo", "DATAURIEND"] {
        assert!(!request.contains(canary), "{canary}");
    }
}
