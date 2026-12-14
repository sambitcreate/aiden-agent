//! port-of: main/services/peer-remote-new-chat.test.ts

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_peer::hosts::chat_intent_ledger::ChatIntentLedger;
use aiden_peer::hosts::chat_session_control::{ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{HostChatAttachmentUpload, is_outcome_unknown};
use aiden_peer::hosts::host_resources::{HostModelChoice, HostNewChatInput, HostWorkspaceCreate, default_host_model};
use aiden_peer::hosts::remote_new_chat::{
    RemoteNewChatControl, RemoteNewChatMemory, host_folder_choice, host_folder_place_entry, host_folder_place_root,
};
use aiden_peer::{PeerTransportError, PeerTransportErrorCode};

use super::remote_chat_support::{
    CAPABILITIES, FEATURES, FakeHost, HostMsg, iso_ms, peer_request_error, project_msg, setup,
};

fn tok(prefix: &str, n: usize) -> String {
    format!("{prefix}_{n:043}")
}

#[derive(Clone)]
struct StudioChat {
    id: String,
    workspace_id: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    bot_id: Option<String>,
    messages: Vec<HostMsg>,
}

#[derive(Clone)]
struct StudioWs {
    _id: String,
    name: String,
    _folder_path: Option<String>,
}

struct StudioState {
    workspaces: HashMap<String, StudioWs>,
    chats: HashMap<String, StudioChat>,
    staged: HashMap<String, (String, String)>,
    turns: Vec<(String, String, Vec<String>)>,
    selections: HashMap<String, String>,
    bot_chats: HashMap<String, String>,
    drop_create: usize,
    drop_turn: usize,
    drop_workspace: usize,
    minted: usize,
    launch_handles: BTreeSet<String>,
    idem: HashMap<String, Value>,
}

impl StudioState {
    fn new() -> Self {
        let mut workspaces = HashMap::new();
        workspaces.insert(
            "ws-site".into(),
            StudioWs { _id: "ws-site".into(), name: "Site".into(), _folder_path: Some("/Users/b/site".into()) },
        );
        Self {
            workspaces,
            chats: HashMap::new(),
            staged: HashMap::new(),
            turns: Vec::new(),
            selections: HashMap::new(),
            bot_chats: HashMap::new(),
            drop_create: 0,
            drop_turn: 0,
            drop_workspace: 0,
            minted: 0,
            launch_handles: BTreeSet::new(),
            idem: HashMap::new(),
        }
    }

    fn next_launch_handle(&mut self) -> String {
        let h = tok("loc", 100 + self.launch_handles.len());
        self.launch_handles.insert(h.clone());
        h
    }

    fn project_chat(c: &StudioChat) -> Value {
        let mut obj = json!({
            "id": c.id,
            "workspaceId": c.workspace_id,
            "title": "",
            "createdAt": iso_ms(3_000),
            "updatedAt": iso_ms(3_000),
            "revision": format!("rev_{}_{}", c.id, c.messages.len()),
            "messages": c.messages.iter().map(project_msg).collect::<Vec<_>>(),
        });
        if let Some(p) = &c.provider_id {
            obj.as_object_mut().unwrap().insert("providerId", p.as_str().into());
        }
        if let Some(m) = &c.model_id {
            obj.as_object_mut().unwrap().insert("modelId", m.as_str().into());
        }
        if let Some(b) = &c.bot_id {
            obj.as_object_mut().unwrap().insert("botId", b.as_str().into());
        }
        obj
    }
}

fn studio_host(extra_caps: bool) -> (Arc<FakeHost>, Arc<Mutex<StudioState>>) {
    let host = FakeHost::new("host_b", vec![], None);
    let sstate = Arc::new(Mutex::new(StudioState::new()));
    let root_loc = tok("loc", 1);
    let ss_c = sstate.clone();
    {
        let mut st = host.state.lock().unwrap();
        let mut caps: Vec<String> = CAPABILITIES.iter().map(|s| (*s).to_owned()).collect();
        if extra_caps {
            caps.extend(
                ["workspace:read", "workspace:browse", "workspace:manage", "bot:read", "bot:write"]
                    .into_iter()
                    .map(str::to_owned),
            );
        }
        st.capabilities = caps;
        st.features = FEATURES.iter().map(|s| (*s).to_owned()).collect();
        st.custom_route = Some(Arc::new(move |input, device_id| {
            let ss_c = ss_c.clone();
            let root_loc = root_loc.clone();
            Box::pin(async move {
                let url = url::Url::parse(&format!("https://host.invalid{}", input.path)).ok()?;
                let path = url.path();
                let method = input.method.as_deref().unwrap_or("GET");
                let key = input.idempotency_key.clone().unwrap_or_default();
                let body = input.body.clone().unwrap_or(Value::Null);

                if path == "/models" && method == "GET" {
                    return Some(Ok(json!({
                        "providers": [{
                            "id": "prov-b",
                            "label": "Studio provider",
                            "models": [
                                { "id": "model-hidden", "label": "Retired", "supportsImages": false, "hidden": true },
                                { "id": "model-b", "label": "Studio model", "supportsImages": true },
                            ],
                        }],
                        "defaults": { "providerId": "prov-b", "modelId": "model-b" },
                    })));
                }
                if path == "/workspace-browser/roots" && method == "GET" {
                    return Some(Ok(json!({
                        "roots": [{ "id": "root-1", "label": "Projects", "location": root_loc, "policyRevision": "p1" }]
                    })));
                }
                if path == "/workspace-browser/children" && method == "GET" {
                    let loc = url
                        .query_pairs()
                        .find(|(k, _)| k == "location")
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default();
                    let mut ss = ss_c.lock().unwrap();
                    if loc == root_loc {
                        let lh = ss.next_launch_handle();
                        return Some(Ok(json!({
                            "rootId": "root-1",
                            "label": "Projects",
                            "breadcrumbs": [{ "label": "Projects", "location": root_loc }],
                            "entries": [{ "id": "e-launch", "name": "launch", "location": lh }],
                        })));
                    }
                    if !ss.launch_handles.contains(&loc) {
                        return Some(Err(peer_request_error(404, "not_found", "No such folder.", false, None)));
                    }
                    let lh2 = ss.next_launch_handle();
                    return Some(Ok(json!({
                        "rootId": "root-1",
                        "label": "launch",
                        "breadcrumbs": [
                            { "label": "Projects", "location": root_loc },
                            { "label": "launch", "location": lh2 },
                        ],
                        "entries": [],
                    })));
                }
                if path == "/workspace-browser/selections" && method == "POST" {
                    let mut ss = ss_c.lock().unwrap();
                    ss.minted += 1;
                    let sel = tok("sel", ss.minted);
                    let loc = body.get("location").and_then(Value::as_str).unwrap_or("").to_owned();
                    ss.selections.insert(sel.clone(), loc);
                    return Some(Ok(json!({ "selection": sel, "displayName": "launch", "expiresAt": iso_ms(5_000) })));
                }
                if path == "/workspaces" && method == "POST" {
                    let mut ss = ss_c.lock().unwrap();
                    let scope = format!("{device_id}|ws|{key}");
                    let val = if let Some(cached) = ss.idem.get(&scope) {
                        cached.clone()
                    } else {
                        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("scratch");
                        let (name, fp) = if mode == "selected-folder" {
                            let sel = body.get("selection").and_then(Value::as_str).unwrap_or("");
                            let loc = ss.selections.remove(sel);
                            if loc.as_ref().is_none_or(|l| !ss.launch_handles.contains(l)) {
                                return Some(Err(peer_request_error(
                                    400,
                                    "invalid_request",
                                    "That folder selection expired.",
                                    false,
                                    None,
                                )));
                            }
                            if ss.workspaces.values().any(|w| w.name == "launch") {
                                return Some(Err(peer_request_error(
                                    409,
                                    "already_exists",
                                    "Already registered.",
                                    false,
                                    None,
                                )));
                            }
                            ("launch".to_owned(), Some("/Users/b/Projects/launch".to_owned()))
                        } else {
                            ("Scratch".to_owned(), None)
                        };
                        let id = format!("ws-{}", ss.workspaces.len() + 1);
                        let has_folder = fp.is_some();
                        ss.workspaces
                            .insert(id.clone(), StudioWs { _id: id.clone(), name: name.clone(), _folder_path: fp });
                        let v = json!({
                            "id": id,
                            "name": name,
                            "permission": "ask",
                            "memoryEnabled": false,
                            "hasFolder": has_folder,
                            "isManagedWorktree": false,
                            "createdAt": iso_ms(3_000),
                            "updatedAt": iso_ms(3_000),
                            "revision": format!("rev_{id}_3000"),
                        });
                        ss.idem.insert(scope, v.clone());
                        v
                    };
                    if ss.drop_workspace > 0 {
                        ss.drop_workspace -= 1;
                        return Some(Err(PeerTransportError::new(
                            PeerTransportErrorCode::Unavailable,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )));
                    }
                    return Some(Ok(val));
                }
                if path == "/chats" && method == "POST" {
                    let mut ss = ss_c.lock().unwrap();
                    let scope = format!("{device_id}|chat|{key}");
                    let val = if let Some(cached) = ss.idem.get(&scope) {
                        cached.clone()
                    } else {
                        let ws_id = body.get("workspaceId").and_then(Value::as_str).unwrap_or("").to_owned();
                        if !ss.workspaces.contains_key(&ws_id) {
                            return Some(Err(peer_request_error(404, "not_found", "No such project.", false, None)));
                        }
                        let id = format!("new-{}", ss.chats.len() + 1);
                        let c = StudioChat {
                            id: id.clone(),
                            workspace_id: ws_id,
                            provider_id: body.get("providerId").and_then(Value::as_str).map(str::to_owned),
                            model_id: body.get("modelId").and_then(Value::as_str).map(str::to_owned),
                            bot_id: None,
                            messages: vec![],
                        };
                        let projected = StudioState::project_chat(&c);
                        ss.chats.insert(id, c);
                        ss.idem.insert(scope, projected.clone());
                        projected
                    };
                    if ss.drop_create > 0 {
                        ss.drop_create -= 1;
                        return Some(Err(PeerTransportError::new(
                            PeerTransportErrorCode::Unavailable,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )));
                    }
                    return Some(Ok(val));
                }
                if let Some(bot_id) = path.strip_prefix("/bots/").and_then(|s| s.strip_suffix("/chats"))
                    && method == "POST"
                {
                    let mut ss = ss_c.lock().unwrap();
                    let chat = if let Some(existing_id) = ss.bot_chats.get(bot_id).cloned() {
                        ss.chats.get(&existing_id).unwrap().clone()
                    } else {
                        let id = format!("new-{}", ss.chats.len() + 1);
                        let c = StudioChat {
                            id: id.clone(),
                            workspace_id: "ws-bots".into(),
                            provider_id: None,
                            model_id: None,
                            bot_id: Some(bot_id.to_owned()),
                            messages: vec![],
                        };
                        ss.chats.insert(id.clone(), c.clone());
                        ss.bot_chats.insert(bot_id.to_owned(), id);
                        c
                    };
                    return Some(Ok(StudioState::project_chat(&chat)));
                }
                if let Some(rest) = path.strip_prefix("/chats/")
                    && rest.starts_with("new-")
                {
                    let (chat_id, sub) = match rest.split_once('/') {
                        Some((id, s)) => (id, Some(s)),
                        None => (rest, None),
                    };
                    let mut ss = ss_c.lock().unwrap();
                    if !ss.chats.contains_key(chat_id) {
                        return Some(Err(peer_request_error(404, "not_found", "No such chat.", false, None)));
                    }
                    if sub.is_none() && method == "GET" {
                        return Some(Ok(StudioState::project_chat(ss.chats.get(chat_id).unwrap())));
                    }
                    if sub == Some("attachments") && method == "POST" {
                        ss.minted += 1;
                        let att_id = tok("att", ss.minted);
                        let name = body.get("name").and_then(Value::as_str).unwrap_or("file").to_owned();
                        ss.staged.insert(att_id.clone(), (chat_id.to_owned(), name.clone()));
                        let size = body
                            .get("text")
                            .or_else(|| body.get("data"))
                            .and_then(Value::as_str)
                            .map(str::len)
                            .unwrap_or(1);
                        return Some(Ok(json!({
                            "id": att_id,
                            "name": name,
                            "mimeType": body.get("mimeType").and_then(Value::as_str).unwrap_or("text/plain"),
                            "kind": body.get("kind").and_then(Value::as_str).unwrap_or("text"),
                            "size": size,
                            "expiresAt": iso_ms(5_000),
                        })));
                    }
                    if sub == Some("turns") && method == "POST" {
                        let scope = format!("{device_id}|turn|{chat_id}|{key}");
                        let receipt = if let Some(cached) = ss.idem.get(&scope) {
                            cached.clone()
                        } else {
                            let atts: Vec<String> = body
                                .get("attachmentIds")
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                                .unwrap_or_default();
                            for id in &atts {
                                if ss.staged.get(id).map(|(c, _)| c.as_str()) != Some(chat_id) {
                                    return Some(Err(peer_request_error(
                                        400,
                                        "invalid_request",
                                        "That upload is gone.",
                                        false,
                                        None,
                                    )));
                                }
                            }
                            for id in &atts {
                                ss.staged.remove(id);
                            }
                            let text = body.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                            ss.turns.push((chat_id.to_owned(), text.clone(), atts));
                            let turn_num = ss.turns.len();
                            let msg = HostMsg {
                                id: format!("{chat_id}-m{turn_num}"),
                                role: "user".into(),
                                content: text,
                                created_at: 4_000 + turn_num as i64,
                                attachments: None,
                            };
                            ss.chats.get_mut(chat_id).unwrap().messages.push(msg.clone());
                            let r = json!({
                                "turnId": format!("turn_{turn_num}"),
                                "streamId": format!("stream_{turn_num}"),
                                "status": "accepted",
                                "message": project_msg(&msg),
                            });
                            ss.idem.insert(scope, r.clone());
                            r
                        };
                        if ss.drop_turn > 0 {
                            ss.drop_turn -= 1;
                            return Some(Err(PeerTransportError::new(
                                PeerTransportErrorCode::Unavailable,
                                None,
                                None,
                                None,
                                None,
                                None,
                            )));
                        }
                        return Some(Ok(receipt));
                    }
                }
                None
            })
        }));
    }
    (host, sstate)
}

fn requests_after(host: &FakeHost, from: usize) -> Vec<String> {
    host.state
        .lock()
        .unwrap()
        .calls
        .iter()
        .skip(from)
        .filter(|c| {
            !c.starts_with("GET /server") && !c.starts_with("GET /device/capabilities") && !c.starts_with("EVENTS ")
        })
        .cloned()
        .collect()
}

/// ts: a new chat on B starts in B's project with B's model, and its attachments are staged and used there
#[tokio::test]
async fn a_new_chat_on_b_starts_in_bs_project_with_bs_model_and_its_attachments_are_staged_and_used_there() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host.clone(), "desktop", None).await;
    let ledger = Arc::new(ChatIntentLedger::default());
    let ctrl = RemoteNewChatControl::new(harness.adapter.clone(), ledger, Arc::new(RemoteNewChatMemory::default()));
    let _d = ctrl.attach();

    let from = host.state.lock().unwrap().calls.len();
    let models = harness.adapter.models().await.unwrap();
    let model = default_host_model(Some(&models)).unwrap();
    assert_eq!(model, HostModelChoice { provider_id: "prov-b".into(), model_id: "model-b".into() });

    let uploads = vec![HostChatAttachmentUpload::Text {
        name: "brief.md".into(),
        mime_type: "text/markdown".into(),
        text: "# Launch plan".into(),
    }];
    let started = ctrl
        .start(HostNewChatInput { workspace_id: "ws-site".into(), model: Some(model) }, "Plan the launch", &uploads)
        .await
        .unwrap();

    let ss = sstate.lock().unwrap();
    let chat = ss.chats.get(&started.chat_id).unwrap();
    assert_eq!(chat.workspace_id, "ws-site");
    assert_eq!(chat.provider_id.as_deref(), Some("prov-b"));
    assert_eq!(chat.model_id.as_deref(), Some("model-b"));
    assert_eq!(ss.turns.len(), 1);
    assert_eq!(ss.turns[0].1, "Plan the launch");
    assert_eq!(ss.turns[0].2.len(), 1);
    assert!(ss.staged.is_empty());
    drop(ss);
    assert_eq!(
        requests_after(&host, from),
        vec![
            "GET /models".to_owned(),
            "POST /chats".to_owned(),
            format!("POST /chats/{}/attachments", started.chat_id),
            format!("POST /chats/{}/turns", started.chat_id),
        ]
    );
    assert!(ctrl.get_snapshot().unresolved.is_none());
    harness.close();
}

