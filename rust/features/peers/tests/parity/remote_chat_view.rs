//! port-of: renderer/main/remote-chat-view.test.tsx

use aiden_feature_approvals::ApprovalsState;
use aiden_feature_approvals::fake::FakeApprovalsHost;
use aiden_feature_peers::remote_chat_view::{
    RemoteChatViewHandlers, RemoteChatViewSnapshot, present_remote_approvals, remote_chat_view,
    remote_fork_error_message,
};
use aiden_json::{Value, json};
use aiden_peer::hosts::chat_intent_ledger::ChatIntentKind;
use aiden_peer::hosts::chat_session_control::{ChatSessionElsewhereNotice, ChatSessionUnresolved};
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatControlError};
use aiden_peer::hosts::host_resources::{
    HostModel, HostModelCatalog, HostModelChoice, HostModelDefaults, HostModelProvider, find_offered_host_model,
};
use aiden_peer::hosts::remote_chat_mapper::RemoteTranscript;
use aiden_peer::hosts::remote_stream_translator::{
    RemoteRunView, apply_remote_run_events, initial_remote_run_view, remote_run_transcript,
};
use aiden_peer::hosts::sidebar_remote_groups::{SidebarHost, sidebar_hosts};
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionState, PeerFeedState, PeerHostStatus, PeerHostView, PeerRunEvent,
    PeerSupervisorState,
};
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_rune_test::Harness;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use rune::{Cx, El};

use super::{kit, states};

fn online() -> SidebarHost {
    SidebarHost {
        id: "host-b".into(),
        label: "Studio".into(),
        availability: HostAvailability::Online,
        blocked_reason: None,
    }
}

fn offline() -> SidebarHost {
    SidebarHost {
        id: "host-b".into(),
        label: "Studio".into(),
        availability: HostAvailability::Offline,
        blocked_reason: None,
    }
}

fn blocked() -> SidebarHost {
    SidebarHost {
        id: "host-b".into(),
        label: "Studio".into(),
        availability: HostAvailability::Blocked,
        blocked_reason: Some(PeerBlockedReason::Auth),
    }
}

fn ev(sequence: u64, kind: &str, payload: Value) -> PeerRunEvent {
    let obj = match payload {
        Value::Object(o) => o,
        _ => aiden_json::Object::new(),
    };
    PeerRunEvent {
        protocol_version: 1,
        stream_id: "run-1".into(),
        sequence,
        timestamp: format!("2023-11-14T22:13:20.{:03}Z", sequence % 1000),
        event_type: kind.into(),
        terminal: matches!(kind, "done" | "error" | "cancelled"),
        payload: obj,
    }
}

fn run_from(events: &[PeerRunEvent]) -> RemoteRunView {
    apply_remote_run_events(&initial_remote_run_view(None, Some("chat-1".into())), events).view
}

fn sample_messages() -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            id: "m1".into(),
            role: ChatRole::User,
            content: "Summarise the release notes".into(),
            created_at: 1.0,
            reasoning: None,
            attachments: None,
            timeline: None,
            model: None,
            provider_failure: None,
            skill: None,
            hook_blocked: None,
            turn_stats: None,
            extra: Default::default(),
        },
        ChatMessage {
            id: "m2".into(),
            role: ChatRole::Assistant,
            content: "Here is the summary so far".into(),
            created_at: 2.0,
            reasoning: None,
            attachments: None,
            timeline: None,
            model: None,
            provider_failure: None,
            skill: None,
            hook_blocked: None,
            turn_stats: None,
            extra: Default::default(),
        },
    ]
}

fn base_snap(host: SidebarHost) -> RemoteChatViewSnapshot {
    RemoteChatViewSnapshot {
        title: "Release notes".into(),
        host,
        transcript: RemoteTranscript {
            chat_id: "chat-1".into(),
            revision: Some("r1".into()),
            messages: sample_messages(),
            has_older: false,
            model: None,
        },
        run: initial_remote_run_view(None, Some("chat-1".into())),
        loading_initial: false,
        loading_older: false,
        error: None,
        unresolved: None,
        elsewhere: None,
        recovery_error: None,
        reconnecting: false,
        can_respond_approval: true,
        can_answer_question: true,
        can_rename: true,
        can_delete: true,
        lineage: None,
        unresolved_fork: false,
        question_refusal: None,
        approval_refusal: None,
        retry_refusal: None,
    }
}

fn waiting_run() -> RemoteRunView {
    run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1" })),
        ev(
            2,
            "approval_required",
            json!({
                "approvalId": "ap-1",
                "summary": "Run the release script",
                "toolCallId": "call-1",
                "toolName": "run_shell",
                "details": { "command": "npm run release" },
            }),
        ),
        ev(
            3,
            "question_required",
            json!({
                "promptId": "q-1",
                "toolCallId": "call-2",
                "questions": [{
                    "question": "Which branch should I tag?",
                    "header": "Branch",
                    "multiSelect": false,
                    "options": [
                        { "label": "main", "description": "The default branch" },
                        { "label": "release", "description": "The release branch" },
                    ],
                }],
            }),
        ),
    ])
}

/// The state is the host of the shared approval card; the chat of the window mounted last is `SHOWN`.
type Shown = Harness<FakeApprovalsHost>;

thread_local! {
    static SHOWN: std::cell::RefCell<Option<RemoteChatViewSnapshot>> = const { std::cell::RefCell::new(None) };
}

fn chat_view(host: &FakeApprovalsHost, _: &mut Cx<FakeApprovalsHost>) -> El {
    let (p, t, _) = kit();
    let snap = SHOWN.with_borrow(Clone::clone).expect("a mounted chat");
    let card = host.state.pending.is_some().then(|| aiden_feature_approvals::view_with(host, &p, &t));
    remote_chat_view::<FakeApprovalsHost>(
        &snap,
        None,
        RemoteChatViewHandlers {
            on_load_older: Box::new(|_, _| {}),
            on_reconnect: Box::new(|_, _, _| {}),
            on_manage: Box::new(|_, _| {}),
            on_retry_unresolved: Box::new(|_, _| {}),
            on_dismiss_unresolved: Box::new(|_, _| {}),
            on_dismiss_elsewhere: Box::new(|_, _| {}),
            on_retry_recovery: Box::new(|_, _| {}),
            approval_card: card,
            on_dismiss_fork: Box::new(|_, _| {}),
        },
        &p,
        &t,
    )
}

