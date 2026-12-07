//! port-of: main/services/pi-journal-fork.test.ts
//!
//! A fork's Pi journal carries the source's model context (tool results, compaction
//! checkpoints, the frozen chat head) through the cut and nothing after it, with every copied
//! `aiden.chat-message.v1` marker renamed in place; a source with no provable boundary creates no
//! journal at all.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_agent_core::message::user_text;
use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_agent_runtime::session::{CompactionAppend, SessionPort};
use aiden_compaction::chat_sync::{
    append_pi_messages, begin_pi_generation_turn, begin_pi_visible_turn_lease, sync_chat_messages_to_pi_session,
};
use aiden_compaction::session_store::PiCompactionSessionStore;
use aiden_core::{FakeClock, SequentialIds};
use aiden_generation_core::messages::PiModelRef;
use aiden_json::json;
use aiden_pi_ai::faux::faux_text;
use aiden_protocol::ChatMessage;

const START: i64 = 1_767_225_600_000;

fn model() -> PiModelRef {
    PiModelRef { id: "faux-fork".into(), api: "openai-completions".into(), provider: "faux-fork".into() }
}

fn open_store(root: &Path) -> PiCompactionSessionStore {
    PiCompactionSessionStore::new(root, Arc::new(FakeClock::new(START)), Arc::new(SequentialIds::new(1, 1)))
}

fn visible(id: &str, role: &str, content: &str) -> ChatMessage {
    aiden_json::from_value(json!({ "id": id, "role": role, "content": content, "createdAt": 1 })).unwrap()
}

fn assistant_text(text: &str) -> AgentMessage {
    AgentMessage::Assistant(aiden_agent_testkit::text_reply(text))
}

fn assistant_tool_call(id: &str, name: &str) -> AgentMessage {
    AgentMessage::Assistant(aiden_agent_testkit::tool_reply(&[(id, name, json!({ "path": "a.txt" }))]))
}

fn tool_result(id: &str, name: &str, text: &str) -> AgentMessage {
    AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: id.to_owned(),
        tool_name: name.to_owned(),
        content: vec![faux_text(text)],
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp: 2.0,
    })
}

fn part_text(part: &aiden_pi_ai::Content) -> Option<String> {
    match part {
        aiden_pi_ai::Content::Text(text) => Some(text.text.clone()),
        _ => None,
    }
}

