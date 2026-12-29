//! port-of: main/services/chat-orchestration/links.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::run_approval::{
    ApprovalCeiling, GenerationApprovalInput, RunApprovalPorts, approval_ceiling_of, current_workspace_approval,
    generation_approval_policy,
};
use aiden_chat_orchestration::child_chats::links::{
    CHAT_LINK_LIMIT, CHAT_LINK_RESULTS_KEPT, ChatLink, ChatLinkDocument, ChatLinkResult, ChatLinkStorage,
    ChatLinkStore, parse_chat_link_document, started_chat_ceiling, started_chat_turn_ceiling,
};
use aiden_json::Value;
use async_trait::async_trait;

fn make_link(child: &str) -> ChatLink {
    ChatLink {
        child_chat_id: child.to_owned(),
        lead_chat_id: "lead-1".to_owned(),
        lead_bot_id: None,
        key: format!("agent-chat:lead-1:k:{child}"),
        title: format!("Child {child}"),
        created_at: 1_000,
        ceiling: ApprovalCeiling { mode: ApprovalMode::Ask, mac_grants: vec![MacGrantClass::Shell], chat_only: false },
        lead_sent_at: None,
        lead_tainted: false,
        child_tainted: false,
        took_over_at: None,
        run_id: None,
        owed: None,
        delivered: Vec::new(),
        branch: None,
        result_schema: None,
        result: None,
    }
}

struct MemoryStorage {
    saved: Mutex<Option<Value>>,
    fail_load: AtomicBool,
    fail_save: AtomicBool,
    save_count: AtomicUsize,
    save_delay_ms: AtomicUsize,
}

impl MemoryStorage {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            saved: Mutex::new(None),
            fail_load: AtomicBool::new(false),
            fail_save: AtomicBool::new(false),
            save_count: AtomicUsize::new(0),
            save_delay_ms: AtomicUsize::new(0),
        })
    }

    fn saved_doc(&self) -> Option<ChatLinkDocument> {
        self.saved.lock().unwrap().as_ref().map(parse_chat_link_document)
    }
}

#[async_trait]
impl ChatLinkStorage for MemoryStorage {
    async fn load(&self) -> Result<Value, String> {
        if self.fail_load.load(Ordering::SeqCst) {
            return Err("EACCES".to_owned());
        }
        Ok(self.saved.lock().unwrap().clone().unwrap_or(Value::Null))
    }

    async fn save(&self, document: ChatLinkDocument) -> Result<(), String> {
        self.save_count.fetch_add(1, Ordering::SeqCst);
        // TS `memoryStorage().save` is an async function: it settles on a later turn, so the
        // updates made meanwhile run first.
        tokio::task::yield_now().await;
        let delay = self.save_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay as u64)).await;
        }
        if self.fail_save.load(Ordering::SeqCst) {
            return Err("disk full".to_owned());
        }
        *self.saved.lock().unwrap() = Some(document.to_value());
        Ok(())
    }
}

/// ts: links survive a restart and answer by child, by key and by lead
#[tokio::test]
async fn links_survive_a_restart_and_answer_by_child_by_key_and_by_lead() {
    let mem = MemoryStorage::new();
    let store = ChatLinkStore::new(mem.clone());
    store.restore().await;
    store.add(make_link("child-1")).await.unwrap();
    let mut second = make_link("child-2");
    second.lead_chat_id = "lead-2".to_owned();
    second.key = "agent-chat:lead-2:k:0".to_owned();
    store.add(second).await.unwrap();

    let restarted = ChatLinkStore::new(mem);
    restarted.restore().await;
    assert_eq!(restarted.get("child-1").unwrap().lead_chat_id, "lead-1");
    assert_eq!(restarted.by_key("lead-1", "agent-chat:lead-1:k:child-1").unwrap().child_chat_id, "child-1");
    let children: Vec<String> = restarted.children_of("lead-2").into_iter().map(|l| l.child_chat_id).collect();
    assert_eq!(children, vec!["child-2"]);
    assert_eq!(
        restarted.ceiling_for("child-1"),
        Some(ApprovalCeiling { mode: ApprovalMode::Ask, mac_grants: vec![MacGrantClass::Shell], chat_only: false })
    );
    assert_eq!(restarted.ceiling_for("unrelated"), None);
}

