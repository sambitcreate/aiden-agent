//! port-of: renderer/components/chat-preferences.test.tsx

use aiden_composer_core::submission::BusySendMode;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, SendMode, view as composer_view};
use aiden_feature_settings::SettingsHost;
use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::activity_feed::{self, FeedModel};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::sticky::StickyCollapseGeometry;
use aiden_protocol::GenerationTimeline;
use aiden_rune_test::Harness;
use aiden_shell_core::route::Route;
use aiden_theme::{AppearanceConfig, BusySend};
use aiden_transcript_core::work_details::WorkDetailsMode;
use rune::{Cx, El, col};
use serde_json::json;

fn mount_composer(host: FakeComposerHost) -> Harness<FakeComposerHost> {
    fn view(s: &FakeComposerHost, cx: &mut Cx<FakeComposerHost>) -> El {
        composer_view(s, cx)
    }
    Harness::mount(host, view, (900.0, 600.0), false)
}

fn busy_host(mode: BusySendMode, steer: bool, generating: bool) -> FakeComposerHost {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.is_generating = generating;
    host.snap.steer_available = steer;
    host.snap.busy_mode = mode;
    host
}

fn completed_timeline() -> GenerationTimeline {
    serde_json::from_value(json!({
        "version": 3,
        "generationId": "mode-run",
        "startedAt": 1,
        "finishedAt": 2,
        "status": "completed",
        "steps": [{
            "kind": "tool",
            "id": "read",
            "order": 0,
            "toolName": "read_file",
            "toolCallId": "read",
            "label": "Read file",
            "status": "completed",
            "startedAt": 1,
            "updatedAt": 2,
            "target": "prefs.json"
        }]
    }))
    .expect("valid timeline")
}

struct FeedHost {
    host: FakeHost,
    timeline: GenerationTimeline,
    mode: WorkDetailsMode,
    retain_details: bool,
}

impl FeedHost {
    fn current_open(&self) -> bool {
        let choice = self.host.ui.activity_choice.get("feed").copied();
        FeedModel::new(Some(&self.timeline), self.mode, self.retain_details, choice).expect("feed").open
    }
}

aiden_feature_transcript::delegate_transcript_host!(FeedHost, host);

fn mount_feed(mode: WorkDetailsMode, retain_details: bool) -> Harness<FeedHost> {
    fn view(s: &FeedHost, _cx: &mut Cx<FeedHost>) -> El {
        let choice = s.host.ui.activity_choice.get("feed").copied();
        let model = FeedModel::new(Some(&s.timeline), s.mode, s.retain_details, choice).expect("feed");
        col().w(700.0).child(activity_feed::view::<FeedHost>("feed", &model, false, &s.host.markdown_theme()))
    }
    let mut h = Harness::mount(
        FeedHost { host: FakeHost::default(), timeline: completed_timeline(), mode, retain_details },
        view,
        (800.0, 900.0),
        false,
    );
    // Sync initial open state with `StickySectionCollapse` (matching React's initial render).
    h.update(|s, tx| {
        let open = s.current_open();
        s.host.ui.sync_activity_collapse("feed", open, None, tx);
    });
    h
}

fn rerender_feed(
    h: &mut Harness<FeedHost>,
    mode: WorkDetailsMode,
    retain_details: bool,
    geom: Option<StickyCollapseGeometry>,
) {
    h.update(|s, tx| {
        s.mode = mode;
        s.retain_details = retain_details;
        let open = s.current_open();
        s.host.ui.sync_activity_collapse("feed", open, geom, tx);
    });
    h.settle();
}

/// ts: busy default drives Enter and button; modifier Enter uses the other action
#[test]
fn busy_default_drives_enter_and_button_modifier_enter_uses_the_other_action() {
    let mut h = mount_composer(busy_host(BusySendMode::Steer, true, true));

    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Guidance");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.iter().map(|(_, m)| *m).collect::<Vec<_>>(), vec![SendMode::Steer]);

    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Follow-up");
    h.press("Control+Enter");
    h.settle();
    assert_eq!(h.state().sent.iter().map(|(_, m)| *m).collect::<Vec<_>>(), vec![SendMode::Steer, SendMode::Queue]);

    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("More guidance");
    h.settle();
    let steer_btn = h.by_role("button", "Steer response").expect("Steer response button");
    assert!(h.click(steer_btn.key()));
    h.settle();
    assert_eq!(
        h.state().sent.iter().map(|(_, m)| *m).collect::<Vec<_>>(),
        vec![SendMode::Steer, SendMode::Queue, SendMode::Steer]
    );
}

