//! port-of: main/services/design-canvas/bridge-source.test.ts

use aiden_design_canvas::canvas_store::protocol::DESIGN_BRIDGE_SOURCE;
use aiden_design_canvas::canvas_tools::bridge_source::design_bridge_source;
use aiden_design_core::bridge_messages::{DesignBridgeMessage, parse_design_bridge_message};
use aiden_design_core::inspect_values::{DesignElementBrief, DesignInspectSource, InspectReply};
use aiden_design_core::text_edit::DesignTextChange;
use aiden_json::json;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::js_dom::JsBridgePage;

const DEFAULT_URL: &str = "aiden-design://grant/design/page.html";

const HERO: &str = r#"<!doctype html><html><head><title>Hero</title></head><body>
  <main>
    <section data-aiden-src="design/hero.html:3"><h1>Ship   faster</h1><p>One</p><p>Two <b>bold</b></p></section>
    <section id="pricing" data-aiden-comment="c-old c-9"><h2>Pricing</h2><button aria-label="Buy now"></button></section>
  </main>
</body></html>"#;

const THEMED: &str = r#"<!doctype html><html data-theme="light" data-density="cozy" style="--accent: #111111"><head></head><body><p>Hi</p></body></html>"#;

const WORDS: &str = r#"<!doctype html><html><head></head><body>
  <h1 data-aiden-text="headline">Make <em>room</em> to play</h1>
  <button data-aiden-text="cta">Save</button><p data-aiden-text="cta">Save</p>
</body></html>"#;

const EDITABLE_PAGE: &str = r#"<!doctype html><html><head></head><body>
  <main data-aiden-src="design/page.html:1">
    <h1>Ship   faster</h1>
    <p>Two <b>bold</b> words</p>
  </main>
</body></html>"#;

fn page(html: &str) -> JsBridgePage {
    JsBridgePage::new(html, DEFAULT_URL, false)
}

fn page_at(html: &str, url: &str) -> JsBridgePage {
    JsBridgePage::new(html, url, false)
}

/// ts: a pick describes the element under the point: selector, text, tag, nearest stamp and comment id
#[test]
fn pick_describes_element_selector_text_tag_stamp_and_comment_id() {
    // Verify design_bridge_source() returns the real shipped 38.7 KB resources/design-bridge.js
    // and parses cleanly.
    assert_eq!(design_bridge_source(), DESIGN_BRIDGE_SOURCE);
    assert!(design_bridge_source().len() > 20_000, "expected full design-bridge.js bundle");
    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, design_bridge_source(), SourceType::mjs()).parse();
    assert!(parsed.diagnostics.is_empty(), "bridge JS errors: {:?}", parsed.diagnostics);

    let mut view = page(HERO);
    view.point_at(Some("section p:nth-of-type(2)"));
    view.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "r1", "x": 10, "y": 20 }), true);
    let sent = view.sent();
    let picked = sent.iter().find(|m| matches!(m, DesignBridgeMessage::Picked { .. })).unwrap();
    let DesignBridgeMessage::Picked { request_id, point, element } = picked else {
        panic!("expected picked");
    };
    assert_eq!(request_id, "r1");
    assert_eq!(*point, [10.0, 20.0]);
    let el = element.as_ref().unwrap();
    assert_eq!(el.tag, "p");
    assert_eq!(el.text, "Two bold");
    assert_eq!(el.source_path.as_deref(), Some("design/hero.html:3"));
    assert_eq!(el.comment_id, None);
    let matches = view.query_selector_all_texts(&el.selector);
    assert_eq!(matches.len(), 1, "the selector names one element: {}", el.selector);
    assert_eq!(matches[0], "Two bold");

    view.point_at(Some("#pricing button"));
    view.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "r2", "x": 1, "y": 1 }), true);
    let sent2 = view.sent();
    let DesignBridgeMessage::Picked { element: Some(btn), .. } = sent2.last().unwrap() else {
        panic!("expected picked button");
    };
    assert_eq!(btn.selector, "#pricing > button");
    assert_eq!(btn.text, "Buy now");
    assert_eq!(btn.comment_id.as_deref(), Some("c-old"));
    assert_eq!(btn.html.as_deref(), Some(r#"<button aria-label="Buy now"></button>"#));

    view.receive_message(
        &json!({ "type": "aiden-design:pick-at", "requestId": "r3", "x": 1, "y": 1, "wide": true }),
        true,
    );
    let sent3 = view.sent();
    let DesignBridgeMessage::Picked { element: Some(wide), .. } = sent3.last().unwrap() else {
        panic!("expected wide pick");
    };
    assert_eq!(wide.selector, "#pricing");
    assert_eq!(
        wide.html.as_deref(),
        Some(r#"<section id="pricing"><h2>Pricing</h2><button aria-label="Buy now"></button></section>"#)
    );

    let long_html =
        format!("<!doctype html><html><body><ul>{}</ul></body></html>", "<li>  An item   with words </li>".repeat(200));
    let mut long = page(&long_html);
    long.point_at(Some("ul"));
    long.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "r5", "x": 1, "y": 1 }), true);
    let long_sent = long.sent();
    let DesignBridgeMessage::Picked { element: Some(list), .. } = long_sent.last().unwrap() else {
        panic!("expected long pick");
    };
    let lh = list.html.as_deref().unwrap();
    assert!(lh.starts_with("<ul><li> An item with words </li>"));
    assert_eq!(lh.encode_utf16().count(), 1500);

    let emoji_html = format!("<!doctype html><html><body><ul><li>{}</li></ul></body></html>", "😀".repeat(1000));
    let mut emoji = page(&emoji_html);
    emoji.point_at(Some("ul"));
    emoji.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "r6", "x": 1, "y": 1 }), true);
    let emoji_sent = emoji.sent();
    let DesignBridgeMessage::Picked { element: Some(faces), .. } = emoji_sent.last().unwrap() else {
        panic!("expected emoji pick");
    };
    assert!(faces.html.as_deref().unwrap().ends_with("😀\u{2026}"));

    view.point_at(None);
    view.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "r4", "x": 1, "y": 1 }), true);
    let sent4 = view.sent();
    let DesignBridgeMessage::Picked { element: none, .. } = sent4.last().unwrap() else {
        panic!("expected null pick");
    };
    assert!(none.is_none());
}

