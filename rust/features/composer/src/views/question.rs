//! `AskUserQuestionComposer` (`ask-user-question-composer.tsx`): the questionnaire that takes the
//! message box's place while Aiden waits for an answer (v0.2 feature, built here because the
//! composer owns the slot; hidden until the host supplies a prompt).

use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionPrompt, parse_recommended_option_label,
};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::focus::RING_REACH;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row, text, text_input};

use super::{css_mix, shadows};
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
pub fn focus_answers(h: &dyn ComposerHost, tx: &mut Tx) {
    let Some(prompt) = h.snapshot().question.as_ref() else { return };
    let state = &h.composer().question;
    if let Some(q) = prompt.questions.get(state.active) {
        tx.focus(option_key(state.active, focus_target(q, state)), true);
    }
}

/// A new prompt arrived (or the host re-presents one): fresh answers with recommendations
/// selected, focus on the recommended (or first) row.
pub fn present_question(h: &mut dyn ComposerHost, tx: &mut Tx) {
    let Some(prompt) = h.snapshot().question.clone() else { return };
    if h.composer().question.prompt_id != prompt.prompt_id {
        h.composer_mut().question = QuestionState::for_prompt(&prompt);
    }
    focus_answers(h, tx);
}

fn prompt_of(h: &dyn ComposerHost) -> Option<AskUserQuestionPrompt> {
    h.snapshot().question.clone()
}

