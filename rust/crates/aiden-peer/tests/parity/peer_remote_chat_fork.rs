//! port-of: main/services/peer-remote-chat-fork.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_peer::hosts::chat_intent_ledger::ChatIntentLedger;
use aiden_peer::hosts::chat_session_control::{ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{
    HostChatAdapter as _, HostChatCapability, HostChatForkSummaryInput, is_outcome_unknown,
};
use aiden_peer::{PeerRequest, PeerTransportError, PeerTransportErrorCode};
use aiden_remote_server::chats::{
    ChatForks, ForkCaller, ForkDeps, ForkErrorCode, ForkFailure, ForkRequest, ForkSummaryActions, ForkSummaryFailure,
    WorkspaceAdmission,
};

use super::remote_chat_support::{
    FEATURES, FakeHost, FakeHostState, HostChatsConfig, HostMsg, SetupHarness, peer_error_from_host, setup,
};

fn fork_features() -> Vec<String> {
    let mut f: Vec<String> = FEATURES.iter().map(|s| (*s).to_owned()).collect();
    f.push("chat-fork-v1".into());
    f.push("chat-fork-summary-v1".into());
    f
}

fn source_messages() -> Vec<HostMsg> {
    vec![
        HostMsg {
            id: "u1".into(),
            role: "user".into(),
            content: "Why does the build fail?".into(),
            created_at: 1_100,
            attachments: None,
        },
        HostMsg {
            id: "a1".into(),
            role: "assistant".into(),
            content: "A missing token.".into(),
            created_at: 1_200,
            attachments: None,
        },
        HostMsg {
            id: "u2".into(),
            role: "user".into(),
            content: "Fix it.".into(),
            created_at: 1_300,
            attachments: Some(vec![
                json!({ "id": "stored-notes", "name": "notes.txt", "mimeType": "text/plain", "kind": "text", "size": 5, "text": "notes" }),
            ]),
        },
        HostMsg {
            id: "a2".into(),
            role: "assistant".into(),
            content: "Fixed.".into(),
            created_at: 1_400,
            attachments: None,
        },
    ]
}

struct ForkFixtureState {
    fork_requests: Vec<PeerRequest>,
    drop_fork_acks: usize,
    failure: Option<(ForkErrorCode, String)>,
}

/// The host's fork store: copies and refuses the way the real one does (TS's stand-in).
struct FixtureForks {
    host: Arc<Mutex<FakeHostState>>,
    fixture: Arc<Mutex<ForkFixtureState>>,
}

impl ChatForks for FixtureForks {
    fn supports_summaries(&self) -> bool {
        true
    }

    fn fork(&self, request: &ForkRequest, caller: &dyn ForkCaller) -> Result<Object, ForkFailure> {
        if let Some((code, message)) = self.fixture.lock().unwrap().failure.take() {
            return Err(ForkFailure::Fork(code, message));
        }
        let chat = {
            let st = self.host.lock().unwrap();
            if request.chat_id == "chat-1" {
                Some(st.chat())
            } else {
                st.forks.iter().find(|f| f.get("id").and_then(Value::as_str) == Some(request.chat_id.as_str())).cloned()
            }
        };
        let Some(chat) = chat else {
            return Err(ForkFailure::Fork(ForkErrorCode::NotFound, "The chat is no longer available.".into()));
        };
        caller.assert_source(&chat)?;
        (caller.admit_workspace(chat.get("workspaceId").and_then(Value::as_str).unwrap_or_default()).release)();
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(cut) =
            messages.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(request.message_id.as_str()))
        else {
            return Err(ForkFailure::Fork(
                ForkErrorCode::MessageNotFound,
                "That message is no longer in this chat.".into(),
            ));
        };
        let mut st = self.host.lock().unwrap();
        let id = format!("fork-{}", st.forks.len() + 1);
        let end = if request.position == "after" { cut + 1 } else { cut };
        let kept: Vec<Value> = messages[..end]
            .iter()
            .map(|m| {
                let mut copy = m.as_object().cloned().unwrap_or_default();
                let original = copy.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                copy.insert("id", format!("{id}-{original}").into());
                Value::Object(copy)
            })
            .collect();
        let mut forked = chat.clone();
        forked.insert("id", id.as_str().into());
        let title = chat.get("title").and_then(Value::as_str).unwrap_or_default();
        forked.insert("title", format!("{title} (fork)").into());
        let mut lineage = Object::new();
        lineage.insert("chatId", chat.get("id").cloned().unwrap_or(Value::Null));
        lineage.insert("messageId", request.message_id.as_str().into());
        lineage.insert("position", request.position.as_str().into());
        lineage.insert("at", 5_000.into());
        if let Some(instructions) = &request.summary {
            let mut summary = Object::new();
            summary.insert("state", "pending".into());
            let after = kept.last().and_then(|m| m.get("id")).cloned().unwrap_or(Value::Null);
            summary.insert("afterMessageId", after);
            if let Some(instructions) = instructions {
                summary.insert("instructions", instructions.as_str().into());
            }
            lineage.insert("summary", Value::Object(summary));
        }
        forked.insert("messages", Value::Array(kept));
        forked.insert("forkedFrom", Value::Object(lineage));
        st.forks.push(forked.clone());
        Ok(forked)
    }
}

