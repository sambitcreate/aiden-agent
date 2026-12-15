//! port-of: main/services/telegram/telegram-outbound.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_telegram::bot_api::TelegramButtonStyle;
use aiden_telegram::outbound::{
    PreparedCallbackReceipt, TelegramButtonAction, TelegramButtonScope, TelegramButtonStore,
    TelegramOutboundAttachment, TelegramOutboundVoice, mark_telegram_button_selected, plan_telegram_reply,
};
use tempfile::TempDir;

/// ts: plans assistant-authored Telegram buttons without leaking hidden markup
#[test]
fn plans_assistant_authored_buttons_without_leaking_hidden_markup() {
    let now = Arc::new(AtomicI64::new(1));
    let now_clone = Arc::clone(&now);
    let store = TelegramButtonStore::new(Arc::new(move || now_clone.load(Ordering::SeqCst)), None);
    let plan = plan_telegram_reply(
        r#"Choose.

<!-- telegram_button: {"label":"Continue","prompt":"Keep going"} -->"#,
        |action| store.register(action, None),
    );
    assert_eq!(plan.markdown, "Choose.");
    assert!(plan.attachments.is_empty());
    let callback = plan
        .reply_markup
        .as_ref()
        .and_then(|m| m.inline_keyboard.first())
        .and_then(|r| r.first())
        .and_then(|b| b.callback_data.clone())
        .unwrap();
    assert!(callback.starts_with("tgbtn:"));
    assert_eq!(
        store.resolve(&callback, None),
        Some(TelegramButtonAction { label: "Continue".into(), prompt: "Keep going".into(), selected_style: None })
    );
    assert_eq!(store.resolve(&callback, None), None);
    now.fetch_add(25 * 60 * 60 * 1_000, Ordering::SeqCst);
    assert_eq!(store.resolve(&callback, None), None);
}

/// ts: plans explicit voice replies and selected button styles
#[test]
fn plans_explicit_voice_replies_and_selected_button_styles() {
    let plan = plan_telegram_reply(
        "Done.\n<!-- telegram_voice text=\"Your task is complete\" lang=\"en\" -->\n<!-- telegram_button label=\"Approve\" prompt=\"Approve it\" selected_style=\"success\" -->",
        |_| "tgbtn:1".to_owned(),
    );
    assert_eq!(
        plan.voices,
        vec![TelegramOutboundVoice { text: "Your task is complete".into(), lang: Some("en".into()), rate: None }]
    );
    let selected =
        mark_telegram_button_selected(plan.reply_markup.as_ref().unwrap(), "tgbtn:1", TelegramButtonStyle::Success)
            .unwrap();
    assert_eq!(selected.inline_keyboard[0][0].style, Some(TelegramButtonStyle::Success));
}

/// ts: plans workspace attachment actions without exposing local paths in text
#[test]
fn plans_workspace_attachment_actions_without_exposing_local_paths() {
    let plan = plan_telegram_reply(
        "Report ready.\n<!-- telegram_attach path=\"reports/final.pdf\" caption=\"Final report\" -->",
        |_| "unused".to_owned(),
    );
    assert_eq!(plan.markdown, "Report ready.");
    assert_eq!(
        plan.attachments,
        vec![TelegramOutboundAttachment { path: "reports/final.pdf".into(), caption: Some("Final report".into()) }]
    );
}

/// ts: button-only responses receive a visible fallback heading
#[test]
fn button_only_responses_receive_visible_fallback_heading() {
    let plan = plan_telegram_reply("<!-- telegram_button value=\"Done\" -->", |_| "tgbtn:1".to_owned());
    assert_eq!(plan.markdown, "☑️ **Choose an option:**");
}

