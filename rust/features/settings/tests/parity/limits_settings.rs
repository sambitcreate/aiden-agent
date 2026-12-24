//! port-of: renderer/components/settings/limits-settings.test.tsx

use aiden_core::Platform;
use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::limits::{
    BUDGETS_KEY, CACHE_HOUR_KEY, CACHE_WARMING_KEY, LimitsProviderView, finish_save, page,
};
use aiden_json::Value;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};
use serde_json::json;

use crate::{has_text, states, text_under, texts};

fn metered_provider() -> LimitsProviderView {
    LimitsProviderView {
        id: "openai".into(),
        base_url: Some("https://api.openai.com/v1".into()),
        deployment: None,
        has_key: true,
        credential_type: Some("api_key".into()),
        models: vec!["fast".into()],
    }
}

fn anthropic_provider() -> LimitsProviderView {
    LimitsProviderView {
        id: "anthropic".into(),
        base_url: Some("https://api.anthropic.com".into()),
        deployment: None,
        has_key: true,
        credential_type: Some("api_key".into()),
        models: vec!["claude".into()],
    }
}

fn mount_limits(host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(page(s, &look))
    }
    Harness::mount(host, view, (900.0, 2600.0), false)
}

fn base_host(settings: serde_json::Value) -> FakeSettingsHost {
    let mut host = FakeSettingsHost::new(SettingsSection::Limits).with_settings(&Value::from(settings));
    host.limits_providers = Some(vec![metered_provider()]);
    host
}

fn saves(h: &Harness<FakeSettingsHost>) -> Vec<serde_json::Value> {
    h.state().settings_saves.iter().map(|v| serde_json::to_value(v).expect("json")).collect()
}

fn is_checked(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}

fn is_disabled(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "disabled")
}

fn choose_option(h: &mut Harness<FakeSettingsHost>, trigger_name: &str, option_name: &str) {
    let trigger = h.by_role("combobox", trigger_name).unwrap_or_else(|| panic!("missing combobox {trigger_name}"));
    assert!(h.click(trigger.key()));
    h.settle();
    let opt = h
        .all_by_role("option")
        .into_iter()
        .find(|n| n.name() == Some(option_name))
        .unwrap_or_else(|| panic!("missing menu option {option_name}"));
    assert!(h.click(opt.key()));
    h.settle();
}

fn combobox_text(h: &Harness<FakeSettingsHost>, trigger_name: &str) -> String {
    let trigger = h.by_role("combobox", trigger_name).unwrap_or_else(|| panic!("missing combobox {trigger_name}"));
    text_under(h, &trigger)
}

/// Mounts `LimitsSettings` with hidden test buttons to finish or fail held saves at index 0..3.
fn mount_with_held_controls(mut host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    host.hold_limits_saves = true;
    fn settle_idx(s: &mut FakeSettingsHost, idx: usize, ok: bool) {
        let (patch, lane) = s.held_limits_saves[idx].clone();
        let res = if ok { s.save_settings(&patch) } else { Err("disk full".into()) };
        finish_save(s, lane, res);
    }
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        let mut root = col().w_full().fill(look.p.window_base).padding(24.0).child(page(s, &look));
        for i in 0..4 {
            root = root
                .child(rune::el().key(format!("test-finish-{i}")).size(1.0, 1.0).on_press(
                    move |s: &mut FakeSettingsHost| {
                        settle_idx(s, i, true);
                    },
                ))
                .child(rune::el().key(format!("test-fail-{i}")).size(1.0, 1.0).on_press(
                    move |s: &mut FakeSettingsHost| {
                        settle_idx(s, i, false);
                    },
                ));
        }
        root
    }
    Harness::mount(host, view, (900.0, 2600.0), false)
}

fn vcc_radio_key(h: &Harness<FakeSettingsHost>) -> String {
    h.all_by_role("radio")
        .into_iter()
        .find(|n| n.key().ends_with("-vcc") || n.name().is_some_and(|name| name.contains("pi-vcc Compaction")))
        .expect("vcc radio")
        .key()
        .to_owned()
}

fn finish_held(h: &mut Harness<FakeSettingsHost>, idx: usize) {
    assert!(h.click(&format!("test-finish-{idx}")));
    h.settle();
}

