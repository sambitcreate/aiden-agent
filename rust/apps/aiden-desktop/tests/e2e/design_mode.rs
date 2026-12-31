//! port-of: tests/e2e/design-mode.spec.ts
//!
//! Drives the real desktop app (`AppHarness`): the fake model calls `design_mode` and the canvas
//! tools through the real runtime, the consent card answers through the real design host, and the
//! canvas is the mounted Design canvas. The helpers below are `tests/e2e/design-mode-helpers.ts`;
//! `design_canvas.rs` shares them.

use aiden_design_canvas::canvas_tools::design_window_core::Rectangle;
use aiden_desktop::design::layout::BANNER_SLOT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, COMPOSER_KEY};
use aiden_feature_design_mode::panels::layout::LAYOUT_DIVIDER_KEY;
use aiden_json::{Object, Value};
use aiden_rune_test::Node;
use aiden_shell::sidebar::{SCOPE_BACK_KEY, SCOPE_LIST_KEY, SIDEBAR_KEY};
use aiden_shell::top_bar::{ENVIRONMENT_TOGGLE_KEY, TITLE_KEY, TOP_BAR_KEY};

pub(crate) const WORKSPACE_NAME: &str = "Aiden E2E workspace";
const DESIGN_CHAT: &str = "Design chat for the landing page";
const CONSENT_CARD: &str = "Aiden asks to open design mode";

/// The app after onboarding, in a 1440 × 900 window, with no toasts up.
pub(crate) fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace(WORKSPACE_NAME));
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1440.0, 900.0));
    app
}

/// `chooseWorkspace`.
#[track_caller]
pub(crate) fn choose_workspace(app: &mut AppHarness, name: &str) {
    let trigger = |a: &AppHarness| {
        a.all("button").into_iter().find(|n| n.name().is_some_and(|n| n.contains("Choose a workspace")))
    };
    app.wait_until("the workspace picker", |a| trigger(a).is_some());
    let picker = trigger(app).expect("workspace picker");
    app.h.click_node(&picker);
    app.pump();
    app.click_starting("option", name);
    app.wait_until("the workspace list closes", |a| a.starting_with("option", name).is_none());
}

/// `sendFirstMessage`: sends `text` and names the chat after it.
#[track_caller]
pub(crate) fn send_first_message(app: &mut AppHarness, text: &str) {
    app.send(text);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    app.wait_until("the reply to settle", |a| a.button("Stop generating").is_none());
    app.click_key(TITLE_KEY);
    app.click_role("menuitem", "Rename\u{2026}");
    app.wait_until("the Rename chat dialog", |a| a.role("dialog", "Rename chat").is_some());
    app.fill(aiden_shell::dialogs::RENAME_INPUT, text);
    app.click_button("Save");
    app.wait_until("the Rename chat dialog to close", |a| a.role("dialog", "Rename chat").is_none());
    app.wait_until("the title menu shows the name", |a| {
        a.h.by_key(TITLE_KEY).is_some_and(|n| n.name().is_some_and(|n| n.contains(text)))
    });
}

/// `typeSlashCommand`.
#[track_caller]
pub(crate) fn type_slash_command(app: &mut AppHarness, command: &str) {
    app.click_key(COMPOSER_INPUT_KEY);
    app.type_text(command);
    app.press("Enter");
    app.wait_until("the composer empties", |a| {
        a.h.by_key(COMPOSER_INPUT_KEY).is_some_and(|n| n.info.text.as_deref().is_none_or(str::is_empty))
    });
}

/// Enqueues one scripted reply: `calls`, then `final_text`.
pub(crate) fn scripted(
    app: &AppHarness,
    prompt: &str,
    calls: Vec<(&str, Object)>,
    final_text: &str,
) -> aiden_e2e::ToolScenarioHandle {
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: calls
                .into_iter()
                .map(|(name, arguments)| ScriptedCall { name: name.to_owned(), arguments })
                .collect(),
            final_text: final_text.to_owned(),
        })
        .expect("enqueue tool scenario")
}

/// Tool arguments from string pairs.
pub(crate) fn args(pairs: &[(&str, &str)]) -> Object {
    let mut out = Object::new();
    for (key, value) in pairs {
        out.insert(*key, Value::from(*value));
    }
    out
}

/// The scenario's tool results as one string (`JSON.stringify(scenario.results)`).
pub(crate) fn results_text(scenario: &aiden_e2e::ToolScenarioHandle) -> String {
    scenario.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect()
}

/// `designCanvas(page)`.
pub(crate) fn design_canvas(app: &AppHarness) -> Option<Node> {
    app.role("region", "Design canvas")
}

