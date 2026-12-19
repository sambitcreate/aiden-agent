//! port-of: renderer/design/styles-frame-data.test.ts

use std::collections::BTreeSet;

use aiden_design_canvas::design_md::watcher::DesignSystemChanged;
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::frame_helpers::app_tokens::DesignSystemReply;
use aiden_feature_design_mode::frame_helpers::styles_frame_data::{
    DesignSystemRead, DesignSystemReadController, StylesWatchAnswer, StylesWatchCall, StylesWatchController,
    styles_frame_roots,
};

fn ok_reply(hash: &str) -> DesignSystemReply {
    DesignSystemReply::Ok {
        app_root: "web".to_owned(),
        path: "web/DESIGN.md".to_owned(),
        hash: hash.to_owned(),
        tokens: Vec::new(),
    }
}

fn hash_of(state: &DesignSystemRead) -> String {
    match state {
        DesignSystemRead::Loading => "loading".to_owned(),
        DesignSystemRead::Unavailable => "unavailable".to_owned(),
        DesignSystemRead::Ready(reply) => reply.hash().unwrap_or("ready").to_owned(),
    }
}

fn styles_frame(id: &str, app_root: &str, page_id: &str, hidden: bool) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Styles, app_root, page_id);
    f.w = 960.0;
    f.h = 720.0;
    f.app_root = Some(app_root.to_owned());
    f.hidden = hidden.then_some(true);
    f.created_by = DesignAuthor::Person;
    f
}

/// ts: a mounted frame reads once and shows the reply
#[test]
fn mounted_frame_reads_once_and_shows_reply() {
    let (mut ctrl, req) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    assert_eq!(ctrl.state(), &DesignSystemRead::Loading);
    let req = req.expect("initial read request");
    assert_eq!((req.chat_id.as_str(), req.app_root.as_str()), ("chat-1", "web"));

    ctrl.resolve_read(req.ticket, Ok(ok_reply("h1")));
    assert_eq!(hash_of(ctrl.state()), "h1");
}

/// ts: a designSystemChanged for its workspace and app root reads again; one for another workspace doesn't
#[test]
fn design_system_changed_triggers_reread_only_for_matching_workspace_and_root() {
    let (mut ctrl, req) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    let mut read_count = 1usize;
    ctrl.resolve_read(req.expect("initial").ticket, Ok(ok_reply("h1")));
    assert_eq!(hash_of(ctrl.state()), "h1");

    // Different workspace, different app root, or malformed (empty workspaceId) read nothing.
    assert!(
        ctrl.on_design_system_changed(&DesignSystemChanged {
            workspace_id: "ws-2".to_owned(),
            app_root: "web".to_owned(),
            watch_failed: false,
        })
        .is_none()
    );
    assert!(
        ctrl.on_design_system_changed(&DesignSystemChanged {
            workspace_id: "ws-1".to_owned(),
            app_root: "admin".to_owned(),
            watch_failed: false,
        })
        .is_none()
    );
    assert!(
        ctrl.on_design_system_changed(&DesignSystemChanged {
            workspace_id: String::new(),
            app_root: "web".to_owned(),
            watch_failed: false,
        })
        .is_none()
    );
    assert_eq!(read_count, 1);
    assert_eq!(hash_of(ctrl.state()), "h1");

    let req2 = ctrl
        .on_design_system_changed(&DesignSystemChanged {
            workspace_id: "ws-1".to_owned(),
            app_root: "web".to_owned(),
            watch_failed: false,
        })
        .expect("matching broadcast triggers re-read");
    read_count += 1;
    ctrl.resolve_read(req2.ticket, Ok(ok_reply("h2")));
    assert_eq!(hash_of(ctrl.state()), "h2");
    assert_eq!(read_count, 2);
}

/// ts: a watchFailed broadcast marks that app root failed and reads again
#[test]
fn watch_failed_broadcast_marks_root_failed_and_reads_again() {
    let (mut read, r1) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    let (mut watch, calls1) =
        StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned(), "docs".to_owned()], true, 1000);
    read.resolve_read(r1.expect("r1").ticket, Ok(ok_reply("h1")));
    watch.resolve_watch(calls1[0].seq, StylesWatchAnswer::Ok { failed: vec![] });
    assert_eq!(hash_of(read.state()), "h1");
    assert!(watch.failed().is_empty());

    // Another workspace's failure is ignored.
    let other_ws =
        DesignSystemChanged { workspace_id: "ws-2".to_owned(), app_root: "web".to_owned(), watch_failed: true };
    assert!(read.on_design_system_changed(&other_ws).is_none());
    watch.on_design_system_changed(&other_ws);
    assert!(watch.failed().is_empty(), "another workspace's failure isn't this canvas's");

    // Matching workspace failure marks root failed and re-reads.
    let same_ws =
        DesignSystemChanged { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned(), watch_failed: true };
    let r2 = read.on_design_system_changed(&same_ws).expect("watchFailed triggers re-read");
    watch.on_design_system_changed(&same_ws);
    read.resolve_read(r2.ticket, Ok(ok_reply("h2")));
    assert_eq!(hash_of(read.state()), "h2");
    assert_eq!(watch.failed(), BTreeSet::from(["web".to_owned()]));

    // A reopened canvas tries again and clears failures from its own answer.
    let (mut again, calls2) = StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned()], true, 2000);
    again.resolve_watch(calls2[0].seq, StylesWatchAnswer::Ok { failed: vec![] });
    assert!(again.failed().is_empty());
}

