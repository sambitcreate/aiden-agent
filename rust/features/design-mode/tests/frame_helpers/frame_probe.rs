//! port-of: renderer/design/frame-probe.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_design_core::inspect_values::{
    DesignInspectBox, DesignInspectFont, DesignInspectGap, DesignInspectSize, DesignInspectValues,
    DesignInspectedElement, InspectCommand, InspectReply,
};
use aiden_design_core::schema::DesignRect;
use aiden_feature_design_mode::frame_helpers::frame_probe::{
    FrameCommand, FrameEvent, FrameProbe, FrameProbeKind, FrameProbeRegistry, FrameReply, FrameScroll,
    RequestResolution,
};

fn sample_element() -> DesignInspectedElement {
    DesignInspectedElement {
        selector: "#a".to_owned(),
        tag: "div".to_owned(),
        text: String::new(),
        rect: DesignRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 },
        parent_rect: None,
        parent: None,
        crumbs: Vec::new(),
        values: DesignInspectValues {
            size: DesignInspectSize { width: 1.0, height: 1.0 },
            font: DesignInspectFont { family: None, size: None, weight: None, line_height: None, tracking: None },
            box_model: DesignInspectBox {
                padding: [None, None, None, None],
                gap: DesignInspectGap { row: None, column: None },
                display: None,
                align: None,
                justify: None,
            },
            radius: [None, None, None, None],
            color: None,
            background: None,
            other_space: None,
        },
        source: None,
        steps: None,
        editable: None,
        own_text: false,
    }
}

fn make_probe(frame_id: &str) -> (FrameProbe, Rc<RefCell<Vec<FrameCommand>>>) {
    let posted = Rc::new(RefCell::new(Vec::new()));
    let posted_cb = Rc::clone(&posted);
    let probe = FrameProbe::new(frame_id, FrameProbeKind::App, "page-a", move |cmd| {
        posted_cb.borrow_mut().push(cmd);
    })
    .with_page_point(|_, _| Some([0.0, 0.0]));
    (probe, posted)
}

/// ts: requestFromFrame resolves the matching reply only
#[test]
fn request_from_frame_resolves_matching_reply_only() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, posted) = make_probe("frame-1");
    let reg_id = reg.register_frame_probe(probe);
    assert!(reg.frame_probe("frame-1").is_some());

    let command = FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "r1".to_owned() });
    let token = reg.request_from_frame("frame-1", command.clone(), 1000);
    assert_eq!(*posted.borrow(), vec![command]);

    reg.deliver_frame_reply(
        "frame-1",
        "page-a",
        FrameReply::Inspect(InspectReply::Inspected { request_id: "other".to_owned(), element: None }),
    );
    reg.deliver_frame_reply(
        "another-frame",
        "page-a",
        FrameReply::Inspect(InspectReply::Inspected { request_id: "r1".to_owned(), element: None }),
    );
    assert_eq!(reg.request_state(token), RequestResolution::Pending);

    let element = sample_element();
    let expected =
        FrameReply::Inspect(InspectReply::Inspected { request_id: "r1".to_owned(), element: Some(Box::new(element)) });
    reg.deliver_frame_reply("frame-1", "page-a", expected.clone());
    assert_eq!(reg.take_resolution(token), Some(Some(expected)));

    reg.unregister_frame_probe("frame-1", reg_id);
    assert!(reg.frame_probe("frame-1").is_none());
}

