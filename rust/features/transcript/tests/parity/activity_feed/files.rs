//! port-of: renderer/components/activity-feed.test.tsx
//!
//! The file cases of main #1273: names and badges that open, and the row menu. The first tests
//! draw a feed alone, as main's do; the last ones go through the whole transcript.

use aiden_feature_transcript::activity_feed::{self, FeedModel, FeedSlots};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::GenerationTimeline;
use aiden_rune_test::{Harness, Node};
use aiden_theme::ChatViewStyle;
use aiden_transcript_core::work_details::WorkDetailsMode;
use aiden_ui::components::file_actions::{FileAction, FileActionsOffer};
use rune::{Cx, El};
use serde_json::json;

use crate::support::{host, mount as mount_chat, timeline_of, tool};

const ALL: FileActionsOffer = FileActionsOffer { open: true, reveal: true, mac: true };

struct Feed {
    host: FakeHost,
    timeline: GenerationTimeline,
    mode: WorkDetailsMode,
}

aiden_feature_transcript::delegate_transcript_host!(Feed, host);

fn view(s: &Feed, _: &mut Cx<Feed>) -> El {
    use aiden_feature_transcript::TranscriptHost as _;
    let choice = s.host.ui.activity_choice.get("feed").copied();
    let model = FeedModel::new(Some(&s.timeline), s.mode, true, choice).expect("feed");
    let files = Some((s.host.activity_file_actions(), &s.host.ui.file_menu));
    let slots = FeedSlots { files, ..FeedSlots::default() };
    rune::col().w(700.0).child(activity_feed::view_with_slots::<Feed>(
        "feed",
        &model,
        false,
        &s.host.markdown_theme(),
        &slots,
    ))
}

fn mount(offer: FileActionsOffer, mode: WorkDetailsMode, timeline: GenerationTimeline) -> Harness<Feed> {
    let host = FakeHost { file_offer: offer, reduced: true, ..FakeHost::default() };
    Harness::mount(Feed { host, timeline, mode }, view, (800.0, 1200.0), false)
}

fn button<S: 'static>(h: &Harness<S>, name: &str) -> Node {
    h.by_role("button", name).unwrap_or_else(|| panic!("a button named {name:?}"))
}

fn asked(paths: &[(FileAction, &str)]) -> Vec<(FileAction, String)> {
    paths.iter().map(|(action, path)| (*action, (*path).to_owned())).collect()
}

fn produced(path: &str, operation: &str) -> serde_json::Value {
    json!({ "target": path, "producedFile": { "relativePath": path, "operation": operation, "bytes": 640 } })
}

/// ts: clicking file targets and produced-file badges in TrailRow opens the file for read, write, edit, and move steps
#[test]
fn file_names_and_badges_open_the_file() {
    let mut edited = produced("main/handlers/workspaces.ts", "edited");
    edited["lineChanges"] = json!({ "additions": 24, "deletions": 3 });
    let steps = vec![
        tool(0, "read_file", "completed", json!({ "target": "renderer/components/activity-feed.tsx" })),
        tool(1, "edit_file", "completed", edited),
        tool(2, "write_file", "completed", produced("renderer/lib/ipc.ts", "written")),
        tool(3, "move_file", "completed", json!({ "target": "docs/renamed.md" })),
    ];
    let mut h = mount(ALL, WorkDetailsMode::Detailed, timeline_of("completed", steps, json!({})));
    let names = [
        "renderer/components/activity-feed.tsx",
        "main/handlers/workspaces.ts",
        "File edited · workspaces.ts",
        "renderer/lib/ipc.ts",
        "File written · ipc.ts",
        "docs/renamed.md",
    ];
    for name in names {
        let control = button(&h, name);
        assert!(control.info.focusable, "{name:?} is a Tab stop");
        h.click_node(&control);
    }
    assert!(button(&h, "Actions for main/handlers/workspaces.ts").info.focusable);
    assert_eq!(
        h.state().host.file_actions,
        asked(&[
            (FileAction::Open, "renderer/components/activity-feed.tsx"),
            (FileAction::Open, "main/handlers/workspaces.ts"),
            (FileAction::Open, "main/handlers/workspaces.ts"),
            (FileAction::Open, "renderer/lib/ipc.ts"),
            (FileAction::Open, "renderer/lib/ipc.ts"),
            (FileAction::Open, "docs/renamed.md"),
        ])
    );
}

/// ts: row action menu exposes Open file and platform-aware reveal action
#[test]
fn the_row_menu_opens_the_file_and_shows_it_in_its_folder() {
    let path = "main/handlers/workspaces.ts";
    for (mac, reveal) in [(true, "Show in Finder"), (false, "Show in folder")] {
        let steps = vec![tool(0, "edit_file", "completed", produced(path, "edited"))];
        let offer = FileActionsOffer { mac, ..ALL };
        let mut h = mount(offer, WorkDetailsMode::Detailed, timeline_of("completed", steps, json!({})));
        let name = format!("Actions for {path}");
        let trigger = button(&h, &name);
        h.click_node(&trigger);
        assert!(h.by_role("menuitem", reveal).is_some(), "{reveal:?} is offered");
        let open = h.by_role("menuitem", "Open file").expect("Open file");
        h.click_node(&open);
        assert_eq!(h.state().host.file_actions, asked(&[(FileAction::Open, path)]));
        assert!(h.by_role("menuitem", "Open file").is_none(), "choosing closes the menu");
        assert!(button(&h, &name).info.focused, "and focus is back on its button");

        // The same with the keys alone.
        h.press("Enter");
        h.press("Down");
        h.press("Down");
        h.press("Enter");
        assert_eq!(h.state().host.file_actions, asked(&[(FileAction::Open, path), (FileAction::Reveal, path)]));
    }
}

