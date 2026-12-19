//! port-of: main/handlers/design-canvas.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_tools::handlers::{CaptureImage, DesignCanvasChat, DesignCanvasEvent};
use aiden_design_canvas::canvas_tools::runtime_support::DESIGN_CANVAS_LAYOUT_MARKER;
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, DesignPaper, DesignPrintMode,
    empty_design_canvas,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::design_canvas_handlers_harness::{
    FakeWindow, FixtureBuilder, TempDirGuard, VALID_DESIGN_MD, canvas_with_frames, make_app_frame, make_artifact_frame,
    make_chat, make_file_frame, valid_save_doc, write_rel,
};

fn tweaked_html() -> String {
    r##"<html><head><script type="application/aiden-tweaks">[
  { "id": "radius", "type": "number", "min": 0, "max": 24, "unit": "px", "default": 8, "var": "--radius" },
  { "id": "title", "type": "text", "default": "Hi", "attr": "data-title" },
  { "id": "cta", "type": "text", "default": "Go", "attr": "data-cta" }
]</script></head><body><h1 data-aiden-text="title">Hi</h1><a data-aiden-text="cta"><i>Go</i></a><b>Go</b></body></html>"##
        .to_owned()
}

/// ts: with the flag off no designCanvas channel is registered
#[tokio::test]
async fn with_the_flag_off_no_design_canvas_channel_is_registered() {
    let mut b = FixtureBuilder::default();
    b.enabled = false;
    let fix = b.build();
    assert!(fix.ipc.channels().is_empty());
}

/// ts: a successful save broadcasts the new revision and get reads it back
#[tokio::test]
async fn a_successful_save_broadcasts_the_new_revision_and_get_reads_it_back() {
    let fix = FixtureBuilder::default().build();
    let doc = valid_save_doc(vec![json!({
        "id": "n-1",
        "kind": "note",
        "title": "Note",
        "text": "hello",
        "pageId": "page-1",
        "x": 0, "y": 0, "w": 240, "h": 160,
        "createdBy": "person"
    })]);
    let saved = fix
        .invoke("designCanvas:save", vec![json!("chat-1"), doc, json!(0), json!({ "workspaceId": "ws-1" })])
        .await
        .expect("save ok");
    assert_eq!(saved["ok"], true);
    assert_eq!(saved["revision"], 1);
    {
        let bcs = fix.broadcasts.lock().unwrap();
        assert_eq!(bcs.len(), 1);
        assert_eq!(bcs[0].revision, 1);
        assert_eq!(bcs[0].chat_id, "chat-1");
    }

    let got = fix.invoke("designCanvas:get", vec![json!("chat-1")]).await.expect("get ok");
    assert_eq!(got["revision"], 1);
    assert_eq!(got["frames"].as_array().unwrap().len(), 1);
    assert_eq!(got["frames"][0]["id"], "n-1");
}

/// ts: a save broadcasts the chat's workspace id
#[tokio::test]
async fn a_save_broadcasts_the_chats_workspace_id() {
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-alpha"), true), make_chat("chat-2", None, true)];
    let fix = b.build();

    let r1 = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-alpha" })],
        )
        .await
        .expect("save ws-alpha");
    assert_eq!(r1["ok"], true);

    let r2 = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-2"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "default" })],
        )
        .await
        .expect("save default");
    assert_eq!(r2["ok"], true);

    let bcs = fix.broadcasts.lock().unwrap();
    assert_eq!(bcs[0].workspace_id, "ws-alpha");
    assert_eq!(bcs[1].workspace_id, "default");
}

/// ts: a save that names another workspace than the chat's is answered moved, and writes nothing
#[tokio::test]
async fn a_save_that_names_another_workspace_than_the_chats_is_answered_moved_and_writes_nothing() {
    let fix = FixtureBuilder::default().build();
    let res = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-other" })],
        )
        .await
        .expect("moved");
    assert_eq!(res, json!({ "ok": false, "reason": "moved", "workspaceId": "ws-1" }));
    assert!(fix.broadcasts.lock().unwrap().is_empty());
    let doc = fix.store.get("chat-1", Some("ws-1")).await.expect("get").doc;
    assert_eq!(doc.revision, 0);
}

/// ts: designCanvas:view stores a parsed view and refuses a malformed one
#[tokio::test]
async fn design_canvas_view_stores_a_parsed_view_and_refuses_a_malformed_one() {
    let fix = FixtureBuilder::default().build();
    let ok = fix
        .invoke(
            "designCanvas:view",
            vec![
                json!("chat-1"),
                json!({
                    "workspaceId": "ws-1",
                    "focusId": 2,
                    "visible": true,
                    "view": { "pageId": "page-1", "viewport": { "x": 10, "y": 20, "zoom": 1.25 } }
                }),
            ],
        )
        .await;
    assert!(ok.is_ok());
    let kept = fix.invoke("designCanvas:view:get", vec![json!("chat-1")]).await.expect("view get");
    assert_eq!(kept["pageId"], "page-1");
    assert_eq!(kept["focusId"], 2);
    assert_eq!(kept["viewport"]["x"], 10.0);

    for bad in [
        json!("not-an-object"),
        json!({ "workspaceId": "../bad", "focusId": 0, "view": { "pageId": "p", "viewport": { "x": 0, "y": 0, "zoom": 1 } } }),
        json!({ "workspaceId": "ws-1", "focusId": -1, "view": { "pageId": "p", "viewport": { "x": 0, "y": 0, "zoom": 1 } } }),
        json!({ "workspaceId": "ws-1", "focusId": 0, "view": { "pageId": "", "viewport": { "x": 0, "y": 0, "zoom": 1 } } }),
    ] {
        let err = fix.invoke("designCanvas:view", vec![json!("chat-1"), bad]).await.unwrap_err();
        assert!(err.contains("Invalid canvas view"), "unexpected err: {err}");
    }
}

/// ts: designCanvas:view accepts visible true and false, treats a missing visible as false, and refuses a non-boolean
#[tokio::test]
async fn design_canvas_view_accepts_visible_true_and_false_treats_missing_as_false_and_refuses_non_boolean() {
    let fix = FixtureBuilder::default().build();
    let view = json!({ "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } });

    fix.invoke(
        "designCanvas:view",
        vec![json!("chat-1"), json!({ "workspaceId": "ws-1", "focusId": 0, "view": view, "visible": true })],
    )
    .await
    .expect("visible true");
    assert_eq!(fix.views.visible("ws-1"), 1);

    fix.invoke(
        "designCanvas:view",
        vec![json!("chat-1"), json!({ "workspaceId": "ws-1", "focusId": 0, "view": view, "visible": false })],
    )
    .await
    .expect("visible false");
    assert_eq!(fix.views.visible("ws-1"), 0);

    fix.invoke(
        "designCanvas:view",
        vec![json!("chat-1"), json!({ "workspaceId": "ws-1", "focusId": 0, "view": view })],
    )
    .await
    .expect("visible missing");
    assert_eq!(fix.views.visible("ws-1"), 0);

    let err = fix
        .invoke(
            "designCanvas:view",
            vec![json!("chat-1"), json!({ "workspaceId": "ws-1", "focusId": 0, "view": view, "visible": "yes" })],
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid canvas view"));
}

/// ts: a shown canvas in a minimized window isn't present, and restoring the window makes it present again
#[tokio::test]
async fn a_shown_canvas_in_a_minimized_window_isnt_present_and_restoring_makes_it_present_again() {
    let shown_flag = Arc::new(AtomicBool::new(false));
    let changed_cb: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = Arc::new(Mutex::new(None));
    let sf = Arc::clone(&shown_flag);
    let cb_slot = Arc::clone(&changed_cb);

    let mut b = FixtureBuilder::default();
    b.sender_window_shown = Some(Arc::new(move |_ev, changed| {
        *cb_slot.lock().unwrap() = Some(changed);
        let sf2 = Arc::clone(&sf);
        Arc::new(move || sf2.load(Ordering::SeqCst))
    }));
    let fix = b.build();

    let presence: Arc<Mutex<Vec<(String, usize)>>> = Arc::new(Mutex::new(Vec::new()));
    let p_log = Arc::clone(&presence);
    let _unsub = fix.views.on_presence(Arc::new(move |ws, count| {
        p_log.lock().unwrap().push((ws.to_owned(), count));
    }));

    fix.invoke(
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-1",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
            }),
        ],
    )
    .await
    .expect("report while minimized");
    assert_eq!(fix.views.visible("ws-1"), 0);

    shown_flag.store(true, Ordering::SeqCst);
    let trigger = changed_cb.lock().unwrap().clone().expect("changed cb registered");
    trigger();
    assert_eq!(fix.views.visible("ws-1"), 1);
    assert_eq!(presence.lock().unwrap().last(), Some(&("ws-1".to_owned(), 1)));
}