/// ts: a reply with an older page key, or after unregistering, resolves null
#[test]
fn reply_with_older_page_key_or_after_unregistering_resolves_null() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, _) = make_probe("frame-2");
    let reg_id = reg.register_frame_probe(probe);

    let stale = reg.request_from_frame(
        "frame-2",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "r1".to_owned() }),
        1000,
    );
    reg.deliver_frame_reply(
        "frame-2",
        "page-old",
        FrameReply::Inspect(InspectReply::Inspected {
            request_id: "r1".to_owned(),
            element: Some(Box::new(sample_element())),
        }),
    );
    assert_eq!(reg.take_resolution(stale), Some(None));

    let reloaded = reg.request_from_frame(
        "frame-2",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "r2".to_owned() }),
        1000,
    );
    reg.set_probe_page_key("frame-2", "page-b");
    reg.deliver_frame_event("frame-2", FrameEvent::Ready { page_key: "page-b".to_owned() });
    assert_eq!(reg.take_resolution(reloaded), Some(None));

    let gone = reg.request_from_frame(
        "frame-2",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "r3".to_owned() }),
        1000,
    );
    reg.unregister_frame_probe("frame-2", reg_id);
    assert_eq!(reg.take_resolution(gone), Some(None));

    let no_probe = reg.request_from_frame(
        "frame-2",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "r4".to_owned() }),
        1000,
    );
    assert_eq!(reg.take_resolution(no_probe), Some(None), "no probe, no request");
}

/// ts: a reply past the timeout resolves null
#[test]
fn reply_past_timeout_resolves_null() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, _) = make_probe("frame-3");
    let reg_id = reg.register_frame_probe(probe);

    let slow = reg.request_from_frame(
        "frame-3",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "r1".to_owned() }),
        2000,
    );
    reg.tick(2000);
    assert_eq!(reg.take_resolution(slow), Some(None));

    // Late reply after timeout is safely ignored.
    reg.deliver_frame_reply(
        "frame-3",
        "page-a",
        FrameReply::Inspect(InspectReply::Inspected {
            request_id: "r1".to_owned(),
            element: Some(Box::new(sample_element())),
        }),
    );
    reg.unregister_frame_probe("frame-3", reg_id);
}

/// ts: frameScroll is the latest scroll of the page on screen; a new page starts at the top
#[test]
fn frame_scroll_tracks_latest_and_resets_on_new_page() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, _) = make_probe("frame-4");
    let reg_id = reg.register_frame_probe(probe);

    let heard: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
    let heard_cb = Rc::clone(&heard);
    let event_kind = |event: &FrameEvent| match event {
        FrameEvent::Ready { .. } => "ready",
        FrameEvent::Hmr => "hmr",
        FrameEvent::Scroll { .. } => "scroll",
        FrameEvent::Error { .. } => "error",
        FrameEvent::EditStart { .. } => "edit-start",
        FrameEvent::EditEnd { .. } => "edit-end",
        FrameEvent::Scheme { .. } => "scheme",
    };
    let unlisten = reg.on_frame_event("frame-4", move |event| {
        heard_cb.borrow_mut().push(event_kind(event));
    });

    let everywhere: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let everywhere_cb = Rc::clone(&everywhere);
    let unlisten_all = reg.on_any_frame_event(move |frame_id, event| {
        let prefix = if frame_id == "frame-4" { "this" } else { frame_id };
        everywhere_cb.borrow_mut().push(format!("{prefix}:{}", event_kind(event)));
    });

    assert_eq!(reg.frame_scroll("frame-4"), FrameScroll { x: 0.0, y: 0.0 });
    reg.deliver_frame_event("frame-4", FrameEvent::Scroll { x: 0.0, y: 340.0 });
    assert_eq!(reg.frame_scroll("frame-4"), FrameScroll { x: 0.0, y: 340.0 });
    reg.deliver_frame_event("frame-4", FrameEvent::Hmr);
    assert_eq!(reg.frame_scroll("frame-4"), FrameScroll { x: 0.0, y: 340.0 }, "a hot update keeps the scroll");
    reg.deliver_frame_event("frame-4", FrameEvent::Ready { page_key: "page-b".to_owned() });
    assert_eq!(reg.frame_scroll("frame-4"), FrameScroll { x: 0.0, y: 0.0 });
    assert_eq!(*heard.borrow(), vec!["scroll", "hmr", "ready"]);

    reg.deliver_frame_event("other-frame", FrameEvent::Hmr);
    assert_eq!(
        *everywhere.borrow(),
        vec!["this:scroll", "this:hmr", "this:ready", "other-frame:hmr"],
        "every frame's events, with the frame"
    );
    assert_eq!(heard.borrow().len(), 3, "a frame's own listener hears only its frame");

    reg.off_frame_event("frame-4", unlisten);
    reg.off_any_frame_event(unlisten_all);
    reg.deliver_frame_event("frame-4", FrameEvent::Hmr);
    assert_eq!(heard.borrow().len(), 3);
    assert_eq!(everywhere.borrow().len(), 4);
    reg.unregister_frame_probe("frame-4", reg_id);
}

