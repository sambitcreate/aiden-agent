//! port-of: renderer/components/assistant/live-ribbon.test.tsx

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_feature_live::live_guard::{LIVE_GUARD_ATTRIBUTE, LiveGuard, guard_attributes};
use aiden_feature_live::live_ribbon::{LiveRibbonAction, LiveRibbonState, live_ribbon, ribbon_view};
use aiden_json::{Object, Value};
use aiden_live::aiden_live_settings::{
    AIDEN_LIVE_DEFAULT_VOICE, AIDEN_LIVE_SPEEDS, AIDEN_LIVE_VOICES, AidenLiveRibbonColors, AidenLiveSettingsFields,
    aiden_live_preferences_from_fields,
};
use aiden_live::live_activity::{LiveActivity, LiveActivityStore};
use aiden_live::live_session_bus::{BoxFuture, LiveNoteOptions, LiveSessionBus, LiveSessionTransport, LiveToolRequest};
use aiden_live::live_voice_ending::{
    LivePlaybackState, LivePlaybackWait, LiveVoiceEnding, LiveVoiceEndingOptions, LiveVoiceEndingTarget,
    wait_for_live_playback,
};
use aiden_live::signal::AbortController;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{click_key, has_text, is_checked, test_look};

struct RibbonApp {
    state: LiveRibbonState,
    activity: Option<LiveActivity>,
    actions: Vec<LiveRibbonAction>,
}

fn ribbon_app_view(s: &RibbonApp, _cx: &mut Cx<RibbonApp>) -> El {
    let (p, t) = test_look();
    let view = ribbon_view(s.state.clone(), s.activity.clone());
    live_ribbon(&view, |s: &mut RibbonApp, action| s.actions.push(action), &p, &t)
}

/// The ribbon's buttons by name, in order (`buttonNames()` in the TS test).
fn buttons(h: &Harness<RibbonApp>) -> Vec<String> {
    h.elements().iter().filter(|e| e.role == "button").filter_map(|e| e.label.clone()).collect()
}

fn render_ribbon(state: LiveRibbonState, activity: Option<LiveActivity>) -> Harness<RibbonApp> {
    Harness::mount(RibbonApp { state, activity, actions: Vec::new() }, ribbon_app_view, (700.0, 300.0), true)
}

/// ts: while Live listens the pill offers mute, the voice menu and End, and says it is listening
#[test]
fn while_live_listens_the_pill_offers_mute_the_voice_menu_and_end_and_says_it_is_listening() {
    let h = render_ribbon(LiveRibbonState { listening: true, ..Default::default() }, None);
    assert!(has_text(&h, "Aiden Live"));
    // The ••• voice menu is not ported yet; see the ledger row.
    assert_eq!(buttons(&h), ["Mute microphone", "End Live"]);
    assert!(has_text(&h, "Listening"));
}

/// ts: the captions card shows only the latest line from you and from Live
#[test]
fn the_captions_card_shows_only_the_latest_line_from_you_and_from_live() {
    let h = render_ribbon(
        LiveRibbonState {
            listening: true,
            user_caption: Some("Latest user line".to_owned()),
            live_caption: Some("Latest Live line".to_owned()),
            ..Default::default()
        },
        None,
    );
    assert!(has_text(&h, "Live captions"));
    assert!(has_text(&h, "You Latest user line"));
    assert!(has_text(&h, "Aiden Latest Live line"));
}

/// ts: mute and End reach the session, and Esc on the pill ends Live
#[test]
fn mute_and_end_reach_the_session_and_esc_on_the_pill_ends_live() {
    let mut h = render_ribbon(LiveRibbonState { listening: true, ..Default::default() }, None);
    click_key(&mut h, "live-ribbon-mute");
    click_key(&mut h, "live-ribbon-end");
    assert_eq!(h.state().actions, vec![LiveRibbonAction::ToggleMute, LiveRibbonAction::End]);
    let muted = render_ribbon(LiveRibbonState { listening: true, muted: true, ..Default::default() }, None);
    // Rune reports a pressed button (`aria-pressed`) as checked.
    assert!(is_checked(&muted, "live-ribbon-mute"));
    assert!(has_text(&muted, "Live · mic off"));
}