/// ts: a canvas's last report and its unmount, sent back to back, leave it counted as closed
#[tokio::test]
async fn a_canvass_last_report_and_its_unmount_sent_back_to_back_leave_it_counted_as_closed() {
    let fix = FixtureBuilder::default().build();
    let f1 = fix.invoke(
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-1",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
            }),
        ],
    );
    let f2 = fix.invoke("designCanvas:view", vec![json!("chat-1"), json!({ "mounted": false })]);
    let (r1, r2) = tokio::join!(f1, f2);
    assert!(r1.is_ok() && r2.is_ok());
    assert_eq!(fix.views.mounted("ws-1"), 0);
    assert_eq!(fix.views.visible("ws-1"), 0);
}

/// ts: designCanvas:view:get answers null for a chat with no kept view
#[tokio::test]
async fn design_canvas_view_get_answers_null_for_a_chat_with_no_kept_view() {
    let fix = FixtureBuilder::default().build();
    let got = fix.invoke("designCanvas:view:get", vec![json!("chat-1")]).await.expect("view get");
    assert!(got.is_null());
}

/// ts: a view report naming the chat's old workspace is dropped
#[tokio::test]
async fn a_view_report_naming_the_chats_old_workspace_is_dropped() {
    let fix = FixtureBuilder::default().build();
    fix.invoke(
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-old",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
            }),
        ],
    )
    .await
    .expect("dropped silently");
    assert_eq!(fix.views.mounted("ws-old"), 0);
    assert_eq!(fix.views.mounted("ws-1"), 0);
}

/// ts: designCanvas:view refuses a Bot chat, but an unmount needs only a well-formed chat id
#[tokio::test]
async fn design_canvas_view_refuses_a_bot_chat_but_an_unmount_needs_only_a_well_formed_chat_id() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b-1".to_owned());
    b.chats.push(bot);
    let fix = b.build();

    let err = fix
        .invoke(
            "designCanvas:view",
            vec![
                json!("bot-1"),
                json!({
                    "workspaceId": "ws-1",
                    "focusId": 0,
                    "visible": true,
                    "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
                }),
            ],
        )
        .await
        .unwrap_err();
    assert!(err.contains("not available"));

    // Unmount works even for a deleted/unknown chat id as long as it's well-formed
    fix.invoke("designCanvas:view", vec![json!("deleted-chat-99"), json!({ "mounted": false })])
        .await
        .expect("unmount ok");
}

/// ts: when the window that reports views reloads, crashes or goes away, every canvas counts as closed
#[tokio::test]
async fn when_the_window_that_reports_views_reloads_crashes_or_goes_away_every_canvas_counts_as_closed() {
    let fix = FixtureBuilder::default().build();
    fix.invoke_from(
        "win-A",
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-1",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
            }),
        ],
    )
    .await
    .expect("view report");
    assert_eq!(fix.views.mounted("ws-1"), 1);
    fix.resets.reset("win-A");
    assert_eq!(fix.views.mounted("ws-1"), 0);
    assert_eq!(fix.views.visible("ws-1"), 0);
}

/// ts: 3b: an app route a save takes off is remembered, unless the save says the person's undo took it off
#[tokio::test]
async fn app_route_a_save_takes_off_is_remembered_unless_undone_routes_says_undo() {
    let fix = FixtureBuilder::default().build();
    let f = make_app_frame("a-1", ".", "/pricing");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![f])).await;

    // Remove without undoneRoutes => recorded in removedAppRoutes
    let r1 = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(1), json!({ "workspaceId": "ws-1" })],
        )
        .await
        .expect("save remove");
    assert_eq!(r1["ok"], true);
    let doc1 = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert_eq!(doc1.removed_app_routes, Some(vec![".\0/pricing".to_owned()]));

    // Seed another route, remove WITH undoneRoutes => NOT recorded
    let f2 = make_app_frame("a-2", ".", "/about");
    let seeded = fix.seed_canvas("ws-1", canvas_with_frames(vec![f2])).await;
    let r2 = fix
        .invoke(
            "designCanvas:save",
            vec![
                json!("chat-1"),
                valid_save_doc(vec![]),
                json!(seeded.revision),
                json!({ "workspaceId": "ws-1", "undoneRoutes": [".\0/about"] }),
            ],
        )
        .await
        .expect("save undo remove");
    assert_eq!(r2["ok"], true);
    let doc2 = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert!(!doc2.removed_app_routes.unwrap_or_default().iter().any(|r| r == ".\0/about"));
}

/// ts: a conflicting or invalid save broadcasts nothing
#[tokio::test]
async fn a_conflicting_or_invalid_save_broadcasts_nothing() {
    let fix = FixtureBuilder::default().build();
    fix.seed_canvas("ws-1", empty_design_canvas()).await; // rev 1
    let conflict = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-1" })],
        )
        .await
        .expect("conflict");
    assert_eq!(conflict["ok"], false);
    assert_eq!(conflict["reason"], "conflict");

    let invalid = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-1"), json!({ "version": 999 }), json!(1), json!({ "workspaceId": "ws-1" })],
        )
        .await
        .expect("invalid");
    assert_eq!(invalid["ok"], false);
    assert_eq!(invalid["reason"], "invalid");
    assert!(fix.broadcasts.lock().unwrap().is_empty());
}

/// ts: malformed parameters are rejected before the store is used
#[tokio::test]
async fn malformed_parameters_are_rejected_before_the_store_is_used() {
    let fix = FixtureBuilder::default().build();
    assert!(fix.invoke("designCanvas:get", vec![json!("../bad")]).await.is_err());
    assert!(
        fix.invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(-1), json!({ "workspaceId": "ws-1" })]
        )
        .await
        .is_err()
    );
    assert!(
        fix.invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(1.5), json!({ "workspaceId": "ws-1" })]
        )
        .await
        .is_err()
    );
    assert!(
        fix.invoke("designCanvas:save", vec![json!("chat-1"), valid_save_doc(vec![]), json!(0), json!({})])
            .await
            .is_err()
    );
    assert!(
        fix.invoke(
            "designCanvas:save",
            vec![
                json!("chat-1"),
                valid_save_doc(vec![]),
                json!(0),
                json!({ "workspaceId": "ws-1", "undoneRoutes": ["bad"] })
            ]
        )
        .await
        .is_err()
    );
}

