//! `OutcomeShelf` (`renderer/components/outcome-shelf.tsx`): what a turn left behind, as a calm
//! strip of pills under the reply that opens into a row of cards. Every outcome with somewhere to
//! go is a button; a file Aiden cannot draw is a plain label.

use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{Attachment, AttachmentKind, GenerationTimeline};
use aiden_theme::generated::RADII;
use aiden_transcript_core::steps::summarize_activity;
use aiden_transcript_core::turn_outcomes::{TurnDiffFile, TurnOutcome};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, Icon, ScrollPos, SurfaceFit, TextStyle, Tx, col, el, icon, row, text};

use super::{OUTCOME_SHELF_KEY, WORK_TRACE_POPOVER_KEY};
use crate::attachments::{file_size, open_full_view, shows_inline};
use crate::host::{AttachmentImage, TranscriptHost};
use crate::strings::open_preview;
use crate::ui::{ExpandedImage, ExpandedImageItem, FullViewBody};

/// `stepBy(±220)`.
const SCROLL_STEP: f32 = 220.0;
/// The strip's bleed (`-mx-1.5 px-1.5 py-1.5`): room for the focus ring inside the scroll box.
const BLEED: f32 = 6.0;
/// `DEFAULT_FADE_PX` (`renderer/lib/use-horizontal-scroll-fade.ts:4`).
const STRIP_FADE: f32 = 16.0;
const CARD_WIDTH: f32 = 208.0;
const DIFF_CARD_WIDTH: f32 = 244.0;

/// Element key for the Details / Less toggle on card `card_id`.
#[must_use]
pub fn outcome_toggle_key(card_id: &str) -> String {
    format!("outcome-toggle-{card_id}")
}

/// Element key for the scrolling row of outcomes on card `card_id`.
#[must_use]
pub fn outcome_strip_key(card_id: &str) -> String {
    format!("outcome-strip-{card_id}")
}

/// What the shelf needs from its card.
pub(super) struct ShelfProps<'a> {
    pub card_id: &'a str,
    pub outcomes: &'a [TurnOutcome],
    pub timeline: Option<&'a GenerationTimeline>,
    /// The reply has steps, thinking or notes to inspect.
    pub inspectable: bool,
    /// The chat whose images this computer stores (`imageActions`).
    pub image_chat: Option<&'a str>,
    /// The key the reply's recording cards are drawn under.
    pub message_key: &'a str,
}

/// Where a press on an outcome goes.
#[derive(Clone)]
enum Open {
    WorkTrace { card_id: String },
    Review { paths: Vec<String> },
    Image(ExpandedImage),
    Recording { card_key: String },
    Artifacts,
    Subagent { run_id: String },
}

impl Open {
    fn run<H: TranscriptHost + 'static>(&self, h: &mut H, tx: &mut Tx) {
        match self {
            Self::WorkTrace { card_id } => {
                h.transcript_ui_mut().turn_deck.set_work_trace_open(Some(card_id.clone()));
                tx.focus(WORK_TRACE_POPOVER_KEY, true);
            }
            Self::Review { paths } => h.open_review_focus(paths.first().map(String::as_str), paths, tx),
            Self::Image(image) => open_full_view(h, image.clone()),
            Self::Recording { card_key } => {
                if h.reduced_motion() {
                    tx.instant();
                }
                tx.scroll_into_view(card_key.clone());
                // `container.querySelector("button, …")`: the card's first control.
                tx.focus(format!("{card_key}-reveal"), true);
            }
            Self::Artifacts => h.open_artifacts(tx),
            Self::Subagent { run_id } => h.open_subagent(run_id, tx),
        }
    }
}

/// One outcome as both states of the shelf draw it.
struct Item {
    key: String,
    open: Option<Open>,
    face: Face,
}

enum Face {
    Issue { label: String },
    Diff { files: Vec<TurnDiffFile>, additions: u32, deletions: u32 },
    Picture { name: String, image: Option<rune::Image> },
    File { name: String, size: f64, image: bool },
    Recording { duration: Option<String> },
    Artifact { title: String },
    Subagent { label: String, waiting: usize },
    Check { title: String, duration: Option<String> },
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(path)
}

/// `formatDurationShort`.
fn duration_short(ms: Option<f64>) -> Option<String> {
    let ms = ms.filter(|ms| ms.is_finite() && *ms >= 0.0)?;
    let seconds = ms / 1000.0;
    Some(if ms < 1000.0 {
        format!("{}ms", ms.round())
    } else if seconds < 10.0 {
        format!("{seconds:.1}s")
    } else {
        format!("{}s", seconds.round())
    })
}

