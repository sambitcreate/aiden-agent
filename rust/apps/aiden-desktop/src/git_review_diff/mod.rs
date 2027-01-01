//! Environment → Review's file diff: the frozen patch drawn by `rune_kit::diff::DiffView`
//! (virtualised rows, unified or split, word-level emphasis, Aiden's syntax colours and type),
//! and the few parsed patches kept so switching between reviewed files does not parse again.

pub mod comments;

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use aiden_git::FileDiff as GitFileDiff;
use aiden_theme::generated::RADII;
use aiden_ui::components::controls::{Choice, segmented};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::focus::FocusExt as _;
use aiden_ui::pal::opaque_over;
use aiden_ui::{Pal, Type};
use rune::{Color, El, Key, KeyEvent, Live, Tx, col, el, row, text};
use rune_kit::diff::{Annotation, DiffAction, DiffMode, DiffRowMeta, DiffState, DiffView, FileDiff, FoldRow, LineKind};
use rune_kit::syntax::{Syntax, SyntaxTheme};

use super::{Button, REVIEW_DIFF_KEY, Size};
use crate::app::App;
use crate::environment_ui::ReviewSubtab;
use crate::hosts::kit;

/// The `DiffView` inside the "File diff" region; its rows are keyed `df{file}.{side}{line}`.
pub const REVIEW_DIFF_VIEW_KEY: &str = "git-review-diff-view";
/// The Unified / Split choice above the diff.
pub const REVIEW_DIFF_MODE_KEY: &str = "git-review-diff-mode";
/// The diff's focus stop: its keys work while it has focus.
const REVIEW_DIFF_BODY_KEY: &str = "git-review-diff-body";
/// Reads a diff that failed again.
const REVIEW_DIFF_RETRY_KEY: &str = "git-review-diff-retry";
/// How many parsed patches Review keeps while it is open (the shown one included).
pub const PARSED_DIFF_CAPACITY: usize = 8;
/// The diff never collapses below this, so a long change list still leaves room to read it.
const DIFF_MIN_H: f32 = 240.0;
/// A changed line's "+" and "−", drawn when `appearance.diffMarkers` is "symbols".
pub const REVIEW_DIFF_ADDED_KEY: &str = "git-review-diff-added";
pub const REVIEW_DIFF_REMOVED_KEY: &str = "git-review-diff-removed";
/// The space `DiffView` keeps between a line's numbers and its code, which the marker stands in.
const MARKER_W: f32 = 12.0;
/// The largest marker that fits [`MARKER_W`]; a bigger code size keeps this one.
const MARKER_MAX_SIZE: f32 = 16.0;

/// Which patch a parse belongs to: a refreshed review that read the same patch again keeps the
/// view (scroll, selection, opened ranges) instead of parsing it afresh.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PatchId {
    path: String,
    len: usize,
    hash: u64,
}

impl PatchId {
    fn of(diff: &GitFileDiff) -> PatchId {
        let mut h = DefaultHasher::new();
        diff.patch.hash(&mut h);
        diff.truncated.hash(&mut h);
        PatchId { path: diff.path.clone(), len: diff.patch.len(), hash: h.finish() }
    }
}

/// The line numbers a file removed from its old side and added to its new one, ascending.
#[derive(Default)]
struct ChangedLines {
    removed: Vec<u32>,
    added: Vec<u32>,
}

impl ChangedLines {
    fn of(file: &FileDiff) -> ChangedLines {
        let mut changed = ChangedLines::default();
        for line in file.hunks.iter().flat_map(|hunk| &hunk.lines) {
            match line.kind {
                LineKind::Removed => changed.removed.extend(line.old),
                LineKind::Added => changed.added.extend(line.new),
                LineKind::Context => {}
            }
        }
        changed
    }
}

