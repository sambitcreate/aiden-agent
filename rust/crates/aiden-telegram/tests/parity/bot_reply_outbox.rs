//! port-of: main/services/telegram/bot-reply-outbox.test.ts

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_telegram::bot_reply_outbox::{
    AdmitError, AdmitResult, BotReplyOutcome, BotReplyRow, BotReplyRowState, BotSessionPort, BotSessionSendError,
    BotSessionSendInput, BotSessionSendResult, BotSessionStateKind, BotWhenBusy, MAY_BE_DUPLICATE_PREFIX,
    OutboxPublicationFence, TelegramBotIngress, TelegramBotIngressHost, TelegramBotMessage, TelegramBotReply,
    TelegramBotRoutineDelivery, telegram_bot_paused_line, telegram_bot_request_id,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct UntouchedSession {
    sends: AtomicUsize,
    awaits: AtomicUsize,
}

impl UntouchedSession {
    fn new() -> Arc<Self> {
        Arc::new(Self { sends: AtomicUsize::new(0), awaits: AtomicUsize::new(0) })
    }
}

#[async_trait]
impl BotSessionPort for UntouchedSession {
    async fn send(
        &self,
        _bot_id: &str,
        _input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Err(BotSessionSendError::Other("recovery must not resubmit".to_owned()))
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        self.awaits.fetch_add(1, Ordering::SeqCst);
        Err("recovery must not regenerate".to_owned())
    }
}

struct RecordingHost {
    delivered: Mutex<Vec<TelegramBotReply>>,
    fail_first: AtomicBool,
    fail_all: AtomicBool,
    routine_enabled: Arc<dyn Fn(&BotReplyRow) -> bool + Send + Sync>,
    bot_name: Option<String>,
    /// Every call to `deliver`, including the refused ones.
    attempts: AtomicUsize,
    errors: Mutex<Vec<(String, String)>>,
}

impl RecordingHost {
    fn new() -> Arc<Self> {
        Arc::new(Self::plain())
    }

    fn plain() -> Self {
        Self {
            delivered: Mutex::new(Vec::new()),
            fail_first: AtomicBool::new(false),
            fail_all: AtomicBool::new(false),
            routine_enabled: Arc::new(|_| true),
            bot_name: None,
            attempts: AtomicUsize::new(0),
            errors: Mutex::new(Vec::new()),
        }
    }

    fn texts(&self) -> Vec<String> {
        self.delivered.lock().unwrap().iter().map(|reply| reply.text.clone()).collect()
    }
}

fn plain_reply(text: &str) -> TelegramBotReply {
    TelegramBotReply {
        bot_id: None,
        bot_incarnation: None,
        chat_id: 7,
        thread_id: None,
        owner_user_id: 7,
        text: text.into(),
    }
}

async fn states(ingress: &TelegramBotIngress) -> Vec<BotReplyRowState> {
    ingress.rows().await.unwrap().iter().map(|row| row.state).collect()
}

#[async_trait]
impl TelegramBotIngressHost for RecordingHost {
    async fn deliver(&self, reply: TelegramBotReply) -> Result<(), String> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_all.load(Ordering::SeqCst) {
            return Err("must not send".to_owned());
        }
        self.delivered.lock().unwrap().push(reply);
        if self.fail_first.swap(false, Ordering::SeqCst) {
            return Err("connection reset after the first chunk".to_owned());
        }
        Ok(())
    }

    async fn routine_target_enabled(&self, row: &BotReplyRow) -> bool {
        (self.routine_enabled)(row)
    }

    async fn bot_name(&self, _bot_id: &str) -> Option<String> {
        self.bot_name.clone()
    }

    fn on_error(&self, message: &str, cause: &str) {
        self.errors.lock().unwrap().push((message.to_owned(), cause.to_owned()));
    }
}

fn seed(file: &Path, rows: Vec<Value>) {
    let full: Vec<Value> = rows
        .into_iter()
        .enumerate()
        .map(|(index, mut row)| {
            let obj = row.as_object_mut().unwrap();
            obj.entry("requestId").or_insert_with(|| json!(format!("tg:bot:a:7:0:{index}")));
            obj.entry("botId").or_insert_with(|| json!("bot:a"));
            obj.entry("submissionId").or_insert_with(|| json!((index + 10).to_string()));
            obj.entry("chatId").or_insert_with(|| json!(7));
            obj.entry("ownerUserId").or_insert_with(|| json!(7));
            obj.entry("updatedAt").or_insert_with(|| json!(1));
            row
        })
        .collect();
    fs::write(file, serde_json::to_string(&json!({ "version": 1, "rows": full })).unwrap()).unwrap();
}

fn sample_routine() -> TelegramBotRoutineDelivery {
    TelegramBotRoutineDelivery {
        bot_incarnation: None,
        publication: None,
        bot_id: "bot:a".into(),
        request_id: "routine:task-1:1800000000000".into(),
        routine_name: "Morning *brief*".into(),
        text: "Your first meeting is at 9:30.".into(),
        chat_id: 7,
        thread_id: None,
        owner_user_id: 7,
    }
}

