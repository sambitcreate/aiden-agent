//! port-of: main/services/bot-runtime/bot-tool-policy.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_bot_runtime::bot_execution_scope::{
    BotExecutionClaimScope, BotExecutionPort, BotExecutionScope, with_bot_execution_admission,
};
use aiden_bot_runtime::bot_tool_policy::{
    BotToolAuthority, BotToolFacts, BotToolTurn, BotToolVerdict, bot_ingress_allows_tool, bot_run_unattended,
    bot_tool_approval_summary, bot_tool_verdict, bot_turn_of_request,
};
use aiden_bot_runtime::connector_calendar_policy::{
    build_composio_calendar_executor_request_value, composio_source_connection,
};
use aiden_bot_runtime::contracts::bot_whole_computer_label;
use aiden_bot_runtime::error::BotResult;
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::tool_authority::bot_mcp_live_tool_grant_facts;
use serde_json::{Value, json};

const QUESTION: &str = "ask_user_question";
const HANDOFF: &str = "hand_off";
const SIGN_IN: &str = "sign_in";

fn bare_facts() -> BotToolFacts {
    BotToolFacts::new(BotToolAuthority::default(), true, 0, false)
}

fn authority_with(kinds: &[&str]) -> BotToolAuthority {
    BotToolAuthority {
        other_capabilities: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
        ..BotToolAuthority::default()
    }
}

fn browser_facts() -> BotToolFacts {
    BotToolFacts::new(authority_with(&["browser"]), true, 0, false)
}

fn turn() -> BotToolTurn {
    BotToolTurn::default()
}

fn verdict_is(verdict: BotResult<BotToolVerdict>, allowed: bool, reason: Option<&str>) {
    let verdict = verdict.unwrap();
    assert_eq!(verdict.allowed, allowed, "{verdict:?}");
    if !allowed {
        assert_eq!(verdict.reason.as_deref(), reason);
    } else {
        assert_eq!(verdict.reason, None);
    }
}

/// ts: plan tools allow only genuine-person or strict message-request ingress for every input
#[tokio::test]
async fn plan_tools_allow_only_genuine_person_or_strict_message_request_ingress_for_every_input() {
    let message = "bot:jester:1:00112233-4455-4677-8899-aabbccddeeff";
    let reply = "botreply:00112233-4455-4677-8899-aabbccddeeff";
    for tool in ["propose_plan", "plan_step"] {
        for ids in [
            vec![None],
            vec![Some("person")],
            vec![Some(message)],
            vec![Some("person"), Some(message)],
            vec![None, Some(message)],
        ] {
            assert!(bot_ingress_allows_tool(tool, &ids), "{tool}: {ids:?}");
        }
        for ids in [
            vec![],
            vec![Some("routine:x")],
            vec![Some("tg:1")],
            vec![Some("intro:bot")],
            vec![Some(reply)],
            vec![Some("bot:jester:1:d1")],
            vec![Some("botreply:bad")],
            vec![Some(message), Some(reply)],
            vec![Some("person"), Some("routine:x")],
        ] {
            assert!(!bot_ingress_allows_tool(tool, &ids), "{tool}: {ids:?}");
        }
        let mut turn = turn();
        turn.bot_message = true;
        verdict_is(bot_tool_verdict(tool, &bare_facts(), turn, None).await, true, None);
        for turn in [
            BotToolTurn { routine: true, ..BotToolTurn::default() },
            BotToolTurn { retired_ingress: true, ..BotToolTurn::default() },
            BotToolTurn { routine: true, bot_message: true, ..BotToolTurn::default() },
        ] {
            verdict_is(
                bot_tool_verdict(tool, &bare_facts(), turn, None).await,
                false,
                Some("Plans are off for this Bot turn."),
            );
        }
    }
}