/// The diff Review shows and the parses kept for files shown before it.
pub struct ReviewDiffView {
    state: DiffState,
    /// The changed lines of each file of the shown diff, for its "+" and "−" markers.
    changed: Vec<ChangedLines>,
    /// How far the lines are scrolled sideways, as the shift their markers follow.
    shift: Live<[f32; 2]>,
    /// The width the diff was last laid out at: where the new side starts in the split layout.
    width: f32,
    shown: Option<PatchId>,
    /// The comment being written about lines of the shown diff, and the lines commented on.
    comments: comments::DiffComments,
    /// Most recent first; at most [`PARSED_DIFF_CAPACITY`].
    parsed: VecDeque<(PatchId, Vec<FileDiff>)>,
}

impl Default for ReviewDiffView {
    fn default() -> Self {
        ReviewDiffView {
            state: DiffState::default(),
            changed: Vec::new(),
            shift: Live::new([0.0, 0.0]),
            width: 0.0,
            shown: None,
            comments: comments::DiffComments::default(),
            parsed: VecDeque::new(),
        }
    }
}

impl ReviewDiffView {
    /// The diff the view draws.
    pub fn state(&self) -> &DiffState {
        &self.state
    }

    /// Unified or split; kept across files.
    pub fn mode(&self) -> DiffMode {
        self.state.mode()
    }

    pub fn set_mode(&mut self, mode: DiffMode) {
        self.state.set_mode(mode);
        self.relabel_comment();
    }

    /// How many parsed patches are kept.
    pub fn parsed_count(&self) -> usize {
        self.parsed.len()
    }

    /// Show `diff`: from a kept parse when Review parsed this exact patch before, else parsed
    /// now. A binary file has nothing to parse and leaves the view as it was.
    fn show(&mut self, diff: &GitFileDiff) {
        if diff.binary {
            self.drop_comments(&diff.path);
            return;
        }
        let id = PatchId::of(diff);
        if self.shown.as_ref() == Some(&id) {
            return;
        }
        let files = match self.parsed.iter().position(|(kept, _)| *kept == id) {
            Some(at) => match self.parsed.remove(at) {
                Some(entry) => {
                    let files = entry.1.clone();
                    self.parsed.push_front(entry);
                    files
                }
                None => rune_kit::diff::parse(&diff.patch),
            },
            None => {
                let files = rune_kit::diff::parse(&diff.patch);
                self.parsed.push_front((id.clone(), files.clone()));
                self.parsed.truncate(PARSED_DIFF_CAPACITY);
                files
            }
        };
        self.changed = files.iter().map(ChangedLines::of).collect();
        self.drop_comments(&id.path);
        self.state.set_highlighter(aiden_markdown::chat::aiden_file_highlighter(&id.path));
        self.state.set_files(files);
        self.shown = Some(id);
    }

    /// Another workspace's review: a file of the same name there is another file, with none of the
    /// lines picked or commented on here.
    pub(super) fn forget_shown(&mut self) {
        self.drop_comments("");
        self.shown = None;
    }

    /// Review is hidden: let one kept parse go, the oldest. `FileDiff` holds `Rc`s, so they
    /// can't drop on another thread; one per poll keeps any single frame from paying for all
    /// eight. The shown diff stays, so reopening Review draws it at once. Once kept parses finish
    /// draining, soft-trim the shared incremental syntax pool so settled sessions compact.
    fn release_one(&mut self) {
        if self.parsed.pop_back().is_some() && self.parsed.is_empty() {
            aiden_markdown::highlight::trim_syntax_pool();
        }
    }
}

impl super::GitPanel {
    /// Sets the selected file's frozen diff, keeping the drawn view in step with it.
    pub(super) fn set_diff(&mut self, diff: Option<GitFileDiff>) {
        if let Some(diff) = &diff {
            self.diff_view.show(diff);
        }
        self.diff = diff;
    }
}

