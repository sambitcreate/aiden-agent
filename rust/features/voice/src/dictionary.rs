//! Dictation custom dictionary settings (`renderer/components/settings/dictation-dictionary-settings.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::info_hint;
use aiden_ui::components::settings::{Chrome, FieldLayout, field_with};
use aiden_ui::info_hint::OpenHint;
use aiden_ui::{Motion, Pal, Type};
use aiden_voice::dictionary::{DictationDictionaryEdit, DictationDictionaryEntry, add_dictation_dictionary_entry};
use rune::{El, TextEdit, col, el, icon, row, text, text_input};

/// The failed save (its save banner).
pub const DICTIONARY_SAVE_FAILED: &str = "Aiden couldn’t save the custom dictionary.";

/// State for the Replacements row.
#[derive(Clone, Debug, Default)]
pub struct DictationDictionaryState {
    /// Saved dictionary replacement entries.
    pub entries: Vec<DictationDictionaryEntry>,
    /// "Heard as" input state.
    pub heard: TextEdit,
    /// "Replace with" input state.
    pub replacement: TextEdit,
    /// Validation error.
    pub error: Option<String>,
    /// Whether a save is in progress.
    pub saving: bool,
    /// Whether the save in flight came from Add (a landed add clears both inputs).
    pub pending_add: bool,
    /// NOTE S-final2: whether "Heard as" holds focus (`Input`: focus deepens the fill to `control`).
    pub heard_focused: bool,
    /// Whether "Replace with" holds focus.
    pub replacement_focused: bool,
    /// The open "About …" hint.
    pub open_hint: OpenHint,
}

impl DictationDictionaryState {
    /// `entry.from.toLowerCase()`: locale-independent, so `"I"` (`"i"`) and `"ı"` never collide.
    #[must_use]
    pub fn row_key(from: &str) -> String {
        from.to_lowercase()
    }

    /// `add`: validate the rule; `Some(next)` is the list to save.
    pub fn add_draft(&mut self) -> Option<Vec<DictationDictionaryEntry>> {
        if self.saving || self.heard.text.trim().is_empty() {
            return None;
        }
        match add_dictation_dictionary_entry(&self.entries, &self.heard.text, &self.replacement.text) {
            DictationDictionaryEdit::Ok(next) => {
                self.error = None;
                self.saving = true;
                self.pending_add = true;
                Some(next)
            }
            DictationDictionaryEdit::Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }

    /// `onRemove`: the list without `index`, to save.
    pub fn remove_at(&mut self, index: usize) -> Option<Vec<DictationDictionaryEntry>> {
        if self.saving || index >= self.entries.len() {
            return None;
        }
        self.saving = true;
        self.pending_add = false;
        Some(self.entries.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, e)| e.clone()).collect())
    }

    /// `save` settled: a landed save shows `next` and an added rule clears the inputs.
    pub fn finish_save(&mut self, next: Vec<DictationDictionaryEntry>, saved: bool) {
        self.saving = false;
        if saved {
            self.entries = next;
            if self.pending_add {
                self.heard.clear();
                self.replacement.clear();
            }
        }
        self.pending_add = false;
    }
}

