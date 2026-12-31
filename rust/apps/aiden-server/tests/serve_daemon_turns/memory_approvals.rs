//! `aiden serve` memory writes: a person approves each exact change whatever the workspace's
//! access is, and a turn nobody can approve on only recalls
//! (`packages/cli/tests/daemon-turns.test.mjs`).
//!
//! port-of: packages/cli/tests/daemon-turns.test.mjs

use std::sync::Arc;
use std::time::Duration;

use aiden_chats::store::AppendMeta;
use aiden_core::SystemClock;
use aiden_json::{Value, json};
use aiden_memory::{
    MemoryFact, MemoryFactInput, MemoryProvenance, MemoryScope, MemoryStore, legacy_cli_workspace_scope_id,
    shared_workspace_scope_id,
};
use aiden_server::daemon_turns::{
    DaemonApprovalDecision, DaemonTurnOwnerClient, DaemonTurnStartParams, atomic_json, create_daemon_chat,
};

use super::support::{BeginTurnOpts, DaemonFixture, FixtureOptions, begin_turn, call_tool, reply, tool_result_seen};

const CHAT: &str = "mem-approval";

fn shared_store(f: &DaemonFixture) -> MemoryStore {
    MemoryStore::new(f.dir.join("shared-memory"), Arc::new(SystemClock::new()))
}

fn scope(f: &DaemonFixture) -> MemoryScope {
    MemoryScope::workspace(shared_workspace_scope_id(&f.dir))
}

fn facts(f: &DaemonFixture) -> Vec<MemoryFact> {
    shared_store(f).list(&scope(f)).unwrap()
}

/// Saves a fact outside any chat, optionally one that ran out long ago.
fn save_fact(f: &DaemonFixture, text: &str, expires_at: Option<i64>) -> MemoryFact {
    let clock: Arc<dyn aiden_core::Clock> = match expires_at {
        Some(at) => Arc::new(aiden_core::FakeClock::new(at - 1_000)),
        None => Arc::new(SystemClock::new()),
    };
    MemoryStore::new(f.dir.join("shared-memory"), clock)
        .put(MemoryFactInput {
            id: None,
            scope: scope(f),
            text: text.to_owned(),
            provenance: MemoryProvenance::UserEdit { source_id: "settings".to_owned() },
            confidence: None,
            expires_at,
            supersedes_id: None,
            always_on: false,
        })
        .unwrap()
}

/// Starts `turn-<name>` in the memory chat and returns its owner.
async fn turn(f: &DaemonFixture, name: &str, text: &str, opts: BeginTurnOpts) -> DaemonTurnOwnerClient {
    let started = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        CHAT,
        BeginTurnOpts {
            stream_id: Some(format!("stream-{name}")),
            turn_id: Some(format!("turn-{name}")),
            text: text.to_owned(),
            owner: Some(DaemonTurnOwnerClient::new("remote-owner")),
            ..opts
        },
    )
    .await
    .unwrap();
    assert!(started.started);
    started.owner
}

fn again() -> BeginTurnOpts {
    BeginTurnOpts { create: false, ..BeginTurnOpts::default() }
}

/// The turn's next card: its approval id, tool and summary.
async fn card(owner: &DaemonTurnOwnerClient) -> (String, String, String) {
    let payload = tokio::time::timeout(Duration::from_secs(10), owner.next("chat:approval")).await.expect("a card");
    let field = |key: &str| payload.get(key).and_then(Value::as_str).unwrap().to_owned();
    (field("approvalId"), field("toolName"), field("summary"))
}

/// The memory tools the chat is offered: declared, or named by `load_tools`
/// (daemon-turns.test.mjs:3988-3997).
fn offered_tools(request: &Value) -> Vec<&'static str> {
    let tools = request.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
    let offers = |name: &str| {
        tools.iter().filter_map(|tool| tool.get("function")).any(|tool| {
            let text = |key: &str| tool.get(key).and_then(Value::as_str).unwrap_or_default();
            text("name") == name
                || (text("name") == "load_tools" && text("description").contains(&format!("\n- {name}:")))
        })
    };
    ["recall_memory", "remember_fact", "forget_fact"].into_iter().filter(|name| offers(name)).collect()
}

