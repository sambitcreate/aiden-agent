//! Byte goldens generated from the TS modules (`rust/tools/ts-fixtures/generation-core/`):
//! every timeline projection publish, parse, bound and descriptor, and every settlement
//! decision, compared as `JSON.stringify` bytes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "golden checks fail loudly")]

use std::sync::{Arc, Mutex};

use aiden_generation_core::compaction::CompactionEngine;
use aiden_generation_core::recaps::NoRecaps;
use aiden_generation_core::timeline::{
    CompactionMetrics, ContentAnchors, GenerationTimelineFolds, GenerationTimelineProjector, ReasoningSpan,
    bound_generation_timeline_steps, parse_generation_timeline_value, safe_tool_descriptor, safe_tool_issue_details,
    safe_tool_issue_value,
};
use aiden_json::{JsString, Object, Value};

fn fixture(name: &str) -> Value {
    let text = aiden_testkit::repo_file(&format!("rust/parity/fixtures/generation-core/{name}"));
    aiden_json::parse(&text).expect("fixture parses")
}

fn arr(value: &Value) -> &Vec<Value> {
    value.as_array().expect("array")
}

fn s(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn f(value: &Value) -> f64 {
    value.as_f64().expect("number")
}

fn stopped(options: Option<&Value>) -> bool {
    options.and_then(|options| options.get("stoppedByUser")) == Some(&Value::Bool(true))
}

fn arg(args: &[Value], index: usize) -> Option<&Value> {
    args.get(index).filter(|value| !value.is_null())
}

fn status(value: &Value) -> &'static str {
    match s(value) {
        "completed" => "completed",
        "failed" => "failed",
        "blocked" => "blocked",
        "cancelled" => "cancelled",
        other => panic!("unexpected status {other}"),
    }
}

fn run_projection(scenario: &Value) -> (Vec<String>, Vec<String>) {
    let clock = scenario.get("clock").unwrap();
    let mut now = f(clock.get("start").unwrap());
    let step = f(clock.get("step").unwrap());
    let published = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&published);
    let mut projector = GenerationTimelineProjector::new(
        s(scenario.get("generationId").unwrap()),
        Box::new(move |timeline| sink.lock().unwrap().push(aiden_json::to_string(timeline))),
        Box::new(move || {
            now += step;
            now
        }),
    );
    if let Some(labels) = scenario.get("labels").and_then(Value::as_object) {
        let labels: Object = labels.clone();
        projector.set_tool_labels(Box::new(move |name| labels.get(name).and_then(Value::as_str).map(str::to_owned)));
    }
    let mut results = Vec::new();
    for op in arr(scenario.get("ops").unwrap()) {
        let op = arr(op);
        let args = &op[1..];
        match s(&op[0]) {
            "toolStarted" => projector.tool_started(s(&args[0]), s(&args[1]), args.get(2)),
            "toolRunning" => projector.tool_running(s(&args[0])),
            "toolAwaitingApproval" => projector.tool_awaiting_approval(s(&args[0])),
            "toolDetail" => projector.tool_detail(s(&args[0]), s(&args[1])),
            "toolFinished" => {
                projector.tool_finished(s(&args[0]), status(&args[1]), arg(args, 2), stopped(arg(args, 3)))
            }
            "thinkingStarted" => projector.thinking_started(),
            "thinkingEnded" => projector.thinking_ended(),
            "beginAssistantMessage" => results.push(projector.begin_assistant_message().to_string()),
            "stepCount" => results.push(projector.step_count().to_string()),
            "reasoningDelta" => projector.reasoning_delta(f(&args[0]), f(&args[1])),
            "reconcileReasoningSegments" => {
                let spans: Vec<ReasoningSpan> = arr(&args[1])
                    .iter()
                    .map(|span| ReasoningSpan {
                        start: f(span.get("start").unwrap()),
                        end: f(span.get("end").unwrap()),
                    })
                    .collect();
                projector.reconcile_reasoning_segments(f(&args[0]) as usize, &spans, f(&args[2]));
            }
            "rewindReasoningOffset" => projector.rewind_reasoning_offset(f(&args[0])),
            "compactionStarted" => {
                let id = projector.compaction_started();
                results.push(aiden_json::to_string(&Value::from(id)));
            }
            "compactionFinished" => {
                let metrics = arg(args, 2).map(|metrics| CompactionMetrics {
                    engine: metrics.get("engine").and_then(Value::as_str).and_then(CompactionEngine::parse),
                    duration_ms: metrics.get("durationMs").and_then(Value::as_f64),
                    tokens_before: metrics.get("tokensBefore").and_then(Value::as_f64).unwrap_or(f64::NAN),
                    estimated_tokens_after: metrics
                        .get("estimatedTokensAfter")
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::NAN),
                });
                projector.compaction_finished(s(&args[0]), status(&args[1]), metrics, stopped(arg(args, 3)));
            }
            "setContentOffset" => projector.set_content_offset(f(&args[0])),
            "reconcileContentOffset" => {
                let anchors = arg(args, 3).map(|anchors| ContentAnchors {
                    step_start: f(anchors.get("stepStart").unwrap()) as usize,
                    text_start: f(anchors.get("textStart").unwrap()),
                    thinking_offsets: arr(anchors.get("thinkingOffsets").unwrap()).iter().map(f).collect(),
                    tool_offsets: arr(anchors.get("toolOffsets").unwrap())
                        .iter()
                        .map(|pair| (s(&arr(pair)[0]).to_owned(), f(&arr(pair)[1])))
                        .collect(),
                });
                let streamed = JsString::from(s(&args[1]));
                let canonical = JsString::from(s(&args[2]));
                projector.reconcile_content_offset(f(&args[0]), &streamed, &canonical, anchors.as_ref());
            }
            "rewindContentOffset" => projector.rewind_content_offset(f(&args[0])),
            "publicToolCallId" => {
                let id = projector.public_tool_call_id(s(&args[0]));
                results.push(aiden_json::to_string(&id.map_or(Value::Null, Value::from)));
            }
            "finish" => {
                let status = match s(&args[0]) {
                    "completed" => "completed",
                    "failed" => "failed",
                    _ => "cancelled",
                };
                let timeline = projector.finish(status, arg(args, 1).map(s));
                results.push(aiden_json::to_string(&timeline));
            }
            "snapshot" => results.push(aiden_json::to_string(&projector.snapshot())),
            other => panic!("unknown op {other}"),
        }
    }
    let published = published.lock().unwrap().clone();
    (published, results)
}

