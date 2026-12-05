//! The two guards around a served profile: the `SingletonLock` watch (Electron started on this
//! profile: stop admitting, drain, exit) and the write allowlist check (every file the server
//! changed is one `WriteAllowlist::server()` grants).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_profile::{HostProbe, LockOwner, ProfileFile, SingletonLockWatch, WriteAllowlist, WriteGrant};
use sha2::Digest as _;
use tokio_util::sync::CancellationToken;

use crate::host::IDENTITY_DIR;

/// How often the watch re-reads `SingletonLock`.
pub const SINGLETON_POLL: Duration = Duration::from_millis(1_000);

/// Resolves once a live process other than this one owns `SingletonLock` (`true`), or when
/// `stop` fires (`false`).
pub async fn watch_singleton(
    user_data: PathBuf,
    probe: Arc<dyn HostProbe>,
    interval: Duration,
    stop: CancellationToken,
) -> bool {
    let mut watch = SingletonLockWatch::new(&user_data);
    let mut ticks = tokio::time::interval(interval);
    loop {
        tokio::select! {
            () = stop.cancelled() => return false,
            _ = ticks.tick() => {}
        }
        if let Ok(Some(LockOwner::Live { pid })) = watch.poll(probe.as_ref())
            && pid != probe.pid()
        {
            return true;
        }
    }
}

/// Content digests of every regular file under the profile's two folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileSnapshot(BTreeMap<PathBuf, [u8; 32]>);

fn walk(root: &Path, out: &mut BTreeMap<PathBuf, [u8; 32]>) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            walk(&path, out);
        } else if kind.is_file()
            && let Ok(bytes) = std::fs::read(&path)
        {
            out.insert(path, sha2::Sha256::digest(&bytes).into());
        }
    }
}

impl ProfileSnapshot {
    /// Reads `user_data` and `config_dir`.
    pub fn take(user_data: &Path, config_dir: &Path) -> Self {
        let mut files = BTreeMap::new();
        walk(user_data, &mut files);
        if !config_dir.starts_with(user_data) {
            walk(config_dir, &mut files);
        }
        Self(files)
    }

    /// Files created, changed or removed since `before`.
    pub fn changed_since(&self, before: &Self) -> Vec<PathBuf> {
        let mut changed: Vec<PathBuf> = self
            .0
            .iter()
            .filter(|(path, digest)| before.0.get(*path) != Some(digest))
            .map(|(path, _)| path.clone())
            .collect();
        changed.extend(before.0.keys().filter(|path| !self.0.contains_key(*path)).cloned());
        changed.sort();
        changed
    }
}

/// The server's grant for `path`. The Electron identity folder is `aiden-remote-identity`;
/// `aiden-profile` classifies the leaf as `aiden-remote-tls/…`, so that folder maps here.
pub fn server_grant(path: &Path, user_data: &Path, config_dir: &Path) -> WriteGrant {
    if path.strip_prefix(user_data).is_ok_and(|rest| rest.starts_with(IDENTITY_DIR)) {
        return WriteAllowlist::server().grant(ProfileFile::RemoteTlsLeaf);
    }
    WriteAllowlist::server().check(path, user_data, config_dir)
}

/// The changed files the server may not write (anything but a plain `Allowed`).
pub fn disallowed_writes(changed: &[PathBuf], user_data: &Path, config_dir: &Path) -> Vec<PathBuf> {
    changed.iter().filter(|path| server_grant(path, user_data, config_dir) != WriteGrant::Allowed).cloned().collect()
}
