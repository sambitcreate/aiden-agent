//! Geometry for the floating device player over the chat. Port of
//! `renderer/lib/device-mini-player-layout.ts`.
//!
//! The frame keeps the screen's aspect ratio under a compact header, stays inside the chat area,
//! and snaps to the nearest edge or corner when released close to it. Frames are relative to the
//! chat area. The sizing functions mirror `renderer/lib/browser-floating-layout.ts`, which
//! `aiden-browser` ports for the floating browser; that crate is not a dependency of this one.

use serde_json::{Value, json};

use crate::shared::DeviceKind;

/// The header with the title, Dock and Close above the screen.
pub const DEVICE_MINI_PLAYER_CHROME_HEIGHT: f64 = 36.0;
/// A release this close to an edge lands on it; near two edges, in the corner.
pub const DEVICE_MINI_PLAYER_SNAP_DISTANCE: f64 = 48.0;
/// `BROWSER_FLOATING_GAP`.
pub const DEVICE_MINI_PLAYER_GAP: f64 = 12.0;
pub const DEVICE_MINI_PLAYER_KEY_STEP: f64 = 16.0;
pub const DEVICE_MINI_PLAYER_KEY_STEP_LARGE: f64 = 48.0;

/// Width and height of a screen or of the chat area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiniPlayerSize {
    pub width: f64,
    pub height: f64,
}

/// The player's frame, relative to the chat area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiniPlayerFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// What the user chose; the rendered frame is always re-fitted to the current chat area.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MiniPlayerGeometry {
    pub width: Option<f64>,
    pub position: Option<(f64, f64)>,
}

/// The edge or corner a resize is dragged from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiniPlayerEdge {
    North,
    Northeast,
    East,
    Southeast,
    South,
    Southwest,
    West,
    Northwest,
}

impl MiniPlayerEdge {
    pub const ALL: [Self; 8] = [
        Self::North,
        Self::Northeast,
        Self::East,
        Self::Southeast,
        Self::South,
        Self::Southwest,
        Self::West,
        Self::Northwest,
    ];

    /// The short compass name used in element keys.
    pub fn short(self) -> &'static str {
        match self {
            Self::North => "n",
            Self::Northeast => "ne",
            Self::East => "e",
            Self::Southeast => "se",
            Self::South => "s",
            Self::Southwest => "sw",
            Self::West => "w",
            Self::Northwest => "nw",
        }
    }

    fn west(self) -> bool {
        matches!(self, Self::West | Self::Northwest | Self::Southwest)
    }
    fn east(self) -> bool {
        matches!(self, Self::East | Self::Northeast | Self::Southeast)
    }
    fn north(self) -> bool {
        matches!(self, Self::North | Self::Northwest | Self::Northeast)
    }
    fn south(self) -> bool {
        matches!(self, Self::South | Self::Southwest | Self::Southeast)
    }
}

/// `Math.round`: halves round toward positive infinity.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// The screen as it is displayed, so a rotated phone floats as a landscape box. Before the first
/// frame reports a size, the viewer's own placeholder shape stands in.
pub fn device_mini_player_source(kind: DeviceKind, screen: Option<(f64, f64)>) -> MiniPlayerSize {
    match screen {
        Some((width, height)) if width > 0.0 && height > 0.0 => MiniPlayerSize { width, height },
        _ if kind == DeviceKind::Ipad => MiniPlayerSize { width: 820.0, height: 1180.0 },
        _ => MiniPlayerSize { width: 390.0, height: 844.0 },
    }
}

/// The on-screen frame for a stored choice. Clamping happens on every layout pass instead of being
/// written back, so a briefly narrow window never destroys the size the user picked. A fresh
/// player sits in the top-right.
pub fn device_mini_player_frame(
    source: MiniPlayerSize,
    container: MiniPlayerSize,
    geometry: MiniPlayerGeometry,
) -> MiniPlayerFrame {
    let gap = DEVICE_MINI_PLAYER_GAP;
    let chrome = DEVICE_MINI_PLAYER_CHROME_HEIGHT;
    let available_width = (container.width - gap * 2.0).max(1.0);
    let available_height = (container.height - gap * 2.0).max(1.0);
    let ratio = source.width.max(1.0) / source.height.max(1.0);
    let wanted = geometry.width.unwrap_or_else(|| 320.0_f64.min(320.0 * ratio)).max(240.0).max(150.0 * ratio);
    let width =
        js_round(wanted.min(source.width).min(available_width).min((available_height - chrome).max(1.0) * ratio))
            .max(1.0);
    let height = available_height.min(js_round(width / ratio) + chrome);
    let (right, bottom) = (container.width - width - gap, container.height - height - gap);
    let (x, y) = geometry.position.unwrap_or((right, gap));
    MiniPlayerFrame { x: x.max(gap).min(right.max(gap)), y: y.max(gap).min(bottom.max(gap)), width, height }
}

/// Moves by a pointer or keyboard delta from where the gesture started, clamped inside the chat.
pub fn move_device_mini_player(
    start: MiniPlayerFrame,
    delta: (f64, f64),
    source: MiniPlayerSize,
    container: MiniPlayerSize,
) -> MiniPlayerFrame {
    let position = Some((start.x + delta.0, start.y + delta.1));
    device_mini_player_frame(source, container, MiniPlayerGeometry { width: Some(start.width), position })
}

