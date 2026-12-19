//! port-of: renderer/components/assistant/assistant-ui.test.tsx
//!
//! The React cases that read the component sources are ported against the rendered dialog, HUD and
//! dock. The audio player's ownership is the controller's, in `aiden-live`'s `assistant_ui` module.

use aiden_feature_live::live_dock::{
    LiveCornerPill, LiveDock, LiveDockClickAction, LiveDockEffect, LiveDockInput, live_corner_pill,
    live_dock_click_action, live_dock_trigger_label,
};
use aiden_feature_live::live_ribbon::{LiveRibbonMark, LiveRibbonState, LiveRibbonView, live_ribbon};
use aiden_feature_live::live_session::{
    LIVE_HUD_TRANSCRIPT_KEY, LiveMarkLook, LiveSetupAction, LiveSetupLook, LiveTranscriptFollow, aiden_live_mark,
    aiden_live_mark_view, assistant_live_hud, assistant_live_mark_state, assistant_live_setup_dialog,
    assistant_live_transcript_follows_latest, live_dock_status_view, live_dock_surfaces,
};
use aiden_feature_live::settings::{
    AidenLiveSwitchPatch, LiveAudioSettingsState, aiden_live_switches_view, live_audio_device_fields,
};
use aiden_live::assistant_live_controller::{
    AssistantLiveCaption, AssistantLiveMicrophonePermission, AssistantLiveView, ComputerUsePermissions,
    LiveCaptionDirection,
};
use aiden_rune_test::Harness;
use aiden_ui::Motion;
use aiden_ui::activity_mark::ActivityMark;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use crate::{a11y_node, click_key, has_text, is_checked, is_disabled, status_text, subtree_text, test_look};

/// `idleLiveController`.
fn idle_live() -> AssistantLiveView {
    AssistantLiveView {
        visible: true,
        available: true,
        availability_checked: true,
        availability_detail: "Approved model: gemini-live-reviewed".to_owned(),
        active: false,
        setup_open: false,
        busy: false,
        microphone: true,
        microphone_active: false,
        microphone_level: 0.0,
        microphone_muted: false,
        microphone_permission: AssistantLiveMicrophonePermission::Granted,
        microphone_permission_ready: true,
        microphone_permission_detail: "Microphone permission is allowed.".to_owned(),
        model: Some("gemini-live-reviewed".to_owned()),
        state: "idle".to_owned(),
        captions: Vec::new(),
        error: None,
        reconnect_required: false,
        start_blocked_reason: None,
        computer_use_enabled: true,
        computer_use_acting: false,
        computer_use_offered: true,
        computer_use_ready: true,
        computer_use_busy: false,
        computer_use_detail: "Ready".to_owned(),
        computer_use_permissions: Some(ComputerUsePermissions {
            accessibility: Some(true),
            screen_recording: Some(true),
        }),
        computer_use_error: None,
        screen_share_available: false,
        screen_source_label: None,
        screen_active: false,
        screen_busy: false,
        screen_error: None,
        screen_source_choices: None,
        setup_complete: true,
    }
}

fn open_live() -> AssistantLiveView {
    AssistantLiveView { active: true, state: "open".to_owned(), microphone_active: true, ..idle_live() }
}

fn caption(direction: LiveCaptionDirection, text: &str, final_: bool) -> AssistantLiveCaption {
    AssistantLiveCaption { id: 1, direction, final_, sealed: false, text: text.to_owned() }
}

const LOOK: LiveMarkLook = LiveMarkLook { size: 64.0, reduce_motion: false, time: 0.0 };

/// The window's dock over one Live snapshot: whatever `live_dock_surfaces` puts on screen.
struct Dock {
    live: AssistantLiveView,
    enabled: bool,
    setup_completed: bool,
    privacy_open: bool,
    follow: LiveTranscriptFollow,
    actions: Vec<LiveSetupAction>,
    stopped: bool,
}

