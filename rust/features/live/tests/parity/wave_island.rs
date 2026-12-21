//! rust-only: the ribbon's wave is an island. A frame of it draws the wave and nothing else, and
//! the window looks as if the whole view had run.

use std::cell::Cell;

use aiden_feature_live::live_ribbon::{LiveRibbonAction, LiveRibbonMark, LiveRibbonState, live_ribbon, ribbon_view};
use aiden_feature_live::wave_island::LIVE_RIBBON_WAVE_ISLAND_KEY;
use aiden_rune_test::Harness;
use rune::{Cx, El, Tx, col};

use crate::{has_text, test_look};

struct IslandApp {
    state: LiveRibbonState,
    /// Draws every frame through the whole view, as the ribbon did before the island.
    whole_view: bool,
    /// What Live's voice does next, one level a frame, unseen by the view.
    voice: Vec<f64>,
    views: Cell<u32>,
}

fn view(s: &IslandApp, _cx: &mut Cx<IslandApp>) -> El {
    s.views.set(s.views.get() + 1);
    let (p, t) = test_look();
    let ribbon = live_ribbon(
        &ribbon_view(s.state.clone(), None),
        |app: &mut IslandApp, action| {
            if action == LiveRibbonAction::ToggleMute {
                app.state.muted = !app.state.muted;
            }
        },
        &p,
        &t,
    );
    col().w_full().h_full().justify_end().items_center().child(ribbon)
}

fn poll(s: &mut IslandApp, _now: f64, tx: &mut Tx) -> bool {
    if !s.voice.is_empty() {
        s.state.output_level = s.voice.remove(0);
    }
    if s.whole_view { s.state.animate_wave(tx) } else { s.state.step_wave(tx) }
}

fn mount(state: LiveRibbonState, whole_view: bool) -> Harness<IslandApp> {
    let app = IslandApp { state, whole_view, voice: Vec::new(), views: Cell::new(0) };
    let mut h = Harness::mount(app, view, (900.0, 300.0), true);
    h.rt.poll = Some(poll);
    h.advance(50.0);
    h
}

fn speaking() -> LiveRibbonState {
    LiveRibbonState { mark_state: LiveRibbonMark::Speaking, output_level: 0.2, ..Default::default() }
}

fn amplitude_shape(h: &Harness<IslandApp>) -> String {
    format!("{:?}", h.state().state.wave.lock().unwrap().as_ref().unwrap().shape().ops)
}

#[test]
fn a_running_wave_redraws_itself_without_the_view() {
    let _verify = rune::memo::verify::guard_region_verify(rune::memo::MemoVerifyMode::WARN);
    let mut h = mount(speaking(), false);
    let (views, before) = (h.state().views.get(), h.rt.retained_stats());
    let drawn = amplitude_shape(&h);

    h.advance(1_000.0);

    let after = h.rt.retained_stats();
    assert_eq!(h.state().views.get(), views, "no frame ran the whole view");
    assert!(after.splices >= before.splices + 50, "the wave moved every frame: {before:?} -> {after:?}");
    assert_eq!(after.fallbacks, before.fallbacks, "{after:?}");
    assert_ne!(amplitude_shape(&h), drawn, "and it did move");
    assert_eq!(h.rt.verify_retained_regions(), Vec::<String>::new(), "the wave on screen is the current one");
}

#[test]
fn a_wave_in_its_island_is_painted_as_the_whole_view_paints_it() {
    let voice: Vec<f64> = (0..40).map(|i| f64::from(i % 9) / 9.0).collect();
    let mut island = mount(speaking(), false);
    let mut whole = mount(speaking(), true);
    for h in [&mut island, &mut whole] {
        h.update(|app, _| app.voice.clone_from(&voice));
        h.advance(500.0);
    }
    assert!(whole.state().views.get() > island.state().views.get() + 20, "one of them runs the view each frame");
    assert_eq!(amplitude_shape(&island), amplitude_shape(&whole), "both followed the voice alike");
    let (Some(island), Some(whole)) = (island.snap(), whole.snap()) else { return };
    assert_eq!((island.width, island.height), (whole.width, whole.height));
    assert!(island.rgba == whole.rgba, "the island's pixels differ from the whole view's");
}

#[test]
fn everything_else_on_the_pill_still_takes_the_whole_view() {
    let mut h = mount(speaking(), false);
    assert!(has_text(&h, "Speaking"));
    let views = h.state().views.get();
    assert!(h.click("live-ribbon-mute") || h.by_role("button", "Mute microphone").is_some_and(|n| h.click(n.key())));
    h.advance(100.0);
    assert!(h.state().state.muted);
    assert!(h.state().views.get() > views, "a press redraws the pill");
    h.update(|app, _| {
        app.state.mark_state = LiveRibbonMark::Listening;
        app.state.listening = true;
    });
    h.advance(100.0);
    assert!(!has_text(&h, "Speaking") && has_text(&h, "mic off"), "and so does another state");
}

#[test]
fn a_still_or_hidden_wave_asks_for_no_frames() {
    for state in [LiveRibbonState { reduce_motion: true, ..speaking() }, LiveRibbonState { hidden: true, ..speaking() }]
    {
        let mut h = mount(state, false);
        h.advance(100.0);
        let (views, before) = (h.state().views.get(), h.rt.retained_stats());
        h.advance(1_000.0);
        let after = h.rt.retained_stats();
        assert_eq!((h.state().views.get(), after.regions_rebuilt), (views, before.regions_rebuilt));
        assert_eq!(h.rt.wake_deadline(), None, "nothing is due");
        assert!(h.by_key(LIVE_RIBBON_WAVE_ISLAND_KEY).is_some(), "the wave keeps its place in the pill");
    }
}
