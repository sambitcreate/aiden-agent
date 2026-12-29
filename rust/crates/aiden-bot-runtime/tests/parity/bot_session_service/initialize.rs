//! Who has the Bots when two Aidens share a profile (`initializeBotSessionRuntime` in
//! main/services/bot-runtime/bot-session-lifecycle-core.ts:88-124).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_session_service::BOTS_HELD_ELSEWHERE_MESSAGE;
use aiden_bot_runtime::profile_lock::{ProfileLockResult, acquire_bot_profile_lock};

use super::{Script, Setup, TOOL_RESULT_ENTRY_KIND, entry_kinds, faux_ref, kill_mid_stream, say, wait_for, wait_idle};

fn deferred() -> Setup {
    Setup::new(&Script::new(Vec::new())).hooks(|hooks| hooks.defer_profile_lock = true)
}

/// rust-only: while another Aiden has the Bots they are not this one's, and nothing of a Bot is removed.
/// It is told once, and they open as soon as the other one is gone
#[tokio::test(flavor = "multi_thread")]
async fn the_sessions_open_once_the_other_aiden_is_gone() {
    let profile = tempfile::tempdir().unwrap();
    let ProfileLockResult::Ok(other) = acquire_bot_profile_lock(&profile.path().join("bots")).unwrap() else {
        panic!("nobody has the profile")
    };
    let erased = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&erased);
    let service = deferred()
        .hooks(|hooks| {
            hooks.before_delete = Some(Arc::new(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }));
        })
        .open(profile.path());
    assert!(!service.has_sessions());
    assert_eq!(service.initialize().await.unwrap_err(), BOTS_HELD_ELSEWHERE_MESSAGE);
    service.delete_bot("bot:a").await.unwrap_err();
    assert_eq!(erased.load(Ordering::SeqCst), 0, "its files are the other Aiden's");
    assert!(!service.has_sessions());

    let told: Arc<Mutex<Vec<String>>> = Arc::default();
    let tells = Arc::clone(&told);
    let opening = tokio::spawn(service.initialize_when_free(move |error| tells.lock().unwrap().push(error.to_owned())));
    wait_for("the reason is told", async || !told.lock().unwrap().is_empty()).await;
    assert!(!service.has_sessions() && !opening.is_finished());
    other.release().unwrap();
    opening.await.unwrap().expect("the Bots open");
    assert!(service.has_sessions());
    assert_eq!(*told.lock().unwrap(), [BOTS_HELD_ELSEWHERE_MESSAGE]);
    assert_eq!(erased.load(Ordering::SeqCst), 1, "the deletion is finished now");
    service.shutdown().await.unwrap();
}

/// rust-only: a service that closes ends the wait, and the wait does not keep the service
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_service_does_not_wait_for_the_sessions() {
    let profile = tempfile::tempdir().unwrap();
    let ProfileLockResult::Ok(other) = acquire_bot_profile_lock(&profile.path().join("bots")).unwrap() else {
        panic!("nobody has the profile")
    };
    let service = deferred().open(profile.path());
    let opening = tokio::spawn(service.initialize_when_free(|_| {}));
    service.shutdown().await.unwrap();
    drop(service);
    assert!(opening.await.unwrap().is_none());
    other.release().unwrap();
}

/// rust-only: a turn resumed after a restart runs on the Bot's current model
#[tokio::test]
async fn resume_after_a_restart_binds_the_bots_current_model() {
    let profile = tempfile::tempdir().unwrap();
    kill_mid_stream(profile.path()).await;
    let faux = Script::new(vec![say("resumed")]);
    let service = Setup::new(&faux).open(profile.path());
    service.initialize().await.unwrap();
    assert!(service.resume_with_options("bot:killed", None, None).await.unwrap().resumed);
    wait_idle(&service, "bot:killed").await;
    assert_eq!(faux.requests.lock().unwrap()[0].model, Some(faux_ref()));
    assert!(!entry_kinds(&service, "bot:killed").await.contains(&TOOL_RESULT_ENTRY_KIND.to_owned()));
    service.shutdown().await.unwrap();
}
