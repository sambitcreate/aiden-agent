//! `AskUserQuestionComposer` (`ask-user-question-composer.tsx`): the questionnaire that takes the
//! message box's place while Aiden waits for an answer (v0.2 feature, built here because the
//! composer owns the slot; hidden until the host supplies a prompt).

use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionPrompt, parse_recommended_option_label,
};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row, text, text_input};

use super::notices::ask_user_question_countdown;
use super::shadows;
use crate::{COMPOSER_INPUT_KEY, ComposerHost, QuestionState};

/// The card's key.
pub const QUESTION_KEY: &str = "ask-user-question";
/// The custom answer field's key.
pub const CUSTOM_INPUT_KEY: &str = "ask-user-question-custom-input";

/// The key of option `option` of question `question`.
pub fn option_key(question: usize, option: usize) -> String {
    format!("ask-user-question-q{question}-option-{option}")
}

fn tab_key(question: usize) -> String {
    format!("ask-user-question-tab-{question}")
}

/// The row focus belongs on: a single-select question's current answer, else the first row
/// (Enter would toggle a multi-select row, so focus stays on the first one).
fn focus_target(question: &AskUserQuestion, state: &QuestionState) -> usize {
    match state.answers.get(&state.active) {
        Some(AskUserQuestionAnswer::Option { answer, .. }) if !question.multi_select => {
            question.options.iter().position(|o| &o.label == answer).unwrap_or(0)
        }
        _ => 0,
    }
}

/// Moves focus to the active question's current answer.
pub fn focus_answers<H: ComposerHost>(h: &H, tx: &mut Tx) {
    let Some(prompt) = h.snapshot().question.as_ref() else { return };
    let state = &h.composer().question;
    if let Some(q) = prompt.questions.get(state.active) {
        tx.focus(option_key(state.active, focus_target(q, state)), true);
    }
}

/// A new prompt arrived (or the host re-presents one): fresh answers with recommendations
/// selected, focus on the recommended (or first) row.
pub fn present_question<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let Some(prompt) = h.snapshot().question.clone() else { return };
    if h.composer().question.prompt_id != prompt.prompt_id {
        h.composer_mut().question = QuestionState::for_prompt(&prompt);
    }
    focus_answers(h, tx);
}

fn prompt_of<H: ComposerHost>(h: &H) -> Option<AskUserQuestionPrompt> {
    h.snapshot().question.clone()
}

/// Commits the active question with `answer` (`None` skips it).
fn commit<H: ComposerHost>(h: &mut H, answer: Option<AskUserQuestionAnswer>, tx: &mut Tx) {
    let Some(prompt) = prompt_of(h) else { return };
    if h.composer().question.submitting {
        return;
    }
    let count = prompt.questions.len();
    match h.composer_mut().question.commit(answer, count) {
        Some(response) => {
            h.composer_mut().question.submitting = true;
            h.answer_question(response);
        }
        None => focus_answers(h, tx),
    }
}

/// The answer the active question would commit: the custom draft while it is open, else the
/// chosen option(s).
fn current_answer(state: &QuestionState) -> Option<AskUserQuestionAnswer> {
    if state.custom_open {
        let text = state.custom_drafts.get(&state.active).map(|e| e.text.trim().to_owned()).unwrap_or_default();
        return (!text.is_empty())
            .then_some(AskUserQuestionAnswer::Custom { question_index: state.active, answer: text });
    }
    state.answers.get(&state.active).cloned()
}

fn commit_current<H: ComposerHost>(h: &mut H, tx: &mut Tx) {
    let answer = current_answer(&h.composer().question);
    if answer.is_some() {
        commit(h, answer, tx);
    }
}

fn choose<H: ComposerHost>(h: &mut H, index: usize, tx: &mut Tx) {
    let Some(prompt) = prompt_of(h) else { return };
    let active = h.composer().question.active;
    let Some(q) = prompt.questions.get(active) else { return };
    let Some(option) = q.options.get(index) else { return };
    let label = option.label.clone();
    if q.multi_select {
        h.composer_mut().question.toggle(&label);
    } else if !h.composer().question.submitting {
        h.composer_mut().question.select(&label);
    }
    tx.focus(option_key(active, index), true);
}

