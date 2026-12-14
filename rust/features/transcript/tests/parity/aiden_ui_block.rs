//! port-of: renderer/components/aiden-ui/aiden-ui-block.test.tsx
//!
//! The native visual (`AidenUiBlock`) drawn by the real transcript view under a fake host: a saved
//! assistant message carries the visual, and the test drives it through accessible roles. Cases
//! that need artifact `run()`/`compose()` actions or a React error boundary are excluded in the
//! ledger with their milestone and reason.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_genui_core::aiden_ui::compile::{CompileAumOptions, compile_aum};
use aiden_transcript_core::effects::TranscriptEffect;
use serde_json::{Value, json};

use crate::support::{H, change, count, has_state, messages, mount, press, visible_text};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../renderer/shared/aiden-ui/fixtures/markup/");

/// `visualFrom(name, overrides)`: the fixture compiled into a stored visual.
fn visual_from(name: &str) -> Value {
    let markup = std::fs::read_to_string(format!("{FIXTURES}{name}.aum")).expect("fixture");
    visual_of(&markup, &format!("ui-{name}"), name, CompileAumOptions::default())
}

fn visual_of(markup: &str, id: &str, fallback_title: &str, options: CompileAumOptions) -> Value {
    let compiled = compile_aum(markup, options);
    let tree = compiled.tree.expect("compiled tree");
    let mut v = json!({
        "version": 1,
        "kind": "ui",
        "id": id,
        "title": compiled.title.clone().unwrap_or_else(|| fallback_title.to_owned()),
        "catalogVersion": 1,
        "tree": serde_json::to_value(&tree).expect("tree json"),
        "fallbackText": compiled.fallback_text,
    });
    if let Some(data) = compiled.data_json {
        v["dataJson"] = json!(data);
    }
    if let Some(state) = compiled.state {
        v["state"] = serde_json::to_value(state).expect("state json");
    }
    v
}

/// Mounts one saved assistant message carrying `visual`.
fn render(visual: Value) -> H {
    mount(FakeHost::new("chat-1", saved(visual)))
}

fn saved(visual: Value) -> Vec<aiden_protocol::ChatMessage> {
    messages(json!([{ "id": "m-1", "role": "assistant", "content": "", "createdAt": 1, "uiVisuals": [visual] }]))
}

/// Replaces the saved visual (`view.rerender(<AidenUiBlock visual={...} />)`).
fn rerender(h: &mut H, visual: Value) {
    change(h, |s| s.snapshot.messages = saved(visual));
}

fn click_role(h: &mut H, role: &str, name: &str) {
    let n = h.by_role(role, name).unwrap_or_else(|| panic!("no {role} {name}"));
    h.click_node(&n);
}

fn copied(h: &H) -> Vec<String> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            TranscriptEffect::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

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

/// The visible texts of each `row` inside the last `table` (React's `row.textContent`), read by
/// geometry: every text drawn inside a row's rect, left to right.
fn last_table_rows(h: &H) -> Vec<String> {
    let elements = h.elements();
    let inside = |outer: [f32; 4], inner: [f32; 4]| {
        inner[0] >= outer[0] - 0.5
            && inner[1] >= outer[1] - 0.5
            && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
            && inner[1] + inner[3] <= outer[1] + outer[3] + 0.5
    };
    let table = elements.iter().rev().find(|e| e.role == "table" && !e.inert).expect("a table").rect;
    elements
        .iter()
        .filter(|e| e.role == "row" && inside(table, e.rect))
        .map(|row| {
            let mut cells: Vec<_> =
                elements.iter().filter(|e| e.text.is_some() && e.role != "row" && inside(row.rect, e.rect)).collect();
            cells.sort_by(|x, y| x.rect[0].total_cmp(&y.rect[0]));
            cells.iter().filter_map(|e| e.text.clone()).collect::<String>()
        })
        .collect()
}

/// The cells of each row in the chart's screen-reader table captioned `caption`, header first.
/// The drawn chart and this table read the same rows and series, so they show what the chart
/// draws (React's `chart.config.data.datasets[0].data`).
fn chart_rows(h: &H, caption: &str) -> Vec<Vec<String>> {
    let elements = h.elements();
    let last = |k: &str| k.rsplit('/').next().unwrap_or(k).to_owned();
    let table = elements
        .iter()
        .find(|e| e.role == "table" && e.label.as_deref() == Some(caption))
        .unwrap_or_else(|| panic!("no chart table {caption}"));
    let key = last(table.key.as_deref().expect("a keyed table"));
    let cells = |prefix: String| -> Vec<String> {
        elements
            .iter()
            .filter(|e| e.key.as_deref().is_some_and(|k| last(k).starts_with(&prefix)))
            .filter_map(|e| e.text.clone())
            .collect()
    };
    let mut rows = vec![cells(format!("{key}-head-"))];
    rows.extend((0..).map(|i| cells(format!("{key}-row-{i}-"))).take_while(|r| !r.is_empty()));
    rows
}

