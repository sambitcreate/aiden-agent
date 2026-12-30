//! `McpAppSlot` and `McpAppFrame` as drawn (`renderer/components/mcp-app-frame.tsx`): a stored
//! app's **Open app** card, or the running app's sandboxed page with Aiden's own UI around it. What
//! the app asks for shows below its page, outside the guest: the only way it goes through.

use aiden_icons::{Icon, lucide};
use aiden_markdown::MarkdownTheme;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::DialogLayer;
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::shape::ShapeExt as _;
use aiden_ui::space::{S1, S1_5, S2, S3, S4};
use rune::{Align, El, LiveRegion, ScrollSpec, Tx, col, el, icon, row, text};

use crate::host::TranscriptHost;
use crate::mcp_app_frame::{
    FrameToolApproval, McpAppAsk, McpAppAskKind, McpAppCalls, McpAppFrameState, confirm_ask, decline_ask,
    finished_calls, note_width, open_app, set_expanded,
};
use crate::visuals::{caption, guest_focus_ring, visual_frame};

/// `.approval-icon-tile`'s corner.
const ICON_TILE_RADIUS: f32 = 14.0;
/// `max-h-48`: a long message or argument list scrolls.
const LONG_TEXT_HEIGHT: f32 = 192.0;

/// The apps of `calls` in `chat_id`, in call order (`McpBotAppSlot`, `McpAppsForCalls`).
pub fn slot<H: TranscriptHost + 'static>(
    host: &H,
    chat_id: &str,
    calls: &McpAppCalls,
    theme: &MarkdownTheme,
) -> Vec<El> {
    let frames = &host.transcript_ui().mcp_apps;
    if !frames.has_apps(chat_id) {
        return Vec::new();
    }
    frames.shown(chat_id, calls).into_iter().map(|frame| view(host, frame, theme)).collect()
}

/// The apps of the tool calls in one activity row of this transcript (`McpAppSlot`).
pub(crate) fn row_slot<H: TranscriptHost + 'static>(
    host: &H,
    generation_id: &str,
    steps: &[aiden_protocol::AgentStep],
    theme: &MarkdownTheme,
) -> Vec<El> {
    let chat_id = host.transcript().chat_id.as_str();
    if generation_id.is_empty() || !host.transcript_ui().mcp_apps.has_apps(chat_id) {
        return Vec::new();
    }
    slot(host, chat_id, &finished_calls(generation_id, steps), theme)
}

fn view<H: TranscriptHost + 'static>(host: &H, frame: &McpAppFrameState, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let id = frame.entry.id.clone();
    let title = frame.title().to_owned();
    let line = format!("{title} · {}", frame.entry.server_name);
    if !frame.opened {
        let app_id = id.clone();
        return chip(format!("mcp-app-{id}"), format!("{title} app"), p)
            .child(icon(&lucide::APP_WINDOW, 16.0).color(p.text2).a11y_hidden())
            .child(text(line).font(t.small).color(p.text2).truncate().grow(1.0).min_w(0.0))
            .child(
                Button::<H>::new(format!("mcp-app-open-{id}"), "Open app")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(move |h: &mut H, _| open_app(h, &app_id))
                    .build(p, t),
            );
    }
    if host.transcript_ui().mcp_apps.expanded.as_deref() == Some(id.as_str()) {
        // The section is in the top layer; nothing stays in the reading flow.
        return el().key(format!("mcp-app-{id}-expanded-placeholder")).w_full();
    }
    let mut section = col()
        .key(format!("mcp-app-{id}"))
        .role("figure")
        .label(line.clone())
        .description(format!("data-mcp-app={id}"))
        .hover_group()
        .w_full()
        .min_w(0.0);
    if let Some(error) = frame.error.as_ref().filter(|_| frame.loaded.is_some()) {
        section = section.child(red_callout(format!("mcp-app-{id}-error"), error, theme).mb(S2));
    }
    section =
        section.child(boxed(host, frame, visual_frame(format!("mcp-app-{id}-frame"), frame.height as f32), theme));
    section = section.children(frame.ask.as_ref().map(|ask| ask_view(host, frame, ask, theme)));
    let app_id = id.clone();
    let close_key = format!("mcp-app-close-{id}");
    let expand = Button::<H>::new(format!("mcp-app-expand-{id}"), format!("Expand {title}"))
        .icon(&lucide::MAXIMIZE_2)
        .icon_only()
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(frame.loaded.is_none())
        .reduced(theme.reduced_motion)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            set_expanded(h, &app_id, true);
            tx.focus(&close_key, false);
        })
        .build(p, t);
    section.child(caption(format!("mcp-app-{id}-caption"), &line, vec![expand], theme))
}

