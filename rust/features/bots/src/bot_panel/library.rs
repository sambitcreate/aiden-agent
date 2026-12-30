//! The Bot panel's Library (`renderer/main/bots/bot-panel-files.tsx`): the Bot's files by when they
//! changed, with a search and a filter, and the file the person opened.

use aiden_icons::{Icon, lucide};
use aiden_shared::text_match::{MatchRange, match_segments};
use aiden_theme::generated::RADII;
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::{CLEAR, Tone};
use aiden_ui::typo::weight;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, GrowthSpec, Key, LiveRegion, TextStyle, Tx, col, el, icon, row, text};

use crate::bot_panel::{
    BotFilesState, BotLibraryFileKind, BotLibraryFilter, BotLibraryItem, BotLibrarySection, FileViewerState, FocusSwap,
    LIBRARY_HEADING_KEY, LIBRARY_LIST_KEY, LIBRARY_SEARCH_KEY, Load, classify_library_file, format_file_size,
    library_group_limit, library_visible_count,
};

/// The tallest an image preview gets.
const IMAGE_MAX_H: f32 = 420.0;
/// A longer file is drawn in blocks of this many lines, the ones near the view only.
const BLOCK_LINES: usize = 200;

const FILTERS: [(BotLibraryFilter, &str, &str); 3] = [
    (BotLibraryFilter::All, "all", "All"),
    (BotLibraryFilter::Media, "media", "Media"),
    (BotLibraryFilter::Files, "files", "Files"),
];

/// `BotPanelFiles` props.
pub struct BotLibraryProps<'a, S> {
    pub state: &'a BotFilesState,
    pub access: fn(&mut S) -> &mut BotFilesState,
    pub read: fn(&S) -> &BotFilesState,
    pub search_edit: fn(&mut S) -> &mut rune::TextEdit,
    pub search_focus: Focus<S>,
    /// When the person's day began, in milliseconds since the epoch.
    pub start_of_today: f64,
    /// The open image, once it is decoded.
    pub image: Option<&'a rune::Image>,
    /// "Show in Finder" on a Mac, "Show in folder" elsewhere.
    pub reveal_label: &'a str,
}

/// The key of a file's row.
pub fn library_row_key(path: &str) -> String {
    format!("library-file-{path}")
}

/// Moves focus where the last choice in the Library sends it, if anywhere: a file that opened or
/// closed takes its button away, and the view that replaces it takes the focus.
pub fn settle_library_focus(state: &mut BotFilesState, start_of_today: f64, tx: &mut Tx) {
    let target = match state.focus_after_swap_taken() {
        Some(FocusSwap::Heading) => Some(LIBRARY_HEADING_KEY.to_owned()),
        Some(FocusSwap::Row(path)) => {
            let shown = shown_items(state, start_of_today).any(|item| item == path);
            Some(if shown { library_row_key(&path) } else { LIBRARY_LIST_KEY.to_owned() })
        }
        None => state.focus_target.take(),
    };
    if let Some(key) = target {
        tx.focus_when_shown(key, false);
    }
}

fn shown_items(state: &BotFilesState, start_of_today: f64) -> impl Iterator<Item = String> {
    let sections = state.sections(start_of_today);
    let searching = !state.query().trim().is_empty();
    let paths: Vec<String> = sections
        .iter()
        .flat_map(|section| {
            let shown =
                library_visible_count(section.items.len(), state.expanded_buckets.contains(&section.id), searching);
            section.items.iter().take(shown).map(|item| item.entry.path.clone())
        })
        .collect();
    paths.into_iter()
}