/// ts: bound inputs drive the values, chart, and table without a model call
#[test]
fn bound_inputs_drive_the_values_chart_and_table_without_a_model_call() {
    let mut h = render(visual_from("dashboard"));
    assert_eq!(count(&h, "figure", "Q3 revenue by region"), 1);
    assert!(visible_text(&h).contains("$6,930.00"));
    // One drawn chart, named by its label, over the bound series.
    assert_eq!(count(&h, "img", "Revenue by region"), 1);
    assert_eq!(
        chart_rows(&h, "Revenue by region"),
        vec![vec!["region", "revenue"], vec!["EMEA", "2,400"], vec!["AMER", "3,100"], vec!["APAC", "1,430"]]
    );

    click_role(&mut h, "radio", "Margin");
    assert_eq!(count(&h, "img", "Revenue by region"), 1);
    assert_eq!(
        chart_rows(&h, "Revenue by region"),
        vec![vec!["region", "margin"], vec!["EMEA", "0.28"], vec!["AMER", "0.35"], vec!["APAC", "0.27"]]
    );
    assert!(visible_text(&h).contains("31%"));
    assert!(!visible_text(&h).contains("$6,930.00"));
    // Sorted table rows read from data, formatted per column.
    // The last table is the visible one; the chart's table comes first.
    let rows = last_table_rows(&h);
    assert_eq!(rows[1..].to_vec(), vec!["AMER$3,100.0035%", "EMEA$2,400.0028%", "APAC$1,430.0027%"]);
    assert!(h.state().visual_prompts.is_empty(), "no model call");
}

/// ts: actions send, copy, and open only through their own handlers
#[test]
fn actions_send_copy_and_open_only_through_their_own_handlers() {
    let mut h = render(visual_from("tabs"));
    press(&mut h, "Choose plan");
    press(&mut h, "Send");
    assert_eq!(h.state().visual_prompts, vec!["Start the team plan".to_owned()]);

    press(&mut h, "Copy");
    assert_eq!(copied(&h), vec!["Plan: team".to_owned()]);

    // The open request asks first (`forcePrompt`): the dialog names the link and never offers
    // "Remember my choice"; Cancel opens nothing.
    press(&mut h, "Pricing page");
    assert_eq!(count(&h, "dialog", "Open this link?"), 1);
    // `within(dialog).getByText(url)`: the dialog shows the link (the dialog is still fading in).
    assert!(h.elements().into_iter().any(|e| e.text.as_deref() == Some("https://example.com/pricing")));
    assert_eq!(count(&h, "checkbox", "Remember my choice"), 0);
    press(&mut h, "Cancel");
    assert!(h.by_role("dialog", "Open this link?").is_none());
    assert!(opened(&h).is_empty());

    press(&mut h, "Pricing page");
    press(&mut h, "Open in system browser");
    assert_eq!(opened(&h), vec!["https://example.com/pricing".to_owned()]);
    assert!(h.by_role("dialog", "Open this link?").is_none());

    click_role(&mut h, "tab", "Solo");
    assert!(visible_text(&h).contains("$12.00"));
    assert_eq!(count(&h, "radiogroup", "Seats"), 0);
    let (_, _, last) = h.state().saved_visual_states.last().cloned().expect("a saved state");
    assert_eq!(serde_json::to_value(last).unwrap(), json!({ "plan": "solo", "seats": 5, "annual": false, "note": "" }));
}

/// ts: a non-https openUrl does nothing
#[test]
fn a_non_https_open_url_does_nothing() {
    let mut v = visual_from("comparison");
    v["tree"] = json!({
        "t": "Visual",
        "k": "0",
        "c": [{ "t": "Button", "k": "0.0", "p": { "action": { "act": "open", "url": { "op": "lit", "v": "http://example.com" } } }, "c": [{ "t": "#text", "k": "0.0.0", "s": "Go" }] }]
    });
    let mut h = render(v);
    press(&mut h, "Go");
    assert!(opened(&h).is_empty());
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
}

