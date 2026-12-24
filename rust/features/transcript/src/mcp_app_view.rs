//! Rune UI view for `McpAppFrame` (`renderer/components/mcp-app-frame.tsx`).
//!
//! Draws:
//! - An **Open app** card for stored/reopened/unattended apps (or when Inline visuals = Off).
//! - Once opened:
//!   - Optional rule-refusal notice callout above the app (`refusal_notice` — real reason shown
//!     only in Aiden's own UI, never returned to the app).
//!   - The sandboxed guest surface (`sandbox="allow-scripts"`) at its clamped height (`80..=1600 px`)
//!     with keyboard focus ring (`guest_focused`), error callout, or loading well.
//!   - At most one pending interactive ask card/chip below the app (`Tool` approval card showing
//!     full `mcp_app_review_json` arguments + `Run`/`Deny`, `Message` chip, `Download` chip, or
//!     `Fullscreen` chip), with the confirm button disabled until `is_armed(now_ms)`.
//!   - Inline caption bar (`<title> · <serverName>` + `Expand <title>`).

use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::space::{S0_5, S1, S1_5, S2, S3, S4};
use rune::{El, Tx, col, el, row, text};

use crate::host::TranscriptHost;
use crate::mcp_app_frame::{McpAppAsk, McpAppFrameState};

/// Callbacks wired by the transcript host when rendering an MCP App frame.
pub struct McpAppViewActions<H> {
    /// User clicked **Open app** on a stored/reopened/unattended card.
    pub on_open: Box<dyn Fn(&mut H, &str, &mut Tx)>,
    /// User dismissed the rule-refusal notice above the app.
    pub on_dismiss_refusal: Box<dyn Fn(&mut H, &str, &mut Tx)>,
    /// User confirmed the active ask (`ask_id`).
    pub on_confirm_ask: Box<dyn Fn(&mut H, &str, u64, &mut Tx)>,
    /// User declined/dismissed the active ask (`ask_id`).
    pub on_decline_ask: Box<dyn Fn(&mut H, &str, u64, &mut Tx)>,
    /// User clicked Expand / Close.
    pub on_toggle_expand: Box<dyn Fn(&mut H, &str, &mut Tx)>,
}

