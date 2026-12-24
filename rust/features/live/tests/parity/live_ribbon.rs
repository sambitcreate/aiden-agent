//! port-of: renderer/components/assistant/live-ribbon.test.tsx

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_feature_live::live_dock::{LiveDock, LiveDockEffect, LiveDockInput};
use aiden_feature_live::live_guard::{LiveGuard, picked_guard};
use aiden_feature_live::live_preferences::{LivePreferenceSaver, LivePreferencesPatch};
use aiden_feature_live::live_ribbon::{
    LIVE_GLASS_INK_HEX, LiveCornerComposer, LiveCornerContainer, LiveCornerDock, LiveCornerPanel, LiveOutlineColors,
    LivePreferencesListener, LiveRibbonAction, LiveRibbonAnchor, LiveRibbonMark, LiveRibbonMenuPreferences,
    LiveRibbonMenuState, LiveRibbonMotion, LiveRibbonOffset, LiveRibbonOffsetListener, LiveRibbonPlacementState,
    LiveRibbonSize, LiveRibbonState, LiveRibbonWaveInfo, LiveRibbonWaveProps, LiveRibbonWaveState,
    apply_live_ribbon_action, live_corner_clearance, live_outline, live_ribbon, live_ribbon_end_present,
    live_ribbon_layer, live_ribbon_menu, live_ribbon_state, measure_live_ribbon_footprint, place_live_ribbon,
    ribbon_view,
};
use aiden_feature_live::settings::{LiveVoiceAndLookSettings, aiden_live_voice_and_look_fields};
use aiden_json::{Object, Value};
use aiden_live::aiden_live_settings::{AIDEN_LIVE_VOICES, AidenLiveRibbonColors, AidenLiveSettingsFields};
use aiden_live::assistant_live_controller::{AssistantLiveCaption, LiveCaptionDirection};
use aiden_live::live_activity::{LiveActivity, LiveActivityStore};
use aiden_live::live_session_bus::{BoxFuture, LiveNoteOptions, LiveSessionBus, LiveSessionTransport, LiveToolRequest};
use aiden_live::live_voice_ending::{
    LivePlaybackState, LivePlaybackWait, LiveVoiceEnding, LiveVoiceEndingOptions, LiveVoiceEndingTarget,
    wait_for_live_playback,
};
use aiden_live::signal::AbortController;
use aiden_rune_test::Harness;
use aiden_ui::focus::FocusExt;
use rune::shape::{Op, Shape};
use rune::{Cx, El, Key, col, el};

use crate::{
    click_key, guard_of_key, has_text, is_checked, node_by_key_any, node_is_checked, status_text, subtree_text,
    test_look,
};

struct RibbonApp {
    state: LiveRibbonState,
    activity: Option<LiveActivity>,
    actions: Vec<LiveRibbonAction>,
}

fn on_ribbon(app: &mut RibbonApp, action: LiveRibbonAction) {
    app.actions.push(action);
    apply_live_ribbon_action(app.activity.as_ref(), action);
}

fn ribbon_app_view(s: &RibbonApp, _cx: &mut Cx<RibbonApp>) -> El {
    let (p, t) = test_look();
    let view = ribbon_view(s.state.clone(), s.activity.clone());
    let ribbon = live_ribbon(&view, on_ribbon, &p, &t);
    col().key("stage").w_full().h_full().justify_end().items_center().child(ribbon)
}

/// The ribbon's buttons by name, in order (`buttonNames()` in the TS test).
fn buttons(h: &Harness<RibbonApp>) -> Vec<String> {
    h.elements()
        .iter()
        .filter(|e| e.role == "button")
        .map(|e| e.label.clone().or_else(|| e.text.clone()).unwrap_or_default())
        .collect()
}

fn render_ribbon(state: LiveRibbonState, activity: Option<LiveActivity>) -> Harness<RibbonApp> {
    Harness::mount(RibbonApp { state, activity, actions: Vec::new() }, ribbon_app_view, (900.0, 700.0), true)
}

fn render_ribbon_sized(
    state: LiveRibbonState,
    activity: Option<LiveActivity>,
    viewport: (f32, f32),
) -> Harness<RibbonApp> {
    Harness::mount(RibbonApp { state, activity, actions: Vec::new() }, ribbon_app_view, viewport, true)
}

fn listening_state() -> LiveRibbonState {
    LiveRibbonState { listening: true, mark_state: LiveRibbonMark::Listening, ..Default::default() }
}

/// ts: while Live listens the pill offers mute, the voice menu and End, and says it is listening
#[test]
fn while_live_listens_the_pill_offers_mute_the_voice_menu_and_end_and_says_it_is_listening() {
    let h = render_ribbon(listening_state(), None);
    assert_eq!(buttons(&h), ["Mute microphone", "Voice, speed and colours", "End Live"]);
    assert_eq!(status_text(&h), "Listening");
}

/// ts: the captions card shows only the latest line from you and from Live
#[test]
fn the_captions_card_shows_only_the_latest_line_from_you_and_from_live() {
    use LiveCaptionDirection::{Input, Output};
    let caption = |id, direction, text: &str, final_, sealed| AssistantLiveCaption {
        id,
        direction,
        final_,
        sealed,
        text: text.to_owned(),
    };
    let mut state = LiveRibbonState { listening: true, mark_state: LiveRibbonMark::Speaking, ..Default::default() };
    state.set_captions(&[
        caption(1, Input, "Open settings", true, true),
        caption(2, Output, "Opening Settings.", true, true),
        caption(3, Input, "Now turn on OpenRouter", true, false),
        caption(4, Output, "Turning it on.", false, false),
    ]);
    let h = render_ribbon(state, None);
    let log = h.by_role("log", "Live captions").expect("the captions log");
    let prefix = format!("{}/", log.info.path);
    let lines: Vec<String> = h
        .elements()
        .iter()
        .filter(|e| e.path.starts_with(&prefix) && e.role == "text")
        .filter_map(|e| e.text.clone())
        .collect();
    assert_eq!(lines, ["You Now turn on OpenRouter", "Aiden Turning it on."]);
    assert_eq!(status_text(&h), "Speaking");
}

/// ts: mute and End reach the session, and Esc on the pill ends Live
#[test]
fn mute_and_end_reach_the_session_and_esc_on_the_pill_ends_live() {
    let mut h = render_ribbon(listening_state(), None);
    click_key(&mut h, "live-ribbon-mute");
    h.update(|app, _| app.state.muted = true);
    // Rune reports a pressed button (`aria-pressed`) as checked.
    assert!(is_checked(&h, "live-ribbon-mute"));
    assert_eq!(status_text(&h), "Live · mic off");
    click_key(&mut h, "live-ribbon-end");
    h.focus("live-ribbon-mute");
    h.press("Escape");
    h.settle();
    assert_eq!(h.state().actions, vec![LiveRibbonAction::ToggleMute, LiveRibbonAction::End, LiveRibbonAction::End]);
}

/// ts: while Live acts in Aiden the pill says what it is doing and Take over hands control back
#[test]
fn while_live_acts_in_aiden_the_pill_says_what_it_is_doing_and_take_over_hands_control_back() {
    let took_over = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&took_over);
    let mut h = render_ribbon(
        listening_state(),
        Some(LiveActivity::Acting {
            label: "Opening Settings".to_owned(),
            take_over: Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }),
        }),
    );
    assert_eq!(status_text(&h), "Opening Settings");
    assert!(has_text(&h, "Live is using Aiden"));
    assert_eq!(buttons(&h), ["Take over"]);
    click_key(&mut h, "live-ribbon-take-over");
    assert_eq!(took_over.load(Ordering::SeqCst), 1);
}

