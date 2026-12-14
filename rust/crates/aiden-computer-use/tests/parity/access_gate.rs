//! port-of: main/services/computer-use/access-gate.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::ApprovalMode;
use aiden_approvals::coordinator::ApprovalOutcome;
use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};
use aiden_computer_use::access_gate::{
    AccessGateStatus, AccessPromptOutcome, COMPUTER_USE_ACCESS_CHANGED_REASON, COMPUTER_USE_DECLINED_REASON,
    COMPUTER_USE_RESETTING_REASON, COMPUTER_USE_SETUP_REASON, ComputerUseAccessDecision, ComputerUseAccessGate,
    ComputerUseAccessGateDependencies, ComputerUseGrantResetDependencies, clear_all_computer_use_allowed,
    reset_computer_use_grants, revoke_computer_use_grants,
};
use aiden_computer_use::contract::COMPUTER_USE_ACCESS_SCOPES;
use aiden_json::Value;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use async_trait::async_trait;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

static ACCESS_GATE_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Grant revocations and resets are process-wide, so every test that runs an access gate in
/// this binary (this file and `decision_table_cu`) holds this lock.
pub(crate) async fn serial_gate() -> tokio::sync::MutexGuard<'static, ()> {
    ACCESS_GATE_SERIAL.lock().await
}

fn ready_status() -> AccessGateStatus {
    AccessGateStatus { ready: true, available: true, detail: "Ready.".to_owned() }
}

fn needs_permissions_status() -> AccessGateStatus {
    AccessGateStatus { ready: false, available: true, detail: "Allow Accessibility and Screen Recording.".to_owned() }
}

#[derive(Clone)]
struct RecordedCard {
    tool_name: String,
    scopes: Vec<ToolApprovalScope>,
    _tool_call_id: String,
}

enum AnswerMode {
    Immediate(ApprovalOutcome, Option<ToolApprovalScope>),
    Wait,
}

struct DesktopFixture {
    _dir: tempfile::TempDir,
    chat_store: Arc<ChatStore>,
    always_allow: Arc<Mutex<Option<bool>>>,
    status: Arc<Mutex<AccessGateStatus>>,
    forced_status_reads: Arc<Mutex<Vec<bool>>>,
    cancellation_origin: Arc<Mutex<Option<String>>>,
    cards: Arc<Mutex<Vec<RecordedCard>>>,
    card_notify: Arc<Notify>,
    answer_mode: Arc<Mutex<AnswerMode>>,
    pending_tx: Arc<Mutex<Option<oneshot::Sender<AccessPromptOutcome>>>>,
}

impl DesktopFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = ChatStore::new(dir.path(), ChatStoreOptions::default());
        Self {
            _dir: dir,
            chat_store: Arc::new(store),
            always_allow: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new(ready_status())),
            forced_status_reads: Arc::new(Mutex::new(Vec::new())),
            cancellation_origin: Arc::new(Mutex::new(None)),
            cards: Arc::new(Mutex::new(Vec::new())),
            card_notify: Arc::new(Notify::new()),
            answer_mode: Arc::new(Mutex::new(AnswerMode::Immediate(ApprovalOutcome::Denied, None))),
            pending_tx: Arc::new(Mutex::new(None)),
        }
    }

    fn create_chat(&self, title: &str) -> String {
        let chat = self.chat_store.create(NewChat { title: Some(title.to_string()), ..Default::default() }).unwrap();
        chat.get("id").and_then(Value::as_str).unwrap().to_owned()
    }

    fn set_status(&self, next: AccessGateStatus) {
        *self.status.lock().unwrap() = next;
    }

    fn will_answer(&self, allowed: bool, scope: Option<ToolApprovalScope>) {
        *self.answer_mode.lock().unwrap() =
            AnswerMode::Immediate(if allowed { ApprovalOutcome::Allowed } else { ApprovalOutcome::Denied }, scope);
    }

    fn will_wait(&self) {
        *self.answer_mode.lock().unwrap() = AnswerMode::Wait;
    }

    fn decide_waiting(&self, allowed: bool, scope: Option<ToolApprovalScope>) {
        let tx = self.pending_tx.lock().unwrap().take().expect("no waiting card");
        drop(tx.send(AccessPromptOutcome {
            outcome: if allowed { ApprovalOutcome::Allowed } else { ApprovalOutcome::Denied },
            scope,
        }));
    }

    fn cancel_waiting(&self, origin: &str) {
        *self.cancellation_origin.lock().unwrap() = Some(origin.to_owned());
        let tx = self.pending_tx.lock().unwrap().take().expect("no waiting card");
        drop(tx.send(AccessPromptOutcome { outcome: ApprovalOutcome::Cancelled, scope: None }));
    }

    fn stream(&self, chat_id: &str) -> ComputerUseAccessGate {
        ComputerUseAccessGate::new(Arc::new(DesktopDeps {
            chat_id: chat_id.to_owned(),
            chat_store: Arc::clone(&self.chat_store),
            always_allow: Arc::clone(&self.always_allow),
            status: Arc::clone(&self.status),
            forced_status_reads: Arc::clone(&self.forced_status_reads),
            cancellation_origin: Arc::clone(&self.cancellation_origin),
            cards: Arc::clone(&self.cards),
            card_notify: Arc::clone(&self.card_notify),
            answer_mode: Arc::clone(&self.answer_mode),
            pending_tx: Arc::clone(&self.pending_tx),
        }))
    }
}