/// The fork summarizer's settle step: moves a fork's summary on from `from`, or refuses like
/// the real summarizer.
struct FixtureSummaries(Arc<Mutex<FakeHostState>>);

impl FixtureSummaries {
    fn settle(&self, chat_id: &str, from: &str, next: impl FnOnce(&mut Object)) -> Result<Object, ForkSummaryFailure> {
        let mut st = self.0.lock().unwrap();
        let fork = st.forks.iter_mut().find(|f| f.get("id").and_then(Value::as_str) == Some(chat_id));
        let Some(fork) = fork else { return Err(ForkSummaryFailure::State("The fork summary changed.".into())) };
        let state =
            fork.get("forkedFrom").and_then(|l| l.get("summary")).and_then(|s| s.get("state")).and_then(Value::as_str);
        if state != Some(from) {
            return Err(ForkSummaryFailure::State("The fork summary changed.".into()));
        }
        if let Some(Value::Object(lineage)) = fork.get_mut("forkedFrom") {
            next(lineage);
        }
        let updated = fork.get("updatedAt").and_then(Value::as_i64).unwrap_or_default() + 1;
        fork.insert("updatedAt", updated.into());
        Ok(fork.clone())
    }
}

fn summary_mut(lineage: &mut Object) -> &mut Object {
    lineage.get_mut("summary").and_then(Value::as_object_mut).expect("summary")
}

impl ForkSummaryActions for FixtureSummaries {
    fn retry(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        self.settle(chat_id, "failed", |lineage| {
            let summary = summary_mut(lineage);
            summary.insert("state", "pending".into());
        })
    }
    fn skip(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        self.settle(chat_id, "failed", |lineage| {
            lineage.remove("summary");
        })
    }
    fn cancel(&self, chat_id: &str) -> bool {
        self.settle(chat_id, "pending", |lineage| {
            let summary = summary_mut(lineage);
            summary.insert("state", "failed".into());
            summary.insert("error", "Summary cancelled.".into());
        })
        .is_ok()
    }
}