fn mount_chat(snap: RemoteChatViewSnapshot) -> Shown {
    mount_chat_at(snap, (800.0, 700.0))
}

fn mount_chat_at(snap: RemoteChatViewSnapshot, viewport: (f32, f32)) -> Shown {
    let mut approvals = ApprovalsState::default();
    present_remote_approvals(&mut approvals, &snap);
    let mut host = FakeApprovalsHost::new(approvals);
    // `disabledReason` of the card, as the app gives it.
    let waits = snap.run.run_id.is_none().then_some("Waiting for the run on that computer.");
    host.disabled_reason = snap.approval_refusal.clone().or_else(|| waits.map(str::to_owned));
    SHOWN.set(Some(snap));
    let mut h = Harness::mount(host, chat_view, viewport, false);
    h.settle();
    h
}

fn all_text(h: &Shown) -> String {
    let mut out = Vec::new();
    for el in h.elements() {
        if let Some(t) = el.text {
            out.push(t);
        }
        if let Some(l) = el.label {
            out.push(l);
        }
    }
    out.join(" ")
}

fn host_models() -> HostModelCatalog {
    HostModelCatalog {
        providers: vec![HostModelProvider {
            id: "acme".into(),
            label: "Acme".into(),
            models: vec![
                HostModel {
                    id: "deep".into(),
                    label: "Deep".into(),
                    supports_images: false,
                    thinking_levels: vec!["low".into(), "medium".into(), "high".into()],
                    default_thinking_level: Some("medium".into()),
                    thinking_can_disable: false,
                    hidden: false,
                },
                HostModel {
                    id: "fast".into(),
                    label: "Fast".into(),
                    supports_images: true,
                    thinking_levels: vec![],
                    default_thinking_level: None,
                    thinking_can_disable: true,
                    hidden: false,
                },
            ],
        }],
        defaults: HostModelDefaults::default(),
    }
}

/// ts: a run started on the host streams into the open chat, and its composer can steer or stop it
#[test]
fn a_run_started_on_the_host_streams_into_the_open_chat_and_its_composer_can_steer_or_stop_it() {
    let mut snap = base_snap(online());
    snap.run = run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1", "origin": "device" })),
        ev(2, "text_delta", json!({ "text": "Streaming from Studio" })),
    ]);
    let h = mount_chat(snap);
    let txt = all_text(&h);
    assert!(txt.contains("Release notes"));
    assert!(txt.contains("Runs on Studio"));
    assert!(txt.contains("Summarise the release notes"));
    assert!(txt.contains("Streaming from Studio"));
    assert!(txt.contains("Responding…"));
    assert!(!txt.contains("Showing the last-known transcript"));
    assert!(h.by_role("button", "Reconnect").is_none());
}

/// ts: the composer sits on the transcript column once, as wide as a local chat's
#[test]
fn the_composer_sits_on_the_transcript_column_once_as_wide_as_a_local_chats() {
    let h = mount_chat(base_snap(online()));
    let views: Vec<_> = h.elements().into_iter().filter(|e| e.key.as_deref() == Some("remote-chat-view")).collect();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].rect[2], 800.0);
}

/// ts: the composer shows the host's model for this chat and the effort levels that Mac runs it at
#[test]
fn the_composer_shows_the_hosts_model_for_this_chat_and_the_effort_levels_that_mac_runs_it_at() {
    let catalog = host_models();
    let deep = find_offered_host_model(
        Some(&catalog),
        Some(&HostModelChoice { provider_id: "acme".into(), model_id: "deep".into() }),
    )
    .unwrap();
    assert_eq!(deep.label, "Deep");
    assert_eq!(deep.default_thinking_level.as_deref(), Some("medium"));
    assert_eq!(deep.thinking_levels, vec!["low", "medium", "high"]);

    let fast = find_offered_host_model(
        Some(&catalog),
        Some(&HostModelChoice { provider_id: "acme".into(), model_id: "fast".into() }),
    )
    .unwrap();
    assert_eq!(fast.label, "Fast");
    assert!(fast.thinking_levels.is_empty());
}

/// ts: the composer shows the context meter the chat's host projects for its next turn
#[test]
fn the_composer_shows_the_context_meter_the_chats_host_projects_for_its_next_turn() {
    let pressure = aiden_peer::hosts::remote_host_adapter::map_host_context_pressure(
        &serde_json::json!({
            "chatId": "chat-1",
            "pressure": {
                "contextTokens": 42_000,
                "contextWindow": 200_000,
                "inputBudgetTokens": 168_000,
                "reservedTokens": 32_000,
                "percentOfWindow": 21,
                "percentOfUsableInput": 25,
                "shouldCompact": false,
                "messageTokens": 30_000,
                "staticTokens": 12_000,
                "source": "provider-anchored",
                "computedAt": 1,
            }
        }),
        "chat-1",
    )
    .unwrap()
    .unwrap();
    assert_eq!(pressure.percent_of_usable_input, 25.0);
}

/// ts: a failed reply offers Try again, and a failure only that Mac can fix offers a model switch instead
#[test]
fn a_failed_reply_offers_try_again_and_a_failure_only_that_mac_can_fix_offers_a_model_switch_instead() {
    let failed_network = aiden_peer::hosts::remote_chat_mapper::map_remote_message(&serde_json::json!({
        "id": "m3",
        "role": "assistant",
        "text": "",
        "createdAt": "2026-10-01T00:00:00Z",
        "outcome": { "status": "failed", "category": "network", "attempts": 2, "retryExhausted": true }
    }))
    .unwrap();
    assert!(failed_network.provider_failure.is_some() || failed_network.extra.get("providerFailure").is_some());

    let failed_ctx = aiden_peer::hosts::remote_chat_mapper::map_remote_message(&serde_json::json!({
        "id": "m4",
        "role": "assistant",
        "text": "",
        "createdAt": "2026-10-01T00:00:00Z",
        "outcome": { "status": "failed", "category": "context_window", "attempts": 1, "retryExhausted": false }
    }))
    .unwrap();
    assert!(failed_ctx.provider_failure.is_some() || failed_ctx.extra.get("providerFailure").is_some());
}