struct DesktopDeps {
    chat_id: String,
    chat_store: Arc<ChatStore>,
    always_allow: Arc<Mutex<Option<bool>>>,
    status: Arc<Mutex<AccessGateStatus>>,
    forced_status_reads: Arc<Mutex<Vec<bool>>>,
    cancellation_origin: Arc<Mutex<Option<String>>>,
    cards: Arc<Mutex<Vec<RecordedCard>>>,
    card_notify: Arc<Notify>,
    answer_mode: Arc<Mutex<AnswerMode>>,
    pending_tx: Arc<Mutex<Option<oneshot::Sender<AccessPromptOutcome>>>>,
}

#[async_trait]
impl ComputerUseAccessGateDependencies for DesktopDeps {
    async fn read_grant(&self) -> Result<bool, String> {
        if *self.always_allow.lock().unwrap() == Some(true) {
            return Ok(true);
        }
        let chat = self.chat_store.get(&self.chat_id).map_err(|e| e.to_string())?;
        Ok(chat.and_then(|c| c.get("computerUseAllowed").cloned()) == Some(Value::Bool(true)))
    }

    async fn status(&self, force: bool, _cancel: Option<CancellationToken>) -> Result<AccessGateStatus, String> {
        self.forced_status_reads.lock().unwrap().push(force);
        Ok(self.status.lock().unwrap().clone())
    }

    async fn request_access(&self, tool_call_id: &str, _cancel: Option<CancellationToken>) -> AccessPromptOutcome {
        self.cards.lock().unwrap().push(RecordedCard {
            tool_name: "computer_use".to_owned(),
            scopes: COMPUTER_USE_ACCESS_SCOPES.to_vec(),
            _tool_call_id: tool_call_id.to_owned(),
        });
        let rx_opt = {
            let mode = self.answer_mode.lock().unwrap();
            match &*mode {
                AnswerMode::Immediate(outcome, scope) => {
                    self.card_notify.notify_waiters();
                    return AccessPromptOutcome { outcome: *outcome, scope: *scope };
                }
                AnswerMode::Wait => {
                    let (tx, rx) = oneshot::channel();
                    *self.pending_tx.lock().unwrap() = Some(tx);
                    Some(rx)
                }
            }
        };
        self.card_notify.notify_waiters();
        rx_opt.unwrap().await.unwrap_or(AccessPromptOutcome { outcome: ApprovalOutcome::Cancelled, scope: None })
    }

    async fn grant_chat(&self) -> Result<(), String> {
        let _ = self.chat_store.set_computer_use_allowed(&self.chat_id, true).map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn grant_always(&self) -> Result<(), String> {
        *self.always_allow.lock().unwrap() = Some(true);
        Ok(())
    }

    async fn set_pending_continue(&self, pending: bool) -> Result<(), String> {
        let _ = self.chat_store.set_computer_use_pending_continue(&self.chat_id, pending).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn cancellation_origin(&self) -> Option<String> {
        self.cancellation_origin.lock().unwrap().clone()
    }

    fn warn(&self, _message: &str, _error: &str) {}
}

/// ts: the first call in an ungranted chat raises one card offering this chat or always, with no once
#[tokio::test]
async fn first_call_in_ungranted_chat_raises_one_card() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.will_answer(true, Some(ToolApprovalScope::Chat));

    let decision = d.stream(&chat).authorize("call-1", None, None).await;
    assert_eq!(decision, ComputerUseAccessDecision::Allowed);
    let cards = d.cards.lock().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].tool_name, "computer_use");
    assert_eq!(cards[0].scopes, vec![ToolApprovalScope::Chat, ToolApprovalScope::Always]);
}

