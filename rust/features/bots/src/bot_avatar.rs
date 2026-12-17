//! `BotAvatar` and `AvatarFace` (`renderer/components/bot-avatar.tsx`): the Bot's Hi-bit pixel
//! sprite in its tint, posed for the live state, with the canonical profile photo layered over
//! it and the working glance badge over the photo.

use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{ActivityMark, MarkProps};
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Pal, Type};
use rune::{Color, El, LineCap, Shape, col, el, row};

use crate::sprite::{
    BOT_AVATAR_FACE_HEX, BOT_SPRITE_SMALL_GLINT_HEX, BOT_SPRITE_VIEWBOX, BotAvatar, BotAvatarColor, BotAvatarShape,
    BotAvatarState, BotSpriteCell, BotSpriteFace, BotSpriteProps, BotSpriteRect, BotSpriteRow, BotSpriteTones,
    bot_sprite_face, bot_sprite_grid, bot_sprite_is_small, bot_sprite_props, bot_sprite_rows, bot_sprite_tones,
};

fn hex(value: &str) -> Color {
    rune_core::color::hex(value).unwrap_or(Color::TRANSPARENT)
}

/// The drawn size inside each avatar tile (tile minus padding), which picks the sprite's cut.
pub fn bot_avatar_face_px(size: BotAvatarSize) -> f32 {
    match size {
        BotAvatarSize::Small => 20.0,
        BotAvatarSize::Medium => 24.0,
        BotAvatarSize::Large => 36.0,
        BotAvatarSize::Hero => 48.0,
        BotAvatarSize::Preview => 104.0,
    }
}

/// `BotAvatarSize`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotAvatarSize {
    Small,
    #[default]
    Medium,
    Large,
    Hero,
    Preview,
}

impl BotAvatarSize {
    pub fn tile_px(self) -> f32 {
        match self {
            Self::Small => 28.0,
            Self::Medium => 36.0,
            Self::Large => 48.0,
            Self::Hero => 64.0,
            Self::Preview => 144.0,
        }
    }

    pub fn radius(self) -> f32 {
        match self {
            Self::Small | Self::Medium => RADII.card,
            Self::Large => RADII.card,
            Self::Hero => RADII.button,
            Self::Preview => RADII.dialog,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::Hero => "hero",
            Self::Preview => "preview",
        }
    }
}

/// `photoLoading`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PhotoLoading {
    #[default]
    None,
    Visible,
    Immediate,
}

/// The rendered face plan: the real production data the sprite shape draws from.
#[derive(Clone, Debug)]
pub struct AvatarFaceModel {
    pub avatar: BotAvatar,
    pub small: bool,
    pub state: BotAvatarState,
    pub tones: BotSpriteTones,
    pub grid: Vec<String>,
    pub rows: Vec<BotSpriteRow>,
    pub face: BotSpriteFace,
    pub props: BotSpriteProps,
    /// The eye glint colour (`BOT_SPRITE_SMALL_GLINT_HEX` at the small cut, else the light tone).
    pub glint: &'static str,
    /// The prop mark tone (`var(--bs-mark, markLight)` in light appearance).
    pub mark: &'static str,
}

/// One drawn eye (open eyes only): its rect and the glint riding the lid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeModel {
    pub eye: BotSpriteRect,
    pub glint: BotSpriteRect,
    pub eye_fill: &'static str,
    pub glint_fill: &'static str,
}

impl AvatarFaceModel {
    /// Build the face plan for `avatar` at `small`/`state`.
    pub fn new(avatar: BotAvatar, small: bool, state: BotAvatarState) -> Self {
        let resolved = avatar.resolve();
        let tones = bot_sprite_tones(resolved.color);
        let grid = bot_sprite_grid(resolved.shape, small);
        let rows = bot_sprite_rows(&grid);
        let face = bot_sprite_face(small);
        let props = bot_sprite_props(&grid);
        let glint = if small { BOT_SPRITE_SMALL_GLINT_HEX } else { tones.light };
        Self { avatar: resolved, small, state, tones, grid, rows, face, props, glint, mark: tones.mark_light }
    }