/// ts: a chat that does not exist has no canvas to read or write
#[tokio::test]
async fn a_chat_that_does_not_exist_has_no_canvas_to_read_or_write() {
    let fix = FixtureBuilder::default().build();
    assert!(fix.invoke("designCanvas:get", vec![json!("no-such-chat")]).await.is_err());
    assert!(
        fix.invoke(
            "designCanvas:save",
            vec![json!("no-such-chat"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-1" })]
        )
        .await
        .is_err()
    );
}

/// ts: a Bot or feature-owned chat has no canvas to read or write
#[tokio::test]
async fn a_bot_or_feature_owned_chat_has_no_canvas_to_read_or_write() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-chat", Some("ws-1"), true);
    bot.bot_id = Some("bot-1".to_owned());
    let mut routine = make_chat("routine-chat", Some("ws-1"), true);
    routine.owner = Some("routine".to_owned());
    b.chats.extend([bot, routine]);
    let fix = b.build();

    for cid in ["bot-chat", "routine-chat"] {
        assert!(fix.invoke("designCanvas:get", vec![json!(cid)]).await.is_err());
        assert!(
            fix.invoke(
                "designCanvas:save",
                vec![json!(cid), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-1" })]
            )
            .await
            .is_err()
        );
    }
}

/// ts: a regular chat's last edit still saves after design mode turns off
#[tokio::test]
async fn a_regular_chats_last_edit_still_saves_after_design_mode_turns_off() {
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-1"), false)];
    let fix = b.build();
    let res = fix
        .invoke(
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-1" })],
        )
        .await
        .expect("save ok with design mode off");
    assert_eq!(res["ok"], true);
    assert_eq!(res["revision"], 1);
}

/// ts: every handler refuses once the flag turns off
#[tokio::test]
async fn every_handler_refuses_once_the_flag_turns_off() {
    let fix = FixtureBuilder::default().build();
    fix.enabled.store(false, Ordering::SeqCst);
    for (ch, args) in [
        ("designCanvas:get", vec![json!("chat-1")]),
        (
            "designCanvas:save",
            vec![json!("chat-1"), valid_save_doc(vec![]), json!(0), json!({ "workspaceId": "ws-1" })],
        ),
        ("designCanvas:view", vec![json!("chat-1"), json!({ "mounted": false })]),
        ("designCanvas:grant", vec![json!("chat-1")]),
        ("designCanvas:watch", vec![json!("chat-1"), json!([])]),
        ("designCanvas:pickFile", vec![json!("chat-1"), json!("file")]),
        ("designCanvas:capture", vec![json!({ "x": 0, "y": 0, "width": 10, "height": 10 })]),
        ("designCanvas:export", vec![json!("chat-1"), json!("f-1"), json!("png")]),
        ("designCanvas:source", vec![json!("chat-1"), json!("f-1")]),
    ] {
        let err = fix.invoke(ch, args).await.unwrap_err();
        assert!(err.contains("not available"), "{ch} gave: {err}");
    }
}

/// ts: a design-mode chat in a folder workspace gets one stable grant for that folder
#[tokio::test]
async fn a_design_mode_chat_in_a_folder_workspace_gets_one_stable_grant_for_that_folder() {
    let fix = FixtureBuilder::default().build();
    let g1 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("g1");
    let g2 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("g2");
    assert_eq!(g1["grant"], g2["grant"]);
    let tok = g1["grant"].as_str().expect("token str");
    assert_eq!(tok.len(), 52);
    assert!(fix.grants.holds("chat-1", &fix.workspace_dir.to_string_lossy()));
}

/// ts: designCanvas:grant returns v2BackupDir once when pre-v3 canvases were backed up
#[tokio::test]
async fn design_canvas_grant_returns_v2_backup_dir_once_when_pre_v3_canvases_were_backed_up() {
    let mut b = FixtureBuilder::default();
    b.pre_populate_store = Some(Box::new(|store_dir| {
        fs::write(store_dir.join("legacy-chat.json"), "{}").expect("seed legacy");
    }));
    let fix = b.build();

    let g1 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("g1");
    assert!(g1["grant"].is_string());
    assert!(g1["v2BackupDir"].as_str().is_some_and(|s| s.contains("v2-backup")));

    let g2 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("g2");
    assert_eq!(g2["grant"], g1["grant"]);
    assert!(g2.get("v2BackupDir").is_none());
}

/// ts: designCanvas:grant preserves v2BackupDir notice if design mode turns off before delivery
#[tokio::test]
async fn design_canvas_grant_preserves_v2_backup_dir_notice_if_design_mode_turns_off_before_delivery() {
    let calls = Arc::new(AtomicUsize::new(0));
    let chats_holder: Arc<Mutex<Option<Arc<Mutex<std::collections::HashMap<String, DesignCanvasChat>>>>>> =
        Arc::new(Mutex::new(None));
    let disable_on_second = Arc::new(AtomicBool::new(true));
    let calls_c = Arc::clone(&calls);
    let ch_c = Arc::clone(&chats_holder);
    let dis_c = Arc::clone(&disable_on_second);

    let mut b = FixtureBuilder::default();
    b.pre_populate_store = Some(Box::new(|store_dir| {
        fs::write(store_dir.join("legacy-chat.json"), "{}").expect("seed legacy");
    }));
    // Turn design mode off on the 2nd get_chat call (right after grant is issued, before delivery).
    b.on_get_chat = Some(Arc::new(move |cid| {
        let n = calls_c.fetch_add(1, Ordering::SeqCst) + 1;
        if dis_c.load(Ordering::SeqCst)
            && n == 2
            && let Some(chats) = ch_c.lock().unwrap().as_ref()
            && let Some(c) = chats.lock().unwrap().get_mut(cid)
        {
            c.design_mode = false;
        }
    }));
    let fix = b.build();
    *chats_holder.lock().unwrap() = Some(Arc::clone(&fix.chats));

    let r1 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("r1");
    assert_eq!(r1, json!({ "error": "unavailable" }));
    assert!(!fix.grants.holds("chat-1", &fix.workspace_dir.to_string_lossy()));

    // Clear hook & re-enable design mode => notice was preserved and delivers now!
    disable_on_second.store(false, Ordering::SeqCst);
    fix.chats.lock().unwrap().get_mut("chat-1").unwrap().design_mode = true;
    let r2 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("r2");
    assert!(r2["v2BackupDir"].is_string());
}

/// ts: designCanvas:grant restores v2BackupDir notice and revokes grant if chat becomes invalid while marker write is in flight
#[tokio::test]
async fn design_canvas_grant_restores_v2_backup_dir_notice_and_revokes_grant_if_chat_becomes_invalid_in_flight() {
    let marker_writes = Arc::new(AtomicUsize::new(0));
    let chats_holder: Arc<Mutex<Option<Arc<Mutex<std::collections::HashMap<String, DesignCanvasChat>>>>>> =
        Arc::new(Mutex::new(None));
    let mw = Arc::clone(&marker_writes);
    let ch = Arc::clone(&chats_holder);

    let mut b = FixtureBuilder::default();
    b.pre_populate_store = Some(Box::new(|store_dir| {
        fs::write(store_dir.join("legacy-chat.json"), "{}").expect("seed legacy");
    }));
    b.marker_hook = Some(Arc::new(move |path, val| {
        let mw = Arc::clone(&mw);
        let ch = Arc::clone(&ch);
        Box::pin(async move {
            let n = mw.fetch_add(1, Ordering::SeqCst) + 1;
            fs::write(&path, aiden_json::to_string(&val)).map_err(|e| e.to_string())?;
            // Canonical backup_old_layout writes the initial marker directly; write_marker_json
            // call #1 is consume_v2_backup_notice clearing noticePending: false.
            if n == 1
                && let Some(chats) = ch.lock().unwrap().as_ref()
                && let Some(c) = chats.lock().unwrap().get_mut("chat-1")
            {
                c.design_mode = false;
            }
            Ok(())
        })
    }));
    let fix = b.build();
    *chats_holder.lock().unwrap() = Some(Arc::clone(&fix.chats));

    let r1 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("r1");
    assert_eq!(r1, json!({ "error": "unavailable" }));
    assert!(!fix.grants.holds("chat-1", &fix.workspace_dir.to_string_lossy()));

    // Marker should have been restored to noticePending: true!
    let marker_raw = fs::read_to_string(fix.store_dir.join(DESIGN_CANVAS_LAYOUT_MARKER)).expect("read marker");
    let marker_val: Value = serde_json::from_str(&marker_raw).expect("parse marker");
    assert_eq!(marker_val["noticePending"], true);
}

/// ts: a chat that cannot frame workspace files gets no grant
#[tokio::test]
async fn a_chat_that_cannot_frame_workspace_files_gets_no_grant() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    let mut routine = make_chat("routine-1", Some("ws-1"), true);
    routine.owner = Some("r".to_owned());
    b.chats =
        vec![make_chat("off-1", Some("ws-1"), false), make_chat("nofolder-1", Some("ws-none"), true), bot, routine];
    let fix = b.build();
    fix.roots.lock().unwrap().insert("ws-none".to_owned(), None);

    for cid in ["off-1", "nofolder-1", "bot-1", "routine-1", "missing-1"] {
        let res = fix.invoke("designCanvas:grant", vec![json!(cid)]).await.expect("grant");
        assert_eq!(res, json!({ "error": "unavailable" }), "cid={cid}");
    }
}

/// ts: turning design mode off before the grant lands leaves no live grant
#[tokio::test]
async fn turning_design_mode_off_before_the_grant_lands_leaves_no_live_grant() {
    let calls = Arc::new(AtomicUsize::new(0));
    let chats_holder: Arc<Mutex<Option<Arc<Mutex<std::collections::HashMap<String, DesignCanvasChat>>>>>> =
        Arc::new(Mutex::new(None));
    let calls_c = Arc::clone(&calls);
    let ch_c = Arc::clone(&chats_holder);
    let mut b = FixtureBuilder::default();
    b.on_get_chat = Some(Arc::new(move |cid| {
        if calls_c.fetch_add(1, Ordering::SeqCst) == 1
            && let Some(chats) = ch_c.lock().unwrap().as_ref()
            && let Some(c) = chats.lock().unwrap().get_mut(cid)
        {
            c.design_mode = false;
        }
    }));
    let fix = b.build();
    *chats_holder.lock().unwrap() = Some(Arc::clone(&fix.chats));
    let res = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("grant");
    assert_eq!(res, json!({ "error": "unavailable" }));
    assert!(!fix.grants.holds("chat-1", &fix.workspace_dir.to_string_lossy()));
}

/// ts: the grant handler refuses with the flag off and rejects malformed chat ids
#[tokio::test]
async fn the_grant_handler_refuses_with_the_flag_off_and_rejects_malformed_chat_ids() {
    let fix = FixtureBuilder::default().build();
    assert!(fix.invoke("designCanvas:grant", vec![json!("../bad")]).await.is_err());
    fix.enabled.store(false, Ordering::SeqCst);
    assert!(fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.is_err());
}

/// ts: a workspace removed or re-pointed while the grant is issued leaves no live grant
#[tokio::test]
async fn a_workspace_removed_or_re_pointed_while_the_grant_is_issued_leaves_no_live_grant() {
    let other_dir = TempDirGuard::new("other-ws");
    let ws_calls = Arc::new(AtomicUsize::new(0));
    let other_path = other_dir.path.clone();
    let mode = Arc::new(AtomicUsize::new(0)); // 0 = repoint on 2nd call, 1 = remove on 2nd call
    let ws_calls_c = Arc::clone(&ws_calls);
    let mode_c = Arc::clone(&mode);

    let mut b = FixtureBuilder::default();
    b.on_workspace_root = Some(Arc::new(move |_| {
        let n = ws_calls_c.fetch_add(1, Ordering::SeqCst);
        let m = mode_c.load(Ordering::SeqCst);
        let other = other_path.clone();
        Box::pin(async move { if n % 2 == 1 { if m == 0 { Some(Some(other)) } else { Some(None) } } else { None } })
    }));
    let fix = b.build();
    let res = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("repointed");
    assert_eq!(res, json!({ "error": "unavailable" }));
    assert!(!fix.grants.holds("chat-1", &fix.workspace_dir.to_string_lossy()));

    // Removed completely
    mode.store(1, Ordering::SeqCst);
    let res2 = fix.invoke("designCanvas:grant", vec![json!("chat-1")]).await.expect("removed");
    assert_eq!(res2, json!({ "error": "unavailable" }));
}

/// ts: a capture comes from the asking window, clamped to its content
#[tokio::test]
async fn a_capture_comes_from_the_asking_window_clamped_to_its_content() {
    let win = FakeWindow::new(800, 600);
    let mut b = FixtureBuilder::default();
    b.window = Some(Arc::clone(&win) as Arc<dyn aiden_design_canvas::canvas_tools::handlers::CaptureWindow>);
    let fix = b.build();

    let res = fix
        .invoke("designCanvas:capture", vec![json!({ "x": -20, "y": 50, "width": 900, "height": 700 })])
        .await
        .expect("capture");
    assert!(res["dataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));
    let rects = win.captured_rects.lock().unwrap();
    assert_eq!(rects.len(), 1);
    assert_eq!((rects[0].x, rects[0].y, rects[0].width, rects[0].height), (0, 50, 800, 550));
}

/// ts: a zoomed-in page captures the frame it shows, not the area its page coordinates name
#[tokio::test]
async fn a_zoomed_in_page_captures_the_frame_it_shows_not_the_area_its_page_coordinates_name() {
    let win = Arc::new(FakeWindow {
        content_w: 1200,
        content_h: 800,
        zoom: 1.5,
        image_override: None,
        fail_capture: false,
        captured_rects: Arc::new(Mutex::new(Vec::new())),
    });
    let mut b = FixtureBuilder::default();
    b.window = Some(Arc::clone(&win) as Arc<dyn aiden_design_canvas::canvas_tools::handlers::CaptureWindow>);
    let fix = b.build();

    fix.invoke("designCanvas:capture", vec![json!({ "x": 100, "y": 40, "width": 200, "height": 100 })])
        .await
        .expect("capture zoomed");
    let rects = win.captured_rects.lock().unwrap();
    assert_eq!((rects[0].x, rects[0].y, rects[0].width, rects[0].height), (150, 60, 300, 150));
}

/// ts: a capture is a PNG no larger than 1024 px on its longest side
#[tokio::test]
async fn a_capture_is_a_png_no_larger_than_1024_px_on_its_longest_side() {
    let win = Arc::new(FakeWindow {
        content_w: 3000,
        content_h: 2000,
        zoom: 1.0,
        image_override: Some(CaptureImage {
            width: 2048,
            height: 1024,
            empty: false,
            data_url: "data:image/png;base64,big".to_owned(),
        }),
        fail_capture: false,
        captured_rects: Arc::new(Mutex::new(Vec::new())),
    });
    let mut b = FixtureBuilder::default();
    b.window = Some(win);
    let fix = b.build();

    let res = fix
        .invoke("designCanvas:capture", vec![json!({ "x": 0, "y": 0, "width": 2048, "height": 1024 })])
        .await
        .expect("capture");
    assert_eq!(res["dataUrl"], "data:image/png;base64,resized-1024x512");
}

/// ts: an empty, off-window or malformed rectangle captures nothing
#[tokio::test]
async fn an_empty_off_window_or_malformed_rectangle_captures_nothing() {
    let win = FakeWindow::new(800, 600);
    let mut b = FixtureBuilder::default();
    b.window = Some(Arc::clone(&win) as Arc<dyn aiden_design_canvas::canvas_tools::handlers::CaptureWindow>);
    let fix = b.build();

    for rect in [
        json!({ "x": 0, "y": 0, "width": 0, "height": 100 }),
        json!({ "x": 900, "y": 0, "width": 100, "height": 100 }),
        json!("bad"),
        json!({ "x": "0", "y": 0, "width": 10, "height": 10 }),
    ] {
        let res = fix.invoke("designCanvas:capture", vec![rect]).await.expect("unavailable");
        assert_eq!(res, json!({ "error": "unavailable" }));
    }
    assert!(win.captured_rects.lock().unwrap().is_empty());
}

/// ts: a capture with no window behind the sender, or with the flag off, is refused
#[tokio::test]
async fn a_capture_with_no_window_behind_the_sender_or_with_the_flag_off_is_refused() {
    let mut b = FixtureBuilder::default();
    b.window = None;
    let fix = b.build();
    let res = fix
        .invoke("designCanvas:capture", vec![json!({ "x": 0, "y": 0, "width": 100, "height": 100 })])
        .await
        .expect("no window");
    assert_eq!(res, json!({ "error": "unavailable" }));

    fix.enabled.store(false, Ordering::SeqCst);
    assert!(
        fix.invoke("designCanvas:capture", vec![json!({ "x": 0, "y": 0, "width": 100, "height": 100 })]).await.is_err()
    );
}

/// ts: watching replaces the chat's watched set under its own workspace folder
#[tokio::test]
async fn watching_replaces_the_chats_watched_set_under_its_own_workspace_folder() {
    let fix = FixtureBuilder::default().build();
    fix.invoke("designCanvas:watch", vec![json!("chat-1"), json!(["a.html", "b.html"])]).await.expect("watch");
    let sets = fix.watcher.sets.lock().unwrap();
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].0, "chat-1");
    assert_eq!(sets[0].1, fix.workspace_dir);
    assert_eq!(sets[0].2, vec!["a.html".to_owned(), "b.html".to_owned()]);
}

/// ts: a chat that cannot frame workspace files stops being watched
#[tokio::test]
async fn a_chat_that_cannot_frame_workspace_files_stops_being_watched() {
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-1"), false)];
    let fix = b.build();
    fix.invoke("designCanvas:watch", vec![json!("chat-1"), json!(["a.html"])]).await.expect("clear");
    assert_eq!(*fix.watcher.clears.lock().unwrap(), vec!["chat-1".to_owned()]);
    assert!(fix.watcher.sets.lock().unwrap().is_empty());
}

/// ts: watching rejects malformed arguments and refuses with the flag off
#[tokio::test]
async fn watching_rejects_malformed_arguments_and_refuses_with_the_flag_off() {
    let fix = FixtureBuilder::default().build();
    assert!(fix.invoke("designCanvas:watch", vec![json!("chat-1"), json!("not-array")]).await.is_err());
    assert!(fix.invoke("designCanvas:watch", vec![json!("chat-1"), json!([123])]).await.is_err());
    fix.enabled.store(false, Ordering::SeqCst);
    assert!(fix.invoke("designCanvas:watch", vec![json!("chat-1"), json!([])]).await.is_err());
}

/// ts: picking a file opens the dialog in the workspace and returns its relative path
#[tokio::test]
async fn picking_a_file_opens_the_dialog_in_the_workspace_and_returns_its_relative_path() {
    let b = FixtureBuilder::default();
    let pick_result = Arc::clone(&b.pick_result);
    let fix = b.build();
    let target = write_rel(&fix.workspace_dir, "pages/hero.html", "<h1>hi</h1>");
    *pick_result.lock().unwrap() = Some(target);

    let res = fix.invoke("designCanvas:pickFile", vec![json!("chat-1"), json!("file")]).await.expect("pick");
    assert_eq!(res, json!({ "path": "pages/hero.html" }));
    assert_eq!(fix.pick_calls.lock().unwrap()[0].default_path, fix.workspace_dir);

    // Cancelled returns { cancelled: true }
    *pick_result.lock().unwrap() = None;
    let canc = fix.invoke("designCanvas:pickFile", vec![json!("chat-1"), json!("image")]).await.expect("cancel");
    assert_eq!(canc, json!({ "cancelled": true }));
}

/// ts: a picked file of the wrong type is unsupported
#[tokio::test]
async fn a_picked_file_of_the_wrong_type_is_unsupported() {
    let b = FixtureBuilder::default();
    let pick_result = Arc::clone(&b.pick_result);
    let fix = b.build();
    let target = write_rel(&fix.workspace_dir, "notes.txt", "plain");
    *pick_result.lock().unwrap() = Some(target);

    let res = fix.invoke("designCanvas:pickFile", vec![json!("chat-1"), json!("file")]).await.expect("pick");
    assert_eq!(res, json!({ "error": "unsupported" }));
}

/// ts: a picked file outside the workspace, or linked from outside it, is refused
#[tokio::test]
async fn a_picked_file_outside_the_workspace_or_linked_from_outside_it_is_refused() {
    let outside = TempDirGuard::new("outside-pick");
    let out_file = write_rel(&outside.path, "secret.html", "<h1>nope</h1>");
    let b = FixtureBuilder::default();
    let pick_result = Arc::clone(&b.pick_result);
    let fix = b.build();

    *pick_result.lock().unwrap() = Some(out_file.clone());
    let r1 = fix.invoke("designCanvas:pickFile", vec![json!("chat-1"), json!("file")]).await.expect("outside");
    assert_eq!(r1, json!({ "error": "outside-workspace" }));

    let link_path = fix.workspace_dir.join("escape.html");
    symlink(&out_file, &link_path).expect("symlink");
    *pick_result.lock().unwrap() = Some(link_path);
    let r2 = fix.invoke("designCanvas:pickFile", vec![json!("chat-1"), json!("file")]).await.expect("symlink");
    assert_eq!(r2, json!({ "error": "outside-workspace" }));
}

/// ts: a chat that cannot frame workspace files never opens the dialog
#[tokio::test]
async fn a_chat_that_cannot_frame_workspace_files_never_opens_the_dialog() {
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-1"), false)];
    let fix = b.build();
    let res = fix.invoke("designCanvas:pickFile", vec![json!("chat-1"), json!("file")]).await.expect("pick");
    assert_eq!(res, json!({ "error": "unavailable" }));
    assert!(fix.pick_calls.lock().unwrap().is_empty());
}

/// ts: a page downloads as a PNG or a PDF drawn from its own address, with its paper and layout
#[tokio::test]
async fn a_page_downloads_as_a_png_or_a_pdf_drawn_from_its_own_address_with_its_paper_and_layout() {
    let b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    let fix = b.build();
    write_rel(&fix.workspace_dir, "landing.html", "<h1>Landing</h1>");

    let mut frame = make_file_frame("f-1", "landing.html");
    frame.paper = Some(DesignPaper::A4);
    frame.print_mode = Some(DesignPrintMode::Fixed);
    fix.seed_canvas("ws-1", canvas_with_frames(vec![frame])).await;

    let out_pdf = fix._tmp.path.join("out.pdf");
    *save_result.lock().unwrap() = Some(out_pdf.clone());
    let res =
        fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("f-1"), json!("pdf")]).await.expect("export pdf");
    assert_eq!(res, json!({ "saved": true }));
    assert_eq!(fs::read(&out_pdf).unwrap(), b"PNG-DATA");
    let calls = fix.render_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].url.starts_with("aiden-design://"));
    assert!(calls[0].url.ends_with("/landing.html"));
    assert_eq!(calls[0].format, "pdf");
    assert_eq!(calls[0].paper.as_deref(), Some("a4"));
    assert_eq!(calls[0].print_mode.as_deref(), Some("fixed"));
}

