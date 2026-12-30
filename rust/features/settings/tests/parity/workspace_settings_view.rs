//! port-of: renderer/lib/workspace-settings-view.test.ts

use aiden_feature_settings::workspace_settings::{
    WorkspaceSkillChoice, WorkspaceSkillSource, connector_row_view, group_workspace_skills, skill_row_note,
    with_off_list_entry, workspace_has_own_settings,
};

fn skill(overrides: impl FnOnce(&mut WorkspaceSkillChoice)) -> WorkspaceSkillChoice {
    let mut s = WorkspaceSkillChoice {
        key: "review".into(),
        name: "Review".into(),
        description: "Review a change.".into(),
        source: WorkspaceSkillSource::Global,
        available: true,
        unavailable_reason: None,
        off_here: false,
        user_only: false,
    };
    overrides(&mut s);
    s
}

/// ts: only a workspace with a folder has its own settings; chats without one follow Settings
#[test]
fn only_a_workspace_with_a_folder_has_its_own_settings_chats_without_one_follow_settings() {
    assert!(workspace_has_own_settings(Some("/projects/site"), false));
    assert!(!workspace_has_own_settings(None, false));
    assert!(!workspace_has_own_settings(Some(""), false));
    assert!(!workspace_has_own_settings(Some("/x/chats/kind-fern-hike"), true));
}

/// ts: switching an entry off and on again leaves the stored list as it was
#[test]
fn switching_an_entry_off_and_on_again_leaves_the_stored_list_as_it_was() {
    let initial = vec!["gmail".to_owned()];
    let off = with_off_list_entry(Some(&initial), "notion", true);
    assert_eq!(off, vec!["gmail", "notion"]);
    assert_eq!(with_off_list_entry(Some(&off), "notion", true), off, "switching off twice stores it once");
    assert_eq!(with_off_list_entry(Some(&off), "notion", false), vec!["gmail"]);
    assert_eq!(with_off_list_entry(None, "linear", false), Vec::<String>::new());
}

/// ts: Settings wins over the workspace switch for a connector that is off there
#[test]
fn settings_wins_over_the_workspace_switch_for_a_connector_that_is_off_there() {
    let disabled_in_settings = connector_row_view(false, None, false);
    let hidden_in_settings = connector_row_view(true, Some("hidden"), false);
    assert_eq!(
        [
            (disabled_in_settings.on, disabled_in_settings.locked_by_settings, disabled_in_settings.note),
            (hidden_in_settings.on, hidden_in_settings.locked_by_settings, hidden_in_settings.note),
        ],
        [
            (false, true, "Off in Settings"),
            (false, true, "Off for the model in Settings → Skills & Connectors → Connectors"),
        ]
    );
    let off_here = connector_row_view(true, None, true);
    assert!(!off_here.on);
    assert!(!off_here.locked_by_settings);
    assert!(connector_row_view(true, None, false).on);
}

/// ts: skills group as yours, this folder's, then built-in and global, and search narrows every group
#[test]
fn skills_group_as_yours_this_folder_s_then_built_in_and_global_and_search_narrows_every_group() {
    let skills = vec![
        skill(|s| {
            s.key = "deploy".into();
            s.name = "Deploy".into();
            s.source = WorkspaceSkillSource::Workspace;
        }),
        skill(|s| {
            s.key = "aiden".into();
            s.name = "Aiden help".into();
            s.source = WorkspaceSkillSource::Builtin;
        }),
        skill(|s| {
            s.key = "notes".into();
            s.name = "Notes".into();
            s.source = WorkspaceSkillSource::Configured;
            s.description = "Draft release notes.".into();
        }),
        skill(|s| {
            s.key = "review".into();
            s.name = "Review".into();
            s.source = WorkspaceSkillSource::Global;
        }),
    ];
    let grouped: Vec<(&str, Vec<String>)> = group_workspace_skills(&skills, "")
        .into_iter()
        .map(|g| (g.title, g.skills.into_iter().map(|s| s.name).collect()))
        .collect();
    assert_eq!(
        grouped,
        vec![
            ("Your skills", vec!["Notes".to_owned()]),
            ("From this folder", vec!["Deploy".to_owned()]),
            ("Built-in and global", vec!["Aiden help".to_owned(), "Review".to_owned()]),
        ]
    );
    let narrowed: Vec<Vec<String>> = group_workspace_skills(&skills, "release")
        .into_iter()
        .map(|g| g.skills.into_iter().map(|s| s.name).collect())
        .collect();
    assert_eq!(narrowed, vec![vec!["Notes".to_owned()]]);
    assert!(group_workspace_skills(&skills, "nothing like this").is_empty());
}

/// ts: a skill's line says why it is off or can't be switched
#[test]
fn a_skill_s_line_says_why_it_is_off_or_can_t_be_switched() {
    assert_eq!(skill_row_note(&skill(|s| s.off_here = true)), "Still runs if you type $Review");
    assert_eq!(skill_row_note(&skill(|s| s.user_only = true)), "Runs only when you ask for it by name");
    assert_eq!(
        skill_row_note(&skill(|s| {
            s.available = false;
            s.unavailable_reason = Some("Workspace skills require workspace access.".into());
        })),
        "Workspace skills require workspace access."
    );
}