/// How many of a diff's five blocks are green and red (`DiffProportionBar`).
fn proportion_blocks(additions: u32, deletions: u32) -> Option<(usize, usize)> {
    let total = f64::from(additions) + f64::from(deletions);
    if total <= 0.0 {
        return None;
    }
    let share = |lines: u32| if lines == 0 { 0 } else { ((f64::from(lines) / total * 5.0).round() as usize).max(1) };
    let green = share(additions).min(if deletions > 0 { 4 } else { 5 });
    Some((green, share(deletions).min(5 - green)))
}

fn items<H: TranscriptHost + 'static>(host: &H, props: &ShelfProps<'_>) -> Vec<Item> {
    let card_id = props.card_id;
    let trace = || props.inspectable.then(|| Open::WorkTrace { card_id: card_id.to_owned() });
    let picture = |attachment: &Attachment| {
        if shows_inline(attachment) { host.attachment_image(attachment) } else { AttachmentImage::Failed }
    };
    // Every picture that can be drawn, so the full view steps through them.
    let gallery: Vec<ExpandedImageItem> = props
        .outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            TurnOutcome::Image { attachment, .. } => match picture(attachment) {
                AttachmentImage::Ready(image) => Some(ExpandedImageItem {
                    attachment_id: attachment.id.clone(),
                    name: attachment.name.as_str().to_owned(),
                    size: attachment.size,
                    body: FullViewBody::Image(image),
                }),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let file = |attachment: &Attachment| Face::File {
        name: attachment.name.as_str().to_owned(),
        size: attachment.size,
        image: attachment.kind == AttachmentKind::Image,
    };
    let item =
        |kind: &str, index: usize, open, face| Item { key: format!("outcome-{kind}-{card_id}-{index}"), open, face };
    props
        .outcomes
        .iter()
        .enumerate()
        .map(|(index, outcome)| match outcome {
            TurnOutcome::Issue { label, .. } => item("issue", index, trace(), Face::Issue { label: label.clone() }),
            TurnOutcome::Diff { files, total_additions, total_deletions } => item(
                "diff",
                index,
                Some(Open::Review { paths: files.iter().map(|file| file.path.clone()).collect() }),
                Face::Diff { files: files.clone(), additions: *total_additions, deletions: *total_deletions },
            ),
            TurnOutcome::Image { attachment, .. } => match picture(attachment) {
                AttachmentImage::Failed => item("file", index, None, file(attachment)),
                AttachmentImage::Pending => {
                    item("image", index, None, Face::Picture { name: attachment.name.as_str().to_owned(), image: None })
                }
                AttachmentImage::Ready(image) => {
                    let chat = props.image_chat.map(str::to_owned);
                    let full = ExpandedImage::from_gallery(chat, gallery.clone(), &attachment.id);
                    let face = Face::Picture { name: attachment.name.as_str().to_owned(), image: Some(image) };
                    item("image", index, full.map(Open::Image), face)
                }
            },
            TurnOutcome::File { attachment } => item("file", index, None, file(attachment)),
            TurnOutcome::Recording { duration_ms, step_id, .. } => item(
                "recording",
                index,
                Some(Open::Recording { card_key: format!("{}-recording-{step_id}", props.message_key) }),
                Face::Recording { duration: duration_short(*duration_ms) },
            ),
            TurnOutcome::Artifact { title, .. } => {
                item("artifact", index, Some(Open::Artifacts), Face::Artifact { title: title.clone() })
            }
            TurnOutcome::Subagent { label, run_ids, needs_attention, .. } => {
                let open = run_ids.first().map(|run_id| Open::Subagent { run_id: run_id.clone() });
                let face = Face::Subagent { label: label.clone(), waiting: *needs_attention };
                item("subagent", index, open.or_else(trace), face)
            }
            TurnOutcome::Check { title, duration_ms, .. } => {
                let face = Face::Check { title: title.clone(), duration: duration_short(*duration_ms) };
                item("check", index, trace(), face)
            }
        })
        .collect()
}

/// Makes `el` a button named `label` that goes where `open` says; without one it stays a label.
fn pressable<H: TranscriptHost + 'static>(el: El, label: String, open: Option<Open>, p: &Pal) -> El {
    match open {
        Some(open) => el
            .role("button")
            .label(label)
            .focusable(true)
            .press_on_return()
            .focus_default(p)
            .on_press(move |h: &mut H, tx: &mut Tx| open.run(h, tx)),
        None => el,
    }
}

