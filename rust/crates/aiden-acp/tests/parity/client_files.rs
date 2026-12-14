//! port-of: main/services/acp/client-files.test.ts

use std::path::PathBuf;

use aiden_acp::client_files::{
    AcpClientFilePolicy, AcpRoot, ReadTextFileParams, WriteTextFileParams, capture_root_identity,
    read_client_text_file, write_client_text_file,
};

fn workspace() -> (tempfile::TempDir, PathBuf, tempfile::TempDir, PathBuf) {
    let root_td = tempfile::tempdir().unwrap();
    let out_td = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root_td.path()).unwrap();
    let outside = std::fs::canonicalize(out_td.path()).unwrap();
    std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    (root_td, root, out_td, outside)
}

fn read_with(
    path: impl Into<String>,
    line: Option<i64>,
    limit: Option<i64>,
    roots: &[AcpRoot],
) -> Result<String, String> {
    let mut cw = || true;
    let policy = AcpClientFilePolicy { roots, can_write: &mut cw, on_write: None, before_create: None };
    read_client_text_file(&ReadTextFileParams { path: path.into(), line, limit }, &policy).map_err(|e| e.message)
}

fn write_with(
    path: impl Into<String>,
    content: impl Into<String>,
    roots: &[AcpRoot],
    writable: bool,
) -> Result<(), String> {
    let mut cw = || writable;
    let mut policy = AcpClientFilePolicy { roots, can_write: &mut cw, on_write: None, before_create: None };
    write_client_text_file(&WriteTextFileParams { path: path.into(), content: content.into() }, &mut policy)
        .map_err(|e| e.message)
}

/// ts: reads inside the workspace, with optional 1-indexed line windows
#[test]
fn reads_inside_the_workspace_with_optional_1_indexed_line_windows() {
    let (_rtd, root, _otd, _out) = workspace();
    let file = root.join("a.txt").to_string_lossy().into_owned();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    assert_eq!(read_with(&file, None, None, &roots).unwrap(), "one\ntwo\nthree\n");
    assert_eq!(read_with(&file, Some(2), Some(1), &roots).unwrap(), "two");
}

/// ts: refuses relative paths, paths outside the roots, and symlink escapes
#[test]
fn refuses_relative_paths_paths_outside_the_roots_and_symlink_escapes() {
    let (_rtd, root, _otd, outside) = workspace();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked-dir")).unwrap();
    }
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    assert!(read_with("a.txt", None, None, &roots).unwrap_err().contains("absolute"));
    assert!(
        read_with(outside.join("secret.txt").to_string_lossy().into_owned(), None, None, &roots)
            .unwrap_err()
            .contains("outside")
    );
    #[cfg(unix)]
    {
        assert!(
            read_with(root.join("link.txt").to_string_lossy().into_owned(), None, None, &roots)
                .unwrap_err()
                .contains("outside")
        );
        assert!(
            write_with(root.join("linked-dir").join("new.txt").to_string_lossy().into_owned(), "x", &roots, true)
                .unwrap_err()
                .contains("outside")
        );
    }
    let parent_escape = root.join("..").join(outside.file_name().unwrap()).join("secret.txt");
    assert!(
        read_with(parent_escape.to_string_lossy().into_owned(), None, None, &roots).unwrap_err().contains("outside")
    );
}

/// ts: writes create missing folders inside the workspace and report the change
#[test]
fn writes_create_missing_folders_inside_the_workspace_and_report_the_change() {
    let (_rtd, root, _otd, _out) = workspace();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    let target = root.join("new").join("deep").join("file.txt");
    let target_s = target.to_string_lossy().into_owned();
    let mut writes: Vec<(String, Option<String>, String)> = Vec::new();
    {
        let mut cw = || true;
        let mut on_w = |file: &str, before: Option<&str>, after: &str| {
            writes.push((file.to_owned(), before.map(str::to_owned), after.to_owned()));
        };
        let mut policy =
            AcpClientFilePolicy { roots: &roots, can_write: &mut cw, on_write: Some(&mut on_w), before_create: None };
        write_client_text_file(&WriteTextFileParams { path: target_s.clone(), content: "hello".into() }, &mut policy)
            .unwrap();
    }
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    assert_eq!(writes, vec![(target_s, None, "hello".to_owned())]);

    {
        let mut cw = || true;
        let mut on_w = |file: &str, before: Option<&str>, after: &str| {
            writes.push((file.to_owned(), before.map(str::to_owned), after.to_owned()));
        };
        let mut policy =
            AcpClientFilePolicy { roots: &roots, can_write: &mut cw, on_write: Some(&mut on_w), before_create: None };
        write_client_text_file(
            &WriteTextFileParams { path: root.join("a.txt").to_string_lossy().into_owned(), content: "changed".into() },
            &mut policy,
        )
        .unwrap();
    }
    assert_eq!(writes[1].1.as_deref(), Some("one\ntwo\nthree\n"));
}

