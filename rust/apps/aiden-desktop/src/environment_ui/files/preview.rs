//! The coloured, read-only view of the open file's text (`previewPath`, `useHighlightCode` in
//! `files-panel.tsx`). The editor keeps its text, undo and unsaved state underneath.
//!
//! The text is read a piece at a time, a step each frame, and a line that was not read yet is
//! plain: opening a long file never holds the window.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use aiden_markdown::highlight::{
    AidenSyntaxPool, SyntaxToken, highlight_grammar, resolve_highlight_language_for_path, ui_step_budget,
};
use aiden_markdown::theme::SyntaxColors;
use aiden_ui::{Pal, Type};
use rune::{El, GrowthSpec, Span, TextStyle, Tx, col, el, text};

use crate::app::App;
use crate::environment_ui::EnvironmentUi;

/// The header's switch between the editor and the preview.
pub const FILE_PREVIEW_TOGGLE_KEY: &str = "environment-file-preview-toggle";
/// How many lines are laid out as one text.
const BLOCK_LINES: usize = 32;
/// A line with more characters stays plain (`highlightCode`).
const MAX_COLOURED_LINE: usize = 1_000;
/// How soon the next step comes.
const STEP: Duration = Duration::from_millis(8);

/// Which file is previewed, and its colours.
#[derive(Clone, Debug, Default)]
pub struct CodePreview {
    /// `previewPath`: another file opens in the editor.
    path: Option<String>,
    colours: Rc<RefCell<Colours>>,
}

#[derive(Debug, Default)]
struct Colours {
    path: String,
    text: String,
    /// Where each line of `text` starts.
    starts: Vec<usize>,
    longest: Range<usize>,
    grammar: Option<&'static str>,
    pool: AidenSyntaxPool<()>,
    /// Lines are still to be read.
    pending: bool,
    /// The lines last drawn: these are read first.
    drawn: Cell<(usize, usize)>,
}

impl EnvironmentUi {
    /// `previewMode`: the open file shows its colours, not the editor.
    pub fn colour_preview_shown(&self) -> bool {
        self.open_file.is_some()
            && self.files.code_preview.path == self.open_file
            && self.file_load_error.is_none()
            && !self.markdown_preview_shown()
    }
}

impl CodePreview {
    /// Every line of the shown text was read.
    pub fn settled(&self) -> bool {
        !self.colours.borrow().pending
    }
}

pub(super) fn toggle(s: &mut App, tx: &mut Tx) {
    let ui = &mut s.environment_ui;
    let on = !ui.colour_preview_shown();
    ui.files.code_preview.path = if on { ui.open_file.clone() } else { None };
    if on {
        ui.sync_colours();
    }
    tx.focus_when_shown(
        if on { super::editor::FILE_SCROLL_KEY } else { crate::environment_ui::FILE_EDITOR_KEY },
        false,
    );
}

impl EnvironmentUi {
    /// The preview has the editor's text now. True when that is another text.
    fn sync_colours(&mut self) -> bool {
        let Some(path) = &self.open_file else { return false };
        let mut colours = self.files.code_preview.colours.borrow_mut();
        let changed = colours.path != *path || colours.text != self.file_editor.text;
        if changed {
            colours.show(path, &self.file_editor.text);
        }
        changed
    }

    /// Once a frame: reads the next piece of the previewed text. True when lines on screen got
    /// their colours. A preview that went away gives its memory back.
    pub(super) fn step_colours(&mut self, on_screen: bool) -> Stepped {
        if !self.colour_preview_shown() {
            let mut colours = self.files.code_preview.colours.borrow_mut();
            if !colours.path.is_empty() {
                colours.pool.remove(&());
                *colours = Colours::default();
            }
            return Stepped::default();
        }
        if !on_screen {
            return Stepped::default();
        }
        let changed = self.sync_colours();
        if self.files.code_preview.settled() {
            return Stepped { redraw: changed, again: None };
        }
        let stepped = self.files.code_preview.colours.borrow_mut().step();
        Stepped { redraw: stepped.redraw || changed, ..stepped }
    }
}