/// ts: locate finds an element by its comment id first, else lists candidates with the selector match marked
#[test]
fn locate_finds_by_comment_id_then_candidates_with_selector_match() {
    let mut view = page(HERO);
    view.receive_message(
        &json!({
            "type": "aiden-design:locate",
            "requestId": "l1",
            "items": [
                { "commentId": "c-9", "selector": "nope", "text": "", "tag": "div" },
                { "commentId": "c-new", "selector": "main > section:nth-of-type(1) > h1", "text": "Ship faster", "tag": "h1" },
                { "commentId": "c-bad", "selector": "::not a selector((", "text": "Pricing", "tag": "h3" }
            ]
        }),
        true,
    );
    let sent = view.sent();
    let DesignBridgeMessage::Anchors { request_id, results } =
        sent.iter().find(|m| matches!(m, DesignBridgeMessage::Anchors { .. })).unwrap()
    else {
        panic!("expected anchors");
    };
    assert_eq!(request_id, "l1");
    assert_eq!(results.get("c-9").unwrap().by_id.as_ref().unwrap().selector, "#pricing");
    assert!(
        results
            .get("c-9")
            .unwrap()
            .by_id
            .as_ref()
            .unwrap()
            .html
            .as_deref()
            .unwrap()
            .starts_with(r#"<section id="pricing">"#)
    );

    let heading = results.get("c-new").unwrap();
    assert!(heading.by_id.is_none());
    let pairs: Vec<(&str, bool)> =
        heading.candidates.iter().map(|c| (c.element.tag.as_str(), c.selector_match)).collect();
    assert_eq!(pairs, vec![("h1", true)]);
    assert_eq!(heading.candidates[0].element.html.as_deref(), Some("<h1>Ship faster</h1>"));

    let bad = results.get("c-bad").unwrap();
    assert!(bad.candidates.iter().any(|c| c.element.tag == "h2" && c.element.text == "Pricing" && !c.selector_match));
    assert!(bad.candidates.iter().all(|c| c.element.text == "Pricing"));
    assert!(bad.candidates.iter().all(|c| c.element.html.is_none()));
}

/// ts: the hover outline and highlight are drawn inside the page and never picked
#[test]
fn hover_outline_and_highlight_drawn_inside_page_and_never_picked() {
    let mut view = page(HERO);
    view.point_at(Some("h1"));
    view.receive_message(&json!({ "type": "aiden-design:hover-at", "x": 5, "y": 5 }), true);
    assert_eq!(view.bridge_box_count(), 1);
    view.receive_message(&json!({ "type": "aiden-design:highlight", "commentId": "c-9" }), true);
    assert_eq!(view.bridge_box_count(), 2);
    view.point_at(Some("[data-aiden-bridge]"));
    view.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "r", "x": 5, "y": 5 }), true);
    let sent = view.sent();
    let DesignBridgeMessage::Picked { element, .. } = sent.last().unwrap() else {
        panic!("expected picked");
    };
    assert!(element.is_none(), "the outline itself is not an element of the design");
    view.receive_message(&json!({ "type": "aiden-design:highlight", "clear": true }), true);
    assert_eq!(view.bridge_box_count(), 0);
}

