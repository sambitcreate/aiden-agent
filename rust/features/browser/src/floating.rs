//! `BrowserFloatingFrame` (`renderer/components/browser-floating-frame.tsx`) and
//! `BrowserViewportResizeHandles` (`browser-panel.tsx`): the browser floating over chat, moved by
//! its header and resized from any edge or corner (`renderer/lib/browser-floating-layout.ts`),
//! and the responsive viewport's drag handles.

use aiden_browser::types::{BrowserTab, BrowserViewport, BrowserViewportMode};
use aiden_browser::ui_state::{
    BrowserFloatingEdge, BrowserFloatingFrame, BrowserFloatingSize, ViewportResizeDimension, browser_floating_frame,
    resize_browser_floating_frame, resize_browser_viewport,
};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{Drag, El, Key, KeyEvent, Phase, Tx, col, el, icon, row, text};

use crate::host::{BrowserHost, BrowserPanelCommand};

/// The floating frame (`section.browser-floating-frame`).
pub const BROWSER_FLOATING_KEY: &str = "browser-floating-frame";
/// The floating frame's move handle (`role="toolbar"`, "Move floating browser").
pub const BROWSER_FLOATING_HEADER_KEY: &str = "browser-floating-header";
/// `z-index: 48` of `.browser-floating-frame`: over the chat, under the floating Environment
/// surfaces (55–70) and the window-level dialogs.
pub const BROWSER_FLOATING_PAINT_ORDER: i16 = 48;

/// `EDGES` in `browser-floating-frame.tsx`, in its order, with their names.
pub const FLOATING_EDGES: [(BrowserFloatingEdge, &str); 8] = [
    (BrowserFloatingEdge::North, "north"),
    (BrowserFloatingEdge::South, "south"),
    (BrowserFloatingEdge::East, "east"),
    (BrowserFloatingEdge::West, "west"),
    (BrowserFloatingEdge::Northwest, "northwest"),
    (BrowserFloatingEdge::Northeast, "northeast"),
    (BrowserFloatingEdge::Southwest, "southwest"),
    (BrowserFloatingEdge::Southeast, "southeast"),
];

/// A frame's remembered width and position (`rememberedFrames` entry).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatingPreference {
    /// The frame's width.
    pub width: f64,
    /// The frame's position inside its container.
    pub position: (f64, f64),
}

/// A move or resize in progress (`gesture.current`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatingGesture {
    /// The frame when the press landed.
    pub frame: BrowserFloatingFrame,
    /// The dragged edge, or `None` for a move.
    pub edge: Option<BrowserFloatingEdge>,
}

/// Which viewport handle a drag holds (`dimension`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportHandle {
    /// The right edge.
    Width,
    /// The bottom edge.
    Height,
    /// The corner.
    Both,
}

impl ViewportHandle {
    fn name(self) -> &'static str {
        match self {
            Self::Width => "width",
            Self::Height => "height",
            Self::Both => "diagonally",
        }
    }

    fn dimension(self) -> ViewportResizeDimension {
        if self == Self::Height { ViewportResizeDimension::Height } else { ViewportResizeDimension::Width }
    }
}

/// A viewport drag in progress (`dragRef.current`): the viewport when it started.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportDrag {
    /// The tab being resized.
    pub tab_id: String,
    /// The handle held.
    pub handle: ViewportHandle,
    /// The tab's viewport at the press.
    pub start: BrowserViewport,
    /// The last viewport committed (`latestRef`), to send only changes.
    pub latest: BrowserViewport,
}

/// `chromeHeight={114 + (tab.viewport.mode === "responsive" ? 54 : 0)}`.
pub fn floating_chrome_height(tab: &BrowserTab) -> f64 {
    114.0 + if tab.viewport.mode == BrowserViewportMode::Responsive { 54.0 } else { 0.0 }
}

/// `floatingSourceRef.current ?? tab.viewport`: the page size the frame keeps the aspect of,
/// fixed when the tab started floating.
pub fn floating_source(ui_source: Option<&(String, f64, f64)>, tab: &BrowserTab) -> BrowserFloatingSize {
    match ui_source {
        Some((id, width, height)) if *id == tab.id => BrowserFloatingSize { width: *width, height: *height },
        _ => BrowserFloatingSize { width: f64::from(tab.viewport.width), height: f64::from(tab.viewport.height) },
    }
}

