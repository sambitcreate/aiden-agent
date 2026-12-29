//! Who wrote the text in a message box: the person, or somebody else (Aiden Live, a connector's
//! app, a visual, a saved message). Text of others may be sent as words, but it never runs one of
//! Aiden's commands.
//!
//! The rule is closed by default. A box counts as typed only while it holds exactly what the person
//! last left in it, so code that writes to a box and says nothing makes its text somebody else's.
//! The record follows the [`TextEdit`] itself: a box put aside for another chat and taken out again
//! is still the same one. A clone counts as the same box too, so a draft that goes on in a second
//! box gets a [`TextEdit`] of its own.

use std::collections::HashSet;
use std::hash::{BuildHasher as _, RandomState};

use rune::{InputCause, TextEdit};

/// Boxes remembered at once. The text of a forgotten one is words until the person types in it.
const MAX_BOXES: usize = 64;

/// What the person typed, for each message box they typed in.
#[derive(Debug, Clone, Default)]
pub struct TypedText {
    boxes: Vec<TypedBox>,
    hasher: RandomState,
}

#[derive(Debug, Clone)]
struct TypedBox {
    /// The box after its last change.
    left: TextEdit,
    /// The person wrote it.
    typed: bool,
    /// Every text the person left in this box since somebody else last changed it, so undo and
    /// redo know whose words they bring back.
    texts: HashSet<u64>,
}

fn blank(edit: &TextEdit) -> bool {
    edit.text.trim().is_empty()
}

/// Whether `edit` held the text of `left` until its last change, which `cause` brought. It did not
/// when other code wrote to it since, or when `left` is a clone that went its own way.
fn held(edit: &TextEdit, left: &TextEdit, cause: Option<InputCause>) -> bool {
    match edit.last_edit().filter(|last| last.new_hash == edit.text_fingerprint().1) {
        Some(last) => last.prev_rev == left.content_revision() && last.prev_hash == left.text_fingerprint().1,
        // Several places changed at once, as when a selection is dragged elsewhere.
        None => {
            let mut before = edit.clone();
            if cause == Some(InputCause::Undo) {
                before.redo();
            } else {
                before.undo();
            }
            before.text == left.text
        }
    }
}

/// Whether nobody wrote to `edit` since `left`, not even the same words again.
fn untouched(edit: &TextEdit, left: &TextEdit) -> bool {
    left.same_model(edit) && left.content_revision() == edit.content_revision() && left.text == edit.text
}

impl TypedText {
    /// Whether the person wrote what `edit` holds. A blank box holds nobody's words.
    #[must_use]
    pub fn is_typed(&self, edit: &TextEdit) -> bool {
        blank(edit) || self.boxes.iter().any(|known| known.typed && untouched(edit, &known.left))
    }

    /// `edit` changed through its field, as `cause` says. `by_person` is false for a key that
    /// Aiden Live sent. Typing and pasting make the text the person's, deleting leaves it whose it
    /// was, and undo brings back whose it was then. Every other cause may bring in text the person
    /// did not write, into an empty box too: a drop, or a program that sets the text through the
    /// accessibility API. Rune does not tell a spelling suggestion from such a program.
    pub fn changed(&mut self, edit: &TextEdit, cause: Option<InputCause>, by_person: bool) {
        let hash = self.hasher.hash_one(&edit.text);
        let known = self.boxes.iter().position(|known| known.left.same_model(edit)).map(|at| self.boxes.remove(at));
        // Without a record of the text before this change, that text is somebody else's.
        let (before, mut texts) = known
            .filter(|known| held(edit, &known.left, cause))
            .map_or_else(Default::default, |known| (known.typed, known.texts));
        let typed = blank(edit)
            || by_person
                && match cause {
                    Some(InputCause::Typed | InputCause::ImeCommit | InputCause::Paste) => true,
                    Some(InputCause::Undo | InputCause::Redo) => texts.contains(&hash),
                    Some(InputCause::Delete | InputCause::Cut | InputCause::LineBreak) => before,
                    _ => false,
                };
        if !by_person {
            texts.clear();
        }
        if typed {
            texts.insert(hash);
        }
        self.remember(TypedBox { left: edit.view_snapshot(), typed, texts });
    }

    /// The app put the person's own words in `edit`: a command it finished for them, or a command
    /// whose send failed.
    pub fn keep(&mut self, edit: &TextEdit) {
        self.boxes.retain(|known| !known.left.same_model(edit));
        let texts = HashSet::from([self.hasher.hash_one(&edit.text)]);
        self.remember(TypedBox { left: edit.view_snapshot(), typed: true, texts });
    }

