//! port-of: renderer/components/settings/telegram-settings.test.tsx

use aiden_feature_settings::fake::{FakeSettingsHost, FakeToast};
use aiden_feature_settings::shell::open_section;
use aiden_feature_settings::telegram::{
    ACTIVITY_SELECT_KEY, ADVANCED_TOGGLE_KEY, CONNECT_CANCEL_KEY, CONNECT_CONFIRM_KEY, CONNECT_KEY,
    DELETE_PROFILE_CONFIRM_KEY, DELETE_PROFILE_KEY, DISCONNECT_KEY, DRAFT_PREVIEWS_SWITCH_KEY, HOW_TO_CONNECT_KEY,
    MODEL_SELECT_KEY, PROFILE_CREATE_KEY, PROFILE_INPUT_KEY, PROFILE_SELECT_KEY, PROVIDER_SELECT_KEY,
    RENDERING_SELECT_KEY, RESET_PAIRING_CANCEL_KEY, RESET_PAIRING_CONFIRM_KEY, RESET_PAIRING_KEY, THINKING_SELECT_KEY,
    THREADED_MODE_SWITCH_KEY, TOKEN_ACTION_KEY, TOKEN_INPUT_KEY, TelegramAction, TelegramExperience,
    TelegramProfileSummary, TelegramProviderView, TelegramSettingsStatus, VOICE_SELECT_KEY, WORKSPACE_SELECT_KEY,
    telegram_status_poll_interval,
};
use aiden_json::json;
use aiden_rune_test::Harness;
use aiden_settings_core::{SectionSet, SettingsSection};
use aiden_telegram::service_core::TelegramDiagnosticEvent;
use aiden_telegram::types::{TelegramActivityLevel, TelegramRenderingMode, TelegramVoiceMode, TelegramWorkspaceRef};

use crate::{has_text, mount_shell, states, text_under, texts};

fn base_status() -> TelegramSettingsStatus {
    TelegramSettingsStatus { has_token: true, ..Default::default() }
}

/// On and connected, owned by account 7.
fn connected() -> TelegramSettingsStatus {
    TelegramSettingsStatus { enabled: true, polling: true, allowed_user_id: Some(7), ..base_status() }
}

/// On, but another process owns the bot.
fn failed_to_poll() -> TelegramSettingsStatus {
    TelegramSettingsStatus { enabled: true, last_error: Some("Another process owns this bot.".into()), ..base_status() }
}

fn mount_tg(
    status: TelegramSettingsStatus,
    configure: impl FnOnce(&mut FakeSettingsHost),
) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Telegram);
    host.capabilities.ported = SectionSet::ALL;
    host.telegram_service = status.clone();
    host.telegram_status = Some(status);
    configure(&mut host);
    let mut h = mount_shell(host);
    // Tall enough to show the page whole.
    h.set_viewport((1280.0, 2400.0), 1.0);
    h.settle();
    h
}

fn click(h: &mut Harness<FakeSettingsHost>, key: &str) {
    assert!(h.click(key), "{key} is on screen");
    h.settle();
}

/// Opens the dropdown at `key` and picks `id`.
fn pick(h: &mut Harness<FakeSettingsHost>, key: &str, id: &str) {
    click(h, key);
    click(h, &format!("{key}-menu-{id}"));
}

/// What the dropdown at `key` shows.
fn shown(h: &Harness<FakeSettingsHost>, key: &str) -> String {
    text_under(h, &h.by_key(key).expect("dropdown on screen"))
}

/// The labels of the dropdown's options.
fn options(h: &mut Harness<FakeSettingsHost>, key: &str) -> Vec<String> {
    click(h, key);
    let labels = h.all_by_role("menuitemradio").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect();
    h.press("Escape");
    h.settle();
    labels
}

fn type_into(h: &mut Harness<FakeSettingsHost>, key: &str, value: &str) {
    h.focus(key);
    h.type_text(value);
    h.settle();
}

