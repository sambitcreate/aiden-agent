//! The order in which a workspace's app statuses are told, and what moves them.

use std::sync::Arc;

use aiden_design_canvas::app_server_b::launch_support::{JobSockets, RebindResult};
use aiden_design_core::design_app::DesignAppPhase;

use super::main_harness::{Harness, HarnessOptions};

/// A snapshot that is told late must not be the last word: a listener would take the run that is up
/// for one that ended.
#[tokio::test]
async fn a_status_told_late_never_follows_a_newer_one() {
    let h = Harness::new(HarnessOptions::default());
    h.run_app(h.input()).await;
    let first = h.jobs.last().view.id;
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let go_rx = std::sync::Mutex::new(Some(go_rx));
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hearing = Arc::clone(&heard);
    let _unsub = h.servers.on_status(move |snap| {
        let app = snap.apps.iter().find(|a| a.app_root == ".").unwrap();
        if app.phase == DesignAppPhase::Crashed
            && let Some(go) = go_rx.lock().unwrap().take()
        {
            held_tx.send(()).unwrap();
            go.recv().unwrap();
        }
        hearing.lock().unwrap().push((app.phase, app.revision));
    });

    let jobs = Arc::clone(&h.jobs);
    let crash = std::thread::spawn(move || jobs.exit(&first, Some(1), None));
    held_rx.recv().unwrap();
    assert_eq!(h.run_app(h.input()).await.phase, DesignAppPhase::Running);
    go_tx.send(()).unwrap();
    crash.join().unwrap();

    let heard = heard.lock().unwrap().clone();
    assert!(heard.is_sorted_by_key(|(_, revision)| *revision), "told out of order: {heard:?}");
    assert_eq!(heard.last().map(|(phase, _)| *phase), Some(DesignAppPhase::Running));
}

/// One look at the sockets that misses the server refuses the frames that ask then. They ask again
/// only when the status moves, so it has to move once the server is seen again.
#[tokio::test]
async fn a_run_that_is_seen_again_moves_its_status_for_the_frames_refused_meanwhile() {
    let h = Harness::new(HarnessOptions::default());
    let running = h.run_app(h.input()).await;
    let origin = running.origin.unwrap();
    let job = h.jobs.last().view.id;
    let seen = h.jobs.sockets.lock().unwrap()[&job].clone();
    let revision = || h.latest(".", "ws").unwrap().revision;

    h.clock.advance(2_000).await;
    assert_eq!(revision(), running.revision, "a look that changes nothing says nothing");

    h.jobs.sockets.lock().unwrap().insert(job.clone(), JobSockets::Ok { sockets: Vec::new(), rows: None });
    h.clock.advance(2_000).await;
    assert_eq!(h.servers.app_for_origin(&origin), None, "a frame that asks now is refused");
    let refused_at = revision();

    h.jobs.sockets.lock().unwrap().insert(job, seen);
    h.clock.advance(2_000).await;
    assert!(h.servers.app_for_origin(&origin).is_some());
    assert!(revision() > refused_at, "nothing tells the refused frame to ask again");
    assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Running);
    assert_eq!(h.latest(".", "ws").unwrap().since, running.since, "it is still the same run");
}

/// The same for an app the person started, whose process is replaced by another one.
#[tokio::test]
async fn an_attached_app_that_is_found_again_moves_its_status_for_the_frames_refused_meanwhile() {
    let h = Harness::new(HarnessOptions::default());
    let origin = h.connect_default().await.origin.unwrap();
    h.jobs.procs.lock().unwrap().remove(&300);
    h.clock.advance(2_000).await;
    assert_eq!(h.servers.app_for_origin(&origin), None, "a frame that asks now is refused");
    let refused_at = h.latest(".", "ws").unwrap().revision;

    *h.attach.rebind_result.lock().unwrap() =
        RebindResult::Rebound { pid: 305, ppid: 30, ident: "start-305".to_owned() };
    h.clock.advance(2_000).await;
    let status = h.latest(".", "ws").unwrap();
    assert_eq!(status.phase, DesignAppPhase::Running);
    assert!(status.revision > refused_at, "nothing tells the refused frame to ask again");
}
