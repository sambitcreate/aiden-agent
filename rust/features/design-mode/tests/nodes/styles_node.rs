//! port-of: renderer/design/nodes/styles-node.test.tsx

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_core::design_tokens::AppCssVar;
use aiden_design_core::element_chips::DesignChip;
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::nodes::shared::{ElementChipStore, FontMeasurer, FrameEvent};
use aiden_feature_design_mode::nodes::styles_node::{
    ComponentCardActivation, DesignSystemRead, LiveAppFrameRef, LiveCssVars, LiveVarsRequest,
    STYLES_COMPOSER_TARGET_KEY, StylesFrameState, StylesNodePort, first_live_app_frame,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use crate::{all_texts, subtree_texts, test_styles_frame_view};

#[derive(Default)]
struct TestStylesPort {
    entered: RefCell<Vec<String>>,
    left: RefCell<Vec<String>>,
    removed: RefCell<Vec<String>>,
    refresh_reads: Cell<usize>,
    design_system_requests: RefCell<Vec<(String, String)>>,
    live_vars_requests: RefCell<Vec<LiveVarsRequest>>,
    activations: RefCell<Vec<ComponentCardActivation>>,
    point_used: RefCell<Vec<String>>,
    leaked_keys: RefCell<Vec<String>>,
}

impl StylesNodePort for TestStylesPort {
    fn on_enter(&self, frame_id: &str) {
        self.entered.borrow_mut().push(frame_id.to_owned());
    }
    fn on_leave(&self, frame_id: &str) {
        self.left.borrow_mut().push(frame_id.to_owned());
    }
    fn on_remove(&self, frame_id: &str) {
        self.removed.borrow_mut().push(frame_id.to_owned());
    }
    fn on_refresh_read(&self) {
        self.refresh_reads.set(self.refresh_reads.get() + 1);
    }
    fn on_design_system_request(&self, chat_id: &str, app_root: &str) {
        self.design_system_requests.borrow_mut().push((chat_id.to_owned(), app_root.to_owned()));
    }
    fn on_live_vars_request(&self, req: LiveVarsRequest) {
        self.live_vars_requests.borrow_mut().push(req);
    }
    fn on_activate_component_ref(&self, activation: ComponentCardActivation) {
        self.activations.borrow_mut().push(activation);
    }
    fn on_point_used(&self, point: &str) {
        self.point_used.borrow_mut().push(point.to_owned());
    }
    fn on_leaked_key(&self, key: &str) {
        self.leaked_keys.borrow_mut().push(key.to_owned());
    }
}

struct InterFontMeasurer;

impl FontMeasurer for InterFontMeasurer {
    fn measure(&mut self, font: &str, _text: &str) -> Result<f64, String> {
        Ok(if font.contains("\"Inter\"") { 101.0 } else { 100.0 })
    }
}

fn styles_frame() -> DesignFrame {
    let mut f = DesignFrame::new("styles-1", DesignFrameKind::Styles, "Web", "page-1");
    f.app_root = Some("web".to_owned());
    f.w = 960.0;
    f.h = 720.0;
    f.created_by = DesignAuthor::Person;
    f
}

fn json_val(v: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or_else(|err| panic!("valid json: {err}"))
}

fn ok_reply(overrides: serde_json::Value) -> aiden_json::Value {
    let mut base = serde_json::json!({
        "status": "ok",
        "appRoot": "web",
        "path": "web/DESIGN.md",
        "hash": "h1",
        "summary": { "errors": 2, "warnings": 1, "infos": 0 },
        "tokens": [
            { "path": "colors.primary", "kind": "color", "value": "#1A1C1E" },
            { "path": "colors.overlay", "kind": "color", "value": "#11223380" },
            { "path": "colors.light.surface", "kind": "color", "value": "#ffffff" },
            { "path": "colors.dark.surface", "kind": "color", "value": "#000000" },
            { "path": "typography.body", "kind": "typography", "value": "16px Inter", "parts": { "fontFamily": "Inter", "fontSize": "16px", "fontWeight": "400", "lineHeight": "1.5" } },
            { "path": "typography.mono", "kind": "typography", "value": "14px Fancy", "parts": { "fontFamily": "Fancy Grotesk", "fontSize": "14px" } },
            { "path": "typography.evil", "kind": "typography", "value": "12px x", "parts": { "fontFamily": "x; color: red", "fontSize": "12px" } },
            { "path": "typography.plain", "kind": "typography", "value": "18px", "parts": { "fontSize": "18px" } },
            { "path": "rounded.md", "kind": "dimension", "value": "0.5rem" },
            { "path": "spacing.lg", "kind": "dimension", "value": "24px" }
        ],
        "components": [
            {
                "name": "button-primary",
                "properties": [
                    { "name": "backgroundColor", "kind": "color", "value": "#1A1C1E" },
                    { "name": "textColor", "kind": "unresolved", "value": "{colors.missing}" }
                ]
            }
        ],
        "prose": {
            "overview": [{ "type": "p", "text": "Calm and <script>alert(1)</script> quiet." }],
            "dosAndDonts": [{ "type": "li", "text": "Do keep contrast high." }]
        },
        "findings": [
            { "severity": "error", "rule": "broken-ref", "path": "components.button-primary.textColor", "message": "Reference {colors.missing} not found." },
            { "severity": "warning", "rule": "contrast", "message": "Low contrast." }
        ]
    });
    if let (Some(dst), Some(src)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    json_val(base)
}

fn missing_reply() -> aiden_json::Value {
    json_val(serde_json::json!({ "status": "missing", "appRoot": "web", "target": "web/DESIGN.md" }))
}

fn sample_refs() -> serde_json::Value {
    serde_json::json!([
        { "file": "src/components/Button.canvas.tsx", "exportName": "Primary", "componentName": "button-primary", "status": "ok" },
        { "file": "src/components/Missing.canvas.tsx", "componentName": "Missing", "status": "missing" },
        { "file": "src/components/Secret.canvas.tsx", "componentName": "Secret", "status": "unreadable" },
        { "file": "src/components/Card.canvas.tsx", "componentName": "Card", "status": "ok" }
    ])
}

fn make_state_with_port(reply: aiden_json::Value) -> (StylesFrameState, Rc<TestStylesPort>) {
    let port = Rc::new(TestStylesPort::default());
    let mut s = StylesFrameState::with_chips_and_port(
        styles_frame(),
        DesignSystemRead::Ready(reply),
        ElementChipStore::new(),
        port.clone(),
    );
    s.set_font_measurer(InterFontMeasurer);
    (s, port)
}

fn make_state(reply: aiden_json::Value) -> StylesFrameState {
    make_state_with_port(reply).0
}

fn mount_styles(state: StylesFrameState) -> Harness<StylesFrameState> {
    Harness::mount(state, test_styles_frame_view, (1000.0, 1800.0), false)
}

fn peek_chips(store: &ElementChipStore, chat_id: &str) -> Vec<DesignChip> {
    store.peek(chat_id).map(|p| p.chips).unwrap_or_default()
}

fn region_buttons(h: &Harness<StylesFrameState>) -> Vec<aiden_rune_test::Node> {
    let Some(reg) = h.by_role("region", "Styles for Web") else { return Vec::new() };
    let prefix = format!("{}/", reg.info.path);
    h.all_by_role("button").into_iter().filter(|b| b.info.path.starts_with(&prefix)).collect()
}

/// ts: an ok reply draws the sections in order with headings, and an empty class is one line
#[test]
fn an_ok_reply_draws_the_sections_in_order_with_headings_and_an_empty_class_is_one_line() {
    let reply = ok_reply(serde_json::json!({
        "tokens": [{ "path": "colors.primary", "kind": "color", "value": "#1A1C1E" }],
        "components": [],
        "prose": {},
        "findings": []
    }));
    let h = mount_styles(make_state(reply));
    let reg = h.by_role("region", "Styles for Web").expect("region");
    let prefix = format!("{}/", reg.info.path);
    let headings: Vec<String> = h
        .all_by_role("heading")
        .into_iter()
        .filter(|n| n.info.path.starts_with(&prefix))
        .filter_map(|n| n.name().map(str::to_owned))
        .collect();
    assert_eq!(headings, vec!["Colors", "Typography", "Rounded", "Spacing", "Components", "Guidance", "Findings"]);
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "No spacing tokens in DESIGN.md."));
    assert!(texts.iter().any(|t| t == "No typography tokens in DESIGN.md."));
    assert!(texts.iter().any(|t| t == "No findings."));
}

