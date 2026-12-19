//! A chat makes images with the keys of Settings → Image Generation (`llm-client.ts`,
//! "aiden.model-operations"), over a loopback OpenRouter. No TS e2e spec covers it.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, read_json};
use aiden_image_generation::DEFAULT_IMAGE_MODEL_ID;
use aiden_json::{Value, json};

/// Scripts one `generate_image` call for `prompt`, sends it, and returns what its card says.
fn ask_for_image(app: &mut AppHarness, prompt: &str, arguments: Value, answer: &str) -> String {
    let Value::Object(arguments) = arguments else { panic!("arguments are an object") };
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "generate_image".to_owned(), arguments }],
            final_text: answer.to_owned(),
        })
        .expect("script the call");
    app.send(prompt);
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    app.h.by_key("approval-summary").and_then(|node| node.info.text.clone()).expect("the disclosure")
}

fn reply(app: &AppHarness, chat_id: &str) -> Value {
    let chat = app.state().services.chats.get(chat_id).expect("read chat").expect("the chat exists");
    chat.get("messages").and_then(Value::as_array).and_then(|all| all.last()).cloned().expect("a reply")
}

#[test]
fn a_chat_generates_saves_and_edits_an_image_only_after_approval() {
    let options = Options::default().with_workspace("aiden-e2e-workspace").with_fake_openrouter();
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();

    let call = json!({
        "provider": "openrouter", "model": DEFAULT_IMAGE_MODEL_ID, "prompt": "A small lighthouse",
        "savePath": "lighthouse.png", "placeOnCanvas": true,
    });
    let card = ask_for_image(&mut app, "Draw a lighthouse", call, "Here it is.");
    assert!(card.contains(DEFAULT_IMAGE_MODEL_ID) && card.contains("A small lighthouse"), "{card}");
    assert!(card.contains("lighthouse.png"), "{card}");
    assert!(app.open_router().image_requests().is_empty(), "nothing is sent before the answer");
    app.click_button("Allow once");
    app.wait_for_reply("Here it is.");

    let sent = app.open_router().image_requests();
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].prompt.as_str(), sent[0].references), ("A small lighthouse", 0));
    assert!(app.workspace_dir().join("lighthouse.png").is_file(), "the image is a workspace file");
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    let image = reply(&app, &chat_id).get("attachments").and_then(Value::as_array).expect("the image")[0].clone();
    let image_id = image.get("id").and_then(Value::as_str).expect("id").to_owned();
    let usage = aiden_json::to_string(&read_json(&app.paths().user_data.join("usage.json")));
    assert!(usage.contains(DEFAULT_IMAGE_MODEL_ID), "the paid call is in the usage ledger");

    // The card of an edit names the exact image it sends, and a refusal sends nothing.
    let edit = json!({
        "provider": "openrouter", "model": DEFAULT_IMAGE_MODEL_ID, "prompt": "At night",
        "referenceImageIds": [image_id.as_str()],
    });
    let card = ask_for_image(&mut app, "Make it night", edit.clone(), "Not sent.");
    assert!(card.contains("Send 1 reference image (") && card.contains(&format!("[{image_id}]")), "{card}");
    app.click_button("Deny");
    app.wait_for_reply("Not sent.");
    assert_eq!(app.open_router().image_requests().len(), 1);

    ask_for_image(&mut app, "Try once more", edit, "Night it is.");
    app.click_button("Allow once");
    app.wait_for_reply("Night it is.");
    let sent = app.open_router().image_requests();
    assert_eq!((sent.len(), sent[1].references), (2, 1));
}

#[test]
fn a_chat_without_a_folder_says_where_to_add_an_image_key() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.choose_folderless_workspace("Notes");
    app.send("Draw a fox");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    // The title request repeats the prompt too; only the chat's own request declares tools.
    let chat = app
        .provider
        .requests()
        .iter()
        .filter(|request| request.body.get("tools").and_then(Value::as_array).is_some())
        .map(|request| aiden_json::to_string(&request.body))
        .find(|body| body.contains("Draw a fox"))
        .expect("the chat's request");
    assert!(chat.contains("Image generation isn't set up."), "the prompt says how to set it up");
    assert!(!chat.contains("\"generate_image\""), "no image tool is declared");
}
