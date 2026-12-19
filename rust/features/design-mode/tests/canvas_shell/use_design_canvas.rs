//! port-of: renderer/design/use-design-canvas.test.tsx

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use aiden_design_core::app_frame::{AppResizeMode, AppViewport};
use aiden_design_core::component_frame::component_card_key;
use aiden_design_core::pages::{delete_page, rename_page};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, DesignPage, app_route_key, empty_design_canvas,
};
use aiden_feature_design_mode::canvas_core::canvas_adapter::{NodeChange, apply_node_changes, gesture_edit};
use aiden_feature_design_mode::canvas_core::canvas_history::CanvasMutation;
use aiden_feature_design_mode::canvas_shell::design_canvas_sync::{
    DESIGN_CANVAS_CLOSED_RETRY_MS, DESIGN_CANVAS_SAVE_DELAY_MS, DesignCanvasGuardState, DesignCanvasLifecycle,
    DesignCanvasRuntime, DesignCanvasSaveError, DesignCanvasSaveReply, DesignCanvasStatus, DesignCanvasStoredClaims,
    DesignCanvasSyncEffect, DesignCanvasSyncEvent, DesignCanvasSyncState, DesignCanvasTimer, DesignCanvasUpdatedEvent,
    create_initial_design_canvas_sync_state, design_canvas_sync_probe, is_design_canvas_flush_complete,
    reduce_design_canvas_sync, select_design_canvas_guard, select_design_canvas_view,
};
use aiden_rune_test::Harness;

use crate::support::{FakeDesignCanvasIpc, RecordedSaveCall, ScriptedGetReply, ScriptedSaveReply, test_theme};

struct SyncTestHost {
    rt: DesignCanvasRuntime,
    ipc: Rc<RefCell<FakeDesignCanvasIpc>>,
    moved_events: Rc<RefCell<Vec<(String, String)>>>,
}

impl SyncTestHost {
    fn new(initial: DesignCanvas) -> Self {
        let ipc = FakeDesignCanvasIpc::new(initial).shared();
        let moved_events: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let rt = DesignCanvasRuntime::new(ipc.clone());
        Self { rt, ipc, moved_events }
    }

    fn mount(&mut self, workspace_id: &str, chat_id: &str) {
        let moved_c = self.moved_events.clone();
        self.rt.mount_with_on_moved(
            workspace_id,
            chat_id,
            Some(Box::new(move |ws: &str| {
                moved_c.borrow_mut().push((String::new(), ws.to_owned()));
            })),
        );
    }

    fn mount_with_moved_tag(&mut self, workspace_id: &str, chat_id: &str, tag: &str) {
        let tag = tag.to_owned();
        let moved_c = self.moved_events.clone();
        self.rt.mount_with_on_moved(
            workspace_id,
            chat_id,
            Some(Box::new(move |ws: &str| {
                moved_c.borrow_mut().push((tag.clone(), ws.to_owned()));
            })),
        );
    }

    fn set_moved_tag(&mut self, tag: &str) {
        let tag = tag.to_owned();
        let moved_c = self.moved_events.clone();
        self.rt.set_on_moved(Some(Box::new(move |ws: &str| {
            moved_c.borrow_mut().push((tag.clone(), ws.to_owned()));
        })));
    }

    fn clear_save_replies(&mut self) {
        self.ipc.borrow_mut().scripted_saves.clear();
    }

    fn reset_bridge(&mut self, fresh: DesignCanvas) {
        let mut ipc = self.ipc.borrow_mut();
        ipc.bridge_id = ipc.bridge_id.saturating_add(1);
        ipc.stored = fresh;
    }

    fn set_stored(&mut self, doc: DesignCanvas) {
        self.ipc.borrow_mut().stored = doc;
    }

    fn stored(&self) -> DesignCanvas {
        self.ipc.borrow().stored.clone()
    }

    fn save_calls(&self) -> Vec<RecordedSaveCall> {
        self.ipc.borrow().save_calls.clone()
    }

    fn get_calls(&self) -> Vec<(u64, String)> {
        self.ipc.borrow().get_calls.clone()
    }

    fn clear_refused_calls(&self) -> Vec<String> {
        self.ipc.borrow().clear_refused_calls.clone()
    }

    fn moved_events(&self) -> Vec<(String, String)> {
        self.moved_events.borrow().clone()
    }

    fn push_get_reply(&mut self, reply: ScriptedGetReply) {
        self.ipc.borrow_mut().push_get_reply(reply);
    }

    fn push_save_reply(&mut self, reply: ScriptedSaveReply) {
        self.ipc.borrow_mut().push_save_reply(reply);
    }

    fn resolve_held_get(&mut self, tag: u64, result: Result<DesignCanvas, String>) {
        let req_id = self.ipc.borrow_mut().held_gets.remove(&tag).expect("held get tag");
        self.rt.deliver_get_reply(req_id, result);
    }

    fn resolve_held_save(&mut self, tag: u64, reply: DesignCanvasSaveReply) {
        let req_id = self.ipc.borrow_mut().held_saves.remove(&tag).expect("held save tag");
        if let DesignCanvasSaveReply::Ok { revision, .. } = &reply {
            let should_store = *revision > self.ipc.borrow().stored.revision;
            if should_store {
                let saved_doc = self.ipc.borrow().save_calls.iter().find(|c| c.req_id == req_id).map(|c| c.doc.clone());
                if let Some(mut saved) = saved_doc {
                    saved.revision = *revision;
                    self.ipc.borrow_mut().stored = saved;
                }
            }
        }
        self.rt.deliver_save_reply(req_id, reply);
    }
}

impl Deref for SyncTestHost {
    type Target = DesignCanvasRuntime;
    fn deref(&self) -> &Self::Target {
        &self.rt
    }
}

impl DerefMut for SyncTestHost {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.rt
    }
}

fn mount_sync_host(host: SyncTestHost) -> Harness<SyncTestHost> {
    Harness::mount(
        host,
        |s, _| {
            let (pal, ty, _) = test_theme(false);
            design_canvas_sync_probe(&s.rt, &pal, &ty)
        },
        (640.0, 480.0),
        false,
    )
}

fn make_frame(id: &str, kind: DesignFrameKind, title: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "kind": kind.as_str(),
        "title": title,
        "x": x,
        "y": y,
        "w": w,
        "h": h,
        "pageId": "page-1",
        "createdBy": "person"
    }))
    .unwrap()
}

fn note(id: &str, x: f64) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::Note, id, x, 0.0, 200.0, 120.0);
    f.text = Some(id.to_owned());
    f
}

fn canvas(revision: u64, frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = revision;
    doc.frames = frames;
    doc
}

fn move_to(id: &'static str, x: f64) -> CanvasMutation {
    Rc::new(move |doc: &DesignCanvas| {
        let mut next = doc.clone();
        for f in &mut next.frames {
            if f.id == id {
                f.x = x;
            }
        }
        next
    })
}

fn add_note(id: &'static str) -> CanvasMutation {
    Rc::new(move |doc: &DesignCanvas| {
        let mut next = doc.clone();
        next.frames.push(note(id, 0.0));
        next
    })
}

fn without_frame(id: &'static str) -> CanvasMutation {
    Rc::new(move |doc: &DesignCanvas| {
        let mut next = doc.clone();
        next.frames.retain(|f| f.id != id);
        next
    })
}

fn x_of(doc: Option<&DesignCanvas>, id: &str) -> Option<f64> {
    doc?.frames.iter().find(|f| f.id == id).map(|f| f.x)
}

fn ids(doc: Option<&DesignCanvas>) -> Vec<String> {
    doc.map_or_else(Vec::new, |d| d.frames.iter().map(|f| f.id.clone()).collect())
}

fn sorted_ids(doc: Option<&DesignCanvas>) -> Vec<String> {
    let mut v = ids(doc);
    v.sort();
    v
}

fn mount_default() -> Harness<SyncTestHost> {
    let mut rt = SyncTestHost::new(canvas(4, vec![note("a", 0.0)]));
    rt.mount("workspace-1", "chat-1");
    mount_sync_host(rt)
}

fn mount_with(initial: DesignCanvas) -> Harness<SyncTestHost> {
    let mut rt = SyncTestHost::new(initial);
    rt.mount("workspace-1", "chat-1");
    mount_sync_host(rt)
}

fn aiden_saves(h: &mut Harness<SyncTestHost>, doc: DesignCanvas, turn: &str) {
    let rev = doc.revision;
    let turn = turn.to_owned();
    h.update(|rt, _| {
        rt.set_stored(doc);
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: rev,
            aiden_turn: Some(turn),
            step: None,
        });
    });
}

fn two_page_canvas(revision: u64) -> DesignCanvas {
    let mut doc = canvas(revision, vec![note("a", 0.0)]);
    doc.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "p2".into(), name: "Pricing".into(), named_for: None },
    ];
    doc
}

fn direction_frame(id: &str, route: &str, x: f64) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::App, route, x, 400.0, 640.0, 436.0);
    f.app_root = Some(".".into());
    f.route = Some(route.into());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn mount_after_adopt_step() -> Harness<SyncTestHost> {
    let mut h = mount_with(canvas(4, vec![note("a", 0.0), direction_frame("v2", "/pricing-v2", 700.0)]));
    h.update(|rt, _| {
        rt.set_stored(canvas(5, vec![note("a", 0.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 5,
            aiden_turn: None,
            step: Some("adopt:5".into()),
        });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    h
}

fn saving_state() -> DesignCanvasSyncState {
    let s = create_initial_design_canvas_sync_state();
    let s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![note("a", 0.0)]) })
        .state;
    let s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: add_note("b"), record_history: true })
        .state;
    let s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).state;
    assert!(s.save_phase.is_saving());
    s
}

fn start_save(state: DesignCanvasSyncState) -> DesignCanvasSyncState {
    let started = reduce_design_canvas_sync(state, DesignCanvasSyncEvent::DebounceFired);
    assert!(started.effects.iter().any(|e| matches!(e, DesignCanvasSyncEffect::StartSave { .. })));
    started.state
}

fn effect_types(effects: &[DesignCanvasSyncEffect]) -> Vec<&'static str> {
    effects.iter().map(DesignCanvasSyncEffect::kind_name).collect()
}

fn sent_doc(effects: &[DesignCanvasSyncEffect]) -> Option<&DesignCanvas> {
    effects.iter().find_map(|e| match e {
        DesignCanvasSyncEffect::StartSave { doc, .. } => Some(doc),
        _ => None,
    })
}

/// ts: the canvas loads, then two quick edits make one save from the loaded revision
#[test]
fn loads_and_debounces_two_quick_edits_into_one_save() {
    let mut h = mount_default();
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);

    h.update(|rt, _| rt.change(move_to("a", 50.0), true));
    h.update(|rt, _| rt.tick(400));
    h.update(|rt, _| rt.change(add_note("b"), true));
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(50.0));

    h.update(|rt, _| rt.tick(799));
    assert_eq!(h.state().save_calls().len(), 0);
    h.update(|rt, _| rt.tick(1));

    assert_eq!(h.state().save_calls().len(), 1);
    let calls = h.state().save_calls();
    let call = &calls[0];
    assert_eq!(call.chat_id, "chat-1");
    assert_eq!(call.base_revision, 4);
    assert_eq!(call.options.workspace_id, "workspace-1");
    assert_eq!(ids(Some(&call.doc)), vec!["a", "b"]);
    assert_eq!(x_of(Some(&call.doc), "a"), Some(50.0));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
}