/// `section.showPopover()` for the app shown full screen: the same page in the top layer under a
/// title bar. Escape or Close returns it to its row.
pub fn expanded_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Option<El> {
    let (p, t) = (&theme.pal, &theme.ty);
    let frames = &host.transcript_ui().mcp_apps;
    let frame = frames.frames.get(frames.expanded.as_ref()?)?;
    let id = frame.entry.id.clone();
    let title = frame.title().to_owned();
    let collapse = {
        let id = id.clone();
        move |h: &mut H, tx: &mut Tx| {
            set_expanded(h, &id, false);
            tx.focus(format!("mcp-app-expand-{id}"), false);
        }
    };
    let close = Button::<H>::new(format!("mcp-app-close-{id}"), format!("Close {title}"))
        .icon(&lucide::X)
        .icon_only()
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(theme.reduced_motion)
        .on_press(collapse.clone())
        .build(p, t);
    let inset = (viewport.0 * 0.03).clamp(12.0, 40.0);
    let mut section = col()
        .key(format!("mcp-app-{id}-dialog"))
        .role("dialog")
        .label(title.clone())
        .description(format!("data-mcp-app={id}"))
        .absolute(inset, inset)
        .size((viewport.0 - 2.0 * inset).max(0.0), (viewport.1 - 2.0 * inset).max(0.0))
        .radius(RADII.dialog)
        .fill(p.popover)
        .modal_tx(true, collapse);
    for shadow in DialogLayer::Modal.elevation(p) {
        section = section.box_shadow(to_shadow(shadow));
    }
    // The corners clip inside the surface: Rune clips an element's own shadow with it.
    let mut body = col().w_full().h_full().clip_rounded(RADII.dialog).child(
        row()
            .w_full()
            .min_h(56.0)
            .items_center()
            .gap(S2)
            .px(20.0)
            .py(S3)
            .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
            .child(text(title).role("heading").level(2).font(t.heading2).color(p.text).truncate().grow(1.0).min_w(0.0))
            .child(close),
    );
    if let Some(error) = frame.error.as_ref().filter(|_| frame.loaded.is_some()) {
        body = body.child(red_callout(format!("mcp-app-{id}-error"), error, theme).mb(S2));
    }
    let space = el().key(format!("mcp-app-{id}-dialog-frame")).w_full().grow(1.0).min_h(0.0);
    section = section.child(
        body.child(boxed(host, frame, space, theme))
            .children(frame.ask.as_ref().map(|ask| ask_view(host, frame, ask, theme))),
    );
    Some(el().key(format!("mcp-app-{id}-top-layer")).absolute(0.0, 0.0).size(viewport.0, viewport.1).child(section))
}