/// ts: the request id names the Bot, chat, thread and message
#[test]
fn request_id_names_bot_chat_thread_and_message() {
    assert_eq!(telegram_bot_request_id("bot:a", 42, Some(9), Some(1001), None).unwrap(), "tg:bot:a:42:9:1001");
    assert_eq!(telegram_bot_request_id("bot:a", 42, None, Some(1001), None).unwrap(), "tg:bot:a:42:0:1001");
    assert_eq!(
        telegram_bot_request_id("bot:a", 42, Some(9), None, Some("cbq-77")).unwrap(),
        "tg:bot:a:42:9:cbq:cbq-77"
    );
    assert!(
        telegram_bot_request_id("bot:a", 42, None, Some(0), None)
            .unwrap_err()
            .contains("positive messageId or callbackQueryId")
    );
}

struct DedupingSession {
    received: Mutex<Vec<BotSessionSendInput>>,
    outcome: Mutex<BotReplyOutcome>,
}

#[async_trait]
impl BotSessionPort for DedupingSession {
    async fn send(
        &self,
        _bot_id: &str,
        input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        let mut list = self.received.lock().unwrap();
        let deduped = !list.is_empty();
        list.push(input);
        Ok(BotSessionSendResult { submission_id: "901".into(), deduped })
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        Ok(self.outcome.lock().unwrap().clone())
    }
}

/// ts: busy follow-up mode and callback-query identities are forwarded and recovered across unrecorded outbox failures
#[tokio::test]
async fn busy_follow_up_and_callback_query_identities_forwarded_and_recovered() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let session = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Completed { text: "Callback reply.".into() }),
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file.clone(), session.clone(), host.clone(), None);

    let msg = TelegramBotMessage {
        bot_id: "bot:a".into(),
        chat_id: 7,
        thread_id: Some(3),
        message_id: Some(44),
        callback_query_id: Some("query-abc".into()),
        owner_user_id: 7,
        text: "Ship it".into(),
        when_busy: Some(BotWhenBusy::FollowUp),
        attachments: Vec::new(),
    };

    assert!(ingress.rows().await.unwrap().is_empty());
    fs::create_dir(&file).unwrap();
    assert!(matches!(ingress.admit(msg.clone()).await, Err(AdmitError::AdmittedUnrecorded(_))));
    fs::remove_dir_all(&file).unwrap();

    let replayed = ingress.admit(msg).await.unwrap();
    assert_eq!(replayed, AdmitResult { request_id: "tg:bot:a:7:3:cbq:query-abc".into(), deduped: true, paused: false });
    ingress.idle().await;
    let input = BotSessionSendInput {
        text: "Ship it".into(),
        request_id: "tg:bot:a:7:3:cbq:query-abc".into(),
        when_busy: Some(BotWhenBusy::FollowUp),
        attachments: Vec::new(),
    };
    assert_eq!(*session.received.lock().unwrap(), vec![input.clone(), input]);
    assert_eq!(
        *host.delivered.lock().unwrap(),
        vec![TelegramBotReply {
            bot_id: None,
            bot_incarnation: None,
            chat_id: 7,
            thread_id: Some(3),
            owner_user_id: 7,
            text: "Callback reply.".into(),
        }]
    );
    ingress.stop();
}

/// ts: a redelivered Telegram update makes one submission and one reply
#[tokio::test]
async fn redelivered_telegram_update_makes_one_submission_and_one_reply() {
    let dir = TempDir::new().unwrap();
    let session = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Completed { text: "Here you go.".into() }),
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), session.clone(), host.clone(), None);

    let msg = TelegramBotMessage {
        bot_id: "bot:a".into(),
        chat_id: 7,
        thread_id: None,
        message_id: Some(55),
        callback_query_id: None,
        owner_user_id: 7,
        text: "plan dinner".into(),
        when_busy: None,
        attachments: Vec::new(),
    };
    let first = ingress.admit(msg.clone()).await.unwrap();
    let second = ingress.admit(msg).await.unwrap();
    assert!(!first.deduped);
    assert!(second.deduped);
    ingress.idle().await;
    assert_eq!(session.received.lock().unwrap().len(), 1);
    assert_eq!(
        *host.delivered.lock().unwrap(),
        vec![TelegramBotReply {
            bot_id: None,
            bot_incarnation: None,
            chat_id: 7,
            thread_id: None,
            owner_user_id: 7,
            text: "Here you go.".into(),
        }]
    );
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
    ingress.stop();
}

struct FailingSendSession(BotSessionSendError);

#[async_trait]
impl BotSessionPort for FailingSendSession {
    async fn send(
        &self,
        _bot_id: &str,
        _input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        Err(self.0.clone())
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        Ok(BotReplyOutcome::Interrupted { settled: false })
    }
}

/// ts: admission that fails leaves no outbox row, so the update is retried
#[tokio::test]
async fn admission_that_fails_leaves_no_outbox_row() {
    let dir = TempDir::new().unwrap();
    let session =
        Arc::new(FailingSendSession(BotSessionSendError::Other("Bots are open in another Aiden window.".into())));
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), session, host.clone(), None);
    let err = ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(1),
            callback_query_id: None,
            owner_user_id: 7,
            text: "hi".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("another Aiden window"));
    assert!(ingress.rows().await.unwrap().is_empty());
    ingress.idle().await;
    assert_eq!(host.attempts.load(Ordering::SeqCst), 0, "nothing to deliver");
}