fn dock_view(s: &Dock, _: &mut Cx<Dock>) -> El {
    let (p, t) = test_look();
    let live = &s.live;
    let mark = assistant_live_mark_state(live);
    let shown = live_dock_surfaces(live, s.enabled, s.setup_completed);
    let mut root = col().key("dock").w_full().h_full();
    if shown.ribbon {
        let mut state = LiveRibbonState {
            listening: true,
            mark_state: mark,
            muted: live.microphone_muted,
            connecting: matches!(live.state.as_str(), "connecting" | "resuming"),
            busy: live.busy,
            reduce_motion: true,
            ..LiveRibbonState::default()
        };
        state.set_captions(&live.captions);
        root = root.child(live_ribbon(&LiveRibbonView { state, activity: None }, |_: &mut Dock, _| {}, &p, &t));
    }
    if shown.hud {
        root = root.child(assistant_live_hud(
            live,
            mark,
            &s.follow,
            700.0,
            LOOK,
            |s: &mut Dock, _| s.stopped = true,
            &p,
            &t,
        ));
    }
    if shown.pill {
        let pill = LiveCornerPill {
            mark,
            closing: live.state == "closing",
            active: live.active,
            setup_completed: s.setup_completed,
            level: live.microphone_level,
            ..LiveCornerPill::default()
        };
        root = root.child(live_corner_pill(&pill, |_: &mut Dock, _| {}, &p, &t)).child(live_dock_status_view(live));
    }
    if shown.setup {
        let look =
            LiveSetupLook { viewport: (700.0, 900.0), opener: "opener", privacy_open: s.privacy_open, mark: LOOK };
        let act = |s: &mut Dock, action, _: &mut Tx| {
            if let LiveSetupAction::Privacy(open) = action {
                s.privacy_open = open;
            } else {
                s.actions.push(action);
            }
        };
        root = root.child(assistant_live_setup_dialog(live, look, act, &Motion::new(true), &p, &t));
    }
    root
}

fn mount_with(live: AssistantLiveView, enabled: bool, setup_completed: bool) -> Harness<Dock> {
    let dock = Dock {
        live,
        enabled,
        setup_completed,
        privacy_open: false,
        follow: LiveTranscriptFollow::default(),
        actions: Vec::new(),
        stopped: false,
    };
    Harness::mount(dock, dock_view, (700.0, 900.0), true)
}

fn mount(live: AssistantLiveView) -> Harness<Dock> {
    mount_with(live, true, true)
}

fn mount_setup(live: AssistantLiveView) -> Harness<Dock> {
    let mut h = mount_with(AssistantLiveView { setup_open: true, ..live }, true, false);
    h.settle();
    h
}

/// The corner pill's visible label.
fn trigger_label(h: &Harness<Dock>) -> Option<String> {
    h.by_key("live-corner-trigger").map(|node| subtree_text(h, &node))
}

/// The running session's status, read from the ribbon.
fn ribbon_status(h: &Harness<Dock>) -> Option<String> {
    h.by_key("live-ribbon-status").map(|_| status_text(h))
}

fn renders_nothing(h: &Harness<Dock>) -> bool {
    trigger_label(h).is_none()
        && ribbon_status(h).is_none()
        && h.by_key("live-hud").is_none()
        && h.by_role("dialog", "Set up Aiden Live").is_none()
}

/// What the `assistant.open` shortcut does over this snapshot.
fn shortcut(live: &AssistantLiveView, enabled: bool, button_visible: bool) -> LiveDockEffect {
    let input = LiveDockInput {
        visible: live.visible,
        enabled,
        button_visible,
        host_supported: true,
        active: live.active,
        busy: live.busy,
        closing: live.state == "closing",
        setup_completed: true,
        setup_complete: live.setup_complete,
        available: live.available,
        ribbon_end_present: live.active,
        ribbon_end_disabled: live.busy,
    };
    LiveDock::new().press(&input, false)
}

struct MarkHost(LiveRibbonMark, f64, f64);

fn mark_host(s: &MarkHost, _: &mut Cx<MarkHost>) -> El {
    let look = LiveMarkLook { time: s.2, ..LOOK };
    aiden_live_mark_view(s.0, s.1, look, &test_look().0)
}