fn strings(value: &Value) -> Vec<String> {
    arr(value).iter().map(|item| s(item).to_owned()).collect()
}

#[test]
fn timeline_projections_match_ts_bytes() {
    let data = fixture("timeline.json");
    for scenario in arr(data.get("projections").unwrap()) {
        let name = s(scenario.get("name").unwrap());
        let (published, results) = run_projection(scenario);
        assert_eq!(published.len() as f64, f(scenario.get("publishedCount").unwrap()), "{name}: publish count");
        if let Some(expected) = scenario.get("published") {
            for (index, (actual, expected)) in published.iter().zip(strings(expected)).enumerate() {
                pretty_assertions::assert_eq!(actual, &expected, "{name}: publish {index}");
            }
        } else {
            let lengths: Vec<f64> = arr(scenario.get("publishedLengths").unwrap()).iter().map(f).collect();
            let actual_lengths: Vec<f64> = published.iter().map(|json| json.encode_utf16().count() as f64).collect();
            for sample in arr(scenario.get("publishedSample").unwrap()) {
                let index = f(sample.get("index").unwrap()) as usize;
                pretty_assertions::assert_eq!(
                    &published[index],
                    s(sample.get("json").unwrap()),
                    "{name}: publish {index}"
                );
            }
            assert_eq!(actual_lengths, lengths, "{name}: publish lengths");
        }
        assert_eq!(results, strings(scenario.get("results").unwrap()), "{name}: results");
    }
}

#[test]
fn timeline_parses_match_ts_bytes() {
    let data = fixture("timeline.json");
    for case in arr(data.get("parses").unwrap()) {
        let name = s(case.get("name").unwrap());
        let parsed = parse_generation_timeline_value(
            case.get("input").unwrap(),
            case.get("contentLength").and_then(Value::as_f64),
            case.get("reasoningLength").and_then(Value::as_f64),
            &NoRecaps,
        );
        let expected = case.get("output").and_then(Value::as_str).map(str::to_owned);
        assert_eq!(parsed.as_ref().map(aiden_json::to_string), expected, "{name}");
    }
}

