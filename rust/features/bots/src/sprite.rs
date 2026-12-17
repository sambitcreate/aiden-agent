//! Hi-bit pixel sprites, the one Bot avatar look (`renderer/shared/bot-sprite.ts`,
//! `renderer/shared/bots.ts` avatar recipe).
//!
//! Pure data and geometry shared by every Bot surface that draws the fallback face: the eight
//! curated bodies, the twelve tone sets, the 16×16 expansion, the face and prop geometry, and the
//! avatar states with their mapping from a Bot's live activity. iOS and Android implement the
//! same contract; `protocol/aiden-remote/v1/fixtures/contract.json` (`botAvatarSprite`) is the
//! shared oracle every platform's tests compare against.

use rune::Color;
use serde::{Deserialize, Serialize};

pub const BOT_SPRITE_GRID_SIZE: usize = 16;
pub const BOT_SPRITE_VIEWBOX: f32 = 48.0;
/// At or below this rendered size the sprite uses the small cut: no highlight cells, larger eyes,
/// and a white eye glint in place of the `light` one.
pub const BOT_SPRITE_SMALL_MAX_PX: f32 = 24.0;
/// The small cut's eye glint, the same in light and dark appearance since it sits on the `deep`
/// eye.
pub const BOT_SPRITE_SMALL_GLINT_HEX: &str = "#FFFFFF";

const CELL: f64 = BOT_SPRITE_VIEWBOX as f64 / BOT_SPRITE_GRID_SIZE as f64;

fn hex(value: &str) -> Color {
    rune_core::color::hex(value).unwrap_or(Color::TRANSPARENT)
}

/// One of the eight curated avatar bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotAvatarShape {
    Wisp,
    Orb,
    Drop,
    Hex,
    Cloud,
    Peak,
    Squircle,
    Capsule,
}

impl BotAvatarShape {
    /// `BOT_AVATAR_SHAPES`, in order.
    pub const ALL: [BotAvatarShape; 8] =
        [Self::Wisp, Self::Orb, Self::Drop, Self::Hex, Self::Cloud, Self::Peak, Self::Squircle, Self::Capsule];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wisp => "wisp",
            Self::Orb => "orb",
            Self::Drop => "drop",
            Self::Hex => "hex",
            Self::Cloud => "cloud",
            Self::Peak => "peak",
            Self::Squircle => "squircle",
            Self::Capsule => "capsule",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == value)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Wisp => "Wisp",
            Self::Orb => "Orb",
            Self::Drop => "Drop",
            Self::Hex => "Hex",
            Self::Cloud => "Cloud",
            Self::Peak => "Peak",
            Self::Squircle => "Squircle",
            Self::Capsule => "Capsule",
        }
    }

    /// The half-body rows (`BOT_SPRITE_BODIES`).
    pub const fn body(self) -> &'static str {
        match self {
            Self::Wisp => "000000/000011/000111/002111/002111/001111/111111/111211/012111/001111/001101/001000",
            Self::Orb => "000000/000011/000111/001111/001111/011111/121111/012111/002112/001111/000010/001000",
            Self::Drop => "000010/000111/000111/002111/001111/011111/111111/121111/001111/001111/000111/001100",
            Self::Hex => "000010/000111/000121/011111/011111/001111/021111/021211/011111/001101/000000/000000",
            Self::Cloud => "000001/000011/000211/001111/002111/011111/021111/021111/011112/012101/001111/000000",
            Self::Peak => "000010/000011/000111/001111/001111/001111/011111/111111/002111/011111/001000/001100",
            Self::Squircle => "000000/000111/000111/001111/012111/011111/021111/011111/012111/012111/001111/001000",
            Self::Capsule => "000001/000122/001111/011111/011111/001111/011111/011211/012111/001111/001011/001000",
        }
    }
}

impl Default for BotAvatarShape {
    fn default() -> Self {
        Self::Wisp
    }
}

/// One of the twelve avatar tints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotAvatarColor {
    Lilac,
    Sky,
    Mint,
    Sun,
    Periwinkle,
    Coral,
    Peach,
    Aqua,
    Rose,
    Lime,
    Plum,
    Graphite,
}

