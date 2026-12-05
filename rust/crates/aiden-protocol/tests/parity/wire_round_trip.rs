//! Rust-only: typed wire round trips keep unknown keys and lone surrogates (master plan 4.3).

use aiden_json::{from_value, parse, to_string, to_value};
use aiden_protocol::{AgentStep, AgentStepStatus, ChatMessage, ChatRole, GenerationTimeline};

#[test]
fn chat_message_keeps_unknown_keys_and_lone_surrogates() {
    let text = r#"{"id":"m1","role":"assistant","content":"a\ud800b","createdAt":1700000000000,"model":"m","appPanels":[{"x":1}],"futureField":true}"#;
    let message: ChatMessage = from_value(parse(text).unwrap()).unwrap();
    assert_eq!(message.role, ChatRole::Assistant);
    assert!(message.content.has_lone_surrogates());
    assert!(message.extra.contains_key("appPanels"));
    let out = to_string(&to_value(&message).unwrap());
    assert!(out.contains(r#""content":"a\ud800b""#), "{out}");
    assert!(out.contains(r#""futureField":true"#), "{out}");
    assert!(out.contains(r#""appPanels":[{"x":1}]"#), "{out}");
    assert!(!out.contains("reasoning"), "{out}");
}

#[test]
fn timeline_steps_are_tagged_by_kind() {
    let text = r#"{"version":3,"generationId":"g","status":"running","startedAt":1,"steps":[
        {"id":"s1","order":0,"kind":"tool","toolCallId":"c","toolName":"read","label":"Read","status":"awaiting_approval","startedAt":1,"updatedAt":2,"questionnaire":{"q":1}},
        {"id":"s2","order":1,"kind":"thinking","startedAt":1,"updatedAt":2,"durationMs":5}]}"#;
    let timeline: GenerationTimeline = from_value(parse(text).unwrap()).unwrap();
    match &timeline.steps[0] {
        AgentStep::Tool(step) => {
            assert_eq!(step.status, AgentStepStatus::AwaitingApproval);
            assert!(step.extra.contains_key("questionnaire"));
        }
        AgentStep::Thinking(_) => panic!("first step is a tool step"),
    }
    assert_eq!(timeline.steps[1].id(), "s2");
    let back = to_string(&to_value(&timeline).unwrap());
    assert!(back.contains(r#""kind":"thinking""#), "{back}");
    assert!(back.contains(r#""questionnaire":{"q":1}"#), "{back}");
}