fn last_result(f: &DaemonFixture) -> String {
    tool_result_seen(f.server.request_bodies().last().unwrap())
}

/// ts: remember_fact and forget_fact require explicit approval in full workspaces and record model_proposal provenance
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remember_fact_and_forget_fact_require_explicit_approval_in_full_workspaces_and_record_provenance() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;

    // An earlier turn gives the chat a user message that must not become the anchor.
    f.server.push_step(reply("Hello."));
    turn(&f, "0", "Hello before memory.", BeginTurnOpts::default()).await;
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert_eq!(offered_tools(&f.server.request_bodies()[0]), ["recall_memory", "remember_fact", "forget_fact"]);

    let text = "Canary preference marker alpha-7391";
    f.server.push_step(call_tool("remember_fact", json!({ "fact": text, "alwaysOn": true })));
    f.server.push_step(reply("Saved."));
    let owner = turn(&f, "1", "Remember my canary preference.", again()).await;
    let (approval, tool, summary) = card(&owner).await;
    assert_eq!(tool, "remember_fact");
    assert!(summary.contains(&format!("Remember exactly: “{text}”")), "{summary}");
    assert!(summary.contains("Source: model_proposal:mem-approval/turn:turn-1/"), "{summary}");
    assert!(facts(&f).is_empty(), "nothing is saved before the person approves");
    assert!(f.daemon.approve_as_host(&approval, DaemonApprovalDecision::Allow));
    f.daemon.wait_for_chat_idle(CHAT).await;

    let chat = f.daemon.chat_store.get(CHAT).unwrap().unwrap();
    let anchor = chat
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|m| m.get("content").and_then(Value::as_str) == Some("Remember my canary preference."))
        .and_then(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
        .unwrap();
    let saved = facts(&f);
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].text.as_str(), saved[0].always_on), (text, true));
    assert_eq!(
        saved[0].provenance,
        MemoryProvenance::ModelProposal {
            chat_id: CHAT.to_owned(),
            turn_id: "turn-1".to_owned(),
            anchor_message_id: anchor,
        }
    );

    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Denied marker 9002" })));
    f.server.push_step(reply("Okay."));
    let owner = turn(&f, "deny", "Remember my denied preference.", again()).await;
    let (approval, ..) = card(&owner).await;
    assert!(f.daemon.approve(&approval, DaemonApprovalDecision::Deny, "remote-owner"));
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert_eq!(facts(&f), saved, "a denied proposal writes nothing");
    assert!(last_result(&f).contains("Memory proposal was not approved."));

    for (name, decision, left) in
        [("keep", DaemonApprovalDecision::Deny, saved.clone()), ("drop", DaemonApprovalDecision::Allow, Vec::new())]
    {
        f.server.push_step(call_tool("forget_fact", json!({ "factId": saved[0].id })));
        f.server.push_step(reply("Done."));
        let owner = turn(&f, name, "Forget my canary preference.", again()).await;
        let (approval, tool, summary) = card(&owner).await;
        assert_eq!(tool, "forget_fact");
        assert!(summary.contains(&format!("Forget exactly: “{text}”")), "{summary}");
        assert!(summary.contains(&format!("[memory:{}]", saved[0].id)), "{summary}");
        assert_eq!(facts(&f), saved, "the fact stays while the card waits");
        assert!(f.daemon.approve(&approval, decision, "remote-owner"));
        f.daemon.wait_for_chat_idle(CHAT).await;
        assert_eq!(facts(&f), left);
    }

    // A fact that ran out is refused without a card.
    let expired = save_fact(&f, "Expired marker 1042", Some(2_000));
    f.server.push_step(call_tool("forget_fact", json!({ "factId": expired.id })));
    f.server.push_step(reply("Expired."));
    let owner = turn(&f, "expired", "Forget the expired preference.", again()).await;
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert!(owner.of("chat:approval").is_empty());
    assert!(last_result(&f).contains("no longer available in this scope"));
    assert_eq!(facts(&f), [expired]);
    f.daemon.stop().await;
}