/// ts: a lost create answer is retried with the same key and makes exactly one chat
#[tokio::test]
async fn a_lost_create_answer_is_retried_with_the_same_key_and_makes_exactly_one_chat() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host, "desktop", None).await;
    let ctrl = RemoteNewChatControl::new(
        harness.adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _d = ctrl.attach();

    sstate.lock().unwrap().drop_create = 1;
    let err = ctrl
        .start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Draft the notes", &[])
        .await
        .unwrap_err();
    assert_eq!(err.code, "create_unconfirmed");
    assert_eq!(sstate.lock().unwrap().chats.len(), 1);
    assert!(sstate.lock().unwrap().turns.is_empty());

    let started = ctrl
        .start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Draft the notes", &[])
        .await
        .unwrap();
    let ss = sstate.lock().unwrap();
    assert_eq!(ss.chats.len(), 1);
    assert_eq!(started.chat_id, *ss.chats.keys().next().unwrap());
    assert_eq!(ss.turns.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), vec!["Draft the notes"]);
    harness.close();
}

/// ts: a project the host refuses leaves the draft unsent and the next attempt free to choose another
#[tokio::test]
async fn a_project_the_host_refuses_leaves_the_draft_unsent_and_the_next_attempt_free_to_choose_another() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host, "desktop", None).await;
    let ctrl = RemoteNewChatControl::new(
        harness.adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _d = ctrl.attach();

    let err =
        ctrl.start(HostNewChatInput { workspace_id: "ws-gone".into(), model: None }, "Hello", &[]).await.unwrap_err();
    assert_eq!(err.remote_code.as_deref(), Some("not_found"));
    assert!(sstate.lock().unwrap().chats.is_empty());

    let started =
        ctrl.start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Hello", &[]).await.unwrap();
    assert_eq!(sstate.lock().unwrap().chats.get(&started.chat_id).unwrap().workspace_id, "ws-site");
    harness.close();
}

