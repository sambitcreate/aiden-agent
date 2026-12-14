//! port-of: renderer/components/grabbed-element-chip.test.tsx
//!
//! The `mode="transcript"` half of the text-only case: the read-only chips above a sent user
//! message (`aiden_feature_transcript::grabbed_chip`). The composer half, and the other cases,
//! are in `features/composer/tests/parity/grabbed_element_chip.rs`.

use aiden_feature_transcript::bubble;
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::{TranscriptHost, TranscriptSource};
use aiden_rune_test::Harness;
use rune::{Cx, El, ElementInfo};
use serde_json::json;

use crate::support::messages;

struct Bubble {
    host: FakeHost,
}

aiden_feature_transcript::delegate_transcript_host!(Bubble, host);

fn bubble_view(s: &Bubble, _cx: &mut Cx<Bubble>) -> El {
    let theme = s.markdown_theme();
    let message = &s.transcript().messages[0];
    rune::col().w_full().child(bubble::user_message(s, "message:m", message, None, true, &theme))
}

fn inside(all: &[ElementInfo], mut i: usize, key: &str) -> bool {
    loop {
        if all[i].key.as_deref() == Some(key) {
            return true;
        }
        match all[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// `popover.textContent`: every text and label inside the popover keyed `key`.
fn subtree_text(h: &Harness<Bubble>, key: &str) -> String {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| !all[i].inert && inside(&all, i, key))
        .filter_map(|i| all[i].text.clone().or_else(|| all[i].label.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// ts: text-only models show non-blocking note in composer and popover; transcript mode is read-only
#[test]
fn text_only_models_show_non_blocking_note_in_composer_and_popover_transcript_mode_is_read_only() {
    // `sampleReactElement({ id: "el-dom", label: "img", framework: "dom", …, tagName: "img",
    // selector: "figure > img.hero-photo" })`, stored on a sent user message.
    let dom_element = json!({
        "version": 1,
        "id": "el-dom",
        "label": "img",
        "framework": "dom",
        "props": { "variant": "primary", "featured": true },
        "tagName": "img",
        "selector": "figure > img.hero-photo",
        "htmlSnippet": "<section class=\"hero\"><h1>Hello</h1></section>",
        "computedStyles": { "display": "flex", "gap": "16px" },
        "boundingBox": { "x": 24, "y": 120, "width": 800, "height": 320 },
        "pageUrl": "http://localhost:3000/",
        "pageTitle": "Landing",
        "thumbnailAttachmentId": "grab-thumb_el-dom",
        "capturedAt": 1_700_000_000_000_u64
    });
    let host = FakeHost::new(
        "chat-1",
        messages(json!([{
            "id": "m",
            "role": "user",
            "content": "What is this?",
            "grabbedElements": [dom_element],
            "createdAt": 1
        }])),
    );
    let mut h = Harness::mount(Bubble { host }, bubble_view, (900.0, 1200.0), false);
    h.update(|_, _| {});

    let trigger = h.by_role("button", "Inspect browser element img").expect("trigger");
    h.click_node(&trigger);

    assert!(h.by_role("button", "Remove img").is_none(), "transcript hides remove button");
    assert!(
        !h.elements().iter().any(|e| !e.inert && e.text.as_deref() == Some("Text context only for this model")),
        "no text-only hint in transcript mode"
    );
    let popover = subtree_text(&h, "message:m-grabbed-element-chip-el-dom-popover");
    assert!(popover.contains("Included with message"), "{popover}");
}