/// ts: a damaged file reads as empty and damaged links are dropped one by one
#[tokio::test]
async fn a_damaged_file_reads_as_empty_and_damaged_links_are_dropped_one_by_one() {
    assert!(parse_chat_link_document(&Value::from("not json at all")).links.is_empty());
    assert!(
        parse_chat_link_document(&aiden_json::json!({ "version": 2, "links": [make_link("child-1").to_value()] }))
            .links
            .is_empty()
    );
    let mut c2 = make_link("child-2").to_value();
    c2.as_object_mut()
        .unwrap()
        .insert("ceiling", aiden_json::json!({ "mode": "sometimes", "macGrants": [], "chatOnly": false }));
    let mut c3 = make_link("child-3").to_value();
    c3.as_object_mut().unwrap().insert("leadChatId", Value::from("child-3"));
    let mut c4 = make_link("child-4").to_value();
    c4.as_object_mut().unwrap().insert("owed", aiden_json::json!({ "runId": "run-1", "end": "exploded", "at": 5 }));
    c4.as_object_mut().unwrap().insert("delivered", aiden_json::json!(["run-0", 7]));
    let mut dup = make_link("child-1").to_value();
    dup.as_object_mut().unwrap().insert("leadChatId", Value::from("lead-9"));

    let doc = parse_chat_link_document(&aiden_json::json!({
        "version": 1,
        "links": [make_link("child-1").to_value(), c2, c3, c4, dup]
    }));
    let ids: Vec<&str> = doc.links.iter().map(|l| l.child_chat_id.as_str()).collect();
    assert_eq!(ids, vec!["child-1", "child-4"]);
    assert_eq!(doc.links[0].lead_chat_id, "lead-1");
    assert_eq!(doc.links[1].owed, None);
    assert_eq!(doc.links[1].delivered, vec!["run-0"]);

    let mem = MemoryStorage::new();
    mem.fail_load.store(true, Ordering::SeqCst);
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors_cb = errors.clone();
    let store = ChatLinkStore::with_logger(
        mem,
        Arc::new(move |msg, _| {
            errors_cb.lock().unwrap().push(msg.to_owned());
        }),
    );
    store.restore().await;
    assert!(store.children_of("lead-1").is_empty());
    assert_eq!(errors.lock().unwrap().len(), 1);
}

/// ts: a failed save keeps the link in memory and the next save writes it
#[tokio::test]
async fn a_failed_save_keeps_the_link_in_memory_and_the_next_save_writes_it() {
    let mem = MemoryStorage::new();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors_cb = errors.clone();
    let store = ChatLinkStore::with_logger(
        mem.clone(),
        Arc::new(move |msg, _| {
            errors_cb.lock().unwrap().push(msg.to_owned());
        }),
    );
    store.restore().await;
    mem.fail_save.store(true, Ordering::SeqCst);
    store.add(make_link("child-1")).await.unwrap();
    assert_eq!(store.get("child-1").unwrap().child_chat_id, "child-1");
    assert!(mem.saved_doc().is_none());
    assert_eq!(errors.lock().unwrap().len(), 1);

    mem.fail_save.store(false, Ordering::SeqCst);
    store.update("child-1", |draft| draft.took_over_at = Some(2_000)).await.unwrap();
    let saved = mem.saved_doc().unwrap();
    assert_eq!(saved.links.len(), 1);
    assert_eq!(saved.links[0].took_over_at, Some(2_000));
}

/// rust-only: main's `markChildTainted` changes the link in the same tick.
#[tokio::test]
async fn a_mark_for_outside_content_is_there_at_once_and_saved_after() {
    let mem = MemoryStorage::new();
    let store = Arc::new(ChatLinkStore::new(mem.clone()));
    store.add(make_link("child-1")).await.unwrap();
    let runtime = tokio::runtime::Handle::current();
    store.mark_child_tainted_now("child-1", &runtime);
    assert!(store.get("child-1").unwrap().child_tainted, "no save was waited for");
    while !mem.saved_doc().unwrap().links[0].child_tainted {
        tokio::task::yield_now().await;
    }

    // Before the saved links were read: they are read first.
    let reopened = Arc::new(ChatLinkStore::new(mem.clone()));
    store.add(make_link("child-2")).await.unwrap();
    reopened.mark_child_tainted_now("child-2", &runtime);
    while !reopened.get("child-2").is_some_and(|link| link.child_tainted) {
        tokio::task::yield_now().await;
    }
}

