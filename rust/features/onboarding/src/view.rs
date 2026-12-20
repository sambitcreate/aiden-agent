//! The onboarding overlay (`OnboardingDialogShell` + `OnboardingFlow`'s render): a fixed
//! `min(860, w−32) × min(600, h−60)` panel over the app with the progress aside, the step
//! header, one scrolling content area and the fixed footer.

use aiden_settings_core::copy::local_computer_noun;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards, switch};
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::shell::scroll_area;
use aiden_ui::components::text::BadgeColor;
use aiden_ui::components::usage_data_sheet::{UsageDataSheetProps, usage_data_sheet};
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::to_shadow;
use rune::{Cx, El, Key, KeyEvent, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{OnboardingHost, ProvidersState};
use crate::machine::{self, SCROLL_KEY, STEPS, Step, heading_key};

/// The overlay's copy, verbatim.
pub mod copy {
    pub const TITLE: &str = "Set up Aiden";
    pub const SR_DESCRIPTION: &str = "Add your profile and a model connection, then review Aiden's core features.";
    pub const BLURB: &str = "Add your profile and one model connection. You can change either later in Settings.";
    pub const PROGRESS: &str = "Setup progress";
    pub const SET_UP_LATER: &str = "Set up later";
    pub const CHECKING: &str = "Checking setup…";
    pub const TRY_AGAIN: &str = "Try again";
    pub const PROFILE_TITLE: &str = "What should Aiden call you?";
    pub const PROFILE_BODY: &str = "This personalizes your profile and model context on this device.";
    pub const NAME: &str = "Name";
    pub const NAME_PLACEHOLDER: &str = "Your name";
    pub const STORED_PRIVATELY: &str = "Stored privately on this device.";
    pub const PROVIDER_TITLE: &str = "Connect your AI";
    pub const PROVIDER_BODY: &str = "Choose something you already use.";
    pub const CHOOSE_ANOTHER: &str = "Choose another connection";
    pub const LOADING_PROVIDERS: &str = "Loading providers…";
    pub const PROVIDERS_FAILED: &str = "Couldn’t load providers.";
    pub const SKIPPED: &str = "Provider setup skipped";
    pub const SKIPPED_BODY: &str = "Add one anytime from Settings → Providers.";
    pub const TOUR_TITLE: &str = "Finish setup";
    pub const EXPLORE: &str = "Explore Aiden’s features";
    pub const OTHER: &str = "Other features and privacy";
    pub const DEVICES: &str = "Phone and tablet access starts off. After setup, choose Connect a device in Settings → Connections; Aiden must stay running, and Tailscale is optional. Paired computers can switch between verified local-network and Tailscale routes. If delivery is uncertain, review the saved request before choosing Retry.";
    pub const PROMPT_CACHE: &str = "Settings → Context & Limits also offers optional prompt cache warming. It is off by default; enabling it allows paid refresh requests during active Aiden Agent chats when estimated savings justify the cost.";
    pub const IMAGE_KEYS: &str = "Image generation uses its own keys, added later in Settings → Image Generation. The connection you choose here is never used for images.";
    pub const BACK: &str = "Back";
    pub const NEXT: &str = "Next";
    pub const CONTINUE: &str = "Continue setup";
    pub const START: &str = "Start using Aiden";
    pub const USAGE_DATA_LABEL: &str = "Share anonymous usage and crash data";
    pub const USAGE_DATA_SUMMARY: &str = "Helps improve Aiden. Never includes your chats, files or keys.";
    pub const USAGE_DATA_ENV_DISABLED: &str = "Turned off by your environment (DO_NOT_TRACK or AIDEN_ANALYTICS)";

    /// `Step N of M`.
    pub fn step_of(n: usize, of: usize) -> String {
        format!("Step {n} of {of}")
    }

    /// The Read aloud disclosure (`data-onboarding-tts-privacy`).
    pub fn tts_privacy(computer: &str) -> String {
        format!(
            "Read aloud is separate and off by default. Configure it later in Settings → Voice & Speech → Text to Speech. Pressing the speaker sends the latest response text to Google, even for local-model replies; Google charges may apply. Paired phones and tablets use this {computer}’s setup; they cannot enable or configure Read aloud themselves. This setup screen does not send speech requests."
        )
    }

    /// The connected card's title.
    pub fn ready_for_chat(label: &str) -> String {
        format!("{label} is ready for chat")
    }

    pub const GOOGLE_ACCESS_BODY: &str =
        "Choose exactly where Gemini appears, then review what leaves this device. You can change this later.";
    pub const GOOGLE_TRANSCRIPTION_BODY: &str = "Allow Gemini transcription without changing your current Voice provider. Google models stay out of new model pickers.";
    pub const GOOGLE_MODELS_BODY: &str =
        "Allow Gemini transcription and add Google chat models without changing your current Voice provider.";
    pub const GOOGLE_PRIVACY: &str = "Privacy & device access";
    pub const GOOGLE_CLOUD_AUDIO: &str = "Aiden streams your recording to Google. If Live transcription fails, Aiden uploads the saved recording only after you approve a retry that may incur another Gemini charge.";
    pub const GOOGLE_API_KEY: &str =
        "Stored encrypted on this device and used for Gemini voice plus any existing chat already pinned to Google.";
    pub const GOOGLE_PASTE_MAC: &str = "Accessibility is optional and used only to paste into another app; without it Aiden copies the transcript. Gemini does not need Screen Recording.";
    pub const GOOGLE_PASTE_LINUX: &str = "Aiden pastes into another app with a keystroke tool such as xdotool or ydotool, and copies the transcript when none works.";
    pub const GOOGLE_PASTE_OTHER: &str =
        "Aiden copies the transcript to the clipboard so you can paste it into another app.";

    /// An existing provider that can't chat yet.
    pub fn repair_connection(review_access: bool, label: &str) -> String {
        format!("{}: {label}", if review_access { "Review chat access" } else { "Finish connection" })
    }

    /// An existing provider's button.
    pub fn use_connection(label: &str) -> String {
        format!("Use this connection: {label}")
    }
}

pub const OVERLAY_KEY: &str = "onboarding";
pub const PANEL_KEY: &str = "onboarding-panel";
pub const FOOTER_KEY: &str = "onboarding-footer";
pub const BACK_KEY: &str = "onboarding-back";
pub const NEXT_KEY: &str = "onboarding-next";
pub const SKIP_KEY: &str = "onboarding-skip";
pub const NAME_KEY: &str = "onboarding-name";
pub const USAGE_ROW_KEY: &str = "onboarding-usage";
pub const USAGE_SWITCH_KEY: &str = "onboarding-usage-switch";
pub const USAGE_SHEET_LINK_KEY: &str = "onboarding-usage-whats-sent";
pub const USAGE_SHEET_DIALOG_KEY: &str = "onboarding-usage-whats-sent-dialog";
pub const GOOGLE_ACCESS_DIALOG_KEY: &str = "onboarding-google-access-dialog";
/// Google's Finish connection / Review chat access button, the access dialog's opener.
pub const GOOGLE_REPAIR_KEY: &str = "onboarding-repair-google";
/// The access choice's radio group; its options are `option_key`s of it.
pub const GOOGLE_SCOPE_KEY: &str = "onboarding-google-scope";
pub const GOOGLE_SCOPE_MODELS_KEY: &str = "onboarding-google-scope-models_and_transcription";
pub const GOOGLE_SCOPE_TRANSCRIPTION_KEY: &str = "onboarding-google-scope-transcription_only";
/// The dialog's confirm and cancel (`dialog_footer`'s keys).
pub const GOOGLE_SCOPE_SAVE_KEY: &str = "onboarding-google-access-dialog-confirm";
pub const GOOGLE_SCOPE_CANCEL_KEY: &str = "onboarding-google-access-dialog-cancel";
pub const GOOGLE_SCOPE_ERROR_KEY: &str = "onboarding-google-scope-error";
/// The sheet's Close (`dialog_footer`'s `{key}-cancel`).
pub const USAGE_SHEET_CLOSE_KEY: &str = "onboarding-usage-whats-sent-dialog-cancel";
pub const EXPLORE_KEY: &str = "onboarding-explore";
pub const OTHER_KEY: &str = "onboarding-other";
pub const TTS_PRIVACY_KEY: &str = "onboarding-tts-privacy";
pub const NOTICE_KEY: &str = "usage-data-notice";
pub const NOTICE_OK_KEY: &str = "usage-data-notice-ok";
pub const NOTICE_TURN_OFF_KEY: &str = "usage-data-notice-turn-off";
pub const NOTICE_DISMISS_KEY: &str = "usage-data-notice-dismiss";
pub const CHECKING_KEY: &str = "onboarding-checking";

/// The panel size for a window (`min(860, w−32) × min(600, h−60)`), or full-bleed below `760`
/// (`max-[760px]:w-full max-[760px]:h-full`).
pub fn panel_size((w, h): (f32, f32)) -> (f32, f32) {
    if w < 760.0 { (w.max(0.0), h.max(0.0)) } else { (860.0_f32.min(w - 32.0), 600.0_f32.min(h - 60.0)) }
}

/// The overlay: `view(host, cx)` for the app's root while onboarding is open.
pub fn view<H: OnboardingHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    view_with_window_controls(host, cx, None)
}

