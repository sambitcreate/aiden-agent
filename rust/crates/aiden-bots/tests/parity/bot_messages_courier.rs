//! port-of: main/services/bot-messages/courier.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::messages::approvals::{
    BotApprovalAnswer, BotApprovalDecision, BotApprovalOwner, BotApprovalOwnerInput, BotApprovalPrompt,
    BotApprovalRegistry, BotApprovalRequest, BotApprovals,
};
use aiden_bots::messages::courier::{
    BotMessageCourier, BotMessageCourierDeps, BotMessageDeliveryInput, BotMessagePost, BotMessagePostResult,
    BotMessageTimer,
};
use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageLedgerOptions, BotMessageLedgerUnavailable, BotMessageReceipt, BotMessageReserve,
    create_bot_message_ledger,
};
use aiden_bots::messages::roster::{BotRosterEntry, BotRosterUnavailable};
use aiden_bots::messages::sessions::{
    BotMessageSessions, BotReplyOutcome, BotReplyWait, BotSendInput, BotSendResult, BotSessionError, BotSessionState,
    BotTaskWait,
};
use aiden_bots::messages::shared::BotMessageCancel;
use aiden_bots::messages::shared::{BotMessageOutcome, BotMessageStatusOutcome};
use aiden_core::{IdSource, SequentialIds};
use aiden_json::Value;

mod lanes;

type GetHook = Arc<dyn Fn(&str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> + Send + Sync>;
type UpdateHook = Arc<
    dyn Fn(
            &str,
            &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
        ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable>
        + Send
        + Sync,
>;
type SendHook = Arc<dyn Fn(&str, &BotSendInput) -> Result<BotSendResult, BotSessionError> + Send + Sync>;
type AppendHook = Arc<dyn Fn(&str, &str, &Value) -> Result<(), String> + Send + Sync>;
type RosterHook = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
type BotExistsHook = Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>;
type DecideHook = Arc<dyn Fn(&str, BotApprovalAnswer, Option<&str>, Option<&str>) -> bool + Send + Sync>;
type FaultHook = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
type StateListener = Arc<dyn Fn(&str) + Send + Sync>;

struct TimerEntry {
    at: i64,
    callback: Option<Box<dyn FnOnce() + Send>>,
    cancelled: Arc<AtomicBool>,
}

struct TimerWheel {
    entries: Vec<TimerEntry>,
}

impl TimerWheel {
    fn set(&mut self, now: i64, callback: Box<dyn FnOnce() + Send>, ms: i64) -> BotMessageTimer {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        self.entries.push(TimerEntry { at: now + ms, callback: Some(callback), cancelled });
        Box::new(move || flag.store(true, Ordering::SeqCst))
    }

    fn take_due(&mut self, now: i64) -> Vec<Box<dyn FnOnce() + Send>> {
        let mut callbacks = Vec::new();
        for entry in &mut self.entries {
            if !entry.cancelled.load(Ordering::SeqCst)
                && entry.at <= now
                && let Some(callback) = entry.callback.take()
            {
                callbacks.push(callback);
            }
        }
        callbacks
    }

    fn pending(&self) -> usize {
        self.entries.iter().filter(|entry| entry.callback.is_some() && !entry.cancelled.load(Ordering::SeqCst)).count()
    }
}

struct Shared {
    _temp: tempfile::TempDir,
    clock: Arc<AtomicI64>,
    enabled: AtomicBool,
    /// Another Aiden has the Bots.
    held_elsewhere: AtomicBool,
    inner_ledger: Arc<dyn BotMessageLedger>,
    ledger_get_hook: Mutex<Option<GetHook>>,
    ledger_update_hook: Mutex<Option<UpdateHook>>,
    roster: Mutex<Vec<BotRosterEntry>>,
    before_roster: Mutex<Option<RosterHook>>,
    bot_exists: Option<BotExistsHook>,
    states: Mutex<HashMap<String, BotSessionState>>,
    submissions: Mutex<HashMap<String, String>>,
    answers: Mutex<HashMap<String, BotReplyOutcome>>,
    waiters: Mutex<HashMap<String, BotReplyWait>>,
    active_waits: Mutex<HashSet<String>>,
    sends: Mutex<Vec<RecordedSend>>,
    send_hook: Mutex<Option<SendHook>>,
    append_hook: Mutex<Option<AppendHook>>,
    notices: Mutex<Vec<Value>>,
    deliveries: Mutex<Vec<BotMessageDeliveryInput>>,
    delivery_fault: Mutex<Option<FaultHook>>,
    errors: Mutex<Vec<String>>,
    timers: Mutex<TimerWheel>,
    listeners: Mutex<HashMap<u64, StateListener>>,
    next_listener: AtomicUsize,
    approvals: BotApprovalRegistry,
    approvals_decide_hook: Mutex<Option<DecideHook>>,
    dispose_current: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    forget_current: Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
    ids: SequentialIds,
}

#[derive(Clone)]
struct RecordedSend {
    bot_id: String,
    input: BotSendInput,
    submission_id: String,
}

impl Shared {
    fn uuid(&self) -> String {
        self.ids.uuid()
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn push_error(&self, error: String) {
        self.errors.lock().unwrap().push(error);
    }

    fn base_send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        let key = format!("{bot_id}:{}", input.request_id);
        if let Some(old) = self.submissions.lock().unwrap().get(&key).cloned() {
            return Ok(BotSendResult { submission_id: old, deduped: true });
        }
        let state = self.states.lock().unwrap().get(bot_id).cloned();
        if let Some(state) = state
            && !matches!(state, BotSessionState::Idle)
        {
            let reason = if matches!(state, BotSessionState::Interrupted { .. }) { "bot_paused" } else { "bot_busy" };
            return Err(BotSessionError::reason(reason, "busy"));
        }
        let submission_id = self.uuid();
        self.submissions.lock().unwrap().insert(key, submission_id.clone());
        self.sends.lock().unwrap().push(RecordedSend {
            bot_id: bot_id.to_owned(),
            input: input.clone(),
            submission_id: submission_id.clone(),
        });
        Ok(BotSendResult { submission_id, deduped: false })
    }

    fn base_append(&self, _bot_id: &str, _kind: &str, data: &Value) {
        let effect_id = data.get("effectId").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut notices = self.notices.lock().unwrap();
        let exists =
            notices.iter().any(|notice| notice.get("effectId").and_then(Value::as_str) == Some(effect_id.as_str()));
        if !exists {
            notices.push(data.clone());
        }
    }

    fn dispose_current(&self) {
        let dispose = self.dispose_current.lock().unwrap().clone();
        if let Some(dispose) = dispose {
            dispose();
        }
    }

    fn forget_current(&self, bot_id: &str) {
        let forget = self.forget_current.lock().unwrap().clone();
        if let Some(forget) = forget {
            forget(bot_id);
        }
    }

    /// Fire every timer due at the current fake time, including timers they schedule for now.
    fn pump(&self) {
        loop {
            let due = {
                let mut wheel = self.timers.lock().unwrap();
                wheel.take_due(self.now())
            };
            if due.is_empty() {
                return;
            }
            for callback in due {
                callback();
            }
        }
    }

    fn pending_timers(&self) -> usize {
        self.timers.lock().unwrap().pending()
    }
}

struct TestLedger {
    shared: Arc<Shared>,
}

impl BotMessageLedger for TestLedger {
    fn receipt(&self, id: &str) -> Result<Option<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.shared.inner_ledger.receipt(id)
    }
    fn receipts(&self) -> Result<Vec<BotMessageReceipt>, BotMessageLedgerUnavailable> {
        self.shared.inner_ledger.receipts()
    }
    fn collect_receipt(&self, id: &str, task_id: &str) -> Result<(), BotMessageLedgerUnavailable> {
        self.shared.inner_ledger.collect_receipt(id, task_id)
    }
    fn get(&self, id: &str) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        let hook = self.shared.ledger_get_hook.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(id),
            None => self.shared.inner_ledger.get(id),
        }
    }
    fn reserve(&self, row: BotMessageDelivery) -> Result<BotMessageReserve, BotMessageLedgerUnavailable> {
        self.shared.inner_ledger.reserve(row)
    }
    fn update(
        &self,
        id: &str,
        change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Result<Option<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        let hook = self.shared.ledger_update_hook.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(id, change),
            None => self.shared.inner_ledger.update(id, change),
        }
    }
    fn open(&self) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.shared.inner_ledger.open()
    }
    fn forget_bot(&self, bot_id: &str) -> Result<Vec<BotMessageDelivery>, BotMessageLedgerUnavailable> {
        self.shared.inner_ledger.forget_bot(bot_id)
    }
}

struct TestSessions {
    shared: Arc<Shared>,
}

impl BotMessageSessions for TestSessions {
    fn ready(&self) -> bool {
        !self.shared.held_elsewhere.load(Ordering::SeqCst)
    }

    fn send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        let hook = self.shared.send_hook.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(bot_id, input),
            None => self.shared.base_send(bot_id, input),
        }
    }

    fn state(&self, bot_id: &str) -> BotSessionState {
        self.shared.states.lock().unwrap().get(bot_id).cloned().unwrap_or(BotSessionState::Idle)
    }

    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Option<String> {
        self.shared.submissions.lock().unwrap().get(&format!("{bot_id}:{request_id}")).cloned()
    }

    fn await_reply(&self, _bot_id: &str, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        assert!(
            !self.shared.active_waits.lock().unwrap().contains(submission_id),
            "only one active wait owns a submission"
        );
        self.shared.active_waits.lock().unwrap().insert(submission_id.to_owned());
        if let Some(outcome) = self.shared.answers.lock().unwrap().get(submission_id).cloned() {
            self.shared.active_waits.lock().unwrap().remove(submission_id);
            done(outcome);
            return Box::new(|| {});
        }
        self.shared.waiters.lock().unwrap().insert(submission_id.to_owned(), done);
        let shared = Arc::clone(&self.shared);
        let submission = submission_id.to_owned();
        Box::new(move || {
            shared.waiters.lock().unwrap().remove(&submission);
            shared.active_waits.lock().unwrap().remove(&submission);
        })
    }

    fn mark_silent(&self, _bot_id: &str, _submission_id: &str) {}

    fn append_entry(&self, bot_id: &str, kind: &str, data: Value) -> Result<(), String> {
        let hook = self.shared.append_hook.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(bot_id, kind, &data),
            None => {
                self.shared.base_append(bot_id, kind, &data);
                Ok(())
            }
        }
    }

    fn await_message_task_settlement(
        &self,
        _bot_id: &str,
        _task_id: &str,
        _done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }
}

struct TestApprovals {
    shared: Arc<Shared>,
}

impl BotApprovals for TestApprovals {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt> {
        self.shared.approvals.pending(bot_id)
    }

