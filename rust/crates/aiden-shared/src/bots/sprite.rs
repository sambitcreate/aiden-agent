//! Hi-bit pixel sprites, the one Bot avatar look (`renderer/shared/bot-sprite.ts`).
//!
//! Pure data and geometry shared by every desktop surface that draws a Bot's fallback face: the
//! eight curated bodies, the twelve tone sets, the 16×16 expansion, the face and prop geometry,
//! and the avatar states with their mapping from a Bot's live activity.

use std::cell::RefCell;
use std::rc::Rc;

use super::activity::BotActivityPhase;
use super::bot_types::{BOT_AVATAR_COLOR_HEX, BotAvatarColor, BotAvatarShape};

/// `BOT_SPRITE_GRID_SIZE`.
pub const BOT_SPRITE_GRID_SIZE: usize = 16;
/// `BOT_SPRITE_VIEWBOX`.
pub const BOT_SPRITE_VIEWBOX: f64 = 48.0;
/// `BOT_SPRITE_SMALL_MAX_PX`.
pub const BOT_SPRITE_SMALL_MAX_PX: f64 = 24.0;
/// `BOT_SPRITE_SMALL_GLINT_HEX`.
pub const BOT_SPRITE_SMALL_GLINT_HEX: &str = "#FFFFFF";
const CELL: f64 = BOT_SPRITE_VIEWBOX / BOT_SPRITE_GRID_SIZE as f64;

/// `BOT_SPRITE_BODIES`: twelve rows of six half-columns, mirrored around the centre.
pub const BOT_SPRITE_BODIES: [(&str, &str); 8] = [
    ("wisp", "000000/000011/000111/002111/002111/001111/111111/111211/012111/001111/001101/001000"),
    ("orb", "000000/000011/000111/001111/001111/011111/121111/012111/002112/001111/000010/001000"),
    ("drop", "000010/000111/000111/002111/001111/011111/111111/121111/001111/001111/000111/001100"),
    ("hex", "000010/000111/000121/011111/011111/001111/021111/021211/011111/001101/000000/000000"),
    ("cloud", "000001/000011/000211/001111/002111/011111/021111/021111/011112/012101/001111/000000"),
    ("peak", "000010/000011/000111/001111/001111/001111/011111/111111/002111/011111/001000/001100"),
    ("squircle", "000000/000111/000111/001111/012111/011111/021111/011111/012111/012111/001111/001000"),
    ("capsule", "000001/000122/001111/011111/011111/001111/011111/011211/012111/001111/001011/001000"),
];

/// `BotSpriteTones`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

fn color_hex(color: BotAvatarColor) -> &'static str {
    BOT_AVATAR_COLOR_HEX.iter().find(|(name, _)| *name == color.as_str()).map(|(_, hex)| *hex).unwrap_or("#000000")
}

/// `BOT_SPRITE_TONES[color]`.
pub fn bot_sprite_tones(color: BotAvatarColor) -> BotSpriteTones {
    let tint = color_hex(color);
    let (shade, deep, light, mark_light) = match color {
        BotAvatarColor::Lilac => ("#A87EEE", "#42246C", "#F8F5FE", "#8C58D8"),
        BotAvatarColor::Sky => ("#2EB7EB", "#003E54", "#EFF9FD", "#0686B0"),
        BotAvatarColor::Mint => ("#35CB84", "#004427", "#E8FDF0", "#0E915A"),
        BotAvatarColor::Sun => ("#E4B416", "#463502", "#FEF6E2", "#96760D"),
        BotAvatarColor::Periwinkle => ("#8C96EE", "#2C2C74", "#F5F6FC", "#676ED0"),
        BotAvatarColor::Coral => ("#EB6F6E", "#681118", "#FFF4F3", "#CE4146"),
        BotAvatarColor::Peach => ("#E89858", "#562B01", "#FDF5EF", "#B4620A"),
        BotAvatarColor::Aqua => ("#16C8BE", "#06413E", "#E3FDFA", "#008D86"),
        BotAvatarColor::Rose => ("#E973A6", "#63123B", "#FEF4F7", "#C64080"),
        BotAvatarColor::Lime => ("#9DCB1D", "#2E3F01", "#F2FAE6", "#678800"),
        BotAvatarColor::Plum => ("#C27CDD", "#4F1E60", "#FBF4FE", "#A251C0"),
        BotAvatarColor::Graphite => ("#A2A1B3", "#36354B", "#F6F6F9", "#797988"),
    };
    BotSpriteTones { tint, shade, deep, light, mark_light, mark_dark: tint }
}