/// ts: request_access is offered only to scoped Custom Bots and remains callable to raise unattended issues
#[tokio::test]
async fn request_access_is_offered_only_to_scoped_custom_bots_and_remains_callable_to_raise_unattended_issues() {
    let base = bare_facts();
    let whole = format!("This Bot can already use {}.", bot_whole_computer_label());
    for (access_mode, files_mode, allowed, reason) in [
        ("custom", "scoped", true, None),
        ("full", "full_mac", false, Some(whole.as_str())),
        ("custom", "full_mac", false, Some(whole.as_str())),
        ("custom", "off", false, Some("File access is off for this Bot.")),
    ] {
        let mut authority = base.authority.clone();
        authority.access_mode = access_mode.to_owned();
        authority.files_mode = files_mode.to_owned();
        let facts = BotToolFacts { authority, ..base.clone() };
        verdict_is(bot_tool_verdict("request_access", &facts, turn(), None).await, allowed, reason);
    }
    let message = "bot:ada:1:00112233-4455-4677-8899-aabbccddeeff";
    let reply = "botreply:00112233-4455-4677-8899-aabbccddeeff";
    for ids in [
        vec![Some("routine:t:1")],
        vec![Some("tg:1")],
        vec![Some(message)],
        vec![Some(reply)],
        vec![Some("desk"), Some(message)],
    ] {
        assert!(bot_run_unattended(&ids));
        assert!(bot_ingress_allows_tool("request_access", &ids));
    }
    assert!(!bot_run_unattended(&[Some("desk"), Some("remote:phone")]));
    assert!(!bot_ingress_allows_tool("request_access", &[] as &[Option<&str>]));
}

fn composio_facts() -> BotToolFacts {
    let descriptor = bot_composio_service_descriptor();
    let grant = bot_mcp_live_tool_grant_facts(&descriptor).unwrap();
    let mut tools = BTreeMap::new();
    tools.insert("composio".to_owned(), grant);
    BotToolFacts::new(BotToolAuthority::default(), true, 0, false)
        .with_mcp_tools(tools)
        .with_mcp_tool_descriptor(Arc::new(move |_| Ok(Some(descriptor.clone()))))
}

/// ts: the Composio allowance never starts connection setup on unattended or mixed-source turns
#[tokio::test]
async fn the_composio_allowance_never_starts_connection_setup_on_unattended_or_mixed_source_turns() {
    let facts = composio_facts();
    let connect =
        json!({ "action": "call", "tool": "COMPOSIO_MANAGE_CONNECTIONS", "arguments": { "toolkits": ["gmail"] } });
    assert!(bot_tool_verdict("composio", &facts, turn(), Some(&connect)).await.unwrap().allowed);
    for turn in [
        BotToolTurn { routine: true, ..BotToolTurn::default() },
        BotToolTurn { retired_ingress: true, ..BotToolTurn::default() },
        BotToolTurn { routine: true, retired_ingress: true, ..BotToolTurn::default() },
    ] {
        assert!(!bot_tool_verdict("composio", &facts, turn, Some(&connect)).await.unwrap().allowed);
        let describe = json!({ "action": "describe" });
        assert!(bot_tool_verdict("composio", &facts, turn, Some(&describe)).await.unwrap().allowed);
    }
    assert!(bot_tool_approval_summary("composio", Some(&connect), &facts).await.unwrap().is_some());
}

/// ts: a Composio approval card names the app actions the call runs
#[tokio::test]
async fn a_composio_approval_card_names_the_app_actions_the_call_runs() {
    let facts = composio_facts();
    let run = |slugs: &[&str]| {
        let tools: Vec<Value> = slugs.iter().map(|slug| json!({ "tool_slug": slug, "arguments": {} })).collect();
        json!({ "action": "call", "tool": "COMPOSIO_MULTI_EXECUTE_TOOL", "arguments": { "tools": tools } })
    };
    assert_eq!(
        bot_tool_approval_summary("composio", Some(&run(&["GMAIL_SEND_EMAIL"])), &facts).await.unwrap().as_deref(),
        Some("Composio · Gmail: Send email")
    );
    assert_eq!(
        bot_tool_approval_summary(
            "composio",
            Some(&run(&[
                "GOOGLECALENDAR_EVENTS_LIST",
                "SLACK_SEND_MESSAGE",
                "NOTION_CREATE_PAGE",
                "GMAIL_FETCH_EMAILS"
            ])),
            &facts
        )
        .await
        .unwrap()
        .as_deref(),
        Some("Composio · Google Calendar: Events list, Slack: Send message, Notion: Create page, and 1 more")
    );
    assert_eq!(
        bot_tool_approval_summary(
            "composio",
            Some(&json!({ "action": "call", "tool": "COMPOSIO_MANAGE_CONNECTIONS", "arguments": {} })),
            &facts
        )
        .await
        .unwrap()
        .as_deref(),
        Some("Composio · Connect or manage an app account")
    );
    assert_eq!(
        bot_tool_approval_summary("composio", Some(&run(&["not a slug!"])), &facts).await.unwrap().as_deref(),
        Some("Composio · Run app actions")
    );
}

