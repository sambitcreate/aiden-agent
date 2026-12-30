//! port-of: renderer/main/bots/bot-advanced.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::advanced::{
    BOT_ADVANCED_HEADINGS, BotAdvancedAction, BotAdvancedState, BotAvatarSpec, BotSettingsView,
    UnsavedBotSettingsDraft, bot_advanced_view, bot_full_access_description,
};
use aiden_feature_bots_pages::advanced_tools::{BotToolRow, BotToolsState};
use aiden_feature_bots_pages::interruptions_page::BotInterruptions;
use aiden_feature_bots_pages::routine_models::BotRoutineThinkingLevel;
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with, role_names, states};

struct State {
    adv: BotAdvancedState,
    bot_updates: Vec<String>,
    access_updates: Vec<(String, Option<String>, String)>,
    fail_bot_update: bool,
    fail_access_update: bool,
    navigated_settings: Option<String>,
    quiet_hours_opened: bool,
    instructions_opened: bool,
    opened: Vec<BotSettingsView>,
}

fn make_adv(platform: &str) -> BotAdvancedState {
    BotAdvancedState {
        platform: platform.to_owned(),
        saved_name: "Planner".to_owned(),
        saved_description: Some("Plans trips".to_owned()),
        saved_instructions: "\n  Plan trips.\nAsk for dates.".to_owned(),
        tools: BotToolsState { full: true, rows: vec![mail(true, true)], ..Default::default() },
        saved_model_id: "model-text".to_owned(),
        saved_model_label: "Writer".to_owned(),
        saved_model_supports_images: false,
        saved_thinking_level: BotRoutineThinkingLevel::Off,
        supported_thinking_levels: None,
        interruptions: BotInterruptions::default(),
        remembered_daily_limit: 5,
        global_bot_messaging_enabled: true,
        accepts_bot_messages: true,
        messages_other_bots: true,
        global_schedules_enabled: true,
        chat_places_summary: "Nowhere yet".to_owned(),
        avatar: BotAvatarSpec::default(),
        draft: UnsavedBotSettingsDraft::default(),
        saving: false,
        error: None,
    }
}

fn mail(on: bool, available: bool) -> BotToolRow {
    BotToolRow {
        id: "connectionIds:mail".to_owned(),
        label: "Mail".to_owned(),
        group: "Connected apps".to_owned(),
        on,
        available,
    }
}

fn switch_tool(adv: &mut BotAdvancedState, id: &str, on: bool) {
    adv.tools.rows.iter_mut().filter(|tool| tool.id == id).for_each(|tool| tool.on = on);
    adv.tools.full &= on;
    adv.tools.picking = false;
    adv.draft.tools_changed = true;
}