/// Render one MCP App frame (`McpAppFrame`) using Aiden's existing semantic tokens and controls.
pub fn mcp_app_view<H: TranscriptHost + 'static>(
    host: &H,
    state: &McpAppFrameState,
    theme: &MarkdownTheme,
    now_ms: f64,
    follow_up_busy: bool,
    actions: McpAppViewActions<H>,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let app_id = state.entry.id.clone();
    let app_title = state.entry.title.clone();
    let server_name = state.entry.server_name.clone();

    if !state.opened {
        let on_open = std::rc::Rc::new(actions.on_open);
        let id_open = app_id.clone();
        let open_btn = Button::<H>::new(format!("mcp-app-open-{app_id}"), "Open app")
            .variant(Variant::Accent)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
            .on_press(move |h, tx| (on_open)(h, &id_open, tx))
            .build(p, t);
        return row()
            .key(format!("mcp-app-card-{app_id}"))
            .role("region")
            .label(format!("{app_title} · {server_name}"))
            .w_full()
            .items_center()
            .gap(S3)
            .padding(S3)
            .radius(RADII.card)
            .fill(p.well)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(S0_5)
                    .child(text(app_title).font(t.small_strong).color(p.text).truncate())
                    .child(text(server_name).font(t.small).color(p.text3).truncate()),
            )
            .child(open_btn);
    }

    let mut section = col()
        .key(format!("mcp-app-{app_id}"))
        .role("region")
        .label(format!("{app_title} · {server_name}"))
        .w_full()
        .min_w(0.0)
        .gap(S2);

    // Policy/hook refusal notice in Aiden's own UI above the app (never sent to the app).
    let red = p.status[Tone::Red as usize];
    if let Some(notice) = &state.refusal_notice {
        let on_dismiss = std::rc::Rc::new(actions.on_dismiss_refusal);
        let id_dismiss = app_id.clone();
        let dismiss_btn = Button::<H>::new(format!("mcp-app-refusal-dismiss-{app_id}"), "Dismiss")
            .icon(&lucide::X)
            .icon_only()
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
            .on_press(move |h, tx| (on_dismiss)(h, &id_dismiss, tx))
            .build(p, t);
        section = section.child(
            row()
                .key(format!("mcp-app-refusal-{app_id}"))
                .role("alert")
                .w_full()
                .items_center()
                .gap(S2)
                .padding(S2)
                .radius(RADII.card)
                .fill(red.surface)
                .child(text(notice.clone()).font(t.small).color(red.ink).wrap().grow(1.0).min_w(0.0))
                .child(dismiss_btn),
        );
    }

    // Main guest viewport.
    let body = if let Some(guest) = state.guest_frame() {
        let key = format!("html-guest-{}", guest.owner);
        match host.html_guest_surface(&guest) {
            Some(surface) => el().key(key).role("document").label(app_title.clone()).w_full().h_full().child(surface),
            None => col().key(key).role("status").w_full().h_full().px(S4).items_center().justify_center().child(
                text(host.html_visual_unavailable().unwrap_or_else(|| "Loading app…".to_owned()))
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            ),
        }
    } else if let Some(err) = &state.error {
        col()
            .key(format!("mcp-app-error-{app_id}"))
            .role("alert")
            .w_full()
            .h_full()
            .padding(S3)
            .fill(red.surface)
            .items_center()
            .justify_center()
            .child(text(err.clone()).font(t.small).color(red.ink).wrap())
    } else {
        col()
            .key(format!("mcp-app-loading-{app_id}"))
            .w_full()
            .h_full()
            .fill(p.well)
            .busy(true)
            .items_center()
            .justify_center()
            .child(text("Loading app…").font(t.small).color(p.text3))
    };

    let mut frame_box = el()
        .key(format!("mcp-app-frame-{app_id}"))
        .w_full()
        .h(state.height as f32)
        .radius(RADII.card)
        .clip_rounded(RADII.card)
        .child(body);
    if state.guest_focused {
        frame_box = frame_box.border(aiden_ui::focus::RING_WIDTH, p.focus_ring);
    }
    section = section.child(frame_box);

    // Single pending interactive ask card/chip below the app.
    if let Some(ask) = &state.ask {
        let on_confirm = std::rc::Rc::new(actions.on_confirm_ask);
        let on_decline = std::rc::Rc::new(actions.on_decline_ask);
        let ask_id = ask.ask_id();
        let armed = ask.is_armed(now_ms);
        match ask {
            McpAppAsk::Tool { approval, .. } => {
                let id_allow = app_id.clone();
                let id_deny = app_id.clone();
                let run_btn = Button::<H>::new(format!("mcp-app-ask-allow-{app_id}"), "Run")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .disabled(!armed)
                    .reduced(theme.reduced_motion)
                    .on_press(move |h, tx| (on_confirm)(h, &id_allow, ask_id, tx))
                    .build(p, t);
                let deny_btn = Button::<H>::new(format!("mcp-app-ask-deny-{app_id}"), "Deny")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(move |h, tx| (on_decline)(h, &id_deny, ask_id, tx))
                    .build(p, t);
                let tool_name = approval.tool.title.as_deref().unwrap_or(&approval.tool.name);
                let mut card = col()
                    .key(format!("mcp-app-ask-{app_id}"))
                    .role("group")
                    .label(format!("{app_title} wants to use a tool"))
                    .w_full()
                    .padding(S3)
                    .gap(S2)
                    .radius(RADII.card)
                    .fill(p.well)
                    .child(text(format!("{app_title} · {}", approval.server_name)).font(t.mini).color(p.text3))
                    .child(text(format!("Run {tool_name}?")).font(t.small_strong).color(p.text));
                if let Some(desc) = &approval.tool.description {
                    card = card.child(text(desc.clone()).font(t.small).color(p.text2).wrap());
                }
                card = card
                    .child(
                        el().key(format!("mcp-app-arguments-{app_id}"))
                            .w_full()
                            .padding(S2)
                            .radius(RADII.control)
                            .fill(p.background)
                            .child(text(approval.arguments.clone()).font(t.code).color(p.text2).wrap()),
                    )
                    .child(row().gap(S1_5).justify_end().child(deny_btn).child(run_btn));
                section = section.child(card);
            }
            McpAppAsk::Message { text: msg_text, .. } => {
                let label = if follow_up_busy { "Add to draft" } else { "Send" };
                section = section.child(ask_chip(
                    &app_id,
                    &app_title,
                    format!("“{msg_text}”"),
                    label,
                    armed,
                    ask_id,
                    on_confirm,
                    on_decline,
                    theme,
                ));
            }
            McpAppAsk::Download { files, .. } => {
                let count = files.len();
                let prompt = if count == 1 {
                    format!("{app_title} wants to save a file.")
                } else {
                    format!("{app_title} wants to save {count} files.")
                };
                section = section.child(ask_chip(
                    &app_id, &app_title, prompt, "Save…", armed, ask_id, on_confirm, on_decline, theme,
                ));
            }
            McpAppAsk::Fullscreen { .. } => {
                section = section.child(ask_chip(
                    &app_id,
                    &app_title,
                    format!("{app_title} asks to go full screen."),
                    "Full screen",
                    armed,
                    ask_id,
                    on_confirm,
                    on_decline,
                    theme,
                ));
            }
        }
    }

    // Inline caption bar.
    if !state.expanded {
        let on_expand = std::rc::Rc::new(actions.on_toggle_expand);
        let id_expand = app_id.clone();
        let expand_btn = Button::<H>::new(format!("mcp-app-expand-{app_id}"), format!("Expand {app_title}"))
            .icon(&lucide::MAXIMIZE_2)
            .icon_only()
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(state.src.is_none())
            .reduced(theme.reduced_motion)
            .on_press(move |h, tx| (on_expand)(h, &id_expand, tx))
            .build(p, t);
        section = section.child(
            row()
                .key(format!("mcp-app-caption-{app_id}"))
                .w_full()
                .items_center()
                .gap(S1)
                .child(
                    text(format!("{app_title} · {server_name}"))
                        .font(t.small)
                        .color(p.text3)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(expand_btn),
        );
    }

    section
}

