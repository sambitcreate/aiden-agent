//! Bot Advanced / Settings panel (`renderer/main/bots/bot-advanced.tsx`).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::command::CommandState;
use aiden_ui::components::controls::switch;
use aiden_ui::components::marks::memory_card_icon;
use aiden_ui::components::text::callout;
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, TextEdit, col, el, icon, row, text, text_input};

use crate::advanced_tools::{BotToolsState, bot_disable_tool_dialog, bot_file_scopes, bot_tools_rows};
use crate::interruptions_page::{BotInterruptions, clock_label};
use crate::panel_fields::{
    PanelLook, PanelSelect, RowExtras, SelectAccess, SelectField, beside, card, chevron_row, entry, filled, group,
    loading_row, select, stacked, words,
};
use crate::panel_overview::first_instruction_line;
use crate::routine_models::BotRoutineThinkingLevel;

/// Ordered section headings on the Bot Settings / Advanced panel (`bot-advanced.test.tsx:145-165`).
pub const BOT_ADVANCED_HEADINGS: &[&str] = &[
    "Notifications",
    "Open work",
    "Memory",
    "Model",
    "Health",
    "Permissions",
    "Instructions",
    "How other Bots see it",
    "Tools",
    "Spending",
    "Clear",
];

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
    /// They were waiting when the page opened, which it says until they are saved or gone.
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
    OpenApprovalsSettings,
    OpenChatPlaces,
    /// "Disable a tool": opens or closes its picker.
    PickTool(bool),
    /// By the row's id.
    DisableTool(String),
    EnableTool(String),
    /// A place whose files the Bot may use.
    SwitchFiles {
        id: String,
        on: bool,
    },
    /// "Use everything": Full access again, with apps connected later.
    UseEveryTool,
    OpenInstructions,
    /// "Turn on Scheduled tasks": the switch every schedule on this computer needs.
    EnableGlobalSchedules,
    EditSubtitle(String),
    SetThinking(BotRoutineThinkingLevel),
    /// "Use recommended": the first model that is set up, with one for photos when it reads text only.
    UseRecommendedModel,
    /// "Set up", while no model is.
    SetUpModel,
    /// "Try again", when the model and tools couldn't be read.
    RetryAccess,
    DeleteBot,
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
    /// The search of "Disable a tool".
    pub tool_search: CommandState,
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

/// Where the page keeps what is typed into it.
pub type EditAccess<'a, S> = (&'a BotAdvancedEdits, fn(&mut S) -> &mut BotAdvancedEdits);

/// The model rows, from what this computer can run now.
#[derive(Default)]
pub struct BotModelParts {
    /// No model is set up: the section says how to get one.
    pub none_set_up: bool,
    /// The chooser of the Bot's model.
    pub picker: Option<El>,
    /// The chooser of the model that reads photos; none when no model that reads them is set up.
    pub photo_picker: Option<El>,
    pub uses_recommended: bool,
}

/// What the page shows beside the Bot's own settings.
pub struct BotAdvancedParts<'a, S> {
    pub edits: Option<EditAccess<'a, S>>,
    /// Which list of choices is open.
    pub select: Option<SelectAccess<'a, S>>,
    pub model: BotModelParts,
    /// How much open work and memory there is, in a few words.
    pub open_work: Option<String>,
    pub memory: Option<String>,
    pub daily_check_ins: Option<El>,
    pub health: Option<El>,
    pub computer: Option<El>,
    pub spending: Option<El>,
}

impl<S> Default for BotAdvancedParts<'_, S> {
    fn default() -> Self {
        Self {
            edits: None,
            select: None,
            model: BotModelParts::default(),
            open_work: None,
            memory: None,
            daily_check_ins: None,
            health: None,
            computer: None,
            spending: None,
        }
    }
}