    /// Whether the face shows open eyes (everything but done and error).
    pub fn has_open_eyes(&self) -> bool {
        !matches!(self.state, BotAvatarState::Done | BotAvatarState::Error)
    }

    /// The open eyes with their glints, in draw order (empty for happy/wince poses).
    pub fn eyes(&self) -> Vec<EyeModel> {
        if !self.has_open_eyes() {
            return Vec::new();
        }
        (0..2)
            .map(|i| EyeModel {
                eye: self.face.eyes[i],
                glint: self.face.glints[i],
                eye_fill: self.tones.deep,
                glint_fill: self.glint,
            })
            .collect()
    }

    /// The fill of each body cell (upper-case hex), for the small-cut highlight check.
    pub fn body_fills(&self) -> Vec<&'static str> {
        self.rows
            .iter()
            .flat_map(|row| row.runs.iter())
            .filter_map(|run| match run.cell {
                BotSpriteCell::Body => Some(self.tones.tint),
                BotSpriteCell::Highlight => Some(self.tones.light),
                BotSpriteCell::Outline => Some(self.tones.shade),
                BotSpriteCell::Empty => None,
            })
            .collect()
    }

    /// Every paint colour drawn in the sprite (body cells, face, open-eye glints, props), uppercased.
    pub fn paints(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for row in &self.rows {
            for run in &row.runs {
                let fill = match run.cell {
                    BotSpriteCell::Outline => self.tones.shade,
                    BotSpriteCell::Body => self.tones.tint,
                    BotSpriteCell::Highlight => self.tones.light,
                    BotSpriteCell::Empty => continue,
                };
                out.push(fill.to_uppercase());
            }
        }
        for eye in self.eyes() {
            out.push(eye.eye_fill.to_uppercase());
            out.push(eye.glint_fill.to_uppercase());
        }
        match self.state {
            BotAvatarState::Thinking => {
                for _ in &self.props.think_dots {
                    out.push(self.mark.to_uppercase());
                }
            }
            BotAvatarState::Tool => {
                out.push(self.tones.shade.to_uppercase());
                out.push(self.mark.to_uppercase());
            }
            BotAvatarState::Editing => out.push(self.mark.to_uppercase()),
            _ => {}
        }
        out
    }

    /// Whether any drawn paint (body, face or props) is the white small glint.
    pub fn paints_small_white(&self) -> bool {
        self.paints().iter().any(|paint| paint.eq_ignore_ascii_case(BOT_SPRITE_SMALL_GLINT_HEX))
    }

    /// The Rune vector shape for the sprite (48-unit viewBox: body, face, props in order).
    pub fn shape(&self) -> Shape {
        let mut shape = Shape::new().view_box(BOT_SPRITE_VIEWBOX, BOT_SPRITE_VIEWBOX);
        for row in &self.rows {
            for run in &row.runs {
                let fill = match run.cell {
                    BotSpriteCell::Outline => hex(self.tones.shade),
                    BotSpriteCell::Body => hex(self.tones.tint),
                    BotSpriteCell::Highlight => hex(self.tones.light),
                    BotSpriteCell::Empty => continue,
                };
                shape = shape
                    .rect([run.rect.x as f32, run.rect.y as f32, run.rect.width as f32, run.rect.height as f32], fill);
            }
        }
        match self.state {
            BotAvatarState::Done => {
                for d in &self.face.happy {
                    shape = shape.stroke_svg(d, self.face.stroke_width as f32, LineCap::Butt, hex(self.tones.deep));
                }
            }
            BotAvatarState::Error => {
                for d in &self.face.wince {
                    shape = shape.stroke_svg(d, self.face.stroke_width as f32, LineCap::Butt, hex(self.tones.deep));
                }
            }
            _ => {
                for eye in self.eyes() {
                    shape = shape.rect(
                        [eye.eye.x as f32, eye.eye.y as f32, eye.eye.width as f32, eye.eye.height as f32],
                        hex(eye.eye_fill),
                    );
                    shape = shape.rect(
                        [eye.glint.x as f32, eye.glint.y as f32, eye.glint.width as f32, eye.glint.height as f32],
                        hex(eye.glint_fill),
                    );
                }
            }
        }
        let mark = hex(self.mark);
        match self.state {
            BotAvatarState::Thinking => {
                for dot in self.props.think_dots {
                    shape = shape.rect([dot.x as f32, dot.y as f32, dot.width as f32, dot.height as f32], mark);
                }
            }
            BotAvatarState::Tool => {
                let arm = self.props.plug.arm;
                let head = self.props.plug.head;
                shape = shape
                    .rect([arm.x as f32, arm.y as f32, arm.width as f32, arm.height as f32], hex(self.tones.shade));
                shape = shape.rect([head.x as f32, head.y as f32, head.width as f32, head.height as f32], mark);
            }
            BotAvatarState::Editing => {
                let cursor = self.props.cursor;
                shape = shape.rect([cursor.x as f32, cursor.y as f32, cursor.width as f32, cursor.height as f32], mark);
            }
            _ => {}
        }
        shape
    }
}