/// `min-h-7 gap-1.5 px-2.5 py-1 text-small`: one pill of the strip.
struct Pill {
    glyph: &'static Icon,
    glyph_ink: rune::Color,
    label: String,
    max_width: Option<f32>,
    help: Option<String>,
    warning: bool,
    /// `font-medium text-primary`: the diff pill reads first.
    strong: bool,
}

impl Pill {
    fn build<H: TranscriptHost + 'static>(self, key: String, open: Option<Open>, p: &Pal, t: &Type) -> El {
        let warning = p.status(Tone::Warning);
        let ink = match (self.warning, self.strong) {
            (true, _) => warning.ink,
            (_, true) => p.text,
            _ => p.text2,
        };
        let medium = TextStyle { weight: t.small_strong.weight, ..t.small };
        let mut label = text(self.label.clone())
            .font(if self.warning || self.strong { medium } else { t.small })
            .color(ink)
            .nowrap();
        if let Some(width) = self.max_width {
            label = label.truncate().max_w(width);
        }
        let mut pill = row().key(key).min_h(28.0).items_center().gap(6.0).px(10.0).py(4.0).fill(if self.warning {
            warning.surface
        } else {
            p.control
        });
        if open.is_some() {
            pill = pill.button_shape();
            if !self.warning {
                label = label.group_color(p.text);
                pill = pill.hover_group().hover_fill(p.control_hover).press_fill(p.control_active);
            }
        } else {
            pill = pill.radius(RADII.control);
        }
        pill = pill.child(icon(self.glyph, 14.0).color(self.glyph_ink).a11y_hidden()).child(label);
        if let Some(help) = self.help {
            pill = pill.help(help);
        }
        pressable::<H>(pill, self.label, open, p)
    }
}

/// `<img className="block size-full object-cover">` in its button.
fn picture<H: TranscriptHost + 'static>(
    key: String,
    name: &str,
    image: Option<rune::Image>,
    size: (f32, f32),
    open: Option<Open>,
    p: &Pal,
) -> El {
    let mut frame = row().key(key).w(size.0).h(size.1).fill(p.control).help(name.to_owned());
    frame = if size.1 > 80.0 { frame.radius(RADII.card) } else { frame.button_shape() };
    if let Some(image) = image {
        frame = frame.pixels_fit(image.pixels(), SurfaceFit::Fill);
    }
    pressable::<H>(frame, open_preview(name), open, p)
}

fn pill<H: TranscriptHost + 'static>(item: Item, p: &Pal, t: &Type) -> El {
    let plain = |glyph, glyph_ink, label: String| Pill {
        glyph,
        glyph_ink,
        label,
        max_width: None,
        help: None,
        warning: false,
        strong: false,
    };
    let green = p.support[1].fill;
    let pill = match item.face {
        Face::Picture { name, image } => {
            return picture::<H>(item.key, &name, image, (64.0, 44.0), item.open, p);
        }
        Face::Issue { label } => {
            Pill { warning: true, ..plain(&lucide::TRIANGLE_ALERT, p.status(Tone::Warning).ink, label) }
        }
        Face::Diff { files, .. } => {
            let (label, help) = match files.as_slice() {
                [only] => (basename(&only.path).to_owned(), format!("{} \u{2014} Open Changes in sidebar", only.path)),
                _ => (format!("{} files", files.len()), "Open Changes in sidebar".to_owned()),
            };
            let base = plain(&lucide::GIT_COMPARE_ARROWS, p.accent_text, label);
            Pill { strong: true, max_width: Some(176.0), help: Some(help), ..base }
        }
        Face::File { name, image, .. } => {
            let glyph = if image { &lucide::FILE_IMAGE } else { &lucide::FILE_TEXT };
            Pill { max_width: Some(160.0), help: Some(name.clone()), ..plain(glyph, p.text3, name) }
        }
        Face::Recording { .. } => plain(&lucide::VIDEO, p.text2, "Recording".to_owned()),
        Face::Artifact { title } => {
            let base = plain(&lucide::LAYOUT_DASHBOARD, p.accent_text, title.clone());
            Pill { max_width: Some(160.0), help: Some(title), ..base }
        }
        Face::Subagent { label, waiting } => {
            let warning = waiting > 0;
            let label = if warning { format!("{waiting} needs you") } else { label };
            let ink = if warning { p.status(Tone::Warning).ink } else { p.text2 };
            let base = plain(&lucide::USERS, ink, label.clone());
            Pill { max_width: Some(144.0), help: Some(label), warning, ..base }
        }
        Face::Check { title, .. } => Pill { help: Some(title), ..plain(&lucide::CHECK, green, "Checks".to_owned()) },
    };
    pill.build::<H>(item.key, item.open, p, t)
}

