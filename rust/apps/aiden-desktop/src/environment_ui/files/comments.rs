//! Comments on lines of the open file (`files-panel.tsx`): lines picked by their numbers or with
//! the editor's selection, the card under the text, and the tint of lines commented on.

use aiden_composer_core::review_comments::{ReviewComment, review_comment_range_label};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Align, El, GrowthSpec, TextEdit, TextStyle, Tx, col, row, text};

use super::session::count_text_lines;
use crate::app::App;
use crate::composer::chips::{Recipient, add_review_comment};
use crate::environment_ui::comment_card::{CardActions, CardKeys, Note, comment_card, commented_fill};
use crate::environment_ui::{EnvironmentUi, FILE_EDITOR_KEY};

pub const CARD: CardKeys = CardKeys {
    card: "environment-file-comment",
    note: "environment-file-comment-note",
    cancel: "environment-file-comment-cancel",
    add: "environment-file-comment-add",
};
/// The header's `Comment on selection`.
pub const FILE_COMMENT_KEY: &str = "environment-file-comment-on-selection";
/// Longer files show their numbers as one text, without a control for each line.
const MAX_LINE_CONTROLS: usize = 5_000;
const ACTIONS: CardActions =
    CardActions { note: |s: &mut App| &mut s.environment_ui.files.comments.note, add: submit, cancel };

/// The comment being written about a file, and the lines commented on (`commentDraft`,
/// `commentedRanges`). Both name their file, so another file on screen hides them only.
#[derive(Clone, Debug, Default)]
pub struct FileComments {
    draft: Option<Draft>,
    note: Note,
    commented: Vec<Lines>,
}

#[derive(Clone, Debug)]
struct Draft {
    lines: Lines,
    /// Shift extends from here.
    anchor: usize,
}

/// Lines of one file, by their numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lines {
    path: String,
    first: usize,
    last: usize,
}

impl Lines {
    fn has(&self, path: &str, line: usize) -> bool {
        self.path == path && (self.first..=self.last).contains(&line)
    }
}

impl EnvironmentUi {
    /// The lines the open card is for: those the file still has (`activeComment`).
    fn commented_lines(&self) -> Option<(usize, usize)> {
        let draft = self.files.comments.draft.as_ref()?;
        if self.open_file.as_deref() != Some(&draft.lines.path) || self.file_load_error.is_some() {
            return None;
        }
        let count = self.files.gutter.lines();
        Some((draft.lines.first.min(count), draft.lines.last.min(count)))
    }

    /// The open card's lines as it names them.
    pub fn file_comment_label(&self) -> Option<String> {
        self.commented_lines().map(|(first, last)| review_comment_range_label(first, last))
    }

    /// A document that can be commented on is open.
    fn comments_open(&self) -> bool {
        self.open_file.is_some() && self.file_load_error.is_none() && !self.git_busy
    }
}

/// `syncTextareaSelection`: the numbers of the lines selected in `edit`, or of the caret's line. A
/// line break at the end does not count the line after it.
fn selected_lines(edit: &TextEdit) -> (usize, usize) {
    let (start, end) = (edit.anchor.min(edit.focus), edit.anchor.max(edit.focus));
    let before = |at: usize| edit.text.get(..at).map_or(1, count_text_lines);
    let ends_with_break = end > start && edit.text.as_bytes().get(end - 1) == Some(&b'\n');
    (before(start), before(if ends_with_break { end - 1 } else { end }))
}

/// `handleGutterLineClick`.
fn pick_line(s: &mut App, line: usize, extend: bool, tx: &mut Tx) {
    let ui = &mut s.environment_ui;
    if !ui.comments_open() {
        return;
    }
    let Some(path) = ui.open_file.clone() else { return };
    let comments = &mut ui.files.comments;
    let anchor = comments.draft.as_ref().filter(|draft| draft.lines.path == path);
    let anchor = anchor.filter(|_| extend).map_or(line, |draft| draft.anchor);
    comments.open(Lines { path, first: anchor.min(line), last: anchor.max(line) }, anchor);
    tx.focus_when_shown(CARD.note, false);
}

/// `openCommentFromSelection`.
fn comment_on_selection(s: &mut App, tx: &mut Tx) {
    let ui = &mut s.environment_ui;
    if !ui.comments_open() {
        return;
    }
    let Some(path) = ui.open_file.clone() else { return };
    let (first, last) = selected_lines(&ui.file_editor);
    ui.files.comments.open(Lines { path, first, last }, first);
    tx.focus_when_shown(CARD.note, false);
}

impl FileComments {
    /// Opens the card for `lines`. What was typed stays with its file.
    fn open(&mut self, lines: Lines, anchor: usize) {
        if self.draft.as_ref().is_none_or(|draft| draft.lines.path != lines.path) {
            self.note = Note::default();
        }
        self.draft = Some(Draft { lines, anchor });
    }

    fn close(&mut self) {
        self.draft = None;
        self.note = Note::default();
    }
}

/// `handleCancelComment`. The keyboard goes back to the file.
fn cancel(s: &mut App, tx: &mut Tx) {
    s.environment_ui.files.comments.close();
    focus_file(s, tx);
}