const ROUTINE: &str = "routine:task-1:2026-10-07T09:00:00.000Z";
const TELEGRAM: &str = "tg:bot:1:0:5";
const DESK: &str = "desk-1";
const PHONE: &str = "remote:device:key";
const INTRO: &str = "intro:bot";

fn runs() -> Vec<(&'static str, Vec<Option<&'static str>>, bool)> {
    vec![
        ("a message from the Mac", vec![Some(DESK)], true),
        ("a message from a phone", vec![Some(PHONE)], true),
        ("an input without a request id", vec![None], true),
        ("two messages from the Mac", vec![Some(DESK), Some("desk-2")], true),
        ("a routine run", vec![Some(ROUTINE)], false),
        ("a Telegram message", vec![Some(TELEGRAM)], false),
        ("a routine run a person's steer joined", vec![Some(ROUTINE), Some(DESK)], false),
        ("a Telegram turn a person's steer joined", vec![Some(TELEGRAM), Some(PHONE)], false),
        ("a person's turn a Telegram message joined", vec![Some(DESK), Some(TELEGRAM)], false),
        ("the self-intro", vec![Some(INTRO)], false),
    ]
}

fn turn_of(ids: &[Option<&str>]) -> BotToolTurn {
    let turns: Vec<_> = ids.iter().map(|id| bot_turn_of_request(*id)).collect();
    BotToolTurn {
        retired_ingress: turns.iter().any(|turn| turn.retired_ingress),
        routine: turns.iter().any(|turn| turn.routine),
        ..BotToolTurn::default()
    }
}

/// ts: question and hand-off cards are offered only to runs a person is there to answer
#[test]
fn question_and_hand_off_cards_are_offered_only_to_runs_a_person_is_there_to_answer() {
    for tool in [QUESTION, HANDOFF] {
        for (label, ids, attended) in runs() {
            assert_eq!(bot_ingress_allows_tool(tool, &ids), attended, "{tool}: {label}");
        }
    }
}

/// ts: a hand-off is allowed for any Bot on an attended turn, and refused when any input is a routine or Telegram
#[tokio::test]
async fn a_hand_off_is_allowed_for_any_bot_on_an_attended_turn_and_refused_when_any_input_is_a_routine_or_telegram() {
    for (label, ids, attended) in runs() {
        if ids.contains(&Some(INTRO)) {
            continue;
        }
        let turn = turn_of(&ids);
        let verdict = bot_tool_verdict(HANDOFF, &bare_facts(), turn, None).await.unwrap();
        assert_eq!(verdict.allowed, attended, "{label}");
        if !verdict.allowed {
            assert_eq!(verdict.reason.as_deref(), Some("Hand-offs are off for this Bot."));
        }
    }
}

/// ts: a hand-off never needs an approval of its own: the card is the person's answer
#[tokio::test]
async fn a_hand_off_never_needs_an_approval_of_its_own_the_card_is_the_persons_answer() {
    assert_eq!(
        bot_tool_approval_summary(HANDOFF, Some(&json!({ "action": "Pay the invoice" })), &bare_facts()).await.unwrap(),
        None
    );
}

/// ts: a sign-in card is offered only to runs a person is there to answer
#[test]
fn a_sign_in_card_is_offered_only_to_runs_a_person_is_there_to_answer() {
    for (label, ids, attended) in runs() {
        assert_eq!(bot_ingress_allows_tool(SIGN_IN, &ids), attended, "{label}");
    }
}

/// ts: a sign-in needs the Browser in the Bot's access and a person there to sign in
#[tokio::test]
async fn a_sign_in_needs_the_browser_in_the_bots_access_and_a_person_there_to_sign_in() {
    for (label, ids, attended) in runs() {
        if ids.contains(&Some(INTRO)) {
            continue;
        }
        let turn = turn_of(&ids);
        assert_eq!(bot_tool_verdict(SIGN_IN, &browser_facts(), turn, None).await.unwrap().allowed, attended, "{label}");
    }
    verdict_is(
        bot_tool_verdict(SIGN_IN, &bare_facts(), turn(), None).await,
        false,
        Some("Sign-in needs the Browser or a computer in this Bot's access."),
    );
    assert_eq!(
        bot_tool_approval_summary(SIGN_IN, Some(&json!({ "site": "github.com" })), &browser_facts()).await.unwrap(),
        None,
        "the card is the person's answer"
    );
}