fn approval(voice: bool, can_allow: bool, answers: Arc<Mutex<Vec<String>>>) -> LiveActivity {
    let allow_answers = Arc::clone(&answers);
    let deny_answers = Arc::clone(&answers);
    LiveActivity::Approval {
        id: "a1".to_owned(),
        title: "Run npm test?".to_owned(),
        chat_title: "Fix login redirect".to_owned(),
        voice,
        allow: can_allow.then(|| {
            Arc::new(move || {
                allow_answers.lock().unwrap().push("allow".to_owned());
            }) as Arc<dyn Fn() + Send + Sync>
        }),
        deny: Arc::new(move || {
            deny_answers.lock().unwrap().push("deny".to_owned());
        }),
    }
}

fn approval_no_answers(voice: bool, can_allow: bool) -> LiveActivity {
    LiveActivity::Approval {
        id: "a1".to_owned(),
        title: "Run npm test?".to_owned(),
        chat_title: "Fix login redirect".to_owned(),
        voice,
        allow: can_allow.then(|| Arc::new(|| {}) as Arc<dyn Fn() + Send + Sync>),
        deny: Arc::new(|| {}),
    }
}

/// ts: an approval shows its request and chat with Allow and Deny, and the voice hint only when voice can answer
#[test]
fn an_approval_shows_its_request_and_chat_with_allow_and_deny_and_the_voice_hint_only_when_voice_can_answer() {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let mut h = render_ribbon(listening_state(), Some(approval(true, true, Arc::clone(&answers))));
    assert!(has_text(&h, "Run npm test?"));
    assert!(has_text(&h, "In Fix login redirect"));
    assert!(has_text(&h, "Say “allow” or “deny”"));
    assert_eq!(buttons(&h), ["Deny", "Allow"]);
    click_key(&mut h, "live-ribbon-approval-allow");
    click_key(&mut h, "live-ribbon-approval-deny");
    assert_eq!(*answers.lock().unwrap(), ["allow", "deny"]);
    assert_eq!(status_text(&h), "Needs you: Run npm test?");

    let tap = render_ribbon(listening_state(), Some(approval_no_answers(false, true)));
    assert!(!has_text(&tap, "Say “allow” or “deny”"));
    assert_eq!(buttons(&tap), ["Deny", "Allow"]);

    // An approval the ribbon cannot allow offers only Deny and sends the user to the chat.
    let deny_only = render_ribbon(listening_state(), Some(approval_no_answers(true, false)));
    assert_eq!(buttons(&deny_only), ["Deny"]);
    assert!(has_text(&deny_only, "Open “Fix login redirect” to choose"));
    assert!(has_text(&deny_only, "Say “deny”"));
    assert!(!has_text(&deny_only, "Say “allow” or “deny”"));
}

fn guard_at<S: 'static>(h: &Harness<S>, x: f32, y: f32) -> Option<LiveGuard> {
    h.rt.element_at(x, y).and_then(|p| picked_guard(&p))
}

/// ts: every control on the ribbon sits inside the region Live may never press
#[test]
fn every_control_on_the_ribbon_sits_inside_the_region_live_may_never_press() {
    let h = render_ribbon(listening_state(), Some(approval_no_answers(true, true)));
    let region = h.by_key("live-ribbon").expect("the ribbon region");
    let (rx, ry) = region.center();
    assert_eq!(guard_at(&h, rx, ry), Some(LiveGuard::You), "the region itself is the user's");
    let prefix = format!("{}/", region.info.path);
    let mut checked = 0;
    for button in h.elements().iter().filter(|e| e.role == "button") {
        if !button.path.starts_with(&prefix) {
            continue;
        }
        let (x, y) = (button.rect[0] + button.rect[2] / 2.0, button.rect[1] + button.rect[3] / 2.0);
        assert_eq!(guard_at(&h, x, y), Some(LiveGuard::You), "{}", button.label.clone().unwrap_or_default());
        checked += 1;
    }
    assert!(checked >= 2, "approval buttons were checked");
    let listening = render_ribbon(listening_state(), None);
    for key in ["live-ribbon-mute", "live-ribbon-end"] {
        assert_eq!(guard_of_key(&listening, key), Some(LiveGuard::You), "{key}");
    }
}

/// ts: the ••• menu and its voice list are guarded too, though they open outside the ribbon
#[test]
fn the_menu_and_its_voice_list_are_guarded_too_though_they_open_outside_the_ribbon() {
    let mut h = render_ribbon_sized(listening_state(), None, (1400.0, 2000.0));
    let trigger = h.by_key("live-ribbon-menu-trigger").expect("the ••• trigger");
    assert_eq!(trigger.info.label.as_deref(), Some("Voice, speed and colours"));
    h.focus("live-ribbon-menu-trigger");
    h.press("Enter");
    h.settle();
    let menu = h.by_key("live-ribbon-menu").expect("the menu opened by Enter");
    let region = node_by_key_any(&h, "live-ribbon").expect("the ribbon region");
    assert!(!menu.info.path.starts_with(&format!("{}/", region.info.path)), "the menu is portaled out of the ribbon");
    assert_eq!(guard_of_key(&h, "live-ribbon-menu"), Some(LiveGuard::You));
    let voice = h.by_key("live-ribbon-menu-voice").expect("the voice submenu trigger");
    assert_eq!(guard_at(&h, voice.center().0, voice.center().1), Some(LiveGuard::You));
    h.focus("live-ribbon-menu-voice");
    h.press("ArrowRight");
    h.settle();
    h.by_role("group", "Voice").expect("the voice group");
    // The list scrolls; End walks to its last voice, so each voice is checked where it can be hit.
    let mut guarded = std::collections::BTreeSet::new();
    for _ in 0..AIDEN_LIVE_VOICES.len() {
        for (id, _) in AIDEN_LIVE_VOICES {
            let key = format!("live-ribbon-voice-{id}");
            let voice = h.by_key(&key).expect("a voice");
            if h.hittable(&voice) {
                assert_eq!(guard_of_key(&h, &key), Some(LiveGuard::You), "{id}");
                guarded.insert(*id);
            }
        }
        h.press("Down");
        h.settle();
    }
    assert_eq!(guarded.len(), 30);
}

/// ts: a spoken confirmation shows Confirm and Cancel with its phrase
#[test]
fn a_spoken_confirmation_shows_confirm_and_cancel_with_its_phrase() {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let confirm_answers = Arc::clone(&answers);
    let cancel_answers = Arc::clone(&answers);
    let mut h = render_ribbon(
        listening_state(),
        Some(LiveActivity::Confirm {
            id: "c1".to_owned(),
            label: "Delete the chat “Fix login”".to_owned(),
            confirm: Arc::new(move || confirm_answers.lock().unwrap().push("confirm".to_owned())),
            cancel: Arc::new(move || cancel_answers.lock().unwrap().push("cancel".to_owned())),
        }),
    );
    assert!(has_text(&h, "Delete the chat “Fix login”"));
    assert!(has_text(&h, "Say “yes, do it”"));
    click_key(&mut h, "live-ribbon-confirm-yes");
    click_key(&mut h, "live-ribbon-confirm-no");
    assert_eq!(*answers.lock().unwrap(), ["confirm", "cancel"]);
    use LiveRibbonAction::{Answering, Cancel, Confirm};
    assert_eq!(h.state().actions, vec![Answering, Confirm, Answering, Cancel]);
}

