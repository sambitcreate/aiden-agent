//! The `#1047` onboarding gate (`OnboardingDialogShell` + `OnboardingFlow`): a full-window
//! centered 3-step flow (`Identity & Theme` → `Connect AI` → `Project & Safety`) with top
//! centered horizontal steps, a centered popover card (`540px` on Steps 1 & 3, `740px` on Step 2),
//! one scrolling content area, and the footer below the card.

use aiden_settings_core::copy::local_computer_noun;
use aiden_theme::generated::{PRESETS, RADII};
use aiden_theme::{AppearanceMode, PresetId, Scheme, ThemeSelection};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards, switch};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::DialogLayer;
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::components::text::BadgeColor;
use aiden_ui::components::usage_data_sheet::{UsageDataSheetProps, usage_data_sheet};
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::{Tone, to_shadow};
use rune::{Color, Cx, El, Key, KeyEvent, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{BotAccessDisclosure, OnboardingHost, StarterWorkspaceSafetyChoice};
use crate::machine::{self, SCROLL_KEY, STEPS, Step, heading_key};
use crate::view_provider::{google_access_dialog, provider_step};

/// The overlay's copy, verbatim from `origin/main` `#1047` (`onboarding-{flow,gate,get-started}.tsx`).
pub mod copy {
    use crate::StarterWorkspaceSafetyChoice;

    pub const TITLE: &str = "Set up Aiden";
    pub const SR_DESCRIPTION: &str =
        "Personalize your profile and theme, connect a model provider, and choose your starter workspace approvals.";
    pub const PROGRESS: &str = "Setup steps";
    pub const SET_UP_LATER: &str = "Skip provider";
    pub const CHECKING: &str = "Checking setup…";
    pub const TRY_AGAIN: &str = "Try again";
    pub const PROFILE_TITLE: &str = "Welcome to Aiden";
    pub const PROFILE_BODY: &str = "Set your name and pick a look for your workspace.";
    pub const NAME: &str = "Your name";
    pub const NAME_PLACEHOLDER: &str = "Your name";
    pub const APPEARANCE_MODE_LABEL: &str = "Appearance mode";
    pub const THEMES_LABEL: &str = "Themes";
    pub const PROVIDER_TITLE: &str = "Connect your AI";
    pub const PROVIDER_BODY: &str = "Sign in, paste an API key, or connect a local model server.";
    pub const SAVED_CONNECTIONS: &str = "Saved";
    pub const SIGN_IN_GROUP: &str = "Sign in";
    pub const API_KEYS_GROUP: &str = "API keys";
    pub const LOCAL_GROUP: &str = "Local & private models";
    pub const MORE_PROVIDERS: &str = "More providers & custom endpoints";
    pub const MORE_PROVIDERS_DESC: &str = "Tailscale, OpenAI-compatible servers, and additional providers";
    pub const SEARCH_PROVIDERS: &str = "Search providers";
    pub const SEARCH_PROVIDERS_PLACEHOLDER: &str = "Search providers…";
    pub const PROVIDERS_LOAD_FAILED: &str = "Additional providers could not be loaded.";
    pub const API_KEY_LABEL: &str = "API key";
    pub const API_KEY_PLACEHOLDER: &str = "Paste your API key";
    pub const VALIDATE_KEY: &str = "Validate key";
    pub const VALIDATING: &str = "Validating…";
    pub const SERVER_URL_LABEL: &str = "Server URL";
    pub const TAILSCALE_URL_LABEL: &str = "Tailscale server URL";
    pub const CHECK_SERVER: &str = "Check server";
    pub const CHECKING_SERVER: &str = "Checking…";
    pub const OPEN_SIGN_IN_PAGE: &str = "Open sign-in page";
    pub const SUBMIT: &str = "Submit";
    pub const SUBMITTING: &str = "Submitting…";
    pub const NEXT_BLOCKED_CHOOSE_PROVIDER: &str = "Choose a model connection to continue.";
    pub const NEXT_BLOCKED_REVIEW_GOOGLE: &str = "Review Google Gemini chat access to continue.";
    pub const NEXT_BLOCKED_CHATGPT: &str = "Sign in with ChatGPT to continue, or choose another connection.";
    pub const NEXT_BLOCKED_API_KEY: &str = "Paste an API key to continue.";
    pub const NEXT_BLOCKED_TAILSCALE: &str = "Enter the Tailscale server URL to continue.";
    pub const NEXT_BLOCKED_CUSTOM: &str = "Configure and save a custom provider to continue.";
    pub const CONNECTING: &str = "Connecting…";
    pub const VALIDATING_KEY: &str = "Validating key…";
    pub const DISCOVERING_MODELS: &str = "Discovering models…";
    pub const SKIPPED_BODY: &str = "Provider setup skipped — connect a provider anytime in Settings → Providers.";
    pub const TOUR_TITLE: &str = "Project folder & safety";
    pub const TOUR_BODY: &str =
        "Configure your starter chat. Future folders follow Settings → Approvals unless customized.";
    pub const FOLDER_SECTION: &str = "Project folder (optional)";
    pub const FOLDER_NONE: &str = "No folder selected (general chat)";
    pub const FOLDER_CHOOSE: &str = "Choose folder…";
    pub const FOLDER_CHANGE: &str = "Change…";
    pub const FOLDER_CLEAR: &str = "Clear";
    pub const SAFETY_SECTION: &str = "Starter workspace approvals";
    pub const CHAT_ONLY_DESCRIPTION: &str = "Chat without reading files or running commands in this workspace.";
    pub const EXPLORE: &str = "Explore capabilities";
    pub const OTHER: &str = "Privacy & billing notes";
    pub const PROMPT_CACHE: &str = "Settings → Context & Limits offers optional prompt cache warming. It is off by default; enabling it allows paid refresh requests during active Aiden Agent chats when estimated savings justify the cost.";
    pub const IMAGE_KEYS: &str = "Image generation uses separate keys configured in Settings → Image Generation. Your chat connection here is never used for images.";
    pub const BOT_FULL_ACCESS_DISCLOSURE: &str = "Bots you make start with Full access: they can use your files, apps and the web as you can. Start using Aiden accepts this; you can narrow a Bot’s access any time in its Settings tab.";
    pub const BOT_UNKNOWN_ACCESS_DISCLOSURE: &str = "You can choose what a Bot may reach any time in its Settings tab.";
    pub const BACK: &str = "Back";
    pub const NEXT: &str = "Continue";
    pub const CONTINUE: &str = "Continue";
    pub const START: &str = "Start using Aiden";
    pub const USAGE_DATA_LABEL: &str = "Share anonymous usage and crash data";
    pub const USAGE_DATA_SUMMARY: &str = "Helps improve Aiden. Never includes your chats, files or keys.";
    pub const USAGE_DATA_ENV_DISABLED: &str = "Turned off by your environment (DO_NOT_TRACK or AIDEN_ANALYTICS)";

    /// `Stored locally on this {computer}`.
    pub fn stored_locally(computer: &str) -> String {
        format!("Stored locally on this {computer}")
    }

    /// `approvalModeHelp` copy for Step 3 starter workspace approval choices.
    pub fn starter_approval_help(choice: StarterWorkspaceSafetyChoice, computer: &str) -> String {
        match choice {
            StarterWorkspaceSafetyChoice::Auto => {
                "A model approves routine actions and asks you about the rest.".to_owned()
            }
            StarterWorkspaceSafetyChoice::Ask => "Asks before sending, spending or changing anything.".to_owned(),
            StarterWorkspaceSafetyChoice::Never => format!(
                "Runs commands on your {computer}, changes files, uses Computer Use and goes ahead with purchases without asking. Passwords and codes still come to you, and your block rules, hand-off rules and approval hooks apply."
            ),
            StarterWorkspaceSafetyChoice::ChatOnly => CHAT_ONLY_DESCRIPTION.to_owned(),
        }
    }

    /// Warning shown when Step 3 selects `Never ask`.
    pub fn never_ask_warning(computer: &str) -> String {
        format!(
            "In this starter workspace Aiden won’t ask first, even before a purchase or the first use of your {computer}. Your other workspaces and your Bots follow Settings → Approvals."
        )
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
pub const NEXT_BLOCKED_REASON_KEY: &str = "onboarding-next-blocked-reason";
pub const SKIP_KEY: &str = "onboarding-skip";
pub const LOAD_RETRY_KEY: &str = "onboarding-load-retry";
pub const NAME_KEY: &str = "onboarding-name";
pub const USAGE_ROW_KEY: &str = "onboarding-usage";
pub const USAGE_SWITCH_KEY: &str = "onboarding-usage-switch";
pub const USAGE_SHEET_LINK_KEY: &str = "onboarding-usage-whats-sent";
pub const USAGE_SHEET_DIALOG_KEY: &str = "onboarding-usage-whats-sent-dialog";
pub const GOOGLE_ACCESS_DIALOG_KEY: &str = "onboarding-google-access-dialog";
pub const GOOGLE_REPAIR_KEY: &str = "onboarding-repair-google";
pub const GOOGLE_SCOPE_KEY: &str = "onboarding-google-scope";
pub const GOOGLE_SCOPE_MODELS_KEY: &str = "onboarding-google-scope-models_and_transcription";
pub const GOOGLE_SCOPE_TRANSCRIPTION_KEY: &str = "onboarding-google-scope-transcription_only";
pub const GOOGLE_SCOPE_SAVE_KEY: &str = "onboarding-google-access-dialog-confirm";
pub const GOOGLE_SCOPE_CANCEL_KEY: &str = "onboarding-google-access-dialog-cancel";
pub const GOOGLE_SCOPE_ERROR_KEY: &str = "onboarding-google-scope-error";
pub const USAGE_SHEET_CLOSE_KEY: &str = "onboarding-usage-whats-sent-dialog-cancel";
pub const EXPLORE_KEY: &str = "onboarding-explore";
pub const OTHER_KEY: &str = "onboarding-other";
pub const TTS_PRIVACY_KEY: &str = "onboarding-tts-privacy";
pub const MORE_PROVIDERS_KEY: &str = "onboarding-more-providers-trigger";
pub const PROVIDER_SEARCH_KEY: &str = "onboarding-provider-search";
pub const HOSTED_API_KEY_INPUT_KEY: &str = "onboarding-api-key";
pub const VALIDATE_KEY_BUTTON_KEY: &str = "onboarding-validate-key";
pub const SERVER_URL_INPUT_KEY: &str = "onboarding-server-url";
pub const CHECK_SERVER_BUTTON_KEY: &str = "onboarding-check-server";
pub const INLINE_AUTH_INPUT_KEY: &str = "onboarding-inline-auth-input";
pub const INLINE_AUTH_SUBMIT_KEY: &str = "onboarding-inline-auth-submit";
pub const APPEARANCE_MODE_GROUP_KEY: &str = "onboarding-appearance-mode";
pub const THEME_PRESET_GROUP_KEY: &str = "onboarding-theme-presets";
pub const FOLDER_CHOOSE_KEY: &str = "onboarding-folder-choose";
pub const FOLDER_CLEAR_KEY: &str = "onboarding-folder-clear";
pub const SAFETY_GROUP_KEY: &str = "onboarding-starter-safety";
pub const NEVER_ASK_WARNING_KEY: &str = "onboarding-never-ask-warning";
pub const BOT_ACCESS_DISCLOSURE_KEY: &str = "onboarding-bot-access-disclosure";
pub const NOTICE_KEY: &str = "usage-data-notice";
pub const NOTICE_OK_KEY: &str = "usage-data-notice-ok";
pub const NOTICE_TURN_OFF_KEY: &str = "usage-data-notice-turn-off";
pub const NOTICE_DISMISS_KEY: &str = "usage-data-notice-dismiss";
pub const CHECKING_KEY: &str = "onboarding-checking";

/// The key of one choice of a sign-in's question.
pub fn inline_auth_option_key(index: usize) -> String {
    format!("onboarding-inline-auth-option-{index}")
}

/// Card max width for a step (`#1047`: `740px` on Connect AI, `540px` on Steps 1 & 3).
pub const fn card_max_width(step: Step) -> f32 {
    match step {
        Step::Provider => 740.0,
        Step::Profile | Step::Tour => 540.0,
    }
}

/// Legacy panel size helper kept for narrow/wide geometry tests (`min(740, w−40) × min(h−84, ...)`).
pub fn panel_size((w, h): (f32, f32)) -> (f32, f32) {
    let cw = 740.0_f32.min((w - 40.0).max(0.0));
    let ch = (h - 84.0).max(0.0);
    (cw, ch)
}

/// The overlay: `view(host, cx)` for the app's root while onboarding is open.
pub fn view<H: OnboardingHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    view_with_window_controls(host, cx, None)
}

/// [`view`] with the Aiden-drawn window controls mounted inside the topmost open modal.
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
    let (p, t) = (&look.p, &look.t);
    let step = machine::step(host);
    let (vw, vh) = host.viewport();
    let compact_steps = vw < 560.0;
    let max_card_w = card_max_width(step).min((vw - 40.0).max(280.0));
    // Reserve header (52) + main padding (32) + footer (~56) so only card content scrolls.
    let card_max_h = (vh - 156.0).clamp(220.0, 620.0);

    // Top bar (`h-13`): centered horizontal steps + right-aligned "Skip provider" on Step 2.
    let mut stepper = row().role("list").label(copy::PROGRESS).items_center().gap(8.0);
    for (i, item) in STEPS.iter().enumerate() {
        if i > 0 {
            stepper = stepper.child(text("·").font(t.small).color(p.text4).a11y_hidden());
        }
        let active = i == ui.index;
        let completed = i < ui.index;
        let badge = el()
            .size(20.0, 20.0)
            .radius(RADII.pill)
            .fill(if active {
                p.fill_accent.rest
            } else if completed {
                p.control
            } else {
                p.well
            })
            .items_center()
            .justify_center()
            .child(if completed {
                icon(&aiden_icons::lucide::CHECK, 12.0).color(p.text)
            } else {
                text((i + 1).to_string()).font(rune::TextStyle { weight: 600.0, ..t.mini }).color(if active {
                    p.fill_accent.foreground
                } else {
                    p.text3
                })
            });
        let mut li = row()
            .key(format!("onboarding-progress-{}", item.id()))
            .role("listitem")
            .items_center()
            .gap(6.0)
            .child(badge);
        if !compact_steps {
            li = li.child(
                text(item.label())
                    .font(if active { t.small_strong } else { t.small })
                    .color(if active { p.text } else { p.text3 })
                    .nowrap(),
            );
        }
        if active {
            li = li.current(rune::Current::Step);
        }
        stepper = stepper.child(li);
    }

    let mut right_slot = row().grow(1.0).min_w(0.0).justify_end().items_center();
    if step == Step::Provider {
        right_slot = right_slot.child(
            Button::new(SKIP_KEY, copy::SET_UP_LATER)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!ui.state_ready || ui.saving)
                .on_press(|s: &mut H, tx: &mut Tx| machine::skip_provider(s, tx))
                .build(p, t)
                .no_window_drag(),
        );
    }

    // Reserve symmetric horizontal padding for Aiden's top-right window controls on Linux so
    // "Setup steps" stays centered and "Skip provider" never sits under Minimize/Maximize/Close.
    let header_pad = 20.0_f32.max(host.window_controls_inset() + 12.0);
    let top_bar = row()
        .key("onboarding-header")
        .window_drag()
        .w_full()
        .h(52.0)
        .pl(header_pad)
        .pr(header_pad)
        .items_center()
        .gap(12.0)
        .child(row().grow(1.0).min_w(0.0))
        .child(stepper)
        .child(right_slot);

    // Card content (`px-6 pt-5 pb-4`) inside the rounded popover card.
    let mut content = col().w_full().min_w(0.0).px(24.0).pt(20.0).pb(16.0);
    if let Some(error) = &ui.load_error {
        content = content.child(
            col()
                .role("alert")
                .mb(16.0)
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .padding(14.0)
                .gap(10.0)
                .child(text(error.clone()).font(t.small).color(p.status(Tone::Red).ink).wrap())
                .child(
                    row().child(
                        Button::new(LOAD_RETRY_KEY, copy::TRY_AGAIN)
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press(|s: &mut H, _tx: &mut Tx| s.reload_onboarding())
                            .build(p, t),
                    ),
                ),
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

    let scroller = col()
        .key(SCROLL_KEY)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .max_h(card_max_h)
        .pr(SCROLLBAR_GUTTER)
        .scroll(rune::ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(content);
    let card_inner = col()
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .radius(RADII.card)
        .clip_rounded(RADII.card)
        .fill(p.popover)
        .child(scroller);
    let mut card = col().key(PANEL_KEY).w_full().min_w(0.0).radius(RADII.card).child(card_inner);
    for s in p.elevation.popover {
        card = card.box_shadow(to_shadow(s));
    }

    // Footer BELOW the card (`#1047`): Back omitted on Step 1; Continue always visible with blocked reason.
    let mut left_footer = row().items_center();
    if ui.index > 0 {
        left_footer = left_footer.child(
            Button::new(BACK_KEY, copy::BACK)
                .variant(Variant::Transparent)
                .icon(&aiden_icons::lucide::CHEVRON_LEFT)
                .disabled(!ui.state_ready || ui.saving || ui.creating_bot)
                .on_press(|s: &mut H, tx: &mut Tx| machine::back(s, tx))
                .build(p, t),
        );
    }

    let can_continue = machine::can_continue(host);
    let blocked_reason = machine::next_blocked_reason(host);
    let primary_label = machine::primary_button_label(host);
    let mut right_footer = row().min_w(0.0).items_center().gap(12.0);
    if let Some(reason) = &blocked_reason
        && vw >= 520.0
    {
        right_footer =
            right_footer.child(text(reason.clone()).key(NEXT_BLOCKED_REASON_KEY).font(t.small).color(p.text2).nowrap());
    }
    let mut next_btn = Button::new(NEXT_KEY, primary_label)
        .variant(Variant::Accent)
        .content(next_content(primary_label, p, t))
        .press_feedback(look.m.reduced)
        .disabled(!can_continue || ui.saving || (step == Step::Tour && ui.picking_folder))
        .on_press(|s: &mut H, tx: &mut Tx| machine::next(s, tx))
        .build(p, t);
    if let Some(reason) = blocked_reason {
        next_btn = next_btn.description(reason);
    }
    right_footer = right_footer.child(next_btn);
    let footer = row()
        .key(FOOTER_KEY)
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .px(4.0)
        .pt(12.0)
        .child(left_footer)
        .child(right_footer);

    let centered_column = col()
        .w(max_card_w)
        .max_w(max_card_w)
        .min_w(0.0)
        .min_h(0.0)
        .frame_motion(rune::Anim::INSTANT)
        .child(card)
        .child(footer);

    let main =
        col().w_full().grow(1.0).min_h(0.0).items_center().justify_center().px(20.0).py(16.0).child(centered_column);

    let section =
        col().role("region").label(copy::TITLE).busy(ui.saving).w_full().h_full().min_h(0.0).child(top_bar).child(main);

    let mut overlay = col()
        .key(OVERLAY_KEY)
        .role("dialog")
        .label(copy::TITLE)
        .description(copy::SR_DESCRIPTION)
        .modal_trap()
        .w_full()
        .h_full()
        .frame_motion(rune::Anim::INSTANT)
        .fill(p.background)
        .on_key(|s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            // `#1047`: Cmd/Ctrl+Enter advances when ready and no sub-dialog covers the gate.
            if ev.key == Key::Enter
                && (ev.mods.cmd || ev.mods.ctrl)
                && !s.onboarding_ui().usage_sheet_open
                && s.onboarding_ui().google_scope_dialog.is_none()
                && machine::can_continue(s)
                && !s.onboarding_ui().saving
            {
                machine::next(s, tx);
                return true;
            }
            false
        })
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
        .child(section);

    if ui.usage_sheet_open {
        overlay = overlay.child(usage_sheet(host, look, window_controls));
    } else if ui.google_scope_dialog.is_some() {
        overlay = overlay.child(google_access_dialog(host, look));
    } else if let Some(controls) = window_controls {
        overlay = overlay.child(controls);
    }
    overlay
}

fn next_content(label: &str, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let ink = aiden_ui::components::button::look(p, Variant::Accent, false).ink;
    let (_, _, gap, icon_size) = aiden_ui::components::button::Size::Medium.metrics();
    row()
        .items_center()
        .gap(gap)
        .child(text(label.to_owned()).font(t.button).color(ink).nowrap())
        .child(icon(&aiden_icons::lucide::CHEVRON_RIGHT, icon_size).color(ink).a11y_hidden())
}

pub(crate) fn step_heading(step: Step, title: &str, body: Option<&str>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut col_ = col().min_w(0.0).grow(1.0).child(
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
        col_ = col_.child(text(body.to_owned()).font(t.small).color(p.text2).mt(4.0).wrap());
    }
    col_
}

fn name_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().name
}

fn set_name_focus<H: OnboardingHost>(host: &mut H, on: bool) {
    host.onboarding_ui_mut().name_focused = on;
}

fn hex_color(hex: &str) -> Color {
    let [r, g, b] = aiden_theme::color::hex_to_rgb(hex);
    Color::srgb_u8(r.round() as u8, g.round() as u8, b.round() as u8)
}

const fn tile_signature_scheme(id: PresetId) -> Scheme {
    match id {
        PresetId::Graphite | PresetId::Dusk | PresetId::Midnight => Scheme::Dark,
        PresetId::Aiden
        | PresetId::Slate
        | PresetId::Berry
        | PresetId::Moss
        | PresetId::Paper
        | PresetId::Calm
        | PresetId::Monochrome => Scheme::Light,
    }
}

fn radio_nav_delta(ev: &KeyEvent) -> Option<isize> {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return None;
    }
    match ev.key {
        Key::Right | Key::Down => Some(1),
        Key::Left | Key::Up => Some(-1),
        _ => None,
    }
}