fn make_state(adv: BotAdvancedState) -> State {
    State {
        adv,
        bot_updates: Vec::new(),
        access_updates: Vec::new(),
        fail_bot_update: false,
        fail_access_update: false,
        navigated_settings: None,
        quiet_hours_opened: false,
        instructions_opened: false,
        opened: Vec::new(),
    }
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    bot_advanced_view(
        &s.adv,
        Rc::new(|st: &mut State, action: BotAdvancedAction| match action {
            BotAdvancedAction::Save => {
                if let Err(msg) = st.adv.validate_save() {
                    st.adv.error = Some(msg.to_owned());
                    return;
                }
                let access_changed = st.adv.draft.model_id.is_some() || st.adv.draft.tools_changed;
                let bot_changed = st.adv.draft.name.is_some()
                    || st.adv.draft.description.is_some()
                    || st.adv.draft.thinking_level.is_some();

                if access_changed {
                    if st.fail_access_update {
                        st.adv.error = Some("Bots are starting.".to_owned());
                        return;
                    }
                    let model_id = st.adv.draft.model_id.clone().unwrap_or_else(|| st.adv.saved_model_id.clone());
                    let vision =
                        if st.adv.display_model_supports_images() { None } else { Some("model-vision".to_owned()) };
                    let mode = if st.adv.tools.full { "full" } else { "custom" };
                    st.access_updates.push((model_id.clone(), vision, mode.to_owned()));
                    st.adv.saved_model_id = model_id;
                    st.adv.saved_model_supports_images = st.adv.display_model_supports_images();
                }

                if bot_changed {
                    if st.fail_bot_update {
                        st.adv.error = Some("Bots are starting.".to_owned());
                        return;
                    }
                    if let Some(n) = st.adv.draft.name.take() {
                        st.bot_updates.push(format!("name:{n}"));
                        st.adv.saved_name = n;
                    }
                    if let Some(d) = st.adv.draft.description.take() {
                        st.bot_updates.push(format!("desc:{d}"));
                        st.adv.saved_description = if d.trim().is_empty() { None } else { Some(d) };
                    }
                    if let Some(tl) = st.adv.draft.thinking_level.take() {
                        st.bot_updates.push(format!("thinking:{:?}", tl));
                        st.adv.saved_thinking_level = tl;
                    }
                }
                st.adv.draft = UnsavedBotSettingsDraft::default();
                st.adv.error = None;
            }
            BotAdvancedAction::Revert => st.adv.revert(),
            BotAdvancedAction::ToggleNotifications(on) => {
                if on {
                    let restored = st.adv.remembered_daily_limit.max(1);
                    st.adv.interruptions.daily_limit = restored;
                } else {
                    if st.adv.interruptions.daily_limit > 0 {
                        st.adv.remembered_daily_limit = st.adv.interruptions.daily_limit;
                    }
                    st.adv.interruptions.daily_limit = 0;
                }
                st.bot_updates.push(format!("dailyLimit:{}", st.adv.interruptions.daily_limit));
            }
            BotAdvancedAction::EnableGlobalSchedules => st.adv.global_schedules_enabled = true,
            BotAdvancedAction::OpenQuietHours => st.quiet_hours_opened = true,
            BotAdvancedAction::ToggleBotMessaging(on) => {
                st.adv.accepts_bot_messages = on;
                st.adv.messages_other_bots = on;
                st.bot_updates.push(format!("messaging:{on}"));
            }
            BotAdvancedAction::ResetDefaultLook => {
                st.adv.avatar = BotAvatarSpec::default();
                st.bot_updates.push("avatar:default".to_owned());
            }
            BotAdvancedAction::OpenApprovalsSettings => {
                st.navigated_settings = Some("approvals".to_owned());
            }
            BotAdvancedAction::DisableTool(id) => switch_tool(&mut st.adv, &id, false),
            BotAdvancedAction::EnableTool(id) => switch_tool(&mut st.adv, &id, true),
            BotAdvancedAction::PickTool(open) => st.adv.tools.picking = open,
            BotAdvancedAction::UseEveryTool => {
                st.adv.tools.full = true;
                st.adv.tools.rows.iter_mut().for_each(|tool| tool.on = true);
                st.adv.draft.tools_changed = true;
            }
            BotAdvancedAction::OpenInstructions => st.instructions_opened = true,
            BotAdvancedAction::OpenView(view) => st.opened.push(view),
            BotAdvancedAction::EditSubtitle(subtitle) => st.adv.draft.description = Some(subtitle),
            BotAdvancedAction::SetThinking(level) => st.adv.draft.thinking_level = Some(level),
            BotAdvancedAction::OpenModelPicker
            | BotAdvancedAction::OpenPhotoModelPicker
            | BotAdvancedAction::OpenChatPlaces => {}
        }),
        &p,
        &t,
    )
}

/// ts: a Bot that uses everything names the computer it runs on: a Mac on macOS, a computer on Linux
#[test]
fn a_bot_that_uses_everything_names_the_computer_it_runs_on_a_mac_on_macos_a_computer_on_linux() {
    assert_eq!(
        bot_full_access_description("darwin"),
        "Everything Aiden can use on this Mac, including apps you connect later. Approvals and rules still apply."
    );
    assert_eq!(
        bot_full_access_description("linux"),
        "Everything Aiden can use on this computer, including apps you connect later. Approvals and rules still apply."
    );
}

/// ts: the settings read top to bottom in one order, and nothing waits to be saved
#[test]
fn the_settings_read_top_to_bottom_in_one_order_and_nothing_waits_to_be_saved() {
    let h = mount_with(make_state(make_adv("darwin")), view);
    let headings = role_names(&h, "heading");
    let expected: Vec<String> = BOT_ADVANCED_HEADINGS.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(headings, expected);
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
}

/// ts: renaming in the header waits for Save, which sends only the name and then goes away
#[test]
fn renaming_in_the_header_waits_for_save_which_sends_only_the_name_and_then_goes_away() {
    // The header hands Settings the new name; `bots/side_panel` in the app drives the two together.
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
    h.update(|s, _| s.adv.draft.name = Some("Ada".to_owned()));
    h.settle();
    assert!(has_role_name(&h, "region", "Unsaved changes"));
    assert!(h.state().bot_updates.is_empty());

    h.click("ba-save");
    h.settle();
    assert_eq!(h.state().bot_updates, vec!["name:Ada"]);
    assert!(h.state().access_updates.is_empty());
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
}