fn is_disabled(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    assert!(h.by_key(key).is_some(), "{key} is on screen");
    states(h, key).iter().any(|s| s == "disabled")
}

fn finish(h: &mut Harness<FakeSettingsHost>) {
    h.update(|s, _| {
        s.telegram_finish();
    });
    h.settle();
}

fn success(message: &str) -> FakeToast {
    FakeToast::Success(message.into())
}

/// ts: a bridge that is on but failed to poll can still be turned off
#[test]
fn bridge_that_is_on_but_failed_to_poll_can_still_be_turned_off() {
    let mut h = mount_tg(failed_to_poll(), |_| {});
    assert!(!is_disabled(&h, DISCONNECT_KEY));
    click(&mut h, DISCONNECT_KEY);
    assert!(!h.state().telegram_service.enabled);
    assert_eq!(h.state().toasts, [success("Telegram turned off.")]);
}

/// ts: Connect and Disconnect both wait while the bridge is turning off
#[test]
fn connect_and_disconnect_both_wait_while_bridge_is_turning_off() {
    let mut h = mount_tg(failed_to_poll(), |host| {
        host.telegram_hold = true;
        host.telegram_error = Some("Still stopping.".into());
    });
    assert!(!is_disabled(&h, DISCONNECT_KEY));

    click(&mut h, DISCONNECT_KEY);
    assert!(is_disabled(&h, DISCONNECT_KEY));
    assert!(is_disabled(&h, CONNECT_KEY));

    finish(&mut h);
    assert!(!is_disabled(&h, DISCONNECT_KEY));
    assert!(!is_disabled(&h, CONNECT_KEY));
}

/// ts: a Disconnect that fails leaves the button ready to try again
#[test]
fn disconnect_that_fails_leaves_button_ready_to_try_again() {
    let mut h = mount_tg(connected(), |host| {
        host.telegram_error = Some("Couldn’t save the Telegram setting.".into());
    });
    assert!(!is_disabled(&h, DISCONNECT_KEY));
    click(&mut h, DISCONNECT_KEY);

    assert_eq!(h.state().telegram_actions, [TelegramAction::SetEnabled(false)]);
    assert!(!is_disabled(&h, DISCONNECT_KEY));
    assert_eq!(h.state().errors(), ["Couldn’t save the Telegram setting."]);
}

/// ts: removing the token rereads the bridge when the removal reports a failure
#[test]
fn removing_token_rereads_bridge_when_removal_reports_failure() {
    let mut h = mount_tg(connected(), |host| {
        host.telegram_error = Some("Telegram is off, but its running turn did not stop in time.".into());
        host.telegram_failed_removal_clears_bridge = true;
    });
    assert!(h.by_role("button", "Remove").is_some());
    assert!(!is_disabled(&h, TOKEN_ACTION_KEY));
    assert!(!has_text(&h, "Save your bot token in section 1 to connect."));

    click(&mut h, TOKEN_ACTION_KEY);

    assert_eq!(h.state().telegram_actions, [TelegramAction::SetKey(String::new())]);
    // The token is gone, so the page must show that rather than the state from before the click.
    assert!(has_text(&h, "Save your bot token in section 1 to connect."));
    assert!(h.by_key(CONNECT_KEY).is_none());
    assert_eq!(h.state().errors(), ["Telegram is off, but its running turn did not stop in time."]);
}