/// `LibraryFileBadge`.
fn badge(kind: BotLibraryFileKind, p: &Pal) -> El {
    let (glyph, fill, ink): (&'static Icon, _, _) = match kind {
        BotLibraryFileKind::Media => (&lucide::IMAGE, p.status(Tone::Accent).surface, p.status(Tone::Accent).ink),
        BotLibraryFileKind::Archive => (&lucide::FILE_ARCHIVE, p.control, p.text2),
        BotLibraryFileKind::Spreadsheet => {
            (&lucide::FILE_SPREADSHEET, p.status(Tone::Green).surface, p.status(Tone::Green).ink)
        }
        BotLibraryFileKind::Code => {
            (&lucide::FILE_CODE_2, p.status(Tone::Warning).surface, p.status(Tone::Warning).ink)
        }
        BotLibraryFileKind::Document => (&lucide::FILE_TEXT, p.control, p.text),
        BotLibraryFileKind::File => (&lucide::FILE, p.control, p.text2),
    };
    el().size(28.0, 28.0)
        .radius(RADII.menu)
        .fill(fill)
        .items_center()
        .justify_center()
        .a11y_hidden()
        .child(icon(glyph, 16.0).color(ink))
}

/// `<MatchText>`: the matched letters stand out.
fn match_text(name: &str, ranges: &[MatchRange], font: TextStyle, p: &Pal) -> El {
    if ranges.is_empty() {
        return text(name.to_owned()).font(font).color(p.text).truncate().min_w(0.0);
    }
    let mut line = row().min_w(0.0).clip_rounded(0.0);
    for segment in match_segments(name, ranges) {
        let part = text(segment.text).font(font).nowrap();
        line = line.child(if segment.matched { part.role("mark").color(p.match_text) } else { part.color(p.text) });
    }
    line
}

fn loading(label: &str, p: &Pal) -> El {
    let line = || {
        row()
            .items_center()
            .gap(12.0)
            .py(4.0)
            .child(pulsing(el().size(28.0, 28.0).radius(RADII.menu).fill(p.control)))
            .child(pulsing(el().grow(1.0).h(12.0).radius(RADII.pill).fill(p.control)))
    };
    col()
        .key("library-loading")
        .role("status")
        .label(label.to_owned())
        .w_full()
        .gap(8.0)
        .padding(14.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(line())
        .child(line())
        .child(line())
}

fn alert(message: &str, action: Option<El>, p: &Pal, t: &Type) -> El {
    let red = p.status(Tone::Red);
    row()
        .role("alert")
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .padding(12.0)
        .radius(RADII.card)
        .fill(red.surface)
        .child(text(message.to_owned()).font(t.small).color(red.ink).wrap().grow(1.0).w(0.0).min_w(0.0))
        .children(action)
}

fn retry<S: 'static>(message: &str, on_retry: impl Fn(&mut S) + 'static, focus: &'static str, p: &Pal, t: &Type) -> El {
    let button = Button::new("library-retry", "Try again")
        .size(Size::Small)
        .variant(Variant::Filled)
        .icon(&lucide::ROTATE_CCW)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_retry(s);
            tx.focus_when_shown(focus, false);
        })
        .build(p, t);
    alert(message, Some(button), p, t)
}

/// `BotPanelFiles`.
pub fn bot_library<S: 'static>(props: BotLibraryProps<'_, S>, p: &Pal, t: &Type) -> El {
    match props.state.path.clone() {
        Some(path) => open_file(&props, &path, p, t),
        None => file_list(&props, p, t),
    }
}

fn reveal_button<S: 'static>(props: &BotLibraryProps<'_, S>, path: &str, variant: Variant, p: &Pal, t: &Type) -> El {
    let (access, path) = (props.access, path.to_owned());
    Button::new("library-reveal", props.reveal_label)
        .size(Size::Small)
        .variant(variant)
        .icon(&lucide::FOLDER_OPEN)
        .on_press(move |s: &mut S, _| access(s).reveal(&path))
        .build(p, t)
}

