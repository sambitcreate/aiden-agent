//! What the Properties tab changes on the selected item (`FrameProperties`): its place, size,
//! corners, colours, stroke, page width, PDF and layout guide.

use std::rc::Rc;

use aiden_design_core::schema::{
    DESIGN_WIDTHS, DesignCanvasLimits, DesignColor, DesignFrame, DesignFrameKind, DesignGuide, DesignPaper,
    DesignPrintMode, DesignShapeKind, can_design_guide, design_min_box, is_design_line, is_design_printable,
};
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::controls::{Choice, segmented_whole};
use aiden_ui::components::field::{SelectSize, select_trigger_with_mark};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, color_swatch};
use aiden_ui::{Motion, Pal, Type};
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, col, row, text};

use super::menu_button::{MenuChoose, menu_button};
use super::side_panel::{
    DesignSidePanelHooks, DesignSidePanelState, SIDE_PANEL_HEIGHT_KEY, SIDE_PANEL_WIDTH_KEY, SIDE_PANEL_X_KEY,
    SIDE_PANEL_Y_KEY, panel_section,
};
use super::styled_input_with_key;
use crate::canvas_shell::drawn_nodes::{design_color, design_fill};
use crate::canvas_shell::format_bar::COLOR_NAMES;

/// Key of the Radius field.
pub const SIDE_PANEL_RADIUS_KEY: &str = "design-side-panel-radius";
/// Key of the Stroke width field.
pub const SIDE_PANEL_STROKE_KEY: &str = "design-side-panel-stroke-width";
/// Key of the Fill or Background colour select.
pub const SIDE_PANEL_FILL_KEY: &str = "design-side-panel-fill";
/// Key of the Outline or Colour select.
pub const SIDE_PANEL_COLOR_KEY: &str = "design-side-panel-color";
/// Key of the Layout guide select.
pub const SIDE_PANEL_GUIDE_KEY: &str = "design-side-panel-guide";

const DEFAULT_DESIGN_WIDTH: u32 = 1280;
const NONE: &str = "none";

/// One change to the selected item.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignItemEdit {
    MoveTo { x: f64, y: f64 },
    ResizeTo { w: f64, h: f64 },
    Radius(f64),
    StrokeWidth(f64),
    Fill(Option<DesignColor>),
    Color(Option<DesignColor>),
    Guide(Option<DesignGuide>),
    DesignWidth(u32),
    Paper(DesignPaper),
    PrintMode(DesignPrintMode),
    Title(String),
    Hidden(bool),
    Locked(bool),
}

impl DesignItemEdit {
    /// Writes a change that only touches the item's own fields. Moves and resizes do nothing here:
    /// they go through the canvas, which carries groups and connectors along.
    pub fn apply(&self, frame: &mut DesignFrame) {
        match self {
            Self::MoveTo { .. } | Self::ResizeTo { .. } => {}
            Self::Radius(radius) => frame.radius = Some(*radius),
            Self::StrokeWidth(width) => frame.stroke_width = Some(*width),
            Self::Fill(fill) => frame.fill = *fill,
            Self::Color(color) => frame.color = *color,
            Self::Guide(guide) => frame.guide = *guide,
            Self::DesignWidth(width) => {
                // The page keeps its scale on the canvas, so a phone width makes a narrower frame.
                let from = frame.design_width.unwrap_or(DEFAULT_DESIGN_WIDTH);
                let scaled = (frame.w * f64::from(*width) / f64::from(from)).round();
                frame.w = scaled.max(DesignCanvasLimits::MIN_SIZE);
                frame.design_width = Some(*width);
            }
            Self::Paper(paper) => frame.paper = (*paper == DesignPaper::A4).then_some(*paper),
            Self::PrintMode(mode) => frame.print_mode = (*mode == DesignPrintMode::Fixed).then_some(*mode),
            Self::Title(title) => frame.title.clone_from(title),
            Self::Hidden(hidden) => frame.hidden = hidden.then_some(true),
            Self::Locked(locked) => frame.locked = locked.then_some(true),
        }
    }
}

/// A numeric field of the Properties tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemNumber {
    X,
    Y,
    Width,
    Height,
    Radius,
    StrokeWidth,
}

impl ItemNumber {
    pub(crate) const ALL: [Self; 6] = [Self::X, Self::Y, Self::Width, Self::Height, Self::Radius, Self::StrokeWidth];