/// ts: the bridge answers only its parent
#[test]
fn bridge_answers_only_its_parent() {
    let mut view = page(HERO);
    view.point_at(Some("h1"));
    let before = view.sent().len();
    view.receive_message(&json!({ "type": "aiden-design:pick-at", "requestId": "x", "x": 1, "y": 1 }), false);
    view.receive_message(&json!({ "type": "aiden-design:locate", "requestId": "y", "items": [] }), false);
    assert_eq!(view.sent().len(), before);
}

/// ts: the canvas refuses malformed bridge messages
#[test]
fn canvas_refuses_malformed_bridge_messages() {
    assert_eq!(parse_design_bridge_message(Some(&json!({ "type": "aiden-design:ready", "docHeight": -1 }))), None);
    assert_eq!(parse_design_bridge_message(Some(&json!({ "type": "ready", "docHeight": 10 }))), None);
    assert_eq!(
        parse_design_bridge_message(Some(&json!({
            "type": "aiden-design:picked",
            "requestId": "r",
            "point": [1, 2],
            "element": { "selector": "a", "text": "", "tag": "<script>", "rect": { "x": 0, "y": 0, "w": 1, "h": 1 } }
        }))),
        None
    );
    let picked = parse_design_bridge_message(Some(&json!({
        "type": "aiden-design:picked",
        "requestId": "r",
        "point": [1, 2],
        "element": { "selector": "a", "text": "x".repeat(500), "tag": "a", "rect": { "x": 0, "y": 0, "w": 1, "h": 1 }, "sourcePath": "/etc/passwd:1" }
    })));
    let Some(DesignBridgeMessage::Picked { element: Some(el), .. }) = picked else {
        panic!("expected picked");
    };
    assert_eq!(el.text.len(), 200);
    assert_eq!(el.source_path, None);
}

/// ts: set-tweaks puts dark mode and the values on the root, and anything left out goes back to what the page had
#[test]
fn set_tweaks_applies_and_restores_root_values() {
    let mut view = page(THEMED);
    view.receive_message(
        &json!({
            "type": "aiden-design:set-tweaks",
            "dark": true,
            "vars": { "--accent": "#ff0055", "--radius": "12px" },
            "attrs": { "data-density": "compact", "data-promo": "false" }
        }),
        true,
    );
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("dark"));
    assert_eq!(view.root_color_scheme(), "dark");
    assert_eq!(view.root_style_var("--accent"), "#ff0055");
    assert_eq!(view.root_style_var("--radius"), "12px");
    assert_eq!(view.root_attr("data-density").as_deref(), Some("compact"));
    assert_eq!(view.root_attr("data-promo").as_deref(), Some("false"));

    view.receive_message(
        &json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": { "--radius": "4px" }, "attrs": {} }),
        true,
    );
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("light"));
    assert_eq!(view.root_style_var("--accent"), "#111111");
    assert_eq!(view.root_style_var("--radius"), "4px");
    assert_eq!(view.root_attr("data-density").as_deref(), Some("cozy"));
    assert_eq!(view.root_attr("data-promo"), None);

    view.receive_message(&json!({ "type": "aiden-design:set-tweaks", "dark": true, "vars": {}, "attrs": {} }), true);
    view.receive_message(&json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": {}, "attrs": {} }), true);
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("light"));
    assert_eq!(view.root_style_var("--radius"), "");
}

