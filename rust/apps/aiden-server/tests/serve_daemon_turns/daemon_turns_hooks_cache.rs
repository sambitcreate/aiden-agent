//! port-of: packages/cli/tests/daemon-turns.test.mjs

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::owner::remote_device_document_prefix;
use aiden_chats::store::AppendMeta;
use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::types::{Context, Message, MessageContent, SimpleStreamOptions, StopReason, UserMessage};
use aiden_server::daemon_turns::{
    CacheWarmingMode, CliModelRuntime, CodexTransport, DaemonApprovalDecision, DaemonSessionWarming,
    DaemonSettingsManager, DaemonTurnOwnerClient, atomic_json, daemon_settings_manager, get_cache_warming_delay_ms,
    subagent_worker_settings_manager,
};

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, WarmingClock, anthropic_call_tool, anthropic_reply,
    anthropic_reply_at_context, assert_session_released, assistant_messages, begin_turn, cache_ttls, call_tool,
    count_cache_markers, expected_hook_context_text, hang_after, large_prompt_reply, reply, reply_at_context,
    tool_result_seen, wait_until, without_cache_markers,
};

fn command_hook(command: &str, matcher: Option<&str>) -> Value {
    let mut entry = aiden_json::Object::new();
    if let Some(m) = matcher {
        entry.insert("matcher", Value::from(m));
    }
    entry.insert("hooks", json!([{ "type": "command", "command": command }]));
    Value::Array(vec![Value::Object(entry)])
}

fn answer_cmd(value: Value) -> String {
    format!("printf '%s' '{}'", aiden_json::to_string(&value))
}

fn ask_before_listing() -> Value {
    json!({
        "PreToolUse": command_hook(
            &answer_cmd(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "ask",
                    "permissionDecisionReason": "Listing needs a look."
                }
            })),
            Some("Read"),
        )
    })
}

fn keep_going_once() -> Value {
    let block = answer_cmd(json!({ "decision": "block", "reason": "Run the tests first." }));
    json!({
        "Stop": command_hook(
            &format!("grep -q '\"stop_hook_active\":false' && {block} || true"),
            None,
        )
    })
}

/// ts: a hook's ask reaches the phone on a full-access chat, and the person's answer decides
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hooks_ask_reaches_the_phone_on_a_full_access_chat_and_the_persons_answer_decides() {
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(ask_before_listing()), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();

    f.server.push_step(call_tool("read_file", json!({ "path": "." })));
    f.server.push_step(reply("Finished"));
    let denied =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "hook-deny", BeginTurnOpts::default()).await.unwrap();
    let approval = denied.owner.next("chat:approval").await;
    let summary = approval.get("summary").and_then(Value::as_str).unwrap();
    assert!(summary.contains("Listing needs a look."), "{summary}");
    assert!(summary.contains("Read file: ."), "{summary}");
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap();
    assert!(f.daemon.approve(approval_id, DaemonApprovalDecision::Deny, &denied.owner.document_id));
    f.daemon.wait_for_chat_idle("hook-deny").await;
    assert!(!tool_result_seen(&f.server.request_bodies()[1]).contains("visible.txt"));

    f.server.push_step(call_tool("read_file", json!({ "path": "." })));
    f.server.push_step(reply("Finished"));
    let allowed =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "hook-allow", BeginTurnOpts::default()).await.unwrap();
    let approval2 = allowed.owner.next("chat:approval").await;
    let approval_id2 = approval2.get("approvalId").and_then(Value::as_str).unwrap();
    assert!(f.daemon.approve(approval_id2, DaemonApprovalDecision::Allow, &allowed.owner.document_id));
    f.daemon.wait_for_chat_idle("hook-allow").await;
    assert!(tool_result_seen(f.server.request_bodies().last().unwrap()).contains("visible.txt"));
    f.daemon.stop().await;
}

/// ts: a long hook reason can't push the end of the tool request out of the phone's summary
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_hook_reason_cant_push_the_end_of_the_tool_request_out_of_the_phones_summary() {
    let reason = "r".repeat(600);
    let path = format!("{}-tail", "a".repeat(1_650));
    let hooks = json!({
        "PreToolUse": command_hook(
            &answer_cmd(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "ask",
                    "permissionDecisionReason": reason
                }
            })),
            Some("Read"),
        )
    });
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(hooks), ..Default::default() }).await;
    f.server.push_step(call_tool("read_file", json!({ "path": path })));
    f.server.push_step(reply("Finished"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "hook-long", BeginTurnOpts::default()).await.unwrap();
    let approval = turn.owner.next("chat:approval").await;
    let summary = approval.get("summary").and_then(Value::as_str).unwrap();
    let shown: String = summary.chars().take(2_000).collect();
    assert!(shown.contains(&path), "the whole request must be shown");
    assert!(shown.contains("rrr"), "the start of the reason must be shown");
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap();
    assert!(f.daemon.approve_as_host(approval_id, DaemonApprovalDecision::Deny));
    f.daemon.wait_for_chat_idle("hook-long").await;
    f.daemon.stop().await;
}