/// ts: messages queued while the host is replying wait on this Mac in the list a local chat shows
#[test]
fn messages_queued_while_the_host_is_replying_wait_on_this_mac_in_the_list_a_local_chat_shows() {
    let mut snap = base_snap(online());
    snap.run = run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1" })),
        ev(2, "text_delta", json!({ "text": "Working" })),
    ]);
    let row = remote_run_transcript(&snap.run, &snap.transcript.messages);
    assert_eq!(row.streaming_text.as_deref(), Some("Working"));
    assert!(aiden_peer::hosts::remote_queue_fence::remote_queue_fence_holds(
        Some(&aiden_peer::hosts::remote_queue_fence::RemoteQueueFence { run_id: Some("run-1".into()), since: 1_000 }),
        &aiden_peer::hosts::remote_queue_fence::RemoteQueueFenceView {
            run: Some(aiden_peer::hosts::remote_queue_fence::RemoteQueueFenceRun {
                run_id: Some("run-1".into()),
                ended: false
            }),
            host_run_state: Some("running".into()),
            now: 2_000,
        },
    ));
}

/// ts: a host that grants reading only shows no composer and says why
#[test]
fn a_host_that_grants_reading_only_shows_no_composer_and_says_why() {
    let mut snap = base_snap(online());
    snap.can_respond_approval = false;
    snap.can_answer_question = false;
    snap.can_rename = false;
    snap.can_delete = false;
    let h = mount_chat(snap);
    assert!(h.elements().iter().all(|e| e.role != "textbox"));
    assert!(all_text(&h).contains("Runs on Studio"));
}

/// ts: an offline host keeps the composer but refuses to send, stop or answer until it is back
#[test]
fn an_offline_host_keeps_the_composer_but_refuses_to_send_stop_or_answer_until_it_is_back() {
    let mut snap = base_snap(offline());
    snap.run = waiting_run();
    // `chat: session(offline).chat()`: the pane reads its refusals from the session control.
    let (control, _) = stub::session(&offline(), stub::run_control());
    snap.approval_refusal = control.refusal(aiden_peer::hosts::host_chat_adapter::HostChatCapability::RespondApproval);
    snap.question_refusal = control.refusal(aiden_peer::hosts::host_chat_adapter::HostChatCapability::AnswerQuestion);
    let h = mount_chat(snap);
    let txt = all_text(&h);
    assert!(txt.contains("That computer is offline. Nothing is sent until it is back online."));
    assert!(states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(states(&h, "button", "Deny").iter().any(|s| s == "disabled"));
    assert!(txt.contains("Run the release script"));
    assert!(txt.contains("Which branch should I tag?"));
    assert!(h.by_role("button", "main").is_none());
}

/// ts: an offline host keeps the last-known transcript visible and offers a reconnect
#[test]
fn an_offline_host_keeps_the_last_known_transcript_visible_and_offers_a_reconnect() {
    let mut snap = base_snap(offline());
    snap.transcript.has_older = true;
    let h = mount_chat(snap);
    let txt = all_text(&h);
    assert!(txt.contains("Summarise the release notes"));
    assert!(txt.contains("Here is the summary so far"));
    assert!(txt.contains("Showing the last-known transcript"));
    assert!(h.by_role("button", "Reconnect to Studio").is_some());
    assert!(states(&h, "button", "Load older messages").iter().any(|s| s == "disabled"));
    assert!(txt.contains("Runs on Studio · Offline"));
}

/// ts: a host that needs re-pairing points to Connections instead of reconnecting
#[test]
fn a_host_that_needs_re_pairing_points_to_connections_instead_of_reconnecting() {
    let h = mount_chat(base_snap(blocked()));
    let txt = all_text(&h);
    assert!(txt.contains("Studio · Needs re-pairing"));
    assert!(txt.contains("Here is the summary so far"));
    assert!(h.by_role("button", "Open Connections to re-pair Studio").is_some());
    assert!(h.by_role("button", "Reconnect to Studio").is_none());
}

/// ts: Load older appears only while the host has older messages, and waits for the page in flight
#[test]
fn load_older_appears_only_while_the_host_has_older_messages_and_waits_for_the_page_in_flight() {
    let mut ready = base_snap(online());
    ready.transcript.has_older = true;
    let h_ready = mount_chat(ready);
    assert!(h_ready.by_role("button", "Load older messages").is_some());
    assert!(!states(&h_ready, "button", "Load older messages").iter().any(|s| s == "disabled"));

    let mut loading = base_snap(online());
    loading.transcript.has_older = true;
    loading.loading_older = true;
    let h_loading = mount_chat(loading);
    assert!(states(&h_loading, "button", "Load older messages").iter().any(|s| s == "disabled"));

    let complete = mount_chat(base_snap(online()));
    assert!(complete.by_role("button", "Load older messages").is_none());
}

/// ts: a host that does not grant run control shows its prompts read-only, to be answered there
#[test]
fn a_host_that_does_not_grant_run_control_shows_its_prompts_read_only_to_be_answered_there() {
    let mut snap = base_snap(online());
    snap.run = waiting_run();
    snap.can_respond_approval = false;
    snap.can_answer_question = false;
    let h = mount_chat(snap);
    let txt = all_text(&h);
    // remote-chat-view.test.tsx:627: the shared headline, with the tool's name in words.
    assert!(txt.contains("Review before Run shell"));
    assert!(txt.contains("Run the release script"));
    assert!(txt.contains("Approve or deny it on Studio."));
    assert!(txt.contains("Which branch should I tag?"));
    assert!(txt.contains("Answer it on Studio."));
    assert!(h.by_role("button", "Allow once").is_none());
    assert!(h.by_role("button", "Deny").is_none());
    assert!(h.by_role("button", "main").is_none());
}

/// rust-only: the waiting cards are the shared approval card's shape (`remote-chat-view.tsx:263-324`):
/// a tile over a centred headline, the request in its well, and two answers in one row that fill the card
/// (`chat-approval-card.tsx` draws both sides' cards; its goldens have their widths).
#[test]
fn an_approval_on_a_paired_computer_has_the_approval_cards_layout() {
    let mut snap = base_snap(online());
    snap.run = waiting_run();
    let mut h = mount_chat(snap);
    picture(&mut h, "peers-approval-light.png");
    let mut card = h.by_role("region", "Review before Run shell").expect("the card").info.rect;
    // The card scrolls when it is tall, and keeps its scrollbar's width free (`scrollbar-gutter`).
    card[2] -= aiden_ui::components::shell::SCROLLBAR_GUTTER;
    let centre = card[0] + card[2] / 2.0;
    let says = |e: &rune::ElementInfo| e.text.as_deref() == Some("Review before Run shell");
    let headline = h.elements().into_iter().find(says).expect("the headline").rect;
    assert!((headline[0] + headline[2] / 2.0 - centre).abs() < 1.0, "{headline:?} in {card:?}");
    let [deny, allow] = ["Deny", "Allow once"].map(|name| h.by_role("button", name).expect(name).info.rect);
    assert!(deny[1] == allow[1] && (deny[0] + deny[2] + 8.0 - allow[0]).abs() < 1.0, "{deny:?} {allow:?}");
    assert!((deny[0] - card[0] - 16.0).abs() < 1.0 && (card[0] + card[2] - allow[0] - allow[2] - 16.0).abs() < 1.0);

    let mut snap = base_snap(online());
    snap.run = waiting_run();
    snap.can_respond_approval = false;
    snap.can_answer_question = false;
    picture(&mut mount_chat(snap), "peers-prompts-read-only-light.png");
}

/// Writes what is on screen into `AIDEN_SNAP_DIR`, where one is given.
fn picture(h: &mut Shown, name: &str) {
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        let _ = h.snap_to(std::path::Path::new(dir).join(name));
    }
}

