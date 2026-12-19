//! port-of: main/services/workspace-mutation-gate.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_skills::workspace_gate::{
    WorkspaceGeneration, WorkspaceGenerations, WorkspaceMutationGate, cancel_workspace_generations_and_settle,
    commit_with_workspace_mutation_admission, wait_for_workspace_generation_settlement,
};

/// ts: workspace mutation gate closes admission until its owner releases it
#[test]
fn workspace_mutation_gate_closes_admission_until_its_owner_releases_it() {
    let gate = Arc::new(WorkspaceMutationGate::new());
    assert!(!gate.is_changing(Some("workspace-1")));
    let mutation = gate.begin("workspace-1").unwrap();
    assert!(gate.is_changing(Some("workspace-1")));
    assert!(!gate.is_changing(Some("workspace-2")));
    assert!(gate.begin("workspace-1").unwrap_err().to_string().contains("already changing"));
    mutation.end();
    mutation.end();
    assert!(!gate.is_changing(Some("workspace-1")));
}

/// ts: beginning a mutation aborts every admitted operation and rejects new ones
#[test]
fn beginning_a_mutation_aborts_every_admitted_operation_and_rejects_new_ones() {
    let gate = Arc::new(WorkspaceMutationGate::new());
    let first = gate.admit("workspace-1").unwrap();
    let second = gate.admit("workspace-1").unwrap();
    let mutation = gate.begin("workspace-1").unwrap();
    assert!(first.aborted());
    assert!(second.aborted());
    assert!(gate.admit("workspace-1").unwrap_err().to_string().contains("workspace is changing"));
    first.release();
    second.release();
    mutation.end();
    let after = gate.admit("workspace-1").unwrap();
    assert!(!after.aborted());
    after.release();
}

/// ts: terminal-style commits cannot cross a mutation that begins during async validation
#[tokio::test]
async fn terminal_style_commits_cannot_cross_a_mutation_that_begins_during_async_validation() {
    let gate = Arc::new(WorkspaceMutationGate::new());
    let wrote_to_pty = Arc::new(AtomicBool::new(false));
    let (preparing, prepared) = tokio::sync::oneshot::channel();
    let (release_validation, validation) = tokio::sync::oneshot::channel::<()>();
    let write = tokio::spawn({
        let (gate, wrote) = (Arc::clone(&gate), Arc::clone(&wrote_to_pty));
        async move {
            commit_with_workspace_mutation_admission(&gate, "workspace-1", async move |_| {
                preparing.send(()).unwrap();
                validation.await.unwrap();
                Ok(move || wrote.store(true, Ordering::SeqCst))
            })
            .await
        }
    });
    prepared.await.unwrap();
    let mutation = gate.begin("workspace-1").unwrap();
    release_validation.send(()).unwrap();
    assert!(write.await.unwrap().unwrap_err().contains("workspace is changing"));
    assert!(!wrote_to_pty.load(Ordering::SeqCst));
    mutation.end();
}

/// ts: workspace boundary settlement waits for a deferred generation cleanup
#[test]
fn workspace_boundary_settlement_waits_for_a_deferred_generation_cleanup() {
    let busy = Arc::new(AtomicBool::new(true));
    let (settled, waiting) = mpsc::channel();
    let watched = Arc::clone(&busy);
    std::thread::spawn(move || {
        let is_busy = || watched.load(Ordering::SeqCst);
        settled.send(wait_for_workspace_generation_settlement(&is_busy, "timed out", Duration::from_secs(5)))
    });
    assert!(waiting.recv_timeout(Duration::from_millis(60)).is_err(), "not settled while the cleanup runs");
    busy.store(false, Ordering::SeqCst);
    assert_eq!(waiting.recv_timeout(Duration::from_secs(5)), Ok(Ok(())));
}

/// ts: workspace boundary settlement fails closed when cleanup remains busy
#[test]
fn workspace_boundary_settlement_fails_closed_when_cleanup_remains_busy() {
    let result =
        wait_for_workspace_generation_settlement(&|| true, "could not stop workspace", Duration::from_millis(1));
    assert_eq!(result, Err("could not stop workspace".to_owned()));
}

/// One reply that is still reading its chat, so its workspace is not known yet.
struct Initializing {
    generations: Mutex<Vec<WorkspaceGeneration>>,
    aborted: AtomicBool,
    cancelled: Mutex<mpsc::Sender<()>>,
}

impl WorkspaceGenerations for Initializing {
    fn generations(&self) -> Vec<WorkspaceGeneration> {
        self.generations.lock().unwrap().clone()
    }

    fn cancel(&self, _generation_id: &str) {
        self.aborted.store(true, Ordering::SeqCst);
        self.cancelled.lock().unwrap().send(()).unwrap();
    }
}

/// ts: workspace mutation cancels and drains initialization before its delayed chat read resolves
#[test]
fn workspace_mutation_cancels_and_drains_initialization_before_its_delayed_chat_read_resolves() {
    let (cancelled, was_cancelled) = mpsc::channel();
    let replies = Arc::new(Initializing {
        generations: Mutex::new(vec![WorkspaceGeneration {
            id: "stream-with-stale-renderer-hint".to_owned(),
            workspace_id: None,
        }]),
        aborted: AtomicBool::new(false),
        cancelled: Mutex::new(cancelled),
    });
    let (release_chat_read, chat_read) = mpsc::channel::<String>();
    let initializing = std::thread::spawn({
        let replies = Arc::clone(&replies);
        move || {
            let workspace_id = chat_read.recv().unwrap();
            replies.generations.lock().unwrap()[0].workspace_id = Some(workspace_id);
            let preparation_started = !replies.aborted.load(Ordering::SeqCst);
            replies.generations.lock().unwrap().clear();
            preparation_started
        }
    });
    let (settled, mutation) = mpsc::channel();
    std::thread::spawn({
        let replies = Arc::clone(&replies);
        move || {
            settled.send(cancel_workspace_generations_and_settle(
                replies.as_ref(),
                "authoritative-workspace",
                "timed out",
                Duration::from_secs(5),
            ))
        }
    });
    was_cancelled.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(mutation.recv_timeout(Duration::from_millis(60)).is_err(), "waits for the chat read");
    release_chat_read.send("authoritative-workspace".to_owned()).unwrap();
    assert!(!initializing.join().unwrap(), "the reply never starts preparing its runtime");
    assert_eq!(mutation.recv_timeout(Duration::from_secs(5)), Ok(Ok(())));
}