/// ts: the original file of a page or an image is copied as it is on disk
#[tokio::test]
async fn the_original_file_of_a_page_or_an_image_is_copied_as_it_is_on_disk() {
    let b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    let fix = b.build();
    write_rel(&fix.workspace_dir, "hero.png", b"\x89PNG-RAW-BYTES");
    let mut img = DesignFrame::new("i-1", DesignFrameKind::Image, "Hero", "page-1");
    img.path = Some("hero.png".to_owned());
    img.w = 400.0;
    img.h = 300.0;
    fix.seed_canvas("ws-1", canvas_with_frames(vec![img])).await;

    let dest = fix._tmp.path.join("copied.png");
    *save_result.lock().unwrap() = Some(dest.clone());
    let res = fix
        .invoke("designCanvas:export", vec![json!("chat-1"), json!("i-1"), json!("source")])
        .await
        .expect("export source");
    assert_eq!(res, json!({ "saved": true }));
    assert_eq!(fs::read(&dest).unwrap(), b"\x89PNG-RAW-BYTES");
    assert!(fix.render_calls.lock().unwrap().is_empty());
}

/// ts: an artifact downloads from its preview, and its original goes through the artifact export
#[tokio::test]
async fn an_artifact_downloads_from_its_preview_and_its_original_goes_through_the_artifact_export() {
    let b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    let previews = Arc::clone(&b.artifact_previews);
    let exp_calls = Arc::clone(&b.export_artifact_calls);
    let fix = b.build();

    previews
        .lock()
        .unwrap()
        .insert(("chat-1".to_owned(), "art-1".to_owned()), "aiden-artifact://preview/art-1".to_owned());
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_artifact_frame("a-1", "art-1", Some("chat-1"))])).await;

    let dest = fix._tmp.path.join("art.png");
    *save_result.lock().unwrap() = Some(dest.clone());
    let r1 =
        fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-1"), json!("png")]).await.expect("export png");
    assert_eq!(r1, json!({ "saved": true }));
    assert_eq!(fix.render_calls.lock().unwrap()[0].url, "aiden-artifact://preview/art-1");

    let r2 = fix
        .invoke("designCanvas:export", vec![json!("chat-1"), json!("a-1"), json!("source")])
        .await
        .expect("export source");
    assert_eq!(r2, json!({ "saved": true }));
    assert_eq!(*exp_calls.lock().unwrap(), vec![("chat-1".to_owned(), "art-1".to_owned())]);
}

