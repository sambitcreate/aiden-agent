//! port-of: renderer/lib/link-opener.test.tsx
//!
//! The link opener as the transcript reaches it. The Rust app has no Aiden browser yet (plan §10
//! v0.4: "browser (CEF sidecar on explicit use)"), so no browser surface is ever registered:
//! chat links go straight to the system browser, and a visual's `openLink(url, { forcePrompt:
//! true })` asks first in the "Open this link?" dialog, whose only way on is the system browser.
//! The cases about the panel, the saved preference, right-click menus and file links are
//! excluded in the ledger with that milestone.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_transcript_core::effects::TranscriptEffect;
use serde_json::json;

use crate::support::{H, count, messages, mount, press};

fn opened(h: &H) -> Vec<String> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            TranscriptEffect::OpenLink(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

/// A saved native visual whose one button opens `url` (the TS `Caller` with `forcePrompt`).
fn visual_caller(url: &str) -> H {
    let visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-caller",
        "title": "Caller",
        "catalogVersion": 1,
        "tree": {
            "t": "Visual",
            "k": "0",
            "c": [{
                "t": "Button",
                "k": "0.0",
                "p": { "action": { "act": "open", "url": { "op": "lit", "v": url } } },
                "c": [{ "t": "#text", "k": "0.0.0", "s": "visual" }]
            }]
        },
        "fallbackText": "Caller"
    });
    mount(FakeHost::new(
        "chat-1",
        messages(json!([{ "id": "m-1", "role": "assistant", "content": "", "createdAt": 1, "uiVisuals": [visual] }])),
    ))
}

/// ts: openLink with forcePrompt asks even when a preference is saved, without remember
#[test]
fn open_link_with_force_prompt_asks_even_when_a_preference_is_saved_without_remember() {
    let mut h = visual_caller("https://example.com/x");
    press(&mut h, "visual");
    assert_eq!(count(&h, "dialog", "Open this link?"), 1);
    assert_eq!(count(&h, "checkbox", "Remember my choice"), 0);
    assert!(opened(&h).is_empty(), "nothing opens before the reader chooses");
    press(&mut h, "Open in system browser");
    assert_eq!(opened(&h), vec!["https://example.com/x".to_owned()]);
}

/// ts: Cancel on the dialog opens nothing
#[test]
fn cancel_on_the_dialog_opens_nothing() {
    // TS reaches the dialog through the saved "ask" preference and a browser surface; with no
    // Aiden browser the forced prompt is the dialog's only caller.
    let mut h = visual_caller("https://example.com/");
    press(&mut h, "visual");
    assert!(h.by_role("dialog", "Open this link?").is_some());
    press(&mut h, "Cancel");
    assert!(h.by_role("dialog", "Open this link?").is_none());
    assert!(opened(&h).is_empty());
}

/// ts: without a browser surface (Settings, Bots) links go out with no prompt and no tab
#[test]
fn without_a_browser_surface_settings_bots_links_go_out_with_no_prompt_and_no_tab() {
    let mut h = mount(FakeHost::new(
        "chat-1",
        messages(
            json!([{ "id": "m-1", "role": "assistant", "content": "See [link](https://example.com/).", "createdAt": 1 }]),
        ),
    ));
    let link = h.by_role("link", "link").expect("the Markdown link");
    h.click_node(&link);
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
    assert_eq!(opened(&h), vec!["https://example.com/".to_owned()]);
}