/// A frame on the canvas (`designCanvas(page).getByRole("group", { name, exact: true })`).
pub(crate) fn frame(app: &AppHarness, title: &str) -> Option<Node> {
    let canvas = design_canvas(app)?;
    app.within(&canvas.info.path, "group").into_iter().find(|n| n.name() == Some(title))
}

/// `aria-pressed` of the top bar's Design mode button.
fn design_mode_pressed(app: &AppHarness) -> bool {
    assert!(app.button("Design mode").is_some(), "the Design mode button is in the top bar");
    app.has_state("button", "Design mode", "checked")
}

/// The whole frame stands at least 40 px inside the canvas region's left and right edges.
fn stands_clear_of_the_edges(app: &AppHarness, title: &str) -> bool {
    let (Some(frame), Some(region)) = (
        frame(app, title),
        app.h.by_key(aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY),
    ) else {
        return false;
    };
    let ([fx, _, fw, _], [rx, _, rw, _]) = (frame.info.rect, region.info.rect);
    fx >= rx + 40.0 && fx + fw <= rx + rw - 40.0
}

/// ts: Aiden asks to open design mode on a card, then puts its work on the canvas; Not now holds for the rest of that chat
#[test]
fn aiden_asks_to_open_design_mode_on_a_card_and_not_now_holds_for_the_rest_of_that_chat() {
    let mut app = launched();
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, DESIGN_CHAT);

    // Not now: the reply carries on in the chat and design mode stays off.
    let decline_prompt = "Design consent test: sketch a pricing page, but I'll say not now.";
    let reason = "Pricing pages are easier to judge side by side.";
    let declined = scripted(
        &app,
        decline_prompt,
        vec![("design_mode", args(&[("action", "enter"), ("reason", reason)]))],
        "No problem, here is the outline in the chat instead.",
    );
    app.send(decline_prompt);
    app.wait_until("the consent card", |a| a.role("group", CONSENT_CARD).is_some());
    assert!(app.has_text_containing(reason), "the card gives Aiden's reason");
    app.click_button("Not now");
    app.wait_until("the card to go", |a| a.role("group", CONSENT_CARD).is_none());
    app.wait_until("the declined reply", |_| declined.state().completed);
    assert_eq!(declined.state().error, None);
    assert!(results_text(&declined).contains("declined"), "{}", results_text(&declined));
    app.wait_until("the declined reply to settle", |a| a.button("Stop generating").is_none());
    assert!(!design_mode_pressed(&app));
    assert!(design_canvas(&app).is_none());

    // Not now holds for this chat: asking again shows no card and Aiden is told the person declined.
    let again_prompt = "Design consent test: now sketch a pricing page with three tiers.";
    let asked_again = scripted(
        &app,
        again_prompt,
        vec![(
            "design_mode",
            args(&[("action", "enter"), ("reason", "Three tiers are easier to judge side by side.")]),
        )],
        "Here are the three tiers in the chat.",
    );
    app.send(again_prompt);
    app.wait_until("the second reply", |_| asked_again.state().completed);
    assert_eq!(asked_again.state().error, None);
    assert!(results_text(&asked_again).contains("declined"), "{}", results_text(&asked_again));
    app.wait_for_reply("Here are the three tiers in the chat.");
    app.wait_until("the second reply to settle", |a| a.button("Stop generating").is_none());
    assert!(app.role("group", CONSENT_CARD).is_none());
    assert!(!design_mode_pressed(&app));
    assert!(design_canvas(&app).is_none());

    // A new chat may ask again. Enter: the canvas opens, and the same reply places a note there.
    app.click_button("New Agent");
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, "Second design chat for pricing");
    let enter_prompt = "Design consent test: lay out three pricing directions.";
    let entered = scripted(
        &app,
        enter_prompt,
        vec![
            (
                "design_mode",
                args(&[("action", "enter"), ("reason", "Comparing three directions is easier side by side.")]),
            ),
            (
                "canvas_place_frame",
                args(&[("kind", "note"), ("title", "Pricing directions"), ("text", "Calm, bold and editorial")]),
            ),
            ("canvas_focus", Object::new()),
        ],
        "The canvas is open with a note for the three directions.",
    );
    app.send(enter_prompt);
    app.wait_until("the second chat's card", |a| a.role("group", CONSENT_CARD).is_some());
    app.click_button("Enter design mode");
    app.wait_until("the card to go", |a| a.role("group", CONSENT_CARD).is_none());
    // Split: the divider stands between the chat and the canvas, with no Chat | Canvas switch.
    app.wait_until("the split layout", |a| {
        design_canvas(a).is_some()
            && a.role("separator", "Resize chat").is_some()
            && a.role("radiogroup", "Design mode view").is_none()
    });
    assert!(design_mode_pressed(&app));
    app.wait_until("the canvas reply", |_| entered.state().completed);
    let state = entered.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, ["design_mode", "canvas_place_frame", "canvas_focus"]);
    let results = results_text(&entered);
    assert!(results.contains("entered"), "{results}");
    assert!(results.contains("placed"), "{results}");
    assert!(results.contains("requested"), "the open canvas is asked to show the note: {results}");
    app.wait_until("the note on the canvas", |a| frame(a, "Pricing directions").is_some());
    // canvas_focus brings the new note into view, with room around it.
    app.wait_until("the note in view", |a| stands_clear_of_the_edges(a, "Pricing directions"));
}