impl BotAvatarColor {
    /// `BOT_AVATAR_COLORS`, in order.
    pub const ALL: [BotAvatarColor; 12] = [
        Self::Lilac,
        Self::Sky,
        Self::Mint,
        Self::Sun,
        Self::Periwinkle,
        Self::Coral,
        Self::Peach,
        Self::Aqua,
        Self::Rose,
        Self::Lime,
        Self::Plum,
        Self::Graphite,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lilac => "lilac",
            Self::Sky => "sky",
            Self::Mint => "mint",
            Self::Sun => "sun",
            Self::Periwinkle => "periwinkle",
            Self::Coral => "coral",
            Self::Peach => "peach",
            Self::Aqua => "aqua",
            Self::Rose => "rose",
            Self::Lime => "lime",
            Self::Plum => "plum",
            Self::Graphite => "graphite",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == value)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Lilac => "Lilac",
            Self::Sky => "Sky",
            Self::Mint => "Mint",
            Self::Sun => "Sun",
            Self::Periwinkle => "Periwinkle",
            Self::Coral => "Coral",
            Self::Peach => "Peach",
            Self::Aqua => "Aqua",
            Self::Rose => "Rose",
            Self::Lime => "Lime",
            Self::Plum => "Plum",
            Self::Graphite => "Graphite",
        }
    }

    /// `BOT_AVATAR_COLOR_HEX` (the `--bot-avatar-*` tokens).
    pub const fn hex(self) -> &'static str {
        match self {
            Self::Lilac => "#C6A9FF",
            Self::Sky => "#83D8FF",
            Self::Mint => "#88E8B1",
            Self::Sun => "#FFDA7B",
            Self::Periwinkle => "#B2BCFF",
            Self::Coral => "#FF9F9B",
            Self::Peach => "#FFC294",
            Self::Aqua => "#78E8DF",
            Self::Rose => "#FFA3C7",
            Self::Lime => "#C6EC7E",
            Self::Plum => "#DDA8F2",
            Self::Graphite => "#C5C5CE",
        }
    }
}

impl Default for BotAvatarColor {
    fn default() -> Self {
        Self::Lilac
    }
}

/// A bounded, theme-safe avatar recipe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAvatar {
    pub version: u8,
    pub shape: BotAvatarShape,
    pub color: BotAvatarColor,
}

impl Default for BotAvatar {
    fn default() -> Self {
        Self { version: 1, shape: BotAvatarShape::Wisp, color: BotAvatarColor::Lilac }
    }
}

impl BotAvatar {
    /// A version-1 avatar.
    pub const fn new(shape: BotAvatarShape, color: BotAvatarColor) -> Self {
        Self { version: 1, shape, color }
    }

    /// `resolveBotAvatar`: the normalized appearance.
    pub const fn resolve(&self) -> Self {
        Self { version: 1, shape: self.shape, color: self.color }
    }
}

/// `DEFAULT_BOT_AVATAR`.
pub const DEFAULT_BOT_AVATAR: BotAvatar =
    BotAvatar { version: 1, shape: BotAvatarShape::Wisp, color: BotAvatarColor::Lilac };

/// `BOT_AVATAR_FACE_HEX`: dark ink drawn on a character colour (picker check mark).
pub const BOT_AVATAR_FACE_HEX: &str = "#292735";

/// The tones each tint adds; `tint` and `markDark` are the tint itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotSpriteTones {
    /// Body cells.
    pub tint: &'static str,
    /// Outline cells and the plug arm.
    pub shade: &'static str,
    /// Eyes at every size and pose, and the happy/wince strokes.
    pub deep: &'static str,
    /// Highlight cells and the full-size eye glint.
    pub light: &'static str,
    /// State props (thought dots, plug, cursor) in light appearance.
    pub mark_light: &'static str,
    /// State props in dark appearance.
    pub mark_dark: &'static str,
}