/// ts: in Never ask an ungranted chat runs Computer Use with no card and saves no grant; Ask and Auto still ask
#[tokio::test]
async fn never_ask_runs_without_card_ask_and_auto_still_ask() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.will_answer(false, None);
    let gate = d.stream(&chat);

    assert_eq!(gate.authorize("call-1", None, Some(ApprovalMode::Never)).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(gate.authorize("call-2", None, Some(ApprovalMode::Never)).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.cards.lock().unwrap().len(), 0);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUseAllowed"), None);
    assert_eq!(*d.always_allow.lock().unwrap(), None);

    for (mode, call) in [(ApprovalMode::Ask, "call-ask"), (ApprovalMode::Auto, "call-auto")] {
        assert_eq!(
            d.stream(&chat).authorize(call, None, Some(mode)).await,
            ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
        );
    }
    assert_eq!(d.cards.lock().unwrap().len(), 2);
    assert_eq!(
        gate.authorize("call-3", None, Some(ApprovalMode::Ask)).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(d.cards.lock().unwrap().len(), 3);
}

/// ts: in Never ask a Mac missing its permissions asks for setup, not for access
#[tokio::test]
async fn never_ask_missing_permissions_asks_for_setup() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());

    assert_eq!(
        d.stream(&chat).authorize("call-1", None, Some(ApprovalMode::Never)).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() }
    );
    assert_eq!(d.cards.lock().unwrap().len(), 0);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), Some(&Value::Bool(true)));
}

/// ts: a deny blocks, and later calls in the same response are blocked without another card
#[tokio::test]
async fn deny_blocks_later_calls_without_another_card() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.will_answer(false, None);
    let gate = d.stream(&chat);

    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(
        gate.authorize("call-2", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(d.cards.lock().unwrap().len(), 1);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUseAllowed"), None);

    d.will_answer(true, Some(ToolApprovalScope::Chat));
    assert_eq!(d.stream(&chat).authorize("call-3", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.cards.lock().unwrap().len(), 2);
}

/// ts: allow for this chat persists the grant, so later calls and later responses ask nothing
#[tokio::test]
async fn allow_for_this_chat_persists_grant() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    let other = d.create_chat("Other");
    d.will_answer(true, Some(ToolApprovalScope::Chat));
    let first = d.stream(&chat);

    assert_eq!(first.authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUseAllowed"), Some(&Value::Bool(true)));
    assert_eq!(first.authorize("call-2", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.stream(&chat).authorize("call-3", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.cards.lock().unwrap().len(), 1);
    assert_eq!(*d.always_allow.lock().unwrap(), None);

    d.will_answer(false, None);
    assert!(!d.stream(&other).authorize("call-4", None, None).await.is_allowed());
    assert_eq!(d.cards.lock().unwrap().len(), 2);
}

/// ts: always allow sets the global setting and skips the card in a new chat
#[tokio::test]
async fn always_allow_sets_global_setting_and_skips_card_in_new_chat() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.will_answer(true, Some(ToolApprovalScope::Always));

    assert_eq!(d.stream(&chat).authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(*d.always_allow.lock().unwrap(), Some(true));

    let fresh = d.create_chat("Fresh");
    d.will_answer(false, None);
    assert_eq!(d.stream(&fresh).authorize("call-2", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.cards.lock().unwrap().len(), 1);
    assert_eq!(d.chat_store.get(&fresh).unwrap().unwrap().get("computerUseAllowed"), None);
}

/// ts: a ${scope ?? "bare"} allow (a phone's Allow once) covers only this response and saves nothing
#[tokio::test]
async fn bare_or_once_allow_covers_only_this_response() {
    let _serial = serial_gate().await;
    for scope in [None, Some(ToolApprovalScope::Once)] {
        let d = DesktopFixture::new();
        let chat = d.create_chat("Notes");
        d.will_answer(true, scope);
        let gate = d.stream(&chat);

        assert_eq!(gate.authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
        assert_eq!(gate.authorize("call-2", None, None).await, ComputerUseAccessDecision::Allowed);
        assert_eq!(d.cards.lock().unwrap().len(), 1);
        assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUseAllowed"), None);
        assert_eq!(*d.always_allow.lock().unwrap(), None);

        d.will_answer(false, None);
        assert!(!d.stream(&chat).authorize("call-3", None, None).await.is_allowed());
        assert_eq!(d.cards.lock().unwrap().len(), 2);
    }
}

/// ts: missing permissions mark the chat to continue; an allow before setup finishes still blocks
#[tokio::test]
async fn missing_permissions_mark_chat_to_continue() {
    let _serial = serial_gate().await;
    let d = Arc::new(DesktopFixture::new());
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());
    d.will_wait();
    let gate = Arc::new(d.stream(&chat));

    let pending = tokio::spawn({
        let gate = Arc::clone(&gate);
        async move { gate.authorize("call-1", None, None).await }
    });
    while d.cards.lock().unwrap().is_empty() {
        d.card_notify.notified().await;
    }
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), Some(&Value::Bool(true)));

    d.decide_waiting(true, Some(ToolApprovalScope::Chat));
    assert_eq!(
        pending.await.unwrap(),
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() }
    );
    let stored = d.chat_store.get(&chat).unwrap().unwrap();
    assert_eq!(stored.get("computerUsePendingContinue"), Some(&Value::Bool(true)));
    assert_eq!(stored.get("computerUseAllowed"), Some(&Value::Bool(true)));
    assert_eq!(d.forced_status_reads.lock().unwrap().last().copied(), Some(true));

    assert_eq!(
        gate.authorize("call-2", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() }
    );
    assert_eq!(d.cards.lock().unwrap().len(), 1);
}

/// ts: an allow after the user finishes setup during the card lets the call run
#[tokio::test]
async fn allow_after_user_finishes_setup_during_card_lets_call_run() {
    let _serial = serial_gate().await;
    let d = Arc::new(DesktopFixture::new());
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());
    d.will_wait();
    let gate = Arc::new(d.stream(&chat));

    let authorizing = tokio::spawn({
        let gate = Arc::clone(&gate);
        async move { gate.authorize("call-1", None, None).await }
    });
    while d.cards.lock().unwrap().is_empty() {
        d.card_notify.notified().await;
    }
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), Some(&Value::Bool(true)));

    d.set_status(ready_status());
    d.decide_waiting(true, Some(ToolApprovalScope::Chat));
    assert_eq!(authorizing.await.unwrap(), ComputerUseAccessDecision::Allowed);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), None);
}