/// ts: settings watch a bridge only while it is running and still has something to report
#[test]
fn settings_watch_bridge_only_while_running_and_has_something_to_report() {
    let running = TelegramSettingsStatus { enabled: true, polling: true, ..Default::default() };
    let watching = |status: TelegramSettingsStatus| telegram_status_poll_interval(Some(&status)).is_some();

    let named = TelegramSettingsStatus { bot_username: Some("aiden_bot".into()), ..running.clone() };
    assert!(watching(named.clone()), "waiting for /start");
    let paired = TelegramSettingsStatus { allowed_user_id: Some(7), ..running.clone() };
    assert!(watching(paired), "paired, but the bot hasn’t answered yet");
    assert!(!watching(TelegramSettingsStatus { allowed_user_id: Some(7), ..named }), "connected");
    let failed =
        TelegramSettingsStatus { polling: false, last_error: Some("401: Unauthorized".into()), ..running.clone() };
    assert!(!watching(failed), "failed and stopped");
    assert!(!watching(TelegramSettingsStatus { enabled: false, polling: false, ..running }), "off");
    assert!(telegram_status_poll_interval(None).is_none(), "not loaded");
}

/// ts: a bridge that is off has nothing to disconnect
#[test]
fn bridge_that_is_off_has_nothing_to_disconnect() {
    let h = mount_tg(base_status(), |_| {});
    assert!(is_disabled(&h, DISCONNECT_KEY));
}

/// ts: Connect and Disconnect are the only way to turn the bridge on and off
#[test]
fn connect_and_disconnect_are_only_way_to_turn_bridge_on_and_off() {
    let mut h = mount_tg(base_status(), |_| {});
    assert!(h.by_role("button", "Connect").is_some());
    assert!(h.by_role("button", "Disconnect").is_some());
    assert!(h.by_role("switch", "Live answer drafts").is_none());
    click(&mut h, ADVANCED_TOGGLE_KEY);
    assert!(h.by_role("switch", "Live answer drafts").is_some());
    assert!(h.by_role("switch", "Private-chat threads").is_some());
    for switch in h.all_by_role("switch") {
        let name = switch.name().unwrap_or_default().to_lowercase();
        assert!(!name.contains("enable") && !name.contains("telegram"), "unexpected switch {name}");
    }
}

/// ts: connection steps stay open until a token is saved
#[test]
fn connection_steps_stay_open_until_token_is_saved() {
    let h = mount_tg(TelegramSettingsStatus::default(), |_| {});
    assert!(has_text(&h, "Copy the bot token"));

    let mut h = mount_tg(base_status(), |_| {});
    assert!(h.by_role("button", "How to connect").is_some());
    assert!(!has_text(&h, "Copy the bot token"));
    click(&mut h, HOW_TO_CONNECT_KEY);
    assert!(has_text(&h, "Copy the bot token"));
}

/// ts: saving a token folds the connection steps away
#[test]
fn saving_token_folds_connection_steps_away() {
    let mut h = mount_tg(TelegramSettingsStatus::default(), |_| {});
    assert!(has_text(&h, "Copy the bot token"));
    type_into(&mut h, TOKEN_INPUT_KEY, " 123:abc ");
    assert!(h.by_role("button", "Save").is_some());
    click(&mut h, TOKEN_ACTION_KEY);

    assert_eq!(h.state().telegram_actions, [TelegramAction::SetKey("123:abc".into())]);
    assert!(!has_text(&h, "Copy the bot token"));
    assert!(h.by_role("button", "How to connect").is_some());
    assert_eq!(h.state().toasts, [success("Telegram bot token saved.")]);
    assert_eq!(h.state().ui.telegram.token_input.text, "");
}

/// ts: the unattended-authority notice shows without opening anything
#[test]
fn unattended_authority_notice_shows_without_opening_anything() {
    for has_token in [true, false] {
        let h = mount_tg(TelegramSettingsStatus { has_token, ..Default::default() }, |_| {});
        assert!(has_text(&h, "full unattended authority"));
    }
}

/// ts: setup with no folder workspaces points at the sidebar
#[test]
fn setup_with_no_folder_workspaces_points_at_sidebar() {
    let h = mount_tg(TelegramSettingsStatus::default(), |_| {});
    assert!(has_text(&h, "Add a folder workspace from the sidebar"));
}