/// ts: the header shows the DESIGN.md path and the lint counts in words
#[test]
fn the_header_shows_the_design_md_path_and_the_lint_counts_in_words() {
    let h = mount_styles(make_state(ok_reply(serde_json::json!({}))));
    let header_text = subtree_texts(&h, "styles-frame-styles-1-chrome").join(" ");
    assert!(header_text.contains("web/DESIGN.md"), "{header_text}");
    assert!(header_text.contains("2 errors, 1 warning"), "{header_text}");
}

/// ts: light and dark colours sit side by side under Light and Dark
#[test]
fn light_and_dark_colours_sit_side_by_side_under_light_and_dark() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.entered = true;
    let h = mount_styles(s);
    let light = h.by_role("button", "Change colors.light.surface, #ffffff").expect("light button");
    let dark = h.by_role("button", "Change colors.dark.surface, #000000").expect("dark button");
    let row = h.by_key("styles-scheme-row-surface").expect("scheme row");
    let prefix = format!("{}/", row.info.path);
    assert!(light.info.path.starts_with(&prefix), "light sits in the scheme row");
    assert!(dark.info.path.starts_with(&prefix), "dark sits beside light");
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "Light"));
    assert!(texts.iter().any(|t| t == "Dark"));
}

/// ts: a type level is set in its family, size, weight and line height; an uninstalled family says Not installed here; a refused family says Can't show this font family and the row has no font-family style
#[test]
fn type_level_family_size_weight_line_height_uninstalled_and_refused_family() {
    let h = mount_styles(make_state(ok_reply(serde_json::json!({}))));
    let styles = h.state().type_sample_styles();
    let find = |tok: &str| styles.iter().find(|s| s.token == tok).expect("type level").clone();

    let body = find("typography.body");
    assert_eq!(body.font_family.as_deref(), Some("\"Inter\""));
    assert_eq!(body.font_size_px, Some(16.0));
    assert_eq!(body.font_weight.as_deref(), Some("400"));
    assert_eq!(body.line_height_px, Some(24.0));
    assert_eq!(body.note, None);

    let mono_text = subtree_texts(&h, "styles-type-level-typography.mono").join(" ");
    assert!(mono_text.contains("Not installed here"), "{mono_text}");
    let body_text = subtree_texts(&h, "styles-type-level-typography.body").join(" ");
    assert!(!body_text.contains("Not installed here"), "{body_text}");

    let evil = find("typography.evil");
    assert_eq!(evil.font_family, None, "a refused family is never set");
    assert_eq!(evil.note.as_deref(), Some("Can't show this font family"));
    let evil_text = subtree_texts(&h, "styles-type-level-typography.evil").join(" ");
    assert!(evil_text.contains("Can't show this font family"), "{evil_text}");

    let plain = find("typography.plain");
    assert_eq!(plain.note, None, "a level with no family says nothing about fonts");
    let plain_text = subtree_texts(&h, "styles-type-level-typography.plain").join(" ");
    assert!(!plain_text.contains("Not installed here") && !plain_text.contains("Can't show"));
}