/// ts: button tokens are non-reused across restarts and scoped to their originating route and binding
#[test]
fn button_tokens_non_reused_across_restarts_and_scoped() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("buttons.json");
    let now = Arc::new(|| 1_000_i64);
    let first = TelegramButtonStore::new(now.clone(), Some(file.clone()));
    let scope_a = TelegramButtonScope {
        profile: Some("work".into()),
        chat_id: 100,
        thread_id: Some(5),
        owner_user_id: 42,
        message_id: None,
        binding_key: Some("work:100:5:42:bot-a:w:bw:bc".into()),
    };
    let action = TelegramButtonAction {
        label: "Approve".into(),
        prompt: "Approve deployment".into(),
        selected_style: Some(TelegramButtonStyle::Success),
    };
    let token1 = first.register(action.clone(), Some(scope_a.clone()));
    first.bind_message(std::slice::from_ref(&token1), 88);
    first.flush().unwrap();

    let second = TelegramButtonStore::new(now.clone(), None);
    let token2 = second.register(
        TelegramButtonAction { label: "Other".into(), prompt: "Other".into(), selected_style: None },
        Some(scope_a.clone()),
    );
    assert_ne!(token1, token2);

    let mut wrong_thread = scope_a.clone();
    wrong_thread.thread_id = Some(6);
    wrong_thread.message_id = Some(88);
    assert_eq!(first.prepare_callback("cb-wrong-thread", &token1, &wrong_thread).unwrap(), None);

    let mut rebound = scope_a.clone();
    rebound.binding_key = Some("work:100:5:42:bot-b:w:bw:bc2".into());
    rebound.message_id = Some(88);
    assert_eq!(first.prepare_callback("cb-rebound", &token1, &rebound).unwrap(), None);

    let mut wrong_msg = scope_a.clone();
    wrong_msg.message_id = Some(89);
    assert_eq!(first.prepare_callback("cb-wrong-msg", &token1, &wrong_msg).unwrap(), None);

    let mut valid_scope = scope_a.clone();
    valid_scope.message_id = Some(88);
    let staged = first.prepare_callback("cb-valid", &token1, &valid_scope).unwrap();
    assert_eq!(staged, Some(PreparedCallbackReceipt { action: action.clone(), already_completed: false }));

    let restarted = TelegramButtonStore::new(now.clone(), Some(file));
    let replayed = restarted.prepare_callback("cb-valid", &token1, &valid_scope).unwrap();
    assert_eq!(replayed, Some(PreparedCallbackReceipt { action: action.clone(), already_completed: false }));

    restarted.complete_callback("cb-valid", &token1).unwrap();
    let duplicate = restarted.prepare_callback("cb-valid", &token1, &valid_scope).unwrap();
    assert_eq!(duplicate, Some(PreparedCallbackReceipt { action, already_completed: true }));
    assert_eq!(restarted.prepare_callback("cb-second-tap", &token1, &valid_scope).unwrap(), None);
}

/// rust-only: a restart keeps registration order, so the oldest buttons are the ones pruned
#[test]
fn restarts_prune_the_oldest_buttons() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("buttons.json");
    let action = |index: usize| TelegramButtonAction {
        label: format!("{index}"),
        prompt: format!("{index}"),
        selected_style: None,
    };
    let first = TelegramButtonStore::new(Arc::new(|| 1), Some(file.clone()));
    let tokens: Vec<String> = (0..500).map(|index| first.register(action(index), None)).collect();
    first.flush().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let second = TelegramButtonStore::new(Arc::new(|| 2), Some(file));
    second.flush().unwrap();
    second.register(action(500), None);
    second.register(action(501), None);
    second.flush().unwrap();
    assert_eq!(second.resolve(&tokens[0], None), None);
    assert_eq!(second.resolve(&tokens[1], None), None);
    assert_eq!(second.resolve(&tokens[2], None), Some(action(2)));
    assert_eq!(second.resolve(&tokens[499], None), Some(action(499)));
}

/// rust-only: a directive whose JSON cannot be read does nothing, and is never shown
#[test]
fn unreadable_directives_do_nothing() {
    let plan = plan_telegram_reply("Hi.\n<!-- telegram_button {label=\"A\" prompt=\"B\"} -->", |_| {
        panic!("an unreadable directive registered a button")
    });
    assert_eq!((plan.markdown.as_str(), plan.reply_markup), ("Hi.", None));
}
