//! Who started a Bot's turn, and what that turn may use
//! (`main/services/bot-runtime/bot-tool-policy.ts`, `bot-owner-request.ts`, and the taint list of
//! `bot-tool-assembly.ts`).
//!
//! Every decision that rests on "the person asked" goes through here, so one request-id prefix can't
//! be missed by one tool and caught by another.
//!
//! The TS also reads an ambient peer scope (`botPeerIngress()`). A caller that runs inside one passes
//! `peer_ingress = true` to the `*_with_peer` forms.

use crate::file_tool_router::BOT_FILE_TOOL_NAMES;
use crate::memory::recall::BOT_RECALL_TOOL_NAME;
use crate::memory::tool::BOT_MEMORY_TOOL_NAME;
use crate::memory::transcript::BOT_INTRO_REQUEST_PREFIX;
use crate::messages::shared::{
    BOT_CHAT_BRIDGE_REQUEST_PREFIX, BOT_MESSAGE_TOOL_NAME, BotMessageChain, BotMessageTurnKind, bot_message_chain_of,
    bot_message_turn_of, is_bot_message_request_id,
};
use crate::plans::model::{BOT_PLAN_STEP_TOOL_NAME, BOT_PROPOSE_PLAN_TOOL_NAME, BOT_REQUEST_ACCESS_TOOL_NAME};
use crate::proactive::{BOT_AWAIT_EVENT_TOOL_NAME, BOT_ROUTINE_NO_UPDATE_TOOL_NAME};
use crate::routine_notes::ROUTINE_NOTES_TOOL_NAME;
use crate::suggest_connection::SUGGEST_CONNECTION_TOOL_NAME;
use crate::wake_ups::BOT_WAKE_UP_TOOL_NAME;

/// `BOT_PEER_TOOL`.
pub const BOT_PEER_TOOL_NAME: &str = "message_peer";
/// `BOT_CHAT_ENDING_REQUEST_PREFIX`: a turn telling a Bot that chats it started ended. Under
/// `routine:`, so it is unattended everywhere a routine is.
pub const BOT_CHAT_ENDING_REQUEST_PREFIX: &str = "routine:chatdone:";

/// `botIntroRequestId`.
pub fn bot_intro_request_id(bot_id: &str) -> String {
    format!("{BOT_INTRO_REQUEST_PREFIX}{bot_id}")
}

/// `botTurnOf`: the ingress facts of one input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotTurn {
    /// Another Bot's message or reply.
    pub bot_message: bool,
    /// An input kept from the removed `tg:` channel: never the owner's, never attended.
    pub retired_ingress: bool,
    /// A routine, an event, a catch-up or a started chat's ending.
    pub routine: bool,
    /// The self-introduction.
    pub intro: bool,
    /// An approved peer.
    pub peer: bool,
    /// A message an ordinary chat sent with `aiden_bots`: unattended, and never the owner's.
    pub chat_bridge: bool,
}

/// `botTurnOf`.
pub fn bot_turn_of(request_id: Option<&str>) -> BotTurn {
    let starts = |prefix: &str| request_id.is_some_and(|id| id.starts_with(prefix));
    BotTurn {
        bot_message: is_bot_message_request_id(request_id),
        retired_ingress: starts("tg:"),
        routine: starts("routine:"),
        intro: starts(BOT_INTRO_REQUEST_PREFIX),
        peer: starts("peer:"),
        chat_bridge: starts(BOT_CHAT_BRIDGE_REQUEST_PREFIX),
    }
}

fn turns<S: AsRef<str>>(request_ids: &[Option<S>]) -> impl Iterator<Item = BotTurn> + '_ {
    request_ids.iter().map(|id| bot_turn_of(id.as_ref().map(AsRef::as_ref)))
}

/// `botRunUnattended`: some input came from a routine, a retired channel, another Bot, a peer or a
/// chat bridge.
pub fn bot_run_unattended<S: AsRef<str>>(request_ids: &[Option<S>]) -> bool {
    turns(request_ids)
        .any(|turn| turn.routine || turn.retired_ingress || turn.bot_message || turn.peer || turn.chat_bridge)
}

/// `botTurnAttended`: the person can answer an approval for a run serving these inputs. A run with
/// no known inputs is not attended.
pub fn bot_turn_attended<S: AsRef<str>>(request_ids: &[Option<S>]) -> bool {
    !request_ids.is_empty() && !bot_run_unattended(request_ids) && turns(request_ids).all(|turn| !turn.intro)
}