struct MenuApp {
    prefs: LiveRibbonMenuPreferences,
    menu: Arc<Mutex<LiveRibbonMenuState>>,
    patches: Arc<Mutex<Vec<LivePreferencesPatch>>>,
}

fn menu_app_view(s: &MenuApp, _cx: &mut Cx<MenuApp>) -> El {
    let (p, t) = test_look();
    let menu = s.menu.lock().unwrap().clone();
    let choose_sink = Arc::clone(&s.patches);
    let toggle_state = Arc::clone(&s.menu);
    col().key("menu-root").w(500.0).h(1800.0).items_start().child(live_ribbon_menu::<MenuApp>(
        "test-menu",
        None,
        &s.prefs,
        &menu,
        move |_s: &mut MenuApp, patch| choose_sink.lock().unwrap().push(patch),
        move |_s: &mut MenuApp| {
            let mut st = toggle_state.lock().unwrap();
            st.voice_open = !st.voice_open;
        },
        &p,
        &t,
    ))
}

fn mount_menu(prefs: LiveRibbonMenuPreferences, voice_open: bool) -> Harness<MenuApp> {
    Harness::mount(
        MenuApp {
            prefs,
            menu: Arc::new(Mutex::new(LiveRibbonMenuState { voice_open, ..Default::default() })),
            patches: Arc::new(Mutex::new(Vec::new())),
        },
        menu_app_view,
        (900.0, 1900.0),
        true,
    )
}

fn radio_items(h: &Harness<MenuApp>) -> Vec<(String, bool, String)> {
    h.all_by_role("menuitemradio")
        .into_iter()
        .map(|node| (node.info.key.clone().unwrap_or_default(), node_is_checked(h, &node), subtree_text(h, &node)))
        .collect()
}

/// ts: the ••• menu checks the current speed and colours and saves a new choice
#[test]
fn the_menu_checks_the_current_speed_and_colours_and_saves_a_new_choice() {
    let mut h = mount_menu(
        LiveRibbonMenuPreferences {
            voice: "Kore".to_owned(),
            speed: 1.25,
            ribbon_colors: AidenLiveRibbonColors::Spectrum,
        },
        false,
    );
    let items = radio_items(&h);
    let checked: Vec<String> =
        items.iter().filter(|(_, checked, _)| *checked).map(|(_, _, text)| text.clone()).collect();
    assert_eq!(checked, ["1.25×", "Spectrum"]);
    let all: Vec<String> = items.into_iter().map(|(_, _, text)| text).collect();
    assert_eq!(all, ["0.75×", "1×", "1.25×", "1.5×", "2×", "Spectrum", "Theme accent"]);
    let two = h.by_role("menuitemradio", "2×").expect("the 2× choice");
    h.click_node(&two);
    h.settle();
    let accent = h.by_role("menuitemradio", "Theme accent").expect("the Theme accent choice");
    h.click_node(&accent);
    h.settle();
    assert_eq!(
        *h.state().patches.lock().unwrap(),
        [LivePreferencesPatch::speed(2.0), LivePreferencesPatch::ribbon_colors(AidenLiveRibbonColors::Accent)]
    );
}

/// ts: the voice list offers every Live voice with its character, checks the current one and says when it applies
#[test]
fn the_voice_list_offers_every_live_voice_with_its_character_checks_the_current_one_and_says_when_it_applies() {
    let mut h = mount_menu(
        LiveRibbonMenuPreferences {
            voice: "Kore".to_owned(),
            speed: 1.25,
            ribbon_colors: AidenLiveRibbonColors::Spectrum,
        },
        false,
    );
    let trigger = h.by_role("menuitem", "Voice").expect("the voice submenu trigger");
    assert!(subtree_text(&h, &trigger).contains("Kore"));
    h.focus("live-ribbon-menu-voice");
    h.press("ArrowRight");
    h.settle();
    let voices = h.by_role("group", "Voice").expect("the Voice group");
    let prefix = format!("{}/", voices.info.path);
    let items: Vec<_> =
        h.all_by_role("menuitemradio").into_iter().filter(|node| node.info.path.starts_with(&prefix)).collect();
    assert_eq!(items.len(), 30);
    assert_eq!(subtree_text(&h, &items[0]), "PuckUpbeat");
    let checked: Vec<String> =
        items.iter().filter(|node| node_is_checked(&h, node)).map(|node| subtree_text(&h, node)).collect();
    assert_eq!(checked, ["KoreFirm"]);
    assert!(has_text(&h, "New voice starts next time"));
    let charon = h.by_role("menuitemradio", "Charon Informative").expect("the Charon choice");
    h.click_node(&charon);
    h.settle();
    assert_eq!(*h.state().patches.lock().unwrap(), [LivePreferencesPatch::voice("Charon")]);
}

/// ts: Settings shows Voice, Speaking speed and Ribbon colours with the saved choices
#[test]
fn settings_shows_voice_speaking_speed_and_ribbon_colours_with_the_saved_choices() {
    struct SettingsApp {
        settings: LiveVoiceAndLookSettings,
    }
    fn view(s: &SettingsApp, _cx: &mut Cx<SettingsApp>) -> El {
        let (p, t) = test_look();
        col().key("settings-root").w(900.0).h(700.0).child(aiden_live_voice_and_look_fields::<SettingsApp>(
            &s.settings,
            |s: &mut SettingsApp| &mut s.settings,
            |_s: &mut SettingsApp, _patch| {},
            &aiden_ui::Motion::new(false),
            &p,
            &t,
        ))
    }
    let mut h = Harness::mount(
        SettingsApp {
            settings: LiveVoiceAndLookSettings {
                voice: "Kore".to_owned(),
                speed: 1.5,
                ribbon_colors: AidenLiveRibbonColors::Accent,
                ..Default::default()
            },
        },
        view,
        (900.0, 700.0),
        true,
    );
    assert!(has_text(&h, "Voice and look"));
    click_key(&mut h, "live-voice-and-look");
    let voice = h.by_role("combobox", "Live voice").expect("Live voice combobox");
    assert_eq!(subtree_text(&h, &voice), "Kore · Firm");
    let speed = h.by_role("combobox", "Live speaking speed").expect("Live speaking speed combobox");
    assert_eq!(subtree_text(&h, &speed), "1.5×");
    let colors = h.by_role("combobox", "Live ribbon colours").expect("Live ribbon colours combobox");
    assert_eq!(subtree_text(&h, &colors), "Theme accent");
    assert!(has_text(&h, "How Live sounds. A new voice starts the next time you start Live."));
}