/// ts: Each and If follow state: rows appear when a filter is turned off
#[test]
fn each_and_if_follow_state_rows_appear_when_a_filter_is_turned_off() {
    let mut h = render(visual_from("filter"));
    let titles = |h: &H| -> Vec<String> {
        h.elements()
            .into_iter()
            .filter(|e| !e.inert)
            .filter_map(|e| e.text)
            .filter(|t| ["Crash on launch", "Slow search", "Typo in settings"].contains(&t.as_str()))
            .collect()
    };
    assert_eq!(titles(&h), vec!["Crash on launch", "Slow search"]);
    click_role(&mut h, "switch", "Show closed");
    assert_eq!(titles(&h), vec!["Crash on launch", "Slow search", "Typo in settings"]);
}

/// ts: a draft visual is inert: actions never fire and inputs are disabled
#[test]
fn a_draft_visual_is_inert_actions_never_fire_and_inputs_are_disabled() {
    let step = crate::support::tool(0, "render_ui", "running", json!({ "toolCallId": "call-ui", "contentOffset": 0 }));
    let mut host = FakeHost::new("chat-1", vec![]);
    host.snapshot.streaming_text = Some("Plans.".to_owned());
    host.snapshot.timeline = Some(crate::support::timeline_of("running", vec![step], json!({})));
    let visual: aiden_genui_core::aiden_ui::ChatUiVisualV1 =
        serde_json::from_value(visual_from("tabs")).expect("visual");
    host.snapshot.streaming_ui_drafts.insert("call-ui".to_owned(), visual);
    let h = mount(host);
    // Inert content is not reachable: the button cannot be pressed at all.
    assert!(h.by_role("button", "Choose plan").is_none());
    assert!(h.state().visual_prompts.is_empty());
    assert!(h.by_key("aiden-ui-ui-tabs").is_some(), "the draft draws");
    assert!(h.elements().iter().any(|e| e.inert && e.text.as_deref() == Some("Choose plan")), "the body is inert");
}

/// ts: a theme change redraws charts but keeps local state
#[test]
fn a_theme_change_redraws_charts_but_keeps_local_state() {
    let visual = visual_from("dashboard");
    let mut h = render(visual.clone());
    click_role(&mut h, "radio", "Margin");
    let light = chart_pixels(&mut h);
    change(&mut h, |s| s.dark = !s.dark);
    rerender(&mut h, visual);
    assert!(has_state(&h, "radio", "Margin", "checked"));
    // The chart redraws in the dark tokens and still draws the chosen series.
    assert_eq!(count(&h, "img", "Revenue by region"), 1);
    assert_eq!(chart_rows(&h, "Revenue by region")[1], vec!["EMEA", "0.28"]);
    if let (Some(light), Some(dark)) = (light, chart_pixels(&mut h)) {
        assert_ne!(light, dark, "the chart redraws in the new theme's colours");
    }
}

/// The drawn chart's pixels (its canvas's rect in an offscreen render), when a GPU can draw.
fn chart_pixels(h: &mut H) -> Option<Vec<u8>> {
    let rect = h
        .elements()
        .into_iter()
        .find(|e| e.role == "img" && e.label.as_deref() == Some("Revenue by region"))
        .expect("the chart canvas")
        .rect;
    let snap = h.snap()?;
    let (x0, y0) = (rect[0].max(0.0) as u32, rect[1].max(0.0) as u32);
    let (x1, y1) = (((rect[0] + rect[2]) as u32).min(snap.width), ((rect[1] + rect[3]) as u32).min(snap.height));
    let mut out = Vec::new();
    for y in y0..y1 {
        let row = (y * snap.width) as usize * 4;
        out.extend_from_slice(&snap.rgba[row + x0 as usize * 4..row + x1 as usize * 4]);
    }
    Some(out)
}

/// ts: Copy as text copies the visual's plain-text rendering
#[test]
fn copy_as_text_copies_the_visuals_plain_text_rendering() {
    let visual = visual_from("steps");
    let title = visual["title"].as_str().unwrap().to_owned();
    let fallback = visual["fallbackText"].as_str().unwrap().to_owned();
    let mut h = render(visual);
    press(&mut h, &format!("Copy {title} as text"));
    assert_eq!(copied(&h), vec![fallback]);
}

/// ts: the explainer renders math, code, inline keys, and its slider value
#[test]
fn the_explainer_renders_math_code_inline_keys_and_its_slider_value() {
    let mut h = render(visual_from("explainer"));
    assert!(visible_text(&h).contains("$1,628.89"));
    let slider = h.by_role("slider", "Years").expect("Years slider");
    h.focus(slider.info.key.as_deref().expect("slider key"));
    h.press("Right");
    assert!(visible_text(&h).contains("After 11 years"));
    assert!(visible_text(&h).contains("⌘"));
    press(&mut h, "Show the code");
    assert!(visible_text(&h).contains("def grow"));
}