/// ts: a Bot with its own computer and no browser can ask for a sign-in on the computer, on attended turns only
#[tokio::test]
async fn a_bot_with_its_own_computer_and_no_browser_can_ask_for_a_sign_in_on_the_computer_on_attended_turns_only() {
    let computer = |has_computer: bool| BotToolFacts::new(authority_with(&["computer"]), true, 0, has_computer);
    for (label, ids, attended) in runs() {
        if ids.contains(&Some(INTRO)) {
            continue;
        }
        let turn = turn_of(&ids);
        assert_eq!(bot_tool_verdict(SIGN_IN, &computer(true), turn, None).await.unwrap().allowed, attended, "{label}");
    }
    assert!(!bot_tool_verdict(SIGN_IN, &computer(false), turn(), None).await.unwrap().allowed);
    assert!(
        !bot_tool_verdict(SIGN_IN, &BotToolFacts::new(BotToolAuthority::default(), true, 0, true), turn(), None)
            .await
            .unwrap()
            .allowed
    );
}

/// ts: the skill tool is offered when any skill is granted, and a call runs only for a skill still granted
#[tokio::test]
async fn the_skill_tool_is_offered_when_any_skill_is_granted_and_a_call_runs_only_for_a_skill_still_granted() {
    let keys = Arc::new(std::collections::HashMap::from([
        ("meal notes".to_owned(), "skill_meal_notes".to_owned()),
        ("mail helper".to_owned(), "skill_mail_helper".to_owned()),
    ]));
    let facts = |granted: Vec<&str>| {
        let names: BTreeSet<String> = granted.iter().map(|name| (*name).to_owned()).collect();
        let keys = Arc::clone(&keys);
        BotToolFacts::new(BotToolAuthority::default(), true, 0, false)
            .with_skill_tool_names_fn(Arc::new(move || Ok(names.clone())))
            .with_skill_tool_key_for(Arc::new(move |name: &str| Ok(keys.get(&name.trim().to_lowercase()).cloned())))
    };
    verdict_is(
        bot_tool_verdict("skill", &facts(Vec::new()), turn(), None).await,
        false,
        Some("No skills are enabled for this Bot."),
    );
    assert!(bot_tool_verdict("skill", &facts(vec!["skill_meal_notes"]), turn(), None).await.unwrap().allowed);
    assert!(
        bot_tool_verdict("skill", &facts(vec!["skill_meal_notes"]), turn(), Some(&json!({ "name": "Meal Notes" })))
            .await
            .unwrap()
            .allowed
    );
    verdict_is(
        bot_tool_verdict("skill", &facts(vec!["skill_meal_notes"]), turn(), Some(&json!({ "name": "Mail helper" })))
            .await,
        false,
        Some("This skill is not enabled for this Bot."),
    );
    assert!(
        !bot_tool_verdict("skill", &facts(vec!["skill_meal_notes"]), turn(), Some(&json!({ "name": "Unknown" })))
            .await
            .unwrap()
            .allowed
    );
}

