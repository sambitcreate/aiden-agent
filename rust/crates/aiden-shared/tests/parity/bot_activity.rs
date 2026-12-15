//! port-of: renderer/shared/bot-activity.test.ts

use aiden_json::json;
use aiden_shared::bots::activity::{
    BOT_APP_LABEL_CHARS, BotActivityPhase, BotChatActivityWording, BotToolPhase, BotToolSlot, bot_activity_display,
    bot_elapsed_label, bot_step_infinitive, bot_step_phrase, bot_tool_app, bot_tool_phase, bot_tool_step_label,
    next_bot_announcement_default, pick_active_tool_slot,
};
use aiden_testkit::assert_json_eq;

const SPEC_TOOL_PHASES: [(&str, &str); 27] = [
    ("read_file", "reading"),
    ("list_dir", "reading"),
    ("glob", "reading"),
    ("grep", "reading"),
    ("edit_file", "editing"),
    ("write_file", "editing"),
    ("run_command", "command"),
    ("web_search", "searching"),
    ("computer_use", "computer"),
    ("form_fill", "computer"),
    ("computer", "app"),
    ("computer_shell", "command"),
    ("browser", "app"),
    ("browser_snapshot", "app"),
    ("browser_click", "app"),
    ("inspect_image", "photo"),
    ("subagent", "helper"),
    ("bot_memory", "remembering"),
    ("routines", "routine"),
    ("routine_notes", "routine"),
    ("ask_user_question", "waiting"),
    ("hand_off", "waiting"),
    ("sign_in", "waiting"),
    ("share_image", "working"),
    ("suggest_connection", "working"),
    ("skill_meal_planning", "working"),
    ("constructor", "working"),
];

/// ts: every Bot tool maps to the phase in the spec's table, and anything else is working
#[test]
fn every_bot_tool_maps_to_the_phase_in_the_specs_table_and_anything_else_is_working() {
    for (tool, phase) in SPEC_TOOL_PHASES {
        let app = bot_tool_app(tool);
        assert_eq!(bot_tool_phase(tool, app.as_deref()).as_str(), phase, "{tool}");
    }
}

/// ts: a connection tool is Using {app}, named from the connection, and bounded
#[test]
fn a_connection_tool_is_using_app_named_from_the_connection_and_bounded() {
    let tool = "google_calendar__list_events";
    assert_eq!(bot_tool_app(tool).as_deref(), Some("Google Calendar"));
    assert_eq!(bot_tool_phase(tool, bot_tool_app(tool).as_deref()), BotToolPhase::App);
    assert_eq!(
        bot_activity_display("app", BotChatActivityWording::Follows, Some("Google Calendar")).word,
        "Using Google Calendar"
    );
    // Two servers sharing a prefix, a long tool name, and a digit-led server keep their app.
    assert_eq!(bot_tool_app("google_calendar_1a2b3c__list_events").as_deref(), Some("Google Calendar"));
    assert_eq!(bot_tool_app("notion__search_pages_and_databases_0123abcd").as_deref(), Some("Notion"));
    assert_eq!(bot_tool_app("mcp_1password__item_lookup").as_deref(), Some("1password"));
    let long = format!("{}__search", "a".repeat(60));
    assert_eq!(bot_tool_app(&long).map(|app| app.chars().count()), Some(BOT_APP_LABEL_CHARS));
    // Not a minted connection tool name: no app.
    assert_eq!(bot_tool_app("web_search"), None);
    assert_eq!(bot_tool_app("Notion__search"), None);
}