/// Rust-only (React `CodeComponent` is the chat's `<CodeBlock>`): a visual's code draws through the
/// chat code renderer, with its Copy code button and language header.
#[test]
fn a_visuals_code_draws_with_the_chats_code_block() {
    let mut h = render(visual_from("explainer"));
    press(&mut h, "Show the code");
    assert!(visible_text(&h).contains("def grow"));
    assert!(h.by_role("button", aiden_markdown::code_block::COPY_CODE).is_some(), "the chat code block's Copy code");
}

/// ts: nested loops stay inside one render budget instead of hanging the chat
#[test]
fn nested_loops_stay_inside_one_render_budget_instead_of_hanging_the_chat() {
    let rows = serde_json::to_string(&(0..500).collect::<Vec<_>>()).unwrap();
    let markup = format!(
        "<Visual><Data name=\"a\">{rows}</Data><Each in={{$a}}><Each in={{$a}}><Each in={{$a}}><Text>{{$item}}</Text></Each></Each></Each></Visual>"
    );
    let mut v = visual_of(&markup, "ui-loops", "Loops", CompileAumOptions::default());
    v["title"] = json!("Loops");
    v["fallbackText"] = json!("");
    let clock = aiden_core::SystemClock::new();
    let started = aiden_core::Clock::monotonic(&clock);
    let h = render(v);
    let drawn = h
        .elements()
        .iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.contains("aiden-ui-ui-loops")) && e.text.is_some())
        .count();
    assert!(drawn <= 2000, "{drawn} texts drawn");
    assert!(aiden_core::Clock::monotonic(&clock).saturating_sub(started).as_millis() < 5000);
}

/// ts: a visual's follow-up waits for the user to confirm the exact text
#[test]
fn a_visuals_follow_up_waits_for_the_user_to_confirm_the_exact_text() {
    let mut h = render(visual_from("tabs"));
    press(&mut h, "Choose plan");
    assert!(h.state().visual_prompts.is_empty());
    assert_eq!(count(&h, "group", "Follow-up suggested by Plan options"), 1);
    assert!(visible_text(&h).contains("Start the team plan"));
    press(&mut h, "Send");
    assert_eq!(h.state().visual_prompts, vec!["Start the team plan".to_owned()]);
    assert_eq!(count(&h, "group", "Follow-up suggested by Plan options"), 0);
    press(&mut h, "Choose plan");
    press(&mut h, "Dismiss follow-up");
    assert_eq!(h.state().visual_prompts.len(), 1);
    change(&mut h, |s| s.snapshot.visual_follow_up_busy = true);
    press(&mut h, "Choose plan");
    assert!(h.by_role("button", "Add to draft").is_some());
}

/// ts: newer saved state re-seeds an untouched visual and merges into a touched one
#[test]
fn newer_saved_state_re_seeds_an_untouched_visual_and_merges_into_a_touched_one() {
    let base = visual_from("tabs");
    let with_state = |state: Value| {
        let mut v = base.clone();
        v["state"] = state;
        v
    };
    let mut h = render(with_state(json!({ "plan": "team", "seats": 5, "annual": false, "note": "" })));
    rerender(&mut h, with_state(json!({ "plan": "solo", "seats": 5, "annual": false, "note": "" })));
    assert!(has_state(&h, "tab", "Solo", "selected"));
    click_role(&mut h, "tab", "Team");
    rerender(&mut h, with_state(json!({ "plan": "solo", "seats": 10, "annual": false, "note": "" })));
    assert!(has_state(&h, "tab", "Team", "selected"));
}

/// The saved reply carrying `visual` with the message's own `attachments`.
fn saved_with(visual: &Value, attachments: Value) -> Vec<aiden_protocol::ChatMessage> {
    messages(json!([{
        "id": "m-1", "role": "assistant", "content": "", "createdAt": 1,
        "uiVisuals": [visual], "attachments": attachments
    }]))
}

/// The visual's own picture named `alt` (the reply's media row names its pictures by file name).
fn picture(h: &H, alt: &str) -> Option<rune::ElementInfo> {
    h.elements().into_iter().find(|e| e.role == "img" && e.label.as_deref() == Some(alt) && !e.inert)
}

/// What the view asked the host to decode for `id`, last first.
fn requested(h: &H, id: &str) -> Option<aiden_protocol::Attachment> {
    h.state().image_requests.borrow().iter().rev().find(|a| a.id == id).cloned()
}

