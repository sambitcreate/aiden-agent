//! port-of: renderer/components/transcript-image.test.tsx
//!
//! The transcript never fetches: pressing Load image asks the host
//! (`TranscriptEffect::LoadTranscriptImage`) and the host reports back through
//! `TranscriptUi::image_fetched_src`. Consent is scoped to one message row and one exact URL.

use aiden_feature_transcript::fakes::{FakeHost, solid_image};
use aiden_transcript_core::effects::TranscriptEffect;
use serde_json::{Value, json};

use crate::support::{H, change, count, host, messages, mount, press};

fn loads(h: &H) -> Vec<String> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            TranscriptEffect::LoadTranscriptImage(src) => Some(src.clone()),
            _ => None,
        })
        .collect()
}

/// Images drawn (Markdown images are role `image`; attachments `img`).
fn drawn(h: &H) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && (e.role == "image" || e.role == "img"))
        .map(|e| e.label.unwrap_or_default())
        .collect()
}

fn markdown_images(h: &H) -> Vec<(String, String)> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "image")
        .map(|e| (e.label.unwrap_or_default(), e.path))
        .collect()
}

/// The host finished fetching `src`.
fn fetched(h: &mut H, src: &str, result: Result<rune::Image, Option<String>>) {
    change(h, |s| s.ui.image_fetched_src(src, result));
}

fn prompt() -> Value {
    json!({ "id": "prompt", "role": "user", "content": "Show chart", "createdAt": 1 })
}

fn streaming(content: &str) -> H {
    let mut fake = host(json!([prompt()]));
    fake.reduced = true;
    fake.snapshot.streaming_text = Some(content.to_owned());
    mount(fake)
}

/// ts: rendered streaming and restored Markdown fetch nothing until click, scope approval to a message and exact URL
#[test]
fn markdown_images_fetch_nothing_until_click_and_scope_approval_to_a_message_and_url() {
    let origin = "http://127.0.0.1:4100";
    let content = format!("![chart]({origin}/first)\n\n![other](https://example.test/other)");
    let mut h = streaming(&content);
    assert!(markdown_images(&h).is_empty());
    assert!(loads(&h).is_empty());
    change(&mut h, |s| {
        s.snapshot.streaming_text = Some(format!("{content}\n\nMore text."));
        s.snapshot.stream_complete = true;
    });
    assert!(markdown_images(&h).is_empty());
    assert_eq!(count(&h, "button", "Load image"), 2);
    press(&mut h, "Load image");
    assert_eq!(loads(&h), [format!("{origin}/first")]);
    fetched(&mut h, &format!("{origin}/first"), Ok(solid_image(1, 1)));
    assert_eq!(drawn(&h), ["chart"]);

    change(&mut h, |s| s.snapshot.streaming_text = Some(format!("{content}\n\nSettled text.")));
    assert_eq!(markdown_images(&h).len(), 1);
    change(&mut h, |s| s.snapshot.streaming_text = Some(format!("![chart]({origin}/changed)")));
    assert!(markdown_images(&h).is_empty(), "approval belongs to the exact URL");
    press(&mut h, "Load image");
    assert_eq!(loads(&h), [format!("{origin}/first"), format!("{origin}/changed")]);

    // Restored history in another message row shows nothing it was not approved for.
    let saved = json!([prompt(), { "id": "other", "role": "assistant", "content": content, "createdAt": 2 }]);
    let restored = mount(FakeHost::new("chat-1", messages(saved)));
    assert!(markdown_images(&restored).is_empty());
    assert!(loads(&restored).is_empty());
}

/// ts: restricted, relative and sanitized embedded sources never gain a load action; generated attachment gallery stays intact
#[test]
fn relative_and_embedded_sources_never_gain_a_load_action_and_generated_images_stay() {
    // Restricted Markdown (Bot computer surfaces) lands with those surfaces (v0.2).
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let mut fake = host(json!([prompt(), {
        "id": "answer", "role": "assistant", "createdAt": 2,
        "content": "![relative](/private.png) ![local](file:///private.png) ![embedded](data:image/png;base64,AA==)",
        "attachments": [{ "id": "generated", "kind": "image", "mimeType": "image/png", "data": png, "size": 70, "name": "Generated chart" }],
    }]));
    fake.images.insert("generated".into(), Some(solid_image(1, 1)));
    let h = mount(fake);
    assert_eq!(count(&h, "button", "Load image"), 0);
    assert!(loads(&h).is_empty());
    assert_eq!(drawn(&h), ["Generated chart"], "only the generated attachment draws");
    assert!(h.a11y().to_string().contains("Open Generated chart preview"));
}

/// ts: inline images and protocol-relative URLs use the same consent action, and failures remain accessible
#[test]
fn protocol_relative_urls_use_the_same_consent_and_failures_stay_accessible() {
    let mut h = streaming("See ![diagram](//example.test/diagram.png) here.\n\n");
    assert!(loads(&h).is_empty());
    press(&mut h, "Load image");
    assert_eq!(loads(&h), ["//example.test/diagram.png"]);
    fetched(&mut h, "//example.test/diagram.png", Err(Some("Images on a private network cannot be loaded.".into())));
    let announced = h
        .elements()
        .into_iter()
        .filter(|e| e.role == "status" && !e.inert)
        .any(|e| e.label.or(e.text).is_some_and(|t| t.contains("private network")));
    assert!(announced, "the failure stays announced in a status");
    assert!(markdown_images(&h).is_empty());
}

/// ts: consent survives the real live-to-history handoff and never crosses to another chat
#[test]
fn consent_survives_the_handoff_and_never_crosses_to_another_chat() {
    let content = "![chart](https://images.example/chart.png)";
    let mut h = streaming(content);
    press(&mut h, "Load image");
    fetched(&mut h, "https://images.example/chart.png", Ok(solid_image(1, 1)));
    let image = markdown_images(&h);
    assert_eq!(image.len(), 1);
    let reply = json!([prompt(), { "id": "answer", "role": "assistant", "content": content, "createdAt": 2 }]);
    change(&mut h, |s| {
        s.snapshot.messages = messages(reply.clone());
        s.snapshot.stream_complete = true;
        s.snapshot.persisted_handoff_message_id = Some("answer".into());
    });
    assert_eq!(markdown_images(&h), image);
    change(&mut h, |s| {
        s.snapshot.streaming_text = None;
        s.snapshot.stream_complete = false;
        s.snapshot.persisted_handoff_message_id = None;
    });
    assert_eq!(markdown_images(&h), image, "the same image element after settling");
    assert_eq!(loads(&h).len(), 1);
    change(&mut h, |s| s.snapshot.chat_id = "chat-2".into());
    assert!(markdown_images(&h).is_empty());
    assert_eq!(loads(&h).len(), 1);
}

/// ts: Load image inside a Markdown link does not also navigate the enclosing link
#[test]
fn load_image_inside_a_link_does_not_also_navigate() {
    let mut h = streaming("[![chart](https://images.example/chart.png)](https://outside.example/page)\n\n");
    press(&mut h, "Load image");
    let effects = h.state().effects.clone();
    assert!(!effects.iter().any(|e| matches!(e, TranscriptEffect::OpenLink(_))), "{effects:?}");
    assert_eq!(loads(&h), ["https://images.example/chart.png"]);
    fetched(&mut h, "https://images.example/chart.png", Ok(solid_image(1, 1)));
    assert_eq!(drawn(&h), ["chart"]);
}