    fn decide(&self, wait_id: &str, answer: BotApprovalAnswer, scope: Option<&str>, source: &str) -> bool {
        let hook = self.shared.approvals_decide_hook.lock().unwrap().clone();
        match hook {
            Some(hook) => hook(wait_id, answer, scope, Some(source)),
            None => self.shared.approvals.decide_wait(wait_id, answer, scope, source),
        }
    }

    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.shared.approvals.subscribe(listener)
    }
}

struct Harness {
    shared: Arc<Shared>,
    courier: Arc<BotMessageCourier>,
}

fn default_roster() -> Vec<BotRosterEntry> {
    ["A", "B", "C"]
        .iter()
        .map(|id| BotRosterEntry {
            id: (*id).to_owned(),
            name: (*id).to_owned(),
            purpose: "help".to_owned(),
            accepts_messages: true,
            sends_messages: true,
            unavailable: None,
        })
        .collect()
}

fn roster_entry(
    id: &str,
    name: &str,
    accepts: bool,
    sends: bool,
    unavailable: Option<BotRosterUnavailable>,
) -> BotRosterEntry {
    BotRosterEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        purpose: "help".to_owned(),
        accepts_messages: accepts,
        sends_messages: sends,
        unavailable,
    }
}

impl Harness {
    fn setup() -> Self {
        Self::setup_with(None, None)
    }

    fn setup_with(bot_exists: Option<BotExistsHook>, before_roster: Option<RosterHook>) -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let file = temp.path().join("bot-messages.json");
        let clock = Arc::new(AtomicI64::new(1_000));
        let ledger_clock = Arc::clone(&clock);
        let ledger_file = file.clone();
        let inner_ledger = create_bot_message_ledger(BotMessageLedgerOptions::new(
            move || ledger_file.clone(),
            move || ledger_clock.load(Ordering::SeqCst),
        ));
        let shared = Arc::new(Shared {
            _temp: temp,
            clock,
            enabled: AtomicBool::new(true),
            held_elsewhere: AtomicBool::new(false),
            inner_ledger,
            ledger_get_hook: Mutex::new(None),
            ledger_update_hook: Mutex::new(None),
            roster: Mutex::new(default_roster()),
            before_roster: Mutex::new(before_roster),
            bot_exists,
            states: Mutex::new(HashMap::new()),
            submissions: Mutex::new(HashMap::new()),
            answers: Mutex::new(HashMap::new()),
            waiters: Mutex::new(HashMap::new()),
            active_waits: Mutex::new(HashSet::new()),
            sends: Mutex::new(Vec::new()),
            send_hook: Mutex::new(None),
            append_hook: Mutex::new(None),
            notices: Mutex::new(Vec::new()),
            deliveries: Mutex::new(Vec::new()),
            delivery_fault: Mutex::new(None),
            errors: Mutex::new(Vec::new()),
            timers: Mutex::new(TimerWheel { entries: Vec::new() }),
            listeners: Mutex::new(HashMap::new()),
            next_listener: AtomicUsize::new(1),
            approvals: BotApprovalRegistry::new(),
            approvals_decide_hook: Mutex::new(None),
            dispose_current: Mutex::new(None),
            forget_current: Mutex::new(None),
            ids: SequentialIds::new(7, 0),
        });
        let courier = Self::create_courier(&shared);
        let harness = Self { shared, courier };
        harness.courier.start().expect("start");
        harness
    }

    fn create_courier(shared: &Arc<Shared>) -> Arc<BotMessageCourier> {
        let ledger = Arc::new(TestLedger { shared: Arc::clone(shared) });
        let sessions = Arc::new(TestSessions { shared: Arc::clone(shared) });
        let approvals = Arc::new(TestApprovals { shared: Arc::clone(shared) });
        let roster_shared = Arc::clone(shared);
        let roster = Arc::new(move || -> Result<Vec<BotRosterEntry>, String> {
            if let Some(hook) = roster_shared.before_roster.lock().unwrap().clone() {
                hook()?;
            }
            Ok(roster_shared.roster.lock().unwrap().clone())
        });
        let enabled_shared = Arc::clone(shared);
        let listeners_shared = Arc::clone(shared);
        let deliver_shared = Arc::clone(shared);
        let now_shared = Arc::clone(shared);
        let timer_shared = Arc::clone(shared);
        let report_shared = Arc::clone(shared);
        let courier = Arc::new(BotMessageCourier::new(BotMessageCourierDeps {
            ledger,
            sessions,
            roster,
            bot_exists: shared.bot_exists.clone(),
            enabled: Arc::new(move || enabled_shared.enabled.load(Ordering::SeqCst)),
            approvals,
            on_state_change: Arc::new(move |listener| {
                let id = listeners_shared.next_listener.fetch_add(1, Ordering::SeqCst) as u64;
                listeners_shared.listeners.lock().unwrap().insert(id, listener);
                let shared = Arc::clone(&listeners_shared);
                Box::new(move || {
                    shared.listeners.lock().unwrap().remove(&id);
                })
            }),
            deliver: Some(Arc::new(move |input: BotMessageDeliveryInput| -> Result<(), String> {
                if let Some(fault) = deliver_shared.delivery_fault.lock().unwrap().clone() {
                    fault()?;
                }
                let mut deliveries = deliver_shared.deliveries.lock().unwrap();
                if !deliveries.iter().any(|existing| existing.dedupe_key == input.dedupe_key) {
                    deliveries.push(input);
                }
                Ok(())
            })),
            now: Arc::new(move || now_shared.now()),
            set_timer: Arc::new(move |callback: Box<dyn FnOnce() + Send>, ms: i64| -> BotMessageTimer {
                let now = timer_shared.now();
                timer_shared.timers.lock().unwrap().set(now, callback, ms)
            }),
            report: Some(Arc::new(move |error: &str| report_shared.push_error(error.to_owned()))),
        }));
        let dispose_courier = Arc::clone(&courier);
        *shared.dispose_current.lock().unwrap() = Some(Arc::new(move || dispose_courier.dispose()));
        let forget_courier = Arc::clone(&courier);
        *shared.forget_current.lock().unwrap() = Some(Arc::new(move |bot_id: &str| {
            let _ = forget_courier.forget_bot(bot_id);
        }));
        courier
    }

    fn uuid(&self) -> String {
        self.shared.uuid()
    }

    fn pump(&self) {
        self.shared.pump();
    }

    fn post(&self) -> BotMessagePostResult {
        self.post_with("A", "B", vec![None], &self.uuid())
    }

    fn post_from(&self, from: &str, target: &str) -> BotMessagePostResult {
        self.post_with(from, target, vec![None], &self.uuid())
    }

    fn post_ids(&self, from: &str, target: &str, ids: Vec<Option<String>>) -> BotMessagePostResult {
        self.post_with(from, target, ids, &self.uuid())
    }

    fn post_with(&self, from: &str, target: &str, ids: Vec<Option<String>>, delivery_id: &str) -> BotMessagePostResult {
        let mut input = BotMessagePost::new(from, target, "hello", delivery_id);
        input.run_request_ids = ids;
        self.courier.post(input)
    }

    fn sends(&self) -> Vec<RecordedSend> {
        self.shared.sends.lock().unwrap().clone()
    }

    fn sends_len(&self) -> usize {
        self.shared.sends.lock().unwrap().len()
    }

    fn notices(&self) -> Vec<Value> {
        self.shared.notices.lock().unwrap().clone()
    }

    fn notices_len(&self) -> usize {
        self.shared.notices.lock().unwrap().len()
    }

    fn deliveries(&self) -> Vec<BotMessageDeliveryInput> {
        self.shared.deliveries.lock().unwrap().clone()
    }

    fn deliveries_len(&self) -> usize {
        self.shared.deliveries.lock().unwrap().len()
    }

    fn errors(&self) -> Vec<String> {
        self.shared.errors.lock().unwrap().clone()
    }

    fn pending_timers(&self) -> usize {
        self.shared.pending_timers()
    }

    fn set_roster(&self, roster: Vec<BotRosterEntry>) {
        *self.shared.roster.lock().unwrap() = roster;
    }

    fn remove(&self, id: &str) {
        self.shared.roster.lock().unwrap().retain(|entry| entry.id != id);
    }

    fn toggle(&self) {
        self.shared.enabled.store(false, Ordering::SeqCst);
    }

    fn set_state(&self, bot_id: &str, state: BotSessionState) {
        self.shared.states.lock().unwrap().insert(bot_id.to_owned(), state);
    }

    fn finish(&self, index: usize, text: &str) {
        self.finish_outcome(index, BotReplyOutcome::Completed { text: text.to_owned() });
    }

    fn finish_outcome(&self, index: usize, outcome: BotReplyOutcome) {
        let id = self.sends()[index].submission_id.clone();
        self.shared.answers.lock().unwrap().insert(id.clone(), outcome.clone());
        let waiter = self.shared.waiters.lock().unwrap().remove(&id);
        if let Some(done) = waiter {
            self.shared.active_waits.lock().unwrap().remove(&id);
            done(outcome);
        }
    }

    fn set_delivery_fault(&self, fault: Option<FaultHook>) {
        *self.shared.delivery_fault.lock().unwrap() = fault;
    }

    fn set_send_hook(&self, hook: Option<SendHook>) {
        *self.shared.send_hook.lock().unwrap() = hook;
    }

    fn set_append_hook(&self, hook: Option<AppendHook>) {
        *self.shared.append_hook.lock().unwrap() = hook;
    }

    fn set_ledger_get_hook(&self, hook: Option<GetHook>) {
        *self.shared.ledger_get_hook.lock().unwrap() = hook;
    }

    fn set_ledger_update_hook(&self, hook: Option<UpdateHook>) {
        *self.shared.ledger_update_hook.lock().unwrap() = hook;
    }

    fn set_approvals_decide_hook(&self, hook: Option<DecideHook>) {
        *self.shared.approvals_decide_hook.lock().unwrap() = hook;
    }

    fn ledger_get(&self, id: &str) -> Option<BotMessageDelivery> {
        self.shared.inner_ledger.get(id).expect("ledger get")
    }

    fn ledger_open(&self) -> Vec<BotMessageDelivery> {
        self.shared.inner_ledger.open().expect("ledger open")
    }

    fn ledger_update(
        &self,
        id: &str,
        mut change: impl FnMut(&BotMessageDelivery) -> BotMessageDelivery,
    ) -> Option<BotMessageDelivery> {
        self.shared.inner_ledger.update(id, &mut change).expect("ledger update")
    }

    fn approvals(&self) -> &BotApprovalRegistry {
        &self.shared.approvals
    }

    fn advance(&self, ms: i64) {
        self.shared.clock.fetch_add(ms, Ordering::SeqCst);
        self.shared.pump();
    }

    fn until(&self, predicate: impl Fn() -> bool) {
        self.wait(predicate);
        assert_eq!(self.errors(), Vec::<String>::new());
    }

    fn wait(&self, predicate: impl Fn() -> bool) {
        self.shared.pump();
        if !predicate() {
            panic!("Timed out waiting for courier transition");
        }
    }

    fn errors_cleared(&self) {
        self.shared.errors.lock().unwrap().clear();
    }

    fn restart(&mut self) {
        self.courier.dispose();
        assert_eq!(self.pending_timers(), 0, "all courier timers are cancelled before removing storage");
        self.courier = Self::create_courier(&self.shared);
        self.courier.start().expect("start");
        self.courier.start().expect("start");
    }
}