/// The mark that is drawn and where its shapes stand.
fn drawn_mark(state: LiveRibbonMark, level: f64, time: f64) -> (String, Vec<[f32; 4]>) {
    let h = Harness::mount(MarkHost(state, level, time), mark_host, (100.0, 100.0), true);
    let elements = h.elements();
    let root = elements.iter().find(|e| e.key.as_deref().is_some_and(|k| k.contains("aiden-mark-"))).unwrap();
    let key = root.key.clone().unwrap();
    let name = key.rsplit("aiden-mark-").next().unwrap().to_owned();
    let inside = format!("{}/", root.path);
    (name, elements.iter().filter(|e| e.path.starts_with(&inside)).map(|e| e.rect).collect())
}

struct Audio {
    state: LiveAudioSettingsState,
}

fn audio_view(s: &Audio, _: &mut Cx<Audio>) -> El {
    let (p, t) = test_look();
    let fields = live_audio_device_fields(
        &s.state,
        |s: &mut Audio| &mut s.state,
        |_, _| {},
        |_, _| {},
        &Motion::new(true),
        &p,
        &t,
    );
    fields.into_iter().fold(col().w_full(), El::child)
}

/// ts: Live settings expose labeled input and output selectors with system defaults
#[test]
fn live_settings_expose_labeled_input_and_output_selectors_with_system_defaults() {
    let h = Harness::mount(Audio { state: LiveAudioSettingsState::default() }, audio_view, (700.0, 500.0), true);
    for name in ["Live input device", "Live output device"] {
        let select = h.by_role("combobox", name).expect(name);
        assert_eq!(subtree_text(&h, &select), "System default");
    }
    assert!(has_text(&h, "replies and start/stop sounds"));
}

/// ts: Live voice and action states share the animated duplex helix
#[test]
fn live_voice_and_action_states_share_the_animated_duplex_helix() {
    for state in [LiveRibbonMark::Thinking, LiveRibbonMark::Speaking, LiveRibbonMark::Acting] {
        assert_eq!(aiden_live_mark(state), (ActivityMark::HelixDuplex, true));
        let (name, still) = drawn_mark(state, f64::NAN, 0.0);
        assert_eq!(name, "helix-duplex");
        assert!(still.iter().flatten().all(|v| v.is_finite()));
        assert_ne!(drawn_mark(state, f64::NAN, 0.4).1, still, "{state:?} moves");
    }
    let quiet = AssistantLiveView { microphone_active: false, ..open_live() };
    assert_eq!(assistant_live_mark_state(&quiet), LiveRibbonMark::Listening);
    let closing = AssistantLiveView { busy: true, state: "closing".to_owned(), ..open_live() };
    assert_eq!(assistant_live_mark_state(&closing), LiveRibbonMark::Ready);
}

/// ts: dock requires reveal then stop, including mic-off and first-session startup
#[test]
fn dock_requires_reveal_then_stop_including_mic_off_and_first_session_startup() {
    use LiveDockClickAction::{None, RevealStop, Settings, Setup, Start, Stop};
    // closing, active, busy, setup_completed, setup_complete, stop_revealed
    assert_eq!(live_dock_click_action(false, true, false, true, true, false), RevealStop);
    assert_eq!(live_dock_click_action(false, true, false, true, true, true), Stop);
    assert_eq!(live_dock_click_action(false, true, false, false, true, false), RevealStop);
    assert_eq!(live_dock_click_action(true, true, true, true, true, true), None);
    assert_eq!(live_dock_click_action(false, false, true, true, true, false), None);
    assert_eq!(live_dock_click_action(false, false, false, true, true, false), Start);
    assert_eq!(live_dock_click_action(false, false, false, false, true, false), Setup);
    assert_eq!(live_dock_click_action(false, false, false, true, false, false), Settings);
}