/// [`view`] with the Aiden-drawn window controls mounted inside the topmost open modal (setup,
/// or the "What’s sent" sheet over it), so a press on them reaches the window while either is
/// open, as `linux-window-controls.spec.ts` requires.
pub fn view_with_window_controls<H: OnboardingHost + 'static>(
    host: &H,
    _cx: &Cx<H>,
    window_controls: Option<El>,
) -> El {
    overlay_with_window_controls(host, &host.onboarding_look(), window_controls)
}

/// The one-time usage-data notice (`UsageDataNotice` in `usage-data.tsx`).
pub fn usage_data_notice<H: OnboardingHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let ui = host.onboarding_ui();
    if ui.open || !ui.state_ready || ui.notice_answered {
        return None;
    }
    let status = host.usage_data()?;
    if !status.notice_pending {
        return None;
    }
    let (p, t) = (&look.p, &look.t);
    let mut card = col()
        .key(NOTICE_KEY)
        .role("region")
        .label("Aiden now shares anonymous usage data")
        .w(360.0)
        .radius(RADII.card)
        .fill(p.popover)
        .padding(16.0)
        .gap(12.0)
        .child(
            row()
                .items_start()
                .gap(12.0)
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(4.0)
                        .child(
                            text("Aiden now shares anonymous usage data")
                                .role("heading")
                                .level(2)
                                .font(t.strong)
                                .color(p.text),
                        )
                        .child(
                            text(format!(
                                "{} You can turn it off anytime in Settings → About.",
                                copy::USAGE_DATA_SUMMARY
                            ))
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                        )
                        .child(
                            el().key(USAGE_SHEET_LINK_KEY)
                                .role("button")
                                .label("What’s sent")
                                .focusable(true)
                                .focus_default(p)
                                .mt(4.0)
                                .on_press(|s: &mut H| s.onboarding_ui_mut().usage_sheet_open = true)
                                .child(text("What’s sent").font(t.small_strong).color(p.accent_text)),
                        ),
                )
                .child(
                    Button::new(NOTICE_DISMISS_KEY, "Dismiss")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::X)
                        .icon_only()
                        .on_press(|s: &mut H, _tx: &mut Tx| machine::answer_usage_notice(s, "ok"))
                        .build(p, t),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    Button::new(NOTICE_TURN_OFF_KEY, "Turn off")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|s: &mut H, _tx: &mut Tx| machine::answer_usage_notice(s, "turn-off"))
                        .build(p, t),
                )
                .child(
                    Button::new(NOTICE_OK_KEY, "OK")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .on_press(|s: &mut H, _tx: &mut Tx| machine::answer_usage_notice(s, "ok"))
                        .build(p, t),
                ),
        );
    for s in p.elevation.modal {
        card = card.box_shadow(to_shadow(s));
    }
    Some(card)
}

