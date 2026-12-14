//! port-of: main/services/browser/snapshot-budget.test.ts

use std::collections::BTreeMap;

use aiden_browser::policies::{
    SNAPSHOT_LIMIT_TOTAL, SnapshotOmittedFailures, bound_browser_snapshot, browser_snapshot_text_characters,
};
use aiden_browser::types::{
    BrowserAppearance, BrowserBounds, BrowserDiagnostic, BrowserElement, BrowserHeldForPerson, BrowserHoldReason,
    BrowserImage, BrowserSnapshot, BrowserTab, BrowserViewport,
};
use serde_json::json;

fn sample_snapshot() -> BrowserSnapshot {
    BrowserSnapshot {
        tab: BrowserTab {
            id: "tab".to_owned(),
            workspace_id: "workspace".to_owned(),
            profile_id: "default".to_owned(),
            presentation_chat_id: None,
            selected_in_chat: None,
            url: "https://example.com/page".to_owned(),
            title: "Example".to_owned(),
            favicon: None,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            error: None,
            crashed: false,
            audible: false,
            muted: false,
            viewport: BrowserViewport::default(),
            appearance: BrowserAppearance::System,
            zoom: 1.0,
            recording: false,
            agent_controlling: false,
            floating: false,
            picture_in_picture: None,
            visible: None,
            grabbing: None,
            held_for_person: None,
        },
        text: "Save your changes".to_owned(),
        elements: vec![BrowserElement {
            ref_id: "1-0".to_owned(),
            tag: "button".to_owned(),
            role: Some("button".to_owned()),
            text: "Save".to_owned(),
            selector: "internal:role=button[name=\"Save\"i]".to_owned(),
            bounds: BrowserBounds { x: 10.0, y: 20.0, width: 100.0, height: 30.0 },
            attributes: Some(BTreeMap::new()),
            source: None,
        }],
        diagnostics: vec![],
        console_entries: None,
        network_entries: None,
        action_timeline: None,
        accessibility_tree: None,
        image: None,
        image_note: None,
    }
}

/// ts: small snapshots preserve URL, title, whole locators, current image and original journal input
#[test]
fn small_snapshots_preserve_url_title_whole_locators_current_image_and_original_journal_input() {
    let mut original = sample_snapshot();
    original.image = Some(BrowserImage {
        data: "current-image".to_owned(),
        mime_type: "image/png".to_owned(),
        width: 100,
        height: 200,
    });
    let serialized = serde_json::to_string(&original).unwrap();
    let result = bound_browser_snapshot(&original);
    assert_eq!(result.snapshot.tab.url, original.tab.url);
    assert_eq!(result.snapshot.tab.title, original.tab.title);
    assert_eq!(result.snapshot.elements, original.elements);
    assert_eq!(result.snapshot.image, original.image);
    assert_eq!(serde_json::to_string(&original).unwrap(), serialized);
    let chars = browser_snapshot_text_characters(&result.snapshot);
    assert_eq!(result.context_budget.serialized_characters, chars);
    assert_eq!(result.context_budget.estimated_tokens, chars.div_ceil(4));
}