const fn tones(
    tint: &'static str,
    shade: &'static str,
    deep: &'static str,
    light: &'static str,
    mark_light: &'static str,
) -> BotSpriteTones {
    BotSpriteTones { tint, shade, deep, light, mark_light, mark_dark: tint }
}

/// `BOT_SPRITE_TONES`.
pub const fn bot_sprite_tones(color: BotAvatarColor) -> BotSpriteTones {
    match color {
        BotAvatarColor::Lilac => tones("#C6A9FF", "#A87EEE", "#42246C", "#F8F5FE", "#8C58D8"),
        BotAvatarColor::Sky => tones("#83D8FF", "#2EB7EB", "#003E54", "#EFF9FD", "#0686B0"),
        BotAvatarColor::Mint => tones("#88E8B1", "#35CB84", "#004427", "#E8FDF0", "#0E915A"),
        BotAvatarColor::Sun => tones("#FFDA7B", "#E4B416", "#463502", "#FEF6E2", "#96760D"),
        BotAvatarColor::Periwinkle => tones("#B2BCFF", "#8C96EE", "#2C2C74", "#F5F6FC", "#676ED0"),
        BotAvatarColor::Coral => tones("#FF9F9B", "#EB6F6E", "#681118", "#FFF4F3", "#CE4146"),
        BotAvatarColor::Peach => tones("#FFC294", "#E89858", "#562B01", "#FDF5EF", "#B4620A"),
        BotAvatarColor::Aqua => tones("#78E8DF", "#16C8BE", "#06413E", "#E3FDFA", "#008D86"),
        BotAvatarColor::Rose => tones("#FFA3C7", "#E973A6", "#63123B", "#FEF4F7", "#C64080"),
        BotAvatarColor::Lime => tones("#C6EC7E", "#9DCB1D", "#2E3F01", "#F2FAE6", "#678800"),
        BotAvatarColor::Plum => tones("#DDA8F2", "#C27CDD", "#4F1E60", "#FBF4FE", "#A251C0"),
        BotAvatarColor::Graphite => tones("#C5C5CE", "#A2A1B3", "#36354B", "#F6F6F9", "#797988"),
    }
}

/// The Rune colour of a sprite tone string.
pub fn tone_color(hex_value: &str) -> Color {
    hex(hex_value)
}

/// Whether a sprite drawn at `rendered_px` points uses the small cut.
pub fn bot_sprite_is_small(rendered_px: f32) -> bool {
    rendered_px <= BOT_SPRITE_SMALL_MAX_PX
}

/// One grid cell: `.` empty, `o` outline (shade), `b` body (tint), `h` highlight (light).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotSpriteCell {
    Empty,
    Outline,
    Body,
    Highlight,
}

impl BotSpriteCell {
    pub const fn as_char(self) -> char {
        match self {
            Self::Empty => '.',
            Self::Outline => 'o',
            Self::Body => 'b',
            Self::Highlight => 'h',
        }
    }

    pub fn parse(c: char) -> Option<Self> {
        match c {
            '.' => Some(Self::Empty),
            'o' => Some(Self::Outline),
            'b' => Some(Self::Body),
            'h' => Some(Self::Highlight),
            _ => None,
        }
    }

    /// The tone key the cell fills with.
    pub const fn tone_key(self) -> Option<&'static str> {
        match self {
            Self::Empty => None,
            Self::Outline => Some("shade"),
            Self::Body => Some("tint"),
            Self::Highlight => Some("light"),
        }
    }
}