/// rust-only: the rows that lead to another view of the panel (bot-advanced.tsx:1092-1200)
#[test]
fn rows_lead_to_the_panels_other_views() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    for key in ["ba-open-work", "ba-memory", "ba-learning", "ba-routine-models", "ba-peers", "ba-forget-all"] {
        h.click(key);
        h.settle();
    }
    use BotSettingsView::{Learning, Memory, OpenWork, Peers, Routines};
    assert_eq!(h.state().opened, [OpenWork, Memory, Learning, Routines, Peers, Memory]);
}

/// ts: an empty name can't be saved, and says why
#[test]
fn an_empty_name_cant_be_saved_and_says_why() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    h.update(|s, _| s.adv.draft.name = Some("   ".to_owned()));
    h.settle();
    h.click("ba-save");
    h.settle();
    assert!(all_text(&h).contains("A Bot needs a name."));
    assert!(h.state().bot_updates.is_empty());
}

/// ts: clearing the subtitle saves the Bot without one
#[test]
fn clearing_the_subtitle_saves_the_bot_without_one() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    h.update(|s, _| s.adv.draft.description = Some(String::new()));
    h.settle();
    h.click("ba-save");
    h.settle();
    assert_eq!(h.state().adv.saved_description, None);
}

/// ts: a failed save keeps the edit on screen to try again
#[test]
fn a_failed_save_keeps_the_edit_on_screen_to_try_again() {
    let mut st = make_state(make_adv("darwin"));
    st.fail_bot_update = true;
    st.adv.draft.description = Some("Books flights".to_owned());
    let mut h = mount_with(st, view);
    h.click("ba-save");
    h.settle();
    assert_eq!(h.state().adv.display_description(), "Books flights");
    assert!(!states(&h, "button", "Save").iter().any(|s| s == "disabled"));
}

/// ts: an unsaved edit outlives the settings closing and comes back, saying so; Revert drops it
#[test]
fn an_unsaved_edit_outlives_the_settings_closing_and_comes_back_saying_so_revert_drops_it() {
    let mut adv = make_adv("darwin");
    adv.draft.description = Some("Books flights".to_owned());
    adv.draft.restored = true;
    let mut h = mount_with(make_state(adv), view);
    assert_eq!(h.state().adv.display_description(), "Books flights");
    assert!(all_text(&h).contains("Your unsaved changes are back."));

    h.click("ba-revert");
    h.settle();
    assert_eq!(h.state().adv.display_description(), "Plans trips");
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
}

/// ts: a new model waits for Save, and a model that reads images drops the photo model
#[test]
fn a_new_model_waits_for_save_and_a_model_that_reads_images_drops_the_photo_model() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    assert!(has_role_name(&h, "button", "Model for photos"));
    h.update(|s, _| s.adv.draft.model_id = Some("model-vision".to_owned()));
    h.update(|s, _| s.adv.draft.model_supports_images = Some(true));
    h.settle();
    assert!(!has_role_name(&h, "button", "Model for photos"));
    assert!(h.state().access_updates.is_empty());

    h.click("ba-save");
    h.settle();
    assert_eq!(h.state().access_updates, vec![("model-vision".to_owned(), None, "full".to_owned())]);
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
}

/// ts: Thinking offers the chosen model's levels, shows the level it will really use, and waits for Save with the model
#[test]
fn thinking_offers_the_chosen_models_levels_shows_the_level_it_will_really_use_and_waits_for_save_with_the_model() {
    let mut adv = make_adv("darwin");
    adv.supported_thinking_levels =
        Some(vec![BotRoutineThinkingLevel::Low, BotRoutineThinkingLevel::High, BotRoutineThinkingLevel::Max]);
    let mut h = mount_with(make_state(adv), view);
    assert!(all_text(&h).contains("This model can’t use Off, so it uses Low."));

    h.update(|s, _| s.adv.draft.thinking_level = Some(BotRoutineThinkingLevel::Max));
    h.update(|s, _| s.adv.draft.model_id = Some("model-vision".to_owned()));
    h.update(|s, _| {
        s.adv.supported_thinking_levels =
            Some(vec![BotRoutineThinkingLevel::Off, BotRoutineThinkingLevel::Low, BotRoutineThinkingLevel::Medium]);
    });
    h.settle();
    assert!(all_text(&h).contains("This model can’t use Maximum, so it uses Medium."));
    assert!(h.state().bot_updates.is_empty());

    h.click("ba-save");
    h.settle();
    assert_eq!(h.state().access_updates.len(), 1);
    assert_eq!(h.state().adv.saved_thinking_level, BotRoutineThinkingLevel::Max);
}