/// Renders `BotAdvancedSettings` (`bot-advanced.tsx`) with its bar and "Disable a tool" dialog in place.
pub fn bot_advanced_view<S: 'static>(
    state: &BotAdvancedState,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let m = Motion::new(false);
    let look = PanelLook { m: &m, p, t };
    let chooser = |key: &str, label: &str| Some(Button::<S>::new(key, label).build(p, t));
    let parts = BotAdvancedParts {
        model: BotModelParts {
            picker: chooser("ba-model-btn", "AI model"),
            photo_picker: chooser("ba-vision-btn", "Model for photos"),
            ..Default::default()
        },
        health: Some(group("bot-health-group", "Health", None, Vec::new(), p, t)),
        spending: Some(group("bot-spending-section", "Spending", None, Vec::new(), p, t)),
        ..Default::default()
    };
    let page = bot_advanced_page(state, parts, on_action.clone(), look);
    let bar = bot_advanced_save_bar(state, on_action.clone(), p, t);
    let picker =
        state.tools.picking.then(|| bot_disable_tool_dialog(&state.tools, None, on_action, (800.0, 600.0), look));
    page.children(bar).children(picker)
}

/// "Quiet 10:00 PM–7:00 AM", or "Off" (`quietHoursValue`).
fn quiet_hours_value(value: &BotInterruptions) -> String {
    let hours = &value.quiet_hours;
    if hours.enabled {
        format!("{}–{}", clock_label(&hours.start), clock_label(&hours.end))
    } else {
        "Off".to_owned()
    }
}

/// A row that sends `action`.
fn opens<S: 'static>(
    key: &str,
    label: &str,
    extras: RowExtras<'_>,
    action: BotAdvancedAction,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let press = on_action.clone();
    chevron_row(key, label, extras, move |s: &mut S, _| press(s, action.clone()), p, t)
}

fn describes(description: &str) -> RowExtras<'_> {
    RowExtras { description: Some(description), ..Default::default() }
}

fn with_icon(icon: El, value: Option<&str>) -> RowExtras<'_> {
    RowExtras { icon: Some(icon), value, description: None }
}

/// `ThinkingField`.
fn thinking_row<S: 'static>(
    state: &BotAdvancedState,
    at: Option<SelectAccess<'_, S>>,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    look: PanelLook<'_>,
) -> Option<El> {
    let levels = state.supported_thinking_levels.as_ref()?;
    let (effective, note) = resolve_effective_thinking_level(state.display_thinking_level(), levels)?;
    let description = match note {
        _ if levels.len() == 1 && effective == BotRoutineThinkingLevel::Off => {
            "This model answers without thinking first.".to_owned()
        }
        _ if levels.len() == 1 => format!("This model always thinks at {}.", effective.label()),
        Some(note) => note,
        None => "More thinking can help with harder work, but replies take longer and cost more.".to_owned(),
    };
    let closed = PanelSelect::default();
    let at = at.unwrap_or((&closed, |_| unreachable!("a page without its choices opens no list")));
    let (pick, offered) = (on_action.clone(), levels.clone());
    let control = select(
        SelectField {
            key: "ba-thinking-levels",
            label: "Thinking",
            value: effective.key(),
            choices: levels.iter().map(|level| (level.key().to_owned(), level.label().to_owned())).collect(),
            small: true,
            disabled: state.saving || levels.len() < 2,
            ..Default::default()
        },
        at,
        Rc::new(move |s: &mut S, id: &str| {
            if let Some(level) = offered.iter().find(|level| level.key() == id) {
                pick(s, BotAdvancedAction::SetThinking(*level));
            }
        }),
        look,
    );
    Some(stacked("ba-thinking", "Thinking", Some(&description), control.w(144.0), look.p, look.t))
}