    const fn key(self) -> &'static str {
        match self {
            Self::X => SIDE_PANEL_X_KEY,
            Self::Y => SIDE_PANEL_Y_KEY,
            Self::Width => SIDE_PANEL_WIDTH_KEY,
            Self::Height => SIDE_PANEL_HEIGHT_KEY,
            Self::Radius => SIDE_PANEL_RADIUS_KEY,
            Self::StrokeWidth => SIDE_PANEL_STROKE_KEY,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Y => "Y",
            Self::Width => "Width",
            Self::Height => "Height",
            Self::Radius => "Radius",
            Self::StrokeWidth => "Stroke width",
        }
    }

    /// What the item has now.
    #[must_use]
    pub fn value(self, frame: &DesignFrame) -> f64 {
        match self {
            Self::X => frame.x,
            Self::Y => frame.y,
            Self::Width => frame.w,
            Self::Height => frame.h,
            Self::Radius => frame.radius.unwrap_or(if frame.kind == DesignFrameKind::Frame { 4.0 } else { 8.0 }),
            Self::StrokeWidth => frame.stroke_width.unwrap_or(2.0),
        }
    }

    fn clamp(self, frame: &DesignFrame, value: f64) -> f64 {
        let (min_w, min_h) = design_min_box(frame.kind);
        match self {
            Self::X | Self::Y => value,
            Self::Width => value.max(min_w),
            Self::Height => value.max(min_h),
            Self::Radius => value.clamp(0.0, DesignCanvasLimits::MAX_RADIUS),
            Self::StrokeWidth => {
                value.clamp(DesignCanvasLimits::MIN_STROKE_WIDTH, DesignCanvasLimits::MAX_STROKE_WIDTH)
            }
        }
    }

    fn edit(self, frame: &DesignFrame, value: f64) -> DesignItemEdit {
        match self {
            Self::X => DesignItemEdit::MoveTo { x: value, y: frame.y },
            Self::Y => DesignItemEdit::MoveTo { x: frame.x, y: value },
            Self::Width => DesignItemEdit::ResizeTo { w: value, h: frame.h },
            Self::Height => DesignItemEdit::ResizeTo { w: frame.w, h: value },
            Self::Radius => DesignItemEdit::Radius(value),
            Self::StrokeWidth => DesignItemEdit::StrokeWidth(value),
        }
    }
}

fn shown_number(value: f64) -> String {
    format!("{}", (value + 0.5).floor() as i64)
}

impl DesignSidePanelState {
    /// A numeric field's draft.
    #[must_use]
    pub fn number_draft(&self, field: ItemNumber) -> &TextEdit {
        match field {
            ItemNumber::X => &self.x_draft,
            ItemNumber::Y => &self.y_draft,
            ItemNumber::Width => &self.w_draft,
            ItemNumber::Height => &self.h_draft,
            ItemNumber::Radius => &self.radius_draft,
            ItemNumber::StrokeWidth => &self.stroke_draft,
        }
    }

    fn number_draft_mut(&mut self, field: ItemNumber) -> &mut TextEdit {
        match field {
            ItemNumber::X => &mut self.x_draft,
            ItemNumber::Y => &mut self.y_draft,
            ItemNumber::Width => &mut self.w_draft,
            ItemNumber::Height => &mut self.h_draft,
            ItemNumber::Radius => &mut self.radius_draft,
            ItemNumber::StrokeWidth => &mut self.stroke_draft,
        }
    }

    fn number_focus_mut(&mut self, field: ItemNumber) -> &mut bool {
        match field {
            ItemNumber::X => &mut self.x_focused,
            ItemNumber::Y => &mut self.y_focused,
            ItemNumber::Width => &mut self.w_focused,
            ItemNumber::Height => &mut self.h_focused,
            ItemNumber::Radius => &mut self.radius_focused,
            ItemNumber::StrokeWidth => &mut self.stroke_focused,
        }
    }

    /// Shows the item's own values, except in a field being typed into.
    pub(crate) fn sync_number_drafts(&mut self, frame: &DesignFrame, keep_typing: bool) {
        for field in ItemNumber::ALL {
            if keep_typing && *self.number_focus_mut(field) {
                continue;
            }
            let shown = shown_number(field.value(frame));
            let draft = self.number_draft_mut(field);
            if draft.text != shown {
                *draft = TextEdit::new(shown);
            }
        }
    }