/// The overlay with an explicit look.
pub fn overlay<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    overlay_with_window_controls(host, look, None)
}

fn overlay_with_window_controls<H: OnboardingHost + 'static>(host: &H, look: &Look, window_controls: Option<El>) -> El {
    let ui = host.onboarding_ui();
    if !ui.open && ui.state_ready {
        return match usage_data_notice(host, look) {
            Some(notice) => {
                let mut root = col().w_full().h_full().items_end().justify_end().padding(16.0).child(notice);
                if ui.usage_sheet_open {
                    root = root.child(usage_sheet(host, look, window_controls));
                }
                root
            }
            None => el().key("onboarding-idle"),
        };
    }
    let p = &look.p;
    let (w, h) = panel_size(host.viewport());
    // `overflow-hidden rounded-dialog bg-popover shadow-onboarding`: CSS `overflow: hidden` clips
    // the children but never the box's own shadow, whereas Rune's `clip_rounded` clips the
    // element's shadows too. The shadow therefore sits on an unclipped box behind the clipped
    // panel, at the same size and radius.
    let narrow = host.viewport().0 < 760.0;
    let radius = if narrow { 0.0 } else { RADII.dialog };
    let mut panel_inner = row()
        .key(PANEL_KEY)
        .role("region")
        .label(copy::TITLE)
        .busy(ui.saving)
        .size(w, h)
        .max_w(w)
        .min_w(0.0)
        .frame_motion(rune::Anim::INSTANT)
        .radius(radius)
        .clip_rounded(radius)
        .fill(p.popover);
    if !narrow {
        panel_inner = panel_inner.child(aside(host, look));
    }
    let panel = panel_inner.child(main_column(host, look, narrow));
    let mut panel = col().size(w, h).max_w(w).min_w(0.0).frame_motion(rune::Anim::INSTANT).radius(radius).child(panel);
    if !narrow {
        for s in p.elevation.onboarding {
            panel = panel.box_shadow(to_shadow(s));
        }
    }
    let mut overlay = col()
        .key(OVERLAY_KEY)
        .role("dialog")
        .label(copy::TITLE)
        .description(copy::SR_DESCRIPTION)
        .modal_trap()
        .w_full()
        .h_full()
        .frame_motion(rune::Anim::INSTANT)
        .fill(p.window_base);
    if narrow {
        overlay = overlay.items_start().justify_start();
    } else {
        overlay = overlay.items_center().justify_center().pt(44.0).px(16.0).pb(16.0);
    }
    overlay = overlay
        // `DialogPrimitive.Title className="sr-only"`: the dialog's name is also a heading in the
        // tree, clipped out of sight.
        .child(
            text(copy::TITLE)
                .role("heading")
                .level(1)
                .label(copy::TITLE)
                .absolute(0.0, 0.0)
                .size(1.0, 1.0)
                .clip_rounded(0.0)
                .opacity(0.0),
        )
        .child(panel);
    if ui.usage_sheet_open {
        overlay = overlay.child(usage_sheet(host, look, window_controls));
    } else if ui.google_scope_dialog.is_some() {
        overlay = overlay.child(google_access_dialog(host, look));
    } else if let Some(controls) = window_controls {
        overlay = overlay.child(controls);
    }
    overlay
}