/// ts: a granted chat on a Mac that lost its permissions asks for setup without another card
#[tokio::test]
async fn granted_chat_that_lost_permissions_asks_for_setup_without_card() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.chat_store.set_computer_use_allowed(&chat, true).unwrap();
    d.set_status(needs_permissions_status());
    d.will_answer(false, None);
    let gate = d.stream(&chat);

    let (d1, d2) = tokio::join!(gate.authorize("call-1", None, None), gate.authorize("call-2", None, None));
    assert_eq!(d1, ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() });
    assert_eq!(d2, ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() });
    assert_eq!(d.cards.lock().unwrap().len(), 0);
    let stored = d.chat_store.get(&chat).unwrap().unwrap();
    assert_eq!(stored.get("computerUseAllowed"), Some(&Value::Bool(true)));
    assert_eq!(stored.get("computerUsePendingContinue"), Some(&Value::Bool(true)));
}

/// ts: app quit during a setup card keeps the continue marker for after restart
#[tokio::test]
async fn app_quit_during_setup_card_keeps_continue_marker() {
    let _serial = serial_gate().await;
    let d = Arc::new(DesktopFixture::new());
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());
    d.will_wait();
    let gate = Arc::new(d.stream(&chat));

    let pending = tokio::spawn({
        let gate = Arc::clone(&gate);
        async move { gate.authorize("call-1", None, None).await }
    });
    while d.cards.lock().unwrap().is_empty() {
        d.card_notify.notified().await;
    }
    d.cancel_waiting("application_shutdown");
    let decision = pending.await.unwrap();
    assert!(!decision.is_allowed());
    assert!(decision.reason().unwrap().contains("cancelled"));
    let stored = d.chat_store.get(&chat).unwrap().unwrap();
    assert_eq!(stored.get("computerUsePendingContinue"), Some(&Value::Bool(true)));
    assert_eq!(stored.get("computerUseAllowed"), None);
}

/// ts: Stop during a setup card clears the continue marker
#[tokio::test]
async fn stop_during_setup_card_clears_continue_marker() {
    let _serial = serial_gate().await;
    let d = Arc::new(DesktopFixture::new());
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());
    d.will_wait();
    let gate = Arc::new(d.stream(&chat));

    let pending = tokio::spawn({
        let gate = Arc::clone(&gate);
        async move { gate.authorize("call-1", None, None).await }
    });
    while d.cards.lock().unwrap().is_empty() {
        d.card_notify.notified().await;
    }
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), Some(&Value::Bool(true)));
    d.cancel_waiting("user_stop");
    assert!(!pending.await.unwrap().is_allowed());
    let stored = d.chat_store.get(&chat).unwrap().unwrap();
    assert_eq!(stored.get("computerUsePendingContinue"), None);
    assert_eq!(stored.get("computerUseAllowed"), None);
}

/// ts: finishing setup clears the continue marker when the next call passes on the saved grant
#[tokio::test]
async fn finishing_setup_clears_continue_marker_on_next_call() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.chat_store.set_computer_use_allowed(&chat, true).unwrap();
    d.set_status(needs_permissions_status());
    let gate = d.stream(&chat);

    assert!(!gate.authorize("call-1", None, None).await.is_allowed());
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), Some(&Value::Bool(true)));

    d.set_status(ready_status());
    assert_eq!(gate.authorize("call-2", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), None);
}

