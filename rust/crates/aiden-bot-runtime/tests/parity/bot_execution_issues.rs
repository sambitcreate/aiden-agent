//! port-of: main/services/bot-runtime/bot-execution-issues.test.ts

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_execution::error_summary::BotProviderErrorSettingsSection;
use aiden_bot_runtime::bot_execution_issues::{
    BOT_EXECUTION_RETRY_DELAYS_MS, BotExecutionBlockKind, BotExecutionIssueOptions, BotExecutionIssueSink,
    BotExecutionIssues, BotExecutionPendingDispatchPort, BotExecutionRetryResult, BotProviderErrorNotice,
    ExecutionIssueTimerHandle, create_bot_execution_issues,
};
use aiden_bots::capability::bindings::BoundBotProviderModel;
use aiden_bots::capability::shared::{BotCapabilityOption, BotModelOption};
use aiden_bots::issues::service::BotIssueRaise;
use aiden_bots::issues::{BotIssueAction, BotIssueResolution};
use aiden_bots::peers::authority::BotPeerRootBudget;
use aiden_bots::routine_models::{BotExecutionClaim, BotExecutionModelChoice, SpendingDispatchOwner};
use aiden_pi_ai::types::{AssistantMessage, StopReason, Usage};

fn sample_claim(id: &str, routine_id: Option<&str>) -> BotExecutionClaim {
    let model = BoundBotProviderModel {
        provider_option: BotCapabilityOption {
            id: "prov-1".to_owned(),
            label: "Anthropic".to_owned(),
            available: true,
            description: None,
        },
        model_option: BotModelOption {
            id: "claude-sonnet".to_owned(),
            label: "Claude Sonnet".to_owned(),
            available: true,
            supports_images: Some(false),
        },
        source_provider_id: "anthropic".to_owned(),
        source_model_id: "claude-sonnet".to_owned(),
        connection_fingerprint: "cfp".to_owned(),
        provider_exact_fingerprint: "pfp".to_owned(),
        model_fingerprint: "mfp".to_owned(),
        model_exact_fingerprint: "mefp".to_owned(),
    };
    BotExecutionClaim {
        version: 1,
        id: id.to_owned(),
        bot_id: "bot-1".to_owned(),
        request_id: "req-1".to_owned(),
        bot_incarnation: "inc-1".to_owned(),
        routine_id: routine_id.map(str::to_owned),
        routine_incarnation: None,
        config_revision: None,
        primary: BotExecutionModelChoice { binding: model, thinking_level: "off".to_owned() },
        fallback: None,
        vision: None,
        actual: "primary".to_owned(),
        fallback_reason: None,
        admitted_at: 1_000,
        started_at: None,
        submission_id: None,
        scheduled_for: None,
        timezone: None,
        trigger_kind: None,
        connector_server_id: None,
        connector_restriction: None,
        root: BotPeerRootBudget { bot_id: "bot-1".to_owned(), request_id: "req-1".to_owned(), routine_run_id: None },
        peer: None,
        peer_root: None,
        delivery_quiet: None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RaisedCard {
    dedupe_key: String,
    title: String,
    quiet: bool,
}

struct RecordingSink {
    inputs: Arc<Mutex<Vec<BotIssueRaise>>>,
    raised: Arc<Mutex<Vec<RaisedCard>>>,
    resolved: Arc<Mutex<Vec<(String, BotIssueResolution)>>>,
}

impl BotExecutionIssueSink for RecordingSink {
    fn raise(&self, input: &BotIssueRaise) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        self.inputs.lock().unwrap().push(input.clone());
        self.raised.lock().unwrap().push(RaisedCard {
            dedupe_key: input.dedupe_key.clone(),
            title: input.title.clone(),
            quiet: input.quiet,
        });
        Box::pin(async { Ok(()) })
    }

    fn resolve(
        &self,
        _bot_id: &str,
        dedupe_key: &str,
        resolution: BotIssueResolution,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>> {
        self.resolved.lock().unwrap().push((dedupe_key.to_owned(), resolution));
        Box::pin(async { Ok(true) })
    }
}

struct StaticPending(Option<String>);
impl BotExecutionPendingDispatchPort for StaticPending {
    fn pending_dispatch(
        &self,
        _owner: SpendingDispatchOwner,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>> {
        let val = self.0.clone();
        Box::pin(async move { Ok(val) })
    }
}

struct FakeTimer {
    cb: Mutex<Option<Box<dyn FnOnce() + Send + 'static>>>,
    ms: u64,
    cancelled: Mutex<bool>,
}

struct FakeTimerHandle(Arc<FakeTimer>);
impl ExecutionIssueTimerHandle for FakeTimerHandle {
    fn cancel(&self) {
        *self.0.cancelled.lock().unwrap() = true;
    }
}

struct Harness {
    issues: BotExecutionIssues,
    raised: Arc<Mutex<Vec<RaisedCard>>>,
    tries: Arc<Mutex<Vec<usize>>>,
    timers: Arc<Mutex<Vec<Arc<FakeTimer>>>>,
}

impl Harness {
    fn setup(answers: Vec<BotExecutionRetryResult>, pending_dispatch: Option<&str>) -> Self {
        let raised = Arc::new(Mutex::new(Vec::new()));
        let resolved = Arc::new(Mutex::new(Vec::new()));
        let tries = Arc::new(Mutex::new(Vec::new()));
        let timers: Arc<Mutex<Vec<Arc<FakeTimer>>>> = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Mutex::new(VecDeque::from(answers)));

        let sink = Arc::new(RecordingSink { inputs: Arc::default(), raised: Arc::clone(&raised), resolved });
        let spending = Arc::new(StaticPending(pending_dispatch.map(str::to_owned)));

        let tries_c = Arc::clone(&tries);
        let queue_c = Arc::clone(&queue);
        let timers_c = Arc::clone(&timers);

        let issues = create_bot_execution_issues(
            sink,
            spending,
            BotExecutionIssueOptions {
                retry: Some(Arc::new(move |_bot_id, _claim, attempt| {
                    let tries_c = Arc::clone(&tries_c);
                    let queue_c = Arc::clone(&queue_c);
                    Box::pin(async move {
                        tries_c.lock().unwrap().push(attempt);
                        Ok(queue_c.lock().unwrap().pop_front().unwrap_or(BotExecutionRetryResult::Failed))
                    })
                })),
                set_timer: Some(Arc::new(move |cb, ms| {
                    let t = Arc::new(FakeTimer { cb: Mutex::new(Some(cb)), ms, cancelled: Mutex::new(false) });
                    timers_c.lock().unwrap().push(Arc::clone(&t));
                    Box::new(FakeTimerHandle(t))
                })),
                ..BotExecutionIssueOptions::default()
            },
        );
        Self { issues, raised, tries, timers }
    }

    fn live(&self) -> Vec<Arc<FakeTimer>> {
        self.timers.lock().unwrap().iter().filter(|t| !*t.cancelled.lock().unwrap()).cloned().collect()
    }

    async fn flush() {
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }

    async fn fire(&self) {
        let live = self.live();
        let timer = live.last().expect("a quiet try is scheduled").clone();
        *timer.cancelled.lock().unwrap() = true;
        let cb = timer.cb.lock().unwrap().take().unwrap();
        cb();
        Self::flush().await;
    }
}

/// ts: a block that clears on a quiet try never shows a card
#[tokio::test]
async fn a_block_that_clears_on_a_quiet_try_never_shows_a_card() {
    let h = Harness::setup(vec![BotExecutionRetryResult::Resumed], None);
    let claim = sample_claim("claim-1", None);
    h.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    assert!(h.raised.lock().unwrap().is_empty());
    assert_eq!(h.timers.lock().unwrap()[0].ms, BOT_EXECUTION_RETRY_DELAYS_MS[0]);
    h.fire().await;
    assert_eq!(*h.tries.lock().unwrap(), vec![1]);
    h.issues.settled("bot-1", &claim).await.unwrap();
    assert!(h.raised.lock().unwrap().is_empty());
    assert!(h.live().is_empty());
}

/// ts: a block that outlasts every quiet try asks the person once
#[tokio::test]
async fn a_block_that_outlasts_every_quiet_try_asks_the_person_once() {
    let h = Harness::setup(vec![], None);
    let claim = sample_claim("claim-1", None);
    h.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    for _ in 0..BOT_EXECUTION_RETRY_DELAYS_MS.len() {
        assert!(h.raised.lock().unwrap().is_empty());
        h.fire().await;
    }
    assert_eq!(*h.tries.lock().unwrap(), vec![1, 2, 3]);
    assert_eq!(
        *h.raised.lock().unwrap(),
        vec![RaisedCard {
            dedupe_key: "execution:claim-1".to_owned(),
            title: "Review this run before resuming".to_owned(),
            quiet: true,
        }]
    );
    assert!(h.live().is_empty());
}

/// ts: a run that blocks again after a resume uses up the next try, not a fresh set
#[tokio::test]
async fn a_run_that_blocks_again_after_a_resume_uses_up_the_next_try_not_a_fresh_set() {
    let h = Harness::setup(
        vec![BotExecutionRetryResult::Resumed, BotExecutionRetryResult::Resumed, BotExecutionRetryResult::Resumed],
        None,
    );
    let claim = sample_claim("claim-1", None);
    h.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    for _ in 0..BOT_EXECUTION_RETRY_DELAYS_MS.len() {
        h.fire().await;
        h.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    }
    assert_eq!(*h.tries.lock().unwrap(), vec![1, 2, 3]);
    assert_eq!(h.raised.lock().unwrap().len(), 1);
}

/// ts: a resume that blocks again on its way back counts as one try, not two
#[tokio::test]
async fn a_resume_that_blocks_again_on_its_way_back_counts_as_one_try_not_two() {
    let h = Harness::setup(vec![], None);
    let claim = sample_claim("claim-1", None);
    h.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    for attempt in 0..BOT_EXECUTION_RETRY_DELAYS_MS.len() {
        let live = h.live();
        let timer = live.last().unwrap().clone();
        *timer.cancelled.lock().unwrap() = true;
        let cb = timer.cb.lock().unwrap().take().unwrap();
        cb();
        h.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
        Harness::flush().await;
        if attempt < BOT_EXECUTION_RETRY_DELAYS_MS.len() - 1 {
            assert!(h.raised.lock().unwrap().is_empty());
        }
    }
    assert_eq!(*h.tries.lock().unwrap(), vec![1, 2, 3]);
    assert_eq!(h.raised.lock().unwrap().len(), 1);
}

/// ts: the person answering first ends the tries without a card
#[tokio::test]
async fn the_person_answering_first_ends_the_tries_without_a_card() {
    let claim = sample_claim("claim-1", None);
    let moot = Harness::setup(vec![BotExecutionRetryResult::Moot], None);
    moot.issues.blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    moot.fire().await;
    assert!(moot.raised.lock().unwrap().is_empty());
    assert!(moot.live().is_empty());

    let dismissed = Harness::setup(vec![], None);
    dismissed
        .issues
        .blocked("bot-1", &claim, "Model not ready", BotExecutionBlockKind::Unavailable, None)
        .await
        .unwrap();
    dismissed.issues.dismissed("bot-1", &claim).await.unwrap();
    assert!(dismissed.live().is_empty());
    assert!(dismissed.tries.lock().unwrap().is_empty());
    assert!(dismissed.raised.lock().unwrap().is_empty());
}

/// ts: an uncertain provider cost asks at once and is never retried
#[tokio::test]
async fn an_uncertain_provider_cost_asks_at_once_and_is_never_retried() {
    let h = Harness::setup(vec![], Some("dispatch-9"));
    let claim = sample_claim("claim-1", None);
    h.issues
        .blocked("bot-1", &claim, "The cost is unknown", BotExecutionBlockKind::SpendingUnknown, None)
        .await
        .unwrap();
    assert_eq!(
        *h.raised.lock().unwrap(),
        vec![RaisedCard {
            dedupe_key: "execution-cost:dispatch-9".to_owned(),
            title: "Review this run before resuming".to_owned(),
            quiet: false,
        }]
    );
    assert!(h.timers.lock().unwrap().is_empty());
}

/// ts: a blocked routine run still alerts the person: nobody is in its chat to see it
#[tokio::test]
async fn a_blocked_routine_run_still_alerts_the_person_nobody_is_in_its_chat_to_see_it() {
    let h = Harness::setup(vec![], None);
    let routine = sample_claim("claim-2", Some("routine-1"));
    // Main tries it again first and names the card after the run (`bot-execution-issues.ts`), because its
    // routines run in the Bot's one chat. Here the run is over, and the routine's next good run answers it.
    h.issues.blocked("bot-1", &routine, "Model not ready", BotExecutionBlockKind::Unavailable, None).await.unwrap();
    assert_eq!(
        *h.raised.lock().unwrap(),
        vec![RaisedCard {
            dedupe_key: "execution:routine:routine-1".to_owned(),
            title: "A routine could not run".to_owned(),
            quiet: false,
        }]
    );
}

fn provider_failure(error: &str) -> AssistantMessage {
    AssistantMessage {
        content: Vec::new(),
        api: "openai-completions".to_owned(),
        provider: "deepseek".to_owned(),
        model: "deepseek-flash".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Error,
        deferred: None,
        error_message: Some(error.to_owned()),
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 1.0,
        duration_ms: None,
    }
}

fn open_settings(section: &str) -> BotIssueAction {
    BotIssueAction::OpenSettings { section: section.to_owned() }
}

/// ts: providerError surfaces auth/model failures as actionable issues and notifies other errors
#[tokio::test]
async fn provider_error_surfaces_auth_and_model_failures_as_actionable_issues_and_notifies_other_errors() {
    let (inputs, resolved) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let delivered = Arc::new(Mutex::new(Vec::<BotProviderErrorNotice>::new()));
    let notices = Arc::clone(&delivered);
    let issues = create_bot_execution_issues(
        Arc::new(RecordingSink {
            inputs: Arc::clone(&inputs),
            raised: Arc::default(),
            resolved: Arc::clone(&resolved),
        }),
        Arc::new(StaticPending(None)),
        BotExecutionIssueOptions {
            bot_name: Some(Arc::new(|_| Some("Meal Planner".to_owned()))),
            deliver_error: Some(Arc::new(move |notice| {
                notices.lock().unwrap().push(notice);
                Box::pin(async { Ok(()) })
            })),
            ..BotExecutionIssueOptions::default()
        },
    );
    let claim = sample_claim("claim-1", None);
    let rejected =
        r#"401: {"message":"Authentication Fails, Your api key: ****d974 is invalid","type":"authentication_error"}"#;
    issues.provider_error("bot-1", &claim, &provider_failure(rejected)).await.unwrap();
    {
        let raised = inputs.lock().unwrap();
        assert_eq!(raised.len(), 1);
        assert_eq!(raised[0].dedupe_key, "execution-error:providers");
        assert_eq!(raised[0].title, "Provider sign-in or API key failed");
        assert_eq!(raised[0].body, "401: Authentication Fails, Your api key: ****d974 is invalid");
        assert_eq!(raised[0].actions, vec![open_settings("providers")]);
        assert!(!raised[0].quiet);
    }
    assert!(delivered.lock().unwrap().is_empty());

    // No setting fixes a rate limit, so it is a notice with the provider's own reason.
    let limited = provider_failure("429: Too many requests, try again later");
    issues.provider_error("bot-1", &claim, &limited).await.unwrap();
    assert_eq!(
        *delivered.lock().unwrap(),
        vec![BotProviderErrorNotice {
            bot_id: "bot-1".to_owned(),
            dedupe_key: "provider-error:req-1".to_owned(),
            title: "Meal Planner: Provider rate limit reached".to_owned(),
            body: "429: Too many requests, try again later".to_owned(),
        }]
    );

    // Routine recovery raises a routine's own card.
    let routine = sample_claim("claim-r", Some("routine-1"));
    issues.provider_error("bot-1", &routine, &provider_failure("401: Invalid API key")).await.unwrap();
    assert_eq!(inputs.lock().unwrap().len(), 1);

    // A later good reply clears the provider and model cards.
    issues.settled("bot-1", &claim).await.unwrap();
    assert_eq!(
        *resolved.lock().unwrap(),
        ["execution:claim-1", "execution-error:providers", "execution-error:model"]
            .map(|key| (key.to_owned(), BotIssueResolution::Fixed))
    );
}

/// A block a setting can clear opens that setting; a cost decision keeps the chat button beside it.
#[tokio::test]
async fn a_block_with_a_known_cause_opens_the_setting_that_clears_it() {
    let claim = sample_claim("claim-1", None);
    let section = Some(BotProviderErrorSettingsSection::Providers);
    for (pending, kind, actions) in [
        (
            Some("dispatch-9"),
            BotExecutionBlockKind::SpendingUnknown,
            vec![BotIssueAction::OpenChat, open_settings("providers")],
        ),
        (None, BotExecutionBlockKind::Unavailable, vec![open_settings("providers")]),
    ] {
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let issues = create_bot_execution_issues(
            Arc::new(RecordingSink { inputs: Arc::clone(&inputs), raised: Arc::default(), resolved: Arc::default() }),
            Arc::new(StaticPending(pending.map(str::to_owned))),
            BotExecutionIssueOptions::default(),
        );
        issues.blocked("bot-1", &claim, "Sign in again", kind, section).await.unwrap();
        assert_eq!(inputs.lock().unwrap()[0].actions, actions);
    }
}
