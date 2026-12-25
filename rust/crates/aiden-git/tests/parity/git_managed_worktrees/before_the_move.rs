//! `onDestructiveMutation`: a deletion says that it changed something only once the checkout moved.

use super::*;
use crate::support::write_script;

#[cfg(unix)]
#[test]
fn a_deletion_that_could_not_start_changed_nothing() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/no-room");
    let parent = created.path.parent().unwrap();
    let writable = std::fs::metadata(parent).unwrap().permissions();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o500)).unwrap();
    let error = remove_worktree(&service, &repo, &created);
    std::fs::set_permissions(parent, writable).unwrap();
    assert!(!error.destructive_mutation_attempted, "{}", error.message());
    assert!(usable(&service, &repo, &created));
    assert!(delete(&service, &repo, &created).unwrap().branch_deleted);
}

/// A file saved between the first look at the checkout and the last one before it moves.
#[cfg(unix)]
#[test]
fn a_file_saved_just_before_the_move_keeps_the_checkout_where_it_was() {
    let repo = initial_repository();
    let files = repo.root().dir("files");
    std::fs::create_dir_all(&files).unwrap();
    let late = files.join("late-file");
    let looks = files.join("looks");
    // Writes the file named in `late-file` when Git is asked for the checkout's state a second time.
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *status*) if [ -f '{late}' ]; then echo look >> '{looks}'; \
         if [ $(wc -l < '{looks}') -eq 2 ]; then echo kept > \"$(cat '{late}')\"; fi; fi;; esac\n\
         exec /usr/bin/git \"$@\"\n",
        late = late.display(),
        looks = looks.display(),
    );
    let binary = write_script(&files.join("git"), &script);
    let service = fixture_service(repo.root(), Some(&binary), None);
    let created = create(&repo, &service, "codex/late-file");
    let file = created.path.join("late.txt");
    std::fs::write(&late, file.to_string_lossy().as_bytes()).unwrap();

    let error = remove_worktree(&service, &repo, &created);
    assert_eq!(error.code(), GitErrorCode::DirtyWorktree, "{}", error.message());
    assert!(!error.destructive_mutation_attempted);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "kept\n");

    std::fs::remove_file(&file).unwrap();
    assert!(delete(&service, &repo, &created).unwrap().branch_deleted);
    assert!(!created.path.exists());
}
