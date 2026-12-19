//! port-of: main/services/scratch-workspace.test.ts

use aiden_remote_host::scratch_workspace::{create_scratch_workspace_directory, generate_scratch_workspace_name};

/// ts: generates a three-word name using only three- or four-letter words
#[test]
fn generates_a_three_word_name_using_only_three_or_four_letter_words() {
    let name = generate_scratch_workspace_name(&mut |_| 0);
    assert_eq!(name, "day-game-run");
    // Every word, not only the first of each list.
    for index in 0..12 {
        let name = generate_scratch_workspace_name(&mut |_| index);
        let words: Vec<_> = name.split('-').collect();
        assert_eq!(words.len(), 3, "{name}");
        assert!(
            words.iter().all(|word| (3..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_lowercase())),
            "{name}"
        );
    }
}

/// ts: creates a unique directory without reusing an existing name
#[test]
fn creates_a_unique_directory_without_reusing_an_existing_name() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("day-game-run")).unwrap();
    let mut calls = 0;
    let created = create_scratch_workspace_directory(root.path(), &mut |_| {
        calls += 1;
        (calls - 1) / 3
    })
    .unwrap();
    assert_eq!(created.name, "calm-code-make");
    assert_eq!(created.folder_path, root.path().join("calm-code-make"));
    assert!(created.folder_path.is_dir());
}