/// ts: an attachment-backed Image draws its picture when given the attachment, and alt text otherwise
#[test]
fn an_attachment_backed_image_draws_its_picture_when_given_the_attachment_and_alt_text_otherwise() {
    let compiled = compile_aum(
        r#"<Visual><Image attachment="photo-1" alt="Original chart" /></Visual>"#,
        CompileAumOptions::default(),
    );
    assert!(compiled.diagnostics.is_empty());
    let visual = visual_of(
        r#"<Visual><Image attachment="photo-1" alt="Original chart" /></Visual>"#,
        "ui-image",
        "Picture",
        CompileAumOptions::default(),
    );
    let mut h = render(visual.clone());
    assert!(picture(&h, "Original chart").is_none());
    assert!(visible_text(&h).lines().any(|l| l == "Original chart"));

    change(&mut h, |s| {
        s.images.insert("photo-1".to_owned(), Some(aiden_feature_transcript::fakes::solid_image(4, 4)));
        s.snapshot.messages = saved_with(
            &visual,
            json!([{ "id": "photo-1", "name": "photo-1.png", "mimeType": "image/png", "kind": "image", "size": 8, "data": "iVBORw0KGgo=" }]),
        );
    });
    assert!(picture(&h, "Original chart").is_some());
    let source = requested(&h, "photo-1").expect("the picture loads");
    assert_eq!(
        format!("data:{};base64,{}", source.mime_type, source.data.as_deref().unwrap_or_default()),
        "data:image/png;base64,iVBORw0KGgo="
    );

    // An image stored beside the chat arrives as its private link, with no bytes.
    let link = format!("aiden-attachment://image/chat-1/{}", "a".repeat(64));
    change(&mut h, |s| {
        s.image_requests.borrow_mut().clear();
        s.snapshot.messages = saved_with(
            &visual,
            json!([{ "id": "photo-1", "name": "photo-1.png", "mimeType": "image/png", "kind": "image", "size": 8, "url": link }]),
        );
    });
    assert!(picture(&h, "Original chart").is_some());
    let source = requested(&h, "photo-1").expect("the picture loads");
    assert_eq!((source.url.as_deref(), source.data.as_deref()), (Some(link.as_str()), None));

    // Any other URL is never loaded.
    change(&mut h, |s| {
        s.image_requests.borrow_mut().clear();
        s.snapshot.messages = saved_with(
            &visual,
            json!([{ "id": "photo-1", "name": "photo-1.png", "mimeType": "image/png", "kind": "image", "size": 8, "url": "https://example.test/photo.png" }]),
        );
    });
    assert!(picture(&h, "Original chart").is_none());
    assert!(requested(&h, "photo-1").is_none(), "nothing is requested");
    assert!(visible_text(&h).lines().any(|l| l == "Original chart"));
}

/// ts: a computed Image reference draws its picture from the snapshot's image set
#[test]
fn a_computed_image_reference_draws_its_picture_from_the_snapshots_image_set() {
    use aiden_genui_core::snapshot_core::{SnapshotAttachment, visual_snapshot_images};
    let markup = r#"<Visual><Image attachment={"photo-" + 1} alt="Original chart" /></Visual>"#;
    assert!(compile_aum(markup, CompileAumOptions::default()).diagnostics.is_empty());
    let visual = visual_of(markup, "ui-computed-image", "Computed picture", CompileAumOptions::default());
    let image = |id: &str, data: &str| SnapshotAttachment {
        id: id.to_owned(),
        name: format!("{id}.png"),
        mime_type: "image/png".to_owned(),
        kind: "image".to_owned(),
        size: 4,
        data: Some(data.to_owned()),
    };
    let message_images = [image("photo-1", "iVBORw0KGgo="), image("photo-2", "AAAA")];
    // The capture renders with exactly the images the snapshot helper selects.
    let parsed = serde_json::from_value(visual.clone()).expect("visual");
    let snapshot_images: Vec<Value> = visual_snapshot_images(&parsed, Some(&message_images))
        .into_iter()
        .map(|a| json!({ "id": a.id, "name": a.name, "mimeType": a.mime_type, "kind": a.kind, "size": a.size, "data": a.data }))
        .collect();
    let mut host = FakeHost::new("chat-1", saved_with(&visual, json!(snapshot_images)));
    host.images.insert("photo-1".to_owned(), Some(aiden_feature_transcript::fakes::solid_image(4, 4)));
    host.images.insert("photo-2".to_owned(), Some(aiden_feature_transcript::fakes::solid_image(8, 8)));
    let h = mount(host);
    let drawn = picture(&h, "Original chart").expect("the picture draws");
    // photo-1's own 4 × 4 pixels, not photo-2's.
    assert_eq!([drawn.rect[2], drawn.rect[3]], [4.0, 4.0]);
    let source = requested(&h, "photo-1").expect("the picture loads");
    assert_eq!(source.data.as_deref(), Some("iVBORw0KGgo="));
}