    /// Takes a numeric field's draft: the item and the change, or nothing when it reads the same or
    /// isn't a number, which puts the item's own value back.
    pub fn commit_number(&mut self, field: ItemNumber) -> Option<(String, DesignItemEdit)> {
        let selected = self.selected_frames();
        let [only] = selected.as_slice() else {
            return None;
        };
        if only.locked == Some(true) {
            return None;
        }
        let now = field.value(only);
        let typed = self.number_draft(field).text.trim().parse::<f64>().ok().filter(|value| value.is_finite());
        let next = typed.map(|value| (field.clamp(only, value) + 0.5).floor());
        *self.number_draft_mut(field) = TextEdit::new(shown_number(next.unwrap_or(now)));
        let next = next.filter(|next| shown_number(*next) != shown_number(now))?;
        Some((only.id.clone(), field.edit(only, next)))
    }
}

fn number_field<S: 'static>(
    st: &DesignSidePanelState,
    hooks: &DesignSidePanelHooks<S>,
    field: ItemNumber,
    locked: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let (state_mut, on_item) = (hooks.state_mut, hooks.on_item);
    let commit = move |s: &mut S| {
        if let Some((id, edit)) = state_mut(s).commit_number(field) {
            on_item(s, id, edit);
        }
    };
    let focused = match field {
        ItemNumber::X => st.x_focused,
        ItemNumber::Y => st.y_focused,
        ItemNumber::Width => st.w_focused,
        ItemNumber::Height => st.h_focused,
        ItemNumber::Radius => st.radius_focused,
        ItemNumber::StrokeWidth => st.stroke_focused,
    };
    let input = styled_input_with_key::<S>(
        field.key(),
        field.label(),
        None,
        st.number_draft(field),
        "",
        focused,
        locked,
        move |s: &mut S| state_mut(s).number_draft_mut(field),
        move |s: &mut S, on: bool, _| {
            *state_mut(s).number_focus_mut(field) = on;
            if !on {
                commit(s);
            }
        },
        move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| match ev.key {
            Key::Enter => {
                commit(s);
                true
            }
            Key::Escape => {
                let state = state_mut(s);
                let shown = state.selected_frames().first().map(|frame| shown_number(field.value(frame)));
                if let Some(shown) = shown {
                    *state.number_draft_mut(field) = TextEdit::new(shown);
                }
                true
            }
            _ => false,
        },
        p,
        t,
    )
    .h(28.0)
    .min_h(28.0)
    .grow(1.0)
    .min_w(0.0);
    // `w-10 shrink-0`: the field's short name before it; the field itself is named in full.
    let short = match field {
        ItemNumber::Width => "W",
        ItemNumber::Height => "H",
        ItemNumber::StrokeWidth => "Width",
        ItemNumber::X | ItemNumber::Y | ItemNumber::Radius => field.label(),
    };
    row().items_center().gap(8.0).w(0.0).grow(1.0).min_w(0.0).child(field_name(short, p, t)).child(input)
}

/// The name before a field (`w-10 shrink-0 text-small text-secondary`); a longer one takes its width.
fn field_name(name: &str, p: &Pal, t: &Type) -> El {
    text(name.to_owned()).font(t.small).color(p.text2).min_w(40.0).a11y_hidden()
}

/// One choice of a select: its saved value, its name, and the colour it stands for.
struct FieldChoice {
    id: String,
    name: String,
    swatch: Option<Color>,
}

/// A select whose choices carry their saved value, or `none`.
#[allow(clippy::too_many_arguments, reason = "explicit hooks and theme tokens")]
fn choice_field<S: 'static>(
    key: &'static str,
    label: &'static str,
    choices: Vec<FieldChoice>,
    value: &str,
    st: &DesignSidePanelState,
    hooks: &DesignSidePanelHooks<S>,
    locked: bool,
    pick: impl Fn(&str) -> DesignItemEdit + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let (state_mut, on_item) = (hooks.state_mut, hooks.on_item);
    let shown = choices.iter().find(|choice| choice.id == value);
    let trigger = select_trigger_with_mark(
        shown.and_then(|choice| choice.swatch).map(|color| color_swatch(color, p)),
        (key, label, shown.map_or("", |choice| choice.name.as_str())),
        st.menus.is_open(key),
        (SelectSize::Small, locked),
        move |s: &mut S| state_mut(s).menus.toggle(key),
        p,
        t,
    );
    let trigger = trigger.w_full();
    let entries = choices
        .iter()
        .map(|choice| {
            let mut item = MenuItem::new(&choice.id, &choice.name);
            item.swatch = choice.swatch;
            MenuEntry::Radio { item, checked: choice.id == value }
        })
        .collect();
    let (id, held) = (selected_id(st), value.to_owned());
    let choose: MenuChoose<S> = Rc::new(move |s: &mut S, picked: &str, _: &mut Tx| {
        if picked != held {
            on_item(s, id.clone(), pick(picked));
        }
    });
    let select = menu_button(
        key,
        trigger,
        label,
        entries,
        &st.menus,
        Rc::new(move |s: &mut S| &mut state_mut(s).menus),
        choose,
        m,
        p,
        t,
    );
    let field = row().w_full().items_center().gap(8.0);
    // The layout guide's section already names its one select.
    let field = if key == SIDE_PANEL_GUIDE_KEY { field } else { field.child(field_name(label, p, t)) };
    field.child(select.grow(1.0).min_w(0.0))
}

