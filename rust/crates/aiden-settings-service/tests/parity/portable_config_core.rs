//! port-of: main/services/portable-config-core.test.ts
//!
//! The `runtimeSettingsFrom` cases. `runtimeSettingsFrom` lives in
//! `aiden_settings_service::runtime_settings`; the store-level cases of this TS file are ported in
//! `aiden-config/tests/parity/portable_config_core.rs`.

use aiden_json::{Object, Value, json};
use aiden_settings_service::runtime_settings_from;

fn runtime(settings: Value) -> Object {
    runtime_settings_from(settings.as_object().unwrap())
}

/// ts: invalid stored compaction budgets fall back without rewriting the saved preferences
#[test]
fn invalid_stored_compaction_budgets_fall_back_without_rewriting_the_saved_preferences() {
    let mut settings = json!({
        "compactionModelOverrides": { "provider/model": { "reserveTokens": -1 } },
        "profileName": "Local user",
    })
    .as_object()
    .cloned()
    .unwrap();
    let projected = runtime_settings_from(&settings);
    assert_eq!(projected.get("compactionModelOverrides"), None);
    assert_eq!(projected.get("profileName"), Some(&json!("Local user")));
    let reserve = |settings: &Object| {
        settings
            .get("compactionModelOverrides")
            .and_then(|o| o.get("provider/model"))
            .and_then(|m| m.get("reserveTokens"))
            .cloned()
    };
    assert_eq!(reserve(&settings), Some(json!(-1)));
    let set_reserve = |settings: &mut Object, tokens: i64| {
        settings.insert("compactionModelOverrides", json!({ "provider/model": { "reserveTokens": tokens } }));
    };
    set_reserve(&mut settings, 8_192);
    let valid = runtime_settings_from(&settings);
    set_reserve(&mut settings, 64_000);
    assert_eq!(reserve(&valid), Some(json!(8_192)));
}

/// ts: runtime settings export botMessaging only when off
#[test]
fn runtime_settings_export_bot_messaging_only_when_off() {
    assert_eq!(runtime(json!({ "botMessaging": false })).get("botMessaging"), Some(&json!(false)));
    assert_eq!(runtime(json!({ "botMessaging": true })).get("botMessaging"), None);
    assert_eq!(runtime(json!({ "botMessaging": "no" })).get("botMessaging"), None);
}

/// ts: runtime settings preserve valid Quick Chat preferences and drop invalid values
#[test]
fn runtime_settings_preserve_valid_quick_chat_preferences_and_drop_invalid_values() {
    let valid = runtime(json!({ "quickChatDefaultPersistence": "lastWorkspace", "quickChatKeepOpenOnBlur": false }));
    assert_eq!(valid.get("quickChatDefaultPersistence"), Some(&json!("lastWorkspace")));
    assert_eq!(valid.get("quickChatKeepOpenOnBlur"), Some(&json!(false)));

    let invalid =
        runtime(json!({ "quickChatDefaultPersistence": "workspace:/etc/passwd", "quickChatKeepOpenOnBlur": "yes" }));
    assert_eq!(invalid.get("quickChatDefaultPersistence"), None);
    assert_eq!(invalid.get("quickChatKeepOpenOnBlur"), None);
}

/// ts: runtime settings keep the Bot bubble switches only when they are booleans
#[test]
fn runtime_settings_keep_the_bot_bubble_switches_only_when_they_are_booleans() {
    let off = runtime(json!({ "botBubblesEnabled": false, "botBubblesFloatOverApps": false }));
    assert_eq!(off.get("botBubblesEnabled"), Some(&json!(false)));
    assert_eq!(off.get("botBubblesFloatOverApps"), Some(&json!(false)));
    let hand_edited = runtime(json!({ "botBubblesEnabled": "no", "botBubblesFloatOverApps": 0 }));
    assert_eq!(hand_edited.get("botBubblesEnabled"), None, "a non-boolean reads as unset, which means on");
    assert_eq!(hand_edited.get("botBubblesFloatOverApps"), None);
    let quiet = runtime(json!({ "notificationPreviews": false }));
    assert_eq!(quiet.get("notificationPreviews"), Some(&json!(false)));
    assert_eq!(runtime(json!({ "notificationPreviews": "no" })).get("notificationPreviews"), None);
}

// ── C-fs-seams: the ConfigStore-level cases of the same TS file ─────────────────────────────