fn approval_owner(sends: &[RecordedSend], index: usize, with_person: bool) -> BotApprovalOwner {
    let sent = &sends[index];
    let mut inputs = Vec::new();
    if with_person {
        inputs.push(BotApprovalOwnerInput {
            submission_id: "person".to_owned(),
            request_id: Some("human".to_owned()),
            bot_message: None,
        });
    }
    inputs.push(BotApprovalOwnerInput {
        submission_id: sent.submission_id.clone(),
        request_id: Some(sent.input.request_id.clone()),
        bot_message: sent.input.bot_message.clone(),
    });
    BotApprovalOwner { run_id: "real".to_owned(), inputs }
}

fn approval_request(bot_id: &str, wait_id: &str, summary: &str, owner: Option<BotApprovalOwner>) -> BotApprovalRequest {
    BotApprovalRequest {
        bot_id: bot_id.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: "call".to_owned(),
        authorization_fingerprint: "courier-approval-fingerprint".to_owned(),
        tool_name: "change".to_owned(),
        summary: summary.to_owned(),
        signal: None,
        owner,
    }
}

fn notice_outcome(value: &Value) -> Option<String> {
    value.get("outcome").and_then(Value::as_str).map(str::to_owned)
}

fn notice_text(value: &Value) -> Option<String> {
    value.get("text").and_then(Value::as_str).map(str::to_owned)
}

fn notice_bot_name(value: &Value) -> Option<String> {
    value.get("botName").and_then(Value::as_str).map(str::to_owned)
}

fn sent_id(result: &BotMessagePostResult) -> String {
    result.delivery_id().expect("sent").to_owned()
}

/// ts: post accepts durably without any session call and later carries one final reply
#[test]
fn post_accepts_durably_without_any_session_call_and_later_carries_one_final_reply() {
    let mut f = Harness::setup();
    let result = f.post();
    assert_eq!(result.status(), "sent");
    assert_eq!(f.sends_len(), 0);
    f.until(|| f.sends_len() == 1);
    f.finish(0, "B answer");
    f.until(|| f.sends_len() == 2);
    let sends = f.sends();
    assert_eq!(sends[1].bot_id, "A");
    assert!(sends[1].input.request_id.starts_with("botreply:"));
    f.finish(1, "For the person");
    f.until(|| f.deliveries_len() == 1);
    assert_eq!(f.deliveries()[0].title, "B replied");
    f.restart();
    assert_eq!(f.sends_len(), 2);
    assert_eq!(f.deliveries_len(), 1);
}

/// ts: accepted relays use identity reads after the posting roster check
#[test]
fn accepted_relays_use_identity_reads_after_the_posting_roster_check() {
    let accepted = Arc::new(AtomicBool::new(false));
    let roster_reads = Arc::new(AtomicUsize::new(0));
    let roster_reads_hook = Arc::clone(&roster_reads);
    let accepted_hook = Arc::clone(&accepted);
    let f = Harness::setup_with(
        Some(Arc::new(|id: &str| Ok(["A", "B", "C"].contains(&id)))),
        Some(Arc::new(move || {
            roster_reads_hook.fetch_add(1, Ordering::SeqCst);
            if accepted_hook.load(Ordering::SeqCst) {
                return Err("injected full-roster failure".to_owned());
            }
            Ok(())
        })),
    );
    assert_eq!(f.post().status(), "sent");
    accepted.store(true, Ordering::SeqCst);
    f.wait(|| f.sends_len() > 0 || !f.errors().is_empty());
    assert_eq!(f.errors(), Vec::<String>::new(), "the identity-only relay ignores the injected full-roster failure");
    assert_eq!(f.sends()[0].bot_id, "B");
    f.finish(0, "Pong");
    f.until(|| f.sends_len() == 2);
    assert_eq!(f.sends()[1].bot_id, "A");
    f.finish(1, "Beta says Pong");
    f.until(|| f.deliveries_len() == 1);
    assert_eq!(roster_reads.load(Ordering::SeqCst), 1, "posting still performs the full availability checks");
}

/// ts: identity-only dispatch refuses ${unavailable} without invoking a session
#[test]
fn identity_only_dispatch_refuses_missing_without_invoking_a_session() {
    let f = Harness::setup_with(Some(Arc::new(|id: &str| Ok(id != "B"))), None);
    let result = f.post();
    assert_eq!(result.status(), "sent");
    let delivery_id = sent_id(&result);
    f.wait(|| f.notices_len() > 0 || !f.errors().is_empty() || f.sends_len() > 0);
    assert_eq!(f.sends_len(), 0, "existence never authorizes sending to an absent or unreadable Bot");
    assert!(f.errors().is_empty());
    assert_eq!(f.ledger_get(&delivery_id).expect("row").status, BotMessageDeliveryStatus::Failed);
}

/// ts: identity-only dispatch refuses ${unavailable} without invoking a session
#[test]
fn identity_only_dispatch_refuses_read_error_without_invoking_a_session() {
    let failure = "Bot identity store unavailable";
    let failure_hook = failure.to_owned();
    let f = Harness::setup_with(
        Some(Arc::new(move |id: &str| {
            if id != "B" {
                return Ok(true);
            }
            Err(failure_hook.clone())
        })),
        None,
    );
    let result = f.post();
    assert_eq!(result.status(), "sent");
    let delivery_id = sent_id(&result);
    f.wait(|| f.notices_len() > 0 || !f.errors().is_empty() || f.sends_len() > 0);
    assert_eq!(f.sends_len(), 0, "existence never authorizes sending to an absent or unreadable Bot");
    assert_eq!(f.errors(), vec![failure.to_owned()]);
    assert_eq!(f.ledger_get(&delivery_id).expect("row").status, BotMessageDeliveryStatus::Delivered);
}

/// ts: deletion during the final ${leg} identity read fences a late positive result
#[test]
fn deletion_during_the_final_target_identity_read_fences_a_late_positive_result() {
    let reads = Arc::new(AtomicUsize::new(0));
    let shared_slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::new(Mutex::new(None));
    let reads_hook = Arc::clone(&reads);
    let shared_hook = Arc::clone(&shared_slot);
    let f = Harness::setup_with(
        Some(Arc::new(move |id: &str| {
            if id == "B"
                && reads_hook.fetch_add(1, Ordering::SeqCst) + 1 == 2
                && let Some(shared) = shared_hook.lock().unwrap().as_ref()
            {
                shared.forget_current("B");
            }
            Ok(true)
        })),
        None,
    );
    *shared_slot.lock().unwrap() = Some(Arc::clone(&f.shared));
    let posted = f.post();
    assert_eq!(posted.status(), "sent");
    f.pump();
    assert_eq!(
        f.sends().iter().map(|send| send.bot_id.clone()).collect::<Vec<_>>(),
        Vec::<String>::new(),
        "the final identity result cannot start a deleted target turn"
    );
}

/// ts: deletion during the final ${leg} identity read fences a late positive result
#[test]
fn deletion_during_the_final_reply_identity_read_fences_a_late_positive_result() {
    let reads = Arc::new(AtomicUsize::new(0));
    let shared_slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::new(Mutex::new(None));
    let reads_hook = Arc::clone(&reads);
    let shared_hook = Arc::clone(&shared_slot);
    let f = Harness::setup_with(
        Some(Arc::new(move |id: &str| {
            if id == "A"
                && reads_hook.fetch_add(1, Ordering::SeqCst) + 1 == 2
                && let Some(shared) = shared_hook.lock().unwrap().as_ref()
            {
                shared.forget_current("A");
            }
            Ok(true)
        })),
        None,
    );
    *shared_slot.lock().unwrap() = Some(Arc::clone(&f.shared));
    let posted = f.post();
    assert_eq!(posted.status(), "sent");
    f.until(|| f.sends_len() == 1);
    f.finish(0, "Pong");
    f.pump();
    assert_eq!(
        f.sends().iter().map(|send| send.bot_id.clone()).collect::<Vec<_>>(),
        vec!["B".to_owned()],
        "the final identity result cannot start a deleted reply turn"
    );
}

/// ts: a positive identity read still submits through the fresh session refusal
#[test]
fn a_positive_identity_read_still_submits_through_the_fresh_session_refusal() {
    let f = Harness::setup_with(Some(Arc::new(|_id: &str| Ok(true))), None);
    let checked = Arc::new(AtomicUsize::new(0));
    let checked_hook = Arc::clone(&checked);
    f.set_send_hook(Some(Arc::new(move |_bot: &str, _input: &BotSendInput| {
        checked_hook.fetch_add(1, Ordering::SeqCst);
        Err(BotSessionError::reason("paused_by_person", "paused after posting"))
    })));
    let result = f.post();
    let delivery_id = sent_id(&result);
    f.until(|| f.notices_len() == 1);
    assert_eq!(checked.load(Ordering::SeqCst), 1);
    assert_eq!(f.sends_len(), 0);
    assert_eq!(f.ledger_get(&delivery_id).expect("row").status, BotMessageDeliveryStatus::Failed);
}

/// ts: busy targets expire with one notice and no queued session input
#[test]
fn busy_targets_expire_with_one_notice_and_no_queued_session_input() {
    let mut f = Harness::setup();
    f.set_state("B", BotSessionState::Running { submission_id: "human".to_owned() });
    f.post();
    f.advance(10);
    assert_eq!(f.sends_len(), 0);
    f.advance(1_800_001);
    f.until(|| f.notices_len() == 1);
    assert_eq!(notice_outcome(&f.notices()[0]).as_deref(), Some("expired"));
    assert_eq!(f.sends_len(), 0);
    assert_eq!(
        f.shared.states.lock().unwrap().get("B"),
        Some(&BotSessionState::Running { submission_id: "human".to_owned() })
    );
    f.restart();
    assert_eq!(f.notices_len(), 1);
}

/// ts: a paused sender gets the saved answer as display text and no model turn
#[test]
fn a_paused_sender_gets_the_saved_answer_as_display_text_and_no_model_turn() {
    let f = Harness::setup();
    f.post();
    f.until(|| f.sends_len() == 1);
    f.set_state("A", BotSessionState::Interrupted { submission_id: "person".to_owned() });
    f.finish(0, "Saved answer");
    f.until(|| f.notices_len() == 1);
    assert_eq!(f.sends_len(), 1);
    assert_eq!(notice_text(&f.notices()[0]).as_deref(), Some("Saved answer"));
}