/// ts: routines is offered with schedules access, while proposing or revising a URL watch also needs Web search or Browser
#[tokio::test]
async fn routines_is_offered_with_schedules_access_while_proposing_or_revising_a_url_watch_also_needs_web_search_or_browser()
 {
    let facts = |kinds: &[&str]| BotToolFacts::new(authority_with(kinds), true, 0, false);
    let schedules_only = facts(&["schedules"]);
    let schedules_and_web = facts(&["schedules", "web"]);
    let schedules_and_browser = facts(&["schedules", "browser"]);
    let url_trigger = json!({ "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/api" }, "everyMinutes": 15 });
    let script_trigger =
        json!({ "kind": "watch", "source": { "type": "script", "script": "scripts/check.sh" }, "everyMinutes": 15 });
    assert!(bot_tool_verdict("routines", &schedules_only, turn(), None).await.unwrap().allowed);
    for args in [
        json!({ "action": "list" }),
        json!({ "action": "pause", "id": "r-1" }),
        json!({ "action": "propose", "name": "Morning brief", "prompt": "Summarize.", "schedule": { "kind": "daily", "time": "09:00" } }),
        json!({ "action": "revise", "proposalId": "p-1", "name": "Morning brief", "prompt": "Summarize.", "schedule": { "kind": "daily", "time": "09:30" } }),
        json!({ "action": "propose", "name": "Webhook", "prompt": "Handle.", "trigger": { "kind": "webhook" } }),
        json!({ "action": "propose", "name": "Inbox folder", "prompt": "Check.", "trigger": { "kind": "file_change", "folder": "inbox" } }),
        json!({ "action": "propose", "name": "CI check", "prompt": "Check.", "trigger": script_trigger }),
        json!({ "action": "revise", "proposalId": "p-1", "name": "CI check", "prompt": "Check.", "trigger": script_trigger }),
    ] {
        assert!(bot_tool_verdict("routines", &schedules_only, turn(), Some(&args)).await.unwrap().allowed, "{args}");
    }
    for args in [
        json!({ "action": "propose", "name": "Status watch", "prompt": "Summarize.", "trigger": url_trigger }),
        json!({ "action": "revise", "proposalId": "p-1", "name": "Status watch", "prompt": "Summarize.", "trigger": url_trigger }),
    ] {
        let denied = bot_tool_verdict("routines", &schedules_only, turn(), Some(&args)).await.unwrap();
        assert!(!denied.allowed, "{args}");
        let reason = denied.reason.unwrap_or_default();
        assert!(reason.contains("Web search") || reason.contains("Browser"), "{reason}");
        assert!(bot_tool_verdict("routines", &schedules_and_web, turn(), Some(&args)).await.unwrap().allowed);
        assert!(bot_tool_verdict("routines", &schedules_and_browser, turn(), Some(&args)).await.unwrap().allowed);
    }
    assert!(!bot_tool_verdict("routines", &facts(&["web", "browser"]), turn(), None).await.unwrap().allowed);
    for turn in [
        BotToolTurn { routine: true, ..BotToolTurn::default() },
        BotToolTurn { retired_ingress: true, ..BotToolTurn::default() },
    ] {
        let args = json!({ "action": "propose", "name": "Status", "prompt": "Check.", "trigger": url_trigger });
        assert!(!bot_tool_verdict("routines", &schedules_and_web, turn, Some(&args)).await.unwrap().allowed);
    }
}

/// ts: a Bot sets its own wake-ups only in turns a person started, and never from a routine, catch-up or wake-up run
#[tokio::test]
async fn a_bot_sets_its_own_wake_ups_only_in_turns_a_person_started_and_never_from_a_routine_catch_up_or_wake_up_run() {
    let cases = [
        ("a message from the Mac", vec![Some(DESK)], true),
        ("a message from a phone", vec![Some(PHONE)], true),
        ("a retired-channel message", vec![Some(TELEGRAM)], false),
        ("a person's turn a retired-channel message joined", vec![Some(DESK), Some(TELEGRAM)], false),
        ("a routine or wake-up run", vec![Some(ROUTINE)], false),
        ("a routine run a person's steer joined", vec![Some(ROUTINE), Some(DESK)], false),
        ("the self-intro", vec![Some(INTRO)], false),
    ];
    for (label, ids, allowed) in cases {
        assert_eq!(bot_ingress_allows_tool("wake_up", &ids), allowed, "{label}");
        if ids.contains(&Some(INTRO)) {
            continue;
        }
        let turn = turn_of(&ids);
        assert_eq!(bot_tool_verdict("wake_up", &bare_facts(), turn, None).await.unwrap().allowed, allowed, "{label}");
    }
    assert_eq!(
        bot_tool_approval_summary(
            "wake_up",
            Some(&json!({ "action": "set", "in_minutes": 20, "note": "Check the oven." })),
            &bare_facts()
        )
        .await
        .unwrap(),
        None
    );
}