/// ts: a conflicting save takes the other window's canvas and reapplies this edit on top
#[test]
fn conflicting_save_replays_edit_on_other_windows_canvas() {
    let mut h = mount_default();
    let theirs = canvas(5, vec![note("a", 0.0), note("c", 900.0)]);
    h.update(|rt, _| rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict { doc: theirs })));

    h.update(|rt, _| rt.change(move_to("a", 300.0), true));
    h.update(|rt, _| rt.tick(800));

    assert_eq!(h.state().save_calls().len(), 2);
    let calls = h.state().save_calls();
    let retried = &calls[1];
    assert_eq!(retried.base_revision, 5);
    assert_eq!(ids(Some(&retried.doc)), vec!["a", "c"]);
    assert_eq!(x_of(Some(&retried.doc), "a"), Some(300.0));
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "c"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(300.0));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
}

/// ts: an edit that conflicts twice is not retried forever
#[test]
fn double_conflict_stops_retrying_until_next_edit() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict {
            doc: canvas(5, vec![note("a", 0.0), note("c", 0.0)]),
        }));
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict {
            doc: canvas(6, vec![note("a", 0.0), note("c", 0.0), note("d", 0.0)]),
        }));
    });
    h.update(|rt, _| rt.change(move_to("a", 300.0), true));
    h.update(|rt, _| rt.tick(800));
    h.update(|rt, _| rt.tick(5000));
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(h.state().view().status, DesignCanvasStatus::Error);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "c", "d"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(300.0));

    h.update(|rt, _| rt.change(add_note("b"), true));
    h.update(|rt, _| rt.tick(800));
    assert_eq!(h.state().save_calls().len(), 3);
    assert_eq!(h.state().save_calls()[2].base_revision, 6);
    assert_eq!(ids(Some(&h.state().save_calls()[2].doc)), vec!["a", "c", "d", "b"]);
    assert_eq!(x_of(Some(&h.state().save_calls()[2].doc), "a"), Some(300.0));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
}

/// ts: an update from elsewhere reloads an idle canvas but waits while an edit is pending
#[test]
fn update_from_elsewhere_reloads_idle_canvas_but_waits_when_pending() {
    let mut h = mount_default();
    assert_eq!(h.state().get_calls().len(), 1);

    h.update(|rt, _| {
        rt.set_stored(canvas(5, vec![note("a", 0.0), note("remote", 0.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 5,
            aiden_turn: None,
            step: None,
        });
    });
    assert_eq!(h.state().get_calls().len(), 2);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "remote"]);

    h.update(|rt, _| {
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-2".into(),
            chat_id: "chat-1".into(),
            revision: 9,
            aiden_turn: None,
            step: None,
        });
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 5,
            aiden_turn: None,
            step: None,
        });
    });
    assert_eq!(h.state().get_calls().len(), 2);

    h.update(|rt, _| {
        rt.set_stored(canvas(6, vec![note("a", 0.0), note("remote", 0.0), note("from-b", 0.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-b".into(),
            revision: 6,
            aiden_turn: None,
            step: None,
        });
    });
    assert_eq!(h.state().get_calls().len(), 3);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "remote", "from-b"]);

    h.update(|rt, _| rt.change(move_to("a", 70.0), true));
    let later = canvas(7, vec![note("a", 0.0), note("remote", 0.0), note("from-b", 0.0), note("later", 0.0)]);
    h.update(|rt, _| {
        rt.set_stored(later.clone());
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 7,
            aiden_turn: None,
            step: None,
        });
    });
    assert_eq!(h.state().get_calls().len(), 3);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(70.0));

    h.update(|rt, _| rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict { doc: later })));
    h.update(|rt, _| rt.tick(800));
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "remote", "from-b", "later"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(70.0));
}

/// ts: leaving the canvas saves a pending edit at once
#[test]
fn leaving_canvas_saves_pending_edit_immediately() {
    let mut h = mount_default();
    h.update(|rt, _| rt.change(add_note("b"), true));
    assert_eq!(h.state().save_calls().len(), 0);
    h.update(|rt, _| rt.unmount());
    assert_eq!(h.state().save_calls().len(), 1);
    assert_eq!(ids(Some(&h.state().save_calls()[0].doc)), vec!["a", "b"]);
}

/// ts: an edit that cannot be saved as the canvas closes keeps trying, and is saved once the app can
#[test]
fn closed_canvas_retries_failed_save_and_succeeds() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "store busy".into(),
        }));
        rt.change(add_note("b"), true);
        rt.unmount();
    });
    assert_eq!(h.state().save_calls().len(), 1);
    assert_eq!(ids(Some(&h.state().stored())), vec!["a"]);

    h.update(|rt, _| rt.tick(DESIGN_CANVAS_CLOSED_RETRY_MS[0]));
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);

    h.update(|rt, _| rt.tick(60_000));
    assert_eq!(h.state().save_calls().len(), 2);
}

/// ts: a closed canvas stops retrying on its own after a few tries
#[test]
fn closed_canvas_stops_retrying_after_backoff_exhausted() {
    let mut h = mount_default();
    h.update(|rt, _| {
        for _ in 0..20 {
            rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
                message: "chat is gone".into(),
            }));
        }
        rt.change(add_note("b"), true);
        rt.unmount();
    });
    for delay in DESIGN_CANVAS_CLOSED_RETRY_MS {
        h.update(|rt, _| rt.tick(delay));
    }
    let tries = h.state().save_calls().len();
    assert_eq!(tries, DESIGN_CANVAS_CLOSED_RETRY_MS.len() + 1);
    h.update(|rt, _| rt.tick(120_000));
    assert_eq!(h.state().save_calls().len(), tries);

    h.update(|rt, _| {
        rt.clear_save_replies();
        rt.flush_all_pending_saves();
    });
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);
}

/// ts: unsaved canvas edits keep the app's close guard dirty until they are saved, even after the canvas closes
#[test]
fn unsaved_edits_keep_close_guard_dirty_even_after_close() {
    let mut h = mount_default();
    h.update(|rt, _| {
        for _ in 0..20 {
            rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
                message: "store busy".into(),
            }));
        }
        rt.change(add_note("b"), true);
    });
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.unmount());
    for delay in DESIGN_CANVAS_CLOSED_RETRY_MS {
        h.update(|rt, _| rt.tick(delay));
    }
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.flush_all_pending_saves());
    assert!(h.state().design_dirty());

    h.update(|rt, _| {
        rt.clear_save_replies();
        rt.flush_all_pending_saves();
    });
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);
    assert!(!h.state().design_dirty());
}

/// ts: quitting while a closed canvas still holds unsaved edits saves them
#[test]
fn quitting_flushes_closed_canvas_unsaved_edits() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "store busy".into(),
        }));
        rt.change(add_note("b"), true);
        rt.unmount();
    });
    assert_eq!(ids(Some(&h.state().stored())), vec!["a"]);
    h.update(|rt, _| rt.flush_all_pending_saves());
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);
}

/// ts: undo and redo step through recorded edits, and unrecorded edits fold into the last one
#[test]
fn undo_and_redo_step_and_fold_unrecorded_edits() {
    let mut h = mount_default();
    assert!(!h.state().view().can_undo);
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.change(move_to("a", 20.0), false);
        rt.change(move_to("a", 30.0), false);
        rt.change(add_note("b"), true);
    });
    assert!(h.state().view().can_undo);

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(30.0));

    h.update(|rt, _| rt.undo());
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));
    assert!(!h.state().view().can_undo);
    assert!(h.state().view().can_redo);

    h.update(|rt, _| rt.redo());
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(30.0));
    h.update(|rt, _| rt.tick(800));
    assert_eq!(h.state().save_calls().len(), 1);
    assert_eq!(x_of(Some(&h.state().save_calls()[0].doc), "a"), Some(30.0));
}

/// ts: 3b: a save says which app routes an undo took off, ignoring static file frames
#[test]
fn save_reports_undone_app_routes_and_ignores_static_file_frames() {
    let mut h = mount_default();
    let app = direction_frame("r", "/pricing", 0.0);
    let mut page = make_frame("p", DesignFrameKind::File, "q.html", 700.0, 400.0, 640.0, 436.0);
    page.path = Some("design/q.html".into());
    page.design_width = Some(1280);
    page.created_by = DesignAuthor::Aiden;

    h.update(|rt, _| {
        let app_c = app.clone();
        let page_c = page.clone();
        rt.change(
            Rc::new(move |doc: &DesignCanvas| {
                let mut next = doc.clone();
                next.frames.push(page_c.clone());
                next.frames.push(app_c.clone());
                next
            }),
            true,
        );
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[0].options.undone_routes, None);

    h.update(|rt, _| {
        rt.undo();
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[1].options.undone_routes, Some(vec![app_route_key(".", "/pricing")]));

    h.update(|rt, _| {
        rt.redo();
        rt.change(without_frame("r"), true);
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[2].options.undone_routes, None);
}

/// ts: an undo waiting to save does not take back a frame another window added
#[test]
fn pending_undo_preserves_other_windows_frame_on_conflict() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(add_note("b"), true);
        rt.undo();
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict {
            doc: canvas(5, vec![note("a", 0.0), note("c", 900.0)]),
        }));
        rt.tick(800);
    });
    assert_eq!(ids(Some(&h.state().save_calls()[1].doc)), vec!["a", "c"]);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "c"]);
}

/// ts: after taking in another window's canvas, undo still takes back this window's edit but not what that window added
#[test]
fn undo_after_taking_in_other_windows_canvas_only_undoes_own_edit() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict {
            doc: canvas(5, vec![note("a", 0.0), note("c", 900.0)]),
        }));
        rt.tick(800);
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "c"]);
    assert!(h.state().view().can_undo);

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "c"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));
    h.update(|rt, _| rt.tick(800));
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "c"]);
    assert_eq!(x_of(Some(&h.state().stored()), "a"), Some(0.0));
}

/// ts: all of one Aiden reply's canvas changes undo as one step, after which the person's own edits still undo
#[test]
fn aiden_reply_changes_undo_as_one_step() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
    });
    assert_eq!(h.state().stored().revision, 5);

    aiden_saves(&mut h, canvas(6, vec![note("a", 10.0), note("b", 400.0)]), "reply-1");
    aiden_saves(&mut h, canvas(7, vec![note("a", 10.0), note("b", 400.0), note("c", 800.0)]), "reply-1");
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(10.0));

    h.update(|rt, _| rt.undo());
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));

    h.update(|rt, _| {
        rt.redo();
        rt.redo();
        rt.tick(800);
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b", "c"]);
}

/// ts: undoing a turn that used a page keeps the picker on the stored claim
#[test]
fn undoing_turn_keeps_picker_on_stored_claim() {
    let mut h = mount_with(two_page_canvas(4));
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
    });
    let mut replied = h.state().stored().clone();
    replied.revision = 6;
    replied.chat_pages.insert("chat-1".into(), "p2".into());
    let mut b_on_p2 = note("b", 0.0);
    b_on_p2.page_id = "p2".into();
    replied.frames = vec![note("a", 10.0), b_on_p2];
    aiden_saves(&mut h, replied, "reply-1");
    assert_eq!(h.state().view().doc.as_ref().unwrap().chat_pages.get("chat-1").map(String::as_str), Some("p2"));

    h.update(|rt, _| {
        let mut claims = BTreeMap::new();
        claims.insert("chat-1".into(), "p2".into());
        rt.push_save_reply(ScriptedSaveReply::Dynamic(Box::new(move |_doc, base| DesignCanvasSaveReply::Ok {
            revision: base + 1,
            chat_pages: Some(claims),
            named_for: Some(BTreeMap::new()),
        })));
        rt.undo();
        rt.tick(800);
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(h.state().view().doc.as_ref().unwrap().chat_pages.get("chat-1").map(String::as_str), Some("p2"));

    h.update(|rt, _| {
        rt.undo();
    });
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));
    assert_eq!(h.state().view().doc.as_ref().unwrap().chat_pages.get("chat-1").map(String::as_str), Some("p2"));
    h.update(|rt, _| rt.tick(800));
    assert_eq!(h.state().stored().chat_pages.get("chat-1").map(String::as_str), Some("p2"));
}