/// ts: a deny after setup finished clears the marker an earlier call in the response set
#[tokio::test]
async fn deny_after_setup_finished_clears_marker() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());
    d.will_answer(true, None);
    let gate = d.stream(&chat);
    assert!(!gate.authorize("call-1", None, None).await.is_allowed());
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), Some(&Value::Bool(true)));

    revoke_computer_use_grants();
    d.set_status(ready_status());
    d.will_answer(false, None);
    assert_eq!(
        gate.authorize("call-2", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), None);
}

/// ts: Stop on a later card clears the marker even though setup has since finished
#[tokio::test]
async fn stop_on_later_card_clears_marker_even_after_setup_finished() {
    let _serial = serial_gate().await;
    let d = Arc::new(DesktopFixture::new());
    let chat = d.create_chat("Notes");
    d.set_status(needs_permissions_status());
    d.will_answer(true, None);
    let gate = Arc::new(d.stream(&chat));
    assert!(!gate.authorize("call-1", None, None).await.is_allowed());

    revoke_computer_use_grants();
    d.set_status(ready_status());
    d.will_wait();
    let pending = tokio::spawn({
        let gate = Arc::clone(&gate);
        async move { gate.authorize("call-2", None, None).await }
    });
    while d.cards.lock().unwrap().len() < 2 {
        d.card_notify.notified().await;
    }
    d.cancel_waiting("user_stop");
    assert!(!pending.await.unwrap().is_allowed());
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), None);
}

/// ts: once a response runs Computer Use on a ready Mac, later calls skip the readiness probe
#[tokio::test]
async fn once_response_runs_on_ready_mac_later_calls_skip_probe() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.chat_store.set_computer_use_allowed(&chat, true).unwrap();
    let gate = d.stream(&chat);

    assert_eq!(gate.authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
    let probes = d.forced_status_reads.lock().unwrap().len();
    d.set_status(needs_permissions_status());
    assert_eq!(gate.authorize("call-2", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.forced_status_reads.lock().unwrap().len(), probes);
}

/// ts: revoking grants makes a running response ask again on its next call
#[tokio::test]
async fn revoking_grants_makes_running_response_ask_again() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.will_answer(true, Some(ToolApprovalScope::Always));
    let gate = d.stream(&chat);
    assert_eq!(gate.authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.cards.lock().unwrap().len(), 1);

    *d.always_allow.lock().unwrap() = Some(false);
    revoke_computer_use_grants();
    d.will_answer(false, None);
    assert_eq!(
        gate.authorize("call-2", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(d.cards.lock().unwrap().len(), 2);
}

struct CustomDeps {
    read_grant_fn: Box<dyn Fn() -> Result<bool, String> + Send + Sync>,
    status_fn: Box<dyn Fn(bool) -> Result<AccessGateStatus, String> + Send + Sync>,
    request_fn: Box<dyn Fn(&str) -> AccessPromptOutcome + Send + Sync>,
    grant_chat_fn: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
}

#[async_trait]
impl ComputerUseAccessGateDependencies for CustomDeps {
    async fn read_grant(&self) -> Result<bool, String> {
        (self.read_grant_fn)()
    }

    async fn status(&self, force: bool, _cancel: Option<CancellationToken>) -> Result<AccessGateStatus, String> {
        (self.status_fn)(force)
    }

    async fn request_access(&self, tool_call_id: &str, _cancel: Option<CancellationToken>) -> AccessPromptOutcome {
        (self.request_fn)(tool_call_id)
    }

    async fn grant_chat(&self) -> Result<(), String> {
        (self.grant_chat_fn)()
    }

    async fn grant_always(&self) -> Result<(), String> {
        Ok(())
    }

    async fn set_pending_continue(&self, _pending: bool) -> Result<(), String> {
        Ok(())
    }

    fn cancellation_origin(&self) -> Option<String> {
        None
    }

    fn warn(&self, _message: &str, _error: &str) {}
}

/// ts: a revocation that lands while the grant is being read cannot pass on the stale read
#[tokio::test]
async fn revocation_while_reading_grant_cannot_pass_stale_read() {
    let _serial = serial_gate().await;
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let reads = Arc::new(AtomicUsize::new(0));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: {
            let reads = Arc::clone(&reads);
            Box::new(move || {
                let n = reads.fetch_add(1, Ordering::SeqCst) + 1;
                if n > 1 {
                    return Ok(false);
                }
                revoke_computer_use_grants();
                Ok(true)
            })
        },
        status_fn: Box::new(|_| Ok(ready_status())),
        request_fn: {
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                cards.lock().unwrap().push(id.to_owned());
                AccessPromptOutcome { outcome: ApprovalOutcome::Denied, scope: None }
            })
        },
        grant_chat_fn: Box::new(|| Ok(())),
    }));
    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(*cards.lock().unwrap(), vec!["call-1"]);
}