/// ts: a chat keeps its first link, an edit can't damage or move a link, and deleting a lead frees its chats
#[tokio::test]
async fn a_chat_keeps_its_first_link_an_edit_cant_damage_or_move_a_link() {
    let mem = MemoryStorage::new();
    let store = ChatLinkStore::new(mem.clone());
    store.restore().await;
    store.add(make_link("child-1")).await.unwrap();
    let mut second = make_link("child-1");
    second.lead_chat_id = "lead-2".to_owned();
    let again = store.add(second).await.unwrap();
    assert_eq!(again.lead_chat_id, "lead-1");
    assert!(store.update("child-1", |draft| draft.lead_chat_id = "lead-2".to_owned()).await.is_err());
    assert!(
        store
            .update_document("child-1", |draft| {
                draft.insert("ceiling", aiden_json::json!({ "mode": "always", "macGrants": [], "chatOnly": false }));
            })
            .await
            .is_err()
    );
    assert_eq!(store.get("child-1").unwrap().ceiling.mode, ApprovalMode::Ask);
    assert_eq!(store.update("missing", |_| {}).await.unwrap(), None);

    store.add(make_link("child-2")).await.unwrap();
    store.delete_chat("lead-1").await;
    assert!(store.children_of("lead-1").is_empty());
    assert!(mem.saved_doc().unwrap().links.is_empty());
}

/// ts: deleting a Bot's conversation keeps the links of the chats it started, with their ceiling
#[tokio::test]
async fn deleting_a_bots_conversation_keeps_the_links_of_the_chats_it_started() {
    let mem = MemoryStorage::new();
    let store = ChatLinkStore::new(mem.clone());
    store.restore().await;
    let mut bot_child = make_link("bot-child");
    bot_child.lead_chat_id = "bot-chat-1".to_owned();
    bot_child.lead_bot_id = Some("bot-cos".to_owned());
    bot_child.key = "agent-chat:bot:k:0".to_owned();
    store.add(bot_child).await.unwrap();
    let mut bot_chat = make_link("bot-chat-1");
    bot_chat.key = "agent-chat:lead-1:k:0".to_owned();
    store.add(bot_chat).await.unwrap();

    store.delete_chat("bot-chat-1").await;
    assert!(store.get("bot-chat-1").is_none());
    assert_eq!(store.get("bot-child").unwrap().ceiling.mac_grants, vec![MacGrantClass::Shell]);
    let saved_ids: Vec<String> = mem.saved_doc().unwrap().links.into_iter().map(|l| l.child_chat_id).collect();
    assert_eq!(saved_ids, vec!["bot-child"]);
}

/// ts: a Bot-led link keeps its Bot across a restart, can't lose or change it, and a damaged Bot id drops the link
#[tokio::test]
async fn a_bot_led_link_keeps_its_bot_across_a_restart() {
    let mem = MemoryStorage::new();
    let store = ChatLinkStore::new(mem.clone());
    store.restore().await;
    let mut link = make_link("child-1");
    link.lead_chat_id = "bot-chat-1".to_owned();
    link.lead_bot_id = Some("bot-cos".to_owned());
    link.key = "agent-chat:bot:k:0".to_owned();
    store.add(link).await.unwrap();

    let restarted = ChatLinkStore::new(mem);
    restarted.restore().await;
    assert_eq!(restarted.get("child-1").unwrap().lead_bot_id.as_deref(), Some("bot-cos"));
    assert!(restarted.update("child-1", |draft| draft.lead_bot_id = None).await.is_err());
    assert!(restarted.update("child-1", |draft| draft.lead_bot_id = Some("bot-other".to_owned())).await.is_err());
    assert_eq!(restarted.get("child-1").unwrap().lead_bot_id.as_deref(), Some("bot-cos"));

    let mut bad1 = make_link("child-2").to_value();
    bad1.as_object_mut().unwrap().insert("leadBotId", Value::from("../escape"));
    let mut bad2 = make_link("child-3").to_value();
    bad2.as_object_mut().unwrap().insert("leadBotId", Value::Number(7.0));
    let doc = parse_chat_link_document(&aiden_json::json!({ "version": 1, "links": [bad1, bad2] }));
    assert!(doc.links.is_empty());
}

