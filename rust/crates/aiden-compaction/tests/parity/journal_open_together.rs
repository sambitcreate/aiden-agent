//! Two readers that open one chat's journal together get the same journal
//! (`opening: Map<string, Promise>`, `pi-compaction-session-store.ts:1792`, `:2080`).

use std::sync::{Arc, Barrier};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::SessionPort;
use aiden_compaction::PersistentSessions;
use aiden_core::{FakeClock, SequentialIds};

const READERS: usize = 4;

/// The window reads a chat's context as it opens it, while a phone starts a turn there.
#[test]
fn a_journal_opened_by_several_readers_at_once_is_one_journal() {
    for round in 0..40 {
        let root = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::new(1_767_225_600_000));
        let sessions = PersistentSessions::new(root.path(), clock, Arc::new(SequentialIds::new(1, 1)));
        let together = Barrier::new(READERS);
        let seed = || vec![AgentMessage::user_text("Saved before.", 1.0)];
        let opened: Vec<Arc<dyn SessionPort>> = std::thread::scope(|scope| {
            let readers: Vec<_> = (0..READERS)
                .map(|_| {
                    scope.spawn(|| {
                        together.wait();
                        sessions.open("chat-1", seed())
                    })
                })
                .collect();
            readers
                .into_iter()
                .map(|reader| reader.join().unwrap().unwrap_or_else(|error| panic!("round {round}: {error}")))
                .collect()
        });
        assert!(opened.iter().all(|one| Arc::ptr_eq(one, &opened[0])), "round {round}: one journal, one handle");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let saved = runtime.block_on(opened[0].build_context()).unwrap().messages.len();
        assert_eq!(saved, 1, "round {round}: the history is seeded once");
    }
}
