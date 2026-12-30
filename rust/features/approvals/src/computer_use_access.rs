//! Computer Use once-per-chat access approval card, macOS permission checklist, and
//! post-relaunch Continue callout (`renderer/components/computer-use-access-approval.tsx`).

use aiden_computer_use::accessibility::computer_use_readiness_ready;
use aiden_computer_use::platform::ComputerUseStatus;
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant, control_shadows};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::pal::{Pal, Tone, css_mix, to_shadow};
use aiden_ui::{FocusExt, Motion, ShapeExt, Type};
use rune::{Align, El, Key, KeyEvent, LiveRegion, Side, Tx, col, el, icon, row, text};

use crate::{ApprovalsHost, CARD_KEY, Decision, PendingApproval};

/// Hint shown under the "Always allow" menu item on the Computer Use access card.
pub const COMPUTER_USE_ALWAYS_ALLOW_HINT: &str =
    "Allow Computer Use in every chat. Turn this off under Computer Use in Settings.";

/// Guidance shown whenever macOS permissions are missing or being checked.
pub const COMPUTER_USE_RESTART_NOTE: &str =
    "If macOS asks you to quit and reopen Aiden, do that, then click Continue in this chat.";

const ICON_TILE_RADIUS: f32 = 14.0;

/// Whether the Computer Use chat runs on this Mac or a remote host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ComputerUseHostKind {
    #[default]
    Local,
    Remote,
}

/// Live local Computer Use readiness as presented to the access card and Continue callout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ComputerUseReadinessState {
    /// Initial probe in flight (not yet answered).
    #[default]
    Checking,
    /// Last readiness probe returned a status snapshot.
    Loaded(ComputerUseStatus),
    /// Last readiness probe failed with an error message (never counts as ready).
    Failed(String),
}

impl ComputerUseReadinessState {
    /// True only when a loaded snapshot reports `ready: true` and there is no probe error.
    pub fn is_ready(&self) -> bool {
        match self {
            Self::Loaded(status) => computer_use_readiness_ready(status.ready, false),
            Self::Checking | Self::Failed(_) => computer_use_readiness_ready(false, matches!(self, Self::Failed(_))),
        }
    }

    /// True once the first answer or error has arrived.
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Checking)
    }

    pub fn status(&self) -> Option<&ComputerUseStatus> {
        match self {
            Self::Loaded(status) => Some(status),
            Self::Checking | Self::Failed(_) => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Failed(err) => Some(err.as_str()),
            Self::Checking | Self::Loaded(_) => None,
        }
    }
}

/// True when `details` identifies a `computer-use-access` approval card.
pub fn is_computer_use_access_approval_details(details: Option<&Value>) -> bool {
    details.and_then(Value::as_object).and_then(|d| d.get("kind")).and_then(Value::as_str)
        == Some("computer-use-access")
}

fn permission_state_label(granted: Option<bool>) -> &'static str {
    match granted {
        Some(true) => "Allowed",
        Some(false) => "Not allowed",
        None => "Checking…",
    }
}

fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

fn decide<H: ApprovalsHost>(h: &mut H, decision: Decision, scope: Option<ToolApprovalScope>) {
    let Some(id) = h.approvals().pending.as_ref().map(|p| p.approval_id.clone()) else { return };
    let reply = h.approvals_mut().reply.decide(&id, decision, scope);
    h.approvals_mut().ui.menu_open = false;
    if let Some(reply) = reply {
        h.send_decision(&reply);
    }
}