fn appearance_mode_picker<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let current = host.onboarding_appearance().mode;
    const MODES: [(AppearanceMode, &str); 3] =
        [(AppearanceMode::System, "System"), (AppearanceMode::Light, "Light"), (AppearanceMode::Dark, "Dark")];
    let glyphs = [&aiden_icons::lucide::MONITOR, &aiden_icons::lucide::SUN, &aiden_icons::lucide::MOON];
    let mut group = row()
        .key(APPEARANCE_MODE_GROUP_KEY)
        .role("radiogroup")
        .label(copy::APPEARANCE_MODE_LABEL)
        .w_full()
        .gap(4.0)
        .radius(RADII.control)
        .fill(p.well)
        .padding(4.0);
    for (idx, ((mode, label), glyph)) in MODES.iter().zip(glyphs.iter()).enumerate() {
        let mode = *mode;
        let selected = current == mode;
        let mut btn = row()
            .key(format!("{APPEARANCE_MODE_GROUP_KEY}-{}", mode.as_str()))
            .role("radio")
            .label(*label)
            .checked(selected)
            .focusable(true)
            .tab_index(if selected { 0 } else { -1 })
            .focus_default(p)
            .grow(1.0)
            .min_w(0.0)
            .h(32.0)
            .items_center()
            .justify_center()
            .gap(6.0)
            .px(10.0)
            .radius(RADII.menu)
            .fill(if selected { p.popover } else { aiden_ui::pal::CLEAR })
            .hover_fill(if selected { p.popover } else { p.control })
            .on_press(move |s: &mut H| s.set_onboarding_appearance_mode(mode))
            .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                let next_idx = if ev.key == Key::Home {
                    Some(0)
                } else if ev.key == Key::End {
                    Some(MODES.len() - 1)
                } else {
                    radio_nav_delta(ev).map(|d| (idx as isize + d).rem_euclid(MODES.len() as isize) as usize)
                };
                if let Some(target) = next_idx {
                    let next_mode = MODES[target].0;
                    s.set_onboarding_appearance_mode(next_mode);
                    tx.focus(format!("{APPEARANCE_MODE_GROUP_KEY}-{}", next_mode.as_str()), true);
                    return true;
                }
                false
            })
            .child(icon(glyph, 14.0).color(if selected { p.text } else { p.text2 }).a11y_hidden())
            .child(text(*label).font(t.small_strong).color(if selected { p.text } else { p.text2 }));
        if selected {
            for s in p.elevation.control {
                btn = btn.box_shadow(to_shadow(s));
            }
        }
        group = group.child(btn);
    }
    group
}