/// Production data marker attached to the `.bot-avatar` root (`data-state`, `data-live`,
/// `data-working`, size and name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotAvatarMarker {
    pub name: String,
    pub state: BotAvatarState,
    pub live: bool,
    pub working: bool,
    pub size: BotAvatarSize,
}

/// Production data marker attached to the sprite state (`data-state`, `data-cut`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteMarker {
    pub state: BotAvatarState,
    pub small: bool,
}

/// A rendered prop strip (`data-sprite-prop`): `"think"`, `"plug"` or `"cursor"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpritePropMarker(pub &'static str);

/// One drawn cell marker (`rect[data-cell]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteCellMarker(pub BotSpriteCell);

/// The eyes and glints rendered inside the lid (`bs-eye`, `bs-glint`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteEyeMarker {
    pub fill: &'static str,
}

/// The photo element marker (`img`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvatarPhotoMarker;

/// The working glance badge marker over the photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvatarGlanceMarker;

/// `AvatarFace`: the sprite element for `avatar` at `small`/`state`, at its medium size.
pub fn avatar_face(avatar: BotAvatar, small: bool, state: BotAvatarState) -> El {
    avatar_face_at(avatar, small, state, bot_avatar_face_px(BotAvatarSize::Medium))
}

/// The smallest rect holding all of `rects`.
fn around(rects: &[BotSpriteRect]) -> BotSpriteRect {
    let low = |value: fn(&BotSpriteRect) -> f64| rects.iter().map(value).fold(f64::INFINITY, f64::min);
    let high = |value: fn(&BotSpriteRect) -> f64| rects.iter().map(value).fold(f64::NEG_INFINITY, f64::max);
    let (x, y) = (low(|rect| rect.x), low(|rect| rect.y));
    BotSpriteRect { x, y, width: high(|rect| rect.x + rect.width) - x, height: high(|rect| rect.y + rect.height) - y }
}

