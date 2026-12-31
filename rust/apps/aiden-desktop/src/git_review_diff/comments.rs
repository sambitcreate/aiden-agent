//! Comments on lines of the reviewed diff (`DiffViewer`, `review-panel.tsx`): the lines picked by
//! their numbers, the card under them, and the tint of lines commented on.

use aiden_composer_core::review_comments::{ReviewComment, review_comment_range_label};
use rune::{Color, El, Tx, col, el};
use rune_kit::diff::{Annotation, DiffMode, DiffRowMeta, Line, LineKind, LineRange, Side};

use super::ReviewDiffView;
use crate::app::App;
use crate::composer::chips::{Recipient, add_review_comment};
use crate::environment_ui::comment_card::{CardActions, CardKeys, Note, comment_card};
use crate::hosts::kit;

pub const CARD: CardKeys = CardKeys {
    card: "git-review-comment",
    note: "git-review-comment-note",
    cancel: "git-review-comment-cancel",
    add: "git-review-comment-add",
};
/// The tint over a line that was commented on.
pub const COMMENTED_KEY: &str = "git-review-commented";
const ACTIONS: CardActions =
    CardActions { note: |s: &mut App| &mut s.git.diff_view.comments.note, add: submit, cancel };

/// The comment being written, and the lines commented on since the diff came on screen.
#[derive(Default)]
pub(super) struct DiffComments {
    /// The lines the open card is for.
    lines: Option<Picked>,
    /// Kept while the person picks other lines.
    note: Note,
    commented: Vec<LineRange>,
}

struct Picked {
    range: LineRange,
    label: String,
}

impl ReviewDiffView {
    /// The lines the open card is for, as it names them.
    pub fn comment_label(&self) -> Option<&str> {
        self.comments.lines.as_ref().map(|lines| lines.label.as_str())
    }

    pub(super) fn has_commented(&self) -> bool {
        !self.comments.commented.is_empty()
    }

    /// Another diff is about to come on screen: its lines are other lines. What the person typed
    /// stays only for the same file, whose content changed under them.
    pub(super) fn drop_comments(&mut self, path: &str) {
        let same_file = self.shown.as_ref().is_some_and(|shown| shown.path == path);
        let note = if same_file { std::mem::take(&mut self.comments.note) } else { Note::default() };
        self.comments = DiffComments { note: Note { focused: false, ..note }, ..DiffComments::default() };
        self.state.set_selection(None);
        self.state.set_annotations(Vec::new());
    }

    /// The lines of `range` as they are drawn: with both sides on screen, only those of a side the
    /// person picked.
    fn picked_lines(&self, range: LineRange) -> Vec<&Line> {
        let row = |side, line: Option<u32>| self.state.row_of_line(range.file, side, line?);
        let (Some(start), Some(end)) =
            (row(range.start.side, Some(range.start.line)), row(range.end.side, Some(range.end.line)))
        else {
            return Vec::new();
        };
        let rows = start.min(end)..=start.max(end);
        let one_column = self.state.mode() == DiffMode::Unified || self.state.single_column(range.file).is_some();
        let picked = |side| one_column || range.start.side == side || range.end.side == side;
        let lines = self.state.files().get(range.file).into_iter().flat_map(|file| &file.hunks);
        lines
            .flat_map(|hunk| &hunk.lines)
            .filter(|line| {
                let (at, shown) = match line.kind {
                    LineKind::Removed => (row(Side::Old, line.old), picked(Side::Old)),
                    LineKind::Added => (row(Side::New, line.new), picked(Side::New)),
                    _ => (row(Side::New, line.new), true),
                };
                shown && at.is_some_and(|at| rows.contains(&at))
            })
            .collect()
    }

    /// Opens the card for `range`, or moves the open one there. `false` when none of it is a line
    /// of the diff.
    fn pick(&mut self, range: LineRange) -> bool {
        let Some(label) = range_label(&self.picked_lines(range)) else { return false };
        let row = |at: rune_kit::diff::LineRef| self.state.row_of_line(range.file, at.side, at.line);
        let last = if row(range.start) > row(range.end) { range.start } else { range.end };
        self.state.set_selection(Some(range));
        self.state.set_annotations(vec![Annotation::new(range.file, last, "comment")]);
        self.comments.lines = Some(Picked { range, label });
        true
    }

    /// The keyboard picked other lines: an open card follows them.
    pub(super) fn follow_selection(&mut self, range: Option<LineRange>) {
        if self.comments.lines.is_some()
            && let Some(range) = range
        {
            self.pick(range);
        }
    }

    /// The other layout names the picked lines by what it shows of them.
    pub(super) fn relabel_comment(&mut self) {
        if let Some(lines) = &self.comments.lines {
            self.pick(lines.range);
        }
    }

    fn close_card(&mut self) {
        self.comments.lines = None;
        self.comments.note = Note::default();
        self.state.set_selection(None);
        self.state.set_annotations(Vec::new());
    }

