//! An issue listener subscribes to the same service. No TS twin: Node has no lock to hold.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_bots::issues::service::{
    BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueRaise, BotIssueResumeResult, BotIssueService,
    BotIssueServiceActions, BotIssueServiceDeps,
};
use aiden_bots::issues::store::{BotIssueAction, BotIssueKind, BotIssueStore};

struct Quiet;

impl BotIssueDeliveryFunnel for Quiet {
    fn deliver(&self, _input: BotIssueDeliveryInput) -> Result<String, String> {
        Ok("sent".into())
    }
}

#[test]
fn a_listener_may_subscribe_while_it_is_told_of_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().to_path_buf();
    let issues = BotIssueService::new(BotIssueServiceDeps {
        store: BotIssueStore::new(Arc::new(move || profile.clone())),
        append_entry: Arc::new(|_, _, _| Ok(())),
        funnel: Arc::new(Quiet),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Resumed)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 1_000),
        on_error: None,
    });
    let heard = Arc::new(AtomicUsize::new(0));
    let (service, count) = (issues.clone(), Arc::clone(&heard));
    let _off = issues.on_change(move |_| {
        // A card that opens on this change follows the issues too, and closes again at once.
        service.on_change(|_| {})();
        count.fetch_add(1, Ordering::SeqCst);
    });
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let raised = issues.raise(&BotIssueRaise {
            bot_id: "bot:ada".into(),
            kind: BotIssueKind::RoutineFailed,
            dedupe_key: "routine:r1:failed".into(),
            title: "Ada could not finish".into(),
            body: "The model was unavailable.".into(),
            routine_id: Some("r1".into()),
            access: None,
            actions: vec![BotIssueAction::StopRun],
            quiet: false,
        });
        drop(done.send(raised.map(|_| ())));
    });
    wait.recv_timeout(Duration::from_secs(5)).expect("raising an issue hangs").unwrap();
    assert_eq!(heard.load(Ordering::SeqCst), 1);
}