fn theme_preset_grid<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let appearance = host.onboarding_appearance();
    // `#1047` (m7): a preset tile is marked selected only when both light and dark match it.
    let selected_preset = match (appearance.light.preset, appearance.dark.preset) {
        (ThemeSelection::Preset(l), ThemeSelection::Preset(d)) if l == d => Some(l),
        _ => None,
    };
    let focus_index = selected_preset.and_then(|id| PRESETS.iter().position(|preset| preset.id == id)).unwrap_or(0);
    let mut grid =
        row().key(THEME_PRESET_GROUP_KEY).role("radiogroup").label(copy::THEMES_LABEL).w_full().flex_wrap().gap(8.0);
    for (idx, preset) in PRESETS.iter().enumerate() {
        let id = preset.id;
        let selected = selected_preset == Some(id);
        let palette = preset.palette(tile_signature_scheme(id));
        let swatch = row()
            .size(20.0, 20.0)
            .radius(RADII.pill)
            .clip_rounded(RADII.pill)
            .fill(hex_color(palette.canvas))
            .items_center()
            .justify_center()
            .a11y_hidden()
            .child(el().size(9.0, 9.0).radius(RADII.pill).fill(hex_color(palette.accent)));
        let tile = row()
            .key(format!("{THEME_PRESET_GROUP_KEY}-{}", id.as_str()))
            .role("radio")
            .label(preset.label)
            .checked(selected)
            .focusable(true)
            .tab_index(if idx == focus_index { 0 } else { -1 })
            .focus_default(p)
            .min_w(108.0)
            .h(38.0)
            .px(10.0)
            .items_center()
            .gap(8.0)
            .radius(RADII.control)
            .fill(if selected { p.control_active } else { p.well })
            .hover_fill(if selected { p.control_active } else { p.control })
            .on_press(move |s: &mut H| s.set_onboarding_appearance_preset(id))
            .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                let next_idx = if ev.key == Key::Home {
                    Some(0)
                } else if ev.key == Key::End {
                    Some(PRESETS.len() - 1)
                } else {
                    radio_nav_delta(ev).map(|d| (idx as isize + d).rem_euclid(PRESETS.len() as isize) as usize)
                };
                if let Some(target) = next_idx {
                    let next_id = PRESETS[target].id;
                    s.set_onboarding_appearance_preset(next_id);
                    tx.focus(format!("{THEME_PRESET_GROUP_KEY}-{}", next_id.as_str()), true);
                    return true;
                }
                false
            })
            .child(swatch)
            .child(text(preset.label).font(if selected { t.small_strong } else { t.small }).color(p.text));
        grid = grid.child(tile);
    }
    grid
}

