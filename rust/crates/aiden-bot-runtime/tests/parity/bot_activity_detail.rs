//! port-of: main/services/bot-runtime/bot-activity-detail.test.ts

use aiden_bot_runtime::bot_activity::BotToolPhase;
use aiden_bot_runtime::bot_activity_detail::{BOT_STEP_DETAIL_CHARS, BotStepDescriptor, bot_step_descriptor};
use serde_json::json;

/// ts: a file step names only the file's base name
#[test]
fn a_file_step_names_only_the_files_base_name() {
    assert_eq!(
        bot_step_descriptor("read_file", &json!({ "path": "/Users/sam/Lists/grocery-list.md" })),
        BotStepDescriptor {
            kind: BotToolPhase::Reading,
            label: "Read 1 file".to_owned(),
            detail: Some("grocery-list.md".to_owned()),
            app: None,
        }
    );
    assert_eq!(
        bot_step_descriptor("edit_file", &json!({ "path": "notes\\week.md" })),
        BotStepDescriptor {
            kind: BotToolPhase::Editing,
            label: "Edited 1 file".to_owned(),
            detail: Some("week.md".to_owned()),
            app: None,
        }
    );
    assert_eq!(
        bot_step_descriptor("grep", &json!({ "pattern": "tofu", "path": "recipes" })).detail.as_deref(),
        Some("tofu")
    );
}

/// ts: a command step shows only its description, bounded and redacted; the command never appears
#[test]
fn a_command_step_shows_only_its_description_bounded_and_redacted_the_command_never_appears() {
    let no_description = bot_step_descriptor(
        "run_command",
        &json!({
            "command": "curl -H 'X-Api-Key: hunter2hunter2' https://x.test && mysql -u root -pS3cretPass && cat ~/.ssh/id_rsa && ls /Taxes2025"
        }),
    );
    assert_eq!(
        no_description,
        BotStepDescriptor { kind: BotToolPhase::Command, label: "Ran a command".to_owned(), detail: None, app: None }
    );
    let secret = bot_step_descriptor(
        "run_command",
        &json!({
            "command": "ls",
            "description": "Export OPENAI_API_KEY=sk-live1234567890abcdef then list /Users/sam/Private"
        }),
    );
    let detail = secret.detail.as_deref().unwrap();
    assert!(!detail.contains("sk-live"));
    assert!(!detail.contains("/Users/sam"));
    let long = bot_step_descriptor(
        "run_command",
        &json!({ "command": "ls", "description": "Tidy the notes and ".repeat(20) }),
    )
    .detail
    .unwrap_or_default();
    assert!(long.chars().count() <= BOT_STEP_DETAIL_CHARS);
    assert!(long.ends_with('…'));
    assert_eq!(
        bot_step_descriptor("run_command", &json!({ "command": "ls -la", "description": "List the folder" }))
            .detail
            .as_deref(),
        Some("List the folder")
    );
}

/// ts: invisible format characters are stripped, and a secret-shaped search query is redacted
#[test]
fn invisible_format_characters_are_stripped_and_a_secret_shaped_search_query_is_redacted() {
    let spoofed = bot_step_descriptor("web_search", &json!({ "query": "invoice\u{202E}gpj.exe \u{200B}now" })).detail;
    assert_eq!(spoofed.as_deref(), Some("invoicegpj.exe now"));
    let leaky = bot_step_descriptor("web_search", &json!({ "query": "why does token=sk-live1234567890abcdef fail" }))
        .detail
        .unwrap();
    assert!(!leaky.contains("sk-live"));
    let far = bot_step_descriptor(
        "web_search",
        &json!({ "query": format!("{}sk-live1234567890abcdef", "word ".repeat(5_000)) }),
    )
    .detail
    .unwrap_or_default();
    assert!(!far.contains("sk-live"));
    assert!(far.chars().count() <= BOT_STEP_DETAIL_CHARS);
}