/// Serves the fork and fork-summary routes from the host's real chat service.
fn forking_host(features: Vec<String>) -> (Arc<FakeHost>, Arc<Mutex<ForkFixtureState>>) {
    let fixture =
        Arc::new(Mutex::new(ForkFixtureState { fork_requests: Vec::new(), drop_fork_acks: 0, failure: None }));
    let fixture_c = fixture.clone();
    let host = FakeHost::new_with(
        "host_b",
        source_messages(),
        None,
        HostChatsConfig {
            models: None,
            configure: Some(Box::new(move |chats, state| {
                chats.with_forks(ForkDeps {
                    service: Arc::new(FixtureForks { host: state.clone(), fixture: fixture_c }),
                    admit_workspace: Arc::new(|_| WorkspaceAdmission {
                        is_aborted: Box::new(|| false),
                        release: Box::new(|| {}),
                    }),
                    summaries: Some(Arc::new(FixtureSummaries(state.clone()))),
                })
            })),
        },
    );
    let chats = Arc::downgrade(&host.chats);
    let fixture_c = fixture.clone();
    {
        let mut st = host.state.lock().unwrap();
        st.features = features;
        st.custom_route = Some(Arc::new(move |input, device_id| {
            let chats = chats.clone();
            let fixture = fixture_c.clone();
            Box::pin(async move {
                let url = url::Url::parse(&format!("https://host.invalid{}", input.path)).ok()?;
                let path = url.path().to_owned();
                let method = input.method.clone().unwrap_or_else(|| "GET".into());
                let chats = chats.upgrade()?;
                let rest = path.strip_prefix("/chats/")?;
                if let Some(chat_id) = rest.strip_suffix("/fork")
                    && method == "POST"
                {
                    fixture.lock().unwrap().fork_requests.push(input.clone());
                    let result = chats
                        .fork(
                            &device_id,
                            chat_id,
                            input.revision.as_deref().unwrap_or(""),
                            input.idempotency_key.as_deref().unwrap_or(""),
                            &input.body.clone().unwrap_or(Value::Null),
                        )
                        .await;
                    let mut fs = fixture.lock().unwrap();
                    if fs.drop_fork_acks > 0 {
                        fs.drop_fork_acks -= 1;
                        return Some(Err(PeerTransportError::new(
                            PeerTransportErrorCode::Unavailable,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )));
                    }
                    return Some(result.map_err(peer_error_from_host));
                }
                if let Some((chat_id, action)) = rest.split_once("/fork-summary/")
                    && method == "POST"
                {
                    let result = match action {
                        "retry" => chats.retry_fork_summary(chat_id),
                        "skip" => chats.skip_fork_summary(chat_id),
                        "cancel" => chats.cancel_fork_summary(chat_id),
                        _ => return None,
                    };
                    return Some(result.map_err(peer_error_from_host));
                }
                if rest.starts_with("fork-") && !rest.contains('/') && method == "GET" {
                    return Some(chats.get(rest).map_err(peer_error_from_host));
                }
                None
            })
        }));
    }
    (host, fixture)
}

fn fork_messages(host: &FakeHost, id: &str) -> Vec<String> {
    let st = host.state.lock().unwrap();
    let fork = st.forks.iter().find(|f| f.get("id").and_then(Value::as_str) == Some(id)).expect("fork");
    fork.get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|m| m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned())
        .collect()
}

fn fork_summary(host: &FakeHost, id: &str) -> Option<Value> {
    let st = host.state.lock().unwrap();
    let fork = st.forks.iter().find(|f| f.get("id").and_then(Value::as_str) == Some(id)).expect("fork");
    fork.get("forkedFrom").and_then(|l| l.get("summary")).cloned()
}

fn fork_count(host: &FakeHost) -> usize {
    host.state.lock().unwrap().forks.len()
}

