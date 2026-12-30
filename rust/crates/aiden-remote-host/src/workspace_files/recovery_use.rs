//! Whether another program still has the file a save replaced open (`recoveryUse`,
//! `main/services/workspace-files.ts`): only then its recovery copy has to stay.

use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::RecoveryUse;

/// How long the open-files probe may take (`timeout: 2_000`).
const PROBE_LIMIT: Duration = Duration::from_secs(2);

/// `recoveryUse` on this platform. It may take up to two seconds: never on a window's thread.
///
/// Main asks its helper `aiden-lease-flock --check-open` first. Here the answer comes from what main
/// falls back to: the helper built from this tree does not know the question yet and would answer
/// "cannot tell", which keeps every recovery copy.
pub fn system_recovery_use(recovery_path: &Path) -> RecoveryUse {
    // Like the helper, no answer about a link or a folder.
    if !std::fs::symlink_metadata(recovery_path).is_ok_and(|metadata| metadata.is_file()) {
        return RecoveryUse::Unknown;
    }
    if cfg!(target_os = "linux") {
        linux_recovery_use(recovery_path, Path::new("/proc"))
    } else if cfg!(target_os = "macos") {
        lsof_recovery_use(recovery_path, Path::new("/usr/sbin/lsof"), PROBE_LIMIT)
    } else {
        RecoveryUse::Unknown
    }
}

/// `macosLsofRecoveryUse`. One that does not answer in time says nothing about the file.
fn lsof_recovery_use(recovery_path: &Path, lsof: &Path, limit: Duration) -> RecoveryUse {
    let mut command = Command::new(lsof);
    // No names of hosts, ports or users: looking those up can wait for the network.
    command.args(["-n", "-P", "-w", "-F", "p", "--"]).arg(recovery_path);
    let Ok(output) = aiden_core::bounded_output(&mut command, limit, 64 * 1024) else { return RecoveryUse::Unknown };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let names_a_process = |line: &str| {
        line.strip_prefix('p').is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
    };
    if output.success() {
        if stdout.lines().any(names_a_process) { RecoveryUse::Open } else { RecoveryUse::Clear }
    } else if output.status.and_then(|status| status.code()) == Some(1) && stdout.trim().is_empty() {
        RecoveryUse::Clear
    } else {
        RecoveryUse::Unknown
    }
}

/// `linuxRecoveryUse`: the descriptors of this user's processes. One that ended during the look held
/// nothing; one of this user's that can't be read leaves the question open.
pub fn linux_recovery_use(recovery_path: &Path, proc_root: &Path) -> RecoveryUse {
    let Ok(target) = std::fs::metadata(recovery_path) else { return RecoveryUse::Unknown };
    let Ok(entries) = std::fs::read_dir(proc_root) else { return RecoveryUse::Unknown };
    let user = rustix::process::getuid().as_raw();
    let mut complete = true;
    let mut unreadable = |error: &std::io::Error| complete &= error.kind() == ErrorKind::NotFound;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                unreadable(&error);
                continue;
            }
        };
        if !entry.file_name().to_string_lossy().bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let process = entry.path();
        let descriptors = match std::fs::metadata(&process) {
            Ok(owner) if owner.uid() != user => continue,
            Ok(_) => std::fs::read_dir(process.join("fd")),
            Err(error) => Err(error),
        };
        let descriptors = match descriptors {
            Ok(descriptors) => descriptors,
            Err(error) => {
                unreadable(&error);
                continue;
            }
        };
        for descriptor in descriptors {
            match descriptor.and_then(|descriptor| std::fs::metadata(descriptor.path())) {
                Ok(open) if open.dev() == target.dev() && open.ino() == target.ino() => return RecoveryUse::Open,
                Ok(_) => {}
                Err(error) => unreadable(&error),
            }
        }
    }
    if complete { RecoveryUse::Clear } else { RecoveryUse::Unknown }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::PathBuf;

    use super::*;

    /// A folder that belongs to root and that only root may read, as root's processes in `/proc`.
    fn roots_own() -> &'static Path {
        Path::new(if cfg!(target_os = "macos") { "/var/root" } else { "/root" })
    }

    /// A made-up `/proc` with this program (7), one of root's (1) and one that just ended (9).
    fn made_up_proc() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let (proc_root, file) = (temp.path().join("proc"), temp.path().join("recovery.txt"));
        fs::write(&file, "original").unwrap();
        fs::create_dir_all(proc_root.join("7/fd")).unwrap();
        fs::create_dir(proc_root.join("sys")).unwrap();
        symlink("/dev/null", proc_root.join("7/fd/0")).unwrap();
        symlink(roots_own(), proc_root.join("1")).unwrap();
        symlink(temp.path().join("ended"), proc_root.join("9")).unwrap();
        (temp, proc_root, file)
    }

    #[test]
    fn a_linux_scan_skips_other_users_and_what_ended_meanwhile() {
        let (temp, proc_root, file) = made_up_proc();
        let own = |name: &str| proc_root.join("7/fd").join(name);
        assert_eq!(linux_recovery_use(&file, &proc_root), RecoveryUse::Clear, "root's and an ended process");

        symlink(temp.path().join("closed"), own("3")).unwrap();
        assert_eq!(linux_recovery_use(&file, &proc_root), RecoveryUse::Clear, "a descriptor closed meanwhile");
        fs::create_dir(proc_root.join("8")).unwrap();
        assert_eq!(linux_recovery_use(&file, &proc_root), RecoveryUse::Clear, "a process that ended meanwhile");

        symlink(&file, own("4")).unwrap();
        assert_eq!(linux_recovery_use(&file, &proc_root), RecoveryUse::Open);
        fs::remove_file(own("4")).unwrap();

        // One of this user's that keeps its descriptors to itself may hold the file.
        fs::create_dir(proc_root.join("8/fd")).unwrap();
        fs::set_permissions(proc_root.join("8/fd"), fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(linux_recovery_use(&file, &proc_root), RecoveryUse::Unknown);
        fs::set_permissions(proc_root.join("8/fd"), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(linux_recovery_use(&file, &temp.path().join("no-proc")), RecoveryUse::Unknown);
    }

    #[test]
    fn an_lsof_that_fails_or_hangs_never_clears_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let (lsof, says) = (temp.path().join("lsof"), temp.path().join("says"));
        // Nothing forks while the program is open for writing.
        aiden_core::spawn_lock::with_spawn_lock(|| {
            fs::write(&lsof, "#!/bin/sh\n. \"${0%/*}/says\"\n").unwrap();
            fs::set_permissions(&lsof, fs::Permissions::from_mode(0o755)).unwrap();
        });
        let answer = |script: &str| {
            fs::write(&says, script).unwrap();
            lsof_recovery_use(&temp.path().join("recovery.txt"), &lsof, Duration::from_secs(5))
        };
        assert_eq!(answer("printf 'p12\\nf3\\n'"), RecoveryUse::Open);
        assert_eq!(answer("exit 1"), RecoveryUse::Clear);
        assert_eq!(answer("printf 'p12\\n'; exit 1"), RecoveryUse::Unknown);
        assert_eq!(answer("exit 2"), RecoveryUse::Unknown);
        fs::write(&says, "exec sleep 60").unwrap();
        let hung = lsof_recovery_use(&temp.path().join("recovery.txt"), &lsof, Duration::from_millis(50));
        assert_eq!(hung, RecoveryUse::Unknown, "it did not answer in time");
    }
}