/// ts: Open work needs the existing Tasks capability on both person and routine turns
#[tokio::test]
async fn open_work_needs_the_existing_tasks_capability_on_both_person_and_routine_turns() {
    let facts = bare_facts();
    assert!(!bot_tool_verdict("open_work", &facts, turn(), None).await.unwrap().allowed);
    let allowed = BotToolFacts::new(authority_with(&["tasks"]), true, 0, false);
    assert!(bot_tool_verdict("open_work", &allowed, turn(), None).await.unwrap().allowed);
    assert!(
        bot_tool_verdict("open_work", &allowed, BotToolTurn { routine: true, ..BotToolTurn::default() }, None)
            .await
            .unwrap()
            .allowed
    );
    let throwing = BotToolFacts {
        mcp_tools: Arc::new(|| panic!("Task tracking must not inspect unrelated connectors for approval.")),
        ..allowed
    };
    assert_eq!(
        bot_tool_approval_summary("open_work", Some(&json!({ "action": "add", "title": "Explicit task" })), &throwing)
            .await
            .unwrap(),
        None
    );
}

/// ts: peer ingress cannot turn a person joined later into approval, sign-in, wake-up or person-memory authority
#[tokio::test]
async fn peer_ingress_cannot_turn_a_person_joined_later_into_approval_sign_in_wake_up_or_person_memory_authority() {
    let facts = browser_facts();
    for tool in [
        QUESTION,
        HANDOFF,
        SIGN_IN,
        "wake_up",
        "routines",
        "routine_notes",
        "bot_memory",
        "subagent",
        "suggest_connection",
    ] {
        assert!(!bot_ingress_allows_tool(tool, &[Some("peer:accepted"), Some(DESK)]), "{tool}");
        assert!(
            !bot_tool_verdict(tool, &facts, BotToolTurn { peer: true, ..BotToolTurn::default() }, None)
                .await
                .unwrap()
                .allowed,
            "{tool}"
        );
    }
    assert!(
        bot_tool_verdict("message_peer", &facts, BotToolTurn { peer: true, ..BotToolTurn::default() }, None)
            .await
            .unwrap()
            .allowed,
        "the dedicated source/pair host still checks every send"
    );
}

struct NoopPort;

impl BotExecutionPort for NoopPort {
    fn resolve(
        &self,
        _bot_id: String,
        _claim: BotExecutionClaimScope,
    ) -> Pin<Box<dyn Future<Output = BotResult<Box<dyn FnOnce() + Send + Sync>>> + Send>> {
        Box::pin(async { Ok(Box::new(|| {}) as Box<dyn FnOnce() + Send + Sync>) })
    }
}

fn timestamp(ms: i64) -> String {
    let instant = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).unwrap();
    instant.format(&time::format_description::well_known::Rfc3339).unwrap()
}