/// ts: accepted intent is recovered without a submission, switches do not cancel it
#[test]
fn accepted_intent_is_recovered_without_a_submission_switches_do_not_cancel_it() {
    let mut f = Harness::setup();
    let result = f.post();
    assert_eq!(result.status(), "sent");
    f.toggle();
    f.restart();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "[SILENT]");
    f.until(|| f.notices_len() == 1);
    assert_eq!(notice_outcome(&f.notices()[0]).as_deref(), Some("silent"));
    assert_eq!(f.sends_len(), 1);
}

/// ts: nested exchange sends exactly one origin reply, childFirst=${childFirst}
#[test]
fn nested_exchange_sends_exactly_one_origin_reply_child_first_false() {
    let mut f = Harness::setup();
    let first = f.post();
    assert_eq!(first.status(), "sent");
    let first_id = sent_id(&first);
    f.until(|| f.sends_len() == 1);
    let parent_request_id = f.sends()[0].input.request_id.clone();
    let child = f.post_ids("B", "C", vec![Some(parent_request_id)]);
    assert_eq!(child.status(), "sent");
    f.until(|| f.sends_len() == 2);
    f.finish(0, "Initial answer");
    f.advance(15);
    assert_eq!(f.sends_len(), 2);
    f.finish(1, "Child answer");
    f.until(|| f.sends_len() == 3);
    assert_eq!(f.sends()[2].bot_id, "B");
    f.finish(2, "Combined answer");
    f.until(|| f.sends_len() == 4);
    assert_eq!(f.sends()[3].bot_id, "A");
    assert_eq!(f.sends()[3].input.request_id, format!("botreply:{first_id}"));
    f.finish(3, "Person answer");
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.sends().iter().filter(|send| send.bot_id == "A").count(), 1);
}

/// ts: nested exchange sends exactly one origin reply, childFirst=${childFirst}
#[test]
fn nested_exchange_sends_exactly_one_origin_reply_child_first_true() {
    let mut f = Harness::setup();
    let first = f.post();
    assert_eq!(first.status(), "sent");
    let first_id = sent_id(&first);
    f.until(|| f.sends_len() == 1);
    let parent_request_id = f.sends()[0].input.request_id.clone();
    let child = f.post_ids("B", "C", vec![Some(parent_request_id)]);
    assert_eq!(child.status(), "sent");
    f.until(|| f.sends_len() == 2);
    f.finish(1, "Child answer");
    f.advance(15);
    assert_eq!(f.sends_len(), 2);
    f.finish(0, "Initial answer");
    f.until(|| f.sends_len() == 3);
    assert_eq!(f.sends()[2].bot_id, "B");
    f.finish(2, "Combined answer");
    f.until(|| f.sends_len() == 4);
    assert_eq!(f.sends()[3].bot_id, "A");
    assert_eq!(f.sends()[3].input.request_id, format!("botreply:{first_id}"));
    f.finish(3, "Person answer");
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.sends().iter().filter(|send| send.bot_id == "A").count(), 1);
}

/// ts: all owned approvals are denied by expiry, and waiting notices publish while target waits
#[test]
fn all_owned_approvals_are_denied_by_expiry_and_waiting_notices_publish_while_target_waits() {
    let f = Harness::setup();
    let result = f.post();
    assert_eq!(result.status(), "sent");
    f.until(|| f.sends_len() == 1);
    let owner = approval_owner(&f.sends(), 0, true);
    let one = f.approvals().request(&approval_request("B", "one", "one", Some(owner.clone())));
    let two = f.approvals().request(&approval_request("B", "two", "two", Some(owner)));
    f.until(|| f.notices_len() == 2);
    f.advance(1_800_001);
    let decisions: Vec<(BotApprovalAnswer, String)> = [one.decision(), two.decision()]
        .into_iter()
        .flatten()
        .map(|decision| (decision.answer, decision.source))
        .collect();
    assert_eq!(
        decisions,
        vec![(BotApprovalAnswer::Deny, "expiry".to_owned()), (BotApprovalAnswer::Deny, "expiry".to_owned())]
    );
    f.until(|| f.notices_len() == 3);
    assert_eq!(notice_outcome(&f.notices()[2]).as_deref(), Some("gave_up"));
    f.finish(0, "late");
    f.advance(5);
    assert_eq!(f.sends_len(), 1);
}

/// ts: deletion removes envelopes and fences late worker writes
#[test]
fn deletion_removes_envelopes_and_fences_late_worker_writes() {
    let f = Harness::setup();
    let result = f.post();
    let delivery_id = sent_id(&result);
    f.until(|| f.sends_len() == 1);
    f.remove("A");
    f.courier.forget_bot("A").expect("forget");
    f.finish(0, "late");
    f.advance(10);
    assert_eq!(f.ledger_get(&delivery_id), None);
    assert_eq!(f.sends_len(), 1);
    assert_eq!(f.notices_len(), 0);
}

/// ts: a claimed delivery is never an unlimited approval wait after terminal expiry
#[test]
fn a_claimed_delivery_is_never_an_unlimited_approval_wait_after_terminal_expiry() {
    let f = Harness::setup();
    let result = f.post();
    assert_eq!(result.status(), "sent");
    f.until(|| f.sends_len() == 1);
    f.advance(1_800_001);
    let window = f
        .courier
        .announce_waiting("B", &[Some(f.sends()[0].input.request_id.clone())], "late", "late-card")
        .expect("announce");
    assert!(window.expect("window").expired);
    let error =
        f.courier.announce_waiting("B", &[Some("bot:broken".to_owned())], "bad", "bad-card").expect_err("broken id");
    assert!(error.contains("unavailable"), "{error}");
    let error = f
        .courier
        .announce_waiting(
            "B",
            &[Some("bot:J:1:11111111-2222-4333-8444-555555555555".to_owned())],
            "missing",
            "missing-card",
        )
        .expect_err("missing delivery");
    assert!(error.contains("unavailable"), "{error}");
    assert_eq!(
        f.courier.announce_waiting("B", &[Some("person".to_owned())], "ordinary", "person-card").expect("person"),
        None
    );
}

/// ts: deleting the target retains one surviving peer failure notice
#[test]
fn deleting_the_target_retains_one_surviving_peer_failure_notice() {
    let mut f = Harness::setup();
    let result = f.post();
    let delivery_id = sent_id(&result);
    f.until(|| f.sends_len() == 1);
    f.remove("B");
    f.courier.forget_bot("B").expect("forget");
    f.until(|| f.notices_len() == 1);
    assert_eq!(notice_outcome(&f.notices()[0]).as_deref(), Some("failed"));
    assert_eq!(f.ledger_get(&delivery_id), None);
    f.restart();
    assert_eq!(f.notices_len(), 1);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryPhase {
    Target,
    Reply,
    Notice,
}

fn phase_label(phase: RecoveryPhase) -> &'static str {
    match phase {
        RecoveryPhase::Target => "target",
        RecoveryPhase::Reply => "reply",
        RecoveryPhase::Notice => "notice",
    }
}

fn install_crash_after(phase: RecoveryPhase) -> (Harness, Arc<AtomicBool>) {
    let f = Harness::setup();
    let crashed = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&f.shared);
    let crashed_send = Arc::clone(&crashed);
    f.set_send_hook(Some(Arc::new(move |bot: &str, input: &BotSendInput| {
        let result = shared.base_send(bot, input);
        let is_reply = input.request_id.starts_with("botreply:");
        let crash = match phase {
            RecoveryPhase::Target => !is_reply,
            RecoveryPhase::Reply => is_reply,
            RecoveryPhase::Notice => false,
        };
        if crash && !crashed_send.swap(true, Ordering::SeqCst) {
            shared.dispose_current();
            return Err(BotSessionError { message: "simulated process loss".to_owned(), reason: None, name: None });
        }
        result
    })));
    let shared = Arc::clone(&f.shared);
    let crashed_append = Arc::clone(&crashed);
    f.set_append_hook(Some(Arc::new(move |bot: &str, kind: &str, data: &Value| {
        shared.base_append(bot, kind, data);
        if phase == RecoveryPhase::Notice && !crashed_append.swap(true, Ordering::SeqCst) {
            shared.dispose_current();
            return Err("simulated process loss".to_owned());
        }
        Ok(())
    })));
    let _ = phase_label(phase);
    (f, crashed)
}

/// ts: recovery after ${phase} destination write before acknowledgement
#[test]
fn recovery_after_target_destination_write_before_acknowledgement() {
    let (mut f, crashed) = install_crash_after(RecoveryPhase::Target);
    f.post();
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.errors_cleared();
    f.restart();
    f.finish(0, "answer");
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.until(|| f.deliveries_len() == 1);
    assert_eq!(f.sends().iter().filter(|send| !send.input.request_id.starts_with("botreply:")).count(), 1);
    assert_eq!(f.sends().iter().filter(|send| send.input.request_id.starts_with("botreply:")).count(), 1);
    f.restart();
    assert_eq!(f.notices_len(), 0);
}

/// ts: recovery after ${phase} destination write before acknowledgement
#[test]
fn recovery_after_reply_destination_write_before_acknowledgement() {
    let (mut f, crashed) = install_crash_after(RecoveryPhase::Reply);
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.errors_cleared();
    f.restart();
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.until(|| f.deliveries_len() == 1);
    assert_eq!(f.sends().iter().filter(|send| !send.input.request_id.starts_with("botreply:")).count(), 1);
    assert_eq!(f.sends().iter().filter(|send| send.input.request_id.starts_with("botreply:")).count(), 1);
    f.restart();
    assert_eq!(f.notices_len(), 0);
}

/// ts: recovery after ${phase} destination write before acknowledgement
#[test]
fn recovery_after_notice_destination_write_before_acknowledgement() {
    let (mut f, crashed) = install_crash_after(RecoveryPhase::Notice);
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "[SILENT]");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.errors_cleared();
    f.restart();
    f.until(|| f.notices_len() == 1);
    f.restart();
    assert_eq!(f.notices_len(), 1);
}