/// ts: a save's stored claims do not undo a second undo made while that save was on its way
#[test]
fn stored_claims_do_not_clobber_second_undo_made_while_save_in_flight() {
    let mut init = canvas(4, vec![note("a", 0.0)]);
    init.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "p".into(), name: "P".into(), named_for: None },
        DesignPage { id: "pa".into(), name: "Pa".into(), named_for: None },
    ];
    init.chat_pages.insert("chat-1".into(), "pa".into());
    init.chat_pages.insert("chat-b".into(), "p".into());
    let mut h = mount_with(init);

    h.update(|rt, _| {
        rt.change(Rc::new(|doc| delete_page(doc, "p")), true);
        rt.tick(800);
    });
    let mut replied = h.state().stored().clone();
    replied.revision = 6;
    replied.chat_pages.insert("chat-1".into(), "page-1".into());
    replied.chat_pages.insert("chat-b".into(), "page-1".into());
    aiden_saves(&mut h, replied, "reply-1");

    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.undo();
        rt.tick(800);
        rt.undo();
    });
    assert_eq!(h.state().view().doc.as_ref().unwrap().chat_pages.get("chat-b").map(String::as_str), Some("p"));

    h.update(|rt, _| {
        let mut cp = BTreeMap::new();
        cp.insert("chat-1".into(), "page-1".into());
        cp.insert("chat-b".into(), "page-1".into());
        rt.resolve_held_save(
            1,
            DesignCanvasSaveReply::Ok { revision: 7, chat_pages: Some(cp), named_for: Some(BTreeMap::new()) },
        );
    });
    let doc = h.state().view().doc.unwrap();
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(doc.chat_pages.get("chat-b").map(String::as_str), Some("p"));
    assert!(doc.pages.iter().any(|p| p.id == "p"));
}

/// ts: a page renamed while a save was on its way keeps the person's name and does not follow its chat again
#[test]
fn page_renamed_while_save_in_flight_keeps_persons_name() {
    let mut init = canvas(4, vec![note("a", 0.0)]);
    init.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "P".into(), name: "Chat A".into(), named_for: Some("chat-a".into()) },
    ];
    init.chat_pages.insert("chat-a".into(), "page-1".into());
    let mut h = mount_with(init);

    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(move_to("a", 50.0), true);
        rt.tick(800);
        rt.change(Rc::new(|doc| rename_page(doc, "P", "Bar")), true);
    });
    h.update(|rt, _| {
        let mut cp = BTreeMap::new();
        cp.insert("chat-a".into(), "P".into());
        let mut nf = BTreeMap::new();
        nf.insert("P".into(), "chat-a".into());
        rt.resolve_held_save(1, DesignCanvasSaveReply::Ok { revision: 5, chat_pages: Some(cp), named_for: Some(nf) });
    });
    let doc = h.state().view().doc.unwrap();
    assert_eq!(doc.pages[1], DesignPage { id: "P".into(), name: "Bar".into(), named_for: None });
    assert_eq!(doc.chat_pages.get("chat-a").map(String::as_str), Some("P"));
}

/// ts: a reply's change the canvas fetched before hearing whose it was still undoes with the rest of that reply
#[test]
fn late_announced_reply_rebuilds_into_single_undo_step() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
        rt.set_stored(canvas(7, vec![note("a", 10.0), note("b", 400.0), note("c", 800.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 6,
            aiden_turn: Some("reply-1".into()),
            step: None,
        });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);

    h.update(|rt, _| {
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 7,
            aiden_turn: Some("reply-1".into()),
            step: None,
        });
    });

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(10.0));
    h.update(|rt, _| rt.undo());
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));
    assert!(!h.state().view().can_undo);

    h.update(|rt, _| {
        rt.redo();
        rt.redo();
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict {
            doc: canvas(8, vec![note("a", 10.0), note("b", 400.0), note("c", 800.0), note("d", 1200.0)]),
        }));
        rt.tick(800);
    });
    assert_eq!(sorted_ids(h.state().view().doc.as_ref()), vec!["a", "b", "c", "d"]);
    h.update(|rt, _| {
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 8,
            aiden_turn: Some("reply-2".into()),
            step: None,
        });
        rt.undo();
    });
    assert_eq!(sorted_ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);
}

/// ts: another chat's reply is never this chat's undo step, and this chat's redo survives it
#[test]
fn another_chats_reply_is_not_undo_step_and_preserves_redo() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(add_note("mine"), true);
        rt.tick(800);
        rt.undo();
        rt.tick(800);
    });
    assert!(h.state().view().can_redo);

    let base = h.state().stored().revision;
    h.update(|rt, _| {
        rt.set_stored(canvas(base + 2, vec![note("a", 0.0), note("b-1", 400.0), note("b-2", 800.0)]));
        for rev in [base + 1, base + 2] {
            rt.emit_updated(DesignCanvasUpdatedEvent {
                workspace_id: "workspace-1".into(),
                chat_id: "chat-b".into(),
                revision: rev,
                aiden_turn: Some("reply-b".into()),
                step: None,
            });
        }
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b-1", "b-2"]);
    assert!(!h.state().view().can_undo);

    h.update(|rt, _| rt.redo());
    assert_eq!(sorted_ids(h.state().view().doc.as_ref()), vec!["a", "b-1", "b-2", "mine"]);
    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b-1", "b-2"]);
}

/// ts: a save answered moved drops its edits and names the workspace the chat is in now
#[test]
fn save_answered_moved_drops_edits_and_reports_new_workspace() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Moved {
            workspace_id: "workspace-2".into(),
        }));
        rt.change(add_note("b"), true);
    });
    assert!(h.state().design_dirty());
    h.update(|rt, _| rt.tick(800));
    assert_eq!(h.state().moved_events(), vec![(String::new(), "workspace-2".into())]);
    h.update(|rt, _| rt.tick(10_000));
    assert_eq!(h.state().save_calls().len(), 1);
    assert_ne!(h.state().view().status, DesignCanvasStatus::Saving);
    assert!(!h.state().design_dirty());
}

/// ts: a moved answer reaching a canvas that has already closed does nothing
#[test]
fn moved_answer_reaching_closed_canvas_does_nothing() {
    let mut h = mount_default();
    let mut flush_id = 0;
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(add_note("b"), true);
        flush_id = rt.flush();
        rt.unmount();
    });
    h.update(|rt, _| {
        rt.resolve_held_save(1, DesignCanvasSaveReply::Moved { workspace_id: "workspace-2".into() });
    });
    assert_eq!(h.state().flush_result(flush_id), Some(false));
    assert!(h.state().moved_events().is_empty());
    assert_eq!(h.state().save_calls().len(), 1);
}

/// ts: undoing a reply leaves an edit the person made without a step of its own during it, such as a text frame growing
#[test]
fn undoing_reply_keeps_unrecorded_person_edit_made_during_reply() {
    let mut h = mount_default();
    aiden_saves(&mut h, canvas(5, vec![note("a", 0.0), note("b", 400.0)]), "reply-1");
    h.update(|rt, _| {
        rt.change(move_to("a", 30.0), false);
        rt.tick(800);
    });
    assert_eq!(h.state().stored().revision, 6);
    aiden_saves(&mut h, canvas(7, vec![note("a", 30.0), note("b", 400.0), note("c", 800.0)]), "reply-1");

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(30.0));
    assert!(!h.state().view().can_undo);

    h.update(|rt, _| rt.redo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(30.0));
}

/// ts: the person's edit between two of a reply's changes, or another reply, starts a new undo step
#[test]
fn persons_edit_or_new_reply_starts_new_undo_step() {
    let mut h = mount_default();
    aiden_saves(&mut h, canvas(5, vec![note("a", 0.0), note("b", 400.0)]), "reply-1");
    h.update(|rt, _| {
        rt.change(move_to("b", 500.0), true);
        rt.tick(800);
    });
    aiden_saves(&mut h, canvas(7, vec![note("a", 0.0), note("b", 500.0), note("c", 800.0)]), "reply-1");
    aiden_saves(
        &mut h,
        canvas(8, vec![note("a", 0.0), note("b", 500.0), note("c", 800.0), note("d", 1200.0)]),
        "reply-2",
    );

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);
    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b"]);
    h.update(|rt, _| rt.undo());
    assert_eq!(x_of(h.state().view().doc.as_ref(), "b"), Some(400.0));
    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert!(!h.state().view().can_undo);
}

/// ts: a change no reply announced is carried into the history instead of becoming undoable
#[test]
fn unattributed_change_mixed_with_reply_is_carried_into_history() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
        rt.set_stored(canvas(7, vec![note("a", 10.0), note("other", 400.0), note("aiden", 800.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 6,
            aiden_turn: None,
            step: None,
        });
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 7,
            aiden_turn: Some("reply-1".into()),
            step: None,
        });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "other", "aiden"]);

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "other", "aiden"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));
    assert!(!h.state().view().can_undo);
}

/// ts: a visual the person sent to the open canvas undoes as their own step, one send at a time
#[test]
fn send_to_canvas_steps_undo_one_at_a_time() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
    });
    for (rev, frames) in [
        (6u64, vec![note("a", 10.0), note("sent-1", 400.0)]),
        (7u64, vec![note("a", 10.0), note("sent-1", 400.0), note("sent-2", 800.0)]),
    ] {
        h.update(|rt, _| {
            rt.set_stored(canvas(rev, frames));
            rt.emit_updated(DesignCanvasUpdatedEvent {
                workspace_id: "workspace-1".into(),
                chat_id: "chat-1".into(),
                revision: rev,
                aiden_turn: None,
                step: Some(format!("send-to-canvas:{rev}")),
            });
        });
    }
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "sent-1", "sent-2"]);

    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "sent-1"]);
    h.update(|rt, _| rt.undo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(10.0));
    h.update(|rt, _| rt.tick(800));
    assert_eq!(ids(Some(&h.state().stored())), vec!["a"]);

    h.update(|rt, _| rt.redo());
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "sent-1"]);
}

/// ts: a save the app cannot deliver reports an error and waits for the next edit instead of retrying forever
#[test]
fn undeliverable_save_reports_error_and_waits_for_next_edit() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "chat is gone".into(),
        }));
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Error);
    h.update(|rt, _| rt.tick(10_000));
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.change(add_note("b"), true);
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(x_of(Some(&h.state().save_calls()[1].doc), "a"), Some(10.0));
    assert_eq!(ids(Some(&h.state().save_calls()[1].doc)), vec!["a", "b"]);
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
}

/// ts: an update from elsewhere that lands while a save is in flight is fetched once the save is done
#[test]
fn update_during_in_flight_save_fetches_once_save_finishes() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
        rt.set_stored(canvas(6, vec![note("a", 10.0), note("remote", 900.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 6,
            aiden_turn: None,
            step: None,
        });
        rt.resolve_held_save(1, DesignCanvasSaveReply::Ok { revision: 5, chat_pages: None, named_for: None });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "remote"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(10.0));
}