/// Expands a body into its 16×16 grid, one string per row. `small` is the small cut: every body
/// cell is `b`, with no highlight.
pub fn bot_sprite_grid(shape: BotAvatarShape, small: bool) -> Vec<String> {
    let n = BOT_SPRITE_GRID_SIZE;
    let mut body = vec![vec![false; n]; n];
    let mut outline = vec![vec![false; n]; n];
    for (ry, row) in shape.body().split('/').enumerate() {
        for (h, value) in row.chars().enumerate() {
            let y = ry + 2;
            if y >= n || h >= 6 || 2 + h >= n || 13_usize.saturating_sub(h) >= n {
                continue;
            }
            match value {
                '1' => {
                    body[y][2 + h] = true;
                    body[y][13 - h] = true;
                }
                '2' => {
                    outline[y][2 + h] = true;
                    outline[y][13 - h] = true;
                }
                _ => {}
            }
        }
    }
    let is_body = |y: isize, x: isize| -> bool {
        y >= 0 && x >= 0 && (y as usize) < n && (x as usize) < n && body[y as usize][x as usize]
    };
    for y in 0..n {
        for x in 0..n {
            if !body[y][x] {
                let four = [(0isize, 1isize), (0, -1), (1, 0), (-1, 0)];
                if four.iter().any(|&(dy, dx)| is_body(y as isize + dy, x as isize + dx)) {
                    outline[y][x] = true;
                }
            }
        }
    }
    for y in 0..n {
        for x in 0..n {
            if outline[y][x] {
                let eight = [(0isize, 1isize), (0, -1), (1, 0), (-1, 0), (1, 1), (1, -1), (-1, 1), (-1, -1)];
                if !eight.iter().any(|&(dy, dx)| is_body(y as isize + dy, x as isize + dx)) {
                    outline[y][x] = false;
                }
            }
        }
    }
    (0..n)
        .map(|y| {
            (0..n)
                .map(|x| {
                    if body[y][x] {
                        if !small && y < 9 && !is_body(y as isize - 1, x as isize) { 'h' } else { 'b' }
                    } else if outline[y][x] {
                        'o'
                    } else {
                        '.'
                    }
                })
                .collect()
        })
        .collect()
}