/// ts: an admission whose outbox write fails is retried from what is on disk, so the reply still arrives
#[tokio::test]
async fn admission_whose_outbox_write_fails_is_retried_from_disk() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let session = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Completed { text: "Here you go.".into() }),
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file.clone(), session, host.clone(), None);

    let msg = TelegramBotMessage {
        bot_id: "bot:a".into(),
        chat_id: 7,
        thread_id: None,
        message_id: Some(55),
        callback_query_id: None,
        owner_user_id: 7,
        text: "plan dinner".into(),
        when_busy: None,
        attachments: Vec::new(),
    };
    assert!(ingress.rows().await.unwrap().is_empty());
    fs::create_dir(&file).unwrap();
    assert!(matches!(ingress.admit(msg.clone()).await, Err(AdmitError::AdmittedUnrecorded(_))));
    fs::remove_dir_all(&file).unwrap();
    assert!(ingress.rows().await.unwrap().is_empty(), "the cache does not report a row that never reached disk");

    ingress.admit(msg).await.unwrap();
    ingress.idle().await;
    assert_eq!(*host.delivered.lock().unwrap(), vec![plain_reply("Here you go.")]);
    let durable: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let durable: Vec<BotReplyRow> = serde_json::from_value(durable["rows"].clone()).unwrap();
    let request_id = telegram_bot_request_id("bot:a", 7, None, Some(55), None).unwrap();
    assert_eq!(
        durable.iter().map(|row| (row.request_id.clone(), row.state)).collect::<Vec<_>>(),
        vec![(request_id, BotReplyRowState::Sent)]
    );
    assert_eq!(ingress.rows().await.unwrap(), durable);
    ingress.stop();
}

struct CountingAwaitSession {
    waits: AtomicUsize,
    outcome: BotReplyOutcome,
}

#[async_trait]
impl BotSessionPort for CountingAwaitSession {
    async fn send(
        &self,
        _bot_id: &str,
        _input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        Err(BotSessionSendError::Other("a known row is not resubmitted".into()))
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        self.waits.fetch_add(1, Ordering::SeqCst);
        Ok(self.outcome.clone())
    }
}

/// ts: a deduped admission of a durable row nobody is waiting on starts waiting for its reply
#[tokio::test]
async fn deduped_admission_of_durable_row_nobody_is_waiting_on_starts_waiting() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let req_id = telegram_bot_request_id("bot:a", 7, None, Some(1), None).unwrap();
    seed(&file, vec![json!({ "requestId": req_id, "state": "awaiting", "submissionId": "5" })]);
    let session = Arc::new(CountingAwaitSession {
        waits: AtomicUsize::new(0),
        outcome: BotReplyOutcome::Completed { text: "Hello.".into() },
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file, session.clone(), host.clone(), None);
    let res = ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(1),
            callback_query_id: None,
            owner_user_id: 7,
            text: "hi".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(res, AdmitResult { request_id: req_id, deduped: true, paused: false });
    ingress.idle().await;
    assert_eq!(session.waits.load(Ordering::SeqCst), 1);
    assert_eq!(host.texts(), vec!["Hello."]);
    assert_eq!(states(&ingress).await, vec![BotReplyRowState::Sent]);
    ingress.stop();
}

/// ts: a reply saved before a crash is delivered on restart without regenerating it
#[tokio::test]
async fn reply_saved_before_crash_is_delivered_on_restart_without_regenerating() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "pending", "text": "Saved answer." })]);
    let session = UntouchedSession::new();
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file, session.clone(), host.clone(), None);
    ingress.recover().await.unwrap();
    ingress.idle().await;
    assert_eq!(*host.delivered.lock().unwrap(), vec![plain_reply("Saved answer.")]);
    assert_eq!(session.sends.load(Ordering::SeqCst), 0);
    assert_eq!(session.awaits.load(Ordering::SeqCst), 0);
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
}

/// ts: a send cut off by a crash is redelivered once, labelled as a possible duplicate
#[tokio::test]
async fn send_cut_off_by_crash_is_redelivered_once_labelled_as_duplicate() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "sending", "text": "Half sent." })]);
    let host = RecordingHost::new();
    let first = TelegramBotIngress::new(file.clone(), UntouchedSession::new(), host.clone(), None);
    first.recover().await.unwrap();
    first.idle().await;

    let second = TelegramBotIngress::new(file, UntouchedSession::new(), host.clone(), None);
    second.recover().await.unwrap();
    second.idle().await;
    let texts: Vec<String> = host.delivered.lock().unwrap().iter().map(|r| r.text.clone()).collect();
    assert_eq!(texts, vec![format!("{MAY_BE_DUPLICATE_PREFIX} Half sent.")]);
}

/// ts: a redelivery that was itself cut off is not sent a third time
#[tokio::test]
async fn redelivery_cut_off_is_not_sent_a_third_time() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "sending", "text": "Again?", "redelivered": true })]);
    let host = RecordingHost::new();
    host.fail_all.store(true, Ordering::SeqCst);
    let ingress = TelegramBotIngress::new(file, UntouchedSession::new(), host.clone(), None);
    ingress.recover().await.unwrap();
    ingress.idle().await;
    assert_eq!(host.attempts.load(Ordering::SeqCst), 0, "must not resend");
    assert_eq!(states(&ingress).await, vec![BotReplyRowState::Failed]);
}

