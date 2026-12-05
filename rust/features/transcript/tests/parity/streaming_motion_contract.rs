//! port-of: renderer/lib/streaming-motion-contract.test.ts
//!
//! The TS file greps sources; the reasoning case is a behaviour the Rust view shows directly.

use serde_json::json;

use crate::support::{all_text, host, mount, timeline};

/// ts: reasoning keeps its status and disclosure without a brain glyph
#[test]
fn reasoning_keeps_its_status_and_disclosure_without_a_brain_glyph() {
    let mut fake = host(json!([]));
    fake.snapshot.streaming_text = Some(String::new());
    fake.snapshot.streaming_reasoning = Some("Weighing the options.".into());
    fake.snapshot.timeline =
        Some(timeline(json!({ "version": 3, "generationId": "g", "status": "running", "startedAt": 1,
        "steps": [{ "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1, "updatedAt": 1 }] })));
    let mut h = mount(fake);
    let header = h
        .elements()
        .into_iter()
        .find(|e| e.role == "button" && e.label.as_deref() == Some("Thinking"))
        .expect("a reasoning disclosure named by its plain label");
    let key = header.key.clone().unwrap();
    // The active label shimmers; it never grows an ellipsis.
    let base = key.trim_end_matches("-header");
    assert!(h.by_key(&format!("{base}-label-shimmer")).is_some(), "the active label shimmers");
    assert!(!all_text(&h).contains("Thinking…"));
    // A disclosure with a chevron (no brain glyph): collapsed, then open.
    assert!(!h.a11y().to_string().contains("\"expanded\":true"));
    h.click(&key);
    let node = h.tree();
    let open =
        node.as_array().unwrap().iter().any(|n| {
            n["name"] == "Thinking" && n["states"].as_array().is_some_and(|s| s.iter().any(|x| x == "expanded"))
        });
    assert!(open, "the header reports it is expanded");
}