/// ts: the delivered list keeps the newest 16 runs, and links beyond the memory guard drop the oldest
#[tokio::test]
async fn the_delivered_list_keeps_the_newest_16_runs() {
    let store = ChatLinkStore::new(MemoryStorage::new());
    store.restore().await;
    store.add(make_link("child-1")).await.unwrap();
    store
        .update("child-1", |draft| {
            draft.delivered = (0..20).map(|i| format!("run-{i}")).collect();
        })
        .await
        .unwrap();
    let saved = store.get("child-1").unwrap();
    assert_eq!(saved.delivered[0], "run-4");
    assert_eq!(saved.delivered.len(), 16);

    let big_links: Vec<Value> = (0..CHAT_LINK_LIMIT + 2).map(|i| make_link(&format!("child-{i}")).to_value()).collect();
    let big = parse_chat_link_document(&aiden_json::json!({ "version": 1, "links": big_links }));
    assert_eq!(big.links.len(), CHAT_LINK_LIMIT);
    assert_eq!(big.links[0].child_chat_id, "child-2");
}

/// ts: a started chat whose link is lost runs as Ask with no Mac grants; an ordinary chat has no ceiling
#[tokio::test]
async fn a_started_chat_whose_link_is_lost_runs_as_ask_with_no_mac_grants() {
    let store = ChatLinkStore::new(MemoryStorage::new());
    store.restore().await;
    assert_eq!(
        started_chat_ceiling(&store, "child-1", Some("lead-1")),
        Some(ApprovalCeiling { mode: ApprovalMode::Ask, mac_grants: vec![], chat_only: false })
    );
    assert_eq!(started_chat_ceiling(&store, "chat-1", None), None);
    let mut link = make_link("child-1");
    link.ceiling =
        ApprovalCeiling { mode: ApprovalMode::Never, mac_grants: vec![MacGrantClass::Files], chat_only: false };
    store.add(link).await.unwrap();
    assert_eq!(started_chat_ceiling(&store, "child-1", Some("lead-1")).unwrap().mode, ApprovalMode::Never);
}

/// ts: a burst of updates shares one save behind the one in progress, and the file ends with every change
#[tokio::test]
async fn a_burst_of_updates_shares_one_save_behind_the_one_in_progress() {
    let mem = MemoryStorage::new();
    let store = Arc::new(ChatLinkStore::new(mem.clone()));
    store.restore().await;
    store.add(make_link("child-1")).await.unwrap();
    mem.save_count.store(0, Ordering::SeqCst);

    let futs = (0..20u64).map(|i| {
        let store = store.clone();
        async move {
            store
                .update("child-1", |draft| {
                    draft.lead_sent_at = Some(2_000 + i);
                })
                .await
                .unwrap();
        }
    });
    futures_util::future::join_all(futs).await;
    let saves = mem.save_count.load(Ordering::SeqCst);
    assert!(saves <= 2, "20 updates took {saves} saves");
    assert_eq!(mem.saved_doc().unwrap().links[0].lead_sent_at, Some(2_019));
}

/// ts: only the newest links keep a result schema and result, so old ones can't grow the file
#[tokio::test]
async fn only_the_newest_links_keep_a_result_schema_and_result() {
    let mem = MemoryStorage::new();
    let store = ChatLinkStore::new(mem.clone());
    store.restore().await;
    let schema = aiden_json::json!({ "type": "object" });
    for index in 0..(CHAT_LINK_RESULTS_KEPT + 2) {
        let mut link = make_link(&format!("child-{index}"));
        link.result_schema = Some(schema.clone());
        link.result = Some(ChatLinkResult { value: aiden_json::json!({ "index": index }), at: 1_000 });
        store.add(link).await.unwrap();
    }
    assert!(store.get("child-0").unwrap().result_schema.is_none());
    assert!(store.get("child-1").unwrap().result.is_none());
    assert_eq!(store.get("child-2").unwrap().result.unwrap().value, aiden_json::json!({ "index": 2 }));
    assert_eq!(store.get(&format!("child-{}", CHAT_LINK_RESULTS_KEPT + 1)).unwrap().result_schema, Some(schema));
    let saved = mem.saved_doc().unwrap().links;
    assert_eq!(saved.iter().filter(|l| l.result.is_some()).count(), CHAT_LINK_RESULTS_KEPT);
}