/// ts: set-tweaks takes only safe names and values, and only from the canvas
#[test]
fn set_tweaks_rejects_unsafe_names_values_and_non_parent() {
    let mut view = page(THEMED);
    view.receive_message(
        &json!({
            "type": "aiden-design:set-tweaks",
            "dark": false,
            "vars": { "--ok": "1", "color": "red", "--bad": "red; background: url(x)", "--open": "a /* b" },
            "attrs": { "onclick": "alert(1)", "data-x": "<b>", "data-y": "yes" }
        }),
        true,
    );
    assert_eq!(view.root_style_var("--ok"), "1");
    assert_eq!(view.root_style_var("--bad"), "");
    assert_eq!(view.root_style_var("--open"), "");
    assert_eq!(view.root_attr("onclick"), None);
    assert_eq!(view.root_attr("data-x"), None);
    assert_eq!(view.root_attr("data-y").as_deref(), Some("yes"));

    view.receive_message(&json!({ "type": "aiden-design:set-tweaks", "dark": true, "vars": {}, "attrs": {} }), false);
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("light"));
}

/// ts: the page's address carries the same state, applied before the page draws
#[test]
fn page_url_carries_tweak_state_applied_at_boot() {
    let state = url::form_urlencoded::byte_serialize(
        br##"{"vars":{"--accent":"#00aa00"},"attrs":{"data-density":"compact"}}"##,
    )
    .collect::<String>();
    let mut view = page_at(THEMED, &format!("{DEFAULT_URL}?v=2&aiden-dark=1&aiden-tweaks={state}"));
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("dark"));
    assert_eq!(view.root_style_var("--accent"), "#00aa00");
    assert_eq!(view.root_attr("data-density").as_deref(), Some("compact"));
    view.receive_message(&json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": {}, "attrs": {} }), true);
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("light"));
    assert_eq!(view.root_style_var("--accent"), "#111111");
}