/// `botRunStartedByOwner`: every input is one the person sent. A run with no known inputs, or with an
/// input that has no request id, is not.
pub fn bot_run_started_by_owner<S: AsRef<str>>(request_ids: Option<&[Option<S>]>) -> bool {
    request_ids.is_some_and(|ids| {
        !ids.is_empty()
            && ids.iter().all(|id| {
                id.as_ref()
                    .map(AsRef::as_ref)
                    .is_some_and(|id| bot_turn_of(Some(id)) == BotTurn::default() && !id.starts_with("wake:"))
            })
    })
}

/// `UNATTENDED_WITHHELD`, less the browser names (see [`unattended_withheld`]).
const UNATTENDED_WITHHELD: [&str; 7] =
    ["ask_user_question", "routines", "subagent", "hand_off", "sign_in", "browser", "propose_skill"];

/// What a Bot reads about itself: its usage and its rules are not for another sender's turn.
pub const SELF_READOUT_TOOL_NAMES: [&str; 2] = ["aiden_usage", "bot_list_rules"];

/// `BROWSER_TOOL_NAMES` (`main/services/browser-tools.ts`).
const BROWSER_TOOL_NAMES: [&str; 15] = [
    "browser_status",
    "browser_open",
    "browser_close",
    "browser_navigate",
    "browser_resize",
    "browser_set_appearance",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_press",
    "browser_scroll",
    "browser_evaluate",
    "browser_wait_for",
    "browser_recording_start",
    "browser_recording_stop",
];

fn unattended_withheld(name: &str) -> bool {
    UNATTENDED_WITHHELD.contains(&name) || BROWSER_TOOL_NAMES.contains(&name)
}

/// `botIngressAllowsTool`: whether inputs from this ingress may use `name`, whatever the Bot's access.
pub fn bot_ingress_allows_tool(name: &str, request_ids: &[Option<&str>]) -> bool {
    bot_ingress_allows_tool_with_peer(name, request_ids, false)
}

/// [`bot_ingress_allows_tool`] with the ambient peer scope made explicit.
pub fn bot_ingress_allows_tool_with_peer(name: &str, request_ids: &[Option<&str>], peer_ingress: bool) -> bool {
    let mut ids: Vec<Option<&str>> = request_ids.to_vec();
    if ids.is_empty() && peer_ingress {
        ids.push(None);
    }
    let facts: Vec<BotTurn> = ids
        .iter()
        .map(|id| {
            let turn = bot_turn_of(*id);
            BotTurn { peer: turn.peer || peer_ingress, ..turn }
        })
        .collect();
    if facts.iter().any(|turn| turn.peer)
        && [BOT_MESSAGE_TOOL_NAME, BOT_REQUEST_ACCESS_TOOL_NAME, BOT_PROPOSE_PLAN_TOOL_NAME, BOT_PLAN_STEP_TOOL_NAME]
            .contains(&name)
    {
        return false;
    }
    if name == BOT_PEER_TOOL_NAME && facts.iter().any(|turn| turn.bot_message || turn.chat_bridge) {
        return false;
    }
    match name {
        BOT_PROPOSE_PLAN_TOOL_NAME | BOT_PLAN_STEP_TOOL_NAME => {
            !ids.is_empty()
                && ids.iter().all(|id| {
                    matches!(bot_message_turn_of(*id), BotMessageTurnKind::Person | BotMessageTurnKind::Message { .. })
                })
        }
        BOT_REQUEST_ACCESS_TOOL_NAME => !facts.is_empty() && facts.iter().all(|turn| !turn.intro),
        BOT_MESSAGE_TOOL_NAME => {
            let owned: Vec<Option<String>> = ids.iter().map(|id| id.map(str::to_owned)).collect();
            matches!(bot_message_chain_of(&owned), BotMessageChain::CanSend { .. })
        }
        // A routine's notepad and quiet-turn signal belong to routine runs alone; a turn reporting
        // that started chats ended is no routine's, though it runs like one.
        ROUTINE_NOTES_TOOL_NAME | BOT_ROUTINE_NO_UPDATE_TOOL_NAME => {
            !ids.is_empty()
                && facts.iter().all(|turn| turn.routine && !turn.peer && !turn.retired_ingress)
                && ids.iter().flatten().all(|id| !id.starts_with(BOT_CHAT_ENDING_REQUEST_PREFIX))
        }
        BOT_AWAIT_EVENT_TOOL_NAME => {
            !ids.is_empty()
                && facts.iter().all(|turn| !turn.intro && !turn.peer && !turn.bot_message && !turn.retired_ingress)
                && ids.iter().flatten().all(|id| !id.starts_with(BOT_CHAT_ENDING_REQUEST_PREFIX))
        }
        // No routine, event, retired-channel or wake-up run sets another wake-up, so a Bot cannot keep itself awake.
        BOT_WAKE_UP_TOOL_NAME => facts.iter().all(|turn| {
            !(turn.routine || turn.retired_ingress || turn.intro || turn.peer || turn.bot_message || turn.chat_bridge)
        }),
        _ => facts.iter().all(|turn| {
            if turn.intro {
                false
            } else if turn.peer {
                name != BOT_MEMORY_TOOL_NAME
                    && name != SUGGEST_CONNECTION_TOOL_NAME
                    && !SELF_READOUT_TOOL_NAMES.contains(&name)
                    && !unattended_withheld(name)
            } else if turn.retired_ingress || turn.bot_message || turn.chat_bridge {
                !SELF_READOUT_TOOL_NAMES.contains(&name) && !unattended_withheld(name)
            } else if turn.routine {
                !unattended_withheld(name)
            } else {
                true
            }
        }),
    }
}

