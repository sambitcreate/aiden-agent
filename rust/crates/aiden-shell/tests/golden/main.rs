//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Every shell-view story renders at the manifest windows (1280×800 and 600×800 where captured),
//! light and dark, under the 2x render contract through [`Harness::mount_golden`], fed the same
//! `rust/parity/fixtures/shell-view/stories/<story>.json` data the React story answered its IPC
//! reads from. [`assert_story`] compares the accessibility tree with the React `tree.json`, the
//! manifest rects and the pixels against `reference.png`.
//!
//! Every scene also checks the chrome rules: no window controls (D23), and the chat title menu
//! offers Rename…, Duplicate chat (v0.2) and Copy title. The host has the desktop's sidebar with
//! Scheduled and Profile, as the React references captured with `--milestone v1.0` do (the stub's
//! capabilities leave Bots and Images off). The Device connections popover is aiden-feature-peers'
//! and stays out of this shard on both sides (`lib/v01-hidden.mjs`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_core::EnvSnapshot;
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story, reference_dir, story_fixture};
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::dialogs::{open_delete, open_rename};
use aiden_shell::fake::FakeShell;
use aiden_shell::host::OpenMenu;
use aiden_shell::host::{ChipData, GitInfo, ShellUi, SidebarChat, TopBarData};
use aiden_shell::menus::open_menu;
use aiden_shell::sidebar::{ADD_WORKSPACE_MENU_KEY, PROFILE_KEY, SETTINGS_KEY};
use aiden_shell::split::{TOGGLE_KEY, chat_shell, split_event};
use aiden_shell::top_bar::{TITLE_KEY, TITLE_MENU};
use aiden_shell::window_controls::WINDOW_CONTROLS_KEY;
use aiden_shell_core::sidebar::{SidebarView, SidebarWorkspace};
use aiden_shell_core::split::SplitEvent;
use aiden_ui::platform::Host;
use rune::{Cx, El};
use serde_json::Value;

const SHARD: &str = "shell-view";

/// The page stand-in: an empty main region (the story mounts the shell around it).
fn page() -> El {
    rune::el().key("conversation").role("main").label("Conversation").grow(1.0).w_full()
}

fn view(s: &FakeShell, cx: &mut Cx<FakeShell>) -> El {
    chat_shell(s, cx, page())
}

