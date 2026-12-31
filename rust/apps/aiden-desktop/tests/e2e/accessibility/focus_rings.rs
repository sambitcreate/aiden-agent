//! port-of: tests/e2e/accessibility.spec.ts
//!
//! The focus-ring case of main #1262: a ring draws 4 pt outside its control, and the box that
//! scrolls or clips around the control must leave room for it.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, option_key};
use aiden_json::{Value, json};
use aiden_rune_test::Node;
use aiden_ui::focus::RING_REACH;
use rune::runtime::ElementInfo;

/// The sides on which a box around `control` cuts off a ring `reach` points outside it
/// (`clippedFocusRing`).
fn cut_ring(app: &AppHarness, control: &ElementInfo, reach: f32) -> Vec<String> {
    let mut cut = Vec::new();
    let [x, y, w, h] = control.rect;
    for b in app.h.elements() {
        if !b.clips || !control.path.starts_with(&format!("{}/", b.path)) {
            continue;
        }
        let [bx, by, bw, bh] = b.rect;
        let gaps = [
            ("left", x - reach - bx),
            ("right", bx + bw - (x + w + reach)),
            ("top", y - reach - by),
            ("bottom", by + bh - (y + h + reach)),
        ];
        for (side, gap) in gaps {
            if gap < -0.5 {
                cut.push(format!("{side} {:.1} by {}", -gap, b.key.as_deref().unwrap_or(&b.path)));
            }
        }
    }
    cut
}

/// The ring `control` draws with keyboard focus is whole.
#[track_caller]
fn assert_whole_ring(app: &mut AppHarness, control: &Node, reach: f32) {
    app.h.focus(control.key());
    app.h.settle();
    let control = app.h.by_key(control.key()).expect("the focused control");
    assert!(control.info.focus_visible, "{:?} has keyboard focus", control.name());
    assert_eq!(cut_ring(app, &control.info, reach), Vec::<String>::new(), "around {:?}", control.name());
}

/// Every control on screen has room for its ring. Controls whose ring lies inside them, and
/// dividers, whose line is their mark, are left to `skip`.
#[track_caller]
fn assert_rings_have_room(app: &mut AppHarness, surface: &str, skip: &[&str]) {
    app.pump();
    app.h.settle();
    let mut cut = Vec::new();
    for control in app.h.elements() {
        let key = control.key.as_deref().unwrap_or_default();
        if !control.focusable
            || control.inert
            || control.rect[2] == 0.0
            || control.role == "separator"
            // Text entry draws no ring (`aiden_ui::focus`), and this field scrolls in a box of its size.
            || key == COMPOSER_INPUT_KEY
            || skip.iter().any(|skip| key.starts_with(skip))
            // Scrolled out of its list, whole or in part.
            || !cut_ring(app, &control, 0.0).is_empty()
        {
            continue;
        }
        let sides = cut_ring(app, &control, RING_REACH);
        if !sides.is_empty() {
            cut.push(format!("{} {key}: {sides:?}", control.role));
        }
    }
    assert!(cut.is_empty(), "{surface}: {cut:#?}");
}

/// ts: keyboard focus rings are not cut off by the strips and lists that hold them
#[test]
fn keyboard_focus_rings_are_not_cut_off_by_the_strips_and_lists_that_hold_them() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1600.0, 900.0));

    // The first row of a scrolling sidebar list.
    let new_agent = app.button("New Agent").expect("New Agent");
    assert_whole_ring(&mut app, &new_agent, RING_REACH);
    assert_rings_have_room(&mut app, "the main window", &[]);

    // The tabs of the Environment panel's sideways-scrolling strip draw their ring inside them;
    // their close buttons, and the strip's own room, take the usual one.
    app.click_button("Show Environment");
    app.click_button("Context");
    app.wait_until("the Context tab", |a| a.role("tab", "Context").is_some());
    let first_tab = app.role("tab", "Context").expect("the first tab");
    assert_whole_ring(&mut app, &first_tab, RING_REACH);
    assert_rings_have_room(&mut app, "the Environment panel", &[]);

    // A divider's focus mark is its own thickened line; it draws no ring.
    for divider in ["Resize sidebar", "Resize environment panel"] {
        let divider = app.role("separator", divider).expect("the divider");
        app.h.focus(divider.key());
        app.h.settle();
        assert_eq!(divider_mark(&app, &divider), (2.0, true), "{:?}", divider.name());
        app.h.focus(new_agent.key());
        app.h.settle();
        assert_eq!(divider_mark(&app, &divider), (1.0, false), "{:?}", divider.name());
    }

    app.click_button("Show terminal");
    app.wait_until("the terminal", |a| a.role("separator", "Resize terminal drawer").is_some());
    assert_rings_have_room(&mut app, "the terminal", &[]);
    app.click_button("Scheduled");
    app.wait_until("the suggestions", |a| a.h.by_key("sched-suggestion-0").is_some());
    // Rows that fill a clipped card draw their ring inside them.
    assert_rings_have_room(&mut app, "Scheduled", &["sched-suggestion-"]);
    app.press("Meta+,");
    app.wait_until("Settings", |a| a.starting_with("button", "Back to app").is_some());
    assert_rings_have_room(&mut app, "Settings", &[]);
}

/// The width of `divider`'s widest visible line, and whether that is its focus mark.
fn divider_mark(app: &AppHarness, divider: &Node) -> (f32, bool) {
    let focus = aiden_ui::Pal::new(&app.state().applied).focus_ring;
    let within = format!("{}/", divider.info.path);
    let lines = app.h.elements().into_iter().filter(|e| e.path.starts_with(&within));
    lines
        .filter_map(|line| line.effective_fill.filter(|fill| fill.a > 0.0).map(|fill| (line.rect[2], fill == focus)))
        .fold((0.0, false), |widest, line| if line.0 > widest.0 { line } else { widest })
}

/// ts: keyboard focus rings are not cut off by the strips and lists that hold them
#[test]
fn a_question_cards_tabs_and_last_option_have_room_for_their_rings() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let question = |question: &str, header: &str, options: [(&str, &str); 2]| {
        let options: Vec<Value> =
            options.iter().map(|(label, about)| json!({ "label": *label, "description": *about })).collect();
        json!({ "question": question, "header": header, "options": (Value::Array(options)) })
    };
    let questions = vec![
        question(
            "Which database should the new service use?",
            "Database",
            [("Postgres", "Matches the rest of the stack."), ("SQLite", "Simplest to run.")],
        ),
        question("Where should it run?", "Hosting", [("Fly", "Close to users."), ("Render", "Simple deploys.")]),
    ];
    let Value::Object(arguments) = json!({ "questions": (Value::Array(questions)) }) else { panic!("an object") };
    let prompt = "Ask two questions for the focus ring check";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments }],
            final_text: "Thanks.".to_owned(),
        })
        .expect("a scenario");
    app.send(prompt);
    app.wait_until("the question", |a| a.starting_with("heading", "Which database").is_some());
    app.wait_for_toasts_to_clear();
    let first_tab = app.starting_with("tab", "1. Database").expect("the first tab");
    assert_whole_ring(&mut app, &first_tab, RING_REACH);
    let last_option = app.h.by_key(&option_key(0, 1)).expect("the last option");
    assert_whole_ring(&mut app, &last_option, RING_REACH);
}