/// ts: a cached grant does not outlive a revocation that lands during the readiness probe
#[tokio::test]
async fn cached_grant_does_not_outlive_revocation_during_readiness_probe() {
    let _serial = serial_gate().await;
    let granted = Arc::new(AtomicBool::new(true));
    let status = Arc::new(Mutex::new(needs_permissions_status()));
    let revoke_on_next = Arc::new(AtomicBool::new(false));
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: {
            let granted = Arc::clone(&granted);
            Box::new(move || Ok(granted.load(Ordering::SeqCst)))
        },
        status_fn: {
            let status = Arc::clone(&status);
            let revoke_on_next = Arc::clone(&revoke_on_next);
            let granted = Arc::clone(&granted);
            Box::new(move |_| {
                if revoke_on_next.swap(false, Ordering::SeqCst) {
                    granted.store(false, Ordering::SeqCst);
                    revoke_computer_use_grants();
                }
                Ok(status.lock().unwrap().clone())
            })
        },
        request_fn: {
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                cards.lock().unwrap().push(id.to_owned());
                AccessPromptOutcome { outcome: ApprovalOutcome::Denied, scope: None }
            })
        },
        grant_chat_fn: Box::new(|| Ok(())),
    }));
    assert!(!gate.authorize("call-1", None, None).await.is_allowed());
    *status.lock().unwrap() = ready_status();
    revoke_on_next.store(true, Ordering::SeqCst);
    assert!(!gate.authorize("call-2", None, None).await.is_allowed());
    assert_eq!(*cards.lock().unwrap(), vec!["call-2"]);
}

/// ts: a revocation during the readiness recheck after an allow sends the call back to a card
#[tokio::test]
async fn revocation_during_readiness_recheck_sends_call_back_to_card() {
    let _serial = serial_gate().await;
    let reads = Arc::new(AtomicUsize::new(0));
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: Box::new(|| Ok(false)),
        status_fn: {
            let reads = Arc::clone(&reads);
            Box::new(move |_| {
                let n = reads.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    return Ok(needs_permissions_status());
                }
                if n == 2 {
                    revoke_computer_use_grants();
                }
                Ok(ready_status())
            })
        },
        request_fn: {
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                let mut c = cards.lock().unwrap();
                c.push(id.to_owned());
                if id == "call-1" && c.len() == 1 {
                    AccessPromptOutcome { outcome: ApprovalOutcome::Allowed, scope: None }
                } else {
                    AccessPromptOutcome { outcome: ApprovalOutcome::Denied, scope: None }
                }
            })
        },
        grant_chat_fn: Box::new(|| Ok(())),
    }));
    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() }
    );
    assert_eq!(cards.lock().unwrap().len(), 2);
}

/// ts: a revocation while a chat grant is saved does not let the allow pass unchecked
#[tokio::test]
async fn revocation_while_chat_grant_is_saved_does_not_pass_unchecked() {
    let _serial = serial_gate().await;
    let saves = Arc::new(AtomicUsize::new(0));
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: Box::new(|| Ok(false)),
        status_fn: Box::new(|_| Ok(ready_status())),
        request_fn: {
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                let mut c = cards.lock().unwrap();
                c.push(id.to_owned());
                if c.len() == 1 {
                    AccessPromptOutcome { outcome: ApprovalOutcome::Allowed, scope: Some(ToolApprovalScope::Chat) }
                } else {
                    AccessPromptOutcome { outcome: ApprovalOutcome::Denied, scope: None }
                }
            })
        },
        grant_chat_fn: {
            let saves = Arc::clone(&saves);
            Box::new(move || {
                saves.fetch_add(1, Ordering::SeqCst);
                revoke_computer_use_grants();
                Ok(())
            })
        },
    }));
    assert!(!gate.authorize("call-1", None, None).await.is_allowed());
    assert_eq!(saves.load(Ordering::SeqCst), 1);
    assert_eq!(cards.lock().unwrap().len(), 2);
}

/// ts: an allow given after a revocation is fresh and covers the rest of the response
#[tokio::test]
async fn allow_given_after_revocation_is_fresh() {
    let _serial = serial_gate().await;
    let revoked = Arc::new(AtomicBool::new(false));
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: Box::new(|| Ok(false)),
        status_fn: Box::new(|_| Ok(ready_status())),
        request_fn: {
            let revoked = Arc::clone(&revoked);
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                cards.lock().unwrap().push(id.to_owned());
                if !revoked.swap(true, Ordering::SeqCst) {
                    revoke_computer_use_grants();
                }
                AccessPromptOutcome { outcome: ApprovalOutcome::Allowed, scope: Some(ToolApprovalScope::Once) }
            })
        },
        grant_chat_fn: Box::new(|| Ok(())),
    }));
    assert_eq!(gate.authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(gate.authorize("call-2", None, None).await, ComputerUseAccessDecision::Allowed);
    assert_eq!(*cards.lock().unwrap(), vec!["call-1"]);
}

