//! Aiden Live's own surfaces in the picture walk: setup, the ribbon in each state, the error card
//! and the screen picker. Their Electron side is `stories/look/live.jsx`, the `live-ui-*` stops.

use std::path::Path;
use std::sync::Arc;

use aiden_feature_live::live_ribbon::{LIVE_RIBBON_MENU_TRIGGER_KEY, LiveRibbonState, live_ribbon_layer, ribbon_view};
use aiden_feature_live::live_screen_source_picker::{
    LiveScreenSource, LiveScreenSourceLook, live_screen_source_picker,
};
use aiden_feature_live::live_session::{
    LiveMarkLook, LiveSetupLook, LiveTranscriptFollow, assistant_live_hud, assistant_live_mark_state,
    assistant_live_setup_dialog,
};
use aiden_live::assistant_live_controller::{
    AssistantLiveCaption, AssistantLiveMicrophonePermission, AssistantLiveView, ComputerUsePermissions,
    LiveCaptionDirection,
};
use aiden_live::live_activity::LiveActivity;
use aiden_rune_test::Harness;
use rune::{Cx, El, el};

/// `idleLiveController` (`assistant-live-test-fixture.ts`).
fn idle() -> AssistantLiveView {
    AssistantLiveView {
        visible: true,
        available: true,
        availability_checked: true,
        availability_detail: "Approved model: gemini-live-reviewed".to_owned(),
        active: false,
        setup_open: true,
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

fn captions() -> Vec<AssistantLiveCaption> {
    let caption = |id, direction, text: &str, done| AssistantLiveCaption {
        id,
        direction,
        final_: done,
        sealed: done,
        text: text.to_owned(),
    };
    let answer = "Two reviews and the launch checklist. The checklist is due at five.";
    vec![
        caption(1, LiveCaptionDirection::Input, "What is on my plate today?", true),
        caption(2, LiveCaptionDirection::Output, answer, false),
    ]
}

enum Shown {
    Setup(Box<AssistantLiveView>),
    Hud(Box<AssistantLiveView>),
    Picker,
    Ribbon(Box<LiveRibbonState>, Option<LiveActivity>),
}

struct Stage {
    shown: Shown,
    dark: bool,
    size: (f32, f32),
}

fn view(s: &Stage, _: &mut Cx<Stage>) -> El {
    let scheme = if s.dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
    let (p, t) = (&aiden_ui::Pal::fallback(scheme), &aiden_ui::Type::at(14.0, 13.0));
    let m = &aiden_ui::Motion::new(true);
    let mark = |size| LiveMarkLook { size, reduce_motion: true, time: 0.0 };
    let shown = match &s.shown {
        Shown::Setup(live) => {
            let look = LiveSetupLook { viewport: s.size, opener: "opener", privacy_open: false, mark: mark(56.0) };
            assistant_live_setup_dialog(live, look, |_: &mut Stage, _, _| {}, m, p, t)
        }
        Shown::Hud(live) => {
            let follow = LiveTranscriptFollow::default();
            let state = assistant_live_mark_state(live);
            assistant_live_hud(live, state, &follow, s.size.0, mark(40.0), |_: &mut Stage, _| {}, p, t).pin(
                None,
                None,
                Some(16.0),
                Some(16.0),
            )
        }
        Shown::Picker => {
            let source = |id: &str, name: &str| LiveScreenSource {
                id: id.to_owned(),
                name: name.to_owned(),
                thumbnail: String::new(),
            };
            let sources =
                [source("screen:0:0", "Entire screen"), source("window:9:0", "Editor"), source("window:12:0", "Notes")];
            let look = LiveScreenSourceLook { selected: None, viewport: s.size };
            live_screen_source_picker(&sources, look, |_| None, |_: &mut Stage, _| {}, m, p, t).expect("sources")
        }
        Shown::Ribbon(state, activity) => live_ribbon_layer(
            &ribbon_view((**state).clone(), activity.clone()),
            s.size,
            None,
            |_: &mut Stage, _| {},
            p,
            t,
        ),
    };
    el().size(s.size.0, s.size.1).fill(p.window_base).child(shown)
}

#[test]
fn live_in_both_colours() {
    let Some(dir) = super::windows::dir() else { return };
    let lacking = AssistantLiveView {
        setup_complete: false,
        available: false,
        availability_detail: "Add a Google API key to use Aiden Live.".to_owned(),
        microphone_permission: AssistantLiveMicrophonePermission::NotDetermined,
        microphone_permission_detail: "Aiden asks the first time you start Live.".to_owned(),
        screen_share_available: true,
        ..idle()
    };
    let lost = "The connection to Google was lost.".to_owned();
    let failed =
        AssistantLiveView { state: "failed".to_owned(), captions: captions(), error: Some(lost.clone()), ..idle() };
    let ribbon = |live: AssistantLiveView, activity: Option<LiveActivity>| {
        let open = AssistantLiveView { active: true, state: "open".to_owned(), ..live };
        let mut state = LiveRibbonState {
            listening: true,
            mark_state: assistant_live_mark_state(&open),
            voice: "Puck".to_owned(),
            speed: 1.0,
            error: open.error.clone(),
            screen_source: open.screen_source_label.clone(),
            reduce_motion: true,
            ..LiveRibbonState::default()
        };
        state.set_captions(&open.captions);
        Shown::Ribbon(Box::new(state), activity)
    };
    let sharing =
        || AssistantLiveView { captions: captions(), screen_source_label: Some("Editor".to_owned()), ..idle() };
    let none: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let acting = LiveActivity::Acting { label: "Opening Settings".to_owned(), take_over: none.clone() };
    let approval = LiveActivity::Approval {
        id: "a".to_owned(),
        title: "Run npm test".to_owned(),
        chat_title: "Plan the launch checklist".to_owned(),
        voice: true,
        allow: Some(none.clone()),
        deny: none.clone(),
    };
    let confirm = LiveActivity::Confirm {
        id: "c".to_owned(),
        label: "Delete the chat “Fix login”".to_owned(),
        confirm: none.clone(),
        cancel: none,
    };
    for (dark, theme) in [(false, "light"), (true, "dark")] {
        let picture = |name: &str, shown: Shown, size: (f32, f32), open: Option<&str>| {
            let mut h =
                Harness::mount_scaled(Stage { shown, dark, size }, view, size, dark, aiden_rune_test::RENDER_SCALE);
            h.settle();
            if let Some(key) = open {
                assert!(h.click(key), "{name}: no {key}");
                h.settle();
            }
            drop(h.snap_to(Path::new(&dir).join(format!("live-ui-{name}-{theme}.png"))));
        };
        let low = (700.0, 300.0);
        picture("setup", Shown::Setup(Box::new(idle())), (900.0, 760.0), None);
        picture("setup-lacking", Shown::Setup(Box::new(lacking.clone())), (900.0, 760.0), None);
        picture("picker", Shown::Picker, (900.0, 700.0), None);
        picture("hud", Shown::Hud(Box::new(failed.clone())), (700.0, 500.0), None);
        picture("listening", ribbon(idle(), None), low, None);
        picture("captions", ribbon(sharing(), None), low, None);
        picture("acting", ribbon(idle(), Some(acting.clone())), low, None);
        picture("approval", ribbon(idle(), Some(approval.clone())), low, None);
        picture("confirm", ribbon(idle(), Some(confirm.clone())), low, None);
        picture("error", ribbon(AssistantLiveView { error: Some(lost.clone()), ..idle() }, None), low, None);
        picture("menu", ribbon(idle(), None), (700.0, 560.0), Some(LIVE_RIBBON_MENU_TRIGGER_KEY));
    }
}