/// ts: a search step shows its query; a connection step names the app and shows no arguments
#[test]
fn a_search_step_shows_its_query_a_connection_step_names_the_app_and_shows_no_arguments() {
    assert_eq!(
        bot_step_descriptor("web_search", &json!({ "query": "lisbon trains" })),
        BotStepDescriptor {
            kind: BotToolPhase::Searching,
            label: "Searched the web".to_owned(),
            detail: Some("lisbon trains".to_owned()),
            app: None,
        }
    );
    assert_eq!(
        bot_step_descriptor("notion__search_pages", &json!({ "query": "private plans" })),
        BotStepDescriptor {
            kind: BotToolPhase::App,
            label: "Used Notion".to_owned(),
            detail: None,
            app: Some("Notion".to_owned()),
        }
    );
    assert_eq!(
        bot_step_descriptor("ask_user_question", &json!({})),
        BotStepDescriptor {
            kind: BotToolPhase::Waiting,
            label: "Asked you a question".to_owned(),
            detail: None,
            app: None
        }
    );
    assert_eq!(
        bot_step_descriptor(
            "hand_off",
            &json!({ "action": "Enter the 2FA code", "open": { "url": "https://bank.example/verify" } })
        ),
        BotStepDescriptor {
            kind: BotToolPhase::Waiting,
            label: "Handed you a step".to_owned(),
            detail: None,
            app: None
        }
    );
    assert_eq!(
        bot_step_descriptor("sign_in", &json!({ "site": "github.com", "why": "To read your issues." })),
        BotStepDescriptor {
            kind: BotToolPhase::Waiting,
            label: "Asked you to sign in".to_owned(),
            detail: None,
            app: None
        }
    );
    assert_eq!(
        bot_step_descriptor(
            "codemode",
            &json!({ "code": "return await tools.notion__search({ query: \"private plans\" });" })
        ),
        BotStepDescriptor { kind: BotToolPhase::Working, label: "Ran a script".to_owned(), detail: None, app: None }
    );
    assert_eq!(
        bot_step_descriptor("read_file", &json!("not an object")),
        BotStepDescriptor { kind: BotToolPhase::Reading, label: "Read 1 file".to_owned(), detail: None, app: None }
    );
}

/// ts: a step in the Bot's own computer shows its intent, never the text it types
#[test]
fn a_step_in_the_bots_own_computer_shows_its_intent_never_the_text_it_types() {
    assert_eq!(
        bot_step_descriptor(
            "computer",
            &json!({ "action": "click", "coordinate": [10, 20], "intent": "Click Place order" })
        ),
        BotStepDescriptor {
            kind: BotToolPhase::App,
            label: "Used its computer".to_owned(),
            detail: Some("Click Place order".to_owned()),
            app: Some("its computer".to_owned()),
        }
    );
    let typed = bot_step_descriptor(
        "computer",
        &json!({ "action": "type", "text": "hunter2 my password", "intent": "Type the search terms" }),
    );
    assert_eq!(typed.detail.as_deref(), Some("Type the search terms"));
    assert!(!serde_json::to_string(&typed).unwrap().contains("hunter2"));
    assert_eq!(
        bot_step_descriptor("computer", &json!({ "action": "capture" })),
        BotStepDescriptor {
            kind: BotToolPhase::App,
            label: "Used its computer".to_owned(),
            detail: None,
            app: Some("its computer".to_owned()),
        }
    );
    assert_eq!(
        bot_step_descriptor(
            "computer_shell",
            &json!({ "command": "brew install ffmpeg", "description": "Install ffmpeg" })
        ),
        BotStepDescriptor {
            kind: BotToolPhase::Command,
            label: "Ran a command".to_owned(),
            detail: Some("Install ffmpeg".to_owned()),
            app: None,
        }
    );
}

/// ts: an argument of thousands of spaces is cut without stalling the main process
#[test]
fn an_argument_of_thousands_of_spaces_is_cut_without_stalling_the_main_process() {
    let started = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let padded = bot_step_descriptor(
        "web_search",
        &json!({ "query": format!("tofu{}alpha beta gamma delta epsilon", " ".repeat(15_990)) }),
    )
    .detail
    .unwrap_or_default();
    let blank = bot_step_descriptor("web_search", &json!({ "query": format!("{}tofu", " ".repeat(20_000)) })).detail;
    let elapsed_ms = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) - started;
    assert!(elapsed_ms < 250, "took {elapsed_ms} ms");
    assert!(padded.chars().count() <= BOT_STEP_DETAIL_CHARS);
    assert!(padded.starts_with("tofu"));
    assert!(blank.is_none() || blank.unwrap().chars().count() <= BOT_STEP_DETAIL_CHARS);
}

/// ts: message_bot shows the peer but never message contents
#[test]
fn message_bot_shows_the_peer_but_never_message_contents() {
    assert_eq!(
        bot_step_descriptor("message_bot", &json!({ "bot": "COS", "message": "private" })),
        BotStepDescriptor {
            kind: BotToolPhase::Helper,
            label: "Messaged COS".to_owned(),
            detail: None,
            app: Some("COS".to_owned()),
        }
    );
}

/// ts: the message_bot list action reads as a check, not a sent message
#[test]
fn the_message_bot_list_action_reads_as_a_check_not_a_sent_message() {
    assert_eq!(
        bot_step_descriptor("message_bot", &json!({ "action": "list" })),
        BotStepDescriptor {
            kind: BotToolPhase::Helper,
            label: "Checked which Bots to message".to_owned(),
            detail: None,
            app: None,
        }
    );
}