fn fail_held(h: &mut Harness<FakeSettingsHost>, idx: usize) {
    assert!(h.click(&format!("test-fail-{idx}")));
    h.settle();
}

/// ts: the page leads with context settings, then usage and spending limits
#[test]
fn the_page_leads_with_context_settings_then_usage_and_spending_limits() {
    let h = mount_limits(base_host(json!({})));
    assert!(h.by_role("radiogroup", "Automatic compaction engine").is_some());
    let titles = [
        "Automatic compaction",
        "Prompt cache",
        "Cache lifetime",
        "Model compaction budgets",
        "Usage limits",
        "Spending limits",
    ];
    let body = texts(&h).join("\n");
    let positions: Vec<usize> =
        titles.iter().map(|t| body.find(t).unwrap_or_else(|| panic!("missing group {t}"))).collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(positions, sorted);
}

/// ts: spending limits wait for a provider that bills by the request; a sign-in or a model on this Mac costs nothing
#[test]
fn spending_limits_wait_for_a_provider_that_bills_by_the_request_a_sign_in_or_a_model_on_this_mac_costs_nothing() {
    let mut host = base_host(json!({}));
    host.limits_providers = Some(vec![
        LimitsProviderView {
            id: "ollama".into(),
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            deployment: None,
            has_key: true,
            credential_type: None,
            models: vec!["llama".into()],
        },
        LimitsProviderView {
            id: "anthropic".into(),
            base_url: Some("https://api.anthropic.com".into()),
            deployment: None,
            has_key: true,
            credential_type: Some("oauth".into()),
            models: vec!["claude".into()],
        },
        LimitsProviderView {
            id: "groq".into(),
            base_url: Some("https://api.groq.com/openai/v1".into()),
            deployment: None,
            has_key: false,
            credential_type: None,
            models: vec!["fast".into()],
        },
    ]);
    let h = mount_limits(host);
    assert!(has_text(&h, "Nothing here costs money yet"));
    assert!(has_text(&h, "models on this Mac are $0"));
    assert!(h.by_role("combobox", "Spending limit for each chat").is_none());
}

/// ts: on Linux the no-cost note names the computer, not a Mac
#[test]
fn on_linux_the_no_cost_note_names_the_computer_not_a_mac() {
    let mut host = base_host(json!({}));
    host.platform = Platform::Linux;
    host.limits_providers = Some(vec![LimitsProviderView {
        id: "ollama".into(),
        base_url: Some("http://127.0.0.1:11434/v1".into()),
        deployment: None,
        has_key: true,
        credential_type: None,
        models: vec!["llama".into()],
    }]);
    let h = mount_limits(host);
    assert!(has_text(&h, "models on this computer are $0"));
    let has_mac = texts(&h).join(" ").split(|c: char| !c.is_alphanumeric()).any(|w| w == "Mac");
    assert!(!has_mac, "no text names a Mac");
}

/// ts: a limit already set stays in reach even with no paid provider, so it can be changed or cleared
#[test]
fn a_limit_already_set_stays_in_reach_even_with_no_paid_provider_so_it_can_be_changed_or_cleared() {
    let mut host = base_host(json!({ "spendingLimits": { "botMonthUsd": 10 } }));
    host.limits_providers = Some(Vec::new());
    let h = mount_limits(host);
    assert!(h.by_role("combobox", "Spending limit for each Bot per month").is_some());
    assert!(!has_text(&h, "Nothing here costs money yet"));
}

/// ts: the page says what compaction may send to the chat model
#[test]
fn the_page_says_what_compaction_may_send_to_the_chat_model() {
    let h = mount_limits(base_host(json!({})));
    assert!(has_text(&h, "may be sent to your chat model"));
}

/// ts: the one-time compaction commands sit in the group's hint
#[test]
fn the_one_time_compaction_commands_sit_in_the_group_s_hint() {
    let mut h = mount_limits(base_host(json!({})));
    let btn = h.by_role("button", "About automatic compaction").expect("hint trigger");
    assert!(h.click(btn.key()));
    h.settle();
    let tip = h.all_by_role("tooltip").into_iter().next().expect("tooltip");
    assert!(text_under(&h, &tip).contains("/compact-LLM or /compact-VCC"));
}