struct BlockingResetDeps {
    finish: Arc<Notify>,
}

#[async_trait]
impl ComputerUseGrantResetDependencies for BlockingResetDeps {
    fn cancel_activated_streams(&self) {}

    async fn clear_always_allow(&self) -> Result<(), String> {
        self.finish.notified().await;
        Ok(())
    }

    async fn clear_chat_grants(&self) -> Result<usize, String> {
        Ok(0)
    }
}

/// Starts `resetComputerUseGrants` synchronously, the way the TS call runs up to its
/// first await: the reset is in progress when this returns, and the spawned task
/// finishes it once `finish` is notified.
fn start_blocking_reset(finish: &Arc<Notify>) -> tokio::task::JoinHandle<()> {
    let deps = BlockingResetDeps { finish: Arc::clone(finish) };
    let mut reset = Box::pin(async move {
        drop(reset_computer_use_grants(&deps).await);
    });
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(reset.as_mut().poll(&mut cx).is_pending(), "the reset waits for its Always allow to clear");
    tokio::spawn(reset)
}

/// ts: an allow answered during a reset is refused and saves no grant
#[tokio::test]
async fn allow_answered_during_reset_is_refused() {
    let _serial = serial_gate().await;
    let finish = Arc::new(Notify::new());
    let saves = Arc::new(AtomicUsize::new(0));
    let reset_handle: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: Box::new(|| Ok(false)),
        status_fn: Box::new(|_| Ok(ready_status())),
        request_fn: {
            let finish = Arc::clone(&finish);
            let reset_handle = Arc::clone(&reset_handle);
            Box::new(move |_| {
                // The user answers while Reset chat permissions is still clearing grants.
                *reset_handle.lock().unwrap() = Some(start_blocking_reset(&finish));
                AccessPromptOutcome { outcome: ApprovalOutcome::Allowed, scope: Some(ToolApprovalScope::Chat) }
            })
        },
        grant_chat_fn: {
            let saves = Arc::clone(&saves);
            Box::new(move || {
                saves.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        },
    }));

    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_RESETTING_REASON.to_owned() }
    );
    assert_eq!(saves.load(Ordering::SeqCst), 0);
    finish.notify_waiters();
    let reset = reset_handle.lock().unwrap().take().expect("the card started a reset");
    reset.await.unwrap();
}

/// ts: grants revoked on every read end in a refusal, not an endless retry
#[tokio::test]
async fn grants_revoked_on_every_read_end_in_refusal() {
    let _serial = serial_gate().await;
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: Box::new(|| {
            revoke_computer_use_grants();
            Ok(true)
        }),
        status_fn: Box::new(|_| Ok(ready_status())),
        request_fn: {
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                cards.lock().unwrap().push(id.to_owned());
                AccessPromptOutcome { outcome: ApprovalOutcome::Allowed, scope: None }
            })
        },
        grant_chat_fn: Box::new(|| Ok(())),
    }));
    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_ACCESS_CHANGED_REASON.to_owned() }
    );
    assert!(cards.lock().unwrap().is_empty());
}

/// ts: a reset that starts during the grant read refuses instead of passing or asking
#[tokio::test]
async fn reset_that_starts_during_grant_read_refuses() {
    let _serial = serial_gate().await;
    let finish = Arc::new(Notify::new());
    let started_reset: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let cards: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gate = ComputerUseAccessGate::new(Arc::new(CustomDeps {
        read_grant_fn: {
            let finish = Arc::clone(&finish);
            let started_reset = Arc::clone(&started_reset);
            Box::new(move || {
                let mut started = started_reset.lock().unwrap();
                if started.is_none() {
                    *started = Some(start_blocking_reset(&finish));
                }
                Ok(true)
            })
        },
        status_fn: Box::new(|_| Ok(ready_status())),
        request_fn: {
            let cards = Arc::clone(&cards);
            Box::new(move |id| {
                cards.lock().unwrap().push(id.to_owned());
                AccessPromptOutcome { outcome: ApprovalOutcome::Allowed, scope: None }
            })
        },
        grant_chat_fn: Box::new(|| Ok(())),
    }));
    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_RESETTING_REASON.to_owned() }
    );
    assert!(cards.lock().unwrap().is_empty());
    finish.notify_waiters();
    let reset = started_reset.lock().unwrap().take().expect("the grant read started a reset");
    reset.await.unwrap();
}

struct RealResetDeps {
    cancelled: Arc<AtomicUsize>,
    always_allow: Arc<Mutex<Option<bool>>>,
    chat_store: Arc<ChatStore>,
    delay: Option<(Arc<Notify>, Arc<Notify>)>,
}