/// ts: Reset pairing asks first, says who claims the bot next, and clears the owner only on confirm
#[test]
fn reset_pairing_asks_first_and_clears_owner_only_on_confirm() {
    let mut h = mount_tg(connected(), |_| {});

    click(&mut h, RESET_PAIRING_KEY);
    let dialog = h.by_role("alertdialog", "Reset Telegram pairing?").expect("the confirmation");
    assert!(text_under(&h, &dialog).contains("next person to message your bot becomes its owner"));
    click(&mut h, RESET_PAIRING_CANCEL_KEY);
    assert!(h.by_role("alertdialog", "Reset Telegram pairing?").is_none());
    assert_eq!(h.state().telegram_actions, []);
    assert!(has_text(&h, "User ID: 7"));
    assert_eq!(h.focused().as_deref(), Some(RESET_PAIRING_KEY));

    click(&mut h, RESET_PAIRING_KEY);
    h.update(|s, _| s.telegram_hold = true);
    click(&mut h, RESET_PAIRING_CONFIRM_KEY);
    // The confirmation stays, busy, until the owner is gone.
    assert!(h.by_role("alertdialog", "Reset Telegram pairing?").is_some());
    assert!(is_disabled(&h, RESET_PAIRING_CONFIRM_KEY));
    h.update(|s, tx| {
        if let Some(key) = s.telegram_finish() {
            tx.return_focus(key, false);
        }
    });
    h.settle();
    assert_eq!(h.state().toasts, [success("Pairing reset. The next person to message your bot becomes its owner.")]);
    assert_eq!(h.state().telegram_actions, [TelegramAction::ResetPairing]);
    assert!(h.by_role("alertdialog", "Reset Telegram pairing?").is_none());
    assert!(!has_text(&h, "User ID: 7"));
    // The Reset pairing button is gone, so focus lands on Disconnect rather than the page.
    assert_eq!(h.focused().as_deref(), Some(DISCONNECT_KEY));
}

/// ts: a Reset pairing that fails says why and keeps the owner
#[test]
fn reset_pairing_that_fails_says_why_and_keeps_owner() {
    let mut h = mount_tg(connected(), |host| {
        host.telegram_error = Some("Couldn’t save the Telegram owner.".into());
    });
    click(&mut h, RESET_PAIRING_KEY);
    assert!(h.by_role("alertdialog", "Reset Telegram pairing?").is_some());
    click(&mut h, RESET_PAIRING_CONFIRM_KEY);
    assert_eq!(h.state().errors(), ["Couldn’t save the Telegram owner."]);
    assert!(has_text(&h, "User ID: 7"));
    // Still there to try again.
    assert!(h.by_role("alertdialog", "Reset Telegram pairing?").is_some());
    assert!(!is_disabled(&h, RESET_PAIRING_CONFIRM_KEY));
}

fn work_profile() -> TelegramSettingsStatus {
    let profile =
        |name: &str, polling| TelegramProfileSummary { name: name.into(), has_token: true, polling, queued_count: 0 };
    TelegramSettingsStatus {
        active_profile: "work".into(),
        profiles: vec![profile("default", true), profile("work", false)],
        ..base_status()
    }
}

/// ts: deleting a profile that fails to delete says why
#[test]
fn deleting_profile_that_fails_says_why() {
    let mut h = mount_tg(work_profile(), |host| {
        host.telegram_error = Some("The work profile is still connected.".into());
    });
    click(&mut h, ADVANCED_TOGGLE_KEY);
    click(&mut h, DELETE_PROFILE_KEY);
    assert!(h.by_role("alertdialog", "Delete Telegram profile “work”?").is_some());
    assert!(h.by_role("button", "Delete profile").is_some());
    click(&mut h, DELETE_PROFILE_CONFIRM_KEY);
    assert_eq!(h.state().telegram_actions, [TelegramAction::DeleteProfile("work".into())]);
    // Only the failure is reported: no “profile work deleted”.
    assert_eq!(h.state().toasts, [FakeToast::Error("The work profile is still connected.".into())]);
}