#[allow(clippy::too_many_arguments, reason = "internal UI chip builder")]
fn ask_chip<H: TranscriptHost + 'static>(
    app_id: &str,
    app_title: &str,
    prompt: String,
    confirm_label: &str,
    armed: bool,
    ask_id: u64,
    on_confirm: std::rc::Rc<Box<dyn Fn(&mut H, &str, u64, &mut Tx)>>,
    on_decline: std::rc::Rc<Box<dyn Fn(&mut H, &str, u64, &mut Tx)>>,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let id_ok = app_id.to_owned();
    let id_no = app_id.to_owned();
    let confirm_btn = Button::<H>::new(format!("mcp-app-ask-confirm-{app_id}"), confirm_label)
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(!armed)
        .reduced(theme.reduced_motion)
        .on_press(move |h, tx| (on_confirm)(h, &id_ok, ask_id, tx))
        .build(p, t);
    let dismiss_btn = Button::<H>::new(format!("mcp-app-ask-dismiss-{app_id}"), "Dismiss")
        .icon(&lucide::X)
        .icon_only()
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(theme.reduced_motion)
        .on_press(move |h, tx| (on_decline)(h, &id_no, ask_id, tx))
        .build(p, t);
    row()
        .key(format!("mcp-app-ask-{app_id}"))
        .role("group")
        .label(format!("Request from {app_title}"))
        .w_full()
        .items_center()
        .gap(S2)
        .padding(S2)
        .radius(RADII.card)
        .fill(p.well)
        .child(text(prompt).font(t.small).color(p.text2).wrap().grow(1.0).min_w(0.0))
        .child(confirm_btn)
        .child(dismiss_btn)
}
