//! port-of: main/services/portable-config-core.test.ts
//!
//! The two `hardenPrivateFileAsync`/`hardenPrivateFile` owned-alias race cases. The TS test
//! interleaves a `fs.link`/`unlink` with the final owned-alias check by mocking `fs.lstat`,
//! `open` and `openSync`; [`aiden_fs::StorageIo`] answers the same calls so the injection
//! points are the production checks, not a parallel copy of them.

use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_fs::{RealStorageIo, StorageIo, StoreError, harden_private_file_with};

type Callback = Arc<dyn Fn() -> io::Result<()> + Send + Sync>;

#[derive(Default)]
struct Seams {
    /// Fires once after the target file has been opened, before its metadata is checked.
    after_open: Mutex<Option<Callback>>,
    /// Fires at every owned-alias candidate, before it is lstat'ed.
    before_alias_lstat: Mutex<Option<Callback>>,
    /// Fires at every final owned-alias check, after the alias matched with two links and before
    /// the target inode is re-stat'ed.
    before_restat: Mutex<Option<Callback>>,
    /// Fires at every final owned-alias check after the re-stat confirmed two links and before
    /// the matched alias is inspected again.
    before_recheck: Mutex<Option<Callback>>,
    /// The target path whose `lstat` after the open marks the final check (TS `inFinalCheck`).
    final_target: Mutex<Option<PathBuf>>,
    /// The target has been opened (TS `openedOnce`).
    opened: Arc<AtomicBool>,
    /// The first `lstat(target)` after the open ran: the post-chmod final owned-alias check,
    /// after which no further check would catch a race (TS `inFinalCheck`).
    in_final_check: Arc<AtomicBool>,
}

impl Seams {
    fn set(slot: &Mutex<Option<Callback>>, callback: impl Fn() -> io::Result<()> + Send + Sync + 'static) {
        *slot.lock().unwrap() = Some(Arc::new(callback));
    }
}

fn fire(slot: &Mutex<Option<Callback>>) -> io::Result<()> {
    let callback = slot.lock().unwrap().clone();
    match callback {
        Some(callback) => callback(),
        None => Ok(()),
    }
}

struct SeamIo {
    seams: Arc<Seams>,
    real: RealStorageIo,
}

impl StorageIo for SeamIo {
    fn open_file(&self, path: &Path) -> io::Result<File> {
        let file = self.real.open_file(path)?;
        fire(&self.seams.after_open)?;
        Ok(file)
    }

    fn lstat(&self, path: &Path) -> io::Result<Metadata> {
        let is_target = self.seams.final_target.lock().unwrap().as_deref() == Some(path);
        if is_target && self.seams.opened.load(Ordering::SeqCst) {
            self.seams.in_final_check.store(true, Ordering::SeqCst);
        }
        self.real.lstat(path)
    }

