//! port-of: main/handlers/spending.test.ts

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_limits::spending::{parse_spending_status_view, spending_status_to_value};
use aiden_limits::spending_core::{SpendingDocument, SpendingOwner};
use aiden_limits::spending_requests::{BotLimit, SpendingRequests};
use aiden_limits::spending_service::{SpendingPersistence, SpendingService, SpendingServiceDependencies};
use aiden_limits::zone::UTC;
use aiden_remote_server::bots::RemoteSpendingHost as _;
use aiden_remote_server::bots::spending::RemoteSpendingService;
use aiden_testkit::FakeClock;

struct NoFile;

impl SpendingPersistence for NoFile {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(None)
    }
    fn save(&self, _: &SpendingDocument) -> Result<(), String> {
        Ok(())
    }
}

fn register(settings: Value) -> Arc<SpendingService> {
    Arc::new(SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(NoFile),
        settings: Arc::new(move || Ok(Some(settings.clone()))),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(FakeClock::new(1_700_000_000_000)),
        zone: Arc::new(UTC),
        on_error: None,
    }))
}

/// ts: a chat's status and Allow more go through the ledger; no limit reads as null
#[test]
fn a_chats_status_and_allow_more_go_through_the_ledger_no_limit_reads_as_null() {
    let spending = register(json!({ "chatUsd": 2 }));
    let requests = SpendingRequests(&spending);
    let status = requests.status("chat", "chat-1").unwrap().unwrap();
    assert_eq!(
        spending_status_to_value(&status),
        json!({
            "ownerKind": "chat", "ownerId": "chat-1", "period": "chat",
            "limitUsd": 2, "extraUsd": 0, "spentUsd": 0, "state": "under",
        })
    );
    spending.record(&SpendingOwner::chat("chat-1"), 2.2).unwrap();
    // The notice comes back as the window read it.
    let notice = spending_status_to_value(&requests.status("chat", "chat-1").unwrap().unwrap());
    let shown = parse_spending_status_view(&notice).unwrap();
    let allowed = spending_status_to_value(&requests.allow_more("chat", "chat-1", &shown).unwrap().unwrap());
    assert_eq!((allowed.get("extraUsd"), allowed.get("state")), (Some(&json!(2)), Some(&json!("under"))));
    assert_eq!(requests.allow_more("chat", "chat-2", &shown).unwrap_err(), "Invalid spending notice.");
    assert_eq!(SpendingRequests(&register(json!({}))).status("chat", "chat-1").unwrap(), None);
    assert_eq!(requests.status("team", "x").unwrap_err(), "Invalid spending request.");
    assert_eq!(requests.status("chat", "").unwrap_err(), "Invalid spending request.");
}

/// ts: a Bot's own monthly limit can be the default, none or an amount, and a bad amount is refused
#[test]
fn a_bots_own_monthly_limit_can_be_the_default_none_or_an_amount_and_a_bad_amount_is_refused() {
    let spending = register(json!({ "botMonthUsd": 10 }));
    let requests = SpendingRequests(&spending);
    let limit = || requests.status("bot", "ada").unwrap().map(|view| view.limit_usd);
    assert_eq!(requests.bot_limit("ada"), Ok(BotLimit::Default));
    assert_eq!(requests.set_bot_limit("ada", &json!(25)), Ok(BotLimit::Amount(25.0)));
    assert_eq!(limit(), Some(25.0));
    assert_eq!(requests.set_bot_limit("ada", &Value::Null), Ok(BotLimit::None));
    assert_eq!(limit(), None);
    assert_eq!(requests.set_bot_limit("ada", &json!("default")), Ok(BotLimit::Default));
    assert_eq!(limit(), Some(10.0));
    for bad in [json!(0), json!(-5), json!("25"), json!(1e9)] {
        assert_eq!(requests.set_bot_limit("ada", &bad).unwrap_err(), "Invalid spending limit.", "{bad:?}");
    }
}

async fn crossed_taps(phone_first: bool) {
    let spending = register(json!({ "chatUsd": 1 }));
    spending.record(&SpendingOwner::chat("c"), 1.7).unwrap();
    let remote = RemoteSpendingService::new(Arc::clone(&spending), Arc::new(|_| Box::pin(std::future::ready(Ok(())))));
    let field = |view: &Value, name: &str| view.get("spending").and_then(|s| s.get(name)).cloned().unwrap();
    let revision = field(&remote.chat("c").await.unwrap(), "revision").as_str().unwrap().to_owned();
    let requests = SpendingRequests(&spending);
    let notice = requests.status("chat", "c").unwrap().unwrap();
    if phone_first {
        remote.allow_more_chat("c", &revision).await.unwrap();
        requests.allow_more("chat", "c", &notice).unwrap();
    } else {
        requests.allow_more("chat", "c", &notice).unwrap();
        let refused = remote.allow_more_chat("c", &revision).await.unwrap_err();
        assert_eq!(refused.code(), Some(aiden_remote_proto::ErrorCode::RevisionConflict));
    }
    assert_eq!(field(&remote.chat("c").await.unwrap(), "allowedUsd"), json!(2));
    let refreshed = requests.status("chat", "c").unwrap().unwrap();
    requests.allow_more("chat", "c", &refreshed).unwrap();
    assert_eq!(field(&remote.chat("c").await.unwrap(), "allowedUsd"), json!(3));
}

/// ts: crossed Allow more taps on one notice grant once, ${first} first
#[tokio::test]
async fn crossed_allow_more_taps_on_one_notice_grant_once() {
    for phone_first in [true, false] {
        crossed_taps(phone_first).await;
    }
}
