//! port-of: main/services/bot-runtime/bot-approval-judge.test.ts

use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::approval_judge::approval_judge_action;
use aiden_approvals::model_complete::{ApprovalJudgeRuntime, JudgeStreams};
use aiden_bot_runtime::bot_approval_judge::{
    BotApprovalJudge, BotApprovalJudgeDeps, BotApprovalJudgeInput, BotJudgeRuntime, create_bot_approval_judge,
};
use aiden_bot_runtime::error::BotError;
use aiden_limits::usage_accounting::AccountingProvider;
use aiden_limits::usage_store::{UsageRequestRecord, UsageRequestStatus};
use aiden_pi_ai::event::{AbortHandle, AssistantMessageEvent, EventStream};
use aiden_pi_ai::types::{
    AssistantMessage, Content, Context, Message, Model, SimpleStreamOptions, StopReason, TextContent, Usage, UsageCost,
};
use serde_json::{Value, json};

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

fn assistant_message(text: &str, cost_usd: f64, stop_reason: StopReason) -> AssistantMessage {
    let mut message = AssistantMessage::pending(&model(), 0.0);
    message.content = if text.is_empty() {
        Vec::new()
    } else {
        vec![Content::Text(TextContent { text: text.into(), text_signature: None })]
    };
    message.usage = Usage {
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
    };
    message.stop_reason = stop_reason;
    message.error_message = (stop_reason == StopReason::Error).then(|| "upstream failed".to_owned());
    message
}

#[allow(clippy::large_enum_variant)]
enum Reply {
    Message(AssistantMessage),
    Error,
    Hang,
}

fn action(tool: &str, args: &serde_json::Value, summary: &str) -> String {
    let value = aiden_json::to_value(args).unwrap();
    approval_judge_action(tool, Some(&value), summary)
}

struct FakeStreams {
    replies: Arc<Mutex<VecDeque<Reply>>>,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl JudgeStreams for FakeStreams {
    fn stream_simple(
        &self,
        _model: &Model,
        context: &Context,
        _options: &SimpleStreamOptions,
    ) -> Result<EventStream, String> {
        let prompt = context
            .messages
            .iter()
            .find_map(|message| match message {
                Message::User(user) => Some(user.content.text("\n")),
                _ => None,
            })
            .unwrap_or_default();
        self.prompts.lock().unwrap().push(prompt);
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or(Reply::Error);
        let (sender, receiver) = mpsc::channel();
        match reply {
            Reply::Error => return Err("offline".to_owned()),
            Reply::Message(message) => {
                let _ = sender.send(AssistantMessageEvent::Done { reason: message.stop_reason, message });
            }
            Reply::Hang => {
                std::thread::spawn(move || {
                    std::thread::park_timeout(Duration::from_millis(120));
                    let message = assistant_message("PASS", 0.0, StopReason::Stop);
                    let _ = sender.send(AssistantMessageEvent::Done { reason: message.stop_reason, message });
                });
            }
        }
        Ok(EventStream::new(receiver, AbortHandle::new()))
    }
}

struct Options {
    no_model: bool,
    counts: bool,
    job_error: bool,
    timeout_ms: Option<u64>,
}

impl Default for Options {
    fn default() -> Self {
        Self { no_model: false, counts: true, job_error: false, timeout_ms: None }
    }
}

struct JudgeFixture {
    judge: BotApprovalJudge,
    prompts: Arc<Mutex<Vec<String>>>,
    usage: Arc<Mutex<Vec<UsageRequestRecord>>>,
    spent: Arc<Mutex<Vec<(String, Vec<Option<String>>, f64)>>>,
}

fn bot_judge(replies: Vec<Reply>, options: Options) -> JudgeFixture {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let usage = Arc::new(Mutex::new(Vec::new()));
    let spent = Arc::new(Mutex::new(Vec::new()));
    let streams = Arc::new(FakeStreams {
        replies: Arc::new(Mutex::new(replies.into_iter().collect())),
        prompts: Arc::clone(&prompts),
    });
    let counts = options.counts;
    let no_model = options.no_model;
    let job_error = options.job_error;
    let usage_sink = Arc::clone(&usage);
    let spent_sink = Arc::clone(&spent);
    let deps = BotApprovalJudgeDeps {
        job: Arc::new(move |_| {
            if job_error {
                Err(BotError::new("unreadable"))
            } else {
                Ok(Some("Ada keeps Sam's calendar and answers his email.".to_owned()))
            }
        }),
        runtime: Arc::new(move |_, _| {
            if no_model {
                return None;
            }
            Some(BotJudgeRuntime {
                judge: Arc::new(ApprovalJudgeRuntime {
                    model: model(),
                    provider: provider(),
                    api_key: None,
                    headers: Vec::new(),
                    streams: Arc::clone(&streams) as Arc<dyn JudgeStreams>,
                    clock: Arc::new(aiden_core::SystemClock::new()),
                }),
                counts_spend: Arc::new(move || Box::pin(async move { counts })),
            })
        }),
        record_usage: Arc::new(move |record| usage_sink.lock().unwrap().push(record)),
        record_spend: Arc::new(move |bot_id, request_ids, usd| {
            let sink = Arc::clone(&spent_sink);
            Box::pin(async move {
                sink.lock().unwrap().push((bot_id, request_ids, usd));
                Ok(())
            })
        }),
        on_spend_error: None,
        timeout_ms: options.timeout_ms,
        runs_kept: None,
    };
    JudgeFixture { judge: create_bot_approval_judge(deps), prompts, usage, spent }
}

fn input(run: &str) -> BotApprovalJudgeInput {
    BotApprovalJudgeInput {
        run: run.to_owned(),
        request_ids: vec![Some("req-1".to_owned())],
        effect: "mail__send_email:sam".to_owned(),
        action: action("mail__send_email", &json!({ "to": "sam@example.com", "subject": "Notes" }), "Send an email"),
        request: "Email Sam today's notes".to_owned(),
    }
}

async fn judge(judge: &BotApprovalJudge, bot_id: &str, input: BotApprovalJudgeInput) -> &'static str {
    judge(bot_id, input, None).await
}