/// ts: a colour with alpha says so in its name; an opaque one doesn't
#[test]
fn a_colour_with_alpha_says_so_in_its_name_an_opaque_one_doesnt() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.entered = true;
    let h = mount_styles(s);
    assert!(h.by_role("button", "Change colors.overlay, #11223380, with alpha").is_some());
    assert!(h.by_role("button", "Change colors.primary, #1a1c1e").is_some());
}

/// ts: prose renders as text: a <script> in it is visible text and no element
#[test]
fn prose_renders_as_text_a_script_in_it_is_visible_text_and_no_element() {
    let h = mount_styles(make_state(ok_reply(serde_json::json!({}))));
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "Calm and <script>alert(1)</script> quiet."));
    assert!(h.by_role("heading", "Overview").is_some());
    assert!(h.by_role("heading", "Do's and Don'ts").is_some());
}

/// ts: findings show severity in words
#[test]
fn findings_show_severity_in_words() {
    let h = mount_styles(make_state(ok_reply(serde_json::json!({}))));
    let text = subtree_texts(&h, "styles-styles-1-section-Findings").join(" ");
    assert!(text.contains("Error"), "{text}");
    assert!(text.contains("Warning"), "{text}");
    assert!(text.contains("broken-ref"), "{text}");
    assert!(text.contains("Reference {colors.missing} not found."), "{text}");
}

/// ts: a too-large status shows its status words and no tokens
#[test]
fn a_too_large_status_shows_its_status_words_and_no_tokens() {
    let mut s = make_state(json_val(serde_json::json!({
        "status": "too-large",
        "appRoot": "web",
        "path": "web/DESIGN.md",
        "findings": []
    })));
    s.entered = true;
    let h = mount_styles(s);
    assert!(all_texts(&h).iter().any(|t| t == "This DESIGN.md is over 64 KiB, so it isn't checked."));
    assert!(h.by_role("heading", "Colors").is_none());
    assert_eq!(region_buttons(&h).len(), 0);
}

/// ts: a status this build doesn't know shows the fallback words
#[test]
fn a_status_this_build_doesnt_know_shows_the_fallback_words() {
    let h = mount_styles(make_state(json_val(serde_json::json!({
        "status": "from-the-future",
        "appRoot": "web"
    }))));
    assert!(all_texts(&h).iter().any(|t| t == "This DESIGN.md can't be shown right now."));
}

/// ts: missing with a live frame of the app root shows its variables, --spacing as unit and --font-sans as text, and the frame's title from the document
#[test]
fn missing_with_a_live_frame_of_the_app_root_shows_its_variables_and_frame_title() {
    let (mut s, port) = make_state_with_port(missing_reply());
    s.set_live_frame(Some(LiveAppFrameRef { frame_id: "app-1".to_owned(), title: "Pricing".to_owned() }));
    assert_eq!(port.live_vars_requests.borrow().len(), 1);
    assert_eq!(port.live_vars_requests.borrow()[0].frame_id, "app-1");
    let generation = port.live_vars_requests.borrow()[0].generation;
    s.resolve_live_vars(
        generation,
        Some(LiveCssVars {
            vars: vec![
                AppCssVar { name: "--color-primary".to_owned(), value: "#1a1c1e".to_owned() },
                AppCssVar { name: "--spacing".to_owned(), value: "0.25rem".to_owned() },
                AppCssVar { name: "--font-sans".to_owned(), value: "Inter, sans-serif".to_owned() },
                AppCssVar { name: "--whatever".to_owned(), value: "calc(1px + 2px)".to_owned() },
            ],
            root_font_size: 16.0,
        }),
    );
    let h = mount_styles(s);
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "From the running app's CSS variables (Pricing)"));
    assert!(texts.iter().any(|t| t == "--font-sans: Inter"));
    assert!(texts.iter().any(|t| t == "#1a1c1e"));
    assert!(texts.iter().any(|t| t == "unit"));
    assert!(texts.iter().any(|t| t == "4px"));
    assert!(texts.iter().any(|t| t == "and 1 other variable"));
}