/// What a step did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Stepped {
    pub redraw: bool,
    /// When to come back.
    pub again: Option<Duration>,
}

impl Colours {
    fn show(&mut self, path: &str, text: &str) {
        path.clone_into(&mut self.path);
        text.clone_into(&mut self.text);
        self.grammar = resolve_highlight_language_for_path(path);
        self.starts.clear();
        self.starts.push(0);
        self.starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        self.longest = (0..self.starts.len()).map(|line| self.line(line)).max_by_key(Range::len).unwrap_or_default();
        // Settings files are read a line at a time, as they are drawn.
        self.pending = self.grammar.is_some_and(|grammar| grammar != "ini");
        if self.pending {
            self.pool.update_grammar((), self.grammar, text);
        } else {
            self.pool.remove(&());
        }
    }

    fn step(&mut self) -> Stepped {
        let (first, last) = self.drawn.get();
        let read = self.pool.step_viewport(&(), first..last, ui_step_budget());
        self.pending = read.as_ref().is_some_and(|read| read.pending);
        let redraw = read.and_then(|read| read.settled_lines).is_some_and(|read| read.start < last && first < read.end);
        Stepped { redraw, again: self.pending.then_some(STEP) }
    }

    /// Line `line` of the text, without its line break.
    fn line(&self, line: usize) -> Range<usize> {
        let start = self.starts.get(line).copied().unwrap_or(self.text.len());
        let end = self.starts.get(line + 1).map_or(self.text.len(), |next| next - 1);
        start..end
    }

    /// The lines of block `index` as one text, with the colours of those that were read.
    fn block(&mut self, index: usize, syntax: &SyntaxColors) -> (String, Vec<Span>, usize) {
        let first = index * BLOCK_LINES;
        let last = (first + BLOCK_LINES).min(self.starts.len());
        let (drawn_first, drawn_last) = self.drawn.get();
        // A block far from those drawn before starts over: the person scrolled away.
        let near = first <= drawn_last + BLOCK_LINES && drawn_first <= last + BLOCK_LINES;
        let span = if near && drawn_last - drawn_first < 8 * BLOCK_LINES {
            (first.min(drawn_first), last.max(drawn_last))
        } else {
            (first, last)
        };
        self.drawn.set(span);
        let start = self.line(first).start;
        let mut spans = Vec::new();
        for number in first..last {
            let line = self.line(number);
            let shown = &self.text[line.clone()];
            if shown.len() > MAX_COLOURED_LINE && shown.chars().count() > MAX_COLOURED_LINE {
                continue;
            }
            let at = line.start - start;
            let mut paint = |range: Range<usize>, token: SyntaxToken| {
                spans.push(Span::new(at + range.start, at + range.end).color(syntax.of(token)));
            };
            if self.grammar == Some("ini") {
                highlight_grammar("ini", shown).into_iter().for_each(|(range, token)| paint(range, token));
            } else if let Some((_, read)) = self.pool.line_packed_spans(&(), number) {
                for span in read.iter().filter(|span| span.end() <= shown.len()) {
                    if let Some(token) = span.token() {
                        paint(span.range(), token);
                    }
                }
            }
        }
        let end = self.line(last.saturating_sub(1)).end;
        (self.text.get(start..end).unwrap_or_default().to_owned(), spans, last - first)
    }
}