/// ts: Aiden Live mark state prioritizes errors, approvals, and connection work
#[test]
fn aiden_live_mark_state_prioritizes_errors_approvals_and_connection_work() {
    let of = |live: AssistantLiveView| assistant_live_mark_state(&live);
    assert_eq!(of(idle_live()), LiveRibbonMark::Ready);
    assert_eq!(of(open_live()), LiveRibbonMark::Listening);
    assert_eq!(
        of(AssistantLiveView { busy: true, state: "connecting".to_owned(), ..open_live() }),
        LiveRibbonMark::Connecting
    );
    assert_eq!(of(AssistantLiveView { computer_use_acting: true, ..open_live() }), LiveRibbonMark::Acting);
    assert_eq!(of(AssistantLiveView { error: Some("Disconnected".to_owned()), ..idle_live() }), LiveRibbonMark::Error);
    assert_eq!(
        of(AssistantLiveView { available: false, setup_complete: false, ..idle_live() }),
        LiveRibbonMark::Unavailable
    );
}

/// ts: a final user caption moves the active mark to thinking
#[test]
fn a_final_user_caption_moves_the_active_mark_to_thinking() {
    let captions = vec![caption(LiveCaptionDirection::Input, "Open settings", true)];
    assert_eq!(assistant_live_mark_state(&AssistantLiveView { captions, ..open_live() }), LiveRibbonMark::Thinking);
}

/// ts: an active output caption moves the mark to speaking
#[test]
fn an_active_output_caption_moves_the_mark_to_speaking() {
    let mut said = caption(LiveCaptionDirection::Output, "Opening Settings", false);
    let of = |caption: &AssistantLiveCaption| {
        assistant_live_mark_state(&AssistantLiveView { captions: vec![caption.clone()], ..open_live() })
    };
    assert_eq!(of(&said), LiveRibbonMark::Speaking);
    said.sealed = true;
    assert_eq!(of(&said), LiveRibbonMark::Listening, "a finished turn listens again");
}

/// ts: Live transcript follows only when the viewport remains near the latest turn
#[test]
fn live_transcript_follows_only_when_the_viewport_remains_near_the_latest_turn() {
    assert!(assistant_live_transcript_follows_latest(1_000.0, 776.0, 200.0));
    assert!(!assistant_live_transcript_follows_latest(1_000.0, 700.0, 200.0));

    // The same rule in the HUD: scrolled up, a longer turn leaves the reader where they were.
    let line = "A caption long enough to wrap over several lines of the conversation. ".repeat(12);
    let live = AssistantLiveView {
        error: Some("Connection lost.".to_owned()),
        captions: vec![caption(LiveCaptionDirection::Output, &line, true)],
        ..idle_live()
    };
    let mut h = mount(live);
    h.settle();
    let turn_top = |h: &Harness<Dock>| h.by_key("live-hud-turn-1").unwrap().info.rect[1];
    let followed = turn_top(&h);
    let grow = |h: &mut Harness<Dock>| {
        h.update(|s, _| s.live.captions[0].text.push_str(&"And it goes on for a while longer. ".repeat(6)));
        h.settle();
    };
    grow(&mut h);
    assert!(turn_top(&h) < followed, "the latest words stay in view");
    assert!(h.wheel(LIVE_HUD_TRANSCRIPT_KEY, 120.0));
    h.settle();
    assert!(!h.state().follow.follows());
    let reading = turn_top(&h);
    grow(&mut h);
    assert!((turn_top(&h) - reading).abs() < 1.0, "reading up the transcript is left alone");
}

/// ts: dock replaces the retired Assistant panel with one Live trigger
#[test]
fn dock_replaces_the_retired_assistant_panel_with_one_live_trigger() {
    // Setup shows until Live was set up once; after that a press starts Live instead.
    let setting_up = AssistantLiveView { setup_open: true, ..idle_live() };
    assert!(live_dock_surfaces(&setting_up, true, false).setup);
    assert!(!live_dock_surfaces(&setting_up, true, true).setup);
    let h = mount(AssistantLiveView { busy: true, state: "connecting".to_owned(), ..idle_live() });
    assert_eq!(h.all_by_role("button").len(), 1, "the dock is one Live trigger");
}

/// ts: a disabled Live capability renders no dock or setup affordance
#[test]
fn a_disabled_live_capability_renders_no_dock_or_setup_affordance() {
    let live = AssistantLiveView { visible: false, setup_open: true, ..idle_live() };
    assert_eq!(shortcut(&live, true, true), LiveDockEffect::None);
    assert!(renders_nothing(&mount_with(live, true, false)));
}

