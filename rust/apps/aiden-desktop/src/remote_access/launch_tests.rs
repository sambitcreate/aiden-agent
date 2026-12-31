//! Aiden opens while Tailscale's command line has not answered.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, Platform, SystemClock};
use aiden_feature_settings::remote_access::RemoteConnectionMode;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::TailscaleCommandRunner;
use aiden_testkit::TempRoot;

use crate::app::App;
use crate::app_proposals::tests::run_until;
use crate::launch::{bootstrap, launch_env, test_profile};

/// Answers once it may, or after four seconds.
struct Tailscale(Arc<AtomicBool>);

impl TailscaleCommandRunner for Tailscale {
    fn run(&self, _args: &[&str]) -> BoxFut<'_, Result<String, String>> {
        Box::pin(async {
            let held = async {
                while !self.0.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            drop(tokio::time::timeout(Duration::from_secs(4), held).await);
            Err("Tailscale is stopped.".to_owned())
        })
    }
}

fn app(dir: &Path, may_answer: &Arc<AtomicBool>) -> App {
    let paths = test_profile(dir);
    bootstrap(&paths).expect("bootstrap profile");
    let env = EnvSnapshot::from_pairs([("AIDEN_REMOTE_LOOPBACK_ONLY", "1")]);
    let app = App::new(paths, launch_env(&env, Platform::MacOs, (1280.0, 800.0)));
    app.services.remote.set_tailscale_for_tests(Arc::new(Tailscale(Arc::clone(may_answer))));
    app
}

#[test]
fn aiden_opens_without_waiting_for_remote_access_to_start() {
    let dir = TempRoot::new();
    let answers = Arc::new(AtomicBool::new(true));
    let mut first = app(dir.path(), &answers);
    first.start(Arc::new(|| {}));
    {
        let runtime = &first.services.background.as_ref().expect("the app started").runtime;
        let remote = &first.services.remote;
        remote.set_enabled(runtime, true).expect("Remote Access turns on");
        remote.set_connection_mode(runtime, RemoteConnectionMode::Both).expect("both connections");
        remote.stop_and_settle(runtime.handle());
    }
    drop(first);

    answers.store(false, Ordering::SeqCst);
    let mut again = app(dir.path(), &answers);
    let clock = SystemClock::new();
    let since = clock.monotonic();
    again.start(Arc::new(|| {}));
    let took = clock.monotonic() - since;
    eprintln!("window: opening Aiden with Remote Access on: {} ms", took.as_millis());
    assert!(took < Duration::from_secs(3), "the window waited {took:?} for Tailscale");
    let remote = Arc::clone(&again.services.remote);
    assert!(remote.loading(), "the page says that it is being read");
    assert!(!remote.snapshot().status.running);

    answers.store(true, Ordering::SeqCst);
    run_until(&mut again, |s| !s.services.remote.loading());
    assert!(remote.snapshot().status.running, "Remote Access serves again");

    // Quitting stops it, and nothing starts it again.
    let runtime = &again.services.background.as_ref().expect("the app started").runtime;
    remote.stop_and_settle(runtime.handle());
    assert!(remote.set_enabled(runtime, true).is_ok_and(|now| !now.status.running));
}