/// Shared macOS permission checklist for both `ComputerUseAccessApproval` and
/// `ComputerUseContinueCallout`.
pub fn computer_use_permission_checklist<H: ApprovalsHost + 'static>(
    host: &H,
    readiness: &ComputerUseReadinessState,
    p: &Pal,
    t: &Type,
) -> El {
    let status = readiness.status();
    let check_error = readiness.error();
    let failed = check_error.is_some();
    let checking = host.computer_use_checking();
    let requesting = host.computer_use_requesting_permissions();
    let request_error = host.computer_use_permission_request_error();
    let can_request = status.is_some_and(|s| s.can_request_permissions);

    let accessibility = status.and_then(|s| s.permissions.accessibility);
    let screen_recording = status.and_then(|s| s.permissions.screen_recording);

    let make_row = |key: &'static str, label: &'static str, perm: Option<bool>| {
        let (glyph, badge_fill, badge_ink) = match perm {
            Some(true) => (&lucide::CIRCLE_CHECK, p.status(Tone::Green).surface, p.status(Tone::Green).ink),
            Some(false) => (&lucide::CIRCLE_ALERT, p.status(Tone::Warning).surface, p.status(Tone::Warning).ink),
            None => (&lucide::LOADER_CIRCLE, aiden_ui::pal::CLEAR, p.text3),
        };
        let state_text = permission_state_label(perm);
        row()
            .key(format!("cu-perm-{key}"))
            .role("listitem")
            .label(format!("{label}{state_text}"))
            .items_center()
            .gap(8.0)
            .w_full()
            .child(
                el().a11y_hidden()
                    .size(20.0, 20.0)
                    .circle()
                    .fill(badge_fill)
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, 14.0).color(badge_ink)),
            )
            .child(text(label).font(t.small).color(p.text).grow(1.0).min_w(0.0))
            .child(text(state_text).font(t.small).color(p.text2).nowrap())
    };

    let list = col()
        .key("cu-permission-list")
        .role("list")
        .label("macOS permissions")
        .w_full()
        .gap(6.0)
        .child(make_row("accessibility", "Accessibility", accessibility))
        .child(make_row("screen-recording", "Screen Recording", screen_recording));

    let mut box_el = col()
        .key("cu-permission-checklist")
        .w_full()
        .mt(10.0)
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .radius(RADII.control)
        .fill(p.well)
        .child(list);

    if !(can_request && !failed) {
        let detail = if let Some(err) = check_error {
            if err.trim().is_empty() { "Aiden couldn’t check Computer Use.".to_owned() } else { err.to_owned() }
        } else if let Some(s) = status {
            s.detail.clone()
        } else {
            "Checking Computer Use…".to_owned()
        };
        let mut detail_el = text(detail).key("cu-checklist-detail").font(t.small).color(p.text2).wrap();
        if failed {
            detail_el = detail_el.role("alert");
        }
        box_el = box_el.child(detail_el);
    }

    box_el = box_el.child(text(COMPUTER_USE_RESTART_NOTE).key("cu-restart-note").font(t.small).color(p.text2).wrap());

    if let Some(err) = request_error {
        let msg = if err.trim().is_empty() { "Couldn’t open System Settings." } else { err };
        box_el = box_el.child(text(msg.to_owned()).role("alert").font(t.small).color(p.text2).wrap());
    }

    if failed || can_request {
        let mut actions = row().w_full().justify_end().gap(8.0);
        if failed {
            actions = actions.child(
                Button::<H>::new("cu-check-again", "Check again")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(checking)
                    .on_press(|h: &mut H, _| h.computer_use_check_again())
                    .build(p, t),
            );
        }
        if can_request && !failed {
            actions = actions.child(
                Button::<H>::new("cu-open-system-settings", "Open System Settings")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .disabled(requesting)
                    .on_press(|h: &mut H, _| h.computer_use_request_permissions())
                    .build(p, t),
            );
        }
        box_el = box_el.child(actions);
    }

    box_el
}

