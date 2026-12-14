//! port-of: renderer/components/grabbed-element-chip.test.tsx
//!
//! `GrabbedElementChips mode="composer"` is the composer's chip list (`views::grabbed_chips`).
//! The hover timers run on the host clock (`FakeComposerHost.now`), which the tests advance like
//! `setTimeout`. `mode="transcript"` is a separate Rust view (`aiden_feature_transcript::grabbed_chip`),
//! so the text-only case's transcript half is ported in
//! `features/transcript/tests/parity/grabbed_element_chip.rs`.

use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{GRAB_POPOVER_CLOSE_DELAY_MS, GRAB_POPOVER_OPEN_DELAY_MS};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_rune_test::Harness;
use aiden_shared::browser_element_grab::{
    GrabbedElementContextV1, GrabbedElementSourceLocation, GrabbedElementsParseMode,
    format_grabbed_component_hierarchy, format_grabbed_source_location, grabbed_element_thumbnail_id,
    parse_grabbed_elements,
};
use pretty_assertions::assert_eq;

use super::{all_texts, mount, subtree_texts};

const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

/// `sampleReactElement(overrides)`: the TS sample as stored JSON, with `overrides` merged in
/// (a `null` override removes the field, like `undefined`).
fn sample_react_element(overrides: serde_json::Value) -> GrabbedElementContextV1 {
    let id = overrides.get("id").and_then(|v| v.as_str()).unwrap_or("el-hero").to_owned();
    let mut element = serde_json::json!({
        "version": 1,
        "id": id,
        "label": "<LandingHeroClient />",
        "framework": "react",
        "componentName": "LandingHeroClient",
        "componentStack": [
            { "name": "LandingHeroClient", "environment": "client", "source": { "filePath": "app/hero.tsx", "line": 42, "column": 5 } },
            { "name": "LandingPage", "environment": "server" },
            { "name": "Home" }
        ],
        "source": { "filePath": "app/hero.tsx", "line": 42, "column": 5, "symbolicated": true },
        "props": { "variant": "primary", "featured": true },
        "tagName": "section",
        "selector": "main > section.hero",
        "htmlSnippet": "<section class=\"hero\"><h1>Hello</h1></section>",
        "computedStyles": { "display": "flex", "gap": "16px" },
        "boundingBox": { "x": 24, "y": 120, "width": 800, "height": 320 },
        "pageUrl": "http://localhost:3000/",
        "pageTitle": "Landing",
        "thumbnailAttachmentId": grabbed_element_thumbnail_id(&id).unwrap(),
        "capturedAt": 1_700_000_000_000_i64,
    });
    for (key, value) in overrides.as_object().unwrap() {
        if value.is_null() {
            element.as_object_mut().unwrap().remove(key);
        } else {
            element[key] = value.clone();
        }
    }
    let value = aiden_json::parse(&serde_json::Value::Array(vec![element]).to_string()).unwrap();
    parse_grabbed_elements(Some(&value), GrabbedElementsParseMode::Stored).unwrap().unwrap().remove(0)
}

fn sample_thumbnail_attachment(element_id: &str) -> Attachment {
    Attachment {
        id: grabbed_element_thumbnail_id(element_id).unwrap(),
        name: "LandingHeroClient.png".into(),
        mime_type: "image/png".to_owned(),
        kind: AttachmentKind::Image,
        size: 68.0,
        data: Some(ONE_PIXEL_PNG_B64.to_owned()),
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: None,
        extra: Default::default(),
    }
}

/// `render(<GrabbedElementChips elements attachments onRemove mode="composer" />)`.
fn render(
    elements: Vec<GrabbedElementContextV1>,
    attachments: Vec<Attachment>,
    text_only: bool,
) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.text_only_model = text_only;
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    for attachment in &attachments {
        host.thumbnails.insert(attachment.id.clone(), cache.rgba(1, 1, vec![255u8; 4]));
    }
    host.state.grabbed_elements = elements;
    host.state.attachments = attachments;
    mount(host)
}

fn trigger_expanded(h: &Harness<FakeComposerHost>, name: &str) -> bool {
    super::states(h, "button", name).contains(&"expanded".to_owned())
}

/// `setTimeout`: the host clock moves on and the view redraws.
fn wait(h: &mut Harness<FakeComposerHost>, ms: i64) {
    h.update(|host, _| host.now += ms);
    h.advance(ms as f64);
}

/// The open popover's texts (`popover.textContent`).
fn popover_text(h: &Harness<FakeComposerHost>, id: &str) -> String {
    subtree_texts(h, &format!("grabbed-element-popover-{id}")).join(" ")
}

const TRIGGER: &str = "Inspect browser element <LandingHeroClient />";