struct WorkspacePorts {
    settings: Value,
    workspaces: Mutex<HashMap<String, Value>>,
}

impl RunApprovalPorts for WorkspacePorts {
    fn get_settings(&self) -> Value {
        self.settings.clone()
    }

    fn get_workspace(&self, id: &str) -> Option<Value> {
        self.workspaces.lock().unwrap().get(id).cloned()
    }
}

fn workspace_in(id: &str, mode: &str) -> Value {
    aiden_json::json!({
        "id": id,
        "name": id,
        "folderPath": format!("/tmp/{id}"),
        "permission": "ask",
        "createdAt": 0,
        "approvalMode": mode,
        "macGrants": { "shell": true, "files": true }
    })
}

/// ts: a started chat's turn follows its lead's workspace as it is now: tightening the lead to Ask makes a Never-ask worktree chat ask
#[tokio::test]
async fn a_started_chats_turn_follows_its_leads_workspace_as_it_is_now() {
    let mut map = HashMap::new();
    map.insert("lead-workspace".to_owned(), workspace_in("lead-workspace", "never"));
    map.insert("worktree-1".to_owned(), workspace_in("worktree-1", "never"));
    let ports = Arc::new(WorkspacePorts {
        settings: aiden_json::json!({ "approvalMode": "auto" }),
        workspaces: Mutex::new(map),
    });
    let store = ChatLinkStore::new(MemoryStorage::new());
    store.restore().await;
    let lead_policy = current_workspace_approval(ports.as_ref(), "lead-workspace", None).unwrap();
    let mut link = make_link("child-1");
    link.ceiling = approval_ceiling_of(&lead_policy);
    store.add(link).await.unwrap();

    async fn eval(
        ports: &Arc<WorkspacePorts>,
        store: &ChatLinkStore,
    ) -> aiden_approvals::approval_mode::WorkspaceApprovalPolicy {
        let ports = ports.clone();
        let ceiling = started_chat_turn_ceiling(store, "child-1", Some("lead-1"), |_| {
            let ports = ports.clone();
            async move {
                current_workspace_approval(ports.as_ref(), "lead-workspace", None).map(|p| approval_ceiling_of(&p))
            }
        })
        .await;
        let wt = ports.get_workspace("worktree-1");
        generation_approval_policy(
            &GenerationApprovalInput { workspace: wt, bot_bound: false, mode: None, permission: None, ceiling },
            || ports.get_settings(),
        )
        .unwrap()
    }

    assert_eq!(eval(&ports, &store).await.mode, ApprovalMode::Never);

    ports.workspaces.lock().unwrap().insert("lead-workspace".to_owned(), workspace_in("lead-workspace", "ask"));
    assert_eq!(eval(&ports, &store).await.mode, ApprovalMode::Ask);

    ports.workspaces.lock().unwrap().remove("lead-workspace");
    assert_eq!(eval(&ports, &store).await.mode, ApprovalMode::Never);
}

/// ts: a started chat whose link is lost starts its turn under Ask with no Mac grants, whatever its lead allows
#[tokio::test]
async fn a_started_chat_whose_link_is_lost_starts_its_turn_under_ask_with_no_mac_grants() {
    let store = ChatLinkStore::new(MemoryStorage::new());
    store.restore().await;
    let ceiling = started_chat_turn_ceiling(&store, "child-lost", Some("lead-1"), |_| async {
        Some(ApprovalCeiling {
            mode: ApprovalMode::Never,
            mac_grants: vec![MacGrantClass::Shell, MacGrantClass::Files],
            chat_only: false,
        })
    })
    .await;
    assert_eq!(ceiling, Some(ApprovalCeiling { mode: ApprovalMode::Ask, mac_grants: vec![], chat_only: false }));
    let wt = workspace_in("w1", "never");
    let policy = generation_approval_policy(
        &GenerationApprovalInput { workspace: Some(wt), bot_bound: false, mode: None, permission: None, ceiling },
        || aiden_json::json!({ "approvalMode": "never" }),
    )
    .unwrap();
    assert_eq!(policy.mode, ApprovalMode::Ask);
    assert!(policy.mac_grants.is_empty());

    assert_eq!(started_chat_turn_ceiling(&store, "chat-1", None, |_| async { None }).await, None);
}
