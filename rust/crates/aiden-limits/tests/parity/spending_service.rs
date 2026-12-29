//! port-of: main/services/spending-service.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_limits::dispatch_ledger::{DispatchErrorCode, SpendingDispatchError};
use aiden_limits::meter::{SpendingMeter, SpendingMeterOptions, SpendingRecorder};
use aiden_limits::spending_core::{ScopeKind, SpendingBlock, SpendingBlockKind, SpendingOwner};
use aiden_limits::spending_service::{SpendingChangedEvent, spend_counts};
use aiden_pi_ai::faux::{faux_assistant_message, faux_model, faux_text};
use aiden_pi_ai::{AbortHandle, AssistantMessageEvent, EventStream, StopReason};

use crate::support::{json, memory_service, utc};

const NOW: i64 = 1_700_000_000_000;

/// A provider answer that cost `usd`.
fn priced_stream(usd: f64) -> EventStream {
    let mut message = faux_assistant_message(vec![faux_text("ok")], StopReason::Stop, 0.0);
    message.usage.cost.input = usd;
    message.usage.cost.total = usd;
    let (sender, receiver) = mpsc::channel();
    sender.send(AssistantMessageEvent::Done { reason: StopReason::Stop, message }).unwrap();
    EventStream::new(receiver, AbortHandle::new())
}

fn service(settings: &str) -> aiden_limits::spending_service::SpendingService {
    memory_service(Some(json(settings)), Arc::default(), Arc::default(), None, NOW)
}