/// ts: renders two sibling buttons per chip (zero nested interactive controls) and removes via inline ×
#[test]
fn renders_two_sibling_buttons_per_chip_zero_nested_interactive_controls_and_removes_via_inline() {
    let element = sample_react_element(serde_json::json!({}));
    let mut h = render(vec![element.clone()], vec![sample_thumbnail_attachment(&element.id)], false);

    let chip = h.by_key(&format!("grabbed-element-chip-{}", element.id)).expect("chip list item renders");
    assert_eq!(chip.info.role, "listitem");
    let trigger = h.by_role("button", TRIGGER).expect("trigger");
    let remove = h.by_role("button", "Remove <LandingHeroClient />").expect("remove");
    let inside = |outer: &aiden_rune_test::Node, inner: &aiden_rune_test::Node| {
        inner.info.path.starts_with(&format!("{}/", outer.info.path))
    };
    assert_eq!(inside(&trigger, &remove), false, "remove button is a sibling, not nested inside trigger");
    assert_eq!(inside(&remove, &trigger), false, "trigger is not nested inside remove button");

    h.click_node(&remove);
    h.settle();
    assert_eq!(h.state().state.grabbed_elements.len(), 0, "removed {}", element.id);
}

/// ts: hover previews after 250ms and closes after 140ms grace; clicking pins and expanding details auto-pins
#[test]
fn hover_previews_after_250ms_and_closes_after_140ms_grace_clicking_pins_and_expanding_details_auto_pins() {
    let element = sample_react_element(serde_json::json!({}));
    let mut h = render(vec![element.clone()], vec![sample_thumbnail_attachment(&element.id)], false);

    assert_eq!(trigger_expanded(&h, TRIGGER), false);

    // Hover preview opens after 250ms without pinning.
    h.hover("grabbed-element-trigger-el-hero");
    assert_eq!(trigger_expanded(&h, TRIGGER), false);

    wait(&mut h, GRAB_POPOVER_OPEN_DELAY_MS + 40);
    assert_eq!(trigger_expanded(&h, TRIGGER), true);
    let popover = h.by_key("grabbed-element-popover-el-hero").expect("popover renders on hover");
    assert_eq!(popover.info.role, "dialog");
    assert_eq!(h.state().state.grabbed_chip_pinned, false, "data-pinned false");
    assert_eq!(popover.info.label.as_deref(), Some("Included with your message"), "popover has an accessible name");
    let text = popover_text(&h, "el-hero");
    assert!(text.contains("Included with your message"), "{text}");
    assert!(text.contains("LandingHeroClient in LandingPage (Server) › Home"), "{text}");
    assert!(h.by_role("image", "<LandingHeroClient /> preview").is_some(), "cropped thumbnail renders inside popover");

    // Moving into popover and expanding details auto-pins so pointer leave keeps it open.
    h.hover("grabbed-element-popover-el-hero");
    // `[data-grabbed-element-details-toggle]`.
    let details_toggle = h.by_key("grabbed-element-chip-el-hero-details-toggle").expect("disclosure toggle renders");
    let closed_name = details_toggle.info.label.clone().unwrap();
    assert_eq!(super::states(&h, "button", &closed_name).contains(&"expanded".to_owned()), false);

    h.click_node(&details_toggle);
    let open_name = h.by_key("grabbed-element-chip-el-hero-details-toggle").unwrap().info.label.unwrap();
    assert!(super::states(&h, "button", &open_name).contains(&"expanded".to_owned()));
    assert_eq!(h.state().state.grabbed_chip_pinned, true, "expanding details auto-pins popover");
    let text = popover_text(&h, "el-hero");
    assert!(text.contains("app/hero.tsx:42:5"), "source location revealed: {text}");
    assert!(text.contains("main > section.hero"), "selector revealed: {text}");

    // Leaving the pinned popover does not close it after grace period.
    h.hover(aiden_feature_composer::COMPOSER_INPUT_KEY);
    wait(&mut h, GRAB_POPOVER_CLOSE_DELAY_MS + 40);
    assert_eq!(trigger_expanded(&h, TRIGGER), true, "pinned popover stays open after leave");

    // Clicking the trigger toggles the pinned popover closed.
    let trigger = h.by_role("button", TRIGGER).expect("trigger");
    h.click_node(&trigger);
    assert_eq!(trigger_expanded(&h, TRIGGER), false);
}

/// ts: unpinned hover popover closes after grace delay on pointer leave
#[test]
fn unpinned_hover_popover_closes_after_grace_delay_on_pointer_leave() {
    let element = sample_react_element(serde_json::json!({ "id": "el-leave" }));
    let mut h = render(vec![element], Vec::new(), false);

    h.hover("grabbed-element-trigger-el-leave");
    wait(&mut h, GRAB_POPOVER_OPEN_DELAY_MS + 40);
    assert_eq!(trigger_expanded(&h, TRIGGER), true);

    h.hover(aiden_feature_composer::COMPOSER_INPUT_KEY);
    wait(&mut h, GRAB_POPOVER_CLOSE_DELAY_MS + 40);
    assert_eq!(trigger_expanded(&h, TRIGGER), false);
}

