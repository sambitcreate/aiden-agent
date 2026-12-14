//! port-of: renderer/components/follow-through-chips.test.tsx
//!
//! The notice card cases (`AgentNoticeCard`). React renders the card alone; here it is the real
//! transcript row a user message carrying `notice` becomes. The chip cases run against the Rune
//! `FollowThroughChipList` in aiden-feature-composer's parity suite (same `port-of`).

use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, AgentNoticeV1, agent_notice, fence_as_data};
use serde_json::json;

use crate::support::{H, host, mount, nodes, press};

fn notice(source: AgentNoticeSource, tone: AgentNoticeTone, title: &str, summary: &str) -> AgentNoticeV1 {
    agent_notice(source, tone, title, summary, false).expect("a valid notice")
}

/// `render(<AgentNoticeCard notice content />)`: the notice as the transcript stores it.
fn mount_card(notice: &AgentNoticeV1, content: &str) -> H {
    mount(host(json!([{
        "id": "m1",
        "role": "user",
        "content": content,
        "createdAt": 1,
        "notice": {
            "version": notice.version,
            "source": notice.source.as_str(),
            "tone": notice.tone.as_str(),
            "title": notice.title,
            "summary": notice.summary,
        },
    }])))
}

/// The live texts inside the card named `name` (`within(card)`).
fn card_texts(h: &H, name: &str) -> Vec<String> {
    let card = h.by_role("note", name).unwrap_or_else(|| panic!("no note {name:?}"));
    let prefix = format!("{}/", card.info.path);
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect()
}

/// ts: a notice card shows its heading and opens to exactly what the agent was told
#[test]
fn a_notice_card_shows_its_heading_and_opens_to_exactly_what_the_agent_was_told() {
    let output = "FAIL src/export.test.ts\n  expected 2, got 3";
    let content = format!("[Aiden follow-up: done-when check]\n\n{}", fence_as_data("The check's output", output));
    let mut h = mount_card(
        &notice(
            AgentNoticeSource::Check,
            AgentNoticeTone::Failure,
            "Check failed",
            "npm test · exit code 1 · check 1 of 5",
        ),
        &content,
    );
    let name = "Done-when check: Check failed";
    assert!(card_texts(&h, name).iter().any(|t| t == "npm test · exit code 1 · check 1 of 5"));
    assert!(!card_texts(&h, name).iter().any(|t| t.contains("expected 2, got 3")), "the output stays folded away");
    let expanded = |h: &H| {
        nodes(h)
            .iter()
            .find(|(r, n, _)| r == "button" && n == "Details")
            .map(|(_, _, s)| s.iter().any(|x| x == "expanded"))
    };
    assert_eq!(expanded(&h), Some(false));
    press(&mut h, "Details");
    h.settle();
    assert_eq!(expanded(&h), Some(true));
    let texts = card_texts(&h, name);
    assert!(texts.iter().any(|t| t == "What Aiden told the agent"), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("expected 2, got 3")), "{texts:?}");
}

/// ts: a check-back notice card reads as the agent checking back
#[test]
fn a_check_back_notice_card_reads_as_the_agent_checking_back() {
    let h = mount_card(
        &notice(
            AgentNoticeSource::CheckBack,
            AgentNoticeTone::Info,
            "Checking back",
            "See whether the deploy finished",
        ),
        "[Aiden follow-up: check-back]",
    );
    assert!(card_texts(&h, "Check-back: Checking back").iter().any(|t| t == "See whether the deploy finished"));
}

/// ts: a started chat's notice card names it as a started chat
#[test]
fn a_started_chat_s_notice_card_names_it_as_a_started_chat() {
    let h = mount_card(
        &notice(
            AgentNoticeSource::Chat,
            AgentNoticeTone::Failure,
            "2 started chats ended",
            "Docs: finished · Tests: stopped with an error",
        ),
        "Chats this chat started have ended.",
    );
    assert!(
        card_texts(&h, "Started chat: 2 started chats ended")
            .iter()
            .any(|t| t == "Docs: finished · Tests: stopped with an error")
    );
}