/// ts: a group hint explains itself without renaming its heading
#[test]
fn a_group_hint_explains_itself_without_renaming_its_heading() {
    let mut h = mount_limits(base_host(json!({})));
    assert!(h.by_role("heading", "Spending limits").is_some());
    let btn = h.by_role("button", "About spending limits").expect("hint trigger");
    assert!(h.click(btn.key()));
    h.settle();
    let tip = h.all_by_role("tooltip").into_iter().next().expect("tooltip");
    assert!(text_under(&h, &tip).contains("API key requests"));
}

/// ts: spending limits stay locked when settings can't be read, so a save can't wipe them
#[test]
fn spending_limits_stay_locked_when_settings_can_t_be_read_so_a_save_can_t_wipe_them() {
    let mut host = base_host(json!({}));
    host.stored = None;
    host.settings = None;
    host.limits_settings_error = true;
    let h = mount_limits(host);
    let trigger = h.by_role("combobox", "Spending limit for each chat").expect("chat limit combobox");
    assert!(is_disabled(&h, trigger.key()));
}

/// ts: settings that can't be read never claim nothing costs money: the limits show, locked
#[test]
fn settings_that_can_t_be_read_never_claim_nothing_costs_money_the_limits_show_locked() {
    let mut host = base_host(json!({}));
    host.stored = None;
    host.settings = None;
    host.limits_settings_error = true;
    host.limits_providers = Some(vec![LimitsProviderView {
        id: "ollama".into(),
        base_url: Some("http://127.0.0.1:11434/v1".into()),
        deployment: None,
        has_key: true,
        credential_type: None,
        models: vec!["llama".into()],
    }]);
    let h = mount_limits(host);
    let trigger = h.by_role("combobox", "Spending limit for each chat").expect("chat limit combobox");
    assert!(is_disabled(&h, trigger.key()));
    assert!(!has_text(&h, "Nothing here costs money yet"));
}

/// ts: a settings read failure says why the limits can't change
#[test]
fn a_settings_read_failure_says_why_the_limits_can_t_change() {
    let mut host = base_host(json!({}));
    host.stored = None;
    host.settings = None;
    host.limits_settings_error = true;
    let h = mount_limits(host);
    let alert = h.all_by_role("alert").into_iter().next().expect("alert");
    assert!(text_under(&h, &alert).contains("Couldn’t load your limits"));
}

/// ts: a second limit change during a slow save waits its turn and keeps both
#[test]
fn a_second_limit_change_during_a_slow_save_waits_its_turn_and_keeps_both() {
    let mut h = mount_with_held_controls(base_host(json!({})));
    choose_option(&mut h, "Longest wait for a usage limit", "Up to 1 hour");
    assert_eq!(h.state().held_limits_saves.len(), 1);
    let wait_trigger = h.by_role("combobox", "Longest wait for a usage limit").expect("wait trigger");
    assert!(!is_disabled(&h, wait_trigger.key()));

    choose_option(&mut h, "Spending limit for each chat", "$5.00");
    assert_eq!(h.state().held_limits_saves.len(), 1, "second limit change queues behind first");

    finish_held(&mut h, 0);
    assert_eq!(h.state().held_limits_saves.len(), 2, "second limit save starts after first settles");
    finish_held(&mut h, 1);

    let stored = h.state().stored.as_ref().expect("stored");
    assert_eq!(
        serde_json::to_value(stored.get("spendingLimits").expect("spendingLimits")).unwrap(),
        json!({ "chatUsd": 5 })
    );
    assert_eq!(stored.get("usageLimitWaitHours").and_then(Value::as_i64), Some(1));
}

/// ts: a failed limit change puts the page back to what was stored
#[test]
fn a_failed_limit_change_puts_the_page_back_to_what_was_stored() {
    let mut h = mount_with_held_controls(base_host(json!({})));
    let before = combobox_text(&h, "Longest wait for a usage limit");
    choose_option(&mut h, "Longest wait for a usage limit", "Up to 1 hour");
    assert_eq!(h.state().held_limits_saves.len(), 1);
    assert!(combobox_text(&h, "Longest wait for a usage limit").contains("Up to 1 hour"));

    fail_held(&mut h, 0);
    assert_eq!(combobox_text(&h, "Longest wait for a usage limit"), before);
}