/// The text beside the line numbers, or wrapped without them.
pub(super) fn code(ui: &EnvironmentUi, syntax: SyntaxColors, p: &Pal, t: &Type) -> El {
    let (font, ink, wrap) = (super::editor::code_font(t), p.text, ui.files.wrap);
    let colours = ui.files.code_preview.colours.borrow();
    let lines =
        col().key("environment-file-preview-lines").w_full().growth(GrowthSpec::default()).whole_rows().virtual_rows(
            colours.starts.len().div_ceil(BLOCK_LINES).max(1),
            BLOCK_LINES as f32 * font.line_height,
            |_: &App, index| format!("environment-file-preview-block-{index}").into(),
            move |s: &App, index| block(&s.environment_ui, index, &syntax, font, wrap).color(ink),
        );
    let body = col().w_full().padding(super::editor::TEXT_PAD).selection_group(true);
    if wrap {
        return body.child(lines);
    }
    // Only the lines on screen are laid out: the longest one holds the width for all.
    let longest = colours.text.get(colours.longest.clone()).unwrap_or_default().to_owned();
    body.child(text(longest).font(font).nowrap().h(0.0).opacity(0.0).a11y_hidden()).child(lines)
}

fn block(ui: &EnvironmentUi, index: usize, syntax: &SyntaxColors, font: TextStyle, wrap: bool) -> El {
    let Ok(mut colours) = ui.files.code_preview.colours.try_borrow_mut() else { return el() };
    let (shown, spans, lines) = colours.block(index, syntax);
    let height = lines as f32 * font.line_height;
    let block = text(shown).font(font).spans(spans).selectable(true).w_full();
    if wrap { block.wrap_anywhere().min_w(0.0).min_h(height) } else { block.nowrap().h(height) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_theme::Scheme;

    fn syntax() -> SyntaxColors {
        aiden_markdown::MarkdownTheme::fallback(Scheme::Light).syntax
    }

    fn shown(path: &str, text: &str) -> Colours {
        let mut colours = Colours::default();
        colours.show(path, text);
        colours
    }

    fn read_all(colours: &mut Colours) -> usize {
        (1..10_000).find(|_| colours.step().again.is_none()).expect("the text is read")
    }

    #[test]
    fn a_long_file_is_read_in_steps_with_what_is_on_screen_first() {
        let text: String = (0..20_000).map(|i| format!("let line_{i} = \"text {i}\";\n")).collect();
        let mut colours = shown("src/long.rs", &text);
        let (_, spans, lines) = colours.block(0, &syntax());
        assert_eq!((spans.len(), lines), (0, BLOCK_LINES), "nothing was read yet");
        assert!(colours.step().redraw, "the first step reads the lines on screen");
        assert!(!colours.block(0, &syntax()).1.is_empty());
        assert!(colours.pending);
        assert!(read_all(&mut colours) > 20, "the rest takes many steps");
        let (tail, spans, _) = colours.block(20_000 / BLOCK_LINES - 1, &syntax());
        assert!(tail.contains("line_19999") && !spans.is_empty());
    }

    #[test]
    fn unknown_files_and_very_long_lines_stay_plain() {
        let mut plain = shown("notes.zzz", "let a = 1;\n");
        assert!(!plain.pending && plain.block(0, &syntax()).1.is_empty());

        let long = format!("let a = \"{}\";\nlet b = 2;", "x".repeat(MAX_COLOURED_LINE));
        let mut colours = shown("a.rs", &long);
        read_all(&mut colours);
        let second = long.find('\n').expect("two lines") as u32;
        let spans = colours.block(0, &syntax()).1;
        assert!(!spans.is_empty() && spans.iter().all(|span| span.start > second));

        let mut settings = shown("tool.conf", "[section]\nname = 1\n");
        assert!(!settings.pending && !settings.block(0, &syntax()).1.is_empty());
    }

    #[test]
    fn blocks_join_to_the_text() {
        let text: String = (0..BLOCK_LINES * 2).map(|i| format!("é {i}\n")).collect();
        let mut colours = shown("a.txt", &text);
        let blocks: Vec<_> = (0..3).map(|index| colours.block(index, &syntax())).collect();
        assert_eq!(blocks.iter().map(|(block, ..)| block.as_str()).collect::<Vec<_>>().join("\n"), text);
        assert_eq!(blocks.iter().map(|(.., lines)| lines).sum::<usize>(), BLOCK_LINES * 2 + 1);
    }
}