/// ts: with two live frames of that root, the higher one on the page is used
#[test]
fn with_two_live_frames_of_that_root_the_higher_one_on_the_page_is_used() {
    let mk_app = |id: &str, x: f64, y: f64, title: &str, root: &str, page_id: &str| {
        let mut f = DesignFrame::new(id, DesignFrameKind::App, title, page_id);
        f.x = x;
        f.y = y;
        f.w = 400.0;
        f.h = 300.0;
        f.app_root = Some(root.to_owned());
        f.route = Some("/".to_owned());
        f
    };
    let frames = vec![
        mk_app("low", 0.0, 500.0, "Low", "web", "page-1"),
        mk_app("high", 600.0, 100.0, "High", "web", "page-1"),
        mk_app("other-root", 0.0, 0.0, "Admin", "admin", "page-1"),
        mk_app("not-live", 0.0, 50.0, "Asleep", "web", "page-1"),
        mk_app("other-page", 0.0, 0.0, "Elsewhere", "web", "page-2"),
    ];
    let live: HashSet<String> = ["low", "high", "other-root", "other-page"].into_iter().map(str::to_owned).collect();
    assert_eq!(
        first_live_app_frame(&frames, "page-1", &live, "web"),
        Some(LiveAppFrameRef { frame_id: "high".to_owned(), title: "High".to_owned() })
    );
    assert_eq!(first_live_app_frame(&frames, "page-1", &HashSet::new(), "web"), None);
}

/// ts: missing with no live frame says to start the app
#[test]
fn missing_with_no_live_frame_says_to_start_the_app() {
    let h = mount_styles(make_state(missing_reply()));
    assert!(all_texts(&h).iter().any(|t| t == "Start the app and show one of its pages to see its CSS variables."));
}

/// ts: Draft DESIGN.md shows only for missing
#[test]
fn draft_design_md_shows_only_for_missing() {
    let mut s_miss = make_state(missing_reply());
    s_miss.entered = true;
    let h_miss = mount_styles(s_miss);
    assert!(h_miss.by_role("button", "Draft DESIGN.md").is_some());

    let mut s_ok = make_state(ok_reply(serde_json::json!({})));
    s_ok.entered = true;
    let h_ok = mount_styles(s_ok);
    assert!(h_ok.by_role("button", "Draft DESIGN.md").is_none());
}

/// ts: not entered: items don't take the pointer and a double-click enters; entered: the wheel scrolls the body and items are buttons
#[test]
fn not_entered_items_dont_take_pointer_double_click_enters_entered_scrolls_and_items_are_buttons() {
    let (s, port) = make_state_with_port(ok_reply(serde_json::json!({})));
    let mut h = mount_styles(s);
    assert!(!h.state().body_takes_pointer(), "a click passes to the frame, which selects it");
    assert_eq!(region_buttons(&h).len(), 0, "items aren't buttons yet");
    assert!(all_texts(&h).iter().any(|t| t == "colors.primary"), "but they're still drawn");

    h.update(|s, _| s.double_click());
    assert_eq!(*port.entered.borrow(), vec!["styles-1".to_owned()]);

    h.update(|s, tx| s.set_entered(true, tx));
    assert!(h.state().body_takes_pointer());
    assert!(h.state().body_scrolls(), "the body scrolls");
    assert!(!region_buttons(&h).is_empty());
}

/// ts: entering moves focus to the first section's item
#[test]
fn entering_moves_focus_to_the_first_sections_item() {
    let mut h = mount_styles(make_state(ok_reply(serde_json::json!({}))));
    h.update(|s, tx| s.set_entered(true, tx));
    let focused = h.focused_node().expect("first section item focused");
    assert_eq!(focused.name(), Some("Change colors.primary, #1a1c1e"));
}

/// ts: below 25 % zoom only the header and section counts are drawn
#[test]
fn below_25_percent_zoom_only_the_header_and_section_counts_are_drawn() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.zoomed_out = true;
    let h = mount_styles(s);
    let texts = all_texts(&h);
    assert!(!texts.iter().any(|t| t == "colors.primary"));
    assert_eq!(subtree_texts(&h, "styles-count-Colors"), vec!["Colors", "4"]);
    assert_eq!(subtree_texts(&h, "styles-count-Typography"), vec!["Typography", "4"]);
    assert_eq!(subtree_texts(&h, "styles-count-Findings"), vec!["Findings", "2"]);
}

/// ts: the region is labelled Styles for <app>, and every item has a full accessible name
#[test]
fn the_region_is_labelled_styles_for_app_and_every_item_has_a_full_accessible_name() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.entered = true;
    let h = mount_styles(s);
    assert!(h.by_role("region", "Styles for Web").is_some());
    let names: Vec<String> = region_buttons(&h).into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    for expected in [
        "Change colors.primary, #1a1c1e",
        "Change typography.body, 16px Inter",
        "Change typography.mono, 14px Fancy, Not installed here",
        "Change typography.evil, 12px x, Can't show this font family",
        "Change rounded.md, 0.5rem",
        "Change spacing.lg, 24px",
        "Change components.button-primary.backgroundColor, #1A1C1E",
        "Change components.button-primary.textColor, {colors.missing}, not found",
    ] {
        assert!(names.iter().any(|n| n == expected), "{expected} is named in full; got {names:?}");
    }
}

