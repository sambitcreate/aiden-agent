//! port-of: main/services/memory-shared.test.ts

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::FakeClock;
use aiden_memory::{
    AIDEN_CONFIG_DIR_ENV, MemoryFactInput, MemoryImportSource, MemoryProvenance, MemoryScope, MemoryStore, ScopeAlias,
    canonical_workspace_path, legacy_cli_workspace_scope_id, memory_scope_for_chat, shared_memory_root,
    shared_workspace_scope_id,
};
use pretty_assertions::assert_eq;

fn fixture() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp dir")
}

fn store(root: &Path, now: i64) -> MemoryStore {
    MemoryStore::new(root, Arc::new(FakeClock::new(now)))
}

fn user_edit(source: &str) -> MemoryProvenance {
    MemoryProvenance::UserEdit { source_id: source.to_owned() }
}

/// `store.put({ scope, text, provenance })`: the store generates the id.
fn put(store: &MemoryStore, scope: &MemoryScope, text: &str, source: &str) {
    store
        .put(MemoryFactInput {
            id: None,
            scope: scope.clone(),
            text: text.to_owned(),
            provenance: user_edit(source),
            confidence: None,
            expires_at: None,
            supersedes_id: None,
            always_on: false,
        })
        .expect("put");
}

/// ts: shared workspace scope hashes the canonical folder path
#[test]
fn shared_workspace_scope_hashes_the_canonical_folder_path() {
    let root = fixture();
    let real = root.path().join("project");
    let link = root.path().join("project-link");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(canonical_workspace_path(&link), canonical_workspace_path(&real));
    let scope = shared_workspace_scope_id(&link);
    assert_eq!(scope, shared_workspace_scope_id(&real));
    let suffix = scope.strip_prefix("ws-").expect("ws- prefix");
    assert_eq!(suffix.len(), 24);
    assert!(suffix.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    // Deleted folders fall back to the resolved path instead of throwing.
    let missing = shared_workspace_scope_id(&root.path().join("missing").join("..").join("missing"));
    assert!(
        missing
            .strip_prefix("ws-")
            .is_some_and(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    );
}

/// ts: shared memory root follows the portable config dir and isolates custom agent dirs
#[test]
fn shared_memory_root_follows_the_portable_config_dir_and_isolates_custom_agent_dirs() {
    let root = fixture();
    let env = aiden_core::EnvSnapshot::capture(["HOME"]);
    let home = PathBuf::from(env.get("HOME").expect("HOME"));
    let cfg = root.path().join("cfg");
    let mut env = BTreeMap::new();
    env.insert(AIDEN_CONFIG_DIR_ENV.to_owned(), cfg.to_string_lossy().into_owned());
    assert_eq!(shared_memory_root(None, &home, &env).unwrap(), cfg.join("memory"));

    let home_agent = home.join(".aiden").join("agent");
    assert_eq!(
        shared_memory_root(Some(&home_agent), &home, &BTreeMap::new()).unwrap(),
        home.join(".aiden").join("memory")
    );

    let sandbox = root.path().join("agent");
    assert_eq!(shared_memory_root(Some(&sandbox), &home, &BTreeMap::new()).unwrap(), sandbox.join("shared-memory"));
}

/// ts: memory scope uses the shared folder hash when the desktop knows the folder
#[test]
fn memory_scope_uses_the_shared_folder_hash_when_the_desktop_knows_the_folder() {
    assert_eq!(
        memory_scope_for_chat(Some("workspace-a"), None, Some(Path::new("/repo/project")), false).unwrap(),
        MemoryScope::workspace(shared_workspace_scope_id(Path::new("/repo/project")))
    );
    // Unknown folder keeps the legacy workspace-id scope; Bots keep their own memory files.
    assert_eq!(
        memory_scope_for_chat(Some("workspace-a"), None, None, false).unwrap(),
        MemoryScope::workspace("workspace-a")
    );
    let error = memory_scope_for_chat(Some("workspace-a"), Some("bot-a"), Some(Path::new("/repo/project")), false)
        .expect_err("bot chats have no workspace memory");
    assert!(error.to_string().contains("do not use workspace memory"), "{error}");
}

/// ts: memory store absorbs a legacy database once and remaps scope ids
#[test]
fn memory_store_absorbs_a_legacy_database_once_and_remaps_scope_ids() {
    let root = fixture();
    let legacy_dir = root.path().join("legacy");
    let legacy_scope = MemoryScope::workspace("workspace-uuid-1");
    let legacy = store(&legacy_dir, 1_000);
    put(&legacy, &legacy_scope, "User likes dark mode", "aiden");
    legacy.close();

    let shared_dir = root.path().join("shared");
    let mapped = shared_workspace_scope_id(Path::new("/repo/project"));
    let make = || {
        store(&shared_dir, 0).with_imports(vec![MemoryImportSource {
            file: legacy_dir.join("memory-v1.sqlite"),
            scope_ids: BTreeMap::from([("workspace-uuid-1".to_owned(), mapped.clone())]),
        }])
    };
    let shared = make();
    assert_eq!(shared.list(&MemoryScope::workspace(&mapped)).unwrap().len(), 1);
    shared.close();

    // Reopening does not duplicate, and the legacy file is left intact.
    let reopened = make();
    assert_eq!(reopened.list(&MemoryScope::workspace(&mapped)).unwrap().len(), 1);
    reopened.close();
    let check = store(&legacy_dir, 0);
    assert_eq!(check.list(&legacy_scope).unwrap().len(), 1);
    check.close();
}

/// ts: a changed legacy file is re-absorbed (downgrade writes flow forward)
#[test]
fn a_changed_legacy_file_is_re_absorbed_downgrade_writes_flow_forward() {
    let root = fixture();
    let legacy_dir = root.path().join("legacy");
    let legacy_file = legacy_dir.join("memory-v1.sqlite");
    let legacy = store(&legacy_dir, 1_000);
    let scope = MemoryScope::workspace("ws");
    put(&legacy, &scope, "first fact", "aiden");
    legacy.close();

    let shared_dir = root.path().join("shared");
    let make = || {
        store(&shared_dir, 0)
            .with_imports(vec![MemoryImportSource { file: legacy_file.clone(), scope_ids: BTreeMap::new() }])
    };
    let first = make();
    assert_eq!(first.list(&scope).unwrap().len(), 1);
    first.close();

    let legacy_again = store(&legacy_dir, 2_000);
    put(&legacy_again, &scope, "second fact", "aiden");
    legacy_again.close();
    let file = std::fs::File::options().write(true).open(&legacy_file).unwrap();
    let modified = file.metadata().unwrap().modified().unwrap() + std::time::Duration::from_secs(1);
    file.set_times(std::fs::FileTimes::new().set_modified(modified)).unwrap();
    drop(file);

    let second = make();
    assert_eq!(second.list(&scope).unwrap().len(), 2);
    second.close();
}

/// ts: scope aliases copy rows into the shared scope without resurrecting deletions
#[test]
fn scope_aliases_copy_rows_into_the_shared_scope_without_resurrecting_deletions() {
    let root = fixture();
    let scope = MemoryScope::workspace("workspace-uuid-2");
    let store_handle = store(root.path(), 1_000);
    let fact = store_handle
        .put(MemoryFactInput {
            id: None,
            scope: scope.clone(),
            text: "Portable fact".to_owned(),
            provenance: user_edit("aiden"),
            confidence: None,
            expires_at: None,
            supersedes_id: None,
            always_on: false,
        })
        .unwrap();
    store_handle.close();

    let mapped = shared_workspace_scope_id(Path::new("/repo/other"));
    let make = || {
        store(root.path(), 0)
            .with_scope_aliases(vec![ScopeAlias { from: scope.clone(), to: MemoryScope::workspace(&mapped) }])
    };
    let migrated = make();
    let new_scope = MemoryScope::workspace(&mapped);
    let copied = migrated.list(&new_scope).unwrap();
    assert_eq!(copied.len(), 1);
    // Copies carry derived ids — primary keys are never aliased across scopes.
    assert_ne!(copied[0].id, fact.id);
    // The original scope keeps its rows for downgrade compatibility.
    assert_eq!(migrated.list(&scope).unwrap().len(), 1);

    // A deletion in the new scope must not be resurrected by the alias pass.
    migrated.remove(&new_scope, &copied[0].id).unwrap();
    assert_eq!(migrated.list(&new_scope).unwrap().len(), 0);
    migrated.close();
    let reopened = make();
    assert_eq!(reopened.list(&new_scope).unwrap().len(), 0);
    reopened.close();
}

/// ts: legacy CLI scope ids are absorbed into the shared folder-hash scope
#[test]
fn legacy_cli_scope_ids_are_absorbed_into_the_shared_folder_hash_scope() {
    let root = fixture();
    let workspace_root = root.path().join("ws");
    let legacy_dir = root.path().join("agent").join("memory");
    let legacy = store(&legacy_dir, 1_000);
    let cli_scope = MemoryScope::workspace(legacy_cli_workspace_scope_id(&workspace_root));
    put(&legacy, &cli_scope, "Terminal fact", "aiden-cli");
    legacy.close();

    let shared = store(&root.path().join("agent").join("shared-memory"), 0).with_imports(vec![MemoryImportSource {
        file: legacy_dir.join("memory-v1.sqlite"),
        scope_ids: BTreeMap::from([
            (cli_scope.id.clone(), shared_workspace_scope_id(&workspace_root)),
            (
                legacy_cli_workspace_scope_id(&canonical_workspace_path(&workspace_root)),
                shared_workspace_scope_id(&workspace_root),
            ),
        ]),
    }]);
    let new_scope = MemoryScope::workspace(shared_workspace_scope_id(&workspace_root));
    let texts: Vec<String> = shared.list(&new_scope).unwrap().into_iter().map(|fact| fact.text).collect();
    assert_eq!(texts, vec!["Terminal fact".to_owned()]);
    shared.close();
}

/// ts: a legacy scope unmapped at first import still remaps once the workspace is known
#[test]
fn a_legacy_scope_unmapped_at_first_import_still_remaps_once_the_workspace_is_known() {
    let root = fixture();
    let legacy_dir = root.path().join("legacy");
    let legacy_file = legacy_dir.join("memory-v1.sqlite");
    let folder = root.path().join("ws-b");
    let cli_scope = MemoryScope::workspace(legacy_cli_workspace_scope_id(&folder));
    let legacy = store(&legacy_dir, 1_000);
    put(&legacy, &cli_scope, "Folder B fact", "aiden-cli");
    legacy.close();

    let shared_dir = root.path().join("shared");
    // First open with NO remap: the cli-* rows are preserved under their own scope.
    let first = store(&shared_dir, 0)
        .with_imports(vec![MemoryImportSource { file: legacy_file.clone(), scope_ids: BTreeMap::new() }]);
    let texts: Vec<String> = first.list(&cli_scope).unwrap().into_iter().map(|fact| fact.text).collect();
    assert_eq!(texts, vec!["Folder B fact".to_owned()]);
    first.close();

    // Reopening with the scope now mapped must re-import under the canonical
    // ws-* scope despite the earlier import markers.
    let ws_scope = MemoryScope::workspace(shared_workspace_scope_id(&folder));
    let second = store(&shared_dir, 0).with_imports(vec![MemoryImportSource {
        file: legacy_file,
        scope_ids: BTreeMap::from([(cli_scope.id.clone(), ws_scope.id.clone())]),
    }]);
    let texts: Vec<String> = second.list(&ws_scope).unwrap().into_iter().map(|fact| fact.text).collect();
    assert_eq!(texts, vec!["Folder B fact".to_owned()]);
    second.close();
}

/// ts: a corrupt or invalid legacy row is skipped without poisoning the import
#[test]
fn a_corrupt_or_invalid_legacy_row_is_skipped_without_poisoning_the_import() {
    let root = fixture();
    let legacy_file = root.path().join("loose.sqlite");
    // Build a schema-divergent legacy file with rows no valid store would write.
    let loose = rusqlite::Connection::open(&legacy_file).unwrap();
    loose
        .execute_batch(
            "
            CREATE TABLE memory_facts (
              id TEXT PRIMARY KEY, scope_kind TEXT, scope_id TEXT, normalized_text TEXT,
              provenance_kind TEXT, source_id TEXT, source_chat_id TEXT, source_message_id TEXT,
              created_at INTEGER, updated_at INTEGER, confidence REAL, expires_at INTEGER,
              review_state TEXT, state TEXT, supersedes_id TEXT, always_on INTEGER
            );
            INSERT INTO memory_facts VALUES (
              'good-1', 'workspace', 'ws-a', 'valid fact', 'user_edit', 'aiden', NULL, NULL,
              1, 1, 0.5, NULL, 'approved', 'active', NULL, 0
            );
            INSERT INTO memory_facts VALUES (
              'bad id with spaces', 'workspace', 'ws-a', 'unremovable id', 'user_edit', 'aiden', NULL, NULL,
              1, 1, 0.5, NULL, 'approved', 'active', NULL, 0
            );
            INSERT INTO memory_facts VALUES (
              'bad-2', 'workspace', 'ws-a', 'sk-ant-api03-AAAAAAAABBBBBBBBCCCCCCCC', 'user_edit', 'aiden', NULL, NULL,
              1, 1, 0.5, NULL, 'approved', 'active', NULL, 0
            );
            INSERT INTO memory_facts VALUES (
              'bad-3', 'workspace', 'ws-a', 'nine lives', 'nonsense_kind', NULL, NULL, NULL,
              1, 1, 9.9, NULL, 'approved', 'active', NULL, 0
            );
            ",
        )
        .unwrap();
    drop(loose);

    let shared = store(&root.path().join("shared"), 0)
        .with_imports(vec![MemoryImportSource { file: legacy_file, scope_ids: BTreeMap::new() }]);
    let scope = MemoryScope::workspace("ws-a");
    // Only the valid row lands; the store stays usable afterwards.
    let texts: Vec<String> = shared.list(&scope).unwrap().into_iter().map(|fact| fact.text).collect();
    assert_eq!(texts, vec!["valid fact".to_owned()]);
    put(&shared, &scope, "post-import write works", "aiden");
    assert_eq!(shared.list(&scope).unwrap().len(), 2);
    shared.close();
}

/// ts: two surfaces can write to the shared store concurrently
#[test]
fn two_surfaces_can_write_to_the_shared_store_concurrently() {
    let root = fixture();
    let scope = MemoryScope::workspace("ws-shared");
    let a = store(root.path(), 1_000);
    let b = store(root.path(), 2_000);
    std::thread::scope(|threads| {
        threads.spawn(|| put(&a, &scope, "from surface A", "aiden"));
        threads.spawn(|| put(&b, &scope, "from surface B", "aiden-cli"));
    });
    let mut texts: Vec<String> = a.list(&scope).unwrap().into_iter().map(|fact| fact.text).collect();
    texts.sort();
    assert_eq!(texts, vec!["from surface A".to_owned(), "from surface B".to_owned()]);
    a.close();
    b.close();
}