/// ts: a first message whose answer was lost is retried with its key and never sent twice
#[tokio::test]
async fn a_first_message_whose_answer_was_lost_is_retried_with_its_key_and_never_sent_twice() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host, "desktop", None).await;
    let ctrl = RemoteNewChatControl::new(
        harness.adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _d = ctrl.attach();

    sstate.lock().unwrap().drop_turn = 1;
    let err =
        ctrl.start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Ship it", &[]).await.unwrap_err();
    assert!(is_outcome_unknown(&err));
    let u = ctrl.get_snapshot().unresolved.expect("unresolved");
    assert_eq!(u.text, "Ship it");
    assert_eq!(sstate.lock().unwrap().turns.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), vec!["Ship it"]);

    assert_eq!(
        ctrl.start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Another", &[])
            .await
            .unwrap_err()
            .code,
        "unresolved"
    );
    assert_eq!(ctrl.retry_unresolved().await.unwrap(), u.chat_id);
    assert_eq!(sstate.lock().unwrap().turns.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), vec!["Ship it"]);
    assert_eq!(sstate.lock().unwrap().chats.len(), 1);
    assert!(ctrl.get_snapshot().unresolved.is_none());
    harness.close();
}

/// ts: a first message lost on B is offered in that chat once opened, and its retry there sends it once
#[tokio::test]
async fn a_first_message_lost_on_b_is_offered_in_that_chat_once_opened_and_its_retry_there_sends_it_once() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host, "desktop", None).await;
    let ledger = Arc::new(ChatIntentLedger::default());
    let ctrl =
        RemoteNewChatControl::new(harness.adapter.clone(), ledger.clone(), Arc::new(RemoteNewChatMemory::default()));
    let _d = ctrl.attach();

    sstate.lock().unwrap().drop_turn = 1;
    let uploads = vec![HostChatAttachmentUpload::Text {
        name: "brief.md".into(),
        mime_type: "text/markdown".into(),
        text: "# Launch plan".into(),
    }];
    assert!(is_outcome_unknown(
        &ctrl
            .start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Ship it", &uploads)
            .await
            .unwrap_err()
    ));
    let chat_id = ctrl.get_snapshot().unresolved.unwrap().chat_id;

    let session =
        ChatSessionControl::new(harness.adapter.clone(), ChatSessionRef::new("host_b", &chat_id), ledger).unwrap();
    let _d2 = session.attach();
    assert_eq!(session.get_snapshot().unresolved.as_ref().and_then(|u| u.text.as_deref()), Some("Ship it"));
    session.retry_unresolved().await.unwrap();
    let ss = sstate.lock().unwrap();
    assert_eq!(ss.turns.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), vec!["Ship it"]);
    assert_eq!(ss.turns[0].2.len(), 1);
    drop(ss);
    assert!(session.get_snapshot().unresolved.is_none());
    assert!(ctrl.get_snapshot().unresolved.is_none());
    harness.close();
}

