//! port-of: renderer/lib/assistant-motion-contract.test.ts
//!
//! The TS cases read CSS and component sources; here the Scheduled view is mounted. The Live pill
//! and dock cases are in `aiden-feature-live`'s module of the same name.

use aiden_feature_scheduled::host::ScheduledLook;
use aiden_feature_scheduled::task_view::render_scheduled_tasks_view_with_overlays;
use aiden_rune_test::Harness;
use aiden_schedule::types::{ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskSettings};
use aiden_theme::generated::MOTION;
use aiden_ui::Motion;
use rune::{Cx, El};

use crate::support::{MockView, VIEWPORT, click_named, look, mount};

const DETAIL: &str = "scheduled-task-detail";

fn reduced_look() -> ScheduledLook {
    look().with_motion(Motion::new(true))
}

fn reduced_view(s: &MockView, _: &mut Cx<MockView>) -> El {
    render_scheduled_tasks_view_with_overlays(s, &reduced_look())
}

fn with_task() -> MockView {
    let mut host = MockView::default();
    host.state.tasks = vec![ScheduledTask {
        id: "brief".to_owned(),
        name: "Daily brief".to_owned(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * 1-5".to_owned(),
        timezone: "UTC".to_owned(),
        prompt: Some("Summarize changes".to_owned()),
        permission: ScheduledTaskPermission::ReadOnly,
        ..ScheduledTask::default()
    }];
    host
}

fn open_details(h: &mut Harness<MockView>) {
    h.update(|s, tx| {
        s.state.selected_task_id = Some("brief".to_owned());
        tx.animated();
    });
}

fn pose(h: &Harness<MockView>) -> (f32, f32) {
    let node = h.by_key(DETAIL).expect("the task's details");
    (node.info.scale, node.info.opacity)
}

/// ts: scheduled task details reuse the reduced-motion-gated surface entrance
#[test]
fn task_details_enter_with_the_surface_motion_unless_motion_is_reduced() {
    let mut h = mount(with_task());
    open_details(&mut h);
    let (scale, opacity) = pose(&h);
    assert!((MOTION.popup_scale - 1e-3..1.0).contains(&scale), "enters from the popup scale, got {scale}");
    assert!(opacity < 1.0, "enters faded, got {opacity}");
    h.advance(170.0);
    assert_eq!(pose(&h), (1.0, 1.0), "settled after 150 ms");
    h.update(|s, tx| {
        s.state.selected_task_id = None;
        tx.animated();
    });
    assert!(h.by_key(DETAIL).is_none(), "closing is instant");

    let mut reduced = Harness::mount(with_task(), reduced_view, VIEWPORT, false);
    open_details(&mut reduced);
    assert_eq!(pose(&reduced), (1.0, 1.0), "Reduce Motion shows the details at once");
}

/// ts: Scheduled Tasks remains a visible control surface for Live Computer Use
#[test]
fn scheduled_tasks_offers_both_ways_to_create_one() {
    let mut host = MockView::default();
    // The manual editor needs the loaded settings.
    host.state.settings = Some(ScheduledTaskSettings::default());
    let mut h = mount(host);
    click_named(&mut h, "button", "Create with Aiden");
    assert_eq!(h.state().created_with_aiden, [None], "the composer opens with the automation draft");
    click_named(&mut h, "button", "More ways to create a scheduled task");
    click_named(&mut h, "menuitem", "Ask Aiden in chat");
    assert_eq!(h.state().created_with_aiden.len(), 2);
    assert!(h.state().state.editor.is_none());
    click_named(&mut h, "button", "More ways to create a scheduled task");
    click_named(&mut h, "menuitem", "Set up with controls");
    assert!(h.state().state.editor.is_some(), "the manual editor opens");
    assert_eq!(h.state().created_with_aiden.len(), 2);
}
