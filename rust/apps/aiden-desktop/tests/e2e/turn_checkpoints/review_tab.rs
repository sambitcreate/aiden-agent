//! port-of: renderer/components/review-panel.test.tsx
//!
//! Review's Turn tab over turns the real app recorded (`TurnDiffPanel`, `review-panel.tsx`): the
//! picker, a turn's files and diff, its reverse patch and its rollback.
//!
//! Loopback only; real Git in temporary repositories, never the person's.

use aiden_desktop::environment_ui::ReviewSubtab;
use aiden_desktop::git_review_ui::review_diff::comments::CARD;
use aiden_desktop::git_review_ui::{
    REVIEW_FILE_ROW_PREFIX, TURN_CANCEL_KEY, TURN_CONFIRM_KEY, TURN_COPY_KEY, TURN_ROLLBACK_KEY,
};
use aiden_shell::host::TopBarToolTab;

use super::rollback::{AFTER, BEFORE, MAIN_CHECKOUT, SHARED, change_files, in_worktree, read, seed};
use super::*;
use crate::composer_chips::send_as;
use crate::git_review::comments::{HEADER, click_number, label};
use crate::git_review::set_theme;

const PICKER: &str = "Select turn checkpoint";

fn open_turn_tab(app: &mut AppHarness) {
    app.h.update(|s, tx| {
        s.show_environment_tools(TopBarToolTab::Review, Some(ReviewSubtab::Changes), None, tx);
    });
    app.pump();
    app.click_role("tab", "Turn");
}

/// Waits for the tab to show the turn `picked` with `files`, and the diff of the first one.
fn shows(app: &mut AppHarness, picked: &str, files: &[&str]) {
    app.wait_until(&format!("{picked} with {files:?}"), |a| {
        let row = |name: &&str| a.h.by_key(&format!("{REVIEW_FILE_ROW_PREFIX}{name}")).is_some();
        let listed =
            a.h.all_by_role("button")
                .into_iter()
                .filter(|n| n.name().is_some_and(|name| name.contains(", changed in this turn")));
        a.has_text(picked) && files.iter().all(row) && listed.count() == files.len() && a.state().git.diff.is_some()
    });
}

fn drawn(app: &AppHarness) -> &str {
    app.state().git.diff.as_ref().map(|diff| diff.patch.as_str()).unwrap_or_default()
}

fn pick(app: &mut AppHarness, turn: &str) {
    app.click_role("combobox", PICKER);
    app.click_role("option", turn);
}

/// A second turn that touches nothing the first one did.
fn write_second(app: &mut AppHarness) {
    script(app, "And another", vec![write("second.txt", "second\n")], "Wrote the second.");
    app.send("And another");
    app.wait_for_reply("Wrote the second.");
    settled(app);
}

fn copied(app: &mut AppHarness, clipboard: &rune::clipboard::MemoryClipboard) -> String {
    app.click_key(TURN_COPY_KEY);
    app.wait_until("the copy", |a| a.button("Copied").is_some());
    clipboard.text().expect("the patch").to_string()
}