/// ts: the Bot's own computer reads as Using its computer, never as the person's Mac
#[test]
fn the_bots_own_computer_reads_as_using_its_computer_never_as_the_persons_mac() {
    let app = bot_tool_app("computer");
    assert_eq!(app.as_deref(), Some("its computer"));
    assert_eq!(
        bot_activity_display(
            bot_tool_phase("computer", app.as_deref()).as_str(),
            BotChatActivityWording::Follows,
            app.as_deref()
        )
        .word,
        "Using its computer"
    );
    assert_eq!(bot_step_phrase(BotToolPhase::App, 1, app.as_deref()), "Used its computer");
    assert_eq!(bot_step_infinitive(BotToolPhase::App, app.as_deref()), "use its computer");
    assert_eq!(
        bot_activity_display(bot_tool_phase("computer_use", None).as_str(), BotChatActivityWording::Follows, None).word,
        "Using your Mac"
    );
    assert_eq!(
        bot_activity_display(bot_tool_phase("computer_shell", None).as_str(), BotChatActivityWording::Follows, None)
            .word,
        "Running a command"
    );
    // The Bot's own browser likewise, rather than a bare "Working".
    let browser_click = bot_tool_app("browser_click");
    assert_eq!(
        bot_activity_display(
            bot_tool_phase("browser_click", browser_click.as_deref()).as_str(),
            BotChatActivityWording::Follows,
            browser_click.as_deref()
        )
        .word,
        "Using its browser"
    );
    let browser_snapshot = bot_tool_app("browser_snapshot");
    assert_eq!(bot_step_phrase(BotToolPhase::App, 2, browser_snapshot.as_deref()), "Used its browser 2 times");
    assert_eq!(bot_tool_app("browser_wait_for").as_deref(), Some("its browser"));
    // A connection whose server name starts with "browser" or "computer" keeps its own app.
    assert_eq!(bot_tool_app("browser_base__search").as_deref(), Some("Browser Base"));
    assert_eq!(bot_tool_app("browser__open_tab").as_deref(), Some("Browser"));
    assert_eq!(bot_tool_app("computer__list_files").as_deref(), Some("Computer"));
}

struct Slot {
    name: &'static str,
    status: &'static str,
}

impl BotToolSlot for Slot {
    fn status(&self) -> &str {
        self.status
    }
}

/// ts: when tools run in parallel, the most recently started one wins
#[test]
fn when_tools_run_in_parallel_the_most_recently_started_one_wins() {
    let slots = [
        Slot { name: "a", status: "done" },
        Slot { name: "b", status: "running" },
        Slot { name: "c", status: "running" },
        Slot { name: "d", status: "pending" },
    ];
    assert_eq!(pick_active_tool_slot(Some(&slots)).map(|slot| slot.name), Some("c"));
    let pending = [Slot { name: "x", status: "pending" }, Slot { name: "y", status: "pending" }];
    assert_eq!(pick_active_tool_slot(Some(&pending)).map(|slot| slot.name), Some("x"));
    let done = [Slot { name: "z", status: "done" }];
    assert_eq!(pick_active_tool_slot(Some(&done)).map(|slot| slot.name), None);
    assert_eq!(pick_active_tool_slot::<Slot>(None).map(|slot| slot.name), None);
}

/// ts: each phase has the spec's word and mark, and an unknown phase is working
#[test]
fn each_phase_has_the_specs_word_and_mark_and_an_unknown_phase_is_working() {
    for (phase, word, mark) in [
        ("preparing", "Getting ready", "bounce"),
        ("reading", "Reading", "scan-grid"),
        ("tidying", "Tidying up its notes", "bounce"),
        ("browsing", "Working", "quad-shuffle"),
    ] {
        let display = bot_activity_display(phase, BotChatActivityWording::Follows, None);
        let expected_phase = if phase == "browsing" { "working" } else { phase };
        assert_json_eq(&display.to_value(), &json!({"phase": expected_phase, "word": word, "mark": mark}));
    }
}