/// ts: a reply for an older read is dropped when a newer one started
#[test]
fn reply_for_older_read_is_dropped_when_newer_started() {
    let (mut ctrl, r1) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    let t1 = r1.expect("r1").ticket;
    let t2 = ctrl
        .on_design_system_changed(&DesignSystemChanged {
            workspace_id: "ws-1".to_owned(),
            app_root: "web".to_owned(),
            watch_failed: false,
        })
        .expect("r2")
        .ticket;

    ctrl.resolve_read(t2, Ok(ok_reply("h2")));
    assert_eq!(hash_of(ctrl.state()), "h2");
    ctrl.resolve_read(t1, Ok(ok_reply("h1")));
    assert_eq!(hash_of(ctrl.state()), "h2", "the older read's h1 never lands over h2");
}

/// ts: a read that lands after the frame moved to another app root or unmounted is dropped
#[test]
fn read_landing_after_app_root_change_or_unmount_is_dropped() {
    let (mut ctrl, r1) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    let t1 = r1.expect("r1").ticket;

    let r2 = ctrl.update("chat-1", "ws-1", "admin", true, 0).expect("r2");
    ctrl.resolve_read(t1, Ok(ok_reply("h1")));
    assert_eq!(ctrl.state(), &DesignSystemRead::Loading, "web's answer isn't admin's");

    ctrl.unmount();
    ctrl.resolve_read(r2.ticket, Ok(ok_reply("h2")));
    assert_eq!(ctrl.state(), &DesignSystemRead::Loading);
}

/// ts: an unavailable answer or a failed read is unavailable
#[test]
fn unavailable_answer_or_failed_read_is_unavailable() {
    let (mut ctrl1, r1) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    ctrl1.resolve_read(r1.expect("r1").ticket, Ok(DesignSystemReply::Error("unavailable".to_owned())));
    assert_eq!(ctrl1.state(), &DesignSystemRead::Unavailable);

    let (mut ctrl2, r2) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    ctrl2.resolve_read(r2.expect("r2").ticket, Err("gone".to_owned()));
    assert_eq!(ctrl2.state(), &DesignSystemRead::Unavailable);
}

/// ts: the watch list is the app roots of the shown page's styles frames, sent with a growing seq, and [] when the canvas hides
#[test]
fn watch_list_tracks_shown_page_styles_roots_with_growing_seq_and_clears_on_hide() {
    let mut app_a1 = styles_frame("a1", "admin", "page-1", false);
    app_a1.kind = DesignFrameKind::App;
    app_a1.route = Some("/".to_owned());

    let frames = vec![
        styles_frame("s1", "web", "page-1", false),
        app_a1,
        styles_frame("s2", "docs", "page-1", false),
        styles_frame("s3", "admin", "page-2", false),
        styles_frame("s4", "hidden-app", "page-1", true),
    ];
    assert_eq!(styles_frame_roots(&frames, "page-1"), vec!["web", "docs"]);
    assert_eq!(styles_frame_roots(&frames, "page-2"), vec!["admin"]);
    assert!(styles_frame_roots(&frames, "page-3").is_empty());

    let mut sent: Vec<StylesWatchCall> = Vec::new();
    let (mut watch, c0) =
        StylesWatchController::mount("chat-1", "ws-1", &styles_frame_roots(&frames, "page-1"), true, 10);
    sent.extend(c0);
    // Same roots in a new slice send nothing new.
    sent.extend(watch.update("chat-1", "ws-1", &["web".to_owned(), "docs".to_owned()], true, 10));
    sent.extend(watch.update("chat-1", "ws-1", &styles_frame_roots(&frames, "page-2"), true, 10));
    sent.extend(watch.update("chat-1", "ws-1", &["admin".to_owned()], false, 10));
    sent.extend(watch.update("chat-1", "ws-1", &["admin".to_owned()], true, 10));
    if let Some(unmount_call) = watch.unmount(10) {
        sent.push(unmount_call);
    }

    assert_eq!(
        sent.iter().map(|c| (c.chat_id.as_str(), c.app_roots.clone())).collect::<Vec<_>>(),
        vec![
            ("chat-1", vec!["web".to_owned(), "docs".to_owned()]),
            ("chat-1", vec!["admin".to_owned()]),
            ("chat-1", vec![]),
            ("chat-1", vec!["admin".to_owned()]),
            ("chat-1", vec![]),
        ]
    );
    for index in 1..sent.len() {
        assert!(sent[index].seq > sent[index - 1].seq, "seq grows at {index}");
    }

    // A later mount for the same chat keeps growing seq.
    let (_later, later_calls) = StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned()], true, 10);
    assert!(later_calls[0].seq > sent[sent.len() - 1].seq);
}

