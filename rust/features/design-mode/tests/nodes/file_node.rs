//! port-of: renderer/design/nodes/file-node.test.tsx

use std::cell::RefCell;
use std::rc::Rc;

use aiden_design_core::bridge_messages::DesignBridgeMessage;
use aiden_design_core::inspect_values::{InspectCommand, InspectReply};
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::nodes::file_node::{FileFrameState, FileNodePort};
use aiden_feature_design_mode::nodes::shared::{
    FrameCaptureOutcome, FrameProbeKind, FrameReply, FrameSnapshotKey, FrameSnapshotSource, PendingFrameCapture,
    RequestResolution, ScreenRect, SharedNodeStores,
};
use aiden_json::Value;
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use crate::{all_texts, raw_inspected, test_file_frame_view};

#[derive(Default)]
struct TestFilePort {
    entered: RefCell<Vec<String>>,
    missing: RefCell<Vec<String>>,
    removed: RefCell<Vec<String>>,
    posted: RefCell<Vec<Value>>,
    captures: RefCell<Vec<PendingFrameCapture>>,
}

impl FileNodePort for TestFilePort {
    fn on_enter(&self, frame_id: &str) {
        self.entered.borrow_mut().push(frame_id.to_owned());
    }
    fn on_missing(&self, frame_id: &str) {
        self.missing.borrow_mut().push(frame_id.to_owned());
    }
    fn on_remove(&self, frame_id: &str) {
        self.removed.borrow_mut().push(frame_id.to_owned());
    }
    fn post_command(&self, payload: Value) {
        self.posted.borrow_mut().push(payload);
    }
    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.captures.borrow_mut().push(pending);
    }
}

fn grant() -> String {
    "a".repeat(52)
}

fn page(id: &str, title: &str, path: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, title, "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.path = Some(path.to_owned());
    f.design_width = Some(1280);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn make_file(f: DesignFrame, g: Option<String>, live: bool) -> (FileFrameState, Rc<TestFilePort>) {
    let port = Rc::new(TestFilePort::default());
    let state = FileFrameState::with_stores_and_port(f, g, live, &SharedNodeStores::new(), port.clone());
    (state, port)
}

fn mount_file(state: FileFrameState) -> Harness<FileFrameState> {
    Harness::mount(state, test_file_frame_view, (800.0, 600.0), false)
}

fn json_val(v: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or_else(|err| panic!("valid json: {err}"))
}

/// ts: a frame that is not live shows its snapshot, or a skeleton naming it, and never an iframe
#[test]
fn a_frame_that_is_not_live_shows_its_snapshot_or_a_skeleton_naming_it_and_never_an_iframe() {
    let f = page("page-snap", "Hero page", "design/hero page.html");
    let (state, _) = make_file(f.clone(), Some(grant()), false);
    assert!(state.snapshots.borrow_mut().set(
        &f.id,
        FrameSnapshotKey::Number(0),
        "data:image/png;base64,SNAP",
        None,
        FrameSnapshotSource::Screen,
    ));
    let h = mount_file(state);
    assert_eq!(h.state().iframe(), None);
    let snap = h.by_key("file-frame-page-snap-snapshot").expect("snapshot img renders");
    assert_eq!(snap.info.role, "img");
    assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,SNAP"));

    let f2 = page("page-pricing", "Pricing", "design/hero page.html");
    let h2 = mount_file(FileFrameState::new(f2, Some(grant()), false));
    assert_eq!(h2.state().displayed_snapshot(), None);
    assert_eq!(h2.state().iframe(), None);
    assert!(h2.by_role("img", "Pricing").is_some(), "the skeleton names the frame");
}

/// ts: a live frame runs one sandboxed iframe of the page, scaled from its design width
#[test]
fn a_live_frame_runs_one_sandboxed_iframe_of_the_page_scaled_from_its_design_width() {
    let f = page("page-live", "Hero page", "design/hero page.html");
    let h = mount_file(FileFrameState::new(f, Some(grant()), true));
    let iframe = h.state().iframe().expect("one sandboxed iframe");
    let rendered = h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("file-frame-page-live-iframe"))
        .expect("inert live iframe rendered");
    assert!(rendered.inert, "file frame iframe stays inert");
    assert_eq!(iframe.sandbox, "allow-scripts", "never allow-same-origin");
    assert_eq!(iframe.src, format!("aiden-design://{}/design/hero%20page.html", grant()));
    assert_eq!(iframe.width_px, 1280);
    assert_eq!(iframe.scale, 0.5);
}

/// ts: a live frame without a grant shows its skeleton instead of loading anything
#[test]
fn a_live_frame_without_a_grant_shows_its_skeleton_instead_of_loading_anything() {
    let f = page("page-nogrant", "Hero page", "design/hero page.html");
    let h = mount_file(FileFrameState::new(f, None, true));
    assert_eq!(h.state().iframe(), None);
    assert!(h.by_role("img", "Hero page").is_some());
}