/// ts: an update announced while the initial read is still in flight is refetched as soon as the read lands
#[test]
fn update_announced_during_initial_read_triggers_immediate_refetch() {
    let mut rt = SyncTestHost::new(canvas(0, vec![]));
    rt.push_get_reply(ScriptedGetReply::Held(1));
    rt.mount("workspace-1", "chat-1");
    let mut h = mount_sync_host(rt);
    assert_eq!(h.state().view().status, DesignCanvasStatus::Loading);

    h.update(|rt, _| {
        rt.set_stored(canvas(1, vec![note("entry-page", 0.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 1,
            aiden_turn: None,
            step: None,
        });
        rt.resolve_held_get(1, Ok(canvas(0, vec![])));
    });
    assert_eq!(h.state().get_calls().len(), 2);
    assert_eq!(h.state().view().doc.as_ref().unwrap().revision, 1);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["entry-page"]);
}

/// ts: saving now says whether the stored canvas caught up, so readers of it can wait or stop
#[test]
fn flush_reports_whether_stored_canvas_caught_up() {
    let mut h = mount_default();
    let mut fid = 0;
    h.update(|rt, _| {
        rt.change(add_note("b"), true);
        fid = rt.flush();
    });
    assert_eq!(h.state().flush_result(fid), Some(true));
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);

    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Invalid {
            issues: vec!["too big".into()],
        }));
        rt.change(add_note("c"), true);
        fid = rt.flush();
    });
    assert_eq!(h.state().flush_result(fid), Some(false));
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b", "c"]);

    h.update(|rt, _| {
        rt.change(move_to("c", 30.0), true);
        fid = rt.flush();
    });
    assert_eq!(h.state().flush_result(fid), Some(true));
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b", "c"]);
}

/// ts: closing while a save is in flight flushes edits added during that save and clears the guard once landed
#[test]
fn closing_while_save_in_flight_flushes_follow_up_edits_and_clears_guard() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(move_to("a", 40.0), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| rt.change(add_note("b"), true));
    assert!(h.state().design_dirty());
    h.update(|rt, _| rt.unmount());
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.set_stored(canvas(5, vec![note("a", 40.0)]));
        rt.resolve_held_save(1, DesignCanvasSaveReply::Ok { revision: 5, chat_pages: None, named_for: None });
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(h.state().save_calls()[1].base_revision, 5);
    assert_eq!(ids(Some(&h.state().save_calls()[1].doc)), vec!["a", "b"]);
    assert_eq!(x_of(Some(&h.state().save_calls()[1].doc), "a"), Some(40.0));
    assert!(!h.state().design_dirty());
}

/// ts: retry backoff timer is cancelled once a teardown flush succeeds, so no late retry fires
#[test]
fn retry_backoff_timer_cancelled_when_teardown_flush_succeeds() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "store busy".into(),
        }));
        rt.change(add_note("b"), true);
        rt.unmount();
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.tick(DESIGN_CANVAS_CLOSED_RETRY_MS[0] / 2);
        rt.flush_all_pending_saves();
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);

    for delay in DESIGN_CANVAS_CLOSED_RETRY_MS {
        h.update(|rt, _| rt.tick(delay));
    }
    h.update(|rt, _| rt.tick(60_000));
    assert_eq!(h.state().save_calls().len(), 2);
}

/// ts: a failed save recovers via explicit flush without needing another edit
#[test]
fn failed_save_recovers_via_explicit_flush() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "temporary failure".into(),
        }));
        rt.change(move_to("a", 75.0), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Error);
    assert!(h.state().design_dirty());

    let mut fid = 0;
    h.update(|rt, _| fid = rt.flush());
    assert_eq!(h.state().flush_result(fid), Some(true));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
    assert!(!h.state().design_dirty());
    assert_eq!(x_of(Some(&h.state().stored()), "a"), Some(75.0));
}

/// ts: a person's own edit ends unsettled late-announcement tracking, and a non-reply announcement settles it cleanly
#[test]
fn persons_edit_ends_unsettled_late_announcement_tracking() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.set_stored(canvas(6, vec![note("a", 0.0), note("b", 400.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 5,
            aiden_turn: Some("reply-1".into()),
            step: None,
        });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b"]);

    h.update(|rt, _| {
        rt.change(move_to("a", 25.0), true);
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 6,
            aiden_turn: Some("reply-1".into()),
            step: None,
        });
        rt.undo();
    });
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(0.0));
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b"]);
    assert!(!h.state().view().can_undo);
}

/// ts: closing while still loading disposes immediately and ignores late load settlement
#[test]
fn closing_while_loading_disposes_and_ignores_late_load() {
    let mut rt = SyncTestHost::new(canvas(4, vec![note("a", 0.0)]));
    rt.push_get_reply(ScriptedGetReply::Held(1));
    rt.mount("workspace-1", "chat-1");
    let mut h = mount_sync_host(rt);
    assert_eq!(h.state().view().status, DesignCanvasStatus::Loading);

    h.update(|rt, _| {
        rt.unmount();
        rt.resolve_held_get(1, Err("aborted".into()));
    });
    assert_eq!(h.state().save_calls().len(), 0);
    assert!(!h.state().design_dirty());
}

/// ts: reducer: closed retry backoff schedule, cancellation on flush/dispose, and double-conflict recovery
#[test]
fn reducer_closed_retry_backoff_and_double_conflict_recovery() {
    let initial = canvas(4, vec![note("a", 0.0)]);
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: initial }).state;
    assert_eq!(select_design_canvas_view(&s).status, DesignCanvasStatus::Ready);
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: false, saving: false });

    let edit =
        reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: add_note("b"), record_history: true });
    s = edit.state;
    assert_eq!(
        edit.effects,
        vec![DesignCanvasSyncEffect::ScheduleTimer {
            timer: DesignCanvasTimer::Debounce { delay_ms: DESIGN_CANVAS_SAVE_DELAY_MS }
        }]
    );
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: true, saving: false });

    let closing = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Dispose);
    s = closing.state;
    assert_eq!(s.lifecycle, DesignCanvasLifecycle::Closing);
    assert_eq!(effect_types(&closing.effects), vec!["unsubscribe", "cancel_timer", "start_save"]);
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: false, saving: true });

    let noop = reduce_design_canvas_sync(s.clone(), DesignCanvasSyncEvent::Dispose);
    assert!(noop.effects.is_empty());

    let mut scheduled_delays = Vec::new();
    for _ in 0..DESIGN_CANVAS_CLOSED_RETRY_MS.len() {
        let failed = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveFailed);
        s = failed.state;
        assert_eq!(failed.effects.len(), 1);
        match failed.effects[0] {
            DesignCanvasSyncEffect::ScheduleTimer { timer: DesignCanvasTimer::ClosedRetry { delay_ms, .. } } => {
                scheduled_delays.push(delay_ms);
            }
            _ => panic!("expected closed_retry timer"),
        }
        let retry = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::ClosedRetryFired);
        s = retry.state;
        assert_eq!(effect_types(&retry.effects), vec!["start_save"]);
    }
    assert_eq!(scheduled_delays, DESIGN_CANVAS_CLOSED_RETRY_MS);

    let exhausted = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveFailed);
    s = exhausted.state;
    assert!(exhausted.effects.is_empty());
    assert_eq!(s.lifecycle, DesignCanvasLifecycle::Closing);
    assert_eq!(s.timer, None);
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: true, saving: false });

    let flush1 = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::FlushRequested);
    s = flush1.state;
    assert_eq!(effect_types(&flush1.effects), vec!["start_save"]);
    let c1 = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::SaveConflicted { doc: canvas(5, vec![note("a", 0.0), note("c", 0.0)]) },
    );
    s = c1.state;
    assert_eq!(effect_types(&c1.effects), vec!["start_save"]);
    let c2 = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::SaveConflicted { doc: canvas(6, vec![note("a", 0.0), note("c", 0.0), note("d", 0.0)]) },
    );
    s = c2.state;
    assert!(c2.effects.is_empty());
    assert!(!is_design_canvas_flush_complete(&s));

    let flush2 = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::FlushRequested);
    s = flush2.state;
    let saved = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveSucceeded { revision: 7, stored_claims: None });
    s = saved.state;
    assert_eq!(s.lifecycle, DesignCanvasLifecycle::Disposed);
    assert_eq!(saved.effects, vec![DesignCanvasSyncEffect::Finish]);
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: false, saving: false });
    assert!(is_design_canvas_flush_complete(&s));

    assert!(reduce_design_canvas_sync(s.clone(), DesignCanvasSyncEvent::ClosedRetryFired).effects.is_empty());
    assert!(reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).effects.is_empty());
}

/// ts: reducer: flush during closed retry backoff cancels the pending retry timer and finishes on save
#[test]
fn reducer_flush_during_closed_retry_cancels_timer_and_finishes() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![note("a", 0.0)]) })
        .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: add_note("b"), record_history: true })
        .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Dispose).state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveFailed).state;
    assert!(matches!(s.timer, Some(DesignCanvasTimer::ClosedRetry { .. })));

    let flush = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::FlushRequested);
    s = flush.state;
    assert_eq!(effect_types(&flush.effects), vec!["cancel_timer", "start_save"]);
    assert_eq!(s.timer, None);

    let done = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveSucceeded { revision: 5, stored_claims: None });
    assert_eq!(done.state.lifecycle, DesignCanvasLifecycle::Disposed);
    assert_eq!(done.effects, vec![DesignCanvasSyncEffect::Finish]);
}

/// ts: reducer: late revision announcement settles unsettled history and forgets old revision entries
#[test]
fn reducer_late_revision_announcement_settles_unsettled_history() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![note("a", 0.0)]) })
        .state;
    let ann5 = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 5, aiden_turn: Some("reply-1".into()), step: None },
    );
    s = ann5.state;
    assert_eq!(ann5.effects, vec![DesignCanvasSyncEffect::Refetch]);

    let fetch6 = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::RefetchSucceeded { doc: canvas(6, vec![note("a", 0.0), note("b", 400.0)]) },
    );
    s = fetch6.state;
    assert!(s.unsettled.is_some());
    assert!(!select_design_canvas_view(&s).can_undo);

    let ann6 = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 6, aiden_turn: Some("reply-1".into()), step: None },
    );
    s = ann6.state;
    assert!(ann6.effects.is_empty());
    assert!(s.unsettled.is_none());
    assert!(s.aiden_revisions.is_empty());
    assert!(select_design_canvas_view(&s).can_undo);
}