/// ts: a quick run of menu choices saves in order and ends on the last one
#[test]
fn a_quick_run_of_menu_choices_saves_in_order_and_ends_on_the_last_one() {
    let stored = AidenLiveSettingsFields { aiden_live_speed: Some(1.0), ..Default::default() };
    let mut saver = LivePreferenceSaver::new(stored);
    // The newest choice shows at once; the second save waits for the first.
    let first = saver.save(LivePreferencesPatch::speed(1.5));
    let second = saver.save(LivePreferencesPatch::speed(2.0));
    assert_eq!(saver.shown().aiden_live_speed, Some(2.0), "the newest choice shows at once");
    let pending = saver.take_next().expect("the first save is persisted first");
    assert_eq!(pending.generation, first);
    assert!(saver.take_next().is_none(), "the second save waits for the first");
    let first_saved = AidenLiveSettingsFields { aiden_live_speed: Some(1.5), ..Default::default() };
    saver.finish(pending.generation, Ok(first_saved));
    assert_eq!(saver.shown().aiden_live_speed, Some(2.0), "the first save's reply does not undo the newer choice");
    let pending = saver.take_next().expect("the second save is now persisted");
    assert_eq!(pending.generation, second);
    let last_saved = AidenLiveSettingsFields { aiden_live_speed: Some(2.0), ..Default::default() };
    saver.finish(pending.generation, Ok(last_saved));
    assert_eq!(saver.shown().aiden_live_speed, Some(2.0));
    assert_eq!(saver.saved().aiden_live_speed, Some(2.0), "the last choice is what was saved");
    assert_eq!(saver.reloads() + saver.errors(), 0);

    let mut failing =
        LivePreferenceSaver::new(AidenLiveSettingsFields { aiden_live_speed: Some(2.0), ..Default::default() });
    failing.save(LivePreferencesPatch::speed(0.75));
    let pending = failing.take_next().unwrap();
    failing.finish(pending.generation, Err("disk full".to_owned()));
    assert_eq!((failing.errors(), failing.reloads()), (1, 1), "a failed save says so and reloads the saved choice");
    assert_eq!(failing.shown().aiden_live_speed, Some(2.0));
}

/// ts: a ribbon dragged to a window edge keeps its captions and approval cards inside the window
#[test]
fn a_ribbon_dragged_to_a_window_edge_keeps_its_captions_and_approval_cards_inside_the_window() {
    let boxed = |width, height| LiveRibbonSize { width, height };
    let footprint = measure_live_ribbon_footprint(
        380.0,
        64.0 + 8.0 + 70.0 + 8.0 + 160.0,
        &[boxed(440.0, 70.0), boxed(380.0, 160.0), boxed(380.0, 64.0)],
    );
    assert_eq!((footprint.width, footprint.height), (440.0, 310.0));

    let viewport = LiveRibbonSize { width: 1000.0, height: 700.0 };
    let anchor = LiveRibbonAnchor { center_x: 500.0, bottom: 120.0 };
    let placed = place_live_ribbon(anchor, LiveRibbonOffset { x: -2_000.0, y: -2_000.0 }, footprint, viewport);
    assert!(placed.left - footprint.width / 2.0 >= 0.0, "left edge at {}", placed.left - footprint.width / 2.0);
    assert!(
        placed.bottom + footprint.height <= viewport.height,
        "top edge at {}",
        viewport.height - placed.bottom - footprint.height
    );
    let corner = place_live_ribbon(anchor, LiveRibbonOffset { x: 2_000.0, y: 2_000.0 }, footprint, viewport);
    assert!(corner.left + footprint.width / 2.0 <= viewport.width);
    assert!(corner.bottom >= 0.0);

    // The same holds for the mounted ribbon with its captions, dragged by its pill.
    let mut h = mount_layer(LiveRibbonState {
        user_caption: Some("Open settings".to_owned()),
        live_caption: Some("Opening Settings.".to_owned()),
        ..listening_state()
    });
    for (dx, dy) in [(-2_000.0, -2_000.0), (4_000.0, 4_000.0)] {
        drag_pill(&mut h, dx, dy);
        for key in ["live-ribbon-captions", "live-ribbon-pill"] {
            let [x, y, w, height] = h.by_key(key).expect(key).info.rect;
            assert!(x >= 0.0 && x + w <= 1000.0, "{key} from x {x} to {}", x + w);
            assert!(y >= 0.0 && y + height <= 700.0, "{key} from y {y} to {}", y + height);
        }
    }
}

const LAYER_COMPOSER: LiveCornerComposer = LiveCornerComposer { left: 300.0, right: 700.0, top: 592.0 };

/// A 1000×700 window with a chat composer, the ribbon placed by the window.
fn mount_layer(state: LiveRibbonState) -> Harness<RibbonApp> {
    fn view(s: &RibbonApp, _cx: &mut Cx<RibbonApp>) -> El {
        let (p, t) = test_look();
        let view = ribbon_view(s.state.clone(), s.activity.clone());
        col().key("window").w_full().h_full().child(live_ribbon_layer(
            &view,
            (1000.0, 700.0),
            Some(LAYER_COMPOSER),
            on_ribbon,
            &p,
            &t,
        ))
    }
    let mut h = Harness::mount(RibbonApp { state, activity: None, actions: Vec::new() }, view, (1000.0, 700.0), true);
    h.settle();
    h
}

fn drag_from(h: &mut Harness<RibbonApp>, (x, y): (f32, f32), dx: f32, dy: f32) {
    h.rt.pointer_move(x, y);
    h.rt.frame(0.0);
    h.rt.pointer_down(x, y);
    h.rt.pointer_move(x + dx / 2.0, y + dy / 2.0);
    h.rt.frame(0.0);
    h.rt.pointer_move(x + dx, y + dy);
    h.rt.frame(0.0);
    h.rt.pointer_up(x + dx, y + dy);
    h.settle();
}

/// Drags the pill by the wave, where nothing else takes the press.
fn drag_pill(h: &mut Harness<RibbonApp>, dx: f32, dy: f32) {
    let at = h.by_key("live-ribbon-wave").expect("the wave").center();
    drag_from(h, at, dx, dy);
}

fn pill_rect(h: &Harness<RibbonApp>) -> [f32; 4] {
    h.by_key("live-ribbon-pill").expect("the pill").info.rect
}

/// Rust-only: the window part of `useLiveRibbonPlacement`.
#[test]
fn the_ribbon_rests_above_the_composer_follows_a_drag_remembers_it_and_returns_on_a_double_click() {
    let stored = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&stored);
    let mut h = mount_layer(LiveRibbonState {
        offset_listener: Some(LiveRibbonOffsetListener::new(move |offset| sink.lock().unwrap().push(offset))),
        ..listening_state()
    });
    let [x, y, w, height] = pill_rect(&h);
    assert_eq!((x + w / 2.0, y + height), (500.0, 580.0), "centred, 12 above the composer");

    drag_pill(&mut h, 60.0, -100.0);
    let [moved_x, moved_y, ..] = pill_rect(&h);
    assert_eq!((moved_x - x, moved_y - y), (60.0, -100.0));
    assert_eq!(*stored.lock().unwrap(), [LiveRibbonOffset { x: 60.0, y: -100.0 }]);

    // Buttons keep their own presses: no drag starts from Mute.
    let mute = h.by_key("live-ribbon-mute").expect("mute").center();
    drag_from(&mut h, mute, 40.0, 40.0);
    assert_eq!(pill_rect(&h)[..2], [moved_x, moved_y]);
    assert_eq!(stored.lock().unwrap().len(), 1);

    // Dragged past the edge and back, the pill answers at once: only a place the window can show
    // is kept.
    drag_pill(&mut h, 3_000.0, 0.0);
    let edge = pill_rect(&h)[0];
    drag_pill(&mut h, -30.0, 0.0);
    assert_eq!(pill_rect(&h)[0], edge - 30.0);

    let at = h.by_key("live-ribbon-wave").expect("the wave").center();
    h.click_at(at.0, at.1);
    h.click_at(at.0, at.1);
    h.settle();
    assert_eq!(pill_rect(&h)[..2], [x, y], "a double-click puts it back");
    assert_eq!(stored.lock().unwrap().last(), Some(&LiveRibbonOffset::default()));
}