/// ts: delete_file, unsafe paths, pending steps, and collapsed ticker rows omit interactive file controls
#[test]
fn rows_without_a_file_to_open_have_no_file_controls() {
    let mut deleted = produced("tmp/scratch.log", "deleted");
    deleted["producedFile"]["bytes"] = json!(0);
    let steps = vec![
        tool(0, "delete_file", "completed", deleted),
        tool(1, "read_file", "completed", json!({ "target": "../outside.txt" })),
        tool(2, "read_file", "completed", json!({ "target": "/etc/passwd" })),
        tool(3, "edit_file", "pending", json!({ "label": "Edit file", "target": "src/app.ts" })),
    ];
    let h = mount(ALL, WorkDetailsMode::Detailed, timeline_of("completed", steps, json!({})));
    let buttons: Vec<_> = h.all_by_role("button").into_iter().filter_map(|b| b.info.key).collect();
    assert_eq!(buttons, ["feed-header"], "only the disclosure itself");
    assert!(h.by_label("Deleted tmp/scratch.log").is_some());

    // The collapsed ticker names the file without controls; a press opens the trail, no file.
    let running =
        timeline_of("running", vec![tool(0, "read_file", "completed", json!({ "target": "src/app.ts" }))], json!({}));
    let mut h = mount(ALL, WorkDetailsMode::Standard, running);
    let buttons: Vec<_> = h.all_by_role("button").into_iter().filter_map(|b| b.info.key).collect();
    assert_eq!(buttons, ["feed-header"]);
    h.click("feed-header");
    assert!(h.by_role("button", "src/app.ts").is_some(), "the open trail has the link");
    assert_eq!(h.state().host.file_actions, []);
}

/// ts: ActivityFeed degrades cleanly to open-only controls when onRevealFile is omitted
#[test]
fn without_a_folder_to_show_the_row_only_opens() {
    let steps = || vec![tool(0, "read_file", "completed", json!({ "target": "package.json" }))];
    let offer = FileActionsOffer { reveal: false, ..ALL };
    let mut h = mount(offer, WorkDetailsMode::Detailed, timeline_of("completed", steps(), json!({})));
    let link = button(&h, "package.json");
    h.click_node(&link);
    assert_eq!(h.state().host.file_actions, asked(&[(FileAction::Open, "package.json")]));
    let trigger = button(&h, "Actions for package.json");
    h.click_node(&trigger);
    let items: Vec<_> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items, ["Open file"]);

    // An owner with no workspace panel at all draws the plain line.
    let h = mount(FileActionsOffer::default(), WorkDetailsMode::Detailed, timeline_of("completed", steps(), json!({})));
    assert!(h.by_role("button", "package.json").is_none());
    assert!(h.by_role("button", "Actions for package.json").is_none());
}

/// The menu's button shows with the pointer or the keys on the row, and the menu closes with it.
#[test]
fn a_saved_replys_row_shows_its_menu_button_and_opens_its_file_through_the_transcript() {
    let steps = vec![tool(0, "read_file", "completed", json!({ "target": "src/app.ts" }))];
    let timeline = timeline_of("completed", steps, json!({}));
    let mut chat = host(json!([
        { "id": "u1", "role": "user", "content": "Read it", "createdAt": 1 },
        { "id": "a1", "role": "assistant", "content": "Done.", "createdAt": 2, "timeline": timeline },
    ]));
    chat.reduced = true;
    chat.file_offer = ALL;
    let mut h = mount_chat(chat);
    let header =
        h.elements().into_iter().filter_map(|e| e.key).find(|k| k.ends_with("-header") && k.contains("activity"));
    h.click(&header.expect("the reply's activity feed"));
    let trigger = button(&h, "Actions for src/app.ts");
    assert!(trigger.info.opacity < 0.01, "the button waits for the pointer");
    let link = button(&h, "src/app.ts");
    h.hover_at(link.center().0, link.center().1);
    h.settle();
    let trigger = button(&h, "Actions for src/app.ts");
    assert!(trigger.info.opacity > 0.99, "it shows with the pointer on the row");
    h.click_node(&trigger);
    let reveal = h.by_role("menuitem", "Show in Finder").expect("a kept row draws its menu at once");
    h.click_node(&reveal);
    h.click_node(&link);
    assert_eq!(h.state().file_actions, asked(&[(FileAction::Reveal, "src/app.ts"), (FileAction::Open, "src/app.ts")]));
}

/// In Cards the same rows stand in the card's work trace.
#[test]
fn the_rows_of_a_cards_work_trace_open_their_files_too() {
    let steps = vec![tool(0, "read_file", "completed", json!({ "target": "src/app.ts" }))];
    let mut chat = host(json!([
        { "id": "u1", "role": "user", "content": "Read it", "createdAt": 1 },
        { "id": "a1", "role": "assistant", "content": "Done.", "createdAt": 2,
          "timeline": timeline_of("completed", steps, json!({})) },
    ]));
    chat.reduced = true;
    chat.file_offer = ALL;
    chat.chat_view_style = ChatViewStyle::Cards;
    let mut h = mount_chat(chat);
    let trigger = h
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|key| key.starts_with("turn-work-trace-trigger-"))
        .expect("the card's work trace button");
    h.click(&trigger);
    h.settle();
    h.click_node(&button(&h, "Actions for src/app.ts"));
    h.settle();
    h.click_node(&h.by_role("menuitem", "Show in Finder").expect("the row's menu"));
    h.settle();
    h.click_node(&button(&h, "src/app.ts"));
    assert_eq!(h.state().file_actions, asked(&[(FileAction::Reveal, "src/app.ts"), (FileAction::Open, "src/app.ts")]));
}
