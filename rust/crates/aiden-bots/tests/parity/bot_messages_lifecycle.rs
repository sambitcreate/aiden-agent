//! port-of: main/services/bot-messages/lifecycle.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::messages::approvals::BotApprovalRegistry;
use aiden_bots::messages::courier::{
    BotMessageCourier, BotMessageCourierApi, BotMessageCourierDeps, BotMessagePost, BotMessagePostResult,
    BotMessageRefusal, BotMessageTarget, BotMessageTimer, BotMessageWaitWindow,
};
use aiden_bots::messages::ledger::{BotMessageLedgerOptions, create_bot_message_ledger};
use aiden_bots::messages::lifecycle::{BotMessageLifecycle, BotMessageLifecycleOptions};
use aiden_bots::messages::sessions::{
    BotMessageSessions, BotSendInput, BotSendResult, BotSessionError, BotSessionState,
};
use aiden_core::{IdSource, SequentialIds};
use aiden_json::Value;

struct FakeCourier {
    posts: Arc<AtomicUsize>,
    disposed: Arc<AtomicUsize>,
    forgotten: Arc<Mutex<Vec<String>>>,
    delivery: &'static str,
}

impl BotMessageCourierApi for FakeCourier {
    fn post(&self, _input: BotMessagePost) -> BotMessagePostResult {
        self.posts.fetch_add(1, Ordering::SeqCst);
        BotMessagePostResult::Sent {
            delivery_id: self.delivery.to_owned(),
            to: BotMessageTarget { id: "B".to_owned(), name: "B".to_owned() },
        }
    }

    fn start(&self) -> Result<(), String> {
        Ok(())
    }

    fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.forgotten.lock().unwrap().push(bot_id.to_owned());
        Ok(())
    }

    fn announce_waiting(
        &self,
        _bot_id: &str,
        _ids: &[Option<String>],
        _summary: &str,
        _wait_id: &str,
    ) -> Result<Option<BotMessageWaitWindow>, String> {
        Ok(None)
    }

    fn dispose(&self) {
        self.disposed.fetch_add(1, Ordering::SeqCst);
    }
}

fn input(delivery_id: &str) -> BotMessagePost {
    BotMessagePost::new("A", "B", "hello", delivery_id)
}

/// ts: late tools cannot recreate messaging during quit; only explicit start reopens it
#[test]
fn late_tools_cannot_recreate_messaging_during_quit_only_explicit_start_reopens_it() {
    let factories = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let disposed = Arc::new(AtomicUsize::new(0));
    let service = {
        let factories = Arc::clone(&factories);
        let posts = Arc::clone(&posts);
        let disposed = Arc::clone(&disposed);
        BotMessageLifecycle::new(BotMessageLifecycleOptions {
            create: Arc::new(move || {
                factories.fetch_add(1, Ordering::SeqCst);
                Arc::new(FakeCourier {
                    posts: Arc::clone(&posts),
                    disposed: Arc::clone(&disposed),
                    forgotten: Arc::new(Mutex::new(Vec::new())),
                    delivery: "id",
                })
            }),
            report: Arc::new(|_error| panic!("unexpected startup failure")),
        })
    };
    service.start();
    service.dispose();
    assert_eq!(
        service.post(input("id")),
        BotMessagePostResult::Refused {
            code: BotMessageRefusal::Unavailable,
            message: "Bot messaging is shut down.".to_owned(),
            retry_after: None,
            bots: None,
        }
    );
    assert_eq!(factories.load(Ordering::SeqCst), 1);
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    assert_eq!(service.announce_waiting("B", &[None], "Person's action", "person").expect("person"), None);
    let error = service
        .announce_waiting("B", &[Some("bot:malformed".to_owned())], "Bot action", "bot")
        .expect_err("authoritative bot action");
    assert!(error.contains("shut down"), "{error}");
    assert_eq!(service.post(input("id")).status(), "refused");
    service.start();
    assert_eq!(service.post(input("id")).status(), "sent");
    assert_eq!(factories.load(Ordering::SeqCst), 2);
    assert_eq!(disposed.load(Ordering::SeqCst), 1);
    service.dispose();
}

struct PanickingSessions;

impl BotMessageSessions for PanickingSessions {
    fn ready(&self) -> bool {
        true
    }