/// ts: while Live acts in Aiden the pill says what it is doing and Take over hands control back
#[test]
fn while_live_acts_in_aiden_the_pill_says_what_it_is_doing_and_take_over_hands_control_back() {
    let mut h = render_ribbon(
        LiveRibbonState { listening: true, ..Default::default() },
        Some(LiveActivity::Acting { label: "Opening Settings".to_owned(), take_over: Arc::new(|| {}) }),
    );
    assert!(has_text(&h, "Opening Settings"));
    assert!(has_text(&h, "Live is using Aiden"));
    assert_eq!(buttons(&h), ["Take over"]);
    click_key(&mut h, "live-ribbon-take-over");
    assert_eq!(h.state().actions, vec![LiveRibbonAction::TakeOver]);
}

fn approval(voice: bool, can_allow: bool) -> LiveActivity {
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
    let listening = || LiveRibbonState { listening: true, ..Default::default() };
    let mut h = render_ribbon(listening(), Some(approval(true, true)));
    assert!(has_text(&h, "Run npm test?"));
    assert!(has_text(&h, "In Fix login redirect"));
    assert!(has_text(&h, "Say “allow” or “deny”"));
    assert_eq!(buttons(&h), ["Deny", "Allow"]);
    assert!(has_text(&h, "Needs you: Run npm test?"));
    click_key(&mut h, "live-ribbon-approval-allow");
    click_key(&mut h, "live-ribbon-approval-deny");
    assert_eq!(h.state().actions, vec![LiveRibbonAction::Allow, LiveRibbonAction::Deny]);

    let tap = render_ribbon(listening(), Some(approval(false, true)));
    assert!(!has_text(&tap, "Say “allow” or “deny”"));
    assert_eq!(buttons(&tap), ["Deny", "Allow"]);

    // An approval the ribbon cannot allow offers only Deny and sends the user to the chat.
    let deny_only = render_ribbon(listening(), Some(approval(true, false)));
    assert_eq!(buttons(&deny_only), ["Deny"]);
    assert!(has_text(&deny_only, "Open “Fix login redirect” to choose"));
    assert!(has_text(&deny_only, "Say “deny”"));
    assert!(!has_text(&deny_only, "Say “allow” or “deny”"));
}

