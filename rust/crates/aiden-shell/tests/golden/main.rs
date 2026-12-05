//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each scene renders at 1280×800 and 600×800 (where the scene exists at that size), light and
//! dark, at the golden render scale. The accessibility tree is checked against the React
//! `tree.json` under `rust/parity/reference/shell-view/<story>/<variant>/` once captured, and
//! against the Rust-owned `rune-tree.json` beside it until then (`AIDEN_BLESS_GOLDENS=1` writes a
//! missing one). Pixels would compare to a React `reference.png` on macOS, but none is captured
//! for this shard yet (see [`every_story_has_a_react_pixel_reference`]), so visual parity is
//! unverified; `AIDEN_SNAP_DIR` writes each render there as `w2-shell-view-<story>-<variant>.png`.
//!
//! Every scene also checks the v0.1 chrome rules: no Profile button and no window controls (D10,
//! D23), and the chat title menu offers exactly Rename… and Copy title.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_rune_test::golden::{assert_pixels, assert_tree, reference_dir};
use aiden_rune_test::{Harness, RENDER_SCALE};
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::fake::FakeShell;
use aiden_shell::host::{ChipData, GitInfo, ShellUi, SidebarChat, TopBarData};
use aiden_shell::sidebar::{ADD_WORKSPACE_KEY, PROFILE_KEY, SETTINGS_KEY};
use aiden_shell::split::{TOGGLE_KEY, chat_shell};
use aiden_shell::top_bar::TITLE_KEY;
use aiden_shell::window_controls::WINDOW_CONTROLS_KEY;
use aiden_shell_core::sidebar::SidebarView;
use aiden_ui::platform::Host;
use rune::{Cx, El};

const SHARD: &str = "shell-view";
const WIDE: (f32, f32) = (1280.0, 800.0);
const COMPACT: (f32, f32) = (600.0, 800.0);
const NOW: f64 = 10_000_000.0;

/// `aiden-light-14-1280x800`, `aiden-dark-14-600x800`, ….
fn variant(dark: bool, size: (f32, f32)) -> String {
    format!("aiden-{}-14-{}x{}", if dark { "dark" } else { "light" }, size.0, size.1)
}

fn host() -> Host {
    if cfg!(target_os = "macos") { Host::MacOs } else { Host::Linux }
}

/// The conversation page stand-in: an empty main region.
fn page() -> El {
    rune::el().key("conversation").role("main").label("Conversation").grow(1.0).w_full()
}

fn view(s: &FakeShell, cx: &mut Cx<FakeShell>) -> El {
    chat_shell(s, cx, page())
}

fn chip(name: &str, git: Option<GitInfo>) -> ChipData {
    ChipData {
        name: name.to_owned(),
        folder_path: Some(format!("/Users/me/{name}")),
        access: true,
        git,
        no_workspace: false,
    }
}

fn branch(name: &str) -> Option<GitInfo> {
    Some(GitInfo { is_repo: true, branch: Some(name.to_owned()), detached: false })
}

/// A shell at `size` with nothing in it: the first launch.
fn empty(size: (f32, f32), dark: bool) -> FakeShell {
    let mut s = FakeShell::new(host(), size);
    s.ui = ShellUi::new(host(), size, size.0 < 700.0, 272.0);
    s.ui.dark = dark;
    s.data.now = NOW;
    s
}

fn chat(id: &str, ws: &str, title: &str, minutes_ago: f64) -> SidebarChat {
    SidebarChat::new(id, ws, title, NOW - minutes_ago * 60_000.0)
}

/// Three workspaces: Aiden (seven chats, expanded: four shown and Show 3 more), Notes
/// (collapsed) and Site (expanded, one chat). The first chat is open.
fn three_workspaces(size: (f32, f32), dark: bool) -> FakeShell {
    let mut s = empty(size, dark);
    s.data.workspaces = vec![
        FakeShell::workspace("w1", "Aiden", 1.0),
        FakeShell::workspace("w2", "Notes", 2.0),
        FakeShell::workspace("w3", "Site", 3.0),
    ];
    let titles = ["Fix the build", "Sidebar polish", "Release notes", "Flaky e2e", "Icons", "Docs pass", "Old spike"];
    s.data.chats =
        titles.iter().enumerate().map(|(i, t)| chat(&format!("c{}", i + 1), "w1", t, 5.0 + i as f64 * 90.0)).collect();
    s.data.chats.push(chat("n1", "w2", "Outline", 600.0));
    s.data.chats.push(chat("n2", "w2", "Draft post", 3000.0));
    s.data.chats.push(chat("s1", "w3", "Landing page", 20_000.0));
    s.data.open_chat = Some("c1".into());
    s.ui.expanded.insert("w1".into());
    s.ui.expanded.insert("w3".into());
    s.top = TopBarData {
        chat_id: Some("c1".into()),
        title: "Fix the build".into(),
        persisted: true,
        workspace: Some(chip("Aiden", branch("main"))),
    };
    s
}