fn aside<H: OnboardingHost>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let index = host.onboarding_ui().index;
    let mut steps = col().role("list").label(copy::PROGRESS).gap(8.0);
    for (i, step) in STEPS.iter().enumerate() {
        let reached = i <= index;
        let badge = el()
            .size(20.0, 20.0)
            .radius(RADII.pill)
            .fill(if reached { p.fill_accent.rest } else { p.control })
            .items_center()
            .justify_center()
            .child(if i < index {
                icon(&aiden_icons::lucide::CHECK, 12.0).color(p.fill_accent.foreground)
            } else {
                text((i + 1).to_string()).font(rune::TextStyle { weight: 600.0, ..t.mini }).color(if reached {
                    p.fill_accent.foreground
                } else {
                    p.text
                })
            });
        // React's `<li>` has no `aria-label`: its number and label are StaticText children.
        let mut item = row()
            .key(format!("onboarding-progress-{}", step.id()))
            .role("listitem")
            .items_center()
            .gap(8.0)
            .child(badge)
            .child(text(step.label()).font(t.small_strong).color(if reached { p.text } else { p.text3 }));
        if i == index {
            item = item.current(rune::Current::Step);
        }
        steps = steps.child(item);
    }
    col()
        .w(220.0)
        .h_full()
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.separator)
        .px(20.0)
        .pb(20.0)
        .pt(28.0)
        .justify_between()
        .child(
            col()
                .child(app_icon(host.app_icon(), 56.0, p))
                .child(
                    text(copy::TITLE)
                        .role("heading")
                        .level(1)
                        .label(copy::TITLE)
                        .font(t.heading2)
                        .color(p.text)
                        .mt(20.0),
                )
                .child(text(copy::BLURB).font(t.small.lh(20.0)).color(p.text2).mt(8.0).wrap()),
        )
        .child(steps)
}

fn main_column<H: OnboardingHost + 'static>(host: &H, look: &Look, narrow: bool) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let step = machine::step(host);
    let mut lead = row().items_center().gap(10.0);
    if narrow {
        lead = lead.child(app_icon(host.app_icon(), 28.0, p));
    }
    lead = lead.child(text(copy::step_of(ui.index + 1, STEPS.len())).font(t.small_strong).color(p.text2));
    let mut header = row()
        .h(56.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .px(24.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(lead);
    if step == Step::Provider && ui.connected.is_none() {
        header = header.child(
            Button::new(SKIP_KEY, copy::SET_UP_LATER)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!ui.state_ready || ui.saving)
                .on_press(|s: &mut H, tx: &mut Tx| machine::skip_provider(s, tx))
                .build(p, t),
        );
    }

    let mut content = col().w_full().min_w(0.0).px(24.0).py(20.0);
    if let Some(error) = &ui.load_error {
        content = content.child(
            col()
                .role("alert")
                .mb(16.0)
                .radius(RADII.card)
                .fill(p.status(aiden_ui::pal::Tone::Red).surface)
                .padding(12.0)
                .child(text(error.clone()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink).wrap()),
        );
    }
    if !ui.state_ready && ui.load_error.is_none() {
        content = content.child(
            row()
                .key(CHECKING_KEY)
                .role("status")
                .min_h(192.0)
                .w_full()
                .items_center()
                .justify_center()
                .gap(8.0)
                .child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 16.0).color(p.text2).a11y_hidden())
                .child(text(copy::CHECKING).font(t.small).color(p.text2)),
        );
    } else if ui.state_ready {
        content = content.child(match step {
            Step::Profile => profile_step(host, look),
            Step::Provider => provider_step(host, look),
            Step::Tour => tour_step(host, look),
        });
    }

    let back = Button::new(BACK_KEY, copy::BACK)
        .variant(Variant::Transparent)
        .icon(&aiden_icons::lucide::CHEVRON_LEFT)
        .disabled(!ui.state_ready || ui.index == 0 || ui.saving || ui.creating_bot)
        .on_press(|s: &mut H, tx: &mut Tx| machine::back(s, tx))
        .build(p, t);
    let mut actions = row().min_w(0.0).items_center().gap(12.0);
    if step != Step::Provider || ui.connected.is_some() {
        let label = match step {
            Step::Tour => copy::START,
            Step::Provider => copy::CONTINUE,
            Step::Profile => copy::NEXT,
        };
        actions = actions.child(
            Button::new(NEXT_KEY, label)
                .variant(Variant::Accent)
                // `{label} <ChevronRight />`: the label, then the chevron at the button's icon size.
                .content(next_content(label, p, t))
                .press_feedback(look.m.reduced)
                .disabled(!machine::can_continue(host) || ui.saving)
                .on_press(|s: &mut H, tx: &mut Tx| machine::next(s, tx))
                .build(p, t),
        );
    }
    // `px-6 py-4` over a 1 pt top border (`border-b` is inside the 65 pt band): the padding
    // starts below the line, as the web's border-box does.
    let footer = row()
        .key(FOOTER_KEY)
        .items_center()
        .justify_between()
        .px(24.0)
        .pt(17.0)
        .pb(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
        .child(back)
        .child(actions);

    col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(header)
        .child(scroll_area(SCROLL_KEY, content).w_full().min_w(0.0).min_h(0.0).scroll_edge_fade(12.0))
        .child(footer)
}