/// `ModelSection`.
fn model_section<S: 'static>(
    state: &BotAdvancedState,
    parts: BotModelParts,
    at: Option<SelectAccess<'_, S>>,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let button = |key: &str, label: &str, disabled: bool, action: BotAdvancedAction| {
        let press = on_action.clone();
        Button::new(key, label)
            .size(Size::Small)
            .variant(Variant::Filled)
            .disabled(disabled)
            .on_press(move |s: &mut S, _tx| press(s, action.clone()))
    };
    if state.tools.error.is_some() {
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                text("The model and tools couldn’t be loaded")
                    .font(t.small_strong)
                    .color(p.status(Tone::Red).ink)
                    .wrap(),
            )
            .child(text("Try again before changing them.").font(t.small).color(p.text2).mt(2.0).wrap());
        let retry =
            button("ba-access-retry", "Try again", false, BotAdvancedAction::RetryAccess).icon(&lucide::ROTATE_CCW);
        let notice = row()
            .key("ba-access-error")
            .role("alert")
            .items_center()
            .gap(16.0)
            .padding(12.0)
            .radius(RADII.card)
            .fill(p.status(Tone::Red).surface)
            .child(words)
            .child(retry.build(p, t));
        return group("ba-model", "Model", None, Vec::new(), p, t).children([notice]);
    }
    if state.tools.loading {
        return group("ba-model", "Model", None, vec![loading_row("ba-model-loading", "Loading the model", p)], p, t);
    }
    if parts.none_set_up {
        let set_up = button("ba-model-set-up", "Set up", false, BotAdvancedAction::SetUpModel).build(p, t);
        let row = stacked(
            "ba-no-model",
            "No AI model yet",
            Some("Add one in Settings → Models & Providers → Providers so this Bot can reply."),
            set_up,
            p,
            t,
        );
        return group("ba-model", "Model", None, vec![row], p, t);
    }
    let reads_images = state.display_model_supports_images();
    let capability = if reads_images { "Reads images" } else { "Text only" };
    let picker = parts.picker.unwrap_or_else(rune::el);
    let mut rows = vec![filled("ba-model-row", "Model", Some(capability), picker, p, t)];
    rows.extend(thinking_row(state, at, on_action, look));
    if !reads_images {
        let name = &state.saved_model_label;
        rows.push(match parts.photo_picker {
            Some(picker) => filled(
                "ba-photo-model-row",
                "Model for photos",
                Some(&format!("{name} reads text only. Photos and screenshots go to this model.")),
                picker,
                p,
                t,
            ),
            None => words(
                "ba-photo-model-row",
                "Model for photos",
                Some(&format!(
                    "{name} reads text only, and no model that reads images is set up. Add one in Settings → Models & Providers → Providers."
                )),
                p,
                t,
            ),
        });
    }
    let recommended = button(
        "ba-use-recommended",
        "Use recommended",
        state.saving || parts.uses_recommended,
        BotAdvancedAction::UseRecommendedModel,
    );
    rows.push(stacked(
        "ba-recommended-row",
        "Recommended",
        Some("The first model you set up, plus an image model when it reads text only."),
        recommended.icon(&lucide::ROTATE_CCW).build(p, t),
        p,
        t,
    ));
    group("ba-model", "Model", None, rows, p, t)
}

/// `PermissionsSection`.
fn permissions_section<S: 'static>(
    state: &BotAdvancedState,
    daily_check_ins: Option<El>,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.saved_name;
    let both = state.bot_messaging_both_on();
    let allowed = state.global_bot_messaging_enabled;
    let press = on_action.clone();
    let messaging = switch(
        "ba-bot-msg-switch",
        "Can message other Bots",
        both,
        move |s: &mut S| press(s, BotAdvancedAction::ToggleBotMessaging(!both)),
        p,
    );
    let messaging =
        if allowed { messaging } else { messaging.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) };
    let note = if allowed {
        format!("{name} and other Bots can ask each other for help.")
    } else {
        "Bot messaging is off for every Bot in Settings → Devices & Bots → Bots.".to_owned()
    };
    let approvals = format!("What {name} may do without asking, in Settings");
    let mut rows: Vec<El> = daily_check_ins.into_iter().collect();
    rows.extend([
        beside("ba-bot-msg-row", "Can message other Bots", Some(&note), messaging, p, t),
        opens(
            "ba-peers",
            "Approved Bot pairs",
            describes("Bots that may hand each other whole requests."),
            BotAdvancedAction::OpenView(BotSettingsView::Peers),
            on_action,
            p,
            t,
        ),
        opens(
            "ba-chat-places-btn",
            "Start chats in workspaces",
            describes(&state.chat_places_summary),
            BotAdvancedAction::OpenChatPlaces,
            on_action,
            p,
            t,
        ),
        opens(
            "ba-approvals-btn",
            "Approvals",
            describes(&approvals),
            BotAdvancedAction::OpenApprovalsSettings,
            on_action,
            p,
            t,
        ),
    ]);
    group("ba-permissions", "Permissions", None, rows, p, t)
}