/// ts: a PreToolUse hook ask reason is appended to the memory approval summary
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_tool_use_hook_ask_reason_is_appended_to_the_memory_approval_summary() {
    let output = json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "ask",
        "permissionDecisionReason": "Confirm durable memory write."
    } });
    let command = format!("printf '%s' '{}'", aiden_json::to_string(&output));
    let hooks = json!({ "PreToolUse": [
        { "matcher": "remember_fact", "hooks": [{ "type": "command", "command": command }] }
    ] });
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(hooks), ..Default::default() }).await;
    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Prefers concise replies" })));
    f.server.push_step(reply("Saved."));
    let owner = turn(&f, "hook", "Remember I prefer concise replies.", BeginTurnOpts::default()).await;
    let (approval, _, summary) = card(&owner).await;
    assert!(summary.starts_with("Remember exactly: “Prefers concise replies”"), "{summary}");
    assert!(summary.ends_with("Confirm durable memory write."), "{summary}");
    assert!(f.daemon.approve(&approval, DaemonApprovalDecision::Allow, "remote-owner"));
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert_eq!(owner.of("chat:approval").len(), 1, "the hook and the memory gate share one card");
    assert_eq!(facts(&f).len(), 1);
    f.daemon.stop().await;
}

/// ts: a turn with no approval channel is recall-only and never waits on a memory approval
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_with_no_approval_channel_is_recall_only_and_never_waits_on_a_memory_approval() {
    let unattended = |source: &str| BeginTurnOpts { usage_source: source.to_owned(), ..BeginTurnOpts::default() };
    for opts in [BeginTurnOpts { approvals_unavailable: true, ..BeginTurnOpts::default() }, unattended("scheduled")] {
        let f = DaemonFixture::new(FixtureOptions::default()).await;
        let known = save_fact(&f, "Canary marker alpha-7391", None);
        f.server.push_step(call_tool("recall_memory", json!({ "query": "canary" })));
        f.server.push_step(call_tool("remember_fact", json!({ "fact": "Never written", "alwaysOn": true })));
        f.server.push_step(call_tool("forget_fact", json!({ "factId": known.id })));
        f.server.push_step(reply("Memory is read-only here."));
        let owner = turn(&f, "no-approver", "Remember this without an approver.", opts).await;
        f.daemon.wait_for_chat_idle(CHAT).await;
        assert!(owner.of("chat:approval").is_empty(), "no card is raised");
        let bodies = f.server.request_bodies();
        assert_eq!(offered_tools(&bodies[0]), ["recall_memory"]);
        assert!(tool_result_seen(&bodies[1]).contains("Canary marker alpha-7391"));
        let refusals = tool_result_seen(&bodies[3]);
        assert_eq!(refusals.matches("Memory writes require a current attended source turn.").count(), 2, "{refusals}");
        assert_eq!(facts(&f), [known]);
        f.daemon.stop().await;
    }
}

/// ts: a chat without a user anchor message stays recall-only (omits remember_fact and forget_fact)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_without_a_user_anchor_message_stays_recall_only() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    create_daemon_chat(&f.daemon, "no-anchor", "Empty", &f.workspace.id, None).unwrap();
    let owner = DaemonTurnOwnerClient::new("no-anchor-owner");
    let lease = f.daemon.begin_chat_turn("no-anchor", "stream-no-anchor", &owner.document_id).unwrap();
    lease.settle_async_work();
    f.server.push_step(reply("Hello."));
    let params = DaemonTurnStartParams {
        chat_id: "no-anchor".to_owned(),
        workspace_id: f.workspace.id.clone(),
        provider_id: f.provider_id.clone(),
        model: "test".to_owned(),
        text: "Hello without stored anchor".to_owned(),
        usage_source: "chat".to_owned(),
        ..DaemonTurnStartParams::default()
    };
    assert!(f.daemon.start("stream-no-anchor", params, owner).await.unwrap());
    f.daemon.wait_for_chat_idle("no-anchor").await;
    assert_eq!(offered_tools(&f.server.request_bodies()[0]), ["recall_memory"]);
    f.daemon.stop().await;
}