/// ts: a watch failure shows the reopen line
#[test]
fn a_watch_failure_shows_the_reopen_line() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.watch_failed = true;
    let h = mount_styles(s);
    assert!(all_texts(&h).iter().any(|t| t == "Changes to DESIGN.md show when you reopen this canvas."));

    let h2 = mount_styles(make_state(ok_reply(serde_json::json!({}))));
    assert!(!all_texts(&h2).iter().any(|t| t == "Changes to DESIGN.md show when you reopen this canvas."));
}

/// ts: Esc on a focused item leaves the frame and puts focus on the frame's node
#[test]
fn esc_on_a_focused_item_leaves_the_frame_and_puts_focus_on_the_frames_node() {
    let (mut s, port) = make_state_with_port(ok_reply(serde_json::json!({})));
    s.entered = true;
    s.include_node_wrapper = true;
    let mut h = mount_styles(s);
    let item = h.by_role("button", "Change colors.primary, #1a1c1e").expect("swatch");
    let key = item.info.key.clone().expect("item key");
    h.focus(&key);
    h.press("Escape");
    assert_eq!(*port.left.borrow(), vec!["styles-1".to_owned()]);
    assert_eq!(h.focused().as_deref(), Some("styles-node-wrapper-styles-1"));
    assert!(port.leaked_keys.borrow().is_empty(), "the canvas doesn't also see this Esc");
}

/// ts: Enter on a swatch adds Change colors.primary and sends no pointUsed
#[test]
fn enter_on_a_swatch_adds_change_colors_primary_and_sends_no_point_used() {
    let (mut s, port) = make_state_with_port(ok_reply(serde_json::json!({})));
    s.entered = true;
    let mut h = mount_styles(s);
    let swatch = h.by_role("button", "Change colors.primary, #1a1c1e").expect("swatch");
    let key = swatch.info.key.clone().expect("swatch key");
    h.focus(&key);
    h.press("Enter");

    let chips = peek_chips(&h.state().chips, "chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Token(tok) => {
            assert_eq!(tok.app_root, "web");
            assert_eq!(tok.token, "colors.primary");
            assert_eq!(tok.value, "#1a1c1e");
            assert_eq!(tok.design_md_path, "web/DESIGN.md");
        }
        other => panic!("expected Token chip, got {other:?}"),
    }
    let status_key = h.state().status_key();
    let live_text = subtree_texts(&h, &status_key).join(" ");
    assert_eq!(live_text.trim(), "Added Change colors.primary to your message");

    h.press("Enter");
    assert_eq!(peek_chips(&h.state().chips, "chat-1").len(), 1, "a second press is already");
    let live_text_2 = subtree_texts(&h, &status_key).join(" ");
    assert_eq!(live_text_2.trim(), "Already in your message");
    assert!(port.point_used.borrow().is_empty());
}

/// ts: a component property adds components.button-primary.backgroundColor
#[test]
fn a_component_property_adds_components_button_primary_background_color() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.entered = true;
    let mut h = mount_styles(s);
    let prop = h.by_role("button", "Change components.button-primary.backgroundColor, #1A1C1E").expect("prop");
    h.click_node(&prop);
    let chips = peek_chips(&h.state().chips, "chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Token(tok) => {
            assert_eq!(tok.token, "components.button-primary.backgroundColor");
            assert_eq!(tok.value, "#1A1C1E");
        }
        other => panic!("expected Token chip, got {other:?}"),
    }
}

/// ts: arrow keys move within a section and Tab moves between sections
#[test]
fn arrow_keys_move_within_a_section_and_tab_moves_between_sections() {
    let mut s = make_state(ok_reply(serde_json::json!({})));
    s.entered = true;
    let mut h = mount_styles(s);
    let colors = h.state().section_items("Colors");
    assert_eq!(colors.iter().map(|i| i.tab_index).collect::<Vec<_>>(), vec![0, -1, -1, -1]);

    h.focus(&colors[0].element_key);
    h.press("ArrowRight");
    assert_eq!(h.focused().as_deref(), Some(colors[1].element_key.as_str()));
    let colors2 = h.state().section_items("Colors");
    assert_eq!(colors2[1].tab_index, 0, "the stop follows focus");
    assert_eq!(colors2[0].tab_index, -1);

    h.press("End");
    assert_eq!(h.focused().as_deref(), Some(colors[3].element_key.as_str()));
    h.press("ArrowDown");
    assert_eq!(h.focused().as_deref(), Some(colors[3].element_key.as_str()), "the last stays put");
    h.press("Home");
    assert_eq!(h.focused().as_deref(), Some(colors[0].element_key.as_str()));

    let typo_stops = h.state().section_items("Typography").into_iter().filter(|i| i.tab_index == 0).count();
    assert_eq!(typo_stops, 1, "every other section has its own single stop");
}

