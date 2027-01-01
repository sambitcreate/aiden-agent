//! What the person has chosen or typed on a Bot's question card, for a local and a paired Bot
//! (`answers`, `customDrafts` and `moveTo` in `renderer/components/ask-user-question-composer.tsx`).

use std::collections::BTreeMap;

use aiden_composer_core::ask_user_question::parse_recommended_option_label;

use crate::chat_pane::{BotAskQuestion, BotQuestionAnswer};

/// The answers to one prompt, by question. The recommended ones are there from the start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotQuestionDraft {
    /// The question on show.
    pub index: usize,
    /// The field for a written answer is open.
    pub custom_open: bool,
    answers: BTreeMap<usize, BotQuestionAnswer>,
    /// Written answers as they stand in the field.
    written: BTreeMap<usize, String>,
}

fn answer(question_index: usize, kind: &str, answer: String, selected: Vec<String>) -> BotQuestionAnswer {
    BotQuestionAnswer { question_index, kind: kind.to_owned(), answer, selected }
}

/// `recommendedAskUserAnswer`: what the Bot recommends is chosen beforehand.
fn recommended(index: usize, question: &BotAskQuestion) -> Option<BotQuestionAnswer> {
    let labels = question.options.iter().map(|option| option.label.clone());
    let mut marked: Vec<String> = labels.filter(|label| parse_recommended_option_label(label).recommended).collect();
    if marked.is_empty() {
        return None;
    }
    Some(if question.multi_select {
        answer(index, "multi", String::new(), marked)
    } else {
        answer(index, "option", marked.swap_remove(0), Vec::new())
    })
}

impl BotQuestionDraft {
    /// The draft a new prompt starts with.
    pub fn for_questions(questions: &[BotAskQuestion]) -> Self {
        let answers = questions.iter().enumerate();
        let answers = answers.filter_map(|(index, question)| Some((index, recommended(index, question)?))).collect();
        Self { answers, ..Self::default() }
    }

    /// What is chosen or written for the question on show.
    pub fn answer(&self) -> Option<&BotQuestionAnswer> {
        self.answers.get(&self.index)
    }

    /// Whether Submit can go on from the question on show. With the field open only written words count
    /// (`commitCustom`): an option left for it is not on show as chosen any more.
    pub fn ready(&self) -> bool {
        if self.custom_open { !self.text().trim().is_empty() } else { self.answer().is_some() }
    }

    /// Whether question `index` has an answer: its tab shows a check.
    pub fn has_answer(&self, index: usize) -> bool {
        self.answers.contains_key(&index)
    }

    /// Whether the option `label` of the question on show is chosen.
    pub fn is_chosen(&self, label: &str) -> bool {
        self.answer().is_some_and(|given| match given.kind.as_str() {
            "option" => given.answer == label,
            _ => given.selected.iter().any(|chosen| chosen == label),
        })
    }

    /// The words in the field for the question on show.
    pub fn text(&self) -> &str {
        self.written.get(&self.index).map_or("", String::as_str)
    }

    /// The person typed in the field: it counts at once, so moving on by a tab keeps it.
    pub fn set_text(&mut self, text: String) {
        match text.trim() {
            "" => self.answers.remove(&self.index),
            typed => self.answers.insert(self.index, answer(self.index, "custom", typed.to_owned(), Vec::new())),
        };
        self.written.insert(self.index, text);
    }

    pub(crate) fn toggle_custom(&mut self) {
        self.custom_open = !self.custom_open;
    }

    /// Picks an option, or takes it back where several may be chosen. A written answer goes.
    pub(crate) fn choose(&mut self, question: &BotAskQuestion, label: String) {
        self.custom_open = false;
        self.written.remove(&self.index);
        if !question.multi_select {
            self.answers.insert(self.index, answer(self.index, "option", label, Vec::new()));
            return;
        }
        let before = self.answers.remove(&self.index).map(|given| given.selected).unwrap_or_default();
        let taken_back = before.contains(&label);
        // In the order of the options, so what the Bot reads does not depend on the order of the presses.
        let options = question.options.iter().map(|option| option.label.clone());
        let selected: Vec<String> =
            options.filter(|option| if *option == label { !taken_back } else { before.contains(option) }).collect();
        if !selected.is_empty() {
            self.answers.insert(self.index, answer(self.index, "multi", String::new(), selected));
        }
    }

    /// A press on the tab of question `index` of `count`.
    pub(crate) fn move_to(&mut self, index: usize, count: usize) {
        if index < count {
            self.index = index;
            self.custom_open = self.written.contains_key(&index);
        }
    }

    /// Goes on with the answer given, or without one where the person skips the question: to the next
    /// question, or, from the last, to the Bot with every answer.
    pub(crate) fn go_on(&mut self, skip: bool, count: usize) -> Option<Vec<BotQuestionAnswer>> {
        if skip {
            self.answers.remove(&self.index);
        } else if !self.ready() {
            return None;
        } else if self.custom_open {
            // Words left behind by Skip are still in their field, and count again.
            let typed = self.text().trim().to_owned();
            self.answers.insert(self.index, answer(self.index, "custom", typed, Vec::new()));
        }
        if self.index + 1 < count {
            self.move_to(self.index + 1, count);
            return None;
        }
        Some(self.answers.values().cloned().collect())
    }
}