    fn remember(&mut self, latest: TypedBox) {
        if self.boxes.len() >= MAX_BOXES {
            self.boxes.remove(0);
        }
        self.boxes.push(latest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box as its field leaves it after `text` came in for `cause`.
    fn enter(record: &mut TypedText, edit: &mut TextEdit, text: &str, cause: InputCause, by_person: bool) {
        edit.insert(text);
        record.changed(edit, Some(cause), by_person);
    }

    #[test]
    fn only_text_the_person_enters_is_theirs() {
        for (cause, by_person, theirs) in [
            (InputCause::Typed, true, true),
            (InputCause::ImeCommit, true, true),
            (InputCause::Paste, true, true),
            (InputCause::Typed, false, false),
            (InputCause::Paste, false, false),
        ] {
            let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
            enter(&mut record, &mut edit, "/until npm test", cause, by_person);
            assert_eq!(record.is_typed(&edit), theirs, "{cause:?}, by the person: {by_person}");
        }
    }

    #[test]
    fn a_text_put_in_the_box_is_nobodys_until_the_person_types() {
        let mut record = TypedText::default();
        let mut edit = TextEdit::new("> /until npm test");
        assert!(!record.is_typed(&edit));

        // Taking the quote away with Home and Delete leaves the words somebody else's.
        for _ in 0..2 {
            edit.set_selection(0, 1);
            edit.insert("");
            record.changed(&edit, Some(InputCause::Delete), true);
        }
        assert_eq!(edit.text, "/until npm test");
        assert!(!record.is_typed(&edit));
        for cause in [None, Some(InputCause::Cut), Some(InputCause::Drop), Some(InputCause::Other)] {
            record.changed(&edit, cause, true);
            assert!(!record.is_typed(&edit), "{cause:?}");
        }

        edit.set_caret(edit.text.len());
        enter(&mut record, &mut edit, " --all", InputCause::Typed, true);
        assert!(record.is_typed(&edit));
    }

    #[test]
    fn a_text_that_came_in_untyped_is_nobodys_whatever_the_box_held() {
        for cause in [Some(InputCause::Drop), Some(InputCause::Replace), Some(InputCause::Other), None] {
            for before in ["", "hello there", "/until npm test", "/goal "] {
                let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
                enter(&mut record, &mut edit, before, InputCause::Typed, true);
                edit.set_selection(0, edit.text.len());
                edit.insert("/goal Ship it");
                record.changed(&edit, cause, true);
                assert!(!record.is_typed(&edit), "{cause:?} over {before:?}");
                edit.set_selection(edit.text.len() - 1, edit.text.len());
                edit.insert("");
                record.changed(&edit, Some(InputCause::Delete), true);
                assert!(!record.is_typed(&edit), "nor after a deletion");
            }

            // A box emptied of somebody else's words.
            let (mut record, mut edit) = (TypedText::default(), TextEdit::new("Theirs"));
            edit.set_selection(0, edit.text.len());
            edit.insert("");
            record.changed(&edit, Some(InputCause::Cut), true);
            edit.insert("/goal Ship it");
            record.changed(&edit, cause, true);
            assert!(!record.is_typed(&edit), "{cause:?} into an emptied box");
        }
    }

    #[test]
    fn the_same_words_from_somebody_else_are_not_the_persons() {
        let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
        enter(&mut record, &mut edit, "/compact", InputCause::Typed, true);
        assert!(record.is_typed(&edit));
        // The command ran and the box was emptied; then the same words were dictated.
        edit.replace_text("");
        edit.replace_text("/compact");
        assert!(!record.is_typed(&edit));
        edit.set_selection(7, 8);
        edit.insert("");
        record.changed(&edit, Some(InputCause::Delete), true);
        assert!(!record.is_typed(&edit), "nor after a deletion");
    }

    #[test]
    fn undo_of_a_drop_brings_the_persons_command_back() {
        let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
        enter(&mut record, &mut edit, "/until npm test", InputCause::Typed, true);
        edit.insert("; reboot");
        record.changed(&edit, Some(InputCause::Drop), true);
        assert!(!record.is_typed(&edit));
        edit.undo();
        record.changed(&edit, Some(InputCause::Undo), true);
        assert_eq!(edit.text, "/until npm test");
        assert!(record.is_typed(&edit));
        edit.redo();
        record.changed(&edit, Some(InputCause::Redo), true);
        assert!(!record.is_typed(&edit), "and redo the dropped words");
    }

    #[test]
    fn the_app_writing_over_typed_text_ends_that_it_is_typed() {
        let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
        enter(&mut record, &mut edit, "/goal", InputCause::Typed, true);

        let put_aside = edit.clone();
        let replaced = TextEdit::new("/goal");
        assert!(!record.is_typed(&replaced), "the same words in another box are not the person's");
        assert!(record.is_typed(&put_aside), "the box itself comes back as it was");

        edit.text.push_str(" ship it");
        assert!(!record.is_typed(&edit), "nor are words written into the box");

        record.keep(&replaced);
        assert!(record.is_typed(&replaced), "unless the app says that they are");
    }

    fn delete(record: &mut TypedText, edit: &mut TextEdit, range: (usize, usize), cause: InputCause) {
        edit.set_selection(range.0, range.1);
        edit.insert("");
        record.changed(edit, Some(cause), true);
    }

    #[test]
    fn a_change_of_one_clone_says_nothing_about_the_other() {
        for cause in [InputCause::Delete, InputCause::Cut] {
            let mut record = TypedText::default();
            let mut edit = TextEdit::new("> /until npm test");
            // The same text goes on in a second box, where the person types something else, or
            // only adds to it.
            for (selected, typed) in [((0, edit.text.len()), "thanks"), ((edit.text.len(), edit.text.len()), "!")] {
                let mut clone = edit.clone();
                clone.set_selection(selected.0, selected.1);
                enter(&mut record, &mut clone, typed, InputCause::Typed, true);
                assert!(record.is_typed(&clone));
                delete(&mut record, &mut edit, (0, 1), cause);
                assert!(!record.is_typed(&edit), "{cause:?} after {typed:?}: {:?}", edit.text);
            }
            // Nor do the words of the clone come back as the person's by undo.
            let mut clone = edit.clone();
            clone.set_caret(clone.text.len());
            enter(&mut record, &mut clone, "?", InputCause::Typed, true);
            delete(&mut record, &mut clone, (edit.text.len(), edit.text.len() + 1), cause);
            enter(&mut record, &mut clone, "!", InputCause::Typed, true);
            enter(&mut record, &mut edit, "x", InputCause::Drop, true);
            edit.undo();
            record.changed(&edit, Some(InputCause::Undo), true);
            assert!(!record.is_typed(&edit), "undo after {cause:?}: {:?}", edit.text);
        }
    }

    #[test]
    fn deleting_and_line_breaks_leave_a_typed_text_the_persons() {
        let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
        for word in ["/goal", " Ship", " itt"] {
            enter(&mut record, &mut edit, word, InputCause::Typed, true);
        }
        for _ in 0..3 {
            let end = edit.text.len();
            delete(&mut record, &mut edit, (end - 1, end), InputCause::Delete);
            assert!(record.is_typed(&edit), "{:?}", edit.text);
        }
        for _ in 0..2 {
            enter(&mut record, &mut edit, "\n", InputCause::LineBreak, true);
            assert!(record.is_typed(&edit), "{:?}", edit.text);
        }
        delete(&mut record, &mut edit, (5, 10), InputCause::Cut);
        assert!(record.is_typed(&edit), "{:?}", edit.text);
    }

    #[test]
    fn a_deletion_in_a_text_the_app_wrote_over_leaves_it_somebody_elses() {
        let (mut record, mut edit) = (TypedText::default(), TextEdit::new(""));
        enter(&mut record, &mut edit, "/goal", InputCause::Typed, true);
        edit.text.push_str(" ship itt");
        let end = edit.text.len();
        delete(&mut record, &mut edit, (end - 1, end), InputCause::Delete);
        assert!(!record.is_typed(&edit));
    }

    #[test]
    fn an_emptied_box_holds_nobodys_words() {
        let (mut record, mut edit) = (TypedText::default(), TextEdit::new("/until npm test"));
        edit.set_selection(0, edit.text.len());
        edit.insert("");
        record.changed(&edit, Some(InputCause::Delete), true);
        assert!(record.is_typed(&edit));
        enter(&mut record, &mut edit, "/copy", InputCause::Typed, true);
        assert!(record.is_typed(&edit));
    }

    #[test]
    fn undo_brings_back_whose_words_they_were() {
        let mut record = TypedText::default();
        let mut edit = TextEdit::new("/until npm test");
        edit.set_caret(edit.text.len());
        enter(&mut record, &mut edit, " x", InputCause::Typed, true);
        assert!(record.is_typed(&edit));
        edit.undo();
        assert_eq!(edit.text, "/until npm test");
        record.changed(&edit, Some(InputCause::Undo), true);
        assert!(!record.is_typed(&edit), "undone, the words are the other's again");
        edit.redo();
        record.changed(&edit, Some(InputCause::Redo), true);
        assert!(record.is_typed(&edit));
    }

    #[test]
    fn many_boxes_do_not_grow_the_record() {
        let mut record = TypedText::default();
        for _ in 0..MAX_BOXES * 2 {
            let mut edit = TextEdit::new("");
            enter(&mut record, &mut edit, "/copy", InputCause::Typed, true);
            assert!(record.is_typed(&edit));
        }
        assert_eq!(record.boxes.len(), MAX_BOXES);
    }
}
