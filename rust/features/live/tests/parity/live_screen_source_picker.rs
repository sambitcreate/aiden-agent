//! port-of: renderer/components/assistant/live-screen-source-picker.test.tsx

use aiden_feature_live::live_screen_source_picker::{
    LiveScreenSource, LiveScreenSourceAction, LiveScreenSourceLook, live_screen_source_picker,
};
use aiden_rune_test::Harness;
use aiden_ui::Motion;
use rune::{Cx, El, col};

use crate::{click_key, has_text, states, test_look};

fn sources() -> Vec<LiveScreenSource> {
    vec![
        LiveScreenSource {
            id: "screen:0:0".to_owned(),
            name: "Entire screen".to_owned(),
            thumbnail: "data:image/png;base64,AAAA".to_owned(),
        },
        LiveScreenSource { id: "window:9:0".to_owned(), name: "Editor".to_owned(), thumbnail: String::new() },
    ]
}

struct App {
    sources: Vec<LiveScreenSource>,
    selected: Option<String>,
    picks: Vec<LiveScreenSourceAction>,
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let (p, t) = test_look();
    let look = LiveScreenSourceLook { selected: s.selected.as_deref(), viewport: (900.0, 700.0) };
    let act = |s: &mut App, action| match action {
        LiveScreenSourceAction::Select(id) => s.selected = Some(id),
        action => s.picks.push(action),
    };
    live_screen_source_picker(&s.sources, look, |_| None, act, &Motion::new(true), &p, &t)
        .unwrap_or_else(|| col().key("empty-picker"))
}

fn mount(sources: Vec<LiveScreenSource>) -> Harness<App> {
    Harness::mount(App { sources, selected: None, picks: Vec::new() }, view, (900.0, 700.0), true)
}

/// ts: Aiden's screen picker lists screens and windows as radios and shares the chosen one
#[test]
fn aidens_screen_picker_lists_screens_and_windows_as_radios_and_shares_the_chosen_one() {
    let mut h = mount(sources());
    // `live-screen-source-picker.test.tsx:49-63`: the group's name, one source marked from the
    // start, and Share, which shares the marked one.
    assert!(h.by_role("radiogroup", "Screens and windows").is_some());
    assert!(states(&h, "live-source-screen-0-0").contains(&"checked".to_owned()));
    assert!(has_text(&h, "Entire screen"));
    assert!(has_text(&h, "Editor"));
    assert!(has_text(&h, "Window"));
    click_key(&mut h, "live-source-window-9-0");
    assert!(states(&h, "live-source-window-9-0").contains(&"checked".to_owned()));
    assert!(h.state().picks.is_empty(), "marking a source shares nothing");
    click_key(&mut h, "live-picker-dialog-confirm");
    assert_eq!(h.state().picks, vec![LiveScreenSourceAction::Choose("window:9:0".to_owned())]);
}

/// ts: Cancel answers the picker with no source
#[test]
fn cancel_answers_the_picker_with_no_source() {
    let mut h = mount(sources());
    click_key(&mut h, "live-picker-dialog-cancel");
    assert_eq!(h.state().picks, vec![LiveScreenSourceAction::Cancel]);
}

/// ts: no picker is shown when there is nothing to choose from
#[test]
fn no_picker_is_shown_when_there_is_nothing_to_choose_from() {
    let h = mount(Vec::new());
    assert!(h.by_key("live-screen-source-picker").is_none());
}

/// Rust-only (`assistant-live.tsx:322-329`, `grid grid-cols-2 gap-2`): sources stand two in a row,
/// and the arrows mark the next one.
#[test]
fn sources_stand_two_in_a_row_and_the_arrows_mark_the_next_one() {
    let mut all = sources();
    all.push(LiveScreenSource { id: "window:12:0".to_owned(), name: "Notes".to_owned(), thumbnail: String::new() });
    let mut h = mount(all);
    let at = |h: &Harness<App>, key: &str| h.by_key(key).expect("a card").info.rect;
    let (screen, editor, notes) =
        (at(&h, "live-source-screen-0-0"), at(&h, "live-source-window-9-0"), at(&h, "live-source-window-12-0"));
    assert_eq!((screen[1], screen[2]), (editor[1], editor[2]), "side by side, the same width");
    assert!(editor[0] > screen[0] && notes[1] > screen[1] + screen[3] && notes[0] == screen[0]);
    assert_eq!(notes[2], screen[2], "a card alone in its row is no wider");
    h.focus("live-source-screen-0-0");
    h.press("ArrowRight");
    assert_eq!(h.state().selected.as_deref(), Some("window:9:0"));
}