/// `browserFloatingFrame({ source, container, chromeHeight, ...preference })`.
pub fn floating_frame_for(
    preference: Option<FloatingPreference>,
    source: BrowserFloatingSize,
    container: BrowserFloatingFrame,
    chrome_height: f64,
) -> BrowserFloatingFrame {
    browser_floating_frame(
        source,
        BrowserFloatingSize { width: container.width, height: container.height },
        chrome_height,
        preference.map(|p| p.width),
        preference.map(|p| p.position),
    )
}

fn arrow_delta(ev: &KeyEvent) -> Option<(f64, f64)> {
    let step = if ev.mods.shift { 40.0 } else { 10.0 };
    match ev.key {
        Key::Left => Some((-step, 0.0)),
        Key::Right => Some((step, 0.0)),
        Key::Up => Some((0.0, -step)),
        Key::Down => Some((0.0, step)),
        _ => None,
    }
}

/// Where a gesture or key moved the frame: `update(next)` remembers it per frame key.
fn remember<H: BrowserHost>(h: &mut H, frame_key: &str, next: BrowserFloatingFrame) {
    h.browser_ui_mut()
        .floating_frames
        .insert(frame_key.to_owned(), FloatingPreference { width: next.width, position: (next.x, next.y) });
}

/// The frame as it is drawn now, from the host's state (the handlers re-read it, as React's
/// closures read the rendered `frame`).
fn current_frame<H: BrowserHost>(
    h: &H,
    frame_key: &str,
    container: BrowserFloatingFrame,
) -> Option<(BrowserFloatingFrame, BrowserFloatingSize, f64)> {
    let state = h.browser_state()?;
    let tab = state.active_tab_id.as_deref().and_then(|id| state.tabs.iter().find(|t| t.id == id))?;
    let ui = h.browser_ui();
    let source = floating_source(ui.floating_source.as_ref(), tab);
    let chrome = floating_chrome_height(tab);
    let frame = floating_frame_for(ui.floating_frames.get(frame_key).copied(), source, container, chrome);
    Some((frame, source, chrome))
}