/// ts: Draft DESIGN.md adds a draft chip with main's target, leaves the frame and focuses the composer region
#[test]
fn draft_design_md_adds_draft_chip_with_mains_target_leaves_frame_and_focuses_composer() {
    let (mut s, port) = make_state_with_port(json_val(serde_json::json!({
        "status": "missing",
        "appRoot": "web",
        "target": "docs/DESIGN.md"
    })));
    s.entered = true;
    s.include_composer_target = true;
    let mut h = mount_styles(s);
    let btn = h.by_role("button", "Draft DESIGN.md").expect("Draft button");
    h.click_node(&btn);
    let chips = peek_chips(&h.state().chips, "chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Draft(d) => {
            assert_eq!(d.app_root, "web");
            assert_eq!(d.target, "docs/DESIGN.md");
        }
        other => panic!("expected Draft chip, got {other:?}"),
    }
    assert_eq!(*port.left.borrow(), vec!["styles-1".to_owned()]);
    assert_eq!(h.focused().as_deref(), Some(STYLES_COMPOSER_TARGET_KEY));
}

/// ts: not entered, Draft DESIGN.md is drawn but is no button, so nothing can press it; entering makes it the frame's first stop
#[test]
fn not_entered_draft_design_md_is_drawn_but_not_a_button_entering_makes_it_first_stop() {
    let mut h = mount_styles(make_state(missing_reply()));
    assert!(all_texts(&h).iter().any(|t| t == "Draft DESIGN.md"), "it's still drawn");
    assert_eq!(region_buttons(&h).len(), 0, "nothing in the frame is a button yet");

    h.update(|s, tx| s.set_entered(true, tx));
    let focused = h.focused_node().expect("Draft DESIGN.md focused");
    assert_eq!(focused.name(), Some("Draft DESIGN.md"));
}

/// ts: a running page with no CSS variables says so
#[test]
fn a_running_page_with_no_css_variables_says_so() {
    let (mut s, port) = make_state_with_port(missing_reply());
    s.set_live_frame(Some(LiveAppFrameRef { frame_id: "app-1".to_owned(), title: "/".to_owned() }));
    let generation = port.live_vars_requests.borrow()[0].generation;
    s.resolve_live_vars(generation, Some(LiveCssVars { vars: vec![], root_font_size: 16.0 }));
    let h = mount_styles(s);
    assert!(all_texts(&h).iter().any(|t| t == "No CSS variables on this page."));
}

/// ts: a page whose variables arrive after it's ready (a lazily loaded stylesheet) is read again at 1 s and 3 s, and a page with variables isn't
#[test]
fn lazily_loaded_stylesheet_is_read_again_at_1s_and_3s_and_page_with_vars_isnt() {
    let (mut s, port) = make_state_with_port(missing_reply());
    s.set_live_frame(Some(LiveAppFrameRef { frame_id: "app-1".to_owned(), title: "/tokens".to_owned() }));
    assert_eq!(port.live_vars_requests.borrow().len(), 1);
    let gen1 = port.live_vars_requests.borrow()[0].generation;
    s.resolve_live_vars(gen1, Some(LiveCssVars { vars: vec![], root_font_size: 16.0 }));
    let mut h = mount_styles(s);
    assert!(all_texts(&h).iter().any(|t| t == "No CSS variables on this page."));

    h.update(|s, _| s.advance_ms(999));
    assert_eq!(port.live_vars_requests.borrow().len(), 1, "not before 1 s");
    h.update(|s, _| s.advance_ms(1));
    assert_eq!(port.live_vars_requests.borrow().len(), 2);
    let gen2 = port.live_vars_requests.borrow()[1].generation;
    h.update(|s, _| {
        s.resolve_live_vars(
            gen2,
            Some(LiveCssVars {
                vars: vec![AppCssVar { name: "--color-primary".to_owned(), value: "#1b1c1e".to_owned() }],
                root_font_size: 16.0,
            }),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "--color-primary"));

    // Variables found: nothing more is read.
    h.update(|s, _| s.advance_ms(10_000));
    assert_eq!(port.live_vars_requests.borrow().len(), 2);
}

/// ts: the page's variables: a stopped app's are never shown again when it restarts, and the frame's Light/Dark switch reads them again
#[test]
fn stopped_apps_variables_are_never_shown_again_on_restart_and_scheme_switch_rereads() {
    let one = |val: &str| LiveCssVars {
        vars: vec![AppCssVar { name: "--color-primary".to_owned(), value: val.to_owned() }],
        root_font_size: 16.0,
    };
    let (mut s, port) = make_state_with_port(missing_reply());
    s.set_live_frame(Some(LiveAppFrameRef { frame_id: "app-1".to_owned(), title: "/".to_owned() }));
    let mut h = mount_styles(s);
    assert_eq!(port.live_vars_requests.borrow().len(), 1);
    let g1 = port.live_vars_requests.borrow()[0].generation;
    h.update(|s, _| s.resolve_live_vars(g1, Some(one("#111111"))));
    assert!(all_texts(&h).iter().any(|t| t == "#111111"));

    // Stop then restart: old values gone immediately while new read is in flight
    h.update(|s, _| s.set_live_frame(None));
    assert!(all_texts(&h).iter().any(|t| t == "Start the app and show one of its pages to see its CSS variables."));
    h.update(|s, _| s.set_live_frame(Some(LiveAppFrameRef { frame_id: "app-1".to_owned(), title: "/".to_owned() })));
    assert!(!all_texts(&h).iter().any(|t| t == "#111111"), "the stopped run's values are gone");
    assert_eq!(port.live_vars_requests.borrow().len(), 2);
    let g2 = port.live_vars_requests.borrow()[1].generation;
    h.update(|s, _| s.resolve_live_vars(g2, Some(one("#222222"))));
    assert!(all_texts(&h).iter().any(|t| t == "#222222"));

    // Scheme event reads again
    h.update(|s, _| s.on_frame_event("app-1", &FrameEvent::Scheme { dark: true }));
    assert_eq!(port.live_vars_requests.borrow().len(), 3);
    let g3 = port.live_vars_requests.borrow()[2].generation;
    h.update(|s, _| s.resolve_live_vars(g3, Some(one("#f5f5f5"))));
    assert!(all_texts(&h).iter().any(|t| t == "#f5f5f5"));
}

/// ts: a valid long font stack whose first family is installed isn't marked Not installed here
#[test]
fn a_valid_long_font_stack_whose_first_family_is_installed_isnt_marked_not_installed_here() {
    let mut families = vec!["Inter".to_owned()];
    for i in 0..7 {
        families.push(format!("Fallback Family {i:09}"));
    }
    let family = families.join(",");
    assert!(family.len() <= 200);
    let reply = ok_reply(serde_json::json!({
        "tokens": [{ "path": "typography.long", "kind": "typography", "value": "16px Inter", "parts": { "fontFamily": family, "fontSize": "16px" } }],
        "components": [],
        "findings": []
    }));
    let mut s = make_state(reply);
    s.entered = true;
    let h = mount_styles(s);
    assert!(h.by_role("button", "Change typography.long, 16px Inter").is_some());
}

/// ts: a missing reply with no target from main offers no Draft
#[test]
fn a_missing_reply_with_no_target_from_main_offers_no_draft() {
    let mut s = make_state(json_val(serde_json::json!({ "status": "missing", "appRoot": "web" })));
    s.entered = true;
    let h = mount_styles(s);
    assert!(h.by_role("button", "Draft DESIGN.md").is_none());
}

/// ts: the node reads its app root's DESIGN.md through main and shows the watch failure the canvas reports
#[test]
fn the_node_reads_its_app_roots_design_md_through_main_and_shows_watch_failure() {
    let port = Rc::new(TestStylesPort::default());
    let mut s = StylesFrameState::new_node(styles_frame(), true, true, ElementChipStore::new(), port.clone());
    s.set_font_measurer(InterFontMeasurer);
    assert_eq!(*port.design_system_requests.borrow(), vec![("chat-1".to_owned(), "web".to_owned())]);
    s.set_read(DesignSystemRead::Ready(ok_reply(serde_json::json!({}))));
    let h = mount_styles(s);
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "colors.primary"));
    assert!(texts.iter().any(|t| t == "Changes to DESIGN.md show when you reopen this canvas."));
}