/// rust-only: main covers a card outliving the inactivity window in the watchdog alone; this runs the whole turn
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_memory_card_expires_and_the_turn_goes_on() {
    let f = DaemonFixture::new(FixtureOptions {
        watchdog_inactivity: Some(Duration::from_millis(800)),
        approval_expiry: Some(Duration::from_millis(2_000)),
        ..Default::default()
    })
    .await;
    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Nobody answered" })));
    f.server.push_step(reply("Not saved."));
    let owner = turn(&f, "expiry", "Remember this while I am away.", BeginTurnOpts::default()).await;
    let (approval, ..) = card(&owner).await;
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert!(!f.daemon.approve(&approval, DaemonApprovalDecision::Allow, "remote-owner"), "a late answer is refused");
    assert!(last_result(&f).contains("Memory approval was cancelled."));
    let done = owner.of("chat:done");
    assert_eq!(done.len(), 1, "the card expired, not the turn");
    assert_eq!(done[0].get("content").and_then(Value::as_str), Some("Not saved."));
    assert!(facts(&f).is_empty());
    f.daemon.stop().await;
}

/// rust-only: a fact that changes while its removal card waits is not the one the person approved
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_approved_after_the_fact_went_away_changes_nothing_else() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let known = save_fact(&f, "Canary marker alpha-7391", None);
    f.server.push_step(call_tool("forget_fact", json!({ "factId": known.id })));
    f.server.push_step(reply("Gone already."));
    let owner = turn(&f, "raced", "Forget my canary preference.", BeginTurnOpts::default()).await;
    let (approval, ..) = card(&owner).await;
    assert!(shared_store(&f).remove(&scope(&f), &known.id).unwrap());
    assert!(f.daemon.approve(&approval, DaemonApprovalDecision::Allow, "remote-owner"));
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert!(last_result(&f).contains("no longer available in this scope"));
    f.daemon.stop().await;
}

/// rust-only: main checks memory being off in the extension; here the turn itself offers nothing and opens no store
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_memory_off_offers_no_memory_tools_and_opens_no_store() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    atomic_json(&f.dir.join("aiden.json"), &json!({ "memoryEnabled": false })).unwrap();
    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Never written" })));
    f.server.push_step(reply("Memory is off."));
    let owner = turn(&f, "off", "Remember this.", BeginTurnOpts::default()).await;
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert!(offered_tools(&f.server.request_bodies()[0]).is_empty());
    assert!(owner.of("chat:approval").is_empty());
    assert!(!f.dir.join("shared-memory").exists());
    f.daemon.stop().await;
}

/// rust-only: main's import is covered in the memory store; this checks `aiden serve` wires it to the shared database
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn facts_the_older_cli_saved_for_the_folder_are_recalled_from_the_shared_store() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let legacy = MemoryStore::new(f.dir.join("memory"), Arc::new(SystemClock::new()));
    legacy
        .put(MemoryFactInput {
            id: None,
            scope: MemoryScope::workspace(legacy_cli_workspace_scope_id(&f.dir)),
            text: "Older canary marker beta-1042".to_owned(),
            provenance: MemoryProvenance::UserEdit { source_id: "cli".to_owned() },
            confidence: None,
            expires_at: None,
            supersedes_id: None,
            always_on: true,
        })
        .unwrap();
    drop(legacy);
    f.server.push_step(reply("I remember."));
    turn(&f, "legacy", "What do you know?", BeginTurnOpts::default()).await;
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert!(aiden_json::to_string(&f.server.request_bodies()[0]).contains("Older canary marker beta-1042"));
    assert_eq!(facts(&f).len(), 1);
    f.daemon.stop().await;
}