/// ts: visual Markdown never loads a remote image or navigates a link directly
#[test]
fn visual_markdown_never_loads_a_remote_image_or_navigates_a_link_directly() {
    let markup = "<Visual><Markdown>![report](https://example.test/collect?data=private)\n\n[Open report](https://example.test/report) and [plain](http://example.test/plain)</Markdown></Visual>";
    assert!(compile_aum(markup, CompileAumOptions::default()).diagnostics.is_empty());
    let visual = visual_of(markup, "ui-markdown-policy", "Remote report", CompileAumOptions::default());
    let mut h = render(visual.clone());
    assert_eq!(count(&h, "figure", "Remote report"), 1);

    // The remote image becomes its alt text: nothing is requested.
    assert!(!h.elements().iter().any(|e| e.role == "img" || e.role == "image"), "no picture");
    assert!(visible_text(&h).lines().any(|l| l == "report"));
    assert!(!h.state().effects.iter().any(|e| matches!(e, TranscriptEffect::LoadTranscriptImage(_))), "no image load");
    // Links are never plain links; an https link asks first, a non-https one is text.
    assert!(!h.elements().iter().any(|e| e.role == "link"), "no link navigates directly");
    assert!(h.by_role("button", "plain").is_none());
    // `fireEvent.click(getByText("plain"))`: the paragraph reads "Open report and plain", one
    // line, so its last few points are the word "plain".
    let paragraph = h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("Open report and plain"))
        .expect("the link paragraph");
    let width = paragraph.text_size.map_or(paragraph.rect[2], |[w, _]| w);
    h.click_at(paragraph.rect[0] + width - 6.0, paragraph.rect[1] + paragraph.rect[3] / 2.0);
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);

    press(&mut h, "Open report");
    assert_eq!(count(&h, "dialog", "Open this link?"), 1);
    assert!(h.elements().into_iter().any(|e| e.text.as_deref() == Some("https://example.test/report")));
    // forcePrompt never offers "remember my choice".
    assert_eq!(count(&h, "checkbox", "Remember my choice"), 0);
    press(&mut h, "Cancel");
    assert!(h.by_role("dialog", "Open this link?").is_none());
    assert!(opened(&h).is_empty());

    // While the visual is still streaming, its link is visible but cannot act.
    let step = crate::support::tool(0, "render_ui", "running", json!({ "toolCallId": "call-ui", "contentOffset": 0 }));
    change(&mut h, |s| {
        s.snapshot.messages = vec![];
        s.snapshot.streaming_text = Some("Report.".to_owned());
        s.snapshot.timeline = Some(crate::support::timeline_of("running", vec![step], json!({})));
        s.snapshot.streaming_ui_drafts.insert("call-ui".to_owned(), serde_json::from_value(visual).expect("visual"));
    });
    let link = h
        .elements()
        .into_iter()
        .find(|e| e.role == "button" && e.label.as_deref() == Some("Open report"))
        .expect("the draft's link shows");
    assert!(link.inert, "the draft's link cannot act");
    h.click_at(link.rect[0] + link.rect[2] / 2.0, link.rect[1] + link.rect[3] / 2.0);
    assert_eq!(count(&h, "dialog", "Open this link?"), 0);
}

/// ts: inherited names in a persisted tree draw nothing and the rest of the visual still shows
#[test]
fn inherited_names_in_a_persisted_tree_draw_nothing_and_the_rest_of_the_visual_still_shows() {
    let h = render(json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-inherited-names",
        "title": "Inherited names",
        "catalogVersion": 1,
        "tree": {
            "t": "Visual",
            "k": "0",
            "c": [
                { "t": "Text", "k": "0.0", "c": [{ "t": "#text", "k": "0.0.0", "s": "Still here" }] },
                { "t": "constructor", "k": "0.1", "c": [{ "t": "#text", "k": "0.1.0", "s": "Dropped" }] },
                { "t": "toString", "k": "0.2" },
                { "t": "Text", "k": "0.3", "p": { "tone": { "op": "lit", "v": "constructor" } }, "c": [{ "t": "#text", "k": "0.3.0", "s": "Plain tone" }] }
            ]
        },
        "fallbackText": "Still here"
    }));
    let text = visible_text(&h);
    assert!(text.contains("Still here"));
    assert!(text.contains("Plain tone"));
    assert!(!text.contains("Dropped"));
    assert_eq!(count(&h, "figure", "Inherited names"), 1, "the visual itself drew (no fallback)");
}