/// ts: a send that fails mid-way is retried once with the duplicate label
#[tokio::test]
async fn send_that_fails_midway_is_retried_once_with_duplicate_label() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let session = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Completed { text: "Long answer.".into() }),
    });
    let host = RecordingHost::new();
    host.fail_first.store(true, Ordering::SeqCst);
    let ingress = TelegramBotIngress::new(file, session, host.clone(), None);
    ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(3),
            callback_query_id: None,
            owner_user_id: 7,
            text: "go".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    ingress.idle().await;
    let attempts: Vec<String> = host.delivered.lock().unwrap().iter().map(|r| r.text.clone()).collect();
    assert_eq!(attempts, vec!["Long answer.".to_owned(), format!("{MAY_BE_DUPLICATE_PREFIX} Long answer.")]);
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
}

struct GatedAwaitSession {
    gate: Arc<Notify>,
    released: Arc<AtomicBool>,
    outcome: Mutex<BotReplyOutcome>,
    waits: AtomicUsize,
}

#[async_trait]
impl BotSessionPort for GatedAwaitSession {
    async fn send(
        &self,
        _bot_id: &str,
        _input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        Ok(BotSessionSendResult { submission_id: "77".into(), deduped: false })
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        self.waits.fetch_add(1, Ordering::SeqCst);
        if !self.released.load(Ordering::SeqCst) {
            self.gate.notified().await;
        }
        Ok(self.outcome.lock().unwrap().clone())
    }
}

/// ts: recovery working from an old row list cannot deliver a reply that was already sent
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_working_from_old_row_list_cannot_deliver_already_sent_reply() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let req_id = telegram_bot_request_id("bot:a", 7, None, Some(900), None).unwrap();
    // Each spent redelivery costs recovery one write; the first one holds recovery
    // (already working from its old row list) until the reply has gone out.
    let mut rows: Vec<Value> =
        (0..12).map(|_| json!({ "state": "sending", "text": "Spent", "redelivered": true })).collect();
    rows.push(json!({ "requestId": req_id, "state": "awaiting", "submissionId": "77" }));
    seed(&file, rows);

    let gate = Arc::new(Notify::new());
    let session = Arc::new(GatedAwaitSession {
        gate: Arc::clone(&gate),
        released: Arc::new(AtomicBool::new(false)),
        outcome: Mutex::new(BotReplyOutcome::Completed { text: "Done.".into() }),
        waits: AtomicUsize::new(0),
    });
    let host = RecordingHost::new();
    let (released, clock_host, recovery_thread) =
        (Arc::clone(&session.released), Arc::clone(&host), Arc::new(Mutex::new(None)));
    let holder = Arc::clone(&recovery_thread);
    let now = Arc::new(move || {
        if *holder.lock().unwrap() == Some(std::thread::current().id()) && !released.swap(true, Ordering::SeqCst) {
            gate.notify_one();
            for _ in 0..10_000 {
                if clock_host.attempts.load(Ordering::SeqCst) != 0 {
                    break;
                }
                std::thread::park_timeout(Duration::from_millis(1));
            }
        }
        1
    });
    let ingress = TelegramBotIngress::new(file, session.clone(), host.clone(), Some(now));
    ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(900),
            callback_query_id: None,
            owner_user_id: 7,
            text: "Hi".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    while session.waits.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    // Recovery runs on a blocking thread of its own, so holding its clock does not hold the delivery.
    let recovering = ingress.clone();
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        *recovery_thread.lock().unwrap() = Some(std::thread::current().id());
        runtime.block_on(recovering.recover())
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(host.texts(), vec!["Done."], "the reply went out while recovery was held");
    ingress.idle().await;
    assert_eq!(host.texts(), vec!["Done."]);
    assert_eq!(ingress.rows().await.unwrap().last().unwrap().state, BotReplyRowState::Sent);
}

/// ts: a turn interrupted by a quit is delivered once after an explicit Resume, across restarts
#[tokio::test]
async fn turn_interrupted_by_quit_delivered_once_after_explicit_resume_across_restarts() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let host = RecordingHost::new();

    // Run 1: turn is interrupted by quit -> row becomes `interrupted`.
    let session1 = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Interrupted { settled: false }),
    });
    let first = TelegramBotIngress::new(file.clone(), session1, host.clone(), None);
    first
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(91),
            callback_query_id: None,
            owner_user_id: 7,
            text: "plan the week".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    first.idle().await;
    assert_eq!(first.rows().await.unwrap()[0].state, BotReplyRowState::Interrupted);
    first.stop();

    // Run 2: restart without Resume leaves paused turn alone and delivers nothing.
    let session2 = Arc::new(CountingAwaitSession {
        waits: AtomicUsize::new(0),
        outcome: BotReplyOutcome::Interrupted { settled: false },
    });
    let second = TelegramBotIngress::new(file.clone(), session2, host.clone(), None);
    second.recover().await.unwrap();
    second.idle().await;
    assert!(host.delivered.lock().unwrap().is_empty());
    second.stop();

    // Run 3: Resume fires bot_state_changed(Running) -> delivers once.
    let session3 = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Interrupted { settled: false }),
    });
    let third = TelegramBotIngress::new(file.clone(), session3.clone(), host.clone(), None);
    third.recover().await.unwrap();
    third.idle().await;
    assert!(host.delivered.lock().unwrap().is_empty());

    *session3.outcome.lock().unwrap() = BotReplyOutcome::Completed { text: "resumed Telegram answer".into() };
    third.bot_state_changed("bot:a", BotSessionStateKind::Running);
    third.idle().await;
    assert_eq!(third.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
    assert_eq!(host.delivered.lock().unwrap().len(), 1);
    assert_eq!(host.delivered.lock().unwrap()[0].text, "resumed Telegram answer");
    third.stop();

    // Run 4: next restart does not send again.
    let fourth = TelegramBotIngress::new(file, UntouchedSession::new(), host.clone(), None);
    fourth.recover().await.unwrap();
    fourth.idle().await;
    assert_eq!(host.delivered.lock().unwrap().len(), 1);
    fourth.stop();
}