/// ts: copy context auto-pins and writes deterministic prompt text to clipboard
#[test]
fn copy_context_auto_pins_and_writes_deterministic_prompt_text_to_clipboard() {
    let element = sample_react_element(serde_json::json!({ "id": "el-copy" }));
    let mut h = render(vec![element], Vec::new(), false);
    let clipboard = rune::clipboard::memory();
    h.rt.use_clipboard(&clipboard);

    h.hover("grabbed-element-trigger-el-copy");
    wait(&mut h, GRAB_POPOVER_OPEN_DELAY_MS + 40);
    let copy_button = h.by_role("button", "Copy element context").expect("copy button");
    h.click_node(&copy_button);
    h.settle();

    let written = clipboard.text().map(|t| t.to_string()).unwrap_or_default();
    assert!(!written.is_empty(), "one write");
    assert!(written.contains("<attached-browser-elements>"), "{written}");
    assert!(written.contains("LandingHeroClient"), "{written}");
    assert!(!written.contains("1700000000000"), "{written}");
    assert_eq!(h.state().state.grabbed_chip_pinned, true, "copying auto-pins popover");
}

/// ts: text-only models show non-blocking note in composer and popover; transcript mode is read-only
#[test]
fn text_only_models_show_non_blocking_note_in_composer_and_popover_transcript_mode_is_read_only() {
    // Composer half; the transcript half is in the transcript crate (see the module doc).
    let dom_element = sample_react_element(serde_json::json!({
        "id": "el-dom",
        "label": "img",
        "framework": "dom",
        "componentName": null,
        "componentStack": null,
        "source": null,
        "tagName": "img",
        "selector": "figure > img.hero-photo",
    }));
    let mut h = render(vec![dom_element], Vec::new(), true);
    // `[data-grabbed-elements-text-only-hint]` under the list.
    assert!(all_texts(&h).iter().any(|t| t == "Text context only for this model"));

    let trigger = h.by_role("button", "Inspect browser element img").expect("trigger");
    h.click_node(&trigger);
    // `[data-grabbed-element-text-only-note]` inside the popover.
    let text = popover_text(&h, "el-dom");
    assert!(text.contains("Text context only for this model"), "{text}");
    assert!(text.contains("figure > img.hero-photo"), "plain DOM shows Selector row: {text}");
}

/// ts: formatting helpers produce expected source location and hierarchy strings
#[test]
fn formatting_helpers_produce_expected_source_location_and_hierarchy_strings() {
    let loc = |file: &str, line: Option<u64>, column: Option<u64>| GrabbedElementSourceLocation {
        file_path: file.to_owned(),
        line,
        column,
        symbolicated: None,
    };
    assert_eq!(format_grabbed_source_location(&loc("src/App.tsx", Some(12), Some(3))), "src/App.tsx:12:3");
    assert_eq!(format_grabbed_source_location(&loc("src/App.tsx", Some(12), None)), "src/App.tsx:12");
    assert_eq!(format_grabbed_source_location(&loc("src/App.tsx", None, None)), "src/App.tsx");
    assert_eq!(
        format_grabbed_component_hierarchy(&sample_react_element(serde_json::json!({}))).as_deref(),
        Some("LandingHeroClient in LandingPage (Server) › Home")
    );
    assert_eq!(
        format_grabbed_component_hierarchy(&sample_react_element(
            serde_json::json!({ "componentStack": null, "componentName": "FallbackComp" })
        ))
        .as_deref(),
        Some("FallbackComp")
    );
    assert_eq!(
        format_grabbed_component_hierarchy(&sample_react_element(
            serde_json::json!({ "componentStack": null, "componentName": null })
        )),
        None
    );
}

/// ts: Escape closes an open inspection popover and returns focus to the chip trigger
#[test]
fn escape_closes_an_open_inspection_popover_and_returns_focus_to_the_chip_trigger() {
    let element = sample_react_element(serde_json::json!({ "id": "el-esc" }));
    let mut h = render(vec![element], Vec::new(), false);

    let trigger = h.by_role("button", TRIGGER).expect("trigger");
    h.click_node(&trigger);
    assert_eq!(trigger_expanded(&h, TRIGGER), true);

    let details_toggle = h.by_key("grabbed-element-chip-el-esc-details-toggle").expect("details toggle");
    h.focus(details_toggle.info.key.as_deref().unwrap());
    h.press("Escape");

    assert_eq!(trigger_expanded(&h, TRIGGER), false, "Escape dismisses popover");
    assert_eq!(
        h.focused().as_deref().map(|k| k.ends_with("grabbed-element-trigger-el-esc")),
        Some(true),
        "focus returns to chip trigger"
    );
}