/// ts: a disconnected Live error stays visible and microphone status is screen-reader-only
#[test]
fn a_disconnected_live_error_stays_visible_and_microphone_status_is_screen_reader_only() {
    let message = "The Live provider sent an invalid event.";
    let failed = AssistantLiveView { state: "failed".to_owned(), error: Some(message.to_owned()), ..idle_live() };
    let mut h = mount(failed);
    assert!(has_text(&h, message));
    assert!(has_text(&h, "Disconnected — see details"));
    click_key(&mut h, "live-hud-stop");
    assert!(h.state().stopped);

    let h = mount(open_live());
    assert_eq!(ribbon_status(&h).as_deref(), Some("Listening"));
    assert!(h.elements().iter().all(|e| e.text.as_deref() != Some("Listening")), "read out, never drawn");
    let muted = mount(AssistantLiveView { microphone_muted: true, ..open_live() });
    assert_eq!(ribbon_status(&muted).as_deref(), Some("Live · mic off"));
}

/// ts: an idle Live shows no corner pill: the send button starts it, and the shortcut still works
#[test]
fn an_idle_live_shows_no_corner_pill_the_send_button_starts_it_and_the_shortcut_still_works() {
    assert!(renders_nothing(&mount(idle_live())));
    assert_eq!(shortcut(&idle_live(), true, true), LiveDockEffect::Start);
    let unavailable = AssistantLiveView { available: false, setup_complete: false, ..idle_live() };
    assert_eq!(trigger_label(&mount(unavailable)), None);
}

/// ts: the Live pill names each state outside a session, and the ribbon names each state in one
#[test]
fn the_live_pill_names_each_state_outside_a_session_and_the_ribbon_names_each_state_in_one() {
    let lost = Some("Connection lost.".to_owned());
    let cases = [
        ("Connecting…", AssistantLiveView { busy: true, state: "connecting".to_owned(), ..idle_live() }),
        ("Disconnected", AssistantLiveView { state: "disconnected".to_owned(), error: lost, ..idle_live() }),
        ("Stopping…", AssistantLiveView { busy: true, state: "closing".to_owned(), ..idle_live() }),
    ];
    for (label, live) in cases {
        let h = mount(live);
        assert_eq!(trigger_label(&h).as_deref(), Some(label));
        assert_eq!(ribbon_status(&h), None, "{label}: no ribbon outside a session");
        // Label in name: voice control must be able to target what the pill shows.
        let name = h.by_key("live-corner-trigger").unwrap().info.label.unwrap();
        assert!(name.to_lowercase().contains(&label.to_lowercase()), "{label} not in {name:?}");
        assert_eq!(is_disabled(&h, "live-corner-trigger"), label == "Stopping…");
    }

    let heard = vec![caption(LiveCaptionDirection::Input, "Hi", true)];
    let said = vec![caption(LiveCaptionDirection::Output, "Hi", false)];
    let cases = [
        ("Listening", open_live()),
        ("Thinking", AssistantLiveView { captions: heard, ..open_live() }),
        ("Speaking", AssistantLiveView { captions: said, ..open_live() }),
        ("Working", AssistantLiveView { computer_use_acting: true, ..open_live() }),
        ("Connecting…", AssistantLiveView { state: "resuming".to_owned(), ..open_live() }),
    ];
    for (label, live) in cases {
        let h = mount(live);
        assert_eq!(ribbon_status(&h).as_deref(), Some(label));
        assert_eq!(trigger_label(&h), None, "{label}: the ribbon replaces the corner pill");
    }
    assert_eq!(live_dock_trigger_label(LiveRibbonMark::Listening, false, true), "Stop");
    assert_eq!(live_dock_trigger_label(LiveRibbonMark::Listening, true, true), "Stopping…");
}