/// The app icon (`<img className="size-14" aria-hidden>`): the app's decoded
/// `resources/app-icon.png` when the host provides it, else the monochrome mark.
fn app_icon(image: Option<rune::Pixels>, side: f32, p: &aiden_ui::Pal) -> El {
    match image {
        Some(pixels) => el().size(side, side).pixels(&pixels).a11y_hidden(),
        None => icon(&aiden_icons::AIDEN, side).color(p.text).a11y_hidden(),
    }
}

/// The accent footer button's visible content: label then a trailing chevron, in the button's
/// ink (`Button` draws a leading icon only).
fn next_content(label: &str, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let ink = aiden_ui::components::button::look(p, Variant::Accent, false).ink;
    let (_, _, gap, icon_size) = aiden_ui::components::button::Size::Medium.metrics();
    row()
        .items_center()
        .gap(gap)
        .child(text(label.to_owned()).font(t.button).color(ink).nowrap())
        .child(icon(&aiden_icons::lucide::CHEVRON_RIGHT, icon_size).color(ink).a11y_hidden())
}

/// A step heading: icon, `h2` (focusable by script), and its lead.
fn step_heading(step: Step, glyph: &'static rune::Icon, title: &str, body: Option<&str>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut copy_col = col().min_w(0.0).grow(1.0).child(
        text(title.to_owned())
            .key(heading_key(step))
            .role("heading")
            .level(2)
            .label(title.to_owned())
            .focusable(true)
            .tab_index(-1)
            .no_focus_ring()
            .font(t.heading2)
            .color(p.text),
    );
    if let Some(body) = body {
        copy_col = copy_col.child(text(body.to_owned()).font(t.small).color(p.text2).mt(6.0).wrap());
    }
    row().w_full().items_start().gap(12.0).child(icon(glyph, 20.0).color(p.accent_text).mt(2.0)).child(copy_col)
}

fn name_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().name
}

fn set_name_focus<H: OnboardingHost>(host: &mut H, on: bool) {
    host.onboarding_ui_mut().name_focused = on;
}

fn profile_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let field = input(
        NAME_KEY,
        copy::NAME,
        &ui.name,
        name_access::<H>,
        copy::NAME_PLACEHOLDER,
        (false, ui.saving),
        Focus { focused: ui.name_focused, set: set_name_focus::<H> },
        p,
        t,
    )
    .h(40.0)
    .mt(8.0)
    .on_key(|s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
        if ev.key != Key::Enter {
            return false;
        }
        machine::next(s, tx);
        true
    });
    col()
        .key("onboarding-step-profile")
        .max_w(448.0)
        .child(step_heading(
            Step::Profile,
            &aiden_icons::lucide::USER_ROUND,
            copy::PROFILE_TITLE,
            Some(copy::PROFILE_BODY),
            look,
        ))
        .child(col().mt(24.0).child(text(copy::NAME).font(t.small_strong).color(p.text)).child(field))
        .child(
            row()
                .mt(16.0)
                .items_center()
                .gap(8.0)
                .child(icon(&aiden_icons::lucide::LOCK, 16.0).color(p.accent_text))
                .child(text(copy::STORED_PRIVATELY).font(t.small).color(p.text2)),
        )
}