fn texts(messages: &[AgentMessage]) -> Vec<String> {
    let mut out = Vec::new();
    for message in messages {
        match message {
            AgentMessage::CompactionSummary(summary) => out.push(format!("summary:{}", summary.summary)),
            AgentMessage::ToolResult(result) => {
                for part in &result.content {
                    if let Some(text) = part_text(part) {
                        out.push(format!("tool:{text}"));
                    }
                }
            }
            AgentMessage::User(user) => out.push(user_text(user)),
            AgentMessage::Assistant(assistant) => {
                for part in &assistant.content {
                    if let Some(text) = part_text(part) {
                        out.push(text);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// One settled generation turn the way the runtime records it (`settledTurn`).
async fn settled_turn(
    session: &dyn SessionPort,
    history: &[ChatMessage],
    generated: &[AgentMessage],
    assistant_id: &str,
) {
    sync_chat_messages_to_pi_session(session, history, &model(), &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new())
        .await
        .unwrap();
    let mut lease = begin_pi_visible_turn_lease(session, None).await;
    append_pi_messages(session, generated, None).await.unwrap();
    lease.commit(assistant_id, false).await.unwrap();
}

/// u0 → a0, a checkpoint, u1 → tool call → a1, then u2 → a2 after the cut.
async fn source_with_turns(store: &PiCompactionSessionStore) {
    let source = store.open_chat("source").await.unwrap();
    settled_turn(source.as_ref(), &[visible("u0", "user", "hello")], &[assistant_text("hi")], "a0").await;
    source
        .append_compaction(CompactionAppend {
            id: "checkpoint".to_owned(),
            summary: "PRE_CUT_SUMMARY".to_owned(),
            retained_tail: Vec::new(),
            tokens_before: 100.0,
            details: None,
            usage: None,
        })
        .await
        .unwrap();
    let turn_one =
        [visible("u0", "user", "hello"), visible("a0", "assistant", "hi"), visible("u1", "user", "find the file")];
    settled_turn(
        source.as_ref(),
        &turn_one,
        &[
            assistant_tool_call("call-1", "read"),
            tool_result("call-1", "read", "PRE_CUT_TOOL_OUTPUT"),
            assistant_text("found it"),
        ],
        "a1",
    )
    .await;
    settled_turn(
        source.as_ref(),
        &[
            turn_one[0].clone(),
            turn_one[1].clone(),
            turn_one[2].clone(),
            visible("a1", "assistant", "found it"),
            visible("u2", "user", "POST_CUT_PROMPT"),
        ],
        &[assistant_text("POST_CUT_ANSWER")],
        "a2",
    )
    .await;
}

/// `temporaryDirectory(t, "aiden-pi-fork-")`.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pi-compaction-sessions");
    (dir, root)
}

fn pairs(ids: &[(&str, &str)]) -> Vec<(String, String)> {
    ids.iter().map(|(source, id)| ((*source).to_owned(), (*id).to_owned())).collect()
}

/// ts: a fork carries model context through the cut and nothing after it
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_carries_model_context_through_the_cut_and_nothing_after_it() {
    let (_dir, root) = fixture();
    let store = open_store(&root);
    source_with_turns(&store).await;

    let forked = store
        .fork_chat(
            "source",
            "fork",
            START as f64,
            &pairs(&[("u0", "f-u0"), ("a0", "f-a0"), ("u1", "f-u1"), ("a1", "f-a1")]),
        )
        .await
        .unwrap();
    assert!(forked);

    // A fresh process must see the same settled journal: the copied turn is committed, so
    // recovery has nothing to roll back.
    let reopened = open_store(&root).open_chat("fork").await.unwrap();
    let context = texts(&reopened.build_context().await.unwrap().messages);
    assert_eq!(context, ["summary:PRE_CUT_SUMMARY", "find the file", "tool:PRE_CUT_TOOL_OUTPUT", "found it"]);

    // The fork's next turn appends only its new prompt, not the copied ones.
    sync_chat_messages_to_pi_session(
        reopened.as_ref(),
        &[
            visible("f-u0", "user", "hello"),
            visible("f-a0", "assistant", "hi"),
            visible("f-u1", "user", "find the file"),
            visible("f-a1", "assistant", "found it"),
            visible("f-u2", "user", "a different follow-up"),
        ],
        &model(),
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .await
    .unwrap();
    let after: Vec<String> = reopened
        .branch()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry.kind {
            aiden_agent_runtime::session::EntryKind::Message { message: AgentMessage::User(user) } => {
                Some(user_text(&user))
            }
            _ => None,
        })
        .collect();
    assert_eq!(after, ["hello", "find the file", "a different follow-up"]);

    // The source journal is untouched by the fork.
    let source = texts(&store.open_chat("source").await.unwrap().build_context().await.unwrap().messages);
    assert!(source.iter().any(|text| text == "POST_CUT_ANSWER"), "{source:?}");
}

/// ts: a fork of a fork can cut at an earlier inherited reply
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_of_a_fork_can_cut_at_an_earlier_inherited_reply() {
    let (_dir, root) = fixture();
    let store = open_store(&root);
    source_with_turns(&store).await;
    assert!(
        store
            .fork_chat(
                "source",
                "fork",
                START as f64,
                &pairs(&[("u0", "f-u0"), ("a0", "f-a0"), ("u1", "f-u1"), ("a1", "f-a1")]),
            )
            .await
            .unwrap()
    );

    // Reopen so the nested fork reads the copied journal from disk.
    let reopened = open_store(&root);
    assert!(
        reopened
            .fork_chat("fork", "nested", START as f64, &pairs(&[("f-u0", "g-u0"), ("f-a0", "g-a0")]),)
            .await
            .unwrap()
    );
    // The same cut taken in the original chat is the oracle.
    assert!(
        store.fork_chat("source", "direct", START as f64, &pairs(&[("u0", "d-u0"), ("a0", "d-a0")])).await.unwrap()
    );

    let nested = reopened.open_chat("nested").await.unwrap();
    let direct = reopened.open_chat("direct").await.unwrap();
    assert_eq!(
        texts(&nested.build_context().await.unwrap().messages),
        texts(&direct.build_context().await.unwrap().messages)
    );
    assert_eq!(texts(&nested.build_context().await.unwrap().messages), ["hello", "hi"]);

    // The nested fork's next turn appends only its new prompt.
    sync_chat_messages_to_pi_session(
        nested.as_ref(),
        &[
            visible("g-u0", "user", "hello"),
            visible("g-a0", "assistant", "hi"),
            visible("g-u1", "user", "another question"),
        ],
        &model(),
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(texts(&nested.build_context().await.unwrap().messages), ["hello", "hi", "another question"]);
}

/// ts: a fork without a provable journal boundary creates no journal
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_without_a_provable_journal_boundary_creates_no_journal() {
    let (_dir, root) = fixture();
    let store = open_store(&root);
    let fork = async |source_chat_id: &str, target_chat_id: &str, source_id: &str| {
        store.fork_chat(source_chat_id, target_chat_id, START as f64, &pairs(&[(source_id, "target-message")])).await
    };

    assert!(!fork("missing", "fork-missing", "u1").await.unwrap());
    assert!(!store.has_chat_history("fork-missing").await.unwrap());

    source_with_turns(&store).await;
    assert!(!fork("source", "fork-unsynced", "never-synchronized").await.unwrap());
    assert!(!store.has_chat_history("fork-unsynced").await.unwrap());

    // A reply whose generation envelope never committed is not a settled cut.
    let running = store.open_chat("running").await.unwrap();
    sync_chat_messages_to_pi_session(
        running.as_ref(),
        &[visible("u1", "user", "start")],
        &model(),
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .await
    .unwrap();
    begin_pi_generation_turn(running.as_ref()).await.unwrap();
    append_pi_messages(running.as_ref(), &[assistant_text("partial")], Some("a1")).await.unwrap();
    assert!(!fork("running", "fork-running", "a1").await.unwrap());
    assert!(!store.has_chat_history("fork-running").await.unwrap());
}

/// ts: a branch imports only into an empty journal as one root-to-tip path
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_branch_imports_only_into_an_empty_journal_as_one_root_to_tip_path() {
    let (_dir, root) = fixture();
    let store = open_store(&root);
    let source = store.open_chat("import-source").await.unwrap();
    source.append_message(&AgentMessage::user_text("one", 1.0)).await.unwrap();
    source.append_message(&AgentMessage::user_text("two", 2.0)).await.unwrap();
    let branch = source.branch().await.unwrap();

    let occupied = store.open_chat("import-occupied").await.unwrap();
    occupied.append_message(&AgentMessage::user_text("existing", 1.0)).await.unwrap();
    let error = occupied.import_branch(&branch).unwrap_err();
    assert!(error.0.contains("empty journal"), "{error}");

    let empty = store.open_chat("import-empty").await.unwrap();
    let mut reversed = branch.clone();
    reversed.reverse();
    let error = empty.import_branch(&reversed).unwrap_err();
    assert!(error.0.contains("root-to-tip"), "{error}");
    empty.import_branch(&branch).unwrap();
    assert_eq!(texts(&empty.build_context().await.unwrap().messages), ["one", "two"]);
}