/// ts: a Resume that lands while startup recovery is still settling its paused observation is delivered once
#[tokio::test]
async fn resume_landing_while_startup_recovery_is_settling_delivered_once() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "interrupted", "submissionId": "10" })]);

    let first_entered = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    struct TwoPhaseSession {
        waits: AtomicUsize,
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }
    #[async_trait]
    impl BotSessionPort for TwoPhaseSession {
        async fn send(
            &self,
            _bot_id: &str,
            _input: BotSessionSendInput,
        ) -> Result<BotSessionSendResult, BotSessionSendError> {
            unreachable!()
        }
        async fn await_reply(
            &self,
            _bot_id: &str,
            _submission_id: &str,
            _cancel: CancellationToken,
        ) -> Result<BotReplyOutcome, String> {
            let n = self.waits.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(BotReplyOutcome::Interrupted { settled: false })
            } else {
                Ok(BotReplyOutcome::Completed { text: "resumed answer".into() })
            }
        }
    }

    let session = Arc::new(TwoPhaseSession {
        waits: AtomicUsize::new(0),
        entered: Arc::clone(&first_entered),
        release: Arc::clone(&release_first),
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file, session, host.clone(), None);

    ingress.recover().await.unwrap();
    first_entered.notified().await;

    // Resume arrives while the first recovery wait is still in flight!
    ingress.bot_state_changed("bot:a", BotSessionStateKind::Idle);
    tokio::time::sleep(Duration::from_millis(15)).await;
    release_first.notify_one();

    ingress.idle().await;
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
    assert_eq!(host.delivered.lock().unwrap().len(), 1);
    assert_eq!(host.delivered.lock().unwrap()[0].text, "resumed answer");
    ingress.stop();
}

/// ts: a message to a paused Bot gets one fixed line, no row, and never reaches the Bot
#[tokio::test]
async fn message_to_paused_bot_gets_one_fixed_line_and_no_row() {
    let dir = TempDir::new().unwrap();
    let session = Arc::new(FailingSendSession(BotSessionSendError::PausedByPerson));
    let host = Arc::new(RecordingHost { bot_name: Some("Ada".into()), ..RecordingHost::plain() });
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), session, host.clone(), None);
    let admitted = ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: Some(3),
            message_id: Some(60),
            callback_query_id: None,
            owner_user_id: 7,
            text: "hi".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    ingress.idle().await;
    assert_eq!(admitted, AdmitResult { request_id: "tg:bot:a:7:3:60".into(), deduped: false, paused: true });
    assert_eq!(
        *host.delivered.lock().unwrap(),
        vec![TelegramBotReply {
            bot_id: None,
            bot_incarnation: None,
            chat_id: 7,
            thread_id: Some(3),
            owner_user_id: 7,
            text: "Ada is paused. Resume it in Aiden to continue.".into(),
        }]
    );
    assert!(ingress.rows().await.unwrap().is_empty());
    assert_eq!(telegram_bot_paused_line(None), "This Bot is paused. Resume it in Aiden to continue.");
    ingress.stop();
}

/// ts: a message to a Bot over its monthly spending limit gets the limit line and never reaches the Bot
#[tokio::test]
async fn message_to_bot_over_monthly_spending_limit_gets_limit_line() {
    let dir = TempDir::new().unwrap();
    let session = Arc::new(FailingSendSession(BotSessionSendError::SpendingLimit(
        "Ada reached its $20.00 spending limit for this month. Allow more to keep going.".into(),
    )));
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), session, host.clone(), None);
    ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(61),
            callback_query_id: None,
            owner_user_id: 7,
            text: "hi".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    ingress.idle().await;
    assert_eq!(
        *host.delivered.lock().unwrap(),
        vec![plain_reply("Ada reached its $20.00 spending limit for this month. Allow more to keep going.")]
    );
    assert!(ingress.rows().await.unwrap().is_empty());
    ingress.stop();
}