#[test]
fn reused_request_id_settles_earlier_pending_request_with_none() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, _) = make_probe("frame-dup");
    let reg_id = reg.register_frame_probe(probe);

    let first_settled: Rc<RefCell<Option<Option<FrameReply>>>> = Rc::new(RefCell::new(None));
    let first_cb = Rc::clone(&first_settled);
    let _first = reg.request_from_frame_with_callback(
        "frame-dup",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "same-id".to_owned() }),
        1000,
        Some(Box::new(move |reply| {
            *first_cb.borrow_mut() = Some(reply);
        })),
    );
    assert!(first_settled.borrow().is_none());

    let second = reg.request_from_frame(
        "frame-dup",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "same-id".to_owned() }),
        1000,
    );
    assert_eq!(*first_settled.borrow(), Some(None), "earlier request must settle with None when id is reused");
    assert_eq!(reg.request_state(second), RequestResolution::Pending);

    let reply = FrameReply::Inspect(InspectReply::Inspected {
        request_id: "same-id".to_owned(),
        element: Some(Box::new(sample_element())),
    });
    reg.deliver_frame_reply("frame-dup", "page-a", reply.clone());
    assert_eq!(reg.take_resolution(second), Some(Some(reply)));
    assert_eq!(reg.resolution_count(), 0);
    reg.unregister_frame_probe("frame-dup", reg_id);
}

#[test]
fn callback_and_abandoned_requests_do_not_accumulate_resolutions() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, _) = make_probe("frame-mem");
    let reg_id = reg.register_frame_probe(probe);

    let seen = Rc::new(RefCell::new(0usize));
    let seen_cb = Rc::clone(&seen);
    let _cb_tok = reg.request_from_frame_with_callback(
        "frame-mem",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "cb-1".to_owned() }),
        1000,
        Some(Box::new(move |_| {
            *seen_cb.borrow_mut() += 1;
        })),
    );
    reg.deliver_frame_reply(
        "frame-mem",
        "page-a",
        FrameReply::Inspect(InspectReply::Inspected { request_id: "cb-1".to_owned(), element: None }),
    );
    assert_eq!(*seen.borrow(), 1);
    assert_eq!(reg.resolution_count(), 0, "callback requests must not retain entries in resolutions");

    let abandoned = reg.request_from_frame(
        "frame-mem",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "ab-1".to_owned() }),
        1000,
    );
    reg.abandon_request(abandoned);
    reg.tick(2000);
    assert_eq!(reg.resolution_count(), 0, "abandoned requests must not retain resolutions");
    reg.unregister_frame_probe("frame-mem", reg_id);
}

#[test]
fn reregistering_same_probe_keeps_pending_requests_alive() {
    let mut reg = FrameProbeRegistry::new();
    let (probe, _) = make_probe("frame-same");
    let id1 = reg.register_frame_probe(probe.clone());

    let token = reg.request_from_frame(
        "frame-same",
        FrameCommand::Inspect(InspectCommand::InspectRoot { request_id: "keep-1".to_owned() }),
        1000,
    );
    let id2 = reg.register_frame_probe(probe);
    assert_eq!(id1, id2);
    assert_eq!(reg.request_state(token), RequestResolution::Pending);

    // Registering a distinct probe instance for the same frame DOES settle pending requests.
    let (other_probe, _) = make_probe("frame-same");
    let id3 = reg.register_frame_probe(other_probe);
    assert_ne!(id1, id3);
    assert_eq!(reg.take_resolution(token), Some(None));
    reg.unregister_frame_probe("frame-same", id3);
}
