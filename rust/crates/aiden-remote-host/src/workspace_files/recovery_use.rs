//! Whether another program still has the file a save replaced open (`recoveryUse`,
//! `main/services/workspace-files.ts`): only then its recovery copy has to stay.
//!
//! port-of: main/services/workspace-files-recovery-linux.test.ts

use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::RecoveryUse;

/// How long the open-files probe may take (`timeout: 2_000`).
const PROBE_LIMIT: Duration = Duration::from_secs(2);

/// `recoveryUse` on this platform. It may take a few seconds: never on a window's thread.
pub fn system_recovery_use(recovery_path: &Path) -> RecoveryUse {
    let helper = std::env::current_exe().ok().and_then(|exe| installed_helper(&exe));
    recovery_use(recovery_path, helper.as_deref(), Path::new("/proc"))
}

/// `desktopLeaseHelperPath`: the helper that came with the app at `exe`. Main also takes one from
/// `build/native` in the current folder; here that could be a program of somebody's project.
fn installed_helper(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?;
    let install = if folder.ends_with("Contents/MacOS") { folder.parent()? } else { folder };
    Some(install.join("Helpers/aiden-lease-flock")).filter(|helper| helper.is_file())
}

/// `recoveryUse`: the helper answers for the file itself (on Linux by asking the kernel for a lease,
/// so whatever other processes hide does not matter). Without one, or where it can't tell (a network
/// disk), the open files of this user's processes are looked through.
fn recovery_use(recovery_path: &Path, helper: Option<&Path>, proc_root: &Path) -> RecoveryUse {
    // Like the helper, no answer about a link or a folder.
    if !std::fs::symlink_metadata(recovery_path).is_ok_and(|metadata| metadata.is_file()) {
        return RecoveryUse::Unknown;
    }
    if let Some(answer) = helper.and_then(|helper| helper_recovery_use(recovery_path, helper)) {
        return answer;
    }
    if cfg!(target_os = "linux") {
        linux_recovery_use(recovery_path, proc_root)
    } else if cfg!(target_os = "macos") {
        lsof_recovery_use(recovery_path, Path::new("/usr/sbin/lsof"), PROBE_LIMIT)
    } else {
        RecoveryUse::Unknown
    }
}