#[test]
fn timeline_bounds_match_ts_bytes() {
    let data = fixture("timeline.json");
    for case in arr(data.get("bounds").unwrap()) {
        let name = s(case.get("name").unwrap());
        let max = f(case.get("max").unwrap()) as usize;
        let mut folds = GenerationTimelineFolds::new();
        let outputs: Vec<String> = arr(case.get("batches").unwrap())
            .iter()
            .map(|batch| {
                let steps: Vec<Object> = arr(batch).iter().map(|step| step.as_object().unwrap().clone()).collect();
                let bounded = bound_generation_timeline_steps(&steps, &mut folds, max);
                aiden_json::to_string(&Value::Array(bounded.into_iter().map(Value::Object).collect()))
            })
            .collect();
        assert_eq!(outputs, strings(case.get("outputs").unwrap()), "{name}: outputs");
        let dropped: Vec<String> = folds.dropped.iter().cloned().collect();
        assert_eq!(dropped, strings(case.get("dropped").unwrap()), "{name}: dropped");
        let merged: Vec<(String, String)> = folds.merged_into.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
        let expected: Vec<(String, String)> = arr(case.get("mergedInto").unwrap())
            .iter()
            .map(|pair| (s(&arr(pair)[0]).to_owned(), s(&arr(pair)[1]).to_owned()))
            .collect();
        assert_eq!(merged, expected, "{name}: mergedInto");
    }
}

#[test]
fn tool_descriptors_and_issues_match_ts_bytes() {
    let data = fixture("timeline.json");
    for case in arr(data.get("descriptors").unwrap()) {
        let name = s(case.get("name").unwrap());
        let output = safe_tool_descriptor(name, case.get("args"));
        assert_eq!(aiden_json::to_string(&output.to_value()), s(case.get("output").unwrap()), "{name}");
    }
    for case in arr(data.get("issues").unwrap()) {
        let name = s(case.get("name").unwrap());
        let code = safe_tool_issue_details(name, s(case.get("status").unwrap()), case.get("result"));
        let expected = case.get("output").and_then(Value::as_str).filter(|output| *output != "null");
        let actual = code.map(|code| aiden_json::to_string(&safe_tool_issue_value(code)));
        assert_eq!(
            actual.as_deref(),
            expected,
            "{name} {}",
            aiden_json::to_string(case.get("result").unwrap_or(&Value::Null))
        );
    }
}

mod settlement_goldens {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use aiden_generation_core::channels::NOTIFICATION_CHANNEL_VALUES;
    use aiden_generation_core::messages::{
        NoGrabbedElements, PiModelRef, chat_message_to_pi_message, chat_user_text_with_attachments,
    };
    use aiden_generation_core::settlement::{
        GenerationOwnershipEntry, GenerationOwnershipPorts, GenerationRuntimeOutcome, GenerationTerminalInput,
        StepResult, decide_generation_terminal, settle_generation_ownership,
    };
    use aiden_json::Value;
    use aiden_protocol::{Attachment, ChatMessage};

    use super::{arr, f, fixture, s};

    fn optional_text(value: &Value) -> Option<String> {
        match value {
            Value::Null => None,
            Value::String(text) if text.as_str() == "<undefined>" => None,
            other => Some(s(other).to_owned()),
        }
    }

    #[test]
    fn terminal_decisions_match_ts_bytes() {
        let data = fixture("settlement.json");
        let decisions = arr(data.get("decisions").unwrap());
        assert_eq!(decisions.len(), 432);
        for case in decisions {
            let runtime = case.get("runtime").unwrap();
            let runtime = match s(runtime.get("kind").unwrap()) {
                "completed" => GenerationRuntimeOutcome::Completed,
                "app_cancelled" => GenerationRuntimeOutcome::AppCancelled,
                "host_failed" => GenerationRuntimeOutcome::HostFailed,
                _ => GenerationRuntimeOutcome::ProviderFailed {
                    reason: runtime.get("reason").and_then(Value::as_str).map(str::to_owned),
                },
            };
            let input = GenerationTerminalInput {
                runtime,
                emergency_error: optional_text(case.get("emergencyError").unwrap()),
                spending_refusal: optional_text(case.get("spendingRefusal").unwrap()),
                was_cancelled: case.get("wasCancelled") == Some(&Value::Bool(true)),
            };
            let visible = case.get("hasVisibleOutput") == Some(&Value::Bool(true));
            let read = std::cell::Cell::new(false);
            let decision = decide_generation_terminal(&input, || {
                read.set(true);
                visible
            });
            let label = aiden_json::to_string(case);
            assert_eq!(aiden_json::to_string(&decision.to_value()), s(case.get("output").unwrap()), "{label}");
            assert_eq!(Value::Bool(read.get()), *case.get("readVisibleOutput").unwrap(), "{label}");
        }
    }

