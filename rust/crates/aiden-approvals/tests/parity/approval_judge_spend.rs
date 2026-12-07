//! port-of: main/services/approval-judge/spend.test.ts
//!
//! Spend accounting for the Auto judge (plan §3.2): every judge call shows in usage as
//! "approval-judge", and its cost counts toward the run's spending limit, through the same meter a
//! chat's replies use.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_judge::{ApprovalJudge, ApprovalJudgeInput};
use aiden_approvals::model_complete::{
    ApprovalJudgeAccounting, ApprovalJudgeRuntime, JudgeStreams, approval_judge_complete,
};
use aiden_limits::dispatch_ledger::SpendingDispatchError;
use aiden_limits::meter::{SpendingMeter, SpendingMeterOptions, SpendingRecorder};
use aiden_limits::spending_core::SpendingOwner;
use aiden_limits::usage_accounting::AccountingProvider;
use aiden_limits::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus};
use aiden_pi_ai::event::{AbortHandle, AssistantMessageEvent, EventStream};
use aiden_pi_ai::types::{
    AssistantMessage, CacheRetention, Content, Context, Model, SimpleStreamOptions, StopReason, TextContent, Usage,
    UsageCost,
};

fn provider() -> AccountingProvider {
    AccountingProvider {
        id: "openrouter".into(),
        label: "OpenRouter".into(),
        base_url: "https://openrouter.ai/api/v1".into(),
        deployment: Some("hosted".into()),
    }
}

fn model() -> Model {
    Model {
        id: "judge-1".into(),
        name: "Judge 1".into(),
        api: "openai-completions".into(),
        provider: "openrouter".into(),
        ..Model::default()
    }
}

fn reply(text: &str, cost_usd: f64, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content: if text.is_empty() {
            Vec::new()
        } else {
            vec![Content::Text(TextContent { text: text.into(), text_signature: None })]
        },
        api: model().api,
        provider: model().provider,
        model: model().id,
        usage: Usage {
            input: 120.0,
            output: 1.0,
            cache_read: 0.0,
            cache_write: 0.0,
            total_tokens: 121.0,
            cost: UsageCost {
                input: cost_usd,
                output: 0.0,
                cache_read: 0.0,
                cache_write: 0.0,
                total: cost_usd,
                total_from_provider: None,
            },
            ..Usage::default()
        },
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        duration_ms: None,
        timestamp: 0.0,
    }
}

struct FakeStreams {
    message: Result<AssistantMessage, String>,
    sent: Arc<Mutex<Vec<Option<CacheRetention>>>>,
}

impl JudgeStreams for FakeStreams {
    fn stream_simple(
        &self,
        _model: &Model,
        _context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<EventStream, String> {
        self.sent.lock().unwrap().push(options.cache_retention);
        let (sender, receiver) = mpsc::channel();
        match &self.message {
            Ok(message) => {
                drop(
                    sender.send(AssistantMessageEvent::Done { reason: message.stop_reason, message: message.clone() }),
                );
            }
            Err(_) => return Err("network".to_owned()),
        }
        Ok(EventStream::new(receiver, AbortHandle::new()))
    }
}

struct Recorder {
    recorded: Arc<Mutex<Vec<(SpendingOwner, f64)>>>,
}

impl SpendingRecorder for Recorder {
    fn refusal(&self, _owner: &SpendingOwner) -> Result<Option<String>, SpendingDispatchError> {
        Ok(None)
    }
    fn record(&self, owner: &SpendingOwner, usd: f64) -> Result<(), SpendingDispatchError> {
        self.recorded.lock().unwrap().push((owner.clone(), usd));
        Ok(())
    }
}

fn meter(recorded: Arc<Mutex<Vec<(SpendingOwner, f64)>>>) -> SpendingMeter {
    SpendingMeter::new(SpendingMeterOptions {
        spending: Arc::new(Recorder { recorded }),
        owner: SpendingOwner::chat("chat-1"),
        counts: Box::new(|| Ok(true)),
        refuse: false,
    })
}

fn input(name: &str) -> ApprovalJudgeInput {
    ApprovalJudgeInput { effect: name.to_owned(), action: name.to_owned(), request: "y".to_owned(), job: None }
}

/// ts: a judged action's cost counts toward the chat's limit and shows in usage
#[test]
fn a_judged_actions_cost_counts_toward_the_chats_limit_and_shows_in_usage() {
    let usage = Arc::new(Mutex::new(Vec::<UsageRequestRecord>::new()));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let meter = meter(recorded.clone());
    let sent = Arc::new(Mutex::new(Vec::new()));
    let runtime = Arc::new(ApprovalJudgeRuntime {
        model: model(),
        provider: provider(),
        api_key: None,
        headers: Vec::new(),
        streams: Arc::new(FakeStreams { message: Ok(reply("PASS", 0.0004, StopReason::Stop)), sent: sent.clone() }),
        clock: Arc::new(aiden_core::SystemClock::new()),
    });
    let meter_for_spend = meter.clone();
    let accounting = Arc::new(ApprovalJudgeAccounting {
        record_usage: {
            let usage = usage.clone();
            Arc::new(move |record| usage.lock().unwrap().push(record))
        },
        count_spend: Arc::new(move |message: &AssistantMessage| {
            meter_for_spend.count(Some(message.usage.cost.total));
        }),
    });
    let judge = ApprovalJudge::new(Some(approval_judge_complete(runtime, accounting)), None);

    let first = judge.judge(
        &ApprovalJudgeInput {
            effect: "send:a".into(),
            action: "send to a".into(),
            request: "send it to a".into(),
            job: None,
        },
        None,
    );
    assert!(first.pass);
    judge.judge(
        &ApprovalJudgeInput {
            effect: "send:a".into(),
            action: "send to a".into(),
            request: "send it to a".into(),
            job: None,
        },
        None,
    );
    meter.settled().expect("settled");

    assert_eq!(recorded.lock().unwrap().len(), 1);
    assert_eq!(recorded.lock().unwrap()[0].1, 0.0004);
    let usage = usage.lock().unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].source, "approval-judge");
    assert_eq!(usage[0].status, UsageRequestStatus::Completed);
    assert_eq!(usage[0].cost_usd, Some(0.0004));
    assert_eq!(*sent.lock().unwrap(), vec![Some(CacheRetention::None)]);
    assert_eq!(usage[0].cost_status, UsageCostStatus::Reported);
}