/// ts: Calendar watch task and peer continuations allow only one exact-account curated read under the recipient's own service grant
#[tokio::test]
async fn calendar_watch_task_and_peer_continuations_allow_only_one_exact_account_curated_read_under_the_recipients_own_service_grant()
 {
    let descriptor = bot_composio_service_descriptor();
    let grant = bot_mcp_live_tool_grant_facts(&descriptor).unwrap();
    let now = aiden_bot_runtime::error::now_ms();
    let connection = composio_source_connection("preset-composio", &"a".repeat(64)).unwrap();
    let restriction = json!({
        "routineId": "accepted-watch",
        "revision": 1,
        "binding": {
            "adapter": "composio-calendar-v1",
            "serverId": "preset-composio",
            "connection": connection,
            "tools": [grant.clone()],
            "accountId": "ca_selected-account",
            "calendarId": "planning@example.test",
            "labels": { "providerLabel": "Calendar", "accountLabel": "Person", "resourceLabel": "Planning" },
            "contract": {
                "revision": "composio-calendar-v1",
                "executorSchemaHash": "a".repeat(64),
                "readSchemaHashes": {
                    "listCalendars": "b".repeat(64),
                    "listEvents": "c".repeat(64),
                    "getEvent": "d".repeat(64)
                }
            }
        },
        "condition": { "kind": "calendar", "lookAheadMinutes": 60, "timezone": "America/New_York" }
    });
    let claim = BotExecutionClaimScope {
        id: "claim".to_owned(),
        bot_id: "recipient".to_owned(),
        request_id: "peer:host-issued".to_owned(),
        connector_server_id: Some("preset-composio".to_owned()),
        connector_restriction: Some(restriction.clone()),
    };
    let mut tools = BTreeMap::new();
    tools.insert("composio".to_owned(), grant.clone());
    let facts = BotToolFacts::new(BotToolAuthority::default(), true, 0, false)
        .with_mcp_tools(tools)
        .with_mcp_tool_descriptor(Arc::new(move |_| Ok(Some(descriptor.clone()))));
    let read = build_composio_calendar_executor_request_value(&json!({
        "kind": "listEvents",
        "accountId": restriction["binding"]["accountId"],
        "calendarId": restriction["binding"]["calendarId"],
        "timeMin": timestamp(now),
        "timeMax": timestamp(now + 30 * 60_000),
        "timezone": "America/New_York"
    }))
    .unwrap();
    let call = json!({ "action": "call", "tool": "COMPOSIO_MULTI_EXECUTE_TOOL", "arguments": read });
    let port: Arc<dyn BotExecutionPort> = Arc::new(NoopPort);
    with_bot_execution_admission(
        "recipient",
        claim,
        &port,
        async {
            for turn in [
                BotToolTurn { routine: true, ..BotToolTurn::default() },
                BotToolTurn { peer: true, ..BotToolTurn::default() },
                BotToolTurn { routine: true, peer: true, ..BotToolTurn::default() },
            ] {
                assert!(bot_tool_verdict("composio", &facts, turn, Some(&call)).await.unwrap().allowed);
                assert_eq!(
                    bot_tool_approval_summary("composio", Some(&call), &facts).await.unwrap(),
                    None,
                    "the exact closed read does not request a broad write approval"
                );
            }
            let mut wrong_account = call.clone();
            wrong_account["arguments"]["tools"][0]["account"] = json!("ca_another-account");
            let mut wrong_calendar = call.clone();
            wrong_calendar["arguments"]["tools"][0]["arguments"]["calendarId"] = json!("another@example.test");
            let mut batch = call.clone();
            let tool = call["arguments"]["tools"][0].clone();
            batch["arguments"]["tools"] = json!([tool.clone(), tool.clone()]);
            let mut query = call.clone();
            query["arguments"]["tools"][0]["arguments"]["query"] = json!("anything");
            let write = json!({
                "action": "call",
                "tool": "COMPOSIO_MULTI_EXECUTE_TOOL",
                "arguments": {
                    "tools": [{ "account": "ca_selected-account", "tool_slug": "GOOGLECALENDAR_CREATE_EVENT", "arguments": {} }],
                    "sync_response_to_workbench": false
                }
            });
            let denied = [
                wrong_account,
                wrong_calendar,
                batch,
                query,
                write,
                json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": {} }),
                json!({ "action": "call", "tool": "COMPOSIO_MANAGE_CONNECTIONS", "arguments": {} }),
            ];
            let peer = BotToolTurn { peer: true, ..BotToolTurn::default() };
            for denied in &denied {
                assert!(!bot_tool_verdict("composio", &facts, peer, Some(denied)).await.unwrap().allowed, "{denied}");
            }
            let sender_scope = BotToolFacts::new(BotToolAuthority::default(), true, 0, false)
                .with_mcp_tools(BTreeMap::new());
            assert!(
                !bot_tool_verdict("composio", &sender_scope, peer, Some(&call)).await.unwrap().allowed,
                "the sender's scope cannot grant a receiving Bot the service"
            );
            Ok::<(), aiden_bot_runtime::error::BotError>(())
        },
    )
    .await
    .unwrap();
}

/// ts: Bot-message ingress withholds unattended tools and enforces the hop chain
#[test]
fn bot_message_ingress_withholds_unattended_tools_and_enforces_the_hop_chain() {
    let delivery = "00112233-4455-4677-8899-aabbccddeeff";
    let message = format!("bot:J:1:{delivery}");
    for name in
        ["ask_user_question", "hand_off", "sign_in", "browser", "routines", "subagent", "propose_skill", "wake_up"]
    {
        assert!(!bot_ingress_allows_tool(name, &[Some(message.as_str())]), "{name}");
    }
    for name in ["run_command", "mcp__mail__send"] {
        assert!(bot_ingress_allows_tool(name, &[Some(message.as_str())]), "{name}");
    }
    for ids in [vec![None], vec![Some("remote:d:k")], vec![Some(message.as_str())]] {
        assert!(bot_ingress_allows_tool("message_bot", &ids));
    }
    let hop2 = format!("bot:J:2:{delivery}");
    let reply = format!("botreply:{delivery}");
    for ids in [
        vec![Some(hop2.as_str())],
        vec![None, Some(reply.as_str())],
        vec![Some("routine:t:1")],
        vec![Some("tg:1")],
        vec![Some("intro:x")],
    ] {
        assert!(!bot_ingress_allows_tool("message_bot", &ids));
    }
}