/// One workspace whose rows show every state: working, needs approval, needs input, unread,
/// failed and idle.
fn row_states(size: (f32, f32), dark: bool) -> FakeShell {
    let mut s = three_workspaces(size, dark);
    s.data.workspaces.truncate(1);
    let mut rows = vec![
        chat("c1", "w1", "Fix the build", 1.0),
        chat("c2", "w1", "Run migrations", 4.0),
        chat("c3", "w1", "Pick a name", 9.0),
        chat("c4", "w1", "Release notes", 60.0),
        chat("c5", "w1", "Flaky e2e", 120.0),
        chat("c6", "w1", "Icons", 2000.0),
    ];
    rows[0].state = ChatRowState::Working;
    rows[0].busy = true;
    rows[1].state = ChatRowState::NeedsApproval;
    rows[2].state = ChatRowState::NeedsInput;
    rows[3].unread = true;
    rows[4].failed = true;
    s.data.chats = rows;
    s.ui.revealed.insert("w1".into());
    s
}

/// Mounts at the golden scale and settles; a compact window opens its sheet when asked.
fn mount(s: FakeShell, open_sheet: bool) -> Harness<FakeShell> {
    let (size, dark) = (s.ui.viewport, s.ui.dark);
    let mut h = Harness::mount_scaled(s, view, size, dark, RENDER_SCALE);
    h.settle();
    if open_sheet && size.0 < 700.0 {
        assert!(h.click(TOGGLE_KEY), "the compact window opens its sidebar sheet");
        h.settle();
    }
    h
}

/// Clicks the menu item named `name` in the open menu.
fn choose(h: &mut Harness<FakeShell>, name: &str) {
    let item = h
        .all_by_role("menuitem")
        .into_iter()
        .find(|n| n.name() == Some(name))
        .unwrap_or_else(|| panic!("no menu item {name:?}"));
    h.click_node(&item);
    h.settle();
}

/// The v0.1 chrome rules every render keeps.
fn chrome_rules(h: &mut Harness<FakeShell>) {
    let keys: Vec<String> = h.elements().into_iter().filter_map(|e| e.key).collect();
    for banned in [PROFILE_KEY, WINDOW_CONTROLS_KEY] {
        assert!(
            !keys.iter().any(|k| k == banned || k.ends_with(&format!("/{banned}"))),
            "{banned} must not render in v0.1"
        );
    }
    assert!(h.by_role("button", "Profile").is_none(), "no Profile button (D10)");
    for name in ["Minimize", "Maximize", "Close window"] {
        assert!(h.by_role("button", name).is_none(), "no {name} control (D23)");
    }
}

/// Checks one render against its references and writes the PNG when asked.
fn check(h: &mut Harness<FakeShell>, story: &str, size: (f32, f32)) {
    chrome_rules(h);
    let dark = h.state().ui.dark;
    let variant = variant(dark, size);
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_BLESS_GOLDENS", "AIDEN_SNAP_DIR"]);
    let dir = reference_dir(SHARD, story, &variant);
    let tree = h.tree();
    let stored = dir.join("rune-tree.json");
    let expected = match std::fs::read_to_string(&stored).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(v) => v,
        None if env.get("AIDEN_BLESS_GOLDENS").is_some() => {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&stored, format!("{}\n", serde_json::to_string_pretty(&tree).unwrap())).unwrap();
            tree.clone()
        }
        None => panic!("{} is missing; run with AIDEN_BLESS_GOLDENS=1 to write it", stored.display()),
    };
    assert_tree(&tree, &dir, &expected);
    if let Some(snap) = h.snap() {
        if let Some(out) = env.get("AIDEN_SNAP_DIR") {
            snap.write_png(&std::path::Path::new(out).join(format!("w2-shell-view-{story}-{variant}.png"))).unwrap();
        }
        assert_pixels(&snap, &dir, None);
    }
}

/// Renders `story` at each of `sizes`, light and dark.
fn each(story: &str, sizes: &[(f32, f32)], run: impl Fn((f32, f32), bool) -> Harness<FakeShell>) {
    for &size in sizes {
        for dark in [false, true] {
            let mut h = run(size, dark);
            check(&mut h, story, size);
        }
    }
}