/// ts: Always Thinking says Thinking for everything except waiting, stopping and reconnecting
#[test]
fn always_thinking_says_thinking_for_everything_except_waiting_stopping_and_reconnecting() {
    for phase in ["preparing", "reading", "command", "app", "writing", "tidying", "resuming", "browsing"] {
        let actual = bot_activity_display(phase, BotChatActivityWording::Thinking, Some("Notion")).to_value();
        let expected = json!({"phase": "thinking", "word": "Thinking", "mark": "tri-step"});
        assert!(actual == expected, "{phase}: {actual:?} != {expected:?}");
    }
    assert_eq!(bot_activity_display("waiting", BotChatActivityWording::Thinking, None).word, "Waiting for you");
    assert_eq!(bot_activity_display("stopping", BotChatActivityWording::Thinking, None).word, "Stopping");
    assert_eq!(
        bot_activity_display("reconnecting", BotChatActivityWording::Thinking, None).word,
        "Reconnecting to your computer"
    );
}

/// ts: elapsed time shows only after 20 seconds, as minutes and seconds
#[test]
fn elapsed_time_shows_only_after_20_seconds_as_minutes_and_seconds() {
    assert_eq!(bot_elapsed_label(0.0, 19_999.0), None);
    assert_eq!(bot_elapsed_label(0.0, 20_000.0).as_deref(), Some("20s"));
    assert_eq!(bot_elapsed_label(0.0, 72_400.0).as_deref(), Some("1m 12s"));
    assert_eq!(bot_elapsed_label(0.0, 120_000.0).as_deref(), Some("2m"));
    assert_eq!(bot_elapsed_label(0.0, 3_725_000.0).as_deref(), Some("1h 2m"));
    assert_eq!(bot_elapsed_label(f64::NAN, 50_000.0), None);
}

/// ts: announcements change at most once every 2 seconds, and the newest wording wins once the gap passes
#[test]
fn announcements_change_at_most_once_every_2_seconds_and_the_newest_wording_wins_once_the_gap_passes() {
    let first = next_bot_announcement_default(None, "Reading", 1_000);
    assert_eq!(first.shown.text, "Reading");
    assert_eq!(first.shown.at, 1_000);
    assert_eq!(first.retry_in_ms, None);
    let too_soon = next_bot_announcement_default(Some(&first.shown), "Searching the web", 1_500);
    assert_eq!(too_soon.shown, first.shown);
    assert_eq!(too_soon.retry_in_ms, Some(1_500));
    let same = next_bot_announcement_default(Some(&first.shown), "Reading", 1_200);
    assert_eq!(same.shown, first.shown);
    assert_eq!(same.retry_in_ms, None);
    let changed = next_bot_announcement_default(Some(&first.shown), "Editing files", 3_000);
    assert_eq!(changed.shown.text, "Editing files");
    assert_eq!(changed.shown.at, 3_000);
    assert_eq!(changed.retry_in_ms, None);
}

/// ts: step phrases read naturally and count repeats
#[test]
fn step_phrases_read_naturally_and_count_repeats() {
    assert_eq!(bot_step_phrase(BotToolPhase::Reading, 1, None), "Read 1 file");
    assert_eq!(bot_step_phrase(BotToolPhase::Reading, 6, None), "Read 6 files");
    assert_eq!(bot_step_phrase(BotToolPhase::Searching, 1, None), "Searched the web");
    assert_eq!(bot_step_phrase(BotToolPhase::Searching, 3, None), "Searched the web 3 times");
    assert_eq!(bot_step_phrase(BotToolPhase::App, 1, Some("Notion")), "Used Notion");
    assert_eq!(bot_step_phrase(BotToolPhase::Command, 2, None), "Ran 2 commands");
    assert_eq!(bot_step_infinitive(BotToolPhase::Command, None), "run a command");
    assert_eq!(bot_step_infinitive(BotToolPhase::App, Some("Notion")), "use Notion");
}

/// ts: message_bot labels the peer
#[test]
fn message_bot_labels_the_peer() {
    assert_eq!(bot_tool_step_label("message_bot", BotToolPhase::Helper, Some("COS")), "Messaged COS");
    assert_eq!(bot_tool_step_label("message_bot", BotToolPhase::Helper, None), "Messaged a Bot");
    let _ = BotActivityPhase::Working;
}