    /// Whether the line numbered `line` on `side` was commented on.
    fn is_commented(&self, file: usize, side: Side, line: Option<u32>) -> bool {
        let Some(at) = line.and_then(|line| self.state.row_of_line(file, side, line)) else { return false };
        self.comments.commented.iter().filter(|range| range.file == file).any(|range| {
            let row = |at: rune_kit::diff::LineRef| self.state.row_of_line(file, at.side, at.line);
            let (Some(start), Some(end)) = (row(range.start), row(range.end)) else { return false };
            let one_column = self.state.mode() == DiffMode::Unified || self.state.single_column(file).is_some();
            (start.min(end)..=start.max(end)).contains(&at)
                && (one_column || range.start.side == side || range.end.side == side)
        })
    }
}

/// `diffRangeLabel`: the new line numbers, or the old ones of lines that are all removed.
fn range_label(lines: &[&Line]) -> Option<String> {
    let new: Vec<u32> = lines.iter().filter_map(|line| line.new).collect();
    let numbers = if new.is_empty() { lines.iter().filter_map(|line| line.old).collect() } else { new };
    Some(review_comment_range_label(*numbers.first()? as usize, *numbers.last()? as usize))
}

/// `diffExcerptLines`: each line behind its `+`, `-` or space.
fn excerpt(lines: &[&Line]) -> Vec<String> {
    let sign = |kind| match kind {
        LineKind::Added => '+',
        LineKind::Removed => '-',
        _ => ' ',
    };
    lines.iter().map(|line| format!("{}{}", sign(line.kind), line.text)).collect()
}

/// `handleLineSelect`: a click, Shift-click or drag on the line numbers ended. Clicking the one
/// picked line again keeps it: Escape and Cancel let it go.
pub(super) fn on_select(s: &mut App, range: Option<LineRange>, tx: &mut Tx) {
    let view = &mut s.git.diff_view;
    let shown = view.comments.lines.as_ref().map(|lines| lines.range);
    let Some(mut range) = range.or(shown) else { return };
    // `{ anchorIndex: current.anchorIndex, endIndex }`: every Shift-click goes from the first click.
    // The list goes from the upper line once the picked lines went up.
    if tx.mods().shift
        && let Some(shown) = shown.filter(|shown| shown.file == range.file)
    {
        range.start = shown.start;
    }
    if view.pick(range) {
        tx.focus_when_shown(CARD.note, false);
    }
}

/// `handleCancelComment`. The keyboard goes back to the diff.
pub(super) fn cancel(s: &mut App, tx: &mut Tx) {
    s.git.diff_view.close_card();
    tx.focus(super::REVIEW_DIFF_BODY_KEY, false);
}

/// `handleSubmitComment`. With no message box to take it, the card and the note stay.
fn submit(s: &mut App, tx: &mut Tx) {
    let Some((workspace, _, _)) = super::super::review_folder(s) else { return };
    let view = &s.git.diff_view;
    let (Some(Picked { range, label }), Some(diff)) = (&view.comments.lines, &s.git.diff) else { return };
    let (range, excerpt) = (*range, excerpt(&view.picked_lines(*range)));
    let excerpt: Vec<&str> = excerpt.iter().map(String::as_str).collect();
    let path = s.git.selected_path.as_deref().unwrap_or(&diff.path);
    let comment = ReviewComment::on_diff(&s.env.ids.uuid(), path, label, &view.comments.note.edit.text, &excerpt);
    if add_review_comment(s, Recipient::Workspace(&workspace), comment, tx) {
        s.git.diff_view.close_card();
        s.git.diff_view.comments.commented.push(range);
        tx.focus(super::REVIEW_DIFF_BODY_KEY, false);
    }
}

/// The card under the last picked line.
pub(super) fn card(s: &App) -> El {
    let (p, t, _) = kit(s);
    let comments = &s.git.diff_view.comments;
    let Some(lines) = &comments.lines else { return el() };
    comment_card(CARD, &lines.label, &comments.note, ACTIONS, &p, &t)
}

/// The tint over the lines that were commented on.
#[derive(Clone, Copy)]
pub(super) struct Tint {
    pub fill: Color,
    pub height: f32,
    /// Where the new side starts when both sides show; `None` until the split layout is measured.
    pub new_side: Option<f32>,
}

impl Tint {
    pub fn draw(&self, view: &ReviewDiffView, meta: &DiffRowMeta, line: El) -> El {
        if !view.has_commented() {
            return line;
        }
        let old = view.is_commented(meta.file, Side::Old, meta.old_line);
        let new = view.is_commented(meta.file, Side::New, meta.new_line);
        if !old && !new {
            return line;
        }
        let one_column = view.state.mode() == DiffMode::Unified || view.state.single_column(meta.file).is_some();
        let bar = |left: f32| {
            let bar = el().key(COMMENTED_KEY).absolute(left, 0.0).h(self.height).fill(self.fill).inert().a11y_hidden();
            match (one_column, self.new_side) {
                (false, Some(half)) => bar.sticky_left(left).w(half - 1.0),
                _ => bar.w_full(),
            }
        };
        let mut row = col().w_full().child(line);
        if one_column {
            return row.child(bar(0.0));
        }
        if old {
            row = row.child(bar(0.0));
        }
        if let (true, Some(half)) = (new, self.new_side) {
            row = row.child(bar(half));
        }
        row
    }
}