/// Renders the once-per-chat Computer Use access approval card
/// (`renderer/components/computer-use-access-approval.tsx`).
pub fn computer_use_access_card<H: ApprovalsHost + 'static>(
    host: &H,
    pending: &PendingApproval,
    p: &Pal,
    t: &Type,
) -> El {
    let state = host.approvals();
    let m = Motion::new(host.reduced_motion());
    let deciding = state.reply.is_deciding();
    let disabled_reason = host.approval_disabled_reason();
    let disabled = deciding || disabled_reason.is_some();
    let local = host.computer_use_host_kind() == ComputerUseHostKind::Local;
    let readiness = if local { Some(host.computer_use_readiness()) } else { None };
    let ready = readiness.as_ref().is_some_and(ComputerUseReadinessState::is_ready);
    let show_checklist = local && !ready && readiness.as_ref().is_some_and(ComputerUseReadinessState::is_known);
    let can_allow = pending.can_allow;

    let allow_blocked_reason: Option<&'static str> = if local && !ready {
        match readiness.as_ref() {
            Some(ComputerUseReadinessState::Failed(_)) => Some("Aiden couldn’t check whether Computer Use is ready."),
            Some(ComputerUseReadinessState::Checking) | None => Some("Checking whether Computer Use is ready."),
            Some(ComputerUseReadinessState::Loaded(_)) => {
                Some("Allow Accessibility and Screen Recording for Aiden first.")
            }
        }
    } else {
        None
    };

    let tinted = state.ui.arrival_until_ms.is_some_and(|until| until > host.now_ms());
    let fill = if tinted { css_mix(p.popover, p.status(Tone::Accent).ink, 88.0) } else { p.popover };
    let compact = host.window_height().is_some_and(|h| h <= 560.0);

    let headline = "Use your Mac with Computer Use?";
    let summary = "Screenshots and accessibility text from your apps go to the selected model. If you allow it, Aiden can click and type in any app in this chat without asking again.";

    let mut title = row()
        .key("approval-title")
        .items_center()
        .justify_center()
        .gap(6.0)
        .mt(if compact { 0.0 } else { 10.0 })
        .child(text(headline).font(t.strong).color(p.text).align(Align::Center).wrap());
    if state.pending_count > 1 {
        title = title.child(text(format!("1 of {}", state.pending_count)).font(t.regular).color(p.text3).nowrap());
    }

    let mut head = col().items_center();
    if !compact {
        head = head.child(
            row()
                .w(44.0)
                .h(44.0)
                .items_center()
                .justify_center()
                .squircle(ICON_TILE_RADIUS)
                .fill(p.fill_accent.rest)
                .child(icon(&lucide::MOUSE_POINTER_2, 20.0).color(p.fill_accent.foreground)),
        );
    }
    head = head
        .child(title)
        .child(text(summary).key("approval-summary").font(t.small).color(p.text2).align(Align::Center).wrap().mt(6.0));

    let mut card = col()
        .key(CARD_KEY)
        .role("region")
        .label(headline)
        .description(summary)
        .focusable(true)
        .focus_default(p)
        .w_full()
        .padding(16.0)
        .pr(16.0 + SCROLLBAR_GUTTER)
        .squircle(RADII.composer)
        .fill(fill)
        .child(
            sr_only(row().role("status").live_region(LiveRegion::Polite).child(
                text(crate::card::approval_status_text(pending, state.pending_count, &state.requester)).font(t.small),
            ))
            .key("approval-live-status"),
        )
        .child(head);

    if local {
        if show_checklist && let Some(r) = readiness.as_ref() {
            card = card.child(computer_use_permission_checklist(host, r, p, t));
        }
    } else {
        card = card.child(
            text("Finish any Computer Use setup on that Mac.")
                .key("cu-remote-note")
                .role("note")
                .font(t.small)
                .color(p.text2)
                .align(Align::Center)
                .wrap()
                .mt(10.0),
        );
    }

    if let Some(reason) = disabled_reason {
        card = card.child(
            text(reason.to_owned()).role("note").font(t.small).color(p.text2).align(Align::Center).wrap().mt(10.0),
        );
    }

    if let Some(error) = state.reply.error_for(&pending.approval_id) {
        card = card.child(
            text(error.to_owned())
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .align(Align::Center)
                .mt(6.0),
        );
    }

    let deny = Button::<H>::new("approval-deny", "Deny")
        .variant(Variant::Filled)
        .size(Size::Large)
        .disabled(disabled)
        .on_press(|h: &mut H, _| decide(h, Decision::Deny, None))
        .build(p, t)
        .grow(1.0)
        .label("Deny");

    let mut actions = row().key("approval-actions").mt(14.0).gap(8.0).w_full().child(deny);

    let allow_disabled = disabled || allow_blocked_reason.is_some();
    if can_allow {
        let allow_label = if deciding { "Sending…" } else { "Allow in this chat" };
        let mut allow = Button::<H>::new("approval-allow", allow_label)
            .variant(Variant::Accent)
            .size(Size::Large)
            .disabled(allow_disabled)
            .on_press(|h: &mut H, _| decide(h, Decision::Allow, Some(ToolApprovalScope::Chat)))
            .build(p, t)
            .grow(1.0)
            .min_w(0.0)
            .label(allow_label);
        if let Some(reason) = allow_blocked_reason {
            allow = allow.description(reason);
        }

        let open = state.ui.menu_open && !allow_disabled;
        let divider = p.fill_accent.foreground;
        let mut group = row()
            .key("approval-allow-group")
            .grow(1.0)
            .min_w(0.0)
            .squircle(RADII.button)
            .clip_rounded(aiden_ui::shape::squircle_radius(RADII.button))
            .child(allow.flush());
        for s in control_shadows(p) {
            group = group.box_shadow(s);
        }
        group = group.child(
            Button::<H>::new("approval-more", "More ways to allow")
                .variant(Variant::Accent)
                .size(Size::Large)
                .icon(&lucide::CHEVRON_DOWN)
                .icon_only()
                .disabled(allow_disabled)
                .expanded(open)
                .on_press(|h: &mut H, _| {
                    let ui = &mut h.approvals_mut().ui;
                    ui.menu_open = !ui.menu_open;
                    ui.menu_highlight = None;
                })
                .build(p, t)
                .has_popup(rune::HasPopup::Menu)
                .flush()
                .w(40.0)
                .border_sides([0.0, 0.0, 0.0, 1.0], divider.alpha(divider.a * 0.25)),
        );
        actions = actions.child(group);
    }

    card = card.child(actions);
    for s in p.elevation.composer {
        card = card.box_shadow(to_shadow(s));
    }

    let mut out = col().key("approval-dock").w_full().child(card);
    if can_allow && state.ui.menu_open && !allow_disabled {
        out = out.child(always_allow_menu::<H>(state.ui.menu_highlight, &m, p, t));
    }
    out
}

