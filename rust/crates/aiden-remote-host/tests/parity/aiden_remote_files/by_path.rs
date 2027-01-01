//! port-of: main/services/aiden-remote-files.test.ts
//!
//! `readByPath` (v0.75.0, contract revision 77).

use aiden_remote_proto::ErrorCode;
use pretty_assertions::assert_eq;

use super::*;

fn field<'a>(document: &'a Value, key: &str) -> &'a str {
    document.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn is_file_id(id: &str) -> bool {
    id.strip_prefix("file_").is_some_and(|tail| {
        tail.len() == 43 && tail.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

/// ts: remote Files readByPath opens nested files directly, supports PUT saves, enforces confinement, and handles >8000-entry folders
#[test]
fn remote_files_read_by_path_opens_nested_files_directly_supports_put_saves_and_enforces_confinement() {
    let fixture = Fixture::new();
    let target = "a/b/c/d/e/f/fixture-target.ts";
    fixture.write(target, "export const ok = true;\n");
    fixture.write(".git/config", "[core]\n");
    fixture.write("node_modules/pkg/index.js", "module.exports = 1;\n");
    fixture.write("dist/bundle.js", "console.log(1);\n");
    std::fs::write(fixture.path("binary.bin"), [0x00, 0x01, 0x02, 0xff]).unwrap();
    fixture.write("oversized.txt", &"x".repeat(1_500_001));
    fixture.write("too-many-lines.txt", &"\n".repeat(50_001));
    let outside = fixture.root.with_file_name("outside.txt");
    std::fs::write(&outside, "secret\n").unwrap();
    for (link, to) in [
        ("escape-link.txt", outside.clone()),
        ("git-link.txt", fixture.path(".git/config")),
        ("folder-link", fixture.path("node_modules")),
    ] {
        std::os::unix::fs::symlink(to, fixture.path(link)).unwrap();
    }
    std::fs::hard_link(&outside, fixture.path("second-name.txt")).unwrap();
    let Service { service, .. } = service(&fixture, vec![workspace_row("workspace-by-path", &fixture.root)]);

    let document = service.read_by_path("device-1", "workspace-by-path", target).unwrap();
    assert!(is_file_id(field(&document, "id")));
    assert_eq!(field(&document, "displayPath"), target);
    assert_eq!(field(&document, "content"), "export const ok = true;\n");
    assert_eq!(field(&document, "version"), sha("export const ok = true;\n"));
    assert_eq!(document.get("truncated"), Some(&Value::Bool(false)));

    // The id opens and saves the file like one from the list, and only for this phone.
    let id = field(&document, "id");
    let again = service.read("device-1", "workspace-by-path", id).unwrap();
    assert_eq!(field(&again, "content"), field(&document, "content"));
    rejected(service.read("device-2", "workspace-by-path", id));
    let save = aiden_json::json!({
        "content": "export const ok = false;\n",
        "expectedVersion": field(&document, "version"),
    });
    let saved = service.write("device-1", "workspace-by-path", id, &save).unwrap();
    assert_eq!(field(&saved, "displayPath"), target);
    assert_eq!(field(&saved, "content"), "export const ok = false;\n");
    assert_eq!(std::fs::read_to_string(fixture.path(target)).unwrap(), "export const ok = false;\n");

    let folders: Vec<String> = (0..20).map(|index| format!("d{index}")).collect();
    let too_deep = format!("{}/file.ts", folders.join("/"));
    for refused in [
        "../outside.txt",
        "a/../outside.txt",
        "./a/b/c/d/e/f/target.ts",
        "a/./b/c/d/e/f/target.ts",
        "/etc/passwd",
        "a\\b\\target.ts",
        "a//b/target.ts",
        too_deep.as_str(),
        ".git/config",
        ".GIT/config",
        "node_modules/pkg/index.js",
        "dist/bundle.js",
        "escape-link.txt",
        "git-link.txt",
        "folder-link/pkg/index.js",
        "second-name.txt",
        "a/b",
        "does-not-exist.ts",
        "binary.bin",
        "oversized.txt",
        "too-many-lines.txt",
    ] {
        let error = rejected(service.read_by_path("device-1", "workspace-by-path", refused));
        assert_eq!(
            (error.code(), error.as_service_error().status),
            (Some(ErrorCode::WorkspaceUnavailable), 409),
            "{refused}"
        );
    }

    // The list stops long before the end of this folder.
    for index in 0..8_100 {
        fixture.write(&format!("big/f_{index:05}.txt"), "");
    }
    fixture.write("big/zzz_target.txt", "found in >8000 entries\n");
    let found = service.read_by_path("device-1", "workspace-by-path", "big/zzz_target.txt").unwrap();
    assert_eq!(field(&found, "displayPath"), "big/zzz_target.txt");
    assert_eq!(field(&found, "content"), "found in >8000 entries\n");
    assert!(is_file_id(field(&found, "id")));
}

/// rust-only: reading a pipe would wait for a writer for ever, and hold one of the server's threads.
#[test]
fn a_pipe_is_refused_without_being_opened() {
    let fixture = Fixture::new();
    let made = aiden_core::spawn_lock::spawn(std::process::Command::new("mkfifo").arg(fixture.path("pipe")));
    assert!(made.unwrap().wait().unwrap().success());
    let Service { service, .. } = service(&fixture, vec![workspace_row("w", &fixture.root)]);
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || drop(done.send(service.read_by_path("device-1", "w", "pipe"))));
    let answer = answer.recv_timeout(std::time::Duration::from_secs(10)).expect("an answer, not a wait");
    assert_eq!(rejected(answer).to_string(), "This file cannot currently be read as bounded UTF-8 text.");
}

/// rust-only: a folder put in the project's place while its file is read, and a table without room
/// for one more id. Only the second is something the phone can wait out.
#[test]
fn a_swapped_project_folder_and_a_full_table_give_no_text_away() {
    let fixture = Fixture::new();
    fixture.write("notes.md", "mine\n");
    let moved = fixture.root.with_file_name("moved");
    let (root, away) = (fixture.root.clone(), moved.clone());
    let looks = AtomicUsize::new(0);
    let hooked = HookedFs {
        before: Arc::new(move |path| {
            // The first check of the folder reads it twice; the last check comes after the text.
            if path == root && looks.fetch_add(1, Ordering::SeqCst) == 3 {
                std::fs::rename(&root, &away).unwrap();
                std::fs::create_dir(&root).unwrap();
            }
        }),
    };
    let handles = |room| {
        Arc::new(HandleStore::with_options(room, room, Arc::new(|| 10_000), Arc::new(aiden_remote_crypto::OsRandom)))
    };
    let (swapped, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace_row("w", &fixture.root)],
        Arc::new(hooked),
        handles(10),
        Arc::new(|| 10_000),
    );
    let error = rejected(swapped.read_by_path("device-1", "w", "notes.md"));
    assert!(moved.is_dir(), "the folder was swapped during the read");
    assert_eq!(error.code(), Some(ErrorCode::WorkspaceUnavailable));

    let full = service_with(&fixture, vec![workspace_row("w", &moved)], Some(handles(1)), None).service;
    full.read_by_path("device-1", "w", "notes.md").unwrap();
    let error = rejected(full.read_by_path("device-1", "w", "notes.md"));
    assert_eq!((error.code(), error.as_service_error().status), (Some(ErrorCode::HandleCapacity), 429));
}

/// rust-only (main answers 409 for the list and for the file, `assertRoot`): a project whose folder is
/// reached through a link, or is one, lists, opens and saves its files. Nothing leads out of the folder
/// behind the link, and an id does not follow a link that leads elsewhere now.
#[test]
fn a_project_behind_a_link_opens_its_files_and_never_leads_out_of_its_folder() {
    let fixture = Fixture::new();
    fixture.write("project/notes.md", "mine\n");
    fixture.write("other/project/notes.md", "not mine\n");
    fixture.write("secret.txt", "secret\n");
    std::os::unix::fs::symlink(fixture.path("secret.txt"), fixture.path("project/escape.txt")).unwrap();
    std::os::unix::fs::symlink(&fixture.root, fixture.path("parent")).unwrap();
    std::os::unix::fs::symlink(fixture.path("project"), fixture.path("itself")).unwrap();
    let rows =
        vec![workspace_row("below", &fixture.path("parent/project")), workspace_row("itself", &fixture.path("itself"))];
    let Service { service, .. } = service(&fixture, rows);

    let mut ids = Vec::new();
    for workspace in ["below", "itself"] {
        let listed = service.list("device-1", workspace).expect(workspace);
        let entries = listed.get("entries").and_then(Value::as_array).unwrap();
        let notes = entries.iter().find(|entry| field(entry, "displayPath") == "notes.md").expect("notes.md is listed");
        let read = service.read("device-1", workspace, field(notes, "id")).expect("the listed file");
        assert_eq!(field(&read, "content"), "mine\n");

        let document = service.read_by_path("device-1", workspace, "notes.md").expect(workspace);
        assert_eq!(field(&document, "content"), "mine\n");
        let save = aiden_json::json!({ "content": "mine\n", "expectedVersion": field(&document, "version") });
        let saved = service.write("device-1", workspace, field(&document, "id"), &save).expect("a save");
        ids.push(field(&saved, "id").to_owned());

        for refused in ["escape.txt", "../secret.txt"] {
            let error = rejected(service.read_by_path("device-1", workspace, refused));
            assert_eq!(error.as_service_error().status, 409, "{refused}");
        }
    }

    std::fs::remove_file(fixture.path("parent")).unwrap();
    std::os::unix::fs::symlink(fixture.path("other"), fixture.path("parent")).unwrap();
    rejected(service.read("device-1", "below", &ids[0]));
    let kept = service.read("device-1", "itself", &ids[1]).expect("its link did not move");
    assert_eq!(field(&kept, "content"), "mine\n");
}
