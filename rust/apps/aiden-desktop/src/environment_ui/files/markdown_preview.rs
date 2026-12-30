//! `Preview | Edit` of a Markdown file (`files-panel.tsx`), and quoting text selected in the
//! preview (`selection-quote-toolbar.tsx`, `selection-quote.ts`).

use aiden_composer_core::text_quotes::{QuoteSource, TextQuoteInput};
use aiden_feature_transcript::host::TranscriptHost as _;
use aiden_theme::generated::RADII;
use aiden_ui::components::controls::{Choice, segmented};
use aiden_ui::{FocusExt as _, Pal, Type};
use rune::{Cx, El, PopupItem, PopupMenu, SelectionChange, TextStyle, Tx, col, icon, row, text};

use crate::app::App;
use crate::composer::chips::{Recipient, add_quote};
use crate::environment_ui::{EnvironmentTab, EnvironmentUi};

/// `Markdown view mode`; its options are `…-preview` and `…-edit`.
pub const MARKDOWN_MODE_KEY: &str = "environment-file-markdown-mode";
/// The rendered document's scroll area.
pub const MARKDOWN_PREVIEW_KEY: &str = "environment-file-markdown-preview";
/// The floating toolbar and its button.
pub const FILE_QUOTE_TOOLBAR_KEY: &str = "environment-file-quote-toolbar";
pub const FILE_QUOTE_KEY: &str = "environment-file-quote";
const QUOTE: &str = "Quote";

/// `DEFAULT_TOOLBAR_WIDTH`, `DEFAULT_TOOLBAR_HEIGHT`.
const TOOLBAR: [f32; 2] = [86.0, 30.0];
/// `DEFAULT_GAP_PX`, `DEFAULT_PADDING_PX`.
const GAP: f32 = 8.0;
const PADDING: f32 = 8.0;
/// `MULTI_LINE_HEIGHT_THRESHOLD_PX`.
const MULTI_LINE_HEIGHT: f32 = 32.0;
/// Over the floating panel, under dialogs.
const TOOLBAR_PAINT_ORDER: i16 = 71;

/// How Markdown files show, and what is selected in the preview.
#[derive(Clone, Debug, Default)]
pub struct MarkdownPreview {
    /// `markdownMode`: stays from file to file. Files open in the editor first.
    on: bool,
    selected: Option<Selected>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Selected {
    path: String,
    text: String,
    /// Dragged up or to the left.
    backward: bool,
    /// Escape hid the button until the selection changes.
    dismissed: bool,
}

/// `isMarkdownPath`.
pub fn is_markdown_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".md", ".mdx", ".markdown"].iter().any(|end| lower.ends_with(end))
}

impl EnvironmentUi {
    /// `showingMarkdownPreview`.
    pub fn markdown_preview_shown(&self) -> bool {
        self.files.markdown.on
            && self.file_load_error.is_none()
            && self.open_file.as_deref().is_some_and(is_markdown_path)
    }
}

/// The `Preview | Edit` switch.
pub(super) fn mode_switch(ui: &EnvironmentUi, p: &Pal, t: &Type) -> El {
    let options = [Choice::new("preview", "Preview"), Choice::new("edit", "Edit")];
    let shown = if ui.files.markdown.on { "preview" } else { "edit" };
    let select = |s: &mut App, mode: &str| {
        s.environment_ui.files.markdown = MarkdownPreview { on: mode == "preview", selected: None };
    };
    segmented(MARKDOWN_MODE_KEY, "Markdown view mode", &options, shown, select, p, t).shrink_by(0.0)
}