/// A card's title row: its glyph, bare or on a tinted tile, then the name.
fn card_title(glyph: &'static Icon, tone: Option<Tone>, ink: rune::Color, title: &str, p: &Pal, t: &Type) -> El {
    let mark = match tone {
        Some(tone) => {
            let status = p.status(tone);
            row()
                .size(24.0, 24.0)
                .items_center()
                .justify_center()
                .radius(RADII.menu)
                .fill(status.surface)
                .child(icon(glyph, 14.0).color(status.ink).a11y_hidden())
        }
        None => icon(glyph, 16.0).color(ink).a11y_hidden(),
    };
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(mark)
        .child(text(title.to_owned()).font(t.small_strong).color(p.text).truncate().min_w(0.0).help(title.to_owned()))
}

fn diff_card(files: &[TurnDiffFile], additions: u32, deletions: u32, p: &Pal, t: &Type) -> (Vec<El>, String) {
    let mono = TextStyle { size: t.mini.size, line_height: t.mini.line_height, ..t.code };
    let (headline, subtitle) = match files {
        [only] => (basename(&only.path).to_owned(), only.path.clone()),
        _ => {
            let names: Vec<&str> = files.iter().take(2).map(|file| basename(&file.path)).collect();
            let more = if files.len() > 2 { format!(" +{}", files.len() - 2) } else { String::new() };
            (format!("{} files changed", files.len()), format!("{}{more}", names.join(", ")))
        }
    };
    let [red, green, _] = &p.support;
    let counted = format!("{additions} additions, {deletions} deletions");
    let figures = TextStyle { weight: t.small_strong.weight, ..mono };
    let mut counts = row()
        .items_center()
        .gap(6.0)
        .child(text(format!("+{additions}")).font(figures).color(green.fill))
        .child(text(format!("\u{2212}{deletions}")).font(figures).color(red.fill));
    if let Some((greens, reds)) = proportion_blocks(additions, deletions) {
        let block = |index: usize| match index {
            i if i < greens => green.fill,
            i if i < greens + reds => red.fill,
            _ => p.control_hover,
        };
        counts = counts.child(
            row()
                .items_center()
                .gap(2.0)
                .a11y_hidden()
                .children((0..5).map(|index| el().size(6.0, 6.0).radius(2.0).fill(block(index)))),
        );
    }
    let label = format!("{headline} {subtitle} {counted} Review");
    let title = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .items_center()
                .gap(6.0)
                .child(icon(&lucide::GIT_COMPARE_ARROWS, 14.0).color(p.accent_text).a11y_hidden())
                .child(text(headline.clone()).font(t.small_strong).color(p.text).truncate().min_w(0.0).help(headline)),
        )
        .child(icon(&lucide::PANEL_RIGHT_OPEN, 14.0).color(p.text3).group_color(p.text).a11y_hidden());
    let parts = vec![
        title,
        text(subtitle.clone()).font(mono).color(p.text3).truncate().help(subtitle),
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(counts)
            .child(text("Review").font(t.mini).color(p.text3).group_color(p.text)),
    ];
    (parts, label)
}