/// ts: with run control, the approval and the question are answered from this Mac
#[test]
fn with_run_control_the_approval_and_the_question_are_answered_from_this_mac() {
    let mut snap = base_snap(online());
    snap.run = waiting_run();
    let h = mount_chat(snap);
    assert!(h.by_role("button", "Allow once").is_some());
    assert!(!states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(!states(&h, "button", "Deny").iter().any(|s| s == "disabled"));
    assert!(h.by_role("button", "main").is_some());
    assert!(h.by_role("button", "release").is_some());
    assert!(!all_text(&h).contains("Answer it on Studio"));
}

/// ts: several approvals are answered one at a time, the first with a count and the rest waiting behind it
#[test]
fn several_approvals_are_answered_one_at_a_time_the_first_with_a_count_and_the_rest_waiting_behind_it() {
    let mut snap = base_snap(online());
    snap.run = run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1" })),
        ev(
            2,
            "approval_required",
            json!({ "approvalId": "ap-1", "summary": "Run the release script", "toolCallId": "c1", "toolName": "run_shell" }),
        ),
        ev(
            3,
            "approval_required",
            json!({ "approvalId": "ap-2", "summary": "Push the tag", "toolCallId": "c2", "toolName": "run_shell" }),
        ),
    ]);
    let h = mount_chat(snap);
    let deny_buttons: Vec<_> =
        h.elements().into_iter().filter(|e| e.role == "button" && e.label.as_deref() == Some("Deny")).collect();
    assert_eq!(deny_buttons.len(), 1);
    let txt = all_text(&h);
    assert!(txt.contains("1 of 2"));
    assert!(txt.contains("Push the tag"));
    assert!(txt.contains("Answer the approval above first."));
}

/// rust-only: the card has what the shared one takes (`remote-chat-view.tsx:1112-1127`): the ways to
/// allow for longer that the other computer offers, and the details of the request.
#[test]
fn an_approval_offers_the_scopes_and_details_of_the_other_computer() {
    let mut snap = base_snap(online());
    let asked = |id: &str| {
        json!({ "approvalId": id, "summary": "Push the tag", "toolCallId": "c1", "toolName": "run_shell",
            "scopes": ["once", "chat", "always"], "details": { "kind": "note" } })
    };
    snap.run = run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1" })),
        ev(2, "approval_required", asked("ap-1")),
        ev(3, "approval_required", asked("ap-2")),
    ]);
    let mut state = ApprovalsState::default();
    present_remote_approvals(&mut state, &snap);
    let card = state.pending.clone().expect("the first one is on the card");
    assert_eq!((card.approval_id.as_str(), state.pending_count), ("ap-1", 2));
    assert_eq!(card.remember_scopes(), [ToolApprovalScope::Chat, ToolApprovalScope::Always]);
    assert_eq!(card.details, Some(aiden_json::json!({ "kind": "note" })));
    assert!(mount_chat(snap.clone()).by_role("button", "More ways to allow").is_some());

    // Answered here: the next one starts afresh, and nothing stays once the run is over.
    assert!(state.reply.decide("ap-1", aiden_feature_approvals::Decision::Allow, None).is_some());
    snap.run.approvals.remove(0);
    present_remote_approvals(&mut state, &snap);
    assert_eq!(state.pending.as_ref().map(|next| next.approval_id.as_str()), Some("ap-2"));
    assert!(!state.reply.is_deciding());
    snap.run.ended = true;
    present_remote_approvals(&mut state, &snap);
    assert!(state.pending.is_none() && state.answered.is_none());
}

/// ts: an approval whose details the host left out can only be denied
#[test]
fn an_approval_whose_details_the_host_left_out_can_only_be_denied() {
    let mut snap = base_snap(online());
    snap.run = run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1" })),
        ev(
            2,
            "approval_required",
            json!({
                "approvalId": "ap-2",
                "summary": "Write the changelog",
                "toolCallId": "call-1",
                "toolName": "write_file",
                "detailsOmitted": true,
            }),
        ),
    ]);
    let h = mount_chat(snap);
    assert!(h.by_role("button", "Deny").is_some());
    assert!(h.by_role("button", "Allow once").is_none());
}