/// Rust-only: `readLiveRibbonOffset` / `writeLiveRibbonOffset`.
#[test]
fn a_stored_offset_survives_and_malformed_storage_means_the_default_place() {
    let offset = LiveRibbonOffset { x: -12.5, y: 40.0 };
    assert_eq!(LiveRibbonOffset::parse(offset.stored().as_deref()), offset);
    assert_eq!(LiveRibbonOffset::default().stored(), None, "the default place is not stored");
    for stored in [None, Some(""), Some("null"), Some("[1,2]"), Some(r#"{"x":1}"#), Some(r#"{"x":"1","y":2}"#)] {
        assert_eq!(LiveRibbonOffset::parse(stored), LiveRibbonOffset::default(), "{stored:?}");
    }
}

/// Rust-only: the `•••` menu in the mounted ribbon.
#[test]
fn the_open_menu_saves_choices_walks_with_the_arrow_keys_and_closes_on_esc_or_a_press_outside() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&saved);
    let mut h = render_ribbon(
        LiveRibbonState {
            preferences_listener: Some(LivePreferencesListener::new(move |patch| sink.lock().unwrap().push(patch))),
            ..listening_state()
        },
        None,
    );
    click_key(&mut h, "live-ribbon-menu-trigger");
    assert!(h.by_key("live-ribbon-menu").is_some());
    click_key(&mut h, "live-ribbon-speed-4");
    click_key(&mut h, "live-ribbon-colors-accent");
    assert!(h.by_key("live-ribbon-menu").is_some(), "speed and colours keep the menu open");

    h.focus("live-ribbon-menu-voice");
    h.press("Down");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-speed-0"));
    h.press("End");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-colors-accent"));
    h.press("Home");
    h.press("Right");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-voice-Puck"), "the list opens at the current voice");
    h.press("Left");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-menu-voice"));
    assert!(h.by_key("live-ribbon-voice-menu").is_none());

    // Esc closes the menu, not Live, and gives focus back.
    h.press("Escape");
    h.settle();
    assert!(h.by_key("live-ribbon-menu").is_none());
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-menu-trigger"));
    assert!(h.state().actions.is_empty());

    click_key(&mut h, "live-ribbon-menu-trigger");
    h.click_at(5.0, 5.0);
    h.settle();
    assert!(h.by_key("live-ribbon-menu").is_none(), "a press outside closes it");

    // A new voice applies next time, so picking one closes the menu.
    click_key(&mut h, "live-ribbon-menu-trigger");
    click_key(&mut h, "live-ribbon-menu-voice");
    click_key(&mut h, "live-ribbon-voice-Charon");
    assert!(h.by_key("live-ribbon-menu").is_none());
    assert_eq!(
        *saved.lock().unwrap(),
        [
            LivePreferencesPatch::speed(2.0),
            LivePreferencesPatch::ribbon_colors(AidenLiveRibbonColors::Accent),
            LivePreferencesPatch::voice("Charon"),
        ]
    );
}

/// Rust-only: `markState === "acting"` before its activity arrives.
#[test]
fn while_live_works_on_the_screen_the_pill_says_so_and_still_offers_end() {
    let h = render_ribbon(
        LiveRibbonState {
            mark_state: LiveRibbonMark::Acting,
            screen_source: Some("Display 1".to_owned()),
            ..listening_state()
        },
        None,
    );
    assert!(has_text(&h, "Working on your screen"));
    assert!(has_text(&h, "Live is using Aiden"));
    assert!(has_text(&h, "Sharing Display 1"));
    assert_eq!(status_text(&h), "Working");
    assert_eq!(buttons(&h), ["End Live"]);
}

/// ts: the corner Live pill rises above a chat composer it would cover, and stays in the corner otherwise
#[test]
fn the_corner_live_pill_rises_above_a_chat_composer_it_would_cover_and_stays_in_the_corner_otherwise() {
    let composer = LiveCornerComposer { left: 300.0, right: 700.0, top: 760.0 };
    let container = LiveCornerContainer { top: 0.0, bottom: 900.0 };
    let dock = LiveCornerDock { left: 600.0, right: 690.0, height: 32.0 };
    let lifted = live_corner_clearance(Some(composer), dock, container, None);
    assert!(container.bottom - lifted < composer.top, "pill bottom at y {}", container.bottom - lifted);
    assert!(lifted - (container.bottom - composer.top) <= 16.0, "and only just above it");
    let clear_from_composer = LiveCornerDock { left: 720.0, right: 800.0, ..dock };
    assert_eq!(live_corner_clearance(Some(composer), clear_from_composer, container, None), 0.0);
    assert_eq!(live_corner_clearance(None, dock, container, None), 0.0);
    assert_eq!(
        live_corner_clearance(Some(composer), dock, container, Some(LiveCornerPanel { left: 560.0, right: 888.0 })),
        0.0
    );
    // The corner-pill mode's production placement uses the same clearance.
    let mut placement = LiveRibbonPlacementState { composer: Some(composer), dock, container, ..Default::default() };
    assert_eq!(placement.corner_clearance(), lifted);
    placement.floating_panel = Some(LiveCornerPanel { left: 560.0, right: 888.0 });
    assert_eq!(placement.corner_clearance(), 0.0);
}

/// ts: a composer too tall to clear never pushes the corner Live pill out of the window
#[test]
fn a_composer_too_tall_to_clear_never_pushes_the_corner_live_pill_out_of_the_window() {
    let container = LiveCornerContainer { top: 0.0, bottom: 400.0 };
    let dock = LiveCornerDock { left: 600.0, right: 690.0, height: 120.0 };
    let clearance = live_corner_clearance(
        Some(LiveCornerComposer { left: 300.0, right: 700.0, top: -40.0 }),
        dock,
        container,
        None,
    );
    let dock_top = container.bottom - clearance - dock.height;
    assert!(dock_top >= container.top, "dock top at y {dock_top}");
    assert!(clearance > 0.0, "still as high as it fits");
}

struct ShortcutApp {
    ribbon: LiveRibbonState,
    activity: Option<LiveActivity>,
    dock: LiveDock,
    stops: usize,
}

impl ShortcutApp {
    fn input(&self) -> LiveDockInput {
        let kind = live_ribbon_state(self.ribbon.mark_state, self.activity.as_ref());
        LiveDockInput {
            visible: true,
            enabled: true,
            button_visible: true,
            host_supported: true,
            active: true,
            setup_completed: true,
            setup_complete: true,
            available: true,
            ribbon_end_present: live_ribbon_end_present(kind, self.activity.as_ref()),
            ribbon_end_disabled: self.ribbon.busy,
            ..Default::default()
        }
    }
}

fn shortcut_view(s: &ShortcutApp, _cx: &mut Cx<ShortcutApp>) -> El {
    let (p, t) = test_look();
    let view = ribbon_view(s.ribbon.clone(), s.activity.clone());
    let end = |app: &mut ShortcutApp, action| app.stops += usize::from(action == LiveRibbonAction::End);
    col()
        .key("shortcut-root")
        .w_full()
        .h_full()
        .items_center()
        .child(el().key("shortcut-surface").size(20.0, 20.0).focusable(true).focus_default(&p))
        .child(live_ribbon(&view, end, &p, &t))
        .on_key(|app: &mut ShortcutApp, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
            let shortcut = ev.key == Key::Command('a') && ev.mods.cmd && ev.mods.alt;
            if shortcut && app.dock.handle_shortcut(&app.input(), tx) == LiveDockEffect::Stop {
                app.stops += 1;
            }
            shortcut
        })
}