/// ts: choosing an engine saves only that choice
#[test]
fn choosing_an_engine_saves_only_that_choice() {
    let mut h = mount_limits(base_host(json!({ "compactionEngine": "llm" })));
    let vcc = vcc_radio_key(&h);
    assert!(h.click(&vcc));
    h.settle();
    assert_eq!(saves(&h), vec![json!({ "compactionEngine": "vcc" })]);
    assert!(is_checked(&h, &vcc));
}

/// ts: cache warming can change while an engine save is still running, and both are kept
#[test]
fn cache_warming_can_change_while_an_engine_save_is_still_running_and_both_are_kept() {
    let mut h = mount_with_held_controls(base_host(json!({
        "compactionEngine": "llm",
        "cacheWarmingEnabled": false
    })));
    let vcc = vcc_radio_key(&h);
    assert!(h.click(&vcc));
    h.settle();
    assert_eq!(h.state().held_limits_saves.len(), 1);

    assert!(h.click(CACHE_WARMING_KEY));
    h.settle();
    assert_eq!(h.state().held_limits_saves.len(), 2);
    let patches: Vec<serde_json::Value> =
        h.state().held_limits_saves.iter().map(|(v, _)| serde_json::to_value(v).unwrap()).collect();
    assert_eq!(patches, vec![json!({ "compactionEngine": "vcc" }), json!({ "cacheWarmingEnabled": true })]);

    finish_held(&mut h, 0);
    finish_held(&mut h, 1);
    assert!(is_checked(&h, CACHE_WARMING_KEY));
    assert!(is_checked(&h, &vcc));
    let stored = h.state().stored.as_ref().expect("stored");
    assert_eq!(stored.get("compactionEngine").and_then(Value::as_str), Some("vcc"));
    assert_eq!(stored.get("cacheWarmingEnabled").and_then(Value::as_bool), Some(true));
}

/// ts: a usage limit can change while an engine save is still running
#[test]
fn a_usage_limit_can_change_while_an_engine_save_is_still_running() {
    let mut h = mount_with_held_controls(base_host(json!({ "compactionEngine": "llm" })));
    let vcc = vcc_radio_key(&h);
    assert!(h.click(&vcc));
    h.settle();
    assert_eq!(h.state().held_limits_saves.len(), 1);

    choose_option(&mut h, "Longest wait for a usage limit", "Up to 24 hours");
    assert_eq!(h.state().held_limits_saves.len(), 2);
    assert_eq!(serde_json::to_value(&h.state().held_limits_saves[1].0).unwrap(), json!({ "usageLimitWaitHours": 24 }));
}

/// ts: a failed limit save puts back the limit without undoing an engine saved meanwhile
#[test]
fn a_failed_limit_save_puts_back_the_limit_without_undoing_an_engine_saved_meanwhile() {
    let mut h = mount_with_held_controls(base_host(json!({
        "compactionEngine": "llm",
        "usageLimitWaitHours": 1
    })));
    choose_option(&mut h, "Longest wait for a usage limit", "Up to 24 hours");
    assert_eq!(h.state().held_limits_saves.len(), 1);

    let vcc = vcc_radio_key(&h);
    assert!(h.click(&vcc));
    h.settle();
    assert_eq!(h.state().held_limits_saves.len(), 2);

    finish_held(&mut h, 1);
    assert!(is_checked(&h, &vcc));

    fail_held(&mut h, 0);
    assert!(combobox_text(&h, "Longest wait for a usage limit").contains("Up to 1 hour"));
    assert!(is_checked(&h, &vcc));
}