/// `botIngressRefusal`: why a turn's ingress refuses `name`, as one sentence for the model.
pub fn bot_ingress_refusal(name: &str, request_ids: &[Option<&str>]) -> String {
    bot_ingress_refusal_with_peer(name, request_ids, false)
}

/// [`bot_ingress_refusal`] with the ambient peer scope made explicit.
pub fn bot_ingress_refusal_with_peer(name: &str, request_ids: &[Option<&str>], peer_ingress: bool) -> String {
    let reason = if turns(request_ids).any(|turn| turn.intro) {
        ": the self-introduction uses no tools."
    } else {
        match name {
            BOT_MEMORY_TOOL_NAME => ": memory is saved only on turns that answer the person.",
            BOT_RECALL_TOOL_NAME => ": recall is not used on Bot-message turns.",
            BOT_PROPOSE_PLAN_TOOL_NAME | BOT_PLAN_STEP_TOOL_NAME => {
                ": plans are only for turns that answer the person or a Bot message."
            }
            BOT_MESSAGE_TOOL_NAME => {
                ": this turn cannot message another Bot (a peer turn, or the Bot-message chain is at its limit)."
            }
            BOT_PEER_TOOL_NAME => ": a Bot-message or chat-bridged turn cannot ask a peer.",
            ROUTINE_NOTES_TOOL_NAME => ": only a routine run has a notepad.",
            BOT_ROUTINE_NO_UPDATE_TOOL_NAME => ": only a routine run can signal a quiet turn.",
            BOT_AWAIT_EVENT_TOOL_NAME => ": waits are unavailable on intro, peer, or Bot-message turns.",
            BOT_WAKE_UP_TOOL_NAME => ": only a turn that answers the person can set a wake-up.",
            _ if peer_ingress || bot_run_unattended(request_ids) => {
                ": nobody is here to answer it on a routine, Bot-message or peer turn. Continue without it."
            }
            _ => ".",
        }
    };
    format!("{name} is not available on this turn{reason}")
}

/// A Bot's own tools whose results bring outside content, besides the shared list.
const TAINT_SOURCE_TOOL_NAMES: [&str; 4] = ["computer", "computer_shell", "browser", "inspect_image"];

/// `BOT_NON_TAINTING_TOOL_NAMES`, less the file tools.
const NON_TAINTING_TOOL_NAMES: [&str; 16] = [
    "bot_memory",
    "bot_recall",
    "tidy_memory",
    "routine_notes",
    "routine_no_update",
    "await_event",
    "wake_up",
    "ask_user_question",
    "hand_off",
    "sign_in",
    "propose_plan",
    "request_access",
    "update_bot",
    "aiden_usage",
    "bot_list_rules",
    // Judged by what the answer says: `routines_answer_brings_outside_words`.
    "routines",
];

