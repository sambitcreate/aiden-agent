//! port-of: renderer/lib/workspace-menu.test.ts
//!
//! "clone ids pass main's routing validation and differ per clone" is in the desktop's parity
//! suite, which links both the menu and the host's validation.

use aiden_feature_composer::format::{WorkspaceChoice, new_chat_workspace_choices, workspace_menu_list};
use aiden_feature_composer::workspace_menu::{
    WorkspacePathRow, clone_failure_message, clone_progress_label, is_workspace_path_query,
    workspace_change_busy_reason, workspace_path_row,
};
use aiden_feature_composer::{WorkspaceEntry, WorkspacePathInspection};

const MAC: bool = true;
const LINUX: bool = false;

/// Seven workspaces, newest first by creation time (no chats).
fn choices() -> Vec<WorkspaceChoice> {
    let names = ["web", "api", "docs", "infra", "mobile", "design", "notes"];
    let workspaces: Vec<WorkspaceEntry> =
        names.iter().zip((0..1_001).rev()).map(|(name, at)| WorkspaceEntry::new(name, name, at)).collect();
    new_chat_workspace_choices(&workspaces, &[], Some("api"))
}

fn names(rows: &[WorkspaceChoice]) -> Vec<&str> {
    rows.iter().map(|row| row.workspace.name.as_str()).collect()
}

/// ts: only /, ~ and . start a path query
#[test]
fn only_slash_tilde_and_dot_start_a_path_query() {
    assert_eq!(
        ["/tmp", "~/code", "./sub", "../up", " ~/padded", "api", "projects/x", ""].map(is_workspace_path_query),
        [true, true, true, true, true, false, false, false],
    );
}

/// ts: an empty query lists the five most recent and offers the rest behind All workspaces
#[test]
fn an_empty_query_lists_the_five_most_recent_and_offers_the_rest_behind_all_workspaces() {
    let choices = choices();
    let recent = workspace_menu_list(&choices, "", false);
    assert_eq!(recent.heading, "Recent");
    assert_eq!(names(&recent.rows), ["web", "api", "docs", "infra", "mobile"]);
    assert_eq!(recent.all_count, 7);

    let all = workspace_menu_list(&choices, "", true);
    assert_eq!(all.heading, "All workspaces");
    assert_eq!(all.rows.len(), 7);
    assert_eq!(all.all_count, 0);
}

/// ts: five or fewer workspaces need no All workspaces row
#[test]
fn five_or_fewer_workspaces_need_no_all_workspaces_row() {
    let few = workspace_menu_list(&choices()[..5], "", false);
    assert_eq!(few.rows.len(), 5);
    assert_eq!(few.all_count, 0);
}

/// ts: typing searches every workspace, including ones past the recent five, by name or folder
#[test]
fn typing_searches_every_workspace_including_ones_past_the_recent_five_by_name_or_folder() {
    let choices = choices();
    let by_name = workspace_menu_list(&choices, "notes", false);
    assert_eq!(by_name.heading, "Matches");
    assert_eq!(names(&by_name.rows).first(), Some(&"notes"));

    let mut client = WorkspaceEntry::new("x", "client", 1);
    client.folder_path = Some("/Volumes/work/acme-portal".to_owned());
    let by_folder = workspace_menu_list(&new_chat_workspace_choices(&[client], &[], None), "acme", false);
    assert_eq!(by_folder.rows.iter().map(|row| row.workspace.id.as_str()).collect::<Vec<_>>(), ["x"]);
    assert_eq!(workspace_menu_list(&choices, "zzzz", false).rows.len(), 0);
}

/// ts: a path query lists no workspace rows; the path row answers it
#[test]
fn a_path_query_lists_no_workspace_rows_the_path_row_answers_it() {
    let list = workspace_menu_list(&choices(), "~/projects/web", true);
    assert_eq!((list.rows.len(), list.all_count), (0, 0));
}