/// ts: a model budget saves through its own call, without touching other settings
#[test]
fn a_model_budget_saves_through_its_own_call_without_touching_other_settings() {
    let mut h = mount_limits(base_host(json!({})));
    assert!(h.click(BUDGETS_KEY));
    h.settle();
    let model = h.by_role("combobox", "Model for compaction budget").expect("Model for compaction budget");
    h.focus(model.key());
    h.type_text("local/fast");
    let reserved = h.by_role("spinbutton", "Compaction reserved tokens").expect("Compaction reserved tokens");
    h.focus(reserved.key());
    h.type_text("5000");
    h.settle();
    let save_btn = h.by_role("button", "Save budget").expect("Save budget");
    assert!(h.click(save_btn.key()));
    h.settle();

    // `args` deep-equals `["local/fast", { reserveTokens: 5000 }]`.
    let mut expected = aiden_json::Object::new();
    expected.insert("reserveTokens", Value::from(5000.0));
    assert_eq!(h.state().compaction_budget_saves, vec![("local/fast".to_owned(), Some(expected))]);
    assert!(saves(&h).is_empty());
}

/// ts: an hour-long cache can be chosen only with a provider that keeps one, and saves just that choice
#[test]
fn an_hour_long_cache_can_be_chosen_only_with_a_provider_that_keeps_one_and_saves_just_that_choice() {
    let h = mount_limits(base_host(json!({})));
    assert!(is_disabled(&h, CACHE_HOUR_KEY));
    assert!(!is_checked(&h, CACHE_HOUR_KEY));
    assert!(has_text(&h, "Available with Anthropic or Amazon Bedrock"));

    let mut host = base_host(json!({}));
    host.limits_providers = Some(vec![metered_provider(), anthropic_provider()]);
    let mut h2 = mount_limits(host);
    assert!(!is_disabled(&h2, CACHE_HOUR_KEY));
    assert!(h2.click(CACHE_HOUR_KEY));
    h2.settle();
    assert_eq!(saves(&h2), vec![json!({ "longPromptCacheRetention": true })]);
    assert!(is_checked(&h2, CACHE_HOUR_KEY));
    assert!(h2.state().stored.as_ref().unwrap().get("cacheWarmingEnabled").is_none());
}

/// ts: an hour-long cache left on after its provider is removed reads as paused and can still be turned off
#[test]
fn an_hour_long_cache_left_on_after_its_provider_is_removed_reads_as_paused_and_can_still_be_turned_off() {
    let mut h = mount_limits(base_host(json!({ "longPromptCacheRetention": true })));
    assert!(!is_disabled(&h, CACHE_HOUR_KEY));
    assert!(is_checked(&h, CACHE_HOUR_KEY));
    assert!(has_text(&h, "On, but paused"));
    assert!(h.click(CACHE_HOUR_KEY));
    h.settle();
    assert_eq!(saves(&h), vec![json!({ "longPromptCacheRetention": false })]);
    assert!(is_disabled(&h, CACHE_HOUR_KEY));
}

/// ts: warming and the hour save independently while either is still saving
#[test]
fn warming_and_the_hour_save_independently_while_either_is_still_saving() {
    let mut host = base_host(json!({}));
    host.limits_providers = Some(vec![anthropic_provider()]);
    let mut h = mount_with_held_controls(host);

    assert!(h.click(CACHE_WARMING_KEY));
    h.settle();
    assert_eq!(h.state().held_limits_saves.len(), 1);
    assert!(!is_disabled(&h, CACHE_HOUR_KEY));
    assert!(h.click(CACHE_HOUR_KEY));
    h.settle();
    assert_eq!(h.state().held_limits_saves.len(), 2);

    finish_held(&mut h, 0);
    finish_held(&mut h, 1);
    let stored = h.state().stored.as_ref().expect("stored");
    assert_eq!(stored.get("longPromptCacheRetention").and_then(Value::as_bool), Some(true));
    assert_eq!(stored.get("cacheWarmingEnabled").and_then(Value::as_bool), Some(true));
}

/// ts: the warming note sits with warming, and the hour-long cache is its own group
#[test]
fn the_warming_note_sits_with_warming_and_the_hour_long_cache_is_its_own_group() {
    let h = mount_limits(base_host(json!({})));
    let warming_group = h.by_key("limits-prompt-cache").expect("warming group");
    let hour_group = h.by_key("limits-cache-lifetime").expect("hour group");
    assert_ne!(warming_group.info.path, hour_group.info.path);
    // `element.closest("section")`: each switch sits inside its own group.
    let inside = |node: &aiden_rune_test::Node, group: &aiden_rune_test::Node| {
        node.info.path.starts_with(&format!("{}/", group.info.path))
    };
    let warming = h.by_role("switch", "Warm prompt caches during active chats").expect("warming switch");
    let hour = h.by_key(CACHE_HOUR_KEY).expect("hour switch");
    assert!(inside(&warming, &warming_group) && !inside(&warming, &hour_group));
    assert!(inside(&hour, &hour_group) && !inside(&hour, &warming_group));
    assert!(text_under(&h, &warming_group).contains("refreshes at most three times"));
    assert!(!text_under(&h, &hour_group).contains("refreshes at most three times"));
}

