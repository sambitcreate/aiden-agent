//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod ask_user_question_composer;
mod ask_user_question_composer_keys;
mod ask_user_question_expiry_notice;
mod btw_card;
mod command_authorship;
mod composer;
mod composer_attachments_mounted;
mod composer_behaviours;
mod composer_browser_grab;
mod composer_edit_last;
mod composer_mentions_mounted;
mod composer_restore_unsent;
mod composer_slash_palette;
mod context_breakdown;
mod context_meter;
mod follow_through_chips;
mod goal_bar;
mod grabbed_element_chip;
mod new_chat_workspaces;
mod own_keys;
mod quote_chip;
mod quotes;
mod relative_time;
mod reveal_in_list;
mod review_comments;
mod slash_command_performance;
mod spending_limit_notice;
mod started_chats_chip;
mod subagent_composer_pill;
mod text_only_model;
mod todo_panel;
mod workspace_menu;
mod workspace_picker;

use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionOption, AskUserQuestionPrompt};
use aiden_feature_composer::fake::{FakeComposerHost, view};
use aiden_rune_test::Harness;
use rune::runtime::ElementInfo;

/// Mounts the composer view over `host` and settles it.
pub fn mount(host: FakeComposerHost) -> Harness<FakeComposerHost> {
    let mut h = Harness::mount(host, view, (720.0, 900.0), false);
    h.settle();
    h
}

/// Whether element `i` lies inside the element keyed `key` (or is it).
fn inside(all: &[ElementInfo], mut i: usize, key: &str) -> bool {
    loop {
        if all[i].key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return true;
        }
        match all[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// Accessible names of the buttons inside `key`, in order.
pub fn button_names<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| all[i].role == "button" && !all[i].inert && inside(&all, i, key))
        .filter_map(|i| all[i].label.clone().or_else(|| all[i].text.clone()))
        .collect()
}

/// Every text shown inside `key`, in order.
pub fn subtree_texts<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    let all = h.elements();
    (0..all.len()).filter(|&i| !all[i].inert && inside(&all, i, key)).filter_map(|i| all[i].text.clone()).collect()
}

/// Every text shown anywhere, in order.
pub fn all_texts<S>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text).collect()
}

/// The compared accessibility states (checked, selected, expanded, disabled) of the first
/// element with `role` named `name`.
pub fn states<S>(h: &Harness<S>, role: &str, name: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .and_then(|nodes| {
            nodes.iter().find(|n| {
                n.get("role").and_then(|r| r.as_str()) == Some(role)
                    && n.get("name").and_then(|r| r.as_str()) == Some(name)
            })
        })
        .and_then(|n| n.get("states"))
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

/// Whether the focused element is the one keyed `key`.
pub fn focused_on<S>(h: &Harness<S>, key: &str) -> bool {
    h.focused().is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
}

/// `question(header, multiSelect)` from the TS keys test: "Which {header}?" with A and B.
pub fn question(header: &str, multi_select: bool) -> AskUserQuestion {
    options(header, multi_select, &[(&format!("{header} A"), "First"), (&format!("{header} B"), "Second")])
}

/// A question with `options` (`label`, `description`).
pub fn options(header: &str, multi_select: bool, options: &[(&str, &str)]) -> AskUserQuestion {
    AskUserQuestion {
        question: format!("Which {}?", header.to_lowercase()),
        header: header.to_owned(),
        multi_select,
        options: options
            .iter()
            .map(|(label, description)| AskUserQuestionOption {
                label: (*label).to_owned(),
                description: (*description).to_owned(),
            })
            .collect(),
    }
}

/// `prompt-1` asking `questions`.
pub fn prompt(questions: Vec<AskUserQuestion>) -> AskUserQuestionPrompt {
    AskUserQuestionPrompt {
        prompt_id: "prompt-1".to_owned(),
        stream_id: "stream-1".to_owned(),
        tool_call_id: "tool-1".to_owned(),
        questions,
        expires_at: None,
    }
}

/// Mounts a waiting `questions` prompt the way the shell presents it (fresh answers, focus on
/// the current answer).
pub fn mount_question(questions: Vec<AskUserQuestion>) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.question = Some(prompt(questions));
    let mut h = mount(host);
    h.update(aiden_feature_composer::present_question);
    h.settle();
    h
}