/// `nativeRecoveryUse`: `aiden-lease-flock --check-open` (`native/lease-flock/main.c`), or `None`
/// where the fallback has to answer.
fn helper_recovery_use(recovery_path: &Path, helper: &Path) -> Option<RecoveryUse> {
    let mut command = Command::new(helper);
    command.arg("--check-open").arg(recovery_path);
    let output = match aiden_core::bounded_output(&mut command, PROBE_LIMIT, 64 * 1024) {
        Ok(output) => output,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(_) => return Some(RecoveryUse::Unknown),
    };
    if output.success() {
        return Some(RecoveryUse::Clear);
    }
    match output.status.and_then(|status| status.code()) {
        Some(10) => Some(RecoveryUse::Open),
        Some(12) => None,
        _ => Some(RecoveryUse::Unknown),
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
///
/// Unlike main, that does not count a process whose descriptors the kernel gave to root, as it does
/// for programs that guard their memory. Every Linux login has one (`(sd-pam)`, often `ssh-agent`), so
/// where this scan answers, as in `aiden serve`, no recovery copy would ever be deleted. Like the
/// processes of other users, these are none of this user's to look into.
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
                if !std::fs::metadata(process.join("fd")).is_ok_and(|folder| folder.uid() != user) {
                    unreadable(&error);
                }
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

        fs::create_dir(proc_root.join("5")).unwrap();
        symlink(roots_own(), proc_root.join("5/fd")).unwrap();
        assert_eq!(linux_recovery_use(&file, &proc_root), RecoveryUse::Clear, "one that guards its memory");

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

    /// The helper, built from its source as `scripts/build-lease-flock.mjs` does.
    fn built_helper(folder: &Path) -> PathBuf {
        let helper = folder.join("aiden-lease-flock");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../native/lease-flock/main.c");
        let mut compiler = Command::new("cc");
        compiler.args(["-std=c17", "-Wall", "-Wextra", "-Werror", "-o"]).arg(&helper).arg(source);
        let built = aiden_core::bounded_output(&mut compiler, Duration::from_secs(60), 64 * 1024).unwrap();
        assert!(built.success(), "{}", String::from_utf8_lossy(&built.stderr));
        helper
    }

    /// ts: native --check-open probe detects clear files, open descriptors, and fails closed on symlinks
    ///
    /// In this `/proc` one of the user's own processes shows nothing: only the helper can answer.
    #[test]
    fn the_helper_answers_whatever_other_processes_hide() {
        let (temp, proc_root, file) = made_up_proc();
        let helper = built_helper(temp.path());
        let hidden = proc_root.join("8/fd");
        fs::create_dir_all(&hidden).unwrap();
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
        let answer = |path: &Path| recovery_use(path, Some(&helper), &proc_root);

        assert_eq!(answer(&file), RecoveryUse::Clear);
        for write in [false, true] {
            let held = fs::OpenOptions::new().read(true).write(write).open(&file).unwrap();
            assert_eq!(answer(&file), RecoveryUse::Open, "open for writing: {write}");
            drop(held);
        }
        assert_eq!(answer(&file), RecoveryUse::Clear);
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");

        let (link, folder) = (temp.path().join("link"), temp.path().join("folder"));
        symlink(&file, &link).unwrap();
        fs::create_dir(&folder).unwrap();
        for path in [&link, &folder] {
            assert_eq!(answer(path), RecoveryUse::Unknown);
            assert_eq!(helper_recovery_use(path, &helper), Some(RecoveryUse::Unknown), "the helper itself");
        }
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// ts: recoveryUse falls back to linuxRecoveryUse on missing helper or exit code 12, and fails closed on exit code 11
    #[test]
    fn a_helper_that_cannot_tell_leaves_the_answer_to_the_scan() {
        let (temp, proc_root, file) = made_up_proc();
        let helper = |code: u8| {
            let path = temp.path().join(format!("helper-exit-{code}.sh"));
            aiden_core::spawn_lock::with_spawn_lock(|| {
                fs::write(&path, format!("#!/bin/sh\nexit {code}\n")).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            });
            path
        };
        let answer = |helper: Option<&Path>| recovery_use(&file, helper, &proc_root);
        let (unsupported, missing) = (helper(12), temp.path().join("missing"));
        let scanned = [None, Some(unsupported.as_path()), Some(missing.as_path())];
        for helper in scanned {
            assert_eq!(answer(helper), RecoveryUse::Clear, "{helper:?}");
        }
        assert_eq!(answer(Some(&helper(11))), RecoveryUse::Unknown);
        assert_eq!(answer(Some(&helper(10))), RecoveryUse::Open);

        // Held by this program, for lsof, and by the one in the made-up `/proc`.
        let _held = fs::File::open(&file).unwrap();
        symlink(&file, proc_root.join("7/fd/42")).unwrap();
        for helper in scanned {
            assert_eq!(answer(helper), RecoveryUse::Open, "{helper:?}");
        }
        assert_eq!(answer(Some(&helper(0))), RecoveryUse::Clear, "its answer counts");
    }

    #[test]
    fn the_helper_is_the_one_installed_with_the_app() {
        let temp = tempfile::tempdir().unwrap();
        for (app, install) in
            [("Aiden.app/Contents/MacOS/aiden-desktop", "Aiden.app/Contents"), ("opt/aiden-agent", "opt")]
        {
            let app = temp.path().join(app);
            assert_eq!(installed_helper(&app), None);
            let helper = temp.path().join(install).join("Helpers/aiden-lease-flock");
            fs::create_dir_all(helper.parent().unwrap()).unwrap();
            fs::write(&helper, "").unwrap();
            assert_eq!(installed_helper(&app), Some(helper));
        }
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