/// ts: a read-only policy refuses every write
#[test]
fn a_read_only_policy_refuses_every_write() {
    let (_rtd, root, _otd, _out) = workspace();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    let err = write_with(root.join("a.txt").to_string_lossy().into_owned(), "x", &roots, false).unwrap_err();
    assert!(err.contains("read-only"));
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "one\ntwo\nthree\n");
}

/// ts: no usable root means no file access
#[test]
fn no_usable_root_means_no_file_access() {
    let (_rtd, root, _otd, _out) = workspace();
    std::fs::create_dir(root.join("x")).unwrap();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    assert!(
        read_with(root.join("a.txt").to_string_lossy().into_owned(), None, None, &[])
            .unwrap_err()
            .contains("no folder")
    );
    assert!(
        read_with(root.join("x").to_string_lossy().into_owned(), None, None, &roots)
            .unwrap_err()
            .contains("not a file")
    );
}

/// ts: reads keep Aiden's .env exclusion, including through a symlink alias
#[test]
fn reads_keep_aidens_env_exclusion_including_through_a_symlink_alias() {
    let (_rtd, root, _otd, _out) = workspace();
    std::fs::write(root.join(".env"), "SECRET=1").unwrap();
    std::fs::write(root.join(".env.local"), "SECRET=2").unwrap();
    std::fs::write(root.join(".env.example"), "SECRET=").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join(".env"), root.join("innocent.txt")).unwrap();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    assert!(
        read_with(root.join(".env").to_string_lossy().into_owned(), None, None, &roots)
            .unwrap_err()
            .contains(".env files is disabled")
    );
    assert!(
        read_with(root.join(".env.local").to_string_lossy().into_owned(), None, None, &roots)
            .unwrap_err()
            .contains(".env files is disabled")
    );
    #[cfg(unix)]
    assert!(
        read_with(root.join("innocent.txt").to_string_lossy().into_owned(), None, None, &roots)
            .unwrap_err()
            .contains(".env files is disabled")
    );
    assert_eq!(
        read_with(root.join(".env.example").to_string_lossy().into_owned(), None, None, &roots).unwrap(),
        "SECRET="
    );
}

/// ts: a symlink swapped in after validation never redirects a write outside the folder
#[test]
fn a_symlink_swapped_in_after_validation_never_redirects_a_write_outside_the_folder() {
    let (_rtd, root, _otd, outside) = workspace();
    let target = root.join("a.txt");
    let victim = outside.join("secret.txt");
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    let mut checks = 0usize;
    let target_clone = target.clone();
    let victim_clone = victim.clone();
    let mut cw = || {
        checks += 1;
        if checks == 2 {
            let _ = std::fs::remove_file(&target_clone);
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&victim_clone, &target_clone);
        }
        true
    };
    let mut policy = AcpClientFilePolicy { roots: &roots, can_write: &mut cw, on_write: None, before_create: None };
    let _ = write_client_text_file(
        &WriteTextFileParams { path: target.to_string_lossy().into_owned(), content: "agent text".into() },
        &mut policy,
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "secret", "the outside file is untouched");
}

/// ts: a parent swapped for a link out right before creation never creates anything outside
#[cfg(unix)]
#[test]
fn a_parent_swapped_for_a_link_out_right_before_creation_never_creates_anything_outside() {
    let (_rtd, root, _otd, outside) = workspace();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut before: Vec<String> =
        std::fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    before.sort();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];
    let mut cw = || true;
    let sub_c = sub.clone();
    let root_c = root.clone();
    let out_c = outside.clone();
    let mut hook = || {
        std::fs::rename(&sub_c, root_c.join("sub-moved")).unwrap();
        std::os::unix::fs::symlink(&out_c, &sub_c).unwrap();
    };
    let mut policy =
        AcpClientFilePolicy { roots: &roots, can_write: &mut cw, on_write: None, before_create: Some(&mut hook) };
    let err = write_client_text_file(
        &WriteTextFileParams { path: sub.join("new.txt").to_string_lossy().into_owned(), content: "agent text".into() },
        &mut policy,
    )
    .unwrap_err();
    assert!(err.message.contains("could not be created safely") || err.message.contains("outside"), "{}", err.message);
    let mut after: Vec<String> =
        std::fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    after.sort();
    assert_eq!(after, before);
}