/// Where a line's marker stands and what it looks like (`renderer/styles.css:653-666`): in the
/// space before the code, bold, in the support colours. Hidden from assistive technology, which
/// hears each line's own "Added" or "Removed" label.
#[derive(Clone)]
struct LineMarkers {
    font: rune::TextStyle,
    added: Color,
    removed: Color,
    shift: Live<[f32; 2]>,
    /// Each file's line-number gutter in the shown layout.
    gutters: Vec<f32>,
    /// Where the new side starts when both sides show; `None` until the split layout is measured.
    new_side: Option<f32>,
}

impl LineMarkers {
    fn draw(&self, view: &ReviewDiffView, meta: &DiffRowMeta, line: El) -> El {
        let (Some(changed), Some(gutter)) = (view.changed.get(meta.file), self.gutters.get(meta.file)) else {
            return line;
        };
        let removed = meta.old_line.is_some_and(|n| changed.removed.binary_search(&n).is_ok());
        let added = meta.new_line.is_some_and(|n| changed.added.binary_search(&n).is_ok());
        if !removed && !added {
            return line;
        }
        let one_column = view.state.mode() == DiffMode::Unified || view.state.single_column(meta.file).is_some();
        let new_side = if one_column { Some(0.0) } else { self.new_side };
        // The marker holds beside the pinned gutter and slides with the code inside its own
        // width, so a line scrolled sideways takes its marker along.
        let marker = |key: &'static str, sign: &'static str, color: Color, side: f32| {
            let left = side + gutter;
            row()
                .key(key)
                .absolute(left, 0.0)
                .sticky_left(left)
                .w(MARKER_W)
                .h(self.font.line_height)
                .justify_center()
                .clip_soft(0.0)
                .a11y_hidden()
                .child(text(sign).font(self.font).color(color).nowrap().live_offset(&self.shift))
        };
        let mut row = col().w_full().child(line);
        if removed {
            row = row.child(marker(REVIEW_DIFF_REMOVED_KEY, "\u{2212}", self.removed, 0.0));
        }
        if let (true, Some(side)) = (added, new_side) {
            row = row.child(marker(REVIEW_DIFF_ADDED_KEY, "+", self.added, side));
        }
        row
    }
}

/// Called every poll: while Review is not on screen, the kept parses go, one a poll. Nothing on
/// screen changes, so it asks for no frame.
pub(super) fn release_when_hidden(s: &mut App, review_visible: bool) {
    if !review_visible {
        s.git.diff_view.release_one();
    }
}

/// `aria-label="Loading diff"`: six pulsing lines until the diff is read.
fn loading_diff(p: &Pal) -> El {
    let mut lines = col().role("status").label("Loading diff").w_full().gap(8.0).padding(16.0);
    for width in [0.88, 0.7, 0.92, 0.56, 0.76, 0.82] {
        lines = lines.child(pulsing(el().h(8.0).w_frac(width).radius(RADII.pill).fill(p.control)));
    }
    lines
}