    fn stat(&self, path: &Path) -> io::Result<Metadata> {
        self.real.stat(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.real.canonicalize(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        self.real.read_link(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
        self.real.read_dir(path)
    }

    fn open_dir(&self, path: &Path) -> io::Result<File> {
        self.real.open_dir(path)
    }

    fn before_owned_alias_lstat(&self, _alias: &Path) {
        fire(&self.seams.before_alias_lstat).unwrap();
    }

    fn before_owned_alias_restat(&self, _alias: &Path, _target: &Path) {
        fire(&self.seams.before_restat).unwrap();
    }

    fn before_owned_alias_recheck(&self, _alias: &Path, _target: &Path) {
        fire(&self.seams.before_recheck).unwrap();
    }
}

fn assert_unsafe(result: Result<(), StoreError>, why: &str) {
    match result {
        Err(error @ StoreError::UnsafeStorage(_)) => {
            assert!(error.to_string().contains("storage must be a private"), "{why}: {error}");
        }
        other => panic!("{why}: expected unsafe storage, got {other:?}"),
    }
}

fn nlink(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap().nlink()
}

/// One harden run over a fresh fixture: `target` has `owned_alias` hard-linked to it.
struct Fixture {
    _dir: tempfile::TempDir,
    target: PathBuf,
    owned_alias: PathBuf,
    unapproved: PathBuf,
    seams: Arc<Seams>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("aiden-private-").tempdir().unwrap();
        let root = dir.path().join("dot-aiden");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let target = root.join("config.json");
        let owned_alias = root.join(".config.json.owned-staging.tmp");
        let unapproved = dir.path().join("unapproved-third-link.json");
        fs::write(&target, r#"{"skills":[]}"#).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&target, &owned_alias).unwrap();
        Self { _dir: dir, target, owned_alias, unapproved, seams: Arc::new(Seams::default()) }
    }

    fn io(&self) -> SeamIo {
        SeamIo { seams: Arc::clone(&self.seams), real: RealStorageIo }
    }

    fn harden(&self) -> Result<(), StoreError> {
        let owned = [self.owned_alias.clone()];
        harden_private_file_with(&self.io(), &self.target, &owned)
    }

    /// Install the latch every injection waits for, as the TS mocks key on it: the target was
    /// opened and then `lstat`ed again, which is the final owned-alias check after the chmod.
    /// Injecting earlier would let that final check catch the race and mask the guard under test.
    fn final_check_flag(&self) -> Arc<AtomicBool> {
        *self.seams.final_target.lock().unwrap() = Some(self.target.clone());
        let opened = Arc::clone(&self.seams.opened);
        Seams::set(&self.seams.after_open, move || {
            opened.store(true, Ordering::SeqCst);
            Ok(())
        });
        Arc::clone(&self.seams.in_final_check)
    }
}

/// ts: hardenPrivateFileAsync rejects an unapproved third hard link created during the final owned-alias check
#[test]
fn harden_private_file_async_rejects_an_unapproved_third_hard_link_created_during_the_final_owned_alias_check() {
    // The unapproved third link appears right before the final owned-alias lstat resolves, so
    // the alias scan itself observes nlink === 3 and refuses.
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let injected = Arc::new(AtomicBool::new(false));
        let target = fixture.target.clone();
        let unapproved = fixture.unapproved.clone();
        let did_inject = Arc::clone(&injected);
        Seams::set(&fixture.seams.before_alias_lstat, move || {
            if in_final.load(Ordering::SeqCst) && !did_inject.swap(true, Ordering::SeqCst) {
                fs::hard_link(&target, &unapproved)?;
            }
            Ok(())
        });
        assert_unsafe(fixture.harden(), "a third link during the final owned-alias check");
        assert!(injected.load(Ordering::SeqCst), "the race was injected");
        assert_eq!(nlink(&fixture.target), 3);
    }

    // The unapproved third link appears after the matching owned alias saw nlink === 2, before
    // the post-alias re-stat: the re-stat sees 3 and refuses.
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let injected = Arc::new(AtomicBool::new(false));
        let target = fixture.target.clone();
        let unapproved = fixture.unapproved.clone();
        let did_inject = Arc::clone(&injected);
        Seams::set(&fixture.seams.before_restat, move || {
            if in_final.load(Ordering::SeqCst) && !did_inject.swap(true, Ordering::SeqCst) {
                fs::hard_link(&target, &unapproved)?;
            }
            Ok(())
        });
        assert_unsafe(fixture.harden(), "a third link after the alias saw two links");
        assert!(injected.load(Ordering::SeqCst), "the race was injected");
        assert_eq!(nlink(&fixture.target), 3);
    }

    // The third link appears after the target was opened and before the opened inode is
    // checked: the opened inode's link count is 3, so the check refuses before any mode change.
    {
        let fixture = Fixture::new();
        let unapproved = fixture.unapproved.clone();
        let target = fixture.target.clone();
        Seams::set(&fixture.seams.after_open, move || {
            fs::hard_link(&target, &unapproved)?;
            Ok(())
        });
        assert_unsafe(fixture.harden(), "a third link on the opened inode");
        assert_eq!(nlink(&fixture.target), 3);
        assert_eq!(fs::metadata(&fixture.target).unwrap().permissions().mode() & 0o7777, 0o600);
    }

    // Normal owned publication cleanup (unlinking the owned alias right after the final
    // owned-alias lstat, before the re-stat) still succeeds.
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let cleaned_up = Arc::new(AtomicBool::new(false));
        let alias = fixture.owned_alias.clone();
        let did_clean = Arc::clone(&cleaned_up);
        Seams::set(&fixture.seams.before_restat, move || {
            if in_final.load(Ordering::SeqCst) && !did_clean.swap(true, Ordering::SeqCst) {
                fs::remove_file(&alias)?;
            }
            Ok(())
        });
        fixture.harden().unwrap();
        assert!(cleaned_up.load(Ordering::SeqCst), "cleanup ran");
        assert_eq!(nlink(&fixture.target), 1);
    }