/// ts: a hook's ask on a turn nobody attends is refused without a prompt
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hooks_ask_on_a_turn_nobody_attends_is_refused_without_a_prompt() {
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(ask_before_listing()), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    f.server.push_step(call_tool("read_file", json!({ "path": "." })));
    f.server.push_step(reply("Finished"));
    let turn = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "hook-unattended",
        BeginTurnOpts { usage_source: "scheduled".to_owned(), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("hook-unattended").await;
    assert_eq!(turn.owner.of("chat:approval").len(), 0);
    let seen = tool_result_seen(&f.server.request_bodies()[1]);
    assert!(!seen.contains("visible.txt"));
    assert!(seen.contains("No one is here to approve it"), "{seen}");
    f.daemon.stop().await;
}

/// ts: a Stop hook keeps the turn going once, and the chat saves one answer
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_hook_keeps_the_turn_going_once_and_the_chat_saves_one_answer() {
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(keep_going_once()), ..Default::default() }).await;
    f.server.push_step(reply("First"));
    f.server.push_step(reply("Second"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "hook-continue", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("hook-continue").await;
    assert_eq!(f.server.request_count(), 2);
    let second_msgs = aiden_json::to_string(&f.server.request_bodies()[1]);
    assert!(second_msgs.contains("Run the tests first."), "{second_msgs}");
    assert_eq!(turn.owner.of("chat:done").len(), 1);
    assert_eq!(assistant_messages(&f.daemon, "hook-continue").len(), 1);
    assert_session_released(&f.daemon, "hook-continue");
    f.daemon.stop().await;
}

/// ts: a stop while a Stop hook runs ends the turn instead of continuing it
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_a_stop_hook_runs_ends_the_turn_instead_of_continuing_it() {
    let marker_dir = tempfile::tempdir().unwrap();
    let marker = marker_dir.path().join("started");
    let block = answer_cmd(json!({ "decision": "block", "reason": "Keep going." }));
    let cmd = format!("touch '{}'; sleep 30; {block}", marker.display());
    let f = DaemonFixture::new(FixtureOptions {
        hooks: Some(json!({ "Stop": command_hook(&cmd, None) })),
        ..Default::default()
    })
    .await;
    f.server.push_step(reply("First"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "hook-stop", BeginTurnOpts::default()).await.unwrap();
    wait_until(|| marker.exists(), "Stop hook marker").await;
    f.daemon.cancel_chat("hook-stop", "user_stop").await;
    tokio::time::timeout(Duration::from_secs(5), f.daemon.wait_for_chat_idle("hook-stop"))
        .await
        .expect("stopped turn must settle well before 30s");
    assert_eq!(f.server.request_count(), 1);
    assert_eq!(turn.owner.of("chat:error")[0].get("cancelled").and_then(Value::as_bool), Some(true));
    assert_session_released(&f.daemon, "hook-stop");
    f.daemon.stop().await;
}

/// ts: a prompt hook's context follows its prompt as a separate message, on that turn and every later one
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_hooks_context_follows_its_prompt_as_a_separate_message_on_that_turn_and_every_later_one() {
    let add_ctx = answer_cmd(json!({
        "hookSpecificOutput": {
            "hookEventName": "UserPromptSubmit",
            "additionalContext": "ticket: OPS-12"
        }
    }));
    let hooks = json!({
        "UserPromptSubmit": command_hook(&format!("grep -q OPS-TRIGGER && {add_ctx} || true"), None)
    });
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(hooks), ..Default::default() }).await;
    f.server.push_step(reply("First"));
    f.server.push_step(reply("Second"));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "hook-context",
        BeginTurnOpts {
            stream_id: Some("hook-context-1".to_owned()),
            text: "Check OPS-TRIGGER".to_owned(),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("hook-context").await;
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "hook-context",
        BeginTurnOpts {
            stream_id: Some("hook-context-2".to_owned()),
            text: "Two".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("hook-context").await;

    let conv = |req: &Value| -> Vec<(String, String)> {
        req.get("messages")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) != Some("system"))
            .map(|m| {
                let role = m.get("role").and_then(Value::as_str).unwrap_or("").to_owned();
                let text = match m.get("content") {
                    Some(Value::String(s)) => s.to_string(),
                    Some(Value::Array(parts)) => {
                        parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("")
                    }
                    _ => String::new(),
                };
                (role, text)
            })
            .collect()
    };
    let bodies = f.server.request_bodies();
    let c0 = conv(&bodies[0]);
    assert_eq!(c0[0], ("user".to_owned(), "Check OPS-TRIGGER".to_owned()));
    assert_eq!(c0[1].0, "user");
    let expected = expected_hook_context_text("grep", "ticket: OPS-12").unwrap();
    assert_eq!(c0[1].1, expected);
    assert_eq!(
        conv(&bodies[1]),
        vec![
            ("user".to_owned(), "Check OPS-TRIGGER".to_owned()),
            ("user".to_owned(), expected),
            ("assistant".to_owned(), "First".to_owned()),
            ("user".to_owned(), "Two".to_owned()),
        ]
    );
    f.daemon.stop().await;
}

/// ts: an Anthropic chat sends its whole conversation on every turn, never a message thread
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anthropic_chat_sends_its_whole_conversation_on_every_turn_never_a_message_thread() {
    let f = DaemonFixture::new(FixtureOptions { anthropic: true, ..Default::default() }).await;
    f.server.push_step(anthropic_reply("First"));
    f.server.push_step(anthropic_reply("Second"));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "threads",
        BeginTurnOpts { stream_id: Some("threads-1".to_owned()), text: "One".to_owned(), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("threads").await;
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "threads",
        BeginTurnOpts {
            stream_id: Some("threads-2".to_owned()),
            text: "Two".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("threads").await;

    let saved: Vec<String> = assistant_messages(&f.daemon, "threads")
        .into_iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(saved, vec!["First", "Second"]);
    let reqs = f.server.requests();
    assert_eq!(reqs.len(), 2);
    for (i, req) in reqs.iter().enumerate() {
        assert!(req.body.get("thread").is_none(), "request {} has thread", i + 1);
        let beta = req.headers.get("anthropic-beta").map(String::as_str).unwrap_or("");
        assert!(!beta.contains("message-threads"), "{beta}");
    }
    let roles: Vec<&str> = reqs[1]
        .body
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|m| m.get("role").and_then(Value::as_str))
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "user"]);
    f.daemon.stop().await;
}