/// ts: an edit whose debounce elapses while a slow save is in flight saves immediately once that save settles
#[test]
fn aged_debounce_during_slow_save_saves_immediately_on_settlement() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(move_to("a", 40.0), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.change(add_note("b"), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.set_stored(canvas(5, vec![note("a", 40.0)]));
        rt.resolve_held_save(1, DesignCanvasSaveReply::Ok { revision: 5, chat_pages: None, named_for: None });
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(h.state().save_calls()[1].base_revision, 5);
    assert_eq!(ids(Some(&h.state().save_calls()[1].doc)), vec!["a", "b"]);
    assert_eq!(x_of(Some(&h.state().save_calls()[1].doc), "a"), Some(40.0));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
}

/// ts: a flush queued during a failing flush-origin or backoff-origin save makes an immediate follow-up attempt
#[test]
fn queued_flush_during_failing_flush_or_backoff_retries_immediately() {
    let mut h = mount_default();
    let mut f1 = 0;
    let mut f2 = 0;
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(move_to("a", 85.0), true);
        f1 = rt.flush();
        f2 = rt.flush();
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.resolve_held_save(1, DesignCanvasSaveReply::TransportError { message: "transient store busy".into() });
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(h.state().flush_result(f1), Some(true));
    assert_eq!(h.state().flush_result(f2), Some(true));
    assert_eq!(x_of(Some(&h.state().stored()), "a"), Some(85.0));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);

    // Backoff-origin save failure with queued teardown flush.
    let mut h2 = mount_with(h.state().stored().clone());
    h2.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "initial close failed".into(),
        }));
        rt.push_save_reply(ScriptedSaveReply::Held(2));
        rt.change(add_note("b"), true);
        rt.unmount();
    });
    assert_eq!(h2.state().save_calls().len(), 1);

    h2.update(|rt, _| rt.tick(DESIGN_CANVAS_CLOSED_RETRY_MS[0]));
    assert_eq!(h2.state().save_calls().len(), 2);

    h2.update(|rt, _| {
        rt.flush_all_pending_saves();
    });
    assert_eq!(h2.state().save_calls().len(), 2);

    h2.update(|rt, _| {
        rt.resolve_held_save(2, DesignCanvasSaveReply::TransportError { message: "backoff save failed".into() });
    });
    assert_eq!(h2.state().save_calls().len(), 3);
    assert_eq!(ids(Some(&h2.state().stored())), vec!["a", "b"]);
}

/// ts: save_refused with newer unsent edits and a queued flush immediately attempts the newer canvas
#[test]
fn save_refused_with_newer_edits_and_queued_flush_attempts_newer_canvas() {
    let mut h = mount_default();
    let mut fid = 0;
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(add_note("c"), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.change(move_to("c", 30.0), true);
        fid = rt.flush();
    });
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.resolve_held_save(1, DesignCanvasSaveReply::Invalid { issues: vec!["too big".into()] });
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(h.state().flush_result(fid), Some(true));
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "c"]);
    assert_eq!(x_of(Some(&h.state().stored()), "c"), Some(30.0));
}

/// ts: disposing during a failing flush-origin save retries immediately instead of deferring to close backoff
#[test]
fn disposing_during_failing_flush_retries_immediately() {
    let mut h = mount_default();
    let mut fid = 0u64;
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Held(1));
        rt.change(add_note("b"), true);
        fid = rt.flush();
    });
    assert_eq!(h.state().flush_result(fid), None);
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| rt.unmount());
    assert_eq!(h.state().save_calls().len(), 1);

    h.update(|rt, _| {
        rt.resolve_held_save(1, DesignCanvasSaveReply::TransportError { message: "transient flush error".into() });
    });
    assert_eq!(h.state().save_calls().len(), 2);
    assert_eq!(ids(Some(&h.state().stored())), vec!["a", "b"]);
    assert!(!h.state().design_dirty());
}

/// ts: reducer: a save answered moved seals the open canvas, so nothing more is saved, fetched or undone there
#[test]
fn reducer_save_moved_seals_open_canvas() {
    let s = saving_state();
    let s =
        reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Announcement { revision: 9, aiden_turn: None, step: None })
            .state;
    assert!(select_design_canvas_view(&s).can_undo);

    let moved = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-2".into() });
    let s = moved.state;
    assert_eq!(effect_types(&moved.effects), vec!["unsubscribe", "finish", "moved"]);
    assert_eq!(moved.effects.last(), Some(&DesignCanvasSyncEffect::Moved { workspace_id: "ws-2".into() }));
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: false, saving: false });
    let view = select_design_canvas_view(&s);
    assert_eq!(view.status, DesignCanvasStatus::Ready);
    assert!(!view.can_undo);
    assert!(!view.can_redo);
    assert!(!is_design_canvas_flush_complete(&s));

    let events = vec![
        DesignCanvasSyncEvent::Change { mutate: add_note("c"), record_history: true },
        DesignCanvasSyncEvent::Undo,
        DesignCanvasSyncEvent::Redo,
        DesignCanvasSyncEvent::Announcement { revision: 12, aiden_turn: Some("reply-9".into()), step: None },
        DesignCanvasSyncEvent::RefetchSucceeded { doc: canvas(12, vec![note("x", 0.0)]) },
        DesignCanvasSyncEvent::DebounceFired,
        DesignCanvasSyncEvent::ClosedRetryFired,
        DesignCanvasSyncEvent::FlushRequested,
        DesignCanvasSyncEvent::SaveSucceeded { revision: 13, stored_claims: None },
        DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-3".into() },
        DesignCanvasSyncEvent::Dispose,
    ];
    for event in events {
        let after = reduce_design_canvas_sync(s.clone(), event);
        assert_eq!(after.state.lifecycle, DesignCanvasLifecycle::Moved);
        assert!(after.effects.is_empty());
    }
}

/// ts: reducer: a moved answer drops newer edits, their debounce and any queued flush with the rest
#[test]
fn reducer_moved_drops_newer_edits_debounce_and_queued_flush() {
    for queued in ["none", "debounce_fired", "flush_requested"] {
        let mut s = saving_state();
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: add_note("c"), record_history: true })
            .state;
        if queued == "debounce_fired" {
            s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).state;
        } else if queued == "flush_requested" {
            s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::FlushRequested).state;
        }
        let timer_armed = s.timer.is_some();
        assert_eq!(timer_armed, queued == "none");

        let moved = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-2".into() });
        let expected = if timer_armed {
            vec!["cancel_timer", "unsubscribe", "finish", "moved"]
        } else {
            vec!["unsubscribe", "finish", "moved"]
        };
        assert_eq!(effect_types(&moved.effects), expected);
        assert!(moved.state.unsent.is_empty());
        assert_eq!(moved.state.timer, None);
        assert_eq!(select_design_canvas_guard(&moved.state), DesignCanvasGuardState { dirty: false, saving: false });
        assert!(!select_design_canvas_view(&moved.state).can_undo);
        assert!(
            reduce_design_canvas_sync(moved.state.clone(), DesignCanvasSyncEvent::DebounceFired).effects.is_empty()
        );
        assert!(reduce_design_canvas_sync(moved.state, DesignCanvasSyncEvent::FlushRequested).effects.is_empty());
    }
}

/// ts: reducer: a moved answer after a failed save clears the error but still leaves the flush incomplete
#[test]
fn reducer_moved_after_failed_save_clears_error_but_flush_incomplete() {
    let mut s = saving_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveFailed).state;
    assert_eq!(select_design_canvas_view(&s).status, DesignCanvasStatus::Error);
    let retry = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::FlushRequested);
    assert_eq!(effect_types(&retry.effects), vec!["start_save"]);
    let moved =
        reduce_design_canvas_sync(retry.state, DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-2".into() });
    assert_eq!(moved.effects.last(), Some(&DesignCanvasSyncEffect::Moved { workspace_id: "ws-2".into() }));
    assert_ne!(select_design_canvas_view(&moved.state).status, DesignCanvasStatus::Error);
    assert_eq!(select_design_canvas_guard(&moved.state), DesignCanvasGuardState { dirty: false, saving: false });
    assert!(!is_design_canvas_flush_complete(&moved.state));
}

/// ts: reducer: a moved answer reaching a closing canvas ends it without opening another workspace
#[test]
fn reducer_moved_reaching_closing_canvas_finishes_without_moved_effect() {
    // 1. close save
    let s1 = reduce_design_canvas_sync(saving_state(), DesignCanvasSyncEvent::Dispose).state;
    // 2. closed retry
    let s2 = {
        let mut s = reduce_design_canvas_sync(saving_state(), DesignCanvasSyncEvent::Dispose).state;
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveFailed).state;
        assert!(s.save_phase.is_saving());
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveFailed).state;
        assert!(matches!(s.timer, Some(DesignCanvasTimer::ClosedRetry { .. })));
        reduce_design_canvas_sync(s, DesignCanvasSyncEvent::ClosedRetryFired).state
    };
    // 3. conflict replay
    let s3 = {
        let mut s = reduce_design_canvas_sync(
            saving_state(),
            DesignCanvasSyncEvent::SaveConflicted { doc: canvas(5, vec![note("a", 0.0), note("z", 0.0)]) },
        )
        .state;
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Dispose).state;
        assert!(s.flush_queued_while_saving);
        s
    };

    for s in [s1, s2, s3] {
        assert_eq!(s.lifecycle, DesignCanvasLifecycle::Closing);
        let moved = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-2".into() });
        assert_eq!(effect_types(&moved.effects), vec!["finish"]);
        assert!(moved.state.unsent.is_empty());
        assert_eq!(select_design_canvas_guard(&moved.state), DesignCanvasGuardState { dirty: false, saving: false });
        assert!(!is_design_canvas_flush_complete(&moved.state));
        assert!(
            reduce_design_canvas_sync(moved.state.clone(), DesignCanvasSyncEvent::FlushRequested).effects.is_empty()
        );
        assert!(reduce_design_canvas_sync(moved.state, DesignCanvasSyncEvent::Dispose).effects.is_empty());
    }
}

/// ts: reducer: a moved answer with no save on its way is ignored
#[test]
fn reducer_moved_with_no_save_in_flight_is_ignored() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![note("a", 0.0)]) })
        .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: add_note("b"), record_history: true })
        .state;
    let stale = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-2".into() });
    assert_eq!(stale.state.lifecycle, DesignCanvasLifecycle::Open);
    assert!(stale.effects.is_empty());
}

/// ts: reducer: another chat's change between two of a reply's revisions keeps them out of one undo step
#[test]
fn reducer_other_chat_between_reply_revisions_prevents_single_undo_step() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![note("a", 0.0)]) })
        .state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 5, aiden_turn: Some("reply-1".into()), step: None },
    )
    .state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::RefetchSucceeded {
            doc: canvas(7, vec![note("a", 0.0), note("b", 400.0), note("other", 800.0), note("c", 1200.0)]),
        },
    )
    .state;
    assert!(s.unsettled.is_some());

    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Announcement { revision: 6, aiden_turn: None, step: None })
        .state;
    assert!(s.unsettled.is_none());
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 7, aiden_turn: Some("reply-1".into()), step: None },
    )
    .state;
    assert!(s.unsettled.is_none());
    assert!(!select_design_canvas_view(&s).can_undo);
    assert_eq!(ids(s.local.as_ref()), vec!["a", "b", "other", "c"]);
}

/// ts: saving now answered moved says the edits were not saved, while quitting still does not ask about them
#[test]
fn flush_answered_moved_returns_false_and_clears_guard() {
    let mut h = mount_default();
    let mut fid = 0;
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Moved {
            workspace_id: "workspace-2".into(),
        }));
        rt.change(add_note("b"), true);
        fid = rt.flush();
    });
    assert_eq!(h.state().flush_result(fid), Some(false));
    assert_eq!(h.state().moved_events(), vec![(String::new(), "workspace-2".into())]);
    assert!(!h.state().design_dirty());
    h.update(|rt, _| rt.tick(10_000));
    assert_eq!(h.state().save_calls().len(), 1);
}

/// ts: an undo or an update for the old workspace before the moved canvas unmounts saves and fetches nothing
#[test]
fn undo_or_update_after_moved_saves_and_fetches_nothing() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Moved {
            workspace_id: "workspace-2".into(),
        }));
        rt.change(add_note("b"), true);
        rt.tick(800);
    });
    assert_eq!(h.state().moved_events(), vec![(String::new(), "workspace-2".into())]);
    assert!(!h.state().view().can_undo);

    h.update(|rt, _| {
        rt.undo();
        rt.change(add_note("c"), true);
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-b".into(),
            revision: 9,
            aiden_turn: None,
            step: None,
        });
        rt.tick(800);
    });
    assert!(!h.state().design_dirty());
    h.update(|rt, _| rt.unmount());
    assert_eq!(h.state().save_calls().len(), 1);
    assert_eq!(h.state().get_calls().len(), 1);
}