    fn send(&self, _bot_id: &str, _input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        panic!("startup must not call a session")
    }
    fn state(&self, _bot_id: &str) -> BotSessionState {
        panic!("startup must not call a session")
    }
    fn submission_for_request(&self, _bot_id: &str, _request_id: &str) -> Option<String> {
        panic!("startup must not call a session")
    }
    fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _done: aiden_bots::messages::sessions::BotReplyWait,
    ) -> Box<dyn FnOnce() + Send> {
        panic!("startup must not call a session")
    }
    fn mark_silent(&self, _bot_id: &str, _submission_id: &str) {
        panic!("startup must not call a session")
    }
    fn append_entry(&self, _bot_id: &str, _kind: &str, _data: Value) -> Result<(), String> {
        panic!("startup must not call a session")
    }
    fn await_message_task_settlement(
        &self,
        _bot_id: &str,
        _task_id: &str,
        _done: aiden_bots::messages::sessions::BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        panic!("startup must not call a session")
    }
}

/// ts: corrupt messaging storage is reported without rejecting Bot startup or altering evidence
#[test]
fn corrupt_messaging_storage_is_reported_without_rejecting_bot_startup_or_altering_evidence() {
    let temp = tempfile::tempdir().expect("temp dir");
    let file = temp.path().join("bot-messages.json");
    std::fs::write(&file, "broken").expect("write");
    let reports: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let reports_for_lifecycle = Arc::clone(&reports);
    let ids = Arc::new(SequentialIds::new(1, 0));
    let service = {
        let file = file.clone();
        BotMessageLifecycle::new(BotMessageLifecycleOptions {
            create: Arc::new(move || {
                let ledger = create_bot_message_ledger(BotMessageLedgerOptions::new(
                    {
                        let file = file.clone();
                        move || file.clone()
                    },
                    || 1_000,
                ));
                Arc::new(BotMessageCourier::new(BotMessageCourierDeps {
                    ledger,
                    sessions: Arc::new(PanickingSessions),
                    roster: Arc::new(|| Ok(Vec::new())),
                    bot_exists: None,
                    enabled: Arc::new(|| true),
                    approvals: Arc::new(BotApprovalRegistry::new()),
                    on_state_change: Arc::new(|_listener| Box::new(|| {})),
                    deliver: None,
                    now: Arc::new(|| 1_000),
                    set_timer: Arc::new(|_callback: Box<dyn FnOnce() + Send>, _ms: i64| -> BotMessageTimer {
                        panic!("corrupt ledger has no work to schedule")
                    }),
                    report: None,
                }))
            }),
            report: Arc::new(move |error: &str| reports_for_lifecycle.lock().unwrap().push(error.to_owned())),
        })
    };
    service.start();
    assert_eq!(reports.lock().unwrap().len(), 1);
    let delivery_id = ids.uuid();
    let result = service.post(BotMessagePost::new("A", "B", "hello", delivery_id));
    assert_eq!(result.status(), "refused");
    if let BotMessagePostResult::Refused { code, message, .. } = &result {
        assert_eq!(*code, BotMessageRefusal::Unavailable);
        assert!(message.contains("bot-messages.json"), "{message}");
    }
    assert_eq!(std::fs::read_to_string(&file).expect("read"), "broken");
    service.dispose();
}

/// ts: disposing before start fences post and forgetBot without instantiating the courier until start()
#[test]
fn disposing_before_start_fences_post_and_forget_bot_without_instantiating_the_courier_until_start() {
    let factories = Arc::new(AtomicUsize::new(0));
    let forgotten: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let service = {
        let factories = Arc::clone(&factories);
        let forgotten = Arc::clone(&forgotten);
        BotMessageLifecycle::new(BotMessageLifecycleOptions {
            create: Arc::new(move || {
                factories.fetch_add(1, Ordering::SeqCst);
                Arc::new(FakeCourier {
                    posts: Arc::new(AtomicUsize::new(0)),
                    disposed: Arc::new(AtomicUsize::new(0)),
                    forgotten: Arc::clone(&forgotten),
                    delivery: "d1",
                })
            }),
            report: Arc::new(|_error| panic!("unexpected startup failure")),
        })
    };
    service.dispose();
    assert_eq!(factories.load(Ordering::SeqCst), 0);
    let refused = service.post(input("d1"));
    assert_eq!(refused.status(), "refused");
    let error = service.forget_bot("A").expect_err("closed lifecycle");
    assert!(error.contains("shut down"), "{error}");
    assert_eq!(factories.load(Ordering::SeqCst), 0, "closed lifecycle must never construct the courier lazily");

    service.start();
    service.forget_bot("A").expect("forget");
    assert_eq!(factories.load(Ordering::SeqCst), 1);
    assert_eq!(*forgotten.lock().unwrap(), vec!["A".to_owned()]);
    service.dispose();
}