/// `BrowserFloatingFrame`: the floating browser over chat, `content` inside, laid out in the
/// window at `container` (the chat area `useFloatingContainerBounds` measures). `None` unless
/// the active tab floats. `frame_key` is the workspace id (`frameKey={workspaceId}`).
pub fn browser_floating_frame_view<H: BrowserHost>(
    host: &H,
    frame_key: &str,
    container: BrowserFloatingFrame,
    content: El,
) -> Option<El> {
    let state = host.browser_state()?;
    let tab = state.active_tab_id.as_deref().and_then(|id| state.tabs.iter().find(|t| t.id == id))?;
    if !tab.floating {
        return None;
    }
    let (p, t, reduced) = host.browser_kit();
    let ui = host.browser_ui();
    let source = floating_source(ui.floating_source.as_ref(), tab);
    let chrome = floating_chrome_height(tab);
    let frame = floating_frame_for(ui.floating_frames.get(frame_key).copied(), source, container, chrome);
    let pip = tab.picture_in_picture == Some(true);
    let container_size = BrowserFloatingSize { width: container.width, height: container.height };

    let key_move = frame_key.to_owned();
    let key_drag = frame_key.to_owned();
    let tab_dock = tab.id.clone();
    let tab_close = tab.id.clone();
    let tab_pip = tab.id.clone();
    let header = row()
        .key(BROWSER_FLOATING_HEADER_KEY)
        .role("toolbar")
        .label("Move floating browser")
        .focusable(true)
        .w_full()
        .h(32.0)
        .items_center()
        .gap(4.0)
        .pl(10.0)
        .pr(5.0)
        .on_drag(move |h: &mut H, d: &mut Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => {
                let Some((frame, _, _)) = current_frame(h, &key_drag, container) else { return };
                h.browser_ui_mut().floating_gesture = Some(FloatingGesture { frame, edge: None });
            }
            Phase::Move => {
                let Some(start) = h.browser_ui().floating_gesture else { return };
                let Some((_, source, chrome)) = current_frame(h, &key_drag, container) else { return };
                let next = match start.edge {
                    Some(edge) => resize_browser_floating_frame(
                        start.frame,
                        edge,
                        (f64::from(d.dx), f64::from(d.dy)),
                        source,
                        container_size,
                        chrome,
                    ),
                    None => browser_floating_frame(
                        source,
                        container_size,
                        chrome,
                        Some(start.frame.width),
                        Some((start.frame.x + f64::from(d.dx), start.frame.y + f64::from(d.dy))),
                    ),
                };
                remember(h, &key_drag, next);
            }
            Phase::Up => h.browser_ui_mut().floating_gesture = None,
        })
        .on_key(move |h: &mut H, ev: &KeyEvent, _tx| {
            let Some((dx, dy)) = arrow_delta(ev) else { return false };
            let Some((frame, source, chrome)) = current_frame(h, &key_move, container) else { return false };
            let next = browser_floating_frame(
                source,
                container_size,
                chrome,
                Some(frame.width),
                Some((frame.x + dx, frame.y + dy)),
            );
            remember(h, &key_move, next);
            true
        })
        .child(icon(&lucide::GRIP_HORIZONTAL, 14.0).color(p.text3))
        .child(text("Browser").font(t.small).color(p.text2).grow(1.0).min_w(0.0).truncate())
        .child(header_button::<H>(
            "browser-floating-dock",
            "Return browser to Environment",
            Some("Return to Environment"),
            &lucide::PANEL_RIGHT,
            Variant::Transparent,
            reduced,
            &p,
            &t,
            move |h, tx| {
                h.on_browser_command(BrowserPanelCommand::Float { tab_id: tab_dock.clone(), floating: false }, tx);
                h.on_browser_docked(tx);
            },
        ))
        .child(header_button::<H>(
            "browser-floating-pip",
            if pip { "Close separate preview window" } else { "Open separate preview window" },
            None,
            &lucide::PICTURE_IN_PICTURE_2,
            if pip { Variant::Muted } else { Variant::Transparent },
            reduced,
            &p,
            &t,
            move |h, tx| {
                h.on_browser_command(
                    BrowserPanelCommand::PictureInPicture { tab_id: tab_pip.clone(), enabled: !pip },
                    tx,
                );
            },
        ))
        .child(header_button::<H>(
            "browser-floating-close",
            "Close floating browser preview",
            None,
            &lucide::X,
            Variant::Transparent,
            reduced,
            &p,
            &t,
            move |h, tx| {
                h.on_browser_command(BrowserPanelCommand::Float { tab_id: tab_close.clone(), floating: false }, tx);
            },
        ));

    let body =
        col().key("browser-floating-body").w_full().grow(1.0).min_w(0.0).min_h(0.0).clip_rounded(12.0).child(content);

    let mut section = col()
        .key(BROWSER_FLOATING_KEY)
        .role("region")
        .label("Floating browser preview")
        .description(frame_key.to_owned())
        .absolute((container.x + frame.x) as f32, (container.y + frame.y) as f32)
        .w(frame.width as f32)
        .h(frame.height as f32)
        .min_w(0.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(p.popover)
        .paint_order(BROWSER_FLOATING_PAINT_ORDER)
        .child(header)
        .child(body);
    for shadow in Pal::shadows(p.elevation.popover) {
        section = section.box_shadow(shadow);
    }
    if container.width <= 0.0 || container.height <= 0.0 {
        // `visibility: hidden` until the chat area is measured.
        section = section.a11y_hidden().opacity(0.0);
    }
    for (edge, name) in FLOATING_EDGES {
        section = section.child(floating_resize_handle::<H>(frame_key, edge, name, frame, container));
    }
    Some(section)
}