/// ts: each inspection maps to the row the menu offers
#[test]
fn each_inspection_maps_to_the_row_the_menu_offers() {
    let existing = WorkspacePathInspection::ExistingWorkspace {
        workspace_id: "api".to_owned(),
        path: "/Users/me/projects/api".to_owned(),
    };
    assert_eq!(
        workspace_path_row("~/projects/api", &existing, &[WorkspaceEntry::new("api", "api", 1)]),
        WorkspacePathRow::Select {
            input: "~/projects/api".to_owned(),
            workspace_id: "api".to_owned(),
            path: "/Users/me/projects/api".to_owned(),
            label: "api".to_owned(),
            detail: "Already a workspace",
        }
    );
    let folder = |path: &str, is_git_repo: bool| WorkspacePathInspection::Folder { path: path.to_owned(), is_git_repo };
    assert_eq!(
        workspace_path_row("~/repo", &folder("/Users/me/repo", true), &[]),
        WorkspacePathRow::Open {
            input: "~/repo".to_owned(),
            path: "/Users/me/repo".to_owned(),
            label: "Open /Users/me/repo".to_owned(),
            detail: Some("Git repository"),
        }
    );
    let plain = workspace_path_row("~/plain", &folder("/Users/me/plain", false), &[]);
    assert!(matches!(plain, WorkspacePathRow::Open { detail: None, .. }), "{plain:?}");
    assert_eq!(
        workspace_path_row("~/new", &WorkspacePathInspection::Creatable { path: "/Users/me/new".to_owned() }, &[]),
        WorkspacePathRow::Create {
            input: "~/new".to_owned(),
            path: "/Users/me/new".to_owned(),
            label: "Create folder and open /Users/me/new".to_owned(),
        }
    );
    let invalid = WorkspacePathInspection::Invalid {
        code: "parent-missing".to_owned(),
        reason: "The parent folder doesn't exist.".to_owned(),
    };
    assert_eq!(
        workspace_path_row("~/a/b", &invalid, &[]),
        WorkspacePathRow::Invalid { input: "~/a/b".to_owned(), message: "The parent folder doesn't exist.".to_owned() }
    );
}

/// ts: a registered folder the renderer has not listed yet is named by its path
#[test]
fn a_registered_folder_the_renderer_has_not_listed_yet_is_named_by_its_path() {
    let inspection =
        WorkspacePathInspection::ExistingWorkspace { workspace_id: "unlisted".to_owned(), path: "/srv/app".to_owned() };
    let row = workspace_path_row("/srv/app", &inspection, &[]);
    assert!(matches!(&row, WorkspacePathRow::Select { label, .. } if label == "/srv/app"), "{row:?}");
}

/// ts: clone failures read as main's sentence, cancellation shows nothing, and a stranded clone says where it is
#[test]
fn clone_failures_read_as_mains_sentence_cancellation_shows_nothing_and_a_stranded_clone_says_where_it_is() {
    assert_eq!(clone_failure_message("cancelled", "Clone cancelled.", None, MAC), None);
    assert_eq!(
        clone_failure_message("not-found", "That repository wasn't found.", None, MAC).as_deref(),
        Some("That repository wasn't found.")
    );
    assert_eq!(
        clone_failure_message("network", "  ", None, MAC).as_deref(),
        Some("Git couldn't reach that host. Check the URL and your connection.")
    );
    assert_eq!(
        clone_failure_message(
            "register-failed",
            "Aiden couldn't add that folder.",
            Some("/Users/me/projects/site"),
            MAC
        )
        .as_deref(),
        Some("Aiden couldn't add that folder. It is in /Users/me/projects/site.")
    );
    // The fallback names this computer the way its platform does.
    assert_eq!(
        clone_failure_message("git-unavailable", "", None, MAC).as_deref(),
        Some("Git isn't available on this Mac.")
    );
    assert_eq!(
        clone_failure_message("git-unavailable", "", None, LINUX).as_deref(),
        Some("Git isn't available on this computer.")
    );
}

/// ts: clone progress names Git's phase and a clamped whole percentage
#[test]
fn clone_progress_names_gits_phase_and_a_clamped_whole_percentage() {
    assert_eq!(
        [
            clone_progress_label(None),
            clone_progress_label(Some(("Counting objects", None))),
            clone_progress_label(Some(("Receiving objects", Some(41.6)))),
            clone_progress_label(Some(("Resolving deltas", Some(140.0)))),
        ],
        ["Cloning…", "Counting objects", "Receiving objects · 42%", "Resolving deltas · 100%"]
    );
}

/// ts: a busy draft names the first thing to wait for
#[test]
fn a_busy_draft_names_the_first_thing_to_wait_for() {
    let reason =
        |sending, generating, git_busy| workspace_change_busy_reason(sending, generating, git_busy).unwrap_or_default();
    assert_eq!(workspace_change_busy_reason(false, false, false), None);
    assert!(reason(false, false, true).contains("Git operation"));
    assert!(reason(false, true, true).contains("current response"));
    assert!(reason(true, true, true).contains("finish sending"));
}