/// ts: large snapshots have a measured total text budget including escaped strings and omission metadata
#[test]
fn large_snapshots_have_a_measured_total_text_budget_including_escaped_strings_and_omission_metadata() {
    let mut original = sample_snapshot();
    original.text = "\"\\\n".repeat(10_000);
    original.tab.favicon = Some(format!("data:image/png;base64,{}", "a".repeat(100_000)));
    original.elements = (0..200)
        .map(|i| {
            let mut attrs = BTreeMap::new();
            attrs.insert("aria-label".to_owned(), "A useful label".repeat(100));
            attrs.insert("data-testid".to_owned(), format!("control-{i}"));
            attrs.insert("style:background-image".to_owned(), "discard duplicate styling".repeat(1000));
            BrowserElement {
                ref_id: format!("1-{i}"),
                tag: "button".to_owned(),
                role: Some("button".to_owned()),
                text: "Long element text ".repeat(300),
                selector: format!("#control-{i}"),
                bounds: BrowserBounds { x: 10.0, y: 20.0, width: 100.0, height: 30.0 },
                attributes: Some(attrs),
                source: None,
            }
        })
        .collect();
    original.diagnostics = (0..200)
        .map(|i| BrowserDiagnostic {
            level: "info".to_owned(),
            message: format!("message-{i}{}", "x".repeat(4_000)),
            timestamp: i as i64,
        })
        .collect();
    original.console_entries = Some(original.diagnostics.iter().map(|d| serde_json::to_value(d).unwrap()).collect());
    original.network_entries = Some(
        (0..200)
            .map(|i| json!({ "status": 200, "url": format!("https://example.com/{i}/{}", "x".repeat(3_000)), "timestamp": i }))
            .collect(),
    );
    original.action_timeline = Some(
        (0..200)
            .map(|i| json!({ "id": format!("action-{i}"), "action": "click", "status": "succeeded", "startedAt": i, "completedAt": i + 1, "duplicatedPayload": "x".repeat(10_000) }))
            .collect(),
    );
    original.accessibility_tree = Some(json!({
        "nodes": (0..1000).map(|i| json!({
            "nodeId": format!("{i}"),
            "role": { "value": "button", "sources": ["duplicate".repeat(1000)] },
            "name": { "value": format!("Button-{i}{}", "long".repeat(200)), "sources": ["duplicate".repeat(1000)] },
            "backendDOMNodeId": i,
            "ignored": false,
            "properties": [{ "name": "focused", "value": { "value": i == 999 } }]
        })).collect::<Vec<_>>()
    }));
    let before = serde_json::to_string(&original).unwrap();
    let result = bound_browser_snapshot(&original);
    let chars = browser_snapshot_text_characters(&result.snapshot);
    assert!(chars <= SNAPSHOT_LIMIT_TOTAL, "chars={chars}");
    assert!(result.context_budget.estimated_tokens <= 8_000);
    assert_eq!(result.context_budget.serialized_characters, chars);
    assert!(result.context_budget.omitted.elements > 0);
    assert!(result.context_budget.omitted.accessibility_nodes > 0);
    assert!(result.context_budget.truncated_strings > 0);
    assert_eq!(result.context_budget.duplicate_console_entries, 200);
    assert!(result.snapshot.console_entries.is_none());
    assert!(result.snapshot.tab.favicon.is_none());
    let control = regex::Regex::new(r"^#control-\d+$").unwrap();
    assert!(result.snapshot.elements.iter().all(|e| control.is_match(&e.selector)));
    assert_eq!(serde_json::to_string(&original).unwrap(), before);
    assert!(chars < before.len() / 50);
}

/// ts: old sole failures survive newer successes in diagnostics, network and action outcomes
#[test]
fn old_sole_failures_survive_newer_successes_in_diagnostics_network_and_action_outcomes() {
    let mut original = sample_snapshot();
    original.tab.error = Some("The page failed to load".to_owned());
    let mut diags = vec![BrowserDiagnostic {
        level: "error".to_owned(),
        message: "Only login failure evidence".to_owned(),
        timestamp: 1,
    }];
    for i in 0..199 {
        diags.push(BrowserDiagnostic {
            level: "info".to_owned(),
            message: format!("noise {i} {}", "x".repeat(1000)),
            timestamp: (i + 2) as i64,
        });
    }
    original.diagnostics = diags;
    let mut net = vec![
        json!({ "url": "https://example.com/login", "status": 401, "timestamp": 1 }),
        json!({ "url": "https://example.com/disconnected", "failed": true, "timestamp": 1 }),
    ];
    for i in 0..199 {
        net.push(json!({ "url": format!("https://example.com/asset/{i}"), "status": 200, "timestamp": i + 2 }));
    }
    original.network_entries = Some(net);
    let mut acts = vec![
        json!({ "id": "failed-click", "action": "click", "status": "failed", "error": "Element is covered", "startedAt": 1 }),
    ];
    for i in 0..199 {
        acts.push(
            json!({ "id": format!("later-{i}"), "action": "snapshot", "status": "succeeded", "startedAt": i + 2 }),
        );
    }
    original.action_timeline = Some(acts);
    let result = bound_browser_snapshot(&original);
    assert_eq!(result.snapshot.tab.error, original.tab.error);
    assert!(result.snapshot.diagnostics.iter().any(|d| d.message == "Only login failure evidence"));
    assert!(
        result
            .snapshot
            .network_entries
            .as_ref()
            .unwrap()
            .iter()
            .any(|e| e.get("status").and_then(|v| v.as_u64()) == Some(401))
    );
    assert!(
        result
            .snapshot
            .network_entries
            .as_ref()
            .unwrap()
            .iter()
            .any(|e| e.get("failed").and_then(|v| v.as_bool()) == Some(true))
    );
    assert!(
        result
            .snapshot
            .action_timeline
            .as_ref()
            .unwrap()
            .iter()
            .any(|e| e.get("error").and_then(|v| v.as_str()) == Some("Element is covered"))
    );
    assert_eq!(
        result.context_budget.omitted_failures,
        SnapshotOmittedFailures { diagnostics: 0, console_entries: 0, network_entries: 0, actions: 0 }
    );
}

