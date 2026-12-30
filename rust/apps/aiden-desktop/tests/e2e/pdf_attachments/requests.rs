//! A PDF on its way to a model: one loopback fake is Anthropic and OpenAI, the harness's own provider
//! is a server with the Completions API.

use std::sync::Arc;

use aiden_e2e::Options;
use aiden_feature_models::ModelsHost as _;
use aiden_json::{Value, json};
use aiden_testkit::net::{FakeHttp, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::*;
use crate::account_sign_in::{event_stream, message};

const MESSAGES: &str = "/api.anthropic.com/v1/messages";
const RESPONSES: &str = "/api.openai.com/v1/responses";

/// A Responses reply.
fn response(text: &str) -> Response {
    let item = json!({ "type": "message", "id": "msg", "role": "assistant", "status": "completed",
        "content": [{ "type": "output_text", "text": text, "annotations": [] }] });
    let usage = json!({ "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 });
    event_stream(&[
        json!({ "type": "response.created", "response": { "id": "r", "status": "in_progress" } }),
        json!({ "type": "response.output_item.added", "output_index": 0, "item": { "type": "message", "id": "msg",
            "role": "assistant", "status": "in_progress", "content": [] } }),
        json!({ "type": "response.content_part.added", "output_index": 0, "content_index": 0,
            "part": { "type": "output_text", "text": "", "annotations": [] } }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
        json!({ "type": "response.completed", "response": { "id": "r", "status": "completed", "usage": usage } }),
    ])
}

/// Picks a model in the open chat.
fn choose(app: &mut AppHarness, provider: &str, model: &str) {
    app.h.update(|s, _| s.choose_model(provider, model));
    app.pump();
}

/// The parts of the last request to `path` whose message starts with `words`.
fn asked(hosted: &FakeHttp, path: &str, words: &str) -> Vec<Value> {
    let requests = hosted.requests();
    let sent = requests.iter().rfind(|request| request.path.split('?').next() == Some(path)).expect("a request");
    let body = aiden_json::parse(&sent.body_text()).expect("json");
    parts(body.get("messages").or_else(|| body.get("input")), words)
}

fn parts(messages: Option<&Value>, words: &str) -> Vec<Value> {
    let messages = messages.and_then(Value::as_array).unwrap_or_else(|| panic!("no messages with {words}"));
    let parts = messages.iter().filter_map(|message| message.get("content")?.as_array());
    let starts = |parts: &&Vec<Value>| {
        parts.first().and_then(|part| part.get("text")?.as_str()).is_some_and(|text| text == words)
    };
    parts.into_iter().find(starts).unwrap_or_else(|| panic!("no {words}: {messages:?}")).clone()
}

#[test]
fn each_model_of_a_chat_gets_its_pdfs_natively_or_as_text() {
    let hosted = Arc::new(FakeHttp::start(|request| match request.path.split('?').next() {
        Some(MESSAGES) => message("From Claude."),
        Some(RESPONSES) => response("From GPT."),
        _ => Response::text(404, ""),
    }));
    let mut app = launch_with(Options { hosted_providers: Some(hosted.url()), ..Options::default() });
    for provider in ["anthropic", "openai"] {
        let providers = &app.state().services.provider_services;
        providers.store_pi_api_key(provider, "fixture-key", false).expect("a stored key");
    }
    app.h.update(|s, _| s.reload_providers());
    app.pump();
    let local = app.state().providers.selection.clone();

    let (plan, scan) = (pdf(&["The plan for GPT and Claude"]), pdf(&[""]));
    let files = vec![write(&app, "plan.pdf", &plan), write(&app, "scan.pdf", &scan)];
    drop_on_composer(&mut app, files);
    choose(&mut app, "anthropic", "claude-opus-5-5");
    model_reads(&mut app, Some(true), &["text", "image", "pdf"]);
    assert!(app.has_text(&format!("{} B · Native PDF", plan.len())));
    app.send("Read these");
    app.wait_for_reply("From Claude.");
    let (plan, scan) = (STANDARD.encode(plan), STANDARD.encode(scan));
    let native = |parts: &[Value]| {
        let source = |part: &Value| {
            assert_eq!(part.get("type"), Some(&json!("document")), "{part:?}");
            let source = part.get("source").expect("a source");
            assert_eq!(source.get("media_type"), Some(&json!("application/pdf")));
            source.get("data").and_then(Value::as_str).map(str::to_owned)
        };
        assert_eq!(parts[1..].iter().map(source).collect::<Vec<_>>(), [Some(plan.clone()), Some(scan.clone())]);
    };
    native(&asked(&hosted, MESSAGES, "Read these"));

    // Another provider that reads PDFs has them in its own form.
    choose(&mut app, "openai", "gpt-6.2-sol");
    app.send("And you?");
    app.wait_for_reply("From GPT.");
    let file = |name: &str, data: &str| {
        let data = format!("data:application/pdf;base64,{data}");
        json!({ "type": "input_file", "filename": name, "file_data": data })
    };
    let expected = [file("plan.pdf", &plan), file("scan.pdf", &scan)];
    assert_eq!(asked(&hosted, RESPONSES, "Read these")[1..], expected);

    // The app opens again, and the chat goes on with a model that reads only text.
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    let mut app = app.relaunch();
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: chat.clone() }));
    app.pump();
    choose(&mut app, &local.provider_id, &local.model);
    app.send("What about here?");
    app.wait_until("the local reply", |a| {
        saved(a, "What about here?").is_some() && a.button("Stop generating").is_none()
    });
    let requests = app.provider.requests();
    let body = &requests.iter().rfind(|request| request.body.get("messages").is_some()).expect("a request").body;
    let text = |part: &Value| part.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
    let sent: Vec<String> = parts(body.get("messages"), "Read these").iter().map(text).collect();
    assert_eq!(
        sent[1],
        "Attached PDF (extracted text): plan.pdf\n```\n--- Page 1 ---\nThe plan for GPT and Claude\n```"
    );
    assert!(sent[2].starts_with("[PDF attachment notice: \"scan.pdf\" contains no selectable text"), "{sent:?}");
    assert!(!aiden_json::to_string(body).contains(&plan));

    // Edited and sent again, to a model that reads PDFs: the chat never lost them.
    let edits = |a: &AppHarness| {
        let buttons = a.all("button").into_iter();
        buttons.filter(|node| node.name() == Some("Edit in fork")).collect::<Vec<_>>()
    };
    app.wait_until("the prompts can be edited", |a| edits(a).len() == 3);
    let edit = edits(&app).remove(0);
    app.h.focus(&edit.info.key.clone().expect("a key"));
    app.h.press("Space");
    app.wait_until("the prompt is a draft again", |a| a.state().composer.edit.text == "Read these");
    assert_eq!(attached(&app), [document("plan.pdf"), document("scan.pdf")]);
    choose(&mut app, "anthropic", "claude-opus-5-5");
    app.send(", again");
    app.wait_for_reply("From Claude.");
    native(&asked(&hosted, MESSAGES, "Read these, again"));
}
