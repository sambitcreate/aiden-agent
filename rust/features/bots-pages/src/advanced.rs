//! Bot Advanced / Settings panel (`renderer/main/bots/bot-advanced.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented, switch};
use aiden_ui::components::settings::field_row_button;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, el, icon, row, text, text_input};
use serde::{Deserialize, Serialize};

use crate::advanced_tools::{BotToolsState, bot_tools_rows};
use crate::interruptions_page::BotInterruptions;
use crate::panel_overview::first_instruction_line;
use crate::routine_models::BotRoutineThinkingLevel;

/// Ordered section headings on the Bot Settings / Advanced panel (`bot-advanced.test.tsx:101-124`).
pub const BOT_ADVANCED_HEADINGS: &[&str] = &[
    "Notifications",
    "Open work",
    "Memory",
    "Model",
    "Health",
    "Permissions",
    "Replies",
    "Instructions",
    "How other Bots see it",
    "Tools",
    "Spending",
    "Clear",
];

/// Default Bot avatar (`DEFAULT_BOT_AVATAR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAvatarSpec {
    pub version: u32,
    pub color: String,
    pub shape: String,
}

impl Default for BotAvatarSpec {
    fn default() -> Self {
        Self { version: 1, color: "cobalt".to_owned(), shape: "circle".to_owned() }
    }
}

/// Platform-aware "everything" access copy (`bot-advanced.test.tsx:91-98`).
pub fn bot_full_access_description(platform: &str) -> String {
    let noun = if platform == "darwin" { "Mac" } else { "computer" };
    format!(
        "Everything Aiden can use on this {noun}, including apps you connect later. Approvals and rules still apply."
    )
}

/// Resolves the effective thinking level for a model given its supported levels (`bot-advanced.test.tsx:215-241`).
/// Returns `(effective_level, fallback_note)`.
pub fn resolve_effective_thinking_level(
    requested: BotRoutineThinkingLevel,
    supported: &[BotRoutineThinkingLevel],
) -> Option<(BotRoutineThinkingLevel, Option<String>)> {
    if supported.is_empty() {
        return None;
    }
    if supported.contains(&requested) {
        return Some((requested, None));
    }
    let rank = |l: BotRoutineThinkingLevel| -> i32 {
        match l {
            BotRoutineThinkingLevel::Off => 0,
            BotRoutineThinkingLevel::Minimal => 1,
            BotRoutineThinkingLevel::Low => 2,
            BotRoutineThinkingLevel::Medium => 3,
            BotRoutineThinkingLevel::High => 4,
            BotRoutineThinkingLevel::Xhigh => 5,
            BotRoutineThinkingLevel::Max => 6,
        }
    };
    let req_r = rank(requested);
    let nearest =
        supported.iter().copied().min_by_key(|&cand| ((rank(cand) - req_r).abs(), rank(cand))).unwrap_or(requested);
    let note = format!("This model can’t use {}, so it uses {}.", requested.label(), nearest.label());
    Some((nearest, Some(note)))
}

/// Unsaved draft persisted across panel close/reopen (`forgetUnsavedBotSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnsavedBotSettingsDraft {
    pub name: Option<String>,
    pub description: Option<String>,
    pub model_id: Option<String>,
    pub model_supports_images: Option<bool>,
    pub thinking_level: Option<BotRoutineThinkingLevel>,
    /// Tools were switched on or off; [`BotAdvancedState::tools`] shows them so.
    pub tools_changed: bool,
    pub restored: bool,
}

impl UnsavedBotSettingsDraft {
    pub fn is_dirty(&self) -> bool {
        self.name.is_some()
            || self.description.is_some()
            || self.model_id.is_some()
            || self.thinking_level.is_some()
            || self.tools_changed
    }
}

/// Actions emitted by `BotAdvancedSettings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAdvancedAction {
    Save,
    Revert,
    ToggleNotifications(bool),
    OpenQuietHours,
    ToggleBotMessaging(bool),
    ResetDefaultLook,
    OpenApprovalsSettings,
    OpenChatPlaces,
    /// "Disable a tool": opens or closes its picker.
    PickTool(bool),
    /// By the row's id.
    DisableTool(String),
    EnableTool(String),
    /// "Use everything": Full access again, with apps connected later.
    UseEveryTool,
    OpenInstructions,
    /// "Turn on Scheduled tasks": the switch every schedule on this computer needs.
    EnableGlobalSchedules,
    EditSubtitle(String),
    OpenModelPicker,
    OpenPhotoModelPicker,
    SetThinking(BotRoutineThinkingLevel),
    /// Rows that lead to one of the panel's other views.
    OpenView(BotSettingsView),
}

