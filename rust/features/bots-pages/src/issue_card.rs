//! A "Needs you" issue in the Bot's own chat: `BotIssueCard` with `inChat`
//! (`renderer/main/bots/bot-chat-pane.tsx`).

use aiden_ui::Pal;
use aiden_ui::typo::Type;
use rune::El;
use serde_json::Value;

pub mod bot_issue_card;

use self::bot_issue_card::{
    BotIssue, BotIssueAction, BotIssueAnswer, BotIssueCard, BotIssueKind, RESUME_RUN_KEY, bot_issue_action_key,
    bot_issue_card,
};
use crate::ActionCallback;
use crate::chat_pane::{BotCard, BotChatPaneAction, BotChatPaneState};

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn action(value: &Value) -> Option<BotIssueAction> {
    BotIssueAction::from_parts(text(value, "kind"), text(value, "section"), text(value, "routineId"))
}

/// The busy key of an answer on its way to the host.
pub(crate) fn action_key(value: &Value) -> String {
    action(value).as_ref().map(bot_issue_action_key).unwrap_or_default()
}

/// The card of open issue `issue_id`.
pub(crate) fn in_chat_issue_card<S: 'static>(
    state: &BotChatPaneState,
    issue_id: &str,
    issue: &Value,
    on_action: &ActionCallback<S, BotChatPaneAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let offered = issue.get("actions").and_then(Value::as_array).cloned().unwrap_or_default();
    let shown = BotIssue {
        // `BotIssueKind` has five values; one from a newer Aiden still gets a card.
        kind: BotIssueKind::from_id(text(issue, "kind")).unwrap_or(BotIssueKind::PreflightFailed),
        dedupe_key: text(issue, "dedupeKey").to_owned(),
        title: text(issue, "title").to_owned(),
        body: text(issue, "body").to_owned(),
        actions: offered.iter().filter_map(action).collect(),
    };
    let card = BotIssueCard {
        key: "bcp-issue-card",
        issue: &shown,
        busy: state
            .card_busy(&BotCard::Issue { issue_id: issue_id.to_owned() })
            .or_else(|| state.resume_sending.then_some(RESUME_RUN_KEY)),
        in_chat: true,
        can_resume_run: state.session_state().is_interrupted(),
    };
    let (issue_id, on_action) = (issue_id.to_owned(), on_action.clone());
    let answer = move |s: &mut S, answer: BotIssueAnswer| match answer {
        BotIssueAnswer::ResumeRun => on_action(s, BotChatPaneAction::Resume),
        BotIssueAnswer::Act(chosen) => {
            // The host gets the action exactly as it offered it.
            if let Some(offered) = offered.iter().find(|value| action(value).as_ref() == Some(&chosen)) {
                on_action(s, BotChatPaneAction::AnswerIssue { issue_id: issue_id.clone(), action: offered.clone() });
            }
        }
    };
    bot_issue_card(&card, answer, p, t)
}