fn install_crash_before(phase: RecoveryPhase) -> (Harness, Arc<AtomicBool>) {
    let f = Harness::setup();
    let crashed = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&f.shared);
    let crashed_send = Arc::clone(&crashed);
    f.set_send_hook(Some(Arc::new(move |bot: &str, input: &BotSendInput| {
        let is_reply = input.request_id.starts_with("botreply:");
        let crash = match phase {
            RecoveryPhase::Target => !is_reply,
            RecoveryPhase::Reply => is_reply,
            RecoveryPhase::Notice => false,
        };
        if crash && !crashed_send.swap(true, Ordering::SeqCst) {
            shared.dispose_current();
            return Err(BotSessionError { message: "simulated process loss".to_owned(), reason: None, name: None });
        }
        shared.base_send(bot, input)
    })));
    let shared = Arc::clone(&f.shared);
    let crashed_append = Arc::clone(&crashed);
    f.set_append_hook(Some(Arc::new(move |bot: &str, kind: &str, data: &Value| {
        if phase == RecoveryPhase::Notice && !crashed_append.swap(true, Ordering::SeqCst) {
            shared.dispose_current();
            return Err("simulated process loss".to_owned());
        }
        shared.base_append(bot, kind, data);
        Ok(())
    })));
    (f, crashed)
}

/// ts: recovery before ${phase} destination write
#[test]
fn recovery_before_target_destination_write() {
    let (mut f, crashed) = install_crash_before(RecoveryPhase::Target);
    f.post();
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.restart();
    f.errors_cleared();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.sends_len(), 2);
    assert_eq!(f.notices_len(), 0);
}

/// ts: recovery before ${phase} destination write
#[test]
fn recovery_before_reply_destination_write() {
    let (mut f, crashed) = install_crash_before(RecoveryPhase::Reply);
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.restart();
    f.errors_cleared();
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.sends_len(), 2);
    assert_eq!(f.notices_len(), 0);
}

/// ts: recovery before ${phase} destination write
#[test]
fn recovery_before_notice_destination_write() {
    let (mut f, crashed) = install_crash_before(RecoveryPhase::Notice);
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "[SILENT]");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.restart();
    f.errors_cleared();
    f.until(|| f.notices_len() == 1);
    f.restart();
    assert_eq!(f.sends_len(), 1);
    assert_eq!(f.notices_len(), 1);
}

fn install_terminal_crash(after: bool) -> (Harness, Arc<AtomicBool>) {
    let f = Harness::setup();
    let crashed = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&f.shared);
    let crashed_hook = Arc::clone(&crashed);
    f.set_ledger_update_hook(Some(Arc::new(
        move |id: &str, change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery| {
            if !crashed_hook.load(Ordering::SeqCst) {
                let current = shared.inner_ledger.get(id)?;
                if let Some(current) = current
                    && current.status == BotMessageDeliveryStatus::Delivered
                {
                    let next = change(&current.clone());
                    if next.status == BotMessageDeliveryStatus::Answered {
                        crashed_hook.store(true, Ordering::SeqCst);
                        if after {
                            let _committed = shared.inner_ledger.update(id, change)?;
                        }
                        shared.dispose_current();
                        return Err(BotMessageLedgerUnavailable::new("simulated process loss"));
                    }
                }
            }
            shared.inner_ledger.update(id, change)
        },
    )));
    (f, crashed)
}

/// ts: recovery ${after ? "after" : "before"} terminal transition
#[test]
fn recovery_before_terminal_transition() {
    let (mut f, crashed) = install_terminal_crash(false);
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.errors_cleared();
    f.restart();
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.sends_len(), 2);
    assert_eq!(f.deliveries_len(), 1);
}

/// ts: recovery ${after ? "after" : "before"} terminal transition
#[test]
fn recovery_after_terminal_transition() {
    let (mut f, crashed) = install_terminal_crash(true);
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.errors_cleared();
    f.restart();
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.sends_len(), 2);
    assert_eq!(f.deliveries_len(), 1);
}

/// ts: funnel failure before acknowledgement replays the stable notification id
#[test]
fn funnel_failure_before_acknowledgement_replays_the_stable_notification_id() {
    let mut f = Harness::setup();
    let crashed = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&f.shared);
    let crashed_hook = Arc::clone(&crashed);
    f.set_delivery_fault(Some(Arc::new(move || {
        if !crashed_hook.swap(true, Ordering::SeqCst) {
            shared.dispose_current();
            return Err("simulated process loss".to_owned());
        }
        Ok(())
    })));
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.restart();
    f.errors_cleared();
    f.until(|| f.deliveries_len() == 1);
    f.restart();
    assert_eq!(f.deliveries_len(), 1);
    assert_eq!(f.sends_len(), 2);
}

/// ts: a crash after funnel delivery before ledger acknowledgement keeps one effective notification
#[test]
fn a_crash_after_funnel_delivery_before_ledger_acknowledgement_keeps_one_effective_notification() {
    let mut f = Harness::setup();
    let crashed = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&f.shared);
    let crashed_hook = Arc::clone(&crashed);
    f.set_ledger_update_hook(Some(Arc::new(
        move |id: &str, change: &mut dyn FnMut(&BotMessageDelivery) -> BotMessageDelivery| {
            if !crashed_hook.load(Ordering::SeqCst) {
                let current = shared.inner_ledger.get(id)?;
                let deliveries = shared.deliveries.lock().unwrap().len();
                let pending_notification = current.as_ref().is_some_and(|current| {
                    current.effects.iter().any(|effect| {
                        effect.kind == BotMessageEffectKind::Notification && effect.acknowledged_at.is_none()
                    })
                });
                if deliveries == 1 && pending_notification {
                    crashed_hook.store(true, Ordering::SeqCst);
                    shared.dispose_current();
                    return Err(BotMessageLedgerUnavailable::new("simulated process loss"));
                }
            }
            shared.inner_ledger.update(id, change)
        },
    )));
    f.post();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "answer");
    f.until(|| f.sends_len() == 2);
    f.finish(1, "person answer");
    f.wait(|| crashed.load(Ordering::SeqCst));
    f.restart();
    f.errors_cleared();
    f.until(|| f.ledger_open().is_empty());
    assert_eq!(f.deliveries_len(), 1);
    assert_eq!(f.sends_len(), 2);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NestedOutcome {
    Silent,
    Failed,
    Expired,
}

impl NestedOutcome {
    fn expected(self) -> BotMessageStatusOutcome {
        match self {
            NestedOutcome::Silent => BotMessageStatusOutcome::Silent,
            NestedOutcome::Failed => BotMessageStatusOutcome::Failed,
            NestedOutcome::Expired => BotMessageStatusOutcome::Expired,
        }
    }
}

/// ts: nested ${outcome} produces no origin model turn
#[test]
fn nested_silent_produces_no_origin_model_turn() {
    nested_produces_no_origin_model_turn(NestedOutcome::Silent);
}

/// ts: nested ${outcome} produces no origin model turn
#[test]
fn nested_failed_produces_no_origin_model_turn() {
    nested_produces_no_origin_model_turn(NestedOutcome::Failed);
}

/// ts: nested ${outcome} produces no origin model turn
#[test]
fn nested_expired_produces_no_origin_model_turn() {
    nested_produces_no_origin_model_turn(NestedOutcome::Expired);
}

fn nested_produces_no_origin_model_turn(outcome: NestedOutcome) {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    f.until(|| f.sends_len() == 2);
    f.finish(0, "Initial answer");
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.initial_answer).is_some());
    match outcome {
        NestedOutcome::Expired => f.advance(1_800_001),
        NestedOutcome::Failed => f.finish_outcome(1, BotReplyOutcome::Failed { error: "provider failed".to_owned() }),
        NestedOutcome::Silent => f.finish(1, "[SILENT]"),
    }
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.outcome) == Some(BotMessageOutcome::from(outcome.expected())));
    f.restart();
    assert_eq!(f.sends().iter().filter(|send| send.bot_id == "A").count(), 0);
    assert_eq!(f.sends_len(), 2);
}

/// ts: caller cancellation cannot erase a durably accepted delivery
#[test]
fn caller_cancellation_cannot_erase_a_durably_accepted_delivery() {
    let f = Harness::setup();
    let controller = BotMessageCancel::new();
    let mut input = BotMessagePost::new("A", "B", "hello", f.uuid());
    input.signal = Some(controller.clone());
    let result = f.courier.post(input);
    assert_eq!(result.status(), "sent");
    controller.cancel();
    f.until(|| f.sends_len() == 1);
    f.finish(0, "[SILENT]");
    f.until(|| f.notices_len() == 1);
    let aborted = BotMessageCancel::new();
    aborted.cancel();
    let mut input = BotMessagePost::new("A", "B", "new", f.uuid());
    input.signal = Some(aborted);
    let refusal = f.courier.post(input);
    assert_eq!(refusal.status(), "refused");
    assert_eq!(f.sends_len(), 1);
}

/// ts: current roster resolution and cached availability give precise refusals
#[test]
fn current_roster_resolution_and_cached_availability_give_precise_refusals() {
    let f = Harness::setup();
    f.set_roster(vec![
        roster_entry("A", "Ada", true, true, None),
        roster_entry("B", "Bee", true, true, None),
        roster_entry("C", "Bee", false, true, None),
    ]);
    let code = |result: &BotMessagePostResult| -> String {
        match result {
            BotMessagePostResult::Refused { code, .. } => code.as_str().to_owned(),
            BotMessagePostResult::Sent { .. } => "sent".to_owned(),
        }
    };
    assert_eq!(code(&f.post_from("A", "Bee")), "ambiguous_bot");
    assert_eq!(code(&f.post_from("A", "missing")), "unknown_bot");
    assert_eq!(code(&f.post_from("A", "A")), "self");
    assert_eq!(
        code(&f.post_ids("A", "B", vec![Some("bot:J:2:00112233-4455-4677-8899-aabbccddeeff".to_owned())])),
        "chain_too_deep"
    );
    f.set_roster(vec![
        roster_entry("A", "Ada", true, true, None),
        roster_entry("B", "New Bee", true, true, Some(BotRosterUnavailable::NeedsModel)),
    ]);
    assert_eq!(code(&f.post_from("A", "Bee")), "unknown_bot");
    assert_eq!(code(&f.post_from("A", "B")), "needs_model");
    f.toggle();
    assert_eq!(code(&f.post_from("A", "B")), "switched_off");
    assert_eq!(f.sends_len(), 0);
    assert!(f.ledger_open().is_empty());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildOutcome {
    Silent,
    Failed,
}

/// ts: early child ${outcome} waits for the parent's initial turn, including restart
#[test]
fn early_child_silent_waits_for_the_parents_initial_turn_including_restart() {
    early_child_waits_for_parent(ChildOutcome::Silent);
}

/// ts: early child ${outcome} waits for the parent's initial turn, including restart
#[test]
fn early_child_failed_waits_for_the_parents_initial_turn_including_restart() {
    early_child_waits_for_parent(ChildOutcome::Failed);
}

fn early_child_waits_for_parent(outcome: ChildOutcome) {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    f.until(|| f.sends_len() == 2);
    f.finish_outcome(
        1,
        match outcome {
            ChildOutcome::Silent => BotReplyOutcome::Completed { text: "[SILENT]".to_owned() },
            ChildOutcome::Failed => BotReplyOutcome::Failed { error: "failed".to_owned() },
        },
    );
    let expected = match outcome {
        ChildOutcome::Silent => BotMessageStatusOutcome::Silent,
        ChildOutcome::Failed => BotMessageStatusOutcome::Failed,
    };
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.child_outcome) == Some(expected));
    assert_eq!(f.ledger_get(&root_id).expect("row").status, BotMessageDeliveryStatus::Delivered);
    f.restart();
    assert_eq!(f.ledger_get(&root_id).expect("row").status, BotMessageDeliveryStatus::Delivered);
    f.finish(0, "Initial finished");
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.outcome) == Some(BotMessageOutcome::from(expected)));
    assert_eq!(f.sends_len(), 2);
}