/// ts: a live settings change updates busy default and unsupported steering safely queues
#[test]
fn a_live_settings_change_updates_busy_default_and_unsupported_steering_safely_queues() {
    let mut h = mount_composer(busy_host(BusySendMode::Queue, false, true));
    h.settle();
    // `act(() => preference("steer"))`: the setting changes while the composer is mounted.
    h.update(|s, _| s.snap.busy_mode = BusySendMode::Steer);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Follow up");
    h.settle();
    assert!(h.by_role("button", "Queue message").is_some());
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.iter().map(|(_, m)| *m).collect::<Vec<_>>(), vec![SendMode::Queue]);
}

/// ts: idle modifier Enter sends normally and Shift+Enter never sends
#[test]
fn idle_modifier_enter_sends_normally_and_shift_enter_never_sends() {
    let mut h = mount_composer(busy_host(BusySendMode::Steer, true, false));
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Request");
    h.press("Shift+Enter");
    h.settle();
    assert!(h.state().sent.is_empty());

    h.press("Meta+Enter");
    h.settle();
    assert_eq!(h.state().sent.iter().map(|(_, m)| *m).collect::<Vec<_>>(), vec![SendMode::Send]);
}

/// ts: activity levels distinguish collapsed, retained ticker, detailed trail and verbose history
#[test]
fn activity_levels_distinguish_collapsed_retained_ticker_detailed_trail_and_verbose_history() {
    // Re-render one mounted ActivityFeed across every mode transition, matching React's `view.rerender(...)`.
    let mut h = mount_feed(WorkDetailsMode::Compact, false);
    assert!(h.by_key("feed-trail").is_none(), "compact starts collapsed");

    rerender_feed(&mut h, WorkDetailsMode::Standard, true, None);
    assert!(h.by_key("feed-window").is_some(), "standard + retainDetails renders ticker window");
    assert!(h.all_by_role("status").is_empty(), "retained completed work is not announced as running");

    rerender_feed(&mut h, WorkDetailsMode::Detailed, true, None);
    assert!(h.by_key("feed-trail").is_some(), "detailed + retainDetails opens trail");

    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, None);
    assert!(h.by_key("feed-trail").is_none(), "detailed without retainDetails collapses trail");

    rerender_feed(&mut h, WorkDetailsMode::Verbose, false, None);
    assert!(h.by_key("feed-trail").is_some(), "verbose keeps trail open");

    // User manually closing the header persists even when retain_details is later enabled.
    assert!(h.click("feed-header"));
    h.settle();
    assert!(h.by_key("feed-trail").is_none(), "manual click closes trail");

    rerender_feed(&mut h, WorkDetailsMode::Detailed, true, None);
    assert!(h.by_key("feed-trail").is_none(), "manual close sticks across retainDetails");
}

/// ts: automatically closing a focused activity trail returns focus to its header
#[test]
fn automatically_closing_a_focused_activity_trail_returns_focus_to_its_header() {
    let mut h = mount_feed(WorkDetailsMode::Detailed, true);
    assert!(h.by_key("feed-trail").is_some());
    assert!(h.by_key("feed-header").is_some());

    h.focus("feed-trail");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("feed-trail"), "focus starts inside the trail");

    // Automatic collapse (`retainDetails` clears) unmounts the focused trail; the trail's own
    // focus-within handler returns focus to the header (no manual `h.focus("feed-header")` call).
    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, None);
    assert!(h.by_key("feed-trail").is_none(), "trail is closed");
    assert_eq!(h.focused().as_deref(), Some("feed-header"), "production collapse returned focus to header");
}

/// ts: live preferences survive route remounts when browser storage cannot save
#[test]
fn live_preferences_survive_route_remounts_when_browser_storage_cannot_save() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();

    // Corrupt the settings persistence path into a directory so disk writes fail ("storage full").
    let settings_file = app.paths().user_data.join(aiden_config::stores::SETTINGS_FILENAME);
    std::fs::remove_file(&settings_file).ok();
    std::fs::create_dir_all(&settings_file).expect("replace settings.json with directory to fail writes");

    let steer_config = AppearanceConfig { busy_send_behavior: BusySend::Steer, ..AppearanceConfig::default() };
    let mut save_failed = false;
    app.h.update(|s, _| {
        // Apply live in-memory preference (`applyAppearanceConfig`), then verify disk save fails.
        s.preview_appearance(&steer_config);
        save_failed = s.save_appearance(&steer_config).is_err();
    });
    app.pump();
    assert!(save_failed, "storage write failed as simulated");
    assert!(settings_file.is_dir(), "nothing was written to settings.json");
    assert_eq!(app.state().appearance.busy_send_behavior, BusySend::Steer);

    // Unmount the chat route by navigating to Settings, then remount the chat route.
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    app.pump();
    app.h.update(|s, _| s.navigate(Route::Home));
    app.pump();

    assert_eq!(
        app.state().appearance.busy_send_behavior,
        BusySend::Steer,
        "the remounted route keeps the accepted in-memory preference"
    );
}