    // Normal owned publication cleanup right after the re-stat confirms nlink === 2 (before the
    // alias re-check) also succeeds without spuriously rejecting.
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let cleaned_up = Arc::new(AtomicBool::new(false));
        let alias = fixture.owned_alias.clone();
        let did_clean = Arc::clone(&cleaned_up);
        Seams::set(&fixture.seams.before_recheck, move || {
            if in_final.load(Ordering::SeqCst) && !did_clean.swap(true, Ordering::SeqCst) {
                fs::remove_file(&alias)?;
            }
            Ok(())
        });
        fixture.harden().unwrap();
        assert!(cleaned_up.load(Ordering::SeqCst), "cleanup ran after the re-stat");
        assert_eq!(nlink(&fixture.target), 1);
    }
}

/// ts: hardenPrivateFileAsync and hardenPrivateFile reject a link-count-preserving alias swap during the final owned-alias check
#[test]
fn harden_private_file_async_and_harden_private_file_reject_a_link_count_preserving_alias_swap_during_the_final_owned_alias_check()
 {
    // The approved alias is unlinked and replaced by an unapproved hard link right after the
    // approved alias is observed with nlink === 2 and before the re-stat runs (nlink stays 2).
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let swapped = Arc::new(AtomicBool::new(false));
        let target = fixture.target.clone();
        let alias = fixture.owned_alias.clone();
        let unapproved = fixture.unapproved.clone();
        let did_swap = Arc::clone(&swapped);
        Seams::set(&fixture.seams.before_restat, move || {
            if in_final.load(Ordering::SeqCst) && !did_swap.swap(true, Ordering::SeqCst) {
                fs::remove_file(&alias)?;
                fs::hard_link(&target, &unapproved)?;
            }
            Ok(())
        });
        assert_unsafe(fixture.harden(), "an alias swap before the re-stat");
        assert!(swapped.load(Ordering::SeqCst), "the swap was injected");
        let target_info = fs::symlink_metadata(&fixture.target).unwrap();
        let unapproved_info = fs::symlink_metadata(&fixture.unapproved).unwrap();
        assert_eq!(target_info.nlink(), 2);
        assert_eq!(unapproved_info.ino(), target_info.ino());
        assert_eq!(
            fs::symlink_metadata(&fixture.owned_alias).unwrap_err().kind(),
            io::ErrorKind::NotFound,
            "the approved alias is gone"
        );
    }

    // The link-count-preserving swap happens right after the re-stat confirms nlink === 2,
    // before the matched alias is inspected again.
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let swapped = Arc::new(AtomicBool::new(false));
        let target = fixture.target.clone();
        let alias = fixture.owned_alias.clone();
        let unapproved = fixture.unapproved.clone();
        let did_swap = Arc::clone(&swapped);
        Seams::set(&fixture.seams.before_recheck, move || {
            if in_final.load(Ordering::SeqCst) && !did_swap.swap(true, Ordering::SeqCst) {
                fs::remove_file(&alias)?;
                fs::hard_link(&target, &unapproved)?;
            }
            Ok(())
        });
        assert_unsafe(fixture.harden(), "an alias swap before the re-check");
        assert!(swapped.load(Ordering::SeqCst), "the swap was injected");
        assert_eq!(nlink(&fixture.target), 2);
    }

    // The approved alias is swapped for a decoy regular file at the same path while an
    // unapproved hard link preserves nlink === 2 on the target inode.
    {
        let fixture = Fixture::new();
        let in_final = fixture.final_check_flag();
        let swapped = Arc::new(AtomicBool::new(false));
        let target = fixture.target.clone();
        let alias = fixture.owned_alias.clone();
        let unapproved = fixture.unapproved.clone();
        let did_swap = Arc::clone(&swapped);
        Seams::set(&fixture.seams.before_restat, move || {
            if in_final.load(Ordering::SeqCst) && !did_swap.swap(true, Ordering::SeqCst) {
                fs::remove_file(&alias)?;
                fs::write(&alias, r#"{"decoy":true}"#)?;
                fs::set_permissions(&alias, fs::Permissions::from_mode(0o600))?;
                fs::hard_link(&target, &unapproved)?;
            }
            Ok(())
        });
        assert_unsafe(fixture.harden(), "a decoy alias");
        assert!(swapped.load(Ordering::SeqCst), "the swap was injected");
        assert_eq!(nlink(&fixture.target), 2);
    }
}