fn profile_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let computer = local_computer_noun(host.platform());
    let field = input_submitting(
        NAME_KEY,
        copy::NAME,
        &ui.name,
        name_access::<H>,
        copy::NAME_PLACEHOLDER,
        (false, ui.saving),
        Focus { focused: ui.name_focused, set: set_name_focus::<H> },
        Some(machine::next::<H>),
        p,
        t,
    )
    .h(40.0)
    .mt(6.0);
    col()
        .key("onboarding-step-profile")
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(step_heading(Step::Profile, copy::PROFILE_TITLE, Some(copy::PROFILE_BODY), look))
        .child(
            col()
                .w_full()
                .child(text(copy::NAME).font(t.small_strong.lh(t.ui_font_size * 1.5)).color(p.text))
                .child(field)
                .child(
                    row()
                        .mt(8.0)
                        .items_center()
                        .gap(6.0)
                        .child(icon(&aiden_icons::lucide::LOCK, 14.0).color(p.text3).a11y_hidden())
                        .child(text(copy::stored_locally(computer)).font(t.small).color(p.text2)),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(text("Appearance").font(t.small_strong).color(p.text))
                .child(appearance_mode_picker(host, look))
                .child(theme_preset_grid(host, look)),
        )
        .child(usage_row(host, look))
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
    let ring = tx.by_keys();
    tx.focus(USAGE_SHEET_LINK_KEY, ring);
}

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