/// The "File diff" region under the selected file's name: the error and its retry, a binary or
/// textless change, or the virtualised diff with its Unified / Split choice.
pub(super) fn diff_pane(s: &App) -> El {
    let (p, t, _) = kit(s);
    let pane = col().key(REVIEW_DIFF_KEY).role("region").label("File diff").w_full().grow(1.0).min_h(DIFF_MIN_H);
    if let Some(error) = &s.git.diff_error {
        let of_a_turn = s.environment_ui.review_subtab == ReviewSubtab::Turn;
        let title = of_a_turn.then(|| text("Could not load file diff").font(t.strong).color(p.text));
        return pane
            .items_center()
            .justify_center()
            .gap(8.0)
            .px(24.0)
            .child(rune::icon(&aiden_icons::lucide::GIT_COMPARE_ARROWS, 20.0).color(p.text3).a11y_hidden())
            .children(title)
            .child(text(error.clone()).font(t.small).color(p.text2).wrap().align(rune::Align::Center))
            .child(
                Button::<App>::new(REVIEW_DIFF_RETRY_KEY, "Retry diff")
                    .size(Size::Small)
                    .on_press(|s: &mut App, _| super::panel::load_diff(s))
                    .build(&p, &t),
            );
    }
    let Some(diff) = &s.git.diff else { return pane.child(loading_diff(&p)) };
    let state = |title: &str, description: &str| {
        aiden_ui::components::text::empty_state(title, Some(description.to_owned()), None, false, &p, &t)
    };
    if diff.binary {
        return pane.child(state("Binary change", "Aiden can list this change, but there is no text diff to display."));
    }
    if s.git.diff_view.state().files().is_empty() {
        return pane.child(state(
            "No textual changes",
            "The file state changed without a line-level diff. Refresh if the workspace is still changing.",
        ));
    }
    let view = &s.git.diff_view;
    let choices = [
        Choice { value: "unified".to_owned(), label: "Unified".to_owned() },
        Choice { value: "split".to_owned(), label: "Split".to_owned() },
    ];
    let mode = if view.mode() == DiffMode::Split { "split" } else { "unified" };
    let modes = segmented::<App>(
        REVIEW_DIFF_MODE_KEY,
        "Diff layout",
        &choices,
        mode,
        |s: &mut App, value: &str| {
            s.git.diff_view.set_mode(if value == "split" { DiffMode::Split } else { DiffMode::Unified });
        },
        &p,
        &t,
    );
    let mut pane = pane.gap(8.0).px(8.0).py(8.0);
    if diff.truncated {
        let warning = p.status(aiden_ui::pal::Tone::Warning);
        pane = pane.child(
            row()
                .role("status")
                .w_full()
                .px(12.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(warning.surface)
                .child(text("This large diff is truncated.").font(t.small).color(warning.ink)),
        );
    }
    let markdown = aiden_markdown::MarkdownTheme::new(&s.applied, s.applied.reduce_motion);
    let code_font = markdown.code_font();
    // Where the new side starts when both sides show.
    let new_side = (view.width > 0.0).then(|| (view.width - 1.0) / 2.0 + 1.0);
    let tint = comments::Tint {
        fill: crate::environment_ui::comment_card::commented_fill(&p),
        height: code_font.line_height,
        new_side,
    };
    let mut diff_view = DiffView::new(|s: &App| &s.git.diff_view.state, |s: &mut App| &mut s.git.diff_view.state)
        .key(REVIEW_DIFF_VIEW_KEY)
        .fold_row(FoldRow::LineInfo)
        .syntax_theme(syntax_theme(&markdown))
        .code_font(code_font)
        .on_select(comments::on_select)
        .annotation(|s: &App, _: &Annotation| comments::card(s))
        .scroll_bar(true);
    let markers = (s.appearance.diff_markers == aiden_theme::DiffMarkers::Symbols).then(|| LineMarkers {
        font: rune::TextStyle { size: code_font.size.min(MARKER_MAX_SIZE), weight: 700.0, ..code_font },
        added: p.support[1].fill,
        removed: p.support[0].fill,
        shift: view.shift.clone(),
        gutters: (0..view.state.files().len()).map(|file| diff_view.annotation_gutter_w(&view.state, file)).collect(),
        new_side,
    });
    if markers.is_some() || view.has_commented() {
        let shift = view.shift.clone();
        diff_view = diff_view
            .on_scroll_offset(move |at| {
                shift.set([-at.offset[0], 0.0]);
            })
            .decorate_row(move |s: &App, meta, line| {
                let view = &s.git.diff_view;
                let line = tint.draw(view, &meta, line);
                match &markers {
                    Some(markers) => markers.draw(view, &meta, line),
                    None => line,
                }
            });
    }
    let diff_view = diff_view.build(s, &diff_kit(&p, &t));
    pane.child(row().w_full().items_center().child(el().grow(1.0)).child(modes)).child(
        col()
            .key(REVIEW_DIFF_BODY_KEY)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(RADII.control)
            .focusable(true)
            .focus_inset(&p)
            .on_key(diff_key)
            .on_layout_tx(|s: &mut App, [_, _, width, _], tx: &mut Tx| {
                let view = &mut s.git.diff_view;
                // Only the split layout is drawn from the width; a move changes nothing.
                let drawn_from_it = view.width != width && view.mode() == DiffMode::Split;
                view.width = width;
                if !drawn_from_it {
                    tx.live_only();
                }
            })
            .child(diff_view),
    )
}

/// Keys while the diff has focus: `j`/`k` next and previous hunk, `]`/`[` next and previous
/// file, the arrows walk its lines, Return comments on the line or the picked lines, Escape lets
/// them go and Cmd-C copies them.
fn diff_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let state = &mut s.git.diff_view.state;
    match &ev.key {
        Key::Text(typed) if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt => match typed.as_str() {
            "j" => state.next_hunk(true, tx),
            "k" => state.next_hunk(false, tx),
            "]" => state.next_file(true, tx),
            "[" => state.next_file(false, tx),
            _ => false,
        },
        Key::Escape if state.selection().is_some() => {
            comments::cancel(s, tx);
            true
        }
        _ => match state.handle_key(ev, tx) {
            DiffAction::Handled => true,
            DiffAction::Select(lines) => {
                s.git.diff_view.follow_selection(lines);
                true
            }
            DiffAction::Comment(lines) => {
                comments::on_select(s, Some(lines), tx);
                true
            }
            _ => false,
        },
    }
}