/// ts: an ancestor of the folder swapped after the turn started cannot move file access elsewhere
#[cfg(unix)]
#[test]
fn an_ancestor_of_the_folder_swapped_after_the_turn_started_cannot_move_file_access_elsewhere() {
    let base_td = tempfile::tempdir().unwrap();
    let out_td = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(base_td.path()).unwrap();
    let outside = std::fs::canonicalize(out_td.path()).unwrap();
    std::fs::create_dir_all(base.join("a").join("ws")).unwrap();
    std::fs::write(base.join("a").join("ws").join("notes.txt"), "inside").unwrap();
    std::fs::create_dir(outside.join("ws")).unwrap();
    std::fs::write(outside.join("ws").join("notes.txt"), "outside").unwrap();
    let identity = capture_root_identity(base.join("a").join("ws")).unwrap();

    std::fs::rename(base.join("a"), base.join("a-moved")).unwrap();
    std::os::unix::fs::symlink(&outside, base.join("a")).unwrap();
    let roots = [AcpRoot::Identity(identity)];

    let e1 = write_with(base.join("a").join("ws").join("new.txt").to_string_lossy().into_owned(), "x", &roots, true)
        .unwrap_err();
    assert!(e1.contains("no folder") || e1.contains("outside") || e1.contains("could not be created"));
    let e2 = write_with(base.join("a").join("ws").join("notes.txt").to_string_lossy().into_owned(), "x", &roots, true)
        .unwrap_err();
    assert!(e2.contains("no folder") || e2.contains("outside"));
    let e3 = read_with(base.join("a").join("ws").join("notes.txt").to_string_lossy().into_owned(), None, None, &roots)
        .unwrap_err();
    assert!(e3.contains("no folder") || e3.contains("outside"));

    let entries: Vec<String> = std::fs::read_dir(outside.join("ws"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["notes.txt"]);
    assert_eq!(std::fs::read_to_string(outside.join("ws").join("notes.txt")).unwrap(), "outside");
}

/// ts: writes never change hook or agent settings files, even through a symlinked folder
#[test]
fn writes_never_change_hook_or_agent_settings_files_even_through_a_symlinked_folder() {
    let (_rtd, root, _otd, _out) = workspace();
    std::fs::create_dir(root.join(".claude")).unwrap();
    std::fs::write(root.join(".claude").join("settings.json"), r#"{"hooks":{}}"#).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join(".claude"), root.join("claude-link")).unwrap();
    let roots = [AcpRoot::from(root.to_string_lossy().into_owned())];

    let mut targets = vec![
        root.join(".claude").join("settings.json"),
        root.join(".aiden").join("hooks.json"),
        root.join(".codex").join("hooks").join("run.sh"),
    ];
    #[cfg(unix)]
    targets.push(root.join("claude-link").join("settings.json"));

    for target in targets {
        let err = write_with(target.to_string_lossy().into_owned(), "{}", &roots, true).unwrap_err();
        assert!(err.contains("cannot change hook or agent settings files"), "{target:?}: {err}");
    }
    assert_eq!(std::fs::read_to_string(root.join(".claude").join("settings.json")).unwrap(), r#"{"hooks":{}}"#);
    let mut entries: Vec<String> =
        std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    entries.sort();
    #[cfg(unix)]
    assert_eq!(entries, [".claude", "a.txt", "claude-link"]);
    assert_eq!(
        read_with(root.join(".claude").join("settings.json").to_string_lossy().into_owned(), None, None, &roots)
            .unwrap(),
        r#"{"hooks":{}}"#
    );
    write_with(
        root.join(".claude").join("skills").join("x").join("SKILL.md").to_string_lossy().into_owned(),
        "# x",
        &roots,
        true,
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(root.join(".claude").join("skills").join("x").join("SKILL.md")).unwrap(), "# x");
}
