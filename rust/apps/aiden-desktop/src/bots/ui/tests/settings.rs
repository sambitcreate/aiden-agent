//! What a Bot's Settings keep while the person is elsewhere, and what deleting a Bot does meanwhile.

use super::*;

/// Planner's Settings and a second Bot, "bot-other".
fn settings() -> (tempfile::TempDir, Harness<App>, String) {
    let (dir, app) = configured_app();
    let other = aiden_bots::types::BotCreateInput::new("Editor", "Edits");
    let other = aiden_bots::application_service::CreateBotApplicationInput {
        audience_id: crate::bots::DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: Some("bot-other".to_owned()),
        bot: other,
        access: None,
        grant_full_web_search: false,
        preset_id: None,
        source: None,
    };
    app.services.bots.runtime.app_service.create_bot(other).expect("second bot");
    let planner = app.bots_ui.active_bot_id.clone().expect("open bot");
    let mut h = Harness::mount(
        app,
        |s, cx| {
            let path = s.route().path();
            rune::col().child(route_view(s, cx, &path)).children(overlays(s, cx))
        },
        (1280.0, 2400.0),
        true,
    );
    open(&mut h, &planner);
    (dir, h, planner)
}

fn open(h: &mut Harness<App>, bot_id: &str) {
    h.update(|s, _| {
        s.open_bot_route(bot_id);
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "settings".to_owned();
        s.sync();
    });
    wait_until(h, "the tools", |h| h.by_role("button", "Disable a tool").is_some());
}

fn act(h: &mut Harness<App>, action: BotAdvancedAction) {
    h.update(|s, _| handle_bot_advanced_action(s, action));
    h.settle();
}

fn waits(h: &Harness<App>) -> bool {
    h.by_role("region", "Unsaved changes").is_some()
}

/// "Your unsaved changes are back."
fn is_back(h: &Harness<App>) -> bool {
    h.by_key("ba-restored").is_some()
}

fn description(h: &Harness<App>, bot_id: &str) -> Option<String> {
    h.state().services.bots.get_bot(bot_id).expect("read").expect("the Bot").description
}

/// main: bot-advanced.tsx:550 `unsavedDrafts`: each Bot's unsaved settings wait for it until they are saved
/// or reverted
#[test]
fn each_bots_unsaved_settings_wait_for_it() {
    let (_dir, mut h, planner) = settings();
    act(&mut h, BotAdvancedAction::EditSubtitle("Plans the week".to_owned()));
    act(&mut h, BotAdvancedAction::PickTool(true));
    let option = h.by_role("option", "Run commands").expect("the tool");
    h.click_node(&option);
    h.settle();
    assert!(h.by_role("button", "Turn on Run commands").is_some());
    assert!(waits(&h));
    assert!(!is_back(&h), "they never left");

    open(&mut h, "bot-other");
    assert!(!waits(&h), "the other Bot has none");
    assert!(h.by_role("button", "Turn on Run commands").is_none());
    act(&mut h, BotAdvancedAction::EditSubtitle("Edits letters".to_owned()));

    open(&mut h, &planner);
    assert!(waits(&h) && is_back(&h), "{}", h.tree());
    assert_eq!(h.state().bots_ui.advanced.draft.description.as_deref(), Some("Plans the week"));
    assert!(h.by_role("button", "Turn on Run commands").is_some());
    act(&mut h, BotAdvancedAction::Save);
    wait_until(&mut h, "Saved", |h| !waits(h));
    assert_eq!(description(&h, &planner).as_deref(), Some("Plans the week"));
    assert_eq!(description(&h, "bot-other"), None);
    let access = h.state().services.bots.runtime.app_service.bot_access(&planner).expect("the access");
    assert!(!access.custom.expect("chosen access").shell_enabled);

    open(&mut h, "bot-other");
    assert!(waits(&h) && is_back(&h));
    act(&mut h, BotAdvancedAction::Revert);
    assert!(!waits(&h));
    open(&mut h, &planner);
    assert!(!waits(&h));
    open(&mut h, "bot-other");
    assert!(!waits(&h), "Revert forgets them");
}