// ---- What the TypeScript file leaves to the component ----

fn provider(id: &str, label: &str, models: &[&str]) -> TelegramProviderView {
    TelegramProviderView {
        id: id.into(),
        label: label.into(),
        default_model: None,
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        has_key: true,
        needs_key: true,
    }
}

fn with_providers(host: &mut FakeSettingsHost) {
    host.telegram_providers = vec![
        TelegramProviderView { default_model: Some("b".into()), ..provider("one", "One", &["a", "b"]) },
        TelegramProviderView { default_model: Some("gone".into()), ..provider("two", "Two", &["gone", "c", "d"]) },
        TelegramProviderView { has_key: false, ..provider("keyless", "Keyless", &["x"]) },
        TelegramProviderView { has_key: false, needs_key: false, ..provider("local", "Local", &["x"]) },
        provider("empty", "Empty", &[]),
        provider("dark", "Dark", &["x"]),
        provider("antigravity", "Google Antigravity", &["x"]),
    ];
    let mut stored = host.stored.clone().unwrap_or_default();
    stored.insert("hiddenModelsByProvider", json!({ "two": ["gone"], "dark": ["*"] }));
    host.set_stored(stored);
}

/// rust-only: Connect reviews what the bot will use and only enables on confirm
#[test]
fn connect_reviews_model_and_access_first() {
    let status =
        TelegramSettingsStatus { provider_id: Some("one".into()), workspace_id: Some("w".into()), ..base_status() };
    let mut h = mount_tg(status, |host| {
        with_providers(host);
        host.telegram_workspaces =
            vec![TelegramWorkspaceRef { id: "w".into(), name: "Site".into(), folder_path: Some("/code/site".into()) }];
    });
    click(&mut h, CONNECT_KEY);
    let dialog = h.by_role("dialog", "Connect Telegram?").expect("the review");
    let review = text_under(&h, &dialog);
    for part in ["One · b", "Site — /code/site", "they can edit files and run commands without asking"] {
        assert!(review.contains(part), "{part} in {review}");
    }
    click(&mut h, CONNECT_CANCEL_KEY);
    assert!(h.by_role("dialog", "Connect Telegram?").is_none());
    assert_eq!(h.state().telegram_actions, []);

    click(&mut h, CONNECT_KEY);
    h.update(|s, _| s.telegram_hold = true);
    click(&mut h, CONNECT_CONFIRM_KEY);
    assert!(is_disabled(&h, CONNECT_CONFIRM_KEY));
    h.press("Escape");
    h.settle();
    assert!(h.by_role("dialog", "Connect Telegram?").is_some(), "a running connect can't be dismissed");
    finish(&mut h);
    assert!(h.by_role("dialog", "Connect Telegram?").is_none());
    assert_eq!(h.state().telegram_actions, [TelegramAction::SetEnabled(true)]);
    assert_eq!(h.state().toasts, [success("Telegram enabled. Check its connection status below.")]);
    assert!(has_text(&h, "Pair your Telegram account"));
}

/// rust-only: a Connect that fails keeps the review open with the reason, until the next try
#[test]
fn connect_that_fails_says_why_in_the_review_and_on_the_page() {
    let mut h = mount_tg(base_status(), |host| host.telegram_error = Some("401: Unauthorized".into()));
    click(&mut h, CONNECT_KEY);
    click(&mut h, CONNECT_CONFIRM_KEY);
    assert!(h.by_role("dialog", "Connect Telegram?").is_some());
    assert!(!is_disabled(&h, CONNECT_CONFIRM_KEY));
    assert_eq!(texts(&h).iter().filter(|t| *t == "401: Unauthorized").count(), 2);
    assert_eq!(h.state().errors(), ["401: Unauthorized"]);
    click(&mut h, CONNECT_CANCEL_KEY);
    assert!(has_text(&h, "401: Unauthorized"));
    click(&mut h, CONNECT_KEY);
    assert!(!has_text(&h, "401: Unauthorized"));
}