fn always_allow_menu<H: ApprovalsHost + 'static>(highlight: Option<usize>, m: &Motion, p: &Pal, t: &Type) -> El {
    let lit = highlight == Some(0);
    let (fill, ink, sub) = if lit {
        (p.fill_accent.rest, p.fill_accent.foreground, p.fill_accent.foreground)
    } else {
        (aiden_ui::pal::CLEAR, p.text, p.text3)
    };
    let mut menu = col()
        .key("approval-remember-menu")
        .role("menu")
        .label("More ways to allow")
        .w(320.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored("approval-more", Side::Top, Align::End, 6.0)
        .modal_tx(true, |h: &mut H, _tx: &mut Tx| h.approvals_mut().ui.menu_open = false)
        .on_key(|h: &mut H, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape {
                h.approvals_mut().ui.menu_open = false;
                return true;
            }
            false
        })
        .child(
            col()
                .key("approval-remember-always")
                .role("menuitem")
                .label("Always allow")
                .description(COMPUTER_USE_ALWAYS_ALLOW_HINT)
                .focusable(true)
                .no_focus_ring()
                .min_h(28.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.menu)
                .fill(fill)
                .child(text("Always allow").font(t.regular).color(ink))
                .child(text(COMPUTER_USE_ALWAYS_ALLOW_HINT).font(t.small).color(sub).wrap())
                .on_press(|h: &mut H, _: &mut Tx| decide(h, Decision::Allow, Some(ToolApprovalScope::Always)))
                .on_hover_change(|h: &mut H, inside: bool, _tx: &mut Tx| {
                    h.approvals_mut().ui.menu_highlight = if inside { Some(0) } else { None };
                }),
        );
    for s in p.elevation.popover {
        menu = menu.box_shadow(to_shadow(s));
    }
    aiden_ui::components::overlay::popup_motion(menu, aiden_ui::components::overlay::PopupMotion::Popover(Side::Top), m)
}

/// Renders the `ComputerUseContinueCallout` shown above the composer after a Computer Use
/// request paused on missing macOS permissions.
pub fn computer_use_continue_callout<H: ApprovalsHost + 'static>(
    host: &H,
    continue_disabled_reason: Option<&str>,
    busy: bool,
    on_continue: impl Fn(&mut H) + 'static,
    on_dismiss: impl Fn(&mut H) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let readiness = host.computer_use_readiness();
    if !readiness.is_known() {
        return el();
    }
    let ready = readiness.is_ready();
    let title = if ready { "Computer Use is ready." } else { "Finish setting up Computer Use" };
    let description = if ready {
        "Continue where Aiden left off?"
    } else {
        "Aiden paused because macOS permissions were missing. Allow them, then continue."
    };
    let (badge_fill, badge_ink) = if ready {
        (p.status(Tone::Green).surface, p.status(Tone::Green).ink)
    } else {
        (p.status(Tone::Warning).surface, p.status(Tone::Warning).ink)
    };

    let header = row()
        .w_full()
        .items_start()
        .gap(10.0)
        .child(
            el().size(32.0, 32.0)
                .circle()
                .fill(badge_fill)
                .items_center()
                .justify_center()
                .a11y_hidden()
                .child(icon(&lucide::MOUSE_POINTER_2, 16.0).color(badge_ink)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).key("cu-continue-title").font(t.small_strong).color(p.text))
                .child(text(description).key("cu-continue-description").font(t.small).color(p.text2).wrap()),
        );

    let mut card = col()
        .key("computer-use-continue-callout")
        .role("region")
        .label(title)
        .description(description)
        .w_full()
        .padding(12.0)
        .radius(RADII.card)
        .fill(p.popover)
        .child(header);

    if !ready {
        card = card.child(computer_use_permission_checklist(host, &readiness, p, t));
    }

    if ready && let Some(reason) = continue_disabled_reason {
        card = card.child(
            text(reason.to_owned())
                .key("cu-continue-blocked")
                .role("note")
                .font(t.small)
                .color(p.text2)
                .wrap()
                .mt(10.0),
        );
    }

    let mut actions = row().w_full().mt(10.0).justify_end().gap(8.0).child(
        Button::<H>::new("cu-continue-dismiss", "Dismiss")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(move |h: &mut H, _| on_dismiss(h))
            .build(p, t),
    );
    if ready {
        let mut cont = Button::<H>::new("cu-continue-action", if busy { "Continuing…" } else { "Continue" })
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(busy || continue_disabled_reason.is_some())
            .on_press(move |h: &mut H, _| on_continue(h))
            .build(p, t);
        if let Some(reason) = continue_disabled_reason {
            cont = cont.description(reason.to_owned());
        }
        actions = actions.child(cont);
    }

    card = card.child(actions);
    for s in p.elevation.popover {
        card = card.box_shadow(to_shadow(s));
    }
    card
}