/// ts: a dark, tweaked page exports with its tweaks on its address, and only a dark artifact takes the canvas's theme
#[tokio::test]
async fn a_dark_tweaked_page_exports_with_its_tweaks_and_only_dark_artifact_takes_theme() {
    let b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    let previews = Arc::clone(&b.artifact_previews);
    let preview_themes = Arc::clone(&b.artifact_preview_themes);
    let fix = b.build();

    write_rel(&fix.workspace_dir, "page.html", "<h1>x</h1>");
    let mut pf = make_file_frame("f-1", "page.html");
    pf.dark = Some(true);
    let mut tw = IndexMap::new();
    tw.insert("--accent".to_owned(), "#ff0000".to_owned());
    pf.tweaks = Some(tw);

    let mut light_art = make_artifact_frame("a-light", "art-l", Some("chat-1"));
    light_art.dark = Some(false);
    let mut dark_art = make_artifact_frame("a-dark", "art-d", Some("chat-1"));
    dark_art.dark = Some(true);

    previews.lock().unwrap().insert(("chat-1".to_owned(), "art-l".to_owned()), "p://l".to_owned());
    previews.lock().unwrap().insert(("chat-1".to_owned(), "art-d".to_owned()), "p://d".to_owned());
    fix.seed_canvas("ws-1", canvas_with_frames(vec![pf, light_art, dark_art])).await;

    let dest = fix._tmp.path.join("out.png");
    *save_result.lock().unwrap() = Some(dest);
    fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("f-1"), json!("png")]).await.unwrap();
    let url = fix.render_calls.lock().unwrap()[0].url.clone();
    assert!(url.contains("aiden-dark=1"), "expected dark param in {url}");
    assert!(url.contains("aiden-tweaks="), "expected tweaks param in {url}");

    fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-light"), json!("png"), json!({ "bg": "#111" })])
        .await
        .unwrap();
    fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-dark"), json!("png"), json!({ "bg": "#111" })])
        .await
        .unwrap();
    let themes = preview_themes.lock().unwrap();
    assert_eq!(themes[0], None);
    assert_eq!(themes[1], Some(json!({ "bg": "#111" })));
}

/// ts: a plain text change is written into the page's file only where it is found once, and never through a link out
#[tokio::test]
async fn a_plain_text_change_is_written_into_pages_file_only_where_found_once_and_never_through_link_out() {
    let fix = FixtureBuilder::default().build();
    let page = write_rel(&fix.workspace_dir, "page.html", "<h1>Old Title</h1><p>Dup</p><p>Dup</p>");
    let outside = TempDirGuard::new("outside-edit");
    let out_html = write_rel(&outside.path, "ext.html", "<h1>External</h1>");
    symlink(&out_html, fix.workspace_dir.join("link.html")).expect("symlink");

    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![make_file_frame("f-1", "page.html"), make_file_frame("f-link", "link.html")]),
    )
    .await;

    let ok = fix
        .invoke(
            "designCanvas:editText",
            vec![json!("chat-1"), json!("f-1"), json!([{ "before": "Old Title", "after": "New Title" }])],
        )
        .await
        .expect("edit");
    assert_eq!(ok, json!({ "ok": true }));
    assert!(fs::read_to_string(&page).unwrap().contains("New Title"));

    let ambig = fix
        .invoke(
            "designCanvas:editText",
            vec![json!("chat-1"), json!("f-1"), json!([{ "before": "Dup", "after": "One" }])],
        )
        .await
        .expect("ambig");
    assert_eq!(ambig, json!({ "ok": false, "reason": "ambiguous" }));

    let link_res = fix
        .invoke(
            "designCanvas:editText",
            vec![json!("chat-1"), json!("f-link"), json!([{ "before": "External", "after": "Pwned" }])],
        )
        .await
        .expect("link refused");
    assert_eq!(link_res, json!({ "ok": false, "reason": "missing" }));
    assert_eq!(fs::read_to_string(&out_html).unwrap(), "<h1>External</h1>");
}