/// Right after the launch the providers are not read yet.
#[test]
fn the_tools_come_by_themselves_once_the_providers_are_read() {
    let (_dir, app) = configured_app();
    let planner = app.bots_ui.active_bot_id.clone().expect("open bot");
    let providers = app.services.providers.all();
    app.services.providers.forget();
    let mut h = Harness::mount(app, |s, cx| route_view(s, cx, &s.route().path()), (1280.0, 2400.0), true);
    h.update(|s, _| {
        s.open_bot_route(&planner);
        s.bots_ui.panel_tab = "settings".to_owned();
        s.sync();
    });
    let missing = "The model and tools couldn’t be loaded";
    wait_until(&mut h, "the reason", |h| h.by_label(missing).is_some());
    h.update(|s, _| s.services.providers.set(providers));
    wait_until(&mut h, "the tools", |h| h.by_role("button", "Disable a tool").is_some());
    assert!(h.by_label(missing).is_none());
}

/// main: bot-advanced.tsx:613 `lastDailyLimit`
#[test]
fn notifications_come_back_with_the_limit_of_that_bot() {
    let (_dir, mut h, planner) = settings();
    let limit = |h: &Harness<App>| h.state().bots_ui.advanced.interruptions.daily_limit;
    h.update(|s, _| {
        let mut next = s.bots_ui.advanced.interruptions.clone();
        next.daily_limit = 7;
        save_interruptions(s, &next);
    });
    act(&mut h, BotAdvancedAction::ToggleNotifications(false));
    assert_eq!(limit(&h), 0);
    open(&mut h, "bot-other");
    act(&mut h, BotAdvancedAction::ToggleNotifications(false));
    open(&mut h, &planner);
    act(&mut h, BotAdvancedAction::ToggleNotifications(true));
    assert_eq!(limit(&h), 7);
}

/// main: bot-instructions-editor.tsx:56 `close` keeps what was typed, also when a card opened the editor
#[test]
fn text_typed_over_a_proposal_is_kept() {
    let (_dir, mut h, planner) = settings();
    h.update(|s, _| {
        crate::bots::instructions::open_proposed(s, &planner, "change-1".to_owned(), "Plan fish.".to_owned());
        let open = s.bots_ui.instructions.open.as_mut().expect("the editor");
        open.edit.text = "Plan fish on Fridays.".to_owned();
        s.bots_ui.instructions.close();
        crate::bots::instructions::open(s);
    });
    h.settle();
    let edit = h.state().bots_ui.instructions.open.clone().expect("the editor");
    assert_eq!(edit.edit.text, "Plan fish on Fridays.");
    assert!(edit.change_id.is_none());
    assert!(h.by_label("Your unsaved edit is back.").is_some());
}

/// main: bot-delete-dialog.tsx:40 `confirm`: the dialog rests while the Bot is deleted, and a person who
/// went to another page meanwhile stays there
#[test]
fn the_delete_dialog_rests_until_the_bot_is_gone() {
    let (_dir, mut h, planner) = settings();
    act(&mut h, BotAdvancedAction::DeleteBot);
    h.update(|s, _| {
        confirm_delete_bot(s);
        assert!(s.bots_ui.delete_confirm.as_ref().is_some_and(|confirm| confirm.busy), "the click answers at once");
        close_delete_dialog(s);
        assert!(s.bots_ui.delete_confirm.is_some(), "it can't be taken back");
        s.open_bot_route("bot-other");
        s.sync();
    });
    wait_until(&mut h, "the dialog closes", |h| h.state().bots_ui.delete_confirm.is_none());
    assert!(h.state().services.bots.get_bot(&planner).expect("lookup").is_none());
    assert_eq!(h.state().bots_ui.active_bot_id.as_deref(), Some("bot-other"));
    assert_eq!(h.state().route().path(), "/bots/bot-other");
}