fn render_dock_with_shortcut(activity: Option<LiveActivity>) -> Harness<ShortcutApp> {
    let ribbon = listening_state();
    let dock = LiveDock { stop_arm: ribbon.stop_arm.clone() };
    let mut h = Harness::mount(ShortcutApp { ribbon, activity, dock, stops: 0 }, shortcut_view, (900.0, 600.0), true);
    h.focus("shortcut-surface");
    h
}

fn press_shortcut(h: &mut Harness<ShortcutApp>) {
    h.press("cmd+alt+a");
    h.settle();
}

/// ts: the Live shortcut first moves focus to End and only a second press while End has focus ends Live
#[test]
fn the_live_shortcut_first_moves_focus_to_end_and_only_a_second_press_while_end_has_focus_ends_live() {
    let mut h = render_dock_with_shortcut(None);
    press_shortcut(&mut h);
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-end"));
    assert_eq!(h.state().stops, 0);

    // Focus moved away: the next press only brings focus back.
    h.focus("shortcut-surface");
    assert!(!h.state().dock.stop_arm.is_armed(), "End lost focus");
    press_shortcut(&mut h);
    assert_eq!(h.state().stops, 0);
    assert_eq!(h.focused().as_deref(), Some("live-ribbon-end"));

    press_shortcut(&mut h);
    assert_eq!(h.state().stops, 1);
}

/// ts: while the ribbon shows answer buttons and no End, the Live shortcut never ends Live
#[test]
fn while_the_ribbon_shows_answer_buttons_and_no_end_the_live_shortcut_never_ends_live() {
    let mut h = render_dock_with_shortcut(Some(approval_no_answers(false, true)));
    assert!(h.by_role("button", "End Live").is_none());
    press_shortcut(&mut h);
    press_shortcut(&mut h);
    assert_eq!(h.state().stops, 0);
}

// ---- Ending Live by voice ----

struct Goodbye {
    playback: Mutex<LivePlaybackState>,
    stops: AtomicUsize,
}

impl LiveVoiceEndingTarget for Goodbye {
    fn playback_state(&self) -> LivePlaybackState {
        *self.playback.lock().unwrap()
    }
    fn stop(&self) -> BoxFuture<()> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
}

#[derive(Default)]
struct Results(Mutex<Vec<Value>>);

struct Transport(Arc<Results>);

impl LiveSessionTransport for Transport {
    fn tool_result(&self, _session: String, _request: String, response: Value) -> BoxFuture<bool> {
        self.0.0.lock().unwrap().push(response);
        Box::pin(async { true })
    }
    fn note(&self, _session: String, _text: String, _options: LiveNoteOptions) -> BoxFuture<bool> {
        Box::pin(async { true })
    }
}

/// The TS `endingFixture`, on the paused clock.
struct Ending {
    bus: LiveSessionBus,
    activity: Arc<Mutex<LiveActivityStore>>,
    target: Arc<Goodbye>,
    results: Arc<Results>,
    _ending: LiveVoiceEnding,
}

impl Ending {
    fn new(max_wait_ms: u64) -> Self {
        let bus = LiveSessionBus::new();
        let activity = Arc::new(Mutex::new(LiveActivityStore::new()));
        let results = Arc::new(Results::default());
        bus.set_session(Some("s1".to_owned()), Some(Arc::new(Transport(Arc::clone(&results)))));
        let target = Arc::new(Goodbye {
            playback: Mutex::new(LivePlaybackState { idle: true, barge_ins: 0 }),
            stops: AtomicUsize::new(0),
        });
        let ending = LiveVoiceEnding::new(
            bus.clone(),
            Arc::clone(&activity),
            Arc::clone(&target) as Arc<dyn LiveVoiceEndingTarget>,
            LiveVoiceEndingOptions { max_wait_ms, goodbye_start_ms: 120, settle_ms: 60, poll_ms: 10 },
        );
        ending.set_active(true);
        Self { bus, activity, target, results, _ending: ending }
    }
    fn say(&self, text: &str) {
        self.bus.publish_voice_input(text, None);
    }
    fn idle(&self, idle: bool) {
        self.target.playback.lock().unwrap().idle = idle;
    }
    fn asks(&self, activity: Option<LiveActivity>) {
        LiveActivityStore::set_shared(&self.activity, "chat-approvals", activity);
    }
    /// Live calls its end tool; resolves once the window answered.
    fn end_tool(&self, request_id: &str) -> tokio::task::JoinHandle<()> {
        let (bus, request_id) = (self.bus.clone(), request_id.to_owned());
        tokio::spawn(async move {
            bus.run_tool_request(LiveToolRequest {
                session_id: "s1".to_owned(),
                request_id,
                name: "end_session".to_owned(),
                args: Object::new(),
            })
            .await;
        })
    }
    fn last_result(&self) -> String {
        aiden_json::to_string(self.results.0.lock().unwrap().last().expect("a tool result"))
    }
    fn stops(&self) -> usize {
        self.target.stops.load(Ordering::SeqCst)
    }
}

const WAITING: &str = r#"{"ok":false,"error":{"code":"answer_pending","message":"Answer the waiting request first."}}"#;