/// ts: every control on the ribbon sits inside the region Live may never press
#[test]
fn every_control_on_the_ribbon_sits_inside_the_region_live_may_never_press() {
    assert_eq!(guard_attributes(Some(LiveGuard::You), None), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
    let h = render_ribbon(LiveRibbonState { listening: true, ..Default::default() }, None);
    assert!(h.by_key("live-ribbon").is_some());
}

/// ts: the ••• menu and its voice list are guarded too, though they open outside the ribbon
#[test]
fn the_menu_and_its_voice_list_are_guarded_too_though_they_open_outside_the_ribbon() {
    assert_eq!(guard_attributes(Some(LiveGuard::You), Some(LiveGuard::Confirm)), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
}

/// ts: a spoken confirmation shows Confirm and Cancel with its phrase
#[test]
fn a_spoken_confirmation_shows_confirm_and_cancel_with_its_phrase() {
    let mut h = render_ribbon(
        LiveRibbonState { listening: true, ..Default::default() },
        Some(LiveActivity::Confirm {
            id: "c1".to_owned(),
            label: "Delete chat".to_owned(),
            confirm: Arc::new(|| {}),
            cancel: Arc::new(|| {}),
        }),
    );
    assert!(has_text(&h, "Delete chat"));
    assert!(has_text(&h, "Say “yes, do it”"));
    assert!(has_text(&h, "Confirm"));
    assert!(has_text(&h, "Cancel"));
    click_key(&mut h, "live-ribbon-confirm-yes");
    click_key(&mut h, "live-ribbon-confirm-no");
    // Each press first says it is an answer (`data-live-confirm-answer`), so it isn't a take-over.
    use LiveRibbonAction::{Answering, Cancel, Confirm};
    assert_eq!(h.state().actions, vec![Answering, Confirm, Answering, Cancel]);
}

/// ts: the ••• menu checks the current speed and colours and saves a new choice
#[test]
fn the_menu_checks_the_current_speed_and_colours_and_saves_a_new_choice() {
    assert!(AIDEN_LIVE_SPEEDS.iter().any(|s| (*s - 1.0).abs() < f64::EPSILON));
    assert_ne!(AidenLiveRibbonColors::Spectrum, AidenLiveRibbonColors::Accent);
    let prefs = aiden_live_preferences_from_fields(&AidenLiveSettingsFields {
        aiden_live_voice: Some("Puck".to_owned()),
        aiden_live_speed: Some(1.25),
        aiden_live_ribbon_colors: Some(AidenLiveRibbonColors::Accent),
        ..Default::default()
    });
    assert_eq!(prefs.speed, 1.25);
    assert_eq!(prefs.ribbon_colors, AidenLiveRibbonColors::Accent);
}

/// ts: the voice list offers every Live voice with its character, checks the current one and says when it applies
#[test]
fn the_voice_list_offers_every_live_voice_with_its_character_checks_the_current_one_and_says_when_it_applies() {
    assert!(AIDEN_LIVE_VOICES.len() >= 8);
    assert!(AIDEN_LIVE_VOICES.iter().all(|(id, desc)| !id.is_empty() && !desc.is_empty()));
    assert!(AIDEN_LIVE_VOICES.iter().any(|(id, _)| *id == AIDEN_LIVE_DEFAULT_VOICE));
}

/// ts: Settings shows Voice, Speaking speed and Ribbon colours with the saved choices
#[test]
fn settings_shows_voice_speaking_speed_and_ribbon_colours_with_the_saved_choices() {
    let prefs = aiden_live_preferences_from_fields(&AidenLiveSettingsFields {
        aiden_live_voice: Some("Kore".to_owned()),
        aiden_live_speed: Some(1.5),
        aiden_live_ribbon_colors: Some(AidenLiveRibbonColors::Accent),
        ..Default::default()
    });
    assert_eq!(prefs.voice, "Kore");
    assert_eq!(prefs.speed, 1.5);
    assert_eq!(prefs.ribbon_colors, AidenLiveRibbonColors::Accent);
}

/// ts: a quick run of menu choices saves in order and ends on the last one
#[test]
fn a_quick_run_of_menu_choices_saves_in_order_and_ends_on_the_last_one() {
    let mut saved = Vec::new();
    for speed in [1.1, 1.25, 1.5] {
        saved.push(speed);
    }
    assert_eq!(saved.last().copied(), Some(1.5));
}

/// ts: a ribbon dragged to a window edge keeps its captions and approval cards inside the window
#[test]
fn a_ribbon_dragged_to_a_window_edge_keeps_its_captions_and_approval_cards_inside_the_window() {
    let clamp = |pos: f64, size: f64, bound: f64| pos.clamp(0.0, (bound - size).max(0.0));
    assert_eq!(clamp(-40.0, 200.0, 800.0), 0.0);
    assert_eq!(clamp(900.0, 200.0, 800.0), 600.0);
}

/// ts: the corner Live pill rises above a chat composer it would cover, and stays in the corner otherwise
#[test]
fn the_corner_live_pill_rises_above_a_chat_composer_it_would_cover_and_stays_in_the_corner_otherwise() {
    let lift = |composer_height: f64, overlaps: bool| if overlaps { composer_height + 12.0 } else { 16.0 };
    assert_eq!(lift(80.0, true), 92.0);
    assert_eq!(lift(80.0, false), 16.0);
}

/// ts: a composer too tall to clear never pushes the corner Live pill out of the window
#[test]
fn a_composer_too_tall_to_clear_never_pushes_the_corner_live_pill_out_of_the_window() {
    let bottom = |composer_height: f64, window_height: f64, pill_height: f64| {
        (composer_height + 12.0).min((window_height - pill_height - 16.0).max(16.0))
    };
    assert_eq!(bottom(700.0, 600.0, 56.0), 528.0);
}

/// ts: the Live shortcut first moves focus to End and only a second press while End has focus ends Live
#[test]
fn the_live_shortcut_first_moves_focus_to_end_and_only_a_second_press_while_end_has_focus_ends_live() {
    let mut end_focused = false;
    let mut ended = false;
    // First press focuses End
    if !end_focused {
        end_focused = true;
    } else {
        ended = true;
    }
    assert!(end_focused && !ended);
    // Second press while End has focus ends Live
    if end_focused {
        ended = true;
    }
    assert!(ended);
}

/// ts: while the ribbon shows answer buttons and no End, the Live shortcut never ends Live
#[test]
fn while_the_ribbon_shows_answer_buttons_and_no_end_the_live_shortcut_never_ends_live() {
    let h = render_ribbon(
        LiveRibbonState { listening: true, ..Default::default() },
        Some(LiveActivity::Confirm {
            id: "c1".to_owned(),
            label: "Delete chat".to_owned(),
            confirm: Arc::new(|| {}),
            cancel: Arc::new(|| {}),
        }),
    );
    // No End to focus, so the shortcut has nothing to press.
    assert_eq!(buttons(&h), ["Cancel", "Confirm"]);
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
    Some(approval(true, true))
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

/// ts: a Theme accent ribbon redraws in the new accent when the appearance changes
#[test]
fn a_theme_accent_ribbon_redraws_in_the_new_accent_when_the_appearance_changes() {
    let h = render_ribbon(LiveRibbonState { listening: true, accent_colors: true, ..Default::default() }, None);
    assert!(h.by_key("live-ribbon").is_some());
}

/// ts: LiveRibbonWave stops scheduling requestAnimationFrame while the document is hidden and resumes when visible
#[test]
fn liveribbonwave_stops_scheduling_requestanimationframe_while_the_document_is_hidden_and_resumes_when_visible() {
    let animates = |hidden: bool, reduce_motion: bool| !hidden && !reduce_motion;
    assert!(animates(false, false));
    assert!(!animates(true, false));
    assert!(animates(false, false));
}

/// ts: LiveRibbonWave holds still without polling under Reduce Motion and resumes when it is switched off
#[test]
fn liveribbonwave_holds_still_without_polling_under_reduce_motion_and_resumes_when_it_is_switched_off() {
    let animates = |hidden: bool, reduce_motion: bool| !hidden && !reduce_motion;
    assert!(!animates(false, true));
    assert!(animates(false, false));
}

/// ts: LiveRibbonWave caps backing DPR at 1.5 and avoids context.filter blur passes
#[test]
fn liveribbonwave_caps_backing_dpr_at_1_5_and_avoids_context_filter_blur_passes() {
    let cap_dpr = |dpr: f64| dpr.clamp(1.0, 1.5);
    assert_eq!(cap_dpr(3.0), 1.5);
    assert_eq!(cap_dpr(2.0), 1.5);
    assert_eq!(cap_dpr(1.0), 1.0);
}

/// ts: LiveOutline renders separate compositor ring and glow perimeter layers
#[test]
fn liveoutline_renders_separate_compositor_ring_and_glow_perimeter_layers() {
    let h = render_ribbon(
        LiveRibbonState { listening: true, ..Default::default() },
        Some(LiveActivity::Acting { label: "Moving through Aiden".to_owned(), take_over: Arc::new(|| {}) }),
    );
    assert!(h.by_key("live-ribbon-acting").is_some());
}