fn card<H: TranscriptHost + 'static>(item: Item, media_only: bool, p: &Pal, t: &Type) -> El {
    let warning = p.status(Tone::Warning);
    let mono = TextStyle { size: t.mini.size, line_height: t.mini.line_height, ..t.code };
    let mut width = CARD_WIDTH;
    let mut alert = false;
    let caption = |line: &str, font: TextStyle, ink| text(line.to_owned()).font(font).color(ink);
    // The title row, the quiet line under it, and the name a press on the card has.
    let titled = |title: El, name: &str, line: &str, font, ink| {
        (vec![title, caption(line, font, ink)], format!("{name} {line}"))
    };
    let (parts, label) = match &item.face {
        Face::Picture { name, image } => {
            let size = if media_only { (172.0, 120.0) } else { (120.0, 84.0) };
            return picture::<H>(item.key, name, image.clone(), size, item.open, p);
        }
        Face::Issue { label } => {
            alert = true;
            let title = row()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(icon(&lucide::TRIANGLE_ALERT, 16.0).color(warning.ink).a11y_hidden())
                .child(text(label.clone()).font(t.small_strong).color(warning.ink).truncate());
            titled(title, label, "Inspect work trace", t.mini, p.text2)
        }
        Face::Diff { files, additions, deletions } => {
            width = DIFF_CARD_WIDTH;
            diff_card(files, *additions, *deletions, p, t)
        }
        Face::File { name, size, image } => {
            let glyph = if *image { &lucide::FILE_IMAGE } else { &lucide::FILE_TEXT };
            let line = if size.is_finite() && *size >= 0.0 {
                file_size(*size)
            } else if *image {
                "Image attachment".to_owned()
            } else {
                "Attachment".to_owned()
            };
            titled(card_title(glyph, None, p.text3, name, p, t), name, &line, t.mini, p.text3)
        }
        Face::Recording { duration } => {
            let line = duration.as_ref().map_or_else(|| "Open clip".to_owned(), |d| format!("{d} · Open clip"));
            let title = card_title(&lucide::VIDEO, Some(Tone::Accent), p.text3, "Browser recording", p, t);
            titled(title, "Browser recording", &line, mono, p.text3)
        }
        Face::Artifact { title } => titled(
            card_title(&lucide::LAYOUT_DASHBOARD, Some(Tone::Accent), p.text3, title, p, t),
            title,
            "Workspace artifact",
            t.mini,
            p.text3,
        ),
        Face::Subagent { label, waiting } => {
            let (tone, line, ink) = if *waiting > 0 {
                (Tone::Warning, format!("{waiting} waiting on you"), warning.ink)
            } else {
                (Tone::Accent, "Open in sidebar".to_owned(), p.text3)
            };
            titled(card_title(&lucide::USERS, Some(tone), p.text3, label, p, t), label, &line, t.mini, ink)
        }
        Face::Check { title, duration } => {
            let line = duration.as_ref().map_or_else(|| "Passed".to_owned(), |d| format!("Passed · {d}"));
            titled(card_title(&lucide::CHECK, Some(Tone::Green), p.text3, title, p, t), title, &line, mono, p.text3)
        }
    };
    let mut body = col()
        .key(item.key)
        .w(width)
        .min_h(if media_only { 120.0 } else { 84.0 })
        .justify_between()
        .gap(4.0)
        .padding(10.0)
        .radius(RADII.card)
        .fill(if alert { warning.surface } else { p.well })
        .children(parts);
    if item.open.is_some() && !alert {
        body = body.hover_group().hover_fill(p.list_hover).press_fill(p.list_selection);
    }
    pressable::<H>(body, label, item.open, p)
}

/// Watches the strip: how far it can scroll each way decides which scroll buttons show.
fn track_scroll<H: TranscriptHost + 'static>(strip: El) -> El {
    strip.on_scroll_offset_state(|h: &mut H, at: ScrollPos, tx: &mut Tx| {
        let deck = &mut h.transcript_ui_mut().turn_deck;
        let edges = (at.offset[0] > 1.0, at.offset[0] < at.max[0] - 1.0);
        deck.shelf_offset = at.offset[0];
        if deck.shelf_edges == edges {
            tx.live_only();
        } else {
            deck.shelf_edges = edges;
        }
    })
}

/// `Scroll outcomes left` / `right`: over the strip's edge, shown on hover or focus.
fn scroll_button<H: TranscriptHost + 'static>(card_id: &str, right: bool, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let (side, glyph) = if right { ("right", &lucide::CHEVRON_RIGHT) } else { ("left", &lucide::CHEVRON_LEFT) };
    let strip = outcome_strip_key(card_id);
    let button = Button::<H>::new(format!("outcome-scroll-{side}-{card_id}"), format!("Scroll outcomes {side}"))
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .reduced(theme.reduced_motion)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            if h.reduced_motion() {
                tx.instant();
            }
            let from = h.transcript_ui().turn_deck.shelf_offset;
            tx.scroll_to_x(strip.clone(), (from + if right { SCROLL_STEP } else { -SCROLL_STEP }).max(0.0));
        })
        .build(p, t)
        .fill(p.popover)
        .hover_fill(p.popover)
        .press_fill(p.popover)
        .group_opacity(0.0, 1.0);
    let (left, right) = if right { (None, Some(0.0)) } else { (Some(0.0), None) };
    row().pin(left, Some(0.0), right, Some(0.0)).items_center().child(p.apply_shadows(button, p.elevation.popover))
}