/// ts: an Anthropic chat with always-on memory caches the system prompt before the memory on its own
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anthropic_chat_with_always_on_memory_caches_the_system_prompt_before_the_memory_on_its_own() {
    let f = DaemonFixture::new(FixtureOptions { anthropic: true, ..Default::default() }).await;
    let fact = "Prefers metric units";
    f.server.push_step(anthropic_call_tool("remember_fact", json!({ "fact": fact, "alwaysOn": true })));
    f.server.push_step(anthropic_reply("Saved."));
    f.server.push_step(anthropic_reply("Noted."));

    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "head",
        BeginTurnOpts {
            stream_id: Some("head-1".to_owned()),
            text: "Remember that I prefer metric units.".to_owned(),
            approve_memory: true,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("head").await;
    assert_eq!(f.server.request_bodies()[0].get("system").and_then(Value::as_array).unwrap().len(), 1);

    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "head",
        BeginTurnOpts {
            stream_id: Some("head-2".to_owned()),
            text: "How far is a marathon?".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("head").await;

    let req2 = &f.server.request_bodies()[2];
    let system = req2.get("system").and_then(Value::as_array).unwrap();
    assert_eq!(system.len(), 2, "stable head must be split into its own block");
    let head_text = system[0].get("text").and_then(Value::as_str).unwrap();
    let tail_text = system[1].get("text").and_then(Value::as_str).unwrap();
    assert!(tail_text.contains(fact));
    assert!(!head_text.contains(fact));
    assert!(system[0].get("cache_control").is_some() && system[1].get("cache_control").is_some());
    assert!(head_text.ends_with("\n\n"));
    assert_eq!(count_cache_markers(req2), 4, "tools, head, system, and last user message");
    f.daemon.stop().await;
}

/// ts: aiden serve keeps a chat's cache warm mid-reply only when the profile turns warming on
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aiden_serve_keeps_a_chats_cache_warm_mid_reply_only_when_the_profile_turns_warming_on() {
    async fn run_case(profile: Option<Value>, usage_source: &str, expect_warm: bool) -> (usize, Option<Value>, usize) {
        let clock = WarmingClock::stopped();
        let f = DaemonFixture::new(FixtureOptions {
            model_patch: Some(json!({
                "promptCache": { "short": 300 },
                "cost": { "input": 3, "output": 15, "cacheRead": 0.3, "cacheWrite": 3.75 }
            })),
            warming_clock: Some(clock.clone()),
            ..Default::default()
        })
        .await;
        if let Some(p) = profile {
            atomic_json(&f.dir.join("aiden.json"), &p).unwrap();
        }
        f.server.push_step(large_prompt_reply("First"));
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "warming",
            BeginTurnOpts { usage_source: usage_source.to_owned(), ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("warming").await;

        assert!(get_cache_warming_delay_ms(300_000).is_some());
        f.server.push_step(hang_after("Still"));
        let owner = DaemonTurnOwnerClient::new("owner");
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "warming",
            BeginTurnOpts {
                stream_id: Some("warming-2".to_owned()),
                create: false,
                usage_source: usage_source.to_owned(),
                owner: Some(owner.clone()),
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        let _ = owner.next("chat:delta").await;
        let armed = f.daemon.streaming_warmers_armed("warming");
        // Nobody waits for the time of a refresh when none is armed.
        clock.pass(1);
        if expect_warm {
            f.server.wait_for_requests(3).await;
        } else {
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let bodies = f.server.request_bodies();
        let seen = bodies.len();
        let refresh = bodies.get(2).cloned();
        f.daemon.cancel_chat("warming", "user_stop").await;
        f.daemon.wait_for_chat_idle("warming").await;
        f.daemon.stop().await;
        (seen, refresh, armed)
    }

    // Sub-case: on
    let (seen, refresh, armed) = run_case(Some(json!({ "cacheWarmingEnabled": true })), "chat", true).await;
    assert_eq!(armed, 1);
    assert_eq!(seen, 3);
    let ref_body = refresh.unwrap();
    let max_tok = ref_body.get("max_completion_tokens").or_else(|| ref_body.get("max_tokens")).and_then(Value::as_f64);
    assert_eq!(max_tok, Some(1.0));

    // Sub-cases: no setting, off, not a boolean, scheduled with warming on
    for (name, profile, src) in [
        ("no setting", None, "chat"),
        ("off", Some(json!({ "cacheWarmingEnabled": false })), "chat"),
        ("not a boolean", Some(json!({ "cacheWarmingEnabled": "true" })), "chat"),
        ("scheduled", Some(json!({ "cacheWarmingEnabled": true })), "scheduled"),
    ] {
        let (s, r, a) = run_case(profile, src, false).await;
        assert_eq!((s, r.is_some(), a), (2, false, 0), "case={name}");
    }
}

/// ts: a server session warms only for an attended turn on a profile that opts in
#[test]
fn a_server_session_warms_only_for_an_attended_turn_on_a_profile_that_opts_in() {
    let dir = tempfile::tempdir().unwrap();
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    assert_eq!(
        DaemonSettingsManager::pi_default(dir.path(), dir.path()).get_cache_warming_mode(),
        CacheWarmingMode::Idle
    );
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &env
        )
        .get_cache_warming_mode(),
        CacheWarmingMode::Off
    );
    atomic_json(&dir.path().join("settings.json"), &json!({ "cacheWarming": "idle" })).unwrap();
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &env
        )
        .get_cache_warming_mode(),
        CacheWarmingMode::Off
    );
    atomic_json(&dir.path().join("aiden.json"), &json!({ "cacheWarmingEnabled": true })).unwrap();
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &env
        )
        .get_cache_warming_mode(),
        CacheWarmingMode::Streaming
    );
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: false, long_retention: false },
            &env
        )
        .get_cache_warming_mode(),
        CacheWarmingMode::Off
    );
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: true },
            &env
        )
        .get_cache_warming_mode(),
        CacheWarmingMode::Off
    );
    std::fs::write(dir.path().join("aiden.json"), "{ not json").unwrap();
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &env
        )
        .get_cache_warming_mode(),
        CacheWarmingMode::Off
    );
}

