//! A committed quit closes the session service.
//!
//! port-of: main/services/bot-runtime/bot-session-lifecycle-core.test.ts

use super::{Script, Setup, input, say};

/// ts: committed process quit fence refuses botSessionRuntime and initializeBotSessionRuntime before shutdown runs
/// rust-only: main's `bot-session-lifecycle-core.ts` closes with the app's quit fence, before the
/// session runtime's own shutdown.
#[tokio::test]
async fn a_committed_quit_refuses_new_messages_and_deletes_before_the_service_closes() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("never")]);
    let service = Setup::new(&faux).open(profile.path());
    let quit = aiden_core::QuitFence::new();
    service.attach_quit_fence(quit.clone());
    quit.commit();
    let refused = service.send("bot:a", input("hello", "desk-1")).await.unwrap_err();
    assert_eq!(refused, "The Bot runtime is shutting down.");
    assert_eq!(service.delete_bot("bot:a").await.unwrap_err(), "The Bot runtime is shutting down.");
    assert_eq!(faux.calls(), 0);
    service.shutdown().await.unwrap();
}