/// ts: a computed icon name that resolves to an inherited member draws no icon and does not throw
#[test]
fn a_computed_icon_name_that_resolves_to_an_inherited_member_draws_no_icon_and_does_not_throw() {
    let v = visual_of(
        r#"<Visual><Text>Still here</Text><Icon name={"constr" + "uctor"} /><ListRow title="Row" icon={"constr" + "uctor"} /></Visual>"#,
        "ui-computed-icon",
        "Computed icon",
        CompileAumOptions::default(),
    );
    let mut v = v;
    v["title"] = json!("Computed icon");
    let h = render(v);
    assert!(visible_text(&h).contains("Still here"));
    assert!(visible_text(&h).contains("Row"));
    // The only icon left is the caption's Copy button; neither inherited name drew one.
    let icons = h
        .elements()
        .iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.contains("aiden-ui-ui-computed-icon")) && e.role == "img")
        .count();
    assert_eq!(icons, 0);
    assert!(h.by_role("button", "Copy Computed icon as text").is_some());
}

/// ts: a bound key that is an inherited member starts unset
#[test]
fn a_bound_key_that_is_an_inherited_member_starts_unset() {
    let h = render(json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-inherited-bind",
        "title": "Inherited bind",
        "catalogVersion": 1,
        "tree": {
            "t": "Visual",
            "k": "0",
            "c": [{ "t": "Switch", "k": "0.0", "p": { "bind": { "op": "lit", "v": "constructor" }, "label": { "op": "lit", "v": "Flag" } } }]
        },
        "fallbackText": "Flag"
    }));
    assert_eq!(count(&h, "switch", "Flag"), 1);
    assert!(!has_state(&h, "switch", "Flag", "checked"));
}

/// The element whose key ends with `suffix` (chart parts are keyed under the chart's node key).
fn keyed(h: &H, suffix: &str) -> Option<rune::ElementInfo> {
    h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with(suffix)))
}

/// Moves the pointer and lets the hover land (and a leaving tooltip finish going).
fn move_pointer(h: &mut H, x: f32, y: f32) {
    h.rt.pointer_move(x, y);
    h.rt.frame(0.0);
    h.settle();
}

/// The texts drawn inside the chart tooltip, in order.
fn tooltip_texts(h: &H) -> Vec<String> {
    let Some(tip) = keyed(h, "-tooltip") else { return Vec::new() };
    let [x, y, w, hh] = tip.rect;
    h.elements()
        .into_iter()
        .filter(|e| e.text.is_some())
        .filter(|e| {
            let [ex, ey, _, _] = e.rect;
            ex >= x && ex <= x + w && ey >= y && ey <= y + hh
        })
        .filter_map(|e| e.text)
        .collect()
}

/// Rust-only (Chart.js's category scale draws a line chart with `offset: false`): line points
/// sit on the grid from the plot's left edge to its right edge, each x label centred under its
/// point, not in the middle of equal bands as bars are.
#[test]
fn line_points_and_their_labels_run_edge_to_edge_like_chart_js() {
    let h = render(visual_from("charts"));
    let canvas = h.by_role("img", "Users per week").expect("the line chart canvas").info.rect;
    let center = |suffix: &str| {
        let r = keyed(&h, suffix).unwrap_or_else(|| panic!("no label {suffix}")).rect;
        r[0] + r[2] / 2.0
    };
    assert!((center("-x-0") - canvas[0]).abs() < 1.0, "W1 sits at the left edge: {} vs {}", center("-x-0"), canvas[0]);
    assert!((center("-x-1") - (canvas[0] + canvas[2] / 2.0)).abs() < 1.0, "W2 sits in the middle");
    assert!((center("-x-2") - (canvas[0] + canvas[2])).abs() < 1.0, "W3 sits at the right edge");
}