// -----------------------------------------------------------------------------------------
// The layout cases' own helpers (`design-mode.spec.ts` above its tests).

const NOTES_CHAT: &str = "Notes chat about something else";
const DESIGN_SHORTCUT: &str = "mod+shift+l";
const EXPAND_SHORTCUT: &str = "mod+shift+\\";
const EMPTY_CANVAS: &str = "Ask Aiden to design something, or add a note.";
const BANNER: &str = "Design mode needs a wider window";

/// `openTwoChats`: a No workspace chat and then a workspace chat, which is left open.
fn open_two_chats() -> AppHarness {
    let mut app = launched();
    choose_workspace(&mut app, "No workspace");
    send_first_message(&mut app, NOTES_CHAT);
    app.click_button("New Agent");
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, DESIGN_CHAT);
    app
}

/// `setDisplayWidth`.
fn set_display_width(app: &mut AppHarness, width: i32) {
    app.h.update(|s, _| {
        s.design_layout.work_area_override = Some(Rectangle { x: 0, y: 0, width, height: 900 });
    });
}

/// `setWindowWidth`: the resize has also settled, as it has by the time Playwright's next step runs.
fn set_window_width(app: &mut AppHarness, width: f32) {
    app.resize((width, 900.0));
    settle(app);
}

/// Lets sidebar and column motion and the 150 ms resize debounce finish.
fn settle(app: &mut AppHarness) {
    for _ in 0..40 {
        app.pump();
    }
}

/// `windowWidth`.
fn window_width(app: &AppHarness) -> f32 {
    app.h.viewport().0
}

/// `page.reload()`: the app starts again on this profile and this display. React keeps its route
/// over a reload; a relaunch starts at Home, so the design chat is opened again.
#[track_caller]
fn reload(app: AppHarness, display_width: i32) -> AppHarness {
    let mut app = app.relaunch();
    set_display_width(&mut app, display_width);
    let compact = app.button("Show sidebar").is_some();
    if compact {
        app.click_button("Show sidebar");
    }
    open_sidebar_chat(&mut app, DESIGN_CHAT);
    if compact {
        app.press("Escape");
        app.wait_until("the sidebar sheet closes", |a| a.button("Show sidebar").is_some());
    }
    app
}

/// `designLayout(page)`'s `data-design-layout`, read off what the window shows.
fn layout(app: &AppHarness) -> &'static str {
    let switch = app.role("radiogroup", "Design mode view").is_some();
    let divider = app.role("separator", "Resize chat").is_some();
    match (switch, divider) {
        (true, false) => "stacked",
        (false, true) if design_canvas(app).is_some() => "split",
        (false, false) if design_canvas(app).is_none() => "off",
        other => panic!("no design layout has this switch and divider: {other:?}"),
    }
}

#[track_caller]
fn wait_for_layout(app: &mut AppHarness, want: &str) {
    app.wait_until(&format!("the {want} layout"), |a| {
        let on = a.state().is_open_chat_design_mode_on();
        on == (want != "off") && layout(a) == want
    });
    settle(app);
    assert_eq!(layout(app), want);
}

/// `sidebarChat`.
fn sidebar_chat(app: &AppHarness, title: &str) -> Option<Node> {
    let sidebar = app.h.by_key(SIDEBAR_KEY)?;
    app.within(&sidebar.info.path, "button").into_iter().find(|n| n.name().is_some_and(|n| n.starts_with(title)))
}

#[track_caller]
fn open_sidebar_chat(app: &mut AppHarness, title: &str) {
    app.wait_until(&format!("{title} in the sidebar"), |a| sidebar_chat(a, title).is_some_and(|n| a.hittable(&n)));
    let chat = sidebar_chat(app, title).expect("sidebar chat");
    app.h.click_node(&chat);
    app.wait_until(&format!("{title} to open"), |a| {
        // The narrow window's sidebar sheet stays open over the page and hides it from lookups.
        if a.state().shell.split.state().compact_open() {
            return a.state().top.persisted && a.state().top.title.contains(title);
        }
        a.h.by_key(TITLE_KEY).is_some_and(|n| n.name().is_some_and(|n| n.contains(title)))
    });
}