fn provider_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let mut list = col().mt(16.0).gap(12.0);
    if let Some(connected) = &ui.connected {
        list = list.child(
            col()
                .key("onboarding-connected")
                .role("status")
                .radius(RADII.card)
                .fill(p.well)
                .padding(16.0)
                .child(text(copy::ready_for_chat(&connected.label)).font(t.strong).color(p.text))
                .child(text(connected.model.clone()).font(t.small).color(p.text2))
                .child(
                    row().child(
                        Button::new("onboarding-choose-another", copy::CHOOSE_ANOTHER)
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .disabled(ui.saving)
                            .on_press(|s: &mut H, _tx: &mut Tx| machine::choose_another(s))
                            .build(p, t),
                    ),
                ),
        );
    } else {
        match host.onboarding_providers() {
            ProvidersState::Loading => {
                list = list.child(text(copy::LOADING_PROVIDERS).role("status").font(t.regular).color(p.text));
            }
            ProvidersState::Failed => {
                list = list.child(
                    row()
                        .role("alert")
                        .items_center()
                        .gap(8.0)
                        .child(text(copy::PROVIDERS_FAILED).font(t.regular).color(p.text))
                        .child(
                            Button::new("onboarding-providers-retry", copy::TRY_AGAIN)
                                .on_press(|s: &mut H, _tx: &mut Tx| s.reload_providers())
                                .build(p, t),
                        ),
                );
            }
            ProvidersState::Ready(providers) => {
                let existing = providers.iter().filter(|pr| {
                    // Codex is listed only while its sign-in is healthy, and its card repairs it.
                    (pr.id != "openai-codex" || host.available_chat_model(pr).is_some())
                        && (pr.is_builtin != Some(true) || pr.has_key || pr.can_logout == Some(true))
                });
                for provider in existing {
                    let chosen = provider.clone();
                    if host.available_chat_model(provider).is_some() {
                        list = list.child(
                            Button::new(
                                format!("onboarding-use-{}", provider.id),
                                copy::use_connection(&provider.label),
                            )
                            .disabled(ui.saving)
                            .on_press(move |s: &mut H, _tx: &mut Tx| machine::use_connection(s, &chosen))
                            .build(p, t),
                        );
                    } else {
                        list = list.child(
                            Button::new(
                                format!("onboarding-repair-{}", provider.id),
                                copy::repair_connection(
                                    machine::needs_google_chat_access(host, provider),
                                    &provider.label,
                                ),
                            )
                            .disabled(ui.saving)
                            .on_press(move |s: &mut H, tx: &mut Tx| machine::repair_connection(s, &chosen, tx))
                            .build(p, t),
                        );
                    }
                }
                if let Some(chooser) = host.provider_chooser() {
                    list = list.child(chooser(host, look));
                }
            }
        }
    }
    let mut step = col()
        .key("onboarding-step-provider")
        .child(step_heading(
            Step::Provider,
            &aiden_icons::lucide::NETWORK,
            copy::PROVIDER_TITLE,
            Some(copy::PROVIDER_BODY),
            look,
        ))
        .child(list);
    if let Some(error) = &ui.provider_error {
        step = step.child(
            text(error.clone())
                .role("alert")
                .font(t.small)
                .color(p.status(aiden_ui::pal::Tone::Red).ink)
                .mt(12.0)
                .wrap(),
        );
    }
    step
}

/// A `<details>` box on the last step.
fn disclosure<H: OnboardingHost + 'static>(
    key: &str,
    summary: &str,
    open: bool,
    toggle: fn(&mut H),
    body: Vec<El>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut details =
        col().key(key.to_owned()).w_full().min_w(0.0).mt(12.0).radius(RADII.card).fill(p.well).px(16.0).py(12.0).child(
            row()
                .key(format!("{key}-summary"))
                .role("button")
                .label(summary.to_owned())
                .expanded(open)
                .focusable(true)
                .items_center()
                .gap(6.0)
                .child(
                    icon(
                        if open { &aiden_icons::lucide::CHEVRON_DOWN } else { &aiden_icons::lucide::CHEVRON_RIGHT },
                        12.0,
                    )
                    .color(p.text),
                )
                .child(text(summary.to_owned()).font(t.small_strong).color(p.text))
                .on_press(toggle),
        );
    if open {
        for child in body {
            details = details.child(child);
        }
    }
    details
}

fn toggle_features<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    ui.features_open = !ui.features_open;
}

fn toggle_privacy<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    ui.privacy_open = !ui.privacy_open;
}

/// `UsageDataOnboardingRow`.
pub fn usage_row<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let status = host.usage_data();
    let on = status.is_some_and(|s| s.shown_enabled());
    let summary =
        if status.is_some_and(|s| s.env_disabled) { copy::USAGE_DATA_ENV_DISABLED } else { copy::USAGE_DATA_SUMMARY };
    let mut control =
        switch(USAGE_SWITCH_KEY, copy::USAGE_DATA_LABEL, on, move |s: &mut H| machine::set_usage_data(s, !on), p);
    if status.is_none_or(|s| s.env_disabled) {
        control = control.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    row()
        .key(USAGE_ROW_KEY)
        .role("group")
        .label(copy::USAGE_DATA_LABEL)
        .description(summary)
        .mt(20.0)
        .items_center()
        .gap(16.0)
        .radius(RADII.card)
        .fill(p.well)
        .px(16.0)
        .py(12.0)
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(text(copy::USAGE_DATA_LABEL).font(t.small_strong).color(p.text))
                .child(text(summary).font(t.small).color(p.text2).mt(2.0).wrap())
                // `UsageDataSheetLink layer="onboarding"`: a link-styled trigger that keeps the
                // shared focus-visible ring.
                .child(
                    el().key(USAGE_SHEET_LINK_KEY)
                        .role("button")
                        .label("What’s sent")
                        .focusable(true)
                        .focus_default(p)
                        .mt(4.0)
                        .on_press(|s: &mut H| s.onboarding_ui_mut().usage_sheet_open = true)
                        .child(text("What’s sent").font(t.small_strong).color(p.accent_text)),
                ),
        )
        .child(control)
}