fn tour_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let computer = local_computer_noun(host.platform());
    let mut step = col().key("onboarding-step-tour").w_full().min_w(0.0).gap(16.0);
    step = step.child(step_heading(Step::Tour, copy::TOUR_TITLE, Some(copy::TOUR_BODY), look));

    if ui.provider_skipped {
        step = step.child(
            col()
                .role("status")
                .radius(RADII.card)
                .fill(p.well)
                .px(14.0)
                .py(10.0)
                .child(text(copy::SKIPPED_BODY).font(t.small).color(p.text2).wrap()),
        );
    }

    // Project folder (optional) — `#1047` verbatim copy & button order (`Change…` muted before `Clear` transparent).
    let folder_meta = match &ui.picked_workspace {
        Some(ws) => col()
            .min_w(0.0)
            .grow(1.0)
            .gap(2.0)
            .child(text(ws.name.clone()).font(t.small_strong).color(p.text).truncate())
            .child(text(ws.folder_path.clone().unwrap_or_default()).font(t.small).color(p.text2).truncate()),
        None => col().min_w(0.0).grow(1.0).child(text(copy::FOLDER_NONE).font(t.small).color(p.text2).wrap()),
    };
    let mut folder_actions = row().items_center().gap(6.0);
    folder_actions = folder_actions.child(
        Button::new(
            FOLDER_CHOOSE_KEY,
            if ui.picked_workspace.is_some() { copy::FOLDER_CHANGE } else { copy::FOLDER_CHOOSE },
        )
        .variant(Variant::Muted)
        .size(Size::Small)
        .disabled(ui.saving || ui.picking_folder)
        .on_press(|s: &mut H, tx: &mut Tx| s.pick_onboarding_folder(tx))
        .build(p, t),
    );
    if ui.picked_workspace.is_some() {
        folder_actions = folder_actions.child(
            Button::new(FOLDER_CLEAR_KEY, copy::FOLDER_CLEAR)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(ui.saving || ui.picking_folder)
                .on_press(|s: &mut H, _tx: &mut Tx| machine::clear_picked_workspace(s))
                .build(p, t),
        );
    }
    let folder_section =
        col().w_full().gap(6.0).child(text(copy::FOLDER_SECTION).font(t.small_strong).color(p.text)).child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .px(14.0)
                .py(12.0)
                .child(
                    row()
                        .min_w(0.0)
                        .grow(1.0)
                        .items_center()
                        .gap(10.0)
                        .child(icon(&aiden_icons::lucide::FOLDER_OPEN, 18.0).color(p.text2).a11y_hidden())
                        .child(folder_meta),
                )
                .child(folder_actions),
        );
    step = step.child(folder_section);

    // Starter workspace approvals (`disabled` while saving — m10).
    let effective = machine::effective_safety_choice(host);
    let cards = [
        ChoiceCard {
            value: StarterWorkspaceSafetyChoice::Auto.as_str().to_owned(),
            title: "Auto".to_owned(),
            description: copy::starter_approval_help(StarterWorkspaceSafetyChoice::Auto, computer),
            badge: Some(("Recommended".to_owned(), BadgeColor::Blue)),
        },
        ChoiceCard {
            value: StarterWorkspaceSafetyChoice::Ask.as_str().to_owned(),
            title: "Ask".to_owned(),
            description: copy::starter_approval_help(StarterWorkspaceSafetyChoice::Ask, computer),
            badge: None,
        },
        ChoiceCard {
            value: StarterWorkspaceSafetyChoice::Never.as_str().to_owned(),
            title: "Never ask".to_owned(),
            description: copy::starter_approval_help(StarterWorkspaceSafetyChoice::Never, computer),
            badge: None,
        },
        ChoiceCard {
            value: StarterWorkspaceSafetyChoice::ChatOnly.as_str().to_owned(),
            title: "Chat only".to_owned(),
            description: copy::starter_approval_help(StarterWorkspaceSafetyChoice::ChatOnly, computer),
            badge: None,
        },
    ];
    let mut safety_group = radio_cards(
        SAFETY_GROUP_KEY,
        copy::SAFETY_SECTION,
        &cards,
        effective.as_str(),
        |s: &mut H, value: &str| {
            if !s.onboarding_ui().saving
                && let Some(choice) = StarterWorkspaceSafetyChoice::parse(value)
            {
                machine::set_safety_choice(s, choice);
            }
        },
        p,
        t,
    );
    if ui.saving {
        safety_group = safety_group.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let mut safety_section = col()
        .w_full()
        .gap(8.0)
        .child(text(copy::SAFETY_SECTION).font(t.small_strong).color(p.text))
        .child(safety_group);

    if effective == StarterWorkspaceSafetyChoice::Never {
        let warn = p.status(Tone::Warning);
        safety_section = safety_section.child(
            row()
                .key(NEVER_ASK_WARNING_KEY)
                .role("note")
                .w_full()
                .items_start()
                .gap(10.0)
                .radius(RADII.card)
                .fill(warn.surface)
                .px(14.0)
                .py(10.0)
                .child(icon(&aiden_icons::lucide::SHIELD_ALERT, 16.0).color(warn.ink).mt(2.0).a11y_hidden())
                .child(text(copy::never_ask_warning(computer)).font(t.small.lh(20.0)).color(warn.ink).wrap()),
        );
    }

    if ui.first_bot_shown {
        safety_section = safety_section.child(crate::bots_step::view(host, look));
    } else if let Some(disclosure) = ui.bot_access_disclosure {
        // B-43: never claim Full access when notice is unread/failed (`Unknown`) or `ReviewFirst`.
        let disclosure_text = match disclosure {
            BotAccessDisclosure::Full => copy::BOT_FULL_ACCESS_DISCLOSURE,
            BotAccessDisclosure::ReviewFirst => machine::copy::BOT_REVIEW_FIRST_KEPT,
            BotAccessDisclosure::Unknown => copy::BOT_UNKNOWN_ACCESS_DISCLOSURE,
        };
        safety_section = safety_section
            .child(text(disclosure_text).key(BOT_ACCESS_DISCLOSURE_KEY).font(t.small.lh(20.0)).color(p.text3).wrap());
    }

    step.child(safety_section)
}

#[cfg(test)]
mod tests {
    use super::{card_max_width, panel_size};
    use crate::machine::Step;

    #[test]
    fn card_widths_follow_1047_centered_gate() {
        assert_eq!(card_max_width(Step::Profile), 540.0);
        assert_eq!(card_max_width(Step::Provider), 740.0);
        assert_eq!(card_max_width(Step::Tour), 540.0);
        assert_eq!(panel_size((1280.0, 800.0)), (740.0, 716.0));
        assert_eq!(panel_size((600.0, 700.0)), (560.0, 616.0));
    }
}