/// ts: accessibility projection keeps alerts and focused state while removing duplicate static page text
#[test]
fn accessibility_projection_keeps_alerts_and_focused_state_while_removing_duplicate_static_page_text() {
    let mut original = sample_snapshot();
    original.accessibility_tree = Some(json!({
        "nodes": [
            { "nodeId": "static", "role": { "value": "StaticText" }, "name": { "value": "Save your changes" } },
            { "nodeId": "hidden", "role": { "value": "button" }, "name": { "value": "Hidden" }, "ignored": true },
            { "nodeId": "alert", "backendDOMNodeId": 3, "role": { "value": "alert" }, "name": { "value": "Payment failed" } },
            { "nodeId": "focused", "parentId": "root", "role": { "value": "textbox" }, "name": { "value": "Card number" }, "properties": [{ "name": "focused", "value": { "value": true } }, { "name": "disabled", "value": { "value": false } }] }
        ]
    }));
    let result = bound_browser_snapshot(&original);
    let nodes = result.snapshot.accessibility_tree.as_ref().unwrap()["nodes"].as_array().unwrap();
    let ids: Vec<&str> = nodes.iter().map(|n| n["nodeId"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["alert", "focused"]);
    assert_eq!(nodes[0]["name"].as_str(), Some("Payment failed"));
    assert_eq!(
        nodes[1]["properties"],
        json!([{ "name": "focused", "value": true }, { "name": "disabled", "value": false }])
    );
    assert_eq!(result.context_budget.omitted.accessibility_nodes, 2);
}

/// ts: oversized locators are omitted whole and a later useful locator still fits
#[test]
fn oversized_locators_are_omitted_whole_and_a_later_useful_locator_still_fits() {
    let mut original = sample_snapshot();
    let usable = original.elements[0].clone();
    let mut huge = usable.clone();
    huge.ref_id = "huge".to_owned();
    huge.selector = format!("#{}", "x".repeat(50_000));
    original.elements = vec![huge, usable.clone()];
    let result = bound_browser_snapshot(&original);
    let selectors: Vec<&str> = result.snapshot.elements.iter().map(|e| e.selector.as_str()).collect();
    assert_eq!(selectors, vec![usable.selector.as_str()]);
    assert_eq!(result.context_budget.omitted.elements, 1);
}

/// ts: a Bot snapshot keeps the field's autocomplete, its hold and why its image is missing
#[test]
fn a_bot_snapshot_keeps_the_fields_autocomplete_its_hold_and_why_its_image_is_missing() {
    let mut original = sample_snapshot();
    original.tab.held_for_person = Some(BrowserHeldForPerson { reason: BrowserHoldReason::SignIn });
    original.image_note =
        Some("The screenshot was left out: the page changed while it was captured. Take another snapshot.".to_owned());
    let mut attrs = BTreeMap::new();
    attrs.insert("autocomplete".to_owned(), "one-time-code".to_owned());
    attrs.insert("type".to_owned(), "text".to_owned());
    attrs.insert("value".to_owned(), "482913".to_owned());
    original.elements[0].tag = "input".to_owned();
    original.elements[0].attributes = Some(attrs);
    let result = bound_browser_snapshot(&original);
    let mut expected_attrs = BTreeMap::new();
    expected_attrs.insert("autocomplete".to_owned(), "one-time-code".to_owned());
    expected_attrs.insert("type".to_owned(), "text".to_owned());
    assert_eq!(result.snapshot.elements[0].attributes, Some(expected_attrs));
    assert_eq!(result.snapshot.tab.held_for_person, Some(BrowserHeldForPerson { reason: BrowserHoldReason::SignIn }));
    assert_eq!(result.snapshot.image_note, original.image_note);
    assert!(result.snapshot.image.is_none());
}