/// Commits the active question with `answer` (`None` skips it).
fn commit(h: &mut dyn ComposerHost, answer: Option<AskUserQuestionAnswer>, tx: &mut Tx) {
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

fn commit_current(h: &mut dyn ComposerHost, tx: &mut Tx) {
    let answer = current_answer(&h.composer().question);
    if answer.is_some() {
        commit(h, answer, tx);
    }
}

fn choose(h: &mut dyn ComposerHost, index: usize, tx: &mut Tx) {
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

fn card_key(h: &mut dyn ComposerHost, ev: &KeyEvent, tx: &mut Tx) -> bool {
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

/// The accessible name the browser computes for an option button: the row number (or nothing
/// when the chosen check replaces it), the label, the `Recommended` badge, the single-select
/// answer's sr-only ", current answer", then the description.
fn option_name(index: usize, text: &str, recommended: bool, chosen: bool, multi: bool, description: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !chosen {
        parts.push(format!("{}", index + 1));
    }
    parts.push(text.to_owned());
    if recommended {
        parts.push("Recommended".to_owned());
    }
    if chosen && !multi {
        parts.push(", current answer".to_owned());
    }
    if !description.is_empty() {
        parts.push(description.to_owned());
    }
    parts.join(" ")
}

/// `.ask-user-question-pill`: a transparent button at least 2.25rem tall with 0.9rem inline
/// padding.
fn pill<H: ComposerHost + 'static>(b: Button<H>, p: &Pal, t: &Type) -> El {
    b.variant(Variant::Transparent).build(p, t).min_h(36.0).px(14.4)
}

/// `grid size-9 place-items-center rounded-pill bg-control/45`: the round well that holds an
/// option's number or check and the custom answer's pencil.
fn well(p: &Pal) -> El {
    el().w(36.0).h(36.0).items_center().justify_center().circle().fill(p.control.alpha(p.control.a * 0.45))
}

/// `.ask-user-question-key`: one key of the shortcut footnote.
fn key_cap(k: &str, p: &Pal, t: &Type) -> El {
    let mut font = t.mini.lh(t.mini.size);
    if cfg!(target_os = "macos") && k == "↵" {
        // The system font has no ↵. Chromium takes Lucida Grande's; Rune's own choice is a tiny one.
        font.family = rune::Family::Named("Lucida Grande");
    }
    el().min_w(18.4)
        .h(16.8)
        .px(4.0)
        .items_center()
        .justify_center()
        .radius(4.8)
        .fill(p.control)
        .child(text(k.to_owned()).font(font).color(p.text2).nowrap())
}

/// The questionnaire (`AskUserQuestionComposer`): the card, then its shortcut footnote.
pub fn ask_user_question_composer<H: ComposerHost + 'static>(
    prompt: &AskUserQuestionPrompt,
    state: &QuestionState,
    focused: bool,
    p: &Pal,
    t: &Type,
) -> El {
    ask_user_question_composer_within::<H>(prompt, state, focused, None, p, t)
}

/// [`ask_user_question_composer`] in a window `window_height` tall: the card stays within
/// `max-h-[min(60dvh,36rem)]` and its question and options scroll between the tabs and the actions.
pub fn ask_user_question_composer_within<H: ComposerHost + 'static>(
    prompt: &AskUserQuestionPrompt,
    state: &QuestionState,
    focused: bool,
    window_height: Option<f32>,
    p: &Pal,
    t: &Type,
) -> El {
    let count = prompt.questions.len();
    let active = state.active.min(count.saturating_sub(1));
    let Some(question) = prompt.questions.get(active) else { return el() };
    let last = active + 1 >= count;
    let tab_name = |i: usize, header: &str| {
        if state.answers.contains_key(&i) {
            format!("{}. {header} Has an answer", i + 1)
        } else {
            format!("{}. {header}", i + 1)
        }
    };

    // `flex min-w-0 flex-1 gap-1`: the question tabs.
    let mut tabs = row()
        .key("ask-user-question-tabs")
        .role("tablist")
        .label("Questions")
        .focus_group()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0);
    for (i, q) in prompt.questions.iter().enumerate() {
        let selected = i == active;
        // The label and the check are two flex items of the button (`gap-1.5`), plus `ml-1`.
        let mut content =
            row().items_center().child(text(format!("{}. {}", i + 1, q.header)).font(t.button).color(p.text).nowrap());
        if state.answers.contains_key(&i) {
            content =
                content.child(icon(&lucide::CHECK, 12.0).color(p.text).ml(10.0).role("image").label("Has an answer"));
        }
        let mut tab = pill(
            Button::<H>::new(tab_key(i), format!("{}. {}", i + 1, q.header))
                .aria_label(tab_name(i, &q.header))
                .content(content)
                .disabled(state.submitting)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    let count = h.snapshot().question.as_ref().map_or(0, |q| q.questions.len());
                    h.composer_mut().question.move_to(i, count);
                    focus_answers(h, tx);
                }),
            p,
            t,
        )
        .role("tab")
        // The card's own `onKeyDown`: the arrows move to the question and keep focus on its tab.
        .on_key_preview(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || h.composer().question.submitting {
                return false;
            }
            let count = h.snapshot().question.as_ref().map_or(0, |q| q.questions.len());
            if count == 0 {
                return false;
            }
            let next = match ev.key {
                Key::Right => (i + 1) % count,
                Key::Left => (i + count - 1) % count,
                Key::Home => 0,
                Key::End => count - 1,
                _ => return false,
            };
            h.composer_mut().question.move_to(next, count);
            tx.focus(tab_key(next), true);
            true
        })
        .focus_selected(selected)
        .controls("ask-user-question-panel");
        if selected {
            // `bg-control text-primary` on the active tab.
            tab = tab.fill(p.control).focus_fill(aiden_ui::pal::CLEAR);
        }
        tabs = tabs.child(tab);
    }

    // `flex shrink-0 items-center gap-2 px-1.5`: the tabs and the close button.
    let header = row().items_center().gap(8.0).px(6.0).child(tabs).child(
        // `.ask-user-question-icon`: a 2rem square with a 1.15rem glyph.
        Button::<H>::new("ask-user-question-close", "Close questionnaire")
            .variant(Variant::Transparent)
            .content(icon(&lucide::X, 18.4).color(p.text))
            .disabled(state.submitting)
            .on_press(|h: &mut H, _| {
                if h.composer().question.submitting {
                    return;
                }
                let response = h.composer().question.response(true);
                h.composer_mut().question.submitting = true;
                h.answer_question(response);
            })
            .build(p, t)
            .size(32.0, 32.0)
            .px(0.0)
            .py(0.0)
            // `.ask-user-question-icon:hover`: `bg-control`.
            .hover_fill(p.control),
    );

    let mode = if question.multi_select { "Select all that apply" } else { "Choose an option or write an answer" };
    // `mt-4 grid gap-1.5`: the options.
    let mut options =
        col().key("ask-user-question-options").role("group").label(question.header.clone()).mt(16.0).gap(6.0);
    for (i, option) in question.options.iter().enumerate() {
        let parsed = parse_recommended_option_label(&option.label);
        let chosen = match state.answers.get(&active) {
            Some(AskUserQuestionAnswer::Option { answer, .. }) => !state.custom_open && answer == &option.label,
            Some(AskUserQuestionAnswer::Multi { selected, .. }) => selected.contains(&option.label),
            _ => false,
        };
        let multi = question.multi_select;
        let mark = if chosen {
            icon(&lucide::CHECK, 16.0).color(p.text2)
        } else {
            text(format!("{}", i + 1)).font(t.regular).color(p.text2)
        };
        let mut title = row()
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(text(parsed.text.clone()).font(t.strong).color(p.text).wrap());
        if parsed.recommended {
            title = title.child(badge("Recommended", BadgeColor::Blue, false, p, t));
        }
        let mut body = col().grow(1.0).min_w(0.0).child(title);
        if !option.description.is_empty() {
            // `mt-0.5 block text-regular leading-snug text-secondary`.
            body = body.child(
                text(option.description.clone())
                    .font(t.regular.lh(t.regular.size * 1.375))
                    .color(p.text2)
                    .wrap()
                    .mt(2.0),
            );
        }
        let name = option_name(i, &parsed.text, parsed.recommended, chosen, multi, &option.description);
        let mut b = Button::<H>::new(option_key(active, i), parsed.text.clone())
            .variant(Variant::Transparent)
            .aria_label(name)
            .content(row().w_full().items_center().gap(12.0).child(well(p).child(mark)).child(body))
            .disabled(state.submitting)
            .on_press(move |h: &mut H, tx: &mut Tx| choose(h, i, tx));
        if !multi {
            b = b.pressed(chosen);
        }
        let mut row_ = b
            .build(p, t)
            // `flex h-auto min-h-16 w-full items-center gap-3 px-3 py-2.5 text-left`; selected,
            // hovered and focused rows take `bg-control`.
            .w_full()
            .min_h(64.0)
            .px(12.0)
            .py(10.0)
            .justify_start()
            // Rune lays hover and focus fills over the fill; a chosen row already shows the
            // control fill, so they add nothing there.
            .fill(if chosen { p.control } else { aiden_ui::pal::CLEAR })
            .hover_fill(if chosen { aiden_ui::pal::CLEAR } else { p.control })
            .focus_fill(if chosen { aiden_ui::pal::CLEAR } else { p.control })
            .on_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key != Key::Enter || ev.mods.cmd || multi {
                    return false;
                }
                let state = &h.composer().question;
                let is_answer = !state.custom_open
                    && h.snapshot().question.as_ref().and_then(|q| q.questions.get(state.active)).is_some_and(|q| {
                        matches!(state.answers.get(&state.active),
                                Some(AskUserQuestionAnswer::Option { answer, .. }) if q.options.get(i).is_some_and(|o| &o.label == answer))
                    });
                if is_answer {
                    commit_current(h, tx);
                } else {
                    choose(h, i, tx);
                }
                true
            });
        if multi {
            row_ = row_.role("checkbox").checked(chosen);
        }
        options = options.child(row_);
    }

    let next_label = if last { "Submit" } else { "Next" };
    let custom: El = if state.custom_open {
        let draft = state.custom_drafts.get(&active).cloned().unwrap_or_default();
        // `.text-entry-shell flex items-end gap-2 rounded-card bg-input p-2.5
        // focus-within:bg-control`: pencil, field and its own Next/Submit.
        row()
            .key("ask-user-question-custom-shell")
            .w_full()
            .items_end()
            .gap(8.0)
            .padding(10.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.input)
            .child(icon(&lucide::PENCIL, 16.0).color(p.text2).mb(8.0))
            .child(
                text_input(&draft, t.button)
                    .key(CUSTOM_INPUT_KEY)
                    .label(format!("Custom answer for {}", question.question))
                    .placeholder("Tell Aiden what to do instead", p.text2)
                    .spellcheck(true)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(32.0)
                    .py(4.0)
                    .on_edit(move |h: &mut H| h.composer_mut().question.custom_drafts.entry(active).or_default())
                    // `onChange`: the typed answer counts at once, so leaving by a tab keeps it.
                    .on_input_change(|h: &mut H, _tx: &mut Tx| h.composer_mut().question.custom_changed())
                    .on_submit(move |h: &mut H, tx: &mut Tx| {
                        if h.composer().question.custom_drafts.get(&active).is_some_and(|e| e.is_composing()) {
                            return;
                        }
                        commit_current(h, tx);
                    })
                    .on_key_preview(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                        if ev.key == Key::Escape {
                            h.composer_mut().question.custom_open = false;
                            focus_answers(h, tx);
                            return true;
                        }
                        if ev.key == Key::Enter && !ev.mods.shift && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                            if h.composer().question.custom_drafts.get(&active).is_some_and(|e| e.is_composing()) {
                                return true;
                            }
                            commit_current(h, tx);
                            return true;
                        }
                        false
                    }),
            )
            .child(pill(
                Button::<H>::new("ask-user-question-custom-next", next_label)
                    .disabled(state.submitting || current_answer(state).is_none())
                    .on_press(|h: &mut H, tx| commit_current(h, tx)),
                p,
                t,
            ))
    } else {
        // `.ask-user-question-custom flex h-auto min-h-11 items-center gap-3 px-3 text-secondary`.
        Button::<H>::new("ask-user-question-custom", "Type your own answer")
            .variant(Variant::Transparent)
            .content(
                row()
                    .items_center()
                    .gap(12.0)
                    .child(well(p).child(icon(&lucide::PENCIL, 16.0).color(p.text2)))
                    .child(text("Type your own answer").font(t.regular).color(p.text2).nowrap()),
            )
            .disabled(state.submitting)
            .on_press(move |h: &mut H, tx| {
                let q = &mut h.composer_mut().question;
                q.custom_open = true;
                q.custom_drafts.entry(q.active).or_default();
                tx.focus(CUSTOM_INPUT_KEY, true);
            })
            .build(p, t)
            .min_h(44.0)
            .px(12.0)
            .hover_fill(p.control)
            .focus_fill(p.control)
            .self_start()
    };

    // `mt-3 flex min-h-12 flex-wrap items-end justify-end gap-2 px-1.5`: the custom answer takes
    // the whole first line (`basis-full`); Next and Skip sit at the end of the second.
    let mut actions = row().key("ask-user-question-actions").w_full().items_end().justify_end().gap(8.0);
    if !state.custom_open && state.answers.contains_key(&active) {
        actions = actions.child(pill(
            Button::<H>::new("ask-user-question-next", next_label)
                .disabled(state.submitting)
                .on_press(|h: &mut H, tx| commit_current(h, tx)),
            p,
            t,
        ));
    }
    actions = actions.child(pill(
        Button::<H>::new("ask-user-question-skip", if state.submitting { "Sending…" } else { "Skip" })
            .disabled(state.submitting)
            .on_press(|h: &mut H, tx| commit(h, None, tx)),
        p,
        t,
    ));
    let footer = col().w_full().mt(12.0).min_h(48.0).px(6.0).gap(8.0).child(custom).child(actions);

    let mut panel = col()
        .key("ask-user-question-panel")
        .role("tabpanel")
        .label(tab_name(active, &question.header))
        .min_w(0.0)
        // `overflow-y-auto px-1.5`: the stylesheet's `scrollbar-gutter: stable` reserves the
        // classic scrollbar's width at the end.
        .pl(6.0)
        .pr(6.0 + SCROLLBAR_GUTTER)
        .child(text(question.question.clone()).role("heading").level(2).font(t.strong).color(p.text).wrap().mt(12.0))
        .child(text(format!("{} of {count} · {mode}", active + 1)).font(t.small).color(p.text2).wrap().mt(4.0))
        .child(options);
    if window_height.is_some() {
        // `-mb-1 min-h-0 overflow-y-auto pb-1`: room for the last option's focus ring.
        panel = panel.shrink().min_h(0.0).mb(-RING_REACH).pb(RING_REACH).scroll(rune::ScrollSpec::default());
    }

    // `.composer-shell .ask-user-question-shell -mt-1 p-2.5 bg-popover shadow-composer`, with the
    // shell's `:focus-within` tint.
    let mut card = shadows(
        col()
            .key(QUESTION_KEY)
            .role("region")
            .label(question.question.clone())
            .w_full()
            .mt(-4.0)
            .padding(10.0)
            .squircle(aiden_theme::generated::RADII.composer)
            .fill(if focused { css_mix(p.popover, p.text, 98.0) } else { p.popover })
            .on_focus_within_change(|h: &mut H, inside: bool, _tx: &mut Tx| h.composer_mut().focused = inside)
            .on_key(|host: &mut H, value: &KeyEvent, tx: &mut Tx| card_key(host, value, tx))
            .child(header)
            .child(panel)
            .child(footer),
        p.elevation.composer,
    );

    if let Some(height) = window_height {
        card = card.max_h((height * 0.6).min(576.0));
    }

    let mut out = col().key("ask-user-question-composer").w_full().child(card);
    if !state.custom_open && !state.submitting {
        // `AskUserQuestionKeyHints`: `mt-2 flex flex-wrap items-center justify-center gap-x-3
        // gap-y-1 px-4 text-mini text-tertiary`, hidden from assistive tech.
        let max = question.options.len().clamp(1, 5);
        let hint = |keys: &[&str], what: &str| {
            let mut r = row().items_center().gap(4.0);
            for k in keys {
                r = r.child(key_cap(k, p, t));
            }
            r.child(text(what.to_owned()).font(t.mini).color(p.text3).nowrap())
        };
        let range = format!("1–{max}");
        let enter: &[&str] = if question.multi_select { &["⌘", "↵"] } else { &["↵"] };
        out = out.child(
            row()
                .key("ask-user-question-hints")
                .a11y_hidden()
                .w_full()
                .mt(8.0)
                .px(16.0)
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(12.0)
                .child(hint(&[range.as_str()], if question.multi_select { "toggle" } else { "choose" }))
                .child(hint(enter, if last { "submit" } else { "next" }))
                .child(hint(&["esc"], "skip")),
        );
    }
    out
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