fn subtitle_row<S: 'static>(
    state: &BotAdvancedState,
    edits: Option<EditAccess<'_, S>>,
    on_action: &crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let field = match edits {
        Some((edits, access)) => {
            let changed = on_action.clone();
            let field = text_input(&edits.subtitle, t.button)
                .key("ba-subtitle-input")
                .role("textbox")
                .label("Subtitle")
                .placeholder("What it helps with".to_owned(), p.text2)
                .single_line()
                .on_edit(move |s: &mut S| &mut access(s).subtitle)
                .on_input_change(move |s: &mut S, _tx| {
                    let value = access(s).subtitle.text.clone();
                    changed(s, BotAdvancedAction::EditSubtitle(value));
                });
            entry(field, 1.0, p, t)
        }
        None => el()
            .key("ba-subtitle-input")
            .role("textbox")
            .label("Subtitle")
            .child(text(state.display_description().to_owned()).font(t.regular).color(p.text)),
    };
    filled(
        "ba-subtitle-row",
        "Subtitle",
        Some("A few words under its name. Other Bots read it to know what it helps with."),
        field,
        p,
        t,
    )
}

/// The bar that saves or drops what waits. It stays at the foot of the panel, so the panel draws it
/// under the scrolling page.
pub fn bot_advanced_save_bar<S: 'static>(
    state: &BotAdvancedState,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.draft.is_dirty() {
        return None;
    }
    let button = |key: &str, label: &str, variant: Variant, action: BotAdvancedAction| {
        let press = on_action.clone();
        Button::new(key, label)
            .size(Size::Small)
            .variant(variant)
            .disabled(state.saving)
            .on_press(move |s: &mut S, _tx| press(s, action.clone()))
            .build(p, t)
    };
    let save = if state.saving { "Saving…" } else { "Save" };
    let bar = row()
        .key("ba-save-bar")
        .role("region")
        .label("Unsaved changes")
        .w_full()
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
        .child(text("Unsaved changes").font(t.small).color(p.text2).grow(1.0).min_w(0.0))
        .child(button("ba-revert", "Revert", Variant::Transparent, BotAdvancedAction::Revert))
        .child(button("ba-save", save, Variant::Accent, BotAdvancedAction::Save));
    Some(bar)
}