/// ts: early child failure still respects the ancestor's deadline when its initial turn never ends
#[test]
fn early_child_failure_still_respects_the_ancestors_deadline_when_its_initial_turn_never_ends() {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    f.until(|| f.sends_len() == 2);
    f.finish_outcome(1, BotReplyOutcome::Failed { error: "failure".to_owned() });
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.child_outcome) == Some(BotMessageStatusOutcome::Failed));
    f.advance(1_800_001);
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.outcome) == Some(BotMessageOutcome::Expired));
    f.finish(0, "Late initial");
    f.restart();
    assert_eq!(f.sends_len(), 2);
}

/// ts: an interrupted submitted reply expires to saved text and releases its in-flight slot
#[test]
fn an_interrupted_submitted_reply_expires_to_saved_text_and_releases_its_in_flight_slot() {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    f.until(|| f.sends_len() == 1);
    f.finish(0, "Saved B answer");
    f.until(|| f.sends_len() == 2);
    let reply_submission = f.sends()[1].submission_id.clone();
    f.set_state("A", BotSessionState::Interrupted { submission_id: reply_submission });
    f.finish_outcome(1, BotReplyOutcome::Interrupted { settled: false });
    f.advance(1_800_001);
    f.until(|| f.ledger_open().is_empty());
    assert_eq!(f.sends_len(), 2);
    assert!(f.notices().iter().any(|notice| notice_text(notice).as_deref() == Some("Saved B answer")));
    assert_eq!(f.pending_timers(), 0);
}

/// ts: case-insensitive original target replays after restart and a rename cannot redirect it
#[test]
fn case_insensitive_original_target_replays_after_restart_and_a_rename_cannot_redirect_it() {
    let mut f = Harness::setup();
    f.set_roster(vec![roster_entry("A", "Ada", true, true, None), roster_entry("B", "Bee", true, true, None)]);
    let id = f.uuid();
    let accepted = f.post_with("A", "bEe", vec![None], &id);
    f.until(|| f.sends_len() == 1);
    f.restart();
    f.set_roster(vec![
        roster_entry("A", "A", true, true, None),
        roster_entry("B", "B", true, true, None),
        roster_entry("C", "Bee", true, true, None),
    ]);
    assert_eq!(f.post_with("A", "bEe", vec![None], &id), accepted);
    assert_eq!(f.post_with("A", "BEE", vec![None], &id), accepted);
    assert_eq!(f.post_with("A", "C", vec![None], &id).status(), "refused");
    assert_eq!(f.sends_len(), 1);
}

/// ts: answered approval history cannot turn an unrelated timeout into gave_up
#[test]
fn answered_approval_history_cannot_turn_an_unrelated_timeout_into_gave_up() {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let owner = approval_owner(&f.sends(), 0, false);
    let request = f.approvals().request(&approval_request("B", "answered", "Change it", Some(owner)));
    f.until(|| f.notices_len() == 1);
    assert!(f.approvals().decide_wait("answered", BotApprovalAnswer::Allow, None, "person"));
    assert_eq!(request.decision().expect("decided").answer, BotApprovalAnswer::Allow);
    f.until(|| f.ledger_get(&root_id).map(|row| row.waiting.is_empty()).unwrap_or(false));
    f.advance(1_800_001);
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.outcome) == Some(BotMessageOutcome::Expired));
}

/// ts: reply approval notice names its actual owner and deletion denies it by expiry
#[test]
fn reply_approval_notice_names_its_actual_owner_and_deletion_denies_it_by_expiry() {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    f.until(|| f.sends_len() == 1);
    f.finish(0, "Answer");
    f.until(|| f.sends_len() == 2);
    let owner = approval_owner(&f.sends(), 1, false);
    let sources: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sources_hook = Arc::clone(&sources);
    let shared = Arc::clone(&f.shared);
    f.set_approvals_decide_hook(Some(Arc::new(
        move |wait_id: &str, answer: BotApprovalAnswer, scope: Option<&str>, source: Option<&str>| {
            let source = source.unwrap_or("person").to_owned();
            sources_hook.lock().unwrap().push(source.clone());
            shared.approvals.decide_wait(wait_id, answer, scope, &source)
        },
    )));
    let request = f.approvals().request(&approval_request("A", "reply-card", "Change", Some(owner)));
    f.until(|| f.notices_len() == 1);
    assert_eq!(notice_bot_name(&f.notices()[0]).as_deref(), Some("A"));
    f.remove("B");
    f.courier.forget_bot("B").expect("forget");
    assert_eq!(request.decision().expect("decided").answer, BotApprovalAnswer::Deny);
    assert!(sources.lock().unwrap().iter().any(|source| source == "expiry"));
    f.until(|| f.notices_len() == 2);
    assert_eq!(notice_outcome(&f.notices()[1]).as_deref(), Some("failed"));
}

/// ts: deleting an early child repairs the parent and waits for its initial turn
#[test]
fn deleting_an_early_child_repairs_the_parent_and_waits_for_its_initial_turn() {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    f.until(|| f.sends_len() == 2);
    f.remove("C");
    f.courier.forget_bot("C").expect("forget");
    assert_eq!(f.ledger_get(&root_id).and_then(|row| row.child_outcome), Some(BotMessageStatusOutcome::Failed));
    assert_eq!(f.ledger_get(&root_id).expect("row").status, BotMessageDeliveryStatus::Delivered);
    f.finish(0, "Initial settled");
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.outcome) == Some(BotMessageOutcome::Failed));
    assert_eq!(f.sends_len(), 2);
}

