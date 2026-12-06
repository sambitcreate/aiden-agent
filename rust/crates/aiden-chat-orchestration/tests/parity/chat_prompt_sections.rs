//! port-of: main/services/chat-prompt-sections.test.ts

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::{CompactionAppend, EntryKind, MemorySession, SessionPort};
use aiden_chat_orchestration::prompt::sections::{
    ChatMcpServersSection, DiscoverableTool, MCP_SERVERS_SECTION, MCP_SERVERS_SECTION_ENTRY,
    journaled_mcp_servers_section, mcp_servers_section_limits,
};
use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_testkit::SequentialIds;

fn journal() -> MemorySession {
    MemorySession::new("sections-test", Arc::new(FakeClock::new(1_000)), Arc::new(SequentialIds::new(1, 0)))
}

fn server_tool(server_id: &str, label: &str, description: &str) -> DiscoverableTool {
    DiscoverableTool::mcp(
        format!("{server_id}_search"),
        format!("mcp:{server_id}"),
        label,
        Some(server_id.to_owned()),
        Some(description.to_owned()),
    )
}

fn declared_set() -> HashSet<String> {
    HashSet::from(["codemode".to_owned()])
}

struct GenerationOutcome {
    shown: String,
    turn_note: String,
    reads: usize,
}

async fn generation(
    port: &MemorySession,
    inventory: Vec<DiscoverableTool>,
    connectors_withheld: bool,
) -> GenerationOutcome {
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = reads.clone();
    let branch = port.branch().await.unwrap();
    let journaled = journaled_mcp_servers_section(&branch);
    let mut section = ChatMcpServersSection::new(
        Box::new(move || {
            reads_clone.fetch_add(1, Ordering::Relaxed);
            inventory.clone()
        }),
        declared_set(),
        None,
        journaled,
        connectors_withheld,
        None,
    );
    let prepared = section.apply(Vec::new());
    section.record(port).await.unwrap();
    let shown: String = prepared
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(sys) => {
                sys.sections.as_ref()?.get(MCP_SERVERS_SECTION).and_then(Value::as_str).map(str::to_owned)
            }
            _ => None,
        })
        .collect();
    GenerationOutcome { shown, turn_note: section.turn_note().to_owned(), reads: reads.load(Ordering::Relaxed) }
}

fn linear() -> DiscoverableTool {
    server_tool("linear", "Linear", "Issue tracker tools.")
}

fn docs() -> DiscoverableTool {
    server_tool("docs", "Docs", "Team wiki pages.")
}

/// ts: a follow-up that withholds connectors shows the section the chat last showed, without reading its servers
#[tokio::test]
async fn a_follow_up_that_withholds_connectors_shows_the_section_the_chat_last_showed_without_reading_its_servers() {
    let port = journal();
    let attended = generation(&port, vec![linear()], false).await;
    assert!(attended.shown.contains("Issue tracker tools."));
    assert_eq!(attended.turn_note, "");

    let follow_up = generation(&port, Vec::new(), true).await;
    assert_eq!(follow_up.shown, attended.shown, "the section is the same bytes");
    assert_eq!(follow_up.reads, 0, "no connector inventory is consulted");
    assert!(follow_up.turn_note.contains("not connected for this follow-up"));
}

/// ts: a section is journaled only when it changes, and the latest one wins
#[tokio::test]
async fn a_section_is_journaled_only_when_it_changes_and_the_latest_one_wins() {
    let port = journal();
    let count = || async {
        port.branch()
            .await
            .unwrap()
            .iter()
            .filter(|e| matches!(&e.kind, EntryKind::Custom { custom_type, .. } if custom_type == MCP_SERVERS_SECTION_ENTRY))
            .count()
    };

    generation(&port, vec![linear()], false).await;
    generation(&port, vec![linear()], false).await;
    assert_eq!(count().await, 1, "an unchanged section is not journaled again");

    generation(&port, vec![linear()], true).await;
    assert_eq!(count().await, 1, "a withheld turn journals nothing");

    generation(&port, vec![linear(), docs()], false).await;
    assert_eq!(count().await, 2);
    let journaled = journaled_mcp_servers_section(&port.branch().await.unwrap()).unwrap_or_default();
    assert!(journaled.contains("Team wiki pages."));

    // The person disconnected every server: the next follow-up lists none and says nothing.
    generation(&port, Vec::new(), false).await;
    assert_eq!(journaled_mcp_servers_section(&port.branch().await.unwrap()).as_deref(), Some(""));
    let follow_up = generation(&port, Vec::new(), true).await;
    assert_eq!(follow_up.shown, "");
    assert_eq!(follow_up.turn_note, "");
}

/// ts: a chat with nothing journaled withholds an empty section and no note
#[tokio::test]
async fn a_chat_with_nothing_journaled_withholds_an_empty_section_and_no_note() {
    let port = journal();
    let follow_up = generation(&port, vec![linear()], true).await;
    assert_eq!(follow_up.shown, "");
    assert_eq!(follow_up.turn_note, "");
    assert_eq!(follow_up.reads, 0);
}

/// ts: a compaction keeps the journaled section; malformed or oversized entries are ignored
#[tokio::test]
async fn a_compaction_keeps_the_journaled_section_malformed_or_oversized_entries_are_ignored() {
    let port = journal();
    let attended = generation(&port, vec![linear()], false).await;
    port.append_compaction(CompactionAppend {
        id: "cut".into(),
        summary: "earlier".into(),
        retained_tail: Vec::new(),
        tokens_before: 10.0,
        details: None,
        usage: None,
    })
    .await
    .unwrap();
    port.append_custom_entry(MCP_SERVERS_SECTION_ENTRY, json!({ "text": 42 })).await.unwrap();
    let oversized =
        "x".repeat(mcp_servers_section_limits::TOTAL_BYTES + mcp_servers_section_limits::GUIDANCE_BYTES + 1);
    port.append_custom_entry(MCP_SERVERS_SECTION_ENTRY, json!({ "text": oversized })).await.unwrap();
    let follow_up = generation(&port, Vec::new(), true).await;
    assert_eq!(follow_up.shown, attended.shown);
}