/// ts: automatic trail collapse restores a stuck reader before hiding details, but respects tail following
#[test]
fn automatic_trail_collapse_restores_a_stuck_reader_before_hiding_details_but_respects_tail_following() {
    let mut h = mount_feed(WorkDetailsMode::Detailed, true);
    let stuck_unfollowed = StickyCollapseGeometry {
        follow: false,
        viewport_top: 0.0,
        viewport_bottom: 500.0,
        sticky_top: 0.0,
        section_top: -80.0,
        header_top: 0.0,
        header_bottom: 24.0,
    };
    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, Some(stuck_unfollowed));
    assert_eq!(h.state().host.ui.sticky_sections["feed"].restore_count, 1);

    // Reopen and auto-collapse while tail-following (`follow = true`): must not steal scroll.
    rerender_feed(&mut h, WorkDetailsMode::Detailed, true, None);
    let stuck_followed = StickyCollapseGeometry { follow: true, ..stuck_unfollowed };
    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, Some(stuck_followed));
    assert_eq!(
        h.state().host.ui.sticky_sections["feed"].restore_count,
        1,
        "the follow latch owns the new-message destination"
    );
}

/// ts: Queue default supports alternate steering and an unavailable alternate preserves the draft
#[test]
fn queue_default_supports_alternate_steering_and_an_unavailable_alternate_preserves_the_draft() {
    let mut h = mount_composer(busy_host(BusySendMode::Queue, true, true));
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Guide the response");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(h.state().sent.iter().map(|(_, m)| *m).collect::<Vec<_>>(), vec![SendMode::Steer]);

    let mut h_no_steer = mount_composer(busy_host(BusySendMode::Queue, false, true));
    h_no_steer.focus(COMPOSER_INPUT_KEY);
    h_no_steer.type_text("Keep this draft");
    h_no_steer.press("Control+Enter");
    h_no_steer.settle();
    assert!(h_no_steer.state().sent.is_empty());
    assert_eq!(h_no_steer.state().draft(), "Keep this draft");
}

/// ts: automatic folding never scrolls back to an offscreen historical trail
#[test]
fn automatic_folding_never_scrolls_back_to_an_offscreen_historical_trail() {
    let mut h = mount_feed(WorkDetailsMode::Detailed, true);
    let offscreen = StickyCollapseGeometry {
        follow: false,
        viewport_top: 0.0,
        viewport_bottom: 500.0,
        sticky_top: 0.0,
        section_top: -800.0,
        header_top: -100.0,
        header_bottom: -76.0,
    };
    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, Some(offscreen));
    assert_eq!(
        h.state().host.ui.sticky_sections["feed"].restore_count,
        0,
        "a displaced header above the viewport must not steal the scroll position"
    );
}

/// ts: automatic folds ignore headers covered by the toolbar but restore visible pinned headers
#[test]
fn automatic_folds_ignore_headers_covered_by_the_toolbar_but_restore_visible_pinned_headers() {
    let mut h = mount_feed(WorkDetailsMode::Detailed, true);
    let covered = StickyCollapseGeometry {
        follow: false,
        viewport_top: 0.0,
        viewport_bottom: 500.0,
        sticky_top: 52.0,
        section_top: -168.0,
        header_top: -24.0,
        header_bottom: 12.0,
    };
    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, Some(covered));
    assert_eq!(
        h.state().host.ui.sticky_sections["feed"].restore_count,
        0,
        "the toolbar covers the header's sliver inside the raw viewport"
    );

    rerender_feed(&mut h, WorkDetailsMode::Detailed, true, None);
    let visible_below_toolbar = StickyCollapseGeometry { header_top: 52.0, header_bottom: 88.0, ..covered };
    rerender_feed(&mut h, WorkDetailsMode::Detailed, false, Some(visible_below_toolbar));
    assert_eq!(
        h.state().host.ui.sticky_sections["feed"].restore_count,
        1,
        "a header visibly pinned below the toolbar still preserves the reader's place"
    );
}
