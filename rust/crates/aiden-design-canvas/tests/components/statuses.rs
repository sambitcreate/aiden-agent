//! The order in which a board's statuses are told.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::components::board_server_main::{BoardStartInput, DesignJobState};
use aiden_design_canvas::components::common::DesignStartedBy;
use aiden_design_core::design_app::DesignAppPhase;

use super::board_server_main::{ChoosePortOpt, LifecycleHarness};

/// A snapshot that is told late must not be the last word: a listener would take the board that is up
/// for one that ended.
#[tokio::test]
async fn a_board_status_told_late_never_follows_a_newer_one() {
    let port = Arc::new(AtomicUsize::new(5174));
    let next = Arc::clone(&port);
    let choose: ChoosePortOpt = Some(Arc::new(move |_, _| {
        let port = u16::try_from(next.fetch_add(1, Ordering::SeqCst)).unwrap();
        Box::pin(async move { port })
    }));
    let h = LifecycleHarness::new(true, choose).await;
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let (records, started) = (Arc::clone(&h.jobs.records), Arc::clone(&jobs));
    *h.jobs.on_started.lock().unwrap() = Some(Box::new(move |id| {
        let port = port.load(Ordering::SeqCst) - 1;
        records.lock().unwrap().get_mut(&id).unwrap().tail =
            format!("AIDEN_BOARD_READY {{\"origin\":\"http://127.0.0.1:{port}\",\"port\":{port}}}\n");
        started.lock().unwrap().push(id);
    }));
    let start = || {
        h.server.start(BoardStartInput {
            chat_id: "c1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            by: DesignStartedBy::Person,
            owner: Some(h.owner.clone()),
            signal: None,
        })
    };
    assert_eq!(start().await.phase, DesignAppPhase::Running);

    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let go_rx = Mutex::new(Some(go_rx));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hearing = Arc::clone(&heard);
    let _unsub = h.server.on_status(Arc::new(move |snap| {
        let board = &snap.boards[0];
        if board.phase == DesignAppPhase::Crashed
            && let Some(go) = go_rx.lock().unwrap().take()
        {
            held_tx.send(()).unwrap();
            go.recv().unwrap();
        }
        hearing.lock().unwrap().push((board.phase, board.revision));
    }));
    let ended = {
        let mut records = h.jobs.records.lock().unwrap();
        let record = records.get_mut(&jobs.lock().unwrap()[0]).unwrap();
        record.view.state = DesignJobState::Exited;
        record.view.exit_code = Some(1);
        record.view.clone()
    };
    let listener = h.job_listener.lock().unwrap().clone().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let crash = std::thread::spawn(move || {
        let _runtime = runtime.enter();
        listener(ended);
    });
    held_rx.recv().unwrap();
    assert_eq!(start().await.phase, DesignAppPhase::Running);
    go_tx.send(()).unwrap();
    crash.join().unwrap();
    h.server.dispose();

    let heard = heard.lock().unwrap().clone();
    assert!(heard.is_sorted_by_key(|(_, revision)| *revision), "told out of order: {heard:?}");
    assert_eq!(heard.last().map(|(phase, _)| *phase), Some(DesignAppPhase::Running));
}