fn card_key<H: ComposerHost>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let state = &h.composer().question;
    if state.custom_open || state.submitting {
        return false;
    }
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    match &ev.key {
        Key::Enter if ev.mods.cmd => {
            commit_current(h, tx);
            true
        }
        Key::Escape if plain => {
            commit(h, None, tx);
            true
        }
        Key::Text(s) if plain && !ev.mods.shift => {
            let Some(n) = s.parse::<usize>().ok().filter(|n| (1..=5).contains(n)) else { return false };
            let Some(prompt) = prompt_of(h) else { return false };
            let count = prompt.questions.get(h.composer().question.active).map_or(0, |q| q.options.len());
            if n > count {
                return false;
            }
            choose(h, n - 1, tx);
            true
        }
        _ => false,
    }
}

/// The questionnaire.
pub fn ask_user_question_composer<H: ComposerHost + 'static>(
    prompt: &AskUserQuestionPrompt,
    state: &QuestionState,
    ms_left: Option<i64>,
    p: &Pal,
    t: &Type,
) -> El {
    let count = prompt.questions.len();
    let active = state.active.min(count.saturating_sub(1));
    let Some(question) = prompt.questions.get(active) else { return el() };
    let last = active + 1 >= count;

    let mut tabs = row().key("ask-user-question-tabs").role("tablist").label("Questions").focus_group().gap(4.0);
    for (i, q) in prompt.questions.iter().enumerate() {
        let selected = i == active;
        let label = format!("{}. {}", i + 1, q.header);
        tabs = tabs.child(
            row()
                .key(tab_key(i))
                .role("tab")
                .label(label.clone())
                .focus_selected(selected)
                .focusable(true)
                .controls("ask-user-question-panel")
                .items_center()
                .h(28.0)
                .px(10.0)
                .circle()
                .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
                .hover_fill(p.control)
                .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                    let count = h.snapshot().question.as_ref().map_or(0, |q| q.questions.len());
                    h.composer_mut().question.move_to(i, count);
                    focus_answers(h, tx);
                })
                .child(text(label).font(t.small_strong).color(if selected { p.text } else { p.text2 }).nowrap()),
        );
    }

    let header = row().items_center().justify_between().gap(8.0).child(tabs).child(
        Button::<H>::new("ask-user-question-close", "Close questionnaire")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::X)
            .icon_only()
            .disabled(state.submitting)
            .on_press(|h: &mut H, _| {
                if h.composer().question.submitting {
                    return;
                }
                let response = h.composer().question.response(true);
                h.composer_mut().question.submitting = true;
                h.answer_question(response);
            })
            .build(p, t),
    );

    let mode = if question.multi_select { "Select all that apply" } else { "Choose an option or write an answer" };
    let mut options = col().key("ask-user-question-options").role("group").label(question.header.clone()).gap(4.0);
    for (i, option) in question.options.iter().enumerate() {
        let parsed = parse_recommended_option_label(&option.label);
        let chosen = match state.answers.get(&active) {
            Some(AskUserQuestionAnswer::Option { answer, .. }) => !state.custom_open && answer == &option.label,
            Some(AskUserQuestionAnswer::Multi { selected, .. }) => selected.contains(&option.label),
            _ => false,
        };
        let multi = question.multi_select;
        let mut body = col().gap(2.0).min_w(0.0).child(
            row()
                .items_center()
                .gap(6.0)
                .child(text(parsed.text.clone()).font(t.strong).color(p.text).wrap())
                .child(if parsed.recommended { badge("Recommended", BadgeColor::Blue, true, p, t) } else { el() }),
        );
        if !option.description.is_empty() {
            body = body.child(text(option.description.clone()).font(t.small).color(p.text2).wrap());
        }
        let mark = if multi {
            icon(if chosen { &lucide::CIRCLE_CHECK } else { &lucide::CIRCLE }, 16.0).color(if chosen {
                p.accent_text
            } else {
                p.text3
            })
        } else {
            text(format!("{}", i + 1)).a11y_hidden().font(t.small_strong).color(p.text3)
        };
        options = options.child(
            row()
                .key(option_key(active, i))
                .role(if multi { "checkbox" } else { "button" })
                .label(parsed.text)
                .description(option.description.clone())
                .checked(chosen)
                .focusable(true)
                .items_start()
                .gap(10.0)
                .px(12.0)
                .py(8.0)
                .radius(12.0)
                .fill(if chosen { p.list_selection } else { aiden_ui::pal::CLEAR })
                .hover_fill(p.control)
                .on_press_tx(move |h: &mut H, tx: &mut Tx| choose(h, i, tx))
                .on_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                    if ev.key != Key::Enter || ev.mods.cmd || multi {
                        return false;
                    }
                    let state = &h.composer().question;
                    let is_answer = !state.custom_open
                        && h.snapshot().question.as_ref().and_then(|q| q.questions.get(state.active)).is_some_and(
                            |q| {
                                matches!(state.answers.get(&state.active),
                                Some(AskUserQuestionAnswer::Option { answer, .. }) if q.options.get(i).is_some_and(|o| &o.label == answer))
                            },
                        );
                    if is_answer {
                        commit_current(h, tx);
                    } else {
                        choose(h, i, tx);
                    }
                    true
                })
                .child(el().w(16.0).items_center().justify_center().mt(2.0).child(mark))
                .child(body),
        );
    }

    let custom: El = if state.custom_open {
        let draft = state.custom_drafts.get(&active).cloned().unwrap_or_default();
        text_input(&draft, t.regular)
            .key(CUSTOM_INPUT_KEY)
            .label(format!("Custom answer for {}", question.question))
            .placeholder("Tell Aiden what to do instead", p.text3)
            .spellcheck(true)
            .color(p.text)
            .min_h(40.0)
            .px(12.0)
            .py(8.0)
            .radius(12.0)
            .fill(p.input)
            .on_edit(move |h: &mut H| h.composer_mut().question.custom_drafts.entry(active).or_default())
            .on_submit(|h: &mut H, tx: &mut Tx| commit_current(h, tx))
            .on_key_preview(|h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key != Key::Escape {
                    return false;
                }
                h.composer_mut().question.custom_open = false;
                focus_answers(h, tx);
                true
            })
    } else {
        Button::<H>::new("ask-user-question-custom", "Type your own answer")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::PENCIL)
            .disabled(state.submitting)
            .on_press(move |h: &mut H, tx| {
                let q = &mut h.composer_mut().question;
                q.custom_open = true;
                q.custom_drafts.entry(q.active).or_default();
                tx.focus(CUSTOM_INPUT_KEY, true);
            })
            .build(p, t)
    };

    let has_answer = current_answer(state).is_some();
    let next_label = if last { "Submit" } else { "Next" };
    let mut actions = row().key("ask-user-question-actions").items_center().justify_end().gap(6.0).child(
        Button::<H>::new("ask-user-question-skip", if state.submitting { "Sending…" } else { "Skip" })
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(state.submitting)
            .on_press(|h: &mut H, tx| commit(h, None, tx))
            .build(p, t),
    );
    if has_answer {
        actions = actions.child(
            Button::<H>::new("ask-user-question-next", next_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(state.submitting)
                .on_press(|h: &mut H, tx| commit_current(h, tx))
                .build(p, t),
        );
    }

    let hints: El = if state.custom_open {
        el()
    } else {
        let max = question.options.len().clamp(1, 5);
        let hint = |k: String, what: &str| {
            row()
                .gap(4.0)
                .items_center()
                .child(text(k).font(t.mini).color(p.text2))
                .child(text(what.to_owned()).font(t.mini).color(p.text3))
        };
        let (enter, what) = if question.multi_select { ("⌘↵", next_label) } else { ("↵", next_label) };
        row()
            .key("ask-user-question-hints")
            .gap(12.0)
            .child(hint(format!("1–{max}"), if question.multi_select { "toggle" } else { "choose" }))
            .child(hint(enter.to_owned(), &what.to_lowercase()))
            .child(hint("esc".to_owned(), "skip"))
    };

    let panel = col()
        .key("ask-user-question-panel")
        .role("tabpanel")
        .label(format!("{}. {}", active + 1, question.header))
        .gap(10.0)
        .child(text(question.question.clone()).role("heading").level(2).font(t.semibold).color(p.text).wrap())
        .child(text(format!("{} of {count} · {mode}", active + 1)).font(t.small).color(p.text3))
        .child(options)
        .child(custom)
        .child(row().items_center().justify_between().gap(8.0).child(hints).child(actions));

    shadows(
        col()
            .key(QUESTION_KEY)
            .role("region")
            .label(question.question.clone())
            .w_full()
            .gap(10.0)
            .padding(14.0)
            .radius(aiden_theme::generated::RADII.composer / 2.0)
            .fill(p.popover)
            .on_key(card_key::<H>)
            .child(header)
            .child(panel)
            .child(ask_user_question_countdown(ms_left.unwrap_or(0), p, t)),
        p.elevation.composer,
    )
}

/// The focus proxy that stands in for the message box while a question waits: focus sent to
/// the message box lands on the question's answers.
pub fn focus_proxy<H: ComposerHost + 'static>() -> El {
    el().key(COMPOSER_INPUT_KEY).focusable(true).a11y_hidden().w(1.0).h(1.0).absolute(0.0, 0.0).on_focus_change(
        |h: &mut H, focused: bool, tx: &mut Tx| {
            if focused {
                focus_answers(h, tx);
            }
        },
    )
}