fn host() -> Host {
    if cfg!(target_os = "macos") { Host::MacOs } else { Host::Linux }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn number(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn git_info(v: &Value) -> Option<GitInfo> {
    v.as_object().map(|_| GitInfo {
        is_repo: v.get("isRepo").and_then(Value::as_bool).unwrap_or(false),
        branch: v.get("branch").and_then(Value::as_str).map(str::to_owned),
        detached: v.get("detached").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// The host the React story used: everything the fixture's IPC reads answer (workspaces, chats
/// and their row states, the saved sidebar and Git), plus the open chat the story passes.
fn fixture_host(story: &str, size: (f32, f32), dark: bool, active: Option<&str>) -> FakeShell {
    let fixture = story_fixture(SHARD, story);
    let channels = &fixture["channels"];
    let mut s = FakeShell::new(host(), size);
    s.ui = ShellUi::new(host(), size, size.0 < 700.0, 272.0);
    s.ui.dark = dark;
    s.data.caps = aiden_shell::host::NavCapabilities { profile: true, ..aiden_shell::host::NavCapabilities::V0_3 };
    s.duplicate = true;
    s.data.now = number(&fixture, "now");
    s.data.workspaces = list(&channels["workspaces:list"])
        .iter()
        .map(|w| SidebarWorkspace {
            id: text(w, "id"),
            name: text(w, "name"),
            folder_path: w.get("folderPath").and_then(Value::as_str).map(str::to_owned),
            worktree_branch: None,
            no_workspace: w.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false),
            created_at: number(w, "createdAt"),
            updated_at: number(w, "updatedAt"),
        })
        .collect();
    let markers = &channels["chats:readMarkers"];
    let baseline = markers.get("baselineAt").and_then(Value::as_f64).unwrap_or(0.0);
    s.data.chats = list(&channels["chats:list"])
        .iter()
        .map(|c| {
            let id = text(c, "id");
            let mut row =
                SidebarChat::new(&id, &text(c, "workspaceId"), &text(c, "title"), number(c, "lastActivityAt"));
            row.created_at = number(c, "createdAt");
            if c.get("generating").and_then(Value::as_bool) == Some(true) {
                row.state = ChatRowState::Working;
                row.busy = true;
            }
            if c.get("pendingApproval").and_then(Value::as_bool) == Some(true) {
                row.state = ChatRowState::NeedsApproval;
            }
            if c.get("pendingQuestion").and_then(Value::as_bool) == Some(true) {
                row.state = ChatRowState::NeedsInput;
            }
            row.failed = c.get("lastRunFailed").and_then(Value::as_bool) == Some(true);
            let seen = markers["readThrough"].get(&id).and_then(Value::as_f64).unwrap_or(baseline);
            let newest = c.get("lastAssistantAt").and_then(Value::as_f64);
            row.unread = c.get("unread").and_then(Value::as_bool) == Some(true) || newest.is_some_and(|t| t > seen);
            row
        })
        .collect();
    let sidebar = &channels["settings:get"]["sidebar"];
    if sidebar.get("view").and_then(Value::as_str) == Some("recent") {
        s.ui.view = SidebarView::Recent;
    }
    for id in list(&sidebar["expandedWorkspaceIds"]) {
        if let Some(id) = id.as_str() {
            s.ui.expanded.insert(id.to_owned());
        }
    }
    s.data.new_agent_disabled = active.is_none();
    if let Some(active) = active {
        let chat = s.data.chats.iter().find(|c| c.id == active).expect("the fixture holds the open chat");
        let workspace = s.data.workspaces.iter().find(|w| w.id == chat.workspace_id);
        s.data.open_chat = Some(active.to_owned());
        s.top = TopBarData {
            chat_id: Some(active.to_owned()),
            title: chat.title.clone(),
            persisted: true,
            workspace: workspace.map(|w| ChipData {
                name: w.name.clone(),
                folder_path: w.folder_path.clone(),
                access: true,
                git: git_info(&channels["workspaces:gitInfo"]),
                no_workspace: w.no_workspace,
            }),
        };
    }
    s
}

/// The chrome rules every render keeps.
fn chrome_rules(h: &mut Harness<FakeShell>) {
    let keys: Vec<String> = h.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(
        !keys.iter().any(|k| k == WINDOW_CONTROLS_KEY || k.ends_with(&format!("/{WINDOW_CONTROLS_KEY}"))),
        "{WINDOW_CONTROLS_KEY} must not render in the shell (D23)"
    );
    for name in ["Minimize", "Maximize", "Close window"] {
        assert!(h.by_role("button", name).is_none(), "no {name} control (D23)");
    }
}

/// Mounts `story` at every captured window, light and dark, runs the manifest steps through
/// `act`, and asserts tree, rects and pixels against the React reference.
fn golden_story(story: &str, active: Option<&str>, act: impl Fn(&mut Harness<FakeShell>)) {
    let env = EnvSnapshot::capture(["AIDEN_SNAP_DIR", "AIDEN_SNAP_FIRST"]);
    let manifest = StoryManifest::load(SHARD, story);
    for window in manifest.windows() {
        for dark in [false, true] {
            let host = fixture_host(story, window.viewport, dark, active);
            let mut h = Harness::mount_golden(host, view, window.viewport, dark);
            act(&mut h);
            h.settle();
            chrome_rules(&mut h);
            let variant = window.variant(dark);
            let first = env.get("AIDEN_SNAP_FIRST").is_some();
            if first && let Some(dir) = env.get("AIDEN_SNAP_DIR") {
                let _ = h.snap_to(std::path::Path::new(dir).join(format!("w2-shell-view-{story}-{variant}.png")));
            }
            assert_story(&mut h, SHARD, story, &variant, false);
            if !first && let Some(dir) = env.get("AIDEN_SNAP_DIR") {
                let _ = h.snap_to(std::path::Path::new(dir).join(format!("w2-shell-view-{story}-{variant}.png")));
            }
        }
    }
}

/// The manifest's compact step: open the sidebar sheet.
fn open_sheet(h: &mut Harness<FakeShell>) {
    if h.viewport().0 < 700.0 {
        toggle_sidebar(h);
    }
}

/// Applies the toggle as the click would (its click cannot be used: the pointer would stay over
/// the button and keep a hover fill the parked React pointer never has).
fn toggle_sidebar(h: &mut Harness<FakeShell>) {
    h.update(|s, tx| split_event(s, SplitEvent::Toggle, tx));
    h.settle();
}

#[test]
fn empty_first_launch() {
    golden_story("shell-empty", None, |h| {
        open_sheet(h);
        assert!(h.by_key(PROFILE_KEY).is_some(), "the footer holds Profile");
        assert!(h.by_key(SETTINGS_KEY).is_some(), "the footer holds Settings");
        assert!(h.by_role("button", "New Agent").is_some());
    });
}

#[test]
fn three_workspaces_expanded_collapsed_and_show_more() {
    golden_story("shell-workspaces", Some("c1"), |h| {
        open_sheet(h);
        assert!(h.by_role("button", "Show 3 more").is_some(), "Aiden shows four chats and Show 3 more");
        assert!(h.by_role("button", "Outline").is_none(), "Notes is collapsed");
        assert!(h.by_role("button", "Landing page").is_some(), "Site is expanded");
    });
}

#[test]
fn recent_view() {
    golden_story("shell-recent", Some("c1"), open_sheet);
}

#[test]
fn row_states_including_working() {
    golden_story("shell-row-states", Some("c1"), |h| {
        open_sheet(h);
        // The manifest's Show 2 more step: the fixture is one Aiden workspace with six rows.
        h.update(|s, _| {
            s.ui.revealed.insert("w1".to_owned());
        });
        h.settle();
        assert!(h.by_role("image", "Working").is_some(), "Working draws its activity mark");
        assert!(h.by_role("image", "Needs approval").is_some());
        assert!(h.by_role("image", "Failed").is_some());
    });
}

#[test]
fn collapsed_sidebar() {
    golden_story("shell-collapsed", Some("c1"), |h| {
        toggle_sidebar(h);
        assert_eq!(h.by_key(TOGGLE_KEY).unwrap().name(), Some("Show sidebar"));
    });
}

#[test]
fn compact_sheet() {
    golden_story("shell-compact-sheet", Some("c1"), |h| {
        toggle_sidebar(h);
        assert!(h.by_role("button", "Close sidebar").is_some());
    });
}

#[test]
fn rename_dialog() {
    golden_story("shell-rename-dialog", Some("c1"), |h| {
        h.update(|s, tx| open_rename(s, "c1", "Fix the build", true, Some(TITLE_KEY), tx));
        h.settle();
        assert!(h.by_role("dialog", "Rename chat").is_some());
    });
}

#[test]
fn delete_dialog() {
    golden_story("shell-delete-dialog", Some("c1"), |h| {
        open_sheet(h);
        h.update(|s, tx| {
            open_delete(s, vec![("c2".to_owned(), "Sidebar polish".to_owned())], None, Some("chat-c2-more"), tx);
        });
        h.settle();
        assert_eq!(h.all_by_role("alertdialog").len(), 1, "the delete confirmation is open");
    });
}

#[test]
fn add_workspace_menu() {
    golden_story("shell-add-workspace-menu", Some("c1"), |h| {
        open_sheet(h);
        h.update(|s, tx| {
            open_menu(s, OpenMenu::AddWorkspace, ADD_WORKSPACE_MENU_KEY, Some("open-folder"), false, tx);
        });
        h.settle();
        let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
        assert_eq!(items, ["Open folder as workspace…", "New empty workspace"], "{items:?}");
    });
}

/// The top bar with its title menu open: Rename…, Duplicate chat and Copy title
/// (`ChatTitleMenu` in `chat-top-bar.tsx`; Duplicate chat ships in v0.2).
fn open_title_menu(h: &mut Harness<FakeShell>) {
    h.update(|s, tx| open_menu(s, OpenMenu::Title, TITLE_MENU, Some("rename"), false, tx));
    h.settle();
    let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items, ["Rename…", "Duplicate chat", "Copy title"], "the title menu offers three items");
}

#[test]
fn top_bar_normal() {
    golden_story("topbar-normal", Some("c1"), open_title_menu);
}

#[test]
fn top_bar_detached_head() {
    golden_story("topbar-detached", Some("c1"), open_title_menu);
}

#[test]
fn top_bar_not_a_repo() {
    golden_story("topbar-not-repo", Some("c1"), open_title_menu);
}

/// The pixel gap, stated rather than skipped: every shell-view variant must have its React
/// `reference.png` (captured by `rust/tools/reference-shots`), so no story compares pixels
/// against a Rust-owned snapshot.
#[test]
fn every_story_has_a_react_pixel_reference() {
    let root = reference_dir(SHARD, "", "");
    let mut missing = Vec::new();
    let mut stories: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().filter(|e| e.path().is_dir()).collect();
    stories.sort_by_key(std::fs::DirEntry::path);
    for story in stories {
        for variant in std::fs::read_dir(story.path()).unwrap().flatten().filter(|e| e.path().is_dir()) {
            if !variant.path().join("reference.png").exists() {
                missing.push(variant.path().strip_prefix(&root).unwrap().display().to_string());
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} story variants have no React reference.png:\n{}",
        missing.len(),
        missing.join("\n")
    );
}

/// REVIEW-W1-15: TS plays `GeneratedTitleReveal` in the renamed chat's sidebar row, never the
/// header. The row's accessible name stays the plain title; the reveal's characters are hidden
/// from assistive tech and only the matching chat's row draws them.
#[test]
fn generated_title_reveal_plays_in_the_chat_sidebar_row() {
    use aiden_shell::top_bar_presence::{TITLE_REVEAL_KEY, TitleReveal};
    let mut s = fixture_host("shell-workspaces", (1280.0, 800.0), false, Some("c1"));
    s.reveal = Some(TitleReveal::new("c1", "Fix the build", "Fix the flaky build"));
    let mut h = Harness::mount_golden(s, view, (1280.0, 800.0), false);
    h.settle();
    let reveal = h.by_key(TITLE_REVEAL_KEY).expect("the renamed chat's row draws the reveal");
    assert!(reveal.info.rect[1] > 150.0, "the reveal sits in the sidebar list, not the 52 pt header");
    assert_eq!(h.by_key("chat-c1").expect("row").name(), Some("Fix the build"), "the row keeps the name");
    assert_eq!(h.all_by_role("heading").iter().filter(|n| n.name() == Some("Fix the build")).count(), 1);

    let mut s = fixture_host("shell-workspaces", (1280.0, 800.0), false, Some("c1"));
    s.reveal = Some(TitleReveal::new("c2", "Sidebar polish", "Sidebar polish v2"));
    let mut h = Harness::mount_golden(s, view, (1280.0, 800.0), false);
    h.settle();
    assert!(h.by_key(TITLE_REVEAL_KEY).is_some(), "the matching row still draws it");
    assert_eq!(h.by_key("chat-c2").expect("row").name(), Some("Sidebar polish"));
}