/// ts: a new onMoved is heard without starting the canvas over
#[test]
fn new_on_moved_callback_is_heard_without_restarting_canvas() {
    let mut rt = SyncTestHost::new(canvas(4, vec![note("a", 0.0)]));
    rt.mount_with_moved_tag("workspace-1", "chat-1", "first");
    let mut h = mount_sync_host(rt);
    h.update(|rt, _| rt.set_moved_tag("second"));
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Moved {
            workspace_id: "workspace-2".into(),
        }));
        rt.change(add_note("b"), true);
        rt.tick(800);
    });
    assert_eq!(h.state().moved_events(), vec![("second".into(), "workspace-2".into())]);
    assert_eq!(h.state().get_calls().len(), 1);
}

/// ts: reducer: claims the store kept over a save show at once and stay in every undo and redo step
#[test]
fn reducer_stored_claims_show_at_once_and_stay_across_undo_redo() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: two_page_canvas(4) }).state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: move_to("a", 10.0), record_history: true },
    )
    .state;
    s = reduce_design_canvas_sync(
        start_save(s),
        DesignCanvasSyncEvent::SaveSucceeded { revision: 5, stored_claims: None },
    )
    .state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 6, aiden_turn: Some("reply-1".into()), step: None },
    )
    .state;
    let mut replied = two_page_canvas(6);
    replied.pages[1].named_for = Some("chat-1".into());
    replied.chat_pages.insert("chat-1".into(), "p2".into());
    let mut b_on_p2 = note("b", 0.0);
    b_on_p2.page_id = "p2".into();
    replied.frames = vec![note("a", 10.0), b_on_p2];
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::RefetchSucceeded { doc: replied }).state;

    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Undo).state;
    assert!(s.local.as_ref().unwrap().chat_pages.is_empty());

    let mut cp = BTreeMap::new();
    cp.insert("chat-1".into(), "p2".into());
    let mut nf = BTreeMap::new();
    nf.insert("p2".into(), "chat-1".into());
    let saved = reduce_design_canvas_sync(
        start_save(s),
        DesignCanvasSyncEvent::SaveSucceeded {
            revision: 7,
            stored_claims: Some(DesignCanvasStoredClaims { chat_pages: cp, named_for: nf }),
        },
    );
    s = saved.state;
    assert!(saved.effects.is_empty());
    for doc in [s.server.as_ref().unwrap(), s.local.as_ref().unwrap()] {
        assert_eq!(doc.revision, 7);
        assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("p2"));
        assert_eq!(doc.pages[1].named_for.as_deref(), Some("chat-1"));
        assert_eq!(ids(Some(doc)), vec!["a"]);
    }

    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Undo).state;
    assert_eq!(x_of(s.local.as_ref(), "a"), Some(0.0));
    assert_eq!(s.local.as_ref().unwrap().chat_pages.get("chat-1").map(String::as_str), Some("p2"));
    assert_eq!(s.local.as_ref().unwrap().pages[1].named_for.as_deref(), Some("chat-1"));

    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Redo).state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Redo).state;
    assert_eq!(ids(s.local.as_ref()), vec!["a", "b"]);
    assert_eq!(s.local.as_ref().unwrap().chat_pages.get("chat-1").map(String::as_str), Some("p2"));
    assert_eq!(s.local.as_ref().unwrap().pages[1].named_for.as_deref(), Some("chat-1"));
}

/// ts: reducer: kept claims reach edits made during the save only where the store changed them, and go out in the next save
#[test]
fn reducer_kept_claims_merge_selectively_into_in_flight_edits() {
    let mut loaded = two_page_canvas(4);
    loaded.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "p2".into(), name: "Chat A".into(), named_for: Some("chat-a".into()) },
    ];
    loaded.chat_pages.insert("chat-a".into(), "page-1".into());

    let cases: [(&str, CanvasMutation); 2] = [
        ("a rename", Rc::new(|doc: &DesignCanvas| rename_page(doc, "p2", "Custom"))),
        ("a delete", Rc::new(|doc: &DesignCanvas| delete_page(doc, "p2"))),
    ];
    for (name, edit) in cases {
        let mut s = create_initial_design_canvas_sync_state();
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: loaded.clone() }).state;
        s = reduce_design_canvas_sync(
            s,
            DesignCanvasSyncEvent::Change { mutate: move_to("a", 50.0), record_history: true },
        )
        .state;
        s = start_save(s);
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: edit, record_history: true }).state;
        s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).state;
        assert!(s.debounce_elapsed_while_saving);

        let mut cp = BTreeMap::new();
        cp.insert("chat-a".into(), "p2".into());
        let mut nf = BTreeMap::new();
        nf.insert("p2".into(), "chat-a".into());
        let saved = reduce_design_canvas_sync(
            s,
            DesignCanvasSyncEvent::SaveSucceeded {
                revision: 5,
                stored_claims: Some(DesignCanvasStoredClaims { chat_pages: cp, named_for: nf }),
            },
        );
        let next = sent_doc(&saved.effects).expect("newer edit saves at once");
        assert_eq!(x_of(Some(next), "a"), Some(50.0));
        if name == "a rename" {
            assert_eq!(next.pages[1], DesignPage { id: "p2".into(), name: "Custom".into(), named_for: None });
            assert_eq!(next.chat_pages.get("chat-a").map(String::as_str), Some("p2"));
        } else {
            let page_ids: Vec<&str> = next.pages.iter().map(|p| p.id.as_str()).collect();
            assert_eq!(page_ids, vec!["page-1"]);
            assert_eq!(next.chat_pages.get("chat-a").map(String::as_str), Some("page-1"));
        }
        assert_eq!(saved.state.local.as_ref(), Some(next));
    }
}

/// ts: reducer: claims kept over our own save do not hold a reply's late announcement open
#[test]
fn reducer_kept_claims_over_own_save_do_not_hold_unsettled_reply_open() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: two_page_canvas(4) }).state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 5, aiden_turn: Some("reply-1".into()), step: None },
    )
    .state;
    let mut rev6 = two_page_canvas(6);
    rev6.frames = vec![note("a", 0.0), note("b", 400.0)];
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::RefetchSucceeded { doc: rev6 }).state;
    assert!(s.unsettled.is_some());

    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: move_to("a", 30.0), record_history: false },
    )
    .state;
    let mut cp = BTreeMap::new();
    cp.insert("chat-1".into(), "p2".into());
    s = reduce_design_canvas_sync(
        start_save(s),
        DesignCanvasSyncEvent::SaveSucceeded {
            revision: 7,
            stored_claims: Some(DesignCanvasStoredClaims { chat_pages: cp, named_for: BTreeMap::new() }),
        },
    )
    .state;

    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Announcement { revision: 6, aiden_turn: Some("reply-1".into()), step: None },
    )
    .state;
    assert!(s.unsettled.is_none());
    assert!(s.aiden_revisions.is_empty());
    assert!(select_design_canvas_view(&s).can_undo);

    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Undo).state;
    assert_eq!(ids(s.local.as_ref()), vec!["a"]);
    assert_eq!(x_of(s.local.as_ref(), "a"), Some(30.0));
    assert_eq!(s.local.as_ref().unwrap().chat_pages.get("chat-1").map(String::as_str), Some("p2"));
}

/// ts: reducer: a closing canvas carries the claims a save kept into its last save, then finishes
#[test]
fn reducer_closing_canvas_carries_kept_claims_into_last_save() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: two_page_canvas(4) }).state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: move_to("a", 10.0), record_history: true },
    )
    .state;
    s = start_save(s);
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Change { mutate: add_note("b"), record_history: true })
        .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Dispose).state;
    assert_eq!(s.lifecycle, DesignCanvasLifecycle::Closing);

    let mut cp = BTreeMap::new();
    cp.insert("chat-1".into(), "p2".into());
    let first = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::SaveSucceeded {
            revision: 5,
            stored_claims: Some(DesignCanvasStoredClaims { chat_pages: cp, named_for: BTreeMap::new() }),
        },
    );
    let last = sent_doc(&first.effects).expect("newer edit saves at once");
    assert_eq!(ids(Some(last)), vec!["a", "b"]);
    assert_eq!(last.chat_pages.get("chat-1").map(String::as_str), Some("p2"));

    let done = reduce_design_canvas_sync(
        first.state,
        DesignCanvasSyncEvent::SaveSucceeded { revision: 6, stored_claims: None },
    );
    assert_eq!(done.state.lifecycle, DesignCanvasLifecycle::Disposed);
    assert_eq!(effect_types(&done.effects), vec!["finish"]);
    assert_eq!(select_design_canvas_guard(&done.state), DesignCanvasGuardState { dirty: false, saving: false });
}

/// ts: a save answer that names only the stored page marks still shows them, keeping the claims as sent
#[test]
fn save_answer_with_only_named_for_preserves_sent_claims() {
    let mut init = two_page_canvas(4);
    init.chat_pages.insert("chat-1".into(), "p2".into());
    let mut h = mount_with(init);

    h.update(|rt, _| {
        let mut nf = BTreeMap::new();
        nf.insert("p2".into(), "chat-1".into());
        rt.push_save_reply(ScriptedSaveReply::Dynamic(Box::new(move |_doc, base| DesignCanvasSaveReply::Ok {
            revision: base + 1,
            chat_pages: None,
            named_for: Some(nf),
        })));
        rt.change(move_to("a", 20.0), true);
        rt.tick(800);
    });
    let doc = h.state().view().doc.unwrap();
    assert_eq!(doc.pages[1].named_for.as_deref(), Some("chat-1"));
    assert_eq!(doc.chat_pages.get("chat-1").map(String::as_str), Some("p2"));
}

/// ts: an edge drag whose first change rounds to the same viewport is still one undo step
#[test]
fn edge_drag_whose_first_change_rounds_to_same_viewport_is_one_undo_step() {
    let mut app = make_frame("app", DesignFrameKind::App, "Pricing", 0.0, 0.0, 320.0, 236.0);
    app.app_root = Some(".".into());
    app.route = Some("/pricing".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.scale = Some(0.25);

    let mut modes = HashMap::new();
    modes.insert("app".into(), AppResizeMode::Right);
    let gesture = Rc::new(Cell::new(false));
    let mut s = reduce_design_canvas_sync(
        create_initial_design_canvas_sync_state(),
        DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(3, vec![note("before", 0.0), app]) },
    )
    .state;

    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: move_to("before", 500.0), record_history: true },
    )
    .state;

    let drag = |state: DesignCanvasSyncState, width: f64, resizing: bool| -> DesignCanvasSyncState {
        let edits = vec![NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((width, 236.0)),
            resizing: Some(resizing),
            set_attributes: true,
        }];
        let mut g = gesture.get();
        let modes_c = modes.clone();
        let edits_c = edits.clone();
        let mut plan =
            gesture_edit(&mut g, &edits, move |doc| apply_node_changes(doc, &edits_c, Some(&modes_c)).into_owned());
        let record = plan.record;
        let next_doc = state.local.as_ref().map(|d| (plan.mutate)(d));
        drop(plan);
        gesture.set(g);
        let mutate: CanvasMutation = Rc::new(move |doc: &DesignCanvas| next_doc.clone().unwrap_or_else(|| doc.clone()));
        reduce_design_canvas_sync(state, DesignCanvasSyncEvent::Change { mutate, record_history: record }).state
    };

    // 320.1 at scale 0.25 rounds back to 1280: a change that changes nothing.
    s = drag(s, 320.1, true);
    s = drag(s, 250.0, true);
    s = drag(s, 250.0, false);

    let width_now = |st: &DesignCanvasSyncState| {
        st.local.as_ref().unwrap().frames.iter().find(|f| f.id == "app").unwrap().viewport.unwrap().width
    };
    assert_eq!(width_now(&s), 1000);
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Undo).state;
    assert_eq!(width_now(&s), 1280);
    assert_eq!(x_of(s.local.as_ref(), "before"), Some(500.0));
    assert!(!gesture.get());
}