/// The newest turn opens first; the older one's patch applies to a copy of the worktree, and the tab
/// rolls both back, the newest before the older.
#[test]
fn an_older_turn_is_chosen_copied_and_rolled_back() {
    let (mut app, _, folder) = in_worktree(Options::default());
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    change_files(&mut app, "Change it");
    write_second(&mut app);

    open_turn_tab(&mut app);
    shows(&mut app, "Turn 2 \u{b7} 1 file", &["second.txt"]);
    assert!(drawn(&app).contains("+second"));
    app.click_role("combobox", PICKER);
    let options: Vec<String> =
        app.h.all_by_role("option").iter().filter_map(|option| option.name().map(str::to_owned)).collect();
    assert_eq!(options, ["Turn 2 \u{b7} 1 file", "Turn 1 \u{b7} 2 files"], "newest first");
    app.click_role("option", "Turn 1 \u{b7} 2 files");
    shows(&mut app, "Turn 1 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    app.click_key(&format!("{REVIEW_FILE_ROW_PREFIX}notes.txt"));
    app.wait_until("its diff", |a| drawn(a).contains("-two\n+changed by the turn"));

    let patch = copied(&mut app, &clipboard);
    let copy = app.root().join("copy");
    std::fs::create_dir_all(copy.join("docs")).unwrap();
    for name in ["notes.txt", "docs/new.txt", "second.txt"] {
        std::fs::copy(folder.join(name), copy.join(name)).unwrap();
    }
    git(&copy, &["init", "-q"]);
    let file = app.root().join("reverse.patch");
    std::fs::write(&file, patch).unwrap();
    git(&copy, &["apply", &file.to_string_lossy()]);
    assert_eq!((read(&copy, "notes.txt").as_str(), copy.join("docs/new.txt").exists()), (BEFORE, false));
    assert_eq!(read(&copy, "second.txt"), "second\n", "only this turn is taken back");
    app.advance_clock(2_100);
    app.wait_until("the button to say Copy again", |a| a.button("Copied").is_none());

    // The files are no longer those of the older turn's end.
    app.click_key(TURN_ROLLBACK_KEY);
    app.click_key(TURN_CONFIRM_KEY);
    app.wait_until("the refusal", |a| a.has_text_containing("files or HEAD changed after this turn finished"));
    assert_eq!(read(&folder, "notes.txt"), AFTER);

    pick(&mut app, "Turn 2 \u{b7} 1 file");
    shows(&mut app, "Turn 2 \u{b7} 1 file", &["second.txt"]);
    assert!(!app.has_text_containing("changed after this turn finished"), "that was about the other turn");
    app.click_key(TURN_ROLLBACK_KEY);
    app.click_key(TURN_CANCEL_KEY);
    assert!(folder.join("second.txt").exists(), "Cancel changes nothing");
    app.click_key(TURN_ROLLBACK_KEY);
    app.click_key(TURN_CONFIRM_KEY);
    app.wait_until("the rollback", |a| a.has_text("Turn 2 \u{b7} 1 file (rolled back)"));
    assert!(!folder.join("second.txt").exists());
    assert_eq!(read(&folder, "notes.txt"), AFTER, "the older turn stays");
    assert!(app.h.by_key(TURN_ROLLBACK_KEY).is_none(), "a turn is rolled back once");

    pick(&mut app, "Turn 1 \u{b7} 2 files");
    shows(&mut app, "Turn 1 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    app.click_key(TURN_ROLLBACK_KEY);
    app.click_key(TURN_CONFIRM_KEY);
    app.wait_until("the older rollback", |a| a.has_text("Turn 1 \u{b7} 2 files (rolled back)"));
    assert_eq!(git(&folder, &["status", "--porcelain"]), "");
    let kept = checkpoints(&app, &open_id(&app));
    assert!(kept.iter().all(|kept| kept.get("rolledBackAt").is_some()), "{kept:?}");
}

/// ts: ReviewPanel turn mode renders turn-scoped file changes and shows blocked rollback notice
#[test]
fn a_blocked_rollback_says_why_and_offers_the_patch() {
    let (mut app, id, folder) = in_worktree(Options::default());
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    change_files(&mut app, "Change it");
    // Something else in the working tree is not this turn's.
    std::fs::write(folder.join("later.txt"), "the person's\n").unwrap();
    open_turn_tab(&mut app);
    shows(&mut app, "Turn 1 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    assert!(drawn(&app).contains("+new"));

    let new = NewChat { workspace_id: Some(id), ..NewChat::default() };
    app.state().services.chats.create(new).expect("another chat");
    app.click_key(TURN_ROLLBACK_KEY);
    app.click_key(TURN_CONFIRM_KEY);
    app.wait_until("the refusal", |a| a.has_text(SHARED));
    assert_eq!(read(&folder, "notes.txt"), AFTER, "nothing was touched");
    assert!(app.button("View turn diff").is_none(), "the reply's footer was not asked");
    app.click_key("git-review-turn-blocked-copy");
    app.wait_until("the copy", |a| a.button("Copied").is_some());
    assert!(clipboard.text().expect("the patch").contains("+two"));
}

/// The counts under a reply open its own turn, not the newest; a newer turn doesn't take its
/// place, and the tab is not where the chat comes back.
#[test]
fn a_replys_counts_open_the_tab_at_its_turn_for_now() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    seed(app.workspace_dir());
    change_files(&mut app, "Change it");
    write_second(&mut app);
    app.click_button("2 files changed, 2 added and 1 removed lines");
    shows(&mut app, "Turn 1 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Turn);

    script(&app, "A third", vec![write("third.txt", "third\n")], "Wrote the third.");
    app.send("A third");
    app.wait_for_reply("Wrote the third.");
    settled(&mut app);
    app.click_role("combobox", PICKER);
    app.wait_until("the third turn in the list", |a| a.h.by_role("option", "Turn 3 \u{b7} 1 file").is_some());
    assert_eq!(drawn(&app).lines().filter(|line| *line == "+new").count(), 1, "the first turn stays on screen");
    app.press("Escape");

    // The arrows go through all three tabs and around.
    app.h.focus("review-subtab-turn");
    app.press("ArrowRight");
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Changes);
    app.press("ArrowLeft");
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Turn);
    shows(&mut app, "Turn 3 \u{b7} 1 file", &["third.txt"]);

    let chat = open_id(&app);
    let mut app = app.relaunch();
    open_chat(&mut app, &chat);
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Changes);
}