/// ts: main's failed roots are shown, an unavailable or failed call marks every root, and a late answer for an older list is dropped
#[test]
fn failed_roots_unavailable_marks_all_and_late_older_answer_dropped() {
    let (mut watch, c1) =
        StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned(), "docs".to_owned()], true, 100);
    let seq1 = c1[0].seq;
    let c2 = watch.update("chat-1", "ws-1", &["web".to_owned(), "docs".to_owned(), "admin".to_owned()], true, 100);
    let seq2 = c2[0].seq;

    watch.resolve_watch(seq2, StylesWatchAnswer::Ok { failed: vec!["admin".to_owned(), "not-in-the-list".to_owned()] });
    assert_eq!(watch.failed(), BTreeSet::from(["admin".to_owned()]));

    watch.resolve_watch(seq1, StylesWatchAnswer::Ok { failed: vec!["web".to_owned(), "docs".to_owned()] });
    assert_eq!(watch.failed(), BTreeSet::from(["admin".to_owned()]), "the older list's answer is dropped");

    let c3 = watch.update("chat-1", "ws-1", &["web".to_owned()], true, 100);
    watch.resolve_watch(c3[0].seq, StylesWatchAnswer::Unavailable);
    assert_eq!(watch.failed(), BTreeSet::from(["web".to_owned()]));

    let (mut failed_watch, c4) =
        StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned(), "docs".to_owned()], true, 100);
    failed_watch.resolve_watch(c4[0].seq, StylesWatchAnswer::Unavailable);
    assert_eq!(failed_watch.failed(), BTreeSet::from(["docs".to_owned(), "web".to_owned()]));
}

/// ts: a canvas hidden and shown again on the same roots shows no old failure while the new watch's answer is out
#[test]
fn hidden_and_reshown_canvas_shows_no_stale_failure_while_new_answer_pending() {
    let (mut watch, c1) = StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned()], true, 100);
    watch.resolve_watch(c1[0].seq, StylesWatchAnswer::Ok { failed: vec!["web".to_owned()] });
    assert_eq!(watch.failed(), BTreeSet::from(["web".to_owned()]));

    let c2 = watch.update("chat-1", "ws-1", &["web".to_owned()], false, 100);
    assert_eq!(c2.len(), 1);
    assert!(c2[0].app_roots.is_empty());
    assert!(watch.failed().is_empty());

    let c3 = watch.update("chat-1", "ws-1", &["web".to_owned()], true, 100);
    assert_eq!(c3.len(), 1);
    assert!(watch.failed().is_empty(), "the earlier failure isn't shown again");
    watch.resolve_watch(c3[0].seq, StylesWatchAnswer::Ok { failed: vec![] });
    assert!(watch.failed().is_empty());
}

/// ts: a failure broadcast while a newer list is out still shows once that list's answer lands
#[test]
fn failure_broadcast_while_watch_in_flight_shows_once_answer_lands() {
    let (mut watch, c1) = StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned()], true, 100);
    watch.on_design_system_changed(&DesignSystemChanged {
        workspace_id: "ws-1".to_owned(),
        app_root: "web".to_owned(),
        watch_failed: true,
    });
    watch.resolve_watch(c1[0].seq, StylesWatchAnswer::Ok { failed: vec![] });
    assert_eq!(watch.failed(), BTreeSet::from(["web".to_owned()]));
}

/// ts: flag off: nothing is read or watched
#[test]
fn flag_off_reads_and_watches_nothing() {
    let (mut read, r1) = DesignSystemReadController::mount("chat-1", "ws-1", "web", false, 0);
    let (mut watch, w1) = StylesWatchController::mount("chat-1", "ws-1", &["web".to_owned()], false, 100);
    assert!(r1.is_none());
    assert!(w1.is_empty());

    let ev = DesignSystemChanged { workspace_id: "ws-1".to_owned(), app_root: "web".to_owned(), watch_failed: true };
    assert!(read.on_design_system_changed(&ev).is_none());
    watch.on_design_system_changed(&ev);
    assert_eq!(read.state(), &DesignSystemRead::Unavailable);
    assert!(watch.failed().is_empty());
    assert!(watch.unmount(100).is_none());
}

/// ts: 6b (M6): incrementing refreshTrigger re-reads DESIGN.md in place without dropping the current reply
#[test]
fn incrementing_refresh_trigger_rereads_in_place_keeping_previous_reply() {
    let (mut ctrl, r1) = DesignSystemReadController::mount("chat-1", "ws-1", "web", true, 0);
    ctrl.resolve_read(r1.expect("r1").ticket, Ok(ok_reply("h1")));
    assert_eq!(hash_of(ctrl.state()), "h1");

    let r2 = ctrl.update("chat-1", "ws-1", "web", true, 1).expect("refreshTrigger=1 triggers re-read");
    assert_eq!(hash_of(ctrl.state()), "h1", "keeps previous reply visible while refresh is in flight");

    ctrl.resolve_read(r2.ticket, Ok(ok_reply("h2")));
    assert_eq!(hash_of(ctrl.state()), "h2");
}
