//! port-of: main/services/telegram/telegram-controls.test.ts

use std::collections::BTreeMap;

use aiden_telegram::controls::{
    TELEGRAM_COMMANDS, TelegramControlStatus, TelegramModelChoice, TelegramProviderInfo, TelegramProviderModelMeta,
    TelegramSettingsMenuOptions, build_durable_bot_queue_menu, build_main_menu, build_model_menu,
    build_queue_item_menu, build_queue_menu, build_settings_menu, build_status_text, build_thinking_menu,
    command_argument, command_name, telegram_model_choice, visible_telegram_model_choices,
};
use aiden_telegram::queue::{QueueLane, QueuedTelegramTurn};
use aiden_telegram::types::{TelegramRenderingMode, TelegramVoiceMode};

/// ts: Telegram model choices omit hidden models without invalidating explicit execution state
#[test]
fn model_choices_omit_hidden_models_without_invalidating_execution_state() {
    let choices = vec![
        TelegramModelChoice {
            provider_id: "google".into(),
            provider_label: "Google".into(),
            model: "pro".into(),
            model_label: None,
            reasoning: true,
            thinking_levels: None,
        },
        TelegramModelChoice {
            provider_id: "google".into(),
            provider_label: "Google".into(),
            model: "flash".into(),
            model_label: None,
            reasoning: false,
            thinking_levels: None,
        },
    ];
    let visible = |hidden: &str| -> Vec<String> {
        let hidden = aiden_json::parse(hidden).unwrap();
        visible_telegram_model_choices(&choices, Some(&hidden)).into_iter().map(|c| c.model).collect()
    };
    assert_eq!(visible(r#"{"google":["pro"]}"#), ["flash"]);
    assert_eq!(choices[0].model, "pro");
    // Every rule shape the pickers honor.
    assert_eq!(visible(r#"{"google":["*"]}"#), [""; 0]);
    assert_eq!(visible(r#"{"google":{"defaultVisibility":"hidden","exceptions":["pro"]}}"#), ["pro"]);
    assert_eq!(visible(r#"{"google":{"defaultVisibility":"shown","exceptions":[],"policyHidden":true}}"#), [""; 0]);
    assert_eq!(visible_telegram_model_choices(&choices, None), choices);
}

/// ts: command catalog exposes the first-class operator controls
#[test]
fn command_catalog_exposes_first_class_operator_controls() {
    let first_nine: Vec<&str> = TELEGRAM_COMMANDS.iter().take(9).map(|(c, _)| *c).collect();
    assert_eq!(first_nine, vec!["start", "steer", "interrupt", "new", "compact", "next", "continue", "abort", "stop"]);
    assert_eq!(command_name("/MODEL@aiden_bot 2"), "/model");
    assert_eq!(command_argument("/workspace Aiden  Agent"), "Aiden  Agent");
}

/// ts: main menu projects model, thinking, queue, workspace, and active controls
#[test]
fn main_menu_projects_model_thinking_queue_workspace_and_active_controls() {
    let menu = build_main_menu(&TelegramControlStatus {
        bot_username: Some("aiden_bot".into()),
        provider_id: Some("openai-codex".into()),
        provider_label: Some("ChatGPT / Codex".into()),
        model: Some("gpt-5.4".into()),
        thinking_level: "high".into(),
        queue_count: 2,
        active: true,
        workspace_label: "Aiden".into(),
        ..Default::default()
    });
    let callbacks: Vec<&str> =
        menu.inline_keyboard.iter().flatten().filter_map(|b| b.callback_data.as_deref()).collect();
    for expected in ["menu:model", "menu:thinking", "menu:queue", "menu:workspace", "turn:abort"] {
        assert!(callbacks.contains(&expected), "missing {expected}");
    }
}

/// ts: model, thinking, and queue menus carry short callback identities
#[test]
fn model_thinking_and_queue_menus_carry_short_callback_identities() {
    let model = build_model_menu(
        &[TelegramModelChoice {
            provider_id: "p".into(),
            provider_label: "Provider".into(),
            model: "m".into(),
            model_label: None,
            reasoning: true,
            thinking_levels: None,
        }],
        Some("p"),
        Some("m"),
        0,
        6,
    );
    assert_eq!(model.markup.inline_keyboard.last().unwrap()[0].callback_data.as_deref(), Some("model:set:0"));

    let thinking = build_thinking_menu("medium", &["off", "medium", "high"]);
    assert_eq!(thinking.markup.inline_keyboard.last().unwrap()[0].callback_data.as_deref(), Some("thinking:set:high"));

    let mut item = QueuedTelegramTurn::simple(QueueLane::Default, "Review this", 1);
    item.id = Some(9);
    item.owner_user_id = 2;
    assert_eq!(
        build_queue_menu(std::slice::from_ref(&item)).markup.inline_keyboard[2][0].callback_data.as_deref(),
        Some("queue:item:9")
    );
    assert_eq!(
        build_queue_item_menu(&item).markup.inline_keyboard[1][1].callback_data.as_deref(),
        Some("queue:delete:9")
    );
}

/// ts: Telegram settings expose native rendering and voice policy controls
#[test]
fn settings_expose_native_rendering_and_voice_policy_controls() {
    let menu = build_settings_menu(&TelegramSettingsMenuOptions {
        draft_previews: false,
        activity: None,
        rendering: Some(TelegramRenderingMode::Rich),
        voice_mode: Some(TelegramVoiceMode::Mirror),
    });
    let callbacks: Vec<&str> =
        menu.markup.inline_keyboard.iter().flatten().filter_map(|b| b.callback_data.as_deref()).collect();
    assert!(callbacks.contains(&"settings:rendering:toggle"));
    assert!(callbacks.contains(&"settings:voice:next"));
}

/// ts: Telegram choices honor explicit custom reasoning overrides
#[test]
fn choices_honor_explicit_custom_reasoning_overrides() {
    let mut meta = BTreeMap::new();
    meta.insert(
        "on".to_owned(),
        TelegramProviderModelMeta {
            name: None,
            reasoning: false,
            reasoning_override: Some(true),
            thinking_levels: None,
        },
    );
    meta.insert(
        "off".to_owned(),
        TelegramProviderModelMeta {
            name: None,
            reasoning: true,
            reasoning_override: Some(false),
            thinking_levels: None,
        },
    );
    let provider = TelegramProviderInfo { id: "custom:server".into(), label: "Server".into(), model_metadata: meta };
    assert!(telegram_model_choice(&provider, "on").reasoning);
    assert!(!telegram_model_choice(&provider, "off").reasoning);
}

/// ts: durable Bot menus show truthful session status, targeted Stop, and follow-up guidance
#[test]
fn durable_bot_menus_show_truthful_session_status_targeted_stop_and_follow_up_guidance() {
    let status = TelegramControlStatus {
        bot_username: Some("ada_bot".into()),
        allowed_user_id: Some(42),
        thinking_level: "medium".into(),
        queue_count: 0,
        active: true,
        durable_bot: true,
        status_label: Some("working".into()),
        active_submission_id: Some("77".into()),
        workspace_label: "Ada Home".into(),
        ..Default::default()
    };
    let status_text = build_status_text(&status);
    assert!(status_text.contains("<b>Status:</b> working"));
    assert!(status_text.contains("<b>Queue:</b> managed in Bot session"));

    let main_menu = build_main_menu(&status);
    let callbacks: Vec<&str> =
        main_menu.inline_keyboard.iter().flatten().filter_map(|b| b.callback_data.as_deref()).collect();
    assert!(callbacks.contains(&"turn:stop:77"));
    assert!(!callbacks.contains(&"turn:next"));
    assert!(!callbacks.contains(&"turn:abort"));

    let queue_menu = build_durable_bot_queue_menu(1);
    assert!(queue_menu.text.contains("durable session"));
    assert!(queue_menu.text.contains("1 media album is currently buffering"));
    assert!(queue_menu.text.contains("unavailable from Telegram"));
}