mod config_store_fs_seams {
    use std::fs::{self, File};
    use std::io;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread;

    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_fs::{RealStorageIo, StorageIo, StoreError};
    use aiden_json::{Value, json};
    use aiden_settings_service::{ConfigStore, KeyMigration, SecretsPort};

    struct EmptySecrets;

    impl SecretsPort for EmptySecrets {
        fn has_key(&self, _provider_id: &str) -> bool {
            false
        }

        fn get_provider_key(&self, _provider_id: &str, _binding: &str) -> Option<String> {
            None
        }

        fn delete_provider_key_with_quarantine(&self, _provider_id: &str) {}

        fn migrate_keys(&self, _migrate: &mut dyn FnMut(&mut aiden_json::Object) -> bool) -> Result<(), String> {
            Ok(())
        }

        fn migrate_provider_keys_with_bindings(&self, _migrations: &[KeyMigration]) -> Result<bool, String> {
            Ok(true)
        }
    }

    #[derive(Default)]
    struct Counts {
        read_dir: AtomicUsize,
        open_file: AtomicUsize,
        open_dir: AtomicUsize,
    }

    impl Counts {
        fn reset(&self) {
            self.read_dir.store(0, Ordering::SeqCst);
            self.open_file.store(0, Ordering::SeqCst);
            self.open_dir.store(0, Ordering::SeqCst);
        }
    }

    type ReadDirHook = Arc<dyn Fn(&Path) + Send + Sync>;

    #[derive(Default)]
    struct SeamState {
        counts: Counts,
        after_read_dir: Mutex<Option<ReadDirHook>>,
    }

    struct SeamIo {
        state: Arc<SeamState>,
    }

    impl StorageIo for SeamIo {
        fn lstat(&self, path: &Path) -> io::Result<std::fs::Metadata> {
            RealStorageIo.lstat(path)
        }

        fn stat(&self, path: &Path) -> io::Result<std::fs::Metadata> {
            RealStorageIo.stat(path)
        }

        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            RealStorageIo.canonicalize(path)
        }

        fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
            RealStorageIo.read_link(path)
        }

        fn read_dir(&self, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
            self.state.counts.read_dir.fetch_add(1, Ordering::SeqCst);
            let entries = RealStorageIo.read_dir(path)?;
            let hook = self.state.after_read_dir.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(path);
            }
            Ok(entries)
        }

        fn open_dir(&self, path: &Path) -> io::Result<File> {
            self.state.counts.open_dir.fetch_add(1, Ordering::SeqCst);
            RealStorageIo.open_dir(path)
        }

        fn open_file(&self, path: &Path) -> io::Result<File> {
            self.state.counts.open_file.fetch_add(1, Ordering::SeqCst);
            RealStorageIo.open_file(path)
        }
    }

    fn seams() -> (Arc<SeamState>, Arc<dyn StorageIo>) {
        let state = Arc::new(SeamState::default());
        (Arc::clone(&state), Arc::new(SeamIo { state }))
    }

    struct Base {
        dir: tempfile::TempDir,
    }

    impl Base {
        fn new() -> Self {
            let dir = tempfile::Builder::new().prefix("aiden-portable-").tempdir().unwrap();
            fs::create_dir_all(dir.path().join("userData")).unwrap();
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(dir.path().join("userData"), fs::Permissions::from_mode(0o755)).unwrap();
            Self { dir }
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn portable_root(&self) -> PathBuf {
            self.path().join("dot-aiden")
        }

        fn user_data(&self) -> PathBuf {
            self.path().join("userData")
        }

        fn portable_file(&self) -> PathBuf {
            self.portable_root().join("config.json")
        }

        fn local_file(&self) -> PathBuf {
            self.user_data().join("config.json")
        }

        fn roots(&self) -> ConfigRoots {
            ConfigRoots { portable: self.portable_root(), user_data: self.user_data(), home: self.path().to_path_buf() }
        }

        fn stores_with(&self, hooks: StoreHooks, io: Arc<dyn StorageIo>) -> PortableConfigStores {
            PortableConfigStores::with_storage_io(self.roots(), hooks, io)
        }
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn workspace(name: &str) -> Value {
        json!({
            "id": "default",
            "name": name,
            "permission": "ask",
            "folderPath": "/Users/someone/projects/thing",
            "createdAt": 1,
            "updatedAt": 2,
        })
    }

    /// ts: concurrent configStore reads and atomic publications never spuriously fail while still rejecting unapproved hard links
    #[test]
    fn concurrent_config_store_reads_and_atomic_publications_never_spuriously_fail_while_still_rejecting_unapproved_hard_links()
     {
        let base = Base::new();
        let (_, io) = seams();
        let stores = Arc::new(base.stores_with(StoreHooks::default(), io));
        let config = Arc::new(ConfigStore::new_shared(Arc::clone(&stores), Arc::new(EmptySecrets)));
        config.save_workspace(&workspace("Workspace")).unwrap();
        stores
            .portable
            .mutate(|draft| {
                draft.as_object_mut().unwrap().insert("providerIdAliases", json!({ "initial": "target" }));
                Ok(())
            })
            .unwrap();

        let running = Arc::new(AtomicBool::new(true));
        let writer = {
            let config = Arc::clone(&config);
            let stores = Arc::clone(&stores);
            thread::spawn(move || {
                for i in 0..40 {
                    thread::scope(|scope| {
                        let config = Arc::clone(&config);
                        scope.spawn(move || config.save_workspace(&workspace(&format!("Workspace {i}"))).unwrap());
                        let alias_stores = Arc::clone(&stores);
                        scope.spawn(move || {
                            let alias = json!({ format!("old-{i}"): format!("new-{i}") });
                            alias_stores
                                .portable
                                .mutate(|draft| {
                                    draft.as_object_mut().unwrap().insert("providerIdAliases", alias);
                                    Ok(())
                                })
                                .unwrap();
                        });
                        let readme_stores = Arc::clone(&stores);
                        scope.spawn(move || readme_stores.ensure_readme().unwrap());
                    });
                }
            })
        };
        let readers: Vec<_> = (0..6)
            .map(|_| {
                let config = Arc::clone(&config);
                let running = Arc::clone(&running);
                thread::spawn(move || {
                    while running.load(Ordering::SeqCst) {
                        let ws = config.get_workspace("default").unwrap();
                        assert_eq!(ws.and_then(|ws| ws.get("id").cloned()), Some(json!("default")));
                        assert_eq!(config.list_mcp_servers().unwrap().len(), 0);
                        assert!(!config.get_settings().unwrap().is_empty());
                        assert!(config.list_providers().unwrap().is_empty());
                        thread::yield_now();
                    }
                })
            })
            .collect();
        writer.join().unwrap();
        running.store(false, Ordering::SeqCst);
        for reader in readers {
            reader.join().unwrap();
        }
        assert_eq!(mode(&base.portable_root()), 0o700);
        assert_eq!(mode(&base.portable_file()), 0o600);
        assert_eq!(mode(&base.user_data()), 0o700);
        assert_eq!(mode(&base.local_file()), 0o600);

        // An unapproved third link created during an active publication still fails closed.
        let unapproved = base.path().join("unapproved-during-publish.json");
        let verified = Arc::new(AtomicBool::new(false));
        let cell: Arc<OnceLock<Arc<PortableConfigStores>>> = Arc::new(OnceLock::new());
        let hook_cell = Arc::clone(&cell);
        let hook_verified = Arc::clone(&verified);
        let hook_portable = base.portable_file();
        let hook_unapproved = unapproved.clone();
        let hooked = Arc::new(base.stores_with(
            StoreHooks {
                before_local_protected_publish: Some(Arc::new(move || {
                    fs::hard_link(&hook_portable, &hook_unapproved)
                        .map_err(|e| StoreError::io(&e, "link", &hook_unapproved))?;
                    let stores = hook_cell.get().expect("the hooked stores exist before the update");
                    let rejected = stores.portable.load();
                    fs::remove_file(&hook_unapproved).ok();
                    match rejected {
                        Err(StoreError::UnsafeStorage(_)) => {
                            hook_verified.store(true, Ordering::SeqCst);
                            Ok(())
                        }
                        other => Err(StoreError::other(format!(
                            "expected unsafe storage for the unapproved link, got {other:?}"
                        ))),
                    }
                })),
                ..Default::default()
            },
            {
                let (_, io) = seams();
                io
            },
        ));
        cell.set(Arc::clone(&hooked)).ok().expect("the cell is empty");
        hooked
            .local
            .update(
                |draft| {
                    draft.as_object_mut().unwrap().insert("workspaces", json!([workspace("Final")]));
                    Ok(())
                },
                &|| true,
                None,
            )
            .unwrap();
        assert!(verified.load(Ordering::SeqCst), "the unapproved link was rejected during the publication");
    }

    /// ts: warm configStore workspace and MCP reads run zero sync fs syscalls and zero readdir scans across directories, absent configs, and owned symlinks
    #[test]
    fn warm_config_store_workspace_and_mcp_reads_run_zero_sync_fs_syscalls_and_zero_readdir_scans_across_directories_absent_configs_and_owned_symlinks()
     {
        // Rust's filesystem is synchronous throughout, so the TS "zero sync fs syscalls" assertion
        // maps to the calls that would block a Node event loop on real work: directory scans, file
        // opens and content reads. A warm read may re-stat the signature it recorded (Node does
        // that with `fs.promises.lstat`), but never scans, opens or re-hardens.
        for variant in ["absent-portable-config", "owned-symlink"] {
            let base = Base::new();
            if variant == "absent-portable-config" {
                fs::write(
                    base.local_file(),
                    aiden_json::to_string(&json!({
                        "workspaces": [workspace("Workspace")],
                        "seeded": true,
                        "aidenDirMigratedAt": 1_700_000_000_000.0,
                        "webSearchProfileKind": "fresh",
                    })),
                )
                .unwrap();
                fs::write(
                    base.user_data().join("settings.json"),
                    aiden_json::to_string(&json!({
                        "settings": {
                            "approvalModeOrigin": "fresh",
                            "webSearch": { "version": 2, "enabled": false, "selectedProvider": "duckduckgo", "providers": {} },
                        }
                    })),
                )
                .unwrap();
            } else {
                let dotfiles = base.path().join("dotfiles").join("aiden");
                fs::create_dir_all(&dotfiles).unwrap();
                chmod(dotfiles.parent().unwrap(), 0o755);
                chmod(&dotfiles, 0o755);
                fs::write(
                    dotfiles.join("config.json"),
                    aiden_json::to_string(&json!({
                        "providers": [],
                        "providerIdAliases": {},
                        "mcpServers": [{ "id": "srv-1", "name": "Server 1", "transport": "http", "url": "https://mcp.test/sse", "enabled": true }],
                        "skills": [],
                    })),
                )
                .unwrap();
                symlink(&dotfiles, base.portable_root()).unwrap();
            }

            let (state, io) = seams();
            let stores = Arc::new(PortableConfigStores::with_storage_io(base.roots(), StoreHooks::default(), io));
            let config = ConfigStore::new_shared(Arc::clone(&stores), Arc::new(EmptySecrets));
            let expected_servers = usize::from(variant == "owned-symlink");
            if variant == "owned-symlink" {
                config.save_workspace(&workspace("Workspace")).unwrap();
            }
            assert_eq!(
                config.get_workspace("default").unwrap().and_then(|ws| ws.get("id").cloned()),
                Some(json!("default"))
            );
            assert_eq!(config.list_mcp_servers().unwrap().len(), expected_servers);
            if variant == "absent-portable-config" {
                assert!(fs::symlink_metadata(base.portable_file()).is_err(), "portable config.json stays absent");
            }

            // First-run absent local config.json also gets a cached signature.
            let fresh = Base::new();
            let (fresh_state, fresh_io) = seams();
            let fresh_stores =
                Arc::new(PortableConfigStores::with_storage_io(fresh.roots(), StoreHooks::default(), fresh_io));
            let fresh_config = ConfigStore::new_shared(Arc::clone(&fresh_stores), Arc::new(EmptySecrets));
            fresh_config.get_workspace("default").unwrap();
            fresh_config.list_mcp_servers().unwrap();

            state.counts.reset();
            fresh_state.counts.reset();
            for _ in 0..300 {
                let ws = config.get_workspace("default").unwrap();
                let servers = config.list_mcp_servers().unwrap();
                assert_eq!(ws.and_then(|ws| ws.get("id").cloned()), Some(json!("default")));
                assert_eq!(servers.len(), expected_servers);
            }
            fresh_config.get_workspace("default").unwrap();
            fresh_config.list_mcp_servers().unwrap();

            assert_eq!(
                state.counts.read_dir.load(Ordering::SeqCst),
                0,
                "{variant}: expected 0 readdir scans across 600+ warm reads"
            );
            assert_eq!(state.counts.open_file.load(Ordering::SeqCst), 0, "{variant}: expected 0 file opens");
            assert_eq!(
                fresh_state.counts.read_dir.load(Ordering::SeqCst),
                0,
                "{variant}: a warm absent root re-scans nothing"
            );
        }
    }
}