/// ts: a Telegram turn paused mid-reply is delivered once after unpause and Resume, not before
#[tokio::test]
async fn telegram_turn_paused_mid_reply_delivered_once_after_unpause_and_resume() {
    let dir = TempDir::new().unwrap();
    let session = Arc::new(DedupingSession {
        received: Mutex::new(Vec::new()),
        outcome: Mutex::new(BotReplyOutcome::Interrupted { settled: false }),
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), session.clone(), host.clone(), None);
    ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(61),
            callback_query_id: None,
            owner_user_id: 7,
            text: "write it all".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    ingress.idle().await;
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Interrupted);

    // Unpause (still interrupted) delivers nothing.
    ingress.bot_state_changed("bot:a", BotSessionStateKind::Interrupted);
    ingress.idle().await;
    assert!(host.delivered.lock().unwrap().is_empty());

    // Explicit Resume produces the answer once.
    *session.outcome.lock().unwrap() = BotReplyOutcome::Completed { text: "finished after the pause".into() };
    ingress.bot_state_changed("bot:a", BotSessionStateKind::Running);
    ingress.idle().await;
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
    assert_eq!(host.texts(), vec!["finished after the pause"]);
    ingress.stop();
}

/// ts: a turn the person dismissed is settled and never delivered
#[tokio::test]
async fn turn_dismissed_is_settled_and_never_delivered() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "interrupted", "submissionId": "10" })]);
    let session = Arc::new(CountingAwaitSession {
        waits: AtomicUsize::new(0),
        outcome: BotReplyOutcome::Interrupted { settled: true },
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file, session, host.clone(), None);
    ingress.recover().await.unwrap();
    ingress.idle().await;
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Dismissed);
    assert!(host.delivered.lock().unwrap().is_empty());
    ingress.stop();
}

/// ts: a routine result goes to the bound chat once, with the routine name in bold
#[tokio::test]
async fn routine_result_goes_to_bound_chat_once_with_routine_name_in_bold() {
    let dir = TempDir::new().unwrap();
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), UntouchedSession::new(), host.clone(), None);
    assert!(ingress.enqueue_routine_delivery(sample_routine()).await.unwrap());
    assert!(!ingress.enqueue_routine_delivery(sample_routine()).await.unwrap());
    ingress.idle().await;
    assert_eq!(
        *host.delivered.lock().unwrap(),
        vec![TelegramBotReply {
            bot_id: None,
            bot_incarnation: None,
            chat_id: 7,
            thread_id: None,
            owner_user_id: 7,
            text: "**Morning \\*brief\\***\n\nYour first meeting is at 9:30.".into(),
        }]
    );
    let rows = ingress.rows().await.unwrap();
    assert_eq!(rows[0].kind.as_deref(), Some("routine"));
    assert_eq!(rows[0].state, BotReplyRowState::Sent);
}

/// ts: startup recovery cannot send a newly queued routine result twice
#[tokio::test]
async fn startup_recovery_cannot_send_newly_queued_routine_result_twice() {
    let dir = TempDir::new().unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    struct GatedRoutineHost {
        started: Arc<Notify>,
        release: Arc<Notify>,
        released: AtomicBool,
        delivered: Mutex<Vec<TelegramBotReply>>,
    }
    #[async_trait]
    impl TelegramBotIngressHost for GatedRoutineHost {
        async fn deliver(&self, reply: TelegramBotReply) -> Result<(), String> {
            self.delivered.lock().unwrap().push(reply);
            Ok(())
        }
        async fn routine_target_enabled(&self, _row: &BotReplyRow) -> bool {
            self.started.notify_one();
            if !self.released.load(Ordering::SeqCst) {
                self.release.notified().await;
            }
            true
        }
    }
    let host = Arc::new(GatedRoutineHost {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        released: AtomicBool::new(false),
        delivered: Mutex::new(Vec::new()),
    });
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), UntouchedSession::new(), host.clone(), None);
    ingress.enqueue_routine_delivery(sample_routine()).await.unwrap();
    started.notified().await;
    ingress.recover().await.unwrap();
    host.released.store(true, Ordering::SeqCst);
    release.notify_waiters();
    ingress.idle().await;
    assert_eq!(host.delivered.lock().unwrap().len(), 1);
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
}

/// ts: a routine result cut off by a crash mid-send is redelivered once with the duplicate label
#[tokio::test]
async fn routine_result_cut_off_by_crash_redelivered_once_with_duplicate_label() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let started = Arc::new(Notify::new());
    struct HangingHost(Arc<Notify>);
    #[async_trait]
    impl TelegramBotIngressHost for HangingHost {
        async fn deliver(&self, _reply: TelegramBotReply) -> Result<(), String> {
            self.0.notify_one();
            std::future::pending().await
        }
        async fn routine_target_enabled(&self, _row: &BotReplyRow) -> bool {
            true
        }
    }
    let crashed = TelegramBotIngress::new(
        file.clone(),
        UntouchedSession::new(),
        Arc::new(HangingHost(Arc::clone(&started))),
        None,
    );
    crashed.enqueue_routine_delivery(sample_routine()).await.unwrap();
    started.notified().await;
    crashed.stop();

    let host = RecordingHost::new();
    let restarted = TelegramBotIngress::new(file, UntouchedSession::new(), host.clone(), None);
    restarted.recover().await.unwrap();
    restarted.idle().await;
    assert_eq!(
        host.texts(),
        vec![format!("{MAY_BE_DUPLICATE_PREFIX} **Morning \\*brief\\***\n\nYour first meeting is at 9:30.")]
    );
    assert_eq!(restarted.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
}