fn selected_id(st: &DesignSidePanelState) -> String {
    st.selected_frames().first().map(|frame| frame.id.clone()).unwrap_or_default()
}

fn color_id(color: Option<DesignColor>) -> String {
    let name = color.and_then(|color| COLOR_NAMES.iter().find(|(entry, _)| *entry == color));
    name.map_or_else(|| NONE.to_owned(), |(_, name)| (*name).to_owned())
}

/// The colours a field offers, with `none` first when it can be empty.
fn color_choices(none: Option<&str>, sample: fn(DesignColor, &Pal) -> Color, p: &Pal) -> Vec<FieldChoice> {
    let none = none.map(|label| FieldChoice { id: NONE.to_owned(), name: label.to_owned(), swatch: Some(p.popover) });
    let colors = COLOR_NAMES.iter().map(|(color, name)| FieldChoice {
        id: (*name).to_owned(),
        name: (*name).to_owned(),
        swatch: Some(sample(*color, p)),
    });
    none.into_iter().chain(colors).collect()
}

fn picked_color(picked: &str) -> Option<DesignColor> {
    COLOR_NAMES.iter().find(|(_, name)| *name == picked).map(|(color, _)| *color)
}

const GUIDES: [(DesignGuide, &str); 4] = [
    (DesignGuide::Columns4, "4 columns"),
    (DesignGuide::Columns8, "8 columns"),
    (DesignGuide::Columns12, "12 columns"),
    (DesignGuide::Grid8, "8 px grid"),
];

fn segments<S: 'static>(
    (key, label): (&str, &str),
    options: &[(&str, &str)],
    value: &str,
    locked: bool,
    pick: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let choices: Vec<Choice> =
        options.iter().map(|(value, label)| Choice { value: (*value).into(), label: (*label).into() }).collect();
    let control = segmented_whole::<S>(
        key,
        label,
        &choices,
        value,
        move |s: &mut S, picked: &str| {
            if !locked {
                pick(s, picked);
            }
        },
        p,
        t,
    )
    .w_full();
    if locked { control.disabled(true).opacity(DISABLED_OPACITY) } else { control }
}