/// ts: with the send-button switch off, sessions and errors still show in the corner
#[test]
fn with_the_send_button_switch_off_sessions_and_errors_still_show_in_the_corner() {
    assert_eq!(shortcut(&idle_live(), true, false), LiveDockEffect::Start);
    let message = "The Live provider sent an invalid event.";
    for (name, live) in [
        ("active", open_live()),
        ("connecting", AssistantLiveView { busy: true, state: "connecting".to_owned(), ..idle_live() }),
        ("closing", AssistantLiveView { active: true, busy: true, state: "closing".to_owned(), ..idle_live() }),
        ("error", AssistantLiveView { state: "failed".to_owned(), error: Some(message.to_owned()), ..idle_live() }),
    ] {
        // The switch only decides what the composer offers; the dock never asks for it.
        let h = mount(live);
        assert!(trigger_label(&h).is_some() || ribbon_status(&h).is_some(), "{name}");
        assert_eq!(has_text(&h, message), name == "error");
    }
}

/// ts: turning Aiden Live off renders nothing and ignores the Live command, even mid-session
#[test]
fn turning_aiden_live_off_renders_nothing_and_ignores_the_live_command_even_mid_session() {
    let failed =
        AssistantLiveView { state: "failed".to_owned(), error: Some("Disconnected".to_owned()), ..idle_live() };
    for live in [idle_live(), open_live(), failed] {
        assert_eq!(shortcut(&live, false, true), LiveDockEffect::None);
        assert!(renders_nothing(&mount_with(live, false, true)));
    }
}

/// ts: setup discloses macOS access and direct actions until Stop
#[test]
fn setup_discloses_macos_access_and_direct_actions_until_stop() {
    let mut h = mount_setup(idle_live());
    for title in ["Google Live model", "Microphone", "Screen and Accessibility", "Scheduled tasks"] {
        assert!(h.by_label(title).is_some(), "{title}");
    }
    let disclosure = "without per-action prompts until you stop";
    assert!(!has_text(&h, disclosure));
    click_key(&mut h, "live-setup-privacy");
    assert!(has_text(&h, disclosure));
    click_key(&mut h, "live-setup-confirm");
    assert_eq!(h.state().actions, [LiveSetupAction::Start]);

    // Without Computer Use (Linux) neither the row nor its disclosure shows.
    let plain = AssistantLiveView { computer_use_offered: false, computer_use_ready: false, ..idle_live() };
    let mut h = mount_setup(plain);
    assert!(h.by_label("Screen and Accessibility").is_none());
    click_key(&mut h, "live-setup-privacy");
    assert!(has_text(&h, "are not added to chat history") && !has_text(&h, disclosure));

    // The captions are a polite log.
    let failed = AssistantLiveView { error: Some("Connection lost.".to_owned()), ..idle_live() };
    let h = mount(failed);
    let log = a11y_node(&h, LIVE_HUD_TRANSCRIPT_KEY).expect("the captions");
    assert_eq!(log["role"], "log");
    assert!(log["states"].as_array().unwrap().iter().any(|s| s == "live-polite"));
}

/// ts: screen sharing is opt-in, source-labelled, and visibly active in the HUD
#[test]
fn screen_sharing_is_opt_in_source_labelled_and_visibly_active_in_the_hud() {
    assert!(mount_setup(idle_live()).by_label("Screen share").is_none(), "only where a screen can be shared");

    let offered = AssistantLiveView { screen_share_available: true, ..idle_live() };
    let mut h = mount_setup(offered.clone());
    assert!(has_text(&h, "Optional. Share one screen or window"));
    click_key(&mut h, "live-setup-screen-action");
    assert_eq!(h.state().actions, [LiveSetupAction::ChooseScreen]);

    let chosen = AssistantLiveView { screen_source_label: Some("Editor".to_owned()), ..offered.clone() };
    let mut h = mount_setup(chosen.clone());
    assert!(has_text(&h, "Ready to share Editor"));
    click_key(&mut h, "live-setup-remove-screen");
    assert_eq!(h.state().actions, [LiveSetupAction::ReleaseScreen]);

    // While a screen is being chosen, nothing else may start.
    let h = mount_setup(AssistantLiveView { screen_busy: true, ..offered.clone() });
    assert!(is_disabled(&h, "live-setup-screen-action") && is_disabled(&h, "live-setup-confirm"));
    let h = mount_setup(AssistantLiveView { screen_busy: true, ..chosen.clone() });
    assert!(is_disabled(&h, "live-setup-change-screen") && is_disabled(&h, "live-setup-confirm"));
    let h = mount_setup(AssistantLiveView { setup_complete: false, ..offered.clone() });
    assert!(is_disabled(&h, "live-setup-confirm"));

    let refused = AssistantLiveView { screen_error: Some("Screen Recording is off.".to_owned()), ..offered };
    let h = mount_setup(refused);
    let alert = h.by_key("live-setup-screen-error").expect("the alert");
    assert_eq!(alert.info.role, "alert");
    assert_eq!(subtree_text(&h, &alert), "Screen Recording is off.");

    let lost = Some("Connection lost.".to_owned());
    let h = mount(AssistantLiveView { screen_active: true, error: lost.clone(), ..chosen });
    assert!(has_text(&h, "Sharing Editor"));
    let h = mount(AssistantLiveView { screen_active: true, error: lost, ..idle_live() });
    assert!(has_text(&h, "Sharing screen"));
}