fn toggle<H: TranscriptHost + 'static>(card_id: &str, expanded: bool, theme: &MarkdownTheme) -> El {
    let id = card_id.to_owned();
    let (label, glyph) = if expanded { ("Less", &lucide::CHEVRON_UP) } else { ("Details", &lucide::CHEVRON_DOWN) };
    Button::<H>::new(outcome_toggle_key(card_id), label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .trailing_icon(glyph)
        .tint(theme.pal.text3)
        .reduced(theme.reduced_motion)
        .on_press(move |h: &mut H, _| {
            let open = &mut h.transcript_ui_mut().turn_deck.outcome_shelf_expanded;
            if !open.remove(&id) {
                open.insert(id.clone());
            }
        })
        .build(&theme.pal, &theme.ty)
        .expanded(expanded)
}

/// The shelf under a reply; `None` when the turn left nothing behind.
pub(super) fn view<H: TranscriptHost + 'static>(host: &H, props: &ShelfProps<'_>, theme: &MarkdownTheme) -> Option<El> {
    if props.outcomes.is_empty() {
        return None;
    }
    let (p, t) = (&theme.pal, &theme.ty);
    let card_id = props.card_id;
    let deck = &host.transcript_ui().turn_deck;
    let expanded = deck.outcome_shelf_expanded.contains(card_id);
    let items = items(host, props);
    let shelf = col().key(format!("{OUTCOME_SHELF_KEY}-{card_id}")).w_full().min_w(0.0);
    let strip = |gap: f32| {
        let strip = row().key(outcome_strip_key(card_id)).min_w(0.0).mx(-BLEED).px(BLEED).py(BLEED).gap(gap).scroll_x();
        track_scroll::<H>(p.apply_scroll_edge_fade(strip, STRIP_FADE))
    };
    if !expanded {
        let strip = strip(6.0).grow(1.0).items_center().children(items.into_iter().map(|item| pill::<H>(item, p, t)));
        let line = row().w_full().min_w(0.0).items_center().gap(6.0).pt(4.0).child(strip);
        return Some(shelf.child(line.child(toggle::<H>(card_id, false, theme))));
    }

    let media_only = items.iter().all(|item| matches!(item.face, Face::Picture { .. }));
    let summary = props.timeline.filter(|tl| !tl.steps.is_empty()).map(summarize_activity);
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(2.0)
        .child(text(summary.unwrap_or_else(|| "Outcomes".to_owned())).font(t.mini).color(p.text3).truncate().min_w(0.0))
        .child(toggle::<H>(card_id, true, theme));
    let (start, end) = deck.shelf_edges;
    let strip = strip(8.0).items_stretch().children(items.into_iter().map(|item| card::<H>(item, media_only, p, t)));
    let mut stage = col().w_full().min_w(0.0).hover_group().child(strip);
    if start {
        stage = stage.child(scroll_button::<H>(card_id, false, theme));
    }
    if end {
        stage = stage.child(scroll_button::<H>(card_id, true, theme));
    }
    // The wheel over the strip moves the strip; the deck's own steps start outside it.
    Some(shelf.pt(6.0).gap(4.0).child(header).child(stage))
}

#[cfg(test)]
mod tests {
    use super::{basename, duration_short, proportion_blocks};

    #[test]
    fn a_diff_bar_always_shows_both_sides_of_a_mixed_change() {
        assert_eq!(proportion_blocks(0, 0), None);
        assert_eq!(proportion_blocks(5, 0), Some((5, 0)));
        assert_eq!(proportion_blocks(0, 3), Some((0, 5)));
        assert_eq!(proportion_blocks(500, 1), Some((4, 1)));
        assert_eq!(proportion_blocks(1, 500), Some((1, 4)));
        assert_eq!(proportion_blocks(5, 2), Some((4, 1)));
    }

    #[test]
    fn short_durations_and_names_read_as_main_writes_them() {
        assert_eq!(duration_short(Some(250.0)).as_deref(), Some("250ms"));
        assert_eq!(duration_short(Some(4_200.0)).as_deref(), Some("4.2s"));
        assert_eq!(duration_short(Some(61_400.0)).as_deref(), Some("61s"));
        assert_eq!(duration_short(None), None);
        assert_eq!(basename("src/app.rs"), "app.rs");
        assert_eq!(basename("app.rs"), "app.rs");
    }
}