/// Resizes from an edge or corner while holding the aspect ratio; the opposite edge stays put.
pub fn resize_device_mini_player(
    start: MiniPlayerFrame,
    edge: MiniPlayerEdge,
    delta: (f64, f64),
    source: MiniPlayerSize,
    container: MiniPlayerSize,
) -> MiniPlayerFrame {
    let gap = DEVICE_MINI_PLAYER_GAP;
    let chrome = DEVICE_MINI_PLAYER_CHROME_HEIGHT;
    let (west, east, north, south) = (edge.west(), edge.east(), edge.north(), edge.south());
    let (right, bottom) = (start.x + start.width, start.y + start.height);
    let ratio = source.width / source.height;
    let (horizontal, vertical) = (east || west, north || south);
    let desired_width = start.width
        + if west {
            -delta.0
        } else if east {
            delta.0
        } else {
            0.0
        };
    let desired_height = start.height
        + if north {
            -delta.1
        } else if south {
            delta.1
        } else {
            0.0
        };
    let width_leads = horizontal
        && (!vertical
            || (desired_width - start.width).abs() / start.width
                >= (desired_height - start.height).abs() / (start.height - chrome).max(1.0));
    // Keep the opposite dragged edge anchored as growth reaches the container.
    let limit_width = if west {
        right - gap
    } else if east {
        container.width - start.x - gap
    } else {
        container.width - gap * 2.0
    };
    let limit_height = if north {
        bottom - gap
    } else if south {
        container.height - start.y - gap
    } else {
        container.height - gap * 2.0
    };
    let requested = if width_leads { desired_width } else { (desired_height - chrome) * ratio }
        .min(limit_width)
        .min((limit_height - chrome).max(1.0) * ratio);
    let limits = MiniPlayerSize { width: limit_width + gap * 2.0, height: limit_height + gap * 2.0 };
    let sized = device_mini_player_frame(source, limits, MiniPlayerGeometry { width: Some(requested), position: None });
    let x = if west { right - sized.width } else { start.x };
    let y = if north { bottom - sized.height } else { start.y };
    device_mini_player_frame(source, container, MiniPlayerGeometry { width: Some(sized.width), position: Some((x, y)) })
}

/// Lands a released player on the edges it was dropped near. Each axis snaps on its own, so a drop
/// near a corner lands in that corner; anywhere else the player stays where it was put.
pub fn snap_device_mini_player(frame: MiniPlayerFrame, container: MiniPlayerSize) -> MiniPlayerFrame {
    let gap = DEVICE_MINI_PLAYER_GAP;
    let snap = |value: f64, start: f64, end: f64| {
        let (to_start, to_end) = ((value - start).abs(), (end - value).abs());
        if to_start <= DEVICE_MINI_PLAYER_SNAP_DISTANCE && to_start <= to_end {
            start
        } else if to_end <= DEVICE_MINI_PLAYER_SNAP_DISTANCE {
            end
        } else {
            value
        }
    };
    MiniPlayerFrame {
        x: snap(frame.x, gap, (container.width - frame.width - gap).max(gap)),
        y: snap(frame.y, gap, (container.height - frame.height - gap).max(gap)),
        ..frame
    }
}

/// What a frame stores: its width and position, never the clamped height.
pub fn device_mini_player_geometry(frame: MiniPlayerFrame) -> MiniPlayerGeometry {
    MiniPlayerGeometry { width: Some(js_round(frame.width)), position: Some((js_round(frame.x), js_round(frame.y))) }
}

/// Keyboard control for the focused player: arrows move it (Shift for larger steps) and plus or
/// minus resize it from the top-left corner. `None` for keys the player does not handle.
pub fn keyboard_device_mini_player(
    key: &str,
    shift: bool,
    frame: MiniPlayerFrame,
    source: MiniPlayerSize,
    container: MiniPlayerSize,
) -> Option<MiniPlayerFrame> {
    let step = if shift { DEVICE_MINI_PLAYER_KEY_STEP_LARGE } else { DEVICE_MINI_PLAYER_KEY_STEP };
    let delta = match key {
        "ArrowLeft" => (-step, 0.0),
        "ArrowRight" => (step, 0.0),
        "ArrowUp" => (0.0, -step),
        "ArrowDown" => (0.0, step),
        "+" | "=" => {
            return Some(resize_device_mini_player(frame, MiniPlayerEdge::Southeast, (step, 0.0), source, container));
        }
        "-" | "_" => {
            return Some(resize_device_mini_player(frame, MiniPlayerEdge::Southeast, (-step, 0.0), source, container));
        }
        _ => return None,
    };
    Some(move_device_mini_player(frame, delta, source, container))
}

/// Reads a stored choice; damaged values fall back to the default for that part.
pub fn parse_device_mini_player_geometry(raw: Option<&str>) -> MiniPlayerGeometry {
    let Some(data) = raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
        return MiniPlayerGeometry::default();
    };
    if data.get("version").and_then(Value::as_f64) != Some(1.0) {
        return MiniPlayerGeometry::default();
    }
    let finite = |value: Option<&Value>, max: f64| value.and_then(Value::as_f64).filter(|v| (0.0..=max).contains(v));
    let position = data.get("position");
    let axis = |name: &str| finite(position.and_then(|p| p.get(name)), 20_000.0);
    MiniPlayerGeometry {
        width: finite(data.get("width"), 10_000.0).filter(|width| *width > 0.0),
        position: axis("x").zip(axis("y")),
    }
}

pub fn serialize_device_mini_player_geometry(geometry: MiniPlayerGeometry) -> String {
    json!({
        "version": 1,
        "width": geometry.width,
        "position": geometry.position.map(|(x, y)| json!({ "x": x, "y": y })),
    })
    .to_string()
}