#[async_trait]
impl ComputerUseGrantResetDependencies for RealResetDeps {
    fn cancel_activated_streams(&self) {
        self.cancelled.fetch_add(1, Ordering::SeqCst);
    }

    async fn clear_always_allow(&self) -> Result<(), String> {
        *self.always_allow.lock().unwrap() = Some(false);
        Ok(())
    }

    async fn clear_chat_grants(&self) -> Result<usize, String> {
        if let Some((started, release)) = &self.delay {
            started.notify_waiters();
            release.notified().await;
        }
        clear_all_computer_use_allowed(&self.chat_store)
    }
}

/// ts: reset chat permissions clears every chat's grant and Always allow, and stops live Computer Use
#[tokio::test]
async fn reset_chat_permissions_clears_every_grant_and_stops_live_computer_use() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let first = d.create_chat("First");
    let second = d.create_chat("Second");
    let untouched = d.create_chat("Untouched");
    d.chat_store.set_computer_use_allowed(&first, true).unwrap();
    d.chat_store.set_computer_use_allowed(&second, true).unwrap();
    *d.always_allow.lock().unwrap() = Some(true);
    let gate = d.stream(&first);
    assert_eq!(gate.authorize("call-1", None, None).await, ComputerUseAccessDecision::Allowed);
    let cancelled = Arc::new(AtomicUsize::new(0));

    let cleared = reset_computer_use_grants(&RealResetDeps {
        cancelled: Arc::clone(&cancelled),
        always_allow: Arc::clone(&d.always_allow),
        chat_store: Arc::clone(&d.chat_store),
        delay: None,
    })
    .await
    .unwrap();

    assert_eq!(cleared, 2);
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(*d.always_allow.lock().unwrap(), Some(false));
    for chat in [&first, &second, &untouched] {
        assert_eq!(d.chat_store.get(chat).unwrap().unwrap().get("computerUseAllowed"), None);
    }
    d.will_answer(false, None);
    assert!(!gate.authorize("call-2", None, None).await.is_allowed());
    assert_eq!(d.cards.lock().unwrap().len(), 1);
}

/// ts: a response that starts while reset is still clearing grants cannot keep a cleared grant
#[tokio::test]
async fn response_starting_during_reset_cannot_keep_cleared_grant() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.chat_store.set_computer_use_allowed(&chat, true).unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let reset = tokio::spawn({
        let store = Arc::clone(&d.chat_store);
        let always = Arc::clone(&d.always_allow);
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        async move {
            reset_computer_use_grants(&RealResetDeps {
                cancelled: Arc::new(AtomicUsize::new(0)),
                always_allow: always,
                chat_store: store,
                delay: Some((started, release)),
            })
            .await
            .unwrap()
        }
    });
    started.notified().await;
    let gate = d.stream(&chat);
    assert_eq!(
        gate.authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_RESETTING_REASON.to_owned() }
    );
    release.notify_waiters();
    reset.await.unwrap();

    d.will_answer(false, None);
    assert!(!gate.authorize("call-2", None, None).await.is_allowed());
    assert_eq!(d.cards.lock().unwrap().len(), 1);
}

/// ts: an unsupported Mac or build blocks with its own detail and never raises a card
#[tokio::test]
async fn unsupported_mac_or_build_blocks_with_own_detail_without_card() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.set_status(AccessGateStatus {
        ready: false,
        available: false,
        detail: "Computer Use requires a signed packaged build of Aiden.".to_owned(),
    });
    d.will_answer(true, Some(ToolApprovalScope::Chat));

    assert_eq!(
        d.stream(&chat).authorize("call-1", None, None).await,
        ComputerUseAccessDecision::Refused {
            reason: "Computer Use requires a signed packaged build of Aiden.".to_owned()
        }
    );
    assert_eq!(d.cards.lock().unwrap().len(), 0);
    assert_eq!(d.chat_store.get(&chat).unwrap().unwrap().get("computerUsePendingContinue"), None);
}

/// ts: parallel first calls share one card
#[tokio::test]
async fn parallel_first_calls_share_one_card() {
    let _serial = serial_gate().await;
    let d = DesktopFixture::new();
    let chat = d.create_chat("Notes");
    d.will_answer(true, Some(ToolApprovalScope::Chat));
    let gate = d.stream(&chat);

    let (d1, d2) = tokio::join!(gate.authorize("call-1", None, None), gate.authorize("call-2", None, None));
    assert_eq!(d1, ComputerUseAccessDecision::Allowed);
    assert_eq!(d2, ComputerUseAccessDecision::Allowed);
    assert_eq!(d.cards.lock().unwrap().len(), 1);
}