/// [`avatar_face`] drawn `px` wide. The vector shape paints it; the named cells, eyes and props
/// only say what was drawn, so they take no room and paint nothing.
fn avatar_face_at(avatar: BotAvatar, small: bool, state: BotAvatarState, px: f32) -> El {
    let model = AvatarFaceModel::new(avatar, small, state);
    let scale = px / BOT_SPRITE_VIEWBOX;
    let placed = |el: El, rect: BotSpriteRect| {
        el.absolute(rect.x as f32 * scale, rect.y as f32 * scale)
            .size(rect.width as f32 * scale, rect.height as f32 * scale)
    };
    let mut prop_el: Option<El> = None;
    if let Some(prop) = state.sprite_prop() {
        let drawn: Vec<BotSpriteRect> = match state {
            BotAvatarState::Thinking => model.props.think_dots.to_vec(),
            BotAvatarState::Tool => vec![model.props.plug.arm, model.props.plug.head],
            _ => vec![model.props.cursor],
        };
        let bounds = around(&drawn);
        prop_el = Some(placed(el().key(format!("sprite-prop-{prop}")).data(SpritePropMarker(prop)), bounds));
    }
    // Cell markers (one per drawable run) give the sprite pixels a real, queryable element tree.
    let mut cells = el().key("sprite-cells").absolute(0.0, 0.0).size(px, px);
    for row in &model.rows {
        for run in &row.runs {
            if run.cell == BotSpriteCell::Empty {
                continue;
            }
            let cell = el().key(format!("cell-{}-{}", row.y, run.rect.x as i64)).data(SpriteCellMarker(run.cell));
            cells = cells.child(placed(cell, run.rect));
        }
    }
    let mut face = el().key("sprite-face").absolute(0.0, 0.0).size(px, px);
    if model.has_open_eyes() {
        let mut lid = el().key("sprite-lid").absolute(0.0, 0.0).size(px, px);
        for (i, eye) in model.eyes().into_iter().enumerate() {
            let lens = el().key(format!("sprite-eye-{i}")).data(SpriteEyeMarker { fill: eye.eye_fill });
            let glint = el().key(format!("sprite-glint-{i}")).data(SpriteEyeMarker { fill: eye.glint_fill });
            lid = lid.child(placed(lens, eye.eye)).child(placed(glint, eye.glint));
        }
        face = face.child(lid);
    } else if state == BotAvatarState::Done {
        face = face.child(el().key("sprite-happy").size(px, px));
    } else if state == BotAvatarState::Error {
        face = face.child(el().key("sprite-wince").size(px, px));
    }
    let mut root = el()
        .key("bot-sprite")
        .data(SpriteMarker { state, small: model.small })
        .a11y_hidden()
        .size(px, px)
        .shape(model.shape())
        .fill(Color::TRANSPARENT)
        .child(cells)
        .child(face);
    if let Some(prop) = prop_el {
        root = root.child(prop);
    }
    root
}

/// `BotSidebarIcon`: monochrome Aiden bot mark sized to match the sidebar's Lucide icon rhythm.
pub fn bot_sidebar_icon(p: &Pal) -> El {
    el().key("bot-sidebar-icon")
        .a11y_hidden()
        .size(20.0, 20.0)
        .color(p.toolbar_icon)
        .child(rune::icon(&aiden_icons::lucide::BOT, 20.0).color(p.toolbar_icon))
}

/// Everything `BotAvatar` takes (`renderer/components/bot-avatar.tsx`).
#[derive(Clone, Debug)]
pub struct BotAvatarProps {
    pub avatar: BotAvatar,
    pub bot_id: Option<String>,
    pub name: String,
    /// The canonical photo data URL when loaded.
    pub photo_url: Option<String>,
    /// Decoded photo pixels, when the host has them.
    pub photo_pixels: Option<rune::Pixels>,
    pub photo_loading: PhotoLoading,
    pub size: BotAvatarSize,
    /// The live pose; unset draws a static idle sprite.
    pub state: Option<BotAvatarState>,
    /// Shorthand for a running turn without a known phase: thinking.
    pub working: bool,
}

impl BotAvatarProps {
    /// A medium static avatar named `name`.
    pub fn new(avatar: BotAvatar, name: impl Into<String>) -> Self {
        Self {
            avatar,
            bot_id: None,
            name: name.into(),
            photo_url: None,
            photo_pixels: None,
            photo_loading: PhotoLoading::None,
            size: BotAvatarSize::Medium,
            state: None,
            working: false,
        }
    }

    pub fn size(mut self, size: BotAvatarSize) -> Self {
        self.size = size;
        self
    }

    pub fn bot_id(mut self, id: impl Into<String>) -> Self {
        self.bot_id = Some(id.into());
        self
    }

    pub fn state(mut self, state: BotAvatarState) -> Self {
        self.state = Some(state);
        self
    }

    pub fn working(mut self, working: bool) -> Self {
        self.working = working;
        self
    }

    pub fn photo_loading(mut self, loading: PhotoLoading) -> Self {
        self.photo_loading = loading;
        self
    }

    pub fn photo(mut self, url: impl Into<String>, pixels: Option<rune::Pixels>) -> Self {
        self.photo_url = Some(url.into());
        self.photo_pixels = pixels;
        self
    }
}