#[allow(clippy::too_many_arguments, reason = "one header button, as React's inline Button props")]
fn header_button<H: BrowserHost>(
    key: &str,
    label: &str,
    tooltip: Option<&str>,
    glyph: &'static rune::Icon,
    variant: Variant,
    reduced: bool,
    p: &Pal,
    t: &Type,
    on_press: impl Fn(&mut H, &mut Tx) + 'static,
) -> El {
    // `title` (a native hover tooltip) has no Rune counterpart; the accessible name is the label.
    let _ = tooltip;
    Button::<H>::new(key.to_owned(), label.to_owned())
        .variant(variant)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .reduced(reduced)
        .on_press(on_press)
        .build(p, t)
        .w(25.0)
        .h(25.0)
}

/// One `.browser-floating-resize-<edge>` handle: pinned to its edge or corner per styles.css.
fn floating_resize_handle<H: BrowserHost>(
    frame_key: &str,
    edge: BrowserFloatingEdge,
    name: &str,
    frame: BrowserFloatingFrame,
    container: BrowserFloatingFrame,
) -> El {
    use BrowserFloatingEdge as E;
    let handle = match edge {
        E::North => el().pin(Some(6.0), Some(-4.0), Some(6.0), None).h(8.0),
        E::South => el().pin(Some(6.0), None, Some(6.0), Some(-4.0)).h(8.0),
        E::East => el().pin(None, Some(6.0), Some(-4.0), Some(6.0)).w(8.0),
        E::West => el().pin(Some(-4.0), Some(6.0), None, Some(6.0)).w(8.0),
        E::Northwest => el().pin(Some(-6.0), Some(-6.0), None, None).w(14.0).h(14.0),
        E::Northeast => el().pin(None, Some(-6.0), Some(-6.0), None).w(14.0).h(14.0),
        E::Southwest => el().pin(Some(-6.0), None, None, Some(-6.0)).w(14.0).h(14.0),
        E::Southeast => el().pin(None, None, Some(-6.0), Some(-6.0)).w(14.0).h(14.0),
    };
    let container_size = BrowserFloatingSize { width: container.width, height: container.height };
    let key_drag = frame_key.to_owned();
    let key_key = frame_key.to_owned();
    handle
        .key(format!("browser-floating-resize-{name}"))
        .role("separator")
        .label(format!("Resize floating browser {name}"))
        .range_value(frame.width.round(), 1.0, container.width.round())
        .focusable(true)
        .paint_order(2)
        .on_drag(move |h: &mut H, d: &mut Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => {
                let Some((frame, _, _)) = current_frame(h, &key_drag, container) else { return };
                h.browser_ui_mut().floating_gesture = Some(FloatingGesture { frame, edge: Some(edge) });
            }
            Phase::Move => {
                let Some(start) = h.browser_ui().floating_gesture else { return };
                let Some((_, source, chrome)) = current_frame(h, &key_drag, container) else { return };
                let next = resize_browser_floating_frame(
                    start.frame,
                    start.edge.unwrap_or(edge),
                    (f64::from(d.dx), f64::from(d.dy)),
                    source,
                    container_size,
                    chrome,
                );
                remember(h, &key_drag, next);
            }
            Phase::Up => h.browser_ui_mut().floating_gesture = None,
        })
        .on_key(move |h: &mut H, ev: &KeyEvent, _tx| {
            let Some(delta) = arrow_delta(ev) else { return false };
            let Some((frame, source, chrome)) = current_frame(h, &key_key, container) else { return false };
            remember(h, &key_key, resize_browser_floating_frame(frame, edge, delta, source, container_size, chrome));
            true
        })
}

/// `<div className="browser-empty">` the Environment shows while its browser floats over chat.
pub fn browser_floating_placeholder<H: BrowserHost>(tab_id: &str, reduced: bool, p: &Pal, t: &Type) -> El {
    let id = tab_id.to_owned();
    col()
        .key("browser-floating-placeholder")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .justify_center()
        .gap(9.0)
        .padding(30.0)
        .child(icon(&lucide::PICTURE_IN_PICTURE_2, 26.0).color(p.text3).mb(4.0))
        .child(text("Browser is floating over chat").font(t.strong).color(p.text))
        .child(
            Button::<H>::new("browser-floating-return", "Return to Environment")
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.on_browser_command(BrowserPanelCommand::Float { tab_id: id.clone(), floating: false }, tx);
                    h.on_browser_docked(tx);
                })
                .build(p, t),
        )
}