async fn tick(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn waiting_approval() -> Option<LiveActivity> {
    Some(approval_no_answers(true, true))
}

fn waiting_confirm() -> Option<LiveActivity> {
    Some(LiveActivity::Confirm {
        id: "c1".to_owned(),
        label: "Delete".to_owned(),
        confirm: Arc::new(|| {}),
        cancel: Arc::new(|| {}),
    })
}

/// ts: saying an exact end phrase in any supported language ends Live
#[tokio::test(start_paused = true)]
async fn saying_an_exact_end_phrase_in_any_supported_language_ends_live() {
    for phrase in ["Bye!", "Tschüss", "au revoir"] {
        let live = Ending::new(4_000);
        live.say(phrase);
        tick(40).await;
        assert_eq!(live.stops(), 0, "{phrase}: Live's goodbye may still be on its way");
        tick(160).await;
        assert_eq!(live.stops(), 1, "{phrase}");
    }
}

/// ts: after the user says bye, Live's spoken goodbye that starts late still plays to the end
#[tokio::test(start_paused = true)]
async fn after_the_user_says_bye_lives_spoken_goodbye_that_starts_late_still_plays_to_the_end() {
    let live = Ending::new(4_000);
    live.say("bye");
    tick(60).await;
    live.idle(false); // the goodbye reply arrives
    tick(300).await;
    assert_eq!(live.stops(), 0, "still saying goodbye");
    live.idle(true);
    tick(150).await;
    assert_eq!(live.stops(), 1);
}

/// ts: an end phrase inside a longer sentence, or while an approval or confirmation shows, does not end Live
#[tokio::test(start_paused = true)]
async fn an_end_phrase_inside_a_longer_sentence_or_while_an_approval_or_confirmation_shows_does_not_end_live() {
    let live = Ending::new(4_000);
    live.say("bye the way, open settings");
    tick(250).await;
    assert_eq!(live.stops(), 0);
    live.asks(waiting_approval());
    live.say("bye");
    tick(150).await;
    assert_eq!(live.stops(), 0);
    live.asks(waiting_confirm());
    live.say("bye");
    tick(150).await;
    assert_eq!(live.stops(), 0);
    live.asks(None);
    live.say("bye");
    tick(250).await;
    assert_eq!(live.stops(), 1);
}

/// ts: neither bye nor Live's end tool ends Live while any request waits on the user
#[tokio::test(start_paused = true)]
async fn neither_bye_nor_lives_end_tool_ends_live_while_any_request_waits_on_the_user() {
    let live = Ending::new(4_000);
    live.asks(waiting_approval());
    live.say("bye");
    tick(250).await;
    assert_eq!(live.stops(), 0, "an approval request is waiting");
    live.end_tool("r1").await.unwrap();
    assert_eq!(live.last_result(), WAITING);
    live.asks(waiting_confirm());
    live.end_tool("r2").await.unwrap();
    assert_eq!(live.last_result(), WAITING);
    assert_eq!(live.stops(), 0);

    // A request that appears while the goodbye plays also keeps Live running.
    live.asks(None);
    live.idle(false);
    let ending = live.end_tool("r3");
    tick(30).await;
    live.asks(waiting_confirm());
    live.idle(true);
    ending.await.unwrap();
    assert_eq!(live.last_result(), WAITING);
    assert_eq!(live.stops(), 0);
}

/// ts: Live's end tool lets the goodbye finish playing, then ends the session
#[tokio::test(start_paused = true)]
async fn lives_end_tool_lets_the_goodbye_finish_playing_then_ends_the_session() {
    let live = Ending::new(4_000);
    live.idle(false);
    let ending = live.end_tool("r1");
    tick(250).await;
    assert_eq!(live.stops(), 0, "still saying goodbye");
    live.idle(true);
    tick(250).await;
    assert_eq!(live.stops(), 1);
    ending.await.unwrap();
    assert_eq!(live.last_result(), r#"{"ok":true,"ended":true}"#);
}

/// ts: talking over the goodbye cancels the end, and a goodbye that never finishes is cut off at the limit
#[tokio::test(start_paused = true)]
async fn talking_over_the_goodbye_cancels_the_end_and_a_goodbye_that_never_finishes_is_cut_off_at_the_limit() {
    let live = Ending::new(400);
    live.idle(false);
    let ending = live.end_tool("r1");
    tick(150).await;
    live.target.playback.lock().unwrap().barge_ins += 1; // barge-in flushed playback
    ending.await.unwrap();
    assert_eq!(live.stops(), 0);
    assert_eq!(live.last_result(), r#"{"ok":false,"error":{"code":"cancelled","message":"The user kept talking."}}"#);
    let ending = live.end_tool("r2");
    tick(250).await;
    assert_eq!(live.stops(), 0);
    tick(300).await;
    assert_eq!(live.stops(), 1, "ended once the bounded wait ran out");
    ending.await.unwrap();
}

/// ts: waiting for playback reports a cancelled wait without ending anything
#[tokio::test(start_paused = true)]
async fn waiting_for_playback_reports_a_cancelled_wait_without_ending_anything() {
    let abort = AbortController::new();
    let signal = abort.signal();
    let waiting = tokio::spawn(async move {
        let speaking = || LivePlaybackState { idle: false, barge_ins: 0 };
        let options = LiveVoiceEndingOptions { max_wait_ms: 1_000, poll_ms: 10, ..Default::default() };
        wait_for_live_playback(&speaking, &signal, 0, options).await
    });
    tick(5).await;
    abort.abort();
    assert_eq!(waiting.await.unwrap(), LivePlaybackWait::Cancelled);
}

/// The colours the wave's strands are stroked with, alpha aside.
fn stroked(shape: &Shape) -> Vec<[f32; 3]> {
    shape
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::Stroke { color, .. } => Some([color.r, color.g, color.b]),
            _ => None,
        })
        .collect()
}

fn wave_of(state: &LiveRibbonState) -> LiveRibbonWaveState {
    state.wave.lock().unwrap().clone().expect("the ribbon mounted its wave")
}

/// One poll of the window: steps the mounted wave.
fn poll(h: &mut Harness<RibbonApp>) -> bool {
    let mut changed = false;
    h.update(|app, tx| changed = app.state.animate_wave(tx));
    changed
}

/// ts: a Theme accent ribbon redraws in the new accent when the appearance changes
#[test]
fn a_theme_accent_ribbon_redraws_in_the_new_accent_when_the_appearance_changes() {
    struct ThemedApp {
        state: LiveRibbonState,
        accent: rune::Color,
    }
    fn view(s: &ThemedApp, _cx: &mut Cx<ThemedApp>) -> El {
        let (mut p, t) = test_look();
        p.accent = s.accent;
        live_ribbon(&ribbon_view(s.state.clone(), None), |_: &mut ThemedApp, _| {}, &p, &t)
    }
    let hex = |value| rune_core::color::hex(value).unwrap();
    let rgb = |c: rune::Color| [c.r, c.g, c.b];
    let new_accent = hex("#D6336C");
    let state = LiveRibbonState { accent_colors: true, reduce_motion: true, ..listening_state() };
    let mut h = Harness::mount(ThemedApp { state, accent: hex("#339CFF") }, view, (900.0, 300.0), true);
    let before = wave_of(&h.state().state).shape();
    assert!(!stroked(&before).contains(&rgb(new_accent)));
    h.update(|app, _| app.accent = new_accent);
    let wave = wave_of(&h.state().state);
    assert!(stroked(&wave.shape()).contains(&rgb(new_accent)), "the still pose is redrawn in the new accent");
    assert!(stroked(&wave.shape()).contains(&rgb(hex(LIVE_GLASS_INK_HEX))), "beside the pill's own ink");
    assert!(!wave.wants_frame(), "and stays still");
}

/// ts: LiveRibbonWave stops scheduling requestAnimationFrame while the document is hidden and resumes when visible
#[test]
fn liveribbonwave_stops_scheduling_requestanimationframe_while_the_document_is_hidden_and_resumes_when_visible() {
    let mut h = render_ribbon(LiveRibbonState { mic_level: 0.2, ..listening_state() }, None);
    assert!(wave_of(&h.state().state).wants_frame(), "schedules initial animation frame when visible");
    h.update(|app, _| app.state.hidden = true);
    assert!(!wave_of(&h.state().state).wants_frame(), "cancels pending frame when document hides");
    assert!(!poll(&mut h), "a poll while hidden draws nothing");
    h.update(|app, _| app.state.hidden = false);
    assert!(wave_of(&h.state().state).wants_frame(), "resumes scheduling frames when document becomes visible");

    // Frames follow the clock and the level, and each asks for the next.
    let still = wave_of(&h.state().state).shape();
    for _ in 0..20 {
        h.advance(16.0);
        assert!(poll(&mut h));
    }
    let moving = wave_of(&h.state().state);
    assert!(moving.wants_frame());
    assert_ne!(moving.shape(), still);
    h.update(|app, _| app.state.hidden = true);
    h.advance(100.0);
    assert!(!poll(&mut h));
    assert!(!wave_of(&h.state().state).wants_frame(), "does not re-schedule rAF while hidden");
    assert_eq!(wave_of(&h.state().state).shape(), moving.shape());
    h.state().state.unmount();
    assert!(!poll(&mut h), "an unmounted wave asks for nothing");
}

/// ts: LiveRibbonWave holds still without polling under Reduce Motion and resumes when it is switched off
#[test]
fn liveribbonwave_holds_still_without_polling_under_reduce_motion_and_resumes_when_it_is_switched_off() {
    let (p, _) = test_look();
    let props = LiveRibbonWaveProps {
        motion: LiveRibbonMotion::Speaking,
        colors: AidenLiveRibbonColors::Accent,
        width: 160.0,
        height: 40.0,
        accent: p.accent,
        ink: p.text,
    };
    let mut wave = LiveRibbonWaveState::new(props, None, true);
    wave.set_level(0.5);
    assert!(!wave.wants_frame(), "the system's Reduce Motion leaves one still pose and no frame");
    assert!(!wave.frame(1.0));
    // The system preference turns off before Aiden has applied an appearance.
    wave.set_reduce_motion(None, false);
    assert!(wave.wants_frame(), "animation resumes on the system change");

    // Aiden's own setting, through the mounted ribbon: the pending frame is dropped.
    let speaking = LiveRibbonState {
        mark_state: LiveRibbonMark::Speaking,
        output_level: 0.5,
        reduce_motion: true,
        ..Default::default()
    };
    let mut h = render_ribbon(speaking, None);
    let pose = wave_of(&h.state().state).shape();
    h.advance(500.0);
    assert!(!poll(&mut h), "Reduce Motion stops the animation and nothing polls for the preference");
    assert_eq!(wave_of(&h.state().state).shape(), pose);
    h.update(|app, _| app.state.reduce_motion = false);
    assert!(poll(&mut h), "switching it off resumes");
    assert!(wave_of(&h.state().state).wants_frame());
    h.update(|app, _| app.state.reduce_motion = true);
    assert!(!wave_of(&h.state().state).wants_frame());
    assert_eq!(wave_of(&h.state().state).shape(), pose, "back to the one still pose");
}

/// ts: LiveRibbonWave caps backing DPR at 1.5 and avoids context.filter blur passes
///
/// Rune strokes the strands straight into the window, so there is no backing store whose scale
/// could be capped; what carries over is that the softness comes from layered strokes.
#[test]
fn liveribbonwave_caps_backing_dpr_at_1_5_and_avoids_context_filter_blur_passes() {
    let mut h = render_ribbon(
        LiveRibbonState { mark_state: LiveRibbonMark::Speaking, output_level: 0.5, ..Default::default() },
        None,
    );
    h.settle();
    let wave = h.by_key("live-ribbon-wave").expect("the wave element");
    assert_eq!(wave.info.rect[2..], [168.0, 48.0]);
    assert_eq!((wave.info.blur, wave.info.backdrop_blur), (0.0, 0.0), "no blur filter");
    let (x, y) = wave.center();
    let picked = h.rt.element_at(x, y).expect("a hit on the wave");
    assert_eq!(
        picked.data::<LiveRibbonWaveInfo>(),
        Some(&LiveRibbonWaveInfo { motion: LiveRibbonMotion::Speaking, colors: AidenLiveRibbonColors::Spectrum })
    );
    // Each soft strand is three strokes over the same line, the widest the faintest.
    let shape = wave_of(&h.state().state).shape();
    let strokes: Vec<_> = shape
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::Stroke { points, width, color, .. } => Some((points, *width, color.a)),
            _ => None,
        })
        .take(3)
        .collect();
    let [wide, middle, narrow] = strokes[..] else { panic!("three passes") };
    assert!(wide.0 == middle.0 && middle.0 == narrow.0, "concentric");
    assert_eq!([wide.1, middle.1, narrow.1], [20.0, 14.5, 9.0]);
    assert!(wide.2 < middle.2 && middle.2 < narrow.2);
}