struct Opened {
    host: Arc<FakeHost>,
    fixture: Arc<Mutex<ForkFixtureState>>,
    harness: SetupHarness,
    ledger: Arc<ChatIntentLedger>,
    revision: Option<String>,
    controls: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl Opened {
    /// A pane's session control for `chat_id`; every pane in the window shares the ledger.
    fn control(&self, chat_id: &str) -> Arc<ChatSessionControl> {
        let next = ChatSessionControl::new(
            self.harness.adapter.clone(),
            ChatSessionRef::new("host_b", chat_id),
            self.ledger.clone(),
        )
        .unwrap();
        self.controls.lock().unwrap().push(next.attach());
        next
    }
}

async fn open(features: Option<Vec<String>>) -> Opened {
    let (host, fixture) = forking_host(features.unwrap_or_else(fork_features));
    let harness = setup(host.clone(), "desktop", None).await;
    harness.open().await;
    let revision = harness.transcript().0.transcript.revision.clone();
    Opened {
        host,
        fixture,
        harness,
        ledger: Arc::new(ChatIntentLedger::default()),
        revision,
        controls: Mutex::new(Vec::new()),
    }
}

fn lineage(chat_id: &str, message_id: &str, position: &str) -> serde_json::Value {
    serde_json::json!({ "chatId": chat_id, "messageId": message_id, "position": position, "at": 5_000 })
}

/// ts: a fork whose answer is lost is retried under the same key and makes one copy on the host
#[tokio::test]
async fn a_fork_whose_answer_is_lost_is_retried_under_the_same_key_and_makes_one_copy_on_the_host() {
    let o = open(None).await;
    let revision = o.revision.as_deref();
    let first = o.control("chat-1");
    o.fixture.lock().unwrap().drop_fork_acks += 1;
    let err = first.fork("a1", "after", None, revision).await.unwrap_err();
    assert!(is_outcome_unknown(&err));
    assert_eq!(fork_count(&o.host), 1, "the host made the fork before its answer was lost");

    // The user leaves the chat and comes back: the reopened pane gets a new control.
    first.attach()();
    let pane = o.control("chat-1");
    let forked = pane.fork("a1", "after", None, revision).await.unwrap();
    assert_eq!(fork_count(&o.host), 1, "the retry replayed the first fork instead of copying again");
    assert_eq!(forked.id, "fork-1");
    assert_eq!(forked.title, "Release notes (fork)");
    assert_eq!(forked.forked_from, lineage("chat-1", "a1", "after"));
    assert!(forked.prefill.is_none(), "a fork after a reply hands nothing back to edit");
    {
        let fs = o.fixture.lock().unwrap();
        assert_eq!(fs.fork_requests.len(), 2);
        assert_eq!(fs.fork_requests[1].idempotency_key, fs.fork_requests[0].idempotency_key);
        assert_eq!(fs.fork_requests[0].revision.as_deref(), revision);
    }

    // A fork at another message is new work under a new key.
    pane.fork("a2", "after", None, revision).await.unwrap();
    assert_eq!(fork_count(&o.host), 2);
    {
        let fs = o.fixture.lock().unwrap();
        assert_ne!(fs.fork_requests[2].idempotency_key, fs.fork_requests[0].idempotency_key);
    }
    // Once the host answered, the same fork asked for again is a deliberate second copy.
    pane.fork("a1", "after", None, revision).await.unwrap();
    assert_eq!(fork_count(&o.host), 3);
    {
        let fs = o.fixture.lock().unwrap();
        assert_ne!(fs.fork_requests[3].idempotency_key, fs.fork_requests[0].idempotency_key);
    }
    assert_eq!(
        o.host.state.lock().unwrap().messages.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["u1", "a1", "u2", "a2"],
        "the source is untouched"
    );
    o.harness.close();
}

/// ts: a fork against a chat that changed on the host is refused and copies nothing
#[tokio::test]
async fn a_fork_against_a_chat_that_changed_on_the_host_is_refused_and_copies_nothing() {
    let o = open(None).await;
    o.host.append(HostMsg {
        id: "u3".into(),
        role: "user".into(),
        content: "One more thing".into(),
        created_at: 1_500,
        attachments: None,
    });
    let err = o.control("chat-1").fork("a1", "after", None, o.revision.as_deref()).await.unwrap_err();
    assert_eq!(err.remote_code.as_deref(), Some("revision_conflict"));
    assert_eq!(fork_count(&o.host), 0);
    o.harness.close();
}

/// ts: editing a prompt in a fork hands its text back and stages its files on the fork
#[tokio::test]
async fn editing_a_prompt_in_a_fork_hands_its_text_back_and_stages_its_files_on_the_fork() {
    let o = open(None).await;
    let forked = o.control("chat-1").fork("u2", "before", None, o.revision.as_deref()).await.unwrap();
    let prefill = forked.prefill.clone().expect("prefill");
    assert_eq!(prefill.text, "Fix it.");
    assert_eq!(prefill.attachment_ids.len(), 1, "the prompt's file was staged for the fork");
    assert_eq!(forked.forked_from, lineage("chat-1", "u2", "before"));
    assert_eq!(
        fork_messages(&o.host, &forked.id),
        vec!["Why does the build fail?", "A missing token."],
        "the fork stops before the prompt being edited"
    );
    o.harness.close();
}

/// ts: a host without fork support refuses forks before anything is sent
#[tokio::test]
async fn a_host_without_fork_support_refuses_forks_before_anything_is_sent() {
    let o = open(Some(FEATURES.iter().map(|s| (*s).to_owned()).collect())).await;
    assert!(!o.harness.adapter.capabilities().contains(&HostChatCapability::Fork));
    assert_eq!(
        o.control("chat-1").fork("a1", "after", None, o.revision.as_deref()).await.unwrap_err().code,
        "unsupported"
    );
    assert!(o.fixture.lock().unwrap().fork_requests.is_empty());
    o.harness.close();
}

/// ts: a host that forks but cannot summarize refuses only the summary actions
#[tokio::test]
async fn a_host_that_forks_but_cannot_summarize_refuses_only_the_summary_actions() {
    let mut feats: Vec<String> = FEATURES.iter().map(|s| (*s).to_owned()).collect();
    feats.push("chat-fork-v1".into());
    let o = open(Some(feats)).await;
    let pane = o.control("chat-1");
    assert_eq!(
        pane.fork("a1", "after", Some(HostChatForkSummaryInput { instructions: None }), o.revision.as_deref())
            .await
            .unwrap_err()
            .code,
        "unsupported"
    );
    assert!(o.fixture.lock().unwrap().fork_requests.is_empty());

    let forked = pane.fork("a1", "after", None, o.revision.as_deref()).await.unwrap();
    assert_eq!(fork_count(&o.host), 1);
    assert_eq!(o.control(&forked.id).fork_summary("skip").await.unwrap_err().code, "unsupported");
    assert_eq!(o.control(&forked.id).cancel_fork_summary().await.unwrap_err().code, "unsupported");
    o.harness.close();
}

/// ts: a fork with a summary can be cancelled, retried and skipped from the paired Mac
#[tokio::test]
async fn a_fork_with_a_summary_can_be_cancelled_retried_and_skipped_from_the_paired_mac() {
    let o = open(None).await;
    let forked = o
        .control("chat-1")
        .fork(
            "a1",
            "after",
            Some(HostChatForkSummaryInput { instructions: Some("the token".into()) }),
            o.revision.as_deref(),
        )
        .await
        .unwrap();
    assert_eq!(
        forked.forked_from.get("summary").cloned(),
        Some(serde_json::json!({ "state": "pending", "afterMessageId": "fork-1-a1", "instructions": "the token" }))
    );

    let fork = o.control(&forked.id);
    assert!(fork.cancel_fork_summary().await.unwrap());
    assert_eq!(fork_summary(&o.host, &forked.id).and_then(|s| s.get("state").cloned()), Some(json!("failed")));
    assert!(!fork.cancel_fork_summary().await.unwrap(), "nothing is running once it stopped");

    // The fork's own read carries the summary the feed leaves out.
    let read = o.harness.adapter.fork_lineage(&forked.id).await.unwrap().unwrap();
    let read_lineage = read.forked_from.clone().unwrap();
    assert_eq!(read_lineage["summary"]["state"], "failed");
    assert_eq!(read_lineage["summary"]["error"], "Summary cancelled.");

    let retried = fork.fork_summary("retry").await.unwrap();
    let retried_lineage = retried.forked_from.clone().unwrap();
    assert_eq!(retried_lineage["summary"]["state"], "pending");
    assert_eq!(retried_lineage["summary"]["instructions"], "the token", "a retry keeps the focus");
    assert_ne!(retried.revision, read.revision);

    assert_eq!(
        fork.fork_summary("skip").await.unwrap_err().remote_code.as_deref(),
        Some("revision_conflict"),
        "only a failed summary can be skipped"
    );
    fork.cancel_fork_summary().await.unwrap();
    let skipped = fork.fork_summary("skip").await.unwrap();
    assert!(skipped.forked_from.unwrap().get("summary").is_none(), "the fork continues as a plain fork");
    assert!(fork_summary(&o.host, &forked.id).is_none());
    o.harness.close();
}

/// ts: the host's refusals reach the pane with their codes and whether waiting helps
#[tokio::test]
async fn the_hosts_refusals_reach_the_pane_with_their_codes_and_whether_waiting_helps() {
    let o = open(None).await;
    let revision = o.revision.as_deref();
    o.fixture.lock().unwrap().failure = Some((ForkErrorCode::Busy, "A response is still running.".into()));
    let busy = o.control("chat-1").fork("a1", "after", None, revision).await.unwrap_err();
    assert_eq!(busy.remote_code.as_deref(), Some("operation_in_progress"));
    assert_eq!(busy.retryable, Some(true));

    o.fixture.lock().unwrap().failure = Some((ForkErrorCode::Unavailable, "Forking is turned off.".into()));
    let off = o.control("chat-1").fork("a1", "after", None, revision).await.unwrap_err();
    assert_eq!(off.remote_code.as_deref(), Some("operation_in_progress"));
    assert_ne!(off.retryable, Some(true));

    let gone = o.control("chat-1").fork("gone", "after", None, revision).await.unwrap_err();
    assert_eq!(gone.remote_code.as_deref(), Some("not_found"));
    assert_eq!(fork_count(&o.host), 0);

    let no_summary = o.control("chat-1").fork_summary("retry").await.unwrap_err();
    assert_eq!(
        no_summary.remote_code.as_deref(),
        Some("not_found"),
        "a chat that isn't a summarized fork has no summary"
    );
    o.harness.close();
}