fn open_file<S: 'static>(props: &BotLibraryProps<'_, S>, path: &str, p: &Pal, t: &Type) -> El {
    let state = props.state;
    let access = props.access;
    let day = props.start_of_today;
    let name = path.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(path);
    let viewer = state.viewer.as_ref();
    let mut top = row().w_full().items_center().justify_between().gap(8.0).child(
        Button::new("library-all-files", "All files")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .icon(&lucide::CHEVRON_LEFT)
            .on_press(move |s: &mut S, tx| {
                let state = access(s);
                state.show_all_files();
                settle_library_focus(state, day, tx);
            })
            .build(p, t),
    );
    if viewer.is_some_and(|viewer| !matches!(viewer, FileViewerState::Unavailable { .. })) {
        top = top.child(reveal_button(props, path, Variant::Transparent, p, t));
    }
    let heading = el()
        .key(LIBRARY_HEADING_KEY)
        .role("heading")
        .level(2)
        .label(name.to_owned())
        .help(path.to_owned())
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .min_w(0.0)
        .px(4.0)
        .radius(RADII.control)
        .focus_default(p)
        .child(text(name.to_owned()).font(t.strong).color(p.text).truncate().min_w(0.0));
    let retry_file =
        |message: &str| retry(message, move |s: &mut S| access(s).retry_document(), LIBRARY_HEADING_KEY, p, t);
    let body = col()
        .key("library-file")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(top)
        .child(heading)
        .children(state.reveal_error.as_deref().map(|error| alert(error, None, p, t)));
    match viewer {
        None | Some(FileViewerState::Loading) => body.child(loading("Opening file", p)),
        Some(FileViewerState::Failed { message }) => body.child(retry_file(message)),
        Some(FileViewerState::Unavailable { message, .. }) => {
            let size = state.all_entries().iter().find(|entry| entry.path == path).and_then(|entry| entry.size);
            let words = col()
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .child(text(message.clone()).key("library-unavailable").font(t.regular).color(p.text).wrap())
                .children(format_file_size(size).map(|size| text(size).font(t.small).color(p.text2).mt(2.0)));
            body.child(
                col()
                    .w_full()
                    .items_start()
                    .gap(12.0)
                    .padding(16.0)
                    .radius(RADII.card)
                    .fill(p.well)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(12.0)
                            .child(badge(classify_library_file(name), p))
                            .child(words),
                    )
                    .child(reveal_button(props, path, Variant::Filled, p, t)),
            )
        }
        Some(FileViewerState::Image { refresh_error, preview }) => {
            let shown = props.image.and_then(|image| Some((image, image.size()?)));
            let picture = match shown {
                Some((image, size)) => {
                    let picture = el().pixels_fit(image.pixels(), rune::SurfaceFit::Fit);
                    image_preview(picture, size, &preview.path, p)
                }
                None => loading("Opening file", p),
            };
            body.children(refresh_error.as_deref().map(retry_file)).child(picture)
        }
        Some(FileViewerState::Text { refresh_error, document }) => {
            let contents = col()
                .key("library-contents")
                .role("region")
                .label(format!("Contents of {}", document.path))
                .w_full()
                .min_w(0.0)
                .padding(14.0)
                .radius(RADII.card)
                .fill(p.well)
                .child(file_text(&document.content, props.read, p, t));
            body.children(refresh_error.as_deref().map(retry_file)).child(contents)
        }
    }
}

fn file_text<S: 'static>(content: &str, read: fn(&S) -> &BotFilesState, p: &Pal, t: &Type) -> El {
    let (font, ink) = (TextStyle { size: t.small.size, line_height: t.small.line_height, ..t.code }, p.text);
    let lines = move |shown: &str| {
        text(shown.to_owned()).font(font).color(ink).wrap_anywhere().selectable(true).w_full().min_w(0.0)
    };
    let blocks = content.split('\n').count().div_ceil(BLOCK_LINES);
    if blocks <= 1 {
        return lines(content);
    }
    col().key("library-lines").w_full().min_w(0.0).growth(GrowthSpec::default()).whole_rows().virtual_rows(
        blocks,
        BLOCK_LINES as f32 * font.line_height,
        |_: &S, index| format!("library-lines-{index}").into(),
        move |s: &S, index| match &read(s).viewer {
            Some(FileViewerState::Text { document, .. }) => lines(block(&document.content, index)),
            _ => el(),
        },
    )
}

/// The lines of block `index`, without the line break that ends it.
fn block(content: &str, index: usize) -> &str {
    let mut breaks = content.match_indices('\n').map(|(at, _)| at);
    let start = match index * BLOCK_LINES {
        0 => 0,
        before => breaks.nth(before - 1).map_or(content.len(), |at| at + 1),
    };
    let end = breaks.nth(BLOCK_LINES - 1).unwrap_or(content.len());
    &content[start..end]
}

