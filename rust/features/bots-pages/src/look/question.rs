//! The question that takes the message box's place (`AskUserQuestionComposer`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row};

use super::words;
use crate::chat_pane::BotAskQuestion;
use crate::composer_extras::approval_key;

/// What the person can do on the card.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuestionStep {
    /// Opens or closes the written answer.
    ToggleCustom,
    Submit,
    /// Moves on without an answer.
    Skip,
    /// Closes the whole questionnaire.
    Close,
}

pub(crate) struct QuestionCard<'a, S> {
    /// Starts every key: `bcp` or `rb`.
    pub(crate) prefix: &'static str,
    pub(crate) questions: &'a [BotAskQuestion],
    pub(crate) index: usize,
    pub(crate) chosen: Box<dyn Fn(&str) -> bool + 'a>,
    /// The open box for a written answer.
    pub(crate) custom: Option<El>,
    pub(crate) answering: bool,
    pub(crate) can_submit: bool,
    pub(crate) choose: crate::ActionCallback<S, String>,
    pub(crate) step: crate::ActionCallback<S, QuestionStep>,
}

/// The options a number key reaches.
const NUMBER_KEYS: usize = 5;

/// The round well with an option's number, its check, or the pencil.
fn well(mark: El, p: &Pal) -> El {
    el().size(36.0, 36.0)
        .items_center()
        .justify_center()
        .circle()
        .fill(p.control.alpha(p.control.a * 0.45))
        .a11y_hidden()
        .child(mark)
}

fn plain<S: 'static>(button: Button<S>, p: &Pal, t: &Type) -> El {
    button.variant(Variant::Transparent).build(p, t).min_h(36.0).px(14.4)
}