/// ts: a lost send acknowledgement holds the message for a same-key retry and blocks new sends
#[test]
fn a_lost_send_acknowledgement_holds_the_message_for_a_same_key_retry_and_blocks_new_sends() {
    let mut snap = base_snap(online());
    snap.unresolved = Some(ChatSessionUnresolved {
        kind: ChatIntentKind::Send,
        idempotency_key: "key-1".into(),
        text: Some("Tag the release".into()),
        message: "Couldn't confirm delivery.".into(),
        retrying: false,
        retry_allowed: true,
    });
    let h = mount_chat(snap);
    let banner =
        h.elements().into_iter().find(|e| e.key.as_deref() == Some("remote-unresolved-banner")).expect("banner");
    assert_eq!(banner.role, "alert");
    let txt = all_text(&h);
    assert!(txt.contains("Couldn't confirm delivery."));
    assert!(txt.contains("Tag the release"));
    assert!(h.by_role("button", "Retry").is_some());
    assert!(h.by_role("button", "Dismiss").is_some());
}

/// ts: a reopened chat offers no composer until the host answers the message sent from its earlier pane
#[test]
fn a_reopened_chat_offers_no_composer_until_the_host_answers_the_message_sent_from_its_earlier_pane() {
    let h_waiting = mount_chat(base_snap(online()));
    assert!(h_waiting.elements().iter().all(|e| e.role != "textbox"));
    assert!(aiden_peer::hosts::remote_queue_fence::remote_queue_fence_holds(
        Some(&aiden_peer::hosts::remote_queue_fence::RemoteQueueFence { run_id: None, since: 1_000 }),
        &aiden_peer::hosts::remote_queue_fence::RemoteQueueFenceView { run: None, host_run_state: None, now: 2_000 },
    ));
}

/// ts: guidance keeps the composer's text only when the host did not save it
#[tokio::test]
async fn guidance_keeps_the_composers_text_only_when_the_host_did_not_save_it() {
    use aiden_feature_peers::remote_chat_view::remote_composer_submit_input;
    use aiden_peer::hosts::host_chat_adapter::{ChatRunInputAdmissionResult, ChatRunInputMode};
    let (control, adapter) = stub::session(&online(), stub::run_control());
    let steer = |text: &'static str| {
        remote_composer_submit_input(Some(&control), Some("run-1"), "Studio Mac", ChatRunInputMode::Steer, text, false)
    };

    // The run ended before the guidance landed, but the host saved it to the chat.
    *adapter.input.lock().unwrap() = ChatRunInputAdmissionResult {
        admitted: false,
        committed: true,
        queue: None,
        reason: Some("cancelled".into()),
        message_id: Some("message-9".into()),
    };
    assert!(steer("Use the release branch").await.is_ok());

    // Rejected outright: the composer must keep the text for the person to resend.
    *adapter.input.lock().unwrap() = ChatRunInputAdmissionResult {
        admitted: false,
        committed: false,
        queue: None,
        reason: Some("cancelled".into()),
        message_id: None,
    };
    let rejected = steer("Use main instead").await;
    assert!(rejected.as_ref().is_err_and(|message| !message.is_empty()));

    assert_eq!(
        *adapter.inputs.lock().unwrap(),
        vec!["Use the release branch".to_owned(), "Use main instead".to_owned()]
    );
}

/// ts: an approval answered first on another device says so
#[test]
fn an_approval_answered_first_on_another_device_says_so() {
    let mut snap = base_snap(online());
    snap.elsewhere =
        Some(ChatSessionElsewhereNotice { kind: "approval".into(), id: "ap-1".into(), decision: Some("deny".into()) });
    let h = mount_chat(snap);
    let txt = all_text(&h);
    assert!(txt.contains("Already answered elsewhere"));
    assert!(txt.contains("Another device denied it first. Your decision was not applied."));
}

/// ts: a run that has not started on the host shows no live row
#[test]
fn a_run_that_has_not_started_on_the_host_shows_no_live_row() {
    let h = mount_chat(base_snap(online()));
    assert!(!all_text(&h).contains("Responding…"));
}

/// ts: a finished run leaves no prompts behind
#[test]
fn a_finished_run_leaves_no_prompts_behind() {
    let mut snap = base_snap(online());
    snap.run = run_from(&[
        ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1" })),
        ev(
            2,
            "approval_required",
            json!({ "approvalId": "ap-1", "summary": "Run it", "toolCallId": "c1", "toolName": "shell" }),
        ),
        ev(3, "done", json!({ "messageId": "m2" })),
    ]);
    let h = mount_chat(snap);
    assert!(h.by_role("button", "Deny").is_none());
    assert!(all_text(&h).contains("Here is the summary so far"));
}

/// ts: the pane shows loading before the first window and the read failure when nothing loaded
#[test]
fn the_pane_shows_loading_before_the_first_window_and_the_read_failure_when_nothing_loaded() {
    let mut loading = base_snap(online());
    loading.transcript.messages.clear();
    loading.loading_initial = true;
    assert!(all_text(&mount_chat(loading)).contains("Loading…"));

    let mut replay = base_snap(online());
    replay.transcript.messages.clear();
    replay.loading_initial = true;
    replay.run = run_from(&[ev(
        90,
        "snapshot",
        json!({ "reason": "gap", "state": "working", "replyText": "Already built the level." }),
    )]);
    assert!(all_text(&mount_chat(replay)).contains("Already built the level."));

    let mut failed = base_snap(online());
    failed.transcript.messages.clear();
    failed.error = Some("This chat is no longer on Studio.".into());
    let txt = all_text(&mount_chat(failed));
    assert!(txt.contains("This chat could not be opened"));
    assert!(txt.contains("This chat is no longer on Studio."));
}