/// ts: 5c: undo of a step that took an app frame off, then redo, sends the route key in redoneRoutes once
#[test]
fn five_c_undo_then_redo_sends_redone_routes_once() {
    let v2 = app_route_key(".", "/pricing-v2");
    let mut h = mount_after_adopt_step();
    h.update(|rt, _| {
        rt.undo();
        rt.tick(800);
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "v2"]);
    assert_eq!(h.state().save_calls()[0].options.redone_routes, None);

    h.update(|rt, _| {
        rt.redo();
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[1].options.redone_routes, Some(vec![v2]));
    assert_eq!(h.state().save_calls()[1].options.undone_routes, None);

    h.update(|rt, _| {
        rt.change(move_to("a", 30.0), true);
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[2].options.redone_routes, None);
}

/// ts: 5c: removing that frame by hand after an undo sends no redoneRoutes
#[test]
fn five_c_manual_removal_after_undo_sends_no_redone_routes() {
    let mut h = mount_after_adopt_step();
    h.update(|rt, _| {
        rt.undo();
        rt.change(without_frame("v2"), true);
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[0].options.redone_routes, None);
    assert_eq!(h.state().save_calls()[0].options.undone_routes, None);
}

/// ts: 5c: a redone key that is shown again before the next save is forgotten
#[test]
fn five_c_redone_key_shown_again_before_save_is_forgotten() {
    let v2 = app_route_key(".", "/pricing-v2");
    let mut h = mount_after_adopt_step();
    h.update(|rt, _| {
        rt.undo();
        rt.tick(800);
        rt.redo();
        rt.undo();
        rt.tick(800);
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "v2"]);
    assert_eq!(h.state().save_calls()[1].options.redone_routes, None);

    let next_rev = h.state().stored().revision + 1;
    h.update(|rt, _| {
        rt.redo();
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Conflict {
            doc: canvas(next_rev, vec![note("a", 0.0), direction_frame("theirs", "/pricing-v2", 2000.0)]),
        }));
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[2].options.redone_routes, Some(vec![v2]));
    assert!(ids(h.state().view().doc.as_ref()).iter().any(|id| id == "theirs"));
    assert_eq!(h.state().save_calls()[3].options.redone_routes, None);
}

/// ts: 5c: a save that fails keeps redoneRoutes for the retry; one that lands forgets the keys it sent
#[test]
fn five_c_failed_save_keeps_redone_routes_for_retry() {
    let v2 = app_route_key(".", "/pricing-v2");
    let mut h = mount_after_adopt_step();
    h.update(|rt, _| {
        rt.undo();
        rt.tick(800);
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "offline".into(),
        }));
        rt.redo();
        rt.tick(800);
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Error);
    assert_eq!(h.state().save_calls()[1].options.redone_routes, Some(vec![v2.clone()]));

    h.update(|rt, _| {
        rt.change(move_to("a", 10.0), true);
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[2].options.redone_routes, Some(vec![v2]));

    h.update(|rt, _| {
        rt.change(move_to("a", 20.0), true);
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls()[3].options.redone_routes, None);
}

/// ts: 5c: a document change alone never adds to redoneRoutes, recorded or not
#[test]
fn five_c_document_change_never_adds_to_redone_routes() {
    let mut h = mount_with(canvas(
        4,
        vec![note("a", 0.0), direction_frame("v2", "/pricing-v2", 700.0), direction_frame("v3", "/pricing-v3", 1400.0)],
    ));
    h.update(|rt, _| {
        rt.change(without_frame("v2"), true);
        rt.change(without_frame("v3"), false);
        rt.tick(800);
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(h.state().save_calls()[0].options.redone_routes, None);
}

/// ts: 5c reducer: a conflict, a move and a refetch prune redonePages the way they prune undoneRoutes
#[test]
fn five_c_reducer_prunes_redone_pages_on_conflict_move_and_refetch() {
    let v2 = app_route_key(".", "/pricing-v2");
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::LoadSucceeded {
            doc: canvas(4, vec![note("a", 0.0), direction_frame("v2", "/pricing-v2", 700.0)]),
        },
    )
    .state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: without_frame("v2"), record_history: true },
    )
    .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Undo).state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Redo).state;
    assert_eq!(s.redone_pages.iter().cloned().collect::<Vec<_>>(), vec![v2.clone()]);

    let saving = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired);
    let started_redone = saving.effects.iter().find_map(|e| match e {
        DesignCanvasSyncEffect::StartSave { redone, .. } => Some(redone.clone()),
        _ => None,
    });
    assert_eq!(started_redone, Some(vec![v2.clone()]));

    let shown_again = reduce_design_canvas_sync(
        saving.state.clone(),
        DesignCanvasSyncEvent::SaveConflicted {
            doc: canvas(5, vec![note("a", 0.0), direction_frame("o", "/pricing-v2", 2000.0)]),
        },
    );
    assert!(shown_again.state.redone_pages.is_empty());

    let not_shown = reduce_design_canvas_sync(
        saving.state.clone(),
        DesignCanvasSyncEvent::SaveConflicted { doc: canvas(5, vec![note("a", 0.0), note("c", 900.0)]) },
    );
    assert_eq!(not_shown.state.redone_pages.iter().cloned().collect::<Vec<_>>(), vec![v2.clone()]);
    let retry_redone = not_shown.effects.iter().find_map(|e| match e {
        DesignCanvasSyncEffect::StartSave { redone, .. } => Some(redone.clone()),
        _ => None,
    });
    assert_eq!(retry_redone, Some(vec![v2.clone()]));

    let moved =
        reduce_design_canvas_sync(saving.state, DesignCanvasSyncEvent::SaveMoved { workspace_id: "ws-2".into() });
    assert!(moved.state.redone_pages.is_empty());

    let mut idle = create_initial_design_canvas_sync_state();
    idle.redone_pages.insert(v2.clone());
    let loaded = reduce_design_canvas_sync(
        idle.clone(),
        DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![direction_frame("v2", "/pricing-v2", 700.0)]) },
    )
    .state;
    assert!(loaded.redone_pages.is_empty());

    let kept =
        reduce_design_canvas_sync(idle, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(4, vec![note("a", 0.0)]) })
            .state;
    assert_eq!(kept.redone_pages.iter().cloned().collect::<Vec<_>>(), vec![v2.clone()]);

    let refetched = reduce_design_canvas_sync(
        kept.clone(),
        DesignCanvasSyncEvent::RefetchSucceeded {
            doc: canvas(6, vec![note("a", 0.0), direction_frame("back", "/pricing-v2", 700.0)]),
        },
    )
    .state;
    assert!(refetched.redone_pages.is_empty());

    let refetched_off = reduce_design_canvas_sync(
        kept,
        DesignCanvasSyncEvent::RefetchSucceeded { doc: canvas(6, vec![note("a", 0.0), note("z", 0.0)]) },
    )
    .state;
    assert_eq!(refetched_off.redone_pages.iter().cloned().collect::<Vec<_>>(), vec![v2]);

    let landed = reduce_design_canvas_sync(
        not_shown.state,
        DesignCanvasSyncEvent::SaveSucceeded { revision: 6, stored_claims: None },
    )
    .state;
    assert!(landed.redone_pages.is_empty());
}

/// ts: 5c: stepEntry is the entry person:adopt:5 pushed, and undoIfTop undoes it once
#[test]
fn five_c_step_entry_and_undo_if_top_undoes_once() {
    let mut h = mount_after_adopt_step();
    let entry = h.state().step_entry("adopt:5").expect("entry known");
    assert_eq!(h.state().view().history_top, Some(entry));
    assert_eq!(h.state().step_entry("adopt:4"), None);

    let mut answer = false;
    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(answer);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "v2"]);

    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(!answer);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "v2"]);
    assert!(h.state().view().can_redo);
    assert_eq!(h.state().step_entry("adopt:5"), None);
}

/// ts: 5c: after a local edit undoIfTop answers false and changes nothing
#[test]
fn five_c_undo_if_top_returns_false_after_local_edit() {
    let mut h = mount_after_adopt_step();
    let entry = h.state().step_entry("adopt:5").unwrap();
    h.update(|rt, _| rt.change(move_to("a", 40.0), true));
    assert_ne!(h.state().view().history_top, Some(entry));

    let mut answer = true;
    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(!answer);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(40.0));
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(h.state().step_entry("adopt:5"), Some(entry));
}

/// ts: 5c: an edit without a step of its own keeps the step's entry on top
#[test]
fn five_c_unrecorded_edit_keeps_step_entry_on_top() {
    let mut h = mount_after_adopt_step();
    h.update(|rt, _| rt.change(move_to("a", 40.0), false));
    let entry = h.state().step_entry("adopt:5").expect("entry still known");
    assert_eq!(h.state().view().history_top, Some(entry));

    let mut answer = false;
    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(answer);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "v2"]);
    assert_eq!(x_of(h.state().view().doc.as_ref(), "a"), Some(40.0));
}

/// ts: 5c: after a refetch that carried the history over, undoIfTop answers false and changes nothing
#[test]
fn five_c_undo_if_top_returns_false_after_carried_refetch() {
    let mut h = mount_after_adopt_step();
    let entry = h.state().step_entry("adopt:5").unwrap();
    h.update(|rt, _| {
        rt.set_stored(canvas(6, vec![note("a", 0.0), note("b-1", 400.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-b".into(),
            revision: 6,
            aiden_turn: Some("reply-b".into()),
            step: None,
        });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b-1"]);
    assert!(h.state().view().can_undo);
    assert_ne!(h.state().view().history_top, Some(entry));

    let mut answer = true;
    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(!answer);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "b-1"]);
    assert_eq!(h.state().step_entry("adopt:5"), None);
}

/// ts: 5c: in a new session undoIfTop answers false for the old session's entry
#[test]
fn five_c_undo_if_top_returns_false_in_new_session() {
    let mut h = mount_after_adopt_step();
    let entry = h.state().step_entry("adopt:5").unwrap();
    h.update(|rt, _| {
        rt.mount("workspace-1", "chat-2");
        rt.mount("workspace-1", "chat-1");
    });
    assert_eq!(h.state().step_entry("adopt:5"), None);
    let mut answer = true;
    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(!answer);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
}

/// ts: 5c: a person step fetched before its announcement gets its entry when the announcement arrives
#[test]
fn five_c_late_announced_person_step_gets_entry_on_rebuild() {
    let mut h = mount_with(canvas(
        4,
        vec![note("a", 0.0), direction_frame("v2", "/pricing-v2", 700.0), direction_frame("v3", "/pricing-v3", 1400.0)],
    ));
    h.update(|rt, _| {
        rt.set_stored(canvas(6, vec![note("a", 0.0)]));
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 5,
            aiden_turn: None,
            step: Some("adopt:6".into()),
        });
    });
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert_eq!(h.state().step_entry("adopt:6"), None);

    h.update(|rt, _| {
        rt.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: "workspace-1".into(),
            chat_id: "chat-1".into(),
            revision: 6,
            aiden_turn: None,
            step: Some("adopt:6".into()),
        });
    });
    let entry = h.state().step_entry("adopt:6").expect("rebuilt history names entry");
    assert_eq!(h.state().view().history_top, Some(entry));
    let mut answer = false;
    h.update(|rt, _| answer = rt.undo_if_top(entry));
    assert!(answer);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "v2", "v3"]);
}