/// ts: approved-peer inputs cannot obtain shipping messaging, plan approval or widened folder access
#[tokio::test]
async fn approved_peer_inputs_cannot_obtain_shipping_messaging_plan_approval_or_widened_folder_access() {
    let facts = browser_facts();
    for tool in ["message_bot", "request_access", "propose_plan", "plan_step", "wake_up", "bot_memory"] {
        assert!(!bot_ingress_allows_tool(tool, &[Some("peer:accepted")]), "{tool}");
        assert!(!bot_ingress_allows_tool(tool, &[Some(DESK), Some("peer:accepted")]), "{tool}");
        assert!(
            !bot_tool_verdict(tool, &facts, BotToolTurn { peer: true, ..BotToolTurn::default() }, None)
                .await
                .unwrap()
                .allowed,
            "{tool}"
        );
    }
    assert!(bot_run_unattended(&[Some("peer:accepted")]));
}

/// ts: workspace_chats is off for Telegram and peer words, and another Bot's message may follow chats but not start them
#[tokio::test]
async fn workspace_chats_is_off_for_telegram_and_peer_words_and_another_bots_message_may_follow_chats_but_not_start_them()
 {
    let tool = "workspace_chats";
    let list = json!({ "action": "list" });
    for turn in [
        BotToolTurn { retired_ingress: true, ..BotToolTurn::default() },
        BotToolTurn { peer: true, ..BotToolTurn::default() },
    ] {
        verdict_is(
            bot_tool_verdict(tool, &bare_facts(), turn, Some(&list)).await,
            false,
            Some("Chats in workspaces are off on peer turns."),
        );
    }
    verdict_is(
        bot_tool_verdict(
            tool,
            &bare_facts(),
            BotToolTurn { bot_message: true, ..BotToolTurn::default() },
            Some(&json!({ "action": "start" })),
        )
        .await,
        false,
        Some("A Bot-message turn can't start chats."),
    );
    for action in ["places", "list", "wait", "read", "send", "stop"] {
        let verdict = bot_tool_verdict(
            tool,
            &bare_facts(),
            BotToolTurn { bot_message: true, ..BotToolTurn::default() },
            Some(&json!({ "action": action })),
        )
        .await
        .unwrap();
        assert!(verdict.allowed, "{action}");
    }
    for turn in [BotToolTurn::default(), BotToolTurn { routine: true, ..BotToolTurn::default() }] {
        assert!(
            bot_tool_verdict(tool, &bare_facts(), turn, Some(&json!({ "action": "start" }))).await.unwrap().allowed
        );
    }
}

/// ts: a turn reporting that started chats ended runs unattended like a routine, but owns no routine's notepad
#[tokio::test]
async fn a_turn_reporting_that_started_chats_ended_runs_unattended_like_a_routine_but_owns_no_routines_notepad() {
    let ending = "routine:chatdone:0123456789abcdef0123456789abcdef";
    assert!(!bot_ingress_allows_tool("routine_notes", &[Some(ending)]));
    assert!(
        bot_ingress_allows_tool("routine_notes", &[Some("routine:task-1:1700000000000")]),
        "a real routine keeps its notes"
    );
    assert_eq!(aiden_bots::open_work::host_origin::bot_routine_task_id_of(ending), None);
    assert_eq!(
        aiden_bots::open_work::host_origin::bot_routine_task_id_of("routine:task-1:1700000000000"),
        Some("task-1")
    );
    assert!(bot_run_unattended(&[Some(ending)]));
    assert!(!bot_ingress_allows_tool("ask_user_question", &[Some(ending)]), "nobody is there to answer");
}

#[allow(dead_code)]
fn _unused(_: &BotExecutionScope, _: &str) {}