/// ts: the node's More menu offers Remove from canvas only
#[test]
fn the_nodes_more_menu_offers_remove_from_canvas_only() {
    let port = Rc::new(TestStylesPort::default());
    let mut s = StylesFrameState::new_node(styles_frame(), true, false, ElementChipStore::new(), port.clone());
    s.set_read(DesignSystemRead::Ready(ok_reply(serde_json::json!({}))));
    let mut h = mount_styles(s);
    let more = h.by_role("button", "More actions for Web").expect("More button");
    h.click_node(&more);
    let items: Vec<String> =
        h.all_by_role("menuitem").into_iter().filter_map(|m| m.name().map(str::to_owned)).collect();
    assert_eq!(items, vec!["Remove from canvas"]);
    let remove = h.by_role("menuitem", "Remove from canvas").expect("Remove menu item");
    h.click_node(&remove);
    assert_eq!(*port.removed.borrow(), vec!["styles-1".to_owned()]);
}

/// ts: flag off: the node asks nothing
#[test]
fn flag_off_the_node_asks_nothing() {
    let port = Rc::new(TestStylesPort::default());
    let s = StylesFrameState::new_node(styles_frame(), false, false, ElementChipStore::new(), port.clone());
    let _h = mount_styles(s);
    assert!(port.design_system_requests.borrow().is_empty());
}

/// ts: 6b (S427/n4): unentered Styles frame draws component ref statuses without interactive buttons
#[test]
fn unentered_styles_frame_draws_component_ref_statuses_without_interactive_buttons() {
    let h = mount_styles(make_state(ok_reply(serde_json::json!({ "componentRefs": sample_refs() }))));
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "src/components/Button.canvas.tsx#Primary"));
    assert!(texts.iter().any(|t| t == "File not found"));
    assert!(texts.iter().any(|t| t == "Can't read file"));
    assert!(texts.iter().any(|t| t == "src/components/Card.canvas.tsx"));
    assert_eq!(region_buttons(&h).len(), 0, "unentered frame has no buttons");
}

