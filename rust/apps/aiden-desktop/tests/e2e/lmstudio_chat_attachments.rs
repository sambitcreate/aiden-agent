//! port-of: tests/e2e/lmstudio-chat-attachments.spec.ts

use std::path::Path;

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, Options};
use aiden_fake_provider::CapturedRequest;
use aiden_json::Value;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

const CLIPBOARD_IMAGE_NAME: &str = "Pasted image.png";

pub(crate) fn safe_png_bytes() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png");
    std::fs::read(&path).expect("read resources/app-icon.png")
}

/// `pasteImage`: a real clipboard paste (image plus optional text) into the focused composer.
fn paste_image(app: &mut AppHarness, png_bytes: &[u8], text: &str) {
    paste_clipboard_image(app, png_bytes, text);
    let remove_label = format!("Remove {CLIPBOARD_IMAGE_NAME}");
    app.wait_until("pasted image chip", |a| a.button(&remove_label).is_some());
}

pub(crate) fn paste_clipboard_image(app: &mut AppHarness, png_bytes: &[u8], text: &str) {
    app.h.focus("composer-input");
    let image = rune::ClipboardImage::from_png(png_bytes.to_vec()).expect("a PNG clipboard image");
    app.h.rt.paste_content(rune::ClipboardContent::new(text).with_image(image));
    app.pump();
}

fn multimodal_request<'a>(requests: &'a [CapturedRequest], prompt: &str) -> &'a CapturedRequest {
    let matches: Vec<&CapturedRequest> = requests
        .iter()
        .filter(|r| {
            if r.method != "POST" || r.url != "/v1/chat/completions" {
                return false;
            }
            let Some(messages) = r.body.get("messages").and_then(Value::as_array) else {
                return false;
            };
            messages.iter().any(|m| {
                m.get("role").and_then(Value::as_str) == Some("user")
                    && m.get("content").and_then(Value::as_array).is_some_and(|parts| {
                        parts.iter().any(|p| p.get("text").and_then(Value::as_str) == Some(prompt))
                    })
            })
        })
        .collect();
    assert_eq!(matches.len(), 1, "Expected one captured multimodal request, received {}", matches.len());
    matches[0]
}

/// ts: deterministic LM Studio chat sends the exact keyless multimodal payload
#[test]
fn deterministic_lm_studio_chat_sends_the_exact_keyless_multimodal_payload() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    let png_bytes = safe_png_bytes();
    let image_base64 = BASE64.encode(&png_bytes);
    app.finish_lm_studio_onboarding();

    let remove_label = format!("Remove {CLIPBOARD_IMAGE_NAME}");
    paste_image(&mut app, &png_bytes, "");
    assert_eq!(app.state().composer.edit.text, "");
    app.click_button(&remove_label);
    app.wait_until("pasted image removed", |a| a.button(&remove_label).is_none());

    let prompt = "Deterministic multimodal request from the Aiden E2E suite.";
    paste_image(&mut app, &png_bytes, prompt);
    assert_eq!(app.state().composer.edit.text, prompt);
    app.click_button("Send message");

    app.wait_until("assistant response settled", |a| {
        a.has_text(E2E_ASSISTANT_RESPONSE)
            && a.all("button").iter().filter(|b| b.name() == Some("Copy message")).count() == 2
    });
    assert_eq!(
        app.all("button").iter().filter(|b| b.name() == Some("Fork from here")).count(),
        1,
        "one Fork from here button"
    );
    assert_eq!(
        app.h.elements().iter().filter(|e| !e.exiting && e.text.as_deref() == Some(E2E_ASSISTANT_RESPONSE)).count(),
        1,
        "exactly one assistant response"
    );
    assert!(!app.has_text("Generation failed"), "no generation failure");

    let requests = app.provider.requests();
    let captured = multimodal_request(&requests, prompt);
    assert!(
        !captured.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")),
        "no authorization header on keyless LM Studio"
    );
    assert!(
        !captured.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("x-api-key")),
        "no x-api-key header on keyless LM Studio"
    );
    let body = captured.body.as_object().expect("chat completion body");
    assert_eq!(body.get("model").and_then(Value::as_str), Some(E2E_MODEL_ID));
    assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));
    let messages = body.get("messages").and_then(Value::as_array).expect("messages array");
    let user_msg = messages
        .iter()
        .find(|m| {
            m.get("role").and_then(Value::as_str) == Some("user")
                && m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| parts.iter().any(|p| p.get("text").and_then(Value::as_str) == Some(prompt)))
        })
        .expect("user message");
    let parts = user_msg.get("content").and_then(Value::as_array).expect("content parts");
    let expected_url = format!("data:image/png;base64,{image_base64}");
    assert_eq!(
        parts,
        &vec![
            aiden_json::json!({ "type": "text", "text": prompt }),
            aiden_json::json!({ "type": "image_url", "image_url": { "url": expected_url } }),
        ]
    );
    app.assert_no_persisted_provider_credentials();

    app.fill("composer-input", "Unsaved draft must stay out of the next chat.");
    paste_image(&mut app, &png_bytes, "");
    app.click_button("New Agent");
    app.wait_until("new draft cleared", |a| {
        a.role("heading", "New agent").is_some()
            && a.state().composer.edit.text.is_empty()
            && a.button(&remove_label).is_none()
    });
}

/// ts: a composer taller than a short window keeps its input and Send in view
#[test]
fn a_composer_taller_than_a_short_window_keeps_its_input_and_send_in_view() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    let png_bytes = safe_png_bytes();
    app.finish_lm_studio_onboarding();

    let viewport_h = 520.0_f32;
    app.resize((740.0, viewport_h));
    // The DOM paste carries twelve image files at once; the native clipboard holds one image, so
    // twelve real pastes reach the same composer paste handler.
    let remove_count = |a: &AppHarness| {
        a.all("button").iter().filter(|b| b.name().is_some_and(|n| n.starts_with("Remove Pasted image"))).count()
    };
    for index in 0..12 {
        paste_clipboard_image(&mut app, &png_bytes, "");
        app.wait_until("pasted image chip", |a| remove_count(a) == index + 1);
    }
    assert_eq!(remove_count(&app), 12, "all 12 pasted image chips rendered");

    let long_msg = (1..=10).map(|i| format!("Line {i} of a long message")).collect::<Vec<_>>().join("\n");
    app.fill("composer-input", &long_msg);

    let send = app.button("Send message").expect("Send message button");
    let [_, send_y, _, send_h] = send.info.rect;
    assert!(
        send_y + send_h <= viewport_h + 0.5,
        "Send button stays within {viewport_h}px viewport: {:?}",
        send.info.rect
    );
    let input = app.h.by_key("composer-input").expect("composer input");
    let [_, input_y, _, input_h] = input.info.rect;
    assert!(
        input_y + input_h <= viewport_h + 0.5,
        "composer input stays within {viewport_h}px viewport: {:?}",
        input.info.rect
    );
    assert!(!app.is_disabled("button", "Send message"), "Send message is enabled");
}
