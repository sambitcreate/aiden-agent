//! Environment → Review's file diff: the frozen patch drawn by `rune_kit::diff::DiffView`
//! (virtualised rows, unified or split, word-level emphasis, Aiden's syntax colours and type),
//! and the few parsed patches kept so switching between reviewed files does not parse again.

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use aiden_git::FileDiff as GitFileDiff;
use aiden_theme::generated::RADII;
use aiden_ui::components::controls::{Choice, segmented};
use aiden_ui::focus::FocusExt as _;
use aiden_ui::{Pal, Type};
use rune::{Color, El, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff, FoldRow};
use rune_kit::syntax::{Syntax, SyntaxTheme};

use super::REVIEW_DIFF_KEY;
use crate::app::App;
use crate::hosts::kit;

/// The `DiffView` inside the "File diff" region; its rows are keyed `df{file}.{side}{line}`.
pub const REVIEW_DIFF_VIEW_KEY: &str = "git-review-diff-view";
/// The Unified / Split choice above the diff.
pub const REVIEW_DIFF_MODE_KEY: &str = "git-review-diff-mode";
/// How many parsed patches Review keeps while it is open (the shown one included).
pub const PARSED_DIFF_CAPACITY: usize = 8;
/// The diff never collapses below this, so a long change list still leaves room to read it.
const DIFF_MIN_H: f32 = 240.0;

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

/// The diff Review shows and the parses kept for files shown before it.
pub struct ReviewDiffView {
    state: DiffState,
    shown: Option<PatchId>,
    /// Most recent first; at most [`PARSED_DIFF_CAPACITY`].
    parsed: VecDeque<(PatchId, Vec<FileDiff>)>,
}

impl Default for ReviewDiffView {
    fn default() -> Self {
        let mut state = DiffState::default();
        state.set_highlighter(aiden_markdown::chat::aiden_highlighter());
        ReviewDiffView { state, shown: None, parsed: VecDeque::new() }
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
    }

    /// How many parsed patches are kept.
    pub fn parsed_count(&self) -> usize {
        self.parsed.len()
    }

    /// Show `diff`: from a kept parse when Review parsed this exact patch before, else parsed
    /// now. A binary file has nothing to parse and leaves the view as it was.
    fn show(&mut self, diff: &GitFileDiff) {
        if diff.binary {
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
        self.state.set_files(files);
        self.shown = Some(id);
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

/// Called every poll: while Review is not on screen, the kept parses go, one a poll. Nothing on
/// screen changes, so it asks for no frame.
pub(super) fn release_when_hidden(s: &mut App, review_visible: bool) {
    if !review_visible {
        s.git.diff_view.release_one();
    }
}

/// The "File diff" region: the error, the loading line, a binary file's name, or the
/// virtualised diff with its Unified / Split choice.
pub(super) fn diff_pane(s: &App) -> El {
    let (p, t, _) = kit(s);
    let pane = col()
        .key(REVIEW_DIFF_KEY)
        .role("region")
        .label("File diff")
        .w_full()
        .gap(8.0)
        .radius(RADII.control)
        .fill(p.control)
        .padding(8.0);
    if let Some(error) = &s.git.diff_error {
        return pane.child(text(error.clone()).font(t.small).color(p.support[2].fill));
    }
    let Some(diff) = &s.git.diff else {
        return pane.child(text("Loading diff\u{2026}").font(t.small).color(p.text2));
    };
    if diff.binary {
        return pane
            .child(text("Binary file").font(t.small_strong).color(p.text))
            .child(text(diff.path.clone()).font(t.small).color(p.text2));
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
    let mut pane =
        pane.grow(1.0).min_h(DIFF_MIN_H).child(row().w_full().items_center().child(el().grow(1.0)).child(modes));
    if view.state().files().is_empty() {
        pane = pane.child(text("No line changes").font(t.small).color(p.text2));
    } else {
        let markdown = aiden_markdown::MarkdownTheme::new(&s.applied, s.applied.reduce_motion);
        let diff_view = DiffView::new(|s: &App| &s.git.diff_view.state, |s: &mut App| &mut s.git.diff_view.state)
            .key(REVIEW_DIFF_VIEW_KEY)
            .fold_row(FoldRow::LineInfo)
            .syntax_theme(syntax_theme(&markdown))
            .code_font(markdown.code_font())
            .scroll_bar(true)
            .build(s, &diff_kit(&p, &t, s.shell.docked_right_panel));
        pane = pane.child(
            col()
                .key("git-review-diff-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(RADII.control)
                .focusable(true)
                .focus_inset(&p)
                .on_key(diff_key)
                .child(diff_view),
        );
    }
    if diff.truncated {
        pane = pane.child(text("Diff truncated by Aiden.").font(t.mini).color(p.text3));
    }
    pane
}

/// Keys while the diff has focus: `j`/`k` next and previous hunk, `]`/`[` next and previous
/// file, Escape clears a line selection and Cmd-C copies it.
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
            state.set_selection(None);
            true
        }
        _ => state.key(ev, tx),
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
/// Aiden's surfaces are translucent and rune-kit mixes its line tints from the background, so
/// the background is the pane's `control` fill flattened over the panel under it (the window
/// base when docked, the popover when floating), and the sticky file header one `control`
/// step above that: both opaque, so rows never show through the header.
fn diff_kit(p: &Pal, t: &Type, docked: bool) -> rune_kit::Kit {
    let surface = if docked { p.window_base } else { p.popover };
    let bg = over(surface, p.control);
    let mut k = rune_kit::Kit::neutral(p.dark);
    let c = &mut k.c;
    c.bg_base = bg;
    c.layer_01 = over(bg, p.control);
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

/// `top` source-over an opaque `base`, as the window paints a translucent fill.
fn over(base: Color, top: Color) -> Color {
    let mix = |under: f32, above: f32| under + (above - under) * top.a.clamp(0.0, 1.0);
    Color { r: mix(base.r, top.r), g: mix(base.g, top.g), b: mix(base.b, top.b), a: 1.0 }
}

impl App {
    /// Opens Environment → Review focused on `focus_path` (or the first matching path in
    /// `highlight_paths`), refreshing the reviewed snapshot if needed (`OutcomeShelf` diff pill).
    pub fn git_review_focus(&mut self, focus_path: Option<&str>, highlight_paths: &[String], tx: &mut Tx) {
        use aiden_transcript_core::turn_outcomes::normalize_workspace_relative_path;

        self.open_environment_tab(crate::environment_ui::EnvironmentTab::Review, tx);
        if self.git.review.is_none() {
            self.git_review_refresh();
        }
        let target_norm = normalize_workspace_relative_path(focus_path);
        let highlight_norms: Vec<String> =
            highlight_paths.iter().filter_map(|p| normalize_workspace_relative_path(Some(p.as_str()))).collect();
        let matched = self.git.review.as_ref().and_then(|review| {
            if let Some(ref want) = target_norm
                && let Some(found) = review.files.iter().find(|f| {
                    normalize_workspace_relative_path(Some(f.path.as_str())).as_deref() == Some(want.as_str())
                })
            {
                return Some(found.path.clone());
            }
            review
                .files
                .iter()
                .find(|f| {
                    let norm =
                        normalize_workspace_relative_path(Some(f.path.as_str())).unwrap_or_else(|| f.path.clone());
                    highlight_norms.iter().any(|h| h == &norm)
                })
                .map(|f| f.path.clone())
        });
        if let Some(path) = matched {
            self.git_review_select(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