/// Rust-only: `LiveRibbonWave`'s amplitude smoothing and state changes.
#[test]
fn the_wave_rises_with_the_voice_settles_after_it_and_starts_over_in_another_state() {
    let top = |wave: &LiveRibbonWaveState| {
        let shape = wave.shape();
        let points = shape.ops.iter().filter_map(|op| match op {
            Op::Stroke { points, .. } => Some(points.clone()),
            _ => None,
        });
        points.flatten().map(|[_, y]| y).fold(f32::MAX, f32::min)
    };
    let (p, _) = test_look();
    let props = LiveRibbonWaveProps {
        motion: LiveRibbonMotion::Listening,
        colors: AidenLiveRibbonColors::Spectrum,
        width: 168.0,
        height: 48.0,
        accent: p.accent,
        ink: p.text,
    };
    // The clock stands still, so only the level moves the strands.
    let mut wave = LiveRibbonWaveState::new(props, Some(false), false);
    assert!(wave.frame(1.0));
    let quiet = top(&wave);
    wave.set_level(1.0);
    wave.frame(1.0);
    let rising = top(&wave);
    for _ in 0..60 {
        wave.frame(1.0);
    }
    let loud = top(&wave);
    assert!(loud < rising && rising < quiet, "{loud} < {rising} < {quiet}");
    wave.set_level(0.0);
    wave.frame(1.0);
    let falling = top(&wave);
    assert!(falling - loud < quiet - rising, "it falls more slowly than it rises");
    wave.set_props(LiveRibbonWaveProps { motion: LiveRibbonMotion::Thinking, width: 72.0, ..props });
    assert!(wave.wants_frame());
    assert!(top(&wave) > quiet, "thinking stands lower than listening");
}

/// ts: LiveOutline renders separate compositor ring and glow perimeter layers
#[test]
fn liveoutline_renders_separate_compositor_ring_and_glow_perimeter_layers() {
    struct OutlineApp {
        reduce_motion: bool,
        hidden: bool,
        pressed: usize,
    }
    fn view(s: &OutlineApp, _cx: &mut Cx<OutlineApp>) -> El {
        let (p, _t) = test_look();
        let outline = live_outline(AidenLiveRibbonColors::Accent, (400.0, 300.0), s.reduce_motion, s.hidden, &p);
        let under =
            el().key("under").absolute(0.0, 0.0).size(400.0, 300.0).on_press(|s: &mut OutlineApp| s.pressed += 1);
        col().key("outline-root").w_full().h_full().child(under).child(outline)
    }
    let app = OutlineApp { reduce_motion: false, hidden: false, pressed: 0 };
    let mut h = Harness::mount(app, view, (400.0, 300.0), true);
    h.settle();
    let outline = h.by_key("live-outline").expect("the outline");
    assert_eq!(outline.info.rect, [0.0, 0.0, 400.0, 300.0]);
    let picked = h.rt.element_at(200.0, 1.0).expect("a hit on the ring");
    assert_eq!(picked.data::<LiveOutlineColors>().map(|c| c.as_str()), Some("accent"));
    // Every layer is a set of strips along the window's four edges, and nothing covers its middle.
    for (layer, depth) in [("live-outline-ring", 2.0), ("live-outline-glow", 24.0), ("live-outline-glow-edge", 8.0)] {
        let path = h.by_key(layer).expect(layer).info.path;
        let strip =
            |side: &str| h.elements().into_iter().find(|e| e.path == format!("{path}/{side}")).expect("a strip").rect;
        assert_eq!(strip("top"), [0.0, 0.0, 400.0, depth]);
        assert_eq!(strip("bottom"), [0.0, 300.0 - depth, 400.0, depth]);
        assert_eq!(strip("left"), [0.0, 0.0, depth, 300.0]);
        assert_eq!(strip("right"), [400.0 - depth, 0.0, depth, 300.0]);
    }
    h.click_at(200.0, 1.0);
    assert_eq!(h.state().pressed, 1, "the outline takes no input");
    let turning = |h: &Harness<OutlineApp>| h.elements().iter().filter(|e| e.loop_phase.is_some()).count();
    assert_eq!(turning(&h), 12, "the colours turn behind every strip");
    h.update(|s, _| s.reduce_motion = true);
    h.settle();
    assert_eq!(turning(&h), 0, "Reduce Motion leaves the complete ring still");
    h.update(|s, _| (s.reduce_motion, s.hidden) = (false, true));
    h.settle();
    assert_eq!(turning(&h), 0, "and so does a hidden window");
}