/// Renders `BotAdvancedTab` (`bot-advanced.tsx:1040-1440`) with the parts the app draws itself.
pub fn bot_advanced_page<S: 'static>(
    state: &BotAdvancedState,
    parts: BotAdvancedParts<'_, S>,
    on_action: crate::ActionCallback<S, BotAdvancedAction>,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let name = &state.saved_name;
    let mut root = col().key("bot-advanced-view").w_full().min_w(0.0);
    if let Some(error) = &state.error {
        let line = text(error.clone()).font(t.small).color(p.status(Tone::Red).ink).wrap();
        root = root.child(row().key("ba-error").role("alert").w_full().justify_center().px(4.0).mb(16.0).child(line));
    }
    if state.draft.restored && state.draft.is_dirty() {
        let notice = callout("Your unsaved changes are back.", None, None, p, t);
        root = root.child(el().key("ba-restored").role("status").w_full().mb(20.0).child(notice.w_full()));
    }

    let on = state.interruptions.daily_limit > 0;
    let press = on_action.clone();
    let notifies = switch(
        "ba-notif-switch",
        "When it finishes or needs input",
        on,
        move |s: &mut S| press(s, BotAdvancedAction::ToggleNotifications(!on)),
        p,
    );
    let note = if on {
        format!("Up to {} a day. Anything only you can fix always arrives.", state.interruptions.daily_limit)
    } else {
        "Results stay in the chat. Anything only you can fix still arrives.".to_owned()
    };
    let quiet = quiet_hours_value(&state.interruptions);
    root = root
        .child(group(
            "ba-notifications",
            "Notifications",
            None,
            vec![
                beside("ba-notif-row", "When it finishes or needs input", Some(&note), notifies, p, t),
                opens(
                    "ba-quiet-hours-btn",
                    "Quiet hours",
                    RowExtras { value: Some(&quiet), ..Default::default() },
                    BotAdvancedAction::OpenQuietHours,
                    &on_action,
                    p,
                    t,
                ),
            ],
            p,
            t,
        ))
        .child(group(
            "ba-open-work-group",
            "Open work",
            None,
            vec![opens(
                "ba-open-work",
                "Open work",
                with_icon(icon(&lucide::LIST_TODO, 16.0), parts.open_work.as_deref()),
                BotAdvancedAction::OpenView(BotSettingsView::OpenWork),
                &on_action,
                p,
                t,
            )],
            p,
            t,
        ))
        .child(group(
            "ba-memory-group",
            "Memory",
            None,
            vec![
                opens(
                    "ba-memory",
                    "Memory",
                    with_icon(memory_card_icon(16.0, p), parts.memory.as_deref()),
                    BotAdvancedAction::OpenView(BotSettingsView::Memory),
                    &on_action,
                    p,
                    t,
                ),
                opens(
                    "ba-learning",
                    "What I’ve learned",
                    describes("Lessons, skills and follow-ups, with Undo"),
                    BotAdvancedAction::OpenView(BotSettingsView::Learning),
                    &on_action,
                    p,
                    t,
                ),
            ],
            p,
            t,
        ))
        .child(model_section(state, parts.model, parts.select, &on_action, look))
        .child(card(
            "ba-routine-models-card",
            vec![opens(
                "ba-routine-models",
                "Routine models",
                describes("Each routine can use its own model. Choose it on the routine."),
                BotAdvancedAction::OpenView(BotSettingsView::Routines),
                &on_action,
                p,
                t,
            )],
            p,
        ))
        .children(parts.health)
        .children(parts.computer)
        .child(permissions_section(state, parts.daily_check_ins, &on_action, p, t));

    let preview = first_instruction_line(&state.saved_instructions);
    root = root
        .child(group(
            "ba-instructions-group",
            "Instructions",
            None,
            vec![opens(
                "ba-instructions",
                "Instructions",
                describes(if preview.is_empty() { "No instructions yet" } else { preview }),
                BotAdvancedAction::OpenInstructions,
                &on_action,
                p,
                t,
            )],
            p,
            t,
        ))
        .child(group(
            "ba-subtitle-group",
            "How other Bots see it",
            None,
            vec![subtitle_row(state, parts.edits, &on_action, p, t)],
            p,
            t,
        ));

    if state.tools.error.is_none() && !state.tools.loading {
        root = root.child(bot_tools_rows(state, &on_action, p, t)).children(bot_file_scopes(state, &on_action, p, t));
    }
    let clears = format!("Opens Memory, where you can clear everything {name} remembers.");
    let erases = format!("{name}, its chat, memory and routines.");
    let press = on_action.clone();
    let delete = Button::new("ba-delete-bot", "Delete Bot…")
        .size(Size::Small)
        .variant(Variant::Destructive)
        .on_press(move |s: &mut S, _tx| press(s, BotAdvancedAction::DeleteBot))
        .build(p, t);
    root = root.children(parts.spending).child(group(
        "ba-clear",
        "Clear",
        None,
        vec![
            opens(
                "ba-forget-all",
                "Forget all",
                describes(&clears),
                BotAdvancedAction::OpenView(BotSettingsView::Memory),
                &on_action,
                p,
                t,
            ),
            stacked("ba-delete-bot-row", "Delete Bot", Some(&erases), delete, p, t),
        ],
        p,
        t,
    ));
    root = root.child(
        row().w_full().justify_center().px(4.0).pb(20.0).child(
            text("Switches save as you change them and apply from the next message.")
                .font(t.small)
                .color(p.text3)
                .align(rune::Align::Center)
                .wrap(),
        ),
    );
    root
}