fn close_usage_sheet<H: OnboardingHost>(s: &mut H, tx: &mut Tx) {
    s.onboarding_ui_mut().usage_sheet_open = false;
    // `returnFocus={() => triggerRef.current}`: back to the row's link, ringed only when the sheet
    // was dismissed from the keyboard.
    let ring = tx.by_keys();
    tx.focus(USAGE_SHEET_LINK_KEY, ring);
}

/// `UsageDataSheet` with `layer="onboarding"`, delegating to the shared `aiden-ui` dialog frame.
fn usage_sheet<H: OnboardingHost + 'static>(host: &H, look: &Look, window_controls: Option<El>) -> El {
    let registry = aiden_analytics::commands::analytics_registry_view();
    usage_data_sheet(
        UsageDataSheetProps {
            dialog_key: USAGE_SHEET_DIALOG_KEY,
            opener_key: USAGE_SHEET_LINK_KEY,
            layer: DialogLayer::Onboarding,
            viewport: host.viewport(),
        },
        &registry,
        close_usage_sheet::<H>,
        window_controls,
        &look.m,
        &look.p,
        &look.t,
    )
}

fn close_google_access<H: OnboardingHost>(s: &mut H, tx: &mut Tx) {
    if s.onboarding_ui().saving {
        return;
    }
    s.onboarding_ui_mut().google_scope_dialog = None;
    let ring = tx.by_keys();
    // `returnFocus`: the connection's own button, or Continue setup once the connection is ready.
    if s.onboarding_ui().connected.is_some() {
        tx.focus(NEXT_KEY, ring);
    } else {
        tx.focus(GOOGLE_REPAIR_KEY, ring);
    }
}

/// `GeminiVoiceSetupDialog` with `activatesVoice={false}`: where Gemini may appear, what leaves
/// the device, and the key's status.
fn google_access_dialog<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let scope = ui.google_scope_dialog.as_deref().unwrap_or(machine::TRANSCRIPTION_ONLY);
    let has_key = match host.onboarding_providers() {
        ProvidersState::Ready(list) => list.iter().any(|pr| pr.id == "google" && pr.has_key),
        _ => false,
    };
    let cards = [
        ChoiceCard {
            value: machine::TRANSCRIPTION_ONLY.to_owned(),
            title: "Transcription only".to_owned(),
            description: copy::GOOGLE_TRANSCRIPTION_BODY.to_owned(),
            badge: Some(("Recommended".to_owned(), BadgeColor::Blue)),
        },
        ChoiceCard {
            value: machine::MODELS_AND_TRANSCRIPTION.to_owned(),
            title: "Models + transcription".to_owned(),
            description: copy::GOOGLE_MODELS_BODY.to_owned(),
            badge: None,
        },
    ];
    let mut body = col().gap(16.0).child(radio_cards(
        GOOGLE_SCOPE_KEY,
        "Gemini access",
        &cards,
        scope,
        |s: &mut H, value: &str| s.onboarding_ui_mut().google_scope_dialog = Some(value.to_owned()),
        p,
        t,
    ));
    if has_key
        && scope == machine::MODELS_AND_TRANSCRIPTION
        && let Some(visibility) = host.google_model_visibility()
    {
        body = body.child(visibility(host, look));
    }
    let item = |glyph: &'static rune::Icon, lead: &'static str, rest: String| {
        row().items_start().gap(8.0).child(icon(glyph, 14.0).color(p.text2).mt(2.0).a11y_hidden()).child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(text(lead).font(t.small_strong).color(p.text))
                .child(text(rest).font(t.small).color(p.text2).wrap()),
        )
    };
    let paste = match host.platform() {
        aiden_core::Platform::MacOs => copy::GOOGLE_PASTE_MAC,
        aiden_core::Platform::Linux => copy::GOOGLE_PASTE_LINUX,
        aiden_core::Platform::Other => copy::GOOGLE_PASTE_OTHER,
    };
    body = body
        .child(
            col()
                .role("region")
                .label(copy::GOOGLE_PRIVACY)
                .radius(RADII.card)
                .fill(p.well)
                .padding(12.0)
                .gap(8.0)
                .child(text(copy::GOOGLE_PRIVACY).role("heading").level(3).font(t.small_strong).color(p.text))
                .child(item(&aiden_icons::lucide::MIC_VOCAL, "Cloud audio.", copy::GOOGLE_CLOUD_AUDIO.to_owned()))
                .child(item(&aiden_icons::lucide::KEY_ROUND, "API key.", copy::GOOGLE_API_KEY.to_owned()))
                .child(item(
                    &aiden_icons::lucide::SHIELD_CHECK,
                    "System permissions.",
                    format!("Microphone is required to record. {paste}"),
                )),
        )
        .child(
            text(if has_key { "A Google API key is configured." } else { "A Google API key is required next." })
                .live_region(rune::LiveRegion::Polite)
                .font(t.small)
                .color(if has_key { p.text2 } else { p.text3 }),
        );
    if let Some(error) = &ui.provider_error {
        body = body.child(
            text(error.clone())
                .key(GOOGLE_SCOPE_ERROR_KEY)
                .role("alert")
                .font(t.small)
                .color(p.status(aiden_ui::pal::Tone::Red).ink)
                .wrap(),
        );
    }
    let mut state = DialogState::new();
    state.open = true;
    state.busy = ui.saving;
    state.opener = Some(GOOGLE_REPAIR_KEY.to_owned());
    let footer = dialog_footer(
        DialogActions::<H> {
            key: GOOGLE_ACCESS_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if has_key { "Save Gemini access" } else { "Continue to API key" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(close_google_access::<H>),
            on_confirm: Box::new(|s: &mut H, tx: &mut Tx| {
                machine::save_google_scope(s);
                if s.onboarding_ui().google_scope_dialog.is_none() {
                    close_google_access(s, tx);
                }
            }),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: GOOGLE_ACCESS_DIALOG_KEY,
            title: "Set up Google Gemini access?",
            description: Some(copy::GOOGLE_ACCESS_BODY),
            size: DialogSize::Default,
            layer: DialogLayer::Onboarding,
            viewport: host.viewport(),
        },
        &state,
        body,
        Some(footer),
        close_google_access::<H>,
        &look.m,
        p,
        t,
    )
}