/// A line of a turn's diff takes a comment like any other, and the model gets those lines.
#[test]
fn a_line_of_a_turn_takes_a_comment() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    seed(app.workspace_dir());
    change_files(&mut app, "Change it");
    // By now the file says something else.
    std::fs::write(app.workspace_dir().join("notes.txt"), "one\nlater\n").unwrap();
    open_turn_tab(&mut app);
    shows(&mut app, "Turn 1 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    app.click_key(&format!("{REVIEW_FILE_ROW_PREFIX}notes.txt"));
    app.wait_until("its diff", |a| drawn(a).contains("+changed by the turn"));
    app.pump();
    click_number(&mut app, "/df0.n2/", "nn", false);
    assert_eq!(label(&app), Some("L2"));
    app.type_text("Why this?");
    app.click_key(CARD.add);
    let sent = format!(
        "Please address this review comment.\n\n{HEADER}\n\n### Review comment 1: notes.txt (L2, diff)\n\
         Comment: Why this?\n```diff\n+changed by the turn\n```"
    );
    let chat = open_id(&app);
    send_as(&mut app, &chat, &sent);
}

/// A turn that moved `HEAD` elsewhere shows its own files; the ones the move brought are counted.
#[test]
fn files_a_move_of_head_brought_are_left_out() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_path_buf();
    seed(&folder);
    git(&folder, &["checkout", "-q", "-b", "side"]);
    std::fs::write(folder.join("imported.txt"), "imported\n").unwrap();
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "-q", "-m", "Side"]);
    git(&folder, &["checkout", "-q", "main"]);
    git(&folder, &["commit", "-q", "--allow-empty", "-m", "Main goes on"]);
    let switch = json!({ "command": "git checkout -q side", "description": "Switches" });
    let calls = vec![call("run_command", &switch), write("own.txt", "own\n")];
    script(&app, "Switch and write", calls, "Switched.");
    app.send("Switch and write");
    app.wait_for_reply("Switched.");
    settled(&mut app);
    open_turn_tab(&mut app);
    app.wait_until("the turn's own file", |a| a.h.by_key(&format!("{REVIEW_FILE_ROW_PREFIX}own.txt")).is_some());
    assert!(app.h.by_key(&format!("{REVIEW_FILE_ROW_PREFIX}imported.txt")).is_none());
    assert!(app.has_text("Excluded 1 unrelated file from a Git HEAD change during this turn."));
}