/// ts: make default writes a frame's values into its page, keeps words it can't place, and undoes only an untouched file
#[tokio::test]
async fn make_default_writes_values_keeps_unplaced_words_and_undoes_only_untouched_file() {
    let fix = FixtureBuilder::default().build();
    let page = write_rel(&fix.workspace_dir, "page.html", tweaked_html());
    let original = fs::read_to_string(&page).unwrap();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_file_frame("f-1", "page.html")])).await;

    let baked = fix
        .invoke(
            "designCanvas:bakeTweaks",
            vec![
                json!("chat-1"),
                json!("f-1"),
                json!({ "--radius": "16px", "data-title": "Hello", "data-cta": "Start" }),
            ],
        )
        .await
        .expect("bake");
    assert_eq!(baked["ok"], true);
    assert_eq!(baked["written"], json!({ "--radius": "16px", "data-title": "Hello" }));
    assert_eq!(baked["kept"], json!(["data-cta"]));
    let undo_id = baked["undoId"].as_str().expect("undoId").to_owned();
    let after_bake = fs::read_to_string(&page).unwrap();
    assert!(after_bake.contains("--radius: 16px;") && after_bake.contains(r#"<h1 data-aiden-text="title">Hello</h1>"#));

    // Undo restores original file
    let undone = fix
        .invoke("designCanvas:undoBakeTweaks", vec![json!("chat-1"), json!("f-1"), json!(undo_id)])
        .await
        .expect("undo");
    assert_eq!(undone, json!({ "ok": true }));
    assert_eq!(fs::read_to_string(&page).unwrap(), original);

    // Bake again, externally modify file => undo reports "changed"
    let baked2 = fix
        .invoke("designCanvas:bakeTweaks", vec![json!("chat-1"), json!("f-1"), json!({ "--radius": "12px" })])
        .await
        .expect("bake2");
    let undo_id2 = baked2["undoId"].as_str().unwrap().to_owned();
    fs::write(&page, format!("{}<!-- touched -->", fs::read_to_string(&page).unwrap())).unwrap();
    let changed = fix
        .invoke("designCanvas:undoBakeTweaks", vec![json!("chat-1"), json!("f-1"), json!(undo_id2)])
        .await
        .expect("undo changed");
    assert_eq!(changed, json!({ "ok": false, "reason": "changed" }));
}

/// ts: text edits of one page made at once all land in its file
#[tokio::test]
async fn text_edits_of_one_page_made_at_once_all_land_in_its_file() {
    let fix = FixtureBuilder::default().build();
    let page = write_rel(&fix.workspace_dir, "page.html", "<p>Alpha</p><p>Beta</p><p>Gamma</p>");
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_file_frame("f-1", "page.html")])).await;

    let (r1, r2, r3) = tokio::join!(
        fix.invoke(
            "designCanvas:editText",
            vec![json!("chat-1"), json!("f-1"), json!([{ "before": "Alpha", "after": "Alpha-1" }])]
        ),
        fix.invoke(
            "designCanvas:editText",
            vec![json!("chat-1"), json!("f-1"), json!([{ "before": "Beta", "after": "Beta-2" }])]
        ),
        fix.invoke(
            "designCanvas:editText",
            vec![json!("chat-1"), json!("f-1"), json!([{ "before": "Gamma", "after": "Gamma-3" }])]
        ),
    );
    assert_eq!(r1.unwrap(), json!({ "ok": true }));
    assert_eq!(r2.unwrap(), json!({ "ok": true }));
    assert_eq!(r3.unwrap(), json!({ "ok": true }));
    let final_html = fs::read_to_string(&page).unwrap();
    assert!(final_html.contains("Alpha-1") && final_html.contains("Beta-2") && final_html.contains("Gamma-3"));
}

/// ts: nothing is saved when the dialog is cancelled, the file is gone, or drawing fails
#[tokio::test]
async fn nothing_is_saved_when_dialog_cancelled_file_gone_or_drawing_fails() {
    let b = FixtureBuilder::default();
    let save_result = Arc::clone(&b.save_result);
    let render_bytes = Arc::clone(&b.render_bytes);
    let fix = b.build();
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![make_file_frame("f-1", "a.html"), make_file_frame("f-gone", "gone.html")]),
    )
    .await;
    write_rel(&fix.workspace_dir, "a.html", "<h1>A</h1>");

    // Cancelled
    *save_result.lock().unwrap() = None;
    let c = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("f-1"), json!("png")]).await.unwrap();
    assert_eq!(c, json!({ "canceled": true }));

    // File gone
    let dest = fix._tmp.path.join("out.png");
    *save_result.lock().unwrap() = Some(dest.clone());
    let m = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("f-gone"), json!("png")]).await.unwrap();
    assert_eq!(m, json!({ "error": "missing" }));

    // Drawing fails
    *render_bytes.lock().unwrap() = Err("render crash".to_owned());
    let f = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("f-1"), json!("png")]).await.unwrap();
    assert_eq!(f, json!({ "error": "failed" }));
    assert!(!dest.exists());
}

/// ts: only a frame the stored canvas holds exports, and only in the formats its kind has
#[tokio::test]
async fn only_a_frame_the_stored_canvas_holds_exports_and_only_in_formats_its_kind_has() {
    let fix = FixtureBuilder::default().build();
    let note = DesignFrame::new("n-1", DesignFrameKind::Note, "Note", "page-1");
    let mut img = DesignFrame::new("i-1", DesignFrameKind::Image, "Pic", "page-1");
    img.path = Some("pic.png".to_owned());
    fix.seed_canvas("ws-1", canvas_with_frames(vec![note, img])).await;

    assert_eq!(
        fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("missing"), json!("png")]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("n-1"), json!("png")]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("i-1"), json!("pdf")]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: another chat's visual on the shared canvas previews, exports and shows its code through that chat, while it shares the workspace
#[tokio::test]
async fn another_chats_visual_on_shared_canvas_works_through_owning_chat_while_sharing_workspace() {
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-1"), true), make_chat("chat-2", Some("ws-1"), true)];
    let previews = Arc::clone(&b.artifact_previews);
    let htmls = Arc::clone(&b.artifact_htmls);
    let save_result = Arc::clone(&b.save_result);
    let fix = b.build();

    previews.lock().unwrap().insert(("chat-2".to_owned(), "m-2".to_owned()), "art://chat2/m2".to_owned());
    htmls.lock().unwrap().insert(("chat-2".to_owned(), "m-2".to_owned()), "<div>from chat 2</div>".to_owned());
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_artifact_frame("a-2", "m-2", Some("chat-2"))])).await;

    let src = fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("a-2")]).await.unwrap();
    assert_eq!(src, json!({ "text": "<div>from chat 2</div>", "truncated": false }));

    let dest = fix._tmp.path.join("shared.png");
    *save_result.lock().unwrap() = Some(dest);
    let exp = fix.invoke("designCanvas:export", vec![json!("chat-1"), json!("a-2"), json!("png")]).await.unwrap();
    assert_eq!(exp, json!({ "saved": true }));
    assert_eq!(fix.render_calls.lock().unwrap()[0].url, "art://chat2/m2");

    // Once chat-2 moves to another workspace, chat-1 can no longer read its visual
    fix.chats.lock().unwrap().get_mut("chat-2").unwrap().workspace_id = Some("ws-2".to_owned());
    let denied = fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("a-2")]).await.unwrap();
    assert_eq!(denied, json!({ "error": "unavailable" }));
}

/// ts: the Code tab reads a page's file or an artifact's HTML, cut at 512 KiB, and nothing else
#[tokio::test]
async fn the_code_tab_reads_a_pages_file_or_artifacts_html_cut_at_512_kib_and_nothing_else() {
    let b = FixtureBuilder::default();
    let htmls = Arc::clone(&b.artifact_htmls);
    let fix = b.build();

    let big = "a".repeat(512 * 1024 + 500);
    write_rel(&fix.workspace_dir, "big.html", &big);
    htmls.lock().unwrap().insert(("chat-1".to_owned(), "m-big".to_owned()), big.clone());

    let mut img = DesignFrame::new("i-1", DesignFrameKind::Image, "Img", "page-1");
    img.path = Some("pic.png".to_owned());
    fix.seed_canvas(
        "ws-1",
        canvas_with_frames(vec![
            make_file_frame("f-big", "big.html"),
            make_artifact_frame("a-big", "m-big", Some("chat-1")),
            img,
            make_app_frame("app-1", ".", "/"),
        ]),
    )
    .await;

    let s1 = fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("f-big")]).await.unwrap();
    assert_eq!(s1["truncated"], true);
    assert_eq!(s1["text"].as_str().unwrap().len(), 512 * 1024);

    let s2 = fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("a-big")]).await.unwrap();
    assert_eq!(s2["truncated"], true);
    assert_eq!(s2["text"].as_str().unwrap().len(), 512 * 1024);

    assert_eq!(
        fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("i-1")]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
    assert_eq!(
        fix.invoke("designCanvas:source", vec![json!("chat-1"), json!("app-1")]).await.unwrap(),
        json!({ "error": "unavailable" })
    );
}