/// The box the app's page fills: the page, why it did not load, or the loading well.
fn boxed<H: TranscriptHost + 'static>(host: &H, frame: &McpAppFrameState, space: El, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let id = frame.entry.id.clone();
    let full = |key: String| col().key(key).w_full().h_full().items_center().justify_center();
    let content = if let Some(guest) = frame.guest_frame() {
        let key = format!("html-guest-{}", guest.owner);
        match host.html_guest_surface(&guest) {
            Some(surface) => el().key(key).role("document").label(guest.title).w_full().h_full().child(surface),
            None => full(key).role("status").px(S4).child(
                text(host.html_visual_unavailable().unwrap_or_else(|| "Loading app…".to_owned()))
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            ),
        }
    } else if let Some(error) = &frame.error {
        red_callout(format!("mcp-app-{id}-error"), error, theme).h_full().justify_center()
    } else {
        full(format!("mcp-app-{id}-loading")).radius(RADII.card).fill(p.well).busy(true).label("Loading app…")
    };
    let framed = space
        .on_layout_tx(move |h: &mut H, [_, _, width, _], tx| {
            if width >= 1.0 {
                note_width(h, &id, width);
            }
            tx.live_only();
        })
        .child(content);
    guest_focus_ring(framed, frame.guest_focused, p)
}

fn red_callout(key: String, message: &str, theme: &MarkdownTheme) -> El {
    let red = theme.pal.status[Tone::Red as usize];
    row()
        .key(key)
        .role("alert")
        .w_full()
        .px(S2)
        .py(S1)
        .radius(RADII.card)
        .fill(red.surface)
        .child(text(message.to_owned()).font(theme.ty.small).color(red.ink).wrap())
}

/// `.aiden-inline-visual-followup`.
fn chip(key: String, label: String, p: &aiden_ui::Pal) -> El {
    row()
        .key(key)
        .role("group")
        .label(label)
        .w_full()
        .items_center()
        .gap(S2)
        .mt(S1_5)
        .pt(S1_5)
        .pr(S1_5)
        .pb(S1_5)
        .pl(S3)
        .radius(RADII.card)
        .fill(p.well)
}

fn ask_view<H: TranscriptHost + 'static>(
    host: &H,
    frame: &McpAppFrameState,
    ask: &McpAppAsk,
    theme: &MarkdownTheme,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let title = frame.title();
    let id = frame.entry.id.as_str();
    let armed = ask.is_armed(host.now_ms());
    let quiet = |words: String| text(words).font(t.small).color(p.text2).wrap().grow(1.0).min_w(0.0);
    let (glyph, words, confirm): (&'static Icon, El, &str) = match &ask.kind {
        McpAppAskKind::Tool { approval, .. } => return tool_card::<H>(frame, ask.id, armed, approval, theme),
        McpAppAskKind::Message { text: message, .. } => (
            &lucide::MESSAGE_SQUARE,
            // The whole message, as it would be sent: nothing clipped.
            col()
                .key(format!("mcp-app-{id}-message"))
                .grow(1.0)
                .min_w(0.0)
                .max_h(LONG_TEXT_HEIGHT)
                .scroll(ScrollSpec::default())
                .label(format!("Message suggested by {title}: {message}"))
                .child(text(format!("\u{201c}{message}\u{201d}")).font(t.small).color(p.text2).wrap()),
            if host.transcript_ui().mcp_apps.follow_up_busy(&frame.chat_id) { "Add to draft" } else { "Send" },
        ),
        McpAppAskKind::Download { count, .. } => {
            let files = if *count == 1 { "a file".to_owned() } else { format!("{count} files") };
            (&lucide::DOWNLOAD, quiet(format!("{title} wants to save {files}.")), "Save…")
        }
        McpAppAskKind::Fullscreen => {
            (&lucide::MAXIMIZE_2, quiet(format!("{title} asks to go full screen.")), "Full screen")
        }
    };
    chip(format!("mcp-app-{id}-ask"), format!("Request from {title}"), p)
        .child(icon(glyph, 16.0).color(p.text2).a11y_hidden())
        .child(words.live_region(LiveRegion::Polite))
        .child(confirm_button::<H>(id, ask.id, confirm, armed, theme).size(Size::Small).build(p, t))
        .child(
            decline_button::<H>(id, ask.id, "Dismiss", theme)
                .icon(&lucide::X)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .build(p, t),
        )
}

