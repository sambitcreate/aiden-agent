//! port-of: renderer/components/assistant/live-screen-source-picker.test.tsx

use aiden_feature_live::live_screen_source_picker::{
    LiveScreenSource, LiveScreenSourceAction, live_screen_source_picker,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

use crate::{click_key, has_text, test_look};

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
    picks: Vec<LiveScreenSourceAction>,
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let (p, t) = test_look();
    live_screen_source_picker(&s.sources, |s: &mut App, action| s.picks.push(action), &p, &t)
        .unwrap_or_else(|| col().key("empty-picker"))
}

fn mount(sources: Vec<LiveScreenSource>) -> Harness<App> {
    Harness::mount(App { sources, picks: Vec::new() }, view, (600.0, 400.0), true)
}

/// ts: Aiden's screen picker lists screens and windows as radios and shares the chosen one
#[test]
fn aidens_screen_picker_lists_screens_and_windows_as_radios_and_shares_the_chosen_one() {
    let mut h = mount(sources());
    assert!(h.by_key("live-screen-source-picker").is_some());
    assert!(has_text(&h, "Entire screen"));
    assert!(has_text(&h, "Editor"));
    click_key(&mut h, "live-source-window-9-0");
    assert_eq!(h.state().picks, vec![LiveScreenSourceAction::Choose("window:9:0".to_owned())]);
}

/// ts: Cancel answers the picker with no source
#[test]
fn cancel_answers_the_picker_with_no_source() {
    let mut h = mount(sources());
    click_key(&mut h, "live-source-cancel");
    assert_eq!(h.state().picks, vec![LiveScreenSourceAction::Cancel]);
}

/// ts: no picker is shown when there is nothing to choose from
#[test]
fn no_picker_is_shown_when_there_is_nothing_to_choose_from() {
    let h = mount(Vec::new());
    assert!(h.by_key("live-screen-source-picker").is_none());
}