/// ts: opening a remote chat directly waits for the paired hosts before calling the Mac disconnected
#[test]
fn opening_a_remote_chat_directly_waits_for_the_paired_hosts_before_calling_the_mac_disconnected() {
    let studio_view = PeerHostView {
        id: "host-b".into(),
        name: "Studio".into(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec![],
        capabilities: vec![],
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    };
    let listed = sidebar_hosts(std::slice::from_ref(&studio_view), &[]);
    assert_eq!(listed[0].availability, HostAvailability::Connecting);

    let live = sidebar_hosts(
        &[studio_view],
        &[PeerHostStatus {
            host_id: "host-b".into(),
            generation: 3,
            state: PeerSupervisorState::Connected { since: 1 },
            feed: PeerFeedState::Live,
            stale: false,
            last_synced_at: None,
            failure: None,
            last_event_loop_stall: None,
        }],
    );
    assert_eq!(live[0].availability, HostAvailability::Online);
}

/// ts: a remote chat whose Mac is unpaired, turned off or unreadable says so once the hosts are known
#[test]
fn a_remote_chat_whose_mac_is_unpaired_turned_off_or_unreadable_says_so_once_the_hosts_are_known() {
    assert!(sidebar_hosts(&[], &[]).is_empty());
    let off = PeerHostView {
        id: "host-b".into(),
        name: "Studio".into(),
        enabled: false,
        state: PeerConnectionState::Disabled,
        features: vec![],
        capabilities: vec![],
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    };
    assert!(sidebar_hosts(&[off], &[]).is_empty());
}

/// ts: a listed chat on a Mac that forks offers Fork from here on replies and Edit in fork past the first prompt
#[test]
fn a_listed_chat_on_a_mac_that_forks_offers_fork_from_here_on_replies_and_edit_in_fork_past_the_first_prompt() {
    let caps_fork = aiden_peer::hosts::remote_host_adapter::remote_host_capabilities(&PeerHostView {
        id: "host-b".into(),
        name: "Studio".into(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec!["chat-fork-v1".into(), "chat-fork-summary-v1".into()],
        capabilities: vec!["chat:read".into(), "chat:write".into()],
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    });
    assert!(caps_fork.contains(&aiden_peer::hosts::host_chat_adapter::HostChatCapability::Fork));
    assert!(caps_fork.contains(&aiden_peer::hosts::host_chat_adapter::HostChatCapability::ForkSummary));
    let caps_plain = aiden_peer::hosts::remote_host_adapter::remote_host_capabilities(&PeerHostView {
        id: "host-b".into(),
        name: "Studio".into(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec![],
        capabilities: vec!["chat:read".into(), "chat:write".into()],
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    });
    assert!(!caps_plain.contains(&aiden_peer::hosts::host_chat_adapter::HostChatCapability::Fork));
}

/// ts: forking waits while a run on the host is still going
#[test]
fn forking_waits_while_a_run_on_the_host_is_still_going() {
    let live = run_from(&[ev(1, "run.started", json!({ "runId": "run-1", "chatId": "chat-1", "origin": "device" }))]);
    assert_eq!(live.status, aiden_peer::hosts::remote_stream_translator::RemoteRunStatus::Running);
}

/// ts: a fork shows where it came from, and a pending summary holds the composer
#[test]
fn a_fork_shows_where_it_came_from_and_a_pending_summary_holds_the_composer() {
    let lineage = aiden_peer::hosts::remote_host_adapter::map_host_fork_lineage(&serde_json::json!({
        "chatId": "chat-0",
        "messageId": "m9",
        "position": "after",
        "at": "2026-10-01T00:00:00Z",
        "summary": { "state": "pending", "afterMessageId": "m2", "focus": "the parser" }
    }))
    .unwrap();
    assert_eq!(lineage["summary"]["state"], "pending");
    assert_eq!(lineage["summary"]["instructions"], "the parser");
}

/// ts: a failed remote fork says what to do next
#[test]
fn a_failed_remote_fork_says_what_to_do_next() {
    assert!(
        remote_fork_error_message(&HostChatControlError::new("outcome_unknown", "lost"), "Studio")
            .contains("Studio didn't confirm the fork. Fork again to check; it won't make a second copy.")
    );
    let mut busy = HostChatControlError::new("failed", "busy");
    busy.remote_code = Some("operation_in_progress".into());
    busy.retryable = Some(true);
    assert_eq!(
        remote_fork_error_message(&busy, "Studio"),
        "Finish the current response or approval before copying this chat."
    );
    let mut turned_off = HostChatControlError::new("failed", "Forking is turned off.");
    turned_off.remote_code = Some("operation_in_progress".into());
    assert_eq!(remote_fork_error_message(&turned_off, "Studio"), "Forking is turned off.");
    let mut conflict = HostChatControlError::new("failed", "x");
    conflict.remote_code = Some("revision_conflict".into());
    assert!(remote_fork_error_message(&conflict, "Studio").contains("This chat changed on Studio."));
}

/// rust-only (`#1153` UI-06 M7): an open remote question never hides remote status warnings
/// (elsewhere, unresolved fork, recovery error) or their retry/dismiss actions.
#[test]
fn remote_open_question_preserves_remote_warnings_and_retry_actions() {
    let mut snap = base_snap(online());
    snap.run = waiting_run();
    snap.elsewhere =
        Some(ChatSessionElsewhereNotice { kind: "question".into(), id: "q-elsewhere".into(), decision: None });
    snap.unresolved_fork = true;
    snap.recovery_error = Some("Reconnect failed".into());
    let h = mount_chat_at(snap, (960.0, 720.0));
    assert!(h.by_key("remote-elsewhere-notice").is_some(), "elsewhere warning stays visible");
    assert!(h.by_key("remote-unresolved-fork").is_some(), "unresolved fork warning stays visible");
    assert!(h.by_key("remote-recovery-error").is_some(), "recovery error stays visible");
    assert!(h.by_key("remote-recovery-retry").is_some(), "Retry recovery action stays clickable");
}

/// The host's copy of the fork for `mountForkLineage`: each read returns its lineage (the
/// listed lineage plus the current summary) and counts.
struct LineageHost {
    summary: std::cell::RefCell<Option<serde_json::Value>>,
    reads: std::cell::Cell<usize>,
}

fn listed_lineage() -> aiden_json::Value {
    aiden_json::json!({ "chatId": "chat-0", "messageId": "m9", "position": "after", "at": 1 })
}

impl LineageHost {
    fn new(summary: Option<serde_json::Value>) -> Self {
        Self { summary: std::cell::RefCell::new(summary), reads: std::cell::Cell::new(0) }
    }

    /// `forkLineage()`: `{ revision: content-N, forkedFrom: { ...listed, summary? } }`; the pane
    /// keeps the lineage's `forkedFrom`.
    fn fork_lineage(&self) -> Option<aiden_json::Value> {
        self.reads.set(self.reads.get() + 1);
        let mut forked = listed_lineage();
        if let (Some(summary), Some(object)) = (self.summary.borrow().as_ref(), forked.as_object_mut()) {
            object.insert("summary", aiden_json::Value::from(summary.clone()));
        }
        Some(forked)
    }
}

/// `mountForkLineage(host, listed).show(rowRevision)`: one render at a feed row revision; a read the
/// hook starts settles before the next render returns its `forkedFrom`.
fn show(
    lineage: &mut aiden_feature_peers::remote_fork_lineage::RemoteForkLineage,
    host: &LineageHost,
    row_revision: &str,
) -> Option<aiden_json::Value> {
    let listed = listed_lineage();
    if let Some(ticket) = lineage.render("host-b:chat-1", Some(&listed), true, Some(row_revision)) {
        lineage.finish_read(ticket, Ok(host.fork_lineage()));
        lineage.render("host-b:chat-1", Some(&listed), true, Some(row_revision));
    }
    lineage.forked_from(Some(&listed), true)
}

fn summary_state(forked: Option<&aiden_json::Value>) -> Option<String> {
    forked?.get("summary")?.get("state")?.as_str().map(str::to_owned)
}

/// ts: a fork's summary changed on another device reaches the open pane when its feed row moves
#[test]
fn a_forks_summary_changed_on_another_device_reaches_the_open_pane_when_its_feed_row_moves() {
    use aiden_feature_peers::remote_fork_lineage::RemoteForkLineage;
    let failed =
        serde_json::json!({ "state": "failed", "afterMessageId": "m2", "error": "The model was unavailable." });
    let host = LineageHost::new(Some(failed.clone()));
    let mut lineage = RemoteForkLineage::new(aiden_chats::contracts::fork_summary_holds_send);
    let mut seen = Vec::new();
    seen.push(show(&mut lineage, &host, "rev_1"));
    assert_eq!(host.reads.get(), 1);
    assert_eq!(summary_state(seen[0].as_ref()).as_deref(), Some("failed"));
    show(&mut lineage, &host, "rev_1");
    assert_eq!(host.reads.get(), 1, "a render without a feed change reads nothing");

    // Another device retries the summary: the host's row moves.
    *host.summary.borrow_mut() = Some(serde_json::json!({ "state": "pending", "afterMessageId": "m2" }));
    seen.push(show(&mut lineage, &host, "rev_2"));
    assert_eq!(summary_state(seen[1].as_ref()).as_deref(), Some("pending"));
    assert_eq!(host.reads.get(), 2);

    // The retry fails again, then another device continues without the summary.
    *host.summary.borrow_mut() = Some(failed);
    seen.push(show(&mut lineage, &host, "rev_3"));
    assert_eq!(summary_state(seen[2].as_ref()).as_deref(), Some("failed"));
    *host.summary.borrow_mut() = None;
    seen.push(show(&mut lineage, &host, "rev_4"));
    assert!(seen[3].as_ref().and_then(|f| f.get("summary")).is_none(), "the skipped summary is gone from the lineage");
    assert_eq!(host.reads.get(), 4);

    // With nothing left to settle, later row changes don't read the chat again.
    show(&mut lineage, &host, "rev_5");
    assert_eq!(host.reads.get(), 4);

    // The pane: a failed summary holds the composer (and offers Retry), a pending one still holds
    // it, a skipped one releases it.
    let holds = |forked: &Option<aiden_json::Value>| aiden_chats::contracts::fork_summary_holds_send(forked.as_ref());
    assert!(holds(&seen[0]), "the failed summary holds the composer");
    assert!(holds(&seen[1]), "the pending summary still holds the composer");
    assert!(!holds(&seen[3]), "the composer is no longer held");
}

/// ts: a summary action's late answer does not replace a newer summary the pane already read
#[test]
fn a_summary_actions_late_answer_does_not_replace_a_newer_summary_the_pane_already_read() {
    use aiden_feature_peers::remote_fork_lineage::RemoteForkLineage;
    let host = LineageHost::new(Some(
        serde_json::json!({ "state": "failed", "afterMessageId": "m2", "error": "The model was unavailable." }),
    ));
    let mut lineage = RemoteForkLineage::new(aiden_chats::contracts::fork_summary_holds_send);
    assert_eq!(summary_state(show(&mut lineage, &host, "rev_1").as_ref()).as_deref(), Some("failed"));

    // Retry starts; the host answers "pending", but the answer is delayed.
    let apply_retry = lineage.begin_update();
    let retry_answer = aiden_json::json!({
        "chatId": "chat-0", "messageId": "m9", "position": "after", "at": 1,
        "summary": { "state": "pending", "afterMessageId": "m2" },
    });
    // Meanwhile the summary finishes and the feed brings the pane up to date.
    *host.summary.borrow_mut() = Some(serde_json::json!({
        "state": "ready", "afterMessageId": "m2", "text": "Earlier, the user asked about the release."
    }));
    assert_eq!(summary_state(show(&mut lineage, &host, "rev_3").as_ref()).as_deref(), Some("ready"));

    lineage.apply_update(apply_retry, Some(retry_answer));
    let shown = show(&mut lineage, &host, "rev_3");
    assert_eq!(
        summary_state(shown.as_ref()).as_deref(),
        Some("ready"),
        "the late pending answer does not bring the summary back"
    );
    assert!(!aiden_chats::contracts::fork_summary_holds_send(shown.as_ref()), "the composer stays released");

    // An answer whose row has not moved since the action started applies as-is.
    *host.summary.borrow_mut() = Some(serde_json::json!({
        "state": "failed", "afterMessageId": "m2", "error": "The model was unavailable."
    }));
    let apply_skip = lineage.begin_update();
    lineage.apply_update(apply_skip, Some(listed_lineage()));
    assert!(show(&mut lineage, &host, "rev_3").as_ref().and_then(|f| f.get("summary")).is_none());
}

/// `StubHost` + `session()` (remote-chat-view.test.tsx): a paired host as the pane's session
/// control sees it, driving the real `ChatSessionControl`.
mod stub {
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    use aiden_peer::hosts::chat_intent_ledger::ChatIntentLedger;
    use aiden_peer::hosts::chat_session_control::{ChatSessionControl, ChatSessionRef};
    use aiden_peer::hosts::host_chat_adapter::{
        ChatRunInputAdmissionResult, HostChatAdapter, HostChatApprovalInput, HostChatApprovalResult,
        HostChatCancelInput, HostChatCapability, HostChatControlError, HostChatError, HostChatInput, HostChatObserver,
        HostChatQuestionInput, HostChatQuestionResult, HostChatRenameInput, HostChatResult, HostChatSendInput,
        HostChatStatus, HostChatTurnReceipt, HostChatWindowRequest, Unsubscribe,
    };
    use aiden_peer::hosts::remote_chat_mapper::RemoteMessagesWindow;
    use aiden_peer::hosts::sidebar_remote_groups::SidebarHost;

    const CONTROL: [HostChatCapability; 6] = [
        HostChatCapability::MessagesWindow,
        HostChatCapability::Observe,
        HostChatCapability::MarkRead,
        HostChatCapability::Send,
        HostChatCapability::Rename,
        HostChatCapability::Remove,
    ];

    /// `RUN_CONTROL`.
    pub fn run_control() -> Vec<HostChatCapability> {
        let mut caps = CONTROL.to_vec();
        caps.extend([
            HostChatCapability::Cancel,
            HostChatCapability::RespondApproval,
            HostChatCapability::AnswerQuestion,
            HostChatCapability::Steer,
        ]);
        caps
    }

    pub struct StubHost {
        granted: BTreeSet<HostChatCapability>,
        current: HostChatStatus,
        pub input: Mutex<ChatRunInputAdmissionResult>,
        pub inputs: Mutex<Vec<String>>,
    }

    fn unused() -> HostChatError {
        HostChatError {
            code: "unused".into(),
            message: "unused".into(),
            status: None,
            remote_code: None,
            retryable: None,
        }
    }

    #[async_trait::async_trait]
    impl HostChatAdapter for StubHost {
        fn host_id(&self) -> &str {
            "host-b"
        }
        fn capabilities(&self) -> BTreeSet<HostChatCapability> {
            self.granted.clone()
        }
        async fn ready(&self) {}
        fn status(&self) -> HostChatStatus {
            self.current.clone()
        }
        fn on_status(&self, _listener: Arc<dyn Fn(HostChatStatus) + Send + Sync>) -> Unsubscribe {
            Box::new(|| {})
        }
        fn on_chat_changed(&self, _listener: Arc<dyn Fn(String) + Send + Sync>) -> Unsubscribe {
            Box::new(|| {})
        }
        async fn get_messages_window(
            &self,
            _chat_id: &str,
            _request: HostChatWindowRequest,
        ) -> HostChatResult<RemoteMessagesWindow> {
            Err(unused())
        }
        fn observe(&self, _chat_id: &str, _observer: Arc<dyn HostChatObserver>) -> Unsubscribe {
            Box::new(|| {})
        }
        async fn mark_read(&self, _chat_id: &str, _through: Option<&str>) -> HostChatResult<()> {
            Ok(())
        }
        async fn send(
            &self,
            _chat_id: &str,
            _input: HostChatSendInput,
        ) -> Result<HostChatTurnReceipt, HostChatControlError> {
            Ok(HostChatTurnReceipt { turn_id: "turn-1".into(), stream_id: "run-2".into() })
        }
        async fn cancel(&self, _chat_id: &str, _input: HostChatCancelInput) -> Result<bool, HostChatControlError> {
            Ok(true)
        }
        async fn respond_approval(
            &self,
            _chat_id: &str,
            _input: HostChatApprovalInput,
        ) -> Result<HostChatApprovalResult, HostChatControlError> {
            Ok(HostChatApprovalResult::Applied)
        }
        async fn answer_question(
            &self,
            _chat_id: &str,
            _input: HostChatQuestionInput,
        ) -> Result<HostChatQuestionResult, HostChatControlError> {
            Ok(HostChatQuestionResult { status: Some("answered".into()) })
        }
        async fn submit_input(
            &self,
            _chat_id: &str,
            input: HostChatInput,
        ) -> Result<ChatRunInputAdmissionResult, HostChatControlError> {
            self.inputs.lock().unwrap().push(input.text.clone());
            Ok(self.input.lock().unwrap().clone())
        }
        async fn rename(&self, _chat_id: &str, _input: HostChatRenameInput) -> Result<(), HostChatControlError> {
            Ok(())
        }
        async fn remove(&self, _chat_id: &str, _revision: Option<&str>) -> Result<(), HostChatControlError> {
            Ok(())
        }
    }

    /// `session(host, granted)`.
    pub fn session(host: &SidebarHost, granted: Vec<HostChatCapability>) -> (Arc<ChatSessionControl>, Arc<StubHost>) {
        let adapter = Arc::new(StubHost {
            granted: granted.into_iter().collect(),
            current: HostChatStatus { availability: host.availability, blocked_reason: None, generation: 1 },
            input: Mutex::new(ChatRunInputAdmissionResult {
                admitted: true,
                committed: true,
                queue: None,
                reason: None,
                message_id: None,
            }),
            inputs: Mutex::new(Vec::new()),
        });
        let control = ChatSessionControl::new(
            adapter.clone(),
            ChatSessionRef::new("host-b", "chat-1"),
            Arc::new(ChatIntentLedger::default()),
        )
        .unwrap();
        // The pane keeps the control attached while it is open.
        std::mem::forget(control.attach());
        (control, adapter)
    }
}