/// ts: a routine result for a binding switched off before the send is dropped unsent
#[tokio::test]
async fn routine_result_for_switched_off_binding_dropped_unsent() {
    let dir = TempDir::new().unwrap();
    let checked = Arc::new(Mutex::new(Vec::<(String, i64)>::new()));
    let checked_clone = Arc::clone(&checked);
    let host = Arc::new(RecordingHost {
        fail_all: AtomicBool::new(true),
        routine_enabled: Arc::new(move |row| {
            checked_clone.lock().unwrap().push((row.bot_id.clone(), row.chat_id));
            false
        }),
        ..RecordingHost::plain()
    });
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), UntouchedSession::new(), host.clone(), None);
    ingress.enqueue_routine_delivery(sample_routine()).await.unwrap();
    ingress.idle().await;
    assert_eq!(*checked.lock().unwrap(), vec![("bot:a".to_owned(), 7)]);
    assert_eq!(host.attempts.load(Ordering::SeqCst), 0, "a disabled binding is never sent to");
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Failed);
}

/// ts: an interrupted turn delivers nothing
#[tokio::test]
async fn interrupted_turn_delivers_nothing() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "awaiting" })]);
    let session = Arc::new(CountingAwaitSession {
        waits: AtomicUsize::new(0),
        outcome: BotReplyOutcome::Interrupted { settled: false },
    });
    let host = RecordingHost::new();
    host.fail_all.store(true, Ordering::SeqCst);
    let ingress = TelegramBotIngress::new(file, session, host.clone(), None);
    ingress.recover().await.unwrap();
    ingress.idle().await;
    assert_eq!(host.attempts.load(Ordering::SeqCst), 0, "nothing to deliver");
    assert_eq!(states(&ingress).await, vec![BotReplyRowState::Interrupted]);
}

/// ts: a reply that failed reaches the chat once as an error and is settled
#[tokio::test]
async fn reply_that_failed_reaches_chat_once_as_error_and_is_settled() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "awaiting" })]);
    let session = Arc::new(CountingAwaitSession {
        waits: AtomicUsize::new(0),
        outcome: BotReplyOutcome::Failed { error: "The Bot stopped before it could answer this.".into() },
    });
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file, session, host.clone(), None);
    ingress.recover().await.unwrap();
    ingress.idle().await;
    assert_eq!(
        *host.delivered.lock().unwrap(),
        vec![TelegramBotReply {
            bot_id: None,
            bot_incarnation: None,
            chat_id: 7,
            thread_id: None,
            owner_user_id: 7,
            text: "⚠️ Error: The Bot stopped before it could answer this.".into(),
        }]
    );
    assert_eq!(ingress.rows().await.unwrap()[0].state, BotReplyRowState::Sent);
}

struct IncarnationFence {
    expected: String,
    current: Arc<Mutex<String>>,
}

#[async_trait]
impl OutboxPublicationFence for IncarnationFence {
    async fn assert_current(&self) -> Result<(), String> {
        if *self.current.lock().unwrap() != self.expected {
            return Err("Previous Bot identity".to_owned());
        }
        Ok(())
    }
}

/// ts: a peer final queued under an original Bot identity cannot reach a replacement after recovery
#[tokio::test]
async fn peer_final_queued_under_original_bot_identity_cannot_reach_replacement() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    let current = Arc::new(Mutex::new("old".to_owned()));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    struct IncarnationHost {
        current: Arc<Mutex<String>>,
        entered: Option<Arc<Notify>>,
        release: Option<Arc<Notify>>,
        delivered: Arc<Mutex<Vec<TelegramBotReply>>>,
    }
    #[async_trait]
    impl TelegramBotIngressHost for IncarnationHost {
        async fn deliver(&self, reply: TelegramBotReply) -> Result<(), String> {
            self.delivered.lock().unwrap().push(reply);
            Ok(())
        }
        async fn routine_target_enabled(&self, row: &BotReplyRow) -> bool {
            if let Some(ref e) = self.entered {
                e.notify_one();
            }
            if let Some(ref r) = self.release {
                r.notified().await;
            }
            row.bot_incarnation.as_deref() == Some(self.current.lock().unwrap().as_str())
        }
    }

    let delivered = Arc::new(Mutex::new(Vec::new()));
    let first = TelegramBotIngress::new(
        file.clone(),
        UntouchedSession::new(),
        Arc::new(IncarnationHost {
            current: Arc::clone(&current),
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            delivered: Arc::clone(&delivered),
        }),
        None,
    );
    let mut old_delivery = sample_routine();
    old_delivery.request_id = "peer-final-old".into();
    old_delivery.bot_incarnation = Some("old".into());
    old_delivery.publication =
        Some(Arc::new(IncarnationFence { expected: "old".into(), current: Arc::clone(&current) }));
    first.enqueue_routine_delivery(old_delivery).await.unwrap();
    entered.notified().await;
    first.stop();
    *current.lock().unwrap() = "replacement".into();
    release.notify_waiters();
    first.idle().await;
    assert!(delivered.lock().unwrap().is_empty());

    let reopened = TelegramBotIngress::new(
        file,
        UntouchedSession::new(),
        Arc::new(IncarnationHost {
            current: Arc::clone(&current),
            entered: None,
            release: None,
            delivered: Arc::clone(&delivered),
        }),
        None,
    );
    reopened.recover().await.unwrap();
    reopened.idle().await;
    assert!(delivered.lock().unwrap().is_empty());
    assert_eq!(reopened.rows().await.unwrap()[0].bot_incarnation.as_deref(), Some("old"));
    assert_eq!(reopened.rows().await.unwrap()[0].state, BotReplyRowState::Failed);

    let mut new_delivery = sample_routine();
    new_delivery.request_id = "peer-final-new".into();
    new_delivery.bot_incarnation = Some("replacement".into());
    new_delivery.publication =
        Some(Arc::new(IncarnationFence { expected: "replacement".into(), current: Arc::clone(&current) }));
    reopened.enqueue_routine_delivery(new_delivery).await.unwrap();
    reopened.idle().await;
    assert_eq!(delivered.lock().unwrap().len(), 1);
    assert_eq!(delivered.lock().unwrap()[0].bot_incarnation.as_deref(), Some("replacement"));
}