#[test]
fn empty_first_launch() {
    each("shell-empty", &[WIDE, COMPACT], |size, dark| {
        let h = mount(empty(size, dark), true);
        assert!(h.by_key(SETTINGS_KEY).is_some(), "the footer holds Settings alone");
        h
    });
}

#[test]
fn three_workspaces_expanded_collapsed_and_show_more() {
    each("shell-workspaces", &[WIDE, COMPACT], |size, dark| {
        let h = mount(three_workspaces(size, dark), true);
        assert!(h.by_role("button", "Show 3 more").is_some(), "Aiden shows four chats and Show 3 more");
        assert!(h.by_role("button", "Outline").is_none(), "Notes is collapsed");
        assert!(h.by_role("button", "Landing page").is_some(), "Site is expanded");
        h
    });
}

#[test]
fn recent_view() {
    each("shell-recent", &[WIDE, COMPACT], |size, dark| {
        let mut s = three_workspaces(size, dark);
        s.ui.view = SidebarView::Recent;
        mount(s, true)
    });
}

#[test]
fn row_states_including_working() {
    each("shell-row-states", &[WIDE, COMPACT], |size, dark| mount(row_states(size, dark), true));
}

#[test]
fn collapsed_sidebar() {
    each("shell-collapsed", &[WIDE], |size, dark| {
        let mut h = mount(three_workspaces(size, dark), false);
        assert!(h.click(TOGGLE_KEY));
        h.settle();
        assert_eq!(h.by_key(TOGGLE_KEY).unwrap().name(), Some("Show sidebar"));
        h
    });
}

#[test]
fn compact_sheet() {
    each("shell-compact-sheet", &[COMPACT], |size, dark| {
        let h = mount(three_workspaces(size, dark), true);
        assert!(h.by_role("button", "Close sidebar").is_some());
        h
    });
}

#[test]
fn rename_dialog() {
    each("shell-rename-dialog", &[WIDE, COMPACT], |size, dark| {
        let mut h = mount(three_workspaces(size, dark), false);
        assert!(h.click(TITLE_KEY));
        h.settle();
        choose(&mut h, "Rename…");
        assert!(h.by_role("dialog", "Rename chat").is_some());
        h
    });
}

#[test]
fn delete_dialog() {
    each("shell-delete-dialog", &[WIDE, COMPACT], |size, dark| {
        let mut h = mount(three_workspaces(size, dark), true);
        assert!(h.click("chat-c2-more"));
        h.settle();
        choose(&mut h, "Delete");
        assert_eq!(h.all_by_role("alertdialog").len(), 1, "the delete confirmation is open");
        h
    });
}

#[test]
fn add_workspace_menu() {
    each("shell-add-workspace-menu", &[WIDE, COMPACT], |size, dark| {
        let mut h = mount(three_workspaces(size, dark), true);
        assert!(h.click(ADD_WORKSPACE_KEY));
        h.settle();
        let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
        assert_eq!(items.len(), 2, "{items:?}");
        h
    });
}

/// The top bar with its title menu open: exactly Rename… and Copy title.
fn top_bar(chip_data: ChipData) -> impl Fn((f32, f32), bool) -> Harness<FakeShell> {
    move |size, dark| {
        let mut s = three_workspaces(size, dark);
        s.top.workspace = Some(chip_data.clone());
        let mut h = mount(s, false);
        assert!(h.click(TITLE_KEY));
        h.settle();
        let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
        assert_eq!(items, ["Rename…", "Copy title"], "the title menu offers exactly two items");
        h
    }
}

#[test]
fn top_bar_normal() {
    each("topbar-normal", &[WIDE, COMPACT], top_bar(chip("Aiden", branch("main"))));
}

#[test]
fn top_bar_detached_head() {
    each(
        "topbar-detached",
        &[WIDE, COMPACT],
        top_bar(chip("Aiden", Some(GitInfo { is_repo: true, branch: None, detached: true }))),
    );
}

#[test]
fn top_bar_not_a_repo() {
    each(
        "topbar-not-repo",
        &[WIDE, COMPACT],
        top_bar(chip("Scratch", Some(GitInfo { is_repo: false, branch: None, detached: false }))),
    );
}

/// The pixel gap, stated rather than skipped: no React `reference.png` has been captured for this
/// shard yet (`rust/tools/reference-shots/run.mjs` drives only the design shard's component
/// sink, not the per-package `/__reference-story.html` stories), so the goldens above compare
/// the tree with the Rust-owned `rune-tree.json` only and visual parity with React is unverified.
/// `cargo test --test golden -- --ignored` lists every story still missing its reference; drop
/// the `ignore` once the shard's references are captured and its pixels pass.
#[test]
#[ignore = "React pixel references for this shard are not captured yet; visual parity is unverified"]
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