/// ts: until it is entered the page takes no pointer input, and a double-click enters it
#[test]
fn until_it_is_entered_the_page_takes_no_pointer_input_and_a_double_click_enters_it() {
    let f = page("page-enter", "Hero page", "design/hero page.html");
    let (state, port) = make_file(f.clone(), Some(grant()), true);
    let mut h = mount_file(state);
    let before = h.state().iframe().expect("mounted iframe");
    assert!(before.pointer_events_none);
    assert!(!before.nodrag, "dragging the frame moves it");
    assert!(h.by_role("group", "Hero page").is_some());

    h.update(|s, _| s.double_click());
    assert_eq!(*port.entered.borrow(), vec![f.id.clone()]);

    h.update(|s, _| s.set_entered(true));
    let after = h.state().iframe().expect("entered iframe");
    assert!(!after.pointer_events_none);
    assert!(after.nodrag, "pointer drags go to the page");
    assert!(after.nowheel, "the wheel scrolls the page");
}

/// ts: only the frame's own page can report its height
#[test]
fn only_the_frames_own_page_can_report_its_height() {
    let f = page("page-height", "Hero page", "design/hero page.html");
    let mut h = mount_file(FileFrameState::new(f, Some(grant()), true));
    let guest = h.state().iframe_window_id().expect("guest window");
    let stranger = Some(guest + 999);

    h.update(|s, _| {
        s.receive_message(stranger, &json_val(serde_json::json!({ "type": "aiden-design:ready", "docHeight": 900 })));
        s.receive_message(None, &json_val(serde_json::json!({ "type": "aiden-design:ready", "docHeight": 900 })));
    });
    assert!(!all_texts(&h).iter().any(|t| t == "1280 × 900"));
    assert!(all_texts(&h).iter().any(|t| t == "1280"), "before the page reports, only the design width shows");

    h.update(|s, _| {
        s.receive_message(
            Some(guest),
            &json_val(serde_json::json!({ "type": "aiden-design:ready", "docHeight": 2400 })),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "1280 × 2400"));

    h.update(|s, _| {
        s.receive_message(
            Some(guest),
            &json_val(serde_json::json!({ "type": "aiden-design:resize", "docHeight": 2600.4 })),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "1280 × 2600"));
}

/// ts: a page that never answers after loading is shown as missing, with a way to remove the frame
#[test]
fn a_page_that_never_answers_after_loading_is_shown_as_missing_with_a_way_to_remove_the_frame() {
    let f = page("page-missing", "Hero page", "design/hero page.html");
    let (state, port) = make_file(f.clone(), Some(grant()), true);
    let mut h = mount_file(state);
    h.update(|s, _| s.on_iframe_load());
    h.update(|s, _| s.advance_ms(1999));
    assert!(!all_texts(&h).iter().any(|t| t == "File not found"), "still waiting for the page");

    h.update(|s, _| s.advance_ms(1));
    assert!(all_texts(&h).iter().any(|t| t == "File not found"));
    assert_eq!(*port.missing.borrow(), vec![f.id.clone()]);
    assert_eq!(h.state().iframe(), None);

    let remove = h.by_role("button", "Remove frame").expect("Remove frame button");
    h.click_node(&remove);
    assert_eq!(*port.removed.borrow(), vec![f.id]);
}

/// ts: a page that reports in after loading is not missing
#[test]
fn a_page_that_reports_in_after_loading_is_not_missing() {
    let f = page("page-ok", "Hero page", "design/hero page.html");
    let mut h = mount_file(FileFrameState::new(f, Some(grant()), true));
    let guest = h.state().iframe_window_id().expect("guest window");
    h.update(|s, _| {
        s.on_iframe_load();
        s.receive_message(
            Some(guest),
            &json_val(serde_json::json!({ "type": "aiden-design:ready", "docHeight": 800 })),
        );
        s.advance_ms(5000);
    });
    assert!(!all_texts(&h).iter().any(|t| t == "File not found"));
    assert!(h.state().iframe().is_some());
}

/// ts: a newer version of the file reloads the frame in place, and clears a missing state
#[test]
fn a_newer_version_of_the_file_reloads_the_frame_in_place_and_clears_a_missing_state() {
    let f = page("page-ver", "Hero page", "design/hero.html");
    let mut h = mount_file(FileFrameState::new(f, Some(grant()), true));
    h.update(|s, _| {
        s.on_iframe_load();
        s.advance_ms(2000);
    });
    assert_eq!(h.state().iframe(), None);

    h.update(|s, _| s.set_version(3));
    assert!(!all_texts(&h).iter().any(|t| t == "File not found"));
    let iframe = h.state().iframe().expect("reloaded iframe");
    assert_eq!(iframe.src, format!("aiden-design://{}/design/hero.html?v=3", grant()));
}

/// ts: a frame leaving the live set keeps its iframe until its snapshot is taken
#[test]
fn a_frame_leaving_the_live_set_keeps_its_iframe_until_its_snapshot_is_taken() {
    let f = page("page-retire", "Hero page", "design/hero page.html");
    let (mut state, port) = make_file(f, Some(grant()), true);
    state.content_rect = Some(ScreenRect { x: 10.0, y: 20.0, width: 640.0, height: 436.0 });
    let mut h = mount_file(state);

    h.update(|s, _| s.set_live(false));
    assert!(h.state().iframe().is_some(), "the page stays on screen while it is captured");
    assert_eq!(port.captures.borrow().len(), 1);

    h.update(|s, _| {
        s.finish_retiring_capture(FrameCaptureOutcome::DataUrl("data:image/png;base64,LEFT".to_owned()));
    });
    assert_eq!(h.state().iframe(), None);
    assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,LEFT"));
    assert!(h.by_key("file-frame-page-retire-snapshot").is_some());
}

/// ts: 4a: a page frame's inspected reply reaches the probe; another window's doesn't, and a reload drops what was asked before it
#[test]
fn page_frame_inspected_reply_reaches_probe_another_windows_doesnt_and_reload_drops_prior_requests() {
    let f = page("page-probe", "Hero page", "design/hero page.html");
    let (state, port) = make_file(f.clone(), Some(grant()), true);
    let mut h = mount_file(state);
    let guest = h.state().iframe_window_id().expect("guest window");

    h.update(|s, _| {
        s.receive_message(
            Some(guest),
            &json_val(serde_json::json!({ "type": "aiden-design:ready", "docHeight": 900 })),
        );
    });
    assert_eq!(h.state().probes.borrow().frame_probe(&f.id).map(|p| p.kind), Some(FrameProbeKind::File));

    let mut req1 = None;
    h.update(|s, _| {
        req1 = Some(s.request_inspect(InspectCommand::InspectRoot { request_id: "f1".to_owned() }, 1000));
    });
    let req1 = req1.expect("request started");
    let posted = port.posted.borrow();
    let last_posted = posted.last().expect("posted command");
    assert_eq!(last_posted, &json_val(serde_json::json!({ "type": "aiden-design:inspect-root", "requestId": "f1" })));
    drop(posted);

    let inspected_raw =
        serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(&raw_inspected())).expect("json");
    let reply = json_val(serde_json::json!({
        "type": "aiden-design:inspected",
        "requestId": "f1",
        "element": inspected_raw,
    }));
    let stranger = Some(guest + 42);
    h.update(|s, _| {
        s.receive_message(stranger, &reply);
        s.receive_message(Some(guest), &reply);
    });
    let settled = h.state().probes.borrow().request_state(req1);
    match settled {
        RequestResolution::Resolved(Some(reply)) => match *reply {
            FrameReply::Design(DesignBridgeMessage::Inspect(InspectReply::Inspected { element, .. })) => {
                assert_eq!(element.as_deref().map(|el| el.tag.as_str()), Some("section"));
            }
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected resolution: {other:?}"),
    }

    h.update(|s, _| {
        s.receive_message(
            Some(guest),
            &json_val(serde_json::json!({ "type": "aiden-design:scroll", "x": 0, "y": 120 })),
        );
    });
    let scroll = h.state().probes.borrow().frame_scroll(&f.id);
    assert_eq!((scroll.x, scroll.y), (0.0, 120.0));

    let reply2 = json_val(serde_json::json!({
        "type": "aiden-design:inspected",
        "requestId": "f2",
        "element": inspected_raw,
    }));
    let mut req2 = None;
    h.update(|s, _| {
        req2 = Some(s.request_inspect(InspectCommand::InspectRoot { request_id: "f2".to_owned() }, 1000));
        s.receive_message(
            Some(guest),
            &json_val(serde_json::json!({ "type": "aiden-design:ready", "docHeight": 900 })),
        );
        s.receive_message(Some(guest), &reply2);
    });
    let req2 = req2.expect("request 2 started");
    assert_eq!(h.state().probes.borrow().request_state(req2), RequestResolution::Resolved(None));
    let scroll_after = h.state().probes.borrow().frame_scroll(&f.id);
    assert_eq!((scroll_after.x, scroll_after.y), (0.0, 0.0), "the new page starts at the top");
}

/// The page's host port reaches the canvas's files and its runtime.
#[test]
fn a_closed_canvas_frees_the_host_port_of_a_page_that_was_live() {
    let (state, port) = make_file(page("page-closed", "Hero page", "design/hero page.html"), Some(grant()), true);
    assert!(state.iframe().is_some());
    assert!(Rc::strong_count(&port) > 1);
    drop(state);
    assert_eq!(Rc::strong_count(&port), 1);
}