/// Aiden's code-card colours on the diff's syntax kinds (the six `--syntax-*` tokens plus the
/// deletion red), over rune-kit's neutral theme for the kinds Aiden does not colour.
fn syntax_theme(markdown: &aiden_markdown::MarkdownTheme) -> SyntaxTheme {
    let c = &markdown.syntax;
    SyntaxTheme::neutral(markdown.pal.dark)
        .with(Syntax::Comment, c.comment)
        .with(Syntax::Keyword, c.keyword)
        .with(Syntax::String, c.string)
        .with(Syntax::Number, c.number)
        .with(Syntax::Heading, c.title)
        .with(Syntax::Variable, c.variable)
        .with(Syntax::Deleted, c.deletion)
}

/// rune-kit's neutral kit with Aiden's surface, text, separator, support and accent colours
/// and type, so the diff's tints and gutters derive from the app's tokens in light and dark.
/// As in `review-panel.tsx`, the lines lie on `bg-background` and the file's header on the panel's
/// `bg-popover`, docked and floating alike. Both are opaque: rune-kit mixes its line tints from the
/// background, and rows must not show through the sticky header.
fn diff_kit(p: &Pal, t: &Type) -> rune_kit::Kit {
    let mut k = rune_kit::Kit::neutral(p.dark);
    let c = &mut k.c;
    c.bg_base = opaque_over(p.background, p.window_base);
    c.layer_01 = opaque_over(p.popover, p.window_base);
    c.text_base = p.text;
    c.text_muted = p.text3;
    c.text_faint = p.text4;
    c.text_accent = p.accent_text;
    c.border_weak = p.separator;
    c.success.icon = p.support[1].fill;
    c.success.fg = p.status[2].ink;
    c.danger.icon = p.support[0].fill;
    c.danger.fg = p.status[1].ink;
    c.info.icon = p.accent;
    k.ty.mono = t.code;
    k.ty.ui = t.small;
    k.ty.ui_medium = t.small_strong;
    k
}

#[cfg(test)]
mod tests {
    use aiden_theme::mixes::parse_css_color;
    use aiden_theme::{PresetId, Scheme, preset_variant, resolve_theme_tokens};
    use aiden_ui::pal::to_color;

    use super::*;