/// rust-only: the token is masked on screen, hidden from accessibility and Debug, and dropped on leaving
#[test]
fn typed_token_never_shows_and_goes_with_the_page() {
    let mut h = mount_tg(base_status(), |_| {});
    type_into(&mut h, TOKEN_INPUT_KEY, "123:secret");
    assert_eq!(h.state().ui.telegram.token_input.text, "123:secret");
    assert!(h.by_role("button", "Replace").is_some());
    assert!(!has_text(&h, "secret"));
    assert!(!h.a11y().to_string().contains("secret"));
    assert!(!format!("{:?}", h.state().ui).contains("secret"));
    assert_eq!(format!("{:?}", TelegramAction::SetKey("123:secret".into())), "SetKey([redacted])");

    h.update(|s, tx| open_section(s, SettingsSection::Appearance, tx));
    h.settle();
    assert_eq!(h.state().ui.telegram.token_input.text, "");
}

/// rust-only: only providers a turn can use are offered, and picking one saves a visible model
#[test]
fn provider_choice_offers_usable_providers_and_saves_a_visible_model() {
    let mut h = mount_tg(base_status(), with_providers);
    assert_eq!(shown(&h, PROVIDER_SELECT_KEY), "Choose a provider…");
    assert!(h.by_key(MODEL_SELECT_KEY).is_none());
    assert_eq!(options(&mut h, PROVIDER_SELECT_KEY), ["One", "Two", "Local"]);

    pick(&mut h, PROVIDER_SELECT_KEY, "two");
    // Two's default model is hidden, so its first visible model is used.
    let set = |provider_id: &str, model: &str| TelegramAction::SetProvider {
        provider_id: provider_id.into(),
        model: model.into(),
    };
    assert_eq!(h.state().telegram_actions, [set("two", "c")]);
    assert_eq!(shown(&h, MODEL_SELECT_KEY), "c");
    assert_eq!(options(&mut h, MODEL_SELECT_KEY), ["c", "d"]);
    pick(&mut h, PROVIDER_SELECT_KEY, "one");
    pick(&mut h, MODEL_SELECT_KEY, "a");
    // Picking what is already chosen saves nothing.
    pick(&mut h, MODEL_SELECT_KEY, "a");
    assert_eq!(h.state().telegram_actions, [set("two", "c"), set("one", "b"), set("one", "a")]);
    assert_eq!(h.state().toasts, vec![success("Telegram provider saved."); 3]);
}

/// rust-only: a saved model that Provider Settings hides stays visible as hidden
#[test]
fn hidden_saved_model_is_named_as_hidden() {
    let saved = |provider_id: &str, model: &str| TelegramSettingsStatus {
        provider_id: Some(provider_id.into()),
        model: Some(model.into()),
        ..base_status()
    };
    let mut h = mount_tg(saved("two", "gone"), with_providers);
    assert_eq!(shown(&h, MODEL_SELECT_KEY), "gone · Hidden");
    assert_eq!(options(&mut h, MODEL_SELECT_KEY), ["c", "d"]);

    // With every model hidden there is nothing to pick, but the saved provider is still listed.
    let mut h = mount_tg(saved("dark", "x"), with_providers);
    assert!(h.by_key(MODEL_SELECT_KEY).is_none());
    assert!(has_text(&h, "x is hidden. Show a model in Provider Settings before changing this bot's model."));
    assert!(options(&mut h, PROVIDER_SELECT_KEY).contains(&"Dark".to_owned()));
}

/// rust-only: without a usable provider the page says where to add one
#[test]
fn no_usable_provider_points_at_provider_settings() {
    let h = mount_tg(base_status(), |_| {});
    assert!(h.by_key(PROVIDER_SELECT_KEY).is_none());
    assert!(has_text(&h, "No providers configured. Go to Settings → Providers to add one."));
}