fn image_preview(picture: El, [w, h]: [u32; 2], path: &str, p: &Pal) -> El {
    let ratio = w.max(1) as f32 / h.max(1) as f32;
    row().w_full().justify_center().padding(12.0).radius(RADII.card).fill(p.well).child(
        picture
            .key("library-image")
            .role("img")
            .label(format!("Preview of {path}"))
            .grow(1.0)
            .min_w(0.0)
            .max_w((w as f32).min(IMAGE_MAX_H * ratio))
            .max_h(IMAGE_MAX_H)
            .aspect_fit(ratio)
            .radius(RADII.control),
    )
}

fn file_list<S: 'static>(props: &BotLibraryProps<'_, S>, p: &Pal, t: &Type) -> El {
    let state = props.state;
    let access = props.access;
    let mut body =
        col().key(LIBRARY_LIST_KEY).focusable(true).tab_index(-1).no_focus_ring().w_full().min_w(0.0).gap(16.0);
    if state.search_open {
        let day = props.start_of_today;
        let search = ListSearch {
            key: LIBRARY_SEARCH_KEY,
            noun: "library",
            placeholder: Some("Search library…"),
            aria_label: None,
            edit: &state.search_query_edit,
            access: props.search_edit,
            full_width: true,
            clearable: true,
            clear_label: Some("Clear search"),
            focus: Focus { focused: props.search_focus.focused, set: props.search_focus.set },
        };
        body = body.child(search.build(p, t).on_key_preview(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            let state = access(s);
            state.on_search_escape();
            settle_library_focus(state, day, tx);
            true
        }));
    }
    body = body.child(filters(state.filter, access, p, t)).child(
        // `sr-only`: one clipped point, so it is read out and never seen.
        el().absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0).child(
            text(state.announcement().to_owned())
                .key("library-announcement")
                .role("status")
                .font(t.small)
                .live_region(LiveRegion::Polite),
        ),
    );
    let retry_list = |message: &str| retry(message, move |s: &mut S| access(s).retry_list(), LIBRARY_LIST_KEY, p, t);
    match &state.index {
        Load::Loading => return body.child(loading("Loading files", p)),
        Load::Failed { message } => return body.child(retry_list(message)),
        Load::Ready { refresh_error, .. } => {
            body = body.children(refresh_error.as_deref().map(retry_list));
        }
    }
    let bot = &state.bot_name;
    if state.total_files() == 0 {
        let about = format!("When {bot} writes a list, a note, or saves media, it shows up here.");
        return body.child(empty("No files yet", about, p, t));
    }
    let sections = state.sections(props.start_of_today);
    let query = state.query().trim();
    if sections.is_empty() {
        let (title, about) = if !query.is_empty() {
            ("No matching files", format!("Nothing matches “{query}”."))
        } else if state.filter == BotLibraryFilter::Media {
            ("No media yet", format!("Images and videos {bot} saves will show up here."))
        } else {
            ("No files yet", format!("Documents and code {bot} writes will show up here."))
        };
        return body.child(empty(title, about, p, t));
    }
    let alone = sections.len() == 1;
    for section in sections.iter() {
        body = body.child(section_view(section, alone, props, p, t));
    }
    body
}

fn empty(title: &str, about: String, p: &Pal, t: &Type) -> El {
    el().key("library-empty").w_full().px(16.0).py(24.0).radius(RADII.card).fill(p.well).child(empty_state(
        title,
        Some(about),
        None,
        true,
        p,
        t,
    ))
}