/// `Input`'s shell (aiden-ui `field::input`): 1 px `border-field` with the hover border, fill
/// `input` (invalid → red surface), focus → `control` fill, never a ring or border change.
fn input_shell(key: &str, input: El, invalid: bool, focused: bool, p: &Pal) -> El {
    let fill = if focused {
        p.control
    } else if invalid {
        p.status(aiden_ui::pal::Tone::Red).surface
    } else {
        p.input
    };
    row()
        .key(format!("{key}-shell"))
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(aiden_theme::generated::RADII.control)
        .border(1.0, p.border_field)
        .hover_border(aiden_ui::components::field::hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(input)
}

/// `DictationDictionaryView`: the Replacements row; `on_save` persists the next list and calls
/// [`DictationDictionaryState::finish_save`].
pub fn dictation_dictionary_view<S: 'static>(
    state: &DictationDictionaryState,
    access: impl Fn(&mut S) -> &mut DictationDictionaryState + Copy + 'static,
    on_save: impl Fn(&mut S, Vec<DictationDictionaryEntry>) + Clone + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let can_add = !state.saving && !state.heard.text.trim().is_empty();
    let submit = {
        let on_save = on_save.clone();
        move |s: &mut S| {
            if let Some(next) = access(s).add_draft() {
                on_save(s, next);
            }
        }
    };
    let (submit_btn, submit_heard, submit_repl) = (submit.clone(), submit.clone(), submit);
    let add_btn = Button::new("dict-add", "Add")
        .icon(&lucide::PLUS)
        .variant(Variant::Filled)
        .disabled(!can_add)
        .on_press(move |s: &mut S, _tx| submit_btn(s))
        .build(p, t);

    let invalid = state.error.is_some();
    let mut heard = text_input(&state.heard, t.regular)
        .key("dict-heard")
        .label("Heard as")
        .single_line()
        .placeholder("Heard as, e.g. aiden", p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .invalid(invalid)
        .disabled(state.saving)
        .no_focus_ring()
        .on_focus_change(move |s: &mut S, on: bool, _tx: &mut rune::Tx| access(s).heard_focused = on)
        .on_submit(move |s: &mut S, _tx| submit_heard(s))
        .on_edit(move |s: &mut S| {
            let st = access(s);
            st.error = None;
            &mut st.heard
        });
    if invalid {
        heard = heard.described_by("dict-error");
    }
    let replacement = text_input(&state.replacement, t.regular)
        .key("dict-replacement")
        .label("Replace with")
        .single_line()
        .placeholder("Replace with, e.g. Aiden", p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .disabled(state.saving)
        .no_focus_ring()
        .on_focus_change(move |s: &mut S, on: bool, _tx: &mut rune::Tx| access(s).replacement_focused = on)
        .on_submit(move |s: &mut S, _tx| submit_repl(s))
        .on_edit(move |s: &mut S| &mut access(s).replacement);

    let mut body = col().gap(8.0).child(
        row()
            .items_center()
            .gap(8.0)
            .child(input_shell("dict-heard", heard, invalid, state.heard_focused, p).grow(1.0))
            .child(input_shell("dict-replacement", replacement, false, state.replacement_focused, p).grow(1.0))
            .child(add_btn),
    );

    if let Some(err) = &state.error {
        body = body.child(
            text(err.clone())
                .key("dict-error")
                .role("alert")
                .font(t.small)
                .color(p.status(aiden_ui::pal::Tone::Red).ink)
                .wrap(),
        );
    }

    if state.entries.is_empty() {
        body = body.child(text("No replacements yet.").key("dict-empty").font(t.small).color(p.text2).mt(4.0));
    } else {
        let mut list = col().key("dict-list").role("list").label("Custom dictionary").gap(4.0).mt(4.0);
        for (idx, entry) in state.entries.iter().enumerate() {
            let on_rem = on_save.clone();
            let rem_btn = Button::new(format!("dict-remove-{idx}"), format!("Remove {}", entry.from))
                .icon(&lucide::TRASH_2)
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
            let mut item = row()
                .key(format!("dict-item-{}", DictationDictionaryState::row_key(&entry.from)))
                .role("listitem")
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(4.0)
                .radius(aiden_theme::generated::RADII.control)
                .child(text(entry.from.clone()).font(t.small).color(p.text).truncate());
            item = if entry.to.is_empty() {
                item.child(text("exact spelling").font(t.small).color(p.text3))
            } else {
                item.child(icon(&lucide::ARROW_RIGHT, 14.0).color(p.text3).a11y_hidden())
                    .child(text(entry.to.clone()).font(t.small_strong).color(p.text).truncate())
            };
            list = list.child(item.child(el().grow(1.0)).child(rem_btn));
        }
        body = body.child(list);
    }

    let hint = info_hint(
        "dictation-dictionary-hint",
        (
            "replacements",
            "Matches whole words and ignores case. Leave “Replace with” empty to keep the spelling you type.",
        ),
        &state.open_hint,
        move |s: &mut S| &mut access(s).open_hint,
        m,
        p,
        t,
    );
    field_with(
        "dictation-dictionary",
        "Replacements",
        Some(hint),
        Some("Rewrites words dictation gets wrong in every transcript."),
        body,
        FieldLayout::Vertical,
        Chrome::Settings,
        p,
        t,
    )
}