/// ts: a folder browsed on B becomes B's project, and a lost answer still makes one project
#[tokio::test]
async fn a_folder_browsed_on_b_becomes_bs_project_and_a_lost_answer_still_makes_one_project() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host.clone(), "desktop", None).await;
    let ctrl = RemoteNewChatControl::new(
        harness.adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _d = ctrl.attach();

    let browse = || async {
        let roots = harness.adapter.roots().await.unwrap();
        assert_eq!(roots.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["Projects"]);
        let root = host_folder_place_root(&roots[0]);
        let listing = harness.adapter.children(&root.location.location, None).await.unwrap();
        let launch = listing.entries.iter().find(|e| e.name == "launch").unwrap().clone();
        let _opened = harness.adapter.children(&launch.location, None).await.unwrap();
        host_folder_choice(&host_folder_place_entry(&root, &launch))
    };

    let first = browse().await;
    sstate.lock().unwrap().drop_workspace = 1;
    assert!(is_outcome_unknown(&ctrl.create_folder_workspace(&first).await.unwrap_err()));

    let again = browse().await;
    assert_ne!(again.location, first.location);
    let created = ctrl.create_folder_workspace(&again).await.unwrap();
    assert_eq!(created.name, "launch");
    assert_eq!(sstate.lock().unwrap().workspaces.values().filter(|w| w.name == "launch").count(), 1);
    assert_eq!(
        requests_after(&host, 0).iter().filter(|r| r.as_str() == "POST /workspace-browser/selections").count(),
        1
    );

    let started = ctrl
        .start(HostNewChatInput { workspace_id: created.id.clone(), model: None }, "Set up the repo", &[])
        .await
        .unwrap();
    assert_eq!(sstate.lock().unwrap().chats.get(&started.chat_id).unwrap().workspace_id, created.id);
    harness.close();
}