/// ts: a page drawn on its own, as an export or an inspect draws it, still takes its look from its address
#[test]
fn standalone_page_takes_look_from_url_and_posts_nothing() {
    let state =
        url::form_urlencoded::byte_serialize(br##"{"vars":{"--accent":"#00aa00"},"attrs":{}}"##).collect::<String>();
    let view = JsBridgePage::new(THEMED, &format!("{DEFAULT_URL}?aiden-dark=1&aiden-tweaks={state}"), true);
    assert_eq!(view.root_attr("data-theme").as_deref(), Some("dark"));
    assert_eq!(view.root_style_var("--accent"), "#00aa00");
    assert!(view.sent().is_empty());
}

/// ts: a text tweak fills its marked elements and their own words come back when it goes
#[test]
fn text_tweak_fills_marked_elements_and_restores_original_markup() {
    let mut view = page(WORDS);
    view.receive_message(
        &json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": {}, "attrs": { "data-cta": "Book a call", "data-headline": "Hi" } }),
        true,
    );
    assert_eq!(view.text_content("h1"), "Hi");
    let ctas = view.query_selector_all_texts("[data-aiden-text=cta]");
    assert_eq!(ctas, vec!["Book a call", "Book a call"]);
    assert_eq!(view.root_attr("data-cta").as_deref(), Some("Book a call"));

    view.receive_message(
        &json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": {}, "attrs": { "data-headline": "Hi" } }),
        true,
    );
    assert_eq!(view.text_content("button"), "Save");

    view.receive_message(&json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": {}, "attrs": {} }), true);
    assert_eq!(view.inner_html("h1"), "Make <em>room</em> to play");

    view.receive_message(
        &json!({ "type": "aiden-design:set-tweaks", "dark": false, "vars": {}, "attrs": { "data-headline": "<b>x</b>" } }),
        true,
    );
    assert_eq!(view.text_content("h1"), "Make room to play");
}

/// ts: words in the address fill elements once the page has them
#[test]
fn words_in_address_fill_elements_on_dom_content_loaded() {
    let state = url::form_urlencoded::byte_serialize(br#"{"vars":{},"attrs":{"data-headline":"From the link"}}"#)
        .collect::<String>();
    let mut view = page_at(WORDS, &format!("{DEFAULT_URL}?aiden-tweaks={state}"));
    view.dispatch_dom_content_loaded();
    assert_eq!(view.text_content("h1"), "From the link");
}

/// ts: an action control reaches the page as an event, only with a plain id and only from the canvas
#[test]
fn action_control_dispatches_only_plain_id_from_parent() {
    let mut view = page(WORDS);
    view.receive_message(&json!({ "type": "aiden-design:tweak-action", "id": "replay" }), true);
    view.receive_message(&json!({ "type": "aiden-design:tweak-action", "id": "re play" }), true);
    view.receive_message(&json!({ "type": "aiden-design:tweak-action", "id": "replay" }), false);
    assert_eq!(view.action_events(), vec!["replay"]);
}

/// ts: a double-click edits an element's words only while the canvas allows it, and Enter reports each changed text
#[test]
fn double_click_edits_only_when_allowed_and_enter_reports_changes() {
    let mut view = page(EDITABLE_PAGE);
    view.dblclick("h1");
    assert_eq!(view.attr("h1", "contenteditable"), None);

    view.receive_message(&json!({ "type": "aiden-design:edit-enable", "on": true }), true);
    view.dblclick("h1");
    assert_eq!(view.attr("h1", "contenteditable").as_deref(), Some("true"));
    let sent1 = view.sent();
    let DesignBridgeMessage::EditStart { element } = sent1.last().unwrap() else {
        panic!("expected edit-start");
    };
    assert_eq!(element.tag, "h1");
    assert_eq!(element.source_path.as_deref(), Some("design/page.html:1"));

    view.set_first_text_data("h1", "Ship\u{00a0}sooner");
    view.set_attr("h1", "style", "");
    view.keydown("Enter");
    assert_eq!(view.attr("h1", "contenteditable"), None);
    let sent2 = view.sent();
    let DesignBridgeMessage::EditEnd { cancelled, plain, changes, .. } = sent2.last().unwrap() else {
        panic!("expected edit-end");
    };
    assert!(!cancelled);
    assert!(plain);
    assert_eq!(changes, &[DesignTextChange { before: "Ship   faster".to_owned(), after: "Ship sooner".to_owned() }]);
    assert_eq!(view.attr("h1", "style"), None);
}

/// ts: a bold word is edited with its paragraph, Esc puts the words back, and a new tag is not a plain change
#[test]
fn bold_word_edited_with_paragraph_esc_cancels_and_retag_not_plain() {
    let mut view = page(EDITABLE_PAGE);
    view.receive_message(&json!({ "type": "aiden-design:edit-enable", "on": true }), true);
    view.dblclick("p b");
    assert_eq!(view.attr("p", "contenteditable").as_deref(), Some("true"));
    view.set_text_content("p b", "loud");
    view.keydown("Escape");
    assert_eq!(view.inner_html("p"), "Two <b>bold</b> words");
    assert!(matches!(view.sent().last(), Some(DesignBridgeMessage::EditEnd { cancelled: true, .. })));

    view.dblclick("h1");
    view.receive_message(&json!({ "type": "aiden-design:edit-command", "command": "block", "value": "h2" }), true);
    view.receive_message(&json!({ "type": "aiden-design:edit-finish", "cancel": false }), true);
    let sent = view.sent();
    let DesignBridgeMessage::EditEnd { plain, changes, before_html, after_html, .. } = sent.last().unwrap() else {
        panic!("expected edit-end");
    };
    assert!(!plain);
    assert!(changes.is_empty());
    assert!(before_html.starts_with("<h1>"));
    assert_eq!(after_html, "<h2>Ship   faster</h2>");
    assert_eq!(view.attr("h2", "contenteditable"), None);
}

/// ts: leaving the page keeps an edit in progress
#[test]
fn leaving_page_finishes_and_keeps_edit_in_progress() {
    let mut view = page(EDITABLE_PAGE);
    view.receive_message(&json!({ "type": "aiden-design:edit-enable", "on": true }), true);
    view.dblclick("h1");
    view.set_text_content("h1", "Ship today");
    view.receive_message(&json!({ "type": "aiden-design:edit-enable", "on": false }), true);
    let sent = view.sent();
    let DesignBridgeMessage::EditEnd { changes, .. } = sent.last().unwrap() else {
        panic!("expected edit-end");
    };
    assert_eq!(changes, &[DesignTextChange { before: "Ship   faster".to_owned(), after: "Ship today".to_owned() }]);
    view.dblclick("h1");
    assert_eq!(view.attr("h1", "contenteditable"), None);
}

/// ts: the v1 bridge answers inspect-at on a design page, with its data-aiden-src stamp as the source
#[test]
fn v1_bridge_answers_inspect_at_step_and_measure() {
    let mut view = page(HERO);
    view.point_at(Some("section h1"));
    view.receive_message(&json!({ "type": "aiden-design:inspect-at", "requestId": "i1", "x": 1, "y": 1 }), true);
    let sent1 = view.sent();
    let DesignBridgeMessage::Inspect(InspectReply::Inspected { element: Some(el), .. }) =
        sent1.iter().find(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Inspected { .. }))).unwrap()
    else {
        panic!("expected inspected");
    };
    assert_eq!(el.tag, "h1");
    assert_eq!(el.text, "Ship faster");
    assert_eq!(
        el.source,
        Some(DesignInspectSource {
            component: None,
            owners: Vec::new(),
            path: Some("design/hero.html".to_owned()),
            line: Some(3),
            base: None,
        })
    );

    view.receive_message(&json!({ "type": "aiden-design:inspect-step", "requestId": "i2", "step": "next" }), true);
    let sent2 = view.sent();
    let inspected_list: Vec<_> =
        sent2.iter().filter(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Inspected { .. }))).collect();
    let DesignBridgeMessage::Inspect(InspectReply::Inspected { element: Some(next_el), .. }) =
        inspected_list.last().unwrap()
    else {
        panic!("expected stepped inspected");
    };
    assert_eq!(next_el.tag, "p");

    view.point_at(Some("section:nth-of-type(2)"));
    view.receive_message(&json!({ "type": "aiden-design:measure-at", "requestId": "m1", "x": 1, "y": 1 }), true);
    let sent3 = view.sent();
    let DesignBridgeMessage::Inspect(InspectReply::Measured { target, contains, .. }) =
        sent3.iter().find(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Measured { .. }))).unwrap()
    else {
        panic!("expected measured");
    };
    assert!(target.is_some());
    assert!(!contains);

    view.receive_message(&json!({ "type": "aiden-design:inspect-at", "requestId": "i3", "x": 1, "y": 1 }), false);
    let count = view
        .sent()
        .iter()
        .filter(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Inspected { .. })))
        .count();
    assert_eq!(count, 2, "only the parent is answered");
}