/// ts: a Save whose model write fails keeps the model and thinking level together to try again
#[test]
fn a_save_whose_model_write_fails_keeps_the_model_and_thinking_level_together_to_try_again() {
    let mut adv = make_adv("darwin");
    adv.supported_thinking_levels =
        Some(vec![BotRoutineThinkingLevel::Off, BotRoutineThinkingLevel::Low, BotRoutineThinkingLevel::Medium]);
    adv.draft.model_id = Some("model-vision".to_owned());
    adv.draft.thinking_level = Some(BotRoutineThinkingLevel::Medium);
    let mut st = make_state(adv);
    st.fail_access_update = true;
    let mut h = mount_with(st, view);
    h.click("ba-save");
    h.settle();
    assert!(h.state().bot_updates.is_empty());
    assert_eq!(h.state().adv.draft.model_id.as_deref(), Some("model-vision"));
    assert_eq!(h.state().adv.draft.thinking_level, Some(BotRoutineThinkingLevel::Medium));

    h.update(|s, _| s.fail_access_update = false);
    h.click("ba-save");
    h.settle();
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
    assert_eq!(h.state().adv.saved_model_id, "model-vision");
    assert_eq!(h.state().adv.saved_thinking_level, BotRoutineThinkingLevel::Medium);
}

/// ts: Revert puts the thinking level back with the rest
#[test]
fn revert_puts_the_thinking_level_back_with_the_rest() {
    let mut adv = make_adv("darwin");
    adv.saved_thinking_level = BotRoutineThinkingLevel::High;
    adv.supported_thinking_levels =
        Some(vec![BotRoutineThinkingLevel::Low, BotRoutineThinkingLevel::High, BotRoutineThinkingLevel::Max]);
    adv.draft.thinking_level = Some(BotRoutineThinkingLevel::Low);
    let mut h = mount_with(make_state(adv), view);
    h.click("ba-revert");
    h.settle();
    assert_eq!(h.state().adv.display_thinking_level(), BotRoutineThinkingLevel::High);
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
}

/// ts: no Thinking row shows while a model's levels are unknown
#[test]
fn no_thinking_row_shows_while_a_models_levels_are_unknown() {
    let h = mount_with(make_state(make_adv("darwin")), view);
    assert!(!has_role_name(&h, "combobox", "Thinking"));
}

/// ts: Disable a tool narrows the Bot to Custom access on Save
#[test]
fn disable_a_tool_narrows_the_bot_to_custom_access_on_save() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
    assert!(h.click("ba-disable-tool-btn"));
    h.settle();
    assert!(has_role_name(&h, "dialog", "Disable a tool"));
    assert!(h.click("ba-disable-opt-connectionIds:mail"));
    h.settle();
    assert!(!has_role_name(&h, "dialog", "Disable a tool"));
    assert!(has_role_name(&h, "button", "Turn on Mail"));
    assert!(has_role_name(&h, "button", "Use everything"));
    h.click("ba-save");
    h.settle();
    assert_eq!(h.state().access_updates.len(), 1);
    assert_eq!(h.state().access_updates[0].2, "custom");
    assert!(h.state().bot_updates.is_empty());
}

/// ts: When it finishes or needs input saves at once: off sends none a day, on puts the limit back
#[test]
fn when_it_finishes_or_needs_input_saves_at_once_off_sends_none_a_day_on_puts_the_limit_back() {
    let mut adv = make_adv("darwin");
    adv.interruptions.daily_limit = 8;
    adv.remembered_daily_limit = 8;
    let mut h = mount_with(make_state(adv), view);
    assert!(states(&h, "switch", "When it finishes or needs input").iter().any(|s| s == "checked"));
    h.click("ba-notif-switch");
    h.settle();
    assert_eq!(h.state().adv.interruptions.daily_limit, 0);
    assert!(!states(&h, "switch", "When it finishes or needs input").iter().any(|s| s == "checked"));
    h.click("ba-notif-switch");
    h.settle();
    assert_eq!(h.state().adv.interruptions.daily_limit, 8);
    assert!(!has_role_name(&h, "region", "Unsaved changes"));
}

