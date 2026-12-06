//! port-of: main/services/portable-config-core.test.ts
//!
//! The cached-protector cases. TS mocks `fs.lstat`/`fs.readdir`/`process.getuid` and counts
//! `*Sync`/`readdir`/`open` calls; [`aiden_fs::StorageIo`] answers those same calls in Rust, so
//! the signature cache is exercised through the production protector.

use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use aiden_config::{Migration, PortableConfigStores, StoreHooks};
use aiden_fs::{RealStorageIo, StorageIo, StoreError};
use aiden_json::{Value, json};

use crate::support::Base;

type ReadDirHook = Arc<dyn Fn(&Path) + Send + Sync>;
type ReadDirFilter = Arc<dyn Fn(&Path, Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> + Send + Sync>;

struct SeamState {
    /// `u32::MAX` reads the real uid (`process.getuid` is unmocked).
    uid: AtomicU32,
    read_dir_calls: AtomicUsize,
    open_file_calls: AtomicUsize,
    open_dir_calls: AtomicUsize,
    /// Runs after the real directory read returned, like the TS `fs.readdir` mock.
    after_read_dir: Mutex<Option<ReadDirHook>>,
    /// Rewrites what a directory read returns (an incomplete scan).
    filter_read_dir: Mutex<Option<ReadDirFilter>>,
}

impl Default for SeamState {
    fn default() -> Self {
        Self {
            uid: AtomicU32::new(u32::MAX),
            read_dir_calls: AtomicUsize::new(0),
            open_file_calls: AtomicUsize::new(0),
            open_dir_calls: AtomicUsize::new(0),
            after_read_dir: Mutex::new(None),
            filter_read_dir: Mutex::new(None),
        }
    }
}

impl SeamState {
    fn read_dir_calls(&self) -> usize {
        self.read_dir_calls.load(Ordering::SeqCst)
    }

    fn reset_counts(&self) {
        self.read_dir_calls.store(0, Ordering::SeqCst);
        self.open_file_calls.store(0, Ordering::SeqCst);
        self.open_dir_calls.store(0, Ordering::SeqCst);
    }

    fn set_read_dir_hook(&self, hook: impl Fn(&Path) + Send + Sync + 'static) {
        *self.after_read_dir.lock().unwrap() = Some(Arc::new(hook));
    }
}

struct SeamIo {
    state: Arc<SeamState>,
}

impl StorageIo for SeamIo {
    fn uid(&self) -> u32 {
        let fake = self.state.uid.load(Ordering::SeqCst);
        if fake == u32::MAX { <RealStorageIo as StorageIo>::uid(&RealStorageIo) } else { fake }
    }

    fn lstat(&self, path: &Path) -> io::Result<Metadata> {
        RealStorageIo.lstat(path)
    }

    fn stat(&self, path: &Path) -> io::Result<Metadata> {
        RealStorageIo.stat(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        RealStorageIo.canonicalize(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        RealStorageIo.read_link(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
        self.state.read_dir_calls.fetch_add(1, Ordering::SeqCst);
        let mut entries = RealStorageIo.read_dir(path)?;
        let filter = self.state.filter_read_dir.lock().unwrap().clone();
        if let Some(filter) = filter {
            entries = filter(path, entries);
        }
        let hook = self.state.after_read_dir.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(path);
        }
        Ok(entries)
    }

    fn open_dir(&self, path: &Path) -> io::Result<File> {
        self.state.open_dir_calls.fetch_add(1, Ordering::SeqCst);
        RealStorageIo.open_dir(path)
    }

    fn open_file(&self, path: &Path) -> io::Result<File> {
        self.state.open_file_calls.fetch_add(1, Ordering::SeqCst);
        RealStorageIo.open_file(path)
    }
}

fn seams() -> (Arc<SeamState>, Arc<SeamIo>) {
    let state = Arc::new(SeamState::default());
    (Arc::clone(&state), Arc::new(SeamIo { state }))
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn assert_unsafe(error: StoreError) {
    assert!(matches!(error, StoreError::UnsafeStorage(_)), "expected unsafe storage, got {error:?}");
    assert!(error.to_string().contains("storage must be a private"), "{error}");
}

fn skill_name(config: &Value) -> Option<String> {
    config
        .get("skills")
        .and_then(Value::as_array)
        .and_then(|skills| skills.first())
        .and_then(|skill| skill.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn workspace() -> Value {
    json!({
        "id": "default",
        "name": "Workspace",
        "permission": "ask",
        "folderPath": "/Users/someone/projects/thing",
        "createdAt": 1,
        "updatedAt": 2,
    })
}

fn workspace_name(config: &Value) -> Option<String> {
    config
        .get("workspaces")
        .and_then(Value::as_array)
        .and_then(|workspaces| workspaces.first())
        .and_then(|workspace| workspace.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A portable and local root whose parents already have permissive modes, so the protector is
/// the only thing that tightens them.
fn permissive_roots() -> Base {
    let base = Base::new("aiden-portable-");
    chmod(base.path(), 0o755);
    chmod(&base.user_data(), 0o755);
    base
}

/// ts: private storage rejects ownership mismatches before changing root or config modes
#[test]
fn private_storage_rejects_ownership_mismatches_before_changing_root_or_config_modes() {
    let base = permissive_roots();
    let root = base.portable_root();
    fs::create_dir(&root).unwrap();
    chmod(&root, 0o755);
    fs::write(base.portable_file(), "preserve").unwrap();
    chmod(&base.portable_file(), 0o644);

    let (state, io) = seams();
    let stores = base.stores_with_io(io);
    let uid = fs::metadata(base.path()).unwrap().uid();
    state.uid.store(uid + 1, Ordering::SeqCst);
    assert_unsafe(stores.portable.load().unwrap_err());
    assert_eq!(mode(&root), 0o755);
    assert_eq!(mode(&base.portable_file()), 0o644);
    assert_eq!(fs::read_to_string(base.portable_file()).unwrap(), "preserve");
}

/// ts: warm configStore workspace and MCP reads run zero sync fs syscalls and zero readdir scans across directories, absent configs, and owned symlinks
#[test]
fn warm_reads_run_zero_directory_scans_and_zero_file_opens_across_directories_absent_configs_and_owned_symlinks() {
    // Rust's filesystem is synchronous throughout, so the TS "zero sync fs syscalls" assertion
    // maps to the calls that would block a Node event loop on real work: directory scans, file
    // opens and content reads. A warm read may re-stat the signature it recorded (Node does that
    // with `fs.promises.lstat`), but it never scans a directory, opens a file or re-hardens.
    for variant in ["absent-portable-config", "owned-symlink"] {
        let base = permissive_roots();
        let parent = base.path().to_path_buf();
        if variant == "absent-portable-config" {
            fs::write(
                base.local_file(),
                aiden_json::to_string(&json!({
                    "workspaces": [workspace()],
                    "seeded": true,
                    "aidenDirMigratedAt": 1_700_000_000_000.0,
                    "webSearchProfileKind": "fresh",
                })),
            )
            .unwrap();
            fs::write(
                base.user_data().join("settings.json"),
                aiden_json::to_string(&json!({ "settings": { "approvalModeOrigin": "fresh" } })),
            )
            .unwrap();
        } else {
            let dotfiles = parent.join("dotfiles").join("aiden");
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
        let stores = base.stores_with_io(io);
        if variant == "owned-symlink" {
            stores
                .local
                .mutate(|draft| {
                    draft.as_object_mut().unwrap().insert("workspaces", json!([workspace()]));
                    Ok(())
                })
                .unwrap();
        }
        stores.portable.load().unwrap();
        let servers = stores.portable.load().unwrap();
        assert_eq!(
            servers.get("mcpServers").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
            usize::from(variant == "owned-symlink")
        );
        if variant == "absent-portable-config" {
            assert!(fs::symlink_metadata(base.portable_file()).is_err(), "portable config.json stays absent");
        }

        stores.local.load().unwrap();

        // First-run absent local config.json also gets a cached signature.
        let fresh = permissive_roots();
        let (fresh_state, fresh_io) = seams();
        let fresh_stores = fresh.stores_with_io(fresh_io);
        fresh_stores.local.load().unwrap();
        fresh_stores.portable.load().unwrap();

        state.reset_counts();
        fresh_state.reset_counts();
        for _ in 0..300 {
            assert_eq!(
                workspace_name(&stores.local.load().unwrap()).as_deref(),
                Some("Workspace"),
                "{variant}: the workspace is served from the warm cache"
            );
            let config = stores.portable.load().unwrap();
            assert_eq!(
                config.get("mcpServers").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
                usize::from(variant == "owned-symlink")
            );
        }
        fresh_stores.local.load().unwrap();
        fresh_stores.portable.load().unwrap();

        assert_eq!(state.read_dir_calls(), 0, "{variant}: expected 0 readdir scans across 600+ warm reads");
        assert_eq!(state.open_file_calls.load(Ordering::SeqCst), 0, "{variant}: expected 0 file opens");
        assert_eq!(state.open_dir_calls.load(Ordering::SeqCst), 0, "{variant}: expected 0 directory opens");
        assert_eq!(fresh_state.read_dir_calls(), 0, "{variant}: a warm absent root re-scans nothing");
    }
}

/// ts: cached signatures invalidate immediately on permission changes, symlink retargets, config links, or foreign owners
#[test]
fn cached_signatures_invalidate_immediately_on_permission_changes_symlink_retargets_config_links_or_foreign_owners() {
    let base = permissive_roots();
    let parent = base.path().to_path_buf();
    let dotfiles_a = parent.join("dotfiles-a");
    let dotfiles_b = parent.join("dotfiles-b");
    fs::create_dir(&dotfiles_a).unwrap();
    fs::create_dir(&dotfiles_b).unwrap();
    chmod(&dotfiles_a, 0o755);
    chmod(&dotfiles_b, 0o755);
    let file_a = dotfiles_a.join("config.json");
    fs::write(
        &file_a,
        aiden_json::to_string(&json!({
            "skills": [{ "id": "s1", "name": "alpha", "description": "d", "instructions": "i", "enabled": true }]
        })),
    )
    .unwrap();
    fs::write(
        base.local_file(),
        aiden_json::to_string(&json!({
            "workspaces": [workspace()],
            "seeded": true,
            "aidenDirMigratedAt": 1_700_000_000_000.0,
        })),
    )
    .unwrap();
    symlink(&dotfiles_a, base.portable_root()).unwrap();

    let (state, io) = seams();
    let stores = base.stores_with_io(io);
    assert_eq!(skill_name(&stores.portable.load().unwrap()).as_deref(), Some("alpha"));
    assert_eq!(workspace_name(&stores.local.load().unwrap()).as_deref(), Some("Workspace"));

    // Warm hit baseline.
    stores.portable.load().unwrap();
    stores.local.load().unwrap();
    let baseline = state.read_dir_calls();
    stores.portable.load().unwrap();
    stores.local.load().unwrap();
    assert_eq!(state.read_dir_calls(), baseline, "warm reads hit the cached signature");

    // 1. Loosening file or directory permissions invalidates on the very next read and re-hardens.
    chmod(&file_a, 0o644);
    stores.portable.load().unwrap();
    let after_file_reharden = state.read_dir_calls();
    assert!(after_file_reharden > baseline, "cold re-hardening scanned the directory");
    assert_eq!(mode(&file_a), 0o600);
    stores.portable.load().unwrap();
    assert_eq!(state.read_dir_calls(), after_file_reharden, "re-cached after re-hardening");

    chmod(&dotfiles_a, 0o755);
    stores.portable.load().unwrap();
    let after_dir_reharden = state.read_dir_calls();
    assert!(after_dir_reharden > after_file_reharden, "a loosened directory invalidated the cached signature");
    assert_eq!(mode(&dotfiles_a), 0o700);

    // 2. Loosening a non-sticky ancestor invalidates and fails closed before returning the cache.
    chmod(&parent, 0o777);
    assert_unsafe(stores.portable.load().unwrap_err());
    chmod(&parent, 0o755);
    assert_eq!(skill_name(&stores.portable.load().unwrap()).as_deref(), Some("alpha"));

    // 3. Retargeting the owned root symlink invalidates on the very next read.
    fs::remove_file(base.portable_root()).unwrap();
    symlink(&dotfiles_b, base.portable_root()).unwrap();
    let before_retarget = state.read_dir_calls();
    stores.portable.load().unwrap();
    assert!(state.read_dir_calls() > before_retarget, "a retargeted symlink missed the cached signature");
    assert_eq!(mode(&dotfiles_b), 0o700, "the new symlink target was hardened");

    let unsafe_parent = parent.join("world-writable");
    let unsafe_target = unsafe_parent.join("dot-aiden");
    fs::create_dir_all(&unsafe_target).unwrap();
    chmod(&unsafe_parent, 0o777);
    chmod(&unsafe_target, 0o755);
    fs::remove_file(base.portable_root()).unwrap();
    symlink(&unsafe_target, base.portable_root()).unwrap();
    assert_unsafe(stores.portable.load().unwrap_err());

    let victim_file = parent.join("not-a-directory.json");
    fs::write(&victim_file, r#"{"keep":true}"#).unwrap();
    chmod(&victim_file, 0o644);
    fs::remove_file(base.portable_root()).unwrap();
    symlink(&victim_file, base.portable_root()).unwrap();
    let error = stores.portable.load().unwrap_err();
    assert_eq!(error.code(), Some("EEXIST"), "{error}");
    assert_eq!(mode(&victim_file), 0o644);

    fs::remove_file(base.portable_root()).unwrap();
    symlink(&dotfiles_a, base.portable_root()).unwrap();
    assert_eq!(skill_name(&stores.portable.load().unwrap()).as_deref(), Some("alpha"));

    // 4. Hard-linking or symlinking config.json invalidates on the very next read.
    let hard_link_alias = parent.join("unapproved-hardlink.json");
    fs::hard_link(&file_a, &hard_link_alias).unwrap();
    assert_unsafe(stores.portable.load().unwrap_err());
    fs::remove_file(&hard_link_alias).unwrap();
    assert_eq!(skill_name(&stores.portable.load().unwrap()).as_deref(), Some("alpha"));

    let local_backup = fs::read(base.local_file()).unwrap();
    fs::remove_file(base.local_file()).unwrap();
    symlink(&victim_file, base.local_file()).unwrap();
    assert_unsafe(stores.local.load().unwrap_err());
    fs::remove_file(base.local_file()).unwrap();
    fs::write(base.local_file(), &local_backup).unwrap();
    assert_eq!(workspace_name(&stores.local.load().unwrap()).as_deref(), Some("Workspace"));

    // 5. A foreign owner invalidates the warm cached signature immediately.
    let current_uid = fs::metadata(base.path()).unwrap().uid();
    state.uid.store(current_uid + 1, Ordering::SeqCst);
    assert_unsafe(stores.portable.load().unwrap_err());
    assert_unsafe(stores.local.load().unwrap_err());
    state.uid.store(u32::MAX, Ordering::SeqCst);
    assert_eq!(skill_name(&stores.portable.load().unwrap()).as_deref(), Some("alpha"));
}

/// ts: signature cache is bypassed whenever ownedPublicationPaths or archivePublicationPaths is non-empty
#[test]
fn signature_cache_is_bypassed_whenever_owned_publication_paths_or_archive_publication_paths_is_non_empty() {
    let base = permissive_roots();
    fs::write(
        base.local_file(),
        aiden_json::to_string(&json!({
            "providers": [],
            "providerIdAliases": {},
            "seeded": true,
            "mcpServers": [],
            "skills": [],
            "workspaces": [workspace()],
        })),
    )
    .unwrap();

    let (state, io) = seams();
    let archive_checked = Arc::new(AtomicBool::new(false));
    let owned_checked = Arc::new(AtomicBool::new(false));
    let cell: Arc<OnceLock<Arc<PortableConfigStores>>> = Arc::new(OnceLock::new());

    let hook_state = Arc::clone(&state);
    let hook_cell = Arc::clone(&cell);
    let hook_archive = Arc::clone(&archive_checked);
    let before_legacy_archive = Arc::new(move || -> Result<(), StoreError> {
        let measured = hook_state.read_dir_calls();
        let stores = hook_cell.get().expect("the stores exist before the migration runs");
        stores.local.load()?;
        assert!(
            hook_state.read_dir_calls() > measured,
            "non-empty archivePublicationPaths bypassed the signature cache"
        );
        // Nothing was cached mid-publication either: the next read scans again.
        let rescanned = hook_state.read_dir_calls();
        stores.local.load()?;
        assert!(hook_state.read_dir_calls() > rescanned, "a signature was captured during the archive publication");
        hook_archive.store(true, Ordering::SeqCst);
        Ok(())
    });

    let hook_state = Arc::clone(&state);
    let hook_cell = Arc::clone(&cell);
    let hook_owned = Arc::clone(&owned_checked);
    let before_local_protected_publish = Arc::new(move || -> Result<(), StoreError> {
        let measured = hook_state.read_dir_calls();
        let stores = hook_cell.get().expect("the stores exist before an update publishes");
        stores.local.load()?;
        assert!(hook_state.read_dir_calls() > measured, "non-empty ownedPublicationPaths bypassed the signature cache");
        let rescanned = hook_state.read_dir_calls();
        stores.local.load()?;
        assert!(hook_state.read_dir_calls() > rescanned, "a signature was captured during the owned publication");
        hook_owned.store(true, Ordering::SeqCst);
        Ok(())
    });

    let stores = Arc::new(base.stores_with_hooks_and_io(
        StoreHooks {
            before_legacy_archive: Some(before_legacy_archive),
            before_local_protected_publish: Some(before_local_protected_publish),
            ..Default::default()
        },
        io,
    ));
    cell.set(Arc::clone(&stores)).ok().expect("the cell is empty");

    assert_eq!(stores.ensure_migrated(), Migration::Complete);
    assert!(archive_checked.load(Ordering::SeqCst), "the archive publication was observed");

    stores.local.load().unwrap();
    let warm_before = state.read_dir_calls();
    stores.local.load().unwrap();
    assert_eq!(state.read_dir_calls(), warm_before, "a warm read hit the signature before the update");

    stores
        .local
        .mutate(|draft| {
            let mut updated = workspace();
            updated.as_object_mut().unwrap().insert("name", json!("Updated"));
            draft.as_object_mut().unwrap().insert("workspaces", json!([updated]));
            Ok(())
        })
        .unwrap();
    assert!(owned_checked.load(Ordering::SeqCst), "the owned publication was observed");
}

/// ts: a permissive secondary file created right after readdir during cold hardening cannot remain unhardened behind a cached signature
#[test]
fn a_permissive_secondary_file_created_right_after_readdir_during_cold_hardening_cannot_remain_unhardened_behind_a_cached_signature()
 {
    let base = permissive_roots();
    let (state, io) = seams();
    let stores = base.stores_with_io(io);
    assert_eq!(stores.ensure_migrated(), Migration::Complete);
    stores
        .portable
        .save(json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] }), &|| true)
        .unwrap();

    // Invalidate the warm directory signature so the next load runs protectConfigDirectory.
    let trigger = base.portable_root().join("invalidate-trigger");
    fs::write(&trigger, "x").unwrap();
    fs::remove_file(&trigger).unwrap();

    let late_corrupt = base.portable_root().join("config.json.invalid-2026-11-28T05-00-00-000Z-deadbeef");
    let injected = Arc::new(AtomicBool::new(false));
    let root = base.portable_root();
    let hook_injected = Arc::clone(&injected);
    let hook_late = late_corrupt.clone();
    let hook_root = root.clone();
    state.set_read_dir_hook(move |path| {
        if path == hook_root && !hook_injected.swap(true, Ordering::SeqCst) {
            fs::write(&hook_late, "corrupt").unwrap();
            chmod(&hook_late, 0o644);
        }
    });

    // The first load misses the late secondary file in its initial scan, so the signature capture
    // must decline to publish.
    stores.portable.load().unwrap();
    assert!(injected.load(Ordering::SeqCst), "the late file was injected");

    // The next access performs an uncached follow-up scan and hardens the permissive file.
    stores.portable.load().unwrap();
    assert_eq!(mode(&late_corrupt), 0o600);

    // Once the inventory is complete and private, warm reads hit the cached signature without a
    // scan, and loosening the secondary file invalidates on the very next read.
    let settled = state.read_dir_calls();
    stores.portable.load().unwrap();
    assert_eq!(state.read_dir_calls(), settled, "a complete secondary inventory cached cleanly");

    chmod(&late_corrupt, 0o644);
    stores.portable.load().unwrap();
    assert_eq!(mode(&late_corrupt), 0o600);
}

/// `ensureReadme` calls `protectPortable()` with no paths, which in TS reuses the portable store's
/// live `ownedPublicationPaths`. While a portable publication still holds its staged hard link
/// (`config.json` has two links), the README protect must approve that alias and bypass the
/// signature cache instead of failing closed or caching a mid-publication signature.
#[test]
fn ensure_readme_during_a_portable_publication_reuses_the_store_owned_publication_paths() {
    let base = permissive_roots();
    let (state, io) = seams();
    let observed = Arc::new(AtomicBool::new(false));
    let cell: Arc<OnceLock<Arc<PortableConfigStores>>> = Arc::new(OnceLock::new());
    let hook_cell = Arc::clone(&cell);
    let hook_state = Arc::clone(&state);
    let hook_observed = Arc::clone(&observed);
    let hook_file = base.portable_file();
    let after_portable_write_publish: aiden_fs::store::CacheFence<Value> = Arc::new(move |_, _| {
        let Some(stores) = hook_cell.get() else { return Ok(()) };
        if fs::symlink_metadata(&hook_file).map(|info| info.nlink()).unwrap_or(0) != 2 {
            return Ok(());
        }
        stores.ensure_readme()?;
        let measured = hook_state.read_dir_calls();
        stores.ensure_readme()?;
        assert!(hook_state.read_dir_calls() > measured, "an in-flight publication bypassed the signature cache");
        hook_observed.store(true, Ordering::SeqCst);
        Ok(())
    });
    let stores = Arc::new(base.stores_with_hooks_and_io(
        StoreHooks { after_portable_write_publish: Some(after_portable_write_publish), ..Default::default() },
        io,
    ));
    assert_eq!(stores.ensure_migrated(), Migration::Complete);
    stores
        .portable
        .save(json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] }), &|| true)
        .unwrap();
    cell.set(Arc::clone(&stores)).ok().expect("the cell is empty");
    stores
        .portable
        .mutate(|draft| {
            draft.as_object_mut().unwrap().insert("providerIdAliases", json!({ "old": "new" }));
            Ok(())
        })
        .unwrap();
    assert!(observed.load(Ordering::SeqCst), "the README was protected while the staged link was live");
    assert_eq!(mode(&base.portable_file()), 0o600);
}

/// Cold protect state for the capture-guard cases: a migrated profile with a saved portable
/// config whose warm signature was just invalidated by a directory change.
fn invalidated_portable_profile() -> (Base, Arc<SeamState>, PortableConfigStores) {
    let base = permissive_roots();
    let (state, io) = seams();
    let stores = base.stores_with_io(io);
    assert_eq!(stores.ensure_migrated(), Migration::Complete);
    stores
        .portable
        .save(json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] }), &|| true)
        .unwrap();
    stores.portable.load().unwrap();
    let trigger = base.portable_root().join("invalidate-trigger");
    fs::write(&trigger, "x").unwrap();
    fs::remove_file(&trigger).unwrap();
    (base, state, stores)
}

/// `captureProtectSignature` compares the directory before the scan with the directory after its
/// own verification read. A permissive managed file created right after that verification read
/// (so the inventory still looks complete) must still keep the signature from being cached.
#[test]
fn a_managed_file_created_after_the_capture_inventory_read_still_declines_the_signature() {
    let (base, state, stores) = invalidated_portable_profile();
    let late = base.portable_root().join("config.json.invalid-2026-11-28T05-00-00-000Z-cafebabe");
    // The protect scan reads the root as configured; the capture reads its canonical path.
    let root = fs::canonicalize(base.portable_root()).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let hook_late = late.clone();
    let hook_reads = Arc::clone(&reads);
    state.set_read_dir_hook(move |path| {
        // Read 1 is the protect scan, read 2 the capture's inventory read.
        if fs::canonicalize(path).is_ok_and(|path| path == root) && hook_reads.fetch_add(1, Ordering::SeqCst) == 1 {
            fs::write(&hook_late, "corrupt").unwrap();
            chmod(&hook_late, 0o644);
        }
    });
    stores.portable.load().unwrap();
    assert!(reads.load(Ordering::SeqCst) >= 2, "the capture inventory read ran");
    assert_eq!(mode(&late), 0o644, "created after both reads, so not hardened yet");

    stores.portable.load().unwrap();
    assert_eq!(mode(&late), 0o600, "the next read re-scanned instead of trusting a signature");
}

/// A protect scan that missed a managed file without the directory changing (an incomplete
/// readdir) must not be cached: the capture's own inventory read finds the file and declines.
#[test]
fn an_incomplete_protect_scan_declines_the_signature_even_when_the_directory_is_unchanged() {
    let (base, state, stores) = invalidated_portable_profile();
    let hidden = base.portable_root().join("config.json.invalid-2026-11-28T05-00-00-000Z-0badf00d");
    fs::write(&hidden, "corrupt").unwrap();
    chmod(&hidden, 0o644);
    let root = fs::canonicalize(base.portable_root()).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let hidden_name = hidden.file_name().unwrap().to_owned();
    let filter_reads = Arc::clone(&reads);
    *state.filter_read_dir.lock().unwrap() = Some(Arc::new(move |path: &Path, entries: Vec<std::ffi::OsString>| {
        // Only the first protect scan misses the file.
        if fs::canonicalize(path).is_ok_and(|path| path == root) && filter_reads.fetch_add(1, Ordering::SeqCst) == 0 {
            entries.into_iter().filter(|entry| *entry != hidden_name).collect()
        } else {
            entries
        }
    }));
    stores.portable.load().unwrap();
    assert_eq!(mode(&hidden), 0o644, "the incomplete scan did not harden the hidden file");

    stores.portable.load().unwrap();
    assert_eq!(mode(&hidden), 0o600, "the next read re-scanned instead of trusting a signature");
}