/// The view of the Bot panel a Settings row leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSettingsView {
    OpenWork,
    Memory,
    Learning,
    Routines,
    Peers,
}

/// Rune edit buffer for the subtitle field.
#[derive(Default)]
pub struct BotAdvancedEdits {
    pub subtitle: TextEdit,
}

impl BotAdvancedEdits {
    /// Loads what the panel shows into the field.
    pub fn sync(&mut self, state: &BotAdvancedState) {
        // The caret stays where the person is typing.
        if self.subtitle.text != state.display_description() {
            self.subtitle = TextEdit::new(state.display_description());
        }
    }
}

/// State backing `BotAdvancedSettings`.
#[derive(Debug, Clone)]
pub struct BotAdvancedState {
    pub platform: String,
    pub saved_name: String,
    pub saved_description: Option<String>,
    pub saved_instructions: String,
    pub tools: BotToolsState,
    pub saved_model_id: String,
    pub saved_model_label: String,
    pub saved_model_supports_images: bool,
    pub saved_thinking_level: BotRoutineThinkingLevel,
    pub supported_thinking_levels: Option<Vec<BotRoutineThinkingLevel>>,
    pub interruptions: BotInterruptions,
    pub remembered_daily_limit: u32,
    pub global_bot_messaging_enabled: bool,
    pub accepts_bot_messages: bool,
    pub messages_other_bots: bool,
    /// Settings → Scheduled tasks is on; off, this Bot's routines can't run.
    pub global_schedules_enabled: bool,
    /// Where it may start chats, in a few words.
    pub chat_places_summary: String,
    pub avatar: BotAvatarSpec,
    pub draft: UnsavedBotSettingsDraft,
    pub saving: bool,
    pub error: Option<String>,
}

impl BotAdvancedState {
    pub fn display_name(&self) -> &str {
        self.draft.name.as_deref().unwrap_or(&self.saved_name)
    }

    pub fn display_description(&self) -> &str {
        self.draft.description.as_deref().or(self.saved_description.as_deref()).unwrap_or("")
    }

    pub fn display_model_supports_images(&self) -> bool {
        self.draft.model_supports_images.unwrap_or(self.saved_model_supports_images)
    }

    pub fn display_thinking_level(&self) -> BotRoutineThinkingLevel {
        self.draft.thinking_level.unwrap_or(self.saved_thinking_level)
    }

    pub fn bot_messaging_both_on(&self) -> bool {
        self.accepts_bot_messages && self.messages_other_bots
    }

    pub fn validate_save(&self) -> Result<(), &'static str> {
        if self.display_name().trim().is_empty() {
            return Err("A Bot needs a name.");
        }
        Ok(())
    }

    pub fn revert(&mut self) {
        self.draft = UnsavedBotSettingsDraft::default();
        self.error = None;
    }
}

/// Renders `BotAdvancedSettings` (`bot-advanced.tsx`).
pub fn bot_advanced_view<S: 'static>(
    state: &BotAdvancedState,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_advanced_view_impl(state, None, on_action, p, t)
}

/// Renders `BotAdvancedSettings` with a real text input for the subtitle.
pub fn bot_advanced_view_with_edits<S: 'static>(
    state: &BotAdvancedState,
    edits: &BotAdvancedEdits,
    access: fn(&mut S) -> &mut BotAdvancedEdits,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_advanced_view_impl(state, Some((edits, access)), on_action, p, t)
}

type EditAccess<'a, S> = (&'a BotAdvancedEdits, fn(&mut S) -> &mut BotAdvancedEdits);