fn confirm_button<H: TranscriptHost + 'static>(
    app_id: &str,
    ask_id: u64,
    label: &str,
    armed: bool,
    theme: &MarkdownTheme,
) -> Button<H> {
    let id = app_id.to_owned();
    Button::<H>::new(format!("mcp-app-{app_id}-ask-confirm"), label)
        .variant(Variant::Accent)
        .disabled(!armed)
        .reduced(theme.reduced_motion)
        .on_press(move |h: &mut H, tx: &mut Tx| confirm_ask(h, &id, ask_id, tx))
}

fn decline_button<H: TranscriptHost + 'static>(
    app_id: &str,
    ask_id: u64,
    label: &str,
    theme: &MarkdownTheme,
) -> Button<H> {
    let id = app_id.to_owned();
    Button::<H>::new(format!("mcp-app-{app_id}-ask-decline"), label)
        .reduced(theme.reduced_motion)
        .on_press(move |h: &mut H, _| decline_ask(h, &id, ask_id))
}

/// The approval card (`AskCard`) for a tool Aiden's policy would ask about.
fn tool_card<H: TranscriptHost + 'static>(
    frame: &McpAppFrameState,
    ask_id: u64,
    armed: bool,
    approval: &FrameToolApproval,
    theme: &MarkdownTheme,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let title = frame.title();
    let id = frame.entry.id.as_str();
    let tool = approval.tool.title.as_deref().unwrap_or(&approval.tool.name);
    let centered = |words: String, ink: rune::Color| text(words).color(ink).align(Align::Center).wrap();
    let mut card = col()
        .key(format!("mcp-app-{id}-ask"))
        .role("group")
        .label(format!("{title} wants to use a tool"))
        .w_full()
        .mt(S2)
        .padding(S4)
        .squircle(RADII.composer)
        .fill(p.popover)
        .child(
            col()
                .w_full()
                .items_center()
                .child(
                    row()
                        .size(44.0, 44.0)
                        .items_center()
                        .justify_center()
                        .squircle(ICON_TILE_RADIUS)
                        .fill(p.fill_accent.rest)
                        .a11y_hidden()
                        .child(icon(&lucide::WRENCH, 20.0).color(p.fill_accent.foreground)),
                )
                .child(centered(format!("{title} · {}", approval.server_name), p.text3).font(t.small).mt(10.0))
                .child(centered(format!("Run {tool}?"), p.text).font(t.strong).mt(2.0)),
        );
    if let Some(description) = approval.tool.description.as_ref().filter(|words| !words.is_empty()) {
        card = card.child(text(description.clone()).font(t.small).color(p.text2).wrap().mt(S2));
    }
    card = card
        .child(
            // Every argument, as it will be sent: larger calls never reach a card.
            col()
                .key(format!("mcp-app-{id}-arguments"))
                .label("Arguments")
                .mt(S3)
                .w_full()
                .max_h(LONG_TEXT_HEIGHT)
                .scroll(ScrollSpec::default())
                .padding(S3)
                .radius(RADII.card)
                .fill(p.well)
                .child(text(approval.arguments.clone()).font(t.mini.family(t.code.family)).color(p.text2).wrap()),
        )
        .child(
            row()
                .w_full()
                .mt(14.0)
                .gap(S2)
                .child(
                    decline_button::<H>(id, ask_id, "Deny", theme)
                        .variant(Variant::Filled)
                        .size(Size::Large)
                        .build(p, t)
                        .grow(1.0),
                )
                .child(
                    confirm_button::<H>(id, ask_id, "Run", armed, theme)
                        .size(Size::Large)
                        .build(p, t)
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    for shadow in p.elevation.composer {
        card = card.box_shadow(to_shadow(shadow));
    }
    card
}
