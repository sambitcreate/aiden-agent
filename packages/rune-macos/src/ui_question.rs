//! Questionnaire presentation and drafts. No clock, networking, grants or durable receipts.
use super::{UiAction, UiState};
use crate::theme::{self, BODY, CAPTION, RADIUS_BUTTON, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS};
use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, row, text, text_input};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    /// Raw label is the wire identity. Recommended suffix removal is display-only.
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionSpec {
    pub header: String,
    pub question: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionPrompt {
    /// Opaque controller-issued UI ownership. This is not a durable attempt key.
    pub binding: String,
    pub prompt_id: String,
    /// Display metadata only. The controller supplies authoritative expiry state.
    pub expires_at: Option<String>,
    pub questions: Vec<QuestionSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionAnswer {
    Option {
        question_index: usize,
        answer: String,
    },
    Multi {
        question_index: usize,
        selected: Vec<String>,
    },
    Custom {
        question_index: usize,
        answer: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuestionDisplayState {
    #[default]
    Ready,
    Loading,
    Disabled,
    Expired,
    Unknown,
}

pub struct QuestionnaireState {
    prompt: QuestionPrompt,
    pub display: QuestionDisplayState,
    active: usize,
    answers: Vec<Option<QuestionAnswer>>,
    custom: Vec<TextEdit>,
    custom_open: Vec<bool>,
    custom_touched: Vec<bool>,
    error: Option<String>,
    focus_option: usize,
    panel_revision: u64,
}

fn bounded(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max
}

fn display_label(raw: &str) -> (&str, bool) {
    const SUFFIX: &str = "(recommended)";
    if raw.len() >= SUFFIX.len() {
        let split = raw.len() - SUFFIX.len();
        if raw.is_char_boundary(split) && raw[split..].eq_ignore_ascii_case(SUFFIX) {
            let label = raw[..split].trim_end();
            if !label.is_empty() {
                return (label, true);
            }
        }
    }
    (raw, false)
}

impl QuestionPrompt {
    /// Defensive presentation bounds. Root must still validate authoritative Remote grammar.
    pub fn validate(&self) -> Result<(), String> {
        if !bounded(&self.binding, 1024)
            || !bounded(&self.prompt_id, 128)
            || !(1..=4).contains(&self.questions.len())
        {
            return Err(
                "A questionnaire needs an owner, a prompt and one to four questions.".into(),
            );
        }
        for question in &self.questions {
            if !bounded(&question.header, 16)
                || !bounded(&question.question, 1000)
                || !(2..=5).contains(&question.options.len())
            {
                return Err("Question text or option count is invalid.".into());
            }
            let mut labels = std::collections::HashSet::new();
            for option in &question.options {
                if !bounded(&option.label, 60)
                    || option.description.chars().count() > 2000
                    || !labels.insert(&option.label)
                {
                    return Err(
                        "Question options need distinct bounded labels and descriptions.".into(),
                    );
                }
            }
        }
        Ok(())
    }
}

impl QuestionnaireState {
    pub fn new(prompt: QuestionPrompt, display: QuestionDisplayState) -> Result<Self, String> {
        prompt.validate()?;
        let answers: Vec<Option<QuestionAnswer>> = prompt
            .questions
            .iter()
            .enumerate()
            .map(|(question_index, q)| {
                let marked: Vec<String> = q
                    .options
                    .iter()
                    .filter(|o| display_label(&o.label).1)
                    .map(|o| o.label.clone())
                    .collect();
                if marked.is_empty() {
                    None
                } else if q.multi_select {
                    Some(QuestionAnswer::Multi {
                        question_index,
                        selected: marked,
                    })
                } else {
                    Some(QuestionAnswer::Option {
                        question_index,
                        answer: marked[0].clone(),
                    })
                }
            })
            .collect();
        let focus_option = match &answers[0] {
            Some(QuestionAnswer::Option { answer, .. }) => prompt.questions[0]
                .options
                .iter()
                .position(|o| &o.label == answer)
                .unwrap_or(0),
            _ => 0,
        };
        let count = prompt.questions.len();
        Ok(Self {
            prompt,
            display,
            active: 0,
            answers,
            custom: (0..count).map(|_| TextEdit::new("")).collect(),
            custom_open: vec![false; count],
            custom_touched: vec![false; count],
            error: None,
            focus_option,
            panel_revision: 0,
        })
    }
    pub fn prompt(&self) -> &QuestionPrompt {
        &self.prompt
    }
    pub fn answers(&self) -> Vec<QuestionAnswer> {
        self.answers.iter().flatten().cloned().collect()
    }
    fn ready(&self) -> bool {
        self.display == QuestionDisplayState::Ready
    }
    fn select(&mut self, index: usize) {
        if !self.ready() {
            return;
        }
        let q = &self.prompt.questions[self.active];
        let Some(option) = q.options.get(index) else {
            return;
        };
        let label = option.label.clone();
        self.answers[self.active] = if q.multi_select {
            let mut selected = match &self.answers[self.active] {
                Some(QuestionAnswer::Multi { selected, .. }) => selected.clone(),
                _ => vec![],
            };
            if let Some(i) = selected.iter().position(|s| s == &label) {
                selected.remove(i);
            } else {
                selected.push(label);
            }
            if selected.is_empty() {
                None
            } else {
                Some(QuestionAnswer::Multi {
                    question_index: self.active,
                    selected,
                })
            }
        } else {
            Some(QuestionAnswer::Option {
                question_index: self.active,
                answer: label,
            })
        };
        self.focus_option = index;
        self.panel_revision += 1;
        self.custom[self.active].replace_text("");
        self.custom[self.active].focused = false;
        self.custom_open[self.active] = false;
        self.custom_touched[self.active] = false;
        self.error = None;
    }
    fn move_to(&mut self, index: usize) {
        if self.ready() && index < self.prompt.questions.len() {
            self.custom[self.active].focused = false;
            self.active = index;
            self.focus_option = match &self.answers[index] {
                Some(QuestionAnswer::Option { answer, .. }) => self.prompt.questions[index]
                    .options
                    .iter()
                    .position(|o| &o.label == answer)
                    .unwrap_or(0),
                _ => 0,
            };
            self.custom_open[index] = self.custom_touched[index];
            // Roving tabs retain their own focus, even when a draft editor remounts.
            self.custom[index].focused = false;
            self.error = None;
        }
    }
    fn commit_custom(&mut self) -> bool {
        if !self.ready() || self.custom[self.active].preedit.is_some() {
            return false;
        }
        let answer = self.custom[self.active].text.trim();
        if !bounded(answer, 4000) {
            self.error = Some("Enter an answer of up to 4,000 characters.".into());
            return false;
        }
        self.answers[self.active] = Some(QuestionAnswer::Custom {
            question_index: self.active,
            answer: answer.into(),
        });
        self.error = None;
        true
    }
    fn valid_answers(&self, cancelled: bool, answers: &[QuestionAnswer]) -> bool {
        if cancelled {
            return answers.is_empty();
        }
        let mut seen = std::collections::HashSet::new();
        answers.iter().all(|answer| {
            let index = match answer {
                QuestionAnswer::Option { question_index, .. }
                | QuestionAnswer::Multi { question_index, .. }
                | QuestionAnswer::Custom { question_index, .. } => *question_index,
            };
            let Some(q) = self.prompt.questions.get(index) else {
                return false;
            };
            if !seen.insert(index) {
                return false;
            }
            match answer {
                QuestionAnswer::Option { answer, .. } => {
                    !q.multi_select && q.options.iter().any(|o| &o.label == answer)
                }
                QuestionAnswer::Multi { selected, .. } => {
                    q.multi_select
                        && !selected.is_empty()
                        && selected.len() <= 5
                        && selected
                            .iter()
                            .collect::<std::collections::HashSet<_>>()
                            .len()
                            == selected.len()
                        && selected
                            .iter()
                            .all(|s| q.options.iter().any(|o| &o.label == s))
                }
                QuestionAnswer::Custom { answer, .. } => {
                    bounded(answer, 4000) && answer == answer.trim()
                }
            }
        })
    }
    pub(super) fn admit_response(
        &mut self,
        binding: &str,
        prompt: &str,
        cancelled: bool,
        answers: &[QuestionAnswer],
    ) -> bool {
        if !self.ready()
            || self.prompt.binding != binding
            || self.prompt.prompt_id != prompt
            || !self.valid_answers(cancelled, answers)
        {
            return false;
        }
        // UI debounce only. Root owns the immutable intent, durable key and uncertainty policy.
        self.display = QuestionDisplayState::Loading;
        for custom in &mut self.custom {
            custom.focused = false;
        }
        true
    }
}

fn current<'a>(
    s: &'a mut UiState,
    binding: &str,
    prompt: &str,
) -> Option<&'a mut QuestionnaireState> {
    if s.loading {
        return None;
    }
    s.pending_question
        .as_mut()
        .filter(|q| q.ready() && q.prompt.binding == binding && q.prompt.prompt_id == prompt)
}

fn commit(s: &mut UiState, binding: &str, prompt: &str, skip: bool, custom: bool) {
    let Some(q) = current(s, binding, prompt) else {
        return;
    };
    if custom && !q.commit_custom() {
        return;
    }
    if skip {
        q.answers[q.active] = None;
    }
    if q.active + 1 < q.prompt.questions.len() {
        q.move_to(q.active + 1);
        q.panel_revision += 1;
        return;
    }
    let answers = q.answers();
    s.dispatch(UiAction::SubmitQuestion {
        binding: binding.into(),
        prompt_id: prompt.into(),
        cancelled: false,
        answers,
    });
}

fn option_key(
    s: &mut UiState,
    event: &KeyEvent,
    tx: &mut Tx,
    binding: &str,
    prompt: &str,
    index: usize,
) -> bool {
    if event.key != Key::Enter
        || event.mods.cmd
        || event.mods.ctrl
        || event.mods.alt
        || event.mods.shift
    {
        return false;
    }
    if tx.key_repeat() {
        return true;
    }
    let Some(q) = current(s, binding, prompt) else {
        return true;
    };
    let question = &q.prompt.questions[q.active];
    let selected = matches!(&q.answers[q.active], Some(QuestionAnswer::Option { answer, .. }) if answer == &question.options[index].label);
    if !question.multi_select && selected {
        commit(s, binding, prompt, false, false);
    } else {
        q.select(index);
    }
    true
}

fn card_key(s: &mut UiState, event: &KeyEvent, tx: &mut Tx, binding: &str, prompt: &str) -> bool {
    let Some(q) = current(s, binding, prompt) else {
        return false;
    };
    if q.custom_open[q.active] || event.mods.alt {
        return false;
    }
    if event.key == Key::Enter && (event.mods.cmd || event.mods.ctrl) {
        if !tx.key_repeat() && q.answers[q.active].is_some() {
            commit(s, binding, prompt, false, false);
        }
        return true;
    }
    if event.mods.cmd || event.mods.ctrl {
        return false;
    }
    if event.key == Key::Escape {
        if !tx.key_repeat() {
            commit(s, binding, prompt, true, false);
        }
        return true;
    }
    if let Key::Text(digit) = &event.key {
        if let Ok(index @ 1..=5) = digit.parse::<usize>() {
            if !tx.key_repeat() {
                q.select(index - 1);
            }
            return true;
        }
    }
    false
}

/// Window/fixture fallback; production callers require a mounted, uncovered conversation.
/// This admits explicit keys when no control has focus; it does not move native focus.
pub fn unfocused_key(s: &mut UiState, event: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.focused().is_some() || s.loading {
        return false;
    }
    let Some(q) = s.pending_question.as_ref() else {
        return false;
    };
    if !q.ready()
        || q.custom_open[q.active]
        || q.custom.iter().any(|e| e.focused || e.preedit.is_some())
    {
        return false;
    }
    let binding = q.prompt.binding.clone();
    let prompt = q.prompt.prompt_id.clone();
    let index = q.focus_option;
    if event.key == Key::Enter && !event.mods.cmd && !event.mods.ctrl {
        return option_key(s, event, tx, &binding, &prompt, index);
    }
    card_key(s, event, tx, &binding, &prompt)
}

fn action(
    label: &str,
    key: &str,
    enabled: bool,
    primary: bool,
    f: impl Fn(&mut UiState) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .control_size(ControlSize::Large)
        .variant(if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Neutral
        })
        .disabled(!enabled)
        .on_press(f)
        .build(k)
        .key(key)
}

pub fn view(q: &QuestionnaireState, loading: bool, busy: bool, k: &Kit) -> El {
    let enabled = q.ready() && !loading;
    let question = &q.prompt.questions[q.active];
    let binding = q.prompt.binding.clone();
    let prompt = q.prompt.prompt_id.clone();
    let b = binding.clone();
    let p = prompt.clone();
    let mut tabs = row()
        .key("question-tabs")
        .role("tablist")
        .label("Questions")
        .focus_group()
        .gap(SPACE_XS)
        .w_full()
        .on_key(move |s: &mut UiState, e, _| {
            if e.mods.cmd || e.mods.ctrl || e.mods.alt {
                return false;
            }
            let Some(q) = current(s, &b, &p) else {
                return false;
            };
            let count = q.prompt.questions.len();
            let next = match e.key {
                Key::Left => (q.active + count - 1) % count,
                Key::Right => (q.active + 1) % count,
                Key::Home => 0,
                Key::End => count - 1,
                _ => return false,
            };
            q.move_to(next);
            false // Rune's focus group moves keyboard focus with the same key.
        });
    for (index, spec) in q.prompt.questions.iter().enumerate() {
        let b = binding.clone();
        let p = prompt.clone();
        tabs = tabs.child(
            action(
                &spec.header,
                &format!("question-tab-{index}"),
                enabled,
                false,
                move |s| {
                    if let Some(q) = current(s, &b, &p) {
                        q.move_to(index);
                    }
                },
                k,
            )
            .role("tab")
            .fill(if index == q.active {
                k.c.layer_03
            } else {
                k.c.bg_base
            })
            .focus_selected(index == q.active)
            .a11y_value(if index == q.active {
                "Selected"
            } else {
                "Not selected"
            })
            .position_in_set(index + 1, q.prompt.questions.len())
            .grow(1.0)
            .shrink(),
        );
    }
    let mut options = col()
        .key("question-options")
        .role("group")
        .label(&question.question)
        .gap(SPACE_SM)
        .w_full();
    for (index, option) in question.options.iter().enumerate() {
        let selected = match &q.answers[q.active] {
            Some(QuestionAnswer::Option { answer, .. }) => answer == &option.label,
            Some(QuestionAnswer::Multi { selected, .. }) => selected.contains(&option.label),
            _ => false,
        };
        let (label, recommended) = display_label(&option.label);
        let b = binding.clone();
        let p = prompt.clone();
        let mut choice = row()
            .key(format!("question-option-{index}"))
            .role(if question.multi_select {
                "checkbox"
            } else {
                "button"
            })
            .label(label)
            .description(format!(
                "{}{}",
                option.description,
                if recommended { " Recommended." } else { "" }
            ))
            .checked(selected)
            .position_in_set(index + 1, question.options.len())
            .focusable(enabled)
            .focus_selected(index == q.focus_option)
            .disabled(!enabled)
            .focus_ring(2.0, 2.0, k.c.border_focus)
            .radius(RADIUS_BUTTON)
            .fill(if selected {
                theme::selection(k)
            } else {
                k.c.layer_02
            })
            .gap(SPACE_MD)
            .px(SPACE_MD)
            .py(SPACE_MD)
            .min_h(64.0)
            .w_full()
            .items_start()
            .child(
                text(if selected {
                    "✓".to_string()
                } else {
                    (index + 1).to_string()
                })
                .font(BODY)
                .color(k.c.text_base)
                .w(20.0)
                .a11y_hidden(),
            );
        let mut words = col()
            .grow(1.0)
            .shrink()
            .gap(SPACE_XS)
            .child(text(label).font(k.ty.ui_medium).color(k.c.text_base));
        if recommended {
            words = words.child(text("Recommended").font(CAPTION).color(k.c.text_accent));
        }
        if !option.description.is_empty() {
            words = words.child(
                text(&option.description)
                    .font(CAPTION)
                    .color(k.c.text_muted),
            );
        }
        choice = choice.child(words.a11y_hidden());
        if enabled {
            let kb = binding.clone();
            let kp = prompt.clone();
            choice = choice
                .hover(k.c.hover)
                .on_press(move |s: &mut UiState| {
                    if let Some(q) = current(s, &b, &p) {
                        q.select(index);
                    }
                })
                .on_key(move |s, e, tx| option_key(s, e, tx, &kb, &kp, index));
        }
        options = options.child(choice);
    }
    let b = binding.clone();
    let p = prompt.clone();
    let mut panel = col()
        .key(format!("question-panel-{}", q.active))
        .role("tabpanel")
        .label(&question.header)
        .description(&question.question)
        .focus_return("question-options")
        .w_full()
        .gap(SPACE_MD)
        .child(text(&question.question).font(BODY).color(k.c.text_base))
        .child(options);
    if q.custom_open[q.active] {
        let b = binding.clone();
        let p = prompt.clone();
        let kb = binding.clone();
        let kp = prompt.clone();
        let index = q.active;
        let mut input = text_input(&q.custom[q.active], BODY)
            .key("question-custom-input")
            .label("Your answer")
            .description(
                "Enter accepts this answer. Shift-Enter adds a line. Escape returns to choices.",
            )
            .placeholder("Type your answer…", k.c.text_faint)
            .w_full()
            .min_h(64.0)
            .color(k.c.text_base)
            .caret(k.c.text_base, k.selection())
            .disabled(!enabled);
        if enabled {
            input = input
                .on_edit(move |s: &mut UiState| {
                    if s.pending_question.as_ref().is_some_and(|q| {
                        q.prompt.binding == b
                            && q.prompt.prompt_id == p
                            && q.active == index
                            && q.ready()
                    }) {
                        &mut s.pending_question.as_mut().unwrap().custom[index]
                    } else {
                        &mut s.question_rejected_edit
                    }
                })
                .on_input_change({
                    let b = binding.clone();
                    let p = prompt.clone();
                    move |s: &mut UiState, tx| {
                        if let Some(q) = current(s, &b, &p) {
                            tx.scroll_into_view_in("question-scroll", "question-custom-editor");
                            q.custom_touched[q.active] = true;
                            // Match the reference: edits replace the option immediately, so
                            // Escape/tab navigation cannot silently restore an old choice.
                            if q.custom[q.active].text.chars().count() > 4000 {
                                let capped: String =
                                    q.custom[q.active].text.chars().take(4000).collect();
                                q.custom[q.active].replace_text(capped);
                            }
                            let answer = q.custom[q.active].text.trim();
                            q.answers[q.active] = if answer.is_empty() {
                                None
                            } else {
                                Some(QuestionAnswer::Custom {
                                    question_index: q.active,
                                    answer: answer.into(),
                                })
                            };
                            q.error = None;
                        }
                    }
                })
                .on_input_key(move |s: &mut UiState, e, tx| {
                    let Some(q) = current(s, &kb, &kp) else {
                        return false;
                    };
                    if q.custom[q.active].preedit.is_some() {
                        return false;
                    }
                    if e.key == Key::Escape {
                        if !tx.key_repeat() {
                            q.custom_open[q.active] = false;
                            q.custom[q.active].focused = false;
                        }
                        return true;
                    }
                    if e.key == Key::Enter && !e.mods.shift {
                        if !tx.key_repeat() {
                            commit(s, &kb, &kp, false, true);
                        }
                        return true;
                    }
                    false
                });
        }
        panel = panel.child(
            col()
                .key("question-custom-editor")
                .focus_return("question-options")
                .px(SPACE_MD)
                .py(SPACE_MD)
                .radius(RADIUS_BUTTON)
                .fill(k.c.layer_02)
                .child(rune::auto_grow(input, 2, 4)),
        );
    } else {
        panel = panel.child(
            Button::new("Type your answer")
                .control_size(ControlSize::Large)
                .variant(ButtonVariant::Neutral)
                .disabled(!enabled)
                .on_press_tx(move |s: &mut UiState, tx| {
                    if let Some(q) = current(s, &b, &p) {
                        q.custom_open[q.active] = true;
                        q.custom[q.active].focused = true;
                        // Reveal the whole input well, including the lines below the caret.
                        tx.scroll_into_view_in("question-scroll", "question-custom-editor");
                    }
                })
                .build(k)
                .key("question-custom")
                .self_start(),
        );
    }
    if let Some(error) = &q.error {
        panel = panel.child(text(error).font(CAPTION).color(k.c.danger.fg).role("alert"));
    }
    let status = match q.display {
        QuestionDisplayState::Ready if loading => "Loading question…",
        QuestionDisplayState::Ready => "Aiden is waiting for your answers.",
        QuestionDisplayState::Loading => "Sending answers…",
        QuestionDisplayState::Disabled => "Answers are unavailable from this view.",
        QuestionDisplayState::Expired => {
            "Question expired. Aiden has continued. Follow-up is unavailable in this preview."
        }
        QuestionDisplayState::Unknown => {
            "Answer outcome unknown. Wait for the host to confirm. Do not submit again."
        }
    };
    let b = binding.clone();
    let p = prompt.clone();
    let previous = action(
        "Previous",
        "question-previous",
        enabled && q.active > 0,
        false,
        move |s| {
            if let Some(q) = current(s, &b, &p) {
                q.move_to(q.active.saturating_sub(1));
            }
        },
        k,
    );
    let b = binding.clone();
    let p = prompt.clone();
    let skip = action(
        "Skip",
        "question-skip",
        enabled,
        false,
        move |s| commit(s, &b, &p, true, false),
        k,
    )
    .shortcut_hint("Escape");
    let b = binding.clone();
    let p = prompt.clone();
    let custom = q.custom_open[q.active];
    let can_commit = if custom {
        bounded(q.custom[q.active].text.trim(), 4000)
    } else {
        q.answers[q.active].is_some()
    };
    let next = action(
        if q.display == QuestionDisplayState::Loading {
            "Sending…"
        } else if q.active + 1 == q.prompt.questions.len() {
            "Submit"
        } else {
            "Next"
        },
        "question-next",
        enabled && can_commit,
        true,
        move |s| commit(s, &b, &p, false, custom),
        k,
    )
    .shortcut_hint("⌘Enter");
    let b = binding.clone();
    let p = prompt.clone();
    let close = action(
        "Close",
        "question-close",
        enabled,
        false,
        move |s| {
            s.dispatch(UiAction::SubmitQuestion {
                binding: b.clone(),
                prompt_id: p.clone(),
                cancelled: true,
                answers: vec![],
            })
        },
        k,
    );
    let kb = binding.clone();
    let kp = prompt.clone();
    let mut card = col()
        .key(format!("questionnaire-{}-{}", binding, prompt))
        .role("group")
        .label("Answer Aiden's questions")
        .description("Escape skips the current question. Close dismisses the questionnaire.")
        .w_full()
        .max_h(400.0)
        .px(SPACE_LG)
        .py(SPACE_LG)
        .gap(SPACE_SM)
        .on_key(move |s: &mut UiState, e, tx| card_key(s, e, tx, &kb, &kp))
        // Rune documents a zero-size return marker as applying to its parent scope.
        .child(
            rune::el()
                .key(format!("question-focus-{}", q.panel_revision))
                .size(0.0, 0.0)
                .focus_return("question-options"),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(SPACE_SM)
                .child(
                    text(format!(
                        "Question {} of {}",
                        q.active + 1,
                        q.prompt.questions.len()
                    ))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .grow(1.0),
                )
                .child(close),
        )
        .child(tabs)
        .child(
            col()
                .key("question-scroll")
                .w_full()
                .max_h(228.0)
                .shrink()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(SPACE_SM)
                .child(panel),
        )
        .child(
            text(status)
                .key("question-status")
                .font(CAPTION)
                .color(k.c.text_muted)
                .role("status"),
        )
        .child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .child(previous)
                .child(skip)
                .child(rune::el().grow(1.0))
                .child(next),
        );
    if let Some(expiry) = &q.prompt.expires_at {
        card = card.description(format!(
            "{status} Host deadline: {expiry}. Escape skips this question; Close dismisses all."
        ));
    }
    if q.display == QuestionDisplayState::Expired {
        card = card.child(
            action(
                "Send as follow-up",
                "question-follow-up",
                false,
                false,
                |_| {},
                k,
            )
            .description("Unavailable until the host supplies an authorized follow-up route."),
        );
    }
    if busy {
        card = card.child(
            action(
                "Stop",
                "question-stop",
                true,
                false,
                |s| s.dispatch(UiAction::Stop),
                k,
            )
            .self_end(),
        );
    }
    theme::composer_surface(card, k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Ime, Mods, Runtime};

    fn prompt() -> QuestionPrompt {
        QuestionPrompt {
            binding: "fixture-host-generation-1".into(),
            prompt_id: "q-fixture".into(),
            expires_at: None,
            questions: vec![
                QuestionSpec {
                    header: "Approach".into(),
                    question: "Which approach should we use?".into(),
                    multi_select: false,
                    options: vec![
                        QuestionOption {
                            label: "Small change (Recommended)".into(),
                            description: "Keep the existing flow.".into(),
                        },
                        QuestionOption {
                            label: "Explore first".into(),
                            description: "Compare alternatives.".into(),
                        },
                    ],
                },
                QuestionSpec {
                    header: "Checks".into(),
                    question: "Which checks should we include?".into(),
                    multi_select: true,
                    options: vec![
                        QuestionOption {
                            label: "Keyboard (Recommended)".into(),
                            description: "Exercise focus and shortcuts.".into(),
                        },
                        QuestionOption {
                            label: "Layout (Recommended)".into(),
                            description: "Check narrow windows.".into(),
                        },
                    ],
                },
            ],
        }
    }
    fn state() -> UiState {
        let mut s = UiState::default();
        s.host_mode = Some(super::super::HostMode::Remote);
        s.connected = true;
        s.set_pending_question(Some(prompt()), QuestionDisplayState::Ready)
            .unwrap();
        s
    }
    fn runtime(size: (f32, f32)) -> Runtime<UiState> {
        let mut rt = Runtime::new(state(), super::super::view, size, Env::new(false, 1.0));
        rt.on_key = Some(unfocused_key);
        rt.frame(0.0);
        rt
    }
    fn click(rt: &mut Runtime<UiState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }
    fn key(rt: &mut Runtime<UiState>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(0.0);
    }
    fn question(rt: &Runtime<UiState>) -> &QuestionnaireState {
        rt.state.pending_question.as_ref().unwrap()
    }

    #[test]
    fn recommendations_keep_raw_identity_and_never_send_without_a_gesture() {
        let s = state();
        let q = s.pending_question.as_ref().unwrap();
        assert_eq!(
            q.answers(),
            vec![
                QuestionAnswer::Option {
                    question_index: 0,
                    answer: "Small change (Recommended)".into()
                },
                QuestionAnswer::Multi {
                    question_index: 1,
                    selected: vec![
                        "Keyboard (Recommended)".into(),
                        "Layout (Recommended)".into()
                    ]
                },
            ]
        );
        assert!(s.pending_actions.is_empty());
        assert_eq!(display_label("Choice (rEcOmMeNdEd)"), ("Choice", true));
        assert_eq!(display_label("(Recommended)"), ("(Recommended)", false));
    }
    #[test]
    fn replacement_resets_drafts_for_owner_prompt_or_content_change_only() {
        let mut s = state();
        {
            let q = s.pending_question.as_mut().unwrap();
            q.select(1);
            q.custom[0].replace_text("Draft kept");
            q.custom_open[0] = true;
            q.custom[0].focused = true;
        }
        s.set_pending_question(Some(prompt()), QuestionDisplayState::Unknown)
            .unwrap();
        assert_eq!(
            s.pending_question.as_ref().unwrap().custom[0].text,
            "Draft kept"
        );
        for change in 0..3 {
            let mut next = prompt();
            if change == 0 {
                next.binding = "fixture-host-generation-2".into();
            }
            if change == 1 {
                next.prompt_id = "q-replacement".into();
            }
            if change == 2 {
                next.questions[0].options[1].label = "Different identity".into();
            }
            s.set_pending_question(Some(next), QuestionDisplayState::Ready)
                .unwrap();
            let q = s.pending_question.as_ref().unwrap();
            assert!(q.custom[0].text.is_empty());
            assert!(!q.custom[0].focused);
            assert!(!q.custom_open[0]);
        }
    }
    #[test]
    fn skip_and_empty_multi_are_omitted_and_close_has_no_answers() {
        let mut s = state();
        let b = prompt().binding;
        let p = prompt().prompt_id;
        commit(&mut s, &b, &p, true, false);
        {
            let q = s.pending_question.as_mut().unwrap();
            q.select(0);
            q.select(1);
        }
        commit(&mut s, &b, &p, true, false);
        assert_eq!(
            s.pending_actions,
            vec![UiAction::SubmitQuestion {
                binding: b.clone(),
                prompt_id: p.clone(),
                cancelled: false,
                answers: vec![]
            }]
        );
        let mut s = state();
        s.dispatch(UiAction::SubmitQuestion {
            binding: b.clone(),
            prompt_id: p.clone(),
            cancelled: true,
            answers: vec![],
        });
        assert_eq!(
            s.pending_actions,
            vec![UiAction::SubmitQuestion {
                binding: b,
                prompt_id: p,
                cancelled: true,
                answers: vec![]
            }]
        );
    }
    #[test]
    fn custom_is_trimmed_and_unicode_codepoint_bound_is_independent_of_utf8_bytes() {
        let mut q = QuestionnaireState::new(prompt(), QuestionDisplayState::Ready).unwrap();
        q.custom[0].replace_text(format!("  {} \n", "🦀".repeat(4000)));
        assert!(q.commit_custom());
        assert!(
            matches!(&q.answers[0], Some(QuestionAnswer::Custom { answer, .. }) if answer.chars().count() == 4000 && answer.len() == 16000)
        );
        q.custom[0].replace_text("🦀".repeat(4001));
        assert!(!q.commit_custom());
        q.custom[0].replace_text(" \n ");
        assert!(!q.commit_custom());
    }
    #[test]
    fn invalid_foreign_repeated_and_nonready_intents_cannot_mutate_responses() {
        let mut s = state();
        let original = s.pending_question.as_ref().unwrap().answers();
        let intent = |binding: &str, answers| UiAction::SubmitQuestion {
            binding: binding.into(),
            prompt_id: "q-fixture".into(),
            cancelled: false,
            answers,
        };
        s.dispatch(intent("old-host", original.clone()));
        s.dispatch(intent(
            &prompt().binding,
            vec![QuestionAnswer::Option {
                question_index: 0,
                answer: "Foreign option".into(),
            }],
        ));
        assert!(s.pending_actions.is_empty());
        for display in [
            QuestionDisplayState::Loading,
            QuestionDisplayState::Disabled,
            QuestionDisplayState::Expired,
            QuestionDisplayState::Unknown,
        ] {
            s.pending_question.as_mut().unwrap().display = display;
            s.dispatch(intent(&prompt().binding, original.clone()));
            s.dispatch(UiAction::SubmitQuestion {
                binding: prompt().binding,
                prompt_id: prompt().prompt_id,
                cancelled: true,
                answers: vec![],
            });
        }
        assert!(s.pending_actions.is_empty());
        s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Ready;
        s.dispatch(intent(&prompt().binding, original.clone()));
        s.dispatch(intent(&prompt().binding, original));
        assert_eq!(s.pending_actions.len(), 1);
    }
    #[test]
    fn malformed_question_counts_and_duplicate_raw_labels_fail_closed() {
        let mut p = prompt();
        p.questions.clear();
        assert!(p.validate().is_err());
        p.questions = vec![prompt().questions[0].clone(); 5];
        assert!(p.validate().is_err());
        p = prompt();
        p.questions[0].options[1].label = p.questions[0].options[0].label.clone();
        assert!(p.validate().is_err());
        p = prompt();
        p.questions[0].options.truncate(1);
        assert!(p.validate().is_err());
    }
    #[test]
    fn real_keyboard_selects_then_commits_and_cmd_enter_submits_only_last_question() {
        let mut rt = runtime((1200.0, 800.0));
        click(&mut rt, "question-option-1");
        // The other row is unselected: Enter selects it first, without advancing.
        click(&mut rt, "question-option-0");
        key(&mut rt, Key::Text("2".into()), Mods::default());
        assert_eq!(question(&rt).active, 0);
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 1);
        assert!(rt.state.pending_actions.is_empty());
        key(
            &mut rt,
            Key::Enter,
            Mods {
                cmd: true,
                ..Mods::default()
            },
        );
        assert!(
            matches!(&rt.state.pending_actions[..], [UiAction::SubmitQuestion { cancelled: false, answers, .. }] if matches!(&answers[0], QuestionAnswer::Option { answer, .. } if answer == "Explore first"))
        );
    }
    #[test]
    fn tabs_and_escape_navigate_and_skip_without_dismissing_everything() {
        let mut rt = runtime((1200.0, 800.0));
        click(&mut rt, "question-tab-0");
        key(&mut rt, Key::End, Mods::default());
        assert_eq!(question(&rt).active, 1);
        key(&mut rt, Key::Home, Mods::default());
        assert_eq!(question(&rt).active, 0);
        key(&mut rt, Key::Right, Mods::default());
        assert_eq!(question(&rt).active, 1);
        key(&mut rt, Key::Left, Mods::default());
        assert_eq!(question(&rt).active, 0);
        key(&mut rt, Key::Escape, Mods::default());
        assert_eq!(question(&rt).active, 1);
        assert!(question(&rt).answers[0].is_none());
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "question-close");
        assert!(
            matches!(&rt.state.pending_actions[..], [UiAction::SubmitQuestion { cancelled: true, answers, .. }] if answers.is_empty())
        );
    }
    #[test]
    fn custom_editor_owns_digits_shift_enter_escape_and_ime_confirmation() {
        let mut rt = runtime((1200.0, 800.0));
        click(&mut rt, "question-custom");
        key(&mut rt, Key::Text("draft 2".into()), Mods::default());
        key(
            &mut rt,
            Key::Enter,
            Mods {
                shift: true,
                ..Mods::default()
            },
        );
        rt.ime(Ime::Preedit("日".into(), None));
        rt.frame(0.0);
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 0);
        assert!(rt.state.pending_actions.is_empty());
        assert_eq!(
            question(&rt).answers[0],
            Some(QuestionAnswer::Custom {
                question_index: 0,
                answer: "draft 2".into()
            }),
            "preedit text is not a committed answer"
        );
        rt.ime(Ime::Commit("日本".into()));
        rt.frame(0.0);
        key(&mut rt, Key::Escape, Mods::default());
        assert!(!question(&rt).custom_open[0]);
        assert_eq!(question(&rt).custom[0].text, "draft 2\n日本");
        click(&mut rt, "question-custom");
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 1);
        assert!(
            matches!(&question(&rt).answers[0], Some(QuestionAnswer::Custom { answer, .. }) if answer == "draft 2\n日本")
        );
    }
    #[test]
    fn minimum_window_keeps_actions_reachable_and_blocked_states_have_no_live_response() {
        for size in [(1200.0, 800.0), (680.0, 560.0)] {
            let mut rt = runtime(size);
            for key in ["question-close", "question-next", "question-skip"] {
                let [x, y, w, h] = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap()
                    .rect;
                assert!(
                    x >= 0.0 && y >= 0.0 && x + w <= size.0 && y + h <= size.1,
                    "{key}: {x},{y},{w},{h}"
                );
            }
            click(&mut rt, "question-custom");
            rt.settle_all();
            rt.frame(0.0);
            let editor = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("question-custom-input"))
                .unwrap();
            assert!(
                editor.visible[2] >= editor.rect[2] && editor.visible[3] >= 64.0,
                "focused custom editor must be fully visible: {:?} clipped to {:?}",
                editor.rect,
                editor.visible
            );
            for display in [
                QuestionDisplayState::Loading,
                QuestionDisplayState::Disabled,
                QuestionDisplayState::Expired,
                QuestionDisplayState::Unknown,
            ] {
                rt.state.pending_question.as_mut().unwrap().display = display;
                rt.invalidate();
                rt.frame(0.0);
                click(&mut rt, "question-close");
                click(&mut rt, "question-next");
                click(&mut rt, "question-skip");
                assert!(rt.state.pending_actions.is_empty());
            }
        }
    }
    #[test]
    fn unselected_row_enter_selects_first_and_multi_space_toggles_without_advancing() {
        let mut rt = runtime((1200.0, 800.0));
        click(&mut rt, "question-option-0");
        key(&mut rt, Key::Tab, Mods::default());
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 0);
        assert!(
            matches!(&question(&rt).answers[0], Some(QuestionAnswer::Option { answer, .. }) if answer == "Explore first")
        );
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 1);
        key(&mut rt, Key::Text(" ".into()), Mods::default());
        assert!(
            matches!(&question(&rt).answers[1], Some(QuestionAnswer::Multi { selected, .. }) if selected == &["Layout (Recommended)".to_string()])
        );
        assert!(rt.state.pending_actions.is_empty());
    }
    #[test]
    fn accessibility_exposes_tabs_choices_selection_status_and_disabled_actions() {
        fn find<'a>(node: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
            if node["name"] == name {
                return Some(node);
            }
            node["children"]
                .as_array()?
                .iter()
                .find_map(|child| find(child, name))
        }
        let mut rt = runtime((680.0, 560.0));
        let tree = rt.accessibility_json();
        let option = find(&tree, "Small change").expect("named raw-label display choice");
        assert!(
            option["states"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s == "checked")
        );
        assert_eq!(find(&tree, "Approach").unwrap()["role"], "tab");
        click(&mut rt, "question-tab-1");
        let tree = rt.accessibility_json();
        assert_eq!(find(&tree, "Keyboard").unwrap()["role"], "check-box");
        rt.state.pending_question.as_mut().unwrap().display = QuestionDisplayState::Unknown;
        rt.invalidate();
        rt.frame(0.0);
        let tree = rt.accessibility_json();
        let close = find(&tree, "Close").unwrap();
        assert!(
            close["states"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s == "disabled")
        );
        assert!(
            !close["actions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|s| s == "click"))
        );
    }
    #[test]
    fn long_four_question_content_stays_scrollable_with_actions_on_screen() {
        for size in [(680.0, 560.0), (1200.0, 800.0)] {
            let mut rt = runtime(size);
            let mut p = prompt();
            let mut q = p.questions[0].clone();
            q.header = "Long header text".into();
            q.question = "A long question with wrapping text. ".repeat(25);
            q.options = (0..5)
                .map(|i| QuestionOption {
                    label: format!("Choice {i}"),
                    description: "Long option details. ".repeat(90),
                })
                .collect();
            p.questions = vec![q; 4];
            rt.state
                .set_pending_question(Some(p), QuestionDisplayState::Ready)
                .unwrap();
            rt.invalidate();
            rt.frame(0.0);
            for key in ["question-close", "question-next", "question-skip"] {
                let item = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap();
                let [x, y, w, h] = item.visible;
                assert!(
                    w > 0.0
                        && h > 0.0
                        && x >= 0.0
                        && y >= 0.0
                        && x + w <= size.0
                        && y + h <= size.1,
                    "{key}: {:?}",
                    item.rect
                );
            }
            assert!(
                rt.elements()
                    .into_iter()
                    .any(|e| e.key.as_deref() == Some("question-scroll"))
            );
        }
    }
    #[test]
    fn native_owner_replacement_retires_custom_focus_and_rejects_old_intent() {
        let mut rt = runtime((680.0, 560.0));
        click(&mut rt, "question-custom");
        key(
            &mut rt,
            Key::Text("Old private draft".into()),
            Mods::default(),
        );
        let mut next = prompt();
        next.binding = "new-host".into();
        rt.state
            .set_pending_question(Some(next), QuestionDisplayState::Ready)
            .unwrap();
        rt.invalidate();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .into_iter()
                .all(|e| !e.focused || e.key.as_deref() != Some("question-custom-input"))
        );
        assert!(question(&rt).custom[0].text.is_empty());
        rt.state.dispatch(UiAction::SubmitQuestion {
            binding: prompt().binding,
            prompt_id: prompt().prompt_id,
            cancelled: true,
            answers: vec![],
        });
        assert!(rt.state.pending_actions.is_empty());
    }
    #[test]
    fn custom_edits_replace_recommendation_after_escape_and_blank_clears_it() {
        for value in ["  Exact custom answer  ", "   "] {
            let mut rt = runtime((1200.0, 800.0));
            click(&mut rt, "question-custom");
            key(&mut rt, Key::Text(value.into()), Mods::default());
            key(&mut rt, Key::Escape, Mods::default());
            click(&mut rt, "question-tab-1");
            click(&mut rt, "question-next");
            let [UiAction::SubmitQuestion { answers, .. }] = &rt.state.pending_actions[..] else {
                panic!("one response intent expected")
            };
            if value.trim().is_empty() {
                assert!(answers.iter().all(|a| !matches!(
                    a,
                    QuestionAnswer::Option {
                        question_index: 0,
                        ..
                    } | QuestionAnswer::Custom {
                        question_index: 0,
                        ..
                    }
                )));
            } else {
                assert_eq!(
                    answers[0],
                    QuestionAnswer::Custom {
                        question_index: 0,
                        answer: "Exact custom answer".into()
                    }
                );
            }
        }
    }
    #[test]
    fn tab_navigation_keeps_focus_when_a_custom_draft_editor_remounts() {
        let mut rt = runtime((1200.0, 800.0));
        click(&mut rt, "question-custom");
        key(
            &mut rt,
            Key::Text("Keep this custom draft".into()),
            Mods::default(),
        );
        click(&mut rt, "question-tab-1");
        key(&mut rt, Key::Home, Mods::default());
        assert_eq!(question(&rt).active, 0);
        assert!(question(&rt).custom_open[0]);
        assert!(!question(&rt).custom[0].focused);
        key(&mut rt, Key::Right, Mods::default());
        assert_eq!(question(&rt).active, 1);
        assert_eq!(question(&rt).custom[0].text, "Keep this custom draft");
    }
    #[test]
    fn composer_transition_focuses_question_without_stealing_other_control_focus() {
        let mut s = state();
        s.pending_question = None;
        s.selected_workspace = Some("fixture-workspace".into());
        let mut rt = Runtime::new(s, super::super::view, (1200.0, 800.0), Env::new(false, 1.0));
        rt.on_key = Some(unfocused_key);
        rt.frame(0.0);
        let editor = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("input") && e.path.contains("/composer-input/"))
            .expect("chat composer editor");
        click(&mut rt, &editor.path);
        assert!(rt.state.draft.focused);
        rt.state
            .set_pending_question(Some(prompt()), QuestionDisplayState::Ready)
            .unwrap();
        rt.invalidate();
        rt.frame(0.0);
        assert_eq!(
            rt.elements()
                .into_iter()
                .filter(|e| e.focused)
                .map(|e| e.key.unwrap())
                .collect::<Vec<_>>(),
            vec!["question-option-0"],
            "the actual composer transfers focus to the selected option"
        );
        assert!(
            rt.state.pending_actions.is_empty(),
            "mount/preselection never submits"
        );
        key(&mut rt, Key::Text("2".into()), Mods::default());
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 1);
        key(
            &mut rt,
            Key::Enter,
            Mods {
                cmd: true,
                ..Mods::default()
            },
        );
        assert!(
            matches!(&rt.state.pending_actions[..],[UiAction::SubmitQuestion{answers,..}] if matches!(&answers[0],QuestionAnswer::Option{answer,..} if answer=="Explore first"))
        );
        // Cold mount still has no prior control from which to return focus.
        let mut cold = runtime((1200.0, 800.0));
        assert!(!cold.elements().into_iter().any(|e| e.focused));
        assert!(cold.state.pending_actions.is_empty());
        key(
            &mut cold,
            Key::Enter,
            Mods {
                cmd: true,
                ..Mods::default()
            },
        );
        assert_eq!(
            question(&cold).active,
            1,
            "explicit fixture fallback remains available at cold mount"
        );

        let mut s = state();
        s.pending_question = None;
        let mut sidebar =
            Runtime::new(s, super::super::view, (1200.0, 800.0), Env::new(false, 1.0));
        sidebar.on_key = Some(unfocused_key);
        sidebar.frame(0.0);
        let search = sidebar
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("input") && e.path.contains("chat-search"))
            .expect("sidebar search editor");
        click(&mut sidebar, &search.path);
        assert!(sidebar.state.search.focused);
        sidebar
            .state
            .set_pending_question(Some(prompt()), QuestionDisplayState::Ready)
            .unwrap();
        sidebar.invalidate();
        sidebar.frame(0.0);
        assert!(
            sidebar.state.search.focused,
            "presenting a question must not steal sidebar focus"
        );
        key(&mut sidebar, Key::Text("2".into()), Mods::default());
        assert_eq!(sidebar.state.search.text, "2");
        assert!(
            matches!(&question(&sidebar).answers[0],Some(QuestionAnswer::Option{answer,..}) if answer=="Small change (Recommended)")
        );
        // No-focus fallback cannot steal a live control's key.
        let mut rt = runtime((1200.0, 800.0));
        click(&mut rt, "question-tab-0");
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(question(&rt).active, 0);
        assert!(rt.state.pending_actions.is_empty());
    }
}