/// ts: 6b (S428/m3): entered Components section shares one roving Tab stop across ref buttons and token properties
#[test]
fn entered_components_section_shares_one_roving_tab_stop_across_ref_buttons_and_token_properties() {
    let mut s = make_state(ok_reply(serde_json::json!({ "componentRefs": sample_refs() })));
    s.entered = true;
    s.existing_component_cards.insert("src/components/Card.canvas.tsx#".to_owned(), vec!["card-existing".to_owned()]);
    let mut h = mount_styles(s);
    let items = h.state().section_items("Components");
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].aria_label, "Show cards for src/components/Button.canvas.tsx#Primary");
    assert_eq!(items[3].aria_label, "Focus cards for Card (src/components/Card.canvas.tsx)");
    assert_eq!(items.iter().map(|i| i.tab_index).collect::<Vec<_>>(), vec![0, -1, -1, -1]);

    h.focus(&items[0].element_key);
    h.press("ArrowDown");
    assert_eq!(h.focused().as_deref(), Some(items[1].element_key.as_str()));
    h.press("End");
    assert_eq!(h.focused().as_deref(), Some(items[3].element_key.as_str()));
    let after = h.state().section_items("Components");
    assert_eq!(after[3].tab_index, 0);
}

/// ts: 6b (m4/M6/M2/m5/S319): clicking Show cards moves focus to the frame node, keeps Tab stop while in flight, announces busy click, traps non-cmd keys, and refreshes on enter and settle
#[test]
fn clicking_show_cards_moves_focus_keeps_tab_stop_announces_busy_traps_keys_and_refreshes() {
    let (mut s, port) = make_state_with_port(ok_reply(serde_json::json!({ "componentRefs": sample_refs() })));
    s.include_node_wrapper = true;
    let mut h = mount_styles(s);
    assert_eq!(port.refresh_reads.get(), 0);

    // Entering triggers immediate refresh read (M6)
    h.update(|s, tx| s.set_entered(true, tx));
    assert_eq!(port.refresh_reads.get(), 1, "entering Styles frame refreshes DESIGN.md ref statuses");

    let show_btn = h.by_role("button", "Show cards for src/components/Button.canvas.tsx#Primary").expect("Show cards");
    let show_key = show_btn.info.key.clone().expect("show button key");
    h.focus(&show_key);
    assert_eq!(h.focused().as_deref(), Some(show_key.as_str()));

    // S319: non-modifier key on focused ref button never leaks to outer canvas
    h.press("Backspace");
    assert!(port.leaked_keys.borrow().is_empty(), "non-modifier key stays trapped inside entered Styles frame");

    // Click starts activation: focus moves to node wrapper before leave, aria-disabled keeps Tab stop
    h.click_node(&show_btn);
    assert_eq!(port.activations.borrow().len(), 1);
    assert_eq!(port.activations.borrow()[0].file, "src/components/Button.canvas.tsx");
    assert_eq!(port.activations.borrow()[0].export_name.as_deref(), Some("Primary"));
    assert_eq!(*port.left.borrow(), vec!["styles-1".to_owned()]);
    assert_eq!(h.focused().as_deref(), Some("styles-node-wrapper-styles-1"));
    let comp_items = h.state().section_items("Components");
    assert!(comp_items[0].aria_disabled);
    assert_eq!(comp_items[0].tab_index, 0, "roving Tab stop stays reachable while aria-disabled");

    // Second click while busy announces without re-invoking activate
    let show_btn2 = h.by_role("button", "Show cards for src/components/Button.canvas.tsx#Primary").expect("Show cards");
    h.click_node(&show_btn2);
    assert_eq!(port.activations.borrow().len(), 1, "double-click while in flight is ignored");
    assert_eq!(h.state().said.trim(), "Already adding those cards.");

    // Settle activation: clears busy & triggers second refresh read
    let ref_key = port.activations.borrow()[0].ref_key.clone();
    h.update(|s, _| s.settle_component_ref_activation(&ref_key));
    let comp_items_after = h.state().section_items("Components");
    assert!(!comp_items_after[0].aria_disabled);
    assert_eq!(port.refresh_reads.get(), 2, "settling activation refreshes DESIGN.md ref statuses");
}

/// ts: 6b (n2): zoomed-out SectionCounts includes YAML components plus unmatched componentRefs
#[test]
fn zoomed_out_section_counts_includes_yaml_components_plus_unmatched_component_refs() {
    let mut s = make_state(ok_reply(serde_json::json!({ "componentRefs": sample_refs() })));
    s.zoomed_out = true;
    let h = mount_styles(s);
    assert_eq!(subtree_texts(&h, "styles-count-Components"), vec!["Components", "4"]);
}

/// ts: 6b (m9): lint-failed DESIGN.md still surfaces componentRefs with interactive Show cards buttons
#[test]
fn lint_failed_design_md_still_surfaces_component_refs_with_interactive_show_cards_buttons() {
    let lint_failed = json_val(serde_json::json!({
        "status": "parse-error",
        "appRoot": "web",
        "path": "web/DESIGN.md",
        "findings": [{ "severity": "error", "rule": "yaml", "message": "Bad YAML block." }],
        "componentRefs": [{ "file": "src/components/Card.canvas.tsx", "componentName": "Card", "status": "ok" }]
    }));
    let mut s = make_state(lint_failed);
    s.entered = true;
    let h = mount_styles(s);
    assert!(h.by_role("button", "Show cards for Card (src/components/Card.canvas.tsx)").is_some());
    assert!(all_texts(&h).iter().any(|t| t == "Bad YAML block."));
}