/// Every section of the Properties tab that belongs to the item itself.
pub(crate) fn item_sections<S: 'static>(
    st: &DesignSidePanelState,
    frame: &DesignFrame,
    hooks: &DesignSidePanelHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let locked = frame.locked == Some(true);
    let on_item = hooks.on_item;
    let number = |field| number_field(st, hooks, field, locked, p, t);
    let pair = |a, b| row().w_full().gap(8.0).child(number(a)).child(number(b));
    let body = || col().w_full().gap(8.0);
    let connector = frame.kind == DesignFrameKind::Connector;
    let shape = frame.kind == DesignFrameKind::Shape;
    let mut sections = Vec::new();

    let mut place = body().child(pair(ItemNumber::X, ItemNumber::Y));
    if !connector {
        place = place.child(pair(ItemNumber::Width, ItemNumber::Height));
    }
    let title = if connector { "Position" } else { "Position and size" };
    sections.push(panel_section("design-side-panel-pos", title, false, place, p, t));

    if frame.kind == DesignFrameKind::File {
        let widths = DESIGN_WIDTHS.map(|width| width.to_string());
        let options: Vec<(&str, &str)> = widths.iter().map(|width| (width.as_str(), width.as_str())).collect();
        let value = frame.design_width.unwrap_or(DEFAULT_DESIGN_WIDTH).to_string();
        let id = frame.id.clone();
        let pick = move |s: &mut S, picked: &str| {
            if let Ok(width) = picked.parse() {
                on_item(s, id.clone(), DesignItemEdit::DesignWidth(width));
            }
        };
        let control =
            segments(("design-side-panel-design-width", "Design width"), &options, &value, locked, pick, p, t);
        sections.push(panel_section("design-side-panel-design-width-section", "Design width", false, control, p, t));
    }

    let artboard = frame.kind == DesignFrameKind::Frame;
    let fill_field = |label: &'static str, none: &str| {
        let pick = |picked: &str| DesignItemEdit::Fill(picked_color(picked));
        let value = color_id(frame.fill);
        choice_field(
            SIDE_PANEL_FILL_KEY,
            label,
            color_choices(Some(none), design_fill, p),
            &value,
            st,
            hooks,
            locked,
            pick,
            m,
            p,
            t,
        )
    };
    if artboard || (shape && frame.shape != Some(DesignShapeKind::Oval)) {
        let mut corners = body();
        if artboard {
            corners = corners.child(fill_field("Background", "Plain"));
        }
        let title = if artboard { "Background" } else { "Corners" };
        let corners = corners.child(row().w_full().child(number(ItemNumber::Radius)));
        sections.push(panel_section("design-side-panel-corners", title, false, corners, p, t));
    }

    if shape || is_design_line(frame.kind) {
        let mut stroke = body();
        if shape {
            stroke = stroke.child(fill_field("Fill", "None"));
        }
        let pick = |picked: &str| DesignItemEdit::Color(picked_color(picked));
        let (label, none) = if shape { ("Outline", Some("None")) } else { ("Colour", None) };
        // A line always has a colour: the one it is drawn in until another is picked.
        let rest = if connector { DesignColor::Gray } else { DesignColor::Ink };
        let value = color_id(if shape { frame.color } else { Some(frame.color.unwrap_or(rest)) });
        let colour = choice_field(
            SIDE_PANEL_COLOR_KEY,
            label,
            color_choices(none, design_color, p),
            &value,
            st,
            hooks,
            locked,
            pick,
            m,
            p,
            t,
        );
        let stroke = stroke.child(colour).child(row().w_full().child(number(ItemNumber::StrokeWidth)));
        let title = if shape { "Fill and outline" } else { "Stroke" };
        sections.push(panel_section("design-side-panel-stroke", title, false, stroke, p, t));
    }

    if is_design_printable(frame.kind) {
        let (paper_id, mode_id) = (frame.id.clone(), frame.id.clone());
        let a4 = frame.paper == Some(DesignPaper::A4);
        let fixed = frame.print_mode == Some(DesignPrintMode::Fixed);
        let paper = segments(
            ("design-side-panel-paper", "PDF paper"),
            &[("letter", "Letter"), ("a4", "A4")],
            if a4 { "a4" } else { "letter" },
            locked,
            move |s: &mut S, picked: &str| {
                let paper = if picked == "a4" { DesignPaper::A4 } else { DesignPaper::Letter };
                on_item(s, paper_id.clone(), DesignItemEdit::Paper(paper));
            },
            p,
            t,
        );
        let mode = segments(
            ("design-side-panel-print-mode", "PDF layout"),
            &[("flow", "Flow"), ("fixed", "Fixed")],
            if fixed { "fixed" } else { "flow" },
            locked,
            move |s: &mut S, picked: &str| {
                let mode = if picked == "fixed" { DesignPrintMode::Fixed } else { DesignPrintMode::Flow };
                on_item(s, mode_id.clone(), DesignItemEdit::PrintMode(mode));
            },
            p,
            t,
        );
        let note = if fixed {
            "Laid out at its design width and scaled to fit the paper."
        } else {
            "Laid out again to the paper's width."
        };
        let pdf = body().child(paper).child(mode).child(text(note).font(t.small).color(p.text2).wrap());
        sections.push(panel_section("design-side-panel-pdf", "PDF", false, pdf, p, t));
    }

    if can_design_guide(frame.kind) {
        let plain = |id: &str, name: &str| FieldChoice { id: id.to_owned(), name: name.to_owned(), swatch: None };
        let guides = GUIDES.iter().map(|(_, name)| plain(name, name));
        let choices = std::iter::once(plain(NONE, "None")).chain(guides).collect();
        let name = |guide| GUIDES.iter().find(|(entry, _)| Some(*entry) == guide).map_or(NONE, |(_, name)| *name);
        let pick = |picked: &str| {
            DesignItemEdit::Guide(GUIDES.iter().find(|(_, name)| *name == picked).map(|(guide, _)| *guide))
        };
        let label = "Layout guide";
        let field =
            choice_field(SIDE_PANEL_GUIDE_KEY, label, choices, name(frame.guide), st, hooks, locked, pick, m, p, t);
        sections.push(panel_section("design-side-panel-guide-section", label, false, field, p, t));
    }
    sections
}