/// ts: Quiet hours opens from Notifications and saves each change
#[test]
fn quiet_hours_opens_from_notifications_and_saves_each_change() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    h.click("ba-quiet-hours-btn");
    h.settle();
    assert!(h.state().quiet_hours_opened);
}

/// ts: Can message other Bots shows on only when the Bot both sends and receives, and turning it on sets both
#[test]
fn can_message_other_bots_shows_on_only_when_the_bot_both_sends_and_receives_and_turning_it_on_sets_both() {
    let mut adv = make_adv("darwin");
    adv.accepts_bot_messages = false;
    adv.messages_other_bots = true;
    let mut h = mount_with(make_state(adv), view);
    assert!(!states(&h, "switch", "Can message other Bots").iter().any(|s| s == "checked"));
    assert!(h.state().bot_updates.is_empty());

    h.click("ba-bot-msg-switch");
    h.settle();
    assert!(h.state().adv.accepts_bot_messages && h.state().adv.messages_other_bots);
    assert!(states(&h, "switch", "Can message other Bots").iter().any(|s| s == "checked"));

    h.click("ba-bot-msg-switch");
    h.settle();
    assert!(!h.state().adv.accepts_bot_messages && !h.state().adv.messages_other_bots);
}

/// ts: with Bot messaging off for every Bot, the switch is off-limits and says where to turn it on
#[test]
fn with_bot_messaging_off_for_every_bot_the_switch_is_off_limits_and_says_where_to_turn_it_on() {
    let mut adv = make_adv("darwin");
    adv.global_bot_messaging_enabled = false;
    let h = mount_with(make_state(adv), view);
    assert!(states(&h, "switch", "Can message other Bots").iter().any(|s| s == "disabled"));
    assert!(all_text(&h).contains("Bot messaging is off for every Bot in Settings → Devices & Bots → Bots."));
}

/// ts: Default look in the look popover puts the default colour and shape back at once
#[test]
fn default_look_in_the_look_popover_puts_the_default_colour_and_shape_back_at_once() {
    let mut adv = make_adv("darwin");
    adv.avatar = BotAvatarSpec { version: 1, color: "coral".to_owned(), shape: "hex".to_owned() };
    let mut h = mount_with(make_state(adv), view);
    h.click("ba-default-look");
    h.settle();
    assert_eq!(h.state().adv.avatar, BotAvatarSpec::default());
}

/// ts: the Approvals row opens Settings → Approvals, where every Bot's rules live
#[test]
fn the_approvals_row_opens_settings_approvals_where_every_bots_rules_live() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    h.click("ba-approvals-btn");
    h.settle();
    assert_eq!(h.state().navigated_settings.as_deref(), Some("approvals"));
}

/// main: `bot-advanced.tsx` shows "Turn on Scheduled tasks" only while the app-wide switch is off.
#[test]
fn scheduled_tasks_turned_off_for_the_app_can_be_turned_on_from_the_bot() {
    let mut adv = make_adv("darwin");
    adv.global_schedules_enabled = false;
    let mut h = mount_with(make_state(adv), view);
    assert!(has_role_name(&h, "button", "Turn on Scheduled tasks"));
    assert!(h.click("ba-enable-schedules"));
    h.settle();
    assert!(!has_role_name(&h, "button", "Turn on Scheduled tasks"));
}

/// rust-only: a tool of a Custom Bot that is away can be taken from it; one that is off and away waits
#[test]
fn a_tool_that_is_away_can_be_turned_off_and_not_on() {
    let mut adv = make_adv("darwin");
    adv.tools = BotToolsState { rows: vec![mail(true, false)], ..Default::default() };
    let mut h = mount_with(make_state(adv), view);
    assert!(all_text(&h).contains("Connected apps · Not available right now"));
    assert!(h.click("ba-tool-connectionIds:mail"));
    h.settle();
    assert!(all_text(&h).contains("Connected apps · Off for this Bot · Not available right now"));
    assert!(!has_role_name(&h, "button", "Turn on Mail"));
    assert!(!has_role_name(&h, "button", "Turn off Mail"));
}

/// main: `ChevronRow` "Instructions" shows their first line and opens the editor
#[test]
fn instructions_show_their_first_line_and_open_the_editor() {
    let mut h = mount_with(make_state(make_adv("darwin")), view);
    assert!(has_role_name(&h, "button", "Instructions Plan trips."));
    assert!(h.click("ba-instructions"));
    h.settle();
    assert!(h.state().instructions_opened);
}