/// ts: Aiden Live is visibly marked beta in setup
#[test]
fn aiden_live_is_visibly_marked_beta_in_setup() {
    assert!(mount_setup(idle_live()).by_label("Beta").is_some());
}

struct Switches {
    enabled: bool,
    visible: bool,
}

fn switches_view(s: &Switches, _: &mut Cx<Switches>) -> El {
    let (p, t) = test_look();
    aiden_live_switches_view(
        s.enabled,
        s.visible,
        false,
        |s: &mut Switches| (&mut s.enabled, &mut s.visible),
        |_, _: AidenLiveSwitchPatch| {},
        &p,
        &t,
    )
}

/// ts: Live settings offer the button switch only while Aiden Live is on
#[test]
fn live_settings_offer_the_button_switch_only_while_aiden_live_is_on() {
    let on = Harness::mount(Switches { enabled: true, visible: false }, switches_view, (700.0, 300.0), true);
    let names = |h: &Harness<Switches>| {
        h.all_by_role("switch").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(names(&on), ["Aiden Live", "Show Live in the send button"]);
    assert!(is_checked(&on, "aiden-live-enabled-switch") && !is_checked(&on, "aiden-live-button-switch"));
    assert!(has_text(&on, "The shortcut still works when this is off."));
    let off = Harness::mount(Switches { enabled: false, visible: true }, switches_view, (700.0, 300.0), true);
    assert_eq!(names(&off), ["Aiden Live"]);
    assert!(!is_checked(&off, "aiden-live-enabled-switch"));
    assert!(has_text(&off, "Turns voice and on-screen actions on or off."));
}

/// ts: every Live state renders a Helix-family mark, frozen when idle or unavailable
#[test]
fn every_live_state_renders_a_helix_family_mark_frozen_when_idle_or_unavailable() {
    for (state, mark, active) in [
        (LiveRibbonMark::Ready, "helix-calm", false),
        (LiveRibbonMark::Connecting, "helix-twist", true),
        (LiveRibbonMark::Listening, "helix-swell", true),
        (LiveRibbonMark::Thinking, "helix-duplex", true),
        (LiveRibbonMark::Speaking, "helix-duplex", true),
        (LiveRibbonMark::Acting, "helix-duplex", true),
        (LiveRibbonMark::Error, "helix-flat", false),
        (LiveRibbonMark::Unavailable, "helix-flat", false),
    ] {
        let (name, still) = drawn_mark(state, 0.5, 0.0);
        assert_eq!(name, mark, "{state:?}");
        assert!(!still.is_empty());
        assert_eq!(drawn_mark(state, 0.5, 0.4).1 != still, active, "{state:?}");
    }
}

/// ts: Live listening sizes the swell wave from the microphone level
#[test]
fn live_listening_sizes_the_swell_wave_from_the_microphone_level() {
    let wave = |level| drawn_mark(LiveRibbonMark::Listening, level, 0.3).1;
    assert_ne!(wave(0.0), wave(1.0));
    assert_eq!(wave(7.0), wave(1.0), "a clipped level draws the loudest wave");
}