/// `BrowserViewportResizeHandles`: the responsive page's right, bottom and corner handles.
/// A drag doubles the horizontal travel (the page stays centred) and commits each change.
pub fn viewport_resize_handles<H: BrowserHost>(tab: &BrowserTab, p: &Pal) -> Vec<El> {
    [ViewportHandle::Width, ViewportHandle::Height, ViewportHandle::Both]
        .into_iter()
        .map(|handle| {
            let base = match handle {
                ViewportHandle::Width => el().pin(None, Some(10.0), Some(0.0), Some(10.0)).w(10.0),
                ViewportHandle::Height => el().pin(Some(10.0), None, Some(10.0), Some(0.0)).h(10.0),
                ViewportHandle::Both => el().pin(None, None, Some(0.0), Some(0.0)).w(10.0).h(10.0),
            };
            let now = if handle == ViewportHandle::Height { tab.viewport.height } else { tab.viewport.width };
            let tab_drag = tab.id.clone();
            let tab_key = tab.id.clone();
            let viewport = tab.viewport.clone();
            base.key(format!(
                "browser-viewport-resize-{}",
                match handle {
                    ViewportHandle::Width => "width",
                    ViewportHandle::Height => "height",
                    ViewportHandle::Both => "both",
                }
            ))
            .role("separator")
            .label(format!("Resize browser viewport {}", handle.name()))
            .orientation(if handle == ViewportHandle::Height {
                rune::Orientation::Horizontal
            } else {
                rune::Orientation::Vertical
            })
            .range_value(f64::from(now), 240.0, 3840.0)
            .focusable(true)
            .hover_fill(p.control)
            .paint_order(2)
            .on_drag(move |h: &mut H, d: &mut Drag, tx: &mut Tx| {
                let Some(tab) = h.browser_state().and_then(|s| s.tabs.iter().find(|t| t.id == tab_drag)).cloned()
                else {
                    return;
                };
                match d.phase {
                    Phase::Down => {
                        h.browser_ui_mut().viewport_drag = Some(ViewportDrag {
                            tab_id: tab.id.clone(),
                            handle,
                            start: tab.viewport.clone(),
                            latest: tab.viewport.clone(),
                        });
                    }
                    Phase::Move | Phase::Up => {
                        let Some(drag) = h.browser_ui().viewport_drag.clone() else { return };
                        let next = resize_browser_viewport(
                            &tab.viewport,
                            f64::from(drag.start.width)
                                + if drag.handle != ViewportHandle::Height { f64::from(d.dx) * 2.0 } else { 0.0 },
                            f64::from(drag.start.height)
                                + if drag.handle != ViewportHandle::Width { f64::from(d.dy) } else { 0.0 },
                            drag.handle.dimension(),
                        );
                        if d.phase == Phase::Up {
                            h.browser_ui_mut().viewport_drag = None;
                        }
                        let commit = next.filter(|v| *v != drag.latest);
                        if let Some(viewport) = commit {
                            if let Some(live) = h.browser_ui_mut().viewport_drag.as_mut() {
                                live.latest = viewport.clone();
                            }
                            h.on_browser_command(
                                BrowserPanelCommand::Viewport { tab_id: tab.id.clone(), viewport },
                                tx,
                            );
                        }
                    }
                }
            })
            .on_key(move |h: &mut H, ev: &KeyEvent, tx| {
                let amount = if ev.mods.shift { 40.0 } else { 10.0 };
                let delta = match ev.key {
                    Key::Right | Key::Down => amount,
                    Key::Left | Key::Up => -amount,
                    _ => return false,
                };
                let next = resize_browser_viewport(
                    &viewport,
                    f64::from(viewport.width) + if handle != ViewportHandle::Height { delta } else { 0.0 },
                    f64::from(viewport.height) + if handle != ViewportHandle::Width { delta } else { 0.0 },
                    handle.dimension(),
                );
                if let Some(viewport) = next {
                    h.on_browser_command(BrowserPanelCommand::Viewport { tab_id: tab_key.clone(), viewport }, tx);
                }
                true
            })
        })
        .collect()
}