/// What the tab says when there is nothing to compare, and when Git no longer has a turn.
#[test]
fn a_tab_without_a_diff_says_why() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_path_buf();
    app.send("Hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    settled(&mut app);
    open_turn_tab(&mut app);
    app.wait_until("no repository", |a| a.has_text("Not a Git repository"));
    assert!(app.has_text("Per-turn checkpoints are recorded automatically for Git workspaces."));

    // A repository made meanwhile: the next Git notice reads it again.
    seed(&folder);
    app.h.update(|s, _| {
        let workspace = s.top_bar_workspace_entry().expect("the workspace").id.clone();
        s.git_changed(&workspace);
    });
    app.wait_until("no turns", |a| a.has_text("No turn checkpoints yet"));
    assert!(app.has_text("Settled coding turns in this Git workspace will record per-turn checkpoints here."));

    app.send("Thanks");
    app.wait_until("the turn, by itself", |a| a.has_text("Turn 1 \u{b7} 0 files"));
    app.wait_until("its emptiness", |a| a.has_text("No file changes in this turn"));
    assert!(app.has_text("The working tree matched the pre-turn baseline checkpoint."));
    assert!(app.is_disabled("button", "Copy reverse patch") && app.is_disabled("button", "Rollback turn"));
    settled(&mut app);

    change_files(&mut app, "Change it");
    app.click_role("combobox", PICKER);
    app.wait_until("the second turn", |a| a.h.by_role("option", "Turn 2 \u{b7} 2 files").is_some());
    app.click_role("option", "Turn 2 \u{b7} 2 files");
    shows(&mut app, "Turn 2 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    // The names stay, but none is a state of the files any more.
    let blob = git(&folder, &["hash-object", "-w", "notes.txt"]);
    for name in refs(&folder) {
        git(&folder, &["update-ref", &name, blob.trim()]);
    }
    app.click_key(&format!("{REVIEW_FILE_ROW_PREFIX}notes.txt"));
    app.wait_until("the file's error", |a| a.has_text("Could not load file diff"));
    pick(&mut app, "Turn 1 \u{b7} 0 files");
    app.wait_until("the turn's error", |a| a.has_text("Could not load turn diff"));
}

/// Another chat's turns never stand under this one, and a draft has no Turn tab.
#[test]
fn each_chat_has_its_own_turns() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    seed(app.workspace_dir());
    change_files(&mut app, "Change it");
    let first = open_id(&app);
    chat_with_a_turn(&mut app, E2E_WORKSPACE_ID, "other-chat");
    open_turn_tab(&mut app);
    app.wait_until("the other chat's turn", |a| a.has_text("Turn 1 \u{b7} 0 files"));
    open_chat(&mut app, &first);
    open_turn_tab(&mut app);
    shows(&mut app, "Turn 1 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);

    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    app.h.update(|s, tx| {
        s.show_environment_tools(TopBarToolTab::Review, Some(ReviewSubtab::Changes), None, tx);
    });
    app.pump();
    assert!(app.h.by_role("tab", "Compare").is_some() && app.h.by_role("tab", "Turn").is_none());
}

/// The tab, light and dark: the list of turns, a turn's diff, a refusal and two empty states.
#[test]
fn turn_tab_snapshots_for_visual_review() {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let snap = |app: &mut AppHarness, name: &str| {
        for theme in [aiden_theme::AppearanceMode::Light, aiden_theme::AppearanceMode::Dark] {
            set_theme(app, theme);
            for _ in 0..60 {
                app.pump();
            }
            drop(app.h.snap_to(Path::new(&dir).join(format!("{name}-{theme:?}.png").to_lowercase())));
        }
    };
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    seed(app.workspace_dir());
    app.send("Hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    settled(&mut app);
    open_turn_tab(&mut app);
    app.wait_until("its emptiness", |a| a.has_text("No file changes in this turn"));
    snap(&mut app, "turn-no-changes");
    change_files(&mut app, "Change it");
    write_second(&mut app);
    pick(&mut app, "Turn 2 \u{b7} 2 files");
    shows(&mut app, "Turn 2 \u{b7} 2 files", &["docs/new.txt", "notes.txt"]);
    app.click_key(&format!("{REVIEW_FILE_ROW_PREFIX}notes.txt"));
    app.wait_until("its diff", |a| drawn(a).contains("+changed by the turn"));
    snap(&mut app, "turn-diff");
    app.click_role("combobox", PICKER);
    snap(&mut app, "turn-list");
    app.press("Escape");
    app.click_key(TURN_ROLLBACK_KEY);
    snap(&mut app, "turn-confirm");
    app.click_key(TURN_CONFIRM_KEY);
    app.wait_until("the refusal", |a| a.has_text(MAIN_CHECKOUT));
    snap(&mut app, "turn-blocked");

    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    app.send("Hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    settled(&mut app);
    open_turn_tab(&mut app);
    app.wait_until("no repository", |a| a.has_text("Not a Git repository"));
    snap(&mut app, "turn-not-git");
}