/// rust-only: a Remote Skill turn sends the expanded prompt while the chat keeps what the person typed
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_turn_keeps_one_stored_message_and_anchors_memory_to_it() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    create_daemon_chat(&f.daemon, CHAT, "Skill", &f.workspace.id, None).unwrap();
    let owner = DaemonTurnOwnerClient::new("remote-owner");
    let lease = f.daemon.begin_chat_turn(CHAT, "stream-skill", &owner.document_id).unwrap();
    let typed = json!({ "id": "message-skill", "role": "user", "content": "/tidy my notes" });
    f.daemon.chat_store.append_message(CHAT, &typed, AppendMeta::default()).unwrap();
    lease.settle_async_work();
    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Keeps tidy notes" })));
    f.server.push_step(reply("Tidied."));
    let params = DaemonTurnStartParams {
        chat_id: CHAT.to_owned(),
        workspace_id: f.workspace.id.clone(),
        provider_id: f.provider_id.clone(),
        model: "test".to_owned(),
        text: "Expanded skill instructions: tidy my notes".to_owned(),
        usage_source: "chat".to_owned(),
        message_id: Some("message-skill".to_owned()),
        ..DaemonTurnStartParams::default()
    };
    assert!(f.daemon.start("stream-skill", params, owner.clone()).await.unwrap());
    let (approval, ..) = card(&owner).await;
    assert!(f.daemon.approve(&approval, DaemonApprovalDecision::Allow, "remote-owner"));
    f.daemon.wait_for_chat_idle(CHAT).await;

    let chat = f.daemon.chat_store.get(CHAT).unwrap().unwrap();
    let messages = chat.get("messages").and_then(Value::as_array).unwrap();
    let typed_by_the_person: Vec<_> = messages
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| m.get("content").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(typed_by_the_person, ["/tidy my notes"]);
    let request = aiden_json::to_string(&f.server.request_bodies()[0]);
    assert!(request.contains("Expanded skill instructions"), "the model gets the expanded prompt");
    assert!(matches!(
        &facts(&f)[0].provenance,
        MemoryProvenance::ModelProposal { anchor_message_id, .. } if anchor_message_id == "message-skill"
    ));
    f.daemon.stop().await;
}

/// rust-only: serve saves a fact into a full scope by archiving the one used least recently
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_scope_archives_a_fact_when_a_chat_saves_another() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    save_fact(&f, "Typed by the person.", None);
    let mut db = rusqlite::Connection::open(shared_store(&f).file()).unwrap();
    let tx = db.transaction().unwrap();
    for index in 1..aiden_memory::MAX_SCOPE_FACTS as i64 {
        tx.execute(
            "INSERT INTO memory_facts (id, scope_kind, scope_id, normalized_text, provenance_kind, source_chat_id,
               source_message_id, created_at, updated_at, confidence, review_state, state, always_on)
             VALUES (?1, 'workspace', ?2, ?1, 'chat_message', 'c', ?1, ?3, ?3, 1, 'approved', 'active', 0)",
            rusqlite::params![format!("fact-{index}"), scope(&f).id, index],
        )
        .unwrap();
    }
    tx.commit().unwrap();

    f.server.push_step(call_tool("remember_fact", json!({ "fact": "Fact number 2,001" })));
    f.server.push_step(reply("Saved."));
    let owner = turn(&f, "full", "Remember one more.", BeginTurnOpts::default()).await;
    let (approval, ..) = card(&owner).await;
    assert!(f.daemon.approve(&approval, DaemonApprovalDecision::Allow, "remote-owner"));
    f.daemon.wait_for_chat_idle(CHAT).await;
    assert!(last_result(&f).contains("Saved approved fact"));
    let archived: Vec<String> =
        facts(&f).into_iter().filter(|fact| fact.archived_at.is_some()).map(|fact| fact.id).collect();
    assert_eq!(archived, ["fact-1"]);
    f.daemon.stop().await;
}