/// rust-only: the workspace scope saves, clears, and keeps naming a workspace that is gone
#[test]
fn workspace_scope_saves_clears_and_reports_failure() {
    let folder = |id: &str, name: &str, path: Option<&str>| TelegramWorkspaceRef {
        id: id.into(),
        name: name.into(),
        folder_path: path.map(str::to_owned),
    };
    let mut h = mount_tg(TelegramSettingsStatus { workspace_id: Some("removed".into()), ..base_status() }, |host| {
        host.telegram_workspaces = vec![folder("w", "Site", Some("/code/site")), folder("n", "Notes", None)];
    });
    assert_eq!(shown(&h, WORKSPACE_SELECT_KEY), "Selected workspace is unavailable");
    assert!(!has_text(&h, "Add a folder workspace from the sidebar"));
    click(&mut h, WORKSPACE_SELECT_KEY);
    assert!(is_disabled(&h, &format!("{WORKSPACE_SELECT_KEY}-menu-removed")));
    click(&mut h, &format!("{WORKSPACE_SELECT_KEY}-menu-w"));
    assert_eq!(shown(&h, WORKSPACE_SELECT_KEY), "Site — /code/site");
    pick(&mut h, WORKSPACE_SELECT_KEY, "__none__");
    assert_eq!(shown(&h, WORKSPACE_SELECT_KEY), "Assistant-only mode");
    assert_eq!(
        h.state().telegram_actions,
        [TelegramAction::SetWorkspace(Some("w".into())), TelegramAction::SetWorkspace(None)]
    );
    assert_eq!(
        h.state().toasts,
        [success("Telegram workspace scope saved."), success("Telegram workspace scope cleared.")]
    );

    h.update(|s, _| s.telegram_error = Some("That folder is gone.".into()));
    pick(&mut h, WORKSPACE_SELECT_KEY, "w");
    assert_eq!(shown(&h, WORKSPACE_SELECT_KEY), "Assistant-only mode");
    assert_eq!(h.state().errors(), ["That folder is gone."]);
}

/// rust-only: each advanced control saves its own field with the others unchanged
#[test]
fn advanced_controls_save_one_field_and_keep_the_rest() {
    let mut h = mount_tg(base_status(), |_| {});
    click(&mut h, ADVANCED_TOGGLE_KEY);
    assert_eq!(shown(&h, THINKING_SELECT_KEY), "medium");
    assert_eq!(options(&mut h, THINKING_SELECT_KEY), ["off", "low", "medium", "high", "xhigh", "max"]);
    pick(&mut h, THINKING_SELECT_KEY, "high");
    click(&mut h, DRAFT_PREVIEWS_SWITCH_KEY);
    pick(&mut h, RENDERING_SELECT_KEY, "html");
    pick(&mut h, VOICE_SELECT_KEY, "mirror");
    click(&mut h, THREADED_MODE_SWITCH_KEY);
    pick(&mut h, ACTIVITY_SELECT_KEY, "verbose");

    let mut want = TelegramExperience {
        thinking_level: "high".into(),
        draft_previews: false,
        activity: TelegramActivityLevel::Quiet,
        rendering: TelegramRenderingMode::Rich,
        voice_mode: TelegramVoiceMode::Hidden,
        threaded_mode: false,
    };
    let mut saves = vec![want.clone()];
    want.draft_previews = true;
    saves.push(want.clone());
    want.rendering = TelegramRenderingMode::Html;
    saves.push(want.clone());
    want.voice_mode = TelegramVoiceMode::Mirror;
    saves.push(want.clone());
    want.threaded_mode = true;
    saves.push(want.clone());
    want.activity = TelegramActivityLevel::Verbose;
    saves.push(want);
    let saves: Vec<TelegramAction> = saves.into_iter().map(TelegramAction::SetExperience).collect();
    assert_eq!(h.state().telegram_actions, saves);
    assert_eq!(shown(&h, VOICE_SELECT_KEY), "Mirror voice input");
    assert_eq!(shown(&h, ACTIVITY_SELECT_KEY), "Thinking and tools");

    h.update(|s, _| s.telegram_error = Some("Couldn’t save Telegram controls.".into()));
    click(&mut h, THREADED_MODE_SWITCH_KEY);
    assert_eq!(h.state().errors(), ["Couldn’t save Telegram controls."]);
    assert!(states(&h, THREADED_MODE_SWITCH_KEY).iter().any(|s| s == "checked"));
}