/// The first grid row with any body or outline cell.
fn bot_sprite_top(grid: &[String]) -> usize {
    grid.iter().position(|row| row.chars().any(|c| matches!(c, 'o' | 'b' | 'h'))).unwrap_or(BOT_SPRITE_GRID_SIZE - 1)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotSpriteRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A run of same-tone cells in one row, drawn as one rect. Runs never cross a column pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotSpriteRun {
    pub rect: BotSpriteRect,
    pub cell: BotSpriteCell,
    /// Column pair (`x >> 1`), the typing stagger.
    pub column: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotSpriteRow {
    pub y: usize,
    pub pair: usize,
    pub runs: Vec<BotSpriteRun>,
}

/// The grid as drawable rows on the 48 viewBox, merging cells within a column pair.
pub fn bot_sprite_rows(grid: &[String]) -> Vec<BotSpriteRow> {
    let mut rows = Vec::new();
    for (y, line) in grid.iter().enumerate() {
        let mut runs: Vec<BotSpriteRun> = Vec::new();
        for (x, ch) in line.chars().enumerate() {
            let Some(cell) = BotSpriteCell::parse(ch) else { continue };
            if cell == BotSpriteCell::Empty {
                continue;
            }
            let previous = runs.last_mut();
            if let Some(previous) = previous
                && previous.cell == cell
                && previous.column == x >> 1
                && (previous.rect.x + previous.rect.width - x as f64 * CELL).abs() < 1e-9
            {
                previous.rect.width += CELL;
            } else {
                runs.push(BotSpriteRun {
                    rect: BotSpriteRect { x: x as f64 * CELL, y: y as f64 * CELL, width: CELL, height: CELL },
                    cell,
                    column: x >> 1,
                });
            }
        }
        if !runs.is_empty() {
            rows.push(BotSpriteRow { y, pair: y >> 1, runs });
        }
    }
    rows
}

const EYE_COLUMNS: [f64; 2] = [15.0, 27.0];
const EYE_Y: f64 = 18.0;

#[derive(Clone, Debug, PartialEq)]
pub struct BotSpriteFace {
    /// Open eyes, left then right.
    pub eyes: [BotSpriteRect; 2],
    /// The glint at each eye's top-left, 0.42 × the eye's shorter side.
    pub glints: [BotSpriteRect; 2],
    /// Stroke width of the happy and wince eyes.
    pub stroke_width: f64,
    /// `^ ^` for done.
    pub happy: [String; 2],
    /// `> <` for error.
    pub wince: [String; 2],
}

fn fmt(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        let s = format!("{rounded:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

pub fn bot_sprite_face(small: bool) -> BotSpriteFace {
    let eyes = EYE_COLUMNS.map(|x| {
        if small {
            BotSpriteRect { x, y: EYE_Y, width: 6.0, height: 6.0 }
        } else {
            BotSpriteRect { x: x + 0.5, y: EYE_Y, width: 5.0, height: 6.0 }
        }
    });
    let sw = if small { 2.4 } else { 1.6 };
    let glints = eyes.map(|eye| {
        let size = eye.width.min(eye.height) * 0.42;
        BotSpriteRect { x: eye.x, y: eye.y, width: size, height: size }
    });
    let happy = eyes.map(|eye| {
        format!(
            "M{} {}L{} {}L{} {}",
            fmt(eye.x + sw / 2.0),
            fmt(eye.y + eye.height * 0.78),
            fmt(eye.x + eye.width / 2.0),
            fmt(eye.y + eye.height * 0.2),
            fmt(eye.x + eye.width - sw / 2.0),
            fmt(eye.y + eye.height * 0.78)
        )
    });
    let mut wince_iter = eyes.into_iter().enumerate().map(|(index, eye)| {
        let near = eye.x + sw / 2.0;
        let far = eye.x + eye.width - sw / 2.0;
        let (x0, x1) = if index == 0 { (near, far) } else { (far, near) };
        format!(
            "M{} {}L{} {}L{} {}",
            fmt(x0),
            fmt(eye.y + sw / 2.0),
            fmt(x1),
            fmt(eye.y + eye.height / 2.0),
            fmt(x0),
            fmt(eye.y + eye.height - sw / 2.0)
        )
    });
    let wince = [wince_iter.next().unwrap_or_default(), wince_iter.next().unwrap_or_default()];
    BotSpriteFace { eyes, glints, stroke_width: sw, happy, wince }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotSpritePlug {
    pub arm: BotSpriteRect,
    pub head: BotSpriteRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotSpriteProps {
    /// Three thought dots above the head's right side (thinking).
    pub think_dots: [BotSpriteRect; 3],
    /// The plug's arm in shade and its head in the mark tone (tool).
    pub plug: BotSpritePlug,
    /// A text cursor beside the face (editing).
    pub cursor: BotSpriteRect,
}

pub fn bot_sprite_props(grid: &[String]) -> BotSpriteProps {
    let u = 2.6;
    let dot_y = (bot_sprite_top(grid) as f64 * CELL - 4.0).max(0.5);
    let arm = BotSpriteRect { x: 42.0, y: 27.0, width: 4.5, height: 3.0 };
    let think_dots = [0, 1, 2].map(|i| BotSpriteRect { x: 36.0 + i as f64 * u * 1.5, y: dot_y, width: u, height: u });
    let plug = BotSpritePlug {
        arm,
        head: BotSpriteRect {
            x: arm.x + arm.width - arm.height * 0.2,
            y: arm.y - arm.height * 0.35,
            width: arm.height * 1.1,
            height: arm.height * 1.7,
        },
    };
    let cursor = BotSpriteRect { x: 45.0, y: 16.5, width: 2.0, height: 8.0 };
    BotSpriteProps { think_dots, plug, cursor }
}

/// The avatar faces (`BOT_AVATAR_STATES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotAvatarState {
    Idle,
    Thinking,
    Reading,
    Tool,
    Writing,
    Editing,
    Waiting,
    Done,
    Error,
}

impl BotAvatarState {
    pub const ALL: [BotAvatarState; 9] = [
        Self::Idle,
        Self::Thinking,
        Self::Reading,
        Self::Tool,
        Self::Writing,
        Self::Editing,
        Self::Waiting,
        Self::Done,
        Self::Error,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Thinking => "thinking",
            Self::Reading => "reading",
            Self::Tool => "tool",
            Self::Writing => "writing",
            Self::Editing => "editing",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == value)
    }

    /// States shown while a turn runs or waits on the person.
    pub const fn is_working(self) -> bool {
        !matches!(self, Self::Idle | Self::Done | Self::Error)
    }

    /// `data-sprite-prop`: the pose's own prop, if any.
    pub const fn sprite_prop(self) -> Option<&'static str> {
        match self {
            Self::Thinking => Some("think"),
            Self::Tool => Some("plug"),
            Self::Editing => Some("cursor"),
            _ => None,
        }
    }
}

pub fn bot_avatar_state_is_working(state: BotAvatarState) -> bool {
    state.is_working()
}

/// The running turn's live phase (`BotLiveActivity.phase`).
pub fn phase_state(phase: &str) -> BotAvatarState {
    match phase {
        "preparing" | "thinking" | "tidying" | "resuming" | "reconnecting" | "stopping" => BotAvatarState::Thinking,
        "reading" | "photo" | "searching" => BotAvatarState::Reading,
        "editing" => BotAvatarState::Editing,
        "command" | "app" | "helper" | "computer" | "remembering" | "routine" | "working" => BotAvatarState::Tool,
        "writing" => BotAvatarState::Writing,
        "waiting" => BotAvatarState::Waiting,
        _ => BotAvatarState::Thinking,
    }
}

/// The signals that drive a Bot's avatar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BotAvatarActivityInput<'a> {
    /// The session's state kind; absent while it loads.
    pub session: Option<&'a str>,
    /// The running turn's live phase, when the surface has it.
    pub phase: Option<&'a str>,
    /// An approval, question, hand-off, access request or pending plan waits on the person.
    pub awaiting_person: bool,
    /// The newest turn failed.
    pub failed: bool,
    /// The person stopped the newest turn.
    pub stopped: bool,
}

/// Session kinds that mean the turn failed and the Bot can't carry on by itself.
const FAILED_SESSIONS: [&str; 3] = ["model_error", "interrupted", "needs_model"];

/// The state a Bot's avatar is heading to. `done` is not a target.
pub fn bot_avatar_target(input: BotAvatarActivityInput<'_>) -> BotAvatarState {
    if input.awaiting_person {
        return BotAvatarState::Waiting;
    }
    if input.session == Some("running") {
        return input.phase.map_or(BotAvatarState::Thinking, phase_state);
    }
    if input.failed || input.session.is_some_and(|s| FAILED_SESSIONS.contains(&s)) {
        BotAvatarState::Error
    } else {
        BotAvatarState::Idle
    }
}

/// Whether the end of the turn settles quietly, straight to idle with no done or error moment.
pub fn bot_avatar_ends_quietly(input: BotAvatarActivityInput<'_>) -> bool {
    if input.session.is_some_and(|s| FAILED_SESSIONS.contains(&s)) {
        return false;
    }
    input.stopped || input.session == Some("paused")
}

/// Turns a stream of targets into what the avatar shows (no debounce flicker; done/error moment).
#[derive(Clone, Debug)]
pub struct BotAvatarSettler {
    shown: BotAvatarState,
    target: BotAvatarState,
    due: Option<(i64, BotAvatarState)>,
    debounce_ms: i64,
    settle_ms: i64,
}

impl BotAvatarSettler {
    pub fn new(initial: BotAvatarState) -> Self {
        Self::with_timings(initial, 250, 1500)
    }

    pub fn with_timings(initial: BotAvatarState, debounce_ms: i64, settle_ms: i64) -> Self {
        let shown = if initial.is_working() { initial } else { BotAvatarState::Idle };
        Self { shown, target: shown, due: None, debounce_ms, settle_ms }
    }

    /// The state on screen now.
    pub fn current(&self) -> BotAvatarState {
        self.shown
    }

    /// The pending timer deadline, if any.
    pub fn deadline(&self) -> Option<i64> {
        self.due.map(|(at, _)| at)
    }

    fn show(&mut self, state: BotAvatarState) {
        self.shown = state;
    }

    fn clear(&mut self) {
        self.due = None;
    }

    fn schedule(&mut self, now_ms: i64, ms: i64, next: BotAvatarState) {
        self.clear();
        self.due = Some((now_ms + ms, next));
    }

    /// Feed the newest target; `quiet` skips the done or error moment.
    pub fn update(&mut self, next: BotAvatarState, quiet: bool, now_ms: i64) {
        let mut next = if next == BotAvatarState::Done { BotAvatarState::Idle } else { next };
        if quiet && !next.is_working() {
            self.target = next;
            self.clear();
            self.show(BotAvatarState::Idle);
            return;
        }
        if next == self.target {
            return;
        }
        let was_working = self.target.is_working();
        self.target = next;
        if next.is_working() {
            if self.shown == next {
                self.clear();
            } else {
                self.schedule(now_ms, self.debounce_ms, next);
            }
            return;
        }
        if was_working && self.shown.is_working() {
            self.clear();
            self.show(if next == BotAvatarState::Error { BotAvatarState::Error } else { BotAvatarState::Done });
            self.schedule(now_ms, self.settle_ms, BotAvatarState::Idle);
            return;
        }
        if next == BotAvatarState::Error && self.shown == BotAvatarState::Done {
            self.show(BotAvatarState::Error);
            self.schedule(now_ms, self.settle_ms, BotAvatarState::Idle);
            return;
        }
        if matches!(self.shown, BotAvatarState::Done | BotAvatarState::Error) {
            self.schedule(now_ms, self.settle_ms, BotAvatarState::Idle);
        } else {
            self.clear();
            self.show(BotAvatarState::Idle);
        }
        let _ignored = next;
        next = BotAvatarState::Idle;
        let _ignored = next;
    }

    /// Fires a pending timer when `now_ms` reaches its deadline.
    pub fn advance_to(&mut self, now_ms: i64) {
        if let Some((at, next)) = self.due
            && now_ms >= at
        {
            self.due = None;
            self.show(next);
        }
    }

    /// Cancels pending timers.
    pub fn dispose(&mut self) {
        self.clear();
    }
}

/// The avatar state a Bot's surface shows for its live activity (`useBotAvatarState`).
#[derive(Clone, Debug)]
pub struct BotAvatarActivityState {
    settler: BotAvatarSettler,
    last_phase: Option<String>,
    last_target: BotAvatarState,
    now_ms: i64,
}

impl BotAvatarActivityState {
    /// Mount the hook with `input` at `now_ms`.
    pub fn new(input: BotAvatarActivityInput<'_>, now_ms: i64) -> Self {
        let target = bot_avatar_target(input);
        let initial = if target.is_working() { target } else { BotAvatarState::Idle };
        let mut this = Self { settler: BotAvatarSettler::new(initial), last_phase: None, last_target: target, now_ms };
        this.apply(input, now_ms);
        this
    }

    /// The state on screen now.
    pub fn current(&self) -> BotAvatarState {
        self.settler.current()
    }

    /// Feed a new activity input (re-render).
    pub fn update(&mut self, input: BotAvatarActivityInput<'_>, now_ms: i64) {
        self.now_ms = now_ms;
        self.apply(input, now_ms);
    }

    /// Advance the fake clock, firing pending timers.
    pub fn advance_to(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        self.settler.advance_to(now_ms);
    }

    /// When the face next changes by itself.
    pub fn deadline(&self) -> Option<i64> {
        self.settler.deadline()
    }

    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    fn apply(&mut self, input: BotAvatarActivityInput<'_>, now_ms: i64) {
        if let Some(phase) = input.phase
            && !phase.is_empty()
        {
            self.last_phase = Some(phase.to_owned());
        }
        let target = bot_avatar_target(input);
        let running = input.session == Some("running");
        let resolved_without_turn =
            self.last_target == BotAvatarState::Waiting && target == BotAvatarState::Idle && !running;
        let quiet =
            bot_avatar_ends_quietly(input) || self.last_phase.as_deref() == Some("stopping") || resolved_without_turn;
        self.settler.update(target, quiet, now_ms);
        self.last_target = target;
        if !target.is_working() {
            self.last_phase = None;
        }
    }

    /// Cancels pending timers.
    pub fn dispose(&mut self) {
        self.settler.dispose();
    }
}