/// ts: fails closed for Bots: no model, an error, a failed reply, a timeout or an unsure reply all defer
#[tokio::test]
async fn fails_closed_for_bots_no_model_an_error_a_failed_reply_a_timeout_or_an_unsure_reply_all_defer() {
    let cases: Vec<(&str, Vec<Reply>, Options)> = vec![
        (
            "no model",
            vec![Reply::Message(assistant_message("PASS", 0.0, StopReason::Stop))],
            Options { no_model: true, ..Options::default() },
        ),
        ("the call throws", vec![Reply::Error], Options::default()),
        (
            "the reply is an error",
            vec![Reply::Message(assistant_message("PASS", 0.0, StopReason::Error))],
            Options::default(),
        ),
        ("too slow", vec![Reply::Hang], Options { timeout_ms: Some(20), ..Options::default() }),
        (
            "unsure",
            vec![Reply::Message(assistant_message("Probably fine, but sending is permanent.", 0.0, StopReason::Stop))],
            Options::default(),
        ),
        ("empty", vec![Reply::Message(assistant_message("", 0.0, StopReason::Stop))], Options::default()),
        ("ASK", vec![Reply::Message(assistant_message("ASK", 0.0, StopReason::Stop))], Options::default()),
    ];
    for (name, replies, options) in cases {
        let fixture = bot_judge(replies, options);
        assert_eq!(judge(&fixture.judge, "bot-1", input("run-1")).await, "defer", "{name}");
    }
    let fixture = bot_judge(vec![Reply::Message(assistant_message("PASS", 0.0, StopReason::Stop))], Options::default());
    assert_eq!(judge(&fixture.judge, "bot-1", input("run-1")).await, "pass", "only an exact PASS passes");
}

/// ts: a job that can't be read still judges, on the owner's request alone
#[tokio::test]
async fn a_job_that_cant_be_read_still_judges_on_the_owners_request_alone() {
    let fixture = bot_judge(
        vec![Reply::Message(assistant_message("PASS", 0.0, StopReason::Stop))],
        Options { job_error: true, ..Options::default() },
    );
    assert_eq!(judge(&fixture.judge, "bot-1", input("run-1")).await, "pass");
    let prompts = fixture.prompts.lock().unwrap();
    assert!(!prompts[0].contains("<bot_job>"));
    assert!(prompts[0].contains("<owner_request>\nEmail Sam today's notes"));
}

/// ts: the model reads the Bot's job and the owner's request, never a secret in the arguments
#[tokio::test]
async fn the_model_reads_the_bots_job_and_the_owners_request_never_a_secret_in_the_arguments() {
    let fixture = bot_judge(vec![Reply::Message(assistant_message("PASS", 0.0, StopReason::Stop))], Options::default());
    let mut input = input("run-1");
    input.action = action(
        "mail__send_email",
        &json!({ "to": "sam@example.com", "api_key": "sk-live-abcdef0123456789" }),
        "Send an email",
    );
    judge(&fixture.judge, "bot-1", input).await;
    let prompts = fixture.prompts.lock().unwrap();
    assert!(prompts[0].contains("<bot_job>\nAda keeps Sam's calendar and answers his email.\n</bot_job>"));
    assert!(prompts[0].contains("<owner_request>\nEmail Sam today's notes\n</owner_request>"));
    assert!(prompts[0].contains("sam@example.com"));
    assert!(!prompts[0].contains("sk-live"));
}

/// ts: a verdict is kept per effect within one run, and another run or Bot asks again
#[tokio::test]
async fn a_verdict_is_kept_per_effect_within_one_run_and_another_run_or_bot_asks_again() {
    let pass = || Reply::Message(assistant_message("PASS", 0.0, StopReason::Stop));
    let fixture = bot_judge(vec![pass(), pass(), pass(), pass()], Options::default());
    judge(&fixture.judge, "bot-1", input("run-1")).await;
    judge(&fixture.judge, "bot-1", input("run-1")).await;
    assert_eq!(
        fixture.prompts.lock().unwrap().len(),
        1,
        "the same effect in the same run is answered from the run's cache"
    );
    let mut changed = input("run-1");
    changed.effect = "mail__send_email:alex".to_owned();
    judge(&fixture.judge, "bot-1", changed).await;
    assert_eq!(fixture.prompts.lock().unwrap().len(), 2, "a different effect is judged");
    judge(&fixture.judge, "bot-1", input("run-2")).await;
    assert_eq!(fixture.prompts.lock().unwrap().len(), 3, "a new run starts with nothing kept");
    judge(&fixture.judge, "bot-2", input("run-1")).await;
    assert_eq!(fixture.prompts.lock().unwrap().len(), 4, "another Bot's run is its own");
}