/// ts: a chat's responses count, and the meter settles before a limit check reads them
#[test]
fn a_chats_responses_count() {
    let events: Arc<Mutex<Vec<SpendingChangedEvent>>> = Arc::default();
    let spending = Arc::new(memory_service(Some(json(r#"{"chatUsd":1}"#)), Arc::default(), events.clone(), None, NOW));
    let owner = SpendingOwner::chat("chat-1");
    let meter = SpendingMeter::new(SpendingMeterOptions {
        spending: spending.clone(),
        owner: owner.clone(),
        counts: Box::new(|| Ok(true)),
        refuse: false,
    });
    meter.send(&faux_model(), 0.0, || Ok(priced_stream(0.7))).unwrap().drain();
    meter.count(Some(0.4));
    meter.settled().unwrap();
    assert_eq!(spending.status(ScopeKind::Chat, "chat-1").unwrap().unwrap().spent_usd, 1.1);
    assert_eq!(spending.block(&owner).unwrap().unwrap().kind, SpendingBlockKind::Chat);
    assert_eq!(
        events.lock().unwrap().last(),
        Some(&SpendingChangedEvent { owner_kind: "chat".into(), owner_id: "chat-1".into() })
    );
}

/// ts: a sign-in or a model on this Mac counts as $0
#[test]
fn a_sign_in_or_a_model_on_this_mac_counts_as_zero() {
    let spending = Arc::new(service(r#"{"chatUsd":1}"#));
    let meter = SpendingMeter::new(SpendingMeterOptions {
        spending: spending.clone(),
        owner: SpendingOwner::chat("chat-1"),
        counts: Box::new(|| Ok(spend_counts(false, || Ok(Some("oauth".into()))))),
        refuse: false,
    });
    meter.send(&faux_model(), 0.0, || Ok(priced_stream(3.0))).unwrap().drain();
    meter.settled().unwrap();
    assert_eq!(spending.status(ScopeKind::Chat, "chat-1").unwrap().unwrap().spent_usd, 0.0);
    assert!(!spend_counts(true, || Ok(Some("api_key".into()))));
    assert!(spend_counts(false, || Ok(Some("api_key".into()))));
    assert!(spend_counts(false, || Err("locked".into())), "an unreadable sign-in counts");
}

/// ts: a helper over its chat's limit is refused before the provider is asked
#[test]
fn a_helper_over_its_chats_limit_is_refused() {
    let spending = Arc::new(service(r#"{"chatUsd":1}"#));
    let owner = SpendingOwner::chat("chat-1");
    spending.record(&owner, 1.5).unwrap();
    let asked = AtomicUsize::new(0);
    let meter =
        SpendingMeter::new(SpendingMeterOptions { spending, owner, counts: Box::new(|| Ok(true)), refuse: true });
    let events = meter
        .send(&faux_model(), 0.0, || {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(priced_stream(0.1))
        })
        .unwrap()
        .drain();
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    let Some(AssistantMessageEvent::Error { error, .. }) = events.last() else { panic!("expected an error event") };
    assert_eq!(
        error.error_message.as_deref(),
        Some("This chat reached its $1.00 spending limit. Allow more to keep going.")
    );
}

/// ts: each spending change is durable before returning; unreadable limits refuse instead of removing the cap
#[test]
fn each_spending_change_is_durable_before_returning() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let first = memory_service(Some(json(r#"{"botMonthUsd":5}"#)), saved.clone(), Arc::default(), None, NOW);
    first.record(&SpendingOwner::bot("ada"), 2.0).unwrap();
    first.set_bot_limit("ada", Some(Some(3.0))).unwrap();
    first.flush();
    let periods = saved.lock().unwrap()[0].bot_periods.clone().unwrap();
    assert_eq!(
        periods.values().next().unwrap().spent_usd,
        2.0,
        "the charge was durable before the later settings write"
    );
    let last = saved.lock().unwrap().last().unwrap().to_value();
    let second = memory_service(Some(json(r#"{"botMonthUsd":5}"#)), Arc::default(), Arc::default(), Some(last), NOW);
    let view = second.status(ScopeKind::Bot, "ada").unwrap().unwrap();
    assert_eq!(
        (view.period.as_str(), view.limit_usd, view.extra_usd, view.spent_usd, view.state),
        ("month", 3.0, 0.0, 2.0, aiden_generation_core::contracts::SpendingState::Under)
    );
    let bad = service(r#"{"chatUsd":-1}"#);
    let error = bad.record(&SpendingOwner::chat("c"), 9.0).unwrap_err();
    assert!(error.message.contains("Spending limits could not be read safely"));
}

struct FailingRecorder;

impl SpendingRecorder for FailingRecorder {
    fn refusal(&self, _owner: &SpendingOwner) -> Result<Option<String>, SpendingDispatchError> {
        Ok(None)
    }

    fn record(&self, _owner: &SpendingOwner, _usd: f64) -> Result<(), SpendingDispatchError> {
        Err(SpendingDispatchError::new(DispatchErrorCode::Error, "charge publication failed"))
    }
}

/// ts: a meter whose response charge could not be saved refuses the next provider dispatch
#[test]
fn a_meter_whose_charge_could_not_be_saved_refuses_the_next_dispatch() {
    let asked = AtomicUsize::new(0);
    let meter = SpendingMeter::new(SpendingMeterOptions {
        spending: Arc::new(FailingRecorder),
        owner: SpendingOwner::chat("save-failed"),
        counts: Box::new(|| Ok(true)),
        refuse: false,
    });
    let send = || {
        meter.send(&faux_model(), 0.0, || {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(priced_stream(0.2))
        })
    };
    send().unwrap().drain();
    assert!(meter.settled().unwrap_err().message.contains("charge publication failed"));
    assert!(send().unwrap_err().contains("charge publication failed"));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// ts: a restart immediately after recording restores the routine and monthly balances
#[test]
fn a_restart_immediately_after_recording_restores_balances() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let settings = r#"{"routineRunUsd":1,"botMonthUsd":3}"#;
    let now = utc(2026, 9, 26, 15, 0) as i64;
    let first = Arc::new(memory_service(Some(json(settings)), saved.clone(), Arc::default(), None, now));
    let owner = SpendingOwner::bot_run("ada", "morning");
    std::thread::scope(|scope| {
        for usd in [0.25, 0.75] {
            let first = first.clone();
            let owner = owner.clone();
            scope.spawn(move || first.record(&owner, usd).unwrap());
        }
    });
    let last = saved.lock().unwrap().last().unwrap().to_value();
    let reopened = memory_service(Some(json(settings)), Arc::default(), Arc::default(), Some(last), now);
    assert_eq!(
        reopened.block(&owner).unwrap(),
        Some(SpendingBlock { kind: SpendingBlockKind::Run, allowed_usd: 1.0, spent_usd: 1.0 })
    );
    assert_eq!(reopened.status(ScopeKind::Bot, "ada").unwrap().unwrap().spent_usd, 1.0);
    assert_eq!(reopened.block(&SpendingOwner::bot_run("ada", "evening")).unwrap(), None);
}

/// The port a turn's background work asks (`SpendingPort::refusal`) reads the same ledger.
#[test]
fn the_port_refuses_a_chat_past_its_limit() {
    use aiden_generation_core::contracts::{SpendingPort, UsageOwner};
    let spending = service(r#"{"chatUsd":1}"#);
    spending.record(&SpendingOwner::chat("over"), 1.5).unwrap();
    let port: &dyn SpendingPort = &spending;
    assert!(port.refusal(&UsageOwner::Chat("over".to_owned())).unwrap().is_some());
    assert_eq!(port.refusal(&UsageOwner::Chat("under".to_owned())).unwrap(), None);
}

/// `spendCounts` (spending-service.ts:65) on every path that records a cost: an answer from an account
/// sign-in is saved as nothing spent, one from an API key counts, and until the app says which is
/// which, or for a sign-in it can't read, an answer counts.
#[test]
fn an_answer_counts_by_its_providers_sign_in() {
    use aiden_generation_core::contracts::{ResponseSpend, SpendingPort, UsageOwner};
    let answers = |spending: &aiden_limits::spending_service::SpendingService, provider: &str| {
        // The chat is at its limit now, and this answer was already on its way.
        spending.record_answer(&SpendingOwner::chat(provider), provider, 0.25).unwrap();
        let port: &dyn SpendingPort = spending;
        port.record_response(&ResponseSpend {
            owner: UsageOwner::Chat(provider.to_owned()),
            provider_id: provider.to_owned(),
            model: "model".to_owned(),
            cost_usd: 0.25,
            dispatch_id: format!("dispatch-{provider}"),
            at: 0.0,
        })
        .unwrap();
        assert_eq!(
            spending.dispatch_receipt(&format!("dispatch-{provider}")).unwrap(),
            None,
            "the journal is the Bots'"
        );
        let status = spending.status(ScopeKind::Chat, provider).unwrap();
        (
            status.map_or(0.0, |status| status.spent_usd),
            spending.block(&SpendingOwner::chat(provider)).unwrap().is_some(),
        )
    };
    let spending = service(r#"{"chatUsd":0.1}"#);
    assert_eq!(answers(&spending, "before"), (0.5, true));
    spending.set_provider_counts(Arc::new(|provider| {
        spend_counts(provider == "local", || match provider {
            "account" => Ok(Some("oauth".to_owned())),
            "damaged" => Err("Credential store read failed".to_owned()),
            _ => Ok(Some("api_key".to_owned())),
        })
    }));
    assert_eq!(answers(&spending, "account"), (0.0, false));
    assert_eq!(answers(&spending, "local"), (0.0, false));
    assert_eq!(answers(&spending, "key"), (0.5, true));
    assert_eq!(answers(&spending, "damaged"), (0.5, true));
}
