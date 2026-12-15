//! port-of: renderer/shared/live-chat-tools.test.ts

use aiden_live::live_chat_tools::{
    LIVE_CHAT_MAX_NOTE_CHARS, LIVE_CHAT_MAX_READ_CHARS, LIVE_CHAT_MAX_READ_MESSAGES, LiveChatCandidate,
    LiveChatFindResult, LiveChatNotice, LiveChatRole, LiveChatSendAction, LiveChatSendMode, LiveChatSendState,
    LiveChatTimelineStep, LiveChatTranscriptMessage, LiveWorkspaceCandidate, decide_live_chat_send, errors,
    find_live_chat, find_live_workspace, live_chat_note_text, live_chat_transcript, redact_live_chat_secrets,
};

fn user(content: &str) -> LiveChatTranscriptMessage {
    LiveChatTranscriptMessage::user(content)
}

fn assistant(content: &str) -> LiveChatTranscriptMessage {
    LiveChatTranscriptMessage::assistant(content)
}

/// ts: read keeps at most 20 of the newest messages, oldest first
#[test]
fn read_keeps_at_most_20_of_the_newest_messages_oldest_first() {
    let messages: Vec<_> = (0..30).map(|i| user(&format!("message {i}"))).collect();
    let read = live_chat_transcript(&messages, Some(500));
    assert_eq!(read.messages.len(), LIVE_CHAT_MAX_READ_MESSAGES);
    assert_eq!(read.messages[0].text, "message 10");
    assert_eq!(read.messages.last().unwrap().text, "message 29");
    assert!(read.truncated);
    let small = live_chat_transcript(&messages[..3], Some(10));
    assert_eq!(
        small.messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
        vec!["message 0", "message 1", "message 2"]
    );
    assert!(!small.truncated);
}

/// ts: read stays within 12,000 characters and drops the oldest text first
#[test]
fn read_stays_within_12_000_characters_and_drops_the_oldest_text_first() {
    let messages = vec![user(&"A".repeat(9_000)), assistant(&"B".repeat(5_000)), user("newest question")];
    let read = live_chat_transcript(&messages, Some(20));
    let total: usize = read.messages.iter().map(|message| message.text.encode_utf16().count()).sum();
    assert!(total <= LIVE_CHAT_MAX_READ_CHARS, "read {total} characters");
    assert_eq!(read.messages.last().unwrap().text, "newest question");
    assert_eq!(read.messages[read.messages.len() - 2].text, "B".repeat(5_000));
    assert!(read.messages[0].text.ends_with('A'), "an oversized message keeps its newest end");
    assert!(read.messages[0].text.starts_with('…'));
    assert!(read.truncated);
}

/// ts: read summarises tool activity to one line, counts attachments and hides credentials
#[test]
fn read_summarises_tool_activity_to_one_line_counts_attachments_and_hides_credentials() {
    let mut voice_user = user("Deploy with key sk-abcdefghijklmnop please");
    voice_user.attachments = 2;
    voice_user.input_source = Some("voice".to_owned());
    let mut assistant_message = assistant("Deployed.");
    assistant_message.timeline_steps = vec![
        LiveChatTimelineStep { kind: "thinking".to_owned(), tool_name: None },
        LiveChatTimelineStep { kind: "tool".to_owned(), tool_name: Some("run_command".to_owned()) },
        LiveChatTimelineStep { kind: "tool".to_owned(), tool_name: Some("run_command".to_owned()) },
        LiveChatTimelineStep { kind: "tool".to_owned(), tool_name: Some("read_file".to_owned()) },
    ];
    let mut notice_user = user("[Aiden follow-up]\n```\nfull log\n```");
    notice_user.notice =
        Some(LiveChatNotice { title: "Background job ended".to_owned(), summary: "exit code 1".to_owned() });
    let mut system = LiveChatTranscriptMessage::system("private system text");
    system.role = LiveChatRole::System;
    let read = live_chat_transcript(&[voice_user, assistant_message, system, notice_user], None);
    assert_eq!(read.messages.len(), 3);
    assert_eq!(read.messages[0].text, "Deploy with key [hidden] please\n[2 attachments]");
    assert!(read.messages[0].by_voice);
    assert_eq!(read.messages[1].text, "[Used tools: run_command ×2, read_file]\nDeployed.");
    assert_eq!(read.messages[2].text, "[Notice] Background job ended: exit code 1");
}