    type Log = std::sync::Arc<Mutex<Vec<String>>>;
    type Owners = std::sync::Arc<Mutex<HashMap<String, GenerationOwnershipEntry>>>;

    fn push(log: &Log, owners: Option<&Owners>, name: &str) -> StepResult {
        let entry = match owners {
            Some(owners) => format!("{name}(owned={})", owners.lock().unwrap().contains_key("s")),
            None => name.to_owned(),
        };
        log.lock().unwrap().push(entry);
        Ok(())
    }

    struct OrderPorts {
        log: Log,
        owners: Owners,
    }

    impl GenerationOwnershipPorts for OrderPorts {
        fn forget_approved_artifacts(&self) -> StepResult {
            push(&self.log, Some(&self.owners), "forgetApprovedArtifacts")
        }
        fn release_approvals(&self) -> StepResult {
            push(&self.log, None, "releaseApprovals")
        }
        fn release_questionnaires(&self) -> StepResult {
            push(&self.log, None, "releaseQuestionnaires")
        }
        fn broadcast_settled(&self) -> StepResult {
            push(&self.log, Some(&self.owners), "broadcastSettled")
        }
    }

    #[test]
    fn settlement_step_order_matches_ts() {
        let data = fixture("settlement.json");
        let log: Log = std::sync::Arc::default();
        let owners: Owners = std::sync::Arc::default();
        let (skill, bot, invalidation, invalidation_owners) = (log.clone(), log.clone(), log.clone(), owners.clone());
        let entry = GenerationOwnershipEntry::new(
            None,
            Box::new(move || push(&skill, None, "releaseSkillReservation")),
            Box::new(move || push(&bot, None, "releaseBotAuthority")),
            Box::new(move || push(&invalidation, Some(&invalidation_owners), "removeOwnerInvalidation")),
        );
        owners.lock().unwrap().insert("s".into(), entry.clone());
        let ports = OrderPorts { log: log.clone(), owners: owners.clone() };
        assert!(settle_generation_ownership("s", &entry, &owners, &ports).unwrap());
        let expected: Vec<String> = arr(data.get("settleOrder").unwrap()).iter().map(|v| s(v).to_owned()).collect();
        assert_eq!(*log.lock().unwrap(), expected);
    }

    #[test]
    fn notification_channels_match_ts() {
        let data = fixture("settlement.json");
        let expected: Vec<&str> = arr(data.get("notificationChannels").unwrap()).iter().map(s).collect();
        assert_eq!(NOTIFICATION_CHANNEL_VALUES.to_vec(), expected);
    }

    #[test]
    fn pi_messages_match_ts_bytes() {
        let data = fixture("settlement.json");
        let model = PiModelRef { id: "test".into(), api: "openai-completions".into(), provider: "test".into() };
        for case in arr(data.get("piMessages").unwrap()) {
            let message: ChatMessage = aiden_json::from_value_ref(case.get("message").unwrap()).unwrap();
            let supports = case.get("supportsImages") == Some(&Value::Bool(true));
            let current = case.get("currentTurnContent").and_then(Value::as_js_string).cloned();
            let output =
                chat_message_to_pi_message(&message, &model, supports, false, current.as_ref(), &NoGrabbedElements);
            assert_eq!(
                aiden_json::to_string(&output),
                s(case.get("output").unwrap()),
                "{}",
                aiden_json::to_string(case)
            );
        }
    }

    #[test]
    fn user_texts_match_ts() {
        let data = fixture("settlement.json");
        for case in arr(data.get("userTexts").unwrap()) {
            let attachments: Option<Vec<Attachment>> = match case.get("attachments").unwrap() {
                Value::Null => None,
                value => Some(aiden_json::from_value_ref(value).unwrap()),
            };
            let content = s(case.get("content").unwrap());
            let result = chat_user_text_with_attachments(
                content,
                attachments.as_deref(),
                f(case.get("maxBytes").unwrap()),
                None,
                &NoGrabbedElements,
            );
            match (result, case.get("output"), case.get("error")) {
                (Ok(text), Some(expected), None) => assert_eq!(text, s(expected)),
                (Err(error), None, Some(expected)) => {
                    assert_eq!(format!("SkillInvocationError:{}:{}", error.code.as_str(), error.message), s(expected));
                }
                (other, output, error) => panic!("mismatch {other:?} {output:?} {error:?}"),
            }
        }
    }
}