/// ts: 6a (M7, n-B): undoing a component card placement sends undoneCards; redoing removal clears it so removal records
#[test]
fn six_a_undo_component_card_sends_undone_cards_and_manual_delete_clears_it() {
    let mut card = make_frame("c1", DesignFrameKind::Component, "Primary", 0.0, 0.0, 160.0, 126.0);
    card.app_root = Some(".".into());
    card.component_file = Some("src/Button.canvas.tsx".into());
    card.export_name = Some("Primary".into());
    card.viewport = Some(AppViewport { width: 320, height: 180 });
    card.scale = Some(0.5);

    let mut h = mount_with(canvas(1, vec![]));
    h.update(|rt, _| {
        let card_c = card.clone();
        rt.change(
            Rc::new(move |doc: &DesignCanvas| {
                let mut next = doc.clone();
                next.frames.push(card_c.clone());
                next
            }),
            true,
        );
        rt.tick(800);
    });
    let after_add = h.state().save_calls().len();
    h.update(|rt, _| {
        rt.undo();
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls().len(), after_add + 1);
    assert_eq!(
        h.state().save_calls().last().unwrap().options.undone_cards,
        Some(vec![component_card_key(".", "src/Button.canvas.tsx", "Primary")])
    );

    h.update(|rt, _| {
        rt.redo();
        rt.tick(800);
        rt.change(
            Rc::new(|doc: &DesignCanvas| {
                let mut next = doc.clone();
                next.frames.clear();
                next
            }),
            true,
        );
        rt.tick(800);
    });
    assert_eq!(h.state().save_calls().last().unwrap().options.undone_cards, None);
}

/// ts: reducer: save_refused keeps close guard dirty without retrying, blocks background refetch clobber, and clears on undo + save
#[test]
fn reducer_save_refused_blocks_clobber_and_recovers_on_undo_save() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(1, vec![note("a", 0.0)]) })
        .state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: add_note("too-big"), record_history: true },
    )
    .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).state;
    assert!(s.save_phase.is_saving());

    let refused = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveRefused);
    s = refused.state;
    assert!(refused.effects.is_empty());
    assert!(s.unsent.is_empty());
    assert!(s.failed);
    assert_eq!(select_design_canvas_view(&s).status, DesignCanvasStatus::Error);
    assert_eq!(select_design_canvas_view(&s).save_error, Some(DesignCanvasSaveError::Refused));
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: true, saving: false });
    assert!(!is_design_canvas_flush_complete(&s));

    let remote =
        reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Announcement { revision: 2, aiden_turn: None, step: None });
    s = remote.state;
    assert!(remote.effects.is_empty());
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::RefetchSucceeded { doc: canvas(2, vec![note("a", 0.0), note("other", 0.0)]) },
    )
    .state;
    assert_eq!(ids(s.local.as_ref()), vec!["a", "too-big"]);

    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Undo).state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveSucceeded { revision: 2, stored_claims: None }).state;
    assert!(!s.failed);
    assert_eq!(select_design_canvas_view(&s).status, DesignCanvasStatus::Ready);
    assert_eq!(select_design_canvas_view(&s).save_error, None);
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: false, saving: false });
}

/// ts: reducer: discard_local recovers from save_refused when canUndo is false and triggers refetch for announced revisions
#[test]
fn reducer_discard_local_recovers_and_refetches_announced() {
    let mut s = create_initial_design_canvas_sync_state();
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::LoadSucceeded { doc: canvas(1, vec![note("a", 0.0)]) })
        .state;
    s = reduce_design_canvas_sync(
        s,
        DesignCanvasSyncEvent::Change { mutate: add_note("unrecorded-too-big"), record_history: false },
    )
    .state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DebounceFired).state;
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::SaveRefused).state;
    assert!(!select_design_canvas_view(&s).can_undo);
    assert_eq!(select_design_canvas_view(&s).save_error, Some(DesignCanvasSaveError::Refused));
    s = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::Announcement { revision: 3, aiden_turn: None, step: None })
        .state;

    let discarded = reduce_design_canvas_sync(s, DesignCanvasSyncEvent::DiscardLocal);
    s = discarded.state;
    assert_eq!(discarded.effects, vec![DesignCanvasSyncEffect::Refetch]);
    assert_eq!(ids(s.local.as_ref()), vec!["a"]);
    assert!(!s.failed);
    assert_eq!(select_design_canvas_view(&s).status, DesignCanvasStatus::Ready);
    assert_eq!(select_design_canvas_view(&s).save_error, None);
    assert_eq!(select_design_canvas_guard(&s), DesignCanvasGuardState { dirty: false, saving: false });
}

/// ts: reducer: save_refused during closing and dispose after save_refused keep the close guard dirty
#[test]
fn reducer_save_refused_during_closing_and_dispose_keep_guard_dirty() {
    let initial = canvas(1, vec![note("a", 0.0)]);
    let mut s1 = create_initial_design_canvas_sync_state();
    s1 = reduce_design_canvas_sync(s1, DesignCanvasSyncEvent::LoadSucceeded { doc: initial.clone() }).state;
    s1 =
        reduce_design_canvas_sync(s1, DesignCanvasSyncEvent::Change { mutate: add_note("huge"), record_history: true })
            .state;
    s1 = reduce_design_canvas_sync(s1, DesignCanvasSyncEvent::Dispose).state;
    assert_eq!(s1.lifecycle, DesignCanvasLifecycle::Closing);
    assert!(s1.save_phase.is_saving());
    let refused_closing = reduce_design_canvas_sync(s1, DesignCanvasSyncEvent::SaveRefused);
    assert_eq!(refused_closing.state.lifecycle, DesignCanvasLifecycle::Closing);
    assert!(refused_closing.effects.is_empty());
    assert_eq!(
        select_design_canvas_guard(&refused_closing.state),
        DesignCanvasGuardState { dirty: true, saving: false }
    );

    let mut s2 = create_initial_design_canvas_sync_state();
    s2 = reduce_design_canvas_sync(s2, DesignCanvasSyncEvent::LoadSucceeded { doc: initial }).state;
    s2 =
        reduce_design_canvas_sync(s2, DesignCanvasSyncEvent::Change { mutate: add_note("huge"), record_history: true })
            .state;
    s2 = reduce_design_canvas_sync(s2, DesignCanvasSyncEvent::DebounceFired).state;
    s2 = reduce_design_canvas_sync(s2, DesignCanvasSyncEvent::SaveRefused).state;
    let disposed = reduce_design_canvas_sync(s2, DesignCanvasSyncEvent::Dispose);
    assert_eq!(disposed.state.lifecycle, DesignCanvasLifecycle::Closing);
    assert_eq!(disposed.effects, vec![DesignCanvasSyncEffect::Unsubscribe]);
    assert_eq!(select_design_canvas_guard(&disposed.state), DesignCanvasGuardState { dirty: true, saving: false });
}

/// ts: unmounting a refused canvas keeps the close guard dirty, remounting restores recovery state, and discarding clears the guard
#[test]
fn unmounting_refused_canvas_restores_on_remount_and_clears_on_discard() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Invalid {
            issues: vec!["too big".into()],
        }));
        rt.change(add_note("oversized"), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Error);
    assert_eq!(h.state().view().save_error, Some(DesignCanvasSaveError::Refused));
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.unmount());
    assert!(h.state().design_dirty());

    h.update(|rt, _| {
        rt.mount("workspace-1", "chat-1");
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Error);
    assert_eq!(h.state().view().save_error, Some(DesignCanvasSaveError::Refused));
    assert!(h.state().view().can_undo);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "oversized"]);
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.discard());
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
    assert_eq!(h.state().view().save_error, None);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert!(!h.state().design_dirty());
    assert!(h.state().clear_refused_calls().iter().any(|w| w == "workspace-1"));
    h.update(|rt, _| rt.unmount());
}

/// ts: refused canvas is workspace-scoped across chats, and explicit workspace discard clears data and close guard
#[test]
fn refused_canvas_is_workspace_scoped_across_chats_and_explicit_discard_clears_all() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Invalid {
            issues: vec!["too large".into()],
        }));
        rt.change(add_note("oversized"), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().view().save_error, Some(DesignCanvasSaveError::Refused));
    assert!(h.state().has_refused_design_canvas("workspace-1"));
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.unmount());
    assert!(h.state().has_refused_design_canvas("workspace-1"));
    assert!(h.state().design_dirty());

    h.update(|rt, _| {
        rt.mount("workspace-1", "chat-2");
    });
    assert_eq!(h.state().view().save_error, Some(DesignCanvasSaveError::Refused));
    assert!(h.state().view().can_undo);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a", "oversized"]);
    assert!(h.state().has_refused_design_canvas("workspace-1"));
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.unmount());
    assert!(h.state().has_refused_design_canvas("workspace-1"));
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.discard_refused_design_canvas("workspace-1"));
    assert!(!h.state().has_refused_design_canvas("workspace-1"));
    assert!(!h.state().design_dirty());

    h.update(|rt, _| {
        rt.mount("workspace-1", "chat-3");
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
    assert_eq!(h.state().view().save_error, None);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["a"]);
    assert!(!h.state().design_dirty());

    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Invalid {
            issues: vec!["too large".into()],
        }));
        rt.change(add_note("oversized-2"), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
    });
    assert_eq!(h.state().view().save_error, Some(DesignCanvasSaveError::Refused));
    assert!(h.state().has_refused_design_canvas("workspace-1"));
    assert!(h.state().design_dirty());

    h.update(|rt, _| rt.discard_refused_design_canvas("workspace-1"));
    assert!(!h.state().has_refused_design_canvas("workspace-1"));
    assert!(!h.state().design_dirty());
    h.update(|rt, _| rt.unmount());
    assert!(!h.state().has_refused_design_canvas("workspace-1"));
    assert!(!h.state().design_dirty());
}

/// ts: replacing window.aidenAPI.ipc releases stale closed refused sessions instead of leaking across bridge resets
#[test]
fn replacing_ipc_bridge_releases_stale_closed_refused_sessions() {
    let mut h = mount_default();
    h.update(|rt, _| {
        rt.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Invalid {
            issues: vec!["too large".into()],
        }));
        rt.change(add_note("oversized"), true);
        rt.tick(DESIGN_CANVAS_SAVE_DELAY_MS);
        rt.unmount();
    });
    assert!(h.state().has_refused_design_canvas("workspace-1"));
    assert!(h.state().design_dirty());

    h.update(|rt, _| {
        rt.reset_bridge(canvas(1, vec![note("fresh", 0.0)]));
        rt.mount("workspace-1", "chat-1");
    });
    assert_eq!(h.state().view().status, DesignCanvasStatus::Ready);
    assert_eq!(h.state().view().save_error, None);
    assert_eq!(ids(h.state().view().doc.as_ref()), vec!["fresh"]);
    assert!(!h.state().has_refused_design_canvas("workspace-1"));
    assert!(!h.state().design_dirty());
    h.update(|rt, _| rt.unmount());
}