/// ts: aiden serve asks for the hour-long cache only on an attended chat whose profile opts in
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aiden_serve_asks_for_the_hour_long_cache_only_on_an_attended_chat_whose_profile_opts_in() {
    let f = DaemonFixture::new(FixtureOptions {
        anthropic: true,
        model_patch: Some(json!({ "name": "claude-test" })),
        ..Default::default()
    })
    .await;

    async fn ttls_of(f: &DaemonFixture, chat_id: &str, src: &str) -> Vec<String> {
        let before = f.server.request_count();
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            chat_id,
            BeginTurnOpts { usage_source: src.to_owned(), ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle(chat_id).await;
        let bodies = f.server.request_bodies();
        assert_eq!(bodies.len(), before + 1);
        let set: BTreeSet<String> = cache_ttls(&bodies[before]).into_iter().collect();
        set.into_iter().collect::<Vec<_>>()
    }

    assert_eq!(ttls_of(&f, "no-setting", "chat").await, vec!["default"]);
    atomic_json(&f.dir.join("aiden.json"), &json!({ "cacheWarmingEnabled": true, "longPromptCacheRetention": true }))
        .unwrap();
    assert_eq!(ttls_of(&f, "attended", "chat").await, vec!["1h"]);
    assert!(!f.daemon.is_keeping_chat_warm("attended"));
    assert_eq!(ttls_of(&f, "scheduled", "scheduled").await, vec!["default"]);
    f.daemon.stop().await;
}

/// ts: aiden serve keeps a settled attended chat warm within the desktop's idle limits
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aiden_serve_keeps_a_settled_attended_chat_warm_within_the_desktops_idle_limits() {
    assert!(get_cache_warming_delay_ms(300_000).is_some());
    let make_warming = |profile: Value| async move {
        let clock = WarmingClock::stopped();
        let f = DaemonFixture::new(FixtureOptions {
            model_patch: Some(json!({
                "promptCache": { "short": 300 },
                "cost": { "input": 15, "output": 75, "cacheRead": 1.5, "cacheWrite": 18.75 }
            })),
            warming_clock: Some(clock.clone()),
            ..Default::default()
        })
        .await;
        atomic_json(&f.dir.join("aiden.json"), &profile).unwrap();
        (f, clock)
    };
    /// Until the chat's warmer is gone, however many refreshes it still wanted to send.
    async fn warming_ended(f: &DaemonFixture, chat_id: &str) {
        let ended = async {
            while f.daemon.is_keeping_chat_warm(chat_id) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), ended).await.expect("the chat is still kept warm");
    }

    // 1. at most three one-token refreshes driven by the real background timer, then none
    {
        let (f, clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        f.server.push_step(large_prompt_reply("First"));
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "idle", BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle("idle").await;
        assert!(f.daemon.is_keeping_chat_warm("idle"));
        let start = f.server.request_count();
        // Time for a fourth, which must not go out.
        clock.pass(4);
        warming_ended(&f, "idle").await;
        let bodies = f.server.request_bodies();
        let refreshes = &bodies[start..];
        assert_eq!(refreshes.len(), 3);
        for r in refreshes {
            let max_tok = r.get("max_completion_tokens").or_else(|| r.get("max_tokens")).and_then(Value::as_f64);
            assert_eq!(max_tok, Some(1.0));
            assert_eq!(r.get("messages"), bodies[0].get("messages"));
        }
        // `recordUsage(stateDir, "cache-warm", message)` (daemon-chats.ts:972-975): each was paid for.
        let ledger = std::fs::read_to_string(f.dir.join("usage.json")).unwrap();
        let ledger = aiden_json::parse(&ledger).unwrap();
        let buckets = ledger.get("buckets").and_then(Value::as_array).unwrap();
        let warmed: f64 = buckets
            .iter()
            .filter(|bucket| bucket.get("source").and_then(Value::as_str) == Some("cache-warm"))
            .filter_map(|bucket| bucket.get("requests")?.as_f64())
            .sum();
        assert_eq!(warmed, 3.0, "{buckets:?}");
        f.daemon.stop().await;
    }

    // 2. a new message on the chat ends warming with no refresh
    {
        let (f, clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        f.server.push_step(large_prompt_reply("First"));
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "written", BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle("written").await;
        assert!(f.daemon.is_keeping_chat_warm("written"));
        let before = f.server.request_count();
        f.daemon
            .chat_store
            .append_message("written", &json!({ "role": "user", "content": "One more thing" }), AppendMeta::default())
            .unwrap();
        clock.pass(1);
        warming_ended(&f, "written").await;
        assert_eq!(f.server.request_count(), before);
        f.daemon.stop().await;
    }

    // 3. a new turn ends the last reply's warming
    {
        let (f, clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        f.server.push_step(large_prompt_reply("First"));
        f.server.push_step(reply("Second"));
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "again",
            BeginTurnOpts { stream_id: Some("again-1".to_owned()), ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("again").await;
        assert_eq!(f.daemon.idle_warmers_armed("again"), 1);
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "again",
            BeginTurnOpts { stream_id: Some("again-2".to_owned()), create: false, ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("again").await;
        assert_eq!(f.daemon.idle_warmers_armed("again"), 0);
        clock.pass(1);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(f.server.request_count(), 2);
        f.daemon.stop().await;
    }

    // 4. changing the chat's model ends warming with no refresh
    {
        let (f, clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        f.server.push_step(large_prompt_reply("First"));
        let _ =
            begin_turn(&f.daemon, &f.workspace, &f.provider_id, "switched", BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle("switched").await;
        assert_eq!(f.daemon.idle_warmers_armed("switched"), 1);
        let before = f.server.request_count();
        f.daemon.chat_store.set_chat_model_selection("switched", "cli-test", "another-model", None, None).unwrap();
        clock.pass(1);
        warming_ended(&f, "switched").await;
        assert_eq!(f.server.request_count(), before);
        f.daemon.stop().await;
    }

    // 5. deleting the chat ends warming with no refresh
    {
        let (f, clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        f.server.push_step(large_prompt_reply("First"));
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "deleted", BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle("deleted").await;
        assert_eq!(f.daemon.idle_warmers_armed("deleted"), 1);
        let before = f.server.request_count();
        f.daemon.forget_memory_facts_told("deleted");
        assert!(!f.daemon.is_keeping_chat_warm("deleted"));
        clock.pass(1);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(f.server.request_count(), before);
        f.daemon.stop().await;
    }

    // 6 & 7. told fact still approved keeps warming; turning memory off ends warming with no refresh
    for (memory_enabled, expected) in [(true, 3usize), (false, 0usize)] {
        let (f, clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        let fact = "Keeps bees on the roof";
        f.server.push_step(call_tool("remember_fact", json!({ "fact": fact, "alwaysOn": true })));
        f.server.push_step(reply("Saved."));
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "told",
            BeginTurnOpts {
                stream_id: Some("told-1".to_owned()),
                text: "Remember my bees.".to_owned(),
                approve_memory: true,
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("told").await;
        f.server.push_step(large_prompt_reply("You keep bees."));
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "told",
            BeginTurnOpts {
                stream_id: Some("told-2".to_owned()),
                text: "What do I keep?".to_owned(),
                create: false,
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("told").await;
        let told_req = f.server.request_bodies().pop().unwrap();
        assert!(aiden_json::to_string(&told_req).contains("bees on the roof"));
        assert_eq!(f.daemon.idle_warmers_armed("told"), 1);
        atomic_json(
            &f.dir.join("aiden.json"),
            &json!({ "cacheWarmingEnabled": true, "memoryEnabled": memory_enabled }),
        )
        .unwrap();
        let start = f.server.request_count();
        clock.pass(4);
        warming_ended(&f, "told").await;
        let bodies = f.server.request_bodies();
        assert_eq!(bodies[start..].len(), expected);
        f.daemon.stop().await;
    }

    // 8. revoking the device whose turn it was ends warming
    {
        let (f, _clock) = make_warming(json!({ "cacheWarmingEnabled": true })).await;
        f.server.push_step(large_prompt_reply("First"));
        let prefix = remote_device_document_prefix("phone").unwrap();
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "revoked",
            BeginTurnOpts {
                owner: Some(DaemonTurnOwnerClient::new(format!("{prefix}stream"))),
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("revoked").await;
        f.daemon.release_device_attendance("another-phone");
        assert!(f.daemon.is_keeping_chat_warm("revoked"));
        f.daemon.release_device_attendance("phone");
        assert!(!f.daemon.is_keeping_chat_warm("revoked"));
        f.daemon.stop().await;
    }

    // 9 & 10. warming off / scheduled run
    for (profile, src) in
        [(json!({ "cacheWarmingEnabled": false }), "chat"), (json!({ "cacheWarmingEnabled": true }), "scheduled")]
    {
        let (f, _clock) = make_warming(profile).await;
        f.server.push_step(large_prompt_reply("First"));
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            "quiet",
            BeginTurnOpts { usage_source: src.to_owned(), ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("quiet").await;
        assert!(!f.daemon.is_keeping_chat_warm("quiet"));
        f.daemon.stop().await;
    }
}

/// ts: a server session sends Codex requests over a WebSocket unless SSE is asked for or a proxy is set
#[test]
fn a_server_session_sends_codex_requests_over_a_websocket_unless_sse_is_asked_for_or_a_proxy_is_set() {
    let dir = tempfile::tempdir().unwrap();
    let empty_env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    assert_eq!(DaemonSettingsManager::pi_default(dir.path(), dir.path()).get_transport(), CodexTransport::Auto);
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &empty_env
        )
        .get_transport(),
        CodexTransport::Websocket
    );
    atomic_json(&dir.path().join("settings.json"), &json!({ "transport": "websocket-cached" })).unwrap();
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: false, long_retention: false },
            &empty_env
        )
        .get_transport(),
        CodexTransport::Websocket
    );
    atomic_json(&dir.path().join("settings.json"), &json!({ "transport": "sse" })).unwrap();
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &empty_env
        )
        .get_transport(),
        CodexTransport::Sse
    );
    atomic_json(&dir.path().join("settings.json"), &json!({})).unwrap();
    let proxy_env = EnvSnapshot::from_pairs(vec![("HTTPS_PROXY".to_owned(), "http://proxy.invalid:3128".to_owned())]);
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &proxy_env
        )
        .get_transport(),
        CodexTransport::Sse
    );
    let no_proxy_env = EnvSnapshot::from_pairs(vec![
        ("HTTPS_PROXY".to_owned(), "http://proxy.invalid:3128".to_owned()),
        ("NO_PROXY".to_owned(), "chatgpt.com".to_owned()),
    ]);
    assert_eq!(
        daemon_settings_manager(
            dir.path(),
            dir.path(),
            DaemonSessionWarming { attended: true, long_retention: false },
            &no_proxy_env
        )
        .get_transport(),
        CodexTransport::Websocket
    );
    atomic_json(
        &dir.path().join("settings.json"),
        &json!({ "transport": "websocket-cached", "cacheWarming": "streaming" }),
    )
    .unwrap();
    let worker = subagent_worker_settings_manager(dir.path(), dir.path(), &empty_env);
    assert_eq!(worker.get_transport(), CodexTransport::Sse);
    assert_eq!(worker.get_cache_warming_mode(), CacheWarmingMode::Off);
}

fn extract_memory_id(text: &str) -> String {
    let start = text.find("[memory:").expect("memory id marker") + "[memory:".len();
    let end = text[start..].find(']').expect("closing bracket");
    text[start..start + end].to_owned()
}

/// ts: a fact the chat was told and then forgot does not survive a serve compaction
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fact_the_chat_was_told_and_then_forgot_does_not_survive_a_serve_compaction() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
    let fact = "Plays the theremin on Tuesdays";

    f.server.push_step(call_tool("remember_fact", json!({ "fact": fact, "alwaysOn": true })));
    f.server.push_step(reply("Saved."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "forgets",
        BeginTurnOpts {
            stream_id: Some("s-0".to_owned()),
            text: "Remember my hobby.".to_owned(),
            approve_memory: true,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("forgets").await;
    let fact_id = extract_memory_id(&tool_result_seen(&f.server.request_bodies()[1]));

    f.server.push_step(reply("You play the theremin on Tuesdays."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "forgets",
        BeginTurnOpts {
            stream_id: Some("s-1".to_owned()),
            text: "What do I do on Tuesdays?".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("forgets").await;
    assert!(aiden_json::to_string(&f.server.request_bodies()[2]).contains("theremin"));

    f.server.push_step(call_tool("forget_fact", json!({ "factId": fact_id })));
    f.server.push_step(reply_at_context("Forgotten.", 30_000));
    f.server.push_step(reply("## Goal\nThe user plays the theremin on Tuesdays.\nThe user asked to forget a hobby."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "forgets",
        BeginTurnOpts {
            stream_id: Some("s-2".to_owned()),
            text: "Forget my hobby.".to_owned(),
            approve_memory: true,
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("forgets").await;

    let summaries = f.daemon.compaction_summaries("forgets");
    assert_eq!(summaries.len(), 1);
    assert!(!summaries[0].to_ascii_lowercase().contains("theremin"));
    assert!(summaries[0].contains("asked to forget a hobby"));
    f.daemon.stop().await;
}

/// ts: a fact the chat learned only from the always-on prompt, then removed elsewhere, does not survive its compaction
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fact_the_chat_learned_only_from_the_always_on_prompt_then_removed_elsewhere_does_not_survive_its_compaction()
{
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
    let fact = "Keeps bees on the roof";

    f.server.push_step(call_tool("remember_fact", json!({ "fact": fact, "alwaysOn": true })));
    f.server.push_step(reply("Saved."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "saver",
        BeginTurnOpts {
            stream_id: Some("s-0".to_owned()),
            text: "Remember my bees.".to_owned(),
            approve_memory: true,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("saver").await;
    let fact_id = extract_memory_id(&tool_result_seen(&f.server.request_bodies()[1]));

    f.server.push_step(reply("Hello."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "told",
        BeginTurnOpts { stream_id: Some("s-1".to_owned()), text: "Hello.".to_owned(), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("told").await;
    assert!(aiden_json::to_string(&f.server.request_bodies()[2]).contains("bees on the roof"));

    f.server.push_step(call_tool("forget_fact", json!({ "factId": fact_id })));
    f.server.push_step(reply("Forgotten."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "saver",
        BeginTurnOpts {
            stream_id: Some("s-2".to_owned()),
            text: "Forget my bees.".to_owned(),
            approve_memory: true,
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("saver").await;

    let before = f.server.request_count();
    f.server.push_step(reply_at_context("Nothing much.", 30_000));
    f.server.push_step(reply("## Goal\nThe user keeps bees on the roof.\nThe user said hello."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "told",
        BeginTurnOpts {
            stream_id: Some("s-3".to_owned()),
            text: "What is new?".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("told").await;

    let bodies = f.server.request_bodies();
    let sent = &bodies[before..];
    assert!(sent.len() >= 2);
    assert!(!aiden_json::to_string(&Value::Array(sent.to_vec())).to_ascii_lowercase().contains("bees"));
    let summaries = f.daemon.compaction_summaries("told");
    assert_eq!(summaries.len(), 1);
    assert!(!summaries[0].to_ascii_lowercase().contains("bees"));
    assert!(summaries[0].contains("said hello"));
    f.daemon.stop().await;
}

/// ts: a serve compaction whose summary still states a fact across lines is not stored
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_serve_compaction_whose_summary_still_states_a_fact_across_lines_is_not_stored() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Owns a red canoe", "alwaysOn": true })));
    f.server.push_step(reply("Saved."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "split",
        BeginTurnOpts { text: "Remember my boat.".to_owned(), approve_memory: true, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("split").await;

    let before = f.server.request_count();
    f.server.push_step(reply_at_context("You own a red canoe.", 30_000));
    f.server.push_step(reply("## Goal\nThe user owns a red\ncanoe and paddles."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "split",
        BeginTurnOpts {
            stream_id: Some("stream-split-2".to_owned()),
            text: "What boat do I own?".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("split").await;

    assert!(f.server.request_count() >= before + 2);
    assert!(f.daemon.compaction_summaries("split").is_empty());
    let last_asst = assistant_messages(&f.daemon, "split").pop().unwrap();
    assert_eq!(last_asst.get("content").and_then(Value::as_str), Some("You own a red canoe."));
    f.daemon.stop().await;
}

/// ts: a serve compaction after a turn continues the turn's request, at the default cache lifetime
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_serve_compaction_after_a_turn_continues_the_turns_request_at_the_default_cache_lifetime() {
    let f = DaemonFixture::new(FixtureOptions {
        anthropic: true,
        model_patch: Some(json!({ "name": "claude-test" })),
        ..Default::default()
    })
    .await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
    atomic_json(&f.dir.join("aiden.json"), &json!({ "longPromptCacheRetention": true })).unwrap();

    f.server.push_step(anthropic_reply("Hello."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "cached",
        BeginTurnOpts { text: "Hello.".to_owned(), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("cached").await;

    let before = f.server.request_count();
    f.server.push_step(anthropic_reply_at_context("Plenty.", 20_000));
    f.server.push_step(anthropic_reply("## Goal\nThe user said hello twice."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "cached",
        BeginTurnOpts {
            stream_id: Some("stream-cached-2".to_owned()),
            text: "And again.".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("cached").await;

    let bodies = f.server.request_bodies();
    assert_eq!(bodies.len(), before + 2);
    let turn_req = &bodies[before];
    let summary_req = &bodies[before + 1];
    assert_eq!(
        without_cache_markers(summary_req.get("system").unwrap()),
        without_cache_markers(turn_req.get("system").unwrap())
    );
    assert_eq!(
        without_cache_markers(summary_req.get("tools").unwrap()),
        without_cache_markers(turn_req.get("tools").unwrap())
    );
    let turn_msgs = turn_req.get("messages").and_then(Value::as_array).unwrap();
    let summary_msgs = summary_req.get("messages").and_then(Value::as_array).unwrap();
    assert_eq!(
        without_cache_markers(&Value::Array(summary_msgs[..turn_msgs.len()].to_vec())),
        without_cache_markers(&Value::Array(turn_msgs.clone()))
    );
    let added = &summary_msgs[turn_msgs.len()..];
    let added_roles: Vec<&str> = added.iter().filter_map(|m| m.get("role").and_then(Value::as_str)).collect();
    assert_eq!(added_roles, vec!["assistant", "user"]);
    assert!(aiden_json::to_string(&added[0]).contains("Plenty."));
    let turn_ttls: BTreeSet<String> = cache_ttls(turn_req).into_iter().collect();
    let summary_ttls: BTreeSet<String> = cache_ttls(summary_req).into_iter().collect();
    assert_eq!(turn_ttls.into_iter().collect::<Vec<_>>(), vec!["1h"]);
    assert_eq!(summary_ttls.into_iter().collect::<Vec<_>>(), vec!["default"]);
    let summaries = f.daemon.compaction_summaries("cached");
    assert!(summaries[0].contains("said hello twice"));
    f.daemon.stop().await;
}

/// ts: a serve compaction after a removed fact sends the isolated request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_serve_compaction_after_a_removed_fact_sends_the_isolated_request() {
    let f = DaemonFixture::new(FixtureOptions {
        anthropic: true,
        model_patch: Some(json!({ "name": "claude-test" })),
        ..Default::default()
    })
    .await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();

    f.server
        .push_step(anthropic_call_tool("remember_fact", json!({ "fact": "Keeps bees on the roof", "alwaysOn": true })));
    f.server.push_step(anthropic_reply("Saved."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "saver",
        BeginTurnOpts {
            stream_id: Some("s-0".to_owned()),
            text: "Remember my bees.".to_owned(),
            approve_memory: true,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("saver").await;
    let fact_id = extract_memory_id(&aiden_json::to_string(&f.server.request_bodies()[1]));

    f.server.push_step(anthropic_reply("Hello."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "removed",
        BeginTurnOpts { stream_id: Some("s-1".to_owned()), text: "Hello.".to_owned(), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("removed").await;
    assert!(aiden_json::to_string(&f.server.request_bodies()[2]).contains("bees on the roof"));

    f.server.push_step(anthropic_call_tool("forget_fact", json!({ "factId": fact_id })));
    f.server.push_step(anthropic_reply("Forgotten."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "saver",
        BeginTurnOpts {
            stream_id: Some("s-2".to_owned()),
            text: "Forget my bees.".to_owned(),
            approve_memory: true,
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("saver").await;

    let before = f.server.request_count();
    f.server.push_step(anthropic_reply_at_context("Nothing much.", 20_000));
    f.server.push_step(anthropic_reply("## Goal\nThe user said hello."));
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "removed",
        BeginTurnOpts {
            stream_id: Some("s-3".to_owned()),
            text: "What is new?".to_owned(),
            create: false,
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("removed").await;

    let bodies = f.server.request_bodies();
    let turn_req = &bodies[before];
    let summaries = &bodies[before + 1..];
    assert!(!summaries.is_empty());
    for s in summaries {
        assert_ne!(
            without_cache_markers(s.get("system").unwrap()),
            without_cache_markers(turn_req.get("system").unwrap())
        );
        assert_eq!(s.get("messages").and_then(Value::as_array).unwrap().len(), 1);
        assert!(!aiden_json::to_string(s).to_ascii_lowercase().contains("bees"));
    }
    assert!(f.daemon.compaction_summaries("removed")[0].contains("said hello"));
    f.daemon.stop().await;
}

/// ts: CLI model runtime gives built-in providers a refreshable remote catalog without touching the network
#[tokio::test(flavor = "multi_thread")]
async fn cli_model_runtime_gives_built_in_providers_a_refreshable_remote_catalog_without_touching_the_network() {
    use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
    use aiden_server::daemon_turns::refresh_model_lists;
    use aiden_testkit::net::{FakeHttp, Response};

    /// pi.dev on this computer.
    struct PiDev(FakeHttp);
    impl HttpFetch for PiDev {
        fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
            let path = request.url.strip_prefix("https://pi.dev").expect("the fixed address");
            let request = FetchRequest { url: format!("{}{path}", self.0.url()), ..request.clone() };
            aiden_providers::http::UreqFetch.fetch(&request)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    // A real local server is `openai` and pi.dev, so that any fetch during `CliModelRuntime::open` would be seen.
    let mut refreshed = aiden_pi_ai::catalog::pinned_models("openai").remove(0);
    refreshed.id = "gpt-refreshed".to_owned();
    let body = aiden_json::to_string(&Value::Array(vec![aiden_json::to_value(&refreshed).unwrap()]));
    let server = Arc::new(PiDev(FakeHttp::start(move |_| {
        Response::json(&body).with_header("last-modified", super::provider_requests::newer(60))
    })));
    atomic_json(
        &dir.path().join("models.json"),
        &json!({
            "providers": {
                "openai": {
                    "api": "openai-completions",
                    "baseUrl": format!("{}/v1", server.0.url()),
                    "apiKey": "test-only",
                    "models": []
                }
            }
        }),
    )
    .unwrap();

    let env = aiden_core::EnvSnapshot::empty();
    let runtime = CliModelRuntime::open_with_env(dir.path(), env.clone()).unwrap();
    for id in ["anthropic", "openai", "google", "opencode-go"] {
        let provider = runtime.get_provider(id).expect("built-in provider registered");
        assert!(provider.can_refresh_models, "{id} must support explicit catalog refresh");
    }
    assert!(server.0.requests().is_empty(), "creating the runtime must never touch the network");
    assert!(runtime.get_model("openai", "gpt-refreshed").is_none());

    // Explicit catalog refresh DOES fetch the provider's list, once, and the next runtime has its models.
    refresh_model_lists(dir.path(), &env, server.clone()).await.unwrap();
    assert_eq!(server.0.requests().len(), 1, "explicit refresh must fetch once");
    let runtime = CliModelRuntime::open_with_env(dir.path(), env).unwrap();
    let (model, _) = runtime.get_model("openai", "gpt-refreshed").expect("the refreshed model");
    assert_eq!(model.base_url, format!("{}/v1", server.0.url()));
    assert_eq!(server.0.requests().len(), 1);
}

/// ts: CLI bridge runtimes send XHIGH thinkingLevel for Gemini 4 models through resolveRuntimeFromContext
#[test]
fn cli_bridge_runtimes_send_xhigh_thinking_level_for_gemini_4_models_through_resolve_runtime_from_context() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured_path = Arc::new(Mutex::new(String::new()));
    let captured_body = Arc::new(Mutex::new(String::new()));
    let p_bg = Arc::clone(&captured_path);
    let b_bg = Arc::clone(&captured_body);

    let server_thread = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // Read headers + body
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let header_str = String::from_utf8_lossy(&buf[..pos]);
                let cl: usize = header_str
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                let body_start = pos + 4;
                if buf.len() >= body_start + cl {
                    let req_line = header_str.lines().next().unwrap_or("");
                    *p_bg.lock().unwrap() = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
                    *b_bg.lock().unwrap() = String::from_utf8_lossy(&buf[body_start..body_start + cl]).into_owned();
                    break;
                }
            }
        }
        let sse = format!(
            "data: {}\n\n",
            aiden_json::to_string(&json!({
                "candidates": [{
                    "content": { "role": "model", "parts": [{ "text": "Deep thought", "thought": true }, { "text": "Done" }] },
                    "finishReason": "STOP"
                }]
            }))
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
            sse.len()
        );
        stream.write_all(resp.as_bytes()).ok();
        stream.flush().ok();
    });

    atomic_json(
        &dir.path().join("models.json"),
        &json!({
            "providers": {
                "google": {
                    "baseUrl": format!("http://127.0.0.1:{port}/v1beta"),
                    "apiKey": "cli-test-key",
                    "models": [{
                        "id": "gemini-4-hydrogen",
                        "name": "Gemini 4 Hydrogen",
                        "api": "google-generative-ai",
                        "reasoning": true,
                        "thinkingLevelMap": { "off": null, "minimal": null, "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh", "max": null },
                        "input": ["text"],
                        "contextWindow": 1_048_576,
                        "maxTokens": 65_536,
                        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 }
                    }]
                }
            }
        }),
    )
    .unwrap();

    let runtime = CliModelRuntime::open(dir.path()).unwrap();
    let resolved = runtime.resolve_runtime_from_context("google", "gemini-4-hydrogen").unwrap();
    let context = Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text("Solve".to_owned()),
            timestamp: 1.0,
        })],
        tools: None,
    };
    let opts = SimpleStreamOptions {
        api_key: resolved.api_key.clone(),
        reasoning: Some("xhigh".to_owned()),
        ..SimpleStreamOptions::default()
    };
    let msg = resolved.stream_simple(&context, &opts, AbortHandle::new(), None, None).unwrap();
    server_thread.join().unwrap();

    assert_eq!(msg.stop_reason, StopReason::Stop);
    let path = captured_path.lock().unwrap().clone();
    assert!(path.contains("/v1beta/models/gemini-4-hydrogen:streamGenerateContent"), "{path}");
    let parsed: Value = aiden_json::parse(&captured_body.lock().unwrap()).unwrap();
    assert_eq!(
        parsed.get("generationConfig").and_then(|g| g.get("thinkingConfig")),
        Some(&json!({ "includeThoughts": true, "thinkingLevel": "XHIGH" }))
    );
}