/// rust-only: profiles are added in lower case, switched, and deleted
#[test]
fn profiles_are_created_switched_and_deleted() {
    let mut status = work_profile();
    status.active_profile = "default".into();
    let mut h = mount_tg(status, |_| {});
    click(&mut h, ADVANCED_TOGGLE_KEY);
    assert!(h.by_key(DELETE_PROFILE_KEY).is_none(), "the default profile stays");
    assert_eq!(shown(&h, PROFILE_SELECT_KEY), "default · connected");
    assert!(is_disabled(&h, PROFILE_CREATE_KEY));
    type_into(&mut h, PROFILE_INPUT_KEY, " Home ");
    click(&mut h, PROFILE_CREATE_KEY);
    assert_eq!(h.state().ui.telegram.profile_input.text, "");

    // Switching drops a token typed for the other bot.
    type_into(&mut h, TOKEN_INPUT_KEY, "123:abc");
    pick(&mut h, PROFILE_SELECT_KEY, "work");
    assert_eq!(h.state().ui.telegram.token_input.text, "");
    click(&mut h, DELETE_PROFILE_KEY);
    click(&mut h, DELETE_PROFILE_CONFIRM_KEY);
    assert_eq!(shown(&h, PROFILE_SELECT_KEY), "default · connected");
    assert_eq!(
        h.state().telegram_actions,
        [
            TelegramAction::CreateProfile("home".into()),
            TelegramAction::SelectProfile("work".into()),
            TelegramAction::DeleteProfile("work".into()),
        ]
    );
    assert_eq!(
        h.state().toasts,
        [success("Telegram profile home created."), success("Telegram profile work deleted.")]
    );
}

/// rust-only: the connection reports its error, its queue, and the five newest diagnostics
#[test]
fn connection_state_and_diagnostics_show() {
    let status = TelegramSettingsStatus {
        queued_count: 3,
        recent_diagnostics: (1..=6)
            .map(|at| TelegramDiagnosticEvent { at, level: "warning".into(), message: format!("event {at}") })
            .collect(),
        ..failed_to_poll()
    };
    let mut h = mount_tg(status, |_| {});
    for copy in ["Needs attention", "3 queued", "Last error", "Another process owns this bot."] {
        assert!(has_text(&h, copy), "{copy}");
    }
    click(&mut h, ADVANCED_TOGGLE_KEY);
    let events: Vec<String> = texts(&h).into_iter().filter(|t| t.starts_with("[warning]")).collect();
    let newest: Vec<String> = (2..=6).rev().map(|at| format!("[warning] event {at}")).collect();
    assert_eq!(events, newest);

    let h = mount_tg(connected(), |_| {});
    assert!(has_text(&h, "Connected"));
    assert!(!has_text(&h, "queued"));
}

/// rust-only: until the first read the page shows its form without the setup steps
#[test]
fn page_shows_its_form_before_the_first_read() {
    let h = mount_tg(base_status(), |host| host.telegram_status = None);
    assert!(h.by_key(TOKEN_INPUT_KEY).is_some());
    assert!(h.by_key(HOW_TO_CONNECT_KEY).is_none());
    assert!(has_text(&h, "Save your bot token in section 1 to connect."));
}