/// The draft as chat Markdown.
pub(super) fn document(s: &App, path: &str, p: &Pal) -> El {
    let theme = s.markdown_theme();
    let scope = format!("file:{path}");
    let source = &s.environment_ui.file_editor.text;
    let document =
        aiden_feature_transcript::bubble::assistant_text(s, "environment-file-markdown", &scope, source, false, &theme);
    let quoted = path.to_owned();
    col()
        .key(MARKDOWN_PREVIEW_KEY)
        .role("region")
        .label(format!("Preview {path}"))
        .focusable(true)
        .focus_inset(p)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(20.0)
        .py(16.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .selection_group(true)
        .on_selection_change(selection_changed)
        .selection_menu(
            |_: &App, on, menu: PopupMenu| match on.selection() {
                Some(selected) if !selected.text().trim().is_empty() => menu.item(PopupItem::new(QUOTE, QUOTE)),
                _ => menu,
            },
            move |s: &mut App, picked, on, tx| {
                if let (QUOTE, Some(selected)) = (picked, on.selection()) {
                    quote(s, &quoted, selected.text(), tx);
                }
            },
        )
        .child(document)
}

fn selection_changed(s: &mut App, change: &SelectionChange, tx: &mut Tx) {
    let ui = &mut s.environment_ui;
    let mut selected = None;
    if !change.dragging()
        && let Some(path) = ui.open_file.clone()
        && let Some(selection) = change.selection().or_else(|| tx.text_selection())
        && !selection.text().trim().is_empty()
    {
        let (text, backward) = (selection.text().to_owned(), selection.backward());
        // The same selection is told again when its text is laid out again.
        let same = |old: &&Selected| old.path == path && old.text == text;
        let dismissed = ui.files.markdown.selected.as_ref().filter(same).is_some_and(|old| old.dismissed);
        selected = Some(Selected { path, text, backward, dismissed });
    }
    if ui.files.markdown.selected == selected {
        tx.live_only();
    } else {
        ui.files.markdown.selected = selected;
    }
}

/// Hands the text to the message box, which says so when there is none, and lets it go.
fn quote(s: &mut App, path: &str, text: &str, tx: &mut Tx) {
    s.environment_ui.files.markdown.selected = None;
    tx.clear_text_selection();
    let Some((workspace, _, _)) = crate::quick_view::active_workspace_info(s) else { return };
    let input = TextQuoteInput { source: QuoteSource::File { path: path.to_owned() }, text: text.to_owned() };
    add_quote(s, Recipient::Workspace(&workspace), input, tx);
}

/// The selection the button is for, while the preview is on screen.
fn quotable(s: &App) -> Option<&Selected> {
    let ui = &s.environment_ui;
    let shown = ui.tools_open && ui.active_tab == EnvironmentTab::Files && ui.markdown_preview_shown();
    ui.files.markdown.selected.as_ref().filter(|it| shown && !it.dismissed && ui.open_file.as_ref() == Some(&it.path))
}

/// Escape takes the button away first, and only then what is under it.
pub(in crate::environment_ui) fn dismiss_quote(s: &mut App) -> bool {
    let shown = quotable(s).is_some();
    if let (true, Some(selected)) = (shown, &mut s.environment_ui.files.markdown.selected) {
        selected.dismissed = true;
    }
    shown
}

/// `SelectionQuoteToolbar`, over the window.
pub(in crate::environment_ui) fn quote_toolbar(s: &App, cx: &Cx<App>) -> Option<El> {
    let selected = quotable(s)?;
    let [x, y, w, h] = cx.window_layout_with(MARKDOWN_PREVIEW_KEY, |rect| rect)?;
    let lines = cx.selection_rects();
    let size = cx.layout_size(FILE_QUOTE_TOOLBAR_KEY).unwrap_or(TOOLBAR);
    let several = selected.text.contains('\n');
    let [left, top] = place_toolbar(&lines, [x, y, x + w, y + h], size, selected.backward, several)?;
    let (p, t, _) = crate::hosts::kit(s);
    let button = row()
        .key(FILE_QUOTE_KEY)
        .role("button")
        .label(QUOTE)
        // Focus would let go of the selected text. The text's own menu has Quote too.
        .focusable(false)
        .grow(1.0)
        .items_center()
        .justify_center()
        .gap(6.0)
        .px(10.0)
        .py(4.0)
        .radius(RADII.pill)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .child(icon(&aiden_icons::QUOTE, 14.0).color(p.accent_text).a11y_hidden())
        .child(text(QUOTE).font(TextStyle { weight: 500.0, ..t.small }).color(p.text).nowrap())
        .on_press(|s: &mut App, tx: &mut Tx| {
            if let Some(selected) = quotable(s).cloned() {
                quote(s, &selected.path, &selected.text, tx);
            }
        });
    let bar = row()
        .key(FILE_QUOTE_TOOLBAR_KEY)
        .role("toolbar")
        .label("Quote selection")
        .absolute(left.round(), top.round())
        .min_w(TOOLBAR[0])
        .min_h(TOOLBAR[1])
        .padding(2.0)
        .items_center()
        .radius(RADII.pill)
        .fill(p.popover)
        .paint_order(TOOLBAR_PAINT_ORDER)
        .keeps_text_selection()
        .instant_changes()
        .child(button);
    Some(p.apply_shadows(bar, p.elevation.popover))
}

/// `computeQuoteToolbarPlacement`: above a selection of one line or one dragged backward, below a
/// longer one; on the other side when only that has room, and always inside `area` (left, top,
/// right, bottom). `None` when the selection is scrolled out of it.
fn place_toolbar(
    lines: &[[f32; 4]],
    [left, top, right, bottom]: [f32; 4],
    [width, height]: [f32; 2],
    backward: bool,
    several: bool,
) -> Option<[f32; 2]> {
    let mut drawn = lines.iter().filter(|[_, _, w, h]| *w > 0.0 || *h > 0.0);
    let &[x, y, w, h] = drawn.next()?;
    let [l, t, r, b] = drawn
        .fold([x, y, x + w, y + h], |[l, t, r, b], &[x, y, w, h]| [l.min(x), t.min(y), r.max(x + w), b.max(y + h)]);
    if r <= left || l >= right || b <= top || t >= bottom {
        return None;
    }
    let several = several || lines.len() > 1 || b - t > MULTI_LINE_HEIGHT;
    let (above, below) = (t - height - GAP, b + GAP);
    let (first, last) = (top + PADDING, bottom - height - PADDING);
    let (fits_above, fits_below) = (above >= first, below <= last);
    let goes_above = if backward || !several { fits_above || !fits_below } else { !fits_below && fits_above };
    let within = |at: f32, min: f32, max: f32| if max < min { min } else { at.clamp(min, max) };
    Some([
        within(f32::midpoint(l, r) - width / 2.0, left + PADDING, right - width - PADDING),
        within(if goes_above { above } else { below }, first, last),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: [f32; 4] = [0.0, 100.0, 500.0, 500.0];

    fn place(lines: &[[f32; 4]], backward: bool) -> Option<[f32; 2]> {
        place_toolbar(lines, AREA, TOOLBAR, backward, false)
    }

    /// The cases of `computeQuoteToolbarPlacement` in `selection-quote.test.ts`.
    #[test]
    fn the_quote_button_keeps_to_the_free_side_of_the_selection() {
        let line = |y: f32| [200.0, y, 100.0, 20.0];
        assert_eq!(place(&[line(300.0)], false), Some([207.0, 262.0]), "one line: above");
        assert_eq!(place(&[line(300.0), line(320.0)], false), Some([207.0, 348.0]), "several: below");
        assert_eq!(place(&[line(300.0), line(320.0)], true), Some([207.0, 262.0]), "backward: above");
        assert_eq!(place(&[line(110.0)], false), Some([207.0, 138.0]), "no room above");
        assert_eq!(place(&[line(440.0), line(460.0)], false), Some([207.0, 402.0]), "no room below");
        assert_eq!(place(&[[0.0, 300.0, 20.0, 20.0]], false), Some([8.0, 262.0]), "inside the left edge");
        assert_eq!(place(&[[480.0, 300.0, 20.0, 20.0]], false), Some([406.0, 262.0]), "inside the right edge");
        assert_eq!(place(&[line(60.0)], false), None, "scrolled out");
        assert_eq!(place(&[], false), None);
    }

    #[test]
    fn markdown_files_are_known_by_their_ending() {
        assert!(["a.md", "docs/B.MDX", "c.markdown"].iter().all(|path| is_markdown_path(path)));
        assert!(!["md", "a.md.txt", "a.mdown"].iter().any(|path| is_markdown_path(path)));
    }
}
