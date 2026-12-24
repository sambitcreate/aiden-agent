//! Behavioral parity tests for `P1-SCHEDULE-UI` (`UI-22` PR #1130 + `UI-21` PR #1084 Bot routines):
//! - Bot Advanced: "Turn on Scheduled tasks" when global schedules are off (`BotAdvancedAction::EnableGlobalSchedules`)
//! - Bot Routine Editor: "Pre-approved read-only actions (optional)" validation via `parse_bot_routine_approved_read_action_slice`
//! - Bot Routines list: "Fix with Aiden" button on routines with `last_error` (`BotRoutinesAction::FixWithAiden`).

use std::rc::Rc;

use aiden_feature_bots_pages::advanced::{
    BotAdvancedAction, BotAdvancedState, BotAvatarSpec, UnsavedBotSettingsDraft, bot_advanced_view,
};
use aiden_feature_bots_pages::interruptions_page::BotInterruptions;
use aiden_feature_bots_pages::routine_models::BotRoutineThinkingLevel;
use aiden_feature_bots_pages::routines::{
    BotRoutineSchedule, BotRoutinesAction, BotScheduledRoutine, RoutineEditorDraft, bot_routines_view,
};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with};

struct AdvState {
    adv: BotAdvancedState,
    enabled_global_schedules: usize,
}

#[test]
fn ui22_bot_advanced_shows_turn_on_scheduled_tasks_only_when_globally_off() {
    let adv = BotAdvancedState {
        platform: "darwin".to_owned(),
        saved_name: "Ops Bot".to_owned(),
        saved_description: None,
        saved_model_id: "model-1".to_owned(),
        saved_model_label: "Model".to_owned(),
        saved_model_supports_images: true,
        saved_thinking_level: BotRoutineThinkingLevel::Off,
        supported_thinking_levels: None,
        interruptions: BotInterruptions::default(),
        remembered_daily_limit: 5,
        global_bot_messaging_enabled: true,
        accepts_bot_messages: true,
        messages_other_bots: true,
        global_schedules_enabled: false,
        enabling_schedules: false,
        chat_places_summary: "Any workspace".to_owned(),
        avatar: BotAvatarSpec::default(),
        renaming: false,
        rename_input: String::new(),
        draft: UnsavedBotSettingsDraft::default(),
        saving: false,
        error: None,
    };
    let mut h = mount_with(AdvState { adv, enabled_global_schedules: 0 }, |s: &AdvState, _: &mut Cx<AdvState>| {
        let (p, t, _) = kit();
        bot_advanced_view(
            &s.adv,
            Rc::new(|st: &mut AdvState, action: BotAdvancedAction| {
                if action == BotAdvancedAction::EnableGlobalSchedules {
                    st.enabled_global_schedules += 1;
                    st.adv.global_schedules_enabled = true;
                }
            }),
            &p,
            &t,
        )
    });

    assert!(all_text(&h).contains("Scheduled tasks are turned off in Aiden Settings."));
    assert!(has_role_name(&h, "button", "Turn on Scheduled tasks"));
    assert!(h.click("ba-enable-schedules"));
    h.settle();
    assert_eq!(h.state().enabled_global_schedules, 1);
    assert!(!has_role_name(&h, "button", "Turn on Scheduled tasks"));
}

#[test]
fn ui22_routine_editor_validates_preapproved_read_only_actions_and_fix_with_aiden_fires() {
    let mut draft = RoutineEditorDraft::blank("UTC");
    draft.name = "Inbox triage".to_owned();
    draft.prompt = "Summarize unread messages".to_owned();
    draft.approved_read_actions_text = "gmail_fetch_emails, calendar_list_events".to_owned();
    let validated = draft.validate_approved_read_actions().expect("read-only slugs accepted");
    assert_eq!(validated, vec!["gmail_fetch_emails".to_owned(), "calendar_list_events".to_owned()]);

    // Mutating slug must be rejected fail-closed.
    draft.approved_read_actions_text = "gmail_send_email".to_owned();
    let err = draft.validate_approved_read_actions().expect_err("mutating slug rejected");
    assert!(err.contains("not an eligible read-only"));

    // Fix with Aiden appears on routines with last_error and fires FixWithAiden(routine_id).
    struct RoutineState {
        routines: Vec<BotScheduledRoutine>,
        fixed_ids: Vec<String>,
    }
    let broken = BotScheduledRoutine {
        id: "r-broken".to_owned(),
        bot_id: "bot-1".to_owned(),
        name: "Morning brief".to_owned(),
        prompt: "Check inbox".to_owned(),
        schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
        timezone: "UTC".to_owned(),
        label: "Every day at 9:00 AM".to_owned(),
        enabled: true,
        updated_at: 10,
        pending_fire_count: 0,
        overdue_since: None,
        approved_read_actions: vec!["gmail_fetch_emails".to_owned()],
        last_error: Some("OAuth token expired".to_owned()),
    };
    let mut h = mount_with(
        RoutineState { routines: vec![broken], fixed_ids: Vec::new() },
        |s: &RoutineState, _: &mut Cx<RoutineState>| {
            let (p, t, _) = kit();
            bot_routines_view(
                "Ops Bot",
                Some(&s.routines),
                false,
                None,
                Rc::new(|st: &mut RoutineState, action: BotRoutinesAction| {
                    if let BotRoutinesAction::FixWithAiden(id) = action {
                        st.fixed_ids.push(id);
                    }
                }),
                &p,
                &t,
            )
        },
    );
    assert!(all_text(&h).contains("OAuth token expired"));
    assert!(has_role_name(&h, "button", "Fix with Aiden"));
    assert!(h.click("routine-fix-r-broken"));
    h.settle();
    assert_eq!(h.state().fixed_ids, vec!["r-broken".to_owned()]);
}