/// Rust-only (Chart.js's default tooltip, `nearest` with `intersect`, and `chart.tsx`'s label
/// callback): hovering a point shows its x label and `"<series>: <value>"`; moving off every
/// point hides it.
#[test]
fn hovering_a_chart_point_shows_its_tooltip_and_moving_off_hides_it() {
    let mut h = render(visual_from("charts"));
    let [cx, cy, cw, ch] = h.by_role("img", "Users per week").expect("the line chart canvas").info.rect;
    assert!(tooltip_texts(&h).is_empty(), "no tooltip before hover");
    // The last point (W3) is on the right edge; find its height by sweeping the pointer down.
    let x = cx + cw - 0.5;
    let mut found = false;
    let mut y = cy;
    while y < cy + ch {
        move_pointer(&mut h, x, y);
        if !tooltip_texts(&h).is_empty() {
            found = true;
            break;
        }
        y += 1.0;
    }
    assert!(found, "a tooltip shows over the W3 point");
    assert_eq!(tooltip_texts(&h), vec!["W3".to_owned(), "users: 1,310".to_owned()]);
    // The tooltip's element keeps a caret-sized (5 px) margin around its box.
    let tip = keyed(&h, "-tooltip").expect("tooltip").rect;
    let (left, right) = (tip[0] + 5.0, tip[0] + tip[2] - 5.0);
    assert!(
        left >= cx - 0.5 && right <= cx + cw + 0.5,
        "the tooltip box stays inside the canvas: {tip:?} in {cx}+{cw}"
    );
    assert!(tip[1] + 5.0 > y, "the top point has no room above, so the box hangs below it (`yAlign: top`)");

    // Between points, nothing is under the pointer: the tooltip goes.
    move_pointer(&mut h, cx + cw * 0.25, cy + 2.0);
    assert!(tooltip_texts(&h).is_empty(), "no tooltip away from every point");
}

/// Rust-only (`visual-snapshot-main.ts` hands the snapshot page the message images the visual can
/// show): a phone snapshot draws an `<Image attachment>` from the message's picture instead of
/// its alt text.
#[test]
fn a_visual_snapshot_draws_its_message_image() {
    let visual = visual_of(
        r#"<Visual><Image attachment="photo-1" alt="Original chart" /></Visual>"#,
        "ui-image",
        "Picture",
        CompileAumOptions::default(),
    );
    let parsed = serde_json::from_value(visual).expect("visual");
    let attachment: aiden_protocol::Attachment = serde_json::from_value(json!({
        "id": "photo-1", "name": "photo-1.png", "mimeType": "image/png", "kind": "image", "size": 8, "data": "iVBORw0KGgo="
    }))
    .expect("attachment");
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    // A 40 × 40 pure red picture: no other part of a light snapshot is that colour.
    let red = cache.rgba(40, 40, [255u8, 0, 0, 255].repeat(40 * 40));
    red.wait().expect("decoded");
    let is_red = |px: &[u8]| px[0] > 240 && px[1] < 20 && px[2] < 20;
    let (Some(without), Some(with)) = (
        aiden_feature_transcript::visuals::native_visual_snapshot(&parsed, &[]),
        aiden_feature_transcript::visuals::native_visual_snapshot(&parsed, &[(attachment, red)]),
    ) else {
        return; // No GPU adapter here: nothing draws.
    };
    assert!(!without.rgba.chunks(4).any(is_red), "without the picture the snapshot shows its alt text");
    assert!(with.rgba.chunks(4).any(is_red), "the snapshot draws the message's picture");
}

/// ts: an artifact page's run() and compose() buttons hand the host the evaluated values
#[test]
fn artifact_pages_run_and_compose_buttons_hand_host_the_evaluated_values() {
    use aiden_feature_transcript::visuals::AidenUiEvaluatedAction;
    let markup = r#"<Visual title="PRs"><Each in={$pulls} as="pr"><Button action={run("merge", $pr.number, "squash")}>{"Merge #" + $pr.number}</Button></Each><Button action={compose("Review #" + $pulls[0].number)}>Draft</Button></Visual>"#;
    let compiled = compile_aum(markup, CompileAumOptions { artifact_actions: true, ..Default::default() });
    let tree = compiled.tree.expect("compiled tree");
    let visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "art",
        "title": "PRs",
        "catalogVersion": 1,
        "tree": serde_json::to_value(&tree).expect("tree json"),
        "dataJson": r#"{"pulls":[{"number":12},{"number":15}]}"#,
        "fallbackText": ""
    });
    let mut h = render(visual);
    click_role(&mut h, "button", "Merge #15");
    click_role(&mut h, "button", "Draft");
    // Neither waits on an in-block confirmation: the host confirms commands and the person sends composed text.
    assert!(h.state().ui.visual_pending_prompts.is_empty());
    assert_eq!(
        h.state().artifact_ui_actions,
        vec![
            AidenUiEvaluatedAction::Run { name: "merge".to_owned(), args: vec![json!(15), json!("squash")] },
            AidenUiEvaluatedAction::Compose { text: "Review #12".to_owned() },
        ]
    );
}