/// ts: Send to canvas puts a chat visual on the chat's page as the person's frame, once
#[tokio::test]
async fn send_to_canvas_puts_a_chat_visual_on_chats_page_as_persons_frame_once() {
    let b = FixtureBuilder::default();
    let htmls = Arc::clone(&b.artifact_htmls);
    let titles = Arc::clone(&b.artifact_titles);
    let fix = b.build();

    titles.lock().unwrap().insert(("chat-1".to_owned(), "vis-1".to_owned()), "Revenue chart".to_owned());
    htmls.lock().unwrap().insert(("chat-1".to_owned(), "vis-1".to_owned()), "<div>Chart</div>".to_owned());

    let r1 = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("vis-1")]).await.unwrap();
    assert_eq!(r1["status"], "placed");
    let fid = r1["frameId"].as_str().unwrap().to_owned();
    let doc = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert_eq!(doc.frames.len(), 1);
    assert_eq!(doc.frames[0].created_by, DesignAuthor::Person);
    assert_eq!(doc.frames[0].title, "Revenue chart");
    assert_eq!(fix.broadcasts.lock().unwrap()[0].step.as_deref(), Some("send-to-canvas:1"));

    // Second call returns already without changing revision
    let r2 = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("vis-1")]).await.unwrap();
    assert_eq!(r2, json!({ "status": "already", "frameId": fid }));
    assert_eq!(fix.broadcasts.lock().unwrap().len(), 1);
}

/// ts: Send to canvas lands on the chat's view page
#[tokio::test]
async fn send_to_canvas_lands_on_the_chats_view_page() {
    let b = FixtureBuilder::default();
    let htmls = Arc::clone(&b.artifact_htmls);
    let titles = Arc::clone(&b.artifact_titles);
    let fix = b.build();

    let mut doc = empty_design_canvas();
    doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Page 2".to_owned(), named_for: None });
    fix.seed_canvas("ws-1", doc).await;

    fix.invoke(
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-1",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-2", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
            }),
        ],
    )
    .await
    .unwrap();

    titles.lock().unwrap().insert(("chat-1".to_owned(), "vis-2".to_owned()), "V2".to_owned());
    htmls.lock().unwrap().insert(("chat-1".to_owned(), "vis-2".to_owned()), "<p>ok</p>".to_owned());
    let r = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("vis-2")]).await.unwrap();
    assert_eq!(r["status"], "placed");
    let after = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc;
    assert_eq!(after.frames[0].page_id, "page-2");
}

/// ts: Send to canvas centres a visual in the canvas the person sees, and focuses the page a sent visual is already on without changing the document
#[tokio::test]
async fn send_to_canvas_centres_visual_and_focuses_page_when_already_on_another_page() {
    let b = FixtureBuilder::default();
    let htmls = Arc::clone(&b.artifact_htmls);
    let titles = Arc::clone(&b.artifact_titles);
    let fix = b.build();

    let mut doc = empty_design_canvas();
    doc.pages.push(DesignPage { id: "page-2".to_owned(), name: "Board B".to_owned(), named_for: None });
    fix.seed_canvas("ws-1", doc).await;

    titles.lock().unwrap().insert(("chat-1".to_owned(), "vis-c".to_owned()), "Centered".to_owned());
    htmls.lock().unwrap().insert(("chat-1".to_owned(), "vis-c".to_owned()), "<p>ok</p>".to_owned());

    // Place while viewing page-2 with viewSize
    fix.invoke(
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-1",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-2", "viewport": { "x": -100, "y": -50, "zoom": 1 } }
            }),
        ],
    )
    .await
    .unwrap();
    let r1 = fix
        .invoke(
            "designCanvas:placeArtifact",
            vec![json!("chat-1"), json!("vis-c"), json!({ "viewSize": { "w": 1000, "h": 800 } })],
        )
        .await
        .unwrap();
    assert_eq!(r1["status"], "placed");
    let fid = r1["frameId"].as_str().unwrap().to_owned();
    let rev_before = fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc.revision;

    // Switch view to page-1 and send again => already with page name "Board B", focuses page-2, no revision bump!
    fix.invoke(
        "designCanvas:view",
        vec![
            json!("chat-1"),
            json!({
                "workspaceId": "ws-1",
                "focusId": 0,
                "visible": true,
                "view": { "pageId": "page-1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }
            }),
        ],
    )
    .await
    .unwrap();
    let r2 = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("vis-c")]).await.unwrap();
    assert_eq!(r2, json!({ "status": "already", "frameId": fid, "page": "Board B" }));
    assert_eq!(fix.store.get("chat-1", Some("ws-1")).await.unwrap().doc.revision, rev_before);
    let focuses = fix.focuses.lock().unwrap();
    assert_eq!(focuses.len(), 1);
    assert_eq!(focuses[0].page_id, "page-2");
    assert_eq!(focuses[0].frame_ids, vec![fid]);
}

/// ts: Send to canvas refuses a visual the chat no longer has, or HTML that fails the visual checks
#[tokio::test]
async fn send_to_canvas_refuses_missing_visual_or_unsafe_html() {
    let b = FixtureBuilder::default();
    let htmls = Arc::clone(&b.artifact_htmls);
    let titles = Arc::clone(&b.artifact_titles);
    let fix = b.build();

    let missing = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("gone-1")]).await.unwrap();
    assert_eq!(missing, json!({ "error": "missing" }));

    titles.lock().unwrap().insert(("chat-1".to_owned(), "bad-1".to_owned()), "Bad".to_owned());
    htmls
        .lock()
        .unwrap()
        .insert(("chat-1".to_owned(), "bad-1".to_owned()), r#"<img src="https://evil.example/x.png">"#.to_owned());
    let unsafe_res = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("bad-1")]).await.unwrap();
    assert_eq!(unsafe_res, json!({ "error": "unsafe" }));
}

/// ts: Send to canvas is refused in a Bot or routine chat and reports a full canvas
#[tokio::test]
async fn send_to_canvas_is_refused_in_bot_or_routine_chat_and_reports_full_canvas() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    let mut routine = make_chat("routine-1", Some("ws-1"), true);
    routine.owner = Some("r".to_owned());
    b.chats.extend([bot, routine]);
    let htmls = Arc::clone(&b.artifact_htmls);
    let titles = Arc::clone(&b.artifact_titles);
    let fix = b.build();

    assert!(fix.invoke("designCanvas:placeArtifact", vec![json!("bot-1"), json!("vis-1")]).await.is_err());
    assert!(fix.invoke("designCanvas:placeArtifact", vec![json!("routine-1"), json!("vis-1")]).await.is_err());

    // Fill page-1 to FRAMES_PER_PAGE
    let frames: Vec<DesignFrame> = (0..DesignCanvasLimits::FRAMES_PER_PAGE)
        .map(|i| DesignFrame::new(format!("n-{i}"), DesignFrameKind::Note, "N", "page-1"))
        .collect();
    fix.seed_canvas("ws-1", canvas_with_frames(frames)).await;
    titles.lock().unwrap().insert(("chat-1".to_owned(), "vis-full".to_owned()), "Full".to_owned());
    htmls.lock().unwrap().insert(("chat-1".to_owned(), "vis-full".to_owned()), "<p>ok</p>".to_owned());
    let full = fix.invoke("designCanvas:placeArtifact", vec![json!("chat-1"), json!("vis-full")]).await.unwrap();
    assert_eq!(full, json!({ "error": "full" }));
}

/// ts: designSystem answers for an attended workspace chat with the flag on
#[tokio::test]
async fn design_system_answers_for_an_attended_workspace_chat_with_the_flag_on() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "DESIGN.md", VALID_DESIGN_MD);
    let res = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.expect("designSystem");
    assert_eq!(res["status"], "ok");
    assert_eq!(res["appRoot"], ".");
    assert_eq!(res["path"], "DESIGN.md");
}

/// ts: designSystem answers ok with hash and tokens, at most 300, with typography parts
#[tokio::test]
async fn design_system_answers_ok_with_hash_and_tokens_at_most_300_with_typography_parts() {
    let fix = FixtureBuilder::default().build();
    let mut big = String::from("---\ncolors:\n");
    for i in 0..320 {
        big.push_str(&format!("  c{i}: \"#{i:06x}\"\n"));
    }
    big.push_str("typography:\n  heading:\n    fontFamily: \"Inter\"\n    fontSize: \"24px\"\n    fontWeight: \"700\"\n---\n## Overview\nHi\n");
    write_rel(&fix.workspace_dir, "DESIGN.md", big);

    let res = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(res["status"], "ok");
    assert_eq!(res["hash"].as_str().unwrap().len(), 64);
    assert!(res["tokens"].as_array().unwrap().len() <= 300);

    // Also verify typography parts with VALID_DESIGN_MD
    write_rel(&fix.workspace_dir, "DESIGN.md", VALID_DESIGN_MD);
    let res2 = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    let typo =
        res2["tokens"].as_array().unwrap().iter().find(|t| t["path"] == "typography.heading").expect("heading token");
    assert_eq!(typo["parts"]["fontSize"], "24px");
}