fn bot_advanced_view_impl<S: 'static>(
    state: &BotAdvancedState,
    edits: Option<EditAccess<'_, S>>,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-advanced-view").gap(10.0);

    if state.draft.restored {
        root = root.child(text("Your unsaved changes are back.").font(t.small).color(p.text2));
    }
    if let Some(err) = &state.error {
        root = root.child(
            el().key("ba-error").role("alert").child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }

    let section_heading = |heading: &str| {
        el().key(format!("ba-h2-{heading}"))
            .role("heading")
            .label(heading.to_owned())
            .pt(4.0)
            .child(text(heading.to_owned()).font(t.strong).color(p.text))
    };

    let view_row = |key: &str, label: &str, description: Option<&str>, view: BotSettingsView| {
        let open = on_action.clone();
        let chevron = icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden();
        let press = move |s: &mut S| open(s, BotAdvancedAction::OpenView(view));
        field_row_button(key, None, label, description, Some((chevron, "")), press, p, t)
    };

    // 1. Notifications
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[0]));
    let notif_on = state.interruptions.daily_limit > 0;
    let cb_notif = on_action.clone();
    root = root.child(switch(
        "ba-notif-switch",
        "When it finishes or needs input",
        notif_on,
        move |s: &mut S| {
            cb_notif(s, BotAdvancedAction::ToggleNotifications(!notif_on));
        },
        p,
    ));
    let cb_qh = on_action.clone();
    root = root.child(
        Button::new("ba-quiet-hours-btn", "Quiet hours")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| cb_qh(s, BotAdvancedAction::OpenQuietHours))
            .build(p, t),
    );

    // 2. Open work
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[1]));
    root = root.child(view_row("ba-open-work", "Open work", None, BotSettingsView::OpenWork));

    // 3. Memory
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[2]));
    root = root.child(view_row("ba-memory", "Memory", None, BotSettingsView::Memory)).child(view_row(
        "ba-learning",
        "What I’ve learned",
        Some("Lessons, skills and follow-ups, with Undo"),
        BotSettingsView::Learning,
    ));

    // 4. Model
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[3]));
    let cb_model = on_action.clone();
    root = root.child(
        Button::new("ba-model-btn", &state.saved_model_label)
            .aria_label("AI model")
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| cb_model(s, BotAdvancedAction::OpenModelPicker))
            .build(p, t),
    );
    if !state.display_model_supports_images() {
        let cb_photos = on_action.clone();
        root = root.child(
            Button::new("ba-vision-btn", "Model for photos")
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb_photos(s, BotAdvancedAction::OpenPhotoModelPicker))
                .build(p, t),
        );
    }
    if let Some(levels) = &state.supported_thinking_levels
        && let Some((effective, note)) = resolve_effective_thinking_level(state.display_thinking_level(), levels)
    {
        let cb_level = on_action.clone();
        let choices: Vec<Choice> = levels.iter().map(|level| Choice::new(level.key(), level.label())).collect();
        let offered = levels.clone();
        root = root.child(col().gap(4.0).child(text("Thinking").font(t.small).color(p.text2)).child(segmented(
            "ba-thinking-levels",
            "Thinking level",
            &choices,
            effective.key(),
            move |s: &mut S, value: &str| {
                if let Some(level) = offered.iter().find(|level| level.key() == value) {
                    cb_level(s, BotAdvancedAction::SetThinking(*level));
                }
            },
            p,
            t,
        )));
        if let Some(n) = note {
            root = root.child(text(n).font(t.small).color(p.text2));
        }
    }

    root = root.child(view_row(
        "ba-routine-models",
        "Routine models",
        Some("Each routine can use its own model. Choose it on the routine."),
        BotSettingsView::Routines,
    ));

    // 5. Health
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[4]));

    // 6. Permissions
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[5]));
    root = root.child(view_row(
        "ba-peers",
        "Approved Bot pairs",
        Some("Bots that may hand each other whole requests."),
        BotSettingsView::Peers,
    ));
    let cb_places = on_action.clone();
    root = root.child(
        row()
            .items_center()
            .flex_wrap()
            .gap(8.0)
            .child(
                Button::new("ba-chat-places-btn", "Start chats in workspaces")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_places(s, BotAdvancedAction::OpenChatPlaces))
                    .build(p, t),
            )
            .child(text(state.chat_places_summary.clone()).font(t.small).color(p.text2)),
    );
    let cb_appr = on_action.clone();
    root = root.child(
        Button::new("ba-approvals-btn", "Approvals")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| cb_appr(s, BotAdvancedAction::OpenApprovalsSettings))
            .build(p, t),
    );

    // 7. Replies
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[6]));
    let msg_on = state.bot_messaging_both_on();
    if state.global_bot_messaging_enabled {
        let cb_msg = on_action.clone();
        root = root.child(switch(
            "ba-bot-msg-switch",
            "Can message other Bots",
            msg_on,
            move |s: &mut S| {
                cb_msg(s, BotAdvancedAction::ToggleBotMessaging(!msg_on));
            },
            p,
        ));
    } else {
        root = root
            .child(
                el().key("ba-bot-msg-switch")
                    .role("switch")
                    .label("Can message other Bots")
                    .checked(msg_on)
                    .disabled(true),
            )
            .child(
                text("Bot messaging is off for every Bot in Settings → Devices & Bots → Bots.")
                    .font(t.small)
                    .color(p.text3)
                    .wrap(),
            );
    }

    // 8. Instructions
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[7]));
    let preview = first_instruction_line(&state.saved_instructions);
    let open_instructions = on_action.clone();
    root = root.child(field_row_button(
        "ba-instructions",
        None,
        "Instructions",
        Some(if preview.is_empty() { "No instructions yet" } else { preview }),
        Some((icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden(), "")),
        move |s: &mut S| open_instructions(s, BotAdvancedAction::OpenInstructions),
        p,
        t,
    ));

    // 9. How other Bots see it
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[8]));
    root = root.child(
        text("A few words under its name. Other Bots read it to know what it helps with.")
            .font(t.small)
            .color(p.text2)
            .wrap(),
    );
    root = root.child(match edits {
        Some((edits, access)) => {
            let cb_subtitle = on_action.clone();
            row()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .child(
                    text_input(&edits.subtitle, t.regular)
                        .key("ba-subtitle-input")
                        .role("textbox")
                        .label("Subtitle")
                        .placeholder("Subtitle".to_owned(), p.text2)
                        .single_line()
                        .w_full()
                        .min_w(0.0)
                        .color(p.text)
                        .on_edit(move |s: &mut S| &mut access(s).subtitle)
                        .on_input_change(move |s: &mut S, _tx| {
                            let value = access(s).subtitle.text.clone();
                            cb_subtitle(s, BotAdvancedAction::EditSubtitle(value));
                        }),
                )
        }
        None => el()
            .key("ba-subtitle-input")
            .role("textbox")
            .label("Subtitle")
            .child(text(state.display_description().to_owned()).font(t.regular).color(p.text)),
    });
    let cb_look = on_action.clone();
    root = root.child(
        Button::new("ba-default-look", "Default look")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| cb_look(s, BotAdvancedAction::ResetDefaultLook))
            .build(p, t),
    );

    // 10. Tools
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[9]));
    root = root.children(bot_tools_rows(&state.tools, &state.platform, state.saving, &on_action, p, t));

    if !state.global_schedules_enabled {
        let cb_schedules = on_action.clone();
        root = root.child(
            col()
                .key("ba-schedules-off")
                .items_start()
                .gap(6.0)
                .child(text("Schedules").font(t.regular).color(p.text))
                .child(
                    text(
                        "Scheduled tasks are turned off in Aiden Settings. \
                         Turn them on so this Bot can run routines.",
                    )
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
                )
                .child(
                    Button::new("ba-enable-schedules", "Turn on Scheduled tasks")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb_schedules(s, BotAdvancedAction::EnableGlobalSchedules))
                        .build(p, t),
                ),
        );
    }

    // 11. Spending
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[10]));

    // 12. Clear
    root = root.child(section_heading(BOT_ADVANCED_HEADINGS[11]));
    let clears = format!("Opens Memory, where you can clear everything {} remembers.", state.saved_name);
    root = root.child(view_row("ba-forget-all", "Forget all", Some(&clears), BotSettingsView::Memory));

    // Unsaved changes bar (only shown when draft is dirty).
    if state.draft.is_dirty() {
        let cb_save = on_action.clone();
        let cb_rev = on_action;
        root = root.child(
            row()
                .key("ba-save-bar")
                .role("region")
                .label("Unsaved changes")
                .gap(8.0)
                .child(
                    Button::new("ba-revert", "Revert")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_rev(s, BotAdvancedAction::Revert))
                        .build(p, t),
                )
                .child(
                    Button::new("ba-save", "Save")
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .disabled(state.saving)
                        .on_press(move |s: &mut S, _tx| cb_save(s, BotAdvancedAction::Save))
                        .build(p, t),
                ),
        );
    }

    root
}