/// `scopeList`.
fn scope_list(app: &AppHarness) -> Option<Node> {
    app.h.by_key(SCOPE_LIST_KEY)
}

/// A button of the canvas.
fn canvas_button(app: &AppHarness, name: &str) -> Option<Node> {
    let canvas = design_canvas(app)?;
    app.within(&canvas.info.path, "button").into_iter().find(|n| n.name() == Some(name))
}

#[track_caller]
fn click_canvas_button(app: &mut AppHarness, name: &str) {
    app.wait_until(&format!("{name} to take clicks"), |a| canvas_button(a, name).is_some_and(|n| a.hittable(&n)));
    let button = canvas_button(app, name).expect("canvas button");
    app.h.click_node(&button);
    settle(app);
}

#[track_caller]
fn choose_pane(app: &mut AppHarness, pane: &str) {
    app.click_role("radio", pane);
    settle(app);
    assert!(app.has_state("radio", pane, "checked"), "{pane} is the chosen pane");
}

/// Presses Tab (or Shift+Tab) until the node keyed `target` has focus (`tabTo`).
#[track_caller]
fn tab_to(app: &mut AppHarness, target: &str, chord: &str) {
    for _ in 0..60 {
        if focused_on(app, target) {
            return;
        }
        app.press(chord);
    }
    panic!("{chord} never reached {target}; focus is on {:?}", app.h.focused());
}

fn focused_on(app: &AppHarness, key: &str) -> bool {
    app.h.by_key(key).is_some_and(|n| n.info.focused)
}

type Box4 = [f32; 4];

fn right(b: Box4) -> f32 {
    b[0] + b[2]
}

/// Two boxes share no area (`apart`).
fn apart(a: Box4, b: Box4) -> bool {
    right(a) <= b[0] + 0.5 || right(b) <= a[0] + 0.5 || a[1] + a[3] <= b[1] + 0.5 || b[1] + b[3] <= a[1] + 0.5
}

/// `[data-design-mode="true"]`: the design chat column.
#[track_caller]
fn chat_column(app: &AppHarness) -> Box4 {
    assert!(app.state().is_open_chat_design_mode_on());
    app.h.by_key("design-chat-column").expect("the chat column").info.rect
}

/// `canvasRegion(page).boundingBox()`.
#[track_caller]
fn canvas_box(app: &AppHarness) -> Box4 {
    app.h.by_key("design-canvas-column").expect("the canvas column").info.rect
}