/// ts: a missing or too-large DESIGN.md answers its status without tokens
#[tokio::test]
async fn a_missing_or_too_large_design_md_answers_its_status_without_tokens() {
    let fix = FixtureBuilder::default().build();
    let missing = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(missing["status"], "missing");
    assert!(missing.get("tokens").is_none());

    write_rel(&fix.workspace_dir, "DESIGN.md", "x".repeat(70 * 1024));
    let large = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(large["status"], "too-large");
    assert!(large.get("tokens").is_none());
}

/// ts: designSystem's ok reply has components and prose
#[tokio::test]
async fn design_systems_ok_reply_has_components_and_prose() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "DESIGN.md", VALID_DESIGN_MD);
    let res = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(res["status"], "ok");
    let comps = res["components"].as_array().unwrap();
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0]["name"], "Button");
    assert!(res["prose"]["overview"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(res["prose"]["dosAndDonts"].as_array().is_some_and(|a| !a.is_empty()));
}

/// ts: a missing reply names the draft target: the canvas.json override, else <appRoot>/DESIGN.md
#[tokio::test]
async fn a_missing_reply_names_the_draft_target_override_else_app_root_design_md() {
    let fix = FixtureBuilder::default().build();
    fs::create_dir_all(fix.workspace_dir.join("apps/web")).unwrap();
    fs::create_dir_all(fix.workspace_dir.join("apps/docs")).unwrap();
    write_rel(
        &fix.workspace_dir,
        ".aiden/canvas.json",
        r#"{"apps":[{"root":"apps/web","designMd":"docs/WEB_DESIGN.md"}]}"#,
    );

    let r1 = fix
        .invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1", "appRoot": "apps/web" })])
        .await
        .unwrap();
    assert_eq!(r1["status"], "missing");
    assert_eq!(r1["target"], "docs/WEB_DESIGN.md");

    let r2 = fix
        .invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1", "appRoot": "apps/docs" })])
        .await
        .unwrap();
    assert_eq!(r2["status"], "missing");
    assert_eq!(r2["target"], "apps/docs/DESIGN.md");
}

/// ts: designSystem's acceptance fields are unchanged, and flag off answers unavailable with no components or prose
#[tokio::test]
async fn design_systems_acceptance_fields_unchanged_and_flag_off_answers_unavailable() {
    let md_flag = Arc::new(AtomicBool::new(true));
    let mut b = FixtureBuilder::default();
    b.design_md_enabled = Some(Arc::clone(&md_flag));
    let fix = b.build();
    write_rel(&fix.workspace_dir, "DESIGN.md", VALID_DESIGN_MD);

    let ok = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(ok["status"], "ok");
    assert!(ok["summary"].is_object());
    assert!(ok["sections"].is_array());
    assert!(ok["findings"].is_array());

    md_flag.store(false, Ordering::SeqCst);
    let off = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(off, json!({ "error": "unavailable" }));
    assert!(off.get("components").is_none() && off.get("prose").is_none());
}

/// ts: designSystem refuses with the flag off, for an unknown, Bot, owner or folderless chat, and for an unsafe appRoot
#[tokio::test]
async fn design_system_refuses_flag_off_unknown_bot_owner_folderless_and_unsafe_app_root() {
    let mut b = FixtureBuilder::default();
    let mut bot = make_chat("bot-1", Some("ws-1"), true);
    bot.bot_id = Some("b".to_owned());
    let mut owner = make_chat("owner-1", Some("ws-1"), true);
    owner.owner = Some("r".to_owned());
    b.chats.extend([bot, owner, make_chat("nofolder", Some("ws-none"), true)]);
    let fix = b.build();
    fix.roots.lock().unwrap().insert("ws-none".to_owned(), None);

    for cid in ["unknown", "bot-1", "owner-1", "nofolder"] {
        let r = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": cid })]).await.unwrap();
        assert_eq!(r, json!({ "error": "unavailable" }), "cid={cid}");
    }
    let unsafe_root = fix
        .invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1", "appRoot": "../outside" })])
        .await
        .unwrap();
    assert_eq!(unsafe_root, json!({ "error": "unavailable" }));

    fix.enabled.store(false, Ordering::SeqCst);
    assert!(fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.is_err());
}

/// ts: designSystem works with design mode off, writes nothing, and sends no analytics event
#[tokio::test]
async fn design_system_works_with_design_mode_off_writes_nothing_and_sends_no_analytics_event() {
    let _guard = crate::ANALYTICS_LOCK.lock().await;
    let mut b = FixtureBuilder::default();
    b.chats = vec![make_chat("chat-1", Some("ws-1"), false)];
    let fix = b.build();
    write_rel(&fix.workspace_dir, "DESIGN.md", VALID_DESIGN_MD);

    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_c = Arc::clone(&events);
    aiden_analytics::report::set_analytics_reporter(
        Some(Arc::new(move |ev, _| {
            ev_c.lock().unwrap().push(ev.to_owned());
        })),
        None,
    );

    let res = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    aiden_analytics::report::set_analytics_reporter(None, None);
    assert_eq!(res["status"], "ok");
    assert!(events.lock().unwrap().is_empty());
    assert!(fix.broadcasts.lock().unwrap().is_empty());
    let _ = (DesignCanvasEvent::anonymous(), Notify::new());
}

/// C3: `designCanvas:elementSource` routes through canonical `app_frames::element_source::resolve_element_source`
/// and refuses protected credential and environment-secret paths (`.env`, `.ssh/id_rsa`).
#[tokio::test]
async fn element_source_refuses_protected_credential_and_env_secret_paths() {
    let fix = FixtureBuilder::default().build();
    fix.seed_canvas("ws-1", canvas_with_frames(vec![make_app_frame("a-1", ".", "/")])).await;
    write_rel(&fix.workspace_dir, ".env", "SECRET=top-secret\n");
    write_rel(&fix.workspace_dir, ".ssh/id_rsa", "-----BEGIN PRIVATE KEY-----\n");
    write_rel(&fix.workspace_dir, "src/Button.tsx", "export function Button() { return <button />; }\n");

    let env_res = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "a-1", "path": ".env", "line": 1 })],
        )
        .await
        .unwrap();
    assert_eq!(env_res, Value::Null, ".env must be refused by resolve_element_source");

    let ssh_res = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "a-1", "path": ".ssh/id_rsa", "line": 1 })],
        )
        .await
        .unwrap();
    assert_eq!(ssh_res, Value::Null, ".ssh/id_rsa must be refused by resolve_element_source");

    let ok_res = fix
        .invoke(
            "designCanvas:elementSource",
            vec![json!("chat-1"), json!({ "frameId": "a-1", "path": "src/Button.tsx", "line": 1 })],
        )
        .await
        .unwrap();
    assert_eq!(ok_res["path"], "src/Button.tsx");
    assert_eq!(ok_res["line"], 1);
}

/// C4: `designCanvas:designSystem` uses the real `design_md::reader::DesignMdReader` linter
/// (emitting real lint findings + `componentRefs`).
#[tokio::test]
async fn design_system_handler_uses_real_design_md_linter_and_component_refs() {
    let fix = FixtureBuilder::default().build();
    write_rel(&fix.workspace_dir, "src/components/Button.canvas.tsx", "export function Primary() { return null; }\n");
    let md_with_ref_and_lint = format!(
        "{VALID_DESIGN_MD}\n## Components\n\nSee @src/components/Button.canvas.tsx#Primary for button states.\n"
    );
    write_rel(&fix.workspace_dir, "DESIGN.md", md_with_ref_and_lint);

    let res = fix.invoke("designCanvas:designSystem", vec![json!({ "chatId": "chat-1" })]).await.unwrap();
    assert_eq!(res["status"], "ok");
    let refs = res["componentRefs"].as_array().expect("componentRefs array from real reader");
    assert!(
        refs.iter().any(|r| r["file"] == "src/components/Button.canvas.tsx" && r["exportName"] == "Primary"),
        "expected resolved componentRef in {refs:?}"
    );
}

/// C12 (C5): multi-thread-runtime stress/race test for canonical
/// `aiden_chats::application::design::DesignRefusedWorkspaces::wait_for_move_commit` — verifies
/// zero lost wakeups and zero hangs across hundreds of concurrent `begin_move_commit`/`end` races.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_workspaces_wait_for_move_commit_race_stress() {
    let refused = aiden_design_canvas::canvas_tools::handlers::support::DesignRefusedWorkspaces::new();

    for iter in 0..300usize {
        let ws = format!("ws-race-{}", iter % 5);
        let guard = refused.begin_move_commit(&ws);
        let r_wait = refused.clone();
        let ws_w = ws.clone();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let b2 = Arc::clone(&barrier);

        let releaser = tokio::spawn(async move {
            b1.wait().await;
            drop(guard);
        });
        let waiter = tokio::spawn(async move {
            b2.wait().await;
            tokio::task::spawn_blocking(move || r_wait.wait_for_move_commit(&ws_w)).await.unwrap();
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async move {
            releaser.await.unwrap();
            waiter.await.unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("DesignRefusedWorkspaces::wait_for_move_commit hung on iteration {iter}"));
    }
}
