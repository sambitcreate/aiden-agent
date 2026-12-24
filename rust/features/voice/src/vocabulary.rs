//! Dictation custom vocabulary settings (`renderer/components/settings/dictation-vocabulary-settings.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::info_hint;
use aiden_ui::components::settings::{Chrome, FieldLayout, field_with};
use aiden_ui::{Motion, Pal, Type};
use aiden_voice::vocabulary::{DictationVocabularyEdit, add_dictation_vocabulary_term};
use rune::{El, TextEdit, col, row, text, text_input};

/// The failed save (its save banner).
pub const VOCABULARY_SAVE_FAILED: &str = "Aiden couldn’t save the custom words.";

/// State for the Custom words row.
#[derive(Clone, Debug, Default)]
pub struct DictationVocabularyState {
    /// Saved vocabulary terms.
    pub terms: Vec<String>,
    /// Draft input edit state.
    pub draft: TextEdit,
    /// Whether the draft input is focused.
    pub draft_focused: bool,
    /// Validation error message.
    pub error: Option<String>,
    /// Whether a save is in progress.
    pub saving: bool,
    /// Whether the save in flight came from Add (a landed add clears the draft).
    pub pending_add: bool,
    /// The key of the open `InfoHint`.
    pub open_hint: aiden_ui::info_hint::OpenHint,
}

impl DictationVocabularyState {
    /// `add`: validate the draft; `Some(next)` is the list to save.
    pub fn add_draft(&mut self) -> Option<Vec<String>> {
        if self.saving || self.draft.text.trim().is_empty() {
            return None;
        }
        match add_dictation_vocabulary_term(&self.terms, &self.draft.text) {
            DictationVocabularyEdit::Ok(next) => {
                self.error = None;
                self.saving = true;
                self.pending_add = true;
                Some(next)
            }
            DictationVocabularyEdit::Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }

    /// `onRemove`: the list without `index`, to save.
    pub fn remove_at(&mut self, index: usize) -> Option<Vec<String>> {
        if self.saving || index >= self.terms.len() {
            return None;
        }
        self.saving = true;
        self.pending_add = false;
        Some(self.terms.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, t)| t.clone()).collect())
    }

    /// `save` settled: a landed save shows `next` and an added word leaves the input.
    pub fn finish_save(&mut self, next: Vec<String>, saved: bool) {
        self.saving = false;
        if saved {
            self.terms = next;
            if self.pending_add {
                self.draft.clear();
            }
        }
        self.pending_add = false;
    }
}

/// `DictationVocabularyView`: the Custom words row; `on_save` persists the next list and calls
/// [`DictationVocabularyState::finish_save`].
pub fn dictation_vocabulary_view<S: 'static>(
    state: &DictationVocabularyState,
    access: impl Fn(&mut S) -> &mut DictationVocabularyState + Copy + 'static,
    on_save: impl Fn(&mut S, Vec<String>) + Clone + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let can_add = !state.saving && !state.draft.text.trim().is_empty();
    let submit = {
        let on_save = on_save.clone();
        move |s: &mut S| {
            if let Some(next) = access(s).add_draft() {
                on_save(s, next);
            }
        }
    };
    let submit_btn = submit.clone();
    let add_btn = Button::new("vocab-add", "Add")
        .icon(&lucide::PLUS)
        .variant(Variant::Filled)
        .disabled(!can_add)
        .on_press(move |s: &mut S, _tx| submit_btn(s))
        .build(p, t);

    let fill = if state.draft_focused {
        p.control
    } else if state.error.is_some() {
        p.status(aiden_ui::pal::Tone::Red).surface
    } else {
        p.input
    };
    let mut input = text_input(&state.draft, t.regular)
        .key("vocab-draft")
        .label("Custom word")
        .single_line()
        .placeholder("e.g. Kubernetes", p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .no_focus_ring()
        .grow(1.0)
        .invalid(state.error.is_some())
        .disabled(state.saving)
        .on_focus_change(move |s: &mut S, on, _tx| access(s).draft_focused = on)
        .on_submit(move |s: &mut S, _tx| submit(s))
        .on_edit(move |s: &mut S| {
            let st = access(s);
            st.error = None;
            &mut st.draft
        });
    if state.error.is_some() {
        input = input.described_by("vocab-error");
    }
    let draft_input = row()
        .key("vocab-draft-shell")
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(aiden_theme::generated::RADII.control)
        .border(1.0, p.border_field)
        .hover_border(aiden_ui::components::field::hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(input);

    let mut body = col().gap(8.0).child(row().items_center().gap(8.0).child(draft_input.grow(1.0)).child(add_btn));

    if let Some(err) = &state.error {
        body = body.child(
            text(err.clone())
                .key("vocab-error")
                .role("alert")
                .font(t.small)
                .color(p.status(aiden_ui::pal::Tone::Red).ink)
                .wrap(),
        );
    }

    if state.terms.is_empty() {
        body = body.child(text("No custom words yet.").key("vocab-empty").font(t.small).color(p.text2).mt(4.0));
    } else {
        let mut list = row().key("vocab-list").role("list").label("Custom words").gap(6.0).flex_wrap().mt(4.0);
        for (idx, term) in state.terms.iter().enumerate() {
            let on_rem = on_save.clone();
            let rem_btn = Button::new(format!("vocab-remove-{idx}"), format!("Remove {term}"))
                .icon(&lucide::X)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(state.saving)
                .on_press(move |s: &mut S, _tx| {
                    if let Some(next) = access(s).remove_at(idx) {
                        on_rem(s, next);
                    }
                })
                .build(p, t);
            list = list.child(
                row()
                    .key(format!("vocab-item-{}", term.to_lowercase()))
                    .role("listitem")
                    .items_center()
                    .gap(4.0)
                    .pl(10.0)
                    .pr(2.0)
                    .py(2.0)
                    .radius(aiden_theme::generated::RADII.control)
                    .fill(p.list_hover)
                    .child(text(term.clone()).font(t.small).color(p.text).truncate())
                    .child(rem_btn),
            );
        }
        body = body.child(list);
    }

    let hint = info_hint(
        "dictation-vocabulary-hint",
        (
            "custom words",
            "OpenAI, Gemini and the Parakeet v3 Metal, Parakeet Unified and Nemotron on-device models listen for these words. Other on-device models ignore them, but replacements still apply.",
        ),
        &state.open_hint,
        move |s: &mut S| &mut access(s).open_hint,
        m,
        p,
        t,
    );
    field_with(
        "dictation-vocabulary",
        "Custom words",
        Some(hint),
        Some("Names and terms dictation should listen for. Replacement spellings are added automatically."),
        body,
        FieldLayout::Vertical,
        Chrome::Settings,
        p,
        t,
    )
}
