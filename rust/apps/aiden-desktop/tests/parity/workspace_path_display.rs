//! port-of: renderer/lib/workspace-path-display.test.ts

use aiden_json::Value;
use aiden_shared::workspace_name::workspace_display_name;
use aiden_shell::sidebar::{DEFAULT_PATH_TRUNCATE_LENGTH, format_workspace_path, workspace_secondary_label};
use aiden_shell_core::sidebar::SidebarWorkspace;
use aiden_theme::{AppearanceConfig, WorkspacePathFormat, normalize, parse_strict};

const PATH: &str = "/Users/xyz/work/long-parent/projects/aiden";
const FORMATS: [WorkspacePathFormat; 3] =
    [WorkspacePathFormat::Middle, WorkspacePathFormat::End, WorkspacePathFormat::Start];

fn workspace() -> SidebarWorkspace {
    SidebarWorkspace {
        id: "default".to_owned(),
        name: "Aiden".to_owned(),
        folder_path: Some(PATH.to_owned()),
        worktree_branch: None,
        no_workspace: false,
        created_at: 0.0,
        updated_at: 0.0,
    }
}

fn label(workspace: &SidebarWorkspace, preferences: &AppearanceConfig) -> String {
    workspace_secondary_label(workspace, preferences.show_workspace_paths, preferences.workspace_path_format)
}

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The default config as saved, with `change` applied.
fn saved(change: impl FnOnce(&mut aiden_json::Object)) -> Value {
    let Value::Object(mut object) = AppearanceConfig::default().to_value() else { unreachable!("an object") };
    change(&mut object);
    Value::Object(object)
}

/// ts: duplicate workspace names get stable distinct path-free identities
#[test]
fn duplicate_workspace_names_get_stable_distinct_path_free_identities() {
    let one = ("workspace-a1234", "Aiden");
    let two = ("workspace-b1234", "Aiden");
    assert_eq!(workspace_display_name(one.0, one.1, [one]), "Aiden");
    assert_eq!(workspace_display_name(one.0, one.1, [one, two]), "Aiden · a1234");
    assert_eq!(workspace_display_name(two.0, two.1, [two, one]), "Aiden · b1234");
}

/// ts: new and legacy profiles hide workspace paths by default
#[test]
fn new_and_legacy_profiles_hide_workspace_paths_by_default() {
    for preferences in [AppearanceConfig::default(), normalize(&Value::Object(aiden_json::Object::new()))] {
        assert!(!preferences.show_workspace_paths);
        assert_eq!(label(&workspace(), &preferences), "");
    }
    let legacy = saved(|object| {
        object.remove("showWorkspacePaths");
        object.remove("workspacePathFormat");
    });
    assert!(!parse_strict(&legacy).expect("a legacy config").show_workspace_paths);
}

/// ts: each format retains the requested portion and respects its budget
#[test]
fn each_format_retains_the_requested_portion_and_respects_its_budget() {
    assert_eq!(format_workspace_path(PATH, WorkspacePathFormat::Middle, 26), "/Users/…/projects/aiden");
    assert_eq!(format_workspace_path(PATH, WorkspacePathFormat::End, 20), "…/projects/aiden");
    assert_eq!(format_workspace_path(PATH, WorkspacePathFormat::Start, 20), "/Users/xyz/work/lon…");
    for format in FORMATS {
        for length in [0, 1, 2, 7, 20, 44] {
            for path in [PATH, "C:\\Users\\xyz\\long-parent\\projects\\aiden"] {
                assert!(js_len(&format_workspace_path(path, format, length)) <= length, "{path} at {length}");
            }
        }
        assert_eq!(format_workspace_path(" /aiden ", format, DEFAULT_PATH_TRUNCATE_LENGTH), " /aiden ");
        assert_eq!(format_workspace_path("", format, DEFAULT_PATH_TRUNCATE_LENGTH), "");
    }
}

/// ts: formatting preserves legal whitespace and whole Unicode graphemes
#[test]
fn formatting_preserves_legal_whitespace_and_whole_unicode_graphemes() {
    for format in FORMATS {
        assert_eq!(format_workspace_path("/tmp/folder ", format, 99), "/tmp/folder ");
        for path in ["/😀😀😀/project", "/e\u{301}/e\u{301}/e\u{301}", "/👩‍💻👩‍💻/project"] {
            for length in [2, 3, 4, 8, 12] {
                let label = format_workspace_path(path, format, length);
                assert!(js_len(&label) <= length, "{label} at {length}");
                for split in ["…\u{301}", "e…", "\u{200D}…", "…\u{200D}"] {
                    assert!(!label.contains(split), "{label} splits a grapheme");
                }
            }
        }
    }
}

/// ts: branch and folderless identity survive hiding paths
#[test]
fn branch_and_folderless_identity_survive_hiding_paths() {
    let hidden = AppearanceConfig::default();
    let worktree = SidebarWorkspace { worktree_branch: Some("feature/test".to_owned()), ..workspace() };
    assert_eq!(label(&worktree, &hidden), "feature/test");
    assert_eq!(label(&SidebarWorkspace { folder_path: None, ..workspace() }, &hidden), "No folder · default");
    let shown = AppearanceConfig { show_workspace_paths: true, ..hidden };
    assert_eq!(label(&worktree, &shown), format!("feature/test · {PATH}"));
}

/// ts: preferences persist and malformed inputs cannot enable paths
#[test]
fn preferences_persist_and_malformed_inputs_cannot_enable_paths() {
    for workspace_path_format in FORMATS {
        let preferences =
            AppearanceConfig { show_workspace_paths: true, workspace_path_format, ..AppearanceConfig::default() };
        assert_eq!(parse_strict(&preferences.to_value()).expect("a saved config"), preferences);
    }
    let malformed = aiden_json::json!({ "showWorkspacePaths": "true", "workspacePathFormat": "unknown" });
    assert!(!normalize(&malformed).show_workspace_paths);
    for (key, value) in [("showWorkspacePaths", "false"), ("workspacePathFormat", "unknown")] {
        let bad = saved(|object| drop(object.insert(key, Value::from(value))));
        assert!(parse_strict(&bad).is_err(), "{key}");
    }
}