/// ts: auto sends when the chat is idle and steers while it works
#[test]
fn auto_sends_when_the_chat_is_idle_and_steers_while_it_works() {
    let idle = LiveChatSendState {
        busy: false,
        steer_available: false,
        queue_available: true,
        has_queued: false,
        queue_paused: false,
    };
    let working = LiveChatSendState {
        busy: true,
        steer_available: true,
        queue_available: true,
        has_queued: false,
        queue_paused: false,
    };
    assert_eq!(decide_live_chat_send(LiveChatSendMode::Auto, idle), LiveChatSendAction::Send);
    assert_eq!(decide_live_chat_send(LiveChatSendMode::Auto, working), LiveChatSendAction::Steer);
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Auto, LiveChatSendState { steer_available: false, ..working }),
        LiveChatSendAction::Queue
    );
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Auto, LiveChatSendState { has_queued: true, ..idle }),
        LiveChatSendAction::Queue
    );
    assert_eq!(
        decide_live_chat_send(
            LiveChatSendMode::Auto,
            LiveChatSendState { queue_available: false, has_queued: true, ..idle }
        ),
        LiveChatSendAction::Send
    );
}

/// ts: a paused queue refuses the messages that would wait in it
#[test]
fn a_paused_queue_refuses_the_messages_that_would_wait_in_it() {
    let paused = LiveChatSendState {
        busy: true,
        steer_available: false,
        queue_available: true,
        has_queued: true,
        queue_paused: true,
    };
    assert_eq!(decide_live_chat_send(LiveChatSendMode::Auto, paused), LiveChatSendAction::Refuse(errors::QUEUE_PAUSED));
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Auto, LiveChatSendState { steer_available: true, ..paused }),
        LiveChatSendAction::Steer
    );
    assert!(matches!(
        decide_live_chat_send(LiveChatSendMode::Auto, LiveChatSendState { busy: false, ..paused }),
        LiveChatSendAction::Refuse(_)
    ));
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Auto, LiveChatSendState { busy: false, has_queued: false, ..paused }),
        LiveChatSendAction::Send
    );
}

/// ts: steer and queue are refused with a reason when the chat can't take them
#[test]
fn steer_and_queue_are_refused_with_a_reason_when_the_chat_cant_take_them() {
    let idle = LiveChatSendState {
        busy: false,
        steer_available: false,
        queue_available: true,
        has_queued: false,
        queue_paused: false,
    };
    let working = LiveChatSendState {
        busy: true,
        steer_available: false,
        queue_available: false,
        has_queued: false,
        queue_paused: false,
    };
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Steer, idle),
        LiveChatSendAction::Refuse(errors::NOTHING_TO_STEER)
    );
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Steer, working),
        LiveChatSendAction::Refuse(errors::CANNOT_STEER)
    );
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Queue, working),
        LiveChatSendAction::Refuse(errors::CANNOT_QUEUE)
    );
    assert_eq!(decide_live_chat_send(LiveChatSendMode::Queue, idle), LiveChatSendAction::Send);
    assert_eq!(
        decide_live_chat_send(LiveChatSendMode::Queue, LiveChatSendState { queue_available: true, ..working }),
        LiveChatSendAction::Queue
    );
}

fn chats() -> Vec<LiveChatCandidate> {
    vec![
        LiveChatCandidate { id: "a".into(), title: "Fix login".into(), updated_at: 10 },
        LiveChatCandidate { id: "b".into(), title: "Fix login page styles".into(), updated_at: 30 },
        LiveChatCandidate { id: "c".into(), title: "Release notes for 0.70".into(), updated_at: 20 },
        LiveChatCandidate { id: "d".into(), title: "Plan the offsite".into(), updated_at: 40 },
        LiveChatCandidate { id: "e".into(), title: "Plan the launch".into(), updated_at: 50 },
        LiveChatCandidate { id: "f".into(), title: "Plan the budget".into(), updated_at: 5 },
        LiveChatCandidate { id: "g".into(), title: "Plan the hiring".into(), updated_at: 1 },
    ]
}

/// ts: find opens the one chat that clearly matches
#[test]
fn find_opens_the_one_chat_that_clearly_matches() {
    let list = chats();
    assert_eq!(find_live_chat(&list, "fix login"), LiveChatFindResult::Open(list[0].clone()));
    assert_eq!(find_live_chat(&list, "release notes"), LiveChatFindResult::Open(list[2].clone()));
    assert!(
        matches!(find_live_chat(&list, "Releese notes 0.70"), LiveChatFindResult::Open(_)),
        "one wrong word still finds it"
    );
    assert_eq!(find_live_chat(&list, "the offsite"), LiveChatFindResult::Open(list[3].clone()));
    assert_eq!(find_live_chat(&list, "Café menu"), LiveChatFindResult::None);
    let cafe = vec![LiveChatCandidate { id: "x".into(), title: "Café menu".into(), updated_at: 1 }];
    assert!(matches!(find_live_chat(&cafe, "cafe menu"), LiveChatFindResult::Open(_)));
}

