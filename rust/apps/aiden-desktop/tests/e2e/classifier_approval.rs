//! port-of: renderer/components/classifier-approval.test.tsx
//!
//! The classification cases run in `features/approvals/tests/parity/classifier_approval.rs`.

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, E2E_MODEL_ID, Options, ScriptedCall, ToolScenario};
use aiden_feature_approvals::PendingApproval;
use aiden_feature_providers::model_options::LLAMA_CPP_CLASSIFIER_SWITCH;
use aiden_json::{Value, json};
use aiden_tools::coding::summarize_tool_call;

/// ts: image approval renders the entire prompt with the recipient and reference disclosure
#[test]
fn image_approval_renders_the_entire_prompt_with_the_recipient_and_reference_disclosure() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let prompt = format!("{}PRIVATE-LATE-PROMPT <script>unsafe()</script>\nFinal line", "x".repeat(3_000));
    let call = json!({ "provider": "studio", "model": "canvas", "prompt": prompt });
    let summary = format!("{} Reference image: attached drawing.", summarize_tool_call("generate_image", &call));
    let mut pending = PendingApproval::new("image", "generate_image", &summary);
    let shown = pending.clone();
    app.h.update(|s, _| s.approvals.present(shown, 1));
    app.pump();

    let text = app.h.by_key("approval-summary").and_then(|node| node.info.text.clone()).expect("the disclosure");
    for part in [
        "studio/canvas",
        "PRIVATE-LATE-PROMPT <script>unsafe()</script>",
        "Final line",
        "Reference image: attached drawing",
    ] {
        assert!(text.contains(part), "{part}");
    }
    assert!(app.button("Allow once").is_some());

    // The same request seen from a place that may not allow it.
    pending.approval_id = "image-remote".to_owned();
    pending.can_allow = false;
    app.h.update(|s, _| s.approvals.present(pending, 1));
    app.pump();
    assert!(app.button("Allow once").is_none());
    assert!(app.button("Deny").is_some());
}

/// A `classify` call over `text`, with `extra` fields put over its own.
fn classification(text: &str, extra: &Value) -> Value {
    let mut call = json!({
        "provider": aiden_fake_provider::LM_STUDIO_PROVIDER_ID,
        "model": E2E_MODEL_ID,
        "state": { "message": text },
        "questions": { "topic": {
            "type": "choice", "instructions": "What is it about?",
            "criteria": { "billing": "Money", "other": "Anything else" },
        } },
    });
    let Value::Object(fields) = &mut call else { panic!("an object") };
    fields.extend(extra.as_object().into_iter().flatten().map(|(key, value)| (key.clone(), value.clone())));
    call
}

/// Sends `prompt`, which the model answers with `calls`, then `answer`.
fn ask_to_classify(app: &mut AppHarness, prompt: &str, calls: &[Value], answer: &str) {
    let call = |arguments: &Value| ScriptedCall {
        name: "classify".to_owned(),
        arguments: arguments.as_object().expect("arguments").clone(),
    };
    let calls = calls.iter().map(call).collect();
    app.provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: answer.to_owned() })
        .expect("script the calls");
    app.send(prompt);
}

/// How often the classifier was read, and whether any of it held `text`.
fn classified(app: &AppHarness, text: &str) -> (usize, bool) {
    let requests = app.provider.requests();
    let bodies = |url: &str| -> Vec<String> {
        requests.iter().filter(|one| one.url == url).map(|one| aiden_json::to_string(&one.body)).collect()
    };
    (bodies("/completion").len(), bodies("/apply-template").iter().any(|body| body.contains(text)))
}

/// Opens the payload of the card on screen: its summary, its state and its questions.
fn review(app: &mut AppHarness) -> (String, String, String) {
    app.wait_until("the card's payload", |a| a.h.by_key("approval-classifier").is_some());
    for (toggle, text) in [
        ("approval-classifier-state-toggle", "approval-classifier-state"),
        ("approval-classifier-questions-toggle", "approval-classifier-questions"),
    ] {
        if app.h.by_key(text).is_none() {
            app.click_key(toggle);
        }
    }
    let text = |key: &str| app.h.by_key(key).and_then(|node| node.info.text.clone()).unwrap_or_default();
    (text("approval-summary"), text("approval-classifier-state"), text("approval-classifier-questions"))
}

/// `llm-client.ts` (the `classify` branch of `reviewToolCall`): the card shows the whole payload of the call, only
/// that payload is sent, and a call that can't be shown in full never gets a card.
#[test]
fn a_classification_sends_only_what_its_card_showed() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().with_workspace("aiden-e2e-workspace"));
    crate::custom_model_options::open_providers(&mut app);
    crate::custom_model_options::open_model_options(&mut app);
    crate::custom_model_options::click_in_dialog(&mut app, LLAMA_CPP_CLASSIFIER_SWITCH);
    crate::custom_model_options::save_and_wait_hidden(&mut app);
    app.click_button("Back to app");

    let plain = Value::Null;
    ask_to_classify(&mut app, "Sort my invoice", &[classification("INVOICE-TEXT", &plain)], "It is about billing.");
    let (summary, state, questions) = review(&mut app);
    assert!(summary.contains("Full classification inputs are available only there."), "{summary}");
    assert_eq!(state, r#"{"message":"INVOICE-TEXT"}"#);
    assert!(questions.contains("What is it about?") && questions.contains("Anything else"), "{questions}");
    assert_eq!(classified(&app, "INVOICE-TEXT"), (0, false), "nothing is sent before the answer");
    app.click_button("Allow once");
    app.wait_for_reply("It is about billing.");
    assert_eq!(classified(&app, "INVOICE-TEXT"), (1, true));

    ask_to_classify(&mut app, "Sort my letter", &[classification("LETTER-TEXT", &plain)], "Not sent.");
    review(&mut app);
    app.click_button("Deny");
    app.wait_for_reply("Not sent.");
    assert_eq!(classified(&app, "LETTER-TEXT"), (1, false), "a refusal sends nothing");

    // An allowed call covers only itself: the same call with other text shows its own card.
    let changed = [classification("FIRST-TEXT", &plain), classification("SECOND-TEXT", &plain)];
    ask_to_classify(&mut app, "Sort both", &changed, "Only the first.");
    assert!(review(&mut app).1.contains("FIRST-TEXT"));
    app.click_button("Allow once");
    app.wait_until("the changed call's card", |a| {
        let shown = a.h.by_key("approval-classifier-state").and_then(|node| node.info.text.clone());
        shown.is_some_and(|text| text.contains("SECOND-TEXT")) || {
            a.h.by_key("approval-classifier").is_some() && classified(a, "FIRST-TEXT").1 && shown.is_none()
        }
    });
    assert!(review(&mut app).1.contains("SECOND-TEXT"));
    app.click_button("Deny");
    app.wait_for_reply("Only the first.");
    assert_eq!((classified(&app, "FIRST-TEXT").0, classified(&app, "SECOND-TEXT").1), (2, false));

    // A field the card can't show is refused before anybody is asked.
    let hidden = classification("HIDDEN-TEXT", &json!({ "note": "not on the card" }));
    ask_to_classify(&mut app, "Sort it quietly", &[hidden], "It was refused.");
    app.wait_for_reply("It was refused.");
    assert!(app.button("Allow once").is_none());
    assert_eq!(classified(&app, "HIDDEN-TEXT"), (2, false));
}