/// ts: a Bot's chat opens on B, and opening it again returns the same chat
#[tokio::test]
async fn a_bots_chat_opens_on_b_and_opening_it_again_returns_the_same_chat() {
    let (host, sstate) = studio_host(true);
    let harness = setup(host, "desktop", None).await;
    let ctrl = RemoteNewChatControl::new(
        harness.adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _d = ctrl.attach();

    let first = ctrl.open_bot_chat("bot-reviewer").await.unwrap();
    let again = ctrl.open_bot_chat("bot-reviewer").await.unwrap();
    assert_eq!(again, first);
    let ss = sstate.lock().unwrap();
    assert_eq!(ss.chats.get(&first).unwrap().bot_id.as_deref(), Some("bot-reviewer"));
    assert_eq!(ss.chats.len(), 1);
    harness.close();
}

/// ts: a host that did not grant project management or Bot chats refuses them before anything is sent
#[tokio::test]
async fn a_host_that_did_not_grant_project_management_or_bot_chats_refuses_them_before_anything_is_sent() {
    let (host, _) = studio_host(false);
    let harness = setup(host.clone(), "desktop", None).await;
    let ctrl = RemoteNewChatControl::new(
        harness.adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _d = ctrl.attach();

    let from = host.state.lock().unwrap().calls.len();
    assert_eq!(ctrl.create_workspace(HostWorkspaceCreate::Scratch).await.unwrap_err().code, "unsupported");
    assert_eq!(ctrl.open_bot_chat("bot-reviewer").await.unwrap_err().code, "unsupported");
    assert!(requests_after(&host, from).is_empty());
    harness.close();
}