/// `BotAvatar` with the production sprite, optional photo and working glance badge.
pub fn bot_avatar(props: &BotAvatarProps, p: &Pal) -> El {
    let shown_state =
        props.state.unwrap_or(if props.working { BotAvatarState::Thinking } else { BotAvatarState::Idle });
    let live = props.state.is_some() || props.working;
    let busy = live && shown_state.is_working();
    let face_small = bot_sprite_is_small(bot_avatar_face_px(props.size));
    let show_photo = props.photo_url.is_some() && props.bot_id.is_some() && props.photo_loading != PhotoLoading::None;
    let name = props.name.clone();
    let mut root = el()
        .key("bot-avatar")
        .data(BotAvatarMarker { name, state: shown_state, live, working: busy, size: props.size })
        .a11y_hidden()
        .size(props.size.tile_px(), props.size.tile_px())
        .radius(props.size.radius())
        .button_shape()
        .fill(p.control)
        .items_center()
        .justify_center();
    if show_photo {
        let mut img = el()
            .key("avatar-photo")
            .data(AvatarPhotoMarker)
            .absolute(0.0, 0.0)
            .size(props.size.tile_px(), props.size.tile_px())
            .radius(props.size.radius());
        if let Some(pixels) = &props.photo_pixels {
            img = img.pixels_fit(pixels, rune::SurfaceFit::Fill);
        }
        root = root.child(img);
    } else {
        let px = bot_avatar_face_px(props.size);
        root = root.child(avatar_face_at(props.avatar.clone(), face_small, shown_state, px));
    }
    if show_photo && busy {
        let badge_size = if matches!(props.size, BotAvatarSize::Large | BotAvatarSize::Hero | BotAvatarSize::Preview) {
            14.0
        } else {
            10.0
        };
        let mark = aiden_ui::activity_mark::view(
            MarkProps { mark: ActivityMark::Glance, size: badge_size, active: false, level: None },
            p.accent,
            true,
            0.0,
        );
        root = root.child(
            el().key("avatar-glance")
                .data(AvatarGlanceMarker)
                .absolute(props.size.tile_px() - badge_size - 2.0, props.size.tile_px() - badge_size - 2.0)
                .size(badge_size + 4.0, badge_size + 4.0)
                .radius((badge_size + 4.0) / 2.0)
                .fill(p.background)
                .items_center()
                .justify_center()
                .child(mark),
        );
    }
    root
}

/// The look picker's preview of one shape in one colour (used by the character card).
pub fn avatar_face_preview(avatar: BotAvatar, selected: bool, state: BotAvatarState) -> El {
    let mut face = avatar_face(avatar, true, state);
    if selected {
        face = face.data(SelectedAvatarShape);
    }
    face
}

/// Marker for the selected shape radio's preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedAvatarShape;

/// `BOT_AVATAR_FACE_HEX` as a Rune colour.
pub fn bot_avatar_face_color() -> Color {
    hex(BOT_AVATAR_FACE_HEX)
}

/// A small column helper for tile layouts.
pub fn avatar_size_of(size: BotAvatarSize) -> (f32, f32) {
    (size.tile_px(), size.tile_px())
}

/// Re-exported helper so cards can draw the avatar inline.
pub fn avatar_with_face(
    avatar: BotAvatar,
    name: &str,
    size: BotAvatarSize,
    state: BotAvatarState,
    p: &Pal,
    _t: &Type,
) -> El {
    bot_avatar(&BotAvatarProps::new(avatar, name).size(size).state(state), p)
}

/// A column whose children center (shared avatar tile layout).
pub fn avatar_tile(avatar_el: El) -> El {
    col().items_center().justify_center().child(avatar_el)
}

/// A row of avatar tiles (unused helper kept for layout reuse).
pub fn avatar_row(children: impl IntoIterator<Item = El>) -> El {
    let mut r = row().items_center().gap(8.0);
    for c in children {
        r = r.child(c);
    }
    r
}

/// Convert a stored shape/color back into a `BotAvatar`.
pub fn avatar_of(shape: BotAvatarShape, color: BotAvatarColor) -> BotAvatar {
    BotAvatar::new(shape, color)
}