fn filters<S: 'static>(current: BotLibraryFilter, access: fn(&mut S) -> &mut BotFilesState, p: &Pal, t: &Type) -> El {
    let font = TextStyle { weight: weight::MEDIUM, ..t.small };
    let mut group = row().key("library-filters").role("group").label("Filter library").items_center().gap(6.0);
    for (filter, id, label) in FILTERS {
        let selected = current == filter;
        let ink = if selected { p.popover } else { p.text2 };
        group = group.child(
            el().key(format!("library-filter-{id}"))
                .role("button")
                .label(label)
                .checked(selected)
                .focusable(true)
                .px(12.0)
                .py(4.0)
                .button_shape()
                .fill(if selected { p.text } else { p.control })
                .hover_fill(if selected { p.text.alpha(p.text.a * 0.9) } else { p.control_hover })
                .hover_group_pointer()
                .focus_default(p)
                .child(text(label).font(font).color(ink).group_color(if selected { p.popover } else { p.text }))
                .on_press(move |s: &mut S| access(s).set_filter(filter))
                .press_on_return(),
        );
    }
    group
}

fn section_view<S: 'static>(
    section: &BotLibrarySection,
    alone: bool,
    props: &BotLibraryProps<'_, S>,
    p: &Pal,
    t: &Type,
) -> El {
    let state = props.state;
    let access = props.access;
    let searching = !state.query().trim().is_empty();
    let expanded = state.expanded_buckets.contains(&section.id);
    let shown = library_visible_count(section.items.len(), expanded, searching);
    let id = section.label.to_ascii_lowercase().replace(' ', "-");
    let label = if alone { "Files".to_owned() } else { format!("{} files", section.label) };
    let line = || row().w_full().px(14.0).a11y_hidden().child(el().h(1.0).grow(1.0).fill(p.separator));
    let mut list = col().key(format!("library-list-{id}")).role("list").label(label).w_full().min_w(0.0);
    for (index, item) in section.items.iter().take(shown).enumerate() {
        if index > 0 {
            list = list.child(line());
        }
        list = list.child(file_row(item, access, props.start_of_today, p, t));
    }
    let mut card = col().w_full().min_w(0.0).radius(RADII.card).clip_rounded(RADII.card).fill(p.well).child(list);
    if section.items.len() > library_group_limit(searching) {
        let bucket = section.id;
        let more = if expanded { "Show less" } else { "Show more" };
        card = card.child(line()).child(
            row()
                .key(format!("library-more-{id}"))
                .role("button")
                .label(more)
                .focusable(true)
                .w_full()
                .justify_center()
                .py(10.0)
                .fill(CLEAR)
                .hover_fill(p.list_hover)
                .hover_group_pointer()
                .focus_fill(p.list_hover)
                .focus_inset(p)
                .child(
                    text(more).font(TextStyle { weight: weight::MEDIUM, ..t.small }).color(p.text2).group_color(p.text),
                )
                .on_press(move |s: &mut S| access(s).toggle_bucket(bucket))
                .press_on_return(),
        );
    }
    col()
        .key(format!("library-section-{id}"))
        .role("region")
        .label(section.label)
        .w_full()
        .min_w(0.0)
        .child(
            text(section.label)
                .role("heading")
                .level(2)
                .font(TextStyle { weight: weight::MEDIUM, ..t.small })
                .color(p.text2)
                .px(4.0)
                .mb(8.0),
        )
        .child(card)
}

fn file_row<S: 'static>(
    item: &BotLibraryItem,
    access: fn(&mut S) -> &mut BotFilesState,
    day: f64,
    p: &Pal,
    t: &Type,
) -> El {
    let path = item.entry.path.clone();
    let parent = item.show_parent_path.then(|| item.entry.parent_path.clone());
    let label = match &parent {
        Some(parent) => format!("{}, {parent}", item.display_name),
        None => item.display_name.clone(),
    };
    let words = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(match_text(&item.display_name, &item.ranges, t.regular, p))
        .children(parent.map(|parent| text(parent).font(t.small).color(p.text3).truncate().min_w(0.0).mt(2.0)));
    let row = row()
        .key(library_row_key(&path))
        .role("button")
        .label(label)
        .help(path.clone())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .px(14.0)
        .py(10.0)
        .hover_fill(p.list_hover)
        .focus_fill(p.list_hover)
        .focus_inset(p)
        .child(badge(item.kind, p))
        .child(words)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let state = access(s);
            state.open_file(&path);
            settle_library_focus(state, day, tx);
        })
        .press_on_return();
    el().role("listitem").w_full().min_w(0.0).child(row)
}