    /// rust-only: `bg-background` under the lines and the panel's `bg-popover` under the header,
    /// opaque in every theme
    #[test]
    fn the_diff_is_drawn_on_mains_surfaces() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            for preset in aiden_theme::PRESETS {
                let variant = preset_variant(preset.id, scheme);
                let mut config = aiden_theme::AppearanceConfig { light: variant.clone(), ..Default::default() };
                config.dark = variant;
                let system = aiden_theme::SystemAppearance { dark: scheme == Scheme::Dark, ..Default::default() };
                let p = Pal::new(&aiden_theme::apply(&config, system));
                let kit = diff_kit(&p, &Type::at(14.0, 12.0));
                assert_eq!(kit.c.bg_base, p.background, "{:?} {scheme:?}", preset.id);
                assert_eq!(kit.c.layer_01, p.popover, "{:?} {scheme:?}", preset.id);
                assert_eq!((kit.c.bg_base.a, kit.c.layer_01.a), (1.0, 1.0), "{:?} {scheme:?}", preset.id);
            }
            let tokens = resolve_theme_tokens(&preset_variant(PresetId::Aiden, scheme), scheme, false);
            let main = |name: &str| {
                let value = tokens.iter().find(|(token, _)| *token == name).map(|(_, value)| value).unwrap();
                to_color(parse_css_color(value).unwrap())
            };
            let p = Pal::from_cascade(aiden_theme::statics::Cascade::applied(scheme, &tokens));
            let kit = diff_kit(&p, &Type::at(14.0, 12.0));
            assert_eq!(kit.c.bg_base, main("--surface-background"));
            assert_eq!(kit.c.layer_01, main("--surface-popover"));
        }
    }

    #[test]
    fn review_diff_view_shares_pooled_packed_highlighter_and_trims_when_hidden() {
        let mut view = ReviewDiffView::default();
        let rs_diff = GitFileDiff {
            path: "src/lib.rs".to_owned(),
            patch: "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,3 @@\n fn alpha() -> usize {\n-    1\n+    let x = 2;\n+    x\n }\n".to_owned(),
            binary: false,
            truncated: false,
        };
        let py_diff = GitFileDiff {
            path: "scripts/check.py".to_owned(),
            patch: "--- a/scripts/check.py\n+++ b/scripts/check.py\n@@ -1 +1,2 @@\n def run():\n+    return 42\n"
                .to_owned(),
            binary: false,
            truncated: false,
        };
        view.show(&rs_diff);
        assert_eq!(view.parsed_count(), 1);
        assert_eq!(view.state().files().len(), 1);
        view.show(&py_diff);
        assert_eq!(view.parsed_count(), 2);
        // Shared highlighter produces non-empty packed highlights for both languages.
        let hl = aiden_markdown::chat::aiden_highlighter();
        assert!(!hl.highlight(Some("rust"), "fn alpha() -> usize { 2 }").is_empty());
        assert!(!hl.highlight(Some("python"), "def run():\n    return 42").is_empty());
        // Draining when Review hides trims the shared syntax pool cleanly.
        view.release_one();
        view.release_one();
        assert_eq!(view.parsed_count(), 0);
    }

    /// Files Rune's own table reads in another language, or not at all, have the colours of the
    /// chat's code cards; a file only Rune knows keeps going through its table.
    #[test]
    fn files_are_coloured_by_their_name() {
        for (path, line) in [
            ("include/limits.h", "int keep(void);"),
            ("settings.ini", "[section]"),
            ("ios/Podfile", "platform = 'ios'"),
            ("src/lib.rs", "fn alpha() {}"),
        ] {
            let mut view = ReviewDiffView::default();
            view.show(&GitFileDiff {
                path: path.to_owned(),
                patch: format!("--- a/{path}\n+++ b/{path}\n@@ -0,0 +1 @@\n+{line}\n"),
                binary: false,
                truncated: false,
            });
            let at = rune_kit::diff::LineRef::new(rune_kit::diff::Side::New, 1);
            assert!(!view.state().line_highlights(0, at, line).runs.is_empty(), "{path}");
        }
    }
}