fn tour_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let mut step = col().key("onboarding-step-tour").w_full().min_w(0.0);
    if ui.provider_skipped {
        step = step.child(
            col()
                .mb(16.0)
                .radius(RADII.card)
                .fill(p.well)
                .px(16.0)
                .py(12.0)
                .child(text(copy::SKIPPED).font(t.small_strong).color(p.text))
                .child(text(copy::SKIPPED_BODY).font(t.small).color(p.text2).mt(4.0)),
        );
    }
    let paragraph = |s: String, key: Option<&str>| {
        let mut e = text(s).font(t.small.lh(20.0)).color(p.text2).mt(12.0).max_w(672.0).wrap();
        if let Some(k) = key {
            e = e.key(k.to_owned());
        }
        e
    };
    let computer = local_computer_noun(host.platform());
    let privacy = vec![
        text(copy::DEVICES).font(t.small).color(p.text3).mt(4.0).wrap(),
        paragraph(copy::tts_privacy(computer), Some(TTS_PRIVACY_KEY)),
        paragraph(copy::PROMPT_CACHE.to_owned(), None),
        paragraph(copy::IMAGE_KEYS.to_owned(), None),
    ];
    let features_body = if ui.features_open {
        let caps = host.feature_capabilities().unwrap_or_else(|| crate::provider::FeatureCapabilities {
            computer_use: host.platform() == aiden_core::Platform::MacOs,
            bots: false,
            bot_computers: false,
            platform: host.platform(),
            design_mode: Some(false),
            design_live: Some(false),
            mcp_server: Some(true),
            child_chats: Some(false),
        });
        let shown = crate::gallery::visible_gallery_features(&caps);
        // The gallery lays out inside the disclosure inside the main column: panel width less
        // the 220 pt aside (when shown), content `px-6` (48), scroll_area gutter (11), and
        // disclosure inner `px-4` (32).
        let (panel_w, _) = panel_size(host.viewport());
        let aside_w = if host.viewport().0 < 760.0 { 0.0 } else { 220.0 };
        let gallery_w = (panel_w - aside_w - 48.0 - aiden_ui::components::shell::SCROLLBAR_GUTTER - 32.0).max(0.0);
        vec![crate::gallery::gallery_view(&shown, host.platform(), gallery_w, look)]
    } else {
        Vec::new()
    };
    let mut step = step
        .child(step_heading(Step::Tour, &aiden_icons::lucide::CHECK, copy::TOUR_TITLE, None, look))
        .child(usage_row(host, look));
    if ui.first_bot_shown {
        step = step.child(crate::bots_step::view(host, look));
    }
    step.child(disclosure(EXPLORE_KEY, copy::EXPLORE, ui.features_open, toggle_features::<H>, features_body, look))
        .child(disclosure(OTHER_KEY, copy::OTHER, ui.privacy_open, toggle_privacy::<H>, privacy, look))
}

#[cfg(test)]
mod tests {
    use super::panel_size;

    #[test]
    fn panel_size_goes_full_bleed_below_760_and_caps_above() {
        assert_eq!(panel_size((600.0, 700.0)), (600.0, 700.0));
        assert_eq!(panel_size((759.0, 640.0)), (759.0, 640.0));
        assert_eq!(panel_size((1280.0, 800.0)), (860.0, 600.0));
        assert_eq!(panel_size((800.0, 620.0)), (768.0, 560.0));
    }
}