/// No two pieces overlap and none leaves `bounds` on the checked sides.
#[track_caller]
fn expect_clear(pieces: &[(String, Box4)], bounds: Box4, check_bottom: bool) {
    let mut found = Vec::new();
    for (name, b) in pieces {
        let below = check_bottom && b[1] + b[3] > bounds[1] + bounds[3] + 0.5;
        if b[0] < bounds[0] - 0.5 || right(*b) > right(bounds) + 0.5 || below {
            found.push(format!("{name} spills out: {b:?} of {bounds:?}"));
        }
    }
    for (i, (one, a)) in pieces.iter().enumerate() {
        for (two, b) in &pieces[i + 1..] {
            if !apart(*a, *b) {
                found.push(format!("{one} {a:?} overlaps {two} {b:?}"));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

fn shown(app: &AppHarness, within: &str, role: &str) -> Vec<(String, Box4)> {
    app.within(within, role)
        .into_iter()
        .filter(|n| n.info.rect[2] > 1.0 && n.info.rect[3] > 1.0)
        .map(|n| (n.name().unwrap_or("unnamed").to_owned(), n.info.rect))
        .collect()
}

/// `expectHeaderClear`.
#[track_caller]
fn expect_header_clear(app: &AppHarness) {
    let header = app.h.by_key(TOP_BAR_KEY).expect("the top bar");
    let heading = app.within(&header.info.path, "heading").into_iter().next().expect("the title heading");
    let in_title = format!("{}/", heading.info.path);
    let mut pieces = Vec::new();
    if heading.info.rect[2] > 1.0 {
        pieces.push(("title".to_owned(), heading.info.rect));
    }
    pieces.extend(
        app.within(&header.info.path, "button")
            .into_iter()
            .filter(|n| !n.info.path.starts_with(&in_title) && n.info.rect[2] > 1.0 && n.info.rect[3] > 1.0)
            .map(|n| (n.name().unwrap_or("unnamed").to_owned(), n.info.rect)),
    );
    pieces.extend(shown(app, &header.info.path, "radiogroup"));
    assert!(pieces.len() > 2, "{pieces:?}");
    expect_clear(&pieces, header.info.rect, false);
}

/// `expectComposerFooterClear`. The composer's buttons are its footer's controls: an empty draft has
/// no attachment or comment above them.
#[track_caller]
fn expect_composer_footer_clear(app: &AppHarness, design_mode: bool) {
    let composer = app.h.by_key(COMPOSER_KEY).expect("the composer");
    let pieces = shown(app, &composer.info.path, "button");
    let names: Vec<&str> = pieces.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"Attach files or images"), "{names:?}");
    let primary = ["Send message", "Queue message", "Set up Aiden Live", "Start Aiden Live"];
    assert!(names.iter().any(|name| primary.contains(name)), "{names:?}");
    assert_eq!(names.iter().any(|name| name.starts_with("Context usage")), !design_mode, "{names:?}");
    expect_clear(&pieces, composer.info.rect, true);
}

/// `expectCanvasChrome`.
#[track_caller]
fn expect_canvas_chrome(app: &mut AppHarness) {
    settle(app);
    let canvas = design_canvas(app).expect("the canvas");
    let toolbar = |name: &str| {
        app.within(&canvas.info.path, "toolbar").into_iter().find(|n| n.name() == Some(name)).expect("canvas toolbar")
    };
    let (tools, zoom) = (toolbar("Canvas tools"), toolbar("Zoom"));
    let region = canvas_box(app);
    for bar in [&tools, &zoom] {
        let b = bar.info.rect;
        assert!(app.hittable(bar), "{:?} is on screen at {b:?}", bar.name());
        assert!(b[0] >= region[0] - 0.5 && right(b) <= right(region) + 0.5, "{b:?} in {region:?}");
        assert!(b[1] >= region[1] - 0.5 && b[1] + b[3] <= region[1] + region[3] + 0.5, "{b:?} in {region:?}");
    }
    assert!(apart(tools.info.rect, zoom.info.rect));
    // The canvas's buttons are the chat top bar's size, not a larger set of their own.
    let bar_button = app.button("Design mode").expect("the toggle").info.rect[3];
    let first_tool = app.within(&tools.info.path, "button").into_iter().next().expect("a tool");
    let zoom_in =
        app.within(&zoom.info.path, "button").into_iter().find(|n| n.name() == Some("Zoom in")).expect("Zoom in");
    for button in [first_tool, zoom_in] {
        assert!(app.hittable(&button));
        assert!((button.info.rect[3] - bar_button).abs() <= 0.5, "{:?}", button.info.rect);
    }
    // The chrome beside the rail stays inside the canvas too.
    for (name, b) in shown(app, &canvas.info.path, "button") {
        assert!(b[0] >= region[0] - 0.5 && right(b) <= right(region) + 0.5, "{name} {b:?} in {region:?}");
    }
}

/// `expectComposerCentredInColumn`.
#[track_caller]
fn expect_composer_centred_in_column(app: &AppHarness) {
    let outer = chat_column(app);
    let inner = app.h.by_key(COMPOSER_KEY).expect("the composer").info.rect;
    // Rune keeps a scrollbar gutter at the transcript's end, as a classic scrollbar does.
    let gutter = aiden_ui::components::shell::SCROLLBAR_GUTTER;
    let (left, right) = (inner[0] - outer[0], right(outer) - right(inner) - gutter);
    assert!((left - right).abs() <= 2.0, "left {left}, right {right}");
    assert!(right <= 24.0, "right {right}");
}

fn composer_shown(app: &AppHarness) -> bool {
    app.h.by_key(COMPOSER_INPUT_KEY).is_some_and(|n| app.hittable(&n))
}

/// ts: design mode puts the chat beside a canvas, stays with its chat and gives the panel back on exit
#[test]
fn design_mode_puts_the_chat_beside_a_canvas_stays_with_its_chat_and_gives_the_panel_back_on_exit() {
    let mut app = open_two_chats();
    set_display_width(&mut app, 1440);
    set_window_width(&mut app, 1440.0);

    // Before entry: the Files tab is open in the Environment panel.
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    let panel = |a: &AppHarness| a.role("complementary", "Environment work surface");
    app.wait_until("the Environment panel", |a| panel(a).is_some());
    let path = panel(&app).expect("panel").info.path;
    let files = app.within(&path, "button").into_iter().find(|n| n.name() == Some("Files")).expect("Files");
    app.h.click_node(&files);
    app.wait_until("the Files tab", |a| a.has_state("tab", "Files", "selected"));
    assert!(!design_mode_pressed(&app));

    type_slash_command(&mut app, "/design");
    wait_for_layout(&mut app, "split");
    assert!(design_mode_pressed(&app));
    assert_eq!(app.all("region").iter().filter(|n| n.name() == Some("Design canvas")).count(), 1);
    app.wait_until("the empty canvas", |a| a.has_text(EMPTY_CANVAS));
    assert!(panel(&app).is_none());
    assert!(canvas_button(&app, "Inspect").is_some());
    assert!(app.button("Hide sidebar").is_some());

    // The chat is a 420 px column and the canvas takes the rest of the window.
    let (column, canvas) = (chat_column(&app), canvas_box(&app));
    assert_eq!(right(canvas).round(), 1440.0);
    assert!((column[2] - 420.0).abs() <= 2.0, "{column:?}");
    assert!((canvas[0] - right(column)).abs() <= 1.0, "{column:?} {canvas:?}");
    assert!(canvas[2] >= 320.0);

    // The sidebar shows only this workspace's chats, under ‹ All workspaces and a workspace heading.
    let scope = scope_list(&app).expect("the scoped list").info.path;
    assert!(app.within(&scope, "button").iter().any(|n| n.name() == Some("All workspaces")));
    assert!(app.within(&scope, "heading").iter().any(|n| n.name() == Some(WORKSPACE_NAME)));
    assert!(sidebar_chat(&app, DESIGN_CHAT).is_some());
    assert!(sidebar_chat(&app, NOTES_CHAT).is_none());
    expect_canvas_chrome(&mut app);
    expect_composer_footer_clear(&app, true);
    expect_composer_centred_in_column(&app);

    // Expand hides the sidebar so the chat and the canvas fill the window, and Minimize brings it
    // back. Focus stays on the button as its label swaps.
    click_canvas_button(&mut app, "Expand canvas");
    assert!(app.button("Show sidebar").is_some());
    assert!(chat_column(&app)[0] <= 1.0);
    assert_eq!(layout(&app), "split");
    assert!(canvas_button(&app, "Minimize canvas").expect("Minimize").info.focused);
    expect_canvas_chrome(&mut app);
    click_canvas_button(&mut app, "Minimize canvas");
    assert!(app.button("Hide sidebar").is_some());
    assert!(canvas_button(&app, "Expand canvas").expect("Expand").info.focused);

    // ⇧⌘\ does the same from the message box.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press(EXPAND_SHORTCUT);
    app.wait_until("Minimize canvas", |a| canvas_button(a, "Minimize canvas").is_some());
    app.press(EXPAND_SHORTCUT);
    app.wait_until("the sidebar", |a| a.button("Hide sidebar").is_some());
    settle(&mut app);

    // Escape belongs to whatever has focus; it never leaves design mode.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Escape");
    let region = design_canvas(&app).expect("canvas").info.rect;
    app.h.click_at(region[0] + 40.0, region[1] + 200.0);
    app.press("Escape");
    settle(&mut app);
    assert_eq!(layout(&app), "split");

    // A reload keeps design mode on for this chat, and never resizes the window.
    let mut app = reload(app, 1440);
    wait_for_layout(&mut app, "split");
    assert!(scope_list(&app).is_some());
    assert_eq!(window_width(&app), 1440.0);

    // Enter on ‹ All workspaces shows every workspace again, still in design mode, with a way back.
    app.h.focus(SCOPE_BACK_KEY);
    app.press("Enter");
    app.wait_until("every workspace", |a| scope_list(a).is_none());
    assert_eq!(layout(&app), "split");
    let show_only = format!("Show only {WORKSPACE_NAME}");
    assert!(app.button(&show_only).is_some());

    // Another chat has its own, normal layout; coming back brings design mode back.
    open_sidebar_chat(&mut app, NOTES_CHAT);
    wait_for_layout(&mut app, "off");
    assert!(design_canvas(&app).is_none());
    assert!(!design_mode_pressed(&app));
    open_sidebar_chat(&mut app, DESIGN_CHAT);
    wait_for_layout(&mut app, "split");
    // The person chose All workspaces for this chat, which holds for the window session.
    assert!(scope_list(&app).is_none());
    app.click_button(&show_only);
    app.wait_until("the scoped list", |a| scope_list(a).is_some());

    // The shortcut leaves design mode and gives back the Files tab and the full sidebar.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press(DESIGN_SHORTCUT);
    wait_for_layout(&mut app, "off");
    assert!(panel(&app).is_some());
    assert!(app.has_state("tab", "Files", "selected"));
    assert!(sidebar_chat(&app, NOTES_CHAT).is_some());
    assert!(app.button("Hide sidebar").is_some());

    // The top-bar button turns it back on, scoped to the workspace again.
    app.click_button("Design mode");
    wait_for_layout(&mut app, "split");
    assert!(scope_list(&app).is_some());

    // Keyboard focus: Shift+Tab back from the composer to the toggle, then Tab on to the divider.
    app.click_key(COMPOSER_INPUT_KEY);
    let toggle = app.button("Design mode").expect("the toggle").info.key.expect("its key");
    tab_to(&mut app, &toggle, "shift+Tab");
    tab_to(&mut app, LAYOUT_DIVIDER_KEY, "Tab");

    // At its narrowest (360 px) the column's top bar still keeps every control clear of the title.
    app.press("Home");
    app.wait_until("the 360 px column", |a| chat_column(a)[2].round() == 360.0);
    settle(&mut app);
    expect_header_clear(&app);
    assert!(app.button("Show terminal").is_none() && app.button("Hide terminal").is_none());
    // The composer footer fits the narrow column without drawing one control over another.
    expect_composer_footer_clear(&app, true);
    // A truncated title still shows all of itself on hover.
    assert!(app.h.hover(TITLE_KEY));
    let delay = app.h.rt.help_delay;
    app.h.rt.frame(delay + 0.1);
    assert_eq!(app.h.rt.help_tooltip().map(|(text, _)| text.to_owned()).as_deref(), Some(DESIGN_CHAT));
    app.press("End");
    app.press(DESIGN_SHORTCUT);
    wait_for_layout(&mut app, "off");

    // The slash palette offers /design here.
    app.click_key(COMPOSER_INPUT_KEY);
    app.type_text("/des");
    app.wait_until("/design in the palette", |a| {
        a.all("option").iter().any(|n| n.name().is_some_and(|n| n.contains("Design mode")))
    });
}

/// rust-only (`readSidebarCollapsedByDesign`, `design-layout.tsx:434`): Aiden quit while design mode
/// had the sidebar closed, so the next start, which is not in design mode, has it open again.
#[test]
fn a_sidebar_design_mode_closed_is_open_at_the_next_start() {
    let mut app = open_two_chats();
    open_sidebar_chat(&mut app, NOTES_CHAT);
    set_display_width(&mut app, 1000);
    set_window_width(&mut app, 800.0);
    app.wait_until("the sidebar", |a| a.button("Hide sidebar").is_some());
    app.click_button("Design mode");
    wait_for_layout(&mut app, "split");
    assert!(app.button("Show sidebar").is_some());
    // The newest chat opens at a start, and design mode is off there.
    let mut app = app.relaunch();
    app.wait_until("the other chat", |a| a.role("heading", DESIGN_CHAT).is_some());
    assert_eq!(layout(&app), "off");
    app.wait_until("the sidebar at the next start", |a| a.button("Hide sidebar").is_some());
    // A sidebar the person closed stays closed.
    app.click_button("Hide sidebar");
    app.wait_until("the closed sidebar", |a| a.button("Show sidebar").is_some());
    let mut app = app.relaunch();
    settle(&mut app);
    assert!(app.button("Show sidebar").is_some());
}

/// ts: design mode fits narrow windows: split beside the sidebar, stacked below 680 px, and resizes only for a person
#[test]
fn design_mode_fits_narrow_windows_and_resizes_only_for_a_person() {
    let mut app = open_two_chats();
    // A display too narrow to widen into, so nothing below may offer to widen.
    set_display_width(&mut app, 1000);
    set_window_width(&mut app, 1440.0);
    assert!(app.button("Hide sidebar").is_some());
    type_slash_command(&mut app, "/design");
    wait_for_layout(&mut app, "split");

    // At 1000 px the chat and canvas still fit beside the open sidebar.
    set_window_width(&mut app, 1000.0);
    assert!(app.button("Hide sidebar").is_some());
    assert_eq!(layout(&app), "split");
    assert_eq!(right(canvas_box(&app)).round(), 1000.0);
    let canvas = canvas_box(&app);
    assert!(canvas[2] >= 320.0, "{canvas:?} beside {:?}", chat_column(&app));
    // The 320 px canvas keeps its tool rail and zoom controls.
    expect_canvas_chrome(&mut app);
    expect_composer_footer_clear(&app, true);
    expect_composer_centred_in_column(&app);
    app.click_button("Hide sidebar");
    app.wait_until("the sidebar to close", |a| a.button("Show sidebar").is_some());
    settle(&mut app);
    assert_eq!(layout(&app), "split");
    // Hiding the sidebar by hand is the expanded layout, so the canvas offers Minimize.
    assert!(canvas_button(&app, "Minimize canvas").is_some());
    expect_canvas_chrome(&mut app);

    // Below 680 px of content the panes stack behind a Chat | Canvas switch. The display cannot
    // take a wider window, so there is no banner.
    set_window_width(&mut app, 640.0);
    assert_eq!(layout(&app), "stacked");
    assert!(app.has_state("radio", "Chat", "checked"));
    assert!(composer_shown(&app));
    assert!(design_canvas(&app).is_none());
    assert!(!app.has_text(BANNER));
    assert_eq!(window_width(&app), 640.0);
    expect_header_clear(&app);
    expect_composer_footer_clear(&app, true);

    choose_pane(&mut app, "Canvas");
    assert!(design_canvas(&app).is_some());
    assert!(app.has_text(EMPTY_CANVAS));
    assert!(!composer_shown(&app));
    expect_canvas_chrome(&mut app);
    choose_pane(&mut app, "Chat");
    assert!(composer_shown(&app));

    // On a display with room to widen, a reload shows the banner but leaves the window alone.
    let mut app = reload(app, 1440);
    wait_for_layout(&mut app, "stacked");
    assert!(app.has_text(BANNER));
    assert!(app.button("Widen window").is_some());
    assert_eq!(window_width(&app), 640.0);
    // The banner is below the header, clear of the Chat | Canvas switch, and the conversation
    // starts below it instead of underneath it.
    let banner = app.h.by_key(BANNER_SLOT_KEY).expect("the banner").info.rect;
    let header = app.h.by_key(TOP_BAR_KEY).expect("the top bar").info.rect;
    let under_banner = banner[1] + banner[3] - 0.5;
    assert!(banner[1] >= header[1] + header[3] - 0.5, "{banner:?} {header:?}");
    assert!(apart(banner, app.role("radiogroup", "Design mode view").expect("the switch").info.rect));
    let log = app.all("log").into_iter().next().expect("the conversation").info.path;
    let first = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.path.starts_with(&log) && e.text.as_deref() == Some(DESIGN_CHAT))
        .expect("the first message");
    assert!(first.rect[1] >= under_banner, "{:?} under {banner:?}", first.rect);
    // The canvas pane starts below the banner too.
    choose_pane(&mut app, "Canvas");
    assert!(app.has_text(BANNER));
    assert!(canvas_box(&app)[1] >= under_banner);
    expect_canvas_chrome(&mut app);
    choose_pane(&mut app, "Chat");
    assert!(composer_shown(&app));

    // Switching chats never resizes either. The design chat scopes the sidebar to its workspace,
    // so step out to All workspaces to reach the other chat.
    app.click_button("Show sidebar");
    app.click_button("All workspaces");
    open_sidebar_chat(&mut app, NOTES_CHAT);
    wait_for_layout(&mut app, "off");
    assert!(!app.has_text(BANNER));
    if app.button("Show sidebar").is_some() {
        app.click_button("Show sidebar");
    }
    open_sidebar_chat(&mut app, DESIGN_CHAT);
    // The overlay sidebar stays open after a pick; Escape closes it.
    app.press("Escape");
    app.wait_until("the sidebar sheet closes", |a| !a.state().shell.split.state().compact_open());
    wait_for_layout(&mut app, "stacked");
    assert!(app.has_text(BANNER));
    assert_eq!(window_width(&app), 640.0);

    // Dismiss hides the banner; Widen window makes room and the split comes back.
    app.click_button("Dismiss");
    app.wait_until("the banner to go", |a| !a.has_text(BANNER));
    let mut app = reload(app, 1440);
    app.click_button("Widen window");
    app.wait_until("the wider window", |a| window_width(a) >= 1024.0);
    wait_for_layout(&mut app, "split");
    assert!(!app.has_text(BANNER));
    app.press(DESIGN_SHORTCUT);
    wait_for_layout(&mut app, "off");

    // A person's entry at 800 px makes room by collapsing the sidebar, and exit gives it back.
    set_window_width(&mut app, 800.0);
    // Earlier steps hid the sidebar by hand; open it again first.
    if app.button("Show sidebar").is_some() {
        app.click_button("Show sidebar");
    }
    app.wait_until("the sidebar", |a| a.button("Hide sidebar").is_some());
    app.click_button("Design mode");
    wait_for_layout(&mut app, "split");
    assert!(app.button("Show sidebar").is_some());
    assert_eq!(window_width(&app), 800.0);
    app.click_button("Design mode");
    wait_for_layout(&mut app, "off");
    assert!(app.button("Hide sidebar").is_some());

    // At 640 px collapsing is not enough, so the person's entry widens the window instead.
    set_window_width(&mut app, 640.0);
    type_slash_command(&mut app, "/design");
    app.wait_until("the wider window", |a| window_width(a) >= 1024.0);
    wait_for_layout(&mut app, "split");
    assert!(!app.has_text(BANNER));
    app.press(DESIGN_SHORTCUT);
    wait_for_layout(&mut app, "off");

    // Outside design mode a narrow window's composer degrades the same way.
    set_window_width(&mut app, 420.0);
    expect_composer_footer_clear(&app, false);
}