/// ts: a peer final cannot publish its Telegram outbox row after its owner lifetime expires
#[tokio::test]
async fn peer_final_cannot_publish_outbox_row_after_owner_lifetime_expires() {
    let dir = TempDir::new().unwrap();
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), UntouchedSession::new(), host.clone(), None);
    struct ExpiredFence;
    #[async_trait]
    impl OutboxPublicationFence for ExpiredFence {
        async fn assert_current(&self) -> Result<(), String> {
            Err("Previous Bot identity".to_owned())
        }
    }
    let mut delivery = sample_routine();
    delivery.bot_incarnation = Some("old".into());
    delivery.publication = Some(Arc::new(ExpiredFence));
    let err = ingress.enqueue_routine_delivery(delivery).await.unwrap_err();
    assert!(err.contains("Previous Bot identity"));
    assert!(ingress.rows().await.unwrap().is_empty());
    assert!(host.delivered.lock().unwrap().is_empty());
}

/// rust-only: a panicking wait neither hangs `idle` nor leaves the row marked as being waited on
#[tokio::test]
async fn a_panicking_wait_leaves_the_row_retryable() {
    struct PanicsOnce(AtomicUsize);
    #[async_trait]
    impl BotSessionPort for PanicsOnce {
        async fn send(
            &self,
            _bot_id: &str,
            _input: BotSessionSendInput,
        ) -> Result<BotSessionSendResult, BotSessionSendError> {
            unreachable!()
        }
        async fn await_reply(
            &self,
            _bot_id: &str,
            _submission_id: &str,
            _cancel: CancellationToken,
        ) -> Result<BotReplyOutcome, String> {
            assert!(self.0.fetch_add(1, Ordering::SeqCst) > 0, "first wait dies");
            Ok(BotReplyOutcome::Completed { text: "Second try.".into() })
        }
    }
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    seed(&file, vec![json!({ "state": "interrupted" })]);
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file, Arc::new(PanicsOnce(AtomicUsize::new(0))), host.clone(), None);
    ingress.recover().await.unwrap();
    ingress.idle().await;
    assert!(host.texts().is_empty());
    ingress.bot_state_changed("bot:a", BotSessionStateKind::Running);
    ingress.idle().await;
    assert_eq!(host.texts(), vec!["Second try."]);
}

/// rust-only: a state change from a thread outside the runtime is handled, and an unreadable outbox is reported
#[tokio::test]
async fn off_runtime_state_changes_report_an_unreadable_outbox() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("outbox.json");
    fs::write(&file, "{ nope").unwrap();
    let host = RecordingHost::new();
    let ingress = TelegramBotIngress::new(file.clone(), UntouchedSession::new(), host.clone(), None);
    let outside = ingress.clone();
    std::thread::spawn(move || outside.bot_state_changed("bot:a", BotSessionStateKind::Running)).join().unwrap();
    ingress.idle().await;
    assert_eq!(
        *host.errors.lock().unwrap(),
        vec![("Telegram Bot reply delivery failed.".to_owned(), "Unreadable Telegram Bot outbox.".to_owned())]
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "{ nope", "the unreadable file is never overwritten");
}

/// rust-only: a typed session refusal keeps its reason, so the poll loop can tell terminal from transient
#[tokio::test]
async fn typed_session_refusals_keep_their_reason() {
    let dir = TempDir::new().unwrap();
    let session = Arc::new(FailingSendSession(BotSessionSendError::Session {
        reason: "needs_model".into(),
        message: "This Bot needs an AI model.".into(),
    }));
    let ingress = TelegramBotIngress::new(dir.path().join("outbox.json"), session, RecordingHost::new(), None);
    let error = ingress
        .admit(TelegramBotMessage {
            bot_id: "bot:a".into(),
            chat_id: 7,
            thread_id: None,
            message_id: Some(8),
            callback_query_id: None,
            owner_user_id: 7,
            text: "hi".into(),
            when_busy: None,
            attachments: Vec::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        error,
        AdmitError::Session { reason: "needs_model".into(), message: "This Bot needs an AI model.".into() }
    );
}