/// ts: find opens nothing when several match about equally and offers the top three, newest first
#[test]
fn find_opens_nothing_when_several_match_about_equally_and_offers_the_top_three_newest_first() {
    let list = chats();
    assert_eq!(
        find_live_chat(&list, "plan"),
        LiveChatFindResult::Ambiguous {
            titles: vec!["Plan the launch".into(), "Plan the offsite".into(), "Plan the budget".into()]
        }
    );
    let twins = vec![
        LiveChatCandidate { id: "1".into(), title: "Standup".into(), updated_at: 1 },
        LiveChatCandidate { id: "2".into(), title: "Standup".into(), updated_at: 2 },
    ];
    assert_eq!(
        find_live_chat(&twins, "standup"),
        LiveChatFindResult::Ambiguous { titles: vec!["Standup".into(), "Standup".into()] }
    );
}

/// ts: a workspace is matched by name, and an unclear name matches none
#[test]
fn a_workspace_is_matched_by_name_and_an_unclear_name_matches_none() {
    let workspaces = vec![
        LiveWorkspaceCandidate { id: "w1".into(), name: "Website".into() },
        LiveWorkspaceCandidate { id: "w2".into(), name: "Website docs".into() },
        LiveWorkspaceCandidate { id: "w3".into(), name: "Mobile app".into() },
    ];
    assert_eq!(find_live_workspace(&workspaces, "website").map(|w| w.id), Some("w1".into()));
    assert_eq!(find_live_workspace(&workspaces, "mobile").map(|w| w.id), Some("w3".into()));
    assert_eq!(find_live_workspace(&workspaces, "web"), None);
    assert_eq!(find_live_workspace(&workspaces, "backend"), None);
    let mut twins = workspaces.clone();
    twins.push(LiveWorkspaceCandidate { id: "w4".into(), name: "Mobile app".into() });
    assert_eq!(find_live_workspace(&twins, "mobile app"), None);
    assert_eq!(find_live_workspace(&twins, "mobile"), None);
    assert_eq!(find_live_workspace(&twins, "website").map(|w| w.id), Some("w1".into()));
}

/// ts: secret assignments and private key blocks never reach Live, while ordinary text does
#[test]
fn secret_assignments_and_private_key_blocks_never_reach_live_while_ordinary_text_does() {
    let text = [
        "DB_PASSWORD=hunter2",
        "export GITHUB_TOKEN=abc123",
        "OPENAI_API_KEY: sk-example",
        "client-secret = shh",
        "Password: letmein",
        "TOKENIZER=fast",
        "PASSAGE=keep this",
        "Note: the build passed",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "b3BlbnNzaC1rZXktdjEAAAAA",
        "-----END OPENSSH PRIVATE KEY-----",
        "after the key",
    ]
    .join("\n");
    let redacted = redact_live_chat_secrets(&text);
    for secret in ["hunter2", "abc123", "sk-example", "shh", "letmein", "b3BlbnNzaC1rZXktdjEAAAAA"] {
        assert!(!redacted.contains(secret), "{secret}");
    }
    for kept in ["DB_PASSWORD=", "TOKENIZER=fast", "PASSAGE=keep this", "Note: the build passed", "after the key"] {
        assert!(redacted.contains(kept), "{kept}");
    }
    assert_eq!(redact_live_chat_secrets("see\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow"), "see\n[hidden key]");
    let read = live_chat_transcript(&[assistant("Set AWS_SECRET_ACCESS_KEY=wJalrXUt and retry.")], None);
    assert!(!read.messages[0].text.contains("wJalrXUt"));
    assert_eq!(redact_live_chat_secrets("Fix login DB_PASSWORD: hunter2"), "Fix login DB_PASSWORD: [hidden]");
    assert_eq!(
        redact_live_chat_secrets("Fix login DB_PASSWORD: correct horse battery staple"),
        "Fix login DB_PASSWORD: [hidden]"
    );
    assert_eq!(redact_live_chat_secrets("Deploy API_KEY = sk-live now"), "Deploy API_KEY = [hidden] now");
    assert_eq!(redact_live_chat_secrets("Open https://example.com: done"), "Open https://example.com: done");
}

/// ts: notes are one short sentence that never carries more than the title
#[test]
fn notes_are_one_short_sentence_that_never_carries_more_than_the_title() {
    use aiden_live::live_chat_tools::LiveChatNoteKind;
    assert_eq!(
        live_chat_note_text(LiveChatNoteKind::Finished, "Fix login"),
        "The chat “Fix login” finished its reply."
    );
    assert_eq!(
        live_chat_note_text(LiveChatNoteKind::Failed, "Fix login"),
        "The chat “Fix login” stopped with an error."
    );
    assert_eq!(
        live_chat_note_text(LiveChatNoteKind::Approval, "Fix login"),
        "The chat “Fix login” is waiting for an approval."
    );
    let long = live_chat_note_text(
        LiveChatNoteKind::Question,
        &format!("{}ghp_abcdefghijklmnopqrstuvwxyz", "Very long title ".repeat(40)),
    );
    assert!(long.encode_utf16().count() <= LIVE_CHAT_MAX_NOTE_CHARS);
    assert!(!long.contains("ghp_"));
}
