//! port-of: main/services/chat-workspace-mutation-gate.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use aiden_chats::application::chat_workspace_gate::ChatWorkspaceMutationGate;

/// ts: a delayed generation initialization keeps an empty-chat workspace move closed
#[test]
fn a_delayed_generation_initialization_keeps_an_empty_chat_workspace_move_closed() {
    let gate = ChatWorkspaceMutationGate::default();
    let busy = Arc::new(AtomicBool::new(false));
    let (started, setup_started) = mpsc::channel();
    let (release_setup, released) = mpsc::channel::<()>();
    let initialization = std::thread::spawn({
        let (gate, busy) = (gate.clone(), Arc::clone(&busy));
        move || {
            assert!(!gate.is_changing("chat-1"));
            busy.store(true, Ordering::SeqCst);
            started.send(()).unwrap();
            released.recv().unwrap();
            busy.store(false, Ordering::SeqCst);
        }
    });
    setup_started.recv().unwrap();
    assert!(gate.try_begin("chat-1", busy.load(Ordering::SeqCst)).is_none());
    release_setup.send(()).unwrap();
    initialization.join().unwrap();

    let finish_move = gate.try_begin("chat-1", busy.load(Ordering::SeqCst)).unwrap();
    assert!(gate.is_changing("chat-1"));
    drop(finish_move);
    assert!(!gate.is_changing("chat-1"));
}

/// ts: workspace-move ownership closes generation admission until the move settles
#[test]
fn workspace_move_ownership_closes_generation_admission_until_the_move_settles() {
    let gate = ChatWorkspaceMutationGate::default();
    let finish_move = gate.try_begin("chat-1", false).unwrap();
    assert!(gate.is_changing("chat-1"));
    assert!(gate.try_begin("chat-1", false).is_none());
    assert!(!gate.is_changing("chat-2"));
    drop(finish_move);
    assert!(!gate.is_changing("chat-1"));
}