/// ts: a failed judge call is still listed in usage, and defers
#[test]
fn a_failed_judge_call_is_still_listed_in_usage_and_defers() {
    let usage = Arc::new(Mutex::new(Vec::<UsageRequestRecord>::new()));
    let spent = Arc::new(AtomicUsize::new(0));
    let runtime = Arc::new(ApprovalJudgeRuntime {
        model: model(),
        provider: provider(),
        api_key: None,
        headers: Vec::new(),
        streams: Arc::new(FakeStreams { message: Err("network".to_owned()), sent: Arc::new(Mutex::new(Vec::new())) }),
        clock: Arc::new(aiden_core::SystemClock::new()),
    });
    let accounting = Arc::new(ApprovalJudgeAccounting {
        record_usage: {
            let usage = usage.clone();
            Arc::new(move |record| usage.lock().unwrap().push(record))
        },
        count_spend: {
            let spent = spent.clone();
            Arc::new(move |_message: &AssistantMessage| {
                spent.fetch_add(1, Ordering::SeqCst);
            })
        },
    });
    let judge = ApprovalJudge::new(Some(approval_judge_complete(runtime, accounting)), None);
    let verdict = judge.judge(&input("x"), None);
    assert!(!verdict.pass);
    let usage = usage.lock().unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].source, "approval-judge");
    assert_eq!(usage[0].status, UsageRequestStatus::Failed);
    assert_eq!(spent.load(Ordering::SeqCst), 0);
}

/// ts: a provider error reply is charged as reported, then defers
#[test]
fn a_provider_error_reply_is_charged_as_reported_then_defers() {
    let usage = Arc::new(Mutex::new(Vec::<UsageRequestRecord>::new()));
    let counted = Arc::new(AtomicUsize::new(0));
    let runtime = Arc::new(ApprovalJudgeRuntime {
        model: model(),
        provider: provider(),
        api_key: None,
        headers: Vec::new(),
        streams: Arc::new(FakeStreams {
            message: Ok(reply("", 0.0001, StopReason::Error)),
            sent: Arc::new(Mutex::new(Vec::new())),
        }),
        clock: Arc::new(aiden_core::SystemClock::new()),
    });
    let accounting = Arc::new(ApprovalJudgeAccounting {
        record_usage: {
            let usage = usage.clone();
            Arc::new(move |record| usage.lock().unwrap().push(record))
        },
        count_spend: {
            let counted = counted.clone();
            Arc::new(move |_message: &AssistantMessage| {
                counted.fetch_add(1, Ordering::SeqCst);
            })
        },
    });
    let judge = ApprovalJudge::new(Some(approval_judge_complete(runtime, accounting)), None);
    assert!(!judge.judge(&input("x"), None).pass);
    assert_eq!(counted.load(Ordering::SeqCst), 1);
    assert_eq!(usage.lock().unwrap()[0].source, "approval-judge");
}