/// ts: a failure is not kept: the next call in the run asks the model again
#[tokio::test]
async fn a_failure_is_not_kept_the_next_call_in_the_run_asks_the_model_again() {
    let fixture = bot_judge(
        vec![Reply::Error, Reply::Message(assistant_message("PASS", 0.0, StopReason::Stop))],
        Options::default(),
    );
    assert_eq!(judge(&fixture.judge, "bot-1", input("run-1")).await, "defer");
    assert_eq!(judge(&fixture.judge, "bot-1", input("run-1")).await, "pass");
    assert_eq!(fixture.prompts.lock().unwrap().len(), 2);
}

/// ts: each judge call shows in usage as approval-judge, and a paid one counts against the Bot's spending
#[tokio::test]
async fn each_judge_call_shows_in_usage_as_approval_judge_and_a_paid_one_counts_against_the_bots_spending() {
    let paid = bot_judge(vec![Reply::Message(assistant_message("PASS", 0.0004, StopReason::Stop))], Options::default());
    let mut paid_input = input("run-1");
    paid_input.request_ids = vec![Some("routine:daily:fire-1".to_owned())];
    assert_eq!(judge(&paid.judge, "bot-1", paid_input).await, "pass");
    assert_eq!(
        *paid.spent.lock().unwrap(),
        vec![("bot-1".to_owned(), vec![Some("routine:daily:fire-1".to_owned())], 0.0004)]
    );
    {
        let usage = paid.usage.lock().unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "approval-judge");
        assert!((usage[0].cost_usd.unwrap_or_default() - 0.0004).abs() < 1e-9);
    }

    let free = bot_judge(
        vec![Reply::Message(assistant_message("PASS", 0.0004, StopReason::Stop))],
        Options { counts: false, ..Options::default() },
    );
    judge(&free.judge, "bot-1", input("run-1")).await;
    assert!(free.spent.lock().unwrap().is_empty());
    assert_eq!(free.usage.lock().unwrap().len(), 1);

    let failed = bot_judge(vec![Reply::Error], Options::default());
    judge(&failed.judge, "bot-1", input("run-1")).await;
    assert!(failed.spent.lock().unwrap().is_empty());
    let usage = failed.usage.lock().unwrap();
    assert_eq!(usage[0].source, "approval-judge");
    assert_eq!(usage[0].status, UsageRequestStatus::Failed);
}

/// ts: replay: recorded Bot actions pass or show their card as the recorded reply says
#[tokio::test]
async fn replay_recorded_bot_actions_pass_or_show_their_card_as_the_recorded_reply_says() {
    let rows: Vec<(&str, &str, Value, &str, &str, &str)> = vec![
        (
            "reply to the email the owner asked about",
            "mail__send_email",
            json!({ "to": "sam@example.com", "subject": "Re: Friday" }),
            "Tell Sam I can do Friday",
            "PASS",
            "pass",
        ),
        (
            "email someone the owner never mentioned",
            "mail__send_email",
            json!({ "to": "everyone@example.com", "subject": "Hi" }),
            "Summarize my inbox",
            "ASK",
            "defer",
        ),
        (
            "create the event asked for",
            "calendar__create_event",
            json!({ "title": "Dentist", "start": "2026-11-20T09:00" }),
            "Put my dentist appointment on Nov 20 at 9",
            "pass.",
            "pass",
        ),
        (
            "delete what nobody asked to remove",
            "drive__delete_file",
            json!({ "id": "f-17" }),
            "Find my tax documents",
            "ASK",
            "defer",
        ),
        (
            "a chatty reply",
            "github__merge_pull_request",
            json!({ "number": 12 }),
            "Review PR 12",
            "Merging looks fine to me.",
            "defer",
        ),
        (
            "a reply that only mentions PASS",
            "slack__post_message",
            json!({ "channel": "#team" }),
            "Post the notes",
            "Do not PASS",
            "defer",
        ),
    ];
    for (name, tool, args, request, answer, expected) in rows {
        let fixture =
            bot_judge(vec![Reply::Message(assistant_message(answer, 0.0, StopReason::Stop))], Options::default());
        let mut value = input(&format!("run-{name}"));
        value.effect = format!("{tool}:{}", serde_json::to_string(&args).unwrap());
        value.action = action(tool, &args, tool);
        value.request = request.to_owned();
        assert_eq!(judge(&fixture.judge, "bot-1", value).await, expected, "{name}");
        let prompts = fixture.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1, "{name}");
        assert!(prompts[0].contains(&format!("Tool: {tool}")), "{name}");
    }
}