fn only_alert(h: &Harness<FakeSettingsHost>) -> String {
    let alerts = h.all_by_role("alert");
    assert_eq!(alerts.len(), 1, "one banner for the page");
    text_under(h, &alerts[0])
}

/// rust-only: a failed usage limit save rolls back and renders an inline retry banner
#[test]
fn a_failed_usage_limit_save_rolls_back_and_renders_an_inline_retry_banner() {
    let mut h = mount_with_held_controls(base_host(json!({})));
    choose_option(&mut h, "Longest wait for a usage limit", "Up to 1 hour");
    fail_held(&mut h, 0);
    let says = only_alert(&h);
    assert!(says.contains("Changes could not be saved"), "{says}");
    assert!(says.contains("Couldn’t change how long Aiden waits"), "{says}");

    let retry = h.by_role("button", "Retry").expect("Retry");
    assert!(h.click(retry.key()));
    h.settle();
    // Retry saves at once, so nothing new is held.
    assert_eq!(saves(&h), [json!({ "usageLimitWaitHours": 1 })]);
    assert!(h.all_by_role("alert").is_empty());
    assert!(combobox_text(&h, "Longest wait for a usage limit").contains("Up to 1 hour"));
}

/// rust-only: failures across Context & Limits groups coalesce into one banner and Retry replays all of them
#[test]
fn failures_across_context_and_limits_groups_coalesce_into_one_banner_and_retry_replays_all_of_them() {
    let mut h = mount_with_held_controls(base_host(json!({ "compactionEngine": "llm" })));
    let vcc = vcc_radio_key(&h);
    assert!(h.click(&vcc));
    h.settle();
    choose_option(&mut h, "Longest wait for a usage limit", "Up to 1 hour");
    assert_eq!(h.state().held_limits_saves.len(), 2);
    fail_held(&mut h, 0);
    fail_held(&mut h, 1);

    let says = only_alert(&h);
    assert!(says.contains("automatic compaction engine"), "{says}");
    assert!(says.contains("how long Aiden waits"), "{says}");
    assert!(!is_checked(&h, &vcc));
    assert!(combobox_text(&h, "Longest wait for a usage limit").contains("Up to 6 hours"));

    let retry = h.by_role("button", "Retry").expect("Retry");
    assert!(h.click(retry.key()));
    h.settle();
    assert_eq!(saves(&h), [json!({ "compactionEngine": "vcc" }), json!({ "usageLimitWaitHours": 1 })]);
    assert!(h.all_by_role("alert").is_empty());
    assert!(is_checked(&h, &vcc));
    assert!(combobox_text(&h, "Longest wait for a usage limit").contains("Up to 1 hour"));
}

// rust-only: React unmounts the page with its open select.
#[test]
fn an_open_menu_closes_with_the_page() {
    // Tall enough to show the whole page, so the click reaches the field.
    let mut h =
        Harness::mount(base_host(json!({})), |s, cx| aiden_feature_settings::view(s, cx), (1280.0, 2600.0), false);
    let trigger = h.by_role("combobox", "Longest wait for a usage limit").expect("wait trigger");
    assert!(h.click(trigger.key()));
    h.settle();
    assert!(!h.all_by_role("option").is_empty(), "the menu is open");
    for section in [SettingsSection::Memory, SettingsSection::Limits] {
        h.update(|s, tx| aiden_feature_settings::shell::open_section(s, section, tx));
        h.settle();
    }
    assert!(h.by_role("combobox", "Longest wait for a usage limit").is_some());
    assert!(h.all_by_role("option").is_empty(), "it does not come back open");
    assert_eq!(h.state().ui.limits.menu_highlight, None);
}