/// ts: a person's turn may send several requested messages while an incoming turn has one child
#[test]
fn a_persons_turn_may_send_several_requested_messages_while_an_incoming_turn_has_one_child() {
    let f = Harness::setup();
    assert_eq!(f.post_from("A", "B").status(), "sent");
    assert_eq!(f.post_from("A", "C").status(), "sent");
    f.until(|| f.sends_len() == 2);
    let parent = f.sends().into_iter().find(|send| send.bot_id == "B").expect("parent send");
    assert_eq!(f.post_ids("B", "C", vec![Some(parent.input.request_id.clone())]).status(), "sent");
    assert_eq!(f.post_ids("B", "C", vec![Some(parent.input.request_id.clone())]).status(), "refused");
    assert_eq!(f.post_ids("A", "C", Vec::new()).status(), "refused");
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettledReplyFailure {
    Failed,
    InterruptedSettled,
}

/// ts: a ${outcome.kind} settled reply turn preserves the target answer once
#[test]
fn a_failed_settled_reply_turn_preserves_the_target_answer_once() {
    settled_reply_turn_preserves_target_answer(SettledReplyFailure::Failed);
}

/// ts: a ${outcome.kind} settled reply turn preserves the target answer once
#[test]
fn an_interrupted_settled_reply_turn_preserves_the_target_answer_once() {
    settled_reply_turn_preserves_target_answer(SettledReplyFailure::InterruptedSettled);
}

fn settled_reply_turn_preserves_target_answer(kind: SettledReplyFailure) {
    let mut f = Harness::setup();
    let accepted = f.post();
    assert_eq!(accepted.status(), "sent");
    f.until(|| f.sends_len() == 1);
    f.finish(0, "Saved target answer");
    f.until(|| f.sends_len() == 2);
    match kind {
        SettledReplyFailure::Failed => {
            f.finish_outcome(1, BotReplyOutcome::Failed { error: "provider failed".to_owned() })
        }
        SettledReplyFailure::InterruptedSettled => f.finish_outcome(1, BotReplyOutcome::Interrupted { settled: true }),
    }
    f.until(|| f.notices_len() == 1);
    assert_eq!(notice_outcome(&f.notices()[0]).as_deref(), Some("replied_while_paused"));
    assert_eq!(notice_text(&f.notices()[0]).as_deref(), Some("Saved target answer"));
    f.until(|| f.ledger_open().is_empty());
    f.restart();
    assert_eq!(f.notices_len(), 1);
    assert_eq!(f.sends_len(), 2, "fallback never starts another model turn");
    assert!(!f.deliveries().iter().any(|delivery| delivery.dedupe_key.ends_with(":final")));
}

fn owner_for_send(send: &RecordedSend) -> BotApprovalOwner {
    BotApprovalOwner {
        run_id: "run".to_owned(),
        inputs: vec![BotApprovalOwnerInput {
            submission_id: send.submission_id.clone(),
            request_id: Some(send.input.request_id.clone()),
            bot_message: send.input.bot_message.clone(),
        }],
    }
}

/// ts: a withdrawn ${turn} approval can reappear under its durable wait id
#[test]
fn a_withdrawn_request_approval_can_reappear_under_its_durable_wait_id() {
    withdrawn_approval_reappears(true);
}

/// ts: a withdrawn ${turn} approval can reappear under its durable wait id
#[test]
fn a_withdrawn_reply_approval_can_reappear_under_its_durable_wait_id() {
    withdrawn_approval_reappears(false);
}

fn withdrawn_approval_reappears(is_request_turn: bool) {
    let f = Harness::setup();
    let accepted = f.post();
    assert_eq!(accepted.status(), "sent");
    let accepted_id = sent_id(&accepted);
    f.until(|| f.sends_len() == 1);
    if !is_request_turn {
        f.finish(0, "Answer");
        f.until(|| f.sends_len() == 2);
    }
    let sent = f.sends()[if is_request_turn { 0 } else { 1 }].clone();
    let controller = BotMessageCancel::new();
    let mut request = approval_request(&sent.bot_id, "same", "Change event", Some(owner_for_send(&sent)));
    request.signal = Some(controller.clone());
    let first = f.approvals().request(&request);
    f.until(|| f.ledger_get(&accepted_id).map(|row| row.waiting.len() == 1).unwrap_or(false));
    controller.cancel();
    let withdrawn = first.error().expect("withdrawn");
    assert!(withdrawn.contains("withdrawn"), "{withdrawn}");
    f.until(|| f.ledger_get(&accepted_id).map(|row| row.waiting.is_empty()).unwrap_or(false));
    let window = f
        .courier
        .announce_waiting(&sent.bot_id, &[Some(sent.input.request_id.clone())], "Change event", "same")
        .expect("announce");
    assert!(!window.expect("window").expired);
    let request = approval_request(&sent.bot_id, "same", "Change event", Some(owner_for_send(&sent)));
    let second = f.approvals().request(&request);
    f.until(|| {
        f.approvals().pending(Some(&sent.bot_id)).len() == 1
            && f.ledger_get(&accepted_id).map(|row| row.waiting.len() == 1).unwrap_or(false)
    });
    let row = f.ledger_get(&accepted_id).expect("row");
    assert_eq!(
        row.effects
            .iter()
            .filter(|effect| {
                effect.kind == BotMessageEffectKind::Notice
                    && effect.data.as_ref().and_then(|data| data.wait_id.as_deref()) == Some("same")
            })
            .count(),
        1
    );
    f.advance(1_800_001);
    assert_eq!(
        second.decision(),
        Some(BotApprovalDecision {
            id: "same".to_owned(),
            authorization_fingerprint: "courier-approval-fingerprint".to_owned(),
            answer: BotApprovalAnswer::Deny,
            source: "expiry".to_owned(),
        })
    );
    if is_request_turn {
        f.until(|| f.notices().iter().any(|notice| notice_outcome(notice).as_deref() == Some("gave_up")));
    }
}

/// ts: parallel approval publication preserves a preannounced second card without duplicate effects
#[test]
fn parallel_approval_publication_preserves_a_preannounced_second_card_without_duplicate_effects() {
    let f = Harness::setup();
    let accepted = f.post();
    assert_eq!(accepted.status(), "sent");
    let accepted_id = sent_id(&accepted);
    f.until(|| f.sends_len() == 1);
    let sent = f.sends()[0].clone();
    let owner = owner_for_send(&sent);
    f.courier.announce_waiting("B", &[Some(sent.input.request_id.clone())], "Change event", "two").expect("announce");
    let one = f.approvals().request(&approval_request("B", "one", "Change event", Some(owner.clone())));
    f.until(|| {
        let row = f.ledger_get(&accepted_id).expect("row");
        row.waiting.iter().any(|waiting| waiting.wait_id == "one")
            && !row.waiting.iter().any(|waiting| waiting.wait_id == "two")
    });
    let two = f.approvals().request(&approval_request("B", "two", "Change event", Some(owner)));
    f.until(|| {
        f.approvals().pending(None).len() == 2
            && f.ledger_get(&accepted_id).map(|row| row.waiting.len() == 2).unwrap_or(false)
    });
    assert!(!f.approvals().pending(None).iter().any(|prompt| prompt.decision_source.as_deref() == Some("expiry")));
    f.advance(1_800_001);
    let decisions: Vec<Option<BotApprovalDecision>> = vec![one.decision(), two.decision()];
    assert_eq!(
        decisions,
        vec![
            Some(BotApprovalDecision {
                id: "one".to_owned(),
                authorization_fingerprint: "courier-approval-fingerprint".to_owned(),
                answer: BotApprovalAnswer::Deny,
                source: "expiry".to_owned(),
            }),
            Some(BotApprovalDecision {
                id: "two".to_owned(),
                authorization_fingerprint: "courier-approval-fingerprint".to_owned(),
                answer: BotApprovalAnswer::Deny,
                source: "expiry".to_owned(),
            }),
        ]
    );
    f.until(|| f.notices().iter().any(|notice| notice_outcome(notice).as_deref() == Some("gave_up")));
}

/// ts: disposal joins a worker held before its first deadline arm and leaves no late work
#[test]
fn disposal_joins_a_worker_held_before_its_first_deadline_arm_and_leaves_no_late_work() {
    let f = Harness::setup();
    let held = Arc::new(AtomicBool::new(false));
    let first = Arc::new(AtomicBool::new(true));
    let shared = Arc::clone(&f.shared);
    let held_hook = Arc::clone(&held);
    let first_hook = Arc::clone(&first);
    f.set_ledger_get_hook(Some(Arc::new(move |id: &str| {
        let row = shared.inner_ledger.get(id);
        if first_hook.swap(false, Ordering::SeqCst) {
            held_hook.store(true, Ordering::SeqCst);
            shared.dispose_current();
        }
        row
    })));
    let accepted = f.post();
    assert_eq!(accepted.status(), "sent");
    let accepted_id = sent_id(&accepted);
    f.pump();
    assert!(held.load(Ordering::SeqCst));
    let before = f.ledger_get(&accepted_id);
    assert_eq!(f.pending_timers(), 0);
    f.pump();
    assert_eq!(f.pending_timers(), 0);
    f.advance(1_800_001);
    assert_eq!(f.ledger_get(&accepted_id), before);
    assert_eq!(f.sends_len(), 0);
    assert_eq!(f.notices_len(), 0);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParentInitialOutcome {
    Failed,
    InterruptedSettled,
}

/// ts: a parked answered child settles when its parent's initial turn is ${kind}
#[test]
fn a_parked_answered_child_settles_when_its_parents_initial_turn_is_failed() {
    parked_answered_child_settles(ParentInitialOutcome::Failed);
}

/// ts: a parked answered child settles when its parent's initial turn is ${kind}
#[test]
fn a_parked_answered_child_settles_when_its_parents_initial_turn_is_interrupted() {
    parked_answered_child_settles(ParentInitialOutcome::InterruptedSettled);
}

fn parked_answered_child_settles(kind: ParentInitialOutcome) {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(1, "C answered already");
    f.until(|| f.ledger_get(&child_id).and_then(|row| row.initial_answer).as_deref() == Some("C answered already"));
    f.finish_outcome(
        0,
        match kind {
            ParentInitialOutcome::Failed => BotReplyOutcome::Failed { error: "parent failed".to_owned() },
            ParentInitialOutcome::InterruptedSettled => BotReplyOutcome::Interrupted { settled: true },
        },
    );
    f.until(|| f.ledger_get(&child_id).map(|row| row.status == BotMessageDeliveryStatus::Answered).unwrap_or(false));
    f.until(|| f.ledger_open().is_empty());
    assert!(!f.notices().iter().any(|notice| notice_outcome(notice).as_deref() == Some("expired")));
    assert_eq!(f.sends_len(), 2);
    for _ in 0..3 {
        assert_eq!(f.post_from("B", "A").status(), "sent", "child no longer holds capacity");
    }
}

/// ts: deadline recovery preserves an already answered child when its parent ended
#[test]
fn deadline_recovery_preserves_an_already_answered_child_when_its_parent_ended() {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(1, "C answered already");
    f.until(|| f.ledger_get(&child_id).and_then(|row| row.initial_answer).is_some());
    // Persisted crash boundary: the parent ended before it could wake its child.
    f.ledger_update(&root_id, |row| {
        let mut next = row.clone();
        next.status = BotMessageDeliveryStatus::Failed;
        next.outcome = Some(BotMessageOutcome::Failed);
        next.effects = row
            .effects
            .iter()
            .map(|effect| BotMessageEffect { acknowledged_at: Some(1000), ..effect.clone() })
            .collect();
        next
    });
    f.advance(1_800_001);
    f.until(|| f.ledger_get(&child_id).map(|row| row.status == BotMessageDeliveryStatus::Answered).unwrap_or(false));
    assert!(!f.notices().iter().any(|notice| notice_outcome(notice).as_deref() == Some("expired")));
}

/// ts: restart derives the child's committed quiet outcome if the parent hint was not written
#[test]
fn restart_derives_the_childs_committed_quiet_outcome_if_the_parent_hint_was_not_written() {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(0, "Initial answer ended");
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.initial_answer).is_some());
    f.courier.dispose();
    // Only the child's first write survived the crash; its parent hint did not.
    f.ledger_update(&child_id, |row| {
        let mut next = row.clone();
        next.status = BotMessageDeliveryStatus::Failed;
        next.outcome = Some(BotMessageOutcome::Failed);
        next.effects = row
            .effects
            .iter()
            .map(|effect| BotMessageEffect { acknowledged_at: Some(1000), ..effect.clone() })
            .collect();
        next
    });
    assert_eq!(f.ledger_get(&root_id).expect("root").child_outcome, None);
    f.restart();
    f.until(|| f.ledger_get(&root_id).and_then(|row| row.outcome) == Some(BotMessageOutcome::Failed));
    assert_eq!(f.sends_len(), 2);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParentEnding {
    Expired,
    GaveUp,
    Live,
    LiveCard,
}

/// ts: a saved child answer is displayed once when its ancestor ends via ${parentOutcome}
#[test]
fn a_saved_child_answer_is_displayed_once_when_its_ancestor_ends_via_expired() {
    saved_child_answer_displayed_once(ParentEnding::Expired);
}

/// ts: a saved child answer is displayed once when its ancestor ends via ${parentOutcome}
#[test]
fn a_saved_child_answer_is_displayed_once_when_its_ancestor_ends_via_gave_up() {
    saved_child_answer_displayed_once(ParentEnding::GaveUp);
}

/// ts: a saved child answer is displayed once when its ancestor ends via ${parentOutcome}
#[test]
fn a_saved_child_answer_is_displayed_once_when_its_ancestor_ends_via_live() {
    saved_child_answer_displayed_once(ParentEnding::Live);
}

/// ts: a saved child answer is displayed once when its ancestor ends via ${parentOutcome}
#[test]
fn a_saved_child_answer_is_displayed_once_when_its_ancestor_ends_via_live_card() {
    saved_child_answer_displayed_once(ParentEnding::LiveCard);
}

fn saved_child_answer_displayed_once(ending: ParentEnding) {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(1, "C answered before the deadline");
    f.until(|| f.ledger_get(&child_id).and_then(|row| row.initial_answer).is_some());
    let mut card = None;
    match ending {
        ParentEnding::LiveCard => {
            let sent = f.sends()[0].clone();
            card = Some(f.approvals().request(&approval_request(
                "B",
                "parent",
                "Parent action",
                Some(owner_for_send(&sent)),
            )));
            f.until(|| f.ledger_get(&root_id).map(|row| row.waiting.len() == 1).unwrap_or(false));
        }
        ParentEnding::Live => {}
        ParentEnding::Expired | ParentEnding::GaveUp => {
            let outcome =
                if ending == ParentEnding::Expired { BotMessageOutcome::Expired } else { BotMessageOutcome::GaveUp };
            f.ledger_update(&root_id, |row| {
                let mut next = row.clone();
                next.status = BotMessageDeliveryStatus::Expired;
                next.outcome = Some(outcome);
                next.effects = row
                    .effects
                    .iter()
                    .map(|effect| BotMessageEffect { acknowledged_at: Some(1000), ..effect.clone() })
                    .collect();
                next
            });
        }
    }
    f.advance(1_800_001);
    if let Some(card) = card {
        assert_eq!(
            card.decision(),
            Some(BotApprovalDecision {
                id: "parent".to_owned(),
                authorization_fingerprint: "courier-approval-fingerprint".to_owned(),
                answer: BotApprovalAnswer::Deny,
                source: "expiry".to_owned(),
            })
        );
    }
    f.until(|| f.ledger_open().is_empty());
    let expected = match ending {
        ParentEnding::LiveCard => BotMessageOutcome::GaveUp,
        ParentEnding::Live => BotMessageOutcome::Expired,
        ParentEnding::Expired => BotMessageOutcome::Expired,
        ParentEnding::GaveUp => BotMessageOutcome::GaveUp,
    };
    assert_eq!(f.ledger_get(&root_id).expect("root").outcome, Some(expected));
    let rows: Vec<(Option<String>, Option<String>)> = f
        .notices()
        .iter()
        .filter(|notice| notice_bot_name(notice).as_deref() == Some("C"))
        .map(|notice| (notice_outcome(notice), notice_text(notice)))
        .collect();
    assert_eq!(
        rows,
        vec![(Some("replied_while_paused".to_owned()), Some("C answered before the deadline".to_owned()))]
    );
    assert_eq!(f.ledger_get(&child_id).expect("child").status, BotMessageDeliveryStatus::Answered);
    assert_eq!(f.sends_len(), 2);
    f.restart();
    assert_eq!(f.notices().iter().filter(|notice| notice_bot_name(notice).as_deref() == Some("C")).count(), 1);
}

/// ts: a child inherits no approval claim from its parent, own child card=${ownCard}
#[test]
fn a_child_inherits_no_approval_claim_from_its_parent_own_child_card_false() {
    child_inherits_no_approval_claim(false);
}

/// ts: a child inherits no approval claim from its parent, own child card=${ownCard}
#[test]
fn a_child_inherits_no_approval_claim_from_its_parent_own_child_card_true() {
    child_inherits_no_approval_claim(true);
}

fn child_inherits_no_approval_claim(own_card: bool) {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    let mut card = None;
    if own_card {
        let sent = f.sends()[1].clone();
        card =
            Some(f.approvals().request(&approval_request("C", "child", "Child action", Some(owner_for_send(&sent)))));
        f.until(|| f.ledger_get(&child_id).map(|row| row.waiting.len() == 1).unwrap_or(false));
    }
    f.ledger_update(&root_id, |row| {
        let mut next = row.clone();
        next.status = BotMessageDeliveryStatus::Expired;
        next.outcome = Some(BotMessageOutcome::GaveUp);
        next.effects = row
            .effects
            .iter()
            .map(|effect| BotMessageEffect { acknowledged_at: Some(1000), ..effect.clone() })
            .collect();
        next
    });
    f.advance(1_800_001);
    if let Some(card) = card {
        assert_eq!(
            card.decision(),
            Some(BotApprovalDecision {
                id: "child".to_owned(),
                authorization_fingerprint: "courier-approval-fingerprint".to_owned(),
                answer: BotApprovalAnswer::Deny,
                source: "expiry".to_owned(),
            })
        );
    }
    f.until(|| f.ledger_open().is_empty());
    let expected = if own_card { BotMessageOutcome::GaveUp } else { BotMessageOutcome::Expired };
    assert_eq!(f.ledger_get(&child_id).expect("child").outcome, Some(expected));
    assert_eq!(f.approvals().pending(None).len(), 0);
}

/// ts: nested saved-text fallback has one truthful child row and one parent failure
#[test]
fn nested_saved_text_fallback_has_one_truthful_child_row_and_one_parent_failure() {
    let f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(1, "C's saved answer");
    f.until(|| f.ledger_get(&child_id).and_then(|row| row.initial_answer).is_some());
    f.set_state("B", BotSessionState::Interrupted { submission_id: "paused".to_owned() });
    f.finish(0, "Initial B turn ended");
    f.until(|| f.ledger_open().is_empty());
    let rows = f.notices();
    let child_rows: Vec<(Option<String>, Option<String>)> = rows
        .iter()
        .filter(|notice| notice_bot_name(notice).as_deref() == Some("C"))
        .map(|notice| (notice_outcome(notice), notice_text(notice)))
        .collect();
    assert_eq!(child_rows, vec![(Some("replied_while_paused".to_owned()), Some("C's saved answer".to_owned()))]);
    let parent_rows: Vec<Option<String>> =
        rows.iter().filter(|notice| notice_bot_name(notice).as_deref() == Some("B")).map(notice_outcome).collect();
    assert_eq!(parent_rows, vec![Some("failed".to_owned())]);
    assert_eq!(f.sends_len(), 2);
    assert_eq!(
        f.deliveries().iter().map(|delivery| delivery.bot_id.clone()).collect::<Vec<_>>(),
        vec!["A".to_owned()],
        "only the ancestor status reaches the funnel"
    );
    for _ in 0..3 {
        assert_eq!(f.post_from("B", "A").status(), "sent");
    }
}

/// ts: restart completes nested fallback checkpoint ${checkpoint} and becomes quiescent
#[test]
fn restart_completes_nested_fallback_checkpoint_acknowledged_reply_and_becomes_quiescent() {
    nested_fallback_checkpoint(false);
}

/// ts: restart completes nested fallback checkpoint ${checkpoint} and becomes quiescent
#[test]
fn restart_completes_nested_fallback_checkpoint_terminal_fallback_and_becomes_quiescent() {
    nested_fallback_checkpoint(true);
}

fn nested_fallback_checkpoint(terminal_fallback: bool) {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(1, "C's persisted answer");
    f.finish(0, "B initial ended");
    f.until(|| f.sends_len() == 3);
    f.courier.dispose();
    // The child's fallback write survived, but the parent's failure write did not.
    f.ledger_update(&child_id, |row| {
        let key = format!("{child_id}:replied_while_paused:final");
        let mut next = row.clone();
        if terminal_fallback {
            next.status = BotMessageDeliveryStatus::Answered;
            next.outcome = Some(BotMessageOutcome::RepliedWhilePaused);
            next.parent_fallback_outcome = Some(aiden_bots::messages::ledger::BotMessageParentFallbackOutcome::Failed);
        }
        next.effects = row
            .effects
            .iter()
            .map(|effect| {
                if effect.kind == BotMessageEffectKind::Reply {
                    BotMessageEffect { acknowledged_at: Some(1000), ..effect.clone() }
                } else {
                    effect.clone()
                }
            })
            .collect();
        next.effects.push(BotMessageEffect {
            id: format!("{key}:notice"),
            kind: BotMessageEffectKind::Notice,
            bot_id: "B".to_owned(),
            request_id: None,
            text: None,
            data: Some(aiden_bots::messages::shared::BotMessageStatusEntryData {
                delivery_id: child_id.clone(),
                bot_id: "C".to_owned(),
                bot_name: "C".to_owned(),
                outcome: BotMessageStatusOutcome::RepliedWhilePaused,
                wait_id: None,
                summary: None,
                text: Some("C's persisted answer".to_owned()),
            }),
            submission_id: None,
            acknowledged_at: None,
        });
        next.effects.push(BotMessageEffect {
            id: format!("{key}:notification"),
            kind: BotMessageEffectKind::Notification,
            bot_id: "B".to_owned(),
            request_id: None,
            text: None,
            data: Some(aiden_bots::messages::shared::BotMessageStatusEntryData {
                delivery_id: child_id.clone(),
                bot_id: "C".to_owned(),
                bot_name: "C".to_owned(),
                outcome: BotMessageStatusOutcome::RepliedWhilePaused,
                wait_id: None,
                summary: None,
                text: Some("C's persisted answer".to_owned()),
            }),
            submission_id: None,
            acknowledged_at: None,
        });
        next
    });
    let reads = Arc::new(AtomicUsize::new(0));
    let shared = Arc::clone(&f.shared);
    let reads_hook = Arc::clone(&reads);
    f.set_ledger_get_hook(Some(Arc::new(move |id: &str| {
        reads_hook.fetch_add(1, Ordering::SeqCst);
        shared.inner_ledger.get(id)
    })));
    f.restart();
    f.until(|| f.ledger_open().is_empty() && f.pending_timers() == 0);
    assert_eq!(f.ledger_get(&root_id).expect("root").outcome, Some(BotMessageOutcome::Failed));
    assert_eq!(f.ledger_get(&child_id).expect("child").status, BotMessageDeliveryStatus::Answered);
    let rows = f.notices();
    let child_rows: Vec<(Option<String>, Option<String>)> = rows
        .iter()
        .filter(|notice| notice_bot_name(notice).as_deref() == Some("C"))
        .map(|notice| (notice_outcome(notice), notice_text(notice)))
        .collect();
    assert_eq!(child_rows, vec![(Some("replied_while_paused".to_owned()), Some("C's persisted answer".to_owned()))]);
    let settled_reads = reads.load(Ordering::SeqCst);
    f.pump();
    assert_eq!(reads.load(Ordering::SeqCst), settled_reads);
    assert_eq!(f.pending_timers(), 0);
    assert_eq!(f.sends_len(), 3);
    assert!(
        !f.deliveries().iter().any(|delivery| delivery.bot_id == "B"),
        "even a saved legacy notification cannot forward the child answer"
    );
}

/// ts: restart preserves a completed silent child relay instead of displaying its saved input
#[test]
fn restart_preserves_a_completed_silent_child_relay_instead_of_displaying_its_saved_input() {
    let mut f = Harness::setup();
    let root = f.post();
    assert_eq!(root.status(), "sent");
    let root_id = sent_id(&root);
    f.until(|| f.sends_len() == 1);
    let child = f.post_ids("B", "C", vec![Some(f.sends()[0].input.request_id.clone())]);
    assert_eq!(child.status(), "sent");
    let child_id = sent_id(&child);
    f.until(|| f.sends_len() == 2);
    f.finish(1, "C's answer considered by B");
    f.finish(0, "B's initial answer");
    f.until(|| f.sends_len() == 3);
    f.courier.dispose();
    // B's relay chose silence and the parent's first write survived the crash.
    f.ledger_update(&root_id, |row| {
        let mut next = row.clone();
        next.status = BotMessageDeliveryStatus::Answered;
        next.outcome = Some(BotMessageOutcome::Silent);
        next.effects = row
            .effects
            .iter()
            .map(|effect| BotMessageEffect { acknowledged_at: Some(1000), ..effect.clone() })
            .collect();
        next
    });
    f.restart();
    f.until(|| f.ledger_open().is_empty());
    assert_eq!(f.ledger_get(&child_id).expect("child").outcome, Some(BotMessageOutcome::Replied));
    assert_eq!(f.notices().iter().filter(|notice| notice_bot_name(notice).as_deref() == Some("C")).count(), 0);
    assert_eq!(f.deliveries_len(), 0);
    assert_eq!(f.sends_len(), 3);
}