/// `botHistoryToolTaints`: whether a tool result already in the history brought outside content,
/// judged from the name alone. Anything not known to be harmless counts. Unlike main, `routines` does
/// not: who has the answer itself must also ask
/// [`crate::proactive::routines_answer_brings_outside_words`].
pub fn bot_history_tool_taints(tool_name: &str) -> bool {
    aiden_approvals::tool_classes::brings_outside_content(tool_name)
        || TAINT_SOURCE_TOOL_NAMES.contains(&tool_name)
        || tool_name.contains("__")
        || !(NON_TAINTING_TOOL_NAMES.contains(&tool_name) || BOT_FILE_TOOL_NAMES.contains(&tool_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELIVERY: &str = "00000000-0000-4000-8000-000000000001";

    fn one(id: &str) -> [Option<String>; 1] {
        [Some(id.to_owned())]
    }

    /// Rust-only: every ingress but the person's own is unattended, the real Bot-message and intro
    /// prefixes included.
    #[test]
    fn only_the_persons_turns_are_attended_and_theirs() {
        assert!(bot_turn_attended(&one("desk-1")) && bot_run_started_by_owner(Some(&one("desk-1"))));
        let message = format!("bot:bot:one:1:{DELIVERY}");
        let reply = format!("botreply:{DELIVERY}");
        for id in ["routine:t:1", "tg:4", "peer:x", "intro:bot:one", "routine:chatdone:ab", &message, &reply] {
            assert!(!bot_turn_attended(&one(id)), "{id}");
            assert!(!bot_run_started_by_owner(Some(&one(id))), "{id}");
            assert_eq!(bot_run_unattended(&one(id)), !id.starts_with("intro:"), "{id}");
            assert!(!bot_turn_attended(&[Some("desk-1"), Some(id)]), "a steer joined by {id}");
        }
        // A wake-up is a turn the person can answer, but never their words.
        assert!(bot_turn_attended(&one("wake:w1")));
        assert!(!bot_run_started_by_owner(Some(&one("wake:w1"))));
        assert!(!bot_turn_attended::<&str>(&[]) && !bot_run_started_by_owner::<&str>(Some(&[])));
        assert!(!bot_run_started_by_owner::<&str>(None) && !bot_run_started_by_owner::<&str>(Some(&[None])));
    }

    /// Rust-only: what each ingress may use, as `botIngressAllowsTool` decides it.
    #[test]
    fn each_ingress_withholds_what_nobody_can_answer() {
        let first = format!("bot:bot:one:1:{DELIVERY}");
        let second = format!("bot:bot:one:2:{DELIVERY}");
        for name in ["ask_user_question", "routines", "sign_in", "browser_click", "propose_skill"] {
            assert!(bot_ingress_allows_tool(name, &[Some("desk-1")]));
            for id in ["routine:t:1", "tg:4", "peer:x", "intro:b", first.as_str()] {
                assert!(!bot_ingress_allows_tool(name, &[Some(id)]), "{name} on {id}");
            }
        }
        assert!(bot_ingress_allows_tool("propose_plan", &[Some(&first)]));
        assert!(!bot_ingress_allows_tool("propose_plan", &[Some("tg:4")]));
        assert!(bot_ingress_allows_tool("message_bot", &[Some(&first)]));
        assert!(!bot_ingress_allows_tool("message_bot", &[Some(&second)]));
        assert!(!bot_ingress_allows_tool("message_peer", &[Some(&first)]));
        assert!(bot_ingress_allows_tool("routine_notes", &[Some("routine:t:1")]));
        assert!(!bot_ingress_allows_tool("routine_notes", &[Some("routine:chatdone:ab")]));
        assert!(!bot_ingress_allows_tool("wake_up", &[Some("routine:t:1")]));
        assert!(!bot_ingress_allows_tool("request_access", &[Some("peer:x")]));
        assert!(!bot_ingress_allows_tool_with_peer("bot_memory", &[], true));
        assert!(!bot_ingress_allows_tool_with_peer("ask_user_question", &[Some("desk-1")], true));
        assert_eq!(
            bot_ingress_refusal("sign_in", &[Some("tg:4")]),
            "sign_in is not available on this turn: nobody is here to answer it on a routine, Bot-message or peer turn. Continue without it."
        );
    }

    /// Rust-only: anything not known to be harmless taints, `open_work` included.
    #[test]
    fn a_result_taints_unless_it_is_known_to_be_harmless() {
        for name in ["web_fetch", "github__get_issue", "open_work", "computer_shell", "something_new"] {
            assert!(bot_history_tool_taints(name), "{name}");
        }
        for name in ["update_bot", "bot_memory", "read_file", "propose_plan", "routines"] {
            assert!(!bot_history_tool_taints(name), "{name}");
        }
    }
}