fn body_string(shape: BotAvatarShape) -> &'static str {
    BOT_SPRITE_BODIES
        .iter()
        .find(|(name, _)| *name == shape.as_str())
        .map(|(_, body)| *body)
        .unwrap_or(BOT_SPRITE_BODIES[0].1)
}

/// `botSpriteIsSmall`: whether a sprite drawn at `renderedPx` CSS pixels uses the small cut.
pub fn bot_sprite_is_small(rendered_px: f64) -> bool {
    rendered_px <= BOT_SPRITE_SMALL_MAX_PX
}

/// `botSpriteGrid`: expands a body into its 16×16 grid, one string per row.
pub fn bot_sprite_grid(shape: BotAvatarShape, small: bool) -> Vec<String> {
    let n = BOT_SPRITE_GRID_SIZE;
    let mut body = vec![vec![false; n]; n];
    let mut outline = vec![vec![false; n]; n];
    for (ry, row) in body_string(shape).split('/').enumerate() {
        for (h, value) in row.chars().enumerate() {
            let y = ry + 2;
            if y >= n || 2 + h >= n || 13usize < h {
                continue;
            }
            let target = match value {
                '1' => Some(&mut body),
                '2' => Some(&mut outline),
                _ => None,
            };
            if let Some(target) = target {
                target[y][2 + h] = true;
                let mirror = 13usize.saturating_sub(h);
                if mirror < n {
                    target[y][mirror] = true;
                }
            }
        }
    }
    let is_body = |y: isize, x: isize| -> bool {
        y >= 0 && x >= 0 && (y as usize) < n && (x as usize) < n && body[y as usize][x as usize]
    };
    let four = [(0isize, 1isize), (0, -1), (1, 0), (-1, 0)];
    let eight = [(0, 1), (0, -1), (1, 0), (-1, 0), (1, 1), (1, -1), (-1, 1), (-1, -1)];
    for (y, row) in outline.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            if !is_body(y as isize, x as isize) && four.iter().any(|(dy, dx)| is_body(y as isize + dy, x as isize + dx))
            {
                *cell = true;
            }
        }
    }
    for (y, row) in outline.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            if *cell && !eight.iter().any(|(dy, dx)| is_body(y as isize + dy, x as isize + dx)) {
                *cell = false;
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

fn bot_sprite_top(grid: &[String]) -> usize {
    grid.iter().position(|row| row.chars().any(|ch| matches!(ch, 'o' | 'b' | 'h'))).unwrap_or(BOT_SPRITE_GRID_SIZE - 1)
}

/// `BotSpriteRect`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BotSpriteRect {
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// `BotSpriteRun`.
#[derive(Debug, Clone, PartialEq)]
pub struct BotSpriteRun {
    /// Cell char (`o`, `b`, `h`).
    pub cell: char,
    /// Column pair (`x >> 1`), the typing stagger.
    pub column: usize,
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// `BotSpriteRow`.
#[derive(Debug, Clone, PartialEq)]
pub struct BotSpriteRow {
    /// Grid row.
    pub y: usize,
    /// Row pair (`y >> 1`), the scan stagger.
    pub pair: usize,
    /// Drawable runs.
    pub runs: Vec<BotSpriteRun>,
}

/// `botSpriteRows`: the grid as drawable rows on the 48 viewBox, merging cells within a column pair.
pub fn bot_sprite_rows(grid: &[String]) -> Vec<BotSpriteRow> {
    let mut rows = Vec::new();
    for (y, line) in grid.iter().enumerate() {
        let mut runs: Vec<BotSpriteRun> = Vec::new();
        for (x, ch) in line.chars().enumerate() {
            if ch == '.' {
                continue;
            }
            let matching = runs.last().is_some_and(|previous| {
                previous.cell == ch
                    && previous.column == x >> 1
                    && (previous.x + previous.width - x as f64 * CELL).abs() < f64::EPSILON
            });
            if matching {
                if let Some(previous) = runs.last_mut() {
                    previous.width += CELL;
                }
            } else {
                runs.push(BotSpriteRun {
                    cell: ch,
                    column: x >> 1,
                    x: x as f64 * CELL,
                    y: y as f64 * CELL,
                    width: CELL,
                    height: CELL,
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

/// `BotSpriteFace`.
#[derive(Debug, Clone, PartialEq)]
pub struct BotSpriteFace {
    /// Open eyes, left then right.
    pub eyes: [BotSpriteRect; 2],
    /// The glint at each eye's top-left.
    pub glints: [BotSpriteRect; 2],
    /// Stroke width of the happy and wince eyes.
    pub stroke_width: f64,
    /// `^ ^` for done.
    pub happy: [String; 2],
    /// `> <` for error.
    pub wince: [String; 2],
}

fn fmt_number(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded == 0.0 { "0".to_owned() } else { format!("{rounded}") }
}

/// `botSpriteFace`.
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
            fmt_number(eye.x + sw / 2.0),
            fmt_number(eye.y + eye.height * 0.78),
            fmt_number(eye.x + eye.width / 2.0),
            fmt_number(eye.y + eye.height * 0.2),
            fmt_number(eye.x + eye.width - sw / 2.0),
            fmt_number(eye.y + eye.height * 0.78)
        )
    });
    let wince = eyes.map(|eye| {
        let near = eye.x + sw / 2.0;
        let far = eye.x + eye.width - sw / 2.0;
        let (x0, x1) = if (eye.x - EYE_COLUMNS[0]).abs() < f64::EPSILON { (near, far) } else { (far, near) };
        format!(
            "M{} {}L{} {}L{} {}",
            fmt_number(x0),
            fmt_number(eye.y + sw / 2.0),
            fmt_number(x1),
            fmt_number(eye.y + eye.height / 2.0),
            fmt_number(x0),
            fmt_number(eye.y + eye.height - sw / 2.0)
        )
    });
    BotSpriteFace { eyes, glints, stroke_width: sw, happy, wince }
}

/// `BotSpriteProps`.
#[derive(Debug, Clone, PartialEq)]
pub struct BotSpriteProps {
    /// Three thought dots above the head's right side (thinking).
    pub think_dots: [BotSpriteRect; 3],
    /// The plug's arm in shade and its head in the mark tone (tool).
    pub plug_arm: BotSpriteRect,
    /// The plug's head.
    pub plug_head: BotSpriteRect,
    /// A text cursor beside the face (editing).
    pub cursor: BotSpriteRect,
}

/// `botSpriteProps`.
pub fn bot_sprite_props(grid: &[String]) -> BotSpriteProps {
    let unit = 2.6;
    let dot_y = (bot_sprite_top(grid) as f64 * CELL - 4.0).max(0.5);
    let arm = BotSpriteRect { x: 42.0, y: 27.0, width: 4.5, height: 3.0 };
    let think_dots =
        [0.0, 1.0, 2.0].map(|i| BotSpriteRect { x: 36.0 + i * unit * 1.5, y: dot_y, width: unit, height: unit });
    let plug_head = BotSpriteRect {
        x: arm.x + arm.width - arm.height * 0.2,
        y: arm.y - arm.height * 0.35,
        width: arm.height * 1.1,
        height: arm.height * 1.7,
    };
    let cursor = BotSpriteRect { x: 45.0, y: 16.5, width: 2.0, height: 8.0 };
    BotSpriteProps { think_dots, plug_arm: arm, plug_head, cursor }
}

/// `BOT_AVATAR_STATES`.
pub const BOT_AVATAR_STATES: [&str; 9] =
    ["idle", "thinking", "reading", "tool", "writing", "editing", "waiting", "done", "error"];

/// `BotAvatarState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotAvatarState {
    /// Resting.
    Idle,
    /// Thinking.
    Thinking,
    /// Reading/searching.
    Reading,
    /// Running a tool/command/app.
    Tool,
    /// Writing a reply.
    Writing,
    /// Editing files.
    Editing,
    /// Waiting for the person.
    Waiting,
    /// Finished work moment.
    Done,
    /// Failed.
    Error,
}

impl BotAvatarState {
    /// The TS string value.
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

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "idle" => Self::Idle,
            "thinking" => Self::Thinking,
            "reading" => Self::Reading,
            "tool" => Self::Tool,
            "writing" => Self::Writing,
            "editing" => Self::Editing,
            "waiting" => Self::Waiting,
            "done" => Self::Done,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

/// `botAvatarStateIsWorking`: states shown while a turn runs or waits on the person.
pub fn bot_avatar_state_is_working(state: BotAvatarState) -> bool {
    !matches!(state, BotAvatarState::Idle | BotAvatarState::Done | BotAvatarState::Error)
}

fn phase_state(phase: BotActivityPhase) -> BotAvatarState {
    match phase {
        BotActivityPhase::Preparing
        | BotActivityPhase::Thinking
        | BotActivityPhase::Tidying
        | BotActivityPhase::Resuming
        | BotActivityPhase::Reconnecting
        | BotActivityPhase::Stopping => BotAvatarState::Thinking,
        BotActivityPhase::Reading | BotActivityPhase::Photo | BotActivityPhase::Searching => BotAvatarState::Reading,
        BotActivityPhase::Editing => BotAvatarState::Editing,
        BotActivityPhase::Command
        | BotActivityPhase::App
        | BotActivityPhase::Helper
        | BotActivityPhase::Computer
        | BotActivityPhase::Remembering
        | BotActivityPhase::Routine
        | BotActivityPhase::Working => BotAvatarState::Tool,
        BotActivityPhase::Writing => BotAvatarState::Writing,
        BotActivityPhase::Waiting => BotAvatarState::Waiting,
    }
}

fn failed_session(session: Option<&str>) -> bool {
    matches!(session, Some("model_error" | "interrupted" | "needs_model"))
}

/// `botAvatarTarget`: the state a Bot's avatar is heading to.
pub fn bot_avatar_target(input: &super::bot_types::BotAvatarActivityInput) -> BotAvatarState {
    if input.awaiting_person {
        return BotAvatarState::Waiting;
    }
    let session = input.session.as_deref();
    if session == Some("running") {
        return input.phase.as_deref().and_then(BotActivityPhase::parse).map_or(BotAvatarState::Thinking, phase_state);
    }
    if input.failed || failed_session(session) { BotAvatarState::Error } else { BotAvatarState::Idle }
}

/// `botAvatarEndsQuietly`: whether the end of the turn settles quietly straight to idle.
pub fn bot_avatar_ends_quietly(input: &super::bot_types::BotAvatarActivityInput) -> bool {
    let session = input.session.as_deref();
    if failed_session(session) {
        return false;
    }
    input.stopped || session == Some("paused")
}

/// `BotAvatarSettlerTimers`: timer port for deterministic tests and the desktop host.
pub trait BotAvatarSettlerTimers {
    /// Schedule `callback` after `ms`, returning a handle.
    fn set_timeout(&self, callback: Box<dyn FnOnce()>, ms: u64) -> u64;
    /// Cancel a handle.
    fn clear_timeout(&self, handle: u64);
}

struct SettlerCore {
    shown: BotAvatarState,
    target: BotAvatarState,
    handle: Option<u64>,
    timers: Rc<dyn BotAvatarSettlerTimers>,
    on_change: Rc<dyn Fn(BotAvatarState)>,
    debounce_ms: u64,
    settle_ms: u64,
}

/// `BotAvatarSettler`.
#[derive(Clone)]
pub struct BotAvatarSettler {
    core: Rc<RefCell<SettlerCore>>,
}

impl BotAvatarSettler {
    fn show(&self, state: BotAvatarState) {
        let changed = {
            let mut core = self.core.borrow_mut();
            if core.shown == state {
                None
            } else {
                core.shown = state;
                Some(state)
            }
        };
        if let Some(state) = changed {
            let callback = Rc::clone(&self.core.borrow().on_change);
            callback(state);
        }
    }

    fn clear(&self) {
        let handle = self.core.borrow_mut().handle.take();
        if let Some(handle) = handle {
            let timers = Rc::clone(&self.core.borrow().timers);
            timers.clear_timeout(handle);
        }
    }

    fn schedule(&self, ms: u64, next: BotAvatarState) {
        self.clear();
        let timers = Rc::clone(&self.core.borrow().timers);
        let settler = self.clone();
        let handle = timers.set_timeout(
            Box::new(move || {
                settler.core.borrow_mut().handle = None;
                settler.show(next);
            }),
            ms,
        );
        self.core.borrow_mut().handle = Some(handle);
    }

    /// Feed the newest target; `quiet` (`bot_avatar_ends_quietly`) skips the done or error moment.
    pub fn update(&self, mut next: BotAvatarState, quiet: bool) {
        if next == BotAvatarState::Done {
            next = BotAvatarState::Idle;
        }
        if quiet && !bot_avatar_state_is_working(next) {
            self.core.borrow_mut().target = next;
            self.clear();
            self.show(BotAvatarState::Idle);
            return;
        }
        let (previous_target, shown) = {
            let core = self.core.borrow();
            (core.target, core.shown)
        };
        if next == previous_target {
            return;
        }
        let was_working = bot_avatar_state_is_working(previous_target);
        self.core.borrow_mut().target = next;
        if bot_avatar_state_is_working(next) {
            if shown == next {
                self.clear();
            } else {
                let debounce = self.core.borrow().debounce_ms;
                self.schedule(debounce, next);
            }
            return;
        }
        if was_working && bot_avatar_state_is_working(shown) {
            self.clear();
            self.show(if next == BotAvatarState::Error { BotAvatarState::Error } else { BotAvatarState::Done });
            let settle = self.core.borrow().settle_ms;
            self.schedule(settle, BotAvatarState::Idle);
            return;
        }
        if next == BotAvatarState::Error && shown == BotAvatarState::Done {
            self.show(BotAvatarState::Error);
            let settle = self.core.borrow().settle_ms;
            self.schedule(settle, BotAvatarState::Idle);
            return;
        }
        if shown == BotAvatarState::Done || shown == BotAvatarState::Error {
            let settle = self.core.borrow().settle_ms;
            self.schedule(settle, BotAvatarState::Idle);
        } else {
            self.clear();
            self.show(BotAvatarState::Idle);
        }
    }

    /// The state on screen now.
    pub fn current(&self) -> BotAvatarState {
        self.core.borrow().shown
    }

    /// Cancels pending timers.
    pub fn dispose(&self) {
        self.clear();
    }
}

/// `createBotAvatarSettler`.
pub fn create_bot_avatar_settler(
    timers: Rc<dyn BotAvatarSettlerTimers>,
    on_change: Rc<dyn Fn(BotAvatarState)>,
    initial: Option<BotAvatarState>,
    debounce_ms: Option<u64>,
    settle_ms: Option<u64>,
) -> BotAvatarSettler {
    let initial = match initial {
        Some(state) if bot_avatar_state_is_working(state) => state,
        _ => BotAvatarState::Idle,
    };
    BotAvatarSettler {
        core: Rc::new(RefCell::new(SettlerCore {
            shown: initial,
            target: initial,
            handle: None,
            timers,
            on_change,
            debounce_ms: debounce_ms.unwrap_or(250),
            settle_ms: settle_ms.unwrap_or(1500),
        })),
    }
}