pub(crate) fn question_card<S: 'static>(card: QuestionCard<'_, S>, p: &Pal, t: &Type) -> Option<El> {
    let QuestionCard { prefix, questions, index, chosen, custom, answering, can_submit, choose, step } = card;
    let question = questions.get(index)?;
    let press = |what: QuestionStep| {
        let step = step.clone();
        move |s: &mut S, _tx: &mut Tx| step(s, what)
    };
    let last = index + 1 >= questions.len();
    let written = custom.is_some();

    // The questions' names; the one on show is filled. Answers go forward only, so none is pressed.
    let mut names = row().grow(1.0).min_w(0.0).flex_wrap().gap(4.0);
    for (i, asked) in questions.iter().enumerate() {
        let name = if asked.header.is_empty() { "Question" } else { asked.header.as_str() };
        let on = i == index;
        names = names.child(
            row()
                .min_h(32.0)
                .px(12.0)
                .items_center()
                .button_shape()
                .fill(if on { p.control } else { aiden_ui::pal::CLEAR })
                .child(words(format!("{}. {name}", i + 1), t.button, if on { p.text } else { p.text2 }).nowrap()),
        );
    }
    let close = Button::<S>::new(format!("{prefix}-question-close"), "Close questionnaire")
        .icon(&lucide::X)
        .icon_only()
        .icon_size(18.0)
        .variant(Variant::Transparent)
        .disabled(answering)
        .on_press(press(QuestionStep::Close))
        .build(p, t);
    let header = row().w_full().items_center().gap(8.0).px(6.0).child(names).child(close);

    let mode = if question.multi_select { "Select all that apply" } else { "Choose an option or write an answer" };
    // The card takes the box's place, so each question gives the keyboard to its chosen answer, else to
    // its first, and to the field while the person writes an answer.
    let first = question.options.iter().find(|option| chosen(&option.label)).or(question.options.first());
    let takes = match first {
        Some(option) if !written => format!("{prefix}-question-option-{}", option.label),
        _ => format!("{prefix}-question-custom"),
    };
    let mut options = col()
        .key(format!("{prefix}-question-answers-{index}-{written}-{}", question.question))
        .on_mount(move |_: &mut S, tx: &mut Tx| tx.focus(takes.clone(), true))
        .w_full()
        .min_w(0.0)
        .mt(16.0)
        .gap(6.0);
    for (i, option) in question.options.iter().enumerate() {
        let on = !written && chosen(&option.label);
        let mark = if on {
            icon(&lucide::CHECK, 16.0).color(p.text2)
        } else {
            words(format!("{}", i + 1), t.regular, p.text2)
        };
        let mut lines = col().grow(1.0).min_w(0.0).child(words(option.label.clone(), t.strong, p.text).wrap());
        if let Some(description) = &option.description {
            lines = lines.child(words(description.clone(), t.regular, p.text2).wrap().mt(2.0));
        }
        let name = match &option.description {
            Some(description) => format!("{} {description}", option.label),
            None => option.label.clone(),
        };
        let (choose, label) = (choose.clone(), option.label.clone());
        // Enter on the chosen answer goes on.
        let (go_on, goes_on) = (step.clone(), on && !question.multi_select && !answering);
        let choice = Button::<S>::new(format!("{prefix}-question-option-{}", option.label), option.label.clone())
            .aria_label(name)
            .variant(Variant::Transparent)
            .content(row().w_full().min_w(0.0).items_center().gap(12.0).child(well(mark, p)).child(lines))
            .disabled(answering)
            .on_press(move |s: &mut S, _tx: &mut Tx| choose(s, label.clone()))
            .build(p, t)
            .checked(on)
            .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
                let enter = goes_on && ev.key == Key::Enter && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt);
                if enter {
                    go_on(s, QuestionStep::Submit);
                }
                enter
            })
            .w_full()
            .min_w(0.0)
            .min_h(64.0)
            .px(12.0)
            .py(10.0)
            .justify_start()
            .fill(if on { p.control } else { aiden_ui::pal::CLEAR })
            .hover_fill(p.control)
            .focus_fill(p.control);
        options = options.child(choice);
    }

    let toggle = Button::<S>::new(format!("{prefix}-question-custom-toggle"), "Type your own answer")
        .variant(Variant::Transparent)
        .expanded(written)
        .content(
            row()
                .items_center()
                .gap(12.0)
                .child(well(icon(&lucide::PENCIL, 16.0).color(p.text2), p))
                .child(words("Type your own answer", t.regular, p.text2).nowrap()),
        )
        .disabled(answering)
        .on_press(press(QuestionStep::ToggleCustom))
        .build(p, t)
        .min_h(44.0)
        .px(12.0)
        .fill(aiden_ui::pal::CLEAR)
        .hover_fill(p.control)
        .focus_fill(p.control);
    // `.text-entry-shell rounded-card bg-input p-2.5`.
    let custom = custom.map(|input| {
        row()
            .w_full()
            .min_w(0.0)
            .padding(10.0)
            .radius(RADII.card)
            .fill(p.input)
            .child(input.grow(1.0).min_w(0.0).min_h(32.0).py(4.0))
    });
    let submit = Button::<S>::new(format!("{prefix}-question-submit"), if last { "Submit" } else { "Next" })
        .disabled(!can_submit || answering)
        .on_press(press(QuestionStep::Submit));
    let skip = Button::<S>::new(format!("{prefix}-question-skip"), if answering { "Sending…" } else { "Skip" })
        .disabled(answering)
        .on_press(press(QuestionStep::Skip));
    // Without an answer there is only Skip.
    let actions = row()
        .w_full()
        .items_center()
        .justify_end()
        .gap(8.0)
        .children((can_submit || written).then(|| plain(submit, p, t)))
        .child(plain(skip, p, t));

    let labels: Vec<String> = question.options.iter().take(NUMBER_KEYS).map(|option| option.label.clone()).collect();
    let mut shell = col()
        .key(format!("{prefix}-question-card"))
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .squircle(RADII.composer)
        .fill(p.popover)
        // The card's own keys: a number picks its option and Escape moves on.
        .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
            if answering {
                return false;
            }
            if can_submit && !written && approval_key(ev) == Some(true) {
                step(s, QuestionStep::Submit);
                return true;
            }
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
                return false;
            }
            match &ev.key {
                Key::Escape => step(s, if written { QuestionStep::ToggleCustom } else { QuestionStep::Skip }),
                Key::Text(typed) if !written => {
                    let picked = typed.parse::<usize>().ok().and_then(|n| labels.get(n.checked_sub(1)?));
                    let Some(label) = picked else { return false };
                    choose(s, label.clone());
                }
                _ => return false,
            }
            true
        })
        .child(header)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(6.0)
                .child(
                    row()
                        .key(format!("{prefix}-question-title"))
                        .role("heading")
                        .label(question.question.clone())
                        .w_full()
                        .mt(12.0)
                        .child(words(question.question.clone(), t.strong, p.text).min_w(0.0).wrap()),
                )
                .child(words(format!("{} of {} · {mode}", index + 1, questions.len()), t.small, p.text2).wrap().mt(4.0))
                .child(options)
                .child(row().mt(6.0).child(toggle))
                .children(custom.map(|custom| custom.mt(6.0)))
                .child(actions.mt(6.0)),
        );
    for shadow in p.elevation.composer {
        shell = shell.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    let mut out = col().w_full().min_w(0.0).child(shell);
    if !written && !answering {
        out = out.child(key_hints(question, last, p, t));
    }
    Some(out)
}

/// `AskUserQuestionKeyHints`: the card's keys, for the eye only.
fn key_hints(question: &BotAskQuestion, last: bool, p: &Pal, t: &Type) -> El {
    let hint = |keys: &[&str], what: &str| {
        let mut out = row().items_center().gap(4.0);
        for key in keys {
            let cap = el().min_w(18.4).h(16.8).px(4.0).items_center().justify_center().radius(4.8).fill(p.control);
            let mut font = t.mini.lh(t.mini.size);
            if cfg!(target_os = "macos") && *key == "↵" {
                // The system font has no ↵: Chromium takes Lucida Grande's, Rune's own choice is a tiny one.
                font.family = rune::Family::Named("Lucida Grande");
            }
            out = out.child(cap.child(words(*key, font, p.text2).nowrap()));
        }
        out.child(words(what, t.mini, p.text3).nowrap())
    };
    let (choose, go) = if question.multi_select { ("toggle", &["⌘", "↵"][..]) } else { ("choose", &["↵"][..]) };
    let numbers = format!("1–{}", question.options.len().min(NUMBER_KEYS));
    row()
        .a11y_hidden()
        .w_full()
        .mt(8.0)
        .px(16.0)
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(12.0)
        .child(hint(&[&numbers], choose))
        .child(hint(go, if last { "submit" } else { "next" }))
        .child(hint(&["esc"], "skip"))
}