fn focus_file(s: &App, tx: &mut Tx) {
    let preview = s.environment_ui.colour_preview_shown();
    tx.focus(if preview { super::editor::FILE_SCROLL_KEY } else { FILE_EDITOR_KEY }, false);
}

/// `handleSubmitComment`, about the text as it is now, saved or not. With no message box to take
/// it, the card and the note stay.
fn submit(s: &mut App, tx: &mut Tx) {
    let Some((workspace, _, _)) = crate::quick_view::active_workspace_info(s) else { return };
    let ui = &s.environment_ui;
    let (Some(path), Some((first, last))) = (ui.open_file.clone(), ui.commented_lines()) else { return };
    let note = &ui.files.comments.note.edit.text;
    let comment = ReviewComment::on_file(&s.env.ids.uuid(), &path, &ui.file_editor.text, first, last, note);
    if add_review_comment(s, Recipient::Workspace(&workspace), comment, tx) {
        let comments = &mut s.environment_ui.files.comments;
        comments.close();
        comments.commented.push(Lines { path, first, last });
        focus_file(s, tx);
    }
}

/// The card, under the text.
pub(super) fn card(ui: &EnvironmentUi, p: &Pal, t: &Type) -> Option<El> {
    let label = ui.file_comment_label()?;
    Some(comment_card(CARD, &label, &ui.files.comments.note, ACTIONS, p, t).shrink_by(0.0))
}

/// `Comment on selection`.
pub(super) fn header_button(s: &App, narrow: bool, reduced: bool, p: &Pal, t: &Type) -> El {
    let ui = &s.environment_ui;
    let edit = &ui.file_editor;
    let help = if edit.anchor == edit.focus {
        "Comment on selected lines".to_owned()
    } else {
        let (first, last) = selected_lines(edit);
        format!("Comment on {}", review_comment_range_label(first, last))
    };
    let button = Button::<App>::new(FILE_COMMENT_KEY, "Comment on selection")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::MESSAGE_SQUARE_PLUS)
        .reduced(reduced)
        .disabled(!ui.comments_open())
        .on_press(comment_on_selection);
    // A narrow pane keeps its room for the file's name.
    if narrow { button.icon_only() } else { button }.build(p, t).help(help)
}

/// The line numbers: a control for each line, or plain text beside a long file.
pub(super) fn gutter(ui: &EnvironmentUi, path: &str, p: &Pal, t: &Type) -> El {
    let count = ui.files.gutter.lines();
    let column =
        col().key("environment-file-gutter").min_w(40.0).shrink_by(0.0).py(super::editor::TEXT_PAD).fill(p.well);
    if count > MAX_LINE_CONTROLS {
        let numbers = text(ui.files.gutter.text())
            .by_line()
            .font(super::editor::code_font(t))
            .color(p.text3)
            .align(Align::End)
            .nowrap();
        return column.px(8.0).a11y_hidden().child(numbers.w_full());
    }
    let (font, p, path) = (super::editor::code_font(t), *p, path.to_owned());
    // Only the numbers on screen are built: the last one holds the column's width for all.
    let widest = text(count.to_string()).font(font).nowrap().px(8.0).h(0.0).opacity(0.0).a11y_hidden();
    let numbers = col().key("environment-file-lines").w_full().growth(GrowthSpec::default()).whole_rows().virtual_rows(
        count,
        font.line_height,
        |_: &App, index| format!("environment-file-line-{}", index + 1).into(),
        move |s: &App, index| line_number(&s.environment_ui, &path, index + 1, font, &p),
    );
    column.child(widest).child(numbers)
}

/// `Select line {n}`. The mouse picks lines here; `Comment on selection` does it from the keyboard.
fn line_number(ui: &EnvironmentUi, path: &str, line: usize, font: TextStyle, p: &Pal) -> El {
    let comments = &ui.files.comments;
    let selected = ui.commented_lines().is_some_and(|(first, last)| (first..=last).contains(&line));
    let commented = !selected && comments.commented.iter().any(|lines| lines.has(path, line));
    let accent = p.status(Tone::Accent);
    let (ink, weight) = match (selected, commented) {
        (true, _) => (accent.ink, 500.0),
        (_, true) => (p.accent_text, font.weight),
        _ => (p.text3, font.weight),
    };
    let row = row()
        .w_full()
        .h(font.line_height)
        .px(8.0)
        .justify_end()
        .role("button")
        .label(format!("Select line {line}"))
        .focusable(false)
        .hover_fill(p.list_hover)
        .child(text(line.to_string()).font(TextStyle { weight, ..font }).color(ink).nowrap())
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let extend = tx.mods().shift;
            pick_line(s, line, extend, tx);
        });
    if selected {
        row.fill(accent.surface)
    } else if commented {
        row.fill(commented_fill(p))
    } else {
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_break_at_the_end_of_a_selection_is_not_another_line() {
        let mut edit = TextEdit::new("one\ntwo\nthree\n");
        let mut select = |anchor, focus| {
            (edit.anchor, edit.focus) = (anchor, focus);
            selected_lines(&edit)
        };
        assert_eq!(select(5, 5), (2, 2), "the caret's line");
        assert_eq!(select(4, 8), (2, 2), "the whole line with its break");
        assert_eq!(select(9, 1), (1, 3), "backward");
        assert_eq!(select(14, 14), (4, 4), "after the last break");
    }
}