/// ts: 4c: the v1 bridge names a measure's target and an element's parent
#[test]
fn v1_bridge_names_measure_target_and_element_parent() {
    let mut view = page(HERO);
    view.point_at(Some("section h1"));
    view.receive_message(&json!({ "type": "aiden-design:inspect-at", "requestId": "i1", "x": 1, "y": 1 }), true);
    let sent1 = view.sent();
    let DesignBridgeMessage::Inspect(InspectReply::Inspected { element: Some(el), .. }) =
        sent1.iter().find(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Inspected { .. }))).unwrap()
    else {
        panic!("expected inspected");
    };
    assert_eq!(el.parent.as_ref().map(|p| p.tag.as_str()), Some("section"));
    assert!(el.parent_rect.is_some());

    view.point_at(Some("section:nth-of-type(2)"));
    view.receive_message(&json!({ "type": "aiden-design:measure-at", "requestId": "m1", "x": 1, "y": 1 }), true);
    let sent2 = view.sent();
    let DesignBridgeMessage::Inspect(InspectReply::Measured { element, .. }) =
        sent2.iter().find(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Measured { .. }))).unwrap()
    else {
        panic!("expected measured");
    };
    assert_eq!(
        element.as_ref(),
        Some(&DesignElementBrief {
            selector: "#pricing".to_owned(),
            tag: "section".to_owned(),
            text: "Pricing".to_owned(),
        })
    );
}

/// ts: the v1 bridge posts scroll once right after ready
#[test]
fn v1_bridge_posts_scroll_once_right_after_ready() {
    let mut view = page(HERO);
    view.dispatch_load();
    let sent = view.sent();
    let types: Vec<&str> = sent
        .iter()
        .map(|m| match m {
            DesignBridgeMessage::Ready { .. } => "ready",
            DesignBridgeMessage::Scroll { .. } => "scroll",
            _ => "other",
        })
        .collect();
    let ready_idx = types.iter().position(|&t| t == "ready").expect("ready was posted");
    assert_eq!(types.get(ready_idx + 1).copied(), Some("scroll"));
    assert_eq!(types.iter().filter(|&&t| t == "scroll").count(), 1);
}

/// ts: a file frame's inspected heading has no editable field (4b, S189)
#[test]
fn file_frame_inspected_heading_has_no_editable_field() {
    let mut view = page(HERO);
    view.point_at(Some("section h1"));
    view.receive_message(&json!({ "type": "aiden-design:inspect-at", "requestId": "i1", "x": 1, "y": 1 }), true);
    let sent = view.sent();
    let DesignBridgeMessage::Inspect(InspectReply::Inspected { element: Some(el), .. }) =
        sent.iter().find(|m| matches!(m, DesignBridgeMessage::Inspect(InspectReply::Inspected { .. }))).unwrap()
    else {
        panic!("expected inspected");
    };
    assert_eq!(el.tag, "h1");
    assert_eq!(el.editable, None);
}
